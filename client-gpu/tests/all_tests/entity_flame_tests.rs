// SPDX-License-Identifier: LGPL-3.0-or-later
//! `FIR-1`: the burning-body flame sheets.
//!
//! Two halves are pinned here, both on the production path:
//!
//! * `append_entity_flame_quads` — the staging packer the renderer calls — must
//!   carry `EntityRenderDispatcher.renderFlame`'s geometry through unchanged and
//!   stamp `fireVertex`'s fixed `setLight(240)` word (block 15, sky 0) on every
//!   vertex, because that lane is what makes the flames self-lit.
//! * the sprite names must come from the graphics facts artifact's
//!   `model_materials` section, which the extractor derives from
//!   `ModelBakery.<clinit>` in the pinned jar. Against a hand-written
//!   `block/fire_0` table this half fails the moment the artifact is absent or
//!   renamed.

use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::renderer::{
    append_entity_flame_quads, request_gpu_device, skip_without_gpu, ComposedFrame, GpuRenderer,
    OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::SubWorldRenderBank;
use megu_client_gpu::Camera;
use megu_client_mesh::atlas::AtlasBuilder;
use megu_client_mesh::builtin_shadow_wgsl::{BuiltinShadowQuality, RenderScalePreset};
use megu_client_mesh::entity_aux_visuals::{
    entity_flame_quads, FlameBillboard, SpriteCell, ENTITY_FLAME_LIGHT, ENTITY_FLAME_LIGHT_WORD,
    ENTITY_FLAME_MATERIALS,
};
use megu_client_mesh::RenderBackendPreference;

fn cells() -> [SpriteCell; 2] {
    [
        [0.125, 0.25, 0.0625, 0.0625],
        [0.1875, 0.25, 0.0625, 0.0625],
    ]
}

fn flat() -> FlameBillboard {
    FlameBillboard {
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
    }
}

/// The packer keeps the geometry exactly as `renderFlame` laid it out and adds
/// only vanilla's light word — the flames are never re-lit by the world.
#[test]
fn staged_flame_quads_carry_vanilla_light_and_world_positions() {
    let mesh = entity_flame_quads(0.6, 1.8, [4.0, 70.0, -2.0], flat(), cells());
    assert_eq!(mesh.quad_count(), 5, "player ladder: 5 sheets");
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let appended = append_entity_flame_quads(&mut vertices, &mut indices, &[&mesh]);
    assert_eq!(appended, mesh.quad_count());
    assert_eq!(vertices.len(), mesh.quad_count() * 4);
    assert_eq!(indices.len(), mesh.quad_count() * 6);

    for (index, vertex) in vertices.iter().enumerate() {
        // `fireVertex`: `setColor(-1)`, `setLight(240)`, `setNormal(0, 1, 0)`.
        assert_eq!(vertex.material_flags(), 0xF0, "vertex {index} light word");
        assert_eq!(
            (vertex.material_flags() >> 4, vertex.material_flags() & 0x0F),
            ENTITY_FLAME_LIGHT,
            "the flags byte is `(block light, sky light)` in the auxiliary lane"
        );
        assert_eq!(vertex.material_flags(), ENTITY_FLAME_LIGHT_WORD);
        // The packer never texture-tags the flame: its UVs are already in atlas
        // space and the aux draw mode supplies the cutout bit itself.
        assert_eq!(vertex.atlas_index, u32::MAX);
        let quad = index / 4;
        assert_eq!(vertex.uv, mesh.quads[quad].uv[index % 4]);
        assert_eq!(vertex.position, mesh.quads[quad].positions[index % 4]);
    }

    // World space, not entity-local: the sheets stay where the billboard baked
    // them, and they sit behind the entity along the camera forward.
    assert!(vertices
        .iter()
        .all(|vertex| vertex.position[1] >= 70.0 && vertex.position[2] < -2.0));
}

/// A non-finite quad is dropped instead of poisoning the ring, and the append is
/// bounded like every other dynamic lane.
#[test]
fn degenerate_flame_quads_are_dropped_not_staged() {
    let mut mesh = entity_flame_quads(0.6, 1.8, [0.0; 3], flat(), cells());
    mesh.quads[0].positions[2] = [f32::NAN, 0.0, 0.0];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let appended = append_entity_flame_quads(&mut vertices, &mut indices, &[&mesh]);
    assert_eq!(appended, mesh.quad_count() - 1);
    assert!(vertices.iter().all(|vertex| vertex.position[0].is_finite()));
}

/// The artifact is the source of the sprite paths: the flame pass asks for the
/// two `ModelBakery` material keys, and the jar's own `ModelBakery.<clinit>`
/// supplies `block/fire_0` / `block/fire_1` on the blocks atlas.
///
/// A checkout without the local generator output skips: the tracked half of that
/// contract is `tools/vanilla_graphics_facts.pin.json`, which
/// `tools/vanilla_graphics_facts.py --verify` checks against the pinned jar.
#[test]
fn flame_sprites_come_from_the_graphics_facts_artifact() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../assets/vanilla_graphics_facts_1211.json");
    let Ok(facts) = megu_client::visual_facts::VisualFacts::load(&path) else {
        eprintln!(
            "skipped: {} is a local generator output (run \
             tools/vanilla_graphics_facts.py --write)",
            path.display()
        );
        return;
    };
    let mut sprites = Vec::new();
    for key in ENTITY_FLAME_MATERIALS {
        let material = facts
            .model_material(key)
            .unwrap_or_else(|| panic!("{key} missing from model_materials"));
        assert_eq!(
            material.atlas, "TextureAtlas.LOCATION_BLOCKS",
            "{key} must come from the blocks atlas: renderFlame draws it on \
             Sheets.cutoutBlockSheet()"
        );
        sprites.push(material.sprite.clone());
    }
    assert_eq!(sprites, ["block/fire_0", "block/fire_1"]);
    assert_ne!(sprites[0], sprites[1], "the sheets alternate two sprites");
}

fn composed_rgba(renderer: &mut GpuRenderer, camera: &Camera) -> Vec<u8> {
    let mut bank = SubWorldRenderBank::new();
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    renderer
        .render_offscreen_composed_frame(
            64,
            64,
            camera,
            &mut ComposedFrame {
                subworlds: &mut bank,
                lights: &[],
                atmosphere: &atmosphere,
                chunk_fades: &fades,
                ui_rgba: None,
                world_revision: 1,
                world_time_ticks: 4000,
            },
        )
        .expect("real GPU composed frame")
}

fn changed_pixels(baseline: &[u8], changed: &[u8]) -> usize {
    assert_eq!(baseline.len(), changed.len());
    baseline
        .as_chunks::<4>()
        .0
        .iter()
        .zip(changed.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count()
}

/// The whole draw path, on a real device: the flame ring binds the **blocks**
/// atlas on the cutout pipeline and the auxiliary light lane, so the sheet's own
/// texels reach the screen.
///
/// Both cells are pure green, and the entity lane.s fallback sheet is white,
/// so the assertion discriminates the binding: a draw that bound the entity
/// atlas samples white at these UVs and can never produce the green-dominant
/// split the cell guarantees. That is the mis-wiring this test exists for.
#[test]
fn gpu_entity_flames_draw_from_the_blocks_atlas() {
    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        skip_without_gpu("entity flames: no GPU adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_shadow_quality(BuiltinShadowQuality::Off);
    renderer.set_render_scale(RenderScalePreset::Native100);
    let mut atlas = AtlasBuilder::for_blocks();
    // A 16x16 fully opaque green cell: `renderFlame` samples a cutout sheet, so
    // alpha 255 everywhere keeps the whole sheet past the 0.1 test.
    let mut green = [0u8; 16 * 16 * 4];
    for texel in green.as_chunks_mut::<4>().0 {
        *texel = [0, 255, 0, 255];
    }
    atlas.add("block/fire_0", 16, 16, green.to_vec()).unwrap();
    atlas.add("block/fire_1", 16, 16, green.to_vec()).unwrap();
    let atlas = atlas.build().unwrap();
    renderer.upload_block_atlas(&atlas, &[]).unwrap();
    let camera = Camera {
        position: [0.5, 1.0, 4.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let baseline = composed_rgba(&mut renderer, &camera);
    let cells = [
        renderer
            .block_atlas_sprite_rect("block/fire_0")
            .expect("fire_0 cell"),
        renderer
            .block_atlas_sprite_rect("block/fire_1")
            .expect("fire_1 cell"),
    ];
    assert_ne!(cells[0], cells[1], "two distinct atlas cells");
    let billboard = FlameBillboard {
        right: camera.right_vector(),
        up: camera.up_vector(),
        forward: camera.forward_vector(),
    };
    let mesh = entity_flame_quads(0.6, 1.8, [0.5, 0.0, 0.0], billboard, cells);
    renderer.set_entity_flame_quads(&[&mesh]);
    assert_eq!(renderer.staged_entity_flame_quads(), mesh.quad_count());
    let burning = composed_rgba(&mut renderer, &camera);
    let changed = changed_pixels(&baseline, &burning);
    assert!(
        changed > 64,
        "the flame stack must paint the block atlas' sheet on screen, got {changed} changed pixels"
    );
    // Green sheet under the `(block 15, sky 0)` light map: every changed pixel
    // must still read green-dominant, which a white sample (the entity lane's
    // fallback sheet) can never be.
    let mut green_dominant = 0usize;
    for (before, after) in baseline
        .as_chunks::<4>()
        .0
        .iter()
        .zip(burning.as_chunks::<4>().0.iter())
    {
        if before == after {
            continue;
        }
        assert!(
            after[1] > after[0].saturating_add(32) && after[1] > after[2].saturating_add(32),
            "flame pixel is {after:?}, not the block atlas' green cell"
        );
        green_dominant += 1;
    }
    assert_eq!(green_dominant, changed);
    renderer.set_entity_flame_quads(&[]);
    assert_eq!(renderer.staged_entity_flame_quads(), 0);
    let cleared = composed_rgba(&mut renderer, &camera);
    // The ring is the only thing that changed: clearing it puts the frame back
    // within the frame clock's own drift (the cloud deck shimmers on real
    // seconds, so a few sky texels may differ between any two frames).
    let residual = changed_pixels(&baseline, &cleared);
    assert!(
        residual * 20 < changed,
        "clearing the ring must drop the flame pixels: {residual} residual vs {changed} burning"
    );
}
