// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{
    gpu_device_for_test, GpuRenderer, LodTerrainVertex, LOD_TERRAIN_VERTEX_BYTES,
    LOD_TERRAIN_WGSL, OFFSCREEN_FORMAT,
};
use megu_client_mesh::lod::LodVertex;
use megu_client_mesh::RenderBackendPreference;
use megu_ui::vanilla_options::{
    GRAPHICS_MODE_FABULOUS, GRAPHICS_MODE_FANCY, GRAPHICS_MODE_FAST,
};

fn try_renderer() -> Option<GpuRenderer> {
    let ctx = gpu_device_for_test(RenderBackendPreference::Auto)?;
    Some(GpuRenderer::new(ctx, OFFSCREEN_FORMAT))
}

/// The distant pass' shader must parse and validate under naga, read the
/// shared frame UBO, and blend the far ring into the frame's own horizon
/// colour through the fog range rather than cutting it off. The GPU vertex
/// layout has to stay the mesh crate's, or the conversion in
/// [`GpuRenderer::stage_lod_mesh`] would drop a field.
#[test]
fn lod_terrain_wgsl_parses_and_uses_fog_blend() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let module = wgsl::parse_str(LOD_TERRAIN_WGSL).unwrap_or_else(|err| {
        panic!("LOD_TERRAIN_WGSL: {}", err.emit_to_string(LOD_TERRAIN_WGSL))
    });
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!("LOD_TERRAIN_WGSL: {}", err.emit_to_string(LOD_TERRAIN_WGSL))
        });

    // The frame UBO every world pipeline binds carries the camera-relative
    // clip and the linear fog lanes; the pass must read those, not invent
    // its own uniform.
    for member in [
        "view_proj_rel",
        "camera_pos",
        "fog_color",
        "fog_start",
        "fog_end",
    ] {
        assert!(
            LOD_TERRAIN_WGSL.contains(member),
            "the LOD pass must read the frame UBO's {member}"
        );
    }
    assert!(
        LOD_TERRAIN_WGSL.contains("mix(albedo, frame.fog_color, fragment.fog)"),
        "the far ring must fade into the horizon fog colour"
    );
    assert!(
        LOD_TERRAIN_WGSL.contains("frame.view_proj_rel * vec4<f32>(relative, 1.0)"),
        "distant geometry clips through the camera-relative matrix"
    );
    // Wrap-around plateaus at the far edge would pop out of the frame.
    for entry in ["fn lod_terrain_vs", "fn lod_terrain_fs"] {
        assert!(LOD_TERRAIN_WGSL.contains(entry), "{entry} is missing");
    }

    // The GPU mirror must be the mesh crate's own 28-byte record.
    assert_eq!(LOD_TERRAIN_VERTEX_BYTES, 28);
    assert_eq!(LOD_TERRAIN_VERTEX_BYTES, std::mem::size_of::<LodVertex>());
    assert_eq!(
        LOD_TERRAIN_VERTEX_BYTES,
        std::mem::size_of::<LodTerrainVertex>()
    );
}

/// The distant LOD ring is a stand-in for terrain that does not exist
/// yet, so its plates must never win depth against real geometry: a strict
/// `<` plus a positive bias, while still writing depth for the translucent
/// pass that draws after it.
#[test]
fn lod_terrain_loses_every_coplanar_depth_contest() {
    let state = super::super::lod_terrain_depth_stencil();
    assert!(state.depth_write_enabled.unwrap());
    assert_eq!(state.depth_compare, Some(wgpu::CompareFunction::Less));
    let bias = state.bias;
    assert_eq!(bias.constant, 2);
    assert_eq!(bias.slope_scale, 1.0);
    assert_eq!(bias.clamp, 0.0);
}

/// `Options.graphicsMode` arrives as the vanilla enum id: Fancy is the
/// constructor default, the stops round-trip, an out-of-range id clamps to
/// the top stop, and the LOD ring is off (zero indices, no allocation)
/// until something is actually staged.
#[test]
fn gpu_renderer_graphics_mode_defaults_to_fancy_and_updates_cleanly() {
    let Some(mut renderer) = try_renderer() else {
        return;
    };
    assert_eq!(
        renderer.graphics_mode(),
        GRAPHICS_MODE_FANCY,
        "vanilla's own default is Fancy"
    );
    assert!(renderer.uses_fancy_graphics());
    assert_eq!(renderer.transparent_layer_count(), 1);
    assert_eq!(
        renderer.lod_index_count(),
        0,
        "the distant ring is off until the window stages one"
    );

    renderer.set_graphics_mode(GRAPHICS_MODE_FABULOUS);
    assert_eq!(renderer.graphics_mode(), GRAPHICS_MODE_FABULOUS);
    assert_eq!(
        renderer.transparent_layer_count(),
        2,
        "Fabulous! composites the second transparent layer"
    );

    renderer.set_graphics_mode(GRAPHICS_MODE_FAST);
    assert_eq!(renderer.graphics_mode(), GRAPHICS_MODE_FAST);
    assert!(
        !renderer.uses_fancy_graphics(),
        "Fast drops the fancy translucent/cutout sub-effects"
    );
    assert_eq!(renderer.transparent_layer_count(), 1);

    // Same clamp `options.txt` parsing applies: never invent a mode.
    renderer.set_graphics_mode(u8::MAX);
    assert_eq!(renderer.graphics_mode(), GRAPHICS_MODE_FABULOUS);

    // Staging drives the draw: an empty ring costs no index and no buffer,
    // a real ring reports its index count, and an empty restage retires it.
    renderer.stage_lod_mesh(&[], &[]);
    assert_eq!(renderer.lod_index_count(), 0);
    let ring = [
        LodVertex {
            position: [0.0, 64.0, 0.0],
            color: [1.0, 1.0, 1.0, 1.0],
        },
        LodVertex {
            position: [1.0, 64.0, 0.0],
            color: [1.0, 1.0, 1.0, 1.0],
        },
        LodVertex {
            position: [1.0, 64.0, 1.0],
            color: [1.0, 1.0, 1.0, 1.0],
        },
    ];
    renderer.stage_lod_mesh(&ring, &[0, 1, 2]);
    assert_eq!(renderer.lod_index_count(), 3);
    renderer.stage_lod_mesh(&ring, &[0, 1, 2, 0, 2, 0]);
    assert_eq!(renderer.lod_index_count(), 6);
    renderer.stage_lod_mesh(&ring, &[]);
    assert_eq!(
        renderer.lod_index_count(),
        0,
        "an empty restage retires the distant draw"
    );
}
