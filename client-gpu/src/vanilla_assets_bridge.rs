// SPDX-License-Identifier: LGPL-3.0-or-later
//! One bounded entry point for the local 1.21.1 asset systems.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::vanilla_atlas_extras::VanillaAtlasExtras;
use crate::vanilla_gui_sprites::{load_gui_stack, VanillaGuiTextureAtlas};
use crate::vanilla_i18n_data::{VanillaJarDataCatalog, VanillaLanguageTable, VanillaTextsAndFonts};
use crate::vanilla_jar::{
    load_visual_atlases_from_paths, prioritized_packs, AssetLayer, VanillaEntityTextureAtlas,
    VanillaParticleTextureAtlas, MAX_DECODED_RGBA_BYTES, MAX_VISUAL_ATLAS_DIM,
};
use crate::vanilla_world_assets::VanillaWorldAssets;
use megu_client::visual_facts;
use megu_client_mesh::vanilla_block_models::VanillaBlockModelCatalog;

const MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
/// Shared source-byte admission budget for every optional resource-pack
/// layer feeding textures, models, colormaps and GUI atlases. The base
/// client JAR is not optional and is admitted separately; all user packs
/// compete for this one aggregate budget in highest-to-lowest priority so
/// a bulky low-priority layer can never starve an overriding pack.
pub const MAX_SHARED_ASSET_PACK_SOURCE_BYTES: u64 = 256 * 1024 * 1024;

/// Load local runtime assets from the player's game directory and resource packs.
pub fn load_runtime_assets(
    jar_path: Option<&Path>,
    assets_dir: Option<&Path>,
    asset_index: Option<&str>,
    resource_packs: &[PathBuf],
    locale: &str,
) -> VanillaRuntimeAssets {
    VanillaRuntimeAssets::load_runtime_assets(
        jar_path,
        assets_dir,
        asset_index,
        resource_packs,
        locale,
    )
}

/// Combined local asset state consumed by the client renderer and UI.
#[derive(Clone, Debug)]
pub struct VanillaRuntimeAssets {
    pub entity_atlas: VanillaEntityTextureAtlas,
    pub particle_atlas: VanillaParticleTextureAtlas,
    pub world_assets: VanillaWorldAssets,
    pub atlas_extras: VanillaAtlasExtras,
    pub i18n: VanillaI18nCatalog,
    pub gui_atlas: megu_ui::draw::GuiSpriteAtlas,
    /// Full named texture atlas backing `gui_atlas`, retained for callers
    /// that need the HUD and container UV table as well.
    pub gui_textures: VanillaGuiTextureAtlas,
    /// `mob_effect/<id>.png` placements in the shared GUI texture.
    pub mob_effect_uvs: BTreeMap<String, [f32; 4]>,
    /// Baked Vanilla 1.21.1 + resource-pack blockstate/block model catalog.
    pub block_models: VanillaBlockModelCatalog,
    /// Whether a client JAR path was supplied to the loader — the health
    /// report's top-line degraded signal when every texture subsystem is
    /// procedural.
    pub jar_supplied: bool,
    /// Typed GUI sprites the loader served from `procedural_fallbacks`
    /// instead of the client JAR or a pack.
    pub gui_sprites_procedural: usize,
    /// Whether all six title-panorama faces decoded.
    pub gui_panorama: bool,
}

/// Language, credits, recipe, and tag data from the requested local assets.
#[derive(Clone, Debug, Default)]
pub struct VanillaI18nCatalog {
    pub language: VanillaLanguageTable,
    pub texts_and_fonts: VanillaTextsAndFonts,
    pub data: VanillaJarDataCatalog,
    pub locale: String,
    pub notes: Vec<String>,
}

/// Small diagnostics snapshot that does not clone decoded texture buffers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VanillaRuntimeAssetsSummary {
    pub entity_atlas_size: [u32; 2],
    pub particle_atlas_size: [u32; 2],
    pub gui_atlas_size: [u32; 2],
    pub recipes: usize,
    pub world_textures: usize,
    pub gui_sprites: usize,
    pub notes: usize,
    pub locale: String,
}

fn path_source_bytes(path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_file() {
        return Some(meta.len());
    }
    if !meta.is_dir() {
        return None;
    }
    let mut total = 0u64;
    let mut entries = 0usize;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            entries += 1;
            if entries > 50_000 {
                return None;
            }
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            if meta.is_file() {
                total = total.checked_add(meta.len())?;
            } else if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    Some(total)
}

/// Admit resource packs under the shared aggregate source-byte budget.
/// Input order is Vanilla's low-to-high priority order and the returned
/// vector preserves that order. Admission itself walks highest priority
/// first; oversized or unreadable packs fail closed and are omitted.
pub fn admit_resource_packs(resource_packs: &[PathBuf]) -> Vec<PathBuf> {
    admit_resource_packs_with_notes(resource_packs).0
}

fn admit_resource_packs_with_notes(resource_packs: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let ordered = prioritized_packs(resource_packs);
    let mut admitted_high_to_low = Vec::new();
    let mut notes = Vec::new();
    let mut remaining = MAX_SHARED_ASSET_PACK_SOURCE_BYTES;
    for path in ordered.iter().rev() {
        let Some(bytes) = path_source_bytes(path) else {
            notes.push(format!(
                "{} ignored: unreadable or unsafe pack layout",
                path.display()
            ));
            continue;
        };
        if bytes > remaining {
            notes.push(format!(
                "{} ignored: shared asset admission budget exceeded ({bytes} bytes requested, {remaining} remaining)",
                path.display()
            ));
            continue;
        }
        remaining -= bytes;
        admitted_high_to_low.push(path.clone());
    }
    admitted_high_to_low.reverse();
    (admitted_high_to_low, notes)
}

impl VanillaRuntimeAssets {
    /// Load local runtime assets. Missing inputs use each subsystem's
    /// deterministic fallback and are recorded in `i18n.notes`.
    pub fn load_runtime_assets(
        jar_path: Option<&Path>,
        assets_dir: Option<&Path>,
        asset_index: Option<&str>,
        resource_packs: &[PathBuf],
        locale: &str,
    ) -> Self {
        // The graphics facts drive redstone/plant tint, dye colours, dyed entity
        // sheets and the mob-effect icons. Install them before any consumer runs,
        // and record an absent or refused artifact instead of approximating it.
        let facts = assets_dir.and_then(megu_client::visual_facts::install_from_assets_dir);
        let facts_note = (assets_dir.is_some() && facts.is_none()).then(|| {
            format!(
                "graphics facts: {}",
                megu_client::visual_facts::unavailable_reason()
                    .unwrap_or("unavailable; tint, dye and mob-effect facts are off")
            )
        });
        // The world-facts artifact (`entity_default_textures`,
        // `entity_shadow_radii`, biome visuals, mob variants) ships beside the
        // graphics one. Install it at the same seam, before the atlas build
        // below: `load_entity_atlas` reads the entity texture rows, so the first
        // `active()` must already see the game-dir assets. The client-app
        // readers keep their own process-wide slots for the same artifact
        // plus the map palette — install them here too so the health probe
        // below (and every later consumer) sees this directory's artifacts,
        // not a defaults-only miss cached before the game dir was known.
        if let Some(dir) = assets_dir {
            crate::world_facts::install_from_assets_dir(dir);
            megu_client::visual_facts::install_world_facts_from_assets_dir(dir);
            megu_client::world::ensure_map_colors_from_assets_dir(dir);
        }
        let (admitted_packs, pack_notes) = admit_resource_packs_with_notes(resource_packs);
        let resource_packs = admitted_packs.as_slice();
        let (entity_atlas, particle_atlas) =
            load_visual_atlases_from_paths(jar_path, resource_packs);

        let world_assets = VanillaWorldAssets::load_from_jar_and_packs(jar_path, resource_packs);
        let atlas_extras = VanillaAtlasExtras::load(jar_path, resource_packs);
        let (mut gui_textures, gui_notes, gui_sprites_procedural, gui_panorama) = {
            let assets = load_gui_stack(jar_path, resource_packs);
            let procedural = assets.procedural_sprite_count();
            let panorama = assets.has_panorama();
            (
                assets.build_full_atlas(),
                assets.notes,
                procedural,
                panorama,
            )
        };
        let mob_effect_uvs = append_mob_effect_icons(&mut gui_textures, &atlas_extras);
        let gui_atlas = gui_textures.to_gui_sprite_atlas();

        let mut i18n = VanillaI18nCatalog {
            locale: locale.to_ascii_lowercase(),
            ..VanillaI18nCatalog::default()
        };
        if let Some(jar) = jar_path {
            match VanillaLanguageTable::load(
                jar,
                assets_dir,
                asset_index,
                locale,
                &[],
                resource_packs,
            ) {
                Ok(language) => i18n.language = language,
                Err(error) => i18n.notes.push(format!("language data: {error}")),
            }
            match VanillaTextsAndFonts::load(jar, assets_dir, asset_index, resource_packs) {
                Ok(texts) => i18n.texts_and_fonts = texts,
                Err(error) => i18n.notes.push(format!("text/font data: {error}")),
            }
            match VanillaJarDataCatalog::load(jar, resource_packs) {
                Ok(data) => i18n.data = data,
                Err(error) => i18n.notes.push(format!("recipes/tags: {error}")),
            }
        } else {
            i18n.notes
                .push("client JAR unavailable; using asset fallbacks".into());
        }
        i18n.notes.extend(pack_notes);
        i18n.notes.extend(gui_notes);
        i18n.notes.extend(facts_note);
        i18n.notes.extend(atlas_extras.notes.iter().cloned());
        let block_models = load_block_model_catalog(jar_path, resource_packs);

        let assets = Self {
            entity_atlas,
            particle_atlas,
            world_assets,
            atlas_extras,
            i18n,
            gui_atlas,
            gui_textures,
            mob_effect_uvs,
            block_models,
            jar_supplied: jar_path.is_some(),
            gui_sprites_procedural,
            gui_panorama,
        };
        // The load-time health summary: one consolidated report of which
        // facts/assets are present, degraded or missing, so a degraded
        // zero-setup install can never pass as a clean vanilla load.
        for line in assets.health().report_lines() {
            eprintln!("megu-client asset health: {line}");
        }
        assets
    }

    /// Summarize loaded data without copying its image or translation data.
    pub fn summary(&self) -> VanillaRuntimeAssetsSummary {
        VanillaRuntimeAssetsSummary {
            entity_atlas_size: [self.entity_atlas.width, self.entity_atlas.height],
            particle_atlas_size: [self.particle_atlas.width, self.particle_atlas.height],
            gui_atlas_size: [self.gui_textures.width, self.gui_textures.height],
            recipes: self.i18n.data.recipes.len(),
            world_textures: self.world_assets.env_textures.len()
                + self.world_assets.colormaps.len()
                + self.world_assets.misc_overlays.len()
                + self.world_assets.destroy_stages.len(),
            gui_sprites: self.gui_textures.entries.len() + self.gui_textures.named_entries.len(),
            notes: self.i18n.notes.len() + self.world_assets.notes.len(),
            locale: self.i18n.locale.clone(),
        }
    }

    /// Consolidated load-time health of every vanilla asset/facts input —
    /// which artifacts are present, degraded or missing, with the visual
    /// consequence of each gap. Reads the process-wide facts slots installed
    /// earlier in this load; the two client-app slots that install later at
    /// world join are peeked, not probed, so this report can never cache a
    /// defaults-only miss ahead of that install.
    pub fn health(&self) -> VanillaAssetHealth {
        VanillaAssetHealth {
            client_jar_supplied: self.jar_supplied,
            graphics_facts: facts_state(visual_facts::active().is_some()),
            world_facts: facts_state(crate::world_facts::active().is_some()),
            // The two client-app slots install at world join when no
            // `assets_dir` was known at load — peek instead of probing so
            // this report can never cache a defaults-only miss ahead of
            // that install.
            world_facts_app: peek_state(megu_client::visual_facts::world_facts_peek()),
            map_decoration_facts: facts_state(crate::renderer::map_decoration_facts().is_some()),
            map_colors: peek_state(megu_client::world::map_colors_peek()),
            graphics_facts_reason: visual_facts::unavailable_reason().map(str::to_owned),
            world_facts_reason: crate::world_facts::unavailable_reason().map(str::to_owned),
            world_facts_app_reason: visual_facts::world_facts_unavailable_reason()
                .map(str::to_owned),
            map_decoration_facts_reason: crate::renderer::map_decoration_facts_unavailable_reason()
                .map(str::to_owned),
            map_colors_reason: megu_client::world::map_colors_unavailable_reason()
                .map(str::to_owned),
            entity_atlas_procedural: self.entity_atlas.procedural_paths().len(),
            particle_atlas_procedural: self.particle_atlas.procedural_paths().len(),
            world_textures_procedural: self.world_assets.procedural_assets,
            gui_sprites_procedural: self.gui_sprites_procedural,
            gui_panorama: self.gui_panorama,
            atlas_extras_from_archives: self.atlas_extras.from_jar_count(),
            atlas_extras_procedural: self.atlas_extras.fallback_count(),
            blockstates_loaded: self.block_models.loaded_blockstates(),
            block_models_loaded: self.block_models.loaded_models(),
            unifont_fallbacks: crate::vanilla_font::unifont_fallback_count(),
            skin_fallbacks: crate::player_skins::skin_fallback_count(),
            notes: self
                .i18n
                .notes
                .iter()
                .chain(self.world_assets.notes.iter())
                .cloned()
                .collect(),
        }
    }
}

/// Verdict for one facts artifact in [`VanillaAssetHealth`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetHealthState {
    /// The artifact loaded and passed provenance.
    Ok,
    /// The artifact is absent or failed validation; every consumer takes its
    /// documented no-fact path.
    Missing,
    /// The slot has not been probed yet — it may still install from the
    /// game assets dir at world join. Not a degradation by itself.
    Unprobed,
}

fn facts_state(loaded: bool) -> AssetHealthState {
    if loaded {
        AssetHealthState::Ok
    } else {
        AssetHealthState::Missing
    }
}

/// Map a non-probing slot peek onto the report state: `None` means the
/// artifact has not been probed yet — it may still load from the game
/// assets dir at world join, so it is neither `Ok` nor `Missing`.
fn peek_state(peeked: Option<bool>) -> AssetHealthState {
    match peeked {
        Some(true) => AssetHealthState::Ok,
        Some(false) => AssetHealthState::Missing,
        None => AssetHealthState::Unprobed,
    }
}

/// Consolidated load-time health of the vanilla asset/facts inputs — the
/// "which artifacts are present, degraded or missing" report
/// [`VanillaRuntimeAssets::load_runtime_assets`] prints once per load and
/// [`VanillaRuntimeAssets::health`] exposes for diagnostics surfaces.
///
/// Every non-`Ok` state and every nonzero procedural count names the missing
/// artifact and the visual consequence, so a degraded zero-setup install —
/// for example one whose installer never generated the `*_1211` facts —
/// cannot pass as a clean vanilla load.
#[derive(Clone, Debug)]
pub struct VanillaAssetHealth {
    /// Whether a client JAR path was supplied to the loader.
    pub client_jar_supplied: bool,
    /// The graphics facts artifact (`visual_facts::ARTIFACT`) — block/entity
    /// tint providers, dye colours, mob-effect icons, item-use animations,
    /// atlas sources.
    pub graphics_facts: AssetHealthState,
    /// `vanilla_world_facts_1211.json` via `crate::world_facts` — biome
    /// sky/fog colours, mob-variant names, entity default textures,
    /// entity shadow radii.
    pub world_facts: AssetHealthState,
    /// The same world artifact via `megu_client::visual_facts` — the
    /// client-app readers (entity-type and biome facts).
    pub world_facts_app: AssetHealthState,
    /// `map_decorations` via `crate::renderer` — held-map/item-frame icons.
    pub map_decoration_facts: AssetHealthState,
    /// `map_colors_1211.json` via `megu_client::world` — map pixel colours.
    pub map_colors: AssetHealthState,
    /// Why each missing facts artifact is unavailable (provenance/search
    /// detail), when it has been probed.
    pub graphics_facts_reason: Option<String>,
    pub world_facts_reason: Option<String>,
    pub world_facts_app_reason: Option<String>,
    pub map_decoration_facts_reason: Option<String>,
    pub map_colors_reason: Option<String>,
    /// Entity/BER atlas sprite paths on procedural placeholder pixels.
    pub entity_atlas_procedural: usize,
    /// Particle atlas sprite paths on procedural placeholder pixels.
    pub particle_atlas_procedural: usize,
    /// World textures (environment, colormaps, overlays, destroy stages)
    /// still procedural.
    pub world_textures_procedural: usize,
    /// Typed GUI sprites served by procedural fallbacks.
    pub gui_sprites_procedural: usize,
    /// Whether the six-face title panorama decoded.
    pub gui_panorama: bool,
    /// Atlas-extra entries decoded from the JAR or a pack.
    pub atlas_extras_from_archives: usize,
    /// Atlas-extra entries still procedural.
    pub atlas_extras_procedural: usize,
    /// Blockstate and model documents the block-model catalog accepted.
    pub blockstates_loaded: usize,
    pub block_models_loaded: usize,
    /// Legacy-index Unifont glyph scans — a path vanilla never takes.
    pub unifont_fallbacks: u64,
    /// Skin lookups that landed on the UUID-hash default skin.
    pub skin_fallbacks: u64,
    /// Loader notes carried from the i18n/world-assets/atlas-extras
    /// collectors — the per-file reasons behind the states above.
    pub notes: Vec<String>,
}

impl VanillaAssetHealth {
    /// `true` when any subsystem is missing, degraded or on a fallback —
    /// the signal a diagnostics surface badges as "not a clean vanilla
    /// load".
    pub fn degraded(&self) -> bool {
        self.graphics_facts == AssetHealthState::Missing
            || self.world_facts == AssetHealthState::Missing
            || self.world_facts_app == AssetHealthState::Missing
            || self.map_decoration_facts == AssetHealthState::Missing
            || self.map_colors == AssetHealthState::Missing
            || !self.client_jar_supplied
            || self.entity_atlas_procedural > 0
            || self.particle_atlas_procedural > 0
            || self.world_textures_procedural > 0
            || self.gui_sprites_procedural > 0
            || !self.gui_panorama
            || self.atlas_extras_procedural > 0
            || self.blockstates_loaded == 0
            || self.block_models_loaded == 0
            || self.unifont_fallbacks > 0
            || self.skin_fallbacks > 0
            || !self.notes.is_empty()
    }

    /// Human-readable report lines, one per subsystem — the consolidated
    /// startup summary. Missing artifacts name the file and the visual
    /// consequence; degraded subsystems name the placeholder count.
    pub fn report_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(if self.client_jar_supplied {
            "client JAR: supplied".to_owned()
        } else {
            "client JAR: MISSING — every vanilla texture is a procedural \
             placeholder"
                .to_owned()
        });
        let facts_line =
            |name: &str, state: AssetHealthState, reason: &Option<String>, consequence: &str| {
                match state {
                    AssetHealthState::Ok => format!("{name}: loaded"),
                    AssetHealthState::Missing => format!(
                        "{name}: MISSING ({}) — {consequence}",
                        reason.as_deref().unwrap_or("unavailable")
                    ),
                    AssetHealthState::Unprobed => format!(
                        "{name}: not probed during asset load — resolves from \
                         the game assets dir at world join"
                    ),
                }
            };
        lines.push(facts_line(
            &format!("graphics facts {}", visual_facts::ARTIFACT),
            self.graphics_facts,
            &self.graphics_facts_reason,
            "block/entity tints, dye colours, mob-effect icons, item-use \
             animations and atlas sources off",
        ));
        lines.push(facts_line(
            "world facts vanilla_world_facts_1211.json",
            self.world_facts,
            &self.world_facts_reason,
            "biome sky/fog colours, mob-variant names, entity default \
             textures and entity shadows off",
        ));
        lines.push(facts_line(
            "world facts (app reader)",
            self.world_facts_app,
            &self.world_facts_app_reason,
            "entity-type facts off",
        ));
        lines.push(facts_line(
            "map decoration facts",
            self.map_decoration_facts,
            &self.map_decoration_facts_reason,
            "held maps, item frames and explorer maps show procedural \
             marker icons",
        ));
        lines.push(facts_line(
            "map colours map_colors_1211.json",
            self.map_colors,
            &self.map_colors_reason,
            "map pixels stay transparent",
        ));
        if self.entity_atlas_procedural > 0 {
            lines.push(format!(
                "entity/BER atlas: {} sprite paths procedural — entities and \
                 block-entity-renderer textures show placeholder pixels",
                self.entity_atlas_procedural
            ));
        }
        if self.particle_atlas_procedural > 0 {
            lines.push(format!(
                "particle atlas: {} sprite paths procedural — particles show \
                 placeholder pixels",
                self.particle_atlas_procedural
            ));
        }
        if self.world_textures_procedural > 0 {
            lines.push(format!(
                "world textures: {} of the environment/colormap/overlay/\
                 destroy-stage catalogue procedural — sky, weather, biome \
                 tints and block-break stages approximated",
                self.world_textures_procedural
            ));
        }
        if self.gui_sprites_procedural > 0 {
            lines.push(format!(
                "GUI sprites: {} catalogued sprites procedural — widgets, \
                 HUD icons and containers approximated",
                self.gui_sprites_procedural
            ));
        }
        if !self.gui_panorama {
            lines.push("title panorama: MISSING — procedural title backdrop shown".to_owned());
        }
        if self.atlas_extras_procedural > 0 {
            lines.push(format!(
                "atlas extras: {} of {} entries procedural ({} decoded from \
                 archives) — map decorations, banners, trims, mob-effect \
                 icons and paintings approximated",
                self.atlas_extras_procedural,
                self.atlas_extras_procedural + self.atlas_extras_from_archives,
                self.atlas_extras_from_archives
            ));
        }
        if self.blockstates_loaded == 0 || self.block_models_loaded == 0 {
            lines.push(format!(
                "block models: {} blockstates, {} models loaded — held-item \
                 and block-entity models approximated or absent",
                self.blockstates_loaded, self.block_models_loaded
            ));
        }
        if self.unifont_fallbacks > 0 {
            lines.push(format!(
                "fonts: {} legacy-index Unifont glyph scans (a path vanilla \
                 never takes) — glyph coverage may be wrong",
                self.unifont_fallbacks
            ));
        }
        if self.skin_fallbacks > 0 {
            lines.push(format!(
                "player skins: {} lookups fell back to the UUID-hash default \
                 skin — Mojang textures unreachable or undecodable",
                self.skin_fallbacks
            ));
        }
        for note in self.notes.iter().take(64) {
            lines.push(format!("note: {note}"));
        }
        if self.notes.len() > 64 {
            lines.push(format!("note: … and {} more", self.notes.len() - 64));
        }
        lines
    }
}

fn load_block_model_catalog(
    jar_path: Option<&Path>,
    resource_packs: &[PathBuf],
) -> VanillaBlockModelCatalog {
    let is_block_model_json = |name: &str| {
        name.starts_with("assets/")
            && name.ends_with(".json")
            && (name.contains("/blockstates/") || name.contains("/models/"))
    };
    // `sources` is low-to-high resolution order: the base JAR first, then
    // packs in Vanilla stacking order. Admission walks it backwards so the
    // winning high-priority document is decoded and charged first; lower
    // copies of the same resource id are never opened or charged at all.
    let mut sources = Vec::new();
    if let Some(path) = jar_path {
        sources.push((path, false));
    }
    for path in prioritized_packs(resource_packs) {
        sources.push((path.as_path(), true));
    }
    let mut layers = Vec::new();
    layers.resize_with(sources.len(), Vec::new);
    let mut winners = BTreeSet::new();
    let mut remaining = MAX_MODEL_BYTES;
    for layer_index in (0..sources.len()).rev() {
        let (path, pack) = sources[layer_index];
        let opened = AssetLayer::open(path, pack, |name| {
            is_block_model_json(name) && !winners.contains(name)
        })
        .and_then(|layer| layer.collect(remaining));
        if let Ok((entries, _)) = opened {
            let mut docs = Vec::new();
            for entry in entries {
                let byte_len = entry.bytes.len() as u64;
                if byte_len > remaining {
                    break;
                }
                remaining -= byte_len;
                winners.insert(entry.name.clone());
                if let Ok(text) = String::from_utf8(entry.bytes) {
                    docs.push((entry.name, text));
                }
            }
            layers[layer_index] = docs;
        }
    }
    VanillaBlockModelCatalog::new(layers)
}

fn append_mob_effect_icons(
    atlas: &mut VanillaGuiTextureAtlas,
    extras: &VanillaAtlasExtras,
) -> BTreeMap<String, [f32; 4]> {
    // `MobEffects.<clinit>` order and icon sprite ids from the pinned graphics
    // facts; this used to be a third hand-written copy of the 39-name registry.
    let Some(facts) = visual_facts::active() else {
        return BTreeMap::new();
    };
    let available: Vec<_> = facts
        .effect_sprites()
        .filter_map(|id| extras.mob_effect(id).map(|image| (id, image)))
        .collect();
    if available.is_empty() {
        return BTreeMap::new();
    }
    let was_empty = atlas.entries.is_empty() && atlas.named_entries.is_empty();
    let canvas_width = if was_empty { 256 } else { atlas.width.max(256) };
    let old_width = atlas.width as usize;
    let old_height = if was_empty { 0 } else { atlas.height as usize };
    let new_width = canvas_width as usize;
    let mut x = 0u32;
    let mut y = old_height as u32;
    let mut row_height = 0u32;
    let mut positions = Vec::with_capacity(available.len());
    let height_limit = MAX_VISUAL_ATLAS_DIM.min((MAX_DECODED_RGBA_BYTES / (new_width * 4)) as u32);
    for (id, image) in available {
        let (needed, height) = (image.width + 2, image.height + 2);
        if needed > canvas_width {
            continue;
        }
        let (next_x, next_y, next_height) = if x + needed > canvas_width {
            (0, y + row_height, 0)
        } else {
            (x, y, row_height)
        };
        if next_y + next_height.max(height) > height_limit {
            continue;
        }
        positions.push((id.to_owned(), image, next_x + 1, next_y + 1));
        (x, y, row_height) = (next_x + needed, next_y, next_height.max(height));
    }
    if positions.is_empty() {
        return BTreeMap::new();
    }
    let new_height = y.saturating_add(row_height).max(old_height as u32).max(1);
    let mut pixels = vec![0; new_width * new_height as usize * 4];
    for row in 0..old_height {
        let src = row * old_width * 4;
        let dst = row * new_width * 4;
        pixels[dst..dst + old_width * 4].copy_from_slice(&atlas.rgba[src..src + old_width * 4]);
    }
    for (_, image, px, py) in &positions {
        let len = image.width as usize * 4;
        for row in 0..image.height + 2 {
            let src = row.saturating_sub(1).min(image.height - 1) as usize * len;
            let dst = (((py - 1 + row) as usize) * new_width + *px as usize) * 4;
            pixels[dst..dst + len].copy_from_slice(&image.rgba[src..src + len]);
            pixels.copy_within(dst..dst + 4, dst - 4);
            pixels.copy_within(dst + len - 4..dst + len, dst + len);
        }
    }
    if old_height > 0 && old_width > 0 {
        let scale_x = old_width as f32 / new_width as f32;
        let scale_y = old_height as f32 / new_height as f32;
        for (_, entry) in &mut atlas.entries {
            entry.uv_min[0] *= scale_x;
            entry.uv_max[0] *= scale_x;
            entry.uv_min[1] *= scale_y;
            entry.uv_max[1] *= scale_y;
        }
        for (_, entry) in &mut atlas.named_entries {
            entry.uv_min[0] *= scale_x;
            entry.uv_max[0] *= scale_x;
            entry.uv_min[1] *= scale_y;
            entry.uv_max[1] *= scale_y;
        }
    }
    atlas.width = canvas_width;
    atlas.height = new_height;
    atlas.rgba = pixels;
    let mut uvs = BTreeMap::new();
    for (id, image, px, py) in positions {
        let uv_min = [
            px as f32 / atlas.width as f32,
            py as f32 / atlas.height as f32,
        ];
        let uv_max = [
            (px + image.width) as f32 / atlas.width as f32,
            (py + image.height) as f32 / atlas.height as f32,
        ];
        atlas.named_entries.push((
            format!("mob_effect/{id}"),
            crate::vanilla_gui_sprites::SpriteAtlasEntry {
                uv_min,
                uv_max,
                width: image.width,
                height: image.height,
                nine_slice_border: None,
            },
        ));
        uvs.insert(id, [uv_min[0], uv_min[1], uv_max[0], uv_max[1]]);
    }
    uvs
}
