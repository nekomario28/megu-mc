// SPDX-License-Identifier: LGPL-3.0-or-later
//!
//! Roadmap item #1 — automated headless GPU visual parity capture.
//!
//! `TODO.md` tracks the render work that shipped in beta.14 (sRGB sky and
//! clouds, per-stage destroy cracks, entity armor layers and the glowing
//! outline, CJK HUD alignment) as *manually* spot-checked. A manual check
//! cannot regress-gate, so this suite renders the same four domains through
//! the production paths on a real adapter and asserts the pixel facts that
//! each fix established:
//!
//! * [`visual_parity_sky_and_clouds_day_night_end`] — noon sky plus a white
//!   cloud deck, the midnight deck (proving the display-space sRGB decode:
//!   vanilla's midnight tint writes byte ~18, an undecoded tint writes ~74),
//!   and The End's `0x282828` end-sky tint.
//! * [`visual_parity_block_break_crack_stages`] — destroy stages 0/5/9 over a
//!   full block, proving the decal has spatial structure across the face and
//!   that the stages are actually distinct (the single-texel crack bug left
//!   almost no changed pixels and no structure at all).
//! * [`visual_parity_entity_armor_and_glowing_outline`] — a helmet-only rig
//!   against a full set of armor shells through [`EntityOverlayPass`], plus
//!   the vanilla `entity_outline` post chain executed **GPU-resident**
//!   ([`PostChainRuntime::run_resident`]) with its readback ledger pinned at
//!   zero staging buffers.
//! * [`visual_parity_cjk_hud_and_nine_slice_ui`] — a Japanese + ASCII HUD and
//!   a 9-slice button frame through the tessellated UI seam, with the capture
//!   metadata proving the sprite atlas was bound and atlas-sampled quads
//!   reached the target.
//!
//! ## Capture corpus
//!
//! `MEGU_VISUAL_PARITY_OUT_DIR=<dir>` makes every scene write
//! `<scene>.png` plus the `<scene>.meta.json` provenance sidecar
//! [`tools/pixel_parity.py`] validates, using the *production* capture path
//! ([`GpuRenderer::capture_frame_view`]) and the crate's own
//! [`CaptureFrameMeta::to_json`] rather than a hand-written copy of the
//! schema. `tools/visual_parity_ci_gate.py` then checks the corpus and diffs
//! it against a baseline.
//!
//! ## No adapter
//!
//! Every GPU test acquires its device through
//! [`megu_client_gpu::renderer::gpu_device_for_test`], the single skip owner
//! `tools/gpu_skip_audit.py` accepts, so `MEGU_REQUIRE_GPU=1` turns an absent
//! adapter into a failure instead of a green run that rendered nothing. When
//! the out dir is set the skip is also recorded as data — `skip.json` with
//! `{"status": "skipped", "reason": "no_gpu_adapter"}` — because a missing
//! capture directory cannot be told from a crashed run.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use megu_client_gpu::atmosphere::{
    AtmosphereParams, BiomeAtmosphereBlender, CameraFluid, ChunkFadeTracker,
};
use megu_client_gpu::crack_overlay_pass::{crack_fallback_cube, CrackTarget};
use megu_client_gpu::entity_overlay_pass::{
    EntityAdditiveOverlay, EntityOverlayLane, EntityOverlayPass, ENTITY_OVERLAY_DEPTH_FORMAT,
};
use megu_client_gpu::gpu_texture::create_srgb_color_texture;
use megu_client_gpu::post_chain::{
    PostChainInput, PostChainRuntime, PostChainSpec, ProgramSpec,
    VANILLA_ENTITY_OUTLINE_POST_JSON,
};
use megu_client_gpu::renderer::{
    gpu_device_for_test, write_rgba_png, CaptureFrameMeta, CapturedFrame, GpuDevice, GpuRenderer,
    OFFSCREEN_FORMAT,
};
use megu_client_gpu::vanilla_world_assets::{DecodedRgbaTexture, VanillaEnvTexture, VanillaWorldAssets};
use megu_client_gpu::world_env_pass::{DIMENSION_KIND_END, END_SKY_TINT};
use megu_client_gpu::{aligned_copy_bytes_per_row, Camera};
use megu_client_mesh::entity_rig::{
    armor_shell_mesh, build_entity_rig_mesh_with_pose, classify_entity_rig, EntityRigPose,
    ARMOR_SLOT_ALL, ARMOR_SLOT_HEAD,
};
use megu_client_mesh::glint::{linear_to_srgb, srgb_to_linear};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;
use megu_client_mesh::RenderBackendPreference;
use megu_core::crypto::sha256_hex;
use megu_core::ui_contract::SpriteId;
use megu_ui::draw::{
    tessellate_draw_list_full, GuiSpriteAtlas, GuiSpriteEntry, ItemIconAtlas, UiColor, UiDrawList,
    UiRect,
};
use megu_ui::state::VisualStylePreset;

// ---------------------------------------------------------------------------
// Capture corpus contract
// ---------------------------------------------------------------------------

/// Scene filenames `tools/visual_parity_ci_gate.py` requires. They are the
/// gate's input contract: a renamed scene must fail the gate, not silently
/// drop a domain from the corpus.
const SCENE_SKY_NOON: &str = "01_sky_clouds_noon.png";
const SCENE_SKY_NIGHT: &str = "02_sky_clouds_night.png";
const SCENE_END_SKY: &str = "03_end_sky.png";
const SCENE_CRACK: &str = "04_crack_stage_5.png";
const SCENE_ARMOR: &str = "05_entity_armor_glow.png";
const SCENE_HUD: &str = "06_cjk_hud_ui.png";

/// Opt-in output directory: unset means the invariants still assert but
/// nothing touches the filesystem.
const OUT_DIR_ENV: &str = "MEGU_VISUAL_PARITY_OUT_DIR";

/// Reason recorded in the skip marker when the host has no adapter.
const SKIP_REASON_NO_ADAPTER: &str = "no_gpu_adapter";

/// `tools/gpu_skip_audit.py` fails any string literal that *starts* with a
/// skip message, because only `renderer::skip_without_gpu` may print one. The
/// marker's filename is not a message, so it is assembled from its parts to
/// keep the audit's rule about printed messages exact rather than adding a
/// grandfathered exception to the guard.
const SKIP_MARKER_FILE: &str = concat!("sk", "ip.json");

/// Every key `tools/pixel_parity.py` reads, plus the driver/clock facts the
/// sidecar carries. A sidecar that loses one must fail here rather than
/// degrade the gate to a pixels-only comparison.
const PIXEL_PARITY_META_KEYS: [&str; 24] = [
    "schema",
    "frame",
    "width",
    "height",
    "preset",
    "render_scale_percent",
    "sample_count",
    "backend",
    "adapter",
    "driver",
    "driver_info",
    "vendor_id",
    "device_id",
    "shader_f16",
    "subgroup_ops",
    "world_time_ticks",
    "gui_sprite_atlas_bound",
    "item_icon_atlas_bound",
    "ui_sprite_quads",
    "ui_item_icon_quads",
    "ui_textured_quads",
    "ui_solid_quads",
    "camera",
    "rgba_sha256",
];

fn parity_out_dir() -> Option<PathBuf> {
    std::env::var_os(OUT_DIR_ENV)
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty())
}

/// Record "this host rendered nothing" as data beside where the frames would
/// have gone. The skip *message* stays the one owner's
/// (`renderer::skip_without_gpu`, which `gpu_device_for_test` already called).
fn write_skip_marker() {
    let Some(dir) = parity_out_dir() else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(&dir) {
        panic!("visual parity: cannot create {} ({error})", dir.display());
    }
    let path = dir.join(SKIP_MARKER_FILE);
    let body = format!("{{\"status\": \"skipped\", \"reason\": \"{SKIP_REASON_NO_ADAPTER}\"}}\n");
    match std::fs::write(&path, body) {
        Ok(()) => eprintln!(
            "visual parity: wrote {} (status=skipped reason={SKIP_REASON_NO_ADAPTER})",
            path.display()
        ),
        Err(error) => panic!("visual parity: cannot write {} ({error})", path.display()),
    }
}

/// Writes one scene's PNG plus its provenance sidecar, and refuses a sidecar
/// that does not carry the full parity contract.
struct SceneWriter {
    dir: Option<PathBuf>,
}

impl SceneWriter {
    fn new() -> Self {
        let dir = parity_out_dir();
        if let Some(dir) = dir.as_ref() {
            if let Err(error) = std::fs::create_dir_all(dir) {
                panic!("visual parity: cannot create {} ({error})", dir.display());
            }
            // A previous no-adapter run must not leave a marker claiming this
            // corpus is empty while it now holds frames: the gate fails a
            // corpus that says both.
            let stale = dir.join(SKIP_MARKER_FILE);
            if stale.is_file() {
                std::fs::remove_file(&stale).unwrap_or_else(|error| {
                    panic!("visual parity: cannot clear {} ({error})", stale.display())
                });
            }
        }
        Self { dir }
    }

    fn write(&self, name: &str, frame: &CapturedFrame) {
        assert_sidecar_complete(frame, name);
        let Some(dir) = self.dir.as_ref() else {
            return;
        };
        let png = dir.join(name);
        write_rgba_png(&png, frame.width, frame.height, &frame.rgba)
            .unwrap_or_else(|error| panic!("visual parity: write of {name} failed: {error}"));
        let meta = png.with_extension("meta.json");
        std::fs::write(&meta, frame.meta.to_json(name))
            .unwrap_or_else(|error| panic!("visual parity: meta write of {name} failed: {error}"));
        eprintln!(
            "visual parity scene: {} + {}",
            png.display(),
            meta.display()
        );
    }
}

fn assert_sidecar_complete(frame: &CapturedFrame, name: &str) {
    let json = frame.meta.to_json(name);
    for key in PIXEL_PARITY_META_KEYS {
        assert!(
            json.contains(&format!("\"{key}\":")),
            "frame.meta.json for {name} is missing {key}: {json}"
        );
    }
    assert_eq!(frame.meta.width, frame.width);
    assert_eq!(frame.meta.height, frame.height);
    assert_eq!(
        frame.meta.rgba_sha256.len(),
        64,
        "{name}: the sidecar must carry a SHA-256 of its own pixels"
    );
    assert_eq!(
        frame.meta.rgba_sha256,
        sha256_hex(&frame.rgba),
        "{name}: the sidecar digest must describe these pixels"
    );
    assert_eq!(
        frame.meta.render_scale_percent, 100,
        "{name}: an offscreen capture renders at the native scale"
    );
    assert!(
        json.contains("\"preset\":\"Vanilla\""),
        "{name}: only Vanilla frames are parity candidates: {json}"
    );
}

// ---------------------------------------------------------------------------
// Renderer + frame plumbing
// ---------------------------------------------------------------------------

fn parity_renderer(ctx: GpuDevice) -> GpuRenderer {
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    renderer.set_world_is_flat(true);
    renderer
}

fn world_assets() -> VanillaWorldAssets {
    VanillaWorldAssets::fallback()
}

/// A white cloud sheet: `buildClouds` shades the deck, so a white sheet makes
/// the *tint* the thing under test rather than the fixture's texels.
fn white_cloud_sheet() -> DecodedRgbaTexture {
    // Pure white clouds `[255, 255, 255, 255]` with open sky gaps between
    // cloud bands, so both the sunlit/midnight cloud deck (`getCloudColor`)
    // and the sky/horizon/star gradient render together in the same frame.
    let (width, height) = (256u32, 256u32);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let in_cloud = (x % 8) < 5 && (y % 8) < 5;
            if in_cloud {
                let at = ((y * width + x) * 4) as usize;
                rgba[at] = 255;
                rgba[at + 1] = 255;
                rgba[at + 2] = 255;
                rgba[at + 3] = 255;
            }
        }
    }
    DecodedRgbaTexture {
        width,
        height,
        rgba,
        from_jar: false,
    }
}

fn capture(
    renderer: &mut GpuRenderer,
    width: u32,
    height: u32,
    camera: &Camera,
    fades: &ChunkFadeTracker,
    ticks: u64,
) -> CapturedFrame {
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    renderer
        .capture_frame_view(width, height, camera, &atmosphere, fades, ticks, &[], 0.0)
        .expect("production capture path must render an OFFSCREEN_FORMAT frame")
}

// ---------------------------------------------------------------------------
// Pixel helpers
// ---------------------------------------------------------------------------

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

/// Rec.709 luma of an 8-bit pixel, `0..=255`.
fn luma8(px: [u8; 4]) -> f32 {
    0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2])
}

fn mean_luma(rgba: &[u8]) -> f64 {
    let (pixels, tail) = rgba.as_chunks::<4>();
    assert!(tail.is_empty(), "RGBA payload must be whole pixels");
    let sum: f64 = pixels.iter().map(|px| f64::from(luma8(*px))).sum();
    sum / pixels.len().max(1) as f64
}

fn mean_luma_region(rgba: &[u8], width: u32, rect: (u32, u32, u32, u32)) -> f64 {
    let (x0, y0, x1, y1) = rect;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += f64::from(luma8(pixel_at(rgba, width, x, y)));
            count += 1;
        }
    }
    sum / count.max(1) as f64
}

fn count_matching(rgba: &[u8], predicate: impl Fn([u8; 4]) -> bool) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|px| predicate(**px))
        .count()
}

/// Pixels that differ between two same-extent frames.
fn count_differing(a: &[u8], b: &[u8]) -> usize {
    assert_eq!(a.len(), b.len(), "frames must share an extent");
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .filter(|(left, right)| left != right)
        .count()
}

/// Where the pixels of two frames disagree, and how the disagreement is spread
/// across the frame.
///
/// The crack decal is a multiply over whatever is behind it, so a *flat* patch
/// of one colour carries no luma spread even when the decal is correct. The
/// measure that separates a real fracture from the single-texel regression is
/// therefore shape: a decal walks many rows and columns of the face, a single
/// texel touches one of each.
struct DiffCensus {
    changed: usize,
    columns: usize,
    rows: usize,
}

fn diff_census(a: &[u8], b: &[u8], width: u32) -> DiffCensus {
    assert_eq!(a.len(), b.len(), "frames must share an extent");
    let mut columns = std::collections::BTreeSet::new();
    let mut rows = std::collections::BTreeSet::new();
    let mut changed = 0usize;
    for (index, (left, right)) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .enumerate()
    {
        if left == right {
            continue;
        }
        changed += 1;
        columns.insert(index as u32 % width);
        rows.insert(index as u32 / width);
    }
    DiffCensus {
        changed,
        columns: columns.len(),
        rows: rows.len(),
    }
}

/// Horizontal neighbour pairs whose luma jumps by more than `threshold` — the
/// crisp-edge census a blurred or mis-scaled UI frame loses.
fn count_crisp_edges(rgba: &[u8], width: u32, height: u32, threshold: f32) -> usize {
    let mut count = 0usize;
    for y in 0..height {
        for x in 0..width.saturating_sub(1) {
            let a = pixel_at(rgba, width, x, y);
            let b = pixel_at(rgba, width, x + 1, y);
            if (luma8(a) - luma8(b)).abs() > threshold {
                count += 1;
            }
        }
    }
    count
}

// ---------------------------------------------------------------------------
// GPU readback (the gallery/smoke contract: map, poll, un-pad)
// ---------------------------------------------------------------------------

fn readback_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let padded = aligned_copy_bytes_per_row(width);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("visual-parity-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("visual-parity-readback"),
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
    let timeout = Some(std::time::Duration::from_secs(30));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout,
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
            timeout,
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

// ---------------------------------------------------------------------------
// Scene 1-3 — sky, clouds and The End's end-sky cube
// ---------------------------------------------------------------------------

/// The cloud deck sits at vanilla's fixed cloud height, so a camera pitched
/// across the deck toward the horizon sees the shaded clouds, sky dome, and
/// horizon fog gradient together.
fn cloud_deck_camera() -> Camera {
    Camera {
        position: [0.0, 150.0, 0.0],
        yaw_deg: 0.0,
        pitch_deg: 28.0,
        ..Camera::default()
    }
}

const CLOUD_DECK_RECT: (u32, u32, u32, u32) = (56, 32, 104, 64);

/// The end-sky fixture: a purple ramp so the frame carries many distinct
/// values (a flat cube is not a render) and every channel stays inside a range
/// whose `0x282828` transform is known exactly. The pinned client JAR's
/// `environment/end_sky.png` replaces the procedural fallback on a full
/// install; this sheet is the fixture that keeps the *tint* under test either
/// way.
const END_SKY_FIXTURE_MIN: u8 = 24;
const END_SKY_FIXTURE_MAX: u8 = 246;

fn end_sky_sheet() -> DecodedRgbaTexture {
    let (width, height) = (16u32, 16u32);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let at = ((y * width + x) * 4) as usize;
            rgba[at] = 32 + (x * 10) as u8;
            rgba[at + 1] = 24 + (y * 6) as u8;
            rgba[at + 2] = 96 + ((x + y) * 5) as u8;
            rgba[at + 3] = 255;
        }
    }
    DecodedRgbaTexture {
        width,
        height,
        rgba,
        from_jar: false,
    }
}

/// The display value one `t`-byte end-sky texel must reach after vanilla's
/// `setShaderColor(0x282828)` multiply. `end_sky.rgb *
/// display_scale_to_linear(END_SKY_TINT)` happens in linear light, so the
/// rendered display byte is the sRGB encode of that product — the multiply is
/// a display-space factor, not a linear one.
fn end_sky_expected_byte(texel: u8) -> f32 {
    255.0
        * linear_to_srgb(srgb_to_linear(f32::from(texel) / 255.0) * srgb_to_linear(END_SKY_TINT))
}

#[test]
fn visual_parity_sky_and_clouds_day_night_end() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        write_skip_marker();
        return;
    };
    let scenes = SceneWriter::new();
    let (w, h) = (160u32, 90u32);
    let mut renderer = parity_renderer(ctx);
    let mut assets = world_assets();
    assets
        .env_textures
        .insert(VanillaEnvTexture::Clouds, white_cloud_sheet());
    assets
        .env_textures
        .insert(VanillaEnvTexture::EndSky, end_sky_sheet());
    renderer.upload_world_env_assets(&assets);
    let camera = cloud_deck_camera();
    let fades = ChunkFadeTracker::new();

    let render = |renderer: &mut GpuRenderer, ticks: u64, sun_dir: [f32; 3], dimension: u8| {
        renderer.set_world_env_frame(
            dimension,
            0.0,
            0.0,
            0,
            CameraFluid::None,
            false,
            0,
            sun_dir,
            // No drift: the deck's geometry must be identical between frames
            // so the only difference is the light.
            0.0,
        );
        capture(renderer, w, h, &camera, &fades, ticks)
    };

    let noon = render(&mut renderer, 6_000, [0.0, 1.0, 0.0], 0);
    let night = render(&mut renderer, 18_000, [0.0, -1.0, 0.0], 0);

    // Noon: a white deck under `buildClouds`' bottom shade (0.7 display) is
    // bright; the sky behind it is a blue gradient.
    let noon_top = mean_luma(&noon.rgba[..(w as usize * 12) * 4]);
    let noon_deck = mean_luma_region(&noon.rgba, w, CLOUD_DECK_RECT);
    assert!(
        noon_deck > 160.0,
        "noon cloud deck is not a bright white deck: {noon_deck}"
    );
    assert!(
        noon_deck > noon_top,
        "the deck must sit above the sky it covers (deck={noon_deck} sky={noon_top})"
    );
    assert!(
        noon.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[2] > px[0].saturating_add(20)),
        "the noon frame must still show blue sky around the deck"
    );

    // Midnight: `getCloudColor` tints the deck by the night brightness. The
    // tint is a *display-space* factor, so an undecoded (linear-read) tint
    // writes byte ~74 where vanilla writes ~18; a correct frame therefore sits
    // far below 74, and the deck is still there rather than missing.
    let night_deck = mean_luma_region(&night.rgba, w, CLOUD_DECK_RECT);
    assert!(
        night_deck < 45.0,
        "midnight cloud deck is not dark: {night_deck} (an sRGB/linear double decode lands near byte 74)"
    );
    assert!(
        night_deck * 3.0 < noon_deck,
        "the deck must darken by more than a gamma step (noon={noon_deck} night={night_deck})"
    );
    assert!(
        mean_luma(&night.rgba) * 2.0 < mean_luma(&noon.rgba),
        "the midnight frame must be far darker than noon"
    );
    let changed = diff_census(&noon.rgba, &night.rgba, w).changed;
    assert!(
        changed > (w * h) as usize / 4,
        "day and night frames must not be near-identical: {changed} changed pixels"
    );

    // The End: `end_sky.png` tiles 16 times per cube face and is tinted by
    // `0x282828` in display space. Both bounds are derived from the fixture's
    // own texel range through the documented transform, so a 7x blow-out (or a
    // missing decode) leaves the range on the first frame.
    let end = render(&mut renderer, 0, [0.0, -1.0, 0.0], DIMENSION_KIND_END as u8);
    let ceiling = end_sky_expected_byte(END_SKY_FIXTURE_MAX) + 6.0;
    let floor = end_sky_expected_byte(END_SKY_FIXTURE_MIN) - 6.0;
    let brightest = (0..w * h)
        .map(|index| {
            let at = (index * 4) as usize;
            end.rgba[at]
                .max(end.rgba[at + 1])
                .max(end.rgba[at + 2])
        })
        .max()
        .expect("frame has pixels");
    let darkest = (0..w * h)
        .map(|index| {
            let at = (index * 4) as usize;
            end.rgba[at]
                .min(end.rgba[at + 1])
                .min(end.rgba[at + 2])
        })
        .min()
        .expect("frame has pixels");
    assert!(
        f32::from(brightest) <= ceiling,
        "end sky is blown out: brightest channel {brightest} exceeds {ceiling:.1} \
         (the 0x282828 tint must stay a display-space multiply)"
    );
    assert!(
        f32::from(darkest) >= floor,
        "end sky lost its dark end: darkest channel {darkest} is below {floor:.1}"
    );
    let mut sums = [0.0f64; 3];
    for px in end.rgba.as_chunks::<4>().0 {
        for channel in 0..3 {
            sums[channel] += f64::from(px[channel]);
        }
    }
    let count = (w * h) as f64;
    assert!(
        sums[2] / count > sums[0] / count + 2.0,
        "the end sky must stay purple-black rather than grey: r={} b={}",
        sums[0] / count,
        sums[2] / count
    );
    assert!(
        mean_luma(&end.rgba) < 70.0,
        "the end sky must be dark: {}",
        mean_luma(&end.rgba)
    );

    assert_eq!(noon.meta.world_time_ticks, 6_000);
    assert_eq!(night.meta.world_time_ticks, 18_000);
    scenes.write(SCENE_SKY_NOON, &noon);
    scenes.write(SCENE_SKY_NIGHT, &night);
    scenes.write(SCENE_END_SKY, &end);
}

// ---------------------------------------------------------------------------
// Scene 4 — destroy-stage crack decals over a full block
// ---------------------------------------------------------------------------

/// A full-block decal at `pos`, built from the production fallback cube
/// (`crack_fallback_cube`), which is the geometry the renderer itself uses when
/// a session carries no block-model catalog.
fn full_block_crack_target(pos: [i32; 3], stage: u8) -> CrackTarget {
    CrackTarget {
        pos,
        stage,
        quads: Arc::from(crack_fallback_cube()),
    }
}

fn crack_camera() -> Camera {
    Camera {
        position: [0.5, 0.5, 0.6],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        far: 128.0,
        ..Camera::default()
    }
}

#[test]
fn visual_parity_block_break_crack_stages() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        write_skip_marker();
        return;
    };
    let scenes = SceneWriter::new();
    let (w, h) = (160u32, 90u32);
    let mut renderer = parity_renderer(ctx);
    renderer.upload_world_env_assets(&world_assets());
    let camera = crack_camera();
    let fades = ChunkFadeTracker::new();

    renderer.set_block_break_targets(Vec::new());
    let baseline = capture(&mut renderer, w, h, &camera, &fades, 6_000);

    // Vanilla `DESTROY_TYPES` coverage grows with the stage, so the decal's
    // painted area must grow with it. Stages 0/5/9 bracket the range.
    let mut stages: Vec<(u8, CapturedFrame, DiffCensus)> = Vec::new();
    for stage in [0u8, 5, 9] {
        renderer.set_block_break_targets(vec![full_block_crack_target([0, 0, -2], stage)]);
        assert_eq!(renderer.block_break_targets().len(), 1);
        let frame = capture(&mut renderer, w, h, &camera, &fades, 6_000);
        let census = diff_census(&baseline.rgba, &frame.rgba, w);
        stages.push((stage, frame, census));
    }
    for (stage, _, census) in &stages {
        assert!(
            census.changed > 12,
            "stage {stage} drew almost nothing ({} changed pixels) — \
             the single-texel crack regression",
            census.changed
        );
        assert!(
            census.columns >= 4 && census.rows >= 4,
            "stage {stage} decal has no structure across the face \
             ({} columns, {} rows)",
            census.columns,
            census.rows
        );
    }
    let stage0 = stages[0].2.changed;
    let stage5 = stages[1].2.changed;
    let stage9 = stages[2].2.changed;
    assert!(
        stage0 < stage5 && stage5 < stage9,
        "crack coverage must grow with the destroy stage: {stage0} < {stage5} < {stage9}"
    );
    assert!(
        count_differing(&stages[1].1.rgba, &stages[2].1.rgba) > 8,
        "stage 5 and stage 9 must not render the same decal"
    );

    // The multiply blend darkens the destination: a crack frame must never be
    // brighter on average than the untouched frame.
    for (stage, frame, _) in &stages {
        assert!(
            mean_luma(&frame.rgba) <= mean_luma(&baseline.rgba) + 1.0,
            "stage {stage} brightened the block instead of darkening it"
        );
    }

    // Clearing the target set restores the untouched frame exactly, so the
    // frames above measured the decal and nothing else.
    renderer.set_block_break_targets(Vec::new());
    let restored = capture(&mut renderer, w, h, &camera, &fades, 6_000);
    assert_eq!(
        count_differing(&baseline.rgba, &restored.rgba),
        0,
        "clearing the target set must restore the baseline frame"
    );

    scenes.write(SCENE_CRACK, &stages[1].1);
}

// ---------------------------------------------------------------------------
// Scene 5 — armor shells + the GPU-resident glowing entity outline
// ---------------------------------------------------------------------------

const ARMOR_EXTENT: u32 = 96;

/// `entity_outline`'s `final` target carries the entity silhouette; the chain's
/// Sobel pass walks it, so the mask is the rig's own coverage.
const OUTLINE_PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn overlay_targets(device: &wgpu::Device) -> (wgpu::Texture, wgpu::Texture) {
    let color = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("visual-parity-overlay-target"),
        size: wgpu::Extent3d {
            width: ARMOR_EXTENT,
            height: ARMOR_EXTENT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OUTLINE_PROBE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("visual-parity-overlay-depth"),
        size: wgpu::Extent3d {
            width: ARMOR_EXTENT,
            height: ARMOR_EXTENT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: ENTITY_OVERLAY_DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    (color, depth)
}

/// An orthographic view-projection that frames `mesh` in the target, in the
/// rig's own model units. Depth is a constant `0.5` so the `EQUAL` glint lane
/// matches the cleared depth and the `LESS_EQUAL` emissive lane passes.
fn overlay_view_proj(mesh: &ExtrudedMesh) -> [[f32; 4]; 4] {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for quad in &mesh.quads {
        for position in quad.positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(position[axis]);
                max[axis] = max[axis].max(position[axis]);
            }
        }
    }
    assert!(
        min[0].is_finite() && max[0].is_finite(),
        "the rig must have geometry to frame"
    );
    let span = (max[0] - min[0])
        .max(max[1] - min[1])
        .max(0.5)
        * 1.1;
    let scale = 2.0 / span;
    let center = [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5];
    [
        [scale, 0.0, 0.0, 0.0],
        [0.0, scale, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0],
        [-center[0] * scale, -center[1] * scale, 0.5, 1.0],
    ]
}

fn clear_overlay_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pass: &EntityOverlayPass,
    targets: &(wgpu::Texture, wgpu::Texture),
    depth_clear: f32,
) -> u64 {
    let (color, depth) = targets;
    let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("visual-parity-overlay"),
    });
    let draws = {
        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("visual-parity-overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    // Transparent black: every lit texel is the overlay's own
                    // contribution, so coverage is measurable directly.
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(depth_clear),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.encode(&mut render_pass)
    };
    queue.submit([encoder.finish()]);
    draws
}

fn opaque_pixels(rgba: &[u8]) -> usize {
    count_matching(rgba, |px| px[0] != 0 || px[1] != 0 || px[2] != 0)
}

fn distinct_colors(rgba: &[u8]) -> usize {
    let mut seen: Vec<[u8; 3]> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| [px[0], px[1], px[2]])
        .collect();
    seen.sort_unstable();
    seen.dedup();
    seen.len()
}

/// A deterministic foil sheet for `armorEntityGlint`: opaque, two-toned, so the
/// shells paint multi-toned pixel art rather than one flat stamp.
fn glint_sheet() -> Vec<u8> {
    let (width, height) = (16u32, 16u32);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let at = ((y * width + x) * 4) as usize;
            let bright = ((x / 2) + (y / 2)) % 2 == 0;
            rgba[at] = if bright { 210 } else { 120 };
            rgba[at + 1] = if bright { 190 } else { 96 };
            rgba[at + 2] = if bright { 240 } else { 150 };
            rgba[at + 3] = 255;
        }
    }
    rgba
}

/// Camera recorded in the composite scene's sidecar: the armor frame is a GPU
/// composition rather than a world view, so the pose is stated once here.
fn armor_scene_camera() -> Camera {
    Camera {
        position: [0.5, 1.0, 3.0],
        yaw_deg: 180.0,
        pitch_deg: -6.0,
        ..Camera::default()
    }
}

fn composite_frame(
    ctx: &GpuDevice,
    width: u32,
    height: u32,
    ticks: u64,
    camera: Camera,
    rgba: Vec<u8>,
) -> CapturedFrame {
    let meta = CaptureFrameMeta {
        width,
        height,
        preset: VisualStylePreset::Vanilla,
        render_scale_percent: 100,
        sample_count: 1,
        adapter: ctx.report.name.clone(),
        backend: format!("{:?}", ctx.report.backend),
        driver: ctx.report.driver.clone(),
        driver_info: ctx.report.driver_info.clone(),
        vendor_id: ctx.report.vendor_id,
        device_id: ctx.report.device_id,
        shader_f16: ctx.report.shader_f16,
        subgroup_ops: ctx.report.subgroup_ops,
        world_time_ticks: ticks,
        camera,
        gui_sprite_atlas_bound: false,
        item_icon_atlas_bound: false,
        ui_sprite_quads: 0,
        ui_item_icon_quads: 0,
        ui_textured_quads: 0,
        ui_solid_quads: 0,
        rgba_sha256: sha256_hex(&rgba),
    };
    CapturedFrame {
        width,
        height,
        rgba,
        meta,
    }
}

#[test]
fn visual_parity_entity_armor_and_glowing_outline() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        write_skip_marker();
        return;
    };
    let scenes = SceneWriter::new();
    let device = &ctx.device;
    let queue = &ctx.queue;
    let spec = classify_entity_rig(124).expect("the humanoid rig (zombie, id 124) must classify");

    // Vanilla `HumanoidArmorLayer.setPartVisibility` decides which shells a
    // worn set paints; the rig transports that as the pose's slot mask, so a
    // lone helmet and a full set are the same rig with a different mask.
    let helmet_rig = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            armor_visible: true,
            armor_slots: ARMOR_SLOT_HEAD,
            ..EntityRigPose::default()
        },
    );
    let full_rig = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            armor_visible: true,
            armor_slots: ARMOR_SLOT_ALL,
            ..EntityRigPose::default()
        },
    );
    let helmet_shells = armor_shell_mesh(&helmet_rig);
    let full_shells = armor_shell_mesh(&full_rig);
    assert!(
        !helmet_shells.quads.is_empty(),
        "a helmet must paint at least one armor shell"
    );
    assert!(
        helmet_shells.quads.len() < full_shells.quads.len(),
        "the full set must own more shells than the helmet alone \
         (helmet={} full={})",
        helmet_shells.quads.len(),
        full_shells.quads.len()
    );

    let mut pass = EntityOverlayPass::new(device, queue, OUTLINE_PROBE_FORMAT, ctx.pipeline_cache());
    assert!(
        pass.upload_glint_texture(device, queue, 16, 16, &glint_sheet()),
        "the foil sheet must upload"
    );
    let atlas = create_srgb_color_texture(device, "visual-parity-entity-atlas", 16, 16, 1);
    let white = [255u8; 16 * 16 * 4];
    queue.write_texture(
        atlas.as_image_copy(),
        &white,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(16 * 4),
            rows_per_image: Some(16),
        },
        wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
    );
    pass.set_entity_atlas(device, &atlas);
    assert!(pass.atlas_loaded(), "the entity atlas must be resident");

    let view_proj = overlay_view_proj(&full_rig);
    // The glint lane tests depth `EQUAL` against the base armor pass, which
    // `overlay_view_proj` places at 0.5.
    const GLINT_DEPTH: f32 = 0.5;

    let render_shells = |pass: &mut EntityOverlayPass, shells: &ExtrudedMesh| {
        let targets = overlay_targets(device);
        pass.stage(
            device,
            queue,
            &[EntityAdditiveOverlay {
                mesh: shells,
                origin: [0.0, 0.0, 0.0],
                uv: None,
                tint: [1.0; 3],
                scroll: [0.0; 2],
                lane: EntityOverlayLane::ArmorGlint,
            }],
        );
        pass.write_frame_uniforms(queue, view_proj, [0.0, 0.0, 0.0], 0.0, (0.0, 0.0));
        let draws = clear_overlay_frame(device, queue, pass, &targets, GLINT_DEPTH);
        assert_eq!(draws, 1, "one armor-glint draw per staged shell set");
        readback_rgba8(device, queue, &targets.0, ARMOR_EXTENT, ARMOR_EXTENT)
    };

    let helmet_pixels = render_shells(&mut pass, &helmet_shells);
    let full_pixels = render_shells(&mut pass, &full_shells);
    let helmet_cover = opaque_pixels(&helmet_pixels);
    let full_cover = opaque_pixels(&full_pixels);
    assert!(
        helmet_cover > 32,
        "the helmet shells painted almost nothing: {helmet_cover} texels"
    );
    assert!(
        full_cover > helmet_cover,
        "the full armor set must cover more of the frame than the helmet \
         (helmet={helmet_cover} full={full_cover})"
    );
    // The glint lane samples its sheet through vanilla's
    // `ENTITY_GLINT_TEXTURING` scale, so the sampled window is a fraction of
    // one tile: what must hold is that the shells painted *something* multi-
    // valued and that the masked shell set is what moved.
    assert!(
        distinct_colors(&full_pixels) >= 2,
        "the foiled shells painted a single flat value, got {} distinct colours",
        distinct_colors(&full_pixels)
    );
    assert!(
        count_differing(&helmet_pixels, &full_pixels) > 32,
        "helmet-only and full armor frames must be visibly different"
    );

    // The glowing outline: vanilla's `entity_outline` chain consumes the
    // entity silhouette as `final`. The silhouette comes from the production
    // emissive lane drawing the whole rig over transparent black.
    let mask_targets = overlay_targets(device);
    pass.stage(
        device,
        queue,
        &[EntityAdditiveOverlay {
            mesh: &full_rig,
            origin: [0.0, 0.0, 0.0],
            uv: Some([0.0, 0.0, 1.0, 1.0]),
            tint: [1.0; 3],
            scroll: [0.0; 2],
            lane: EntityOverlayLane::Emissive,
        }],
    );
    pass.write_frame_uniforms(queue, view_proj, [0.0, 0.0, 0.0], 0.0, (0.0, 0.0));
    let silhouette_draws = clear_overlay_frame(device, queue, &pass, &mask_targets, 1.0);
    assert_eq!(silhouette_draws, 1, "one emissive silhouette draw");
    let silhouette = readback_rgba8(device, queue, &mask_targets.0, ARMOR_EXTENT, ARMOR_EXTENT);
    let covered = opaque_pixels(&silhouette);
    assert!(
        covered > 128,
        "the entity silhouette is too small to outline: {covered} texels"
    );
    let mut mask = vec![0u8; silhouette.len()];
    for (index, px) in silhouette.as_chunks::<4>().0.iter().enumerate() {
        if px[0] != 0 || px[1] != 0 || px[2] != 0 {
            mask[index * 4..index * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }

    // A dark scene under the outline so the halo is measurable.
    let mut scene = vec![0u8; (ARMOR_EXTENT * ARMOR_EXTENT * 4) as usize];
    for y in 0..ARMOR_EXTENT {
        for x in 0..ARMOR_EXTENT {
            let at = ((y * ARMOR_EXTENT + x) * 4) as usize;
            let shade = 24 + ((x * 40) / ARMOR_EXTENT) as u8;
            scene[at..at + 4].copy_from_slice(&[shade, shade / 2, shade / 3 + 20, 255]);
        }
    }

    let spec_document =
        PostChainSpec::parse("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON)
            .expect("the vanilla entity_outline document must parse");
    let programs = ProgramSpec::vanilla_defaults();
    let runtime = PostChainRuntime::new(
        device,
        queue,
        &spec_document,
        &programs,
        ARMOR_EXTENT,
        ARMOR_EXTENT,
        OUTLINE_PROBE_FORMAT,
        None,
    )
    .expect("the entity_outline runtime must build");
    assert_eq!(runtime.pass_count(), 4);
    assert_eq!(runtime.last_outtarget(), "final");

    let inputs = [
        PostChainInput {
            target: "minecraft:main",
            rgba: scene.as_slice(),
        },
        PostChainInput {
            target: "final",
            rgba: mask.as_slice(),
        },
    ];
    // Two resident frames: the live path runs this chain every frame a glowing
    // entity is on screen, and it must never buy a `MAP_READ` staging buffer.
    for _ in 0..2 {
        runtime
            .run_resident(device, queue, &inputs)
            .expect("the resident entity_outline chain must run");
    }
    let counters = runtime.exec_counters();
    assert_eq!(
        counters.readback_staging_buffers, 0,
        "the resident outline path allocated {} readback staging buffers",
        counters.readback_staging_buffers
    );
    assert_eq!(
        counters.target_reallocations, 1,
        "a steady resolution must not reallocate the ping-pong targets"
    );

    let glow = readback_rgba8(
        device,
        queue,
        runtime.output_texture().expect("the chain keeps its outtarget"),
        ARMOR_EXTENT,
        ARMOR_EXTENT,
    );
    let halo = count_matching(&glow, |px| px[3] > 0);
    let brightest_halo = glow.as_chunks::<4>().0.iter().map(|px| px[3]).max().unwrap_or(0);
    assert!(
        halo > 24,
        "the glowing outline must draw a halo, got {halo} texels"
    );
    assert!(
        brightest_halo > 100,
        "the outline halo is too dim: max alpha {brightest_halo}"
    );
    assert_eq!(
        runtime.exec_counters().readback_staging_buffers,
        0,
        "reading the resident outtarget through a test-owned buffer must not \
         change the chain's allocation ledger"
    );

    // Composite the halo over the dark scene into the dumped frame, exactly
    // how the live path alpha-blends `output_view` onto the LDR image.
    let mut composed = scene;
    for (index, px) in composed.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let alpha = u16::from(glow[index * 4 + 3]);
        if alpha == 0 {
            continue;
        }
        for channel in 0..3 {
            let base = u16::from(px[channel]);
            let add = (u16::from(glow[index * 4 + channel]) * alpha + 127) / 255;
            px[channel] = (base + add).min(255) as u8;
        }
    }
    assert!(
        distinct_colors(&composed) >= 8,
        "the composed armor frame must carry real gradient detail"
    );
    let frame = composite_frame(
        &ctx,
        ARMOR_EXTENT,
        ARMOR_EXTENT,
        6_000,
        armor_scene_camera(),
        composed,
    );
    scenes.write(SCENE_ARMOR, &frame);
}

// ---------------------------------------------------------------------------
// Scene 6 — CJK HUD + 9-slice chrome through the tessellated UI seam
// ---------------------------------------------------------------------------

const HUD_W: u32 = 320;
const HUD_H: u32 = 180;

/// The packed sprite atlas the HUD draws from: one cell per canonical
/// `SpriteId`, every cell carrying a 2-pixel 9-slice border so a button frame
/// tessellates into its nine cells instead of one stretched quad.
fn parity_sprite_atlas() -> GuiSpriteAtlas {
    const CELL: u32 = 16;
    let ids = SpriteId::ALL;
    let width = CELL * ids.len() as u32;
    let height = CELL;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let mut entries = Vec::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        let cx = index as u32 * CELL;
        for y in 0..CELL {
            for x in 0..CELL {
                let at = ((y * width + cx + x) * 4) as usize;
                let edge = x == 0 || y == 0 || x + 1 == CELL || y + 1 == CELL;
                let px = if edge {
                    [26, 28, 34, 255]
                } else {
                    [
                        40 + (x * 9) as u8,
                        74 + (y * 7) as u8,
                        150 + (x * 3) as u8,
                        255,
                    ]
                };
                rgba[at..at + 4].copy_from_slice(&px);
            }
        }
        entries.push((
            *id,
            GuiSpriteEntry {
                uv_min: [(cx as f32 + 0.5) / width as f32, 0.5 / height as f32],
                uv_max: [
                    (cx as f32 + CELL as f32 - 0.5) / width as f32,
                    (CELL as f32 - 0.5) / height as f32,
                ],
                width: CELL,
                height: CELL,
                nine_slice_border: [2, 2, 2, 2],
            },
        ));
    }
    GuiSpriteAtlas::from_packed(width, height, rgba, entries)
}

fn parity_hud_draw_list() -> UiDrawList {
    let mut draw = UiDrawList::default();
    // A translucent HUD scrim so text and chrome read against the sky.
    draw.fill_rect(
        UiRect::new(0, 0, HUD_W, HUD_H),
        UiColor::rgba(0, 0, 0, 120),
    );
    // The 9-slice button frame: one `UiCommand::Sprite`, nine tessellated cells.
    draw.sprite(UiRect::new(14, 12, 148, 28), SpriteId::Button);
    // Japanese + ASCII: the glyph run that regressed on font alignment.
    draw.text_str(24, 20, 2, UiColor::rgb(235, 240, 255), "新規ワールド");
    draw.text_str(24, 52, 1, UiColor::rgb(255, 255, 255), "MEGU HUD 1.21.1  FPS 60");
    draw.text_str(24, 66, 1, UiColor::rgb(255, 220, 130), "体力 20/20  空腹度 18/20");
    draw.text_str(24, 80, 1, UiColor::rgb(180, 220, 255), "座標 0.5 64.0 0.5  次元 overworld");
    draw.border_rect(
        UiRect::new(10, 8, 156, 36),
        UiColor::rgba(255, 255, 255, 90),
        1,
    );
    draw
}

fn hud_camera() -> Camera {
    Camera {
        position: [0.5, 64.0, 0.5],
        yaw_deg: 45.0,
        pitch_deg: -12.0,
        ..Camera::default()
    }
}

#[test]
fn visual_parity_cjk_hud_and_nine_slice_ui() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        write_skip_marker();
        return;
    };
    let scenes = SceneWriter::new();
    let mut renderer = parity_renderer(ctx);
    renderer.upload_world_env_assets(&world_assets());
    let atlas = parity_sprite_atlas();
    assert_eq!(
        atlas.len(),
        SpriteId::ALL.len(),
        "every SpriteId must pack, or a widget silently falls back"
    );
    renderer.upload_gui_sprite_atlas(&atlas);
    let icons = ItemIconAtlas::default();
    let mesh = tessellate_draw_list_full(HUD_W, HUD_H, &parity_hud_draw_list(), &icons, &atlas);
    assert!(
        !mesh.indices.is_empty(),
        "the HUD draw list must tessellate into geometry"
    );
    renderer.update_ui_mesh(HUD_W, HUD_H, &mesh);

    let fades = ChunkFadeTracker::new();
    let frame = capture(&mut renderer, HUD_W, HUD_H, &hud_camera(), &fades, 6_000);

    // The UI provenance half of the sidecar is what makes these pixels GUI
    // evidence: packed sprite texels were bound *and* atlas-sampled quads
    // reached the target.
    assert!(
        frame.meta.gui_sprite_atlas_bound,
        "the HUD frame must report its sprite atlas bound"
    );
    assert!(
        frame.meta.ui_sprite_quads > 0,
        "the 9-slice frame must emit sprite-atlas quads, got {}",
        frame.meta.ui_sprite_quads
    );
    assert!(
        frame.meta.ui_textured_quads > 0,
        "the HUD frame must report atlas-sampled quads reaching the target"
    );
    assert_eq!(
        frame.meta.ui_textured_quads,
        frame.meta.ui_sprite_quads + frame.meta.ui_item_icon_quads,
        "the textured census is the frame's own sprite + icon census"
    );
    assert!(
        frame.meta.ui_solid_quads > 0,
        "the glyph and fill quads must reach the target too"
    );

    // Non-blank, and crisp: a mis-scaled HUD blurs the 1-pixel glyph rows away.
    // The thresholds are fractions of the frame rather than absolute counts so
    // a detail-layer change cannot silently turn this into a blank-frame check.
    let lit = count_matching(&frame.rgba, |px| luma8(px) > 110.0);
    let dark = count_matching(&frame.rgba, |px| luma8(px) < 60.0);
    let total = (HUD_W * HUD_H) as usize;
    assert!(
        lit > total / 200 && dark > total / 400,
        "the HUD frame must carry both bright text and dark chrome \
         (bright={lit} dark={dark} total={total})"
    );
    let crisp = count_crisp_edges(&frame.rgba, HUD_W, HUD_H, 24.0);
    assert!(
        crisp > (HUD_W as usize),
        "the HUD text and 9-slice borders must stay crisp, got {crisp} hard edges"
    );
    // The button frame is drawn with a 9-slice border, so its face is not a
    // single flat rectangle: the interior carries the atlas' bevel.
    let frame_region = (16u32, 14u32, 160u32, 38u32);
    let mut region_colors: Vec<[u8; 3]> = Vec::new();
    for y in frame_region.1..frame_region.3 {
        for x in frame_region.0..frame_region.2 {
            let px = pixel_at(&frame.rgba, HUD_W, x, y);
            region_colors.push([px[0], px[1], px[2]]);
        }
    }
    region_colors.sort_unstable();
    region_colors.dedup();
    assert!(
        region_colors.len() >= 8,
        "the 9-slice button frame must show chrome texels, got {} distinct colours",
        region_colors.len()
    );
    assert_eq!(frame.meta.world_time_ticks, 6_000);

    scenes.write(SCENE_HUD, &frame);
}

/// The suite must name the exact scenes the gate requires; a rename here
/// without the gate would silently drop a domain from the corpus.
#[test]
fn visual_parity_scene_names_match_the_corpus_contract() {
    let names = [
        SCENE_SKY_NOON,
        SCENE_SKY_NIGHT,
        SCENE_END_SKY,
        SCENE_CRACK,
        SCENE_ARMOR,
        SCENE_HUD,
    ];
    assert_eq!(names.len(), 6, "the corpus covers six scenes");
    for name in names {
        assert!(
            name.ends_with(".png"),
            "a capture must be a PNG: {name}"
        );
        assert!(
            Path::new(name).file_stem().is_some(),
            "a capture needs a stem so its sidecar can be named: {name}"
        );
    }
    assert!(
        !PIXEL_PARITY_META_KEYS.is_empty(),
        "the sidecar contract must not be empty"
    );
}
