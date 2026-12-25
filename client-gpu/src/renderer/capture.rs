// SPDX-License-Identifier: LGPL-3.0-or-later
//! Frame capture: GPU readback, RGBA PNG encoding, and texture upload
//! for the decoded vanilla atlases and world images.

use super::*;

/// Maximum wall-clock wait for synchronous GPU readback buffer maps.
pub(super) const GPU_READBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Map a `COPY_DST` readback buffer and un-pad rows into a tight RGBA vec.
pub(crate) fn map_rgba_readback(
    device: &wgpu::Device,
    buffer: &wgpu::Buffer,
    width: u32,
    padded_bpr: u32,
    height: u32,
) -> Result<Vec<u8>, RendererError> {
    let slice = buffer.slice(..u64::from(padded_bpr) * u64::from(height));
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(GPU_READBACK_TIMEOUT),
        })
        .map_err(|e| RendererError::Readback(e.to_string()))?;
    rx.recv_timeout(GPU_READBACK_TIMEOUT)
        .map_err(|e| RendererError::Readback(format!("map_async recv: {e}")))?
        .map_err(|e| RendererError::Readback(format!("map_async: {e}")))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|e| RendererError::Readback(format!("get_mapped_range: {e}")))?;
    let row_bytes = (width * 4) as usize;
    let mut rgba = Vec::with_capacity(row_bytes * height as usize);
    for y in 0..height as usize {
        let start = y * padded_bpr as usize;
        rgba.extend_from_slice(&mapped[start..start + row_bytes]);
    }
    drop(mapped);
    buffer.unmap();
    Ok(rgba)
}

/// Encode tightly packed RGBA8 pixels as a PNG without adding a crate
/// dependency. The encoder uses valid uncompressed DEFLATE blocks.
pub fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let row = (width as usize)
        .checked_mul(4)
        .ok_or("PNG dimensions overflow")?;
    let expected = row
        .checked_mul(height as usize)
        .ok_or("PNG dimensions overflow")?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("RGBA byte length does not match nonzero PNG dimensions".into());
    }
    let raw_len = (row + 1)
        .checked_mul(height as usize)
        .ok_or("PNG dimensions overflow")?;
    let mut raw = Vec::with_capacity(raw_len);
    for scanline in rgba.chunks_exact(row) {
        raw.push(0);
        raw.extend_from_slice(scanline);
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 8);
    zlib.extend_from_slice(&[0x78, 0x01]);
    for (index, block) in raw.chunks(65535).enumerate() {
        zlib.push(u8::from((index + 1) * 65535 >= raw.len()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    append_png_chunk(&mut png, *b"IHDR", &ihdr);
    append_png_chunk(&mut png, *b"IDAT", &zlib);
    append_png_chunk(&mut png, *b"IEND", &[]);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    std::fs::write(path, png).map_err(|error| error.to_string())
}

/// Write a screenshot PNG off the render thread so F2 never blocks frame pacing.
pub fn spawn_rgba_png_write(
    path: PathBuf,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("megu-screenshot".into())
        .spawn(move || match write_rgba_png(&path, width, height, &rgba) {
            Ok(()) => eprintln!("[screenshot] saved {}", path.display()),
            Err(error) => eprintln!("[screenshot] failed: {error}"),
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Minecraft-style screenshot name under `<game_dir>/screenshots`.
pub fn screenshot_output_path(game_dir: &Path, unix_secs: u64) -> PathBuf {
    game_dir
        .join("screenshots")
        .join(format!("Megu_{unix_secs}.png"))
}

pub(super) fn append_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = !0u32;
    for byte in kind.iter().chain(data) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

/// Upload `rgba` into a fresh 2D texture.
///
/// `srgb` picks the sample space: sRGB for colour atlases, linear `Unorm` for
/// data atlases that must not be gamma-decoded on sample.
pub(super) fn upload_texture(
    ctx: &GpuDevice,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
) -> wgpu::Texture {
    let texture = if srgb {
        create_srgb_color_texture(&ctx.device, label, width, height, 1)
    } else {
        create_linear_data_texture(&ctx.device, label, width, height, 1)
    };
    write_rgba8_subresource(&ctx.queue, texture.as_image_copy(), texture.size(), rgba);
    texture
}

pub(super) fn upload_color_texture(
    ctx: &GpuDevice,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    upload_texture(ctx, label, width, height, rgba, true)
}

pub(super) fn decoded_texture_is_valid(ctx: &GpuDevice, width: u32, height: u32, rgba: &[u8]) -> bool {
    let max_dim = ctx.device.limits().max_texture_dimension_2d;
    width > 0
        && height > 0
        && width <= max_dim
        && height <= max_dim
        && u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|px| px.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            == Some(rgba.len())
}

pub(super) fn upload_data_texture(
    ctx: &GpuDevice,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    upload_texture(ctx, label, width, height, rgba, false)
}

pub(super) fn upload_world_image(ctx: &GpuDevice, label: &str, image: &DecodedRgbaTexture) -> wgpu::Texture {
    // The retained raw assets include masks. The passes that display these
    // images build their own views with the format their shaders consume.
    upload_data_texture(ctx, label, image.width, image.height, &image.rgba)
}
