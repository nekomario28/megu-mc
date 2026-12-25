// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla asset bootstrap: JAR ingest, GUI sprite atlas, fonts, skins and the official extras store.

use super::*;

/// Re-key the loaded Vanilla GUI rectangles onto Megu's stable logical ids.
///
/// `VanillaGuiTextureAtlas::to_gui_sprite_atlas` intentionally keeps only
/// widget chrome in the legacy contract map, so the window — the boundary
/// that owns host asset loading — installs these additional bindings without
/// changing the shared atlas loader.
///
/// Every packed GUI texture binds its Vanilla id: the path relative to
/// `textures/gui/` without `.png`, and — for the `sprites/` tree — without
/// that prefix either, because a GUI sprite id *is* the path under
/// `textures/gui/sprites/` (`blitSprite`'s argument). One rule covers
/// `hud/*`, `container/*`, `widget/*` and the `book.png` sheet, so a new
/// painter never needs a new host table entry. `mob_effect/*` icons arrive
/// from the atlas extractor already keyed, without a `.png` suffix, so that
/// strip is optional.
pub(in crate::window) fn install_logical_gui_sprite_bindings(
    atlas: &mut megu_ui::draw::GuiSpriteAtlas,
    textures: &crate::vanilla_gui_sprites::VanillaGuiTextureAtlas,
) {
    use crate::vanilla_gui_sprites::VanillaGuiSpriteId as V;
    use megu_ui::draw::hud_sprite_ids as hud;
    const TYPED: &[(&str, V)] = &[
        (hud::HOTBAR, V::Hotbar),
        (hud::HOTBAR_SELECTION, V::HotbarSelection),
        (hud::CROSSHAIR, V::Crosshair),
        (hud::EXPERIENCE_BAR_BACKGROUND, V::XpBarBg),
        (hud::EXPERIENCE_BAR_PROGRESS, V::XpBarFill),
        (hud::HEART_CONTAINER, V::HeartContainer),
        (hud::HEART_FULL, V::HeartFull),
        (hud::HEART_HALF, V::HeartHalf),
        (hud::FOOD_EMPTY, V::FoodEmpty),
        (hud::FOOD_FULL, V::FoodFull),
        (hud::ARMOR_EMPTY, V::ArmorEmpty),
        (hud::ARMOR_FULL, V::ArmorFull),
    ];
    for (key, id) in TYPED {
        if let Some(entry) = textures.entry(*id) {
            atlas.insert_named_sprite(*key, entry.to_gui_entry());
        }
    }
    for (name, entry) in &textures.named_entries {
        let relative = name.strip_suffix(".png").unwrap_or(name);
        let key = relative.strip_prefix("sprites/").unwrap_or(relative);
        if key.is_empty() {
            continue;
        }
        atlas.insert_named_sprite(key, entry.to_gui_entry());
    }
}

// ---------------------------------------------------------------------------
// Hold-Tab player faces
// ---------------------------------------------------------------------------
//
// Vanilla `PlayerTabOverlay` prints an 8x8 player face left of every name, taken
// from that player's skin (`PlayerFaceRenderer` blits the head's front face at
// 8,8 and its hat overlay at 40,8 of the 64x64 sheet). The HUD paints sprites
// out of one GUI sprite atlas, so the faces have to live there: the packer below
// appends one face and one hat tile per listed player to the bottom of the loaded
// atlas and binds them as `player_face/<label>` / `player_hat/<label>` — the same
// keys `layout::hud_player_list` resolves. Nothing is invented: the tiles are
// copied out of the resolved skin (or the UUID's official default skin), and an
// absent binding means the HUD draws its placeholder, not a fake face.

/// Source offset of the head front face inside a normalised player skin.
pub(in crate::window) const SKIN_FACE_ORIGIN: (u32, u32) = (8, 8);

/// Source offset of the hat overlay layer.
pub(in crate::window) const SKIN_HAT_ORIGIN: (u32, u32) = (40, 8);

/// Vanilla's tab-list face size, in skin pixels.
pub(in crate::window) const TAB_FACE_PX: u32 = 8;

/// Largest packed GUI atlas height this client will grow to; a roster that would
/// exceed it keeps the placeholder heads.
pub(in crate::window) const MAX_PACKED_ATLAS_H: u32 = 4096;

/// Copy one 8x8 layer out of a player skin sheet, or `None` for a sheet that is
/// not a usable 64x64-or-larger RGBA image.
pub(in crate::window) fn skin_layer_rgba(sheet: &[u8], width: u32, height: u32, origin: (u32, u32)) -> Option<Vec<u8>> {
    if width < 64
        || height < 64
        || sheet.len() != width as usize * height as usize * 4
    {
        return None;
    }
    let (ox, oy) = origin;
    if ox + TAB_FACE_PX > width || oy + TAB_FACE_PX > height {
        return None;
    }
    let row_bytes = TAB_FACE_PX as usize * 4;
    let mut out = Vec::with_capacity(row_bytes * TAB_FACE_PX as usize);
    for row in 0..TAB_FACE_PX {
        let start = (((oy + row) * width + ox) * 4) as usize;
        out.extend_from_slice(sheet.get(start..start + row_bytes)?);
    }
    Some(out)
}

/// Blit one 8x8 RGBA tile into a packed atlas image at `(x, y)`.
pub(in crate::window) fn blit_face_tile(dst: &mut [u8], atlas_w: u32, x: u32, y: u32, tile: &[u8]) -> Option<()> {
    let row_bytes = TAB_FACE_PX as usize * 4;
    if tile.len() != row_bytes * TAB_FACE_PX as usize {
        return None;
    }
    for (row, source_row) in tile.chunks_exact(row_bytes).enumerate() {
        let start = (((y + row as u32) * atlas_w + x) * 4) as usize;
        dst.get_mut(start..start + row_bytes)?
            .copy_from_slice(source_row);
    }
    Some(())
}

/// Append the roster's 8x8 faces (and hat layers) to `base` and bind them.
///
/// The atlas grows downwards, so every existing placement keeps its *pixel*
/// rectangle — its normalised UVs are rescaled to the new height instead of
/// being reinterpreted against a taller image, which would shift every widget's
/// sprite. `None` when nothing could be packed, so the caller keeps the atlas it
/// already had rather than shipping a half-written one.
pub(in crate::window) fn pack_player_faces(
    base: &crate::vanilla_gui_sprites::VanillaGuiTextureAtlas,
    faces: &[(String, Vec<u8>, Vec<u8>)],
) -> Option<crate::vanilla_gui_sprites::VanillaGuiTextureAtlas> {
    use crate::vanilla_gui_sprites::SpriteAtlasEntry;
    if faces.is_empty() || base.width == 0 || base.height == 0 {
        return None;
    }
    if base.rgba.len() != base.width as usize * base.height as usize * 4 {
        return None;
    }
    // One face and its hat side by side per cell.
    let cell = TAB_FACE_PX * 2;
    let per_row = (base.width / cell) as usize;
    if per_row == 0 {
        return None;
    }
    let strip_rows = faces.len().div_ceil(per_row) as u32;
    let new_h = base
        .height
        .checked_add(strip_rows.checked_mul(TAB_FACE_PX)?)?;
    if new_h > MAX_PACKED_ATLAS_H {
        return None;
    }
    let mut rgba = vec![0u8; base.width as usize * new_h as usize * 4];
    rgba[..base.rgba.len()].copy_from_slice(&base.rgba);

    let scale_v = base.height as f32 / new_h as f32;
    let rescale = |entry: &SpriteAtlasEntry| SpriteAtlasEntry {
        uv_min: [entry.uv_min[0], entry.uv_min[1] * scale_v],
        uv_max: [entry.uv_max[0], entry.uv_max[1] * scale_v],
        ..*entry
    };
    let mut grown = base.clone();
    grown.height = new_h;
    grown.entries = base
        .entries
        .iter()
        .map(|(id, entry)| (*id, rescale(entry)))
        .collect();
    grown.named_entries = base
        .named_entries
        .iter()
        .map(|(name, entry)| (name.clone(), rescale(entry)))
        .collect();

    let uv = |x: u32, y: u32| [x as f32 / base.width as f32, y as f32 / new_h as f32];
    let mut packed = 0usize;
    for (index, (label, face, hat)) in faces.iter().enumerate() {
        let col = (index % per_row) as u32;
        let row = (index / per_row) as u32;
        let tile_y = base.height + row * TAB_FACE_PX;
        let face_x = col * cell;
        let hat_x = face_x + TAB_FACE_PX;
        if blit_face_tile(&mut rgba, base.width, face_x, tile_y, face).is_none()
            || blit_face_tile(&mut rgba, base.width, hat_x, tile_y, hat).is_none()
        {
            continue;
        }
        let face_entry = SpriteAtlasEntry {
            uv_min: uv(face_x, tile_y),
            uv_max: uv(face_x + TAB_FACE_PX, tile_y + TAB_FACE_PX),
            width: TAB_FACE_PX,
            height: TAB_FACE_PX,
            nine_slice_border: None,
        };
        grown.named_entries.push((
            megu_ui::hud_widgets::tab_face_sprite_key(label),
            face_entry,
        ));
        grown.named_entries.push((
            megu_ui::hud_widgets::tab_hat_sprite_key(label),
            SpriteAtlasEntry {
                uv_min: uv(hat_x, tile_y),
                uv_max: uv(hat_x + TAB_FACE_PX, tile_y + TAB_FACE_PX),
                ..face_entry
            },
        ));
        packed += 1;
    }
    if packed == 0 {
        return None;
    }
    grown.rgba = rgba;
    Some(grown)
}

/// FNV-1a content fingerprint for arm-skin dedup — cheap enough to run
/// every frame and sensitive enough that a re-skinned player always
/// re-uploads.
pub(in crate::window) fn arm_skin_fingerprint(rgba: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in rgba {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Delayed asset bootstrap: resolving the per-version metadata URL is itself
/// network I/O, so the disk lane's resolver thread performs manifest -> version
/// JSON first and only then starts `vanilla_bootstrap`'s bounded asset worker.
/// [`DeferredBootstrapStage`] holds whichever stage is current, so `progress()`
/// reads the download worker directly instead of polling it in a spin loop.
pub(in crate::window) struct DeferredVanillaAssetsBootstrap {
    stage: Arc<Mutex<DeferredBootstrapStage>>,
}

/// Resolver-stage progress plus, once the resolver got there, the download
/// worker handle whose own state carries `Downloading`/`Ready`/`Failed`.
pub(in crate::window) struct DeferredBootstrapStage {
    progress: crate::vanilla_bootstrap::AssetBootstrapProgress,
    inner: Option<crate::vanilla_bootstrap::VanillaAssetsBootstrap>,
}

impl DeferredVanillaAssetsBootstrap {
    /// A handle whose resolver job has not been queued yet.
    fn begin() -> Self {
        Self {
            stage: Arc::new(Mutex::new(DeferredBootstrapStage {
                progress: crate::vanilla_bootstrap::AssetBootstrapProgress::FetchingIndex,
                inner: None,
            })),
        }
    }

    fn stage(&self) -> Arc<Mutex<DeferredBootstrapStage>> {
        Arc::clone(&self.stage)
    }

    fn progress(&self) -> crate::vanilla_bootstrap::AssetBootstrapProgress {
        // Lock order is always stage -> download worker; the worker only ever
        // publishes into its own state, so this nesting cannot deadlock.
        let guard = self.stage.lock().unwrap_or_else(|err| err.into_inner());
        match guard.inner.as_ref() {
            Some(inner) => inner.progress(),
            None => guard.progress.clone(),
        }
    }
}

pub(in crate::window) fn set_deferred_asset_progress(
    stage: &Mutex<DeferredBootstrapStage>,
    progress: crate::vanilla_bootstrap::AssetBootstrapProgress,
) {
    let mut guard = stage.lock().unwrap_or_else(|err| err.into_inner());
    guard.progress = progress;
}

/// `1.21.1`-style version directory slug: letters, digits, `.`, `_` and `-`,
/// bounded — the resolver joins it into `<gameDir>/versions/<id>/`.
pub(in crate::window) fn valid_version_slug(version_id: &str) -> bool {
    !version_id.is_empty()
        && version_id.len() <= 64
        && version_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Resolver thread body for one deferred asset bootstrap attempt. Every step is
/// off the frame thread: the version JSON comes from the installed launcher
/// profile when present, else the Mojang manifest chain.
pub(in crate::window) fn spawn_deferred_asset_resolver(
    version_id: String,
    paths: crate::live_session::SessionPaths,
    stage: Arc<Mutex<DeferredBootstrapStage>>,
) {
    let worker_stage = Arc::clone(&stage);
    let spawned = thread::Builder::new()
        .name("megu-vanilla-assets-resolve".to_owned())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                deferred_assets_bootstrap_run(&version_id, &paths, &worker_stage)
            }));
            if outcome.is_err() {
                set_deferred_asset_progress(
                    &worker_stage,
                    crate::vanilla_bootstrap::AssetBootstrapProgress::Failed(
                        "asset metadata resolver crashed".into(),
                    ),
                );
            }
        })
        .is_ok();
    if !spawned {
        set_deferred_asset_progress(
            &stage,
            crate::vanilla_bootstrap::AssetBootstrapProgress::Failed(
                "asset metadata resolver thread could not start".into(),
            ),
        );
    }
}

pub(in crate::window) fn mojang_metadata_url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "piston-meta.mojang.com" | "launchermeta.mojang.com" | "launcher.mojang.com"
    )
}

pub(in crate::window) fn fetch_mojang_text(url: &str, cap: usize) -> Result<String, String> {
    if !mojang_metadata_url_allowed(url) {
        return Err("refusing non-Mojang metadata URL".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        .timeout_recv_body(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .build()
        .into();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| format!("metadata request failed: {e}"))?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(cap as u64)
        .read_to_vec()
        .map_err(|e| format!("read metadata: {e}"))?;
    String::from_utf8(bytes).map_err(|_| "metadata is not UTF-8".into())
}

pub(in crate::window) fn manifest_version_url_window(manifest_text: &str, version_id: &str) -> Result<String, String> {
    let json = megu_core::json::parse_json(manifest_text)
        .map_err(|e| format!("invalid version manifest: {e}"))?;
    let versions = json
        .get("versions")
        .and_then(megu_core::json::JsonValue::as_array)
        .ok_or_else(|| "version manifest has no versions array".to_owned())?;
    for entry in versions {
        if entry.get("id").and_then(megu_core::json::JsonValue::as_str) == Some(version_id) {
            let url = entry
                .get("url")
                .and_then(megu_core::json::JsonValue::as_str)
                .ok_or_else(|| "version entry has no url".to_owned())?;
            if !mojang_metadata_url_allowed(url) {
                return Err("version metadata URL is not allowlisted".into());
            }
            return Ok(url.to_owned());
        }
    }
    Err(format!(
        "version {version_id:?} is absent from the Mojang manifest"
    ))
}

pub(in crate::window) fn local_version_json_url(
    paths: &crate::live_session::SessionPaths,
    version_id: &str,
) -> Option<Result<(String, String), String>> {
    let game_dir = paths.game_dir.as_deref()?;
    let path = game_dir
        .join("versions")
        .join(version_id)
        .join(format!("{version_id}.json"));
    let text = std::fs::read_to_string(path).ok()?;
    Some(
        crate::vanilla_bootstrap::parse_asset_index_ref(&text)
            .map(|index| (index.id, "local-version-json".to_owned()))
            .map_err(|err| err.to_string()),
    )
}

pub(in crate::window) fn deferred_assets_bootstrap_run(
    version_id: &str,
    paths: &crate::live_session::SessionPaths,
    stage: &Mutex<DeferredBootstrapStage>,
) {
    let resolved = match local_version_json_url(paths, version_id) {
        Some(Ok((index_id, version_url))) => Ok((index_id, version_url)),
        Some(Err(err)) => Err(err),
        None => {
            let manifest = fetch_mojang_text(
                crate::vanilla_bootstrap::VANILLA_MANIFEST_URL,
                4 * 1024 * 1024,
            )
            .and_then(|text| manifest_version_url_window(&text, version_id));
            manifest.and_then(|version_url| {
                fetch_mojang_text(&version_url, 1024 * 1024).and_then(|version_text| {
                    crate::vanilla_bootstrap::parse_asset_index_ref(&version_text)
                        .map(|index| (index.id, version_url))
                })
            })
        }
    };
    let (index_id, version_url) = match resolved {
        Ok(resolved) => resolved,
        Err(err) => {
            set_deferred_asset_progress(
                stage,
                crate::vanilla_bootstrap::AssetBootstrapProgress::Failed(err),
            );
            return;
        }
    };
    // A local launcher JSON has no remote URL to re-read; the public worker
    // requires the canonical URL for provenance, so use the manifest chain in
    // that rare case. Most cache-only installs take the remote path above.
    let version_url = if version_url == "local-version-json" {
        match fetch_mojang_text(
            crate::vanilla_bootstrap::VANILLA_MANIFEST_URL,
            4 * 1024 * 1024,
        )
        .and_then(|text| manifest_version_url_window(&text, version_id))
        {
            Ok(url) => url,
            Err(err) => {
                set_deferred_asset_progress(
                    stage,
                    crate::vanilla_bootstrap::AssetBootstrapProgress::Failed(err),
                );
                return;
            }
        }
    } else {
        version_url
    };
    let Some(inner) = crate::vanilla_bootstrap::spawn_vanilla_assets_bootstrap(
        &index_id,
        &version_url,
        paths,
        crate::vanilla_bootstrap::AssetTierFilter::All,
    ) else {
        set_deferred_asset_progress(
            stage,
            crate::vanilla_bootstrap::AssetBootstrapProgress::Failed(
                "asset bootstrap endpoints failed validation".into(),
            ),
        );
        return;
    };
    // The download worker publishes its own progress; `progress()` reads it
    // through this handle, so this thread neither waits nor spins.
    let mut guard = stage.lock().unwrap_or_else(|err| err.into_inner());
    guard.inner = Some(inner);
}

pub(in crate::window) fn extract_item_icon_cell(atlas: &megu_ui::draw::ItemIconAtlas, name: &str) -> Option<Vec<u8>> {
    let [u0, v0, u1, v1] = atlas.uv(name)?;
    let x0 = (u0 * atlas.width as f32).floor() as u32;
    let y0 = (v0 * atlas.height as f32).floor() as u32;
    let x1 = (u1 * atlas.width as f32).ceil() as u32;
    let y1 = (v1 * atlas.height as f32).ceil() as u32;
    if x1 <= x0 || y1 <= y0 || x1 > atlas.width || y1 > atlas.height {
        return None;
    }
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in y0..y1 {
        let start = ((y * atlas.width + x0) * 4) as usize;
        rgba.extend_from_slice(&atlas.rgba[start..start + width * 4]);
    }
    Some(rgba)
}

/// Face textures one cube-block item model binds, already rewritten into the
/// item-icon atlas' own id space (`minecraft:block/oak_log_top` →
/// `minecraft:oak_log_top`, because
/// [`build_item_icon_atlas`](crate::recipe_ingest::build_item_icon_atlas)
/// keys `textures/{item,block}/*` by bare stem).
pub(in crate::window) struct CubeItemFaces {
    top: String,
    side: String,
    /// `grass_block`-style secondary side layer, alpha-composited over
    /// `side` before lighting.
    overlay: Option<String>,
}

/// Resolve a cube-block item's per-face textures from the resident model
/// stack.
///
/// Vanilla's `models/block/cube_column.json` binds `end` to UP/DOWN and `side`
/// to the four horizontal faces, and `models/item/oak_log.json` is
/// `{"parent":"minecraft:block/oak_log"}` with
/// `{"end":"block/oak_log_top","side":"block/oak_log"}` — so the top face of
/// a log icon is the ring texture, not the bark. `cube_bottom_top` blocks use
/// `top`/`side`, and grass-family blocks add an `overlay`. Only models that
/// bind a distinct up-face slot are reported; every other item keeps its jar
/// sprite untouched.
pub(in crate::window) fn cube_item_faces(
    models: &megu_client_mesh::model_baker::ResourcePackModelStack,
    item: &str,
) -> Option<CubeItemFaces> {
    let (namespace, stem) = item.split_once(':')?;
    // Block items have no `models/item` file unless one was authored, so try
    // the item model first (it may carry overrides) and then the block model.
    for model in [
        format!("{namespace}:item/{stem}"),
        format!("{namespace}:block/{stem}"),
    ] {
        let Ok(textures) = models.resolved_textures(&model) else {
            continue;
        };
        let top = textures
            .get("end")
            .or_else(|| textures.get("top"))
            .map(String::as_str);
        let Some(top) = top else {
            continue;
        };
        let side = textures
            .get("side")
            .or_else(|| textures.get("all"))
            .map(String::as_str)
            .unwrap_or(top);
        return Some(CubeItemFaces {
            top: icon_id_from_texture(top),
            side: icon_id_from_texture(side),
            overlay: textures.get("overlay").map(|id| icon_id_from_texture(id)),
        });
    }
    None
}

/// `minecraft:block/oak_log_top` → `minecraft:oak_log_top` — the id
/// [`build_item_icon_atlas`](crate::recipe_ingest::build_item_icon_atlas)
/// files that sprite under. Bare ids (`oak_log`) are `minecraft:`-relative.
pub(in crate::window) fn icon_id_from_texture(texture: &str) -> String {
    let (namespace, path) = texture
        .split_once(':')
        .map_or(("minecraft", texture), |(ns, path)| (ns, path));
    let stem = path
        .strip_prefix("block/")
        .or_else(|| path.strip_prefix("item/"))
        .unwrap_or(path);
    format!("{namespace}:{stem}")
}

/// Rewrite the item icons of cube blocks into isometric cube renders.
///
/// This is the `3D Blocks & Skins` opt-in's producer, never a default-path
/// step: vanilla draws a block item's icon from the item model
/// (`models/item/<item>` with `display.gui`), so with the switch off the atlas
/// keeps exactly the pixels
/// [`build_item_icon_atlas`](crate::recipe_ingest::build_item_icon_atlas)
/// baked from the jar sprites and this function reports `0`.
///
/// Participation comes from the jar, not from item names. `models` is the
/// resident block-model stack
/// ([`CompiledAssetMeta::model_stack`](crate::live_session::CompiledAssetMeta));
/// an icon is rewritten only when its model resolves through that stack and
/// binds a distinct up-face texture slot (`cube_column`'s `end`,
/// `cube_bottom_top`'s `top`), with an optional `overlay` layer composited
/// over the sides the way `grass_block` needs. A model the stack cannot
/// describe keeps its vanilla sprite, and the token allowlist this replaced is
/// gone rather than re-tabulated.
pub fn upgrade_ui_item_icon_atlas_with_3d_blocks(
    atlas: &mut megu_ui::draw::ItemIconAtlas,
    models: Option<&megu_client_mesh::model_baker::ResourcePackModelStack>,
) -> usize {
    const CELL: u32 = megu_ui::draw::ITEM_ICON_CELL;
    let Some(models) = models else {
        return 0;
    };
    // Every distinct sprite cell the bake needs, owned here so all borrowed
    // `SpriteRgba` views below outlive the render.
    let mut cells: Vec<(String, Vec<u8>)> = Vec::new();
    let mut faced: Vec<(String, usize, usize, Option<usize>)> = Vec::new();
    let names: Vec<String> = atlas.ids().map(str::to_owned).collect();
    for name in names {
        let Some(faces) = cube_item_faces(models, &name) else {
            continue;
        };
        let Some(top_cell) = extract_item_icon_cell(atlas, &faces.top)
            .filter(|rgba| rgba.len() == (CELL * CELL * 4) as usize)
        else {
            continue;
        };
        // The item's own cell is `textures/block/<stem>.png` for overriding
        // models — the bark of a log — which vanilla uses for both vertical
        // faces.
        let Some(base) = extract_item_icon_cell(atlas, &name)
            .filter(|rgba| rgba.len() == (CELL * CELL * 4) as usize)
        else {
            continue;
        };
        let top = cell_slot(&mut cells, &faces.top, top_cell);
        let side_cell = if faces.side == name {
            None
        } else {
            extract_item_icon_cell(atlas, &faces.side)
                .filter(|rgba| rgba.len() == (CELL * CELL * 4) as usize)
        };
        let side = match side_cell {
            Some(rgba) => cell_slot(&mut cells, &faces.side, rgba),
            None => cell_slot(&mut cells, &name, base),
        };
        let overlay = faces.overlay.as_ref().and_then(|overlay| {
            extract_item_icon_cell(atlas, overlay)
                .filter(|rgba| rgba.len() == (CELL * CELL * 4) as usize)
                .map(|rgba| cell_slot(&mut cells, overlay, rgba))
        });
        faced.push((name, top, side, overlay));
    }

    let mut faced_inputs = std::collections::BTreeMap::new();
    for (name, top, side, overlay) in &faced {
        let top = SpriteRgba::new(CELL, CELL, &cells[*top].1);
        let side = SpriteRgba::new(CELL, CELL, &cells[*side].1);
        let overlay = overlay.map(|index| SpriteRgba::new(CELL, CELL, &cells[index].1));
        faced_inputs.insert(name.clone(), (top, side, side, overlay, None));
    }

    let upgraded = upgrade_item_icon_atlas_with_3d_block_faces(&faced_inputs, CELL);
    let mut replaced = 0usize;
    for (name, rgba) in &upgraded {
        let Some([u0, v0, u1, v1]) = atlas.uv(name) else {
            continue;
        };
        let x0 = (u0 * atlas.width as f32).floor() as u32;
        let y0 = (v0 * atlas.height as f32).floor() as u32;
        let x1 = (u1 * atlas.width as f32).ceil() as u32;
        let y1 = (v1 * atlas.height as f32).ceil() as u32;
        if x1 - x0 != CELL || y1 - y0 != CELL {
            continue;
        }
        for row in 0..CELL {
            let dst = (((y0 + row) * atlas.width + x0) * 4) as usize;
            let src = (row * CELL * 4) as usize;
            atlas.rgba[dst..dst + (CELL * 4) as usize]
                .copy_from_slice(&rgba[src..src + (CELL * 4) as usize]);
        }
        replaced += 1;
    }
    replaced
}

/// The pixels one item-icon upload hands the renderer.
pub(in crate::window) struct StagedItemIconAtlas {
    /// First-person hand surface texturing: always the atlas as the jar
    /// sprites baked it, so the held item never inherits the inventory-icon
    /// rewrite (vanilla renders held items from the item model).
    pub(in crate::window) hand_rgba: Vec<u8>,
    /// Atlas cells the opt-in isometric rewrite replaced; `0` on the default
    /// path, which is the invariant a stock install relies on.
    pub(in crate::window) replaced: usize,
}

/// Decide one item-icon atlas upload from the live settings.
///
/// The window calls this with `self.ui.settings.visual`; the default
/// [`VisualStyleSettings`] has `blocks_and_skins_3d == false`, so the icons
/// stay exactly the jar item-model output and `replaced` is `0`. The
/// isometric raster only runs behind that explicit opt-in.
pub(in crate::window) fn stage_item_icon_atlas_pixels(
    atlas: &mut megu_ui::draw::ItemIconAtlas,
    models: Option<&megu_client_mesh::model_baker::ResourcePackModelStack>,
    visual: &VisualStyleSettings,
) -> StagedItemIconAtlas {
    // Snapshot before any rewrite: both hand passes sample this same atlas
    // through `set_viewmodel_extras` UV rects, and they must see vanilla
    // pixels even while the inventory icons are opted in.
    let hand_rgba = atlas.rgba.clone();
    let replaced = if visual.blocks_and_skins_3d {
        upgrade_ui_item_icon_atlas_with_3d_blocks(atlas, models)
    } else {
        0
    };
    StagedItemIconAtlas {
        hand_rgba,
        replaced,
    }
}

/// Index of `name`'s cell in `cells`, storing `rgba` on first use.
pub(in crate::window) fn cell_slot(cells: &mut Vec<(String, Vec<u8>)>, name: &str, rgba: Vec<u8>) -> usize {
    if let Some(index) = cells.iter().position(|(existing, _)| existing == name) {
        return index;
    }
    cells.push((name.to_owned(), rgba));
    cells.len() - 1
}

impl GpuApp {
    pub fn ensure_vanilla_official_extras(&mut self) -> bool {
        if self.vanilla_official_extras.is_some() {
            return true;
        }
        let jar = self.active_title_jar();
        let assets_dir = self
            .session_paths
            .assets_dir
            .as_ref()
            .filter(|path| path.is_dir());
        let asset_index = self.session_paths.asset_index.as_deref().unwrap_or("17");
        self.vanilla_official_extras = Some(VanillaOfficialExtras::load(
            jar.as_deref(),
            assets_dir.map(std::path::PathBuf::as_path),
            asset_index,
        ));
        true
    }

    pub fn vanilla_official_extras(&self) -> Option<&VanillaOfficialExtras> {
        self.vanilla_official_extras.as_ref()
    }

    pub fn entity_appearance(&self) -> Option<&RuntimeEntityAppearanceAtlas> {
        self.entity_appearance.as_ref()
    }

    pub fn official_builtin_resource_packs(&self) -> Vec<(String, String, std::path::PathBuf)> {
        self.vanilla_official_extras
            .as_ref()
            .map(discover_official_builtin_packs)
            .unwrap_or_default()
    }

    fn rebuild_entity_appearance(&mut self) {
        let (Some(runtime), Some(extras)) = (
            self.vanilla_runtime_assets.as_ref(),
            self.vanilla_official_extras.as_ref(),
        ) else {
            return;
        };
        // `world_facts` was installed by
        // `VanillaRuntimeAssets::load_runtime_assets` before this runtime's
        // entity atlas was built, whose `load_entity_atlas` is the first
        // consumer of `entity_default_textures`.
        self.entity_appearance = Some(RuntimeEntityAppearanceAtlas::new_with_atlas_extras(
            &runtime.entity_atlas,
            extras,
            Some(&runtime.atlas_extras),
        ));
    }

    pub fn upload_entity_appearance_if_dirty(&mut self) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        let Some(appearance) = self.entity_appearance.as_mut() else {
            return false;
        };
        if !appearance.take_dirty() {
            return false;
        }
        active
            .renderer
            .upload_entity_texture_atlas(appearance.atlas());
        true
    }

    /// `true` when the official built-in pack `id` is active in the resource
    /// pack stack. The client-owned stack in memory — seeded from `options.txt`
    /// at boot and rewritten by every selection change — is the single owner of
    /// that line, so this gate never re-reads a file the client itself writes.
    fn configured_builtin_pack_enabled(&self, id: &str) -> bool {
        let namespaced = format!("minecraft:{id}");
        let zipped = format!("{id}.zip");
        self.resource_pack_selection.iter().any(|entry| {
            let bare = entry.strip_prefix("file/").unwrap_or(entry);
            bare == id || bare == namespaced || bare == zipped
        })
    }

    pub fn sync_official_builtin_pack_menu_entries(&mut self) -> usize {
        let packs = self.official_builtin_resource_packs();
        let mut present = 0usize;
        for (id, display_name, object_path) in packs {
            let namespaced_id = format!("minecraft:{id}");
            let file_stem = object_path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.trim_end_matches(".zip").to_owned());
            let enabled = self.configured_builtin_pack_enabled(&id);
            let existing = self.ui.mod_manager.entries.iter_mut().find(|entry| {
                entry.mod_id == id
                    || entry.mod_id == namespaced_id
                    || entry.name == display_name
                    || file_stem.as_ref().is_some_and(|stem| entry.mod_id == *stem)
            });
            if let Some(entry) = existing {
                entry.name = display_name.clone();
                entry.version = "1.21.1".into();
                entry.enabled |= enabled;
                entry.summary = "Official built-in Minecraft resource pack".into();
            } else {
                let mut entry = megu_ui::mod_manager::ModManagerEntry::new(
                    &namespaced_id,
                    &display_name,
                    "1.21.1",
                );
                entry.enabled = enabled;
                entry.summary = "Official built-in Minecraft resource pack".into();
                entry.loader = megu_ui::mod_manager::ModLoaderTag::MeguNative;
                entry.tier = megu_ui::mod_manager::ModAdaptationBadge::Tier1Native;
                entry.reload_mode = megu_ui::mod_manager::ModReloadBadge::HotReload;
                self.ui.mod_manager.entries.push(entry);
            }
            present += 1;
        }
        present
    }

    /// Decode the local client JAR's GUI sprites into
    /// `gui_sprite_atlas` (widget keys plus stable HUD/effect bindings) and push
    /// the texture to `ui_quad` binding 5 when a renderer is live.
    /// Clean-room hosts keep the empty atlas — `UiCommand::Sprite` then
    /// never emits and procedural widget/HUD chrome remains the fallback.
    /// Runs once per JAR arrival (`gui_sprites_loaded` gates rescans).
    pub(in crate::window) fn load_gui_sprite_atlas(&mut self) {
        if self.vanilla_runtime_assets.is_some() {
            return;
        }
        // A partially bootstrapped `assets/` directory cannot supply the
        // JAR-backed GUI/entity/particle atlases. Keep retrying each frame
        // until the requested local version JAR is actually present.
        let Some(jar) = self.active_title_jar() else {
            return;
        };
        self.load_title_branding(&jar);
        self.ensure_vanilla_official_extras();
        let assets_dir = self
            .session_paths
            .assets_dir
            .as_ref()
            .filter(|path| path.is_dir())
            .cloned();
        let packs = self.runtime_resource_pack_paths();
        let mut runtime = crate::vanilla_assets_bridge::load_runtime_assets(
            Some(&jar),
            assets_dir.as_deref(),
            self.session_paths.asset_index.as_deref(),
            &packs,
            self.ui.settings.locale.code(),
        );
        // Move the parsed block-model catalog out of `VanillaRuntimeAssets`
        // into a shared `Arc` so `LiveSession` reuses it without re-parsing
        // the vanilla JAR or retaining two resident copies.
        let block_models = std::mem::take(&mut runtime.block_models);
        self.shared_block_model_catalog =
            (block_models.loaded_blockstates() != 0).then(|| Arc::new(block_models));
        self.mod_overlay_layout = None;
        self.screen_ui_dirty_key = None;
        self.gui_sprite_atlas = runtime.gui_atlas.clone();
        install_logical_gui_sprite_bindings(&mut self.gui_sprite_atlas, &runtime.gui_textures);
        self.gui_sprites_loaded = true;
        // The fresh atlas carries no player faces yet: let the next frame pack
        // them again from the roster it has by then.
        self.tab_faces_key = None;
        self.rebuild_entity_appearance();
        self.sync_official_builtin_pack_menu_entries();
        if let Some(active) = self.active.as_mut() {
            Self::upload_runtime_assets_to_renderer(&runtime, &mut active.renderer);
            if let Some(extras) = self.vanilla_official_extras.as_ref() {
                Self::upload_title_panorama_visuals(
                    &self.session_paths,
                    Some(&jar),
                    &packs,
                    extras,
                    &mut active.renderer,
                );
            }
        }
        self.upload_entity_appearance_if_dirty();
        self.apply_official_window_icon();
        if let Some(live) = self.live.as_mut() {
            live.apply_biome_colormaps(&runtime.world_assets);
            if let Some(catalog) = self.shared_block_model_catalog.as_ref() {
                live.set_preloaded_block_model_catalog(Some(Arc::clone(catalog)));
            }
        }
        let skin_dir = assets_dir.clone().or_else(|| {
            self.session_paths
                .game_dir
                .as_ref()
                .map(|p| p.join("assets"))
        });
        if let Some(skin_dir) = skin_dir {
            self.player_skin_cache = Some(crate::player_skins::PlayerSkinCache::new(skin_dir));
            let settings_snapshot = self.ui.settings.clone();
            self.sync_local_skin_settings(&settings_snapshot);
        }
        self.vanilla_runtime_assets = Some(runtime);
        // A fresh language table invalidates the formatted effect rows.
        self.hud_effects_cache.key = None;
        self.rebuild_entity_appearance();
    }

    pub(in crate::window) fn runtime_resource_pack_paths(&self) -> Vec<std::path::PathBuf> {
        let Some(game_dir) = self.session_paths.game_dir.as_deref() else {
            return Vec::new();
        };
        let pack_root = self
            .session_paths
            .resource_pack_dir
            .clone()
            .unwrap_or_else(|| game_dir.join("resourcepacks"));
        let builtin_path = |token: &str| -> Option<std::path::PathBuf> {
            let bare = token
                .strip_prefix("minecraft:")
                .unwrap_or(token)
                .strip_suffix(".zip")
                .unwrap_or(token.strip_prefix("minecraft:").unwrap_or(token));
            if bare != "programmer_art" && bare != "high_contrast" {
                return None;
            }
            self.official_builtin_resource_packs()
                .into_iter()
                .find(|(id, _, _)| id.strip_prefix("minecraft:").unwrap_or(id) == bare)
                .map(|(_, _, path)| path)
        };
        let mut packs: Vec<std::path::PathBuf> = self
            .resource_pack_selection
            .iter()
            .filter_map(|name| {
                if name.is_empty()
                    || name.contains("..")
                    || name.starts_with('/')
                    || name.contains('\\')
                {
                    return None;
                }
                if let Some(path) = builtin_path(name) {
                    return Some(path);
                }
                let path = pack_root.join(name);
                (path.is_file() || path.is_dir()).then_some(path)
            })
            .collect();
        // Reconcile with the canonical `AssetPackChain` parse of
        // `options.txt`: the selection is persisted from the same file,
        // but an externally edited stack (or a builtin id the chain
        // classifies differently) must not silently drop a pack the
        // unified resolver would honor. Missing entries slot back in at
        // their chain position so low→high priority order survives.
        // Cold path only — callers are the atlas/panorama rebuilds.
        let chain = crate::vanilla_bootstrap::AssetPackChain::for_session(&self.session_paths);
        let chain_paths = chain.resource_pack_paths_low_to_high();
        for (index, path) in chain_paths.iter().enumerate() {
            if packs.iter().any(|existing| existing == path) {
                continue;
            }
            let mut position = 0usize;
            for (existing_index, existing) in packs.iter().enumerate() {
                if chain_paths[..index].contains(existing) {
                    position = existing_index + 1;
                }
            }
            packs.insert(position, path.clone());
        }
        packs
    }

    /// Force the runtime bundle to re-scan jar/assets/resource-pack layers
    /// and the active locale on the next load. The window/device/surface are
    /// deliberately untouched: this is the asset half of soft reload.
    pub(in crate::window) fn invalidate_vanilla_runtime_assets(&mut self) {
        self.vanilla_runtime_assets = None;
        self.shared_block_model_catalog = None;
        self.screen_ui_dirty_key = None;
        self.entity_appearance = None;
        self.gui_sprites_loaded = false;
        // The language table is one of those layers: the memoized status-effect
        // rows hold display names resolved against it, so they are stale the
        // moment it is dropped.
        self.hud_effects_cache.key = None;
    }

    /// `F3 + T` (`reloadResourcePacks`): mark every asset layer stale so the
    /// next frame's cold `load_gui_sprite_atlas` pass re-resolves the JAR,
    /// resource packs, and atlases. Input handling never blocks on the
    /// rescan. Returns `false` when nothing was loaded yet — the initial
    /// load owns that case and there is nothing to re-derive.
    pub(in crate::window) fn reload_debug_assets(&mut self) -> bool {
        if self.vanilla_runtime_assets.is_none() {
            return false;
        }
        if let Some(live) = &mut self.live {
            // Re-arm asset discovery (a JAR/pack that appeared after the
            // first pass) and the block-atlas rebuild.
            live.set_preloaded_block_model_catalog(None);
            live.refresh_asset_layers();
            live.request_atlas_reload();
        }
        self.item_icon_atlas_uploaded = false;
        self.invalidate_vanilla_runtime_assets();
        // Vanilla's `reloadResourcePacks` reloads the font alongside the
        // textures: a pack that ships its own `font/ascii.png` (or a
        // `font/default.json` provider chain) must show on this keybind, not
        // after a restart.
        self.reload_vanilla_font_pack();
        true
    }

    /// Load local vanilla assets without creating a window. This is also the
    /// headless entry point used by asset integration tests.
    pub fn load_vanilla_runtime_assets(&mut self) {
        self.load_gui_sprite_atlas();
    }

    /// CPU-side evidence of which local runtime assets were resolved.
    pub fn vanilla_runtime_assets_summary(
        &self,
    ) -> Option<crate::vanilla_assets_bridge::VanillaRuntimeAssetsSummary> {
        self.vanilla_runtime_assets
            .as_ref()
            .map(|assets| assets.summary())
    }

    /// Retained local asset bundle for renderer adapters and credits/UI.
    pub fn vanilla_runtime_assets(
        &self,
    ) -> Option<&crate::vanilla_assets_bridge::VanillaRuntimeAssets> {
        self.vanilla_runtime_assets.as_ref()
    }

    /// Upload the complete retained local asset bundle into a renderer.
    /// The normal window path and headless GPU integration path share this
    /// exact boundary.
    pub fn upload_runtime_assets_to_renderer(
        assets: &crate::vanilla_assets_bridge::VanillaRuntimeAssets,
        renderer: &mut GpuRenderer,
    ) {
        renderer.upload_gui_sprite_atlas(&assets.gui_atlas);
        renderer.upload_world_env_assets(&assets.world_assets);
        // `RenderType.ENTITY_SHADOW` binds `misc/shadow.png` standalone, so the
        // entity overlay lane needs its own upload even though the sheet is
        // catalogued among the `misc` overlays above.
        renderer.set_entity_shadow_texture(&assets.world_assets);
        renderer.upload_destroy_stage_textures(&assets.world_assets);
        renderer.upload_entity_texture_atlas(&assets.entity_atlas);
        renderer.upload_particle_texture_atlas(&assets.particle_atlas);
    }

    /// Queue official texture lookups for the current tab-list players and the
    /// local account UUID. Requests and result polling are non-blocking;
    /// network and disk work stay on the cache worker thread.
    pub(in crate::window) fn refresh_player_skin_requests(&mut self) {
        let local_uuid = self.local_player_uuid();
        let mut local_textures_prop: Option<String> = None;
        if let Some(cache) = self.player_skin_cache.as_mut() {
            if let Some(live) = self.live.as_ref() {
                for entry in live.player_info.values() {
                    let textures = entry
                        .properties
                        .iter()
                        .find(|(name, _, _)| name == "textures")
                        .map(|(_, value, _)| value.as_str());
                    if entry.uuid == local_uuid {
                        local_textures_prop = textures.map(str::to_owned);
                    }
                    cache.request_skin_for_uuid(entry.uuid, textures);
                }
            }
            // Always queue the local account UUID so authenticated online UUIDs
            // still resolve their Mojang skin even on offline/singleplayer
            // servers whose `player_info` omits or remaps the entry.
            cache.request_skin_for_uuid(local_uuid, local_textures_prop.as_deref());
            cache.poll_completed();
        }
        if let Some(live) = self.live.as_mut() {
            // Keep F5 self-model aligned with the same UUID that first-person
            // viewmodel and skin cache resolve against.
            live.set_local_player_uuid(local_uuid);
        }
        if let (Some(cache), Some(appearance)) = (
            self.player_skin_cache.as_ref(),
            self.entity_appearance.as_mut(),
        ) {
            if let Some(live) = self.live.as_ref() {
                for entry in live.player_info.values() {
                    if let Some(skin) = cache.get_skin(entry.uuid) {
                        appearance.upsert_player_skin(entry.uuid, skin);
                    }
                }
            }
            if let Some(skin) = cache.get_skin(local_uuid) {
                appearance.upsert_player_skin(local_uuid, skin);
            }
        }
        self.upload_entity_appearance_if_dirty();
        self.refresh_viewmodel_arm_skin();
        self.sync_tab_player_faces();
    }

    /// Dimension/length identity of one player's face pixels — the repack key.
    /// Never the pixels themselves: a steady frame must not copy a 16 KiB skin
    /// sheet per player.
    fn player_face_signature(&self, uuid: [u8; 16]) -> (u32, u32, usize, bool) {
        if let Some(skin) = self
            .player_skin_cache
            .as_ref()
            .and_then(|cache| cache.get_skin(uuid))
        {
            if !skin.skin_rgba.is_empty() {
                return (skin.width, skin.height, skin.skin_rgba.len(), true);
            }
        }
        let (name, slim) = crate::vanilla_official_extras::default_skin_for_uuid(uuid);
        match self
            .vanilla_official_extras
            .as_ref()
            .and_then(|extras| extras.skin_rgba(name, slim))
        {
            Some(image) => (image.width, image.height, image.rgba.len(), false),
            None => (0, 0, 0, false),
        }
    }

    /// The skin sheet one player's face comes from: the resolved session skin, or
    /// the official default skin for the uuid (vanilla's own fallback, so an
    /// unresolved player shows Steve/Alex rather than a blank square).
    fn player_face_sheet(&self, uuid: [u8; 16]) -> Option<(u32, u32, Vec<u8>)> {
        if let Some(skin) = self
            .player_skin_cache
            .as_ref()
            .and_then(|cache| cache.get_skin(uuid))
        {
            if !skin.skin_rgba.is_empty() {
                return Some((skin.width, skin.height, skin.skin_rgba.clone()));
            }
        }
        let (name, slim) = crate::vanilla_official_extras::default_skin_for_uuid(uuid);
        let image = self
            .vanilla_official_extras
            .as_ref()
            .and_then(|extras| extras.skin_rgba(name, slim))?;
        Some((image.width, image.height, image.rgba.clone()))
    }

    /// Pack the listed tab-list roster's 8x8 faces into `gui_sprite_atlas` so
    /// `layout::hud_player_list` can paint real heads.
    ///
    /// Keyed on the roster plus each resolved skin, so a steady frame re-uploads
    /// nothing; a roster change, a newly resolved skin or a fresh atlas repacks
    /// once.
    fn sync_tab_player_faces(&mut self) {
        use std::hash::{Hash, Hasher};
        if !self.gui_sprites_loaded {
            return;
        }
        let Some(base) = self
            .vanilla_runtime_assets
            .as_ref()
            .map(|assets| assets.gui_textures.clone())
        else {
            return;
        };
        let identities = match self.live.as_ref() {
            Some(live) => live.tab_list_identities(),
            None => return,
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (uuid, label) in identities
            .iter()
            .take(megu_ui::hud_widgets::MAX_TAB_ENTRIES)
        {
            label.hash(&mut hasher);
            uuid.hash(&mut hasher);
            self.player_face_signature(*uuid).hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.tab_faces_key == Some(key) {
            return;
        }
        let mut faces = Vec::with_capacity(identities.len());
        for (uuid, label) in identities
            .iter()
            .take(megu_ui::hud_widgets::MAX_TAB_ENTRIES)
        {
            let Some((width, height, sheet)) = self.player_face_sheet(*uuid) else {
                continue;
            };
            let face = skin_layer_rgba(&sheet, width, height, SKIN_FACE_ORIGIN);
            let hat = skin_layer_rgba(&sheet, width, height, SKIN_HAT_ORIGIN);
            if let (Some(face), Some(hat)) = (face, hat) {
                faces.push((label.clone(), face, hat));
            }
        }
        let Some(packed) = pack_player_faces(&base, &faces) else {
            return;
        };
        let mut atlas = packed.to_gui_sprite_atlas();
        install_logical_gui_sprite_bindings(&mut atlas, &packed);
        if let Some(active) = self.active.as_mut() {
            active.renderer.upload_gui_sprite_atlas(&atlas);
        }
        self.gui_sprite_atlas = atlas;
        self.tab_faces_key = Some(key);
        // The cached draw list was built against the previous atlas bindings.
        self.screen_ui_dirty_key = None;
    }

    /// RGBA sheet and `slim` flag for the local player's first-person arm: the
    /// resolved session skin when the cache has one, else the official default
    /// Steve/Alex skin for the uuid. `None` keeps the built-in fallback arm.
    /// Remote lookups stay on the cache worker; this only reads already-resolved
    /// pixels.
    fn viewmodel_arm_skin_rgba(&self, uuid: [u8; 16]) -> Option<(u32, u32, &[u8], bool)> {
        let slim = resolve_player_slim_arms(uuid, self.player_skin_cache.as_ref());
        if let Some(skin) = self
            .player_skin_cache
            .as_ref()
            .and_then(|cache| cache.get_skin(uuid))
            .filter(|skin| !skin.skin_rgba.is_empty())
        {
            return Some((skin.width, skin.height, skin.skin_rgba.as_slice(), slim));
        }
        let (name, default_slim) = crate::vanilla_official_extras::default_skin_for_uuid(uuid);
        self.vanilla_official_extras
            .as_ref()?
            .skin_rgba(name, default_slim)
            .map(|image| (image.width, image.height, image.rgba.as_slice(), slim))
    }

    /// Push the resolved arm skin and `ArmModel` to the renderer's bare-arm
    /// textures (main hand + offhand). Dedup is a content fingerprint + `slim`
    /// flag so remote-player appearance revisions can neither starve nor spam
    /// the upload; only the 64×64 sheet layout the arm UVs are authored for is
    /// accepted.
    fn refresh_viewmodel_arm_skin(&mut self) {
        let uuid = self.local_player_uuid();
        let key = self
            .viewmodel_arm_skin_rgba(uuid)
            .filter(|(width, height, _, _)| *width == 64 && *height == 64)
            .map(|(width, height, rgba, slim)| {
                (width, height, arm_skin_fingerprint(rgba), slim)
            });
        let Some((width, height, fingerprint, slim)) = key else {
            return;
        };
        if self.viewmodel_arm_skin_uploaded == Some((uuid, fingerprint, slim)) {
            return;
        }
        let rgba = self
            .viewmodel_arm_skin_rgba(uuid)
            .map(|(_, _, pixels, _)| pixels.to_vec());
        let Some(rgba) = rgba else {
            return;
        };
        let arm_model = if slim { ArmModel::Slim } else { ArmModel::Wide };
        if let Some(active) = self.active.as_mut() {
            active
                .renderer
                .upload_viewmodel_arm_skin(width, height, &rgba, arm_model);
            self.viewmodel_arm_skin_uploaded = Some((uuid, fingerprint, slim));
        }
    }

    pub(in crate::window) fn local_player_uuid(&self) -> [u8; 16] {
        if self
            .config
            .access_token
            .as_ref()
            .is_some_and(|token| token.is_present())
        {
            if let Some(uuid) = self
                .config
                .uuid
                .as_deref()
                .and_then(|raw| megu_client::protocol::parse_uuid(raw).ok())
            {
                return uuid;
            }
        }
        megu_client::protocol::offline_uuid(&self.config.username)
    }

    /// Sync persisted custom PNG skin path and arm-width model override into
    /// `player_skin_cache`, refresh `<game_dir>/skins/*.png` UI candidates, and
    /// immediately re-upload the first-person arm model/texture.
    pub(in crate::window) fn sync_local_skin_settings(&mut self, settings: &UiSettings) {
        if let Some(game_dir) = self.session_paths.game_dir.as_deref() {
            self.ui.custom_skin_candidates =
                crate::player_skins::discover_local_skins(&game_dir.join("skins"))
                    .into_iter()
                    .filter_map(|p| p.to_str().map(str::to_owned))
                    .collect();
        }
        let uuid = self.local_player_uuid();
        let model = crate::player_skins::SkinModelOverride::from_setting(&settings.skin_model);
        if let Some(cache) = self.player_skin_cache.as_mut() {
            cache.set_skin_model_override(uuid, model);
            match settings.custom_skin_path.as_deref().map(str::trim) {
                Some(raw) if !raw.is_empty() => {
                    let resolved = std::path::PathBuf::from(raw);
                    let path = if resolved.is_absolute() {
                        resolved
                    } else if let Some(game_dir) = self.session_paths.game_dir.as_deref() {
                        game_dir.join("skins").join(resolved)
                    } else {
                        resolved
                    };
                    if let Err(err) = cache.set_local_custom_skin(uuid, &path, model) {
                        eprintln!("[client-gpu] custom skin load failed ({}): {err}", path.display());
                    }
                }
                _ => {
                    cache.clear_local_custom_skin(uuid);
                }
            }
        }
        self.viewmodel_arm_skin_uploaded = None;
        self.refresh_viewmodel_arm_skin();
    }

    /// Non-blocking resolved remote skin lookup for entity render adapters.
    pub fn resolved_player_skin(
        &self,
        uuid: [u8; 16],
    ) -> Option<&crate::player_skins::ResolvedPlayerSkin> {
        self.player_skin_cache.as_ref()?.get_skin(uuid)
    }

    /// Probe until both independent Minecraft font components are ready.
    /// A partial ASCII result must not suppress a later Unifont load.
    pub(in crate::window) fn maybe_load_vanilla_fonts(&mut self) {
        if self.vanilla_ascii_loaded && self.vanilla_unifont_loaded {
            return;
        }
        // The probe publishes three pieces as one commit — the glyph atlas,
        // the baked provider sheet every text quad's UVs index, and the GPU
        // texture those UVs sample. Without a live renderer the sheet would
        // swap CPU-side while `ui-font-atlas` kept the built-in image
        // `GpuRenderer::new` uploaded at construction, and the loaded
        // latches would then suppress every later probe: each quad samples
        // texels the new UV space never painted (the beta.3 white-block
        // regression). Defer the whole probe until `init_gpu` has published
        // `self.active`, so a partial commit is unrepresentable.
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if let Some(load) =
            crate::vanilla_font::try_load_local_minecraft_fonts_detailed(&self.session_paths)
        {
            self.vanilla_ascii_loaded |= load.ascii_ready();
            self.vanilla_unifont_loaded |= load.unifont_ready();
            megu_ui::font_cjk::install_external_font(load.into_atlas());
            // Bake the resolved provider cells into the glyph sheet and hand
            // it to the GPU: the tessellator samples provider art through it,
            // so the sheet and the atlas must be installed together.
            let sheet = megu_ui::draw::build_font_atlas();
            megu_ui::draw::install_font_atlas(sheet.clone());
            active.renderer.upload_font_atlas(&sheet);
        }
    }

    /// Re-resolve the font provider chain after an asset-layer change.
    ///
    /// Vanilla's `FontManager.reload` runs on every resource reload because a
    /// pack may replace `assets/minecraft/font/default.json` or the
    /// `font/ascii.png` bitmap the atlas bakes. Both load latches are cleared
    /// first, otherwise `maybe_load_vanilla_fonts` returns on its "already
    /// loaded" gate and the pack's glyphs stay invisible until a restart
    /// (the tofu/mojibake-after-pack-toggle defect). The probe commits the
    /// glyph atlas, the baked sheet and the GPU upload together.
    pub(in crate::window) fn reload_vanilla_font_pack(&mut self) {
        self.vanilla_ascii_loaded = false;
        self.vanilla_unifont_loaded = false;
        self.maybe_load_vanilla_fonts();
    }

    fn vanilla_asset_store_complete(&self) -> bool {
        let index_id = self.session_paths.asset_index.as_deref().unwrap_or("17");
        let Some(root) =
            crate::vanilla_bootstrap::discover_local_assets_dir(index_id, &self.session_paths)
        else {
            return false;
        };
        let index_path = root.join("indexes").join(format!("{index_id}.json"));
        let Ok(text) = std::fs::read_to_string(index_path) else {
            return false;
        };
        let Ok(json) = megu_core::json::parse_json(&text) else {
            return false;
        };
        let Some(objects) = json
            .get("objects")
            .and_then(megu_core::json::JsonValue::as_object)
        else {
            return false;
        };
        // Check indexed panorama faces and representative companion assets
        // that a cached client JAR alone cannot supply.
        let panorama_faces = crate::vanilla_gui_sprites::ALL_GUI_SPRITES
            .into_iter()
            .filter(|id| id.is_panorama_face())
            .map(|id| id.jar_entry().trim_start_matches("assets/"));
        for key in [
            "minecraft/lang/en_us.json",
            "minecraft/font/ascii.png",
            "icons/icon_16x16.png",
            "resourcepacks/programmer_art.zip",
        ]
        .into_iter()
        .chain(panorama_faces)
        {
            let Some(object) = objects
                .iter()
                .find_map(|(name, value)| (name == key).then_some(value))
            else {
                continue;
            };
            let Some(hash) = object
                .get_str("hash")
                .filter(|hash| hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            else {
                return false;
            };
            let Some(size) = object
                .get("size")
                .and_then(megu_core::json::JsonValue::as_u64)
            else {
                return false;
            };
            let path = root.join("objects").join(&hash[..2]).join(hash);
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                return false;
            };
            if !meta.is_file() || meta.len() != size {
                return false;
            }
        }
        true
    }

    /// Cache-only/bootstrapped vanilla installs often have the client JAR
    /// but no complete Mojang object store. Resolve metadata and fill that
    /// store off-thread, then reload the runtime bundle in-place (P1.1).
    pub(in crate::window) fn ensure_vanilla_assets_bootstrap(&mut self) {
        // `server_blocks_error` doubles as the no-retry latch: the launch worker
        // resolves the table inline when the cache bootstrap failed, so a second
        // request from here would only re-download and re-report the same reason.
        if self.server_blocks_bootstrap.is_none()
            && self.server_blocks_error.is_none()
            && crate::vanilla_bootstrap::auto_fetch_enabled()
        {
            let game_dir = self
                .config
                .game_dir
                .clone()
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            if crate::vanilla_bootstrap::discover_local_server_blocks(&game_dir).is_none() {
                self.server_blocks_bootstrap =
                    crate::vanilla_bootstrap::spawn_server_blocks_bootstrap(&game_dir);
            }
        }
        if self.vanilla_assets_bootstrap.is_some()
            || self.vanilla_assets_bootstrap_attempted
            || !crate::vanilla_bootstrap::auto_fetch_enabled()
            || self.vanilla_asset_store_complete()
        {
            return;
        }
        if self.active_title_jar().is_none() {
            return;
        }
        let Some(version_id) = jar_version_ids(&self.session_paths).last().cloned() else {
            return;
        };
        if !valid_version_slug(&version_id) {
            return;
        }
        self.vanilla_assets_bootstrap_attempted = true;
        // Metadata resolution is a file read plus network fetches: the lane owns
        // it, and `poll_vanilla_assets_bootstrap` reads the stage it publishes.
        let handle = DeferredVanillaAssetsBootstrap::begin();
        let job = DiskJob::ResolveVanillaAssets {
            version_id,
            paths: self.session_paths.clone(),
            stage: handle.stage(),
        };
        if self.post_disk_job(job) {
            self.vanilla_assets_bootstrap = Some(handle);
        }
    }

    pub(in crate::window) fn poll_vanilla_assets_bootstrap(&mut self) {
        let Some(progress) = self
            .vanilla_assets_bootstrap
            .as_ref()
            .map(DeferredVanillaAssetsBootstrap::progress)
        else {
            return;
        };
        use crate::vanilla_bootstrap::AssetBootstrapProgress as P;
        match progress {
            P::Ready {
                assets_dir,
                index_id,
            } => {
                self.vanilla_assets_bootstrap = None;
                if self.session_paths.assets_dir.is_none() {
                    self.session_paths.assets_dir = Some(assets_dir);
                }
                self.session_paths.asset_index.get_or_insert(index_id);
                self.vanilla_official_extras = None;
                self.invalidate_vanilla_runtime_assets();
                self.maybe_load_vanilla_fonts();
                self.load_gui_sprite_atlas();
                if let Some(live) = &mut self.live {
                    live.session_paths.assets_dir = self.session_paths.assets_dir.clone();
                    live.session_paths.asset_index = self.session_paths.asset_index.clone();
                    live.refresh_asset_layers();
                }
                self.status_line("Minecraft runtime asset bundle ready");
            }
            P::Failed(reason) => {
                self.vanilla_assets_bootstrap = None;
                self.status_line(format!("Vanilla asset bundle download: {reason}"));
            }
            P::FetchingIndex | P::Downloading { .. } => {}
        }
    }

    /// Non-blocking poll of the background `blocks_1211.json` worker, called
    /// once per event-loop turn from `about_to_wait`. It used to be spawned in
    /// `ensure_vanilla_assets_bootstrap` and never polled, so a first-launch
    /// download left no path for the launch to use and a failure vanished
    /// entirely. The verified path now lands in
    /// `bootstrapped_blocks_json`, a failure in `server_blocks_error`, and both
    /// are reported where the player can see them.
    pub(in crate::window) fn poll_server_blocks_bootstrap(&mut self) {
        let Some(progress) = self
            .server_blocks_bootstrap
            .as_ref()
            .map(crate::vanilla_bootstrap::VanillaJarBootstrap::progress)
        else {
            return;
        };
        use crate::vanilla_bootstrap::BootstrapProgress as P;
        match progress {
            P::Ready(blocks_json) => {
                self.server_blocks_bootstrap = None;
                self.bootstrapped_blocks_json = Some(blocks_json);
                self.server_blocks_error = None;
            }
            P::Failed(reason) => {
                self.server_blocks_bootstrap = None;
                self.bootstrapped_blocks_json = None;
                self.status_line(format!("Block metadata download: {reason}"));
                self.server_blocks_error = Some(reason);
            }
            _ => {}
        }
    }

    /// Non-blocking poll of the background vanilla-JAR bootstrap, called
    /// once per event-loop turn from `about_to_wait`. In-flight progress
    /// rides `ui.title_status` only while that banner still shows OUR
    /// bootstrap text — a real `status_line` message always wins. On
    /// `Ready` the texture layers + title branding hot-reload seamlessly;
    /// on `Failed` a clean, actionable status line replaces the banner —
    /// the user is never told to run `megu-installer` by hand.
    pub(in crate::window) fn poll_vanilla_bootstrap(&mut self) {
        let Some(progress) = self
            .vanilla_bootstrap
            .as_ref()
            .map(crate::vanilla_bootstrap::VanillaJarBootstrap::progress)
        else {
            return;
        };
        use crate::vanilla_bootstrap::BootstrapProgress as P;
        match progress {
            P::Ready(jar) => {
                self.vanilla_bootstrap = None;
                let version = std::mem::take(&mut self.bootstrap_version);
                self.load_title_branding(&jar);
                // Re-arm asset discovery: the JAR now sits inside the
                // candidate set, so the next bundle pass picks up the
                // vanilla textures and re-uploads the atlas seamlessly.
                if let Some(live) = &mut self.live {
                    live.refresh_asset_layers();
                }
                // The downloaded JAR + assets may now satisfy the font
                // probe (it stays silent while nothing local exists).
                self.maybe_load_vanilla_fonts();
                // …and the `widget/*` GUI sprites: decode + upload the
                // chrome atlas now that a real JAR exists.
                self.invalidate_vanilla_runtime_assets();
                self.load_gui_sprite_atlas();
                // The client JAR alone is not the complete runtime asset set:
                // sounds/fonts/indexed objects live in the launcher object
                // store. Start that download now that the JAR exists; when it
                // was attempted before the download it exited early because
                // `active_title_jar` was still absent, leaving fallback textures.
                self.ensure_vanilla_assets_bootstrap();
                if self.ui.title_status.as_deref() == self.bootstrap_banner.as_deref() {
                    self.ui.title_status = None;
                }
                self.bootstrap_banner = None;
                self.status_line(format!(
                    "Minecraft {version} assets ready — vanilla textures loaded"
                ));
            }
            P::Failed(reason) => {
                self.vanilla_bootstrap = None;
                let version = std::mem::take(&mut self.bootstrap_version);
                if self.ui.title_status.as_deref() == self.bootstrap_banner.as_deref() {
                    self.ui.title_status = None;
                }
                self.bootstrap_banner = None;
                self.status_line(format!(
                    "Offline: could not auto-download {version} assets ({reason}). \
                     Connect to the internet and restart, or pass --gameDir."
                ));
            }
            _ => {
                let Some(line) = crate::vanilla_bootstrap::bootstrap_progress_label(
                    &self.bootstrap_version,
                    &progress,
                ) else {
                    return;
                };
                if self.ui.title_status.is_none()
                    || self.ui.title_status.as_deref() == self.bootstrap_banner.as_deref()
                {
                    self.ui.title_status = Some(line.clone());
                    self.bootstrap_banner = Some(line);
                }
            }
        }
    }
}
