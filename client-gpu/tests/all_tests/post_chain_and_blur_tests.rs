// SPDX-License-Identifier: LGPL-3.0-or-later
//! W5-GFX-POSTCHAIN-AND-MENUBLUR coverage:
//!
//! * every WGSL stand-in (`BOX_BLUR_WGSL`, `BLIT_WGSL`, `INVERT_WGSL`,
//!   `COLOR_CONVOLVE_WGSL`, `ENTITY_OUTLINE_WGSL`,
//!   `ENTITY_OUTLINE_BOX_BLUR_WGSL`, `SPIDER_WGSL`, `BITS_WGSL`) parses and
//!   validates under the real `wgpu::naga` frontend + validator;
//! * the vanilla 1.21.1 `shaders/post/*.json` chain documents — embedded
//!   fallbacks and, when the client JAR is installed, the real JAR members —
//!   parse into [`PostChainSpec`] and validate;
//! * real-GPU probes: `MenuBlur` blurs a sharp step edge when the radius is
//!   positive and passes the frame through untouched at radius 0, and the
//!   `entity_outline` chain produces a glowing silhouette border around an
//!   opaque entity mask. GPU tests go through
//!   [`megu_client_gpu::renderer::gpu_device_for_test`] so
//!   `tools/gpu_skip_audit.py` sees the single skip owner.

use std::path::PathBuf;

use megu_client_gpu::menu_blur::{
    blur_active, effective_blur_radius, MenuBlur, MENU_BLUR_PASSES,
};
use megu_client_gpu::post_chain::{
    post_chain_specs_from_entries, program_specs_from_entries, PostChainInput, PostChainSpec,
    ProgramSpec, BITS_WGSL, BLIT_WGSL, BOX_BLUR_WGSL, COLOR_CONVOLVE_WGSL,
    ENTITY_OUTLINE_BOX_BLUR_WGSL, ENTITY_OUTLINE_WGSL, INVERT_WGSL, SPIDER_WGSL,
    VANILLA_BLUR_POST_JSON, VANILLA_CREEPER_POST_JSON, VANILLA_ENTITY_OUTLINE_POST_JSON,
    VANILLA_INVERT_POST_JSON, VANILLA_PROGRAM_JSON, VANILLA_SPIDER_POST_JSON,
};
use megu_client_gpu::renderer::gpu_device_for_test;
use megu_client_gpu::vanilla_jar::read_selected_entries;
use megu_client_mesh::RenderBackendPreference;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

fn compile_and_validate(name: &str, source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source).unwrap_or_else(|err| {
        panic!(
            "{name}: naga WGSL parse failed:\n{}",
            err.emit_to_string(source)
        )
    });
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!(
                "{name}: naga validation failed:\n{}",
                err.emit_to_string(source)
            )
        });
    module
}

fn has_entry_point(module: &wgpu::naga::Module, stage: ShaderStage, name: &str) -> bool {
    module
        .entry_points
        .iter()
        .any(|ep| ep.stage == stage && ep.name == name)
}

#[test]
fn every_post_chain_wgsl_validates_with_real_naga() {
    for (name, source) in [
        ("BOX_BLUR_WGSL", BOX_BLUR_WGSL),
        ("ENTITY_OUTLINE_BOX_BLUR_WGSL", ENTITY_OUTLINE_BOX_BLUR_WGSL),
        ("BLIT_WGSL", BLIT_WGSL),
        ("INVERT_WGSL", INVERT_WGSL),
        ("COLOR_CONVOLVE_WGSL", COLOR_CONVOLVE_WGSL),
        ("ENTITY_OUTLINE_WGSL", ENTITY_OUTLINE_WGSL),
        ("SPIDER_WGSL", SPIDER_WGSL),
        ("BITS_WGSL", BITS_WGSL),
    ] {
        let module = compile_and_validate(name, source);
        assert!(
            has_entry_point(&module, ShaderStage::Vertex, "vs_main"),
            "{name} lost its vertex entry point"
        );
        assert!(
            has_entry_point(&module, ShaderStage::Fragment, "fs_main"),
            "{name} lost its fragment entry point"
        );
    }
}

#[test]
fn embedded_vanilla_post_chains_parse_and_validate() {
    for (name, text) in [
        ("blur", VANILLA_BLUR_POST_JSON),
        ("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON),
        ("invert", VANILLA_INVERT_POST_JSON),
        ("creeper", VANILLA_CREEPER_POST_JSON),
        ("spider", VANILLA_SPIDER_POST_JSON),
    ] {
        let spec = PostChainSpec::parse(name, text)
            .unwrap_or_else(|err| panic!("{name}: embedded chain failed to parse: {err}"));
        spec.validate()
            .unwrap_or_else(|err| panic!("{name}: embedded chain failed validation: {err}"));
    }

    let blur = PostChainSpec::parse("blur", VANILLA_BLUR_POST_JSON).expect("blur parses");
    assert_eq!(blur.targets, ["swap"]);
    assert_eq!(blur.passes.len(), 6);
    assert_eq!(blur.final_outtarget(), Some("minecraft:main"));
    // Vanilla `PostChain.parseUniformNode` reads only `name`/`values`, so
    // the `"RadiusMultiplier"` keys sitting beside `values` inside blur.json's
    // BlurDir uniform entries are dead data: no pass overrides the program
    // default 1.0. Pin both halves of that quirk — the raw JSON still carries
    // the keys, and the parsed spec exposes no RadiusMultiplier uniform.
    assert!(
        VANILLA_BLUR_POST_JSON.contains("\"RadiusMultiplier\""),
        "embedded blur.json lost its inert RadiusMultiplier keys"
    );
    let multipliers: Vec<f32> = blur
        .passes
        .iter()
        .map(|pass| {
            pass.uniforms
                .iter()
                .find(|u| u.name == "RadiusMultiplier")
                .and_then(|u| u.values.first().copied())
                .unwrap_or(1.0)
        })
        .collect();
    assert_eq!(multipliers, [1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
    // H/V alternation starting horizontal.
    let dirs: Vec<(f32, f32)> = blur
        .passes
        .iter()
        .map(|pass| {
            let dir = pass
                .uniforms
                .iter()
                .find(|u| u.name == "BlurDir")
                .expect("BlurDir uniform");
            (dir.values[0], dir.values[1])
        })
        .collect();
    assert_eq!(
        dirs,
        [
            (1.0, 0.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (0.0, 1.0)
        ]
    );

    let outline =
        PostChainSpec::parse("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON).expect("outline");
    assert_eq!(outline.targets, ["swap", "final"]);
    assert_eq!(outline.passes.len(), 4);
    assert_eq!(outline.passes[0].name, "entity_outline");
    assert_eq!(outline.final_outtarget(), Some("final"));

    let invert = PostChainSpec::parse("invert", VANILLA_INVERT_POST_JSON).expect("invert");
    assert_eq!(invert.final_outtarget(), Some("minecraft:main"));
    let creeper = PostChainSpec::parse("creeper", VANILLA_CREEPER_POST_JSON).expect("creeper");
    assert_eq!(creeper.passes[0].name, "color_convolve");
    assert_eq!(creeper.passes[1].name, "bits");
    let spider = PostChainSpec::parse("spider", VANILLA_SPIDER_POST_JSON).expect("spider");
    assert_eq!(spider.passes.len(), 10);
    assert!(spider
        .passes
        .iter()
        .any(|pass| pass.name == "spider" && !pass.auxtargets.is_empty()));
}

#[test]
fn embedded_vanilla_program_defaults_parse() {
    let programs = ProgramSpec::vanilla_defaults();
    assert_eq!(programs.len(), VANILLA_PROGRAM_JSON.len());
    fn uniform_eq(map: &std::collections::BTreeMap<String, Vec<f32>>, name: &str, want: &[f32]) {
        let got = map.get(name).unwrap_or_else(|| panic!("missing uniform {name}"));
        assert_eq!(got.as_slice(), want, "uniform {name}");
    }
    let box_blur = programs.get("box_blur").expect("box_blur program");
    uniform_eq(&box_blur.uniforms, "Radius", &[5.0]);
    uniform_eq(&box_blur.uniforms, "RadiusMultiplier", &[1.0]);
    uniform_eq(&box_blur.uniforms, "BlurDir", &[1.0, 1.0]);
    let convolve = programs.get("color_convolve").expect("color_convolve program");
    uniform_eq(&convolve.uniforms, "Gray", &[0.3, 0.59, 0.11]);
    uniform_eq(&convolve.uniforms, "Saturation", &[1.8]);
    let spider = programs.get("spider").expect("spider program");
    uniform_eq(&spider.uniforms, "Scissor", &[0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn broken_chains_fail_validation_cleanly() {
    // A pass kind with no WGSL stand-in is an UnsupportedPass error, not a
    // panic and not a silent skip.
    let transparency = PostChainSpec::parse(
        "transparency",
        r#"{
            "targets": ["translucent"],
            "passes": [
                { "name": "transparency", "intarget": "minecraft:main", "outtarget": "translucent" }
            ]
        }"#,
    )
    .expect("transparency parses");
    let err = transparency.validate().expect_err("transparency must be unsupported");
    assert!(matches!(
        err,
        megu_client_gpu::post_chain::PostChainError::UnsupportedPass { .. }
    ));

    // A target reference outside `minecraft:main` + declared targets errors.
    let dangling = PostChainSpec::parse(
        "dangling",
        r#"{
            "targets": ["swap"],
            "passes": [
                { "name": "blit", "intarget": "missing", "outtarget": "swap" }
            ]
        }"#,
    )
    .expect("dangling parses");
    let err = dangling.validate().expect_err("missing target must fail");
    assert!(matches!(
        err,
        megu_client_gpu::post_chain::PostChainError::UnknownTarget { .. }
    ));

    // Malformed JSON is a Json error carrying the document label.
    let err = PostChainSpec::parse("broken", "{ not json").expect_err("broken JSON");
    assert!(matches!(
        err,
        megu_client_gpu::post_chain::PostChainError::Json { .. }
    ));
}

/// The locally installed 1.21.1 client JAR, when present.
fn local_client_jar() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let jar = PathBuf::from(home).join(".minecraft/versions/megu-1.21.1/megu-1.21.1.jar");
    jar.is_file().then_some(jar)
}

#[test]
fn real_jar_post_documents_parse_when_jar_present() {
    let Some(jar) = local_client_jar() else {
        eprintln!("INFO: no local megu-1.21.1.jar; embedded fallbacks already covered");
        return;
    };
    let (entries, report) = read_selected_entries(&jar, |name| {
        name.starts_with("assets/minecraft/shaders/post/")
            || name.starts_with("assets/minecraft/shaders/program/")
    })
    .expect("client JAR shader entries read");
    assert!(
        report.entries_loaded > 0,
        "JAR shader read loaded nothing: {:?}",
        report.skipped
    );

    let chains = post_chain_specs_from_entries(&entries);
    for name in ["blur", "entity_outline", "invert", "creeper", "spider"] {
        let spec = chains
            .get(name)
            .unwrap_or_else(|| panic!("JAR post chain {name} missing"));
        spec.validate()
            .unwrap_or_else(|err| panic!("JAR post chain {name} invalid: {err}"));
    }
    // The JAR chain and the embedded fallback must describe the same pass
    // sequence — a drift here means the fallback went stale.
    let jar_blur = chains.get("blur").expect("blur chain");
    let embedded_blur = PostChainSpec::parse("blur", VANILLA_BLUR_POST_JSON).expect("embedded");
    let seq = |spec: &PostChainSpec| {
        spec.passes
            .iter()
            .map(|p| (p.name.clone(), p.intarget.clone(), p.outtarget.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(seq(jar_blur), seq(&embedded_blur), "blur.json drifted");

    let programs = program_specs_from_entries(&entries);
    assert!(programs.contains_key("box_blur"));
    assert!(programs.contains_key("entity_outline"));
    assert_eq!(
        programs
            .get("box_blur")
            .expect("box_blur")
            .uniforms
            .get("Radius")
            .map(Vec::as_slice),
        Some(&[5.0][..])
    );
    for &(name, text) in VANILLA_PROGRAM_JSON {
        let embedded = ProgramSpec::parse(name, text).expect("embedded program parses");
        if let Some(jar_spec) = programs.get(name) {
            assert_eq!(
                jar_spec.uniforms, embedded.uniforms,
                "program {name} uniform defaults drifted between JAR and fallback"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Real-GPU probes
// ---------------------------------------------------------------------------

const PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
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
        format: PROBE_FORMAT,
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
    texture
}

fn readback_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let padded = megu_client_gpu::aligned_copy_bytes_per_row(width);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("post-blur-test-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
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

fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

#[test]
fn menu_blur_blurs_step_edge_and_radius_zero_passes_through() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (64u32, 64u32);

    // Sharp vertical step: black left half, white right half.
    let mut frame = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = if x >= w / 2 { 255 } else { 0 };
            let at = ((y * w + x) * 4) as usize;
            frame[at..at + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }

    let input = rgba_texture(&ctx.device, &ctx.queue, "menu-blur-input", w, h, &frame);

    for software in [false, true] {
        let mut blur = MenuBlur::new(&ctx.device, PROBE_FORMAT, software, ctx.pipeline_cache());
        blur.set_blurriness(4.0);
        assert!(blur.is_active());
        let expected_radius = if software { 2.0 } else { 4.0 };
        assert!((blur.effective_radius() - expected_radius).abs() < 1.0e-6);
        assert_eq!(
            blur.work_size((w, h)),
            if software { (w / 2, h / 2) } else { (w, h) }
        );

        let output = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("menu-blur-output"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: PROBE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());
        let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
        blur.apply(
            &ctx.device,
            &ctx.queue,
            &input_view,
            (w, h),
            &output_view,
            (w, h),
        )
        .expect("menu blur apply");

        let encoder = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("menu-blur-readback-encoder"),
            });
        let blurred = readback_rgba(&ctx.device, &ctx.queue, encoder, &output, w, h);

        // Far from the edge the frame is untouched.
        assert_eq!(pixel(&blurred, w, 4, 32)[0], 0, "software={software}");
        assert_eq!(pixel(&blurred, w, w - 5, 32)[0], 255, "software={software}");
        // The step edge must have intermediate values — real blur work.
        let mut intermediate = false;
        for x in 24..40 {
            let v = pixel(&blurred, w, x, 32)[0];
            if v > 8 && v < 247 {
                intermediate = true;
            }
        }
        assert!(
            intermediate,
            "software={software}: no intermediate edge texels in {blurred:?}"
        );
    }

    // Radius 0: passthrough — the output is the input frame, byte for byte.
    let mut passthrough = MenuBlur::new(&ctx.device, PROBE_FORMAT, false, ctx.pipeline_cache());
    passthrough.set_blurriness(0.0);
    assert!(!passthrough.is_active());
    assert!(!blur_active(0.0, false));
    assert_eq!(effective_blur_radius(f32::NAN, false), 0.0);
    let output = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("menu-blur-passthrough-output"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PROBE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());
    let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
    passthrough
        .apply(
            &ctx.device,
            &ctx.queue,
            &input_view,
            (w, h),
            &output_view,
            (w, h),
        )
        .expect("passthrough apply");
    let encoder = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("menu-blur-passthrough-readback"),
        });
    let copied = readback_rgba(&ctx.device, &ctx.queue, encoder, &output, w, h);
    assert_eq!(
        copied, frame,
        "radius-0 menu blur must be a byte-exact passthrough"
    );
}

#[test]
fn menu_blur_pass_table_matches_vanilla_blur_json() {
    // The 6-pass table must mirror blur.json's effective behaviour: H/V
    // alternating with RadiusMultiplier 1.0 on every pass — the 0.5/0.25
    // keys in the JSON are sibling keys vanilla's parser ignores, so the
    // program default applies. Pinned against the parsed spec so a drift in
    // either direction fails here.
    assert_eq!(MENU_BLUR_PASSES.len(), 6);
    let spec = PostChainSpec::parse("blur", VANILLA_BLUR_POST_JSON).expect("blur parses");
    for (index, pass) in spec.passes.iter().enumerate() {
        let dir = pass
            .uniforms
            .iter()
            .find(|u| u.name == "BlurDir")
            .expect("BlurDir");
        let mult = pass
            .uniforms
            .iter()
            .find(|u| u.name == "RadiusMultiplier")
            .and_then(|u| u.values.first().copied())
            .unwrap_or(1.0);
        let (ex, ey, em) = MENU_BLUR_PASSES[index];
        assert_eq!((dir.values[0], dir.values[1], mult), (ex, ey, em));
    }
}

#[test]
fn entity_outline_chain_glows_mask_border_on_gpu() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (32u32, 32u32);

    // `minecraft:main`: a flat opaque mid-grey world frame.
    let mut main = vec![0u8; (w * h * 4) as usize];
    for px in main.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[96, 96, 96, 255]);
    }

    // `final`: the glowing-entity mask — transparent with an opaque white
    // square in the middle (what vanilla renders glowing entities into).
    let mut mask = vec![0u8; (w * h * 4) as usize];
    for y in 10..22u32 {
        for x in 10..22u32 {
            let at = ((y * w + x) * 4) as usize;
            mask[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }

    let spec =
        PostChainSpec::parse("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON).expect("outline");
    let programs = ProgramSpec::vanilla_defaults();
    let runtime = megu_client_gpu::post_chain::PostChainRuntime::new(
        &ctx.device,
        &ctx.queue,
        &spec,
        &programs,
        w,
        h,
        PROBE_FORMAT,
        ctx.pipeline_cache(),
    )
    .expect("entity_outline runtime builds");
    assert_eq!(runtime.pass_count(), 4);
    assert_eq!(runtime.last_outtarget(), "final");

    let output = runtime
        .run(
            &ctx.device,
            &ctx.queue,
            &[
                PostChainInput {
                    target: "minecraft:main",
                    rgba: &main,
                },
                PostChainInput {
                    target: "final",
                    rgba: &mask,
                },
            ],
        )
        .expect("entity_outline chain runs");
    assert_eq!(output.target, "final");
    assert_eq!(output.rgba.len(), (w * h * 4) as usize);

    // Deep inside the mask and far outside it the Sobel alpha is zero.
    assert_eq!(pixel(&output.rgba, w, 16, 16)[3], 0, "mask centre must stay dark");
    assert_eq!(pixel(&output.rgba, w, 2, 2)[3], 0, "far field must stay dark");

    // The silhouette border glows: alpha rises in the ring just outside the
    // mask edge (the two radius-2 outline blurs spread the Sobel field a few
    // texels).
    let mut glowing = 0u32;
    for y in 0..h {
        for x in 0..w {
            let inside = (10..22).contains(&x) && (10..22).contains(&y);
            // Ring just outside the square.
            let ring = (7..10).contains(&x) || (22..25).contains(&x)
                || (7..10).contains(&y)
                || (22..25).contains(&y);
            if ring && !inside {
                let a = pixel(&output.rgba, w, x, y)[3];
                if a > 0 {
                    glowing += 1;
                }
            }
        }
    }
    assert!(
        glowing > 8,
        "entity_outline produced only {glowing} glowing border texels"
    );
    // The glow carries colour energy too (Sobel accumulates rgb*a taps).
    let border = pixel(&output.rgba, w, 9, 16);
    assert!(
        border[3] > 0 || border[0] > 0 || border[1] > 0 || border[2] > 0,
        "border texel must carry outline signal: {border:?}"
    );
}

#[test]
fn invert_chain_runs_on_gpu() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (16u32, 16u32);
    let mut frame = vec![0u8; (w * h * 4) as usize];
    for px in frame.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[200, 100, 50, 255]);
    }
    let spec = PostChainSpec::parse("invert", VANILLA_INVERT_POST_JSON).expect("invert parses");
    let programs = ProgramSpec::vanilla_defaults();
    let runtime = megu_client_gpu::post_chain::PostChainRuntime::new(
        &ctx.device,
        &ctx.queue,
        &spec,
        &programs,
        w,
        h,
        PROBE_FORMAT,
        ctx.pipeline_cache(),
    )
    .expect("invert runtime builds");
    let output = runtime
        .run(
            &ctx.device,
            &ctx.queue,
            &[PostChainInput {
                target: "minecraft:main",
                rgba: &frame,
            }],
        )
        .expect("invert chain runs");
    assert_eq!(output.target, "minecraft:main");
    let px = pixel(&output.rgba, w, 8, 8);
    // mix(c, 1-c, 0.8): r = 200/255*0.2 + (1-200/255)*0.8 ≈ 0.337 → ~86.
    assert!(
        px[0] > 60 && px[0] < 120 && px[3] == 255,
        "invert output unexpected: {px:?}"
    );
}
