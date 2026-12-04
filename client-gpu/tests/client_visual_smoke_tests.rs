// SPDX-License-Identifier: LGPL-3.0-or-later
//! CLIENT-VISUAL-SMOKE lane: cross-cutting client visual/interaction smoke
//! scenes that run without a human watching.
//!
//! beta.3 shipped with visual/interaction defect classes that no gate caught:
//! garbled glyphs, one-chunk rendering, an invisible player, a mirrored hand,
//! and no sprint. Each scene below drives the *production* seams a windowed
//! frame uses and asserts a structural invariant a regression cannot fake:
//!
//! * `visual_smoke_title_text_glyphs` — the title screen's retained UI
//!   tessellation must sample the font atlas with real ink. A blank or
//!   mismatched atlas turns every text quad into solid quads, so the check
//!   counts distinct atlas-sampling glyph cells and verifies each one covers
//!   atlas texels with alpha > 0. The same mesh is then uploaded through
//!   `GpuRenderer::update_ui_mesh_parts` and captured via
//!   `GpuRenderer::capture_frame_view` (the exact window render path), which
//!   must come back non-blank with rendered contrast.
//! * `visual_smoke_multi_chunk_world` — a 3×3 stone-chunk world must mesh all
//!   nine sections (`packed_meshes`), admit them to the GPU
//!   (`live_section_count`), and rasterize terrain over several screen
//!   regions. A "one-chunk" regression fails at least two of the three
//!   checks.
//! * `visual_smoke_third_person_player` — the protocol-767 player rig
//!   (`entity_type_id == 128`) must tessellate into a real mesh, and staging
//!   it through `set_entity_and_ber_meshes_textured` (the production entity
//!   seam) must change rendered pixels where the camera looks.
//! * `visual_smoke_first_person_hand` — the off-hand pass must mirror the
//!   main hand across screen centre. Geometry-level the two builders must
//!   produce X-negated vertex sets; pixel-level the off-hand-only frame's
//!   changed-pixel centroid must sit left of the main-hand-only centroid.
//! * `visual_smoke_sprint_state_machine` — sprint input must move the local
//!   player measurably faster than walk input through
//!   `LiveSession::step_local_player_physics`, the same kernel the window
//!   feeds from `move_input`.
//!
//! Every scene writes a JSON fragment to `$MEGU_VISUAL_SMOKE_REPORT/<scene>.json`
//! only after all of its assertions pass, so `tools/client_visual_smoke.py`
//! can validate the whole suite fail-closed: a skipped or crashed scene
//! leaves no fragment and the validator reports it missing. GPU scenes use
//! `gpu_device_for_test`, the only skip owner `tools/gpu_skip_audit.py`
//! accepts; with `MEGU_REQUIRE_GPU=1` a missing adapter panics instead of
//! skipping.

use std::collections::BTreeSet;
use std::path::PathBuf;

use megu_client::protocol::{decode_chunk_packet, ClientPlayEvent, PlayEvent, TeleportSync};
use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::live_session::{LiveSession, SessionStatus};
use megu_client_gpu::renderer::{
    gpu_device_for_test, CaptureFrameMeta, FirstPersonUseKind, FirstPersonViewmodel, GpuRenderer,
    TexturedEntityBerMesh, OFFSCREEN_FORMAT,
};
use megu_client_gpu::viewmodel_pass::{
    build_offhand_viewmodel_geometry, build_viewmodel_geometry, ViewmodelVertex,
    VIEWMODEL_MAX_INDICES, VIEWMODEL_MAX_VERTICES,
};
use megu_client_gpu::Camera;
use megu_client_mesh::entity_rig::{
    build_entity_rig_mesh_with_pose, classify_entity_rig, EntityRigPose,
};
use megu_client_mesh::RenderBackendPreference;
use megu_core::rev::{UiLayer, UiLayerBus};
use megu_ui::draw::{
    font_atlas, GuiSpriteAtlas, ItemIconAtlas, UiDrawList, UiVertex, ATLAS_COLS, GLYPH_SIZE,
    WHITE_TILE_INDEX,
};
use megu_ui::retained_cache::UiRetainedCache;
use megu_ui::state::{Screen, UiState};

// ---------------------------------------------------------------------------
// Report fragments — the contract tools/client_visual_smoke.py validates.
// ---------------------------------------------------------------------------

const SCENE_SCHEMA: &str = "megu-visual-smoke-scene/1";

fn report_dir() -> Option<PathBuf> {
    std::env::var_os("MEGU_VISUAL_SMOKE_REPORT").map(PathBuf::from)
}

/// Write `<scene>.json` into the report dir. Numeric metrics only — the
/// Python validator rejects non-finite or non-numeric values. `adapter`
/// names the GPU the scene proved on so the validator can reject software
/// rasterisers posing as hardware evidence.
fn report_scene(scene: &str, metrics: &[(&str, f64)], adapter: Option<&str>) {
    let Some(dir) = report_dir() else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("create MEGU_VISUAL_SMOKE_REPORT dir");
    let mut body = String::from("{\"schema\":\"");
    body.push_str(SCENE_SCHEMA);
    body.push_str("\",\"scene\":\"");
    body.push_str(scene);
    body.push_str("\",\"status\":\"pass\"");
    if let Some(adapter) = adapter {
        body.push_str(",\"adapter\":\"");
        for ch in adapter.chars() {
            match ch {
                '"' => body.push_str("\\\""),
                '\\' => body.push_str("\\\\"),
                c if (c as u32) < 0x20 => {
                    body.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => body.push(c),
            }
        }
        body.push('"');
    }
    body.push_str(",\"metrics\":{");
    for (index, (key, value)) in metrics.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        assert!(
            value.is_finite(),
            "report metric {key} must be finite, got {value}"
        );
        body.push('"');
        body.push_str(key);
        body.push_str("\":");
        body.push_str(&format!("{value}"));
    }
    body.push_str("}}");
    std::fs::write(dir.join(format!("{scene}.json")), body)
        .expect("write visual smoke scene report");
}

// ---------------------------------------------------------------------------
// Shared fixtures (mirrors opt_wiring_perf_tests.rs — the proven
// Protocol-767 chunk decode path).
// ---------------------------------------------------------------------------

fn varint(bytes: &mut Vec<u8>, mut value: u32) {
    loop {
        let part = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(part | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

/// Protocol 767 `level_chunk_with_light` body, dimension -64..320 (24
/// sections). Section index 4 covers world y 0..16 — a single solid-stone
/// section surrounded by air.
fn chunk_body(cx: i32, cz: i32, stone_section: i32) -> Vec<u8> {
    let mut sections = Vec::new();
    for section in 0..24 {
        let filled = section == stone_section;
        sections.extend_from_slice(&(if filled { 4096i16 } else { 0 }).to_be_bytes());
        sections.push(0); // single-valued block palette
        varint(&mut sections, if filled { 1 } else { 0 });
        varint(&mut sections, 0); // no packed block values
        sections.push(0); // single-valued biome palette
        varint(&mut sections, 0);
        varint(&mut sections, 0);
    }
    let mut body = Vec::new();
    body.extend_from_slice(&cx.to_be_bytes());
    body.extend_from_slice(&cz.to_be_bytes());
    body.extend_from_slice(&[10, 0]); // empty unnamed heightmap compound
    varint(&mut body, sections.len() as u32);
    body.extend_from_slice(&sections);
    for _ in 0..7 {
        varint(&mut body, 0); // block entities, light masks and arrays
    }
    body
}

/// Ingest one stone-section chunk per `(cx, cz)` and rebuild every pending
/// mesh so `world.packed_meshes()` is populated.
fn session_with_stone_chunks_at(chunks: &[(i32, i32)], feet: [f64; 3]) -> LiveSession {
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: feet[0],
        y: feet[1],
        z: feet[2],
        yaw: 0.0,
        pitch: -20.0,
        flags: 0,
        teleport_id: 1,
    })))
    .unwrap();
    for &(cx, cz) in chunks {
        let chunk =
            decode_chunk_packet(&chunk_body(cx, cz, 4), 24, 64).expect("decoded real chunk");
        live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(chunk))))
            .unwrap();
    }
    for _ in 0..16 {
        if live.world.pending_mesh_sections() == 0 {
            break;
        }
        live.world
            .rebuild_dirty_bounded(256, [feet[0] as f32, feet[1] as f32, feet[2] as f32])
            .expect("mesh rebuild");
    }
    assert_eq!(live.world.pending_mesh_sections(), 0);
    live
}

fn stone_chunk_grid(radius: i32) -> Vec<(i32, i32)> {
    let mut chunks = Vec::new();
    for cx in -radius..=radius {
        for cz in -radius..=radius {
            chunks.push((cx, cz));
        }
    }
    chunks
}

// ---------------------------------------------------------------------------
// Frame-analysis helpers shared by the capture scenes. `rgba` is the
// tightly packed `width * height * 4` RGBA8 payload `CapturedFrame` carries.
// ---------------------------------------------------------------------------

fn pixel_at(rgba: &[u8], index: usize) -> [u8; 4] {
    let base = index * 4;
    [rgba[base], rgba[base + 1], rgba[base + 2], rgba[base + 3]]
}

fn luma(px: [u8; 4]) -> u32 {
    (u32::from(px[0]) * 299 + u32::from(px[1]) * 587 + u32::from(px[2]) * 114) / 1000
}

fn pixels_differ(pa: [u8; 4], pb: [u8; 4], tol: u8) -> bool {
    pa[0].abs_diff(pb[0]) > tol
        || pa[1].abs_diff(pb[1]) > tol
        || pa[2].abs_diff(pb[2]) > tol
        || pa[3].abs_diff(pb[3]) > tol
}

/// Pixels differing from a baseline frame by more than `tol` per channel.
fn count_differing(a: &[u8], b: &[u8], tol: u8) -> usize {
    (0..a.len() / 4)
        .filter(|&i| pixels_differ(pixel_at(a, i), pixel_at(b, i), tol))
        .count()
}

/// Count of 3×3 screen regions containing at least `min_px` differing
/// pixels — the "is the terrain spread across the view" check that a
/// one-chunk render cannot satisfy.
fn differing_regions(a: &[u8], b: &[u8], width: u32, height: u32, tol: u8, min_px: usize) -> usize {
    let mut regions = [0usize; 9];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let index = y * width as usize + x;
            if pixels_differ(pixel_at(a, index), pixel_at(b, index), tol) {
                let cell_x = (x * 3 / width as usize).min(2);
                let cell_y = (y * 3 / height as usize).min(2);
                regions[cell_y * 3 + cell_x] += 1;
            }
        }
    }
    regions.iter().filter(|&&n| n >= min_px).count()
}

/// Centroid-x (in pixels) of pixels differing from `baseline`, or `None`
/// when fewer than `min_px` pixels differ.
fn differing_centroid_x(
    frame: &[u8],
    baseline: &[u8],
    width: u32,
    tol: u8,
    min_px: usize,
) -> Option<f64> {
    let mut sum = 0u64;
    let mut count = 0u64;
    for (index, _) in frame.chunks_exact(4).enumerate() {
        if pixels_differ(pixel_at(frame, index), pixel_at(baseline, index), tol) {
            sum += (index as u64) % u64::from(width);
            count += 1;
        }
    }
    (count as usize >= min_px).then(|| sum as f64 / count as f64)
}

fn capture_rgba(
    renderer: &mut GpuRenderer,
    width: u32,
    height: u32,
    camera: &Camera,
) -> (Vec<u8>, CaptureFrameMeta) {
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    let frame = renderer
        .capture_frame_view(width, height, camera, &atmosphere, &fades, 6000, &[], 0.0)
        .expect("capture_frame_view must succeed on an OFFSCREEN_FORMAT renderer");
    assert_eq!(
        frame.rgba.len(),
        (width * height * 4) as usize,
        "captured RGBA payload must match the requested extent"
    );
    (frame.rgba, frame.meta)
}

// ---------------------------------------------------------------------------
// Scene 1 — title-screen text must sample the font atlas with real ink.
// ---------------------------------------------------------------------------

/// A quad is "font-atlas sampling" when its UV rect lies inside the sheet
/// (`0..=1` on both axes, outside the sprite `<-3` / icon `<-1` sentinels).
/// It counts as a *glyph* quad when it covers atlas texels with alpha that
/// are NOT exclusively the solid-white fill tile — solid fills, rules and
/// procedural univoxel ink live on that tile (or outside the sheet) and are
/// excluded by the alpha test.
struct GlyphCensus {
    font_quads: usize,
    glyph_quads: usize,
    distinct_cells: usize,
    sprite_quads: usize,
    icon_quads: usize,
}

fn census_ui_glyphs(vertices: &[UiVertex]) -> GlyphCensus {
    let atlas = font_atlas();
    let sheet_w = f64::from(atlas.width);
    let sheet_h = f64::from(atlas.height);
    // The white tile's texel origin, in sheet pixels — same math `tile_uv`
    // uses, kept in pixel space so the comparison cannot drift with floats.
    let white_x = (WHITE_TILE_INDEX % ATLAS_COLS) * GLYPH_SIZE;
    let white_y = (WHITE_TILE_INDEX / ATLAS_COLS) * GLYPH_SIZE;
    let mut distinct: BTreeSet<(u32, u32, u32, u32)> = BTreeSet::new();
    let mut census = GlyphCensus {
        font_quads: 0,
        glyph_quads: 0,
        distinct_cells: 0,
        sprite_quads: 0,
        icon_quads: 0,
    };
    for quad in vertices.chunks_exact(4) {
        let u_min = quad
            .iter()
            .map(|v| f64::from(v.uv[0]))
            .fold(f64::INFINITY, f64::min);
        let u_max = quad
            .iter()
            .map(|v| f64::from(v.uv[0]))
            .fold(f64::NEG_INFINITY, f64::max);
        let v_min = quad
            .iter()
            .map(|v| f64::from(v.uv[1]))
            .fold(f64::INFINITY, f64::min);
        let v_max = quad
            .iter()
            .map(|v| f64::from(v.uv[1]))
            .fold(f64::NEG_INFINITY, f64::max);
        if u_min < -3.0 {
            census.sprite_quads += 1;
            continue;
        }
        if u_min < -1.0 {
            census.icon_quads += 1;
            continue;
        }
        census.font_quads += 1;
        // Texel rect this quad samples. Sub-texel slivers round outward so a
        // one-pixel glyph cannot collapse to zero coverage.
        let px0 = (u_min * sheet_w).floor().max(0.0) as u32;
        let py0 = (v_min * sheet_h).floor().max(0.0) as u32;
        let px1 = ((u_max * sheet_w).ceil() as u32).min(atlas.width);
        let py1 = ((v_max * sheet_h).ceil() as u32).min(atlas.height);
        if px1 <= px0 || py1 <= py0 {
            continue;
        }
        // Sample the covered texels (capped stride: glyph cells are small,
        // but a pathological quad must not make this check expensive).
        let mut ink_outside_white = false;
        let step_x = ((px1 - px0) as usize / 24).max(1);
        let step_y = ((py1 - py0) as usize / 24).max(1);
        'scan: for y in (py0..py1).step_by(step_y) {
            for x in (px0..px1).step_by(step_x) {
                if atlas.alpha_at(x, y) == 0 {
                    continue;
                }
                let on_white = x >= white_x
                    && x < white_x + GLYPH_SIZE
                    && y >= white_y
                    && y < white_y + GLYPH_SIZE;
                if !on_white {
                    ink_outside_white = true;
                    break 'scan;
                }
            }
        }
        if !ink_outside_white {
            continue;
        }
        census.glyph_quads += 1;
        distinct.insert((px0, py0, px1, py1));
    }
    census.distinct_cells = distinct.len();
    census
}

#[test]
fn visual_smoke_title_text_glyphs() {
    // The title screen's real tessellation path: UiState -> render_into ->
    // UiRetainedCache -> UiDrawList -> composite -> update_ui_mesh_parts.
    let mut ui = UiState::new();
    ui.screen = Screen::Title;
    let mut list = UiDrawList::new();
    ui.render_into(320, 180, &mut list);

    let mut cache = UiRetainedCache::new();
    let mut bus = UiLayerBus::new();
    let icons = ItemIconAtlas::default();
    let sprites = GuiSpriteAtlas::default();
    let layer = UiLayer::Screen;
    layer.bump(&mut bus);
    cache.begin_frame(&bus);
    cache.update_layer(layer, &list, 320, 180, &icons, &sprites);
    let (vertices, indices) = cache.composite();
    assert!(
        !vertices.is_empty() && indices.len().is_multiple_of(6),
        "title UI must tessellate whole quads"
    );

    let census = census_ui_glyphs(vertices);
    assert!(
        census.font_quads > 0,
        "title screen emitted no font-atlas-range quads — text path is dead"
    );
    assert!(
        census.glyph_quads >= 16,
        "title screen must draw >=16 atlas-sampling glyph quads, got {} \
         (font_quads={}, sprite={}, icon={}) — garbled/missing glyphs \
         ship silently otherwise",
        census.glyph_quads,
        census.font_quads,
        census.sprite_quads,
        census.icon_quads
    );
    assert!(
        census.distinct_cells >= 12,
        "title text must cover >=12 distinct atlas cells, got {} — \
         a single repeated cell means glyph lookup collapsed",
        census.distinct_cells
    );

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.update_ui_mesh_parts(320, 180, vertices, indices);
    cache.mark_uploaded();

    let camera = Camera {
        position: [8.0, 20.0, 24.0],
        yaw_deg: 0.0,
        pitch_deg: -20.0,
        ..Camera::default()
    };
    let (pixels, meta) = capture_rgba(&mut renderer, 320, 180, &camera);
    let bright = pixels
        .chunks_exact(4)
        .filter(|p| luma([p[0], p[1], p[2], p[3]]) > 180)
        .count();
    let dark = pixels
        .chunks_exact(4)
        .filter(|p| luma([p[0], p[1], p[2], p[3]]) < 60)
        .count();
    let total = pixels.len() / 4;
    assert!(
        bright > total / 50 && dark > total / 50,
        "title frame must contain both bright UI and dark background texels \
         (bright={bright}, dark={dark}, total={total})"
    );
    // Font and fill quads share the [0,1] uv range and are censused as
    // `ui_solid_quads`; the title screen draws no sprite/icon quads with the
    // default atlases, so the upload-seam proof is the font-atlas range.
    assert!(
        meta.ui_solid_quads > 0,
        "title frame drew no font-atlas-range UI quads — the UI upload seam is dead"
    );

    report_scene(
        "title_text_glyphs",
        &[
            ("glyph_quads", census.glyph_quads as f64),
            ("distinct_glyph_cells", census.distinct_cells as f64),
            ("font_quads", census.font_quads as f64),
            ("sprite_quads", census.sprite_quads as f64),
            ("icon_quads", census.icon_quads as f64),
            ("ui_textured_quads", f64::from(meta.ui_textured_quads)),
            ("ui_sprite_quads", f64::from(meta.ui_sprite_quads)),
            ("ui_solid_quads", f64::from(meta.ui_solid_quads)),
            ("bright_px", bright as f64),
            ("dark_px", dark as f64),
        ],
        Some(meta.adapter.as_str()),
    );
}

// ---------------------------------------------------------------------------
// Scene 2 — a multi-chunk world must mesh, upload and rasterize more than
// one chunk's worth of terrain.
// ---------------------------------------------------------------------------

#[test]
fn visual_smoke_multi_chunk_world() {
    // 3×3 chunks, one solid-stone section each -> 9 resident sections.
    let live = session_with_stone_chunks_at(&stone_chunk_grid(1), [8.0, 20.0, 24.0]);

    // Structural floor: every chunk column produced a packed mesh — the
    // CPU half of the "one-chunk" defect class. All-air sections may or may
    // not occupy an empty entry, so only non-empty meshes count.
    let mut meshed = 0usize;
    let mut total_vertices = 0usize;
    for (_coord, verts) in live.world.packed_meshes() {
        if verts.is_empty() {
            continue;
        }
        meshed += 1;
        total_vertices += verts.len();
    }
    assert_eq!(
        meshed, 9,
        "3x3 stone-chunk world must produce 9 packed section meshes, got {meshed}"
    );
    // The mesher greedy-merges coplanar runs: a solid slab section emits
    // 2-4 large quads (8-16 verts), not thousands — the vert floor guards
    // against empty/degenerate meshes while the region-lit census below is
    // the substantive multi-chunk proof.
    assert!(
        total_vertices >= 9 * 8,
        "9 solid sections must each emit merged geometry, got {total_vertices} verts"
    );

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let uploaded = renderer.update_live_terrain(&live.world);
    assert!(
        uploaded >= 1,
        "update_live_terrain must queue section uploads"
    );

    // Drain uploads through real frames until every section is resident.
    // Camera yaw 0 looks down -Z (Camera's own convention): from z=40 the
    // 3×3 chunk field at z<32 fills the lower frame.
    let camera = Camera {
        position: [8.0, 42.0, 40.0],
        yaw_deg: 0.0,
        pitch_deg: -55.0,
        ..Camera::default()
    };
    let mut drains = 0usize;
    while renderer.live_section_count() < 9 && drains < 16 {
        let _ = capture_rgba(&mut renderer, 160, 90, &camera);
        drains += 1;
    }
    assert_eq!(
        renderer.live_section_count(),
        9,
        "all 9 stone sections must reach the GPU after upload drain \
         (drains={drains}, pending={})",
        renderer.pending_upload_count()
    );

    // Sky-only baseline: a second renderer with no terrain, same camera.
    let baseline_ctx = gpu_device_for_test(RenderBackendPreference::Auto)
        .expect("second adapter for baseline must exist when the first did");
    let mut baseline = GpuRenderer::new(baseline_ctx, OFFSCREEN_FORMAT);
    let (base_pixels, _) = capture_rgba(&mut baseline, 320, 180, &camera);
    let (world_pixels, meta) = capture_rgba(&mut renderer, 320, 180, &camera);

    let terrain_px = count_differing(&world_pixels, &base_pixels, 12);
    let regions = differing_regions(&world_pixels, &base_pixels, 320, 180, 12, 400);
    let frame_px = (320 * 180) as usize;
    assert!(
        terrain_px > frame_px / 12,
        "world frame must differ from sky baseline on >8% of pixels, got \
         {terrain_px}/{frame_px} — terrain is not rasterizing"
    );
    assert!(
        regions >= 4,
        "terrain must cover >=4 of 9 screen regions (got {regions}) — \
         a one-chunk render lights at most ~2"
    );

    report_scene(
        "world_multi_chunk",
        &[
            ("sections_meshed", meshed as f64),
            ("sections_resident", renderer.live_section_count() as f64),
            ("total_vertices", total_vertices as f64),
            ("terrain_diff_px", terrain_px as f64),
            ("terrain_regions_lit", regions as f64),
            ("culled_sections", renderer.culled_sections().len() as f64),
            ("pending_uploads", renderer.pending_upload_count() as f64),
        ],
        Some(meta.adapter.as_str()),
    );
}

// ---------------------------------------------------------------------------
// Scene 3 — the third-person player model must tessellate and rasterize.
// ---------------------------------------------------------------------------

#[test]
fn visual_smoke_third_person_player() {
    // Protocol-767 player entity type -> the biped player rig.
    let spec = classify_entity_rig(128).expect("entity_type_id 128 must classify");
    assert!(spec.is_player, "entity_type_id 128 must be the player rig");
    let mesh = build_entity_rig_mesh_with_pose(spec, EntityRigPose::default());
    assert!(
        mesh.quads.len() >= 24,
        "player rig must emit >=24 quads (head+body+limbs+overlays), got {}",
        mesh.quads.len()
    );

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    // Stage through the textured seam window.rs uses for lit entity BERs.
    let tint = [1.0f32, 0.55, 0.15];
    let origin = [8.0f32, 16.0, 8.0];
    let meshes: Vec<TexturedEntityBerMesh<'_>> =
        vec![(&mesh, origin, tint, None, Some((15, 15)), None)];
    renderer.set_entity_and_ber_meshes_textured(meshes, |_, _, _| (15, 15));

    // yaw 0 looks -Z: the staged rig at z=8 sits 10 blocks in front of the
    // camera at z=18, slightly below eye level.
    let camera = Camera {
        position: [8.0, 18.5, 12.5],
        yaw_deg: 0.0,
        pitch_deg: -12.0,
        ..Camera::default()
    };
    let (with_player, meta) = capture_rgba(&mut renderer, 320, 180, &camera);

    let baseline_ctx = gpu_device_for_test(RenderBackendPreference::Auto)
        .expect("second adapter for baseline must exist when the first did");
    let mut baseline = GpuRenderer::new(baseline_ctx, OFFSCREEN_FORMAT);
    let (without_player, _) = capture_rgba(&mut baseline, 320, 180, &camera);

    let changed = count_differing(&with_player, &without_player, 12);
    assert!(
        changed > 250,
        "staged player rig must change >250 rendered pixels, got {changed} — \
         an invisible player passes every structural check but this one"
    );

    report_scene(
        "third_person_player",
        &[
            ("rig_quads", mesh.quads.len() as f64),
            ("changed_px", changed as f64),
        ],
        Some(meta.adapter.as_str()),
    );
}

// ---------------------------------------------------------------------------
// Scene 4 — the first-person hand must not be mirrored: the off hand draws
// on the left of screen, the main hand on the right.
// ---------------------------------------------------------------------------

fn held_viewmodel() -> FirstPersonViewmodel {
    FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:iron_sword".to_string()),
        equip_progress: 1.0,
        using_kind: FirstPersonUseKind::None,
        ..FirstPersonViewmodel::default()
    }
}

#[test]
fn visual_smoke_first_person_hand() {
    // Geometry-level mirror invariant: the off-hand builder must emit the
    // X-negated twin of the main-hand builder. Quantized to 1e-4 so float
    // noise cannot flake the comparison.
    let vm = held_viewmodel();
    let mut main_v = vec![ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut main_i = vec![0u16; VIEWMODEL_MAX_INDICES];
    let mut off_v = vec![ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut off_i = vec![0u16; VIEWMODEL_MAX_INDICES];
    let main_info = build_viewmodel_geometry(&vm, 16.0 / 9.0, None, 0.0, &mut main_v, &mut main_i)
        .expect("main-hand geometry must build");
    let off_info = build_offhand_viewmodel_geometry(&vm, 16.0 / 9.0, 0.0, &mut off_v, &mut off_i)
        .expect("off-hand geometry must build");
    assert_eq!(
        main_info.vertex_count, off_info.vertex_count,
        "mirrored hands must emit the same vertex count"
    );
    assert_eq!(
        main_info.index_count, off_info.index_count,
        "mirrored hands must emit the same index count"
    );
    assert_eq!(
        main_i[..main_info.index_count],
        off_i[..off_info.index_count],
        "the mirror conjugation preserves winding, so the index stream must \
         be identical — a swapped or regenerated stream is a different bug"
    );
    // Same quantization `offhand_geometry_reflects_the_held_item_and_
    // preserves_winding` proves the mirror at: positions as a set, x negated.
    let quant = |v: &ViewmodelVertex| {
        (
            (v.position[0] * 4096.0).round() as i64,
            (v.position[1] * 4096.0).round() as i64,
            (v.position[2] * 4096.0).round() as i64,
        )
    };
    let main_set: BTreeSet<(i64, i64, i64)> = main_v[..main_info.vertex_count]
        .iter()
        .map(|v| {
            let (x, y, z) = quant(v);
            (x, y, z)
        })
        .collect();
    let off_mirrored: BTreeSet<(i64, i64, i64)> = off_v[..off_info.vertex_count]
        .iter()
        .map(|v| {
            let (x, y, z) = quant(v);
            (-x, y, z)
        })
        .collect();
    assert_eq!(
        main_set, off_mirrored,
        "off-hand geometry must be the exact X-mirror of the main hand — \
         a mirrored-hand regression shows up here before any pixel does"
    );

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };

    // Pixel-level handedness through the production capture path. Render
    // three frames — no hands, main hand only, off hand only — and compare
    // changed-pixel centroids. The off hand must sit LEFT of the main hand.
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    // A neutral surface texture so held-item pixels are distinguishable
    // from the sky clear.
    let tex_w = 16u32;
    let tex_h = 16u32;
    let mut tex = vec![0u8; (tex_w * tex_h * 4) as usize];
    for px in tex.chunks_exact_mut(4) {
        px[0] = 220;
        px[1] = 60;
        px[2] = 40;
        px[3] = 255;
    }
    renderer.upload_viewmodel_surface_texture(tex_w, tex_h, &tex);

    let camera = Camera {
        position: [8.0, 20.0, 24.0],
        yaw_deg: 0.0,
        pitch_deg: -20.0,
        ..Camera::default()
    };
    let render_hands = |renderer: &mut GpuRenderer,
                        main: Option<FirstPersonViewmodel>,
                        off: Option<FirstPersonViewmodel>|
     -> (Vec<u8>, CaptureFrameMeta) {
        renderer.set_first_person_viewmodel(main.unwrap_or_default());
        renderer.set_offhand_viewmodel(off.unwrap_or_default());
        renderer.set_viewmodel_extras(None, false, [1.0, 1.0, 1.0], 0.0);
        renderer.set_offhand_viewmodel_extras(None, false);
        capture_rgba(renderer, 320, 180, &camera)
    };

    let (none_px, _) = render_hands(&mut renderer, None, None);
    let (main_px, _) = render_hands(&mut renderer, Some(held_viewmodel()), None);
    let (off_px, meta) = render_hands(&mut renderer, None, Some(held_viewmodel()));

    let main_hand_px = count_differing(&main_px, &none_px, 12);
    let off_hand_px = count_differing(&off_px, &none_px, 12);
    assert!(
        main_hand_px > 100 && off_hand_px > 100,
        "each hand must rasterize >100 pixels (main={main_hand_px}, off={off_hand_px})"
    );
    let main_cx = differing_centroid_x(&main_px, &none_px, 320, 12, 100)
        .expect("main-hand centroid must exist");
    let off_cx = differing_centroid_x(&off_px, &none_px, 320, 12, 100)
        .expect("off-hand centroid must exist");
    let separation = main_cx - off_cx;
    assert!(
        separation > 4.0,
        "off hand must render LEFT of the main hand (main_cx={main_cx:.1}, \
         off_cx={off_cx:.1}, separation={separation:.1}px at width 320) — \
         the mirrored-hand defect inverts or collapses this ordering"
    );

    report_scene(
        "first_person_hand",
        &[
            ("geometry_vertices", main_info.vertex_count as f64),
            ("separation_px", separation),
            ("hand_px_main", main_hand_px as f64),
            ("hand_px_off", off_hand_px as f64),
            ("main_centroid_x", main_cx),
            ("off_centroid_x", off_cx),
        ],
        Some(meta.adapter.as_str()),
    );
}

// ---------------------------------------------------------------------------
// Scene 5 — sprint input must move the local player faster than walk.
// ---------------------------------------------------------------------------

fn horizontal_distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dz = b[2] - a[2];
    (dx * dx + dz * dz).sqrt()
}

/// Run `ticks` physics steps with forward input held; returns horizontal
/// displacement measured between tick 30 (post-landing) and the end.
fn run_forward(sprint: bool, ticks: usize) -> f64 {
    // 5×5 stone chunks centred on (8, 8) -> a 80×80-block floor; 90 measured
    // ticks of sprint travel ~25 blocks, far inside every edge.
    let mut live = session_with_stone_chunks_at(&stone_chunk_grid(2), [8.0, 20.0, 8.0]);
    live.status = SessionStatus::Playing;
    let mut mark: Option<[f64; 3]> = None;
    let mut end: Option<[f64; 3]> = None;
    for tick in 0..ticks {
        let out = live
            .step_local_player_physics(0.05, 1.0, 0.0, false, false, sprint, 180.0, 0.0)
            .expect("physics must run while status is Playing");
        let feet = out.pose.feet;
        if tick == 30 {
            mark = Some(feet);
        }
        end = Some(feet);
    }
    let mark = mark.expect("tick 30 must produce a pose");
    let end = end.expect("final tick must produce a pose");
    horizontal_distance(mark, end)
}

#[test]
fn visual_smoke_sprint_state_machine() {
    // Vanilla sprint multiplies ground speed by ~1.3; the physics kernel
    // receives the sprint bit from `move_input` -> `input.sprint`.
    let walk = run_forward(false, 120);
    let sprint = run_forward(true, 120);
    assert!(
        walk > 5.0,
        "walk input must move the player (>5 blocks in 4.5s), got {walk:.2} — \
         a dead movement path fails here"
    );
    assert!(
        sprint > walk * 1.18,
        "sprint must outrun walk by the vanilla ~1.3x factor (walk={walk:.2}, \
         sprint={sprint:.2}, ratio={:.3}) — the no-sprint defect class",
        sprint / walk
    );

    report_scene(
        "sprint_state_machine",
        &[
            ("walk_distance", walk),
            ("sprint_distance", sprint),
            ("speed_ratio", sprint / walk),
        ],
        None,
    );
}
