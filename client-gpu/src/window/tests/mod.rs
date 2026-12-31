// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shared window test fixtures and the test module tree.

use super::*;

mod input;
mod text;
mod screens;
mod entities;
mod hud;
mod settings;
mod world;
mod netplay;
mod lifecycle;
mod lod;


use crate::live_session::LiveSession;


use crate::entity_fx_pass::{overlay_hurt_red, OVERLAY_NO_OVERLAY};

/// Test shorthand for the production pose selector with no skin cache bound.
///
/// Test-only by construction: it lives beside the tests that call it rather
/// than forking the production module on `cfg(test)`.
pub(in crate::window) fn entity_rig_pose(
    live: &LiveSession,
    eid: i32,
    tracked: Option<&TrackedEntity>,
) -> EntityRigPose {
    entity_rig_pose_with_skins(live, eid, tracked, None)
}

/// The camera basis the entity-staging tests stage with: a camera looking
/// down `-Z`, so a billboarded quad's `(right, up)` are the world axes and
/// the assertions can compare against them directly.
pub(in crate::window) fn test_camera_basis() -> [[f32; 3]; 2] {
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
}

/// A headless app whose live bindings are exactly `settings`.
pub(in crate::window) fn surface_app(settings: ClientSettings) -> GpuApp {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.persisted_settings = settings;
    app.paused = false;
    app
}

/// Press `input` through the live bound-input seam.
///
/// The `is_empty` guard is the point of the tests below: the dead default
/// key still resolves *another* action, so the surface really is decided by
/// the configured slot and not by an early return for an unbound key.
pub(in crate::window) fn press_surface(app: &mut GpuApp, input: &str) {
    let bound = BoundInputs::resolve_interactive(&app.persisted_settings, input);
    assert!(
        !bound.is_empty(),
        "`{input}` must still resolve to an action for this test to mean anything"
    );
    for event in app
        .input_router
        .route_bound_event(&bound, ElementState::Pressed, false)
    {
        if !app.paused {
            app.apply_window_input(event);
        }
    }
    app.apply_bound_gameplay(input, &bound, true);
}

/// The generated world-facts artifact the wave pipeline drops into
/// `<repo>/assets/`; resolved relative to this crate so the wave build's
/// generated output is what the assertions read.
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn world_facts_test() -> &'static world_facts::WorldFacts {
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets");
    world_facts::install_from_assets_dir(&assets)
        .expect("assets/vanilla_world_facts_1211.json must be generated for the wave build")
}

/// Owned snapshot of one staged additive overlay, so a test can assert on
/// what the production seam produced without borrowing the cache.
pub(in crate::window) struct StagedOverlayFacts {
    lane: crate::entity_overlay_pass::EntityOverlayLane,
    uv: Option<[f32; 4]>,
    tint: [f32; 3],
    quads: usize,
    origin: [f32; 3],
}

pub(super) fn window_test_add_entity(
    live: &mut LiveSession,
    eid: i32,
    entity_type: i32,
    pos: [f64; 3],
) {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid,
        uuid: [eid as u8; 16],
        entity_type,
        x: pos[0],
        y: pos[1],
        z: pos[2],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
}

/// Air column at `(0, 0)` with one solid floor section under y=64 so
/// the contact-shadow collision probe reports a top of 64.0.
pub(super) fn window_test_seed_floor_column(live: &mut LiveSession) {
    use megu_client::world::{ChunkColumn, StoredSection};
    let state_count = live.world.state_count;
    let mut sections: Vec<StoredSection> = (0..live.world.dimension.section_count())
        .map(|_| StoredSection {
            palette: megu_kernel::PalettedSection::new_single_bounded(0, state_count)
                .expect("air state must fit the bound"),
            block_light: megu_client_mesh::CompactLight::Uniform(0),
            sky_light: megu_client_mesh::CompactLight::Uniform(15),
            biomes: [0; 64],
            has_non_air: false,
        })
        .collect();
    sections[7] = StoredSection {
        palette: megu_kernel::PalettedSection::new_single_bounded(5, state_count).unwrap(),
        block_light: megu_client_mesh::CompactLight::Uniform(0),
        sky_light: megu_client_mesh::CompactLight::Uniform(0),
        biomes: [0; 64],
        has_non_air: true,
    };
    live.world.columns.insert(
        (0, 0),
        ChunkColumn {
            cx: 0,
            cz: 0,
            sections,
        },
    );
}

/// One column at `(0, 0)` whose section `index` is filled with `state`
/// (every other section stays air).
pub(super) fn window_test_seed_column_state(live: &mut LiveSession, index: usize, state: u32) {
    use megu_client::world::{ChunkColumn, StoredSection};
    let state_count = live.world.state_count;
    let mut sections: Vec<StoredSection> = (0..live.world.dimension.section_count())
        .map(|_| StoredSection {
            palette: megu_kernel::PalettedSection::new_single_bounded(0, state_count)
                .expect("air state must fit the bound"),
            block_light: megu_client_mesh::CompactLight::Uniform(0),
            sky_light: megu_client_mesh::CompactLight::Uniform(15),
            biomes: [0; 64],
            has_non_air: false,
        })
        .collect();
    sections[index] = StoredSection {
        palette: megu_kernel::PalettedSection::new_single_bounded(state, state_count)
            .expect("seeded state must fit the bound"),
        block_light: megu_client_mesh::CompactLight::Uniform(0),
        sky_light: megu_client_mesh::CompactLight::Uniform(15),
        biomes: [0; 64],
        has_non_air: true,
    };
    live.world
        .columns
        .insert((0, 0), ChunkColumn { cx: 0, cz: 0, sections });
}

use crate::vanilla_gui_sprites::{
    SpriteAtlasEntry, VanillaGuiSpriteId, VanillaGuiTextureAtlas,
};

use megu_ui::draw::hud_sprite_ids;

pub(in crate::window) fn placement(width: u32, height: u32) -> SpriteAtlasEntry {
    SpriteAtlasEntry {
        uv_min: [0.25, 0.5],
        uv_max: [0.75, 1.0],
        width,
        height,
        nine_slice_border: None,
    }
}

pub(in crate::window) fn main_vm() -> FirstPersonViewmodel {
    FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:diamond_sword".to_owned()),
        held_color_rgb: [1.0; 3],
        is_block: false,
        swing_progress: 0.4,
        use_ticks: 10.0,
        use_duration_ticks: 32.0,
        scoping: false,
        using_kind: FirstPersonUseKind::Eat,
        walk_bob_x: 0.1,
        walk_bob_y: -0.05,
        equip_progress: 0.75,
        ..Default::default()
    }
}

use megu_client_mesh::ber_instancing::{
    VanillaParticleKind, VanillaParticlePayload, VanillaParticleQuad, VanillaParticleWorld,
};

use megu_client::protocol::{ClientPlayEvent, PlayEvent, TeleportSync};

/// Playing app standing in the middle of the seeded floor column, so every
/// horizontal axis has room to walk without meeting a chunk edge.
pub(in crate::window) fn playing_app(yaw_deg: f32) -> GpuApp {
    let mut live = LiveSession::offline_with_null_audio();
    super::tests::window_test_seed_floor_column(&mut live);
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: 8.5,
        y: 65.0,
        z: 8.5,
        yaw: yaw_deg,
        pitch: 0.0,
        flags: 0,
        teleport_id: 1,
    })))
    .unwrap();
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.ui.screen = Screen::InGameHud;
    app.attach_live(live);
    // State the look the session would hold after its `camera_sync`: in an
    // offline session the teleport above does not become `live.pose` (it is
    // still `None` after the event), so a fixture that trusted it silently
    // tested yaw 0 for every argument. Both halves are written because the
    // camera carries the frame look basis and the pose carries the body yaw.
    if let Some(live) = &mut app.live {
        live.pose = Some(PlayerPose {
            feet: [8.5, 65.0, 8.5],
            yaw: yaw_deg,
            pitch: 0.0,
        });
    }
    app.camera.yaw_deg = (yaw_deg + 180.0).rem_euclid(360.0);
    app.camera.pitch_deg = 0.0;
    app
}

/// World-space horizontal displacement of one held key over `frames`
/// rendered frames, measured after the player has settled on the floor.
pub(in crate::window) fn held_key_displacement(yaw_deg: f32, keys: Keys, frames: usize) -> [f64; 2] {
    let mut app = playing_app(yaw_deg);
    app.keys = keys;
    for _ in 0..30 {
        app.advance_frame_movement(1.0 / 60.0, false);
    }
    let start = app.camera.position;
    for _ in 0..frames {
        app.advance_frame_movement(1.0 / 60.0, false);
    }
    let end = app.camera.position;
    [f64::from(end[0] - start[0]), f64::from(end[2] - start[2])]
}

/// Yaw grid for the input-basis class: the eight 45° steps plus values
/// where `sin` and `cos` are both nonzero and unequal, a negative yaw and a
/// yaw just under a wrap. `client-gpu/tests/movement_layering_tests.rs`
/// drives the other input→world entry points over the same grid.
pub(in crate::window) fn yaw_grid() -> Vec<f32> {
    let mut grid: Vec<f32> = (0..8).map(|step| step as f32 * 45.0).collect();
    grid.extend([
        33.7, 78.9, 123.4, 168.75, 216.3, 271.6, 301.25, 359.9, -22.5,
    ]);
    grid
}

/// `(forward, right-positive strafe)` for each key the window feeds the
/// mount seam: every key alone and every diagonal.
pub(in crate::window) const KEY_COMBOS: [(f32, f32); 8] = [
    (1.0, 0.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (0.0, -1.0),
    (1.0, 1.0),
    (1.0, -1.0),
    (-1.0, 1.0),
    (-1.0, -1.0),
];

use crate::live_session::LiveEntityMeta;

use megu_client_mesh::entity_aux_visuals::{entity_flame_quads, FlameBillboard, SpriteCell};

/// `minecraft:zombie`, 0.6 x 1.95 — tall enough for several sheets.
pub(in crate::window) const ZOMBIE: i32 = 124;

pub(in crate::window) fn cells() -> [SpriteCell; 2] {
    // Stand-ins for the two `ModelBakery` cells; the production resolver that
    // reads the artifact and the atlas is `entity_flame_sprite_cells`.
    [[0.0, 0.0, 0.0625, 0.0625], [0.0625, 0.0, 0.0625, 0.0625]]
}

pub(in crate::window) fn billboard() -> FlameBillboard {
    FlameBillboard {
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
    }
}

pub(in crate::window) fn burning_session(eid: i32, flags: Option<u8>) -> (LiveSession, [f64; 3]) {
    let mut live = LiveSession::offline_with_null_audio();
    let pos = [0.0, 64.0, 0.0];
    window_test_add_entity(&mut live, eid, ZOMBIE, pos);
    if let Some(flags) = flags {
        live.entity_metadata.insert(
            eid,
            LiveEntityMeta {
                flags: Some(flags),
                ..LiveEntityMeta::default()
            },
        );
    }
    (live, pos)
}

// -----------------------------------------------------------------
// Seamless portal world view (`megu:portal_seamless_v1` gate family)
// -----------------------------------------------------------------

/// A canonical `SeamlessGateSpec` on the `+Z` source frame — the
/// shape `SeamlessGateSpec::new` hands the mod adapter — with the
/// caller's source/target dimensions and a gate plane at `z = 0`,
/// approached from `+Z`.
pub(in crate::window) fn portal_gate(gate_id: u64, source_dim: &str, target_dim: &str) -> SeamlessGateSpec {
    SeamlessGateSpec::new(
        gate_id,
        source_dim,
        target_dim,
        [0.0, 64.0, 0.0],
        [0.0, 64.0, 8.0],
    )
}

use megu_ui::creative_screen::{
    CreativeItem, CreativeMouseAction, CreativeMouseButton, CreativeTab,
};

pub(in crate::window) fn table() -> &'static megu_proto::ProtocolTable {
    protocol_767_table()
}

pub(in crate::window) fn registry(name: &str) -> Vec<megu_ui::creative_screen::RegistryEntry> {
    creative_registry_entries(table(), name)
}

pub(in crate::window) fn creative_item_id(name: &str) -> i32 {
    let id = table()
        .registry("minecraft:item")
        .and_then(|items| items.id(name))
        .unwrap_or_else(|| panic!("{name} is a protocol-767 item"));
    i32::try_from(id).expect("item ids fit i32")
}

pub(in crate::window) fn creative_app() -> (
    GpuApp,
    std::sync::mpsc::Receiver<crate::live_session::WorkerCommand>,
) {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(256);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.game_mode = crate::live_session::GAME_MODE_CREATIVE;
    live.hud.game_mode = crate::live_session::GAME_MODE_CREATIVE;
    app.live = Some(live);
    app.ensure_creative_assets();
    app.open_creative_inventory();
    assert!(app.creative_inventory.is_some(), "creative screen opened");
    (app, rx)
}

// -----------------------------------------------------------------
// Hold-Tab player faces
// -----------------------------------------------------------------

/// A 2x8 base atlas: one 8x8 named sprite at (0,0) and its typed twin.
pub(in crate::window) fn face_pack_base() -> crate::vanilla_gui_sprites::VanillaGuiTextureAtlas {
    use crate::vanilla_gui_sprites::{SpriteAtlasEntry, VanillaGuiSpriteId};
    let (w, h) = (16u32, 8u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    // Tag the existing sprite's first pixel so a botched blit shows up.
    rgba[3] = 255;
    let entry = SpriteAtlasEntry {
        uv_min: [0.0, 0.0],
        uv_max: [8.0 / 16.0, 1.0],
        width: 8,
        height: 8,
        nine_slice_border: None,
    };
    crate::vanilla_gui_sprites::VanillaGuiTextureAtlas {
        width: w,
        height: h,
        rgba,
        entries: vec![(VanillaGuiSpriteId::Button, entry)],
        named_entries: vec![("widget/button".to_string(), entry)],
    }
}

/// A skin whose head face is a solid red and whose hat layer is a solid
/// blue, so the packed tiles can be told apart.
pub(in crate::window) fn face_pack_skin() -> Vec<u8> {
    let mut skin = vec![0u8; 64 * 64 * 4];
    for y in 8..16 {
        for x in 8..16 {
            let offset = (y * 64 + x) * 4;
            skin[offset..offset + 4].copy_from_slice(&[255, 0, 0, 255]);
        }
    }
    for y in 8..16 {
        for x in 40..48 {
            let offset = (y * 64 + x) * 4;
            skin[offset..offset + 4].copy_from_slice(&[0, 0, 255, 255]);
        }
    }
    skin
}

/// Numeric id of a `minecraft:` item in the pinned 1.21.1 table.
pub(in crate::window) fn workstation_item_id(name: &str) -> u32 {
    megu_proto::ProtocolTable::v767_builtin()
        .registry_id("minecraft:item", name)
        .unwrap_or_else(|| panic!("{name} is a 1.21.1 item"))
}

/// The six vanilla `stonecutting` recipes cut from `minecraft:stone`, in the
/// order `StonecutterMenu.setupRecipeList` offers them.
pub(in crate::window) fn stone_recipes() -> RecipeIndex {
    let mut index = RecipeIndex::new();
    for (id, body) in [
        (
            "minecraft:stone_brick_slab_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":2,"id":"minecraft:stone_brick_slab"}}"#,
        ),
        (
            "minecraft:stone_brick_stairs_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_brick_stairs"}}"#,
        ),
        (
            "minecraft:stone_brick_walls_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_brick_wall"}}"#,
        ),
        (
            "minecraft:stone_bricks_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_bricks"}}"#,
        ),
        (
            "minecraft:stone_slab_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":2,"id":"minecraft:stone_slab"}}"#,
        ),
        (
            "minecraft:stone_stairs_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_stairs"}}"#,
        ),
    ] {
        index
            .load_recipe_json(id, body)
            .unwrap_or_else(|| panic!("{id} loads"));
    }
    index
}
