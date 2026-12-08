// SPDX-License-Identifier: LGPL-3.0-or-later

//! Texture formats and sampling policies for uploaded GPU assets.

use wgpu::{AddressMode, FilterMode, MipmapFilterMode, SamplerDescriptor, TextureFormat};

pub fn create_srgb_color_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    mip_level_count: u32,
) -> wgpu::Texture {
    create_rgba8_texture(
        device,
        label,
        width,
        height,
        mip_level_count,
        TextureFormat::Rgba8UnormSrgb,
    )
}

pub fn create_linear_data_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    mip_level_count: u32,
) -> wgpu::Texture {
    create_rgba8_texture(
        device,
        label,
        width,
        height,
        mip_level_count,
        TextureFormat::Rgba8Unorm,
    )
}

fn create_rgba8_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    mip_level_count: u32,
    format: TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // `COPY_SRC` is what lets a test or an atlas-inspection tool read a
        // mip level back (`GpuRenderer::read_block_atlas_mip_rgba`); sampling
        // never needs it and the flag costs no storage.
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Upload tightly packed RGBA8, including unaligned row widths.
pub fn write_rgba8_subresource(
    queue: &wgpu::Queue,
    destination: wgpu::TexelCopyTextureInfo<'_>,
    extent: wgpu::Extent3d,
    rgba: &[u8],
) {
    queue.write_texture(
        destination,
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(extent.width * 4),
            rows_per_image: Some(extent.height),
        },
        extent,
    );
}

pub fn pixel_art_sampler(address: AddressMode) -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("pixel-art-sampler"),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        mipmap_filter: MipmapFilterMode::Nearest,
        ..Default::default()
    }
}

/// Vanilla's chunk-atlas mip ceiling: `Options.mipmapLevels` is an `IntRange(0,
/// 4)` defaulting to `4`, and `TextureUtil.prepareImage` forwards it as both
/// `GL_TEXTURE_MAX_LEVEL` and `GL_TEXTURE_MAX_LOD`, so no sampled LOD can pass
/// the fourth mip. `SpriteLoader` lowers it only when a sprite's smallest
/// dimension cannot express that many levels; the shipped blocks atlas is all
/// 16-multiples, so the option value is the binding one and there is no
/// per-sprite lowering to plumb here. Megu still generates the whole mip chain
/// (the per-sprite regeneration lane owns shortening it), so this sampler clamp
/// is what keeps distant LODs from averaging whole-atlas regions.
pub const VANILLA_BLOCK_ATLAS_MAX_MIP_LEVEL: f32 = 4.0;

pub fn block_atlas_sampler() -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("block-atlas-sampler"),
        mipmap_filter: MipmapFilterMode::Linear,
        // `GL_TEXTURE_BASE_LEVEL = 0` -> the sampler's default `lod_min_clamp`.
        lod_max_clamp: VANILLA_BLOCK_ATLAS_MAX_MIP_LEVEL,
        ..pixel_art_sampler(AddressMode::ClampToEdge)
    }
}

/// Vanilla `LightTexture.turnOnLightLayer()` (`fxx.b()`): binds the 16×16
/// lightmap with `GL_TEXTURE_MIN_FILTER = GL_LINEAR` (9729),
/// `GL_TEXTURE_MAG_FILTER = GL_LINEAR` (9729), and `GL_CLAMP_TO_EDGE`.
/// Because `minecraft_sample_lightmap` samples `clamp(uv / 256.0, 0.5/16,
/// 15.5/16)`, sky level 15 (`240/256 = 15.0/16`) lands midway between texels
/// 14 and 15 and relies on hardware bilinear interpolation.
pub fn vanilla_lightmap_sampler() -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("vanilla-lightmap-sampler"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..pixel_art_sampler(AddressMode::ClampToEdge)
    }
}

pub fn linear_color_sampler(address: AddressMode) -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("linear-color-sampler"),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    }
}

pub fn shadow_compare_sampler() -> SamplerDescriptor<'static> {
    SamplerDescriptor {
        label: Some("shadow-compare-sampler"),
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..linear_color_sampler(AddressMode::ClampToEdge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit LGHT-6: Vanilla `LightTexture.turnOnLightLayer()` sets
    /// `GL_LINEAR` (9729) on min/mag filters with `GL_CLAMP_TO_EDGE` so
    /// `minecraft_sample_lightmap`'s `uv / 256.0` interpolates smoothly.
    #[test]
    fn the_lightmap_sampler_is_linear_and_clamped() {
        let sampler = vanilla_lightmap_sampler();
        assert_eq!(sampler.mag_filter, FilterMode::Linear);
        assert_eq!(sampler.min_filter, FilterMode::Linear);
        assert_eq!(sampler.mipmap_filter, MipmapFilterMode::Nearest);
        for address in [
            sampler.address_mode_u,
            sampler.address_mode_v,
            sampler.address_mode_w,
        ] {
            assert_eq!(address, AddressMode::ClampToEdge);
        }
    }

    /// Audit TF-2: vanilla caps the chunk atlas at the `Options.mipmapLevels`
    /// default of four (`GL_TEXTURE_MAX_LEVEL = GL_TEXTURE_MAX_LOD = 4`), so a
    /// grazing face can never sample levels 5+ where a texel already averages a
    /// whole-atlas region. The magnification filter stays `GL_NEAREST`
    /// (the atlas is uploaded with `mipmap = levels > 1`, i.e. nearest
    /// magnification) and only the mip chain is linear.
    #[test]
    fn the_block_atlas_sampler_clamps_the_lod_to_vanilla_mipmap_levels() {
        let sampler = block_atlas_sampler();
        assert_eq!(sampler.lod_max_clamp, 4.0);
        assert_eq!(sampler.lod_min_clamp, 0.0);
        assert_eq!(sampler.mag_filter, FilterMode::Nearest);
        assert_eq!(sampler.min_filter, FilterMode::Nearest);
        assert_eq!(sampler.mipmap_filter, MipmapFilterMode::Linear);
        assert_eq!(sampler.address_mode_u, AddressMode::ClampToEdge);
    }

    /// Audit TF-3 (refuted): the glyph atlas is nearest, not linear. Every
    /// vanilla text render type builds `TextureStateShard(location, false,
    /// false)` and `AbstractTexture.setFilter(false, false)` writes
    /// `GL_NEAREST` to both filters, so the font, icon and GUI-sprite atlases
    /// share the pixel-art sampler with no per-atlas override.
    #[test]
    fn the_glyph_atlas_sampler_matches_the_vanilla_text_render_type() {
        let glyph = pixel_art_sampler(AddressMode::ClampToEdge);
        assert_eq!(glyph.mag_filter, FilterMode::Nearest);
        assert_eq!(glyph.min_filter, FilterMode::Nearest);
        assert_eq!(glyph.mipmap_filter, MipmapFilterMode::Nearest);
    }
}
