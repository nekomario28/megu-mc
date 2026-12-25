// SPDX-License-Identifier: LGPL-3.0-or-later
//! FAST-VISUAL-SMOKE lane: ten standalone, high-signal visual smoke tests
//! that run in milliseconds each because eight of the ten never touch a GPU.
//!
//! Each scene drives the *production* seam a windowed frame uses and asserts a
//! structural invariant a regression cannot fake:
//!
//! * `smoke_01_title_screen_en_real_sprites_and_icons` — the title screen is
//!   laid out through [`UiState::render_into_with_gui_atlas`] and painted by
//!   the software rasterizer ([`rasterize_draw_list_with_atlas`]). The 9-sliced
//!   `UiCommand::Sprite` commands must carry the frame's own
//!   `effective_scale(720)` (3 at 1280×720), so a GUI-scale / 9-slice-scale
//!   regression dies on the command buffer before any pixel is compared. When
//!   a local client JAR is discoverable the atlas must carry Vanilla's
//!   `icon/language` and `icon/accessibility` sprites and those two 20×20
//!   corner chips must paint multi-tone texels — the "flat blank grey chip"
//!   class.
//! * `smoke_02_title_and_options_ja_translations` — the same frame with
//!   `ja_jp` selected and the session's real `minecraft/lang/ja_jp.json` bound
//!   through `set_translations`. The rendered `UiCommand::Text` payload has to
//!   equal the table's own value, so a broken `layout.rs` → `translate()` seam
//!   is caught by the string, not by a luma threshold.
//! * `smoke_03_language_screen_all_145_locales` — `discover_session_vanilla_locales`
//!   feeds the Language sub-screen; with a local `17.json` asset store all
//!   Vanilla 1.21.1 languages must be offered, and every visible
//!   `WidgetId::LanguageLocale(_)` row must sit inside the list viewport,
//!   non-overlapping, and paint its whole display name.
//! * `smoke_04_pause_and_f3_overlay` — the pause menu's `Game Menu` header and
//!   button grid, plus the Vanilla two-column F3 overlay: every line backed by
//!   an exact `0x90505050` plate, the right column right-aligned on one shared
//!   edge, and `XYZ:` / `GPU:` painted whole (no clipped tail).
//! * `smoke_05_gpu_first_person_right_hand_and_terrain` — one `GpuRenderer`
//!   frame over the demo chunk scene with an empty right-handed main hand. The
//!   arm-on/arm-off pixel diff centroid must land strictly in the right half
//!   and the bottom-left quadrant must differ on zero pixels — the
//!   inverted-hand defect, measured in rendered GPU pixels.
//! * `smoke_06_gpu_title_and_options_vanilla_parity` — the real GPU title
//!   screen (EN and JA) plus the Options grid over a blurred panorama.
//! * `smoke_07_survival_inventory_and_recipe_book` — the window-0 player
//!   inventory through [`ContainerScreenState::render_device`] at GUI scale 3:
//!   the `container.crafting` title on `InventoryScreen`'s own `(97, 6)` label
//!   origin and *no* `container.inventory` caption, every empty armour/offhand
//!   well blitting its `item/empty_armor_slot_*` silhouette, then the same
//!   screen with the crafting book open — the legacy 147×166
//!   `recipe_book/panel` crop and five 35×27 category tabs parked at
//!   `book.x - 30` / `- 32`, never over a container slot.
//! * `smoke_08_advancements_and_statistics_ja` — `AdvancementsScreen` in
//!   `ja_jp`: the `advancements/window` crop, the tiled
//!   `advancements/backgrounds/stone` viewport, real item-icon ids (never a
//!   fallback letter box) and tab titles straight out of `ja_jp.json`; then
//!   `StatsScreen` with the `gui.stats` header, the `#,##0` counter list, three
//!   footer tabs and the centred Done button, none of them overlapping.
//! * `smoke_09_resource_packs_inworld_icons` — `PackSelectionScreen` over a
//!   live world: 32×32 icon cells carrying real `pack_icon/vanilla` /
//!   `misc/unknown_pack` texels (never a blank grey cell), the
//!   `0xC0101010`→`0xD0101010` scrim, the `inworld_menu_list_background`
//!   columns, and a Done button that stays un-highlighted with the pointer at
//!   `(0, 0)`.
//! * `smoke_10_gpu_f5_player_cape_and_shadow` — a real GPU third-person player
//!   rig with its cape shell on a grass floor, rendered with and without
//!   `EntityOverlayLane::EntityShadow`'s `misc/shadow.png` decal under his
//!   feet: the decal must change ≥50 pixels and the changed pixels' mean luma
//!   must be *strictly darker*, so the opaque white-square bug cannot return.
//!
//! Clean-room contract: the Mojang client JAR and `assets/` store are
//! *optional local inputs*, discovered through the production resolver
//! ([`discover_local_vanilla_jar`], [`discover_local_assets_dir`], which honour
//! `MEGU_VANILLA_JAR`, the launcher caches, `~/.minecraft` and the Flatpak
//! `com.mojang.Minecraft` root) plus the pinned audit corpus path this
//! repository's Python oracles read. Without them every scene falls back to the
//! built-in UI / procedural sprite atlas, still runs all of its pixel
//! invariants, and skips only the assertions that *require* Mojang art.
//!
//! PNG dumps are opt-in through `MEGU_DUMP_GALLERY=<dir>` (the pixel-parity
//! gallery's own contract); with the variable unset nothing touches disk.
//!
//! Every GPU scene acquires its device through
//! [`megu_client_gpu::renderer::gpu_device_for_test`], the single skip owner
//! `tools/gpu_skip_audit.py` accepts.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::entity_overlay_pass::{entity_shadow_overlay, EntityOverlayLane};
use megu_client_gpu::live_session::SessionPaths;
use megu_client_gpu::renderer::{
    gpu_device_for_test, write_rgba_png, FirstPersonViewmodel, GpuRenderer, TexturedEntityBerMesh,
    OFFSCREEN_FORMAT,
};
use megu_client_gpu::title_branding::{
    load_title_branding_from_jar, load_title_panorama_assets, splash_transform, title_brand_layout,
    SPLASH_TEXT_Y_OFFSET,
};
use megu_client_gpu::panorama_pass::vanilla_panorama_angles;
use megu_client_gpu::vanilla_bootstrap::{
    discover_local_assets_dir, discover_local_vanilla_jar, is_valid_jar_candidate,
};
use megu_client_gpu::vanilla_gui_sprites::load_gui_stack;
use megu_client_gpu::vanilla_i18n_data::{
    discover_session_vanilla_locales, load_session_ui_translations,
};
use megu_client_gpu::vanilla_world_assets::{VanillaMiscOverlay, VanillaWorldAssets};
use megu_client_gpu::window::PLAYER_INVENTORY_SCHEMA;
use megu_client_gpu::{build_demo_scene, Camera};
use megu_client_mesh::entity_rig::{
    build_entity_rig_mesh_with_pose, cape_shell_mesh, classify_entity_rig, EntityRigPose,
    PLAYER_ENTITY_TYPE_ID,
};
use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
use megu_client_mesh::RenderBackendPreference;
use megu_core::ui_contract::SpriteId;
use megu_ui::container_screen::{
    ContainerScreenState, GuiSpace, MenuScreenKind, RecipeBookEntry, RecipeBookKind, RecipeBookTab,
    RecipeBookUiState, SlotKind, INVENTORY_TITLE_X, RECIPE_BOOK_PANEL_H, RECIPE_BOOK_PANEL_W,
    VANILLA_INVENTORY_LABEL_INSET, VANILLA_TITLE_X, VANILLA_TITLE_Y,
};
use megu_ui::draw::{
    build_font_atlas, font_atlas, install_font_atlas, rasterize_draw_list_with_atlas,
    tessellate_draw_list, tessellate_draw_list_full, text_width, GuiSpriteAtlas, GuiSpriteEntry,
    GuiSpriteUv, ItemIconAtlas, UiColor, UiCommand, UiDrawList, UiRect,
};
use megu_ui::hud_widgets::{F3DebugOverlay, DEBUG_BACK, DEBUG_EDGE, DEBUG_TEXT};
use megu_ui::resource_packs_screen::{
    PackHit, ResourcePackEntry, ResourcePacksState, INWORLD_MENU_LIST_BACKGROUND_SPRITE,
    UNKNOWN_PACK_SPRITE_KEY,
};
use megu_ui::state::{
    AdvancementFrame, AdvancementNode, AdvancementTab, AvailableLocale, Screen, SettingsLayoutMode,
    SettingsTab, StatisticRow, StatisticsTab, UiLang, UiState, VisualStylePreset, WidgetId,
    STATS_FOOTER_H, STATS_HEADER_H,
};

// ---------------------------------------------------------------------------
// Vanilla inputs — the pinned version the whole client targets
// ---------------------------------------------------------------------------

/// The client version every local Mojang input belongs to.
const VANILLA_VERSION: &str = "1.21.1";
/// The `assets/indexes/<id>.json` id 1.21.1 ships (Mojang's own numbering).
const VANILLA_ASSET_INDEX: &str = "17";
/// Frame extent of the four software-rasterized scenes.
const W: u32 = 1280;
const H: u32 = 720;
/// Frame extent of the GPU scene (16:9, small enough for a fast readback).
const GPU_W: u32 = 640;
const GPU_H: u32 = 360;
/// Vanilla `HeaderAndFooterLayout` bands of `OptionsSubScreen` /
/// `LanguageSelectScreen`, in GUI px at scale 1: the `33` px header the list
/// starts under, and the `53` px language footer it must stop above.
const LANG_HEADER_H: i32 = 33;
const LANG_FOOTER_H: i32 = 53;

// ---------------------------------------------------------------------------
// Opt-in PNG dumps — the pixel-parity gallery's `MEGU_DUMP_GALLERY` contract
// ---------------------------------------------------------------------------

/// `MEGU_DUMP_GALLERY=<dir>` opts into named PNG dumps; unset means the pixel
/// invariants still run but nothing touches the filesystem.
fn dump_dir() -> Option<PathBuf> {
    std::env::var_os("MEGU_DUMP_GALLERY")
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty())
}

fn dump_png(name: &str, width: u32, height: u32, rgba: &[u8]) {
    let Some(dir) = dump_dir() else {
        return;
    };
    let path = dir.join(name);
    write_rgba_png(&path, width, height, rgba)
        .unwrap_or_else(|error| panic!("MEGU_DUMP_GALLERY write of {name} failed: {error}"));
    eprintln!("visual smoke dump: {}", path.display());
}

// ---------------------------------------------------------------------------
// Local Mojang inputs
// ---------------------------------------------------------------------------

fn session_paths() -> SessionPaths {
    SessionPaths::default()
}

/// The client JAR this host can prove Vanilla art with, if any.
///
/// [`discover_local_vanilla_jar`] is the production authority — explicit
/// `MEGU_VANILLA_JAR` launcher handoff, session `versions/<id>`, then the
/// Prism / Modrinth / `~/.minecraft` / Flatpak-Minecraft caches. The only extra
/// probe is the pinned audit corpus (`/data/mcaudit/<id>.jar`) the repository's
/// Python oracles ingest, so a developer host that keeps Vanilla art there
/// exercises the JAR-backed assertions too.
fn client_jar() -> Option<PathBuf> {
    let paths = session_paths();
    if let Some(jar) = discover_local_vanilla_jar(&paths) {
        return Some(jar);
    }
    let audit = Path::new("/data/mcaudit").join(format!("{VANILLA_VERSION}.jar"));
    is_valid_jar_candidate(&audit).then_some(audit)
}

/// The `assets/indexes/17.json` + `objects/` store this host has, if any.
fn local_assets_store() -> Option<PathBuf> {
    let paths = session_paths();
    let index_id = paths
        .asset_index
        .clone()
        .unwrap_or_else(|| VANILLA_ASSET_INDEX.to_owned());
    discover_local_assets_dir(&index_id, &paths)
}

// ---------------------------------------------------------------------------
// GUI-sprite atlas: the real JAR pack, else a deterministic clean-room pack
// ---------------------------------------------------------------------------

/// Edge of one procedurally packed atlas cell, in texels.
const ATLAS_CELL: u32 = 16;
/// Columns in the procedural atlas grid.
const ATLAS_COLS: u32 = 8;

/// One deterministic [`ATLAS_CELL`]² cell: dark frame, key-derived body with a
/// diagonal bevel, and a bright core — multi-toned pixel art, so a scene that
/// paints it cannot be mistaken for flat fallback chrome.
fn atlas_cell(index: usize) -> Vec<u8> {
    let mut cell = vec![0u8; (ATLAS_CELL * ATLAS_CELL * 4) as usize];
    for y in 0..ATLAS_CELL {
        for x in 0..ATLAS_CELL {
            let at = ((y * ATLAS_CELL + x) * 4) as usize;
            let edge = x == 0 || y == 0 || x + 1 == ATLAS_CELL || y + 1 == ATLAS_CELL;
            let core = (4..ATLAS_CELL - 4).contains(&x) && (4..ATLAS_CELL - 4).contains(&y);
            let bevel = ((x + y) % 8) as u8 * 4;
            let px = if core {
                [232, 232, 232, 255]
            } else if edge {
                [18, 18, 22, 255]
            } else {
                [
                    (40 + (index * 37 % 120) as u8).saturating_add(bevel),
                    (40 + (index * 61 % 120) as u8).saturating_add(bevel / 2),
                    (40 + (index * 97 % 120) as u8).saturating_add((x % 4) as u8 * 3),
                    255,
                ]
            };
            cell[at..at + 4].copy_from_slice(&px);
        }
    }
    cell
}

/// Shelf-pack one deterministic cell per `SpriteId` in the UI contract and
/// return the atlas the widget kit's `atlas.has(sprite)` gate accepts.
///
/// The key set comes from [`SpriteId::ALL`], so a sprite added to the contract
/// is packed automatically instead of silently dropping to vector chrome.
fn procedural_sprite_atlas() -> GuiSpriteAtlas {
    let typed: Vec<SpriteId> = SpriteId::ALL.to_vec();
    assert!(
        !typed.is_empty(),
        "the UI contract must carry at least one SpriteId"
    );
    let rows = (typed.len() as u32).div_ceil(ATLAS_COLS).max(1);
    let (width, height) = (ATLAS_COLS * ATLAS_CELL, rows * ATLAS_CELL);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let mut entries = Vec::with_capacity(typed.len());
    for (index, sprite) in typed.iter().copied().enumerate() {
        let (cx, cy) = (
            (index as u32 % ATLAS_COLS) * ATLAS_CELL,
            (index as u32 / ATLAS_COLS) * ATLAS_CELL,
        );
        let cell = atlas_cell(index);
        for row in 0..ATLAS_CELL {
            let src = (row * ATLAS_CELL * 4) as usize;
            let dst = (((cy + row) * width + cx) * 4) as usize;
            let span = (ATLAS_CELL * 4) as usize;
            rgba[dst..dst + span].copy_from_slice(&cell[src..src + span]);
        }
        // Half-texel inset so the 9-slice consumers never sample a neighbour.
        entries.push((
            sprite,
            GuiSpriteEntry {
                uv_min: [
                    (cx as f32 + 0.5) / width as f32,
                    (cy as f32 + 0.5) / height as f32,
                ],
                uv_max: [
                    (cx as f32 + ATLAS_CELL as f32 - 0.5) / width as f32,
                    (cy as f32 + ATLAS_CELL as f32 - 0.5) / height as f32,
                ],
                width: ATLAS_CELL,
                height: ATLAS_CELL,
                nine_slice_border: [0; 4],
            },
        ));
    }
    let atlas = GuiSpriteAtlas::from_packed(width, height, rgba, entries);
    assert_eq!(
        atlas.len(),
        typed.len(),
        "every SpriteId in the contract must pack, or a widget silently falls back"
    );
    atlas
}

/// The atlas a frame draws from plus whether it came out of a real client JAR.
///
/// `true` means the JAR's own `widget/*`, `hud/*` and `icon/*` texels were
/// decoded and packed — the state that makes the JAR-backed assertions
/// meaningful.
/// Load the real local Vanilla 1.21.1 font pack (`ascii.png`, `accented.png`,
/// `nonlatin_european.png`, `unifont_jp.zip`, `unifont.zip`) once per test
/// binary when local Mojang assets exist on this host. Clean-room CI hosts
/// without local Mojang assets keep the built-in 8×8 face cleanly.
fn ensure_local_vanilla_fonts(paths: &SessionPaths) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        if let Some(atlas) = megu_client_gpu::vanilla_font::try_load_local_minecraft_fonts(paths) {
            megu_ui::font_cjk::install_external_font(atlas);
            let sheet = build_font_atlas();
            install_font_atlas(sheet);
        }
    });
}

fn sprite_atlas(jar: Option<&Path>) -> (GuiSpriteAtlas, bool) {
    ensure_local_vanilla_fonts(&session_paths());
    if let Some(jar) = jar {
        let atlas = load_gui_stack(Some(jar), &[])
            .build_full_atlas()
            .to_gui_sprite_atlas_with_hud();
        // The widget kit's `atlas.has(..)` gate is the line between real
        // chrome and vector fallback; an atlas without it proves nothing.
        if atlas.has(SpriteId::Button) {
            return (atlas, true);
        }
        eprintln!(
            "visual smoke: {} decoded no widget sprite, using the procedural atlas",
            jar.display()
        );
    }
    (procedural_sprite_atlas(), false)
}

// ---------------------------------------------------------------------------
// Pixel helpers
// ---------------------------------------------------------------------------

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

/// Rec.709 luma of an 8-bit pixel, 0..=255.
fn luma8(px: [u8; 4]) -> f32 {
    0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2])
}

fn count_matching(rgba: &[u8], predicate: impl Fn([u8; 4]) -> bool) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|px| predicate(**px))
        .count()
}

/// Horizontal neighbour pairs whose luma jumps by more than `threshold` — the
/// crisp-edge census for text and widget borders.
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

/// Distinct RGBA values inside `rect`, clamped to the frame.
fn distinct_colors(rgba: &[u8], width: u32, height: u32, rect: UiRect) -> usize {
    let mut colors: BTreeSet<[u8; 4]> = BTreeSet::new();
    let x0 = rect.x.max(0) as u32;
    let y0 = rect.y.max(0) as u32;
    let x1 = (rect.right().max(0) as u32).min(width);
    let y1 = (rect.bottom().max(0) as u32).min(height);
    for y in y0..y1 {
        for x in x0..x1 {
            colors.insert(pixel_at(rgba, width, x, y));
        }
    }
    colors.len()
}

/// Every `UiCommand::Text` payload in draw order.
fn text_payloads(list: &UiDrawList) -> Vec<&str> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// `true` when the pixel differs from `other` by more than `tol` per channel.
fn pixels_differ(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    a[0].abs_diff(b[0]) > tol
        || a[1].abs_diff(b[1]) > tol
        || a[2].abs_diff(b[2]) > tol
        || a[3].abs_diff(b[3]) > tol
}

/// Pixels differing from `baseline` inside `rect`, clamped to the frame.
fn diff_in_rect(frame: &[u8], baseline: &[u8], width: u32, rect: UiRect, tol: u8) -> usize {
    assert_eq!(frame.len(), baseline.len(), "frames must share an extent");
    let height = (frame.len() / 4) as u32 / width.max(1);
    let mut count = 0usize;
    for y in rect.y.max(0) as u32..(rect.bottom().max(0) as u32).min(height) {
        for x in rect.x.max(0) as u32..(rect.right().max(0) as u32).min(width) {
            let at = ((y * width + x) * 4) as usize;
            if at + 4 > frame.len() {
                continue;
            }
            let a = [frame[at], frame[at + 1], frame[at + 2], frame[at + 3]];
            let b = [
                baseline[at],
                baseline[at + 1],
                baseline[at + 2],
                baseline[at + 3],
            ];
            if pixels_differ(a, b, tol) {
                count += 1;
            }
        }
    }
    count
}

/// X centroid of the pixels that differ between two same-extent frames.
fn diff_centroid_x(frame: &[u8], baseline: &[u8], width: u32, tol: u8) -> Option<f64> {
    assert_eq!(frame.len(), baseline.len(), "frames must share an extent");
    let mut sum = 0u64;
    let mut count = 0u64;
    for row in 0..frame.len() / 4 {
        let at = row * 4;
        let a = [frame[at], frame[at + 1], frame[at + 2], frame[at + 3]];
        let b = [
            baseline[at],
            baseline[at + 1],
            baseline[at + 2],
            baseline[at + 3],
        ];
        if pixels_differ(a, b, tol) {
            sum += (row as u64) % u64::from(width);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some(sum as f64 / count as f64)
}

/// Distinct colours across the texels `key` occupies in `atlas`.
fn sprite_texel_colors(atlas: &GuiSpriteAtlas, key: &str) -> Option<usize> {
    let entry = atlas.named_sprite(key)?;
    if atlas.width == 0 || atlas.height == 0 || atlas.rgba.is_empty() {
        return None;
    }
    let x0 = (entry.uv_min[0] * atlas.width as f32).floor().max(0.0) as u32;
    let y0 = (entry.uv_min[1] * atlas.height as f32).floor().max(0.0) as u32;
    let x1 = (entry.uv_max[0] * atlas.width as f32)
        .ceil()
        .min(atlas.width as f32) as u32;
    let y1 = (entry.uv_max[1] * atlas.height as f32)
        .ceil()
        .min(atlas.height as f32) as u32;
    let mut colors: BTreeSet<[u8; 4]> = BTreeSet::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let at = ((y * atlas.width + x) * 4) as usize;
            if at + 4 > atlas.rgba.len() {
                continue;
            }
            colors.insert([
                atlas.rgba[at],
                atlas.rgba[at + 1],
                atlas.rgba[at + 2],
                atlas.rgba[at + 3],
            ]);
        }
    }
    Some(colors.len())
}

/// Shared non-blank floor for a software-rasterized screen: the menu backdrop
/// covers the frame, so most pixels carry the chrome and text ink.
fn assert_screen_ink(rgba: &[u8], name: &str) {
    assert_eq!(rgba.len(), (W * H * 4) as usize, "{name}: extent mismatch");
    let covered = count_matching(rgba, |px| px[3] > 0);
    assert!(
        covered > (W * H) as usize * 3 / 4,
        "{name}: only {covered} of {} pixels carry chrome — the frame is blank",
        W * H
    );
    let bright = count_matching(rgba, |px| px[3] > 0 && luma8(px) > 200.0);
    assert!(
        bright > 300,
        "{name}: only {bright} bright ink pixels — no legible text"
    );
    let edges = count_crisp_edges(rgba, W, H, 90.0);
    assert!(
        edges > 500,
        "{name}: only {edges} crisp edges — the chrome has no text/button contrast"
    );
}

// ---------------------------------------------------------------------------
// smoke_01 — English title screen: real sprites, real icon chips, exact scale
// ---------------------------------------------------------------------------

#[test]
fn smoke_01_title_screen_en_real_sprites_and_icons() {
    let jar = client_jar();
    let (atlas, jar_gui) = sprite_atlas(jar.as_deref());

    let mut ui = UiState::new();
    assert_eq!(
        ui.screen,
        Screen::Title,
        "a fresh UiState must open on the title screen"
    );
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut list, Some(&atlas));

    // GUI scale is the single fact every 9-sliced sprite below depends on:
    // Vanilla `computeMaxGuiScale` resolves 1280×720 to 3.
    let scale = ui.effective_scale(H);
    assert_eq!(
        scale, 3,
        "1280x720 must resolve GUI scale 3, got {scale} (Vanilla computeMaxGuiScale)"
    );
    let mut sprites = 0usize;
    for command in &list.commands {
        if let UiCommand::Sprite { scale: patched, .. } = command {
            sprites += 1;
            assert_eq!(
                *patched, scale,
                "a 9-sliced sprite carried scale {patched} instead of the frame's \
                 effective_scale({H}) = {scale} — a GUI-scale regression makes every \
                 button border mis-cut"
            );
        }
    }
    assert!(
        sprites >= 6,
        "the title screen emitted only {sprites} sprite commands — the widget kit took \
         its vector-chrome fallback instead of the bound atlas"
    );

    // Title branding: the real JAR wordmark when one is local, the built-in
    // splash pool otherwise. Both are laid out by the production geometry.
    let branding = jar.as_deref().map_or_else(
        megu_client_gpu::title_branding::TitleBrandingAssets::fallback,
        |jar| load_title_branding_from_jar(jar, &[]),
    );
    assert!(
        !branding.splashes.is_empty(),
        "the splash pool is never empty (built-ins always present)"
    );
    let brand = title_brand_layout(W, H, scale);
    assert!(
        brand.logo_rect[2] > 0.0 && brand.logo_rect[2] <= W as f32,
        "the wordmark must stay inside the frame: {:?}",
        brand.logo_rect
    );
    assert!(
        brand.edition_rect[1] >= brand.logo_rect[1],
        "the edition strip sits below the wordmark's top edge: logo={:?} edition={:?}",
        brand.logo_rect,
        brand.edition_rect
    );
    let splash_text = branding.select_splash(7);
    let splash = splash_transform(
        [brand.splash_anchor_x as f32, brand.splash_y as f32],
        text_width(splash_text, 1),
        750,
    );
    assert!(
        splash.scale.is_finite() && splash.scale > 0.0,
        "the splash pose scale must be finite and positive, got {}",
        splash.scale
    );
    assert_eq!(
        splash.apply([0.0, 0.0]),
        [splash.anchor[0], splash.anchor[1]],
        "the splash pose must be anchored at its own pose origin"
    );
    if let Some(jar) = jar.as_deref() {
        assert_eq!(
            branding.source_jar.as_deref(),
            Some(jar),
            "the loader must report the JAR it decoded the branding from"
        );
        assert!(
            branding.has_banner(),
            "{} did not yield the wordmark + MEGU EDITION banner pair; notes: {:?}",
            jar.display(),
            branding.notes
        );
    }

    let rgba = rasterize_draw_list_with_atlas(W, H, &list, &atlas);
    assert_screen_ink(&rgba, "smoke_01");

    // The two Vanilla `SpriteIconButton.CenteredIcon` corner chips.
    let chip = |id: WidgetId| -> UiRect {
        ui.hit_regions
            .iter()
            .find(|region| region.id == id)
            .map(|region| region.rect)
            .unwrap_or_else(|| panic!("the title screen emitted no {id:?} hit region"))
    };
    let language_chip = chip(WidgetId::TitleLanguage);
    let about_chip = chip(WidgetId::TitleAbout);
    for (id, rect) in [
        (WidgetId::TitleLanguage, language_chip),
        (WidgetId::TitleAbout, about_chip),
    ] {
        assert!(
            rect.w == rect.h && rect.w > 0,
            "{id:?} must stay square (Vanilla's 20x20 chip), got {rect:?}"
        );
        let tones = distinct_colors(&rgba, W, H, rect);
        assert!(
            tones >= 4,
            "{id:?} painted only {tones} distinct colours inside {rect:?} — a flat blank \
             chip instead of 9-sliced chrome plus an icon"
        );
    }
    assert!(
        language_chip.bottom() <= H as i32 && about_chip.bottom() <= H as i32,
        "the bottom-row chips must stay inside the frame: language={language_chip:?} \
         about={about_chip:?}"
    );

    if jar_gui {
        // Real JAR art: both Vanilla `icon/*` sprites must be packed, and each
        // must carry multi-tone texels rather than a flat placeholder.
        for key in ["icon/language", "icon/accessibility"] {
            assert!(
                atlas.has_named_sprite(key),
                "the decoded client JAR packed no `{key}` sprite — the corner chips \
                 would fall back to their text caption"
            );
            let tones = sprite_texel_colors(&atlas, key).unwrap_or(0);
            assert!(
                tones >= 4,
                "`{key}` carries only {tones} distinct texels — the icon art did not \
                 survive decoding"
            );
        }
        let language_chip_tones = distinct_colors(&rgba, W, H, language_chip);
        assert!(
            language_chip_tones >= 4,
            "the JAR-backed language chip painted {language_chip_tones} distinct colours"
        );
    } else {
        eprintln!(
            "visual smoke 01: no local client JAR; the icon/* assertions need Mojang art \
             and were skipped (procedural atlas: {} sprites)",
            atlas.len()
        );
    }

    dump_png("smoke_01_title_en.png", W, H, &rgba);
}

// ---------------------------------------------------------------------------
// smoke_02 — Japanese title screen + options grid: real ja_jp.json end to end
// ---------------------------------------------------------------------------

/// `(translation key, built-in Japanese fallback)` for the three labels this
/// scene proves flow from `minecraft/lang/ja_jp.json` into `layout.rs`.
///
/// The fallback column is the `tr(lang, en, ja)` literal `layout.rs` passes as
/// the untranslated default; when the table is bound the rendered text is the
/// table's own value instead (Vanilla ja_jp writes `設定…` / `言語設定…` with a
/// single-character ellipsis, the built-in literals use three dots).
const JA_LABELS: [(&str, &str); 3] = [
    ("menu.singleplayer", "シングルプレイ"),
    ("menu.options", "設定..."),
    ("options.language", "言語..."),
];

#[test]
fn smoke_02_title_and_options_ja_translations() {
    let paths = session_paths();
    let jar = client_jar();
    let (atlas, _) = sprite_atlas(jar.as_deref());

    let mut ui = UiState::new();
    ui.set_locale_code("ja_jp");
    assert_eq!(
        ui.active_locale_code(),
        "ja_jp",
        "selecting the Japanese locale must be observable to the layout"
    );
    assert_eq!(
        ui.lang(),
        megu_ui::state::UiLang::Ja,
        "a ja_jp session must resolve the Japanese UI language"
    );

    let translations = load_session_ui_translations(&paths, "ja_jp");
    if let Some(table) = &translations {
        assert!(
            table.len() > 1_000,
            "the session ja_jp table carries only {} keys — the layered \
             JAR/assets/pack read returned a stub",
            table.len()
        );
        for (key, _) in JA_LABELS {
            assert!(
                table.contains_key(key),
                "the session ja_jp table lost Vanilla's `{key}`"
            );
        }
        ui.set_translations(table.clone());
    } else {
        eprintln!(
            "visual smoke 02: no local ja_jp.json (JAR or 17.json asset store); rendering \
             the built-in Japanese fallbacks"
        );
    }

    // Expected payload for one key: the bound table's value when there is one,
    // else the built-in literal — exactly the `translate(key, tr(..))` seam.
    let expected = |ui: &UiState, key: &str, fallback: &str| ui.translate(key, fallback).to_owned();
    let title_singleplayer = expected(&ui, JA_LABELS[0].0, JA_LABELS[0].1);
    let title_options = expected(&ui, JA_LABELS[1].0, JA_LABELS[1].1);

    let mut title_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut title_list, Some(&atlas));
    let title_texts = text_payloads(&title_list);
    for (label, expected_text) in [
        ("menu.singleplayer", title_singleplayer.as_str()),
        ("menu.options", title_options.as_str()),
    ] {
        assert!(
            title_texts.contains(&expected_text),
            "the Japanese title screen never painted `{expected_text}` for {label}; \
             painted: {title_texts:?}"
        );
        assert!(
            !expected_text.is_ascii(),
            "{label} rendered as `{expected_text}`, which carries no Japanese script"
        );
    }

    // The vanilla options grid carries the `Language...` entry.
    ui.screen = Screen::Settings(SettingsTab::Video);
    ui.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
    let language_label = expected(&ui, JA_LABELS[2].0, JA_LABELS[2].1);
    let mut options_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut options_list, Some(&atlas));
    let options_texts = text_payloads(&options_list);
    assert!(
        options_texts.contains(&language_label.as_str()),
        "the options grid never painted `{language_label}` for options.language; \
         painted: {options_texts:?}"
    );

    // The JAR/assets value must have reached the draw list verbatim, not as the
    // built-in literal that merely resembles it.
    if let Some(table) = &translations {
        for (key, fallback) in JA_LABELS {
            let painted = if key == "options.language" {
                &options_texts
            } else {
                &title_texts
            };
            let vanilla = table.get(key).map(String::as_str).unwrap_or(fallback);
            assert!(
                painted.contains(&vanilla),
                "`{key}` was not painted as ja_jp.json's own value `{vanilla}`"
            );
        }
    }

    let title_rgba = rasterize_draw_list_with_atlas(W, H, &title_list, &atlas);
    assert_screen_ink(&title_rgba, "smoke_02 title");
    let options_rgba = rasterize_draw_list_with_atlas(W, H, &options_list, &atlas);
    assert_screen_ink(&options_rgba, "smoke_02 options");

    dump_png("smoke_02_title_ja.png", W, H, &title_rgba);
    dump_png("smoke_02_options_ja.png", W, H, &options_rgba);
}

// ---------------------------------------------------------------------------
// smoke_03 — LanguageSelectScreen with every installed Vanilla language
// ---------------------------------------------------------------------------

#[test]
fn smoke_03_language_screen_all_145_locales() {
    let paths = session_paths();
    let discovered = discover_session_vanilla_locales(&paths);
    let asset_store = local_assets_store();
    if asset_store.is_some() {
        assert!(
            discovered.len() >= 140,
            "the local {VANILLA_ASSET_INDEX}.json asset store at {} advertises only {} \
             Vanilla languages — the pack.mcmeta / lang-object discovery lost locales",
            asset_store
                .as_ref()
                .map_or_else(String::new, |dir| dir.display().to_string()),
            discovered.len()
        );
    } else {
        eprintln!(
            "visual smoke 03: no local assets/indexes/{VANILLA_ASSET_INDEX}.json store; \
             the Language screen exercises the built-in locale list"
        );
    }

    let jar = client_jar();
    let (atlas, _) = sprite_atlas(jar.as_deref());

    let mut ui = UiState::new();
    ui.screen = Screen::Settings(SettingsTab::Language);
    ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
    if !discovered.is_empty() {
        ui.set_available_locales(
            discovered
                .iter()
                .map(|meta| AvailableLocale {
                    code: meta.code.clone(),
                    display_name: meta.display_name(),
                })
                .collect(),
        );
    }
    let locales = ui.available_locales.len();
    assert!(
        locales >= 16,
        "the Language screen offers only {locales} locales — the built-in fallback list \
         must survive an assets-less checkout"
    );

    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut list, Some(&atlas));

    // The rows the list viewport actually paints, in emit (index) order.
    let mut rows: Vec<(usize, UiRect)> = ui
        .hit_regions
        .iter()
        .filter_map(|region| match region.id {
            WidgetId::LanguageLocale(index) => Some((index, region.rect)),
            _ => None,
        })
        .collect();
    assert!(
        rows.len() >= 4,
        "the Language screen painted only {} locale rows out of {locales}",
        rows.len()
    );
    rows.sort_unstable_by_key(|(index, _)| *index);
    let indices: Vec<usize> = rows.iter().map(|(index, _)| *index).collect();
    assert_eq!(
        indices,
        (0..indices.len()).collect::<Vec<_>>(),
        "the visible locale rows must be the first N languages in order, got {indices:?}"
    );

    let first = rows[0].1;
    assert_eq!(
        first.x,
        rows[rows.len() - 1].1.x,
        "every row shares a left edge"
    );
    assert!(
        first.x >= 0 && first.y >= 0 && first.right() <= W as i32 && first.bottom() <= H as i32,
        "the first locale row leaves the viewport: {first:?}"
    );
    assert!(
        first.y >= LANG_HEADER_H * 3,
        "a locale row must sit below the {}px options header band, got y={}",
        LANG_HEADER_H,
        first.y
    );
    let last_bottom = rows[rows.len() - 1].1.bottom();
    assert!(
        last_bottom <= H as i32 - LANG_FOOTER_H * 3,
        "the last locale row reaches y={last_bottom}, inside the Vanilla {}px language \
         footer band — the list is not clipped to its viewport",
        LANG_FOOTER_H
    );
    for (index, rect) in &rows {
        assert_eq!(
            (rect.w, rect.h),
            (first.w, first.h),
            "row {index} changed size: {rect:?} vs {first:?}"
        );
        assert!(
            rect.x >= 0 && rect.y >= 0 && rect.right() <= W as i32 && rect.bottom() <= H as i32,
            "row {index} leaves the viewport: {rect:?}"
        );
    }
    for pair in rows.windows(2) {
        assert!(
            pair[1].1.y >= pair[0].1.bottom(),
            "locale rows {} and {} overlap: {:?} / {:?}",
            pair[0].0,
            pair[1].0,
            pair[0].1,
            pair[1].1
        );
    }

    // No row may clip its own display name: `LanguageSelectScreen` centers the
    // whole `<name> (<region>)` string, and a clipped label is the defect this
    // scene exists to catch.
    let texts = text_payloads(&list);
    let clipped: Vec<&str> = rows
        .iter()
        .filter_map(|(index, _)| ui.available_locales.get(*index))
        .filter(|locale| {
            !texts.contains(&locale.display_name.as_str())
        })
        .map(|locale| locale.display_name.as_str())
        .collect();
    assert!(
        clipped.is_empty(),
        "{} of {} visible locale rows clipped their display name: {clipped:?}",
        clipped.len(),
        rows.len()
    );

    let rgba = rasterize_draw_list_with_atlas(W, H, &list, &atlas);
    assert_screen_ink(&rgba, "smoke_03 language");

    dump_png("smoke_03_language_145.png", W, H, &rgba);
}

// ---------------------------------------------------------------------------
// smoke_04 — pause menu + the two-column F3 overlay
// ---------------------------------------------------------------------------

/// The pause grid's six Vanilla buttons, top to bottom.
const PAUSE_BUTTONS: [WidgetId; 6] = [
    WidgetId::PauseBackToGame,
    WidgetId::PauseAdvancements,
    WidgetId::PauseStatistics,
    WidgetId::PauseSettings,
    WidgetId::PauseInvite,
    WidgetId::PauseSaveQuit,
];

/// Realistic Vanilla `DebugScreenOverlay` inputs: a 1280×720 frame, a North-
/// hemisphere noon coordinate, and a Vulkan adapter line.
fn vanilla_f3_overlay() -> F3DebugOverlay {
    F3DebugOverlay {
        enabled: true,
        client_version: Some(VANILLA_VERSION.to_owned()),
        fps: Some(144.0),
        frame_ms: Some(6.9),
        visible_sections: Some(432),
        total_sections: Some(1024),
        section_smart_cull: Some(true),
        section_dispatch_stats: None,
        loaded_chunks: Some(625),
        render_distance: Some(12),
        dimension: Some("minecraft:overworld".to_owned()),
        position: Some([-36.277, 75.0, -12.345]),
        block_pos: Some([-37, 75, -13]),
        chunk: Some((-3, -1)),
        section_y: Some(4),
        facing: Some("south".to_owned()),
        facing_axis: Some("Towards positive Z".to_owned()),
        look_deg: Some([0.0, 12.5]),
        biome: Some("minecraft:plains".to_owned()),
        sky_light: Some(15),
        block_light: Some(0),
        entity_count: Some(37),
        target_block: Some((-37, 74, -13, "minecraft:grass_block".to_owned())),
        target_entity: None,
        os: Some("Linux (amd64)".to_owned()),
        display: Some((W, H)),
        backend: Some("Vulkan".to_owned()),
        gpu: Some("AMD Radeon RX 7800 XT".to_owned()),
        memory_used_mb: Some(512),
        memory_total_mb: Some(8192),
        render_scale: Some(100.0),
        shadows: Some(true),
        ..Default::default()
    }
}

#[test]
fn smoke_04_pause_and_f3_overlay() {
    let jar = client_jar();
    let (atlas, _) = sprite_atlas(jar.as_deref());

    // --- Pause menu: `Game Menu` header over the contiguous Vanilla grid.
    let mut ui = UiState::new();
    ui.screen = Screen::Pause;
    let mut pause_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut pause_list, Some(&atlas));
    let pause_texts = text_payloads(&pause_list);
    assert!(
        pause_texts.contains(&"Game Menu"),
        "the pause screen lost Vanilla's `menu.game` header; painted: {pause_texts:?}"
    );
    let mut pause_rows: Vec<UiRect> = Vec::with_capacity(PAUSE_BUTTONS.len());
    for id in PAUSE_BUTTONS {
        let rect = ui
            .hit_regions
            .iter()
            .find(|region| region.id == id)
            .map(|region| region.rect)
            .unwrap_or_else(|| panic!("the pause screen emitted no {id:?} hit region"));
        assert!(
            rect.w > 0 && rect.h > 0 && rect.right() <= W as i32 && rect.bottom() <= H as i32,
            "{id:?} leaves the frame: {rect:?}"
        );
        pause_rows.push(rect);
    }
    // Vanilla stacks the grid on one pitch (`20` px rows, `4` px gap) with no
    // empty hole: the four distinct row tops step by exactly one pitch, and
    // every button sits on one of them.
    let mut grid_rows: Vec<i32> = pause_rows.iter().map(|rect| rect.y).collect();
    grid_rows.dedup();
    assert_eq!(
        grid_rows.len(),
        4,
        "the pause grid must paint four rows, got {grid_rows:?}"
    );
    let pitch = grid_rows[1] - grid_rows[0];
    assert_eq!(
        pitch,
        pause_rows[0].h as i32 + 4 * 3,
        "a pause row pitch is one 20px row plus Vanilla's 4px gap, got {pitch}"
    );
    for pair in grid_rows.windows(2) {
        assert_eq!(
            pair[1] - pair[0],
            pitch,
            "the pause grid rows are not contiguous: {grid_rows:?}"
        );
    }
    let pause_rgba = rasterize_draw_list_with_atlas(W, H, &pause_list, &atlas);
    assert_screen_ink(&pause_rgba, "smoke_04 pause");
    dump_png("smoke_04_pause.png", W, H, &pause_rgba);

    // --- F3 overlay: two columns, one plate per line, nothing clipped away.
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui.hud.debug_overlay = vanilla_f3_overlay();
    let mut hud_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut hud_list, Some(&atlas));

    // Every plate is the exact Vanilla `0x90505050` grey-80 at alpha 144 and is
    // immediately followed by its unshadowed `0xE0E0E0` line.
    let mut left_plates: Vec<UiRect> = Vec::new();
    let mut right_plates: Vec<UiRect> = Vec::new();
    let mut f3_lines: Vec<&str> = Vec::new();
    for (index, command) in hud_list.commands.iter().enumerate() {
        let UiCommand::FillRect { rect, color } = command else {
            continue;
        };
        if *color != DEBUG_BACK {
            continue;
        }
        let Some(UiCommand::Text {
            color: text_color,
            text,
            shadow,
            y,
            ..
        }) = hud_list.commands.get(index + 1)
        else {
            panic!("the F3 plate at {rect:?} is not followed by its line");
        };
        assert_eq!(
            *text_color, DEBUG_TEXT,
            "Vanilla paints F3 text 0xE0E0E0, got {text_color:?}"
        );
        assert!(!*shadow, "Vanilla draws F3 text without a drop shadow");
        assert_eq!(
            rect.h, DEBUG_ROW_H_PX,
            "an F3 plate is one 9px line pitch, got {rect:?}"
        );
        if rect.x < W as i32 / 2 {
            assert_eq!(
                rect.x,
                (DEBUG_EDGE - 1) * 3,
                "the left column's plate starts one GUI px left of Vanilla's x = \
                 {DEBUG_EDGE} glyph edge: {rect:?}"
            );
            left_plates.push(*rect);
        } else {
            right_plates.push(*rect);
        }
        assert!(
            *y < H as i32,
            "the F3 line for {rect:?} was pushed off the frame"
        );
        f3_lines.push(text.as_str());
    }
    assert!(
        left_plates.len() >= 4,
        "the F3 left column painted {} lines",
        left_plates.len()
    );
    assert!(
        right_plates.len() >= 3,
        "the F3 right column painted {} lines",
        right_plates.len()
    );

    // Vanilla right-aligns each right line on its own width, so every right
    // plate shares one right edge and that edge sits on `guiWidth - 2`.
    let right_edge = right_plates[0].right();
    for plate in &right_plates {
        assert_eq!(
            plate.right(),
            right_edge,
            "the F3 right column is not right-aligned: {plate:?} ends on {} not {right_edge}",
            plate.right()
        );
    }
    assert!(
        right_edge >= W as i32 - 3 * 3 && right_edge <= W as i32,
        "the right column ends on {right_edge}, not Vanilla's guiWidth - 2 \
         ({W} physical px): {right_plates:?}"
    );

    // No line may be shortened: Vanilla never appends an ellipsis, and Megu's
    // budget shortens by measured advance only.
    for line in &f3_lines {
        assert!(
            !line.ends_with('…') && !line.ends_with("..."),
            "an F3 line was truncated with an ellipsis: {line:?}"
        );
    }
    let xyz = f3_lines
        .iter()
        .find(|line| line.starts_with("XYZ:"))
        .unwrap_or_else(|| panic!("no XYZ: line in {f3_lines:?}"));
    assert!(
        xyz.ends_with("-12.345") && xyz.contains(" / "),
        "the XYZ: line lost its Z coordinate to the column budget: {xyz:?}"
    );
    let gpu = f3_lines
        .iter()
        .find(|line| line.starts_with("GPU:"))
        .unwrap_or_else(|| panic!("no GPU: line in {f3_lines:?}"));
    assert!(
        gpu.contains("AMD Radeon RX 7800 XT"),
        "the GPU: line lost its adapter name to the column budget: {gpu:?}"
    );

    // The plates have to reach the frame: they are translucent grey over the
    // world, so the buffer must carry both plate coverage and opaque ink.
    let hud_rgba = rasterize_draw_list_with_atlas(W, H, &hud_list, &atlas);
    assert_eq!(hud_rgba.len(), (W * H * 4) as usize);
    let inked = count_matching(&hud_rgba, |px| px[3] > 0);
    assert!(
        inked > 4_000,
        "the F3 frame painted only {inked} non-transparent pixels"
    );
    let plate_px = count_matching(&hud_rgba, |px| px[3] > 100 && px[3] < 200);
    assert!(
        plate_px > 1_000,
        "the F3 frame carries only {plate_px} translucent plate pixels — the \
         0x90505050 backdrops never reached the rasterizer"
    );

    // Control: the same HUD screen with the overlay off must lose all of it.
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    let mut off_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut off_list, Some(&atlas));
    let off_rgba = rasterize_draw_list_with_atlas(W, H, &off_list, &atlas);
    let changed = diff_in_rect(&hud_rgba, &off_rgba, W, UiRect::new(0, 0, W, H), 12);
    assert!(
        changed > 5_000,
        "enabling the F3 overlay changed only {changed} pixels"
    );

    dump_png("smoke_04_f3_hud.png", W, H, &hud_rgba);
}

/// Vanilla `DebugScreenOverlay`'s 9 px line pitch, in physical px at GUI scale
/// 3 (the `1280×720` frame's resolved scale).
const DEBUG_ROW_H_PX: u32 = 9 * 3;

// ---------------------------------------------------------------------------
// smoke_05 — real GPU: empty right-handed first-person arm over the demo world
// ---------------------------------------------------------------------------

/// One capture through the production window frame path.
fn capture(
    renderer: &mut GpuRenderer,
    camera: &Camera,
    fades: &ChunkFadeTracker,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let frame = renderer
        .capture_frame_view(width, height, camera, &atmosphere, fades, 6_000, &[], 0.0)
        .expect("capture_frame_view must succeed on an OFFSCREEN_FORMAT renderer");
    assert_eq!(
        frame.rgba.len(),
        (width * height * 4) as usize,
        "the captured RGBA payload must match the requested extent"
    );
    frame.rgba
}

#[test]
fn smoke_05_gpu_first_person_right_hand_and_terrain() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera {
        position: [8.0, 20.0, 24.0],
        yaw_deg: 0.0,
        pitch_deg: -20.0,
        ..Camera::default()
    };
    renderer
        .upload_scene(&build_demo_scene(camera.position))
        .expect("demo scene upload");
    renderer.upload_world_env_assets(&VanillaWorldAssets::fallback());
    renderer.set_world_is_flat(true);
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    renderer.set_viewmodel_extras(None, false, [1.0, 1.0, 1.0], 0.0);
    renderer.set_offhand_viewmodel_extras(None, false);

    // Both hands empty: `draws_hand(Main, empty)` draws the bare arm through
    // `ItemInHandRenderer.renderPlayerArm`, and an empty off hand draws
    // nothing at all.
    let empty_main_hand = FirstPersonViewmodel {
        visible: true,
        equip_progress: 1.0,
        ..Default::default()
    };
    let hidden = FirstPersonViewmodel::default();
    assert!(!hidden.visible, "the default snapshot hides both hands");

    let fades = ChunkFadeTracker::new();
    renderer.set_first_person_viewmodel(empty_main_hand);
    renderer.set_offhand_viewmodel(hidden.clone());
    let arm_on = capture(&mut renderer, &camera, &fades, GPU_W, GPU_H);

    renderer.set_first_person_viewmodel(hidden);
    let arm_off = capture(&mut renderer, &camera, &fades, GPU_W, GPU_H);

    // The frame is a real one: terrain plus sky over an opaque target, finite
    // and non-blank.
    let opaque = count_matching(&arm_on, |px| px[3] == 255);
    assert!(
        opaque >= (GPU_W * GPU_H) as usize * 99 / 100,
        "only {opaque} of {} pixels are opaque — the world pass left the target \
         uncovered",
        GPU_W * GPU_H
    );
    let mut colors: BTreeSet<[u8; 4]> = BTreeSet::new();
    let mut luma_sum = 0.0f64;
    for px in arm_on.as_chunks::<4>().0 {
        colors.insert(*px);
        luma_sum += f64::from(luma8(*px));
    }
    let mean = luma_sum / f64::from(GPU_W * GPU_H);
    assert!(
        mean.is_finite() && mean > 4.0,
        "the demo frame is blank or non-finite: mean luma {mean}"
    );
    assert!(
        colors.len() > 64,
        "the demo frame carries only {} distinct colours — no terrain",
        colors.len()
    );

    // Handedness, in rendered pixels: the empty arm must occupy the right half
    // and never touch the bottom-left quadrant.
    let footprint = diff_in_rect(
        &arm_on,
        &arm_off,
        GPU_W,
        UiRect::new(0, 0, GPU_W, GPU_H),
        12,
    );
    assert!(
        footprint > 500,
        "the empty main-hand arm changed only {footprint} pixels — nothing was drawn"
    );
    let centroid = diff_centroid_x(&arm_on, &arm_off, GPU_W, 12)
        .expect("the arm footprint must have a centroid");
    assert!(
        centroid > f64::from(GPU_W / 2),
        "the right-handed empty arm's diff centroid sits at x={centroid:.1}, left of the \
         frame centre ({}) — the mirrored/inverted-hand defect",
        GPU_W / 2
    );
    let bottom_left = diff_in_rect(
        &arm_on,
        &arm_off,
        GPU_W,
        UiRect::new(0, (GPU_H / 2) as i32, GPU_W / 2, GPU_H / 2),
        12,
    );
    assert_eq!(
        bottom_left, 0,
        "{bottom_left} arm pixels landed in the frame's bottom-left quadrant — the main \
         hand is on the wrong side of the camera"
    );

    dump_png("smoke_05_fp_hand_terrain.png", GPU_W, GPU_H, &arm_on);
}

// ---------------------------------------------------------------------------
// smoke_06 — real GPU: full 1280×720 Title Screen (EN/JA) & Options (blurred panorama)
// ---------------------------------------------------------------------------

fn strip_builtin_title_wordmark(list: &mut UiDrawList) {
    list.commands.retain(|cmd| {
        !matches!(
            cmd,
            UiCommand::Text { text, .. }
                if matches!(text.as_str(), "MINECRAFT" | "MEGU EDITION")
        )
    });
}

#[test]
fn smoke_06_gpu_title_and_options_vanilla_parity() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let paths = session_paths();
    let jar = client_jar();
    let (atlas, jar_gui) = sprite_atlas(jar.as_deref());

    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    renderer.upload_font_atlas(&font_atlas());
    renderer.upload_gui_sprite_atlas(&atlas);

    let panorama_assets = load_title_panorama_assets(&paths, jar.as_deref(), &[]);
    let has_panorama = panorama_assets.has_panorama()
        && renderer.upload_title_panorama(&panorama_assets, None);
    let (yaw, pitch) = vanilla_panorama_angles(0.0);
    renderer.set_title_panorama_state(has_panorama, yaw, pitch, 1.0);

    let branding = jar.as_deref().map_or_else(
        megu_client_gpu::title_branding::TitleBrandingAssets::fallback,
        |j| load_title_branding_from_jar(j, &[]),
    );
    if jar.is_some() {
        assert!(
            branding.logo_blur && branding.edition_blur,
            "Vanilla 1.21.1 minecraft.png.mcmeta and edition.png.mcmeta declare blur=true"
        );
    }
    renderer.set_title_branding_filtered(
        branding.logo.as_ref(),
        branding.logo_blur,
        branding.edition.as_ref(),
        branding.edition_blur,
    );

    let icons = ItemIconAtlas::default();
    let camera = Camera::default();
    let fades = ChunkFadeTracker::new();

    // 1. Real GPU English Title Screen (1280×720, scale 3)
    let mut ui = UiState::new();
    ui.title_panorama_active = has_panorama;
    let scale = ui.effective_scale(H);
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut list, Some(&atlas));
    if branding.has_banner() {
        strip_builtin_title_wordmark(&mut list);
        let brand = title_brand_layout(W, H, scale);
        let splash = branding.select_splash(7);
        let text_px = text_width(splash, 1);
        let mut splash_list = UiDrawList::new();
        splash_list.text_shadowed_str(
            -((text_px / 2) as i32 * scale as i32),
            SPLASH_TEXT_Y_OFFSET * scale as i32,
            scale,
            UiColor::rgb(255, 255, 0),
            splash,
        );
        let mut splash_mesh = tessellate_draw_list(W, H, &splash_list);
        let transform =
            splash_transform([brand.splash_anchor_x as f32, brand.splash_y as f32], text_px, 0);
        for v in &mut splash_mesh.vertices {
            v.position = transform.apply(v.position);
        }
        renderer.update_title_branding(
            Some(brand.logo_rect),
            Some(brand.edition_rect),
            Some(&splash_mesh),
        );
    }
    let ui_mesh = tessellate_draw_list_full(W, H, &list, &icons, &atlas);
    renderer.update_ui_mesh(W, H, &ui_mesh);
    renderer.set_menu_blur(false, 0);
    let title_en = capture(&mut renderer, &camera, &fades, W, H);
    dump_png("smoke_06_gpu_title_en.png", W, H, &title_en);

    if has_panorama {
        // Panorama must produce rich multi-tone background in the top-left sky/chamber corner.
        let corner_tones = distinct_colors(&title_en, W, H, UiRect::new(0, 0, 200, 120));
        assert!(
            corner_tones >= 64,
            "GPU title panorama corner painted only {corner_tones} distinct colours"
        );
    }
    if branding.has_banner() {
        // Yellow tilted splash pixels must appear around the splash anchor.
        let yellow_px = count_matching(&title_en, |px| px[0] > 210 && px[1] > 210 && px[2] < 40);
        assert!(
            yellow_px >= 80,
            "GPU title screen painted only {yellow_px} yellow splash pixels"
        );
    }
    if jar_gui {
        let edges = count_crisp_edges(&title_en, W, H, 60.0);
        assert!(edges > 2_000, "GPU title screen has too few crisp edges: {edges}");
    }

    // 2. Real GPU Japanese Title Screen (1280×720)
    ui.set_locale_code("ja_jp");
    if let Some(table) = load_session_ui_translations(&paths, "ja_jp") {
        ui.set_translations(table);
    }
    let mut ja_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut ja_list, Some(&atlas));
    if branding.has_banner() {
        strip_builtin_title_wordmark(&mut ja_list);
    }
    let ja_mesh = tessellate_draw_list_full(W, H, &ja_list, &icons, &atlas);
    renderer.update_ui_mesh(W, H, &ja_mesh);
    let title_ja = capture(&mut renderer, &camera, &fades, W, H);
    dump_png("smoke_06_gpu_title_ja.png", W, H, &title_ja);

    // 3. Real GPU Japanese Options Screen with BLURRED Trial Chambers panorama
    ui.screen = Screen::Settings(SettingsTab::Video);
    ui.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
    renderer.update_title_branding(None, None, None);
    let mut opt_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut opt_list, Some(&atlas));
    let opt_mesh = tessellate_draw_list_full(W, H, &opt_list, &icons, &atlas);
    renderer.update_ui_mesh(W, H, &opt_mesh);

    renderer.set_menu_blur(false, 0);
    let opt_sharp = capture(&mut renderer, &camera, &fades, W, H);
    renderer.set_menu_blur(true, 5);
    let opt_blurred = capture(&mut renderer, &camera, &fades, W, H);
    dump_png("smoke_06_gpu_options_ja.png", W, H, &opt_blurred);

    if has_panorama {
        // MenuBlur must visibly blur the Trial Chambers panorama behind Options.
        let bg_diff = diff_in_rect(&opt_sharp, &opt_blurred, W, UiRect::new(0, 0, 180, 140), 4);
        assert!(
            bg_diff > 1_000,
            "Options MenuBlur over panorama changed only {bg_diff} background pixels — \
             panorama blur bypass regression"
        );
    }
}

// ---------------------------------------------------------------------------
// Wave 3 shared helpers — Japanese tables and the `TextureUv` command census
// ---------------------------------------------------------------------------

/// Vanilla GUI scale every `1280×720` scene resolves (`computeMaxGuiScale`).
const SMOKE_SCALE: u32 = 3;

/// Bind the session's real `minecraft/lang/ja_jp.json` (JAR, `17.json` asset
/// store, or pack layer) to `ui`. Returns whether a table was found; without
/// one every scene keeps rendering the built-in Japanese fallbacks and skips
/// only the assertions that *require* Mojang strings.
fn bind_session_ja(ui: &mut UiState) -> bool {
    let Some(table) = load_session_ui_translations(&session_paths(), "ja_jp") else {
        eprintln!(
            "visual smoke: no local ja_jp.json (JAR or {VANILLA_ASSET_INDEX}.json asset \
             store); rendering the built-in Japanese fallbacks"
        );
        return false;
    };
    assert!(
        table.len() > 1_000,
        "the session ja_jp table carries only {} keys — the layered JAR/assets/pack read \
         returned a stub",
        table.len()
    );
    ui.set_translations(table);
    true
}

/// One decoded `TextureUv` command (`UiDrawList::texture_uv` writes it as an
/// `ItemIcon` whose id is the compact `@gui_uv:` payload): the device rect it
/// paints and the normalized GUI-atlas window it samples.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GuiUvQuad {
    rect: UiRect,
    uv: [f32; 4],
}

/// Decode `@gui_uv:<u0>:<v0>:<u1>:<v1>[:<tint>]`; `None` for a real item id.
fn decode_texture_uv(item_id: &str) -> Option<[f32; 4]> {
    let mut parts = item_id.strip_prefix("@gui_uv:")?.split(':');
    let mut uv = [0.0f32; 4];
    for slot in &mut uv {
        *slot = f32::from_bits(u32::from_str_radix(parts.next()?, 16).ok()?);
    }
    Some(uv)
}

/// Every `TextureUv` command of `list`, in draw order.
fn texture_uv_quads(list: &UiDrawList) -> Vec<GuiUvQuad> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::ItemIcon { rect, item_id } => {
                decode_texture_uv(item_id).map(|uv| GuiUvQuad { rect: *rect, uv })
            }
            _ => None,
        })
        .collect()
}

/// `true` when `uv` is exactly `entry`'s whole window.
///
/// The encoder writes `f32::to_bits` into the command payload, so the
/// round-trip is lossless and this compare is exact — a false positive would
/// need a real bug in the encoder.
fn uv_is_whole_sprite(uv: [f32; 4], entry: GuiSpriteUv) -> bool {
    uv[0] == entry.uv_min[0]
        && uv[1] == entry.uv_min[1]
        && uv[2] == entry.uv_max[0]
        && uv[3] == entry.uv_max[1]
}

/// `true` when `uv` lies inside `entry` — a cropped blit of that sprite
/// (Vanilla's `blit` with a source sub-rect, e.g. the tiled advancement
/// background or the rips of a 16×16 tile clipped at a viewport edge).
fn uv_is_inside_sprite(uv: [f32; 4], entry: GuiSpriteUv) -> bool {
    const EPS: f32 = 1e-6;
    uv[0] < uv[2]
        && uv[1] < uv[3]
        && uv[0] >= entry.uv_min[0] - EPS
        && uv[1] >= entry.uv_min[1] - EPS
        && uv[2] <= entry.uv_max[0] + EPS
        && uv[3] <= entry.uv_max[1] + EPS
}

/// Non-blank floor for the *panel* scenes — a container, advancements and
/// statistics frame is greys on grey by design, so
/// [`assert_screen_ink`]'s bright-ink floor does not apply: the backdrop has to
/// cover the frame and the glyph/border pass has to leave crisp edges.
fn assert_frame_ink(rgba: &[u8], name: &str) {
    assert_eq!(rgba.len(), (W * H * 4) as usize, "{name}: extent mismatch");
    let covered = count_matching(rgba, |px| px[3] > 0);
    assert!(
        covered > (W * H) as usize * 3 / 4,
        "{name}: only {covered} of {} pixels carry chrome — the frame is blank",
        W * H
    );
    let edges = count_crisp_edges(rgba, W, H, 40.0);
    assert!(
        edges > 500,
        "{name}: only {edges} crisp edges — no panel outline or glyph contrast"
    );
}

// ---------------------------------------------------------------------------
// smoke_07 — survival inventory + recipe book under real `ja_jp` labels
// ---------------------------------------------------------------------------

/// `InventoryMenu`'s empty-well silhouettes in `SLOT_IDS` order (head, chest,
/// legs, feet) then the offhand shield — the `Slot.getNoItemIcon()` keys
/// `AbstractContainerScreen.renderSlot` blits as 16×16. Pinned here as test
/// oracles; the production painter reads them from `client-ui`.
const EMPTY_SLOT_ICON_KEYS: [&str; 5] = [
    "item/empty_armor_slot_helmet",
    "item/empty_armor_slot_chestplate",
    "item/empty_armor_slot_leggings",
    "item/empty_armor_slot_boots",
    "item/empty_armor_slot_shield",
];

#[test]
fn smoke_07_survival_inventory_and_recipe_book() {
    let mut ui = UiState::new();
    ui.set_locale_code("ja_jp");
    let ja_table = bind_session_ja(&mut ui);
    let lang = ui.lang();
    let title = ui.translate("container.crafting", "Crafting").to_owned();
    assert!(
        !title.is_empty(),
        "`container.crafting` must resolve to a label"
    );

    let jar = client_jar();
    let (atlas, jar_gui) = sprite_atlas(jar.as_deref());

    let space = GuiSpace::from_physical(W as f32, H as f32, SMOKE_SCALE)
        .expect("1280x720 must resolve a GUI space");
    assert_eq!(
        space.logical_size(),
        (W.div_ceil(SMOKE_SCALE), H.div_ceil(SMOKE_SCALE)),
        "`Window.calculateScale` rounds the GUI grid up (ceil(1280/3), ceil(720/3))"
    );
    assert_eq!(
        PLAYER_INVENTORY_SCHEMA.screen,
        MenuScreenKind::Inventory,
        "window 0 must open as `InventoryScreen`"
    );

    let mut screen = ContainerScreenState::new(&PLAYER_INVENTORY_SCHEMA, 0, 1, title.clone());
    screen.set_ui_language(lang);
    let mut list = UiDrawList::new();
    screen.render_device(space, None, &atlas, &mut list);

    let (vw, vh) = (space.logical_w(), space.logical_h());
    let panel = screen.panel_rect(vw, vh);
    let dev = |gui: UiRect| space.to_device_rect(gui);

    // --- 1. The crafting title, on `InventoryScreen`'s own label origin.
    assert_eq!(
        (INVENTORY_TITLE_X, VANILLA_TITLE_Y),
        (97, 6),
        "`InventoryScreen.titleLabelX` / `AbstractContainerScreen.titleLabelY`"
    );
    let texts = text_payloads(&list);
    assert!(
        texts.contains(&title.as_str()),
        "the inventory never painted its `container.crafting` title `{title}`; \
         painted: {texts:?}"
    );
    let painted_at = list
        .commands
        .iter()
        .find_map(|command| match command {
            UiCommand::Text { x, y, text, .. } if text == &title => Some((*x, *y)),
            _ => None,
        })
        .expect("the title must be exactly one Text command");
    let want_at = (
        (panel.x + INVENTORY_TITLE_X) * SMOKE_SCALE as i32,
        (panel.y + VANILLA_TITLE_Y) * SMOKE_SCALE as i32,
    );
    assert_eq!(
        painted_at, want_at,
        "the title must sit at panel-local (97, 6) = {want_at:?}, painted at {painted_at:?}"
    );
    if ja_table {
        assert!(
            !title.is_ascii(),
            "`container.crafting` painted `{title}`, which carries no Japanese script"
        );
    }
    // `InventoryScreen.renderLabels` draws this title *alone*: the other
    // screens' `container.inventory` caption never appears on window 0.
    let caption_at = (
        (panel.x + VANILLA_TITLE_X) * SMOKE_SCALE as i32,
        (panel.y + panel.h as i32 - VANILLA_INVENTORY_LABEL_INSET) * SMOKE_SCALE as i32,
    );
    for forbidden in ["Inventory", "インベントリ"] {
        assert!(
            !texts.contains(&forbidden),
            "the inventory painted the `container.inventory` caption `{forbidden}`"
        );
    }
    assert!(
        !list.commands.iter().any(
            |command| matches!(command, UiCommand::Text { x, y, .. } if (*x, *y) == caption_at)
        ),
        "a caption was painted at the `container.inventory` origin {caption_at:?} — \
         `InventoryScreen` draws the crafting title alone"
    );

    // --- 2. Every empty armour well and the offhand well carry Vanilla's own
    //        `getNoItemIcon` silhouette, sampled from real atlas texels.
    let layout = screen.layout(vw, vh);
    let armor_ordinal = |index: i16| -> Option<usize> {
        PLAYER_INVENTORY_SCHEMA
            .container_slots
            .iter()
            .filter(|def| def.kind == SlotKind::Armor)
            .position(|def| def.index == index)
    };
    let mut wells: Vec<(&'static str, UiRect)> = Vec::new();
    for slot in &layout.slots {
        let key = match slot.kind {
            SlotKind::Armor => {
                armor_ordinal(slot.index).map(|ordinal| EMPTY_SLOT_ICON_KEYS[ordinal])
            }
            SlotKind::Offhand => Some(EMPTY_SLOT_ICON_KEYS[4]),
            _ => None,
        };
        if let Some(key) = key {
            // `renderSlot` blits the silhouette at the slot origin as 16x16.
            wells.push((key, UiRect::new(slot.rect.x, slot.rect.y, 16, 16)));
        }
    }
    assert_eq!(
        wells.len(),
        5,
        "the player inventory owns four armour wells plus the offhand well"
    );
    let quads = texture_uv_quads(&list);
    if jar_gui {
        for (key, gui_rect) in &wells {
            let entry = atlas.named_sprite(key).unwrap_or_else(|| {
                panic!("the client JAR packed no `{key}` — that empty well would paint bare")
            });
            let rect = dev(*gui_rect);
            assert!(
                quads
                    .iter()
                    .any(|quad| quad.rect == rect && uv_is_whole_sprite(quad.uv, entry)),
                "no `{key}` texels landed on the empty well {rect:?} — the silhouette is \
                 missing or blitted into the wrong well"
            );
        }
    } else {
        eprintln!(
            "visual smoke 07: no local client JAR; the `item/empty_armor_slot_*` silhouettes \
             need Mojang art and were skipped (the wells' geometry was still asserted)"
        );
    }

    let rgba = rasterize_draw_list_with_atlas(W, H, &list, &atlas);
    assert_frame_ink(&rgba, "smoke_07 inventory");
    dump_png("smoke_07_inventory_ja.png", W, H, &rgba);

    // --- 3. The crafting book on the same screen: the legacy 147×166
    //        `recipe_book.png` crop, five 35×27 category tabs down its left
    //        edge, and the container shifted right so the pair never overlaps.
    let mut book = RecipeBookUiState::new(RecipeBookKind::Crafting, lang);
    book.open = true;
    book.tabs = vec![RecipeBookTab::all(lang)];
    for (id, label) in [
        ("building", "Building Blocks"),
        ("redstone", "Redstone"),
        ("equipment", "Equipment"),
        ("misc", "Miscellaneous"),
    ] {
        book.tabs.push(RecipeBookTab {
            id: id.to_owned(),
            label: label.to_owned(),
        });
    }
    assert_eq!(
        book.tabs.len(),
        5,
        "`RecipeBookComponent` keeps the All tab plus at most four categories"
    );
    book.entries = vec![
        RecipeBookEntry {
            id: "minecraft:crafting_table".to_owned(),
            output: "minecraft:crafting_table".to_owned(),
            output_name: "Crafting Table".to_owned(),
            output_count: 1,
            tab: "all".to_owned(),
            craftable: true,
            grid: vec![Some("minecraft:oak_planks".to_owned())],
        },
        RecipeBookEntry {
            id: "minecraft:stick".to_owned(),
            output: "minecraft:stick".to_owned(),
            output_name: "Stick".to_owned(),
            output_count: 4,
            tab: "all".to_owned(),
            craftable: true,
            grid: vec![
                Some("minecraft:oak_planks".to_owned()),
                Some("minecraft:oak_planks".to_owned()),
            ],
        },
        RecipeBookEntry {
            id: "minecraft:redstone_torch".to_owned(),
            output: "minecraft:redstone_torch".to_owned(),
            output_name: "Redstone Torch".to_owned(),
            output_count: 1,
            tab: "redstone".to_owned(),
            craftable: false,
            grid: vec![Some("minecraft:redstone".to_owned())],
        },
    ];
    screen.set_recipe_book(book);
    assert!(
        screen.recipe_book_open(),
        "an open snapshot must open the book"
    );

    let mut book_list = UiDrawList::new();
    screen.render_device(space, None, &atlas, &mut book_list);
    let book_panel = screen
        .recipe_book_panel_rect(vw, vh)
        .expect("an open crafting book docks a 147x166 panel");
    assert_eq!(
        (RECIPE_BOOK_PANEL_W, RECIPE_BOOK_PANEL_H),
        (147, 166),
        "Vanilla `RecipeBookComponent` panel crop"
    );
    assert_eq!(
        (book_panel.w as i32, book_panel.h as i32),
        (RECIPE_BOOK_PANEL_W, RECIPE_BOOK_PANEL_H)
    );
    let shifted = screen.panel_rect(vw, vh);
    assert_eq!(
        shifted.y, panel.y,
        "`updateScreenPosition` only moves the container horizontally"
    );
    assert!(
        shifted.x > panel.x,
        "an open book must shift the container right, {0} -> {1}",
        panel.x,
        shifted.x
    );
    let book_dev = dev(book_panel);
    assert!(
        !book_dev.intersects(dev(shifted)),
        "the book panel {book_dev:?} covers the container panel {:?}",
        dev(shifted)
    );
    let book_layout = screen.layout(vw, vh);
    for slot in &book_layout.slots {
        let slot_dev = dev(slot.rect);
        assert!(
            !book_dev.intersects(slot_dev),
            "the open book {book_dev:?} covers slot {} at {slot_dev:?}",
            slot.index
        );
    }
    let book_quads = texture_uv_quads(&book_list);
    if jar_gui {
        let panel_entry = atlas
            .named_sprite("recipe_book/panel")
            .expect("the client JAR crops `recipe_book/panel` out of recipe_book.png");
        assert!(
            book_quads
                .iter()
                .any(|quad| quad.rect == book_dev && uv_is_whole_sprite(quad.uv, panel_entry)),
            "the book never blitted its 147x166 `recipe_book/panel` crop at {book_dev:?}"
        );
    }
    let selected_tab = screen.recipe_book().map_or(0, |book| book.selected_tab);
    for index in 0..5 {
        // `RecipeBookTabButton` parks the selected tab 2 px further left.
        let tab_x = if index == selected_tab { -32 } else { -30 };
        let tab_gui = UiRect::new(
            book_panel.x + tab_x,
            book_panel.y + 3 + index as i32 * 27,
            35,
            27,
        );
        let tab_dev = dev(tab_gui);
        assert_eq!(
            (tab_dev.w, tab_dev.h),
            (35 * SMOKE_SCALE, 27 * SMOKE_SCALE),
            "a `RecipeBookTabButton` is 35x27 GUI px"
        );
        for slot in &book_layout.slots {
            assert!(
                !tab_dev.intersects(dev(slot.rect)),
                "book tab {index} at {tab_dev:?} overlaps slot {} at {:?}",
                slot.index,
                dev(slot.rect)
            );
        }
        if jar_gui {
            let key = if index == selected_tab {
                "recipe_book/tab_selected"
            } else {
                "recipe_book/tab"
            };
            let entry = atlas
                .named_sprite(key)
                .unwrap_or_else(|| panic!("the client JAR packed no `{key}` sprite"));
            assert!(
                book_quads
                    .iter()
                    .any(|quad| quad.rect == tab_dev && uv_is_whole_sprite(quad.uv, entry)),
                "book tab {index} painted no `{key}` texels at {tab_dev:?}"
            );
        }
    }

    let book_rgba = rasterize_draw_list_with_atlas(W, H, &book_list, &atlas);
    assert_frame_ink(&book_rgba, "smoke_07 recipe book");
    dump_png("smoke_07_inventory_recipe_ja.png", W, H, &book_rgba);
}

// ---------------------------------------------------------------------------
// smoke_08 — advancements tree + statistics list under real `ja_jp` labels
// ---------------------------------------------------------------------------

/// `AdvancementsScreen.WINDOW_WIDTH` / `WINDOW_HEIGHT`, in GUI px — the
/// `advancements/window.png` crop vanilla blits before the tab background.
const ADV_WINDOW_GUI: (u32, u32) = (252, 140);

#[test]
fn smoke_08_advancements_and_statistics_ja() {
    let mut ui = UiState::new();
    ui.set_locale_code("ja_jp");
    let ja_table = bind_session_ja(&mut ui);
    let lang = ui.lang();
    let jar = client_jar();
    let (atlas, jar_gui) = sprite_atlas(jar.as_deref());
    let scale = ui.effective_scale(H);
    assert_eq!(
        scale, SMOKE_SCALE,
        "1280x720 must resolve GUI scale 3, got {scale}"
    );

    // --- 1. `AdvancementsScreen`: the 252x140 window, its tab background and
    //        the widget cells, with Mojang's own tab titles.
    let story_title = ui
        .translate(
            AdvancementTab::Story.title_key(),
            AdvancementTab::Story.default_title(),
        )
        .to_owned();
    let husbandry_title = ui
        .translate(
            AdvancementTab::Husbandry.title_key(),
            AdvancementTab::Husbandry.default_title(),
        )
        .to_owned();
    assert_eq!(
        AdvancementTab::ALL.len(),
        5,
        "Vanilla 1.21.1 ships five advancement root tabs"
    );
    let stone_background = "minecraft:textures/gui/advancements/backgrounds/stone.png";
    let husbandry_background = "minecraft:textures/gui/advancements/backgrounds/husbandry.png";
    let nodes = vec![
        AdvancementNode {
            key: "minecraft:story/root".to_owned(),
            parent_id: None,
            tab: AdvancementTab::Story,
            title: "Minecraft".to_owned(),
            description: "The heart and story of the game".to_owned(),
            frame: AdvancementFrame::Task,
            hidden: false,
            x: 0.0,
            y: 0.0,
            done: 1,
            criteria_total: 1,
            icon_item_id: Some("minecraft:grass_block".to_owned()),
            background: Some(stone_background.to_owned()),
        },
        AdvancementNode {
            key: "minecraft:story/mine_stone".to_owned(),
            parent_id: Some("minecraft:story/root".to_owned()),
            tab: AdvancementTab::Story,
            title: "Stone Age".to_owned(),
            description: "Mine stone with your new pickaxe".to_owned(),
            frame: AdvancementFrame::Goal,
            hidden: false,
            x: 1.0,
            y: 0.0,
            done: 0,
            criteria_total: 1,
            icon_item_id: Some("minecraft:stone_pickaxe".to_owned()),
            background: None,
        },
        AdvancementNode {
            key: "minecraft:husbandry/root".to_owned(),
            parent_id: None,
            tab: AdvancementTab::Husbandry,
            title: "Husbandry".to_owned(),
            description: "The world is full of friends and food".to_owned(),
            frame: AdvancementFrame::Task,
            hidden: false,
            x: 0.0,
            y: 0.0,
            done: 0,
            criteria_total: 1,
            icon_item_id: Some("minecraft:wheat".to_owned()),
            background: Some(husbandry_background.to_owned()),
        },
    ];
    ui.screen = Screen::Advancements;
    ui.advancements.sync(nodes, Some(AdvancementTab::Story));

    let mut adv_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut adv_list, Some(&atlas));
    let adv_texts = text_payloads(&adv_list);
    assert!(
        adv_texts.contains(&story_title.as_str()),
        "the advancements window lost its `advancements.story.root.title` header \
         `{story_title}`; painted: {adv_texts:?}"
    );

    let adv_quads = texture_uv_quads(&adv_list);
    if jar_gui {
        let window_entry = atlas
            .named_sprite("advancements/window")
            .expect("the client JAR crops `advancements/window` out of advancements/window.png");
        let window_quad = adv_quads
            .iter()
            .find(|quad| uv_is_whole_sprite(quad.uv, window_entry))
            .unwrap_or_else(|| {
                panic!(
                    "the advancements window never blitted `advancements/window`; \
                     TextureUv quads: {:?}",
                    adv_quads
                )
            });
        assert_eq!(
            (window_quad.rect.w, window_quad.rect.h),
            (
                ADV_WINDOW_GUI.0 * SMOKE_SCALE,
                ADV_WINDOW_GUI.1 * SMOKE_SCALE
            ),
            "`AdvancementsScreen.WINDOW_WIDTH/HEIGHT` is {ADV_WINDOW_GUI:?} GUI px"
        );
        assert!(
            window_quad.rect.x >= 0 && window_quad.rect.right() <= W as i32,
            "the advancements window leaves the frame: {:?}",
            window_quad.rect
        );

        // The tab background: `AdvancementTab.drawContents` tiles the root
        // display's own 16x16 texture across the 234x113 inside viewport.
        let bg_entry = atlas
            .named_sprite("advancements/backgrounds/stone")
            .expect("the client JAR ships advancements/backgrounds/stone.png");
        let mut tiled = 0u64;
        for quad in &adv_quads {
            if uv_is_inside_sprite(quad.uv, bg_entry) {
                tiled += u64::from(quad.rect.w) * u64::from(quad.rect.h);
            }
        }
        let viewport = 234u64 * 113 * u64::from(SMOKE_SCALE) * u64::from(SMOKE_SCALE);
        assert!(
            tiled * 10 >= viewport * 9,
            "the tab background tiled only {tiled} of {viewport} device px — the tree sits on \
             a bare black viewport instead of the stone texture"
        );
    } else {
        eprintln!(
            "visual smoke 08: no local client JAR; the `advancements/window` and tab-background \
             texel assertions need Mojang art and were skipped"
        );
    }

    // Vanilla's `AdvancementWidget.draw` blits `DisplayInfo.getIcon()`: the
    // widget carries the real item id, never a monogram or letter box.
    let item_ids: Vec<&str> = adv_list
        .commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::ItemIcon { item_id, .. } if !item_id.starts_with('@') => {
                Some(item_id.as_str())
            }
            _ => None,
        })
        .collect();
    for want in ["minecraft:grass_block", "minecraft:stone_pickaxe"] {
        assert!(
            item_ids.contains(&want),
            "no advancement widget blitted `{want}`; item icons: {item_ids:?}"
        );
    }

    // No hardcoded transliteration, no truncated label and no letter box: a
    // regression that re-spells a tab title in kana or paints a fallback
    // glyph where the icon belongs dies here.
    for forbidden in ["のうぎょう", "アドベンチ", "アドバンチ"] {
        assert!(
            !adv_texts.iter().any(|text| text.contains(forbidden)),
            "the advancements screen painted the non-Vanilla label `{forbidden}`; \
             painted: {adv_texts:?}"
        );
    }
    assert!(
        !adv_texts.iter().any(|text| text.trim() == "M"),
        "the advancement widget painted a fallback `M` letter box instead of its icon"
    );

    let adv_rgba = rasterize_draw_list_with_atlas(W, H, &adv_list, &atlas);
    assert_frame_ink(&adv_rgba, "smoke_08 advancements");
    dump_png("smoke_08_advancements_ja.png", W, H, &adv_rgba);

    // A tab switch must re-title the window from that tab's own key — ja_jp
    // spells `advancements.husbandry.root.title` `農業`, so an ASCII header here
    // means the table never reached the layout.
    ui.advancements.set_tab(AdvancementTab::Husbandry);
    let mut husbandry_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut husbandry_list, Some(&atlas));
    let husbandry_texts = text_payloads(&husbandry_list);
    assert!(
        husbandry_texts.contains(&husbandry_title.as_str()),
        "after switching to Husbandry the window header is not `{husbandry_title}`; \
         painted: {husbandry_texts:?}"
    );
    if ja_table {
        assert!(
            !husbandry_title.is_ascii(),
            "`advancements.husbandry.root.title` painted `{husbandry_title}`, which carries \
             no Japanese script"
        );
    }
    assert_ne!(
        husbandry_title, "のうぎょう",
        "`advancements.husbandry.root.title` must come from the language table, not a \
         transliteration"
    );

    // --- 2. `StatsScreen`: the `gui.stats` header, the counter list, the three
    //        footer tabs and the centred Done button.
    let rows = vec![
        StatisticRow {
            stat_type_key: String::new(),
            label_key: "stat.minecraft.deaths".to_owned(),
            label: "Number of Deaths".to_owned(),
            tab: StatisticsTab::General,
            value: 42,
        },
        StatisticRow {
            stat_type_key: String::new(),
            label_key: "stat.minecraft.play_time".to_owned(),
            label: "Time Played".to_owned(),
            tab: StatisticsTab::General,
            value: 123_456,
        },
        StatisticRow {
            stat_type_key: "stat_type.minecraft.mined".to_owned(),
            label_key: "block.minecraft.dirt".to_owned(),
            label: "Dirt".to_owned(),
            tab: StatisticsTab::Items,
            value: 9001,
        },
        StatisticRow {
            stat_type_key: "stat_type.minecraft.killed".to_owned(),
            label_key: "entity.minecraft.zombie".to_owned(),
            label: "Zombie".to_owned(),
            tab: StatisticsTab::Mobs,
            value: 7,
        },
    ];
    let first_label = ui
        .translate("stat.minecraft.deaths", "Number of Deaths")
        .to_owned();
    // The `gui.stats` header's untranslated default is the language's own
    // literal (`ctx.vtr("gui.stats", "Statistics", "統計")`), so a host with a
    // `ja_jp` session but no table still paints `統計`.
    let header_fallback = if lang == UiLang::Ja {
        "統計"
    } else {
        "Statistics"
    };
    let header = ui.translate("gui.stats", header_fallback).to_owned();
    let tab_captions: Vec<String> = StatisticsTab::ALL
        .iter()
        .map(|tab| {
            ui.translate(tab.button_key(), tab.default_label())
                .to_owned()
        })
        .collect();
    ui.screen = Screen::Statistics;
    ui.statistics.sync(rows);
    ui.statistics.set_tab(StatisticsTab::General);

    let mut stats_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut stats_list, Some(&atlas));
    let stats_texts = text_payloads(&stats_list);
    assert!(
        stats_texts.contains(&header.as_str()),
        "the statistics screen lost its `gui.stats` header `{header}`; \
         painted: {stats_texts:?}"
    );
    if ja_table {
        assert!(
            !header.is_ascii(),
            "the Japanese statistics header painted `{header}`, which carries no Japanese \
             script"
        );
    }

    // The active tab's rows: label on the left, Vanilla `#,##0` counter right.
    assert!(
        stats_texts.contains(&first_label.as_str()),
        "the General tab never painted `{first_label}`; painted: {stats_texts:?}"
    );
    assert!(
        stats_texts.contains(&"42"),
        "the General tab never painted the `Number of Deaths` counter; \
         painted: {stats_texts:?}"
    );
    assert!(
        stats_texts.contains(&"123,456"),
        "a large counter must keep Vanilla's `#,##0` grouping; painted: {stats_texts:?}"
    );

    let mut tab_rects: Vec<UiRect> = Vec::new();
    for (index, tab) in StatisticsTab::ALL.into_iter().enumerate() {
        let rect = ui
            .hit_regions
            .iter()
            .find(|region| region.id == WidgetId::StatisticsTab(tab))
            .map(|region| region.rect)
            .unwrap_or_else(|| panic!("the statistics footer emitted no {tab:?} tab"));
        assert!(
            rect.w > 0
                && rect.h > 0
                && rect.x >= 0
                && rect.y >= 0
                && rect.right() <= W as i32
                && rect.bottom() <= H as i32,
            "{tab:?} leaves the frame: {rect:?}"
        );
        assert!(
            stats_texts.contains(&tab_captions[index].as_str()),
            "the {tab:?} tab never painted `{}`; painted: {stats_texts:?}",
            tab_captions[index]
        );
        tab_rects.push(rect);
    }
    assert_eq!(
        tab_rects.len(),
        3,
        "`StatsScreen` offers `General` / `Items` / `Mobs`"
    );
    for pair in tab_rects.windows(2) {
        assert!(
            pair[1].x >= pair[0].right(),
            "statistics tabs overlap: {:?} / {:?}",
            pair[0],
            pair[1]
        );
    }
    let done = ui
        .hit_regions
        .iter()
        .find(|region| region.id == WidgetId::StatisticsDone)
        .map(|region| region.rect)
        .unwrap_or_else(|| panic!("the statistics footer emitted no Done button"));
    for tab in &tab_rects {
        assert!(
            !done.intersects(*tab),
            "the Done button {done:?} overlaps the tab row {tab:?}"
        );
    }
    assert!(
        done.bottom() <= H as i32 && done.right() <= W as i32,
        "the Done button leaves the frame: {done:?}"
    );
    let done_label = if lang == UiLang::Ja { "完了" } else { "Done" };
    assert!(
        stats_texts.contains(&done_label),
        "the statistics footer painted no `{done_label}` label; painted: {stats_texts:?}"
    );
    // The list must live between the 33px header band and the 58px footer
    // band, never on top of either.
    let list_top = STATS_HEADER_H * SMOKE_SCALE as i32;
    let list_bottom = H as i32 - STATS_FOOTER_H * SMOKE_SCALE as i32;
    assert!(
        done.y >= list_bottom,
        "the Done button {done:?} intrudes into the counter list (list ends {list_bottom})"
    );
    let counter_y = stats_list
        .commands
        .iter()
        .find_map(|command| match command {
            UiCommand::Text { y, text, .. } if text == "42" => Some(*y),
            _ => None,
        })
        .expect("the `Number of Deaths` counter must be one Text command");
    assert!(
        counter_y >= list_top && counter_y < list_bottom,
        "the counter row at y={counter_y} must sit inside the {list_top}..{list_bottom} list band"
    );

    let stats_rgba = rasterize_draw_list_with_atlas(W, H, &stats_list, &atlas);
    assert_frame_ink(&stats_rgba, "smoke_08 statistics");
    dump_png("smoke_08_statistics_ja.png", W, H, &stats_rgba);
}

// ---------------------------------------------------------------------------
// smoke_09 — Resource Packs over a live world: real pack icons + the scrim
// ---------------------------------------------------------------------------

#[test]
fn smoke_09_resource_packs_inworld_icons() {
    let jar = client_jar();
    let (atlas, jar_gui) = sprite_atlas(jar.as_deref());

    // The built-in `vanilla` pack paints the client JAR's own `pack.png`; a
    // disk pack with no `pack.png` keeps Vanilla's `misc/unknown_pack`.
    let mut vanilla = ResourcePackEntry::vanilla_builtin();
    vanilla.icon_sprite_key = Some("pack_icon/vanilla".to_owned());
    let disk = ResourcePackEntry::new(
        "file/alpha.zip",
        "Alpha Pack",
        "A sample pack that ships no pack.png",
    );

    let mut packs = ResourcePacksState::new(vec![disk], vec![vanilla]);
    packs.set_in_world(true);
    // `(0, 0)` is the frame corner: over neither list row nor the footer, so
    // no button may come back highlighted.
    packs.pointer = Some((0.0, 0.0));

    let mut ui = UiState::new();
    ui.screen = Screen::ResourcePacks;
    ui.resource_packs = packs;
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(W, H, &mut list, Some(&atlas));

    let packs = &ui.resource_packs;
    assert!(packs.in_world, "the scene must paint the in-world form");
    let scale = packs.effective_scale(W as f32, H as f32);
    assert_eq!(
        scale, SMOKE_SCALE,
        "1280x720 must resolve GUI scale 3, got {scale}"
    );
    let hits = packs.hit_regions(W as f32, H as f32);
    let rect_of = |hit: PackHit| -> UiRect {
        hits.iter()
            .find(|region| region.hit == hit)
            .map(|region| region.rect)
            .unwrap_or_else(|| panic!("the screen emitted no {hit:?} hit region"))
    };
    let done = rect_of(PackHit::Done);

    let quads = texture_uv_quads(&list);
    let icon_px = 32 * scale;

    // --- 1. `TransferableSelectionList`'s 32x32 icon cell paints real texels:
    //        the JAR `pack.png` for the built-in pack, `misc/unknown_pack` for
    //        the disk pack that ships none.
    let rgba = rasterize_draw_list_with_atlas(W, H, &list, &atlas);
    for (hit, key) in [
        (PackHit::Available(0), UNKNOWN_PACK_SPRITE_KEY),
        (PackHit::Selected(0), "pack_icon/vanilla"),
    ] {
        let row = rect_of(hit);
        let icon = UiRect::new(row.x, row.y, icon_px, icon_px);
        assert!(
            icon.right() <= W as i32 && icon.bottom() <= H as i32,
            "the {hit:?} icon cell leaves the frame: {icon:?}"
        );
        if jar_gui {
            let entry = atlas.named_sprite(key).unwrap_or_else(|| {
                panic!("the client JAR packed no `{key}` — the pack icon cell would paint blank")
            });
            assert!(
                quads
                    .iter()
                    .any(|quad| quad.rect == icon && uv_is_whole_sprite(quad.uv, entry)),
                "the {hit:?} icon cell at {icon:?} sampled no `{key}` texels"
            );
        }
        // Non-uniform pixels: a blank grey rectangle carries one colour.
        let tones = distinct_colors(&rgba, W, H, icon);
        assert!(
            tones >= 4,
            "the {hit:?} pack icon cell painted only {tones} distinct colours inside \
             {icon:?} — a blank placeholder instead of the pack artwork"
        );
        let mut rgb = BTreeSet::new();
        for y in icon.y.max(0) as u32..(icon.bottom().max(0) as u32).min(H) {
            for x in icon.x.max(0) as u32..(icon.right().max(0) as u32).min(W) {
                let px = pixel_at(&rgba, W, x, y);
                rgb.insert([px[0], px[1], px[2]]);
            }
        }
        assert!(
            rgb.len() >= 4,
            "the {hit:?} pack icon cell carries only {} distinct RGB triples",
            rgb.len()
        );
    }

    // --- 2. `renderTransparentBackground`'s two-stop scrim, `0xC0101010` down
    //        to `0xD0101010`, replaces the title screen's menu backdrop.
    let scrim = list.commands.iter().any(|command| match command {
        UiCommand::FillRect { rect, color } => {
            rect.x == 0
                && rect.y == 0
                && rect.w == W
                && color.r == 16
                && color.g == 16
                && color.b == 16
                && (0xC0..=0xD0).contains(&color.a)
        }
        _ => false,
    });
    assert!(
        scrim,
        "an in-world Resource Packs frame painted no `0xC0101010`/`0xD0101010` scrim band"
    );
    let corner = pixel_at(&rgba, W, 0, 0);
    assert!(
        corner[3] >= 0xB0 && luma8(corner) < 40.0,
        "the scrim corner is {corner:?} — the in-world backdrop never reached the rasterizer"
    );

    // --- 3. `AbstractSelectionList.INWORLD_MENU_LIST_BACKGROUND` behind both
    //        columns, which is what makes the lists readable over the world.
    if jar_gui {
        let entry = atlas
            .named_sprite(INWORLD_MENU_LIST_BACKGROUND_SPRITE)
            .expect("the client JAR ships `inworld_menu_list_background`");
        let columns = quads
            .iter()
            .filter(|quad| uv_is_whole_sprite(quad.uv, entry))
            .count();
        assert_eq!(
            columns, 2,
            "the in-world lists painted {columns} `inworld_menu_list_background` columns, \
             expected one per list"
        );
    }

    // --- 4. `Done` stays in its resting skin while the pointer is at (0, 0):
    //        a latched hover highlight from a previous frame is the defect.
    let done_face = |sprite: SpriteId| {
        list.commands.iter().any(|command| match command {
            UiCommand::Sprite {
                rect,
                sprite: painted,
                ..
            } => *rect == done && *painted == sprite,
            _ => false,
        })
    };
    if atlas.has(SpriteId::Button) {
        assert!(
            done_face(SpriteId::Button),
            "the Done button at {done:?} painted no `widget/button` face"
        );
        assert!(
            !done_face(SpriteId::ButtonHighlighted),
            "the Done button at {done:?} is still highlighted while the pointer sits at (0, 0) \
             — a latched hover skin"
        );
    } else {
        eprintln!(
            "visual smoke 09: the atlas carries no `widget/button`; the Done hover-skin \
             assertion was skipped"
        );
    }
    assert!(
        !hits
            .iter()
            .any(|region| region.hit == PackHit::Done && region.rect.contains(0, 0)),
        "the pointer at (0, 0) must not land inside the Done button"
    );

    assert_frame_ink(&rgba, "smoke_09 resource packs");
    dump_png("smoke_09_resource_packs_inworld.png", W, H, &rgba);
}

// ---------------------------------------------------------------------------
// smoke_10 — real GPU: 3rd-person player + cape shell + the entity shadow lane
// ---------------------------------------------------------------------------

/// Camera placed at `eye` and turned to look exactly at `target` — the angles
/// are derived, never guessed, so a shadow that must be under the player is
/// provably in frame.
fn look_at_camera(eye: [f32; 3], target: [f32; 3]) -> Camera {
    let d = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
    let horizontal = (d[0] * d[0] + d[2] * d[2]).sqrt();
    Camera {
        position: eye,
        yaw_deg: d[0].atan2(-d[2]).to_degrees(),
        pitch_deg: d[1].atan2(horizontal).to_degrees(),
        ..Camera::default()
    }
}

/// One world-space shadow decal quad: `renderShadow`'s `misc/shadow.png` disc
/// spans unit UVs, so the sheet itself supplies the radial falloff.
fn shadow_quad_mesh(center: [f32; 3], radius: f32) -> ExtrudedMesh {
    let (cx, y, cz) = (center[0], center[1], center[2]);
    ExtrudedMesh {
        quads: vec![ExtrudedQuad {
            positions: [
                [cx - radius, y, cz - radius],
                [cx - radius, y, cz + radius],
                [cx + radius, y, cz + radius],
                [cx + radius, y, cz - radius],
            ],
            normal: [0.0, 1.0, 0.0],
            uv: [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            tint_index: -1,
        }],
    }
}

#[test]
fn smoke_10_gpu_f5_player_cape_and_shadow() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };

    // The protocol-767 player rig, with `CapeLayer`'s cloak shell enabled.
    let spec =
        classify_entity_rig(PLAYER_ENTITY_TYPE_ID).expect("entity_type_id 128 must classify");
    assert!(spec.is_player, "entity_type_id 128 must be the player rig");
    let rig = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            cape_visible: true,
            ..EntityRigPose::default()
        },
    );
    assert!(
        rig.quads.len() >= 24,
        "the player rig must emit >=24 quads (head+body+limbs+overlays), got {}",
        rig.quads.len()
    );
    let cape = cape_shell_mesh(&rig);
    assert!(
        !cape.quads.is_empty(),
        "`CapeLayer` must contribute its own cloak shell to the staged rig"
    );
    assert!(
        cape.quads.len() < rig.quads.len(),
        "the cape shell is a subset of the rig, not a second copy of the body"
    );

    // `build_demo_scene`'s heightmap is `h = 6 + ((7x + 11z + xz) % 5)` and the
    // `x = 4` column reduces to `6 + (28 + 15z) % 5 = 9` for every `z`, so the
    // block at `(4, 8, 8)` is grass with its top face on the plane `y = 9`.
    // Standing there puts the player on flat ground with nothing taller than
    // his feet inside the shadow quad.
    let (feet_x, feet_y, feet_z) = (4.5f32, 9.0f32, 8.5f32);
    let eye = [feet_x, 13.5, 13.5];
    let camera = look_at_camera(eye, [feet_x, feet_y + 0.9, feet_z]);
    assert!(
        camera.pitch_deg < -20.0 && camera.pitch_deg > -70.0,
        "the camera must look down at the player and the grass, got pitch {}",
        camera.pitch_deg
    );

    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer
        .upload_scene(&build_demo_scene(camera.position))
        .expect("demo scene upload");
    let world = VanillaWorldAssets::load_from_jar_and_packs(client_jar().as_deref(), &[]);
    renderer.upload_world_env_assets(&world);
    renderer.set_world_is_flat(true);
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    renderer.set_viewmodel_extras(None, false, [1.0, 1.0, 1.0], 0.0);
    renderer.set_offhand_viewmodel_extras(None, false);
    // `RenderType.ENTITY_SHADOW` binds `misc/shadow.png` standalone.
    renderer.set_entity_shadow_texture(&world);
    if world
        .misc_overlays
        .contains_key(&VanillaMiscOverlay::EntityShadow)
    {
        eprintln!("visual smoke 10: staging `misc/shadow.png` for the entity shadow lane");
    }

    let meshes: Vec<TexturedEntityBerMesh<'_>> = vec![(
        &rig,
        [feet_x, feet_y, feet_z],
        [1.0, 1.0, 1.0],
        None,
        Some((15, 15)),
        None,
    )];
    renderer.set_entity_and_ber_meshes_textured(meshes, |_, _, _| (15, 15));

    let fades = ChunkFadeTracker::new();

    // 1. The player alone.
    renderer.set_entity_additive_overlays(&[]);
    let without_shadow = capture(&mut renderer, &camera, &fades, GPU_W, GPU_H);

    // 2. The same frame with `renderShadow`'s decal directly under his feet.
    //    In vanilla `renderShadow` shrinks the quad to ~0.5-1 block; 0.6 keeps
    //    the whole decal on the flat `y = 9` plane around him.
    let shadow = shadow_quad_mesh([feet_x, feet_y + 0.02, feet_z], 0.6);
    let overlay = entity_shadow_overlay(&shadow, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(
        overlay.lane,
        EntityOverlayLane::EntityShadow,
        "the staged overlay must ride the alpha-composited shadow lane"
    );
    assert_eq!(
        overlay.uv, None,
        "`misc/shadow.png` is bound standalone, never through an atlas window"
    );
    renderer.set_entity_additive_overlays(&[overlay]);
    assert_eq!(
        renderer.entity_overlay_quad_counts(),
        (0, 0, 0),
        "the shadow is an alpha composite: the three additive lanes must stay empty"
    );
    let with_shadow = capture(&mut renderer, &camera, &fades, GPU_W, GPU_H);

    // The frame is a real one: terrain plus sky over an opaque target.
    let opaque = count_matching(&with_shadow, |px| px[3] == 255);
    assert!(
        opaque >= (GPU_W * GPU_H) as usize * 99 / 100,
        "only {opaque} of {} pixels are opaque — the world pass left the target uncovered",
        GPU_W * GPU_H
    );

    // 3. A rig-less control, proving the camera really frames the player.
    renderer.set_entity_additive_overlays(&[]);
    renderer.set_entity_and_ber_meshes_textured(Vec::new(), |_, _, _| (15, 15));
    let without_player = capture(&mut renderer, &camera, &fades, GPU_W, GPU_H);
    let player_px = diff_in_rect(
        &without_shadow,
        &without_player,
        GPU_W,
        UiRect::new(0, 0, GPU_W, GPU_H),
        12,
    );
    assert!(
        player_px > 500,
        "the staged player rig changed only {player_px} pixels — an invisible player passes \
         every structural check but this one"
    );

    // --- The shadow invariant: it must darken pixels under the player. An
    // opaque white or transparent decal (the "white square" defect) cannot.
    let mut changed = 0usize;
    let mut luma_with = 0.0f64;
    let mut luma_without = 0.0f64;
    for (a, b) in with_shadow
        .as_chunks::<4>()
        .0
        .iter()
        .zip(without_shadow.as_chunks::<4>().0)
    {
        if !pixels_differ(*a, *b, 12) {
            continue;
        }
        changed += 1;
        luma_with += f64::from(luma8(*a));
        luma_without += f64::from(luma8(*b));
    }
    assert!(
        changed >= 50,
        "the entity shadow changed only {changed} pixels under the player — no decal reached \
         the ground, or it paints an opaque white square nothing distinguishes"
    );
    let mean_with = luma_with / changed as f64;
    let mean_without = luma_without / changed as f64;
    assert!(
        mean_with < mean_without,
        "the shadow's changed pixels average luma {mean_with:.2} against {mean_without:.2} \
         without it — the decal is *brightening* the ground instead of darkening it"
    );
    assert!(
        mean_with + 1.0 < mean_without,
        "the shadow only darkened its footprint by {:.2} luma — an almost-invisible decal",
        mean_without - mean_with
    );

    dump_png("smoke_10_gpu_player_shadow.png", GPU_W, GPU_H, &with_shadow);
}

// ---------------------------------------------------------------------------
// smoke_11 — Vanilla 1.21.1 SelectWorld, CreateWorld, Multiplayer+Friends, Mods
// ---------------------------------------------------------------------------

#[test]
fn smoke_11_singleplayer_multiplayer_and_mods_ja() {
    let mut ui = UiState::new();
    ui.set_locale_code("ja_jp");
    let _ja_table = bind_session_ja(&mut ui);
    let jar = client_jar();
    let (atlas, jar_gui) = sprite_atlas(jar.as_deref());
    let scale = ui.effective_scale(H);
    assert_eq!(scale, SMOKE_SCALE);

    let render_screen = |ui: &mut UiState| {
        let mut list = UiDrawList::new();
        ui.render_into_with_gui_atlas(W, H, &mut list, Some(&atlas));
        list
    };
    let collect_texts = |list: &UiDrawList| -> Vec<String> {
        list.commands
            .iter()
            .filter_map(|cmd| match cmd {
                UiCommand::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };

    // 1. Vanilla `SelectWorldScreen`: search box + world list + 2-row footer.
    ui.singleplayer.worlds = vec!["New World".to_owned(), "Survival Base".to_owned()];
    ui.singleplayer.selected = Some(0);
    ui.navigate(Screen::Singleplayer);
    let sp_list = render_screen(&mut ui);
    let sp_texts = collect_texts(&sp_list);
    assert!(
        sp_texts.iter().any(|t| t.contains("New World")),
        "SelectWorldScreen must paint the saved world row: {sp_texts:?}"
    );
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::SingleplayerSeedField),
        "SelectWorldScreen must not cram the Create World seed form onto the list"
    );
    if jar_gui {
        assert!(
            atlas.named_sprite("misc/unknown_server").is_some(),
            "client JAR must pack `misc/unknown_server` for world/server list rows"
        );
    }
    let sp_rgba = rasterize_draw_list_with_atlas(W, H, &sp_list, &atlas);
    assert_frame_ink(&sp_rgba, "smoke_11 singleplayer");
    dump_png("smoke_11_singleplayer_ja.png", W, H, &sp_rgba);

    // 2. Vanilla `CreateWorldScreen`: dedicated form + 2-button footer.
    ui.navigate(Screen::CreateWorld);
    let cw_list = render_screen(&mut ui);
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::SingleplayerSeedField),
        "CreateWorldScreen must host the seed field"
    );
    let cw_rgba = rasterize_draw_list_with_atlas(W, H, &cw_list, &atlas);
    assert_frame_ink(&cw_rgba, "smoke_11 create world");
    dump_png("smoke_11_create_world_ja.png", W, H, &cw_rgba);

    // 3. Vanilla `JoinMultiplayerScreen` + tasteful Vanilla+ Friends chip.
    ui.multiplayer.servers = vec![megu_ui::state::MultiplayerServerEntry {
        name: "Megu Official".to_owned(),
        address: "play.example.com".to_owned(),
        port: 25565,
    }];
    ui.multiplayer.selected = Some(0);
    ui.navigate(Screen::Multiplayer);
    let mp_list = render_screen(&mut ui);
    let mp_texts = collect_texts(&mp_list);
    assert!(
        !mp_texts.iter().any(|t| t == "サーバーに接"),
        "JoinMultiplayerScreen must never truncate Join Server caption: {mp_texts:?}"
    );
    for cmd in &mp_list.commands {
        let color = match cmd {
            UiCommand::FillRect { color, .. }
            | UiCommand::BorderRect { color, .. }
            | UiCommand::Text { color, .. } => color,
            _ => continue,
        };
        assert!(
            !(color.r == 0x55 && color.g == 0xFF && color.b == 0x55),
            "neon-green chrome must not appear on JoinMultiplayerScreen: {cmd:?}"
        );
    }
    let mp_rgba = rasterize_draw_list_with_atlas(W, H, &mp_list, &atlas);
    assert_frame_ink(&mp_rgba, "smoke_11 multiplayer");
    dump_png("smoke_11_multiplayer_ja.png", W, H, &mp_rgba);

    // 4. `Mods & Packs` with Vanilla 1.21.1 chrome + real JAR sprites.
    ui.navigate(Screen::ModManager);
    let mm_list = render_screen(&mut ui);
    for cmd in &mm_list.commands {
        let color = match cmd {
            UiCommand::FillRect { color, .. } | UiCommand::BorderRect { color, .. } => color,
            _ => continue,
        };
        assert!(
            !(color.r == 0x55 && color.g == 0xFF && color.b == 0x55),
            "neon-green chrome must not appear on Mods & Packs: {cmd:?}"
        );
    }
    let mm_rgba = rasterize_draw_list_with_atlas(W, H, &mm_list, &atlas);
    assert_frame_ink(&mm_rgba, "smoke_11 mods and packs");
    dump_png("smoke_11_mods_and_packs_ja.png", W, H, &mm_rgba);
}
