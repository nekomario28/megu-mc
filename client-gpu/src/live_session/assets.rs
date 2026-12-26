// SPDX-License-Identifier: LGPL-3.0-or-later
//! Asset layer discovery, atlas upload and block model catalogues.

use super::*;

/// What the asset discovery pass resolved — every source tried, what it
/// yielded, and every skip, so a dropped source never reads as a clean
/// negative result.
#[derive(Clone, Debug, Default)]
pub struct AssetDiscovery {
    /// Client JAR actually read (`<gameDir>/versions/<id>/<id>.jar`).
    pub jar_path: Option<PathBuf>,
    /// Decoded block/item sprites contributed by the JAR.
    pub jar_textures: usize,
    /// Resource-pack layers contributed (mod JAR, dir or zip), in priority order.
    pub pack_sources: Vec<String>,
    /// Per-entry/per-source failures recorded instead of silently dropped.
    pub notes: Vec<String>,
    /// Total `assets/`-shaped ZIP entries inspected.
    pub zip_entries_seen: usize,
}

/// Resident metadata half of a [`CompiledAssetBundle`]: sprite placements,
/// blockstate defs, the model overlay stack, animations and the skip log —
/// everything [`GpuRenderer::upload_block_atlas`](crate::GpuRenderer::upload_block_atlas)
/// does not need. The multi-MiB RGBA payloads live in
/// [`PendingAtlasPixels`] only until the GPU upload completes, so steady
/// state holds zero CPU atlas bytes and VRAM is the single source of truth.
#[derive(Clone, Debug, Default)]
pub struct CompiledAssetMeta {
    /// Atlas width in texels (matches the uploaded [`PackedAtlas`]).
    pub atlas_width: u32,
    /// Atlas height in texels.
    pub atlas_height: u32,
    /// Per-sprite padding border the atlas was built with.
    pub atlas_padding: u32,
    /// Sprite name -> pixel rect inside the atlas.
    pub placements: BTreeMap<String, SpritePlacement>,
    /// Merged `namespace:block` -> [`BlockStateDef`], highest-priority-wins.
    pub blockstates: BTreeMap<String, BlockStateDef>,
    /// Per-layer model documents pushed lowest-to-highest priority.
    pub model_stack: ResourcePackModelStack,
    /// Merged `namespace:path` -> [`SpriteAnimation`], highest-priority-wins.
    pub animations: BTreeMap<String, SpriteAnimation>,
    /// `(entry id, exact reason)` for every pack entry that failed to parse
    /// or pack — the load never panics on a single broken file.
    pub skipped_errors: Vec<(String, String)>,
}

/// CPU-side pixel payloads awaiting
/// [`GpuRenderer::upload_block_atlas`](crate::GpuRenderer::upload_block_atlas):
/// the atlas base image plus its linear-sRGB mip chain. Held only between
/// bundle build and upload — after the upload the GPU texture owns the
/// sole copy and this whole struct is dropped.
#[derive(Debug)]
pub struct PendingAtlasPixels {
    /// Packed block atlas (`rgba` is `width * height * 4` bytes).
    pub atlas: PackedAtlas,
    /// Gamma-correct linear-sRGB mip chain down to 1x1.
    pub mipmaps: Vec<AtlasMip>,
}

/// Everything the asset-bundle compile produces, as plain owned data.
///
/// The compile is deliberately split from the session: the whole pipeline
/// ([`discover_asset_layers`], the item icon atlas pack, the block-model
/// catalog parse and [`CompiledAssetBundle::build`]) takes seconds on a cold
/// client JAR, so it runs on the `megu-asset-bundle` worker and the frame
/// thread only ever receives this struct.
pub(in crate::live_session) struct CompiledAssetBundleOutcome {
    /// Source-by-source record of the discovery pass.
    pub discovery: AssetDiscovery,
    /// On-disk pack roots the CEM scan still walks (zip packs contribute
    /// none) — registered by `LiveSession::register_cem_models` on landing
    /// because that touches `world.animations`.
    pub cem_dirs: Vec<PathBuf>,
    /// UI item-icon atlas packed from the same decoded sprites.
    pub item_icon_atlas: Option<megu_ui::draw::ItemIconAtlas>,
    /// Catalog the mesh lanes attach. `None` means no layer resolved at all
    /// (no JAR, no pack), which keeps the procedural fallback in place.
    pub block_model_catalog: Option<Arc<VanillaBlockModelCatalog>>,
    /// Resident atlas metadata half of the bundle.
    pub meta: Option<CompiledAssetMeta>,
    /// Atlas pixels awaiting the GPU upload; dropped after `upload_block_atlas`.
    pub pixels: Option<PendingAtlasPixels>,
}

/// Frames the post-bundle full reconcile stays armed after the off-thread
/// bundle lands. The catalog attach dirties every world section, and the
/// bounded per-poll mesh drain re-derives them over the following frames;
/// this bounds how long the window keeps re-reading those meshes so a
/// pathological drain cannot pin the full reconcile forever (a section that
/// misses the window still re-uploads on its next real dirty event).
pub(in crate::live_session) const ASSET_BUNDLE_REMESH_FRAMES: u32 = 300;

/// The frame-thread-free half of the asset-bundle compile: every expensive
/// step of [`LiveSession::ensure_asset_bundle`], with no session state and no
/// GPU — callable from a worker thread. `preloaded_block_model_catalog` is
/// the window's already-parsed vanilla catalog, reused when no pack layer
/// contributes blockstate/model documents of its own.
pub(in crate::live_session) fn compile_asset_bundle(
    paths: &SessionPaths,
    preloaded_block_model_catalog: Option<Arc<VanillaBlockModelCatalog>>,
) -> CompiledAssetBundleOutcome {
    let (layers, discovery, cem_dirs) = discover_asset_layers(paths);
    if discovery.jar_path.is_none()
        && discovery.pack_sources.is_empty()
        && discovery.notes.is_empty()
    {
        // Nothing configured at all — historical env-var-only behaviour.
    } else {
        for note in &discovery.notes {
            eprintln!("megu-client assets: {note}");
        }
    }
    let mut outcome = CompiledAssetBundleOutcome {
        discovery,
        cem_dirs,
        item_icon_atlas: None,
        block_model_catalog: None,
        meta: None,
        pixels: None,
    };
    if layers.is_empty() {
        return outcome;
    }
    // The `layers` sprites are dropped after `split_compiled_bundle` (VRAM
    // owns the texels) — the UI icon atlas is packed here while the decoded
    // `textures/{item,block}` payloads are still alive.
    outcome.item_icon_atlas = Some(crate::recipe_ingest::build_item_icon_atlas(&layers));
    let has_extra_model_layers = layers
        .iter()
        .skip(usize::from(outcome.discovery.jar_path.is_some()))
        .any(|layer| !layer.blockstates.is_empty() || !layer.models.is_empty());
    let block_model_catalog = if !has_extra_model_layers {
        preloaded_block_model_catalog
            .filter(|catalog| catalog.loaded_blockstates() != 0)
            .unwrap_or_else(|| Arc::new(block_model_catalog_from_layers(&layers)))
    } else {
        Arc::new(block_model_catalog_from_layers(&layers))
    };
    match CompiledAssetBundle::build(&layers) {
        Ok(bundle) => {
            if !bundle.skipped_errors.is_empty() {
                eprintln!(
                    "megu-client assets: {} pack entries skipped",
                    bundle.skipped_errors.len()
                );
            }
            let (meta, pixels) = split_compiled_bundle(bundle);
            outcome.meta = Some(meta);
            outcome.pixels = Some(pixels);
        }
        Err(err) => eprintln!("megu-client assets: bundle build failed: {err}"),
    }
    outcome.block_model_catalog = Some(block_model_catalog);
    outcome
}

/// Splits a compiled bundle into the resident [`CompiledAssetMeta`] and the
/// [`PendingAtlasPixels`] CPU payloads that exist only until the GPU upload
/// drops them. Placements are kept in both halves because the upload path
/// resolves sprite rect indices through [`PackedAtlas::tile_rect`].
pub fn split_compiled_bundle(
    bundle: CompiledAssetBundle,
) -> (CompiledAssetMeta, PendingAtlasPixels) {
    let CompiledAssetBundle {
        atlas,
        mipmaps,
        blockstates,
        model_stack,
        animations,
        skipped_errors,
    } = bundle;
    let meta = CompiledAssetMeta {
        atlas_width: atlas.width,
        atlas_height: atlas.height,
        atlas_padding: atlas.padding,
        placements: atlas.placements.clone(),
        blockstates,
        model_stack,
        animations,
        skipped_errors,
    };
    (meta, PendingAtlasPixels { atlas, mipmaps })
}

/// Convert the session asset pipeline's normalized layer maps back into
/// vanilla asset paths and load the official blockstate/model catalog.
/// `ResourcePackLayer` keys are `namespace:path`; the catalog parser owns the
/// `assets/<ns>/{blockstates,models}/<path>.json` contract.
pub(in crate::live_session) fn block_model_catalog_from_layers(
    layers: &[ResourcePackLayer],
) -> VanillaBlockModelCatalog {
    let mut converted = Vec::with_capacity(layers.len());
    for layer in layers {
        let mut entries = Vec::with_capacity(layer.blockstates.len() + layer.models.len());
        for (id, text) in &layer.blockstates {
            if let Some((namespace, path)) = id.split_once(':') {
                entries.push((
                    format!("assets/{namespace}/blockstates/{path}.json"),
                    text.clone(),
                ));
            }
        }
        for (id, text) in &layer.models {
            if let Some((namespace, path)) = id.split_once(':') {
                entries.push((
                    format!("assets/{namespace}/models/{path}.json"),
                    text.clone(),
                ));
            }
        }
        converted.push(entries);
    }
    VanillaBlockModelCatalog::new(converted)
}

pub(in crate::live_session) fn sprite_lookup_closure(
    lookup: Arc<BTreeMap<String, u32>>,
) -> BlockAtlasSpriteLookup {
    Arc::new(move |name: &str| {
        lookup.get(name).copied().or_else(|| {
            name.split_once(':')
                .and_then(|(_, path)| lookup.get(path).copied())
        })
    })
}

/// Candidate version-directory names under `<gameDir>/versions/` for the active
/// session. Never falls back across different Minecraft versions: an explicit
/// `26.3` or `megu-26.3` session only probes `26.3` directories (preventing
/// cross-version asset/recipe mixing); only an unspecified `version_id` defaults
/// to `"1.21.1"`.
pub(crate) fn jar_version_ids(paths: &SessionPaths) -> Vec<String> {
    let mut ids = Vec::with_capacity(2);
    if let Some(id) = paths
        .version_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && !id.contains(['/', '\\', ':']))
    {
        ids.push(id.to_owned());
        if let Some(base) = id.strip_prefix("megu-").filter(|b| !b.is_empty()) {
            if ids.iter().all(|x| x != base) {
                ids.push(base.to_owned());
            }
        }
    } else {
        ids.push("1.21.1".to_owned());
    }
    ids
}

pub(in crate::live_session) fn configured_resource_pack_entries(game_dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(game_dir.join("options.txt")) else {
        return Vec::new();
    };
    let Some(value) = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("resourcePacks:"))
    else {
        return Vec::new();
    };
    let Ok(parsed) = megu_core::json::parse_json(value) else {
        return Vec::new();
    };
    let megu_core::json::JsonValue::Array(entries) = parsed else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| entry.as_str())
        .map(|entry| entry.strip_prefix("file/").unwrap_or(entry).to_owned())
        .collect()
}

/// Resolve the full texture layer stack for a session: the vanilla client
/// JAR (`<gameDir>/versions/<id>/<id>.jar`) as the base layer, then sorted
/// `mods/*.jar` assets, then every
/// pack `options.txt` enables inside `resourcepacks/` (dir or `.zip`), then
/// the explicit `MEGU_RESOURCE_PACK_DIR` override on top. Returns the
/// layers in lowest-to-highest priority order, an [`AssetDiscovery`] report
/// of every source resolved or skipped, and the on-disk pack roots CEM
/// model scanning can still walk (zip packs contribute no CEM dir).
pub fn discover_asset_layers(
    paths: &SessionPaths,
) -> (Vec<ResourcePackLayer>, AssetDiscovery, Vec<PathBuf>) {
    let mut layers = Vec::new();
    let mut report = AssetDiscovery::default();
    let mut cem_dirs = Vec::new();

    // Local-first vanilla JAR discovery runs with or without `--gameDir`:
    // `<gameDir>/versions/<id>/<id>.jar` first, then every launcher cache
    // (Official/Flatpak `.minecraft`, Prism libraries, Modrinth meta) and
    // Megu's own cache — a user who installed the same Minecraft version
    // anywhere gets vanilla textures with zero manual steps.
    //
    // The JAR this loop resolves is the *one* JAR the whole pass uses: the
    // `options.txt` built-in pack block below loads its
    // [`VanillaOfficialExtras`] from it instead of re-enumerating every
    // launcher cache and zip-validating the candidates a second time per
    // startup. Two independent walks also meant the extras could resolve to
    // a different (earlier, valid-but-unreadable) candidate than the textures.
    let mut resolved_jar: Option<PathBuf> = None;
    for jar in crate::vanilla_bootstrap::local_vanilla_jar_candidates(paths) {
        if !crate::vanilla_bootstrap::is_valid_jar_candidate(&jar) {
            continue;
        }
        match crate::vanilla_jar::vanilla_jar_texture_layer(&jar) {
            Ok((layer, jar_report)) => {
                report.jar_textures = layer.sprites.len();
                report.jar_path = Some(jar.clone());
                resolved_jar = Some(jar.clone());
                report.zip_entries_seen += jar_report.entries_seen;
                for (entry, reason) in jar_report.skipped {
                    report
                        .notes
                        .push(format!("{}: {entry}: {reason}", jar.display()));
                }
                layers.push(layer);
                break;
            }
            Err(err) => {
                report
                    .notes
                    .push(format!("client JAR {} unreadable: {err}", jar.display()));
            }
        }
    }

    if let Some(game_dir) = paths.game_dir.as_deref() {
        let (mod_layers, mod_report) =
            crate::vanilla_jar::load_mod_jar_layers(&game_dir.join("mods"));
        report.zip_entries_seen += mod_report.entries_seen;
        for path in mod_report.loaded {
            report.pack_sources.push(path.display().to_string());
        }
        for (path, err) in mod_report.rejected {
            report
                .notes
                .push(format!("mod JAR {} skipped: {err}", path.display()));
        }
        layers.extend(mod_layers);
    }

    if let Some(server_mods_dir) = paths.server_mods_dir.as_deref() {
        let (mod_layers, mod_report) = crate::vanilla_jar::load_mod_jar_layers(server_mods_dir);
        report.zip_entries_seen += mod_report.entries_seen;
        for path in mod_report.loaded {
            report.pack_sources.push(path.display().to_string());
        }
        for (path, err) in mod_report.rejected {
            report
                .notes
                .push(format!("server mod JAR {} skipped: {err}", path.display()));
        }
        layers.extend(mod_layers);
    }

    // `options.txt`-configured packs, vanilla order: the file lists them
    // bottom-to-top, so each later layer overrides the earlier ones.
    if let Some(game_dir) = paths.game_dir.as_deref() {
        let pack_root = paths
            .resource_pack_dir
            .clone()
            .unwrap_or_else(|| game_dir.join("resourcepacks"));
        let mut official_builtin_paths = Vec::new();
        if let Some(jar) = resolved_jar.as_deref() {
            let index_id = paths.asset_index.as_deref().unwrap_or("17");
            let assets_dir = paths
                .assets_dir
                .clone()
                .or_else(|| crate::vanilla_bootstrap::discover_local_assets_dir(index_id, paths));
            let extras = crate::vanilla_official_extras::VanillaOfficialExtras::load(
                Some(jar),
                assets_dir.as_deref(),
                index_id,
            );
            official_builtin_paths =
                crate::item_visuals_3d::discover_official_builtin_packs(&extras)
                    .into_iter()
                    .map(|(id, _, path)| (id, path))
                    .collect();
        }
        for file in configured_resource_pack_entries(game_dir) {
            // options.txt names are pack-root-relative or official built-in
            // ids; refuse anything trying to walk out of the pack root.
            if file.contains("..") || file.starts_with('/') || file.contains('\\') {
                report
                    .notes
                    .push(format!("options.txt pack {file:?} rejected: unsafe path"));
                continue;
            }
            let bare_builtin = file
                .strip_prefix("minecraft:")
                .unwrap_or(&file)
                .strip_suffix(".zip")
                .unwrap_or(file.strip_prefix("minecraft:").unwrap_or(&file));
            let builtin_path = official_builtin_paths.iter().find_map(|(id, path)| {
                (id.strip_prefix("minecraft:").unwrap_or(id) == bare_builtin).then_some(path)
            });
            let candidate = builtin_path
                .map(|path| (*path).clone())
                .unwrap_or_else(|| pack_root.join(&file));
            let layer_result = if candidate.is_dir() {
                ResourcePackLayer::from_dir(&candidate).map_err(|e| e.to_string())
            } else if candidate.is_file() {
                crate::vanilla_jar::zip_pack_layer(&candidate)
                    .map(|(layer, zip_report)| {
                        report.zip_entries_seen += zip_report.entries_seen;
                        for (entry, reason) in zip_report.skipped {
                            report
                                .notes
                                .push(format!("{}: {entry}: {reason}", candidate.display()));
                        }
                        layer
                    })
                    .map_err(|e| e.to_string())
            } else {
                report.notes.push(format!(
                    "options.txt pack {file:?} missing from resourcepacks/"
                ));
                continue;
            };
            match layer_result {
                Ok(layer) => {
                    report.pack_sources.push(candidate.display().to_string());
                    if candidate.is_dir() {
                        cem_dirs.push(candidate);
                    }
                    layers.push(layer);
                }
                Err(err) => report.notes.push(format!(
                    "resource pack {} failed: {err}",
                    candidate.display()
                )),
            }
        }
    }

    // Explicit override stays last and wins every earlier layer, matching
    // the historical env-var behaviour.
    if let Some(dir) = std::env::var_os("MEGU_RESOURCE_PACK_DIR") {
        let dir = PathBuf::from(dir);
        match ResourcePackLayer::from_dir(&dir) {
            Ok(layer) => {
                report.pack_sources.push(dir.display().to_string());
                cem_dirs.push(dir);
                layers.push(layer);
            }
            Err(err) => report.notes.push(format!(
                "MEGU_RESOURCE_PACK_DIR {} failed: {err}",
                dir.display()
            )),
        }
    }

    (layers, report, cem_dirs)
}

impl LiveSession {
    /// Compile the asset bundle once. Layer order is lowest-to-highest
    /// priority (last layer wins): the vanilla client JAR at
    /// `<gameDir>/versions/<version>/<version>.jar` first, then `mods/*.jar`, then every
    /// `options.txt`-configured pack from `resourcepacks/` (dir or `.zip`),
    /// then the explicit `MEGU_RESOURCE_PACK_DIR` override.
    /// `CompiledAssetBundle::build` produces the gutter-padded block atlas
    /// and its linear-sRGB mip chain; `window.rs` uploads it via
    /// `upload_block_atlas`. What was resolved (and skipped) lands in
    /// [`Self::asset_discovery`].
    /// Attach the official baked block-model catalog to both mesh lanes.
    /// `sprite_lookup` is the atlas texture-name table used only to certify
    /// greedy-compatible full-cube materials; exact shaped-face texture indices
    /// are resolved by the renderer from the same atlas names at upload time.
    pub fn attach_block_model_catalog(
        &mut self,
        catalog: Arc<VanillaBlockModelCatalog>,
        sprite_lookup: Arc<BTreeMap<String, u32>>,
    ) {
        self.world.set_block_model_catalog(
            Arc::clone(&catalog),
            sprite_lookup_closure(Arc::clone(&sprite_lookup)),
        );
        let state_names: Arc<[String]> = Arc::from(self.world.blocks.state_names().to_vec());
        if let Some(workers) = self.section_mesh_workers.as_mut() {
            workers.set_block_model_catalog_with_sprite_lookup(
                Some(Arc::clone(&catalog)),
                state_names,
                Some(sprite_lookup_closure(Arc::clone(&sprite_lookup))),
            );
        }
        self.block_model_catalog = Some(catalog);
        self.block_model_sprite_lookup = Some(sprite_lookup);
        // A kinetic part may already be drawing the procedural fallback because
        // no catalog was attached yet; forget the miss set so the next
        // reconciliation re-resolves every block against the JAR geometry it
        // now has.
        self.kinetic_jar_template_misses.clear();
    }

    /// Provide a pre-parsed vanilla+pack [`VanillaBlockModelCatalog`] (shared
    /// from the window layer's runtime asset load) so [`Self::ensure_asset_bundle`]
    /// avoids parsing the vanilla client JAR twice and holding duplicate ASTs.
    pub fn set_preloaded_block_model_catalog(
        &mut self,
        catalog: Option<Arc<VanillaBlockModelCatalog>>,
    ) {
        self.preloaded_block_model_catalog = catalog;
    }

    /// Compile the bundle *now*, on the calling thread. The interactive
    /// frame loop never uses this — it arms [`Self::request_asset_bundle`]
    /// and collects [`Self::poll_asset_bundle`] — but a headless or test
    /// caller that wants the atlas resident in the same statement still
    /// gets the historical synchronous contract.
    pub fn ensure_asset_bundle(&mut self) {
        if self.asset_bundle_tried {
            return;
        }
        self.asset_bundle_tried = true;
        let preloaded = self.preloaded_block_model_catalog.clone();
        let outcome = compile_asset_bundle(&self.session_paths, preloaded);
        self.land_asset_bundle(outcome);
    }

    /// Arm the off-thread asset-bundle compile, once.
    ///
    /// World join drives exactly this: [`discover_asset_layers`], the item
    /// icon atlas pack, the block-model catalog parse and
    /// [`CompiledAssetBundle::build`] together decode a client JAR and pack
    /// a multi-MiB atlas — seconds of work that used to run inside the
    /// first visible frame. A dedicated `megu-asset-bundle` thread does it
    /// instead and hands the result back through an `mpsc` channel, so the
    /// frame thread only ever pays [`Self::poll_asset_bundle`]'s
    /// `try_recv`. Idempotent: an already-loaded or in-flight bundle keeps
    /// this a no-op, and [`Self::refresh_asset_layers`] /
    /// [`Self::request_atlas_reload`] re-arm it.
    pub fn request_asset_bundle(&mut self) {
        if self.asset_bundle_tried || self.asset_bundle_rx.is_some() {
            return;
        }
        self.asset_bundle_tried = true;
        let paths = self.session_paths.clone();
        let preloaded = self.preloaded_block_model_catalog.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("megu-asset-bundle".into())
            .spawn(move || {
                let outcome = compile_asset_bundle(&paths, preloaded);
                // A dropped receiver (session torn down mid-join) just ends
                // the thread; the compile's own notes already went to stderr.
                let _ = tx.send(outcome);
            });
        match spawned {
            Ok(_) => self.asset_bundle_rx = Some(rx),
            Err(err) => {
                // No thread available (exhausted resources). Compile inline
                // instead of joining a world with no textures at all — and
                // say so, because the hitch this path costs is the whole
                // reason the worker exists.
                eprintln!(
                    "megu-client assets: bundle worker spawn failed ({err}); compiling on the frame thread"
                );
                let preloaded = self.preloaded_block_model_catalog.clone();
                let outcome = compile_asset_bundle(&self.session_paths, preloaded);
                self.land_asset_bundle(outcome);
            }
        }
    }

    /// Collect a finished off-thread bundle, non-blocking. Returns whether a
    /// bundle landed this call, so the window can react (the atlas upload
    /// itself still rides [`Self::asset_bundle_pending_upload`]).
    pub fn poll_asset_bundle(&mut self) -> bool {
        let Some(rx) = self.asset_bundle_rx.take() else {
            return false;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.land_asset_bundle(outcome);
                true
            }
            Err(TryRecvError::Empty) => {
                self.asset_bundle_rx = Some(rx);
                false
            }
            Err(TryRecvError::Disconnected) => {
                // The worker panicked before sending. Log it instead of
                // spinning: re-arming here would spawn a fresh panicking
                // worker every frame, so the retry stays on the explicit
                // paths ([`Self::refresh_asset_layers`] /
                // [`Self::request_atlas_reload`]) and the miss stays visible.
                eprintln!("megu-client assets: bundle worker exited without a result");
                false
            }
        }
    }

    /// Land a compiled bundle in the session: discovery record, CEM models,
    /// icon atlas, block-model catalog, atlas metadata + pixel handoff.
    fn land_asset_bundle(&mut self, outcome: CompiledAssetBundleOutcome) {
        self.asset_discovery = outcome.discovery;
        for dir in &outcome.cem_dirs {
            self.register_cem_models(dir);
        }
        let CompiledAssetBundleOutcome {
            item_icon_atlas,
            block_model_catalog,
            meta,
            pixels,
            ..
        } = outcome;
        let Some(block_model_catalog) = block_model_catalog else {
            // No JAR and no pack resolved: the procedural fallback *is* the
            // vanilla-absent path, and `asset_discovery` already recorded
            // every source that was tried.
            return;
        };
        // Both the preloaded and the freshly parsed catalog are consumed by
        // the build decision above; nothing may keep the second one alive.
        self.preloaded_block_model_catalog = None;
        self.item_icon_atlas = item_icon_atlas;
        let (Some(meta), Some(pixels)) = (meta, pixels) else {
            return;
        };
        if block_model_catalog.loaded_blockstates() != 0 {
            let sprite_lookup = Arc::new(
                meta.placements
                    .keys()
                    .enumerate()
                    .map(|(index, name)| (name.clone(), index as u32))
                    .collect::<BTreeMap<_, _>>(),
            );
            self.attach_block_model_catalog(block_model_catalog, sprite_lookup);
        }
        self.atlas_meta = Some(meta);
        self.pending_atlas_pixels = Some(pixels);
        self.asset_bundle_pending_upload = true;
        // A landed bundle settles the request: an earlier re-arm
        // (`refresh_asset_layers` racing a worker that was already running)
        // must not queue a second compile over a loaded one.
        self.asset_bundle_tried = true;
        // `attach_block_model_catalog` marked every world section dirty, and
        // the bounded per-poll drain re-derives them over the next frames.
        // The renderer already holds the fallback-geometry meshes, so arm the
        // window's full-reconcile bridge while that drain is still working.
        if self.world.mesh_cache.pending() != 0 {
            self.asset_bundle_remesh_frames = ASSET_BUNDLE_REMESH_FRAMES;
            self.asset_bundle_remesh_rebuilt = self.world.metrics.sections_rebuilt;
        }
    }

    /// Resident asset metadata (`blockstates`, `models`, `placements`) once
    /// the compiled asset bundle has landed.
    pub fn atlas_meta(&self) -> Option<&CompiledAssetMeta> {
        self.atlas_meta.as_ref()
    }

    /// Consumes any pending atlas pixel payloads by uploading them through
    /// `renderer`, then drops the CPU copies so VRAM holds the sole copy of
    /// the atlas texels (RAM/VRAM role separation: no resident duplicate).
    /// The one exception is an animated sprite's own image, which
    /// `set_atlas_animations` copies out before the payload is dropped —
    /// without it there is nothing to re-upload each tick.
    /// [`Self::atlas_meta`] stays intact in both success and failure — a
    /// failed upload keeps no pixels either and would re-derive them only
    /// through [`Self::request_atlas_reload`]. Returns `true` once no CPU
    /// atlas bytes remain resident.
    pub fn upload_pending_atlas(&mut self, renderer: &mut GpuRenderer) -> bool {
        let Some(pixels) = self.pending_atlas_pixels.take() else {
            self.asset_bundle_pending_upload = false;
            return true;
        };
        match renderer.upload_block_atlas(&pixels.atlas, &pixels.mipmaps) {
            Ok(()) => {
                if let Some(meta) = &self.atlas_meta {
                    let assignments = state_sprite_assignments(
                        &self.world,
                        self.mod_registry.as_ref(),
                        meta,
                        renderer,
                    );
                    let refs: Vec<_> = assignments
                        .iter()
                        .map(|(id, sprites, flags)| {
                            (*id, sprites.each_ref().map(Option::as_deref), *flags)
                        })
                        .collect();
                    if let Err(err) = renderer.set_block_state_face_sprites(&refs) {
                        eprintln!("megu-client assets: state sprite table failed: {err}");
                    }
                    self.lod_state_palette =
                        extract_lod_state_palette(&pixels.atlas, &assignments);
                    self.lod_palette_epoch = self.lod_palette_epoch.wrapping_add(1);
                    let animated = renderer.set_atlas_animations(
                        &meta.animations,
                        &pixels.atlas,
                        &pixels.mipmaps,
                        self.atlas_anim_tick(),
                    );
                    eprintln!(
                        "megu-client assets: {} state sprites bound, {animated} animated",
                        assignments.len()
                    );
                }
            }
            Err(err) => eprintln!("megu-client assets: atlas upload failed: {err}"),
        }
        self.asset_bundle_pending_upload = false;
        self.pending_atlas_pixels.is_none()
    }

    /// Arms an on-demand atlas rebuild + upload: a `SurfaceError::Lost`
    /// calls this so the next [`Self::ensure_asset_bundle`] pass
    /// recompiles the bundle and re-uploads the pixel payloads, instead of
    /// keeping them RAM-resident for a device loss that may never come.
    pub fn request_atlas_reload(&mut self) {
        if self.atlas_meta.is_none() {
            return;
        }
        self.asset_bundle_tried = false;
        self.asset_bundle_pending_upload = true;
    }

    /// Re-arm asset discovery after an external change — e.g. the vanilla
    /// JAR bootstrap finishing its download into Megu's cache. Unlike
    /// [`Self::request_atlas_reload`] this also fires when no bundle was
    /// ever built (`atlas_meta` still `None` because discovery ran before
    /// the JAR existed), so the next `ensure_asset_bundle` pass re-resolves
    /// every layer and newly discovered textures upload seamlessly.
    pub fn refresh_asset_layers(&mut self) {
        self.asset_bundle_tried = false;
        let index_id = self
            .session_paths
            .asset_index
            .clone()
            .or_else(|| std::env::var("MEGU_ASSET_INDEX").ok())
            .unwrap_or_else(|| "17".to_string());
        let assets_dir = self
            .session_paths
            .assets_dir
            .clone()
            .or_else(|| std::env::var_os("MEGU_ASSETS_DIR").map(Into::into))
            .or_else(|| {
                crate::vanilla_bootstrap::discover_local_assets_dir(&index_id, &self.session_paths)
            });
        self.resolved_assets_dir = assets_dir.clone();
        self.resolved_asset_index = Some(index_id.clone());
        self.audio.reload_sound_library(assets_dir, Some(index_id));
    }

    /// Scan `assets/*/optifine/cem/*.jem|*.jpm` in the loaded pack and register
    /// each custom entity model in `world.animations` under its file stem
    /// (`zombie.jem` -> `zombie`), matching OptiFine's CEM lookup. Unreadable
    /// or malformed files are logged and skipped like other pack entries.
    pub(in crate::live_session) fn register_cem_models(&mut self, pack_root: &std::path::Path) {
        let assets = pack_root.join("assets");
        let Ok(namespaces) = std::fs::read_dir(&assets) else {
            return;
        };
        for namespace in namespaces.flatten() {
            let cem = namespace.path().join("optifine/cem");
            let Ok(entries) = std::fs::read_dir(&cem) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let result = match ext {
                    "jem" => self.world.animations.register_jem_model(stem, &text),
                    "jpm" => self.world.animations.register_jpm_model(stem, &text),
                    _ => continue,
                };
                if let Err(err) = result {
                    eprintln!("megu-client assets: CEM model {path:?} skipped: {err:?}");
                }
            }
        }
    }

    pub fn apply_biome_colormaps(
        &mut self,
        assets: &crate::vanilla_world_assets::VanillaWorldAssets,
    ) {
        self.has_vanilla_cloud_texture = assets
            .env_textures
            .get(&crate::vanilla_world_assets::VanillaEnvTexture::Clouds)
            .is_some_and(|texture| {
                // Distinguish the built-in grey checkerboard from a cloud
                // texture supplied by the client JAR or a resource pack.
                texture.from_jar
                    || (texture.width, texture.height) != (64, 64)
                    || texture
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|pixel| pixel[..3] != [105, 125, 150])
            });
        let grass = assets
            .colormaps
            .get(&crate::vanilla_world_assets::VanillaColormap::Grass)
            .map(|texture| texture.rgba.clone());
        let foliage = assets
            .colormaps
            .get(&crate::vanilla_world_assets::VanillaColormap::Foliage)
            .map(|texture| texture.rgba.clone());
        if let Ok(map) = megu_client::world::BiomeColormap::from_rgba(grass, foliage) {
            // Keep the climates and `effects` overrides already loaded from the
            // biome registry; only the JAR colormaps arrive here.
            self.world.blocks.set_biome_colormap(map);
        }
    }
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let x = f32::from(v) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb_u8(x: f32) -> u8 {
    let c = x.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Extract alpha-weighted average sRGB top & side colors for every bound block
/// state directly from the loaded [`PackedAtlas`] pixels. Zero hardcoded block
/// color tables — works identically across Vanilla, resource packs, and mods.
pub(in crate::live_session) fn extract_lod_state_palette(
    atlas: &megu_client_mesh::PackedAtlas,
    assignments: &[(u32, [Option<String>; 6], u8)],
) -> HashMap<u32, LodStatePaletteEntry> {
    let mut sprite_rgb: HashMap<&str, [u8; 3]> = HashMap::with_capacity(atlas.placements.len());
    let stride = atlas.width as usize;
    for (name, p) in &atlas.placements {
        if p.width == 0 || p.height == 0 {
            continue;
        }
        let sample_h = p.height.min(p.width.max(1));
        let mut r_sum = 0.0f64;
        let mut g_sum = 0.0f64;
        let mut b_sum = 0.0f64;
        let mut w_sum = 0.0f64;
        for dy in 0..sample_h {
            let y = (p.y + dy) as usize;
            if y >= atlas.height as usize {
                break;
            }
            for dx in 0..p.width {
                let x = (p.x + dx) as usize;
                if x >= stride {
                    break;
                }
                let idx = (y * stride + x) * 4;
                if idx + 3 >= atlas.rgba.len() {
                    continue;
                }
                let a = f64::from(atlas.rgba[idx + 3]) / 255.0;
                if a <= 0.05 {
                    continue;
                }
                r_sum += f64::from(srgb_u8_to_linear(atlas.rgba[idx])) * a;
                g_sum += f64::from(srgb_u8_to_linear(atlas.rgba[idx + 1])) * a;
                b_sum += f64::from(srgb_u8_to_linear(atlas.rgba[idx + 2])) * a;
                w_sum += a;
            }
        }
        if w_sum > 0.0 {
            sprite_rgb.insert(
                name.as_str(),
                [
                    linear_to_srgb_u8((r_sum / w_sum) as f32),
                    linear_to_srgb_u8((g_sum / w_sum) as f32),
                    linear_to_srgb_u8((b_sum / w_sum) as f32),
                ],
            );
        }
    }

    let lookup = |name: &str| -> Option<[u8; 3]> {
        if let Some(&rgb) = sprite_rgb.get(name) {
            return Some(rgb);
        }
        if let Some((_, path)) = name.split_once(':') {
            if let Some(&rgb) = sprite_rgb.get(path) {
                return Some(rgb);
            }
        } else {
            let prefixed = format!("minecraft:{name}");
            if let Some(&rgb) = sprite_rgb.get(prefixed.as_str()) {
                return Some(rgb);
            }
        }
        None
    };

    let mut out = HashMap::with_capacity(assignments.len());
    for (state_id, faces, flags) in assignments {
        let face_rgb = |slot: usize| faces[slot].as_deref().and_then(lookup);
        let fallback = (0..6).find_map(face_rgb);
        let Some(top_rgb) = face_rgb(1).or(fallback) else {
            continue;
        };
        let side_rgb = face_rgb(2)
            .or_else(|| face_rgb(3))
            .or_else(|| face_rgb(4))
            .or_else(|| face_rgb(5))
            .unwrap_or(top_rgb);
        out.insert(
            *state_id,
            LodStatePaletteEntry {
                top_rgb,
                side_rgb,
                side_untinted: (*flags & FACE_TINT_GRASS_TOP) != 0,
            },
        );
    }
    out
}
