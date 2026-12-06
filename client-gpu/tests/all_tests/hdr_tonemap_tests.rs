// SPDX-License-Identifier: LGPL-3.0-or-later
//!
//! Coverage for the MeguNatural HDR pipeline (`client-gpu/src/hdr_tonemap.rs`):
//!
//! - every WGSL module parses + validates under the real `wgpu::naga`
//!   frontend/validator (same naga `wgpu` re-exports);
//! - CPU auto-exposure: percentile trimming, asymmetric cave->sky adaptation,
//!   EV clamps, NaN safety;
//! - CPU tonemap mirrors agree with the WGSL operators' contract;
//! - real-GPU probes (skipped through `gpu_device_for_test`, the single owner
//!   `tools/gpu_skip_audit.py` accepts): AgX/ACES compress >4.0 skylight
//!   without harsh clipping, Dual Kawase bloom halos bright pixels only, and
//!   `VanillaBypass` round-trips pixels untouched.

use megu_client_gpu::hdr_tonemap::{
    aces_filmic_tonemap, agx_tonemap, compute_target_exposure_from_histogram,
    exposure_multiplier, histogram_bin, step_adapted_exposure, HdrPostPipeline,
    HdrTonemapConfig, HdrTonemapError, TonemapMode, HDR_INPUT_FORMAT, HDR_OUTPUT_FORMAT,
    LOG_LUMINANCE_MAX, LOG_LUMINANCE_MIN, MIDDLE_GRAY, TONEMAP_HISTOGRAM_BINS,
};
use megu_client_gpu::renderer::gpu_device_for_test;
use megu_client_mesh::RenderBackendPreference;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

fn compile_and_validate(name: &str, source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source).unwrap_or_else(|err| {
        panic!("{name}: naga WGSL parse failed:\n{}", err.emit_to_string(source))
    });
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!("{name}: naga validation failed:\n{}", err.emit_to_string(source))
        });
    module
}

fn has_entry_point(module: &wgpu::naga::Module, stage: ShaderStage, name: &str) -> bool {
    module
        .entry_points
        .iter()
        .any(|ep| ep.stage == stage && ep.name == name)
}

// ---------------------------------------------------------------------------
// CPU: histogram + auto-exposure
// ---------------------------------------------------------------------------

#[test]
fn histogram_target_exposure_trims_outlier_extremes() {
    let mut bins = [0u32; TONEMAP_HISTOGRAM_BINS];
    // 96% of the frame is cave rock at log2 lum ~= -5 (bin for -5.0), 4% is a
    // tiny skylight glint at log2 lum ~= +4. With 5% tail trimming the glint
    // must NOT steer the meter: target should land near the rock's EV.
    let rock_log = -5.0f32;
    let sky_log = 4.0f32;
    bins[histogram_bin(rock_log)] = 960;
    bins[histogram_bin(sky_log)] = 40;
    let target = compute_target_exposure_from_histogram(&bins).expect("nonempty histogram");
    let rock_ev = MIDDLE_GRAY.log2() - rock_log;
    assert!(
        (target - rock_ev).abs() < 0.75,
        "trimmed target {target} should sit near rock EV {rock_ev}"
    );

    // Degenerate inputs.
    assert_eq!(compute_target_exposure_from_histogram(&[0u32; TONEMAP_HISTOGRAM_BINS]), None);
    assert_eq!(compute_target_exposure_from_histogram(&[1u32; 3]), None);

    // Single-lobe histogram: target maps that lobe's luminance to middle gray.
    let mut single = [0u32; TONEMAP_HISTOGRAM_BINS];
    single[histogram_bin(-2.0)] = 500;
    let t = compute_target_exposure_from_histogram(&single).unwrap();
    let center = {
        // bin center for log2 lum -2.0 region
        let idx = histogram_bin(-2.0);
        LOG_LUMINANCE_MIN
            + (idx as f32 / (TONEMAP_HISTOGRAM_BINS as f32 - 1.0))
                * (LOG_LUMINANCE_MAX - LOG_LUMINANCE_MIN)
    };
    assert!((t - (MIDDLE_GRAY.log2() - center)).abs() < 0.2);
}

#[test]
fn cave_to_sky_adaptation_is_smooth_and_clamped() {
    let config = HdrTonemapConfig {
        min_ev: -4.0,
        max_ev: 4.0,
        adapt_speed_up: 3.0,
        adapt_speed_down: 1.2,
        ..HdrTonemapConfig::default()
    };
    // Dark-adapted (high EV) stepping into a bright scene (low target EV):
    // exposure drops quickly but smoothly, never overshooting.
    let mut ev = 3.5f32;
    let mut prev = ev;
    for _ in 0..120 {
        ev = step_adapted_exposure(ev, -3.0, 1.0 / 60.0, &config);
        assert!(ev <= prev + 1e-6, "brightening adaptation must not increase EV");
        assert!((-4.0..=4.0).contains(&ev), "EV stays clamped: {ev}");
        prev = ev;
    }
    assert!(ev < -2.0, "after 2s the exposure should be near the bright target, got {ev}");
    assert!(ev.is_finite());

    // Reverse direction (bright -> dark) adapts strictly slower per step.
    let up_step = (3.5 - step_adapted_exposure(3.5, -3.0, 1.0 / 60.0, &config)).abs();
    let down_step = (step_adapted_exposure(-3.0, 3.5, 1.0 / 60.0, &config) - -3.0).abs();
    assert!(
        up_step > down_step,
        "dark->bright ({up_step}) must outpace bright->dark ({down_step})"
    );

    // NaN / infinite inputs degrade to the current EV, never NaN.
    let stable = step_adapted_exposure(1.0, f32::NAN, 0.016, &config);
    assert_eq!(stable, 1.0);
    let stable2 = step_adapted_exposure(f32::INFINITY, 0.5, 0.016, &config);
    assert!(stable2.is_finite() && (-4.0..=4.0).contains(&stable2));
}

#[test]
fn exposure_multiplier_is_finite_and_centered() {
    let config = HdrTonemapConfig::default();
    assert!((exposure_multiplier(0.0, &config) - 1.0).abs() < 1e-6);
    assert!(exposure_multiplier(f32::NAN, &config).is_finite());
    assert!(exposure_multiplier(1000.0, &config).is_finite());
    // +1 EV doubles exposure.
    let cfg2 = HdrTonemapConfig {
        exposure_compensation: 1.0,
        ..config
    };
    assert!((exposure_multiplier(0.0, &cfg2) - 2.0).abs() < 1e-4);
}

#[test]
fn config_normalization_caps_bloom_and_repairs_ranges() {
    let cfg = HdrTonemapConfig {
        bloom_intensity: 99.0,
        bloom_threshold: -3.0,
        adapt_speed_up: f32::NAN,
        min_ev: 4.0,
        max_ev: -4.0,
        ..HdrTonemapConfig::default()
    }
    .normalized();
    assert_eq!(cfg.bloom_intensity, megu_client_gpu::hdr_tonemap::MAX_BLOOM_INTENSITY);
    assert_eq!(cfg.bloom_threshold, 0.0);
    assert_eq!(cfg.adapt_speed_up, 3.0);
    assert!(cfg.min_ev < cfg.max_ev);
}

#[test]
fn cpu_tonemap_mirrors_compress_hdr_cleanly() {
    for rgb in [[8.0, 8.0, 8.0], [4.5, 4.0, 3.5], [0.18, 0.18, 0.18]] {
        for (name, out) in [
            ("agx", agx_tonemap(rgb)),
            ("aces", aces_filmic_tonemap(rgb)),
        ] {
            for c in out {
                assert!(c.is_finite() && (0.0..=1.0).contains(&c), "{name}({rgb:?}) -> {out:?}");
            }
        }
    }
    for rgb in [[8.0, 8.0, 8.0], [0.18, 0.18, 0.18]] {
        for (name, out) in [
            ("agx", agx_tonemap(rgb)),
            ("aces", aces_filmic_tonemap(rgb)),
        ] {
            let spread = out.iter().copied().fold(0.0f32, |a, b| a.max(b))
                - out.iter().copied().fold(1.0f32, |a, b| a.min(b));
            assert!(spread < 0.05, "{name} neutral spread {spread} for {rgb:?}");
        }
    }
    // 8.0 skylight compresses into the bright-but-finite range, not crushed
    // to black and not relied on to clip.
    for out in [agx_tonemap([8.0, 8.0, 8.0]), aces_filmic_tonemap([8.0, 8.0, 8.0])] {
        assert!((0.7..=1.0).contains(&out[0]), "skylight tonemap -> {out:?}");
    }
    // Middle gray lands in the middle of the display range.
    let mid = agx_tonemap([0.18, 0.18, 0.18])[0];
    assert!((0.2..0.7).contains(&mid), "agx middle gray -> {mid}");
}

// ---------------------------------------------------------------------------
// Naga validation (no GPU needed)
// ---------------------------------------------------------------------------

#[test]
fn hdr_wgsl_modules_validate_with_real_naga() {
    for (name, source, fragment, compute) in [
        (
            "KAWASE_DOWNSAMPLE_WGSL",
            megu_client_gpu::hdr_tonemap::KAWASE_DOWNSAMPLE_WGSL,
            true,
            false,
        ),
        (
            "KAWASE_UPSAMPLE_WGSL",
            megu_client_gpu::hdr_tonemap::KAWASE_UPSAMPLE_WGSL,
            true,
            false,
        ),
        (
            "HDR_COMPOSITE_WGSL",
            megu_client_gpu::hdr_tonemap::HDR_COMPOSITE_WGSL,
            true,
            false,
        ),
        (
            "HISTOGRAM_WGSL",
            megu_client_gpu::hdr_tonemap::HISTOGRAM_WGSL,
            false,
            true,
        ),
    ] {
        let module = compile_and_validate(name, source);
        assert!(has_entry_point(&module, ShaderStage::Vertex, "vs_main") || compute, "{name}: missing vs_main");
        if fragment {
            assert!(has_entry_point(&module, ShaderStage::Fragment, "fs_main"), "{name}: missing fs_main");
        }
        if compute {
            assert!(
                has_entry_point(&module, ShaderStage::Compute, "histogram_main"),
                "{name}: missing histogram_main"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Real-GPU probes
// ---------------------------------------------------------------------------

/// IEEE-754 binary32 -> binary16 bits (round-to-nearest-even, denormals
/// flushed — every test value is well inside the normal f16 range).
fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let biased = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if biased == 0 || biased == 0xff {
        // zero / inf / NaN passthrough (tests never feed these).
        return if biased == 0xff { sign | 0x7c00 | ((mant != 0) as u16) } else { sign };
    }
    let exp = biased - 127 + 15;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7c00;
    }
    let mut m = mant >> 13;
    let rem = mant & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && (m & 1) == 1) {
        m += 1;
        if m == 0x400 {
            return sign | (((exp + 1) as u16) << 10);
        }
    }
    sign | ((exp as u16) << 10) | m as u16
}

fn hdr_input_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    pixels: &[[f32; 4]],
) -> wgpu::Texture {
    assert_eq!(pixels.len(), (width * height) as usize);
    let mut data = Vec::with_capacity(pixels.len() * 8);
    for p in pixels {
        for c in p {
            data.extend_from_slice(&f32_to_f16(*c).to_le_bytes());
        }
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hdr-test-input"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_INPUT_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 8),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    texture
}

fn srgb_output_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hdr-test-output"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_OUTPUT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn readback_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let padded = megu_client_gpu::aligned_copy_bytes_per_row(width);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hdr-test-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("hdr-test-readback-encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("poll device");
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("poll readback");
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .expect("readback channel")
        .expect("map readback");
    let mapped = slice.get_mapped_range().expect("mapped range");
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        let start = y * padded as usize;
        rgba.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
    }
    drop(mapped);
    buffer.unmap();
    rgba
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

/// sRGB OETF on a linear [0,1] value -> expected unorm byte (what the
/// `Rgba8UnormSrgb` target stores for a shader output of `v`).
fn expected_srgb_byte(v: f32) -> u8 {
    let l = v.clamp(0.0, 1.0);
    let s = if l <= 0.0031308 {
        12.92 * l
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// Config with eye adaptation pinned at 0 EV so `exposure == 1` regardless of
/// the frame histogram — deterministic tonemap/bloom assertions.
fn pinned_exposure_config(mode: TonemapMode, bloom_intensity: f32) -> HdrTonemapConfig {
    HdrTonemapConfig {
        mode,
        min_ev: 0.0,
        max_ev: 0.0,
        bloom_intensity,
        hdr_enabled: true,
        ..HdrTonemapConfig::default()
    }
}

#[test]
fn agx_and_aces_compress_hdr_skylight_without_clipping() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (64u32, 64u32);

    // Cave-rock frame: dark 0.18 midtone floor with a >4.0 HDR skylight band.
    let mut pixels = vec![[0.18f32, 0.18, 0.18, 1.0]; (w * h) as usize];
    for y in 0..8 {
        for x in 0..w {
            pixels[(y * w + x) as usize] = [8.0, 8.0, 8.0, 1.0];
        }
    }
    // A second probe pixel at 4.5 (still above the >4.0 spec) mid-frame.
    pixels[(40 * w + 10) as usize] = [4.5, 4.0, 3.5, 1.0];

    let input = hdr_input_texture(&ctx.device, &ctx.queue, w, h, &pixels);
    let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());

    for (mode, tonemap) in [
        (TonemapMode::Agx, agx_tonemap as fn([f32; 3]) -> [f32; 3]),
        (TonemapMode::AcesFilmic, aces_filmic_tonemap),
    ] {
        let mut pipeline = HdrPostPipeline::new(
            &ctx.device,
            pinned_exposure_config(mode, 0.0),
            ctx.pipeline_cache(),
        );
        let output = srgb_output_texture(&ctx.device, w, h);
        let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
        pipeline
            .apply(
                &ctx.device,
                &ctx.queue,
                &input_view,
                (w, h),
                &output_view,
                (w, h),
                1.0 / 60.0,
            )
            .unwrap_or_else(|e| panic!("{mode:?} apply failed: {e}"));
        let rgba = readback_rgba8(&ctx.device, &ctx.queue, &output, w, h);

        // Skylight (>4.0) compresses smoothly: matches the CPU mirror's
        // tonemapped+sRGB-encoded value, never a flat 255 clip.
        let sky = pixel_at(&rgba, w, 32, 4);
        let expected_sky = tonemap([8.0, 8.0, 8.0]);
        for (channel, expected) in expected_sky.iter().enumerate() {
            let want = i32::from(expected_srgb_byte(*expected));
            let got = i32::from(sky[channel]);
            assert!(
                (got - want).abs() <= 6,
                "{mode:?} sky channel {channel}: got {got}, expected ~{want} (linear {expected})"
            );
        }
        // Skylight stays bright (the mirror match above proves it rolled off
        // through the operator rather than clipping channels independently).
        assert!(
            sky.iter().all(|&b| b >= 150),
            "{mode:?} 8.0 skylight should stay bright, got {sky:?}"
        );

        // Rock midtone stays balanced and near middle gray.
        let rock = pixel_at(&rgba, w, 32, 60);
        let expected_rock = tonemap([0.18, 0.18, 0.18]);
        for (channel, expected) in expected_rock.iter().enumerate() {
            let want = i32::from(expected_srgb_byte(*expected));
            let got = i32::from(rock[channel]);
            assert!(
                (got - want).abs() <= 8,
                "{mode:?} rock channel {channel}: got {got}, expected ~{want}"
            );
        }
        let spread = rock[..3].iter().max().unwrap() - rock[..3].iter().min().unwrap();
        assert!(spread <= 12, "{mode:?} neutral rock channels diverged: {rock:?}");

        // The 4.5/4.0/3.5 probe stays below the skylight but above mid gray.
        let probe = pixel_at(&rgba, w, 10, 40);
        assert!(
            probe[0] > rock[0] && probe[0] < sky[0],
            "{mode:?} probe ordering broken: rock={} probe={probe:?} sky={sky:?}",
            rock[0]
        );
    }
}

#[test]
fn dual_kawase_bloom_halos_bright_pixels_only() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (64u32, 64u32);

    // Dark cave floor with a small 3x3 HDR skylight patch at the center
    // (a 1x1 impulse is intentionally suppressed by Karis anti-firefly weighting).
    let mut pixels = vec![[0.02f32, 0.02, 0.02, 1.0]; (w * h) as usize];
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            let px = (w as i32 / 2 + dx) as u32;
            let py = (h as i32 / 2 + dy) as u32;
            pixels[(py * w + px) as usize] = [12.0, 12.0, 12.0, 1.0];
        }
    }
    let input = hdr_input_texture(&ctx.device, &ctx.queue, w, h, &pixels);
    let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());

    let run = |bloom_intensity: f32| -> Vec<u8> {
        let mut pipeline = HdrPostPipeline::new(
            &ctx.device,
            pinned_exposure_config(TonemapMode::Agx, bloom_intensity),
            ctx.pipeline_cache(),
        );
        let output = srgb_output_texture(&ctx.device, w, h);
        let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
        pipeline
            .apply(
                &ctx.device,
                &ctx.queue,
                &input_view,
                (w, h),
                &output_view,
                (w, h),
                1.0 / 60.0,
            )
            .expect("bloom apply");
        readback_rgba8(&ctx.device, &ctx.queue, &output, w, h)
    };

    let dark = run(0.0);
    let lit = run(1.0);

    // Near the source (6 texels out): bloom must lift the pixel.
    let near_off = pixel_at(&dark, w, w / 2 + 6, h / 2)[0];
    let near_on = pixel_at(&lit, w, w / 2 + 6, h / 2)[0];
    assert!(
        near_on > near_off + 4,
        "bloom halo missing near source: off={near_off} on={near_on}"
    );

    // Far corner: the halo is local — dark rock shadows must not be lifted
    // anywhere near as much as the area beside the light.
    let far_off = pixel_at(&dark, w, 3, 3)[0];
    let far_on = pixel_at(&lit, w, 3, 3)[0];
    let near_lift = i32::from(near_on) - i32::from(near_off);
    let far_lift = i32::from(far_on) - i32::from(far_off);
    assert!(
        far_lift * 2 < near_lift,
        "bloom leaked too far: near_lift={near_lift} far_lift={far_lift}"
    );
    assert!(
        far_on < near_on,
        "corner ({far_on}) should stay darker than halo ({near_on})"
    );
}

#[test]
fn vanilla_bypass_passes_pixels_through_untouched() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (16u32, 16u32);

    // Display-referred sRGB-ish values exactly representable in f16.
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            pixels.push([
                ((x * 37 % 256) as f32) / 255.0,
                ((y * 91 % 256) as f32) / 255.0,
                (((x + y) * 53 % 256) as f32) / 255.0,
                1.0,
            ]);
        }
    }
    // Pin a few exact probe values.
    pixels[0] = [0.5, 0.25, 0.75, 1.0];
    pixels[5] = [0.0, 1.0, 0.5, 1.0];
    let input = hdr_input_texture(&ctx.device, &ctx.queue, w, h, &pixels);
    let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());

    for config in [
        pinned_exposure_config(TonemapMode::VanillaBypass, 0.0),
        // hdr_enabled=false must force passthrough even with a tonemap mode.
        HdrTonemapConfig {
            mode: TonemapMode::Agx,
            hdr_enabled: false,
            ..pinned_exposure_config(TonemapMode::Agx, 0.5)
        },
    ] {
        let mut pipeline =
            HdrPostPipeline::new(&ctx.device, config, ctx.pipeline_cache());
        let output = srgb_output_texture(&ctx.device, w, h);
        let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
        pipeline
            .apply(
                &ctx.device,
                &ctx.queue,
                &input_view,
                (w, h),
                &output_view,
                (w, h),
                1.0 / 60.0,
            )
            .expect("bypass apply");
        let rgba = readback_rgba8(&ctx.device, &ctx.queue, &output, w, h);

        for &(px, py) in &[(0u32, 0u32), (5, 0), (7, 9), (15, 15)] {
            let got = pixel_at(&rgba, w, px, py);
            let want = pixels[(py * w + px) as usize];
            for channel in 0..3 {
                let want_byte = (want[channel] * 255.0).round() as i32;
                let diff = (i32::from(got[channel]) - want_byte).abs();
                assert!(
                    diff <= 1,
                    "bypass pixel ({px},{py}) ch{channel}: got {} want {want_byte}",
                    got[channel]
                );
            }
            assert_eq!(got[3], 255, "bypass alpha must stay opaque");
        }
    }
}

#[test]
fn apply_rejects_zero_sized_targets() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut pipeline = HdrPostPipeline::new(
        &ctx.device,
        pinned_exposure_config(TonemapMode::VanillaBypass, 0.0),
        ctx.pipeline_cache(),
    );
    let tex = srgb_output_texture(&ctx.device, 8, 8);
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let err = pipeline
        .apply(
            &ctx.device,
            &ctx.queue,
            &view,
            (8, 8),
            &view,
            (0, 8),
            0.0,
        )
        .expect_err("zero height must fail closed");
    assert_eq!(err, HdrTonemapError::InvalidSize);
}

/// The histogram readback is pipelined, not synchronous: `apply` submits
/// the histogram + `map_async` and a later frame's non-blocking service
/// pass collects the bins. This proves the async path actually executes —
/// counters show submits and completions, zero failures, and the adapted
/// EV responds to the scene's histogram a frame or more later.
#[test]
fn histogram_readback_is_pipelined_and_feeds_adaptation() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (32u32, 32u32);
    // Wide EV range + dark scene: the histogram target sits well above 0
    // EV, so `adapted_ev` must climb once bins land.
    let config = HdrTonemapConfig {
        mode: TonemapMode::Agx,
        min_ev: -8.0,
        max_ev: 8.0,
        hdr_enabled: true,
        ..HdrTonemapConfig::default()
    };
    let mut pipeline = HdrPostPipeline::new(&ctx.device, config, ctx.pipeline_cache());
    let dark = vec![[0.02f32, 0.02, 0.02, 1.0]; (w * h) as usize];
    let input = hdr_input_texture(&ctx.device, &ctx.queue, w, h, &dark);
    let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());
    let output = srgb_output_texture(&ctx.device, w, h);
    let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());

    let apply = |pipeline: &mut HdrPostPipeline| {
        pipeline
            .apply(
                &ctx.device,
                &ctx.queue,
                &input_view,
                (w, h),
                &output_view,
                (w, h),
                0.5,
            )
            .expect("pipelined apply");
    };
    for _ in 0..4 {
        apply(&mut pipeline);
    }
    // Flush the queue so the outstanding histogram readback MUST have
    // landed before the next service pass — deterministic, no sleep.
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("flush queue");
    for _ in 0..8 {
        apply(&mut pipeline);
    }

    let stats = pipeline.histogram_readback_counters();
    assert!(stats.submitted >= 1, "no histogram submit: {stats:?}");
    assert!(stats.completed >= 1, "readback never landed: {stats:?}");
    assert_eq!(stats.failed, 0, "readback failures: {stats:?}");
    assert!(
        pipeline.adapted_ev() > 0.5,
        "dark-scene adaptation did not respond: adapted_ev={}",
        pipeline.adapted_ev()
    );
}
