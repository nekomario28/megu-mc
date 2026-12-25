// SPDX-License-Identifier: LGPL-3.0-or-later
//! GPU state and draw path for the Vanilla 1.21.1 title screen banners
//! (`minecraft.png`, `edition.png`) and tilted pulsing yellow splash text.

use megu_ui::draw::UiMesh;

use super::{
    create_srgb_color_texture, write_rgba8_subresource, Fnv1a64, UiQuadGpu, UiQuadVertex,
};
use crate::title_branding::RgbaImage;

/// One uploaded title-branding texture (wordmark or edition strip) plus its
/// `UI_QUAD_WGSL`-compatible bind group.
struct BrandingQuadGpu {
    /// Kept alive for its view; the bind group borrows no CPU pixels.
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

/// Layout key for [`TitleBrandingGpu::mesh_key`]: the two banner destination
/// rects plus a content hash of the splash glyph mesh.
type TitleBrandMeshKey = (Option<[f32; 4]>, Option<[f32; 4]>, u64);

/// GPU side of the runtime title branding: up to two textured quads (wordmark
/// and edition strip) drawn through the `ui_quad` pipeline with their own bind
/// groups, plus the yellow splash tessellated against the shared font atlas.
pub(super) struct TitleBrandingGpu {
    /// Clone of the `ui_quad` layout (`0` uniform, `1` texture, `2` sampler,
    /// `3..5` icon/sprite bindings) so each banner texture owns a bind group.
    pub(super) layout: wgpu::BindGroupLayout,
    /// Bilinear sampler honoring Vanilla `*.png.mcmeta` `"texture":{"blur":true}`
    /// on HD title banners (`minecraft.png` 1024×176, `edition.png` 512×56).
    linear_sampler: wgpu::Sampler,
    logo: Option<BrandingQuadGpu>,
    edition: Option<BrandingQuadGpu>,
    /// Fixed 8-vertex buffer: logo quad at vertices 0..4, edition at 4..8.
    vertices: wgpu::Buffer,
    /// Fixed `[0,1,2,0,2,3, 4,5,6,4,6,7]` — logo draws `0..6`, edition `6..12`.
    indices: wgpu::Buffer,
    logo_draw: bool,
    edition_draw: bool,
    splash_vertices: wgpu::Buffer,
    splash_indices: wgpu::Buffer,
    splash_vertex_capacity: u64,
    splash_index_capacity: u64,
    splash_index_count: u32,
    mesh_key: Option<TitleBrandMeshKey>,
    vertex_scratch: Vec<UiQuadVertex>,
}

impl TitleBrandingGpu {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ui_quad_layout: wgpu::BindGroupLayout,
    ) -> Self {
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("title-branding-vertices"),
            size: 8 * 32,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let indices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("title-branding-indices"),
            size: 48,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &indices,
            0,
            bytemuck::cast_slice(&[0u32, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]),
        );
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("title-branding-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        Self {
            layout: ui_quad_layout,
            linear_sampler,
            logo: None,
            edition: None,
            vertices,
            indices,
            logo_draw: false,
            edition_draw: false,
            splash_vertices: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("title-splash-vertices"),
                size: 4096,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            splash_indices: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("title-splash-indices"),
                size: 4096,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            splash_vertex_capacity: 4096,
            splash_index_capacity: 4096,
            splash_index_count: 0,
            mesh_key: None,
            vertex_scratch: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_texture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ui_quad: &UiQuadGpu,
        ui_sampler: &wgpu::Sampler,
        image: &RgbaImage,
        label: &str,
        linear_filter: bool,
    ) -> Option<BrandingQuadGpu> {
        let expected = image.width as usize * image.height as usize * 4;
        if image.width == 0 || image.height == 0 || image.rgba.len() != expected {
            return None;
        }
        let texture = create_srgb_color_texture(device, label, image.width, image.height, 1);
        write_rgba8_subresource(queue, texture.as_image_copy(), texture.size(), &image.rgba);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = if linear_filter {
            &self.linear_sampler
        } else {
            ui_sampler
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ui_quad.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&ui_quad.icon_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(ui_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&ui_quad.sprite_view),
                },
            ],
        });
        Some(BrandingQuadGpu {
            _texture: texture,
            bind_group,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn set_filtered(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ui_quad: &UiQuadGpu,
        ui_sampler: &wgpu::Sampler,
        logo: Option<&RgbaImage>,
        logo_blur: bool,
        edition: Option<&RgbaImage>,
        edition_blur: bool,
    ) {
        self.logo = logo.and_then(|img| {
            self.upload_texture(
                device,
                queue,
                ui_quad,
                ui_sampler,
                img,
                "title-branding-logo",
                logo_blur,
            )
        });
        self.edition = edition.and_then(|img| {
            self.upload_texture(
                device,
                queue,
                ui_quad,
                ui_sampler,
                img,
                "title-branding-edition",
                edition_blur,
            )
        });
        self.mesh_key = None;
    }

    pub(super) fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        logo_rect: Option<[f32; 4]>,
        edition_rect: Option<[f32; 4]>,
        splash: Option<&UiMesh>,
    ) {
        let splash_key = splash.map_or(0u64, |mesh| {
            let mut hash = Fnv1a64::new();
            for v in &mesh.vertices {
                for f in [v.position[0], v.position[1], v.uv[0], v.uv[1]] {
                    hash.update(&f.to_bits().to_le_bytes());
                }
            }
            hash.finish().wrapping_add(mesh.indices.len() as u64)
        });
        let key = (logo_rect, edition_rect, splash_key);
        if self.mesh_key == Some(key) {
            return;
        }
        self.mesh_key = Some(key);
        self.logo_draw = logo_rect.is_some() && self.logo.is_some();
        self.edition_draw = edition_rect.is_some() && self.edition.is_some();

        let mut verts = [UiQuadVertex::default(); 8];
        for (slot, rect) in [logo_rect, edition_rect].into_iter().enumerate() {
            let Some([x, y, w, h]) = rect else { continue };
            let (l, t, r, b) = (x, y, x + w, y + h);
            verts[slot * 4] = UiQuadVertex { position: [l, t], uv: [0.0, 0.0], color: [1.0; 4] };
            verts[slot * 4 + 1] = UiQuadVertex { position: [l, b], uv: [0.0, 1.0], color: [1.0; 4] };
            verts[slot * 4 + 2] = UiQuadVertex { position: [r, b], uv: [1.0, 1.0], color: [1.0; 4] };
            verts[slot * 4 + 3] = UiQuadVertex { position: [r, t], uv: [1.0, 0.0], color: [1.0; 4] };
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&verts));

        self.splash_index_count = splash.map_or(0, |m| m.indices.len() as u32);
        self.vertex_scratch.clear();
        if let Some(mesh) = splash {
            self.vertex_scratch
                .extend(mesh.vertices.iter().map(|v| UiQuadVertex {
                    position: v.position,
                    uv: v.uv,
                    color: v.color,
                }));
            let vbytes = (self.vertex_scratch.len() * 32) as u64;
            if vbytes > self.splash_vertex_capacity {
                self.splash_vertex_capacity = vbytes * 2;
                self.splash_vertices = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("title-splash-vertices"),
                    size: self.splash_vertex_capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            let ibytes = (mesh.indices.len() * 4) as u64;
            if ibytes > self.splash_index_capacity {
                self.splash_index_capacity = ibytes * 2;
                self.splash_indices = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("title-splash-indices"),
                    size: self.splash_index_capacity,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            queue.write_buffer(&self.splash_vertices, 0, bytemuck::cast_slice(&self.vertex_scratch));
            queue.write_buffer(&self.splash_indices, 0, bytemuck::cast_slice(&mesh.indices));
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.logo_draw || self.edition_draw || self.splash_index_count > 0
    }

    pub(super) fn draw(&self, ui_quad: &UiQuadGpu, pass: &mut wgpu::RenderPass<'_>) {
        if !self.pending() {
            return;
        }
        pass.set_pipeline(&ui_quad.pipeline);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        if self.logo_draw {
            if let Some(quad) = &self.logo {
                pass.set_bind_group(0, Some(&quad.bind_group), &[]);
                pass.draw_indexed(0..6, 0, 0..1);
            }
        }
        if self.edition_draw {
            if let Some(quad) = &self.edition {
                pass.set_bind_group(0, Some(&quad.bind_group), &[]);
                pass.draw_indexed(6..12, 0, 0..1);
            }
        }
        if self.splash_index_count > 0 {
            pass.set_bind_group(0, Some(&ui_quad.bind_group), &[]);
            pass.set_vertex_buffer(0, self.splash_vertices.slice(..));
            pass.set_index_buffer(self.splash_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.splash_index_count, 0, 0..1);
        }
    }
}
