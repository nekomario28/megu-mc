// SPDX-License-Identifier: LGPL-3.0-or-later
//! 6-pass ping-pong `MenuBlur` — the SCR-BG-1 menu-background blur.
//!
//! Ports the vanilla 1.21.1 `GameRenderer.processBlurEffect` path driven by
//! `assets/minecraft/shaders/post/blur.json`: six alternating horizontal /
//! vertical `box_blur` passes applied to three H/V pairs. The blur radius
//! comes from the `menu_background_blurriness` option (fed to the `Radius`
//! uniform); the chain only runs at `radius >= 1.0`, and `0` is a passthrough
//! blit.
//!
//! Bytecode references for the values this module pins, taken from the
//! 1.21.1 client jar:
//! * `GameRenderer.processBlurEffect` (`ges.class` offsets 0-44) sets
//!   `Radius` to the option value itself — there is no `* 3.0` scaling — via
//!   `PostChain.setUniform(String, float)`, which forwards the value to every
//!   pass in the chain (`gfc.class` offsets 892-914).
//! * `PostChain.parseUniformNode` (`gfc.class` offsets 512-640) reads only the
//!   `name` and `values` keys of a pass uniform entry, which is why the
//!   `"RadiusMultiplier"` siblings in `blur.json` never reach the shader.
//! * `box_blur.json` declares the program defaults
//!   `Radius = 5.0`, `RadiusMultiplier = 1.0`, so every one of the six passes
//!   runs at multiplier `1.0`.
//!
//! `blur.json` carries inert `"RadiusMultiplier"` sibling keys (`0.5`,
//! `0.25`) inside its `BlurDir` uniform entries, but vanilla's
//! `PostChain.parseUniformNode` only reads `name`/`values` (bytecode-
//! verified against the 1.21.1 client jar), so every pass runs at the
//! `box_blur` program default `RadiusMultiplier = 1.0`. [`MENU_BLUR_PASSES`]
//! mirrors that effective behaviour, not the dead JSON keys.
//!
//! On software adapters (WARP / llvmpipe / lavapipe — `DeviceType::Cpu`)
//! [`MenuBlur::new`] is constructed with `software_adapter: true`, which
//! halves both the ping-pong working resolution and the effective radius so
//! the separable blur stays cheap on CPU rasterizers.

use std::borrow::Cow;

use crate::post_chain::{BLIT_WGSL, BOX_BLUR_WGSL, UniformBlit, UniformBoxBlur};

/// `blur.json` pass order: `(direction.xy, radius_multiplier)` per pass.
/// Horizontal `[1,0]` and vertical `[0,1]` alternate three times. The
/// multiplier is `1.0` on every pass: the `0.5`/`0.25` keys in `blur.json`
/// sit beside `name`/`values` inside the uniform entries and are ignored by
/// vanilla's parser, leaving the program default `1.0` in effect.
pub const MENU_BLUR_PASSES: [(f32, f32, f32); 6] = [
    (1.0, 0.0, 1.0),
    (0.0, 1.0, 1.0),
    (1.0, 0.0, 1.0),
    (0.0, 1.0, 1.0),
    (1.0, 0.0, 1.0),
    (0.0, 1.0, 1.0),
];

/// Effective blur radius for a raw `menu_background_blurriness` value.
///
/// Vanilla `GameRenderer.processBlurEffect` (`ges.class` offsets 0-22) reads
/// the option as an `int`, converts it with `i2f`, and only runs the chain
/// when `value >= 1.0`: a sub-1.0 value is not a one-texel blur in vanilla,
/// it is "no blur at all". The option itself is an
/// `OptionInstance.intRange(0, 10)` defaulting to `5` (`fgs.class` offsets
/// 595-636), so every reachable value is already whole.
///
/// Non-finite input and the disabled case collapse to `0` (passthrough);
/// software adapters additionally halve the radius because their working
/// resolution is already halved.
pub fn effective_blur_radius(blurriness: f32, software_adapter: bool) -> f32 {
    if !blurriness.is_finite() || blurriness < 1.0 {
        return 0.0;
    }
    let radius = if software_adapter {
        blurriness * 0.5
    } else {
        blurriness
    };
    radius.max(0.0)
}

/// `true` when `blurriness` asks for real blur work (radius >= 1.0).
pub fn blur_active(blurriness: f32, software_adapter: bool) -> bool {
    effective_blur_radius(blurriness, software_adapter) > 0.0
}

/// Fail-closed menu-blur error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuBlurError {
    /// A texture dimension was zero.
    InvalidSize,
    /// The ping-pong scratch pair was missing after it was ensured. Reported
    /// instead of asserted so a driver-side allocation failure leaves the
    /// frame unblurred rather than aborting the client.
    ScratchMissing,
}

impl std::fmt::Display for MenuBlurError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSize => write!(f, "menu blur requires nonzero texture dimensions"),
            Self::ScratchMissing => write!(f, "menu blur scratch textures were not built"),
        }
    }
}

impl std::error::Error for MenuBlurError {}

struct MenuBlurTargets {
    a: wgpu::Texture,
    b: wgpu::Texture,
    width: u32,
    height: u32,
}

/// The menu-background blur pass set. Owns one box-blur pipeline, one blit
/// pipeline (the radius-0 passthrough) and a lazily-sized ping-pong pair.
pub struct MenuBlur {
    layout: wgpu::BindGroupLayout,
    blur_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// Six uniform buffers, one per `MENU_BLUR_PASSES` slot (index 5 doubles
    /// as the blit uniform for the passthrough path).
    uniforms: [wgpu::Buffer; 6],
    scratch: Option<MenuBlurTargets>,
    format: wgpu::TextureFormat,
    software_adapter: bool,
    blurriness: f32,
}

impl MenuBlur {
    /// Create the pass set for `format` render targets. Pass
    /// `software_adapter: true` on CPU rasterizers (see module docs) to halve
    /// working resolution and radius.
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        software_adapter: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("menu-blur-bind-group-layout"),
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
            label: Some("menu-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make_pipeline = |label: &str, source: &'static str| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(source)),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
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
                multiview_mask: None,
                cache: pipeline_cache,
            })
        };
        let blur_pipeline = make_pipeline("menu-blur-box-blur", BOX_BLUR_WGSL);
        let blit_pipeline = make_pipeline("menu-blur-blit", BLIT_WGSL);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("menu-blur-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // Uniform buffers are written per `apply`; 64 bytes covers the largest
        // block (`UniformBoxBlur`/`UniformBlit` are 48/32).
        let uniforms = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("menu-blur-uniform"),
                size: 64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        Self {
            layout,
            blur_pipeline,
            blit_pipeline,
            sampler,
            uniforms,
            scratch: None,
            format,
            software_adapter,
            blurriness: 0.0,
        }
    }

    /// Set the raw `menu_background_blurriness` option value. A value below
    /// `1.0` (or a non-finite one) disables the effect, matching vanilla's
    /// `radius >= 1.0` gate; [`Self::apply`] then degrades to a passthrough
    /// blit.
    pub fn set_blurriness(&mut self, blurriness: f32) {
        self.blurriness = if blurriness.is_finite() {
            blurriness.max(0.0)
        } else {
            0.0
        };
    }

    /// The configured `menu_background_blurriness` value.
    pub fn blurriness(&self) -> f32 {
        self.blurriness
    }

    /// The radius actually fed to the shaders (halved on software adapters).
    pub fn effective_radius(&self) -> f32 {
        effective_blur_radius(self.blurriness, self.software_adapter)
    }

    /// `true` when the blur does real work; `false` means passthrough.
    pub fn is_active(&self) -> bool {
        self.effective_radius() > 0.0
    }

    /// Working resolution the ping-pong pair uses for `output_size`:
    /// halved on software adapters, clamped to at least 1 texel.
    pub fn work_size(&self, output_size: (u32, u32)) -> (u32, u32) {
        let (w, h) = output_size;
        if self.software_adapter {
            ((w / 2).max(1), (h / 2).max(1))
        } else {
            (w.max(1), h.max(1))
        }
    }

    fn ensure_scratch(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if let Some(scratch) = &self.scratch {
            if scratch.width == width && scratch.height == height {
                return;
            }
        }
        let make = |label: &str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        self.scratch = Some(MenuBlurTargets {
            a: make("menu-blur-scratch-a"),
            b: make("menu-blur-scratch-b"),
            width,
            height,
        });
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        uniform_index: usize,
        src_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("menu-blur-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms[uniform_index].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    fn encode_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        dst_view: &wgpu::TextureView,
        bind_group: &wgpu::BindGroup,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("menu-blur-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Blur `input` into `output`. `input_size`/`output_size` are the texel
    /// dimensions of the two views; the ping-pong scratch is sized from
    /// `output_size` (halved on software adapters) and recreated only when it
    /// changes. A non-positive [`Self::blurriness`] records a single blit so
    /// `output` still receives the frame.
    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: &wgpu::TextureView,
        input_size: (u32, u32),
        output: &wgpu::TextureView,
        output_size: (u32, u32),
    ) -> Result<(), MenuBlurError> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("menu-blur-encoder"),
        });
        self.encode_into(
            device,
            queue,
            &mut encoder,
            input,
            input_size,
            output,
            output_size,
        )?;
        queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Encode the SCR-BG-1 menu blur passes into the caller's frame `encoder`
    /// without submitting a separate command buffer.
    #[expect(clippy::too_many_arguments)]
    pub fn encode_into(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        input_size: (u32, u32),
        output: &wgpu::TextureView,
        output_size: (u32, u32),
    ) -> Result<(), MenuBlurError> {
        if input_size.0 == 0 || input_size.1 == 0 || output_size.0 == 0 || output_size.1 == 0 {
            return Err(MenuBlurError::InvalidSize);
        }
        let radius = self.effective_radius();

        if radius <= 0.0 {
            // SCR-BG-1 radius 0: passthrough — copy the frame through the blit
            // program so `output` is always written exactly once.
            let uniforms = UniformBlit {
                out_size: [
                    output_size.0 as f32,
                    output_size.1 as f32,
                    0.0,
                    0.0,
                ],
                color_modulate: [1.0; 4],
            };
            queue.write_buffer(
                &self.uniforms[0],
                0,
                bytemuck::bytes_of(&uniforms),
            );
            let bind_group = self.bind_group(device, 0, input);
            self.encode_pass(encoder, &self.blit_pipeline, output, &bind_group);
            return Ok(());
        }

        let (work_w, work_h) = self.work_size(output_size);
        self.ensure_scratch(device, work_w, work_h);
        let scratch = self
            .scratch
            .as_ref()
            .ok_or(MenuBlurError::ScratchMissing)?;
        let view_a = scratch.a.create_view(&wgpu::TextureViewDescriptor::default());
        let view_b = scratch.b.create_view(&wgpu::TextureViewDescriptor::default());
        let work_size = [work_w as f32, work_h as f32];

        // src/dst ping-pong: pass 0 reads the caller's input; passes 1..5
        // alternate scratch A/B; pass 5 always lands on `output`.
        let mut src_view: &wgpu::TextureView = input;
        let mut src_size = [input_size.0 as f32, input_size.1 as f32];
        let mut dst_is_a = true;
        for (index, (dir_x, dir_y, multiplier)) in MENU_BLUR_PASSES.iter().enumerate() {
            let uniforms = UniformBoxBlur {
                in_size: [src_size[0], src_size[1], 0.0, 0.0],
                out_size: if index == MENU_BLUR_PASSES.len() - 1 {
                    [output_size.0 as f32, output_size.1 as f32, 0.0, 0.0]
                } else {
                    [work_size[0], work_size[1], 0.0, 0.0]
                },
                params: [*dir_x, *dir_y, radius, *multiplier],
            };
            queue.write_buffer(
                &self.uniforms[index],
                0,
                bytemuck::bytes_of(&uniforms),
            );
            let bind_group = self.bind_group(device, index, src_view);
            let dst_view: &wgpu::TextureView = if index == MENU_BLUR_PASSES.len() - 1 {
                output
            } else if dst_is_a {
                &view_a
            } else {
                &view_b
            };
            self.encode_pass(encoder, &self.blur_pipeline, dst_view, &bind_group);
            // Advance the ping-pong: the texture just written becomes the
            // next pass's source.
            if index == MENU_BLUR_PASSES.len() - 1 {
                break;
            }
            if dst_is_a {
                src_view = &view_a;
            } else {
                src_view = &view_b;
            }
            src_size = work_size;
            dst_is_a = !dst_is_a;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reachable option range is `intRange(0, 10)` with default `5`
    /// (`fgs.class` offsets 618-624). Hardware radius is the option value
    /// itself — `processBlurEffect` (`ges.class` offset 33) feeds it to the
    /// `Radius` uniform with no scaling.
    #[test]
    fn radius_is_the_option_value_without_scaling() {
        for value in 0..=10 {
            let blurriness = value as f32;
            let radius = effective_blur_radius(blurriness, false);
            if value == 0 {
                assert_eq!(radius, 0.0, "0 disables the blur entirely");
            } else {
                assert_eq!(radius, blurriness, "radius {value} must not be rescaled");
            }
        }
        // Vanilla's own default (`options.accessibility.menu_background_blurriness`).
        assert_eq!(effective_blur_radius(5.0, false), 5.0);
    }

    /// `processBlurEffect` guards the chain with `value >= 1.0`
    /// (`ges.class` offsets 19-22: `fload_2`, `fconst_1`, `fcmpl`, `iflt`).
    #[test]
    fn sub_one_blurriness_is_passthrough() {
        for value in [0.0, 0.25, 0.5, 0.999] {
            assert_eq!(effective_blur_radius(value, false), 0.0);
            assert!(!blur_active(value, false));
        }
        assert!(blur_active(1.0, false));
        assert_eq!(effective_blur_radius(f32::NAN, false), 0.0);
        assert_eq!(effective_blur_radius(f32::INFINITY, false), 0.0);
        assert_eq!(effective_blur_radius(-3.0, false), 0.0);
    }

    /// Software adapters halve the working resolution and the radius together,
    /// so the blur keeps the same screen-space footprint. (The matching
    /// `work_size` halving is covered by the GPU probe in
    /// `tests/post_chain_and_blur_tests.rs`, which needs a real device.)
    #[test]
    fn software_adapter_halves_radius() {
        assert_eq!(effective_blur_radius(6.0, true), 3.0);
        assert_eq!(effective_blur_radius(1.0, true), 0.5);
        // Halving happens after the vanilla `>= 1.0` gate, so a disabled
        // option stays disabled on every adapter class.
        assert_eq!(effective_blur_radius(0.0, true), 0.0);
    }

    /// `blur.json` runs `box_blur` three times per axis with the program
    /// default `RadiusMultiplier = 1.0`; the `0.5`/`0.25` JSON keys are dead
    /// (`gfc.class` `parseUniformNode` offsets 512-640).
    #[test]
    fn pass_table_is_three_separable_hv_pairs() {
        assert_eq!(MENU_BLUR_PASSES.len(), 6);
        for (index, (dir_x, dir_y, multiplier)) in MENU_BLUR_PASSES.iter().enumerate() {
            assert_eq!(*multiplier, 1.0, "pass {index} multiplier");
            if index.is_multiple_of(2) {
                assert_eq!(
                    (*dir_x, *dir_y),
                    (1.0, 0.0),
                    "pass {index} must be horizontal"
                );
            } else {
                assert_eq!(
                    (*dir_x, *dir_y),
                    (0.0, 1.0),
                    "pass {index} must be vertical"
                );
            }
        }
    }
}
