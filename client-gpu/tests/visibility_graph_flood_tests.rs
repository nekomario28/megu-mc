// SPDX-License-Identifier: LGPL-3.0-or-later
//! Lane VC-1 proof on the real adapter: the live cull's portal flood must be
//! view-independent.
//!
//! Vanilla keeps `SectionOcclusionGraph` complete for a 360° neighbourhood and
//! applies the frustum only while *listing* (`addSectionsInFrustum`). Gating
//! the flood's expansion on the frustum instead makes reachability depend on
//! where the camera happens to point, so geometry whose only portal path
//! leaves and re-enters the view is dropped from the verdict entirely.
//!
//! The fixture is the smallest chain that separates the two designs — a
//! three-step U in section space:
//!
//! ```text
//!   A (0,0,0)      camera section, uniform air
//!     -> (1,0,0)   lateral hop that is still on screen
//!     -> B (2,0,0) entirely off screen (past the frustum's side plane at z 0..16)
//!     -> C (2,0,-1) the far arm, back on screen because the frustum widens
//!   D (3,0,0)      stone, BFS-reachable only past B, always off screen
//! ```
//!
//! `C` is reachable *only* through `B`. Before the fix the flood stopped at `B`
//! (off-frustum nodes were not traversed), so `C` was never reached and the
//! graph verdict culled it. `D` is the guard in the other direction: once `B`
//! is traversed it is reachable too, and only the listing-time frustum filter
//! keeps it out of the draw set.

use megu_client::protocol::{decode_chunk_packet, ClientPlayEvent, PlayEvent, TeleportSync};
use megu_client_gpu::live_session::LiveSession;
use megu_client_gpu::renderer::{
    frustum_planes_from_view_proj, probe_adapters, request_gpu_device, skip_without_gpu, GpuDevice,
    GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::Camera;
use megu_client_mesh::{box_in_frustum, RenderBackendPreference, SectionCoord, EDGE};

/// 16:9 frame, so the horizontal half-angle is the one the fixture's premise
/// assertions are written against.
const FRAME: (u32, u32) = (160, 90);
/// World y 0..16 (`min_section_y = -64`, 16-block sections).
const STONE_SECTION: i32 = 4;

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
/// sections). `stone_section` (if any) is a single solid-stone section; every
/// other section decodes as uniform air.
fn chunk_body(cx: i32, cz: i32, stone_section: Option<i32>) -> Vec<u8> {
    let mut sections = Vec::new();
    for section in 0..24 {
        let filled = stone_section == Some(section);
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

/// Ingest `(cx, cz, stone_section)` columns and rebuild every pending mesh so
/// `world.section_graphs()`/`packed_meshes()` are fully populated.
fn session_with_columns(columns: &[(i32, i32, Option<i32>)]) -> LiveSession {
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: 8.0,
        y: 8.0,
        z: 8.0,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0,
        teleport_id: 1,
    })))
    .unwrap();
    for &(cx, cz, stone) in columns {
        let chunk =
            decode_chunk_packet(&chunk_body(cx, cz, stone), 24, 64).expect("decoded real chunk");
        live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(chunk))))
            .unwrap();
    }
    for _ in 0..16 {
        if live.world.pending_mesh_sections() == 0 {
            break;
        }
        live.world
            .rebuild_dirty_bounded(256, [8.0, 8.0, 8.0])
            .expect("mesh rebuild");
    }
    assert_eq!(live.world.pending_mesh_sections(), 0);
    live
}

/// A headless device, or `None` on hosts without a usable adapter (the same
/// graceful skip the other GPU-gated suites use).
fn try_gpu() -> Option<GpuDevice> {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("visibility-graph flood test: probe_adapters found 0 adapters");
        return None;
    }
    Some(
        request_gpu_device(RenderBackendPreference::Auto, None, None)
            .expect("probe found adapters but request_gpu_device failed"),
    )
}

fn section_min(coord: SectionCoord) -> [f32; 3] {
    [
        coord.0 as f32 * EDGE as f32,
        coord.1 as f32 * EDGE as f32,
        coord.2 as f32 * EDGE as f32,
    ]
}

/// `A -> (1,0,0) -> B -> C`, with `B` the only link and off screen: `C` stays
/// in the visibility graph (and is drawn), while the reachable-but-off-screen
/// `D` is still filtered at listing time.
#[test]
fn off_frustum_portal_keeps_its_far_arm_in_the_visibility_graph() {
    let Some(ctx) = try_gpu() else {
        return;
    };
    let live = session_with_columns(&[
        (0, 0, None),                 // A (0,0,0) — camera section, uniform air
        (1, 0, None),                 // (1,0,0) — the on-screen lateral hop
        (2, 0, None),                 // B (2,0,0) — off screen, the only link
        (2, -1, Some(STONE_SECTION)), // C (2,0,-1) — the far arm, solid
        (3, 0, Some(STONE_SECTION)),  // D (3,0,0) — reachable past B, off screen
    ]);
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    assert!(
        renderer.update_live_terrain(&live.world) >= 1,
        "the solid sections must be resident"
    );

    let camera = Camera {
        position: [8.0, 8.0, 8.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        fov_deg: 90.0,
        ..Camera::default()
    };
    let aspect = FRAME.0 as f32 / FRAME.1 as f32;
    let planes = frustum_planes_from_view_proj(&camera.view_projection(aspect));
    let camera_section = SectionCoord(0, 0, 0);
    let hop = SectionCoord(1, 0, 0);
    let portal = SectionCoord(2, 0, 0);
    let far_arm = SectionCoord(2, 0, -1);
    let off_screen = SectionCoord(3, 0, 0);
    // The fixture only proves anything if the frustum really separates the
    // chain the way the comments say: the camera section and the lateral hop
    // are on screen, the middle of the U is not, and the far arm is again.
    assert!(
        box_in_frustum(section_min(camera_section), &planes),
        "the camera's own section must be on screen"
    );
    assert!(
        box_in_frustum(section_min(hop), &planes),
        "the lateral hop must be on screen, got {hop:?}"
    );
    assert!(
        !box_in_frustum(section_min(portal), &planes),
        "the middle of the U must be entirely off screen, got {portal:?}"
    );
    assert!(
        box_in_frustum(section_min(far_arm), &planes),
        "the far arm must be back on screen, got {far_arm:?}"
    );
    assert!(
        !box_in_frustum(section_min(off_screen), &planes),
        "the listing-filter guard section must be off screen, got {off_screen:?}"
    );

    renderer
        .render_offscreen_rgba(FRAME.0, FRAME.1, &camera, None)
        .expect("offscreen frame drains uploads and runs the live cull");
    assert_eq!(
        renderer.live_section_count(),
        2,
        "only the two solid sections are drawable"
    );

    let culled = renderer.culled_sections();
    assert!(
        !culled.contains(&far_arm),
        "a section reachable only through an off-screen portal must stay in the \
         visibility graph and be listed at draw time; the flood must not be \
         frustum-gated (VC-1)"
    );
    assert!(
        culled.contains(&off_screen),
        "a section the flood reaches but the frustum misses must still be \
         filtered at listing — the graph does not replace the frustum test"
    );
}
