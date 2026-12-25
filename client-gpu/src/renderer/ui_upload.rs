// SPDX-License-Identifier: LGPL-3.0-or-later
//! Item icon / font / GUI sprite atlas uploads and the UI quad, text,
//! and clip rendering helpers plus the title branding overlay.

use super::*;

impl GpuRenderer {
    /// Upload/replace the `client-ui` RGBA framebuffer texture. `rgba` must
    /// be `width * height * 4` bytes.
    pub fn update_ui_framebuffer(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), RendererError> {
        if width == 0 || height == 0 {
            self.ui_texture = None;
            self.ui_view = None;
            self.ui_bind_group = None;
            self.ui_size = (0, 0);
            return Ok(());
        }
        if rgba.len() != crate::ui_rgba_len(width, height) {
            return Err(RendererError::Surface(format!(
                "UI framebuffer is {} bytes, expected {}",
                rgba.len(),
                crate::ui_rgba_len(width, height)
            )));
        }
        if self.ui_size != (width, height) || self.ui_texture.is_none() {
            let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui-framebuffer"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OFFSCREEN_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.ui_bind_group = Some(self.ctx.device.create_bind_group(
                &wgpu::BindGroupDescriptor {
                    label: Some("ui-bind-group"),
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
                },
            ));
            self.ui_texture = Some(texture);
            self.ui_view = Some(view);
            self.ui_size = (width, height);
        }
        self.ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.ui_texture.as_ref().expect("created above"),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.ui_cpu_raster_uploads += 1;
        Ok(())
    }

    /// Replace the item-icon atlas texture (`binding 3` of the ui_quad
    /// bind group) with a freshly packed [`megu_ui::draw::ItemIconAtlas`]
    /// and rebuild the overlay bind group around it. Called once after
    /// the asset bundle lands — steady frames never touch this.
    /// `is_empty()` atlases keep the transparent placeholder bound.
    pub fn upload_item_icon_atlas(&mut self, atlas: &megu_ui::draw::ItemIconAtlas) {
        if atlas.is_empty() {
            return;
        }
        let texture = create_srgb_color_texture(
            &self.ctx.device,
            "ui-icon-atlas",
            atlas.width,
            atlas.height,
            1,
        );
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &atlas.rgba,
        );
        self.ui_quad.icon_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ui_quad._icon_texture = texture;
        self.ui_quad.icon_atlas_bound = true;
        self.rebuild_ui_quad_bind_group();
    }

    /// Replace the UI font sheet (`binding 1` of the ui_quad bind group) with
    /// a freshly baked [`megu_ui::draw::FontAtlas`] — the built-in tiles plus
    /// every `bitmap` provider cell the installed font chain resolved — and
    /// rebuild the overlay bind group around it.
    ///
    /// The sheet is rebuilt once per font install, right after
    /// `megu_ui::font_cjk::install_external_font`; it grows downwards, so the
    /// built-in tiles keep their coordinates and only the texture size and the
    /// provider UVs change.
    pub fn upload_font_atlas(&mut self, atlas: &megu_ui::draw::FontAtlas) {
        if atlas.width == 0 || atlas.height == 0 {
            return;
        }
        if atlas.rgba.len() < (atlas.width as usize * atlas.height as usize * 4) {
            return;
        }
        let texture = create_linear_data_texture(
            &self.ctx.device,
            "ui-font-atlas",
            atlas.width,
            atlas.height,
            1,
        );
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &atlas.rgba,
        );
        self.ui_quad.font_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ui_quad._font_texture = texture;
        self.rebuild_ui_quad_bind_group();
    }

    /// Replace the GUI-sprite atlas texture (`binding 5` of the ui_quad
    /// bind group) with a freshly packed [`megu_ui::draw::GuiSpriteAtlas`]
    /// — the decoded vanilla `widget/*` chrome — and rebuild the overlay
    /// bind group around it. Called once after the client JAR lands;
    /// `is_empty()` atlases keep the transparent placeholder bound.
    pub fn upload_gui_sprite_atlas(&mut self, atlas: &megu_ui::draw::GuiSpriteAtlas) {
        if atlas.is_empty() || atlas.width == 0 || atlas.height == 0 {
            return;
        }
        let texture = create_srgb_color_texture(
            &self.ctx.device,
            "ui-sprite-atlas",
            atlas.width,
            atlas.height,
            1,
        );
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &atlas.rgba,
        );
        self.ui_quad.sprite_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ui_quad._sprite_texture = texture;
        self.ui_quad.sprite_atlas_bound = true;
        self.ui_quad.crosshair_uv = megu_ui::draw::crosshair_uv_of(atlas);
        self.rebuild_ui_quad_bind_group();
    }

    /// Recreate `ui_quad.bind_group` around the current texture views —
    /// shared by [`upload_item_icon_atlas`] / [`upload_gui_sprite_atlas`].
    fn rebuild_ui_quad_bind_group(&mut self) {
        self.ui_quad.bind_group = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ui-quad-bind-group"),
                layout: &self.title_branding.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.ui_quad.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.font_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.ui_quad.font_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.icon_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.ui_quad.font_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.sprite_view),
                    },
                ],
            });
        self.ui_bundle_key = None;
        self.ui_bundle = None;
    }

    /// Upload a [`tessellate_draw_list`](megu_ui::draw::tessellate_draw_list)
    /// mesh for the GPU-quad UI overlay: rewrites only the 16-byte
    /// screen-size uniform plus the dynamic vertex/index buffers (grown,
    /// never shrunk). The static font atlas uploaded at construction is
    /// bound every draw. Empty meshes disable the overlay draw.
    pub fn update_ui_mesh(&mut self, width: u32, height: u32, mesh: &UiMesh) {
        self.update_ui_mesh_parts(width, height, &mesh.vertices, &mesh.indices);
    }

    /// [`update_ui_mesh`] over borrowed vertex/index slices — the shape
    /// [`megu_ui::retained_cache::UiRetainedCache::composite`] returns,
    /// so the retained UI batch uploads without materializing a
    /// `UiMesh`.
    ///
    /// When the slices *are* a retained composite's merged batch,
    /// `megu_ui::retained_cache::with_composite_upload` hands back the raw
    /// `[f32; 8]` image and the quad census the cache already built, so this
    /// upload copies no vertex fields and classifies no quads. Any other mesh
    /// (a `UiMesh` from `tessellate_draw_list`, a synthetic test mesh) is
    /// described here exactly as before.
    pub fn update_ui_mesh_parts(
        &mut self,
        width: u32,
        height: u32,
        vertices: &[megu_ui::draw::UiVertex],
        indices: &[u32],
    ) {
        let uniforms = [width.max(1) as f32, height.max(1) as f32, 0.0, 0.0];
        self.ctx
            .queue
            .write_buffer(&self.ui_quad.uniform, 0, bytemuck::cast_slice(&uniforms));
        self.ui_quad.index_count = indices.len() as u32;
        let crosshair_uv = self.ui_quad.crosshair_uv;
        if self.ui_quad.index_count == 0 {
            let census = megu_ui::draw::census_ui_quads(vertices, crosshair_uv);
            self.record_ui_quad_census(vertices, census);
            return;
        }
        let adopted = megu_ui::retained_cache::with_composite_upload(
            vertices,
            indices,
            |raw, census| {
                self.write_ui_quad_buffers(raw, indices);
                census
            },
        );
        let census = match adopted {
            Some(census) => census,
            None => {
                let census = megu_ui::draw::census_ui_quads(vertices, crosshair_uv);
                // Reuse the retained scratch across uploads: warm buffers mean a
                // non-retained mesh still allocates nothing per frame.
                let mut scratch = std::mem::take(&mut self.ui_quad_vertex_scratch);
                scratch.clear();
                scratch.extend(
                    vertices
                        .iter()
                        .map(megu_ui::retained_cache::raw_ui_vertex),
                );
                self.write_ui_quad_buffers(&scratch, indices);
                self.ui_quad_vertex_scratch = scratch;
                census
            }
        };
        self.record_ui_quad_census(vertices, census);
    }

    /// Publish one mesh's quad census as the overlay's state, resolving the
    /// crosshair slice against the atlas rect this renderer bound.
    fn record_ui_quad_census(
        &mut self,
        vertices: &[megu_ui::draw::UiVertex],
        census: megu_ui::draw::UiQuadCensus,
    ) {
        self.ui_quad.sprite_quads = census.sprite_quads;
        self.ui_quad.icon_quads = census.icon_quads;
        self.ui_quad.solid_quads = census.solid_quads;
        self.ui_quad.crosshair_index_range = adopt_crosshair_index_range(
            vertices,
            self.ui_quad.crosshair_uv,
            census.crosshair_index_range,
            self.ui_quad.index_count,
        );
    }

    /// Grow (never shrink) the dynamic vertex/index buffers and write one raw
    /// `[f32; 8]` vertex image plus its index stream into them.
    ///
    /// `raw` is `bytemuck::cast_slice`d straight into `write_buffer`: the layout
    /// is the pipeline's own 32-byte `UiQuadVertex`, so no vertex is decoded,
    /// re-encoded or copied field by field on the way to the GPU.
    fn write_ui_quad_buffers(&mut self, raw: &[[f32; 8]], indices: &[u32]) {
        let vbytes = (raw.len() * 32) as u64;
        if vbytes > self.ui_quad.vertex_capacity {
            self.ui_quad.vertex_capacity = vbytes * 2;
            self.ui_quad.vertices = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui-quad-vertices"),
                size: self.ui_quad.vertex_capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let ibytes = (indices.len() * 4) as u64;
        if ibytes > self.ui_quad.index_capacity {
            self.ui_quad.index_capacity = ibytes * 2;
            self.ui_quad.indices = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui-quad-indices"),
                size: self.ui_quad.index_capacity,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let quad = &self.ui_quad;
        self.ctx
            .queue
            .write_buffer(&quad.vertices, 0, bytemuck::cast_slice(raw));
        self.ctx
            .queue
            .write_buffer(&quad.indices, 0, bytemuck::cast_slice(indices));
    }

    /// Draw the UI-quad overlay into `pass`, replaying the pre-recorded
    /// `RenderBundle` while the quad buffer identities and index count
    /// match. Vertex content flows through `write_buffer` on the same
    /// buffers, so identical counts replay fresh content without
    /// re-encoding — only a grow-realloc or count change re-records.
    fn draw_ui_quads(&mut self, pass: &mut wgpu::RenderPass<'_>) {
        let key = UiBundleKey {
            index_count: self.ui_quad.index_count,
            vertex_capacity: self.ui_quad.vertex_capacity,
            index_capacity: self.ui_quad.index_capacity,
            crosshair_index_range: self.ui_quad.crosshair_index_range,
        };
        if self.ui_bundle_key == Some(key) {
            if let Some(bundle) = &self.ui_bundle {
                pass.execute_bundles(std::iter::once(bundle));
                self.ui_bundle_hits += 1;
                return;
            }
        }
        let mut bundle_encoder =
            self.ctx
                .device
                .create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                    label: Some("ui-quad-bundle"),
                    color_formats: &[Some(self.target_format)],
                    depth_stencil: None,
                    sample_count: 1,
                    multiview: None,
                });
        bundle_encoder.set_bind_group(0, Some(&self.ui_quad.bind_group), &[]);
        bundle_encoder.set_vertex_buffer(0, Some(self.ui_quad.vertices.slice(..)));
        bundle_encoder.set_index_buffer(self.ui_quad.indices.slice(..), wgpu::IndexFormat::Uint32);
        if let Some((start, end)) = self.ui_quad.crosshair_index_range {
            if start > 0 {
                bundle_encoder.set_pipeline(&self.ui_quad.pipeline);
                bundle_encoder.draw_indexed(0..start, 0, 0..1);
            }
            bundle_encoder.set_pipeline(&self.ui_quad.invert_pipeline);
            bundle_encoder.draw_indexed(start..end, 0, 0..1);
            if end < self.ui_quad.index_count {
                bundle_encoder.set_pipeline(&self.ui_quad.pipeline);
                bundle_encoder.draw_indexed(end..self.ui_quad.index_count, 0, 0..1);
            }
        } else {
            bundle_encoder.set_pipeline(&self.ui_quad.pipeline);
            bundle_encoder.draw_indexed(0..self.ui_quad.index_count, 0, 0..1);
        }
        let bundle = bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
            label: Some("ui-quad-bundle"),
        });
        pass.execute_bundles(std::iter::once(&bundle));
        self.ui_bundle = Some(bundle);
        self.ui_bundle_key = Some(key);
    }

    // -------------------------------------------------------------------
    // Runtime title branding (delegated to `renderer::title_branding`)
    // -------------------------------------------------------------------

    /// Install (or replace) the title-screen banner textures (`minecraft.png`
    /// and `edition.png`). Hosts reading Vanilla `.mcmeta` `texture.blur` call
    /// [`Self::set_title_branding_filtered`].
    pub fn set_title_branding(
        &mut self,
        logo: Option<&crate::title_branding::RgbaImage>,
        edition: Option<&crate::title_branding::RgbaImage>,
    ) {
        self.set_title_branding_filtered(logo, false, edition, false);
    }

    /// [`Self::set_title_branding`] with per-banner `.mcmeta` `texture.blur`
    /// filtering (bilinear when `true`, nearest when `false`).
    pub fn set_title_branding_filtered(
        &mut self,
        logo: Option<&crate::title_branding::RgbaImage>,
        logo_blur: bool,
        edition: Option<&crate::title_branding::RgbaImage>,
        edition_blur: bool,
    ) {
        self.title_branding.set_filtered(
            &self.ctx.device,
            &self.ctx.queue,
            &self.ui_quad,
            &self.ui_sampler,
            logo,
            logo_blur,
            edition,
            edition_blur,
        );
    }

    /// Per-frame title layout: destination rects for logo/edition plus the
    /// tessellated splash glyph mesh.
    pub fn update_title_branding(
        &mut self,
        logo_rect: Option<[f32; 4]>,
        edition_rect: Option<[f32; 4]>,
        splash: Option<&UiMesh>,
    ) {
        self.title_branding
            .update(&self.ctx.device, &self.ctx.queue, logo_rect, edition_rect, splash);
    }

    fn title_branding_pending(&self) -> bool {
        self.title_branding.pending()
    }

    fn draw_title_branding(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.title_branding.draw(&self.ui_quad, pass);
    }

    /// UI draws at native resolution above the world and screen overlays.
    pub(in crate::renderer) fn record_ui_overlay(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        let draw_quads = self.ui_quad.index_count > 0;
        // This frame's textured-quad census starts at zero:
        // [`Self::update_ui_mesh_parts`] classifies whatever mesh it was handed,
        // and only this draw may claim those quads reached the target.
        self.ui_frame_sprite_quads = 0;
        self.ui_frame_item_icon_quads = 0;
        self.ui_frame_solid_quads = 0;
        let draw_branding = self.title_branding_pending();
        let map = self
            .held_map_texture
            .as_ref()
            .zip(self.held_map_viewport)
            .filter(|(_, rect)| {
                rect.x >= 0
                    && rect.y >= 0
                    && rect.w > 0
                    && rect.h > 0
                    && rect.right() <= width as i32
                    && rect.bottom() <= height as i32
            });
        if !draw_quads && !draw_branding && self.ui_bind_group.is_none() && map.is_none() {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ui-overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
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

        if let Some((map, rect)) = map {
            pass.set_pipeline(&self.ui_pipeline);
            pass.set_bind_group(0, &map.bind_group, &[]);
            pass.set_viewport(
                rect.x as f32,
                rect.y as f32,
                rect.w as f32,
                rect.h as f32,
                0.0,
                1.0,
            );
            pass.draw(0..3, 0..1);
            pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        }
        if draw_quads || draw_branding {
            if draw_quads {
                self.draw_ui_quads(&mut pass);
                self.ui_gpu_quad_frames += 1;
                // The mesh census becomes this frame's census only here: the
                // quads are now in the target, sampled through whatever atlas
                // the bind group holds.
                self.ui_frame_sprite_quads = self.ui_quad.sprite_quads;
                self.ui_frame_item_icon_quads = self.ui_quad.icon_quads;
                self.ui_frame_solid_quads = self.ui_quad.solid_quads;
            }
            if draw_branding {
                self.draw_title_branding(&mut pass);
                self.title_branding_frames += 1;
            }
        } else if let Some(ui_bind_group) = &self.ui_bind_group {
            pass.set_pipeline(&self.ui_pipeline);
            pass.set_bind_group(0, ui_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// Validate a mesh census's crosshair slice against the `hud/crosshair` rect
/// this renderer bound.
///
/// The census now resolves the slice where the quads are emitted
/// (`megu_ui::draw`), so this only has to confirm the two facts the previous
/// per-upload walk established: the slice lies inside the uploaded index batch,
/// and the quad it points at really carries the bound crosshair UVs (an atlas
/// replaced without a re-tessellation cannot leak a stale range into the
/// inverted crosshair pass).
fn adopt_crosshair_index_range(
    vertices: &[megu_ui::draw::UiVertex],
    crosshair_uv: Option<[f32; 4]>,
    range: Option<(u32, u32)>,
    index_count: u32,
) -> Option<(u32, u32)> {
    let (start, end) = range?;
    let crosshair = crosshair_uv?;
    if end > index_count {
        return None;
    }
    let first = ((start / 6) * 4) as usize;
    let quad = vertices.get(first..first + 4)?;
    let matches = (quad[0].uv[0] - crosshair[0]).abs() < 1e-5
        && (quad[0].uv[1] - crosshair[1]).abs() < 1e-5
        && (quad[2].uv[0] - crosshair[2]).abs() < 1e-5
        && (quad[2].uv[1] - crosshair[3]).abs() < 1e-5;
    matches.then_some((start, end))
}
