// SPDX-License-Identifier: LGPL-3.0-or-later
//! Lane GPU-RECIPE-TUTORIAL-WIRE: feeds real datapack content into the recipe
//! browser's [`RecipeIndex`].
//!
//! Sources (all read **without extracting a single byte to disk**):
//!
//! * `<gameDir>/mods/*.jar` — mod JARs in deterministic filename order,
//!   including one level of `META-INF/jarjar`/`META-INF/jars` nesting via
//!   [`megu_core::zip_archive::LazyZipIndex`].
//! * The vanilla client JAR resolved through [`VanillaAssetResolver`]
//!   (explicit `MEGU_VANILLA_JAR` first, then launcher caches), which ships
//!   every vanilla `data/minecraft/...` document.
//! * `<gameDir>/saves/<world>/datapacks/<pack>` — datapack directories and
//!   `.zip` packs carrying a `data/` root.
//! * `MEGU_RECIPE_INGEST_JARS` — optional extra JAR list (host-path
//!   separated), mirroring the `MEGU_RESOURCE_PACK_DIR` env-override
//!   pattern; empty entries are skipped.
//!
//! Inside each source the recognizer scans:
//!
//! * `data/<ns>/recipe(s)/**/*.json` — vanilla + Create + **any** unknown
//!   `<ns>:<type>` recipe JSON: the type's namespace is auto-registered
//!   through [`RecipeIndex::register_mod_namespace`] so unknown types land
//!   in a declared [`megu_ui::recipe_browser::RecipeCategory::CustomModCategory`]
//!   instead of silently failing closed.
//! * `data/<ns>/tags/item(s)/**/*.json` — item tag membership, including
//!   nested `#ns:tag` references resolved with a bounded fixpoint.
//! * `data/<ns>/loot_table(s)/entities/**/*.json` — world-drop mob drops.
//! * `data/<ns>/loot_table(s)/chests/**/*.json` — world-drop dungeon loot.
//!
//! Everything is bounded (caps below) and fail-closed per entry: one
//! malformed JSON is recorded in [`IngestReport::notes`] and never aborts
//! the remaining entries — the [`JarReadReport`](crate::vanilla_jar::JarReadReport)
//! convention of reporting skips instead of faking a clean negative.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};
use megu_core::zip_archive::LazyZipIndex;
use megu_proto::table::ProtocolTable;
use megu_ui::draw::UiColor;
use megu_ui::recipe_browser::{
    item_color, AnimatedPart, DungeonLootEntry, FuelEntry, ItemEntry, MachineTutorialAnimation,
    MachineTutorialAxis, MachineTutorialScene, MachineTutorialStep, MobDropEntry, Recipe,
    RecipeBrowserState, RecipeCategory, RecipeIndex, RecipeIngredient,
};
use megu_ui::state::{HudState, UiLang};

use crate::item_visuals_3d::{
    composite_tinted_overlay_rgba, render_isometric_block_icon_rgba, ItemColorComponents,
    ItemColors, SpriteRgba,
};
use crate::live_session::SessionPaths;
use crate::vanilla_bootstrap::VanillaAssetResolver;

// ---------------------------------------------------------------------------
// Bounded caps — a hostile or enormous pack degrades to a note, never a hang.
// ---------------------------------------------------------------------------

/// Mod JARs scanned per boot.
pub const MAX_JARS: usize = 512;
/// Datapack roots scanned per boot.
pub const MAX_DATAPACKS: usize = 64;
/// Single JSON document cap (recipe/tag/loot files are tiny).
pub const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
/// JSON parser recursion + node budget per document.
const MAX_JSON_DEPTH: usize = 32;
const MAX_JSON_NODES: usize = 65_536;
/// Files walked inside one datapack directory.
const MAX_DATAPACK_FILES: usize = 8_192;
/// Index-wide totals.
pub const MAX_RECIPES: usize = 262_144;
pub const MAX_ITEMS: usize = 131_072;
pub const MAX_TAGS: usize = 65_536;
pub const MAX_LOOT_ROWS: usize = 65_536;
/// Distinct namespaces auto-registered.
pub const MAX_NAMESPACES: usize = 4_096;
/// Nested `#tag` reference expansion depth.
const MAX_TAG_DEPTH: usize = 8;
/// Concrete `(item, tag)` assignments applied per ingest.
pub const MAX_TAG_MEMBERS: usize = 262_144;
/// Raw member strings kept per tag file.
const MAX_TAG_VALUES: usize = 16_384;
/// Honest "cannot be reduced statically" loot probability representation.
///
/// `MobDropEntry`/`DungeonLootEntry` expose a plain `f32` owned by the UI
/// crate, so composite rows whose chance depends on runtime-only branch
/// predicates carry NaN instead of a fabricated weighted percentage. UI
/// formatters should treat NaN as "unknown" rather than as zero.
pub const UNKNOWN_LOOT_PROBABILITY: f32 = f32::NAN;
/// Per-source failure notes retained (the tail folds into a counter).
const MAX_NOTES: usize = 128;

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

/// What an ingest pass did — every skipped or failed source is counted so a
/// dropped JAR never reads as a clean negative result.
#[derive(Clone, Debug, Default)]
pub struct IngestReport {
    /// Mod/client/datapack ZIP archives opened.
    pub sources_scanned: usize,
    /// Archives/dirs that failed to open or index.
    pub sources_failed: usize,
    /// `data/**/*.json` candidates considered.
    pub entries_seen: usize,
    pub recipes_loaded: usize,
    /// Recipe JSONs that failed closed (`load_recipe_json` → `None`).
    pub recipes_failed: usize,
    /// Loaded recipes that declared a vanilla recipe-book `"category"` (the
    /// `CraftingBookCategory` / `CookingBookCategory` tab the recipe book
    /// filters on). Zero here means every loaded document was a serializer
    /// without a book category, not that the transport is missing.
    pub recipes_with_book_category: usize,
    /// Item-tag documents parsed.
    pub tags_loaded: usize,
    /// Concrete `(item, tag)` assignments applied.
    pub tag_members: usize,
    /// Namespaces auto-registered for custom recipe categories.
    pub namespaces_registered: usize,
    pub mob_drops: usize,
    pub dungeon_loot: usize,
    /// New [`ItemEntry`] catalog rows created.
    pub items_registered: usize,
    /// `furnace_fuels` data-map rows loaded (world-resource Fuels tab).
    pub fuels: usize,
    /// Total `data/` JSONs that could not be parsed at all.
    pub json_failed: usize,
    /// Bounded per-entry failure record (`"<source>: <entry>: <reason>"`).
    pub notes: Vec<String>,
}

impl IngestReport {
    /// One-line summary for the boot status channel.
    pub fn summary_line(&self) -> String {
        format!(
            "Recipe ingest: {} recipes, {} items, {} tags, {} mob drops, {} chest loot \
             from {} sources ({} failed entries)",
            self.recipes_loaded,
            self.items_registered,
            self.tags_loaded,
            self.mob_drops,
            self.dungeon_loot,
            self.sources_scanned,
            self.recipes_failed + self.json_failed + self.sources_failed,
        )
    }

    /// `true` when no archive or datapack was found — no status noise.
    pub fn any_source(&self) -> bool {
        self.sources_scanned > 0 || self.sources_failed > 0
    }

    fn note(&mut self, source: &str, entry: &str, reason: &str) {
        if self.notes.len() < MAX_NOTES {
            self.notes.push(format!("{source}: {entry}: {reason}"));
        }
    }
}

// ---------------------------------------------------------------------------
// Source discovery
// ---------------------------------------------------------------------------

/// Every mod + vanilla + datapack archive the launcher paths imply, in
/// deterministic scan order (mod JARs by filename, vanilla version JAR next,
/// datapacks last).
pub fn collect_jar_paths(paths: &SessionPaths) -> Vec<PathBuf> {
    let mut jars = Vec::new();
    if let Some(game_dir) = paths.game_dir.as_deref() {
        if let Ok(read) = fs::read_dir(game_dir.join("mods")) {
            let mut mods: Vec<PathBuf> = read
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                })
                .collect();
            mods.sort_by(|a, b| {
                a.file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .cmp(&b.file_name().map(|n| n.to_string_lossy().to_lowercase()))
            });
            mods.truncate(MAX_JARS);
            jars.extend(mods);
        }
        if let Some(jar) = VanillaAssetResolver::resolve_session(paths) {
            jars.push(jar);
        }
    }
    if let Ok(raw) = std::env::var("MEGU_RECIPE_INGEST_JARS") {
        jars.extend(
            std::env::split_paths(&raw)
                .filter(|p| p.is_file())
                .take(MAX_JARS.saturating_sub(jars.len())),
        );
    }
    jars
}

/// Datapack roots: `saves/<world>/datapacks/<pack>` dirs and `.zip` files.
fn collect_datapack_roots(paths: &SessionPaths) -> Vec<PathBuf> {
    let Some(game_dir) = paths.game_dir.as_deref() else {
        return Vec::new();
    };
    let mut roots = Vec::new();
    let Ok(worlds) = fs::read_dir(game_dir.join("saves")) else {
        return roots;
    };
    for world in worlds.flatten().take(MAX_DATAPACKS) {
        let Ok(packs) = fs::read_dir(world.path().join("datapacks")) else {
            continue;
        };
        for pack in packs.flatten() {
            let path = pack.path();
            if path.is_dir()
                || (path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip")))
            {
                roots.push(path);
                if roots.len() >= MAX_DATAPACKS {
                    return roots;
                }
            }
        }
    }
    roots
}

// ---------------------------------------------------------------------------
// Entry classification
// ---------------------------------------------------------------------------

enum DataKind<'a> {
    /// `data/<ns>/recipe(s)/<rel>.json` → recipe id `<ns>:<rel>`.
    Recipe { ns: &'a str, rel: &'a str },
    /// `data/<ns>/tags/item(s)/<rel>.json` → tag id `<ns>:<rel>`.
    ItemTag { ns: &'a str, rel: &'a str },
    /// `.../loot_table(s)/entities/<rel>.json` → mob id `<ns>:<rel>`.
    EntityLoot { ns: &'a str, rel: &'a str },
    /// `.../loot_table(s)/chests/<rel>.json` → chest id `<ns>:chests/<rel>`.
    ChestLoot { ns: &'a str, rel: &'a str },
    /// `data/<ns>/data_maps/item/furnace_fuels.json` — NeoForge fuel map.
    FuelDataMap,
}

fn classify(entry: &str) -> Option<DataKind<'_>> {
    let rest = entry.strip_prefix("data/")?;
    let (ns, path) = rest.split_once('/')?;
    if ns.is_empty() {
        return None;
    }
    for prefix in ["recipes/", "recipe/"] {
        if let Some(rel) = path.strip_prefix(prefix) {
            return rel
                .strip_suffix(".json")
                .filter(|rel| !rel.is_empty())
                .map(|rel| DataKind::Recipe { ns, rel });
        }
    }
    for prefix in ["tags/item/", "tags/items/"] {
        if let Some(rel) = path.strip_prefix(prefix) {
            return rel
                .strip_suffix(".json")
                .filter(|rel| !rel.is_empty())
                .map(|rel| DataKind::ItemTag { ns, rel });
        }
    }
    if path == "data_maps/item/furnace_fuels.json" {
        return Some(DataKind::FuelDataMap);
    }
    for root in ["loot_table/", "loot_tables/"] {
        if let Some(rest) = path.strip_prefix(root) {
            for (sub, is_entity) in [("entities/", true), ("chests/", false)] {
                if let Some(rel) = rest.strip_prefix(sub) {
                    return rel.strip_suffix(".json").filter(|r| !r.is_empty()).map(|rel| {
                        if is_entity {
                            DataKind::EntityLoot { ns, rel }
                        } else {
                            DataKind::ChestLoot { ns, rel }
                        }
                    });
                }
            }
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Boot-time ingestion: scans every source [`SessionPaths`] implies and
/// folds recipes, item tags and world-drop loot into `browser.index`.
///
/// Zero disk extraction: archives are indexed by [`LazyZipIndex`]'s EOCD +
/// Central Directory pass and entries inflate in memory only.
pub fn ingest_mod_recipes_into_ui(
    paths: &SessionPaths,
    browser: &mut RecipeBrowserState,
) -> IngestReport {
    let mut work = IngestWork::new(&mut browser.index);
    for jar in collect_jar_paths(paths) {
        work.ingest_jar(&jar);
    }
    for root in collect_datapack_roots(paths) {
        if root.is_dir() {
            work.ingest_dir(&root);
        } else {
            work.ingest_jar(&root);
        }
    }
    work.finish()
}

/// Direct JAR-list ingestion (tests and manual probes) — same code path as
/// the session-boot scan but with an explicit source list.
pub fn ingest_mod_jars_into_ui(jars: &[PathBuf], browser: &mut RecipeBrowserState) -> IngestReport {
    let mut work = IngestWork::new(&mut browser.index);
    for jar in jars {
        work.ingest_jar(jar);
    }
    work.finish()
}

// ---------------------------------------------------------------------------
// Lang files — English (`en_us`) + the active display locale
// ---------------------------------------------------------------------------

/// Bounded caps for the lang pass (separate from the `data/` pass).
const MAX_LANG_FILES: usize = 4_096;
const MAX_LANG_ENTRIES: usize = 524_288;

/// Read every `assets/<ns>/lang/{en_us,<locale>}.json` in `jar` (mod or
/// vanilla JAR — [`crate::vanilla_jar::read_selected_entries`] walks one
/// level of Jar-in-Jar too, so bundled mods contribute their lang files)
/// and merge the `item.*`/`block.*` names into `index` under `locale`.
///
/// `en_us` always loads; `locale` loads in addition when it differs, so
/// search matches English + the active display language for **any** mod
/// and **any** locale — zero hardcoding.
pub fn ingest_lang_into_index(
    jar_paths: &[PathBuf],
    locales: &[String],
    index: &mut RecipeIndex,
) -> IngestReport {
    let mut report = IngestReport::default();
    let want: BTreeSet<String> = std::iter::once("en_us".to_owned())
        .chain(locales.iter().map(|l| l.to_ascii_lowercase()))
        .collect();
    for jar in jar_paths {
        let source = jar
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| jar.display().to_string());
        let (entries, read) = match crate::vanilla_jar::read_selected_entries(jar, |name| {
            if !name.starts_with("assets/") || !name.ends_with(".json") {
                return false;
            }
            let Some((ns, cat, sub)) = lang_subpath(name) else {
                return false;
            };
            let _ = ns;
            cat == "lang" && want.contains(&sub)
        }) {
            Ok(ok) => ok,
            Err(err) => {
                report.sources_failed += 1;
                report.note(&source, "<index>", &err.to_string());
                continue;
            }
        };
        report.sources_scanned += 1;
        report.entries_seen += read.entries_seen;
        for (name, reason) in &read.skipped {
            report.note(&source, name, reason);
        }
        for entry in entries.into_iter().take(MAX_LANG_FILES) {
            let Some((_, _, locale)) = lang_subpath(&entry.name) else {
                continue;
            };
            let Ok(text) = String::from_utf8(entry.bytes) else {
                report.json_failed += 1;
                continue;
            };
            let Some(root) = parse_recipe_json(&text) else {
                report.json_failed += 1;
                continue;
            };
            let Some(obj) = root.as_object() else {
                continue;
            };
            let mut map = BTreeMap::new();
            for (key, value) in obj.iter().take(MAX_LANG_ENTRIES) {
                if let Json::Str(name) = value {
                    map.insert(key.clone(), name.clone());
                }
            }
            index.apply_lang_map(&locale, &map);
            report.tags_loaded += map.len();
        }
    }
    report
}

/// `assets/<ns>/lang/<locale>.json` → `(ns, "lang", locale)` — the
/// locale is the filename stem, lowercased to match
/// [`RecipeBrowserState::active_locale`](megu_ui::recipe_browser::RecipeBrowserState::active_locale).
fn lang_subpath(name: &str) -> Option<(String, String, String)> {
    let rest = name.strip_prefix("assets/")?;
    let (ns, tail) = rest.split_once('/')?;
    let (category, file) = tail.split_once('/')?;
    let stem = file.strip_suffix(".json")?;
    if ns.is_empty() || category.is_empty() || stem.is_empty() {
        return None;
    }
    Some((
        ns.to_owned(),
        category.to_owned(),
        stem.to_ascii_lowercase(),
    ))
}

/// Convenience wrapper: all JAR sources [`SessionPaths`] implies.
pub fn ingest_lang_into_ui(paths: &SessionPaths, browser: &mut RecipeBrowserState) -> IngestReport {
    let locale = browser.active_locale.clone();
    ingest_lang_into_index(&collect_jar_paths(paths), &[locale], &mut browser.index)
}

// ---------------------------------------------------------------------------
// UI item-icon atlas — pack sprites resolved through the item model chain
// ---------------------------------------------------------------------------
//
// Vanilla never keys an item icon by name: `GuiGraphics.renderItem` (`fhz`
// offsets 25-143) asks `ItemRenderer.render` (`glh` 99-124) for the item's
// *baked model* and draws its quads, each with its own sprite, `tintindex` and
// `ItemColors` answer. The model itself is
// `assets/<ns>/models/item/<id>.json` walked through its `parent` chain
// (`ItemModelGenerator` for a generated item, the block's `elements` for a block
// item), which is exactly what [`resolve_icon_chain`] reproduces from the pack
// layers the asset pipeline already decoded.
//
// That is the whole difference between this and the flat lookup it replaces:
// `zombie_spawn_egg` resolves through `item/template_spawn_egg`
// (`item/spawn_egg` + `item/spawn_egg_overlay`), `tipped_arrow` through
// `item/tipped_arrow_head` + `item/tipped_arrow_base`, `oak_stairs` through
// `block/oak_stairs`, and a modded item through whatever its own JSON says.
// Only an id whose chain and whose same-named sprite are both absent keeps the
// GUI swatch, and [`ItemIconResolutionReport`] counts it.

/// `parent` links followed before the chain is treated as a cycle.
const MAX_ICON_PARENT_DEPTH: usize = 32;
/// `#slot` texture references followed before the slot is treated as a cycle.
const MAX_ICON_TEXTURE_REF_DEPTH: usize = 8;
/// `ItemModelGenerator.LAYERS` — `layer0`..`layer4`.
const MAX_ICON_LAYERS: usize = 5;
/// Elements read from one model before the icon resolver stops.
const MAX_ICON_ELEMENTS: usize = 64;
/// One model unit, in the `0..16` element coordinate space.
const ICON_MODEL_UNITS: f32 = 16.0;

const ICON_JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: 32,
    max_nodes: 20_000,
    max_bytes: MAX_JSON_BYTES,
};

/// Block texture slots, in the order the GUI isometric icon samples them.
///
/// The cube's `+y` face is `up`/`top`, its `+x` (vanilla EAST, icon left) face
/// is `east`/`side`, and its `-z` (vanilla NORTH, icon right) face is
/// `north`/`front` — `block/cube`'s own slot names, with the
/// `cube_all`/`cube_bottom_top`/`orientable` aliases behind them.
const ICON_TOP_SLOTS: [&str; 5] = ["up", "top", "all", "particle", "side"];
const ICON_LEFT_SLOTS: [&str; 6] = ["east", "side", "all", "particle", "up", "top"];
const ICON_RIGHT_SLOTS: [&str; 7] = ["north", "front", "side", "all", "particle", "east", "up"];
/// The one-sprite fallback for a block model that is not a full cube
/// (stairs, slabs, torches, fences): the face vanilla's own item preview shows
/// most of, `particle` first because that is the slot `BlockModel`'s
/// deserializer resolves an omitted face to.
const ICON_BLOCK_FACE_SLOTS: [&str; 8] = [
    "particle", "all", "side", "front", "top", "up", "north", "east",
];

/// How the icon resolver answered the pack's item ids.
///
/// A boot that resolves every id reports `unresolved == 0`; the counts are the
/// observable form of the fallback AGENTS.md requires, so a lane never has to
/// guess whether an item fell back to the swatch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemIconResolutionReport {
    /// `models/**` documents the pack stack supplied.
    pub models: usize,
    /// Item ids packed into the atlas.
    pub icons: usize,
    /// Icons drawn from the model's `layer0..layer4` sprites.
    pub generated: usize,
    /// Icons drawn as the full-cube isometric render (the vanilla GUI image).
    pub isometric: usize,
    /// Block items whose model is not a cube; the icon is their face sprite.
    pub flat_blocks: usize,
    /// Icons that fell back to a same-named sprite with no model behind them.
    pub sprite_fallbacks: usize,
    /// Ids with no model and no sprite: the GUI swatch.
    pub unresolved: usize,
    /// Sprite slots a model named but the pack stack did not carry.
    pub missing_sprites: usize,
    /// Items whose chain reaches `builtin/entity` (shield, trident, chest, …):
    /// vanilla draws them with a `BlockEntityWithoutLevelRenderer`, so no
    /// sprite icon exists to build.
    pub builtin_entity: usize,
    /// Layers whose `ItemColors` tint was applied.
    pub tinted_layers: usize,
    /// `ItemColors` rules the registry held. Zero means no tint registration was
    /// available at all (an artifact without `item_color_providers`), which is a
    /// defect to report rather than a vanilla look.
    pub tint_rules: usize,
}

impl ItemIconResolutionReport {
    /// `true` when every candidate id produced an icon with no missing sprite.
    pub fn is_complete(&self) -> bool {
        self.unresolved == 0 && self.missing_sprites == 0
    }
}

/// One `elements` entry of a block model, in the fields the icon needs.
#[derive(Clone, Copy, Debug, PartialEq)]
struct IconElement {
    from: [f32; 3],
    to: [f32; 3],
    /// `tintindex` of the `up` face, if it carries one.
    up_tint: Option<u32>,
    /// `tintindex` of a side face (`north`, else `east`).
    side_tint: Option<u32>,
}

/// The folded `parent` chain of one item model.
#[derive(Clone, Debug, Default)]
struct IconModelChain {
    /// Merged `textures` map: the child wins per slot.
    textures: BTreeMap<String, String>,
    /// First `elements` array in the chain (a child's replaces the parent's
    /// wholesale, exactly as `BlockModel` inherits geometry).
    elements: Option<Vec<IconElement>>,
    /// The chain reaches `minecraft:builtin/entity`.
    block_entity: bool,
}

/// Build the UI item-icon atlas from the *already decoded* pack layers the
/// block atlas pipeline assembled (zero extra JAR reads). Highest-priority
/// layer wins per id, matching resource-pack semantics.
///
/// The tints are the live `ItemColors` registrations: `ItemColors::from_live_facts`
/// takes them from `megu_client::visual_facts`, the one production reader of the
/// graphics facts, so a vanilla grass block, leaf block, spawn egg, potion or
/// dyed armour icon is tinted without this crate carrying an item table. An
/// absent section leaves the registry empty and is counted in
/// [`ItemIconResolutionReport::tint_rules`], never silently untinted.
/// [`build_item_icon_atlas_with_colors`] is the seam for a caller that already
/// holds the registry.
pub fn build_item_icon_atlas(
    layers: &[megu_client_mesh::asset_pipeline::ResourcePackLayer],
) -> megu_ui::draw::ItemIconAtlas {
    build_item_icon_atlas_with_colors(layers, &ItemColors::from_live_facts()).0
}

/// [`build_item_icon_atlas`] with the jar's `ItemColors` registrations applied
/// per layer, plus the resolution report.
///
/// Layers are ordered lowest priority first (the same order
/// [`discover_asset_layers`](crate::live_session::discover_asset_layers)
/// returns), so the reversed walk lets a resource pack's model, sprite or
/// height override the vanilla one exactly as the game does.
pub fn build_item_icon_atlas_with_colors(
    layers: &[megu_client_mesh::asset_pipeline::ResourcePackLayer],
    colors: &ItemColors,
) -> (megu_ui::draw::ItemIconAtlas, ItemIconResolutionReport) {
    let mut model_texts: BTreeMap<&str, &str> = BTreeMap::new();
    let mut sprites: BTreeMap<&str, &(u32, u32, Vec<u8>)> = BTreeMap::new();
    for layer in layers.iter().rev() {
        for (key, text) in &layer.models {
            model_texts.entry(key.as_str()).or_insert(text.as_str());
        }
        for (key, sprite) in &layer.sprites {
            sprites.entry(key.as_str()).or_insert(sprite);
        }
    }
    let mut report = ItemIconResolutionReport {
        models: model_texts.len(),
        tint_rules: colors.len(),
        ..ItemIconResolutionReport::default()
    };
    let mut ids: BTreeSet<String> = BTreeSet::new();
    for model_id in model_texts.keys() {
        if let Some((namespace, path)) = model_id.split_once(':') {
            if let Some(name) = path.strip_prefix("item/") {
                ids.insert(format!("{namespace}:{name}"));
            }
        }
    }
    // A sprite with no model still names an item id: keep the pre-chain
    // behaviour for packs that ship textures only.
    for sprite_id in sprites.keys() {
        let Some((namespace, path)) = sprite_id.split_once(':') else {
            continue;
        };
        for prefix in ["item/", "block/"] {
            if let Some(name) = path.strip_prefix(prefix) {
                ids.insert(format!("{namespace}:{name}"));
            }
        }
    }
    let components = ItemColorComponents::default();
    let mut builder = megu_ui::draw::ItemIconAtlasBuilder::new();
    for id in &ids {
        let (namespace, name) = id
            .split_once(':')
            .filter(|(namespace, name)| !namespace.is_empty() && !name.is_empty())
            .unwrap_or(("minecraft", id.as_str()));
        let chain = resolve_icon_chain(
            &crate::held_item_model::item_model_id(id),
            &model_texts,
        );
        if chain.block_entity {
            report.builtin_entity += 1;
        }
        // `Some` once the id has a model-backed icon; the sprite fallback only
        // runs when the chain produced nothing.
        let iso_cell: Option<Vec<u8>> = match chain.elements.as_deref() {
            Some(elements) if icon_is_full_cube(elements) => {
                isometric_icon(id, &chain, elements, &sprites, colors, &components)
            }
            _ => None,
        };
        let mut layers: Vec<megu_ui::draw::ItemIconLayer<'_>> = Vec::new();
        let mut source = IconSource::None;
        if chain.elements.as_deref().is_some_and(icon_is_full_cube) {
            if let Some(cell) = iso_cell.as_deref() {
                layers.push(megu_ui::draw::ItemIconLayer::new(
                    megu_ui::draw::ITEM_ICON_CELL,
                    megu_ui::draw::ITEM_ICON_CELL,
                    cell,
                ));
                source = IconSource::Isometric;
            } else {
                report.missing_sprites += 1;
            }
        }
        if source == IconSource::None && chain.elements.is_none() {
            for index in 0..MAX_ICON_LAYERS {
                let slot = format!("layer{index}");
                let Some(sprite_id) = icon_slot_sprite(&chain.textures, &slot) else {
                    break;
                };
                let Some((width, height, rgba)) = icon_sprite(&sprites, &sprite_id) else {
                    report.missing_sprites += 1;
                    break;
                };
                let tint = colors.tint_rgb(id, index as u32, &components);
                report.tinted_layers += usize::from(tint.is_some());
                layers.push(
                    megu_ui::draw::ItemIconLayer::new(*width, *height, rgba).tinted(tint),
                );
                source = IconSource::Generated;
            }
        }
        if source == IconSource::None && chain.elements.is_some() {
            // A block model that is not a full cube (stairs, slab, torch,
            // fence): one representative face sprite, which is the flat item
            // icon the jar itself previews for those shapes.
            if let Some(sprite_id) = icon_first_sprite(&chain.textures, &ICON_BLOCK_FACE_SLOTS) {
                match icon_sprite(&sprites, &sprite_id) {
                    Some((width, height, rgba)) => {
                        let tint = colors.tint_rgb(id, 0, &components);
                        report.tinted_layers += usize::from(tint.is_some());
                        layers.push(
                            megu_ui::draw::ItemIconLayer::new(*width, *height, rgba)
                                .tinted(tint),
                        );
                        source = IconSource::FlatBlock;
                    }
                    None => report.missing_sprites += 1,
                }
            }
        }
        if source == IconSource::None {
            for prefix in ["item/", "block/"] {
                let Some((width, height, rgba)) =
                    icon_sprite(&sprites, &format!("{namespace}:{prefix}{name}"))
                else {
                    continue;
                };
                layers.push(megu_ui::draw::ItemIconLayer::new(*width, *height, rgba));
                source = IconSource::SpriteFallback;
                break;
            }
        }
        if source == IconSource::None {
            report.unresolved += 1;
            continue;
        }
        if !builder.add_layered(id, &layers) {
            // A duplicate id or a full atlas: the id has no cell of its own.
            continue;
        }
        report.icons += 1;
        match source {
            IconSource::Generated => report.generated += 1,
            IconSource::Isometric => report.isometric += 1,
            IconSource::FlatBlock => report.flat_blocks += 1,
            IconSource::SpriteFallback => report.sprite_fallbacks += 1,
            IconSource::None => {}
        }
    }
    (builder.finish(), report)
}

/// Where one packed icon came from, so the report can count it after the atlas
/// actually accepted the cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IconSource {
    /// Nothing resolved; the id keeps the GUI swatch.
    None,
    /// The model's `layer0..layer4` sprites.
    Generated,
    /// The full-cube isometric render.
    Isometric,
    /// One face sprite of a non-cube block model.
    FlatBlock,
    /// A same-named sprite with no model behind it.
    SpriteFallback,
}

/// Fold `model_id`'s `parent` chain into the textures and geometry an icon
/// needs.
fn resolve_icon_chain(model_id: &str, models: &BTreeMap<&str, &str>) -> IconModelChain {
    let mut chain = IconModelChain::default();
    let mut visited: Vec<String> = Vec::new();
    let mut current = icon_qualify(model_id);
    for _ in 0..MAX_ICON_PARENT_DEPTH {
        if visited.contains(&current) {
            break;
        }
        visited.push(current.clone());
        let Some(text) = models.get(current.as_str()) else {
            break;
        };
        let Some(value) = parse_json_with_limits(text, ICON_JSON_LIMITS, true).ok() else {
            break;
        };
        if let Some(textures) = value.get("textures").and_then(JsonValue::as_object) {
            for (slot, texture) in textures {
                if let Some(sprite) = texture.as_str() {
                    chain
                        .textures
                        .entry(slot.clone())
                        .or_insert_with(|| sprite.to_owned());
                }
            }
        }
        if chain.elements.is_none() {
            if let Some(elements) = value.get("elements") {
                chain.elements = Some(icon_elements(elements));
            }
        }
        let Some(parent) = value.get("parent").and_then(JsonValue::as_str) else {
            break;
        };
        current = icon_qualify(parent);
        chain.block_entity |= current == "minecraft:builtin/entity";
    }
    chain
}

/// `elements` of one model, in the fields the icon uses.
fn icon_elements(value: &JsonValue) -> Vec<IconElement> {
    let Some(elements) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for element in elements.iter().take(MAX_ICON_ELEMENTS) {
        let (Some(from), Some(to)) = (
            element.get("from").and_then(icon_coordinate),
            element.get("to").and_then(icon_coordinate),
        ) else {
            continue;
        };
        let faces = element.get("faces");
        let tint_index = |face: &str| -> Option<u32> {
            let index = faces?.get(face)?.get("tintindex")?.as_u64()?;
            u32::try_from(index).ok()
        };
        out.push(IconElement {
            from,
            to,
            up_tint: tint_index("up"),
            side_tint: tint_index("north").or_else(|| tint_index("east")),
        });
    }
    out
}

/// `true` when every element spans the whole `0..16` block — the shape
/// `block/cube` describes, and the only one the isometric icon renderer can
/// draw without inventing geometry.
fn icon_is_full_cube(elements: &[IconElement]) -> bool {
    !elements.is_empty()
        && elements
            .iter()
            .all(|element| element.from == [0.0; 3] && element.to == [ICON_MODEL_UNITS; 3])
}

/// The vanilla GUI image of a full-cube block item: the isometric cube
/// (`ItemRenderer` drawing the model under `display.gui`), with the model's
/// own `tintindex` faces coloured by [`ItemColors`] and a `grass_block`-style
/// side overlay composited before lighting.
fn isometric_icon(
    item_id: &str,
    chain: &IconModelChain,
    elements: &[IconElement],
    sprites: &BTreeMap<&str, &(u32, u32, Vec<u8>)>,
    colors: &ItemColors,
    components: &ItemColorComponents,
) -> Option<Vec<u8>> {
    let top = icon_sprite(
        sprites,
        &icon_first_sprite(&chain.textures, &ICON_TOP_SLOTS)?,
    )?;
    let side = icon_first_sprite(&chain.textures, &ICON_LEFT_SLOTS)
        .and_then(|sprite| icon_sprite(sprites, &sprite))
        .unwrap_or(top);
    let north = icon_first_sprite(&chain.textures, &ICON_RIGHT_SLOTS)
        .and_then(|sprite| icon_sprite(sprites, &sprite))
        .unwrap_or(side);
    let up_tint_index = elements.iter().find_map(|element| element.up_tint).unwrap_or(0);
    let side_tint_index = elements
        .iter()
        .find_map(|element| element.side_tint)
        .unwrap_or(0);
    let top_tint = colors.tint_rgb(item_id, up_tint_index, components);
    let side_tint = colors.tint_rgb(item_id, side_tint_index, components);
    let top_sprite = SpriteRgba::new(top.0, top.1, &top.2);
    let right_sprite = SpriteRgba::new(north.0, north.1, &north.2);
    let rgba = match icon_slot_sprite(&chain.textures, "overlay")
        .and_then(|sprite| icon_sprite(sprites, &sprite))
    {
        Some(overlay) => {
            let overlay = SpriteRgba::new(overlay.0, overlay.1, &overlay.2);
            let left = composite_tinted_overlay_rgba(
                &SpriteRgba::new(side.0, side.1, &side.2),
                &overlay,
                side_tint,
            );
            let right = composite_tinted_overlay_rgba(&right_sprite, &overlay, side_tint);
            render_isometric_block_icon_rgba(
                &top_sprite,
                &SpriteRgba::new(side.0, side.1, &left),
                &SpriteRgba::new(north.0, north.1, &right),
                megu_ui::draw::ITEM_ICON_CELL,
                top_tint,
            )
        }
        None => render_isometric_block_icon_rgba(
            &top_sprite,
            &SpriteRgba::new(side.0, side.1, &side.2),
            &right_sprite,
            megu_ui::draw::ITEM_ICON_CELL,
            top_tint,
        ),
    };
    (!rgba.is_empty()).then_some(rgba)
}

/// The decoded sprite `sprite_id` names, if this pack stack carries it.
fn icon_sprite<'a>(
    sprites: &BTreeMap<&str, &'a (u32, u32, Vec<u8>)>,
    sprite_id: &str,
) -> Option<&'a (u32, u32, Vec<u8>)> {
    sprites.get(sprite_id).copied()
}

/// Resolve texture slot `slot` to a namespace-qualified sprite id, following
/// `#slot` references with `TextureSlots.getMaterial`'s cycle guard.
fn icon_slot_sprite(textures: &BTreeMap<String, String>, slot: &str) -> Option<String> {
    let mut current = slot.to_owned();
    for _ in 0..MAX_ICON_TEXTURE_REF_DEPTH {
        let value = textures.get(&current)?;
        match value.strip_prefix('#') {
            Some(reference) => current = reference.to_owned(),
            None => return Some(icon_qualify(value)),
        }
    }
    None
}

/// First slot of `slots` that resolves to a sprite id.
fn icon_first_sprite(textures: &BTreeMap<String, String>, slots: &[&str]) -> Option<String> {
    slots
        .iter()
        .find_map(|slot| icon_slot_sprite(textures, slot))
}

/// Namespace-qualify a sprite or model reference written without a namespace.
fn icon_qualify(resource: &str) -> String {
    if resource.contains(':') {
        resource.to_owned()
    } else {
        format!("minecraft:{resource}")
    }
}

/// Three-element coordinate array (`from`/`to`).
fn icon_coordinate(value: &JsonValue) -> Option<[f32; 3]> {
    let array = value.as_array()?;
    if array.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (slot, value) in out.iter_mut().zip(array) {
        *slot = value.as_f64()? as f32;
        if !slot.is_finite() {
            return None;
        }
    }
    Some(out)
}


#[cfg(test)]
mod icon_tests {
    use super::*;
    use crate::item_visuals_3d::{ItemColorKind, ItemTintGate, ItemTintRule};
    use megu_client_mesh::asset_pipeline::ResourcePackLayer;

    fn sprite(r: u8, g: u8, b: u8, a: u8) -> (u32, u32, Vec<u8>) {
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..16 * 16 {
            rgba.extend_from_slice(&[r, g, b, a]);
        }
        (16, 16, rgba)
    }

    type TestSpriteEntry<'a> = (&'a str, (u32, u32, Vec<u8>));

    fn layer(models: &[(&str, &str)], sprites: &[TestSpriteEntry<'_>]) -> ResourcePackLayer {
        ResourcePackLayer {
            name: "test".to_owned(),
            models: models
                .iter()
                .map(|(id, text)| ((*id).to_owned(), (*text).to_owned()))
                .collect(),
            sprites: sprites
                .iter()
                .map(|(id, sprite)| ((*id).to_owned(), sprite.clone()))
                .collect(),
            ..ResourcePackLayer::default()
        }
    }

    /// First pixel of `id`'s icon cell, read back out of the packed atlas.
    fn icon_pixel(atlas: &megu_ui::draw::ItemIconAtlas, id: &str) -> [u8; 4] {
        let [u0, v0, _, _] = atlas.uv(id).expect("the id is packed");
        let x = (u0 * atlas.width as f32 - 0.5).round() as usize;
        let y = (v0 * atlas.height as f32 - 0.5).round() as usize;
        let index = (y * atlas.width as usize + x) * 4;
        atlas.rgba[index..index + 4].try_into().unwrap()
    }

    /// Distinct opaque colours of one icon cell: the shape of the composite.
    fn icon_colors(atlas: &megu_ui::draw::ItemIconAtlas, id: &str) -> Vec<[u8; 3]> {
        let [u0, v0, u1, v1] = atlas.uv(id).expect("the id is packed");
        let x0 = (u0 * atlas.width as f32 - 0.5).round() as usize;
        let y0 = (v0 * atlas.height as f32 - 0.5).round() as usize;
        let x1 = (u1 * atlas.width as f32 - 0.5).round() as usize + 1;
        let y1 = (v1 * atlas.height as f32 - 0.5).round() as usize + 1;
        let mut colors = Vec::new();
        for y in y0..y1 {
            for x in x0..x1 {
                let index = (y * atlas.width as usize + x) * 4;
                let pixel = &atlas.rgba[index..index + 4];
                if pixel[3] == 0 {
                    continue;
                }
                let rgb = [pixel[0], pixel[1], pixel[2]];
                if !colors.contains(&rgb) {
                    colors.push(rgb);
                }
            }
        }
        colors
    }

    /// P0-4: `zombie_spawn_egg` has no `textures/item/zombie_spawn_egg.png`; its
    /// model is `item/template_spawn_egg`, which is `item/spawn_egg` plus
    /// `item/spawn_egg_overlay`. Resolving the parent chain therefore produces a
    /// layered icon instead of the GUI swatch, and the `ItemColors` background
    /// tint reaches the bottom layer.
    #[test]
    fn a_spawn_egg_resolves_through_template_spawn_egg_with_its_tint() {
        let pack = layer(
            &[
                ("minecraft:item/generated", r##"{"textures":{}}"##),
                (
                    "minecraft:item/template_spawn_egg",
                    r##"{"parent":"item/generated","textures":{"layer0":"item/spawn_egg","layer1":"item/spawn_egg_overlay"}}"##,
                ),
                (
                    "minecraft:item/zombie_spawn_egg",
                    r##"{"parent":"minecraft:item/template_spawn_egg"}"##,
                ),
            ],
            &[
                ("minecraft:item/spawn_egg", sprite(200, 200, 200, 255)),
                // A fully transparent overlay: the cell must show the tinted
                // background layer, not the unlayered sprite and not a swatch.
                ("minecraft:item/spawn_egg_overlay", sprite(0, 0, 0, 0)),
            ],
        );
        let colors = ItemColors::with_rules([ItemTintRule {
            item: "minecraft:zombie_spawn_egg".to_owned(),
            kind: ItemColorKind::SpawnEgg,
            gate: ItemTintGate::Any,
            default_argb: 0xFF00_8000,
            highlight_argb: Some(0xFF00_0000),
        }]);
        let (tinted, report) =
            build_item_icon_atlas_with_colors(std::slice::from_ref(&pack), &colors);
        assert!(
            tinted.uv("minecraft:zombie_spawn_egg").is_some(),
            "the spawn egg must resolve through its model chain, not fall back"
        );
        assert!(report.generated >= 1, "the chain is the generated path");
        assert!(report.tinted_layers >= 1, "layer0 carries the background tint");
        assert_eq!(report.tint_rules, 1, "the report names the registry it used");
        assert!(
            !report.is_complete() || report.sprite_fallbacks == 0,
            "the spawn egg is model-backed, not a sprite lookup: {report:?}"
        );
        // 200 * 0x80 / 255 = 100 on green; red and blue are 0x00.
        assert_eq!(
            icon_pixel(&tinted, "minecraft:zombie_spawn_egg"),
            [0, 100, 0, 255]
        );

        // Without a tint provider the same chain still produces the icon, at the
        // sprite's own colour: the tint is a fact, not a guess.
        let (untinted, report) = build_item_icon_atlas_with_colors(&[pack], &ItemColors::default());
        assert!(report.generated >= 1);
        assert_eq!(
            report.tint_rules, 0,
            "an empty registry is a reported gap, not a vanilla look"
        );
        assert_eq!(
            icon_pixel(&untinted, "minecraft:zombie_spawn_egg"),
            [200, 200, 200, 255]
        );
    }

    /// The production entry point takes the registrations from the loader, so a
    /// vanilla grass block, leaf block, spawn egg, potion or dyed armour icon is
    /// tinted without this crate holding an item table.
    ///
    /// The assertion is against the live registry, not a fixed count: the
    /// artifact is a gitignored local output, so a host without it must report
    /// `tint_rules == 0` instead of failing — and a host with it must resolve the
    /// jar's own rows.
    #[test]
    fn the_production_icon_path_takes_the_live_item_colours() {
        let live = ItemColors::from_live_facts();
        let expected: usize = megu_client::visual_facts::active()
            .filter(|facts| facts.item_color_providers_present())
            .map_or(0, |facts| {
                facts
                    .item_color_providers()
                    .iter()
                    .map(|p| p.items.len())
                    .sum()
            });
        assert_eq!(live.len(), expected, "the registry is the loader's rows");
        assert_eq!(live.is_empty(), expected == 0);
        if expected == 0 {
            return;
        }
        let components = ItemColorComponents::default();
        // The jar's own registration list, not a table: each of these is a
        // `ItemColors.createDefault()` row.
        assert_eq!(
            live.tint_rgb("minecraft:grass_block", 0, &components),
            Some([0x7C, 0xBD, 0x6B]),
            "grass blocks take `GrassColor.getDefaultColor()`"
        );
        assert_eq!(
            live.tint_rgb("minecraft:oak_leaves", 0, &components),
            Some([0x48, 0xB5, 0x18]),
            "leaves take the foliage default"
        );
        assert_eq!(
            live.tint_rgb("minecraft:leather_helmet", 0, &components),
            Some([0xA0, 0x65, 0x40]),
            "leather armour takes the leather default"
        );
        assert_eq!(
            live.tint_rgb("minecraft:potion", 0, &components),
            Some([0x38, 0x5D, 0xC6]),
            "potions take the water fallback"
        );
        assert_eq!(
            live.tint_rgb("minecraft:creeper_spawn_egg", 0, &components),
            Some([0x0D, 0xA7, 0x0B]),
            "a spawn egg takes its own background colour"
        );
        assert_eq!(
            live.tint_rgb("minecraft:creeper_spawn_egg", 1, &components),
            Some([0x00, 0x00, 0x00]),
            "and its own highlight"
        );
    }

    /// P0-4: a full-cube block item resolves to the vanilla GUI image — the
    /// isometric cube over its own `up`/`east`/`north` sprites, each face lit by
    /// its own directional value — instead of a flat single-sprite swatch.
    #[test]
    fn a_full_cube_block_icon_is_the_isometric_cube_of_its_own_faces() {
        let pack = layer(
            &[
                ("minecraft:block/block", r##"{"display":{}}"##),
                (
                    "minecraft:block/test_cube",
                    r##"{"parent":"minecraft:block/block","textures":{"up":"block/test_top","east":"block/test_side","north":"block/test_front"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#up"},"east":{"texture":"#east"},"north":{"texture":"#north"},"down":{"texture":"#up"},"south":{"texture":"#north"},"west":{"texture":"#east"}}}]}"##,
                ),
                (
                    "minecraft:item/test_block",
                    r##"{"parent":"minecraft:block/test_cube"}"##,
                ),
            ],
            &[
                ("minecraft:block/test_top", sprite(100, 200, 100, 255)),
                ("minecraft:block/test_side", sprite(40, 40, 40, 255)),
                ("minecraft:block/test_front", sprite(200, 0, 0, 255)),
            ],
        );
        let (atlas, report) = build_item_icon_atlas_with_colors(&[pack], &ItemColors::default());
        assert_eq!(report.isometric, 1, "a cube model takes the isometric path");
        assert_eq!(report.flat_blocks, 0);
        let colors = icon_colors(&atlas, "minecraft:test_block");
        assert_eq!(
            colors.len(),
            3,
            "the three visible faces keep their own sprites and lighting, got {colors:?}"
        );
        let shade = |rgb: [u8; 3], light: f32| {
            [
                (f32::from(rgb[0]) * light).round() as u8,
                (f32::from(rgb[1]) * light).round() as u8,
                (f32::from(rgb[2]) * light).round() as u8,
            ]
        };
        for expected in [
            shade([100, 200, 100], crate::item_visuals_3d::ISO_TOP_LIGHT),
            shade([40, 40, 40], crate::item_visuals_3d::ISO_LEFT_LIGHT),
            shade([200, 0, 0], crate::item_visuals_3d::ISO_RIGHT_LIGHT),
        ] {
            assert!(
                colors.contains(&expected),
                "missing {expected:?} in {colors:?}"
            );
        }
    }

    /// A model that is not a cube keeps a single face sprite rather than being
    /// forced into one, and an id with neither model nor sprite is the only one
    /// that reaches the swatch.
    #[test]
    fn a_non_cube_block_uses_one_face_and_an_unknown_id_is_counted() {
        let pack = layer(
            &[
                (
                    "minecraft:block/test_slab",
                    r##"{"textures":{"all":"block/test_side","particle":"block/test_side"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"#all"}}}]}"##,
                ),
                (
                    "minecraft:item/test_slab",
                    r##"{"parent":"minecraft:block/test_slab"}"##,
                ),
                (
                    "minecraft:item/mystery",
                    r##"{"parent":"minecraft:builtin/entity"}"##,
                ),
            ],
            &[
                ("minecraft:block/test_side", sprite(30, 60, 90, 255)),
                ("minecraft:item/orphan", sprite(1, 2, 3, 255)),
            ],
        );
        let (atlas, report) = build_item_icon_atlas_with_colors(&[pack], &ItemColors::default());
        assert_eq!(report.flat_blocks, 1, "a slab is one face sprite");
        assert_eq!(report.isometric, 0);
        assert_eq!(
            icon_colors(&atlas, "minecraft:test_slab"),
            vec![[30, 60, 90]]
        );
        assert_eq!(report.builtin_entity, 1);
        assert!(report.unresolved >= 1, "`mystery` has no sprite at all");
        // A texture with no model keeps its pre-chain behaviour.
        assert!(atlas.uv("minecraft:orphan").is_some());
        assert!(report.sprite_fallbacks >= 1);
    }
}

/// Humanized catalog title (`"some_mod:my_item/thing"` → `"Thing"` → title case).
pub fn humanize_id(id: &str) -> String {
    let path = id.rsplit([':', '/']).next().unwrap_or(id);
    let mut out = String::with_capacity(path.len());
    let mut cap = true;
    for ch in path.chars() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            cap = true;
        } else if cap {
            out.extend(ch.to_uppercase());
            cap = false;
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() {
        id.to_owned()
    } else {
        out
    }
}

/// Numeric `minecraft:item` registry id → namespaced id via the built-in
/// protocol-767 table (cached — the table is rebuilt only once per process).
/// Unregistered ids (modded servers) degrade to `unknown:item_<id>` so the
/// recipe browser still has a deterministic focus target.
pub fn item_name_for_id(item_id: u32) -> String {
    static TABLE: OnceLock<ProtocolTable> = OnceLock::new();
    let table = TABLE.get_or_init(ProtocolTable::v767_builtin);
    table
        .registry_name("minecraft:item", item_id)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("unknown:item_{item_id}"))
}

/// Deterministic machine-tutorial scene for `item`: a small platform, the item as a
/// colored center voxel, and — when the index knows a producing recipe —
/// the recipe's inputs arranged in a ring with a narrated assembly step.
pub fn machine_tutorial_scene_for(index: &RecipeIndex, item: &str) -> MachineTutorialScene {
    let name = index.display_name(item);
    let mut scene = MachineTutorialScene::new(&name);
    for x in -2..=2 {
        for z in -2..=2 {
            scene.add_block(x, 0, z, UiColor::rgb(88, 88, 98));
        }
    }
    scene.add_block(0, 1, 0, item_color(item));

    let mut intro = MachineTutorialStep::new(
        &format!("{name} — how it is made"),
        &format!("{name} の作り方"),
        60,
    );
    intro.highlight = Some((0, 1, 0));
    scene.steps.push(intro);

    if let Some(recipe) = index.chosen_recipe_for(item, &BTreeMap::new()) {
        const RING: [(i32, i32); 8] = [
            (-1, -1),
            (0, -1),
            (1, -1),
            (1, 0),
            (1, 1),
            (0, 1),
            (-1, 1),
            (-1, 0),
        ];
        for (ingredient, slot) in recipe.inputs.iter().zip(RING) {
            let resolved = index.resolve_ingredient(ingredient);
            scene.add_block(slot.0, 1, slot.1, item_color(&resolved));
        }
        let cat = recipe.category.title(UiLang::En);
        let cat_ja = recipe.category.title(UiLang::Ja);
        let mut step = MachineTutorialStep::new(
            &format!("{name} ← {cat}"),
            &format!("{name} ← {cat_ja}"),
            90,
        );
        step.highlight = Some((0, 1, 0));
        step.animated_parts.push(AnimatedPart {
            pos: (0, 1, 0),
            anim: MachineTutorialAnimation::Spin {
                axis: MachineTutorialAxis::Y,
                rpm: 6.0,
            },
        });
        scene.steps.push(step);
    }
    scene
}

/// Match `grid_inputs` against `recipe.inputs` one-to-one without reusing a
/// slot (bounded to the 3×3 crafting grid, so recursion depth is at most 9).
fn recipe_matches_inputs(
    index: &RecipeIndex,
    ingredients: &[RecipeIngredient],
    items: &[&str],
    used: &mut [bool],
    slot: usize,
) -> bool {
    if slot == ingredients.len() {
        return true;
    }
    for (idx, item) in items.iter().enumerate() {
        if !used[idx] && index.ingredient_accepts(&ingredients[slot], item) {
            used[idx] = true;
            if recipe_matches_inputs(index, ingredients, items, used, slot + 1) {
                return true;
            }
            used[idx] = false;
        }
    }
    false
}

/// Every crafting recipe in `index` whose ingredient multiset matches the
/// non-empty items currently placed in the crafting grid.
pub fn matching_crafting_recipes<'a>(
    index: &'a RecipeIndex,
    grid_inputs: &[&str],
) -> Vec<&'a Recipe> {
    let items: Vec<&str> = grid_inputs
        .iter()
        .copied()
        .filter(|id| !id.is_empty())
        .collect();
    let Some(&first) = items.first() else {
        return Vec::new();
    };
    if items.len() > 9 {
        return Vec::new();
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut matched = Vec::new();
    for recipe in index.recipes_consuming(first) {
        if !matches!(
            recipe.category,
            RecipeCategory::CraftingShaped | RecipeCategory::CraftingShapeless
        ) {
            continue;
        }
        if recipe.inputs.len() != items.len() || !seen.insert(recipe.id.as_str()) {
            continue;
        }
        let mut used = [false; 9];
        if recipe_matches_inputs(index, &recipe.inputs, &items, &mut used[..items.len()], 0) {
            matched.push(recipe);
        }
    }
    matched
}

/// Synchronize [`HudState::crafting_conflict`] from the active crafting-grid
/// inputs. Pure Vanilla conflict-free grids (0 or 1 matching recipe) reset the
/// overlay to `total_candidates = 0` so no extra HUD geometry is emitted.
pub fn sync_crafting_conflict_overlay(
    index: &RecipeIndex,
    grid_inputs: &[&str],
    hud: &mut HudState,
) -> usize {
    let count = matching_crafting_recipes(index, grid_inputs).len();
    if count >= 2 {
        hud.crafting_conflict.total_candidates = count;
        hud.crafting_conflict.selected_index %= count;
    } else {
        hud.crafting_conflict.total_candidates = 0;
        hud.crafting_conflict.selected_index = 0;
    }
    count
}

/// Advance the active crafting-conflict selection modulo `total_candidates`.
pub fn cycle_crafting_conflict_selection(hud: &mut HudState) -> usize {
    if hud.crafting_conflict.total_candidates >= 2 {
        hud.crafting_conflict.selected_index =
            (hud.crafting_conflict.selected_index + 1) % hud.crafting_conflict.total_candidates;
    } else {
        hud.crafting_conflict.selected_index = 0;
    }
    hud.crafting_conflict.selected_index
}

// ---------------------------------------------------------------------------
// Ingest worker — shared by the jar/datapack paths
// ---------------------------------------------------------------------------

struct IngestWork<'a> {
    index: &'a mut RecipeIndex,
    report: IngestReport,
    /// Catalog ids already present (seeded once) — avoids `index.item`'s
    /// O(n) scan becoming O(n²) over a large ingest.
    known_items: BTreeSet<String>,
    /// `data/<ns>/...` tag id → raw members (`item` or `#other/tag`).
    tag_defs: BTreeMap<String, Vec<String>>,
    namespaces_seen: BTreeSet<String>,
    recipe_ids_seen: BTreeSet<String>,
    /// Loot doc ids already walked — a table duplicated between a parent
    /// JAR and its nested jar (or re-encountered via `loot_table` +
    /// `loot_tables`) must not emit doubled world-drop rows.
    loot_docs_seen: BTreeSet<String>,
}

impl<'a> IngestWork<'a> {
    fn new(index: &'a mut RecipeIndex) -> Self {
        Self {
            known_items: index.items.iter().map(|e| e.id.clone()).collect(),
            index,
            report: IngestReport::default(),
            tag_defs: BTreeMap::new(),
            namespaces_seen: BTreeSet::new(),
            recipe_ids_seen: BTreeSet::new(),
            loot_docs_seen: BTreeSet::new(),
        }
    }

    /// After all sources: resolve nested `#tag` refs and stamp memberships,
    /// then seed the tag-driven vanilla fuel fallback when no data map
    /// declared fuels (vanilla 1.21.1 ships no `furnace_fuels` map — its
    /// burn table lives in code; these tag memberships are the data-driven
    /// part of it, so the fallback emits `#tag` rows, never item lists).
    fn finish(mut self) -> IngestReport {
        self.apply_tags();
        if self.index.fuels.is_empty() {
            // `(tag, burn_ticks)` — the NeoForge vanilla data map's own
            // tag-keyed share (200 ticks = 1 item smelted).
            const FALLBACK_TAGS: &[(&str, u32)] = &[
                ("minecraft:logs", 300),
                ("minecraft:planks", 300),
                ("minecraft:wooden_slabs", 150),
                ("minecraft:coals", 1600),
                ("minecraft:wool", 100),
                ("minecraft:boats", 1200),
            ];
            for (tag, burn) in FALLBACK_TAGS {
                if !self
                    .index
                    .items
                    .iter()
                    .any(|e| e.tags.iter().any(|t| t == tag))
                {
                    continue; // absent tag — no fuel row to claim.
                }
                self.index.fuels.push(FuelEntry {
                    item: format!("#{tag}"),
                    burn_ticks: *burn,
                });
            }
        }
        self.report
    }

    fn ensure_item(&mut self, id: &str) {
        if id.is_empty() || self.known_items.contains(id) {
            return;
        }
        if self.index.items.len() >= MAX_ITEMS {
            return;
        }
        self.known_items.insert(id.to_owned());
        self.index.add_item(ItemEntry::new(id, &humanize_id(id)));
        self.report.items_registered += 1;
    }

    fn register_type_namespace(&mut self, ty: &str) {
        let Some(ns) = ty.split(':').next().filter(|ns| !ns.is_empty()) else {
            return;
        };
        if !self.namespaces_seen.insert(ns.to_owned()) {
            return;
        }
        if self.namespaces_seen.len() > MAX_NAMESPACES {
            return;
        }
        let title = humanize_id(ns);
        self.index.register_mod_namespace(ns, &title, &title);
        self.report.namespaces_registered += 1;
    }

    fn ingest_jar(&mut self, jar: &Path) {
        let source = jar
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| jar.display().to_string());
        let zip = match LazyZipIndex::open_filtered(jar, |name| {
            name.starts_with("data/") && name.ends_with(".json")
        }) {
            Ok(zip) => zip,
            Err(err) => {
                self.report.sources_failed += 1;
                self.report.note(&source, "<index>", &err.to_string());
                return;
            }
        };
        self.report.sources_scanned += 1;
        let mut names: Vec<String> = zip.entries().iter().map(|e| e.name.clone()).collect();
        names.sort_unstable();
        for name in &names {
            self.report.entries_seen += 1;
            let Some(kind) = classify(name) else {
                continue;
            };
            let bytes = match zip.read_entry(name, MAX_JSON_BYTES) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.report.json_failed += 1;
                    self.report.note(&source, name, &err.to_string());
                    continue;
                }
            };
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => {
                    self.report.json_failed += 1;
                    self.report.note(&source, name, "not utf-8");
                    continue;
                }
            };
            self.ingest_document(&source, &text, kind);
        }
    }

    fn ingest_dir(&mut self, root: &Path) {
        let source = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        let data_root = root.join("data");
        let mut files = Vec::new();
        walk_dir(&data_root, &data_root, &mut files);
        if files.is_empty() {
            return;
        }
        self.report.sources_scanned += 1;
        files.sort_unstable();
        for rel in files.iter().take(MAX_DATAPACK_FILES) {
            let entry = format!("data/{rel}");
            self.report.entries_seen += 1;
            let Some(kind) = classify(&entry) else {
                continue;
            };
            let meta = fs::metadata(data_root.join(rel));
            if meta.is_ok_and(|m| m.len() > MAX_JSON_BYTES as u64) {
                self.report.json_failed += 1;
                self.report.note(&source, &entry, "json exceeds byte cap");
                continue;
            }
            match fs::read_to_string(data_root.join(rel)) {
                Ok(text) => self.ingest_document(&source, &text, kind),
                Err(err) => {
                    self.report.json_failed += 1;
                    self.report.note(&source, &entry, &err.to_string());
                }
            }
        }
    }

    /// One `data/**/*.json` document, classified — failure of a single
    /// document is a note, never an abort.
    fn ingest_document(&mut self, source: &str, text: &str, kind: DataKind<'_>) {
        match kind {
            DataKind::Recipe { ns, rel } => {
                // Auto-register the recipe *type*'s namespace (not the
                // file's) so `my_factory` files can declare `create:mixing`
                // AND unknown `other_mod:type` recipes still categorize.
                match parse_recipe_json(text).and_then(|j| {
                    j.as_object()
                        .and_then(|o| o.get("type"))
                        .and_then(Json::as_str)
                        .map(str::to_owned)
                }) {
                    Some(ty) => self.register_type_namespace(&ty),
                    None => {
                        self.report.recipes_failed += 1;
                        self.report
                            .note(source, &format!("{ns}:{rel}"), "missing recipe type");
                        return;
                    }
                }
                let recipe_id = format!("{ns}:{rel}");
                if !self.recipe_ids_seen.insert(recipe_id.clone()) {
                    return; // later mod overwrote nothing — first wins.
                }
                if self.index.recipes.len() >= MAX_RECIPES {
                    return;
                }
                let normalized = normalize_recipe_document(text);
                match self.index.load_recipe_json(&recipe_id, &normalized) {
                    Some(recipe) => {
                        self.report.recipes_loaded += 1;
                        if recipe.book_category.is_some() {
                            self.report.recipes_with_book_category += 1;
                        }
                        self.register_recipe_items(&recipe);
                    }
                    None => {
                        self.report.recipes_failed += 1;
                        self.report.note(source, &recipe_id, "recipe parse failed closed");
                    }
                }
            }
            DataKind::ItemTag { ns, rel } => self.ingest_tag(source, ns, rel, text),
            DataKind::EntityLoot { ns, rel } => {
                let mob = format!("{ns}:{rel}");
                if self.loot_docs_seen.insert(mob.clone()) {
                    self.ingest_loot(source, &mob, None, text);
                }
            }
            DataKind::ChestLoot { ns, rel } => {
                let chest = format!("{ns}:chests/{rel}");
                if self.loot_docs_seen.insert(chest.clone()) {
                    self.ingest_loot(source, "", Some(&chest), text);
                }
            }
            DataKind::FuelDataMap => self.ingest_fuel_map(source, text),
        }
    }

    /// NeoForge `furnace_fuels` item data map:
    /// `{"values":{"<id|#tag>":{"burn_time":N}}}` → [`FuelEntry`] rows.
    /// Entries keyed by `#tag` stay symbolic — the Fuels tab resolves
    /// them through the item-tag index.
    fn ingest_fuel_map(&mut self, source: &str, text: &str) {
        let Some(root) = parse_recipe_json(text) else {
            self.report.json_failed += 1;
            self.report
                .note(source, "furnace_fuels", "data map malformed");
            return;
        };
        let Some(values) = root
            .as_object()
            .and_then(|o| o.get("values"))
            .and_then(Json::as_object)
        else {
            return; // an empty/disabled map is legal — nothing to add.
        };
        for (id, payload) in values.iter().take(MAX_TAG_VALUES) {
            let Some(burn) = payload
                .as_object()
                .and_then(|o| o.get("burn_time"))
                .and_then(Json::as_f64)
            else {
                continue;
            };
            if !(1.0..=1_000_000.0).contains(&burn) {
                continue;
            }
            if !id.is_empty() && self.index.fuels.len() < MAX_LOOT_ROWS {
                self.index.fuels.push(FuelEntry {
                    item: id.clone(),
                    burn_ticks: burn.round() as u32,
                });
                self.report.fuels += 1;
            }
            if let Some(item) = id.strip_prefix('#') {
                let _ = item; // tag fuel stays symbolic; members resolve at view time.
            } else {
                self.ensure_item(id);
            }
        }
    }

    /// Every concrete item a recipe touches becomes a catalog row so the
    /// browser can search/focus it (tag slots resolve lazily at query time).
    fn register_recipe_items(&mut self, recipe: &megu_ui::recipe_browser::Recipe) {
        let mut ids: Vec<&str> = Vec::new();
        for ing in &recipe.inputs {
            if let RecipeIngredient::Item { id, .. } = ing {
                ids.push(id);
            }
        }
        for step in &recipe.sequence_steps {
            for ing in &step.inputs {
                if let RecipeIngredient::Item { id, .. } = ing {
                    ids.push(id);
                }
            }
        }
        for out in &recipe.outputs {
            ids.push(&out.item);
        }
        for (id, ..) in &recipe.chanced_outputs {
            ids.push(id);
        }
        if !recipe.transitional_item.is_empty() {
            ids.push(&recipe.transitional_item);
        }
        for id in ids {
            self.ensure_item(id);
        }
    }

    /// `{"replace":…,"values":[…]}` — merges members into `tag_defs`;
    /// nested `#tag` references resolve in `finish`.
    fn ingest_tag(&mut self, source: &str, ns: &str, rel: &str, text: &str) {
        if self.tag_defs.len() >= MAX_TAGS {
            return;
        }
        let Some(root) = parse_recipe_json(text) else {
            self.report.json_failed += 1;
            self.report
                .note(source, &format!("{ns}:{rel}"), "tag json malformed");
            return;
        };
        let Some(obj) = root.as_object() else {
            self.report.json_failed += 1;
            self.report
                .note(source, &format!("{ns}:{rel}"), "tag root not an object");
            return;
        };
        let tag = format!("{ns}:{rel}");
        if obj
            .get("replace")
            .and_then(Json::as_bool)
            .unwrap_or(false)
        {
            self.tag_defs.insert(tag.clone(), Vec::new());
        }
        let values = self.tag_defs.entry(tag).or_default();
        if let Some(arr) = obj.get("values").and_then(Json::as_array) {
            for value in arr {
                // `"ns:item"`, `"#ns:tag"`, or `{"id":"ns:item","required":…}`.
                let member = match value {
                    Json::Str(s) => Some(s.clone()),
                    Json::Obj(o) => o.get("id").and_then(Json::as_str).map(str::to_owned),
                    _ => None,
                };
                if let Some(member) = member {
                    if !member.is_empty() && values.len() < MAX_TAG_VALUES {
                        values.push(member);
                    }
                }
            }
        }
        self.report.tags_loaded += 1;
    }

    /// Resolve all collected tag definitions and stamp `ItemEntry.tags`.
    fn apply_tags(&mut self) {
        let defs = std::mem::take(&mut self.tag_defs);
        let mut resolved: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut visiting: BTreeSet<String> = BTreeSet::new();
        let tags: Vec<String> = defs.keys().cloned().collect();
        for tag in &tags {
            let mut items = Vec::new();
            expand_tag(tag, &defs, &mut resolved, &mut visiting, 0, &mut items);
        }
        for (tag, items) in resolved {
            for id in items {
                if self.report.tag_members >= MAX_TAG_MEMBERS {
                    return;
                }
                self.ensure_item(&id);
                if let Some(entry) = self.index.items.iter_mut().find(|e| e.id == id) {
                    if !entry.tags.contains(&tag) {
                        entry.tags.push(tag.clone());
                        self.report.tag_members += 1;
                    }
                }
            }
        }
    }

    /// One entity/chest loot table → [`MobDropEntry`] / [`DungeonLootEntry`]
    /// rows. Weighted pool entries share the pool's average rolls, while
    /// composite entries keep vanilla control flow: `group` emits every
    /// child, `sequence` emits children until the first failed condition,
    /// and `alternatives` emits the first successful child. Probabilities
    /// that depend on runtime-only composite branching are represented by
    /// NaN rather than a fabricated weighted percentage.
    fn ingest_loot(&mut self, source: &str, mob: &str, chest: Option<&str>, text: &str) {
        let Some(root) = parse_recipe_json(text) else {
            self.report.json_failed += 1;
            self.report
                .note(source, mob, "loot table json malformed");
            return;
        };
        let Some(obj) = root.as_object() else {
            self.report.json_failed += 1;
            self.report.note(source, mob, "loot root not an object");
            return;
        };
        let Some(pools) = obj.get("pools").and_then(Json::as_array) else {
            return; // tables without pools are legal — nothing to drop.
        };
        for pool in pools.iter().take(256) {
            let Some(pobj) = pool.as_object() else {
                continue;
            };
            let rolls = json_count_range(pobj.get("rolls")).1;
            let pool_conditions = conditions_of(pobj.get("conditions"));
            let Some(entries) = pobj.get("entries").and_then(Json::as_array) else {
                continue;
            };
            let total: f64 = entries.iter().map(entry_weight).sum::<f64>().max(1.0);
            for entry in entries.iter().take(512) {
                let share = entry_weight(entry) / total * rolls;
                let conditions = merge_conditions(
                    &pool_conditions,
                    &conditions_of(entry.as_object().and_then(|o| o.get("conditions"))),
                );
                self.walk_loot_entry(source, mob, chest, entry, share, &conditions, 0);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_loot_entry(
        &mut self,
        source: &str,
        mob: &str,
        chest: Option<&str>,
        entry: &Json,
        share: f64,
        conditions: &LootConditions,
        depth: usize,
    ) {
        if depth > 8 || self.mob_drops_plus_loot() >= MAX_LOOT_ROWS {
            return;
        }
        let Some(obj) = entry.as_object() else {
            return;
        };
        let ty = obj
            .get("type")
            .and_then(Json::as_str)
            .unwrap_or("")
            .rsplit(':')
            .next()
            .unwrap_or("")
            .to_owned();
        match ty.as_str() {
            "item" => {
                let Some(name) = obj.get("name").and_then(Json::as_str) else {
                    return;
                };
                let (min, max) = set_count_range(obj.get("functions"));
                let looting = looting_bonus(obj.get("functions"));
                self.emit_loot_row(
                    source,
                    mob,
                    chest,
                    name,
                    share * conditions.chance,
                    (min, max),
                    looting,
                    &conditions.label,
                    entry_weight(entry) as u32,
                );
            }
            "tag" => {
                let Some(tag) = obj.get("name").and_then(Json::as_str) else {
                    return;
                };
                // `expand: true` — every member as a separate roll;
                // otherwise the tag resolves to one representative item.
                let expand = obj.get("expand").and_then(Json::as_bool).unwrap_or(false);
                let members: Vec<String> = if expand {
                    self.tag_member_ids(tag)
                } else {
                    self.index.first_in_tag(tag).map_or_else(
                        || self.tag_member_ids(tag).into_iter().take(1).collect(),
                        |id| vec![id],
                    )
                };
                for id in members {
                    let (min, max) = set_count_range(obj.get("functions"));
                    let looting = looting_bonus(obj.get("functions"));
                    self.emit_loot_row(
                        source,
                        mob,
                        chest,
                        &id,
                        share * conditions.chance,
                        (min, max),
                        looting,
                        &conditions.label,
                        entry_weight(entry) as u32,
                    );
                }
            }
            "group" => {
                // A group runs every child independently. Child weights do
                // not redistribute the parent's roll share in vanilla.
                let Some(children) = obj.get("children").and_then(Json::as_array) else {
                    return;
                };
                for child in children.iter().take(64) {
                    let child_conditions = merge_conditions(
                        conditions,
                        &conditions_of(child.as_object().and_then(|o| o.get("conditions"))),
                    );
                    self.walk_loot_entry(
                        source,
                        mob,
                        chest,
                        child,
                        share,
                        &child_conditions,
                        depth + 1,
                    );
                }
            }
            "sequence" => {
                // A sequence runs children in order until the first failure.
                // The probability of reaching a child is the product of the
                // success probabilities of its predecessors. Runtime-only
                // conditions have no static truth value; once one appears,
                // every later row gets NaN instead of a made-up percentage.
                let Some(children) = obj.get("children").and_then(Json::as_array) else {
                    return;
                };
                let mut reach = 1.0;
                let mut reach_unknown = false;
                for child in children.iter().take(64) {
                    let own_conditions =
                        conditions_of(child.as_object().and_then(|o| o.get("conditions")));
                    let child_conditions = merge_conditions(conditions, &own_conditions);
                    let own_success = static_condition_success_chance(&own_conditions);
                    let child_share = if reach_unknown || own_success.is_none() {
                        f64::NAN
                    } else {
                        share * reach
                    };
                    if child_share != 0.0 || child_share.is_nan() {
                        self.walk_loot_entry(
                            source,
                            mob,
                            chest,
                            child,
                            child_share,
                            &child_conditions,
                            depth + 1,
                        );
                    }
                    match own_success {
                        Some(success) => reach *= success,
                        None => reach_unknown = true,
                    }
                }
            }
            "alternatives" => {
                // Alternatives pick the first successful child. For random
                // conditions the fallback probability is the product of all
                // predecessor failure probabilities; deterministic
                // unconditional children therefore shadow every later child.
                let Some(children) = obj.get("children").and_then(Json::as_array) else {
                    return;
                };
                let mut failure_product = 1.0;
                let mut predecessors_unknown = false;
                for child in children.iter().take(64) {
                    let own_conditions =
                        conditions_of(child.as_object().and_then(|o| o.get("conditions")));
                    let child_conditions = merge_conditions(conditions, &own_conditions);
                    let own_success = static_condition_success_chance(&own_conditions);
                    let child_share = if predecessors_unknown || own_success.is_none() {
                        f64::NAN
                    } else {
                        share * failure_product
                    };
                    if child_share != 0.0 || child_share.is_nan() {
                        self.walk_loot_entry(
                            source,
                            mob,
                            chest,
                            child,
                            child_share,
                            &child_conditions,
                            depth + 1,
                        );
                    }
                    match own_success {
                        Some(success) => failure_product *= 1.0 - success,
                        None => predecessors_unknown = true,
                    }
                }
            }
            "loot_table" => {
                // Referenced tables are order-dependent and may be dynamic or
                // recursive across datapacks. Never redistribute their weight
                // into sibling item percentages; retain an explicit note so
                // the omission is auditable instead of a silent clean zero.
                if let Some(name) = obj.get("name").and_then(Json::as_str) {
                    self.report.note(
                        source,
                        mob,
                        &format!("loot_table reference {name} has unknown probability"),
                    );
                }
            }
            _ => {} // empty / dynamic / unsupported leaf — no item to emit.
        }
    }

    fn mob_drops_plus_loot(&self) -> usize {
        self.report.mob_drops + self.report.dungeon_loot
    }

    /// Concrete members of `tag`: catalog memberships when tags have
    /// already been applied, else the raw collected defs (loot documents
    /// are walked before `apply_tags` stamps `ItemEntry.tags`).
    fn tag_member_ids(&self, tag: &str) -> Vec<String> {
        let mut members: Vec<String> = self
            .index
            .items
            .iter()
            .filter(|e| e.tags.iter().any(|t| t == tag))
            .map(|e| e.id.clone())
            .collect();
        if members.is_empty() {
            let mut resolved = BTreeMap::new();
            let mut visiting = BTreeSet::new();
            expand_tag(
                tag,
                &self.tag_defs,
                &mut resolved,
                &mut visiting,
                0,
                &mut members,
            );
            members.sort();
            members.dedup();
        }
        members
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_loot_row(
        &mut self,
        _source: &str,
        mob: &str,
        chest: Option<&str>,
        item: &str,
        chance: f64,
        count: (u32, u32),
        looting: u32,
        condition: &str,
        weight: u32,
    ) {
        self.ensure_item(item);
        let chance = if chance.is_finite() {
            chance.clamp(0.0, 1.0)
        } else {
            f64::from(UNKNOWN_LOOT_PROBABILITY)
        };
        if let Some(chest) = chest {
            self.index.dungeon_loot.push(DungeonLootEntry {
                chest: chest.to_owned(),
                item_id: item.to_owned(),
                min_count: count.0,
                max_count: count.1,
                weight,
                chance: chance as f32,
            });
            self.report.dungeon_loot += 1;
        } else {
            self.index.mob_drops.push(MobDropEntry {
                mob_id: mob.to_owned(),
                item_id: item.to_owned(),
                min_count: count.0,
                max_count: count.1,
                chance: chance as f32,
                looting_bonus: looting,
                condition: condition.to_owned(),
            });
            self.report.mob_drops += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Tag expansion
// ---------------------------------------------------------------------------

/// Flatten `tag`'s member list into concrete item ids (`#ns:tag` refs
/// recurse with a depth cap + in-progress cycle guard), memoizing into
/// `resolved`.
fn expand_tag(
    tag: &str,
    defs: &BTreeMap<String, Vec<String>>,
    resolved: &mut BTreeMap<String, Vec<String>>,
    visiting: &mut BTreeSet<String>,
    depth: usize,
    out: &mut Vec<String>,
) {
    if let Some(items) = resolved.get(tag) {
        out.extend(items.iter().cloned());
        return;
    }
    if depth > MAX_TAG_DEPTH || !visiting.insert(tag.to_owned()) {
        return; // cycle — fail closed, leave members empty.
    }
    let mut items = Vec::new();
    if let Some(members) = defs.get(tag) {
        for member in members {
            if let Some(nested) = member.strip_prefix('#') {
                expand_tag(nested, defs, resolved, visiting, depth + 1, &mut items);
            } else {
                items.push(member.clone());
            }
        }
    }
    items.sort();
    items.dedup();
    visiting.remove(tag);
    resolved.insert(tag.to_owned(), items.clone());
    out.extend(items);
}

// ---------------------------------------------------------------------------
// Loot-table value extraction helpers
// ---------------------------------------------------------------------------

/// `(min, avg)` for a `rolls`-style field: plain number or
/// `{min,max}`/`{type:"minecraft:uniform",min,max}`/`{type:"minecraft:binomial",n,p}`.
fn json_count_range(value: Option<&Json>) -> (u32, f64) {
    match value {
        Some(Json::Num(n)) => {
            let n = n.clamp(0.0, 255.0);
            (n as u32, n)
        }
        Some(Json::Obj(o)) => {
            if let Some(inner) = o.get("count") {
                return json_count_range(Some(inner));
            }
            let min = o.get("min").and_then(Json::as_f64).unwrap_or(0.0);
            let max = o.get("max").and_then(Json::as_f64).unwrap_or(min);
            if let Some(n) = o.get("n").and_then(Json::as_f64) {
                return (0, n.clamp(0.0, 255.0) / 2.0);
            }
            ((min as u32), (min + max) / 2.0)
        }
        _ => (1, 1.0),
    }
}

/// `set_count` range for one entry's `functions` array.
fn set_count_range(functions: Option<&Json>) -> (u32, u32) {
    let Some(arr) = functions.and_then(Json::as_array) else {
        return (1, 1);
    };
    for f in arr {
        let Some(obj) = f.as_object() else {
            continue;
        };
        let name = obj
            .get("function")
            .and_then(Json::as_str)
            .unwrap_or("")
            .rsplit(':')
            .next()
            .unwrap_or("");
        if name == "set_count" {
            return match obj.get("count") {
                Some(Json::Num(n)) => {
                    let n = n.clamp(0.0, 255.0) as u32;
                    (n, n)
                }
                Some(Json::Obj(o)) => {
                    let min = o.get("min").and_then(Json::as_f64).unwrap_or(0.0) as u32;
                    let max = o
                        .get("max")
                        .and_then(Json::as_f64)
                        .unwrap_or(f64::from(min)) as u32;
                    (min, max.max(min))
                }
                _ => (1, 1),
            };
        }
    }
    (1, 1)
}

/// `looting_enchant` count's upper bound → extra items per Looting level.
fn looting_bonus(functions: Option<&Json>) -> u32 {
    let Some(arr) = functions.and_then(Json::as_array) else {
        return 0;
    };
    for f in arr {
        let Some(obj) = f.as_object() else {
            continue;
        };
        let name = obj
            .get("function")
            .and_then(Json::as_str)
            .unwrap_or("")
            .rsplit(':')
            .next()
            .unwrap_or("");
        if name == "looting_enchant" || name == "looting" {
            return match obj.get("count") {
                Some(Json::Num(n)) => n.clamp(0.0, 255.0) as u32,
                Some(Json::Obj(o)) => o.get("max").and_then(Json::as_f64).unwrap_or(0.0) as u32,
                _ => 1,
            };
        }
    }
    0
}

struct LootConditions {
    /// Multiplicative chance product from `random_chance*` conditions.
    chance: f64,
    /// Compact label of gameplay conditions (`"killed_by_player"`).
    label: String,
}

/// Statically knowable success probability for one entry's own conditions.
/// Random-chance conditions multiply into a probability, but gameplay
/// predicates (`killed_by_player`, entity properties, weather, ...) are
/// runtime booleans, not probabilities; those return `None` so composite
/// entries can mark downstream percentages unknown instead of inventing them.
fn static_condition_success_chance(conditions: &LootConditions) -> Option<f64> {
    if conditions.label.is_empty() {
        Some(conditions.chance.clamp(0.0, 1.0))
    } else {
        None
    }
}

fn conditions_of(conditions: Option<&Json>) -> LootConditions {
    let mut out = LootConditions {
        chance: 1.0,
        label: String::new(),
    };
    let Some(arr) = conditions.and_then(Json::as_array) else {
        return out;
    };
    for cond in arr.iter().take(8) {
        let Some(obj) = cond.as_object() else {
            continue;
        };
        let name = obj
            .get("condition")
            .and_then(Json::as_str)
            .unwrap_or("")
            .rsplit(':')
            .next()
            .unwrap_or("")
            .to_owned();
        match name.as_str() {
            "random_chance" | "random_chance_with_looting" | "random_chance_with_enchanted_bonus" => {
                let p = obj
                    .get("chance")
                    .and_then(Json::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                out.chance *= p;
            }
            "" => {}
            other => {
                if !out.label.is_empty() {
                    out.label.push('+');
                }
                if out.label.len() < 48 {
                    out.label.push_str(other);
                }
            }
        }
    }
    out
}

fn merge_conditions(a: &LootConditions, b: &LootConditions) -> LootConditions {
    let mut label = a.label.clone();
    if !b.label.is_empty() {
        if !label.is_empty() {
            label.push('+');
        }
        if label.len() < 48 {
            label.push_str(&b.label);
        }
    }
    LootConditions {
        chance: a.chance * b.chance,
        label,
    }
}

/// `weight` field of a loot entry (default 1).
fn entry_weight(entry: &Json) -> f64 {
    entry
        .as_object()
        .and_then(|o| o.get("weight"))
        .and_then(Json::as_f64)
        .unwrap_or(1.0)
        .max(0.0)
}

/// Recursive bounded walk of a datapack directory collecting `data/`-relative
/// json file paths (`"ns/path/file.json"` fragments).
fn walk_dir(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_DATAPACK_FILES {
        return;
    }
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        if out.len() >= MAX_DATAPACK_FILES {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_dir(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "json") {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// NeoForge ingredient/result normalization
// ---------------------------------------------------------------------------
//
// `RecipeIndex::load_recipe_json` speaks the vanilla grammar; NeoForge packs
// wrap real ingredients in `{"type":"neoforge:compound","children":[...]}` (or
// `"ingredients":[...]`) and nest result stacks as `{"item":{"id","count"}}`.
// Rather than teaching client-ui new syntax, the ingest layer rewrites those
// two forms to the plain vanilla shape before parsing — recipe browser's deterministic
// "first alternative" pick, matching the array-of-alternatives rule.

fn normalize_recipe_document(text: &str) -> String {
    let Some(mut root) = parse_recipe_json(text) else {
        return text.to_owned();
    };
    let Some(obj) = root.as_object_mut() else {
        return text.to_owned();
    };
    let mut changed = false;
    for key in ["ingredient", "ingredients", "template", "base", "addition"] {
        if let Some(v) = obj.get_mut(key) {
            changed |= normalize_slot(v, true);
        }
    }
    if let Some(Json::Obj(keymap)) = obj.get_mut("key") {
        for v in keymap.values_mut() {
            changed |= normalize_slot(v, true);
        }
    }
    // Immersive-Engineering-style schemas use `input` for the ingredient.
    if !obj.contains_key("ingredient") && !obj.contains_key("ingredients") {
        if let Some(mut input) = obj.get("input").cloned() {
            normalize_slot(&mut input, true);
            obj.insert("ingredient".to_owned(), input);
            changed = true;
        }
    }
    for key in ["result", "results", "transitionalItem"] {
        if let Some(v) = obj.get_mut(key) {
            changed |= normalize_slot(v, false);
        }
    }
    // IE `secondaries` — extra chanced outputs folded into `results`.
    if let Some(Json::Arr(secs)) = obj.get("secondaries") {
        let mut extra: Vec<Json> = Vec::new();
        for sec in secs.iter().take(8) {
            let Some(output) = sec.as_object().and_then(|o| o.get("output")) else {
                continue;
            };
            let mut entry = normalize_result(output);
            if let Json::Obj(em) = &mut entry {
                if let Some(chance) = sec.as_object().and_then(|o| o.get("chance")) {
                    em.insert("chance".to_owned(), chance.clone());
                }
            }
            extra.push(entry);
        }
        if !extra.is_empty() {
            match obj.get_mut("results") {
                Some(Json::Arr(results)) => results.extend(extra),
                _ => {
                    obj.insert("results".to_owned(), Json::Arr(extra));
                }
            }
            changed = true;
        }
    }
    if let Some(Json::Arr(seq)) = obj.get_mut("sequence") {
        for step in seq.iter_mut() {
            if let Some(so) = step.as_object_mut() {
                for key in ["ingredient", "ingredients"] {
                    if let Some(v) = so.get_mut(key) {
                        changed |= normalize_slot(v, true);
                    }
                }
            }
        }
    }
    if changed {
        json_to_string(&root)
    } else {
        text.to_owned()
    }
}

/// Normalize one slot value in place — arrays map element-wise. Returns
/// whether anything changed (so unchanged documents keep their original
/// bytes, preserving the raw text in parse-error notes).
fn normalize_slot(v: &mut Json, ingredients: bool) -> bool {
    let nv = match &mut *v {
        Json::Arr(a) => Json::Arr(
            a.iter()
                .map(|x| {
                    if ingredients {
                        normalize_ingredient(x)
                    } else {
                        normalize_result(x)
                    }
                })
                .collect(),
        ),
        other => {
            if ingredients {
                normalize_ingredient(other)
            } else {
                normalize_result(other)
            }
        }
    };
    if nv != *v {
        *v = nv;
        return true;
    }
    false
}

/// `{"item":{"id":"x","count":n}}`-in-item-position hoist shared by
/// ingredient and result slots. Returns `None` when no nested stack exists.
fn hoist_nested_item(m: &BTreeMap<String, Json>) -> Option<Json> {
    for key in ["item", "id"] {
        let Some(Json::Obj(inner)) = m.get(key) else {
            continue;
        };
        let id = inner
            .get("id")
            .or_else(|| inner.get("item"))
            .and_then(Json::as_str)?;
        let mut out = m.clone();
        out.insert(key.to_owned(), Json::Str(id.to_owned()));
        if !out.contains_key("count") {
            if let Some(count) = inner.get("count") {
                out.insert("count".to_owned(), count.clone());
            }
        }
        return Some(Json::Obj(out));
    }
    None
}

/// Unwrap NeoForge compound-typed ingredient wrappers down to the first
/// concrete child (`item`/`id`/`tag`/`fluid` slots pass through untouched).
fn normalize_ingredient(v: &Json) -> Json {
    match v {
        Json::Arr(a) => Json::Arr(a.iter().map(normalize_ingredient).collect()),
        Json::Obj(m) => {
            if let Some(hoisted) = hoist_nested_item(m) {
                return hoisted;
            }
            let concrete = m
                .get("item")
                .or_else(|| m.get("id"))
                .and_then(Json::as_str)
                .is_some()
                || m.contains_key("tag")
                || m.contains_key("fluid")
                || m.contains_key("fluidTag");
            if !concrete {
                // `neoforge:components` fluid slots use the plural key.
                if let Some(f) = m.get("fluids").and_then(Json::as_str) {
                    let mut out = m.clone();
                    out.remove("fluids");
                    out.insert("fluid".to_owned(), Json::Str(f.to_owned()));
                    return Json::Obj(out);
                }
                for key in ["children", "ingredients"] {
                    if let Some(first) = m.get(key).and_then(Json::as_array).and_then(|a| a.first())
                    {
                        return normalize_ingredient(first);
                    }
                }
                // `neoforge:difference` — display the base set.
                if let Some(base) = m.get("base") {
                    return normalize_ingredient(base);
                }
            }
            v.clone()
        }
        other => other.clone(),
    }
}

/// Hoist nested result stacks `{"item":{"id":"x","count":n}}` (and the same
/// under `"id"`) into the flat `{"item":"x","count":n}` vanilla form, map
/// IE `basePredicate` results, and fold `chance > 1` percentages (Create's
/// 0-100+ scale) into the parser's 0-1 fraction.
fn normalize_result(v: &Json) -> Json {
    match v {
        Json::Arr(a) => Json::Arr(a.iter().map(normalize_result).collect()),
        Json::Obj(m) => {
            // IE `{"basePredicate":{"item":"x"},"count":n}` result form.
            if let Some(Json::Obj(bp)) = m.get("basePredicate") {
                if let Some(id) = bp
                    .get("item")
                    .or_else(|| bp.get("id"))
                    .and_then(Json::as_str)
                {
                    let mut out = BTreeMap::new();
                    out.insert("item".to_owned(), Json::Str(id.to_owned()));
                    for key in ["count", "chance"] {
                        if let Some(val) = m.get(key) {
                            out.insert(key.to_owned(), val.clone());
                        }
                    }
                    return Json::Obj(out);
                }
            }
            let mut out = hoist_nested_item(m).unwrap_or_else(|| v.clone());
            if let Json::Obj(om) = &mut out {
                if let Some(&Json::Num(chance)) = om.get("chance") {
                    if chance > 1.0 {
                        om.insert(
                            "chance".to_owned(),
                            Json::Num((chance / 100.0).clamp(0.0, 1.0)),
                        );
                    }
                }
            }
            out
        }
        other => other.clone(),
    }
}

fn json_to_string(v: &Json) -> String {
    let mut out = String::with_capacity(256);
    write_json(v, &mut out);
    out
}

fn write_json(v: &Json, out: &mut String) {
    match v {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Num(n) => {
            if n.fract() == 0.0 && n.abs() < 9.0e15 {
                out.push_str(&(*n as i64).to_string());
            } else {
                out.push_str(&n.to_string());
            }
        }
        Json::Str(s) => {
            out.push('"');
            for ch in s.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", c as u32));
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Json::Arr(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(x, out);
            }
            out.push(']');
        }
        Json::Obj(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(&Json::Str(k.clone()), out);
                out.push(':');
                write_json(x, out);
            }
            out.push('}');
        }
    }
}

// ---------------------------------------------------------------------------
// Fail-closed JSON parsing — canonical `megu_core::json` reader adapted to
// this module's mutable `Json` tree (numbers are f64, depth/node bounded)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Self::Obj(m) => Some(m),
            _ => None,
        }
    }

    fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, Json>> {
        match self {
            Self::Obj(m) => Some(m),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Arr(a) => Some(a),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// Bounds for [`parse_recipe_json`], matching the retired parser: nesting deeper
/// than [`MAX_JSON_DEPTH`] levels rejected, at most [`MAX_JSON_NODES`]
/// value nodes, and no byte ceiling of its own — callers already bound
/// each document at [`MAX_JSON_BYTES`].
const JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: MAX_JSON_DEPTH + 1,
    max_nodes: MAX_JSON_NODES,
    max_bytes: usize::MAX,
};

fn parse_recipe_json(src: &str) -> Option<Json> {
    let value = parse_json_with_limits(src, JSON_LIMITS, false).ok()?;
    Some(json_value_to_json(&value))
}

/// Fold the canonical [`JsonValue`] tree into this module's [`Json`]:
/// document-ordered members collapse into a `BTreeMap` with
/// last-duplicate-key wins, exactly like the retired parser's `insert`.
fn json_value_to_json(value: &JsonValue) -> Json {
    match value {
        JsonValue::Null => Json::Null,
        JsonValue::Bool(b) => Json::Bool(*b),
        JsonValue::Number(n) => Json::Num(*n),
        JsonValue::String(s) => Json::Str(s.clone()),
        JsonValue::Array(items) => Json::Arr(items.iter().map(json_value_to_json).collect()),
        JsonValue::Object(members) => {
            let mut map = BTreeMap::new();
            for (key, member) in members {
                map.insert(key.clone(), json_value_to_json(member));
            }
            Json::Obj(map)
        }
    }
}

#[cfg(test)]
mod crafting_conflict_tests {
    use super::*;
    use megu_ui::recipe_browser::ItemStack;

    #[test]
    fn sync_crafting_conflict_overlay_activates_only_when_multiple_recipes_collide() {
        let mut index = RecipeIndex::new();
        let mut r1 = Recipe::new("mod_a:oak_slab_alt", RecipeCategory::CraftingShapeless);
        r1.inputs
            .push(RecipeIngredient::item("minecraft:oak_planks", 1));
        r1.inputs
            .push(RecipeIngredient::item("minecraft:oak_planks", 1));
        r1.outputs.push(ItemStack {
            item: "mod_a:oak_panel".into(),
            count: 2,
        });
        index.add_recipe(r1);

        let mut r2 = Recipe::new("mod_b:oak_stick_alt", RecipeCategory::CraftingShaped);
        r2.inputs
            .push(RecipeIngredient::item("minecraft:oak_planks", 1));
        r2.inputs
            .push(RecipeIngredient::item("minecraft:oak_planks", 1));
        r2.outputs.push(ItemStack {
            item: "minecraft:stick".into(),
            count: 4,
        });
        index.add_recipe(r2);

        let mut r3 = Recipe::new("minecraft:oak_button", RecipeCategory::CraftingShapeless);
        r3.inputs
            .push(RecipeIngredient::item("minecraft:oak_planks", 1));
        r3.outputs.push(ItemStack {
            item: "minecraft:oak_button".into(),
            count: 1,
        });
        index.add_recipe(r3);

        let mut hud = HudState::default();

        // Single-recipe vanilla grid keeps the conflict overlay inactive (zero cost).
        assert_eq!(
            sync_crafting_conflict_overlay(&index, &["minecraft:oak_planks"], &mut hud),
            1
        );
        assert!(!hud.crafting_conflict.is_active());
        assert_eq!(hud.crafting_conflict.total_candidates, 0);

        // Two colliding recipes activate the switcher and cycle cleanly.
        assert_eq!(
            sync_crafting_conflict_overlay(
                &index,
                &["minecraft:oak_planks", "minecraft:oak_planks"],
                &mut hud,
            ),
            2
        );
        assert!(hud.crafting_conflict.is_active());
        assert_eq!(hud.crafting_conflict.total_candidates, 2);
        assert_eq!(hud.crafting_conflict.selected_index, 0);
        assert_eq!(cycle_crafting_conflict_selection(&mut hud), 1);
        assert_eq!(cycle_crafting_conflict_selection(&mut hud), 0);

        // Clearing the grid resets the overlay back to Pure Vanilla default.
        assert_eq!(sync_crafting_conflict_overlay(&index, &[], &mut hud), 0);
        assert!(!hud.crafting_conflict.is_active());
        assert_eq!(hud.crafting_conflict.selected_index, 0);
    }
}

#[cfg(test)]
mod recipe_book_category_ingest_tests {
    use super::*;
    use megu_ui::recipe_browser::BookCategory;

    /// Ingest one `data/<ns>/recipe/<rel>.json` document through the same
    /// `DataKind::Recipe` path a mod JAR or datapack takes.
    fn ingest(doc: &str, rel: &str) -> (RecipeIndex, IngestReport) {
        let mut index = RecipeIndex::new();
        let mut work = IngestWork::new(&mut index);
        work.ingest_document("test.jar", doc, DataKind::Recipe { ns: "minecraft", rel });
        let report = work.finish();
        (index, report)
    }

    fn shaped(category: &str) -> String {
        format!(
            r#"{{"type": "minecraft:crafting_shaped",
                "category": "{category}",
                "group": "planks",
                "pattern": ["AA"],
                "key": {{"A": {{"item": "minecraft:oak_planks"}}}},
                "result": {{"item": "minecraft:oak_planks", "count": 4}},
                "show_notification": true}}"#
        )
    }

    fn cooking(type_id: &str, category: &str) -> String {
        format!(
            r#"{{"type": "{type_id}",
                "category": "{category}",
                "ingredient": {{"item": "minecraft:beef"}},
                "result": {{"item": "minecraft:cooked_beef", "count": 1}},
                "experience": 0.35,
                "cookingtime": 200}}"#
        )
    }

    #[test]
    fn ingest_preserves_the_crafting_book_category() {
        for name in ["building", "redstone", "equipment", "misc"] {
            let (index, report) = ingest(&shaped(name), &format!("{name}_craft"));
            assert_eq!(report.recipes_loaded, 1, "{name}");
            assert_eq!(report.recipes_with_book_category, 1, "{name}");
            let recipe = &index.recipes[0];
            assert_eq!(
                recipe.book_category,
                BookCategory::from_name(name),
                "{name} lost its book category"
            );
            assert_eq!(recipe.book_tab_id(), Some(name), "{name}");
        }
    }

    #[test]
    fn ingest_preserves_the_cooking_book_category() {
        for (type_id, name) in [
            ("minecraft:smelting", "food"),
            ("minecraft:blasting", "blocks"),
            ("minecraft:smoking", "misc"),
            ("minecraft:campfire_cooking", "food"),
        ] {
            let (index, report) = ingest(&cooking(type_id, name), name);
            assert_eq!(report.recipes_loaded, 1, "{type_id}");
            assert_eq!(report.recipes_with_book_category, 1, "{type_id}");
            assert_eq!(
                index.recipes[0].book_category,
                BookCategory::from_name(name),
                "{type_id} lost its book category"
            );
        }
    }

    #[test]
    fn ingest_counts_only_recipes_that_declare_a_book_category() {
        let (index, report) = ingest(
            r#"{"type": "minecraft:stonecutting",
                "ingredient": {"item": "minecraft:oak_log"},
                "result": {"item": "minecraft:oak_planks", "count": 4}}"#,
            "planks_from_log",
        );
        assert_eq!(report.recipes_loaded, 1);
        assert_eq!(index.recipes[0].book_category, None);
        // A serializer with no book category is not a transport failure.
        assert_eq!(report.recipes_with_book_category, 0);
    }

    #[test]
    fn neoforge_normalization_keeps_the_category_field() {
        // The normalization pass rewrites compound ingredients and nested
        // results; the vanilla `category` field must pass through untouched.
        let doc = r#"{"type": "minecraft:crafting_shapeless",
            "category": "equipment",
            "ingredients": [{"type": "neoforge:compound",
                             "children": [{"item": "minecraft:leather"}]},
                            {"item": "minecraft:string"}],
            "result": {"item": {"id": "minecraft:leather_boots", "count": 1}}}"#;
        let normalized = normalize_recipe_document(doc);
        let root = parse_recipe_json(&normalized).expect("normalized document parses");
        let category = root
            .as_object()
            .and_then(|obj| obj.get("category"))
            .and_then(Json::as_str);
        assert_eq!(category, Some("equipment"));
        let (index, report) = ingest(doc, "leather_boots_from_ingest");
        assert_eq!(report.recipes_loaded, 1);
        assert_eq!(
            index.recipes[0].book_category,
            Some(BookCategory::Equipment),
            "the normalized ingest path dropped the category"
        );
    }
}
