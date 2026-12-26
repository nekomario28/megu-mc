// block_registry.rs — block-state ids, properties, tags and the per-state
// values (hardness, drops, light, behaviour) read from assets/blocks_1211.json
// (per block) and assets/block_states_1211.json (per state). Terrain and feature
// generation read it; it knows nothing about terrain, placement or features.
//
// Both assets are produced from the same pinned 1.21.1 server jar by
// tools/vanilla_data/gen_vanilla_data.sh and share one state-id numbering, so a
// per-state value is read by id and no name/property pairing is involved.

use crate::json::{jarr, jbool, jnum, jparse, js, jstr, J};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Item-id base for dynamically registered items, shared by every loader.
///
/// One number owns the dynamic item space: the loader-agnostic modded item table
/// below is a thin alias of this base and indexes `DYNAMIC_MOD_ITEM_BASE + i`, while
/// [`register_dynamic_mod_item`] starts a loader's first item at
/// `DYNAMIC_MOD_ITEM_BASE + ADAPTER_ITEM_RANGE` so the two ranges cannot collide.
/// `block_registry` never depends upward on `main` / `live_mod_bridge` for it.
pub(crate) const DYNAMIC_MOD_ITEM_BASE: i64 = 1_000_000;

/// Width of the single-adapter item range reserved inside [`DYNAMIC_MOD_ITEM_BASE`]'s
/// block. The adapter tables are small (tens of entries) and this is the same order of
/// magnitude as a whole mod's item list, so a loader's ids start above any adapter's.
const ADAPTER_ITEM_RANGE: i64 = 1 << 16;

/// Item-id base for the modded item table, kept as the name the `mod-suite`
/// adapter lane spells. It is the loader-agnostic base, aliased.
#[cfg(feature = "mod-suite")]
pub(crate) const LIVE_CREATE_ITEM_BASE: i64 = DYNAMIC_MOD_ITEM_BASE;

/// Test override for [`live_create_enabled`]: 0 = follow the environment,
/// 1 = force on, 2 = force off. Compiled into test builds only.
#[cfg(all(test, feature = "mod-suite"))]
pub(crate) static LIVE_CREATE_TEST_GATE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(0);

/// Whether the Create adapter is armed for this process: `MEGU_ENABLE_CREATE`
/// truthy, or `MEGU_MODS_DIR` holding a `*.jar` whose filename mentions
/// "create". Evaluated once — the runtime decision must not drift mid-run.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_create_enabled() -> bool {
    #[cfg(test)]
    match LIVE_CREATE_TEST_GATE.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let flag = std::env::var("MEGU_ENABLE_CREATE")
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        if flag {
            return true;
        }
        let Some(dir) = std::env::var_os("MEGU_MODS_DIR") else {
            return false;
        };
        let Ok(rd) = std::fs::read_dir(dir) else {
            return false;
        };
        rd.filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
            })
            .any(|path| jar_manifest_declares_create(&path))
    })
}

/// The manifest-gated Create probe: a JAR arms the adapter only when its own
/// mod metadata declares the mod id the flagship adapter catalog handles
/// (`create`). The filename is operator-controlled noise — `recreate-maps.jar`
/// is not Create and `create-0.5.1.jar` renamed to `bin.jar` still is — so the
/// archived manifest, not the file name, decides. Fabric/Quilt declare
/// `fabric.mod.json`'s `id`; Forge/NeoForge declare `modId` inside a
/// `[[mods]]` table of the TOML under `META-INF`.
#[cfg(feature = "mod-suite")]
fn jar_manifest_declares_create(path: &Path) -> bool {
    let Ok(index) = megu_core::zip_archive::LazyZipIndex::open_all(path) else {
        return false;
    };
    if let Ok(json) = index.read_entry("fabric.mod.json", 1 << 20) {
        if let Some(parsed) = jparse(&json) {
            if parsed.get("id").is_some_and(|id| id.str() == "create") {
                return true;
            }
        }
    }
    for name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        if let Ok(toml) = index.read_entry(name, 1 << 20) {
            if toml_declares_create_mod_id(&toml) {
                return true;
            }
        }
    }
    false
}

/// Scan a Forge/NeoForge `mods.toml` for a `[[mods]]` table whose `modId` is
/// `create`. Dependency tables also name `modId="create"` (as a requirement,
/// not the mod itself), so only the first `modId` after a `[[mods]]` header
/// counts as the declaration.
#[cfg(feature = "mod-suite")]
fn toml_declares_create_mod_id(toml: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(toml) else {
        return false;
    };
    let mut in_mods = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_mods = line == "[[mods]]";
            continue;
        }
        if in_mods && line.starts_with("modId") {
            let Some((_, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
            return value == "create";
        }
    }
    false
}

/// The modded item table: `(item id, Option<placed block id>)`, sorted by item
/// id, so item ids are `LIVE_CREATE_ITEM_BASE + index` and deterministic across
/// runs and across consumers.
///
/// The content is the JAR-extracted item registry
/// ([`create_adapter::blockstates::create_jar_first_item_table`]): every block of
/// the published JAR-first block table plus every
/// `assets/<ns>/models/item/**` / `assets/<ns>/items/**` declaration the admitted
/// JARs ship. The built-in Create catalog is only the declared, counted
/// `ItemProvenance::NameFallback` arm that answers when no JAR declares an item;
/// [`live_create_item_registry`] logs that table once so a catalog-derived item
/// id can never be read as JAR knowledge.
///
/// `None` marks an item that places no block (`create:wrench`, a processed
/// material); `Some(block)` is the block its `BlockItem` places.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_create_item_table() -> &'static [(String, Option<String>)] {
    live_create_item_registry().entries()
}

/// The one authoritative modded block table plus the provenance that produced
/// it. Owned by `block_registry` so dense registry loading and item-table
/// projection never reach upward into `main` / `live_mod_bridge`.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
pub(crate) struct LiveModBlockRegistryAuthority {
    registry: std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>,
    provenance: create_adapter::blockstates::RegistryProvenance,
}

/// Published by `LiveModSuite::scan_mods_dir` (via
/// [`live_mod_publish_block_registry`]) and read by
/// [`live_mod_block_registry`]. Separate from the suite lock on purpose:
/// `BReg::load` reads the table while the vanilla table is built, and the two
/// mutexes are only ever taken suite→authority, never the other way round.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_block_registry_slot(
) -> &'static std::sync::Mutex<Option<LiveModBlockRegistryAuthority>> {
    static AUTHORITY: std::sync::OnceLock<
        std::sync::Mutex<Option<LiveModBlockRegistryAuthority>>,
    > = std::sync::OnceLock::new();
    AUTHORITY.get_or_init(|| std::sync::Mutex::new(None))
}

/// Publish (`Some`) or clear (`None`) the authoritative modded block table.
/// `scan_mods_dir` is the only production caller, so the table and the MRS1
/// plan it feeds always describe the same JAR set.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_publish_block_registry(
    built: Option<create_adapter::blockstates::JarFirstRegistry>,
) {
    let published = built.map(|built| {
        let provenance = built.provenance();
        eprintln!("[live-mods] block registry: {}", provenance.summary());
        LiveModBlockRegistryAuthority {
            registry: std::sync::Arc::new(built.into_registry()),
            provenance,
        }
    });
    let mut slot = live_mod_block_registry_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *slot = published;
}

/// The published authoritative modded block table, when a `MEGU_MODS_DIR`
/// scan produced one. Every consumer of modded state ids — the dense server
/// table, the MRS1 plan, `/setblock`, and the Create runtime — projects this
/// one table.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_block_registry(
) -> Option<std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>> {
    live_mod_block_registry_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|authority| std::sync::Arc::clone(&authority.registry))
}

/// Provenance of the published table — `None` when no scan published one, i.e.
/// the catalog `Provenance::NameFallback` arm is what answers.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_block_registry_provenance(
) -> Option<create_adapter::blockstates::RegistryProvenance> {
    live_mod_block_registry_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|authority| authority.provenance)
}

/// Log the catalog-only (`Provenance::NameFallback`) table once per process.
/// Called by `BReg::extend_mod_blocks` when no JAR blockstate table exists, so
/// a catalog-derived id space is always visible in the boot log instead of
/// looking like JAR knowledge.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_log_catalog_name_fallback() {
    static LOGGED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    LOGGED.get_or_init(|| {
        let base = create_adapter::blockstates::DEFAULT_BASE_STATE_ID;
        let fallback = create_adapter::blockstates::create_jar_first_registry(
            base,
            &create_adapter::blockstates::core_create_block_defs(),
            &std::collections::BTreeMap::new(),
        );
        match fallback {
            Ok(built) => eprintln!(
                "[live-mods] block registry: no JAR blockstates — catalog NameFallback: {}",
                built.summary()
            ),
            Err(error) => eprintln!(
                "[live-mods] block registry: catalog NameFallback table rejected: {error:?}"
            ),
        }
    });
}

/// The [`create_adapter::blockstates::JarFirstItemRegistry`] behind
/// [`live_create_item_table`].
///
/// Production builds this once from the boot scan. The
/// [`crate::registry_cell::RegistryCell`] leaks each immutable generation so
/// tests can replace the mod-registry authority without mutating an item
/// table another borrower still holds. It deliberately does **not** consult
/// [`breg`]: [`live_create_block_item_id`] runs *inside* `BReg::load`, so
/// reaching for the dense table here would re-enter it.
#[cfg(feature = "mod-suite")]
static LIVE_CREATE_ITEM_REGISTRY: crate::registry_cell::RegistryCell<
    create_adapter::blockstates::JarFirstItemRegistry,
> = crate::registry_cell::RegistryCell::new();

#[cfg(feature = "mod-suite")]
fn live_create_item_registry() -> &'static create_adapter::blockstates::JarFirstItemRegistry {
    LIVE_CREATE_ITEM_REGISTRY.get_or_init(|| {
        let block_registry = live_mod_block_registry();
        let table = live_create_item_registry_from(
            block_registry.as_deref(),
            &live_mod_jar_declared_items(),
        );
        eprintln!("[live-mods] item registry: {}", table.summary());
        Box::new(table)
    })
}

#[cfg(all(test, feature = "mod-suite"))]
pub(crate) mod mod_registry_test_support {
    use super::LIVE_CREATE_ITEM_REGISTRY;

    /// Reset the modded item table generation after replacing the published
    /// block-registry authority. Old tables remain leaked and immutable.
    pub(crate) fn reset_item_registry() {
        LIVE_CREATE_ITEM_REGISTRY.reset();
    }
}

/// [`create_adapter::blockstates::create_jar_first_item_table`] over explicit
/// sources — the pure form of [`live_create_item_registry`], so the JAR-first
/// arm can be pinned without the process-global freeze.
#[cfg(feature = "mod-suite")]
fn live_create_item_registry_from(
    jar_blocks: Option<&create_adapter::blockstates::CreateBlockRegistry>,
    jar_items: &create_adapter::blockstates::JarDeclaredItems,
) -> create_adapter::blockstates::JarFirstItemRegistry {
    create_adapter::blockstates::create_jar_first_item_table(jar_blocks, jar_items)
}

/// Item ids the JARs in `MEGU_MODS_DIR` declare through their
/// `assets/<ns>/models/item/**` and `assets/<ns>/items/**` tables.
///
/// The `MRS1` plan carries the same ids (`UnifiedModRegistryPlan::items`), but
/// they are published behind the live-suite mutex, which the dense registry
/// build and the sync frame both read from outside; the item table therefore
/// reads the same JAR declarations directly
/// ([`create_adapter::blockstates::jar_declared_items`], central directory only,
/// once per process). When that seam grows a lock-free item publication, this
/// scan is what it must replace.
#[cfg(feature = "mod-suite")]
fn live_mod_jar_declared_items() -> create_adapter::blockstates::JarDeclaredItems {
    let Some(dir) = std::env::var_os("MEGU_MODS_DIR") else {
        return create_adapter::blockstates::JarDeclaredItems::default();
    };
    create_adapter::blockstates::jar_declared_items(Path::new(&dir))
}

/// Item id a block drop resolves to for `BReg::block_drop`; `-1` = no drop.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_create_block_item_id(block_id: &str) -> i64 {
    create_item_id_in(live_create_item_table(), block_id, LIVE_CREATE_ITEM_BASE)
}

/// Resolve `block_id` to its item id inside `table` — the exact rule
/// [`live_create_block_item_id`] applies, split out so the JAR-first table can
/// be pinned without the process-global freeze.
#[cfg(feature = "mod-suite")]
fn create_item_id_in(table: &[(String, Option<String>)], block_id: &str, base: i64) -> i64 {
    table
        .iter()
        .position(|(name, _)| name == block_id)
        .map(|index| base + index as i64)
        .unwrap_or(-1)
}

// ---------- version-pack asset paths ----------
//
// One block-registry pack exists per Minecraft version: the bundled 1.21.1
// pack spells the tag on every filename (`blocks_1211.json`), and a future
// pack directory uses version-neutral names (`blocks.json`). The
// `MEGU_VERSION_DIR` environment override points at such a directory;
// when it is unset the bundled `assets/` pack resolves to exactly the paths
// this module always used. This is the single place the `1211` tag appears.

/// The bundled pack's version tag.
const VERSION_ASSET_TAG: &str = "1211";

/// Resolved filesystem paths for one version's block-registry asset set.
/// `resolve()` picks the pack, `from_dir()` maps the filenames inside it.
pub(crate) struct VersionAssetPaths {
    /// `blocks*.json`: per-block metadata — names, state-id ranges, properties,
    /// hardness, harvest tools, drops and stack sizes.
    pub(crate) blocks: PathBuf,
    /// `block_states*.json`: per-state flags, collision shape indices and the
    /// deduplicated shape table.
    pub(crate) block_states: PathBuf,
    /// `block_predicates*.bin`: heightmap predicate bits, the double-plant flag
    /// and the water/source-water pair indexed by state id.
    pub(crate) block_predicates: PathBuf,
    /// `block_state_facts*.bin`: the pinned six-bytes-per-state physical-facts
    /// table (`STATE_FACT_BYTES` columns).
    pub(crate) block_state_facts: PathBuf,
    /// `mineshaft_support*.bin`: support-face bytes; the chain-anchor bit is
    /// the one fact in it the pinned table does not carry.
    pub(crate) mineshaft_support: PathBuf,
    /// `multiface_support*.bin`: `MultifaceBlock.canAttachTo` face masks.
    pub(crate) multiface_support: PathBuf,
    /// `template_solid*.bin`: solid-template eligibility per state.
    pub(crate) template_solid: PathBuf,
    /// `map_colors*.json`: the `MapColor` palette, its brightness modifiers,
    /// `getColorFromPackedId` output and `BlockState.getMapColor` per state id,
    /// generated by `tools/map_colors_from_jar.py`.
    pub(crate) map_colors: PathBuf,
    /// `block_entity_facts*.json`: the `BlockEntityType` registry order, the
    /// per-state (type id, `getUpdateTag` wire bytes) table and the
    /// valid-block membership list, generated by
    /// `tools/block_entity_facts_from_jar.py`.
    pub(crate) block_entity_facts: PathBuf,
}

/// The nine files that make up one pack: (field-neutral-name) pairs are
/// spelled once so `from_dir` and `default_pack` cannot disagree.
const VERSION_ASSET_FILES: &[&str] = &[
    "blocks.json",
    "block_states.json",
    "block_predicates.bin",
    "block_state_facts.bin",
    "mineshaft_support.bin",
    "multiface_support.bin",
    "template_solid.bin",
    "map_colors.json",
    "block_entity_facts.json",
];

impl VersionAssetPaths {
    /// The pack for this run: the directory `MEGU_VERSION_DIR` names when
    /// set, else the bundled 1.21.1 `assets/` pack — byte-identical paths to
    /// what the hardcoded reads used, so the default run cannot observe the
    /// indirection.
    pub(crate) fn resolve() -> VersionAssetPaths {
        match std::env::var_os("MEGU_VERSION_DIR") {
            Some(dir) if !dir.is_empty() => Self::from_dir(Path::new(&dir)),
            _ => Self::default_pack(),
        }
    }

    /// One pack directory: for each asset the version-neutral filename wins;
    /// when it is absent the `*_TAG` spelling of the bundled pack is the
    /// fallback, so an existing `assets/` copy also serves as a version dir.
    /// When neither exists the neutral path is still reported, so the load
    /// error names the file the pack should have provided.
    pub(crate) fn from_dir(dir: &Path) -> VersionAssetPaths {
        let pick = |neutral: &str| -> PathBuf {
            let n = dir.join(neutral);
            if n.is_file() {
                return n;
            }
            let (stem, ext) = neutral
                .split_once('.')
                .expect("version asset names carry one extension");
            let tagged = dir.join(format!("{stem}_{VERSION_ASSET_TAG}.{ext}"));
            if tagged.is_file() {
                tagged
            } else {
                n
            }
        };
        let mut it = VERSION_ASSET_FILES.iter();
        let mut next = || pick(it.next().expect("nine pack files"));
        VersionAssetPaths {
            blocks: next(),
            block_states: next(),
            block_predicates: next(),
            block_state_facts: next(),
            mineshaft_support: next(),
            multiface_support: next(),
            template_solid: next(),
            map_colors: next(),
            block_entity_facts: next(),
        }
    }

    /// Bundled pack: checks CWD, `CARGO_MANIFEST_DIR`, and exe-relative `assets/`.
    fn default_pack() -> VersionAssetPaths {
        let mut roots = vec![PathBuf::from("assets"), Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")];
        if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
            roots.push(d.join("assets"));
            if let Some(p) = d.parent() { roots.extend([p.join("assets"), p.join("share/megu/assets")]); }
        }
        let mut it = VERSION_ASSET_FILES.iter();
        let mut next = || {
            let (stem, ext) = it.next().expect("nine pack files").split_once('.').expect("ext");
            let tagged = format!("{stem}_{VERSION_ASSET_TAG}.{ext}");
            roots.iter().map(|r| r.join(&tagged)).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("assets").join(tagged))
        };
        VersionAssetPaths { blocks: next(), block_states: next(), block_predicates: next(), block_state_facts: next(), mineshaft_support: next(), multiface_support: next(), template_solid: next(), map_colors: next(), block_entity_facts: next() }
    }
}

// ---------- block-state JSON helpers ----------

pub(crate) fn ns_name(s: &str) -> String {
    if s.contains(':') {
        s.to_string()
    } else {
        format!("minecraft:{}", s)
    }
}
// blockstate json (string or {id,properties}) -> (name, props)
pub(crate) fn bs_parts(j: &J) -> Option<(String, Option<&J>)> {
    match j {
        J::Str(s) => Some((ns_name(s), None)),
        // 1.21.1 writes a serialised block state as {"Name": ..., "Properties": ...};
        // 1.21.2+ (and this repository's copy of the data) as {"id": ...,
        // "properties": ...}. Both appear in the bundled data, so read either.
        J::Obj(_) => Some((
            ns_name(&jstr(j, "id").or_else(|| jstr(j, "Name"))?),
            js(j, "properties").or_else(|| js(j, "Properties")),
        )),
        _ => None,
    }
}

// ---------- block registry ----------

struct Prop {
    name: String,
    vals: Vec<String>,
}

/// What a block does when a random tick lands on it. Zero is the common case and the
/// registry stores it for every block, so the dispatch is a compare against zero.
pub(crate) const B_NONE: u8 = 0;
pub(crate) const B_SUGAR_CANE: u8 = 1;
/// Blocks affected by gravity; scheduling and physics belong to the falling loop.
pub(crate) const B_FALLING: u8 = 2;

/// Native Heightmap.Types: WG variants share predicates, not update lifetimes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HeightmapKind {
    WorldSurfaceWg,
    WorldSurface,
    OceanFloorWg,
    OceanFloor,
    MotionBlocking,
    MotionBlockingNoLeaves,
}
impl HeightmapKind {
    /// Parse a vanilla `Heightmap.Types` name in every spelling a pack, a
    /// template or a mod may hand over.
    ///
    /// The canonical form is the enum constant (`WORLD_SURFACE_WG`), which is
    /// what the vanilla datapack codec writes. A resource-location spelling
    /// (`minecraft:world_surface_wg`, any case) is the same type — 1.21.1
    /// parses it through the registry codec's id lookup — so accepting both
    /// here is the one place that normalisation belongs: feature placement,
    /// jigsaw projection and the gravity processor all pass the raw JSON
    /// string through instead of each folding it first. A foreign namespace
    /// stays rejected rather than aliased onto a vanilla type.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        let path = match name.split_once(':') {
            Some((ns, path)) if ns.eq_ignore_ascii_case("minecraft") => path,
            Some(_) => return None,
            None => name,
        };
        Some(match path.to_ascii_lowercase().as_str() {
            "world_surface_wg" => Self::WorldSurfaceWg,
            "world_surface" => Self::WorldSurface,
            "ocean_floor_wg" => Self::OceanFloorWg,
            "ocean_floor" => Self::OceanFloor,
            "motion_blocking" => Self::MotionBlocking,
            "motion_blocking_no_leaves" => Self::MotionBlockingNoLeaves,
            _ => return None,
        })
    }
    pub(crate) fn is_wg(self) -> bool {
        matches!(self, Self::WorldSurfaceWg | Self::OceanFloorWg)
    }
    fn mask(self) -> u8 {
        match self {
            Self::WorldSurfaceWg | Self::WorldSurface => 2,
            Self::OceanFloorWg | Self::OceanFloor => 4,
            Self::MotionBlocking => 8,
            Self::MotionBlockingNoLeaves => 16,
        }
    }
}

#[cfg(test)]
mod heightmap_kind_parse_tests {
    use super::HeightmapKind;

    /// The canonical datapack spelling is the enum constant, and it must keep
    /// parsing exactly as before the tolerance was added.
    #[test]
    fn parses_the_canonical_uppercase_names() {
        for (name, kind) in [
            ("WORLD_SURFACE_WG", HeightmapKind::WorldSurfaceWg),
            ("WORLD_SURFACE", HeightmapKind::WorldSurface),
            ("OCEAN_FLOOR_WG", HeightmapKind::OceanFloorWg),
            ("OCEAN_FLOOR", HeightmapKind::OceanFloor),
            ("MOTION_BLOCKING", HeightmapKind::MotionBlocking),
            (
                "MOTION_BLOCKING_NO_LEAVES",
                HeightmapKind::MotionBlockingNoLeaves,
            ),
        ] {
            assert_eq!(HeightmapKind::parse(name), Some(kind), "{name}");
        }
    }

    /// A namespace-qualified, lowercased spelling is the same type, so a
    /// datapack or template that writes `minecraft:world_surface_wg` resolves
    /// instead of failing the whole feature/processor.
    #[test]
    fn parses_the_namespaced_and_lowercase_spellings() {
        for (name, kind) in [
            ("minecraft:world_surface_wg", HeightmapKind::WorldSurfaceWg),
            ("minecraft:world_surface", HeightmapKind::WorldSurface),
            ("minecraft:ocean_floor_wg", HeightmapKind::OceanFloorWg),
            ("minecraft:ocean_floor", HeightmapKind::OceanFloor),
            ("minecraft:motion_blocking", HeightmapKind::MotionBlocking),
            (
                "minecraft:motion_blocking_no_leaves",
                HeightmapKind::MotionBlockingNoLeaves,
            ),
            // Case is folded in both directions: the mixed spelling a
            // hand-written pack carries still resolves.
            ("Minecraft:World_Surface_Wg", HeightmapKind::WorldSurfaceWg),
            ("ocean_floor", HeightmapKind::OceanFloor),
            (
                "motion_blocking_no_leaves",
                HeightmapKind::MotionBlockingNoLeaves,
            ),
        ] {
            assert_eq!(HeightmapKind::parse(name), Some(kind), "{name}");
        }
    }

    /// Tolerance stops at the vanilla namespace: a foreign namespace is a
    /// different type, not an alias, and an unknown path never resolves.
    #[test]
    fn rejects_foreign_namespaces_and_unknown_names() {
        for name in [
            "mymod:world_surface_wg",
            "minecraft:",
            "WORLD_SURFACE_WG ",
            " world_surface",
            "",
            "SURFACE",
            "motion_blocking_no_leaf",
        ] {
            assert_eq!(HeightmapKind::parse(name), None, "{name:?}");
        }
    }
}

pub(crate) struct BReg {
    bname: Vec<String>,
    idx: HashMap<String, u32>,
    props: Vec<Box<[Prop]>>,
    dfl: Vec<u32>,
    st_lo: Vec<u32>,
    n_states: Vec<u32>,
    st_blk: Vec<u32>,      // state id -> block idx
    st_fl: Vec<u16>,       // per-state flag word from block_states_1211.json
    hardness: Vec<f32>,    // state id -> vanilla destroy time (-1 unbreakable)
    htools: Vec<Vec<i64>>, // block idx -> tool item ids that can harvest it (empty = any)
    tool_kind: Vec<i8>,    // block idx -> tool kind mined at full speed (-1 = none)
    /// Target-version states that could not obtain complete metadata by property value.
    /// The registry gate requires this to be empty, not merely the block names to match.
    pub(crate) unpaired: Vec<String>,
    drops: Vec<i64>, // state id -> item dropped with no enchantment (-1 = nothing)
    /// A few blocks drop twice: the potted plants drop the pot and the plant. Kept beside
    /// `drops` rather than folded into it so the single-drop path stays as it was.
    drops_second: Vec<i64>,
    stack_size: Vec<i64>, // state id -> max stack of the item, from the asset
    behaviour: Vec<u8>,   // block idx -> random-tick behaviour id
    shapes: Vec<([f64; 3], [f64; 3])>,
    col_range: Vec<(u32, u8)>, // state id -> (start in col_idx, len)
    col_idx: Vec<u16>,
    /// Packed per-state predicate byte (`STATE_FACTS` byte 0), copied at load so
    /// `is_air`/`blocks_motion`/`is_solid_render` and the rest are one indexed
    /// byte load — Lithium-style precomputed block-state flags.
    pred: Vec<u8>,
    /// Packed per-state light byte (`STATE_FACTS` byte 1): emission << 4 | opacity.
    light: Vec<u8>,
    /// `BlockStateBase.hasPostProcess` per state (`STATE_FACTS` byte 5).
    postproc: Vec<u8>,
    /// Packed `SupportType` face planes per state: three 6-bit planes (Full,
    /// Center, Rigid) assembled once at load instead of per `is_face_sturdy` call.
    faces: Vec<u32>,
    /// Dense tag id -> canonical (namespaced) tag name, for the memoized
    /// `in_tag` name resolution.
    tag_names: Vec<Box<str>>,
    /// Dense tag id -> packed block-index bitset. `in_tag` is one bit test on
    /// the hot path; the name half is memoized in `tag_cache`.
    tag_bits: Vec<Box<[u64]>>,
    /// Canonical tag name -> dense id. Lookups happen once per distinct name.
    tag_ids: HashMap<String, u32, BuildHasherDefault<TagHasher>>,
    /// Direct-mapped memo of tag name -> dense id, keyed on the string's
    /// pointer bits. Verified against `tag_names`, so a slot collision or a
    /// recycled allocation can only cost a miss, never a wrong answer.
    tag_cache: [AtomicU64; TAG_CACHE_SLOTS],
    /// tag name -> block idx list in the pack's own `values` order, nested tags expanded in
    /// place. `getRandomElement(tag, random)` indexes into that order, so a set would return
    /// a different member for the same draw.
    tag_order: HashMap<String, Vec<u32>>,
    /// The pack's `block_state_facts` bytes, indexed by `state_fact`.
    facts: Box<[u8]>,
    /// The pack's `block_predicates` bytes, read by `native_predicates`.
    predicates: Box<[u8]>,
    /// The pack's `mineshaft_support` bytes: the chain-anchor bit the pinned
    /// table does not carry.
    mineshaft: Box<[u8]>,
    /// The pack's `multiface_support` bytes.
    multiface: Box<[u8]>,
    /// The pack's `template_solid` bytes.
    template_solid: Box<[u8]>,
    /// Dynamic mod blockstate extension (`mod-suite`): the one authoritative
    /// modded block table is appended after the vanilla states so
    /// `state_of("create:x")`, `name_of`, `with_prop`, `canonical_state` and
    /// friends all answer for ids >= `DEFAULT_BASE_STATE_ID` through the same
    /// dense columns. Held behind `Arc` because the MRS1 plan and the live
    /// Create runtime project the very same frozen table.
    #[cfg(feature = "mod-suite")]
    create_reg: Option<std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>>,
}

/// Slots in the `in_tag` name-resolution memo. Tag names at call sites are
/// string literals, so a few dozen distinct names carry essentially every call.
const TAG_CACHE_SLOTS: usize = 256;

/// Multiply-shift mixer for the tag-name map and the memo slot: tag resolution
/// is once-per-name, so this beats SipHash without being a cryptographic hash.
#[derive(Clone, Copy, Debug, Default)]
struct TagHasher(u64);

type TagBuild = BuildHasherDefault<TagHasher>;

impl TagHasher {
    #[inline]
    fn add(hash: u64, word: u64) -> u64 {
        (hash.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95)
    }
}

impl Hasher for TagHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut hash = self.0;
        let (chunks, rem) = bytes.as_chunks::<8>();
        for c in chunks {
            hash = Self::add(hash, u64::from_ne_bytes(*c));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rem.len()].copy_from_slice(rem);
            hash = Self::add(hash, u64::from_ne_bytes(buf));
        }
        self.0 = hash;
    }
}

/// The asset's `flag_bits.replaceable` bit, `BlockState.isReplaceable()`. The other bits of the
/// same word (`air`, `liquid`, `solid`, `fluid`) are recorded but have a single owner in the
/// pinned fact table below, which answers them from the same jar; this bit is the only one the
/// registry reads out of the asset, and `is_air` is asked of the table even here so the two
/// cannot disagree about air.
const FL_REPLACEABLE: u16 = 2;

/// The asset's `flag_bits.solid` bit, `BlockState.isSolid()` (the legacy solid
/// heuristic). Kept distinct from `isSolidRender`: standing signs and banners
/// still ask the legacy predicate in 1.21.1.
const FL_LEGACY_SOLID: u16 = 8;

/// The pinned per-state physical facts: six bytes per state id, generated by
/// `tools/block_state_facts_from_jar.py` from the 1.21.1 server jar.
///
/// This table is the only owner of these predicates. `assets/block_predicates_1211.bin`'s
/// solid-render bit, `assets/collision_shape_full_1211.bin` and the face bits of
/// `assets/mineshaft_support_1211.bin` are the same native calls recorded by other oracles;
/// `generation_contract_tests::pinned_fact_tables_agree_with_the_older_oracle_assets` reads them
/// as a cross-check on the state-id alignment rather than as a second definition.
///
/// Byte 5 is not a physical fact but `BlockStateBase.hasPostProcess(BlockGetter, BlockPos)`, the
/// `WorldGenRegion.setBlock` gate for `markPosForPostprocessing`; it lives here because it is a
/// cached `StatePredicate` on the state, and the oracle derives the three names from
/// `Blocks.<clinit>` instead of a Rust constant.
const FACT_IS_AIR: u8 = 1;
const FACT_LIQUID: u8 = 1 << 1;
const FACT_BLOCKS_MOTION: u8 = 1 << 2;
const FACT_CAN_OCCLUDE: u8 = 1 << 3;
const FACT_SOLID_RENDER: u8 = 1 << 4;
const FACT_COLLISION_EMPTY: u8 = 1 << 5;
const FACT_COLLISION_FULL: u8 = 1 << 6;
const FACT_FLUID_EMPTY: u8 = 1 << 7;
/// Byte 5: `BlockStateBase.hasPostProcess` (`dtb$a.q`). A whole byte per state, not a bit, so a
/// future column cannot silently alias it.
const FACT_POSTPROCESS: u8 = 1;

/// Rows of the pinned `block_state_facts` table: `STATE_FACT_BYTES` per state
/// id, loaded from the version pack alongside the two JSONs it shares the
/// state-id numbering with.
const STATE_FACT_BYTES: usize = 6;

/// The pinned `SupportType`: which part of a face has to be covered for it to count as
/// sturdy. `Full` is vanilla's three-argument `isFaceSturdy`; `Center` is what
/// `canSupportCenter` (torch, plant and sign support) asks for, and it accepts a fence post or
/// a piston where `Full` does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Support {
    Full,
    Center,
    // `RIGID` is the frame-like face-support plane repeaters, comparators,
    // rails and pressure plates ask. It is not `isRedstoneConductor`; that is
    // a separate `BlockState` predicate exposed as `is_redstone_conductor`.
    Rigid,
}

/// The pinned `block_state_facts` bytes for `st`. An id outside the table answers every
/// predicate false and every level zero - "nothing here" - rather than panicking
/// mid-generation.
fn state_fact(facts: &[u8], st: u32) -> [u8; STATE_FACT_BYTES] {
    let at = st as usize * STATE_FACT_BYTES;
    match facts.get(at..at + STATE_FACT_BYTES) {
        Some(bytes) => [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]],
        None => [0; STATE_FACT_BYTES],
    }
}

// The pinned MIT table has dense wire ids and property values in wire order.
// Check these before allocating synthesized columns or decoding a state id.
fn validate_synthesized_blocks(blocks: &[J]) -> Option<()> {
    let mut next = 0;
    let mut names = HashSet::new();
    for block in blocks {
        let name = jstr(block, "name")?;
        if (next == 0 && name != "air") || !names.insert(name) {
            return None;
        }
        let id = |key| jnum(block, key).filter(|n| (0.0..65536.0).contains(n) && n.fract() == 0.0);
        let lo = id("minStateId")? as u32;
        let hi = id("maxStateId")? as u32;
        let default = if block.get("defaultState").is_some() {
            id("defaultState")? as u32
        } else {
            lo
        };
        if lo != next || !(lo..=hi).contains(&default) {
            return None;
        }
        next = hi + 1;
    }
    (next > 0).then_some(())
}

type CollisionBox = ([f64; 3], [f64; 3]);
// Integer sixteenths of a block: exact dyadic box coordinates and cheap face masks.
type GridBox = ([u8; 3], [u8; 3]);
const FULL_BOX: GridBox = ([0; 3], [16; 3]);
const CARDINAL: [&str; 4] = ["north", "east", "south", "west"];

struct SynthBlock<'a> {
    name: &'a str,
    full_bounds: bool,
    transparent: bool,
    emission: u8,
    opacity: u8,
}

impl<'a> SynthBlock<'a> {
    fn new(name: &'a str, block: &J) -> Self {
        let full_bounds = jstr(block, "boundingBox").as_deref() == Some("block");
        let transparent = jnum(block, "transparent") == Some(1.0);
        Self {
            name,
            full_bounds,
            transparent,
            emission: jnum(block, "emitLight").unwrap_or(0.0).clamp(0.0, 15.0) as u8,
            opacity: jnum(block, "filterLight")
                .unwrap_or(if full_bounds && !transparent {
                    15.0
                } else {
                    0.0
                })
                .clamp(0.0, 15.0) as u8,
        }
    }

    fn state(&self, props: &[Prop], index: usize, reg: &mut BReg, st: usize) {
        let property = |key: &str| {
            let mut i = index;
            for prop in props.iter().rev() {
                let radix = prop.vals.len();
                if prop.name == key {
                    return prop.vals[i % radix].as_str();
                }
                i /= radix;
            }
            ""
        };
        let name = self.name;
        let air = matches!(name, "air" | "cave_air" | "void_air");
        let liquid = matches!(name, "water" | "lava" | "bubble_column");
        let water = property("waterlogged") == "true"
            || matches!(
                name,
                "water" | "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass" | "bubble_column"
            );
        let fluid = water || name == "lava";
        let source =
            fluid && (!matches!(name, "water" | "lava") || matches!(property("level"), "0" | ""));
        let boxes = self.collision(&property, air || liquid);
        let full = boxes.as_slice() == [FULL_BOX];
        // Vanilla's owner is `BlockStateBase.blocksMotion()`, which
        // `assets/block_state_facts_1211.bin` bit 0x04 carries per state — so the loaded path
        // answers it exactly and this branch never runs. This synthesizer exists for a checkout
        // with no per-state table at all, and it answers from the pinned behaviour fact, the
        // per-block `blocksMotion` column: a ladder, a lily pad, snow, a carpet, a sea pickle, a
        // flower or an azalea have a collision box and answer `false`, while bamboo, signs, fence
        // gates, walls and the pressure plates answer `true`.
        // Only a block the artifact does not carry (a modded block, or a checkout with no
        // artifact either) falls back to the shape guess, and that guess is `!boxes.is_empty()`:
        // the conservative direction, which stops an entity in a cell the data cannot describe.
        let motion = match block_behaviour_facts().and_then(|facts| facts.blocks_motion_of(name)) {
            Some(fact) => fact,
            None => !boxes.is_empty(),
        };
        let occlude = !self.transparent && (self.full_bounds || full) && !air && !liquid;
        // `isSolidRender` is vanilla's solid full-cube renderer. A block with one state has one
        // answer, so the pinned behaviour fact is that answer (it names `soul_sand` and `mud`,
        // which render solid without a full collision cube). A block whose states disagree — a
        // slab's `type`, snow's `layers` — keeps the shape formula, which is what the fact's own
        // default-state provenance warns about.
        let solid_render =
            match block_behaviour_facts().and_then(|facts| facts.solid_render_of(name)) {
                Some(fact) if props.is_empty() => fact,
                _ => occlude && full,
            };
        // `DoublePlantBlock` (sunflower/lilac/rose_bush/peony/tall_grass/
        // large_fern/tall_seagrass/pitcher_plant): derived directly from the
        // loaded state schema — the exact vanilla blocks whose sole property
        // is `half={upper,lower}`.
        let double_plant = props.len() == 1
            && props[0].name == "half"
            && props[0].vals.iter().any(|v| v == "upper")
            && props[0].vals.iter().any(|v| v == "lower");
        // `BlockStateBase.canBeReplaced()` is the pinned per-block fact. `air` and `liquid` are
        // the registry's own flags, so a checkout without the generated artifact still refuses to
        // overwrite anything but an empty or fluid cell instead of claiming every cell is free.
        let replaceable = air
            || liquid
            || block_behaviour_facts().is_some_and(|facts| facts.can_be_replaced(name));
        let flag = |set, mask| if set { mask } else { 0u8 };
        let mut opacity = self.opacity;
        if solid_render && name.ends_with("_slab") {
            opacity = 15;
        }
        if water {
            opacity = opacity.max(1);
        }
        let faces = if name.ends_with("_leaves") {
            0
        } else {
            grid_support(&boxes)
        };
        let packed_faces = faces.to_le_bytes();
        let fact = [
            flag(air, FACT_IS_AIR)
                | flag(liquid, FACT_LIQUID)
                | flag(motion, FACT_BLOCKS_MOTION)
                | flag(occlude, FACT_CAN_OCCLUDE)
                | flag(solid_render, FACT_SOLID_RENDER)
                | flag(boxes.is_empty(), FACT_COLLISION_EMPTY)
                | flag(full, FACT_COLLISION_FULL)
                | flag(!fluid, FACT_FLUID_EMPTY),
            self.luminance(&property, water) << 4 | opacity,
            packed_faces[0],
            packed_faces[1],
            packed_faces[2],
            flag(
                matches!(name, "brown_mushroom" | "red_mushroom" | "magma_block"),
                FACT_POSTPROCESS,
            ),
        ];
        let at = st * STATE_FACT_BYTES;
        reg.facts[at..at + STATE_FACT_BYTES].copy_from_slice(&fact);
        reg.predicates[st] = flag(solid_render, 1)
            | flag(!air, 2)
            | flag(motion, 4)
            | flag(motion || fluid, 8)
            | flag((motion || fluid) && !name.ends_with("_leaves"), 16)
            | flag(double_plant, 32)
            | flag(water, 64)
            | flag(source, 128);
        let full_faces = faces as u8 & 63;
        reg.mineshaft[st] = full_faces
            | flag(
                full_faces & 1 != 0 || (name == "chain" && property("axis") == "y"),
                64,
            );
        let collision_faces = if full { 63 } else { full_faces };
        // Attachment directions ask for the opposite face of the support block.
        reg.multiface[st] = ((collision_faces & 0x15) << 1) | ((collision_faces & 0x2a) >> 1);
        reg.template_solid[st] = u8::from(full);
        reg.st_fl[st] = u16::from(
            flag(air, 1)
                | flag(replaceable, FL_REPLACEABLE as u8)
                | flag(liquid, 4)
                | flag(motion, FL_LEGACY_SOLID as u8)
                | flag(fluid, 16),
        );
        reg.col_range[st] = (reg.col_idx.len() as u32, boxes.len() as u8);
        for (lo, hi) in boxes {
            let shape = (
                lo.map(|x| f64::from(x) / 16.0),
                hi.map(|x| f64::from(x) / 16.0),
            );
            let id = reg
                .shapes
                .iter()
                .position(|s| *s == shape)
                .unwrap_or_else(|| {
                    reg.shapes.push(shape);
                    reg.shapes.len() - 1
                });
            reg.col_idx.push(id as u16);
        }
    }

    fn luminance<'p>(&self, property: &impl Fn(&str) -> &'p str, water: bool) -> u8 {
        let lit = property("lit");
        match self.name {
            "light" => property("level")
                .parse::<u8>()
                .unwrap_or(self.emission)
                .min(15),
            "furnace" | "blast_furnace" | "smoker" if lit == "true" => 13,
            "redstone_ore" | "deepslate_redstone_ore" if lit == "true" => 9,
            "redstone_lamp" if lit == "true" => 15,
            "redstone_torch" | "redstone_wall_torch" if lit == "true" => 7,
            "cave_vines" | "cave_vines_plant" if property("berries") == "true" => 14,
            "sea_pickle" if water => {
                3 * (1 + property("pickles").parse::<u8>().unwrap_or(1).min(4))
            }
            "sea_pickle" => 0,
            n if lit == "true" && n.ends_with("candle") => {
                3 * property("candles").parse::<u8>().unwrap_or(1).min(4)
            }
            n if lit == "true" && n.ends_with("candle_cake") => 3,
            _ if lit == "false" => 0,
            _ => self.emission,
        }
    }

    /// The MIT `boundingBox` field only distinguishes empty from block. Use
    /// property-driven shapes for common survival blocks before that coarse
    /// fallback; this is not a substitute for the context-sensitive oracle.
    fn collision<'p>(&self, property: &impl Fn(&str) -> &'p str, empty: bool) -> Vec<GridBox> {
        if empty {
            return Vec::new();
        }
        let name = self.name;
        let facing = CARDINAL
            .iter()
            .position(|&d| d == property("facing"))
            .unwrap_or(0);
        let top = property("half") == "top";
        let open = property("open") == "true";
        if name.ends_with("_slab") {
            return vec![match property("type") {
                "double" => FULL_BOX,
                "top" => ([0, 8, 0], [16, 16, 16]),
                _ => ([0, 0, 0], [16, 8, 16]),
            }];
        }
        if name.ends_with("_stairs") {
            return grid_stairs(facing, top, property("shape"));
        }
        if name.ends_with("_door") {
            let turn = if !open {
                0
            } else if property("hinge") == "right" {
                3
            } else {
                1
            };
            return vec![rotate_grid_box(
                ([0, 0, 13], [16, 16, 16]),
                (facing + turn) % 4,
            )];
        }
        if name.ends_with("_trapdoor") {
            return vec![if open {
                rotate_grid_box(([0, 0, 13], [16, 16, 16]), facing)
            } else if top {
                ([0, 13, 0], [16, 16, 16])
            } else {
                ([0, 0, 0], [16, 3, 16])
            }];
        }
        if name.ends_with("_fence_gate") {
            return if open {
                Vec::new()
            } else {
                vec![rotate_grid_box(([0, 0, 6], [16, 24, 10]), facing)]
            };
        }
        if name.ends_with("_fence")
            || name.ends_with("_wall")
            || name.ends_with("_pane")
            || name == "iron_bars"
        {
            return grid_connected(name, property);
        }
        if name.ends_with("_sign")
            || name.ends_with("_banner")
            || name.ends_with("_rail")
            || name == "rail"
            || name.ends_with("_button")
            || name.ends_with("_pressure_plate")
        {
            return Vec::new();
        }
        let height = |y| ([0, 0, 0], [16, y, 16]);
        let centered = |inset, y| ([inset, 0, inset], [16 - inset, y, 16 - inset]);
        let shape = match name {
            "ladder" => rotate_grid_box(([0, 0, 13], [16, 16, 16]), facing),
            "chest" | "trapped_chest" | "ender_chest" => {
                let mut shape = centered(1, 14);
                match property("type") {
                    "left" => shape.1[0] = 16,
                    "right" => shape.0[0] = 0,
                    _ => {}
                }
                rotate_grid_box(shape, facing)
            }
            "farmland" | "dirt_path" => height(15),
            "soul_sand" => height(14),
            "cactus" | "honey_block" => centered(1, 15),
            "lily_pad" => centered(1, 2),
            "repeater" | "comparator" => height(2),
            "snow" => {
                let layers = property("layers").parse::<u8>().unwrap_or(1).clamp(1, 8);
                if layers == 1 {
                    return Vec::new();
                }
                height(2 * (layers - 1))
            }
            "enchanting_table" => height(12),
            "end_portal_frame" => height(13),
            "daylight_detector" => height(6),
            "mud" => height(14),
            "bamboo" => centered(7, 16),
            "chain" => match property("axis") {
                "x" => ([0, 6, 6], [16, 10, 10]),
                "z" => ([6, 6, 0], [10, 10, 16]),
                _ => centered(6, 16),
            },
            "sea_pickle" => centered(
                match property("pickles") {
                    "2" => 3,
                    "3" | "4" => 2,
                    _ => 6,
                },
                6,
            ),
            "flower_pot" => centered(5, 6),
            "decorated_pot" => centered(1, 16),
            "azalea" | "flowering_azalea" => {
                return vec![centered(6, 8), ([0, 8, 0], [16, 16, 16])];
            }
            "hopper" => {
                return vec![
                    height(10),
                    ([0, 10, 0], [16, 16, 2]),
                    ([0, 10, 14], [16, 16, 16]),
                    ([0, 10, 2], [2, 16, 14]),
                    ([14, 10, 2], [16, 16, 14]),
                ];
            }
            n if n.ends_with("cauldron") => {
                return vec![
                    height(5),
                    ([0, 5, 0], [16, 16, 2]),
                    ([0, 5, 14], [16, 16, 16]),
                    ([0, 5, 2], [2, 16, 14]),
                    ([14, 5, 2], [16, 16, 14]),
                ];
            }
            "lantern" | "soul_lantern" => {
                let y = if property("hanging") == "true" { 1 } else { 0 };
                return vec![
                    ([5, y, 5], [11, y + 7, 11]),
                    ([6, y + 7, 6], [10, y + 9, 10]),
                ];
            }
            n if n.ends_with("_bed") => height(9),
            n if n.ends_with("carpet") => height(1),
            n if n.ends_with("campfire") => height(7),
            n if n.starts_with("potted_") => centered(5, 6),
            _ if self.full_bounds => FULL_BOX,
            _ => return Vec::new(),
        };
        vec![shape]
    }
}

fn rotate_grid_box((mut lo, mut hi): GridBox, turns: usize) -> GridBox {
    for _ in 0..turns {
        (lo, hi) = ([16 - hi[2], lo[1], lo[0]], [16 - lo[2], hi[1], hi[0]]);
    }
    (lo, hi)
}

fn grid_stairs(facing: usize, top: bool, shape: &str) -> Vec<GridBox> {
    let (base, rise) = if top { (8, 0) } else { (0, 8) };
    let quarter = |x, z| rotate_grid_box(([x, rise, z], [x + 8, rise + 8, z + 8]), facing);
    let mut boxes = vec![([0, base, 0], [16, base + 8, 16])];
    match shape {
        "outer_left" => boxes.push(quarter(0, 0)),
        "outer_right" => boxes.push(quarter(8, 0)),
        _ => {
            boxes.push(rotate_grid_box(([0, rise, 0], [16, rise + 8, 8]), facing));
            match shape {
                "inner_left" => boxes.push(quarter(0, 8)),
                "inner_right" => boxes.push(quarter(8, 8)),
                _ => {}
            }
        }
    }
    boxes
}

fn grid_connected<'a>(name: &str, property: &impl Fn(&str) -> &'a str) -> Vec<GridBox> {
    let wall = name.ends_with("_wall");
    let fence = name.ends_with("_fence");
    let height = if wall || fence { 24 } else { 16 };
    let (post, arm) = if wall {
        (4, 3)
    } else if fence {
        (2, 2)
    } else {
        (1, 1)
    };
    let mut boxes = Vec::new();
    if !wall || property("up") == "true" {
        boxes.push(([8 - post, 0, 8 - post], [8 + post, height, 8 + post]));
    }
    for (turn, dir) in CARDINAL.into_iter().enumerate() {
        if matches!(property(dir), "true" | "low" | "tall") {
            boxes.push(rotate_grid_box(
                ([8 - arm, 0, 0], [8 + arm, height, 8]),
                turn,
            ));
        }
    }
    boxes
}

/// Union the rectangles touching each face; adjacent stair boxes may together
/// cover a full face. Center is the middle 2×2; rigid asks for the border.
fn grid_support(boxes: &[GridBox]) -> u32 {
    if boxes == [FULL_BOX] {
        return (1 << 18) - 1;
    }
    let mut mask = 0;
    for (face, (axis, high)) in [
        (1, false),
        (1, true),
        (2, false),
        (2, true),
        (0, false),
        (0, true),
    ]
    .into_iter()
    .enumerate()
    {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut rows = [0u32; 16];
        for (lo, hi) in boxes {
            if (high && hi[axis] < 16) || (!high && lo[axis] != 0) {
                continue;
            }
            let cols = ((1 << hi[u].min(16)) - 1) ^ ((1 << lo[u].min(16)) - 1);
            for row in &mut rows[usize::from(lo[v].min(16))..usize::from(hi[v].min(16))] {
                *row |= cols;
            }
        }
        if rows.iter().all(|&row| row == 0xffff) {
            mask |= 1 << face;
        }
        if rows[7..9].iter().all(|row| row & 0x180 == 0x180) {
            mask |= 1 << (face + 6);
        }
        if rows[..2]
            .iter()
            .chain(&rows[14..])
            .all(|&row| row == 0xffff)
            && rows[2..14].iter().all(|row| row & 0xc003 == 0xc003)
        {
            mask |= 1 << (face + 12);
        }
    }
    mask
}

#[derive(Default)]
struct BlockFactTables {
    shapes: Vec<CollisionBox>,
    facts: Box<[u8]>,
    predicates: Box<[u8]>,
    mineshaft: Box<[u8]>,
    multiface: Box<[u8]>,
    template_solid: Box<[u8]>,
}

fn load_oracle_tables(paths: &VersionAssetPaths, states: &J) -> Option<BlockFactTables> {
    let mut tables = BlockFactTables {
        facts: std::fs::read(&paths.block_state_facts).ok()?.into(),
        predicates: std::fs::read(&paths.block_predicates).ok()?.into(),
        mineshaft: std::fs::read(&paths.mineshaft_support).ok()?.into(),
        multiface: std::fs::read(&paths.multiface_support).ok()?.into(),
        template_solid: std::fs::read(&paths.template_solid).ok()?.into(),
        shapes: Vec::new(),
    };
    for sh in states.get("shapes").and_then(J::as_arr)? {
        let min_a = sh.get("min").and_then(J::as_arr)?;
        let max_a = sh.get("max").and_then(J::as_arr)?;
        if min_a.len() != 3 || max_a.len() != 3 {
            return None;
        }
        tables.shapes.push((
            [min_a[0].num(), min_a[1].num(), min_a[2].num()],
            [max_a[0].num(), max_a[1].num(), max_a[2].num()],
        ));
    }
    Some(tables)
}

impl BReg {
    fn load() -> Option<BReg> {
        Self::load_paths(&VersionAssetPaths::resolve())
    }

    fn load_paths(paths: &VersionAssetPaths) -> Option<BReg> {
        let md = jparse(&std::fs::read(&paths.blocks).ok()?)?;
        let md = md.as_arr()?;
        // An incomplete pack uses one synthesized source for all physical
        // facts, never a mix of oracle and derived columns. A present but
        // unreadable complete pack still fails as before.
        let mut synthesize = false;
        for path in [
            &paths.block_states,
            &paths.block_state_facts,
            &paths.block_predicates,
            &paths.mineshaft_support,
            &paths.multiface_support,
            &paths.template_solid,
        ] {
            synthesize |= !path.try_exists().ok()?;
        }
        let states = if synthesize {
            validate_synthesized_blocks(md)?;
            None
        } else {
            Some(jparse(&std::fs::read(&paths.block_states).ok()?)?)
        };
        let oracle_states = match &states {
            Some(states) => Some((
                states.get("flags").and_then(J::as_arr)?,
                states.get("collision_shapes").and_then(J::as_arr)?,
            )),
            None => None,
        };
        let state_count = md
            .iter()
            .filter_map(|b| jnum(b, "maxStateId"))
            .fold(0.0, f64::max) as usize
            + 1;
        let BlockFactTables {
            shapes,
            facts,
            predicates,
            mineshaft,
            multiface,
            template_solid,
        } = if let Some(states) = &states {
            load_oracle_tables(paths, states)?
        } else {
            BlockFactTables {
                facts: vec![0; state_count * STATE_FACT_BYTES].into_boxed_slice(),
                predicates: vec![0; state_count].into_boxed_slice(),
                mineshaft: vec![0; state_count].into_boxed_slice(),
                multiface: vec![0; state_count].into_boxed_slice(),
                template_solid: vec![0; state_count].into_boxed_slice(),
                ..BlockFactTables::default()
            }
        };
        let mut reg = BReg {
            bname: vec![],
            idx: HashMap::new(),
            props: vec![],
            dfl: vec![],
            st_lo: vec![],
            n_states: vec![],
            st_blk: vec![0; state_count],
            st_fl: vec![0; state_count],
            hardness: vec![0.6; state_count],
            htools: vec![],
            tool_kind: vec![],
            unpaired: Vec::new(),
            drops: vec![-1; state_count],
            drops_second: vec![-1; state_count],
            stack_size: vec![64; state_count],
            behaviour: vec![],
            shapes,
            col_range: vec![(0, 0); state_count],
            col_idx: Vec::new(),
            pred: vec![0; state_count],
            light: vec![0; state_count],
            postproc: vec![0; state_count],
            faces: vec![0; state_count],
            tag_names: Vec::new(),
            tag_bits: Vec::new(),
            tag_ids: HashMap::default(),
            tag_cache: std::array::from_fn(|_| AtomicU64::new(0)),
            tag_order: HashMap::new(),
            facts,
            predicates,
            mineshaft,
            multiface,
            template_solid,
            #[cfg(feature = "mod-suite")]
            create_reg: None,
        };
        for b in md {
            let path = jstr(b, "name")?;
            let name = format!("minecraft:{path}");
            let bi = reg.bname.len() as u32;
            reg.idx.insert(name.clone(), bi);
            reg.bname.push(name.clone());
            let lo = jnum(b, "minStateId")? as u32;
            let hi = jnum(b, "maxStateId")? as u32;
            reg.st_lo.push(lo);
            reg.dfl
                .push(jnum(b, "defaultState").unwrap_or(lo as f64) as u32);
            reg.n_states.push(hi - lo + 1);
            let mut props = Vec::new();
            if let Some(ps) = jarr(b, "states") {
                for p in ps {
                    let pn = jstr(p, "name")?;
                    let ty = jstr(p, "type").unwrap_or_default();
                    let vals: Vec<String> = match jarr(p, "values") {
                        Some(vs) => vs.iter().map(|v| v.str().to_string()).collect(),
                        None if ty == "bool" => vec!["true".into(), "false".into()],
                        None => vec![],
                    };
                    props.push(Prop { name: pn, vals });
                }
            }
            if synthesize {
                let count = props
                    .iter()
                    .try_fold(1usize, |n, p| n.checked_mul(p.vals.len()))?;
                if count != (hi - lo + 1) as usize {
                    return None;
                }
            }
            let synthesized = synthesize.then(|| SynthBlock::new(&path, b));
            // Destroy time is a property of the block, so it is read here once and
            // held per state rather than re-derived by a hand table. A hand table
            // covered 356 of the 26684 states, which meant mining time was wrong for
            // almost every block in the world.
            let hardness = jnum(b, "hardness").unwrap_or(0.6) as f32;
            // Stack size is a block property in the asset (1 for tools and potions,
            // 16 for signs and buckets, 64 otherwise) and is read here once per state
            // rather than re-derived from item id ranges.
            let stack_size = jnum(b, "stackSize").unwrap_or(64.0) as i64;
            // What the block drops. The asset lists the default drop, with no
            // enchantment and the correct tool assumed, which is the question this
            // answers; silk touch and fortune are handled where the block is broken.
            // 34 blocks list two drops (the potted plants drop the pot and the plant). Both are
            // read: modelling only the first lost one item per broken pot.
            let (drop0, drop1) = match b.get("drops").and_then(|d| d.as_arr()) {
                Some(a) => (
                    a.first().map(|j| j.num() as i64).unwrap_or(-1),
                    a.get(1).map(|j| j.num() as i64).unwrap_or(-1),
                ),
                None => (-1, -1),
            };
            // Vanilla answers "can this tool harvest this block?" from the block's
            // harvestTools set: empty means any tool works, otherwise the held item
            // must be in it. Re-deriving that as (needs a pickaxe) AND (tier high
            // enough) got the multiplier wrong for every block that needs no tool.
            let ht: Vec<i64> = match b.get("harvestTools") {
                Some(J::Obj(entries)) => entries
                    .iter()
                    .filter_map(|(k, _)| k.parse::<i64>().ok())
                    .collect(),
                _ => Vec::new(),
            };
            // Which tool type mines this block at full speed. The asset states it as a
            // mineable/<kind> tag, or - for blocks gated by tier rather than by tool
            // type, like obsidian - only through the harvestTools set. A hand table of
            // bare id ranges answered this for 16% of the states.
            let from_material = match b.get("material") {
                Some(m) => m.str(),
                None => "",
            }
            .split(';')
            .find_map(|part| match part {
                "mineable/shovel" => Some(1i8),
                "mineable/pickaxe" => Some(2),
                "mineable/axe" => Some(3),
                "mineable/hoe" => Some(4),
                "mineable/sword" => Some(0),
                _ => None,
            });
            let from_tools = {
                let mut k: Option<i8> = None;
                let mut disagree = false;
                for &t in &ht {
                    if let Some(kd) = breg_harvest_tool_kind(t) {
                        match k {
                            None => k = Some(kd),
                            Some(prev) if prev != kd => disagree = true,
                            _ => {}
                        }
                    }
                }
                if disagree {
                    None
                } else {
                    k
                }
            };
            // The pack's per-block assets carry no behaviour column, so the behaviour id is
            // resolved from the owning vanilla owner of each behaviour: the falling family from
            // the pinned `FallingBlock` class membership
            // (`assets/block_behaviour_facts_1211.json`'s `isFallingBlock`) and the sugar-cane
            // random-tick growth from the block itself. It lives here, next to the data it
            // accompanies, so the dispatch is an integer compare.
            reg.behaviour.push(match name.as_str() {
                "minecraft:sugar_cane" => B_SUGAR_CANE,
                n => {
                    if block_behaviour_facts().is_some_and(|facts| facts.is_falling_block(n)) {
                        B_FALLING
                    } else {
                        B_NONE
                    }
                }
            });
            reg.tool_kind
                .push(from_material.or(from_tools).unwrap_or(-1));
            reg.htools.push(ht);
            let n = (hi - lo + 1) as usize;
            for i in 0..n {
                let st = (lo + i as u32) as usize;
                if st >= state_count {
                    break;
                }
                reg.st_blk[st] = bi;
                reg.hardness[st] = hardness;
                reg.drops[st] = drop0;
                reg.drops_second[st] = drop1;
                reg.stack_size[st] = stack_size;
                let Some((state_flags, collision)) = oracle_states else {
                    synthesized.as_ref()?.state(&props, i, &mut reg, st);
                    continue;
                };
                // The collision boxes are indices into the deduplicated `shapes` table the
                // asset carries; both come from the same state, so no name or property
                // translation stands between the game's answer and the registry's copy.
                let start = reg.col_idx.len() as u32;
                let mut len = 0u8;
                let mut boxes_ok = true;
                match collision.get(st).and_then(J::as_arr) {
                    Some(cols) => {
                        for sh in cols {
                            let idx = sh.num() as usize;
                            if !matches!(sh, J::Num(_)) || idx >= reg.shapes.len() || len == u8::MAX {
                                boxes_ok = false;
                                continue;
                            }
                            reg.col_idx.push(idx as u16);
                            len += 1;
                        }
                    }
                    None => boxes_ok = false,
                }
                reg.col_range[st] = (start, len);
                match state_flags.get(st) {
                    Some(J::Num(f)) if boxes_ok => reg.st_fl[st] = *f as u16,
                    _ => reg.unpaired.push(format!("{name} state {st}")),
                }
            }
            reg.props.push(props.into_boxed_slice());
        }
        // Copy the per-state fact bytes into dense tables once, so the hot
        // predicates are a single indexed load regardless of runtime mode.
        for st in 0..state_count {
            let fact = state_fact(&reg.facts, st as u32);
            reg.pred[st] = fact[0];
            reg.light[st] = fact[1];
            reg.postproc[st] = fact[5];
            reg.faces[st] = u32::from_le_bytes([fact[2], fact[3], fact[4], 0]);
        }
        if synthesize {
            eprintln!("[breg] synthesized block-state facts from blocks_1211.json (zero-Java runtime mode)");
        }
        // block tags: eagerly expand nested #tag refs
        //
        // `required` defaults to true and a missing required member fails the
        // whole tag, as vanilla's `TagLoader` refuses to publish a tag it could
        // not resolve; only `{"id": ..., "required": false}` may name an absent
        // target. A `#ref` resolves against the tags that stand, so a failed tag
        // also fails every tag that requires it. Capturing the flag is what makes
        // that possible: the old single-pass parse dropped an unresolvable member
        // silently, shrinking the tag.
        let mut docs: HashMap<String, Vec<(String, bool)>> = HashMap::new();
        for (name, bytes) in dp_tag_files("block") {
            if let Some(j) = jparse(&bytes) {
                if let Some(vals) = jarr(&j, "values") {
                    let mut members = Vec::new();
                    for v in vals {
                        let (id, required) = match v {
                            J::Str(s) => (s.clone(), true),
                            J::Obj(_) => match jstr(v, "id") {
                                Some(id) => (id, jbool(v, "required", true)),
                                None => continue,
                            },
                            _ => continue,
                        };
                        // `#reference` normalizes like an id, so a bare `#ores`
                        // is `#minecraft:ores` and still reads as a tag ref.
                        let member = match id.strip_prefix('#') {
                            Some(reference) => format!("#{}", ns_name(reference.trim())),
                            None => ns_name(id.trim()),
                        };
                        members.push((member, required));
                    }
                    docs.insert(name, members);
                }
            }
        }
        // Resolve to a fixpoint: a tag stands once every required member is a
        // block id the palette has or a `#ref` to a tag that stands. A `#ref`
        // edge only fails upwards, so one pass per newly standing tag suffices.
        let mut stands: HashSet<String> = HashSet::new();
        loop {
            let mut grown = false;
            for (tag, members) in &docs {
                if stands.contains(tag) {
                    continue;
                }
                let resolves = members.iter().all(|entry: &(String, bool)| {
                    let member = &entry.0;
                    !entry.1
                        || match member.strip_prefix('#') {
                            Some(reference) => stands.contains(reference),
                            None => reg.idx.contains_key(member),
                        }
                });
                if resolves && stands.insert(tag.clone()) {
                    grown = true;
                }
            }
            if !grown {
                break;
            }
        }
        let mut raw: HashMap<String, Vec<String>> = HashMap::new();
        for (tag, members) in &docs {
            if !stands.contains(tag) {
                continue;
            }
            let mut kept = Vec::with_capacity(members.len());
            for (member, required) in members {
                let resolves = match member.strip_prefix('#') {
                    Some(reference) => stands.contains(reference),
                    None => reg.idx.contains_key(member),
                };
                if *required || resolves {
                    kept.push(member.clone());
                }
            }
            raw.insert(tag.clone(), kept);
        }
        // A failed tag is reported with the member that sank it, in name order so
        // two boots log the same list, instead of being served half-empty.
        let mut failed: Vec<&String> = docs.keys().filter(|tag| !stands.contains(*tag)).collect();
        failed.sort();
        for tag in failed {
            let missing = docs[tag]
                .iter()
                .find(|entry: &&(String, bool)| {
                    let member = &entry.0;
                    entry.1
                        && match member.strip_prefix('#') {
                            Some(reference) => !stands.contains(reference),
                            None => !reg.idx.contains_key(member),
                        }
                })
                .map(|entry| entry.0.as_str())
                .unwrap_or("<unknown>");
            eprintln!(
                "[breg] block tag {tag} failed to load and is not published: \
                 required member {missing} is missing"
            );
        }
        fn expand(
            name: &str,
            raw: &HashMap<String, Vec<String>>,
            idx: &HashMap<String, u32>,
            done: &mut HashMap<String, HashSet<u32>>,
            stack: &mut HashSet<String>,
        ) -> HashSet<u32> {
            if let Some(s) = done.get(name) {
                return s.clone();
            }
            if stack.contains(name) {
                return HashSet::new();
            }
            stack.insert(name.to_string());
            let mut out = HashSet::new();
            if let Some(members) = raw.get(name) {
                for m in members {
                    if let Some(inner) = m.strip_prefix('#') {
                        for b in expand(&ns_name(inner), raw, idx, done, stack) {
                            out.insert(b);
                        }
                    } else if let Some(&bi) = idx.get(m) {
                        out.insert(bi);
                    }
                }
            }
            stack.remove(name);
            done.insert(name.to_string(), out.clone());
            out
        }
        fn expand_ordered(
            name: &str,
            raw: &HashMap<String, Vec<String>>,
            idx: &HashMap<String, u32>,
            done: &mut HashMap<String, Vec<u32>>,
            stack: &mut HashSet<String>,
        ) -> Vec<u32> {
            if let Some(v) = done.get(name) {
                return v.clone();
            }
            if stack.contains(name) {
                return Vec::new();
            }
            stack.insert(name.to_string());
            let mut out = Vec::new();
            if let Some(members) = raw.get(name) {
                for m in members {
                    if let Some(inner) = m.strip_prefix('#') {
                        out.extend(expand_ordered(&ns_name(inner), raw, idx, done, stack));
                    } else if let Some(&bi) = idx.get(m) {
                        out.push(bi);
                    }
                }
            }
            stack.remove(name);
            done.insert(name.to_string(), out.clone());
            out
        }
        let names: Vec<String> = raw.keys().cloned().collect();
        // `expand` memoizes every tag it touches — top-level names and nested
        // `#tag` members alike — so the finished map is the same coverage the
        // old `tag` field had.
        let mut done_sets: HashMap<String, HashSet<u32>> = HashMap::new();
        for n in names {
            let mut stack = HashSet::new();
            let _ = expand(&n, &raw, &reg.idx, &mut done_sets, &mut stack);
            let mut stack = HashSet::new();
            let ordered = expand_ordered(&n, &raw, &reg.idx, &mut reg.tag_order, &mut stack);
            reg.tag_order.insert(n, ordered);
        }
        // Each expanded set becomes a packed block-index bitset: `in_tag` then
        // costs one bit test, with no HashSet probe or string work per call.
        let words = reg.bname.len().div_ceil(64);
        let mut tag_ids = HashMap::with_capacity_and_hasher(done_sets.len(), TagBuild::default());
        reg.tag_names.reserve(done_sets.len());
        reg.tag_bits.reserve(done_sets.len());
        for (name, set) in done_sets {
            let id = reg.tag_names.len() as u32;
            tag_ids.insert(name.clone(), id);
            let mut bits = vec![0u64; words].into_boxed_slice();
            for bi in set {
                let u = bi as usize;
                if u >> 6 < words {
                    bits[u >> 6] |= 1u64 << (u & 63);
                }
            }
            reg.tag_names.push(name.into_boxed_str());
            reg.tag_bits.push(bits);
        }
        reg.tag_ids = tag_ids;
        const CORE_VANILLA_TAGS: &[&str] = &["minecraft:anvil", "minecraft:doors"];
        let missing_core: Vec<&str> = CORE_VANILLA_TAGS
            .iter()
            .copied()
            .filter(|tag| {
                reg.tag_ids
                    .get(*tag)
                    .map(|&tid| reg.tag_bits[tid as usize].iter().all(|&w| w == 0))
                    .unwrap_or(true)
            })
            .collect();
        if !missing_core.is_empty() {
            eprintln!(
                "[breg] WARN: core vanilla block tags missing or empty ({}); \
                 tag-driven mechanics (e.g. falling anvils, redstone doors) will be degraded. \
                 Provision Vanilla 1.21.1 data via MEGU_VANILLA_JAR or datapacks/vanilla.",
                missing_core.join(", ")
            );
        }
        // Vanilla `#minecraft:anvil` (`anvil`, `chipped_anvil`, `damaged_anvil`)
        // extends `FallingBlock`: classify every block in the datapack tag as
        // `B_FALLING` so gravity scheduling and landing stay data-driven.
        if let Some(&anvil_tid) = reg.tag_ids.get("minecraft:anvil") {
            let bits = &reg.tag_bits[anvil_tid as usize];
            for (bi, behav) in reg.behaviour.iter_mut().enumerate() {
                if (bits[bi >> 6] & (1u64 << (bi & 63))) != 0 {
                    *behav = B_FALLING;
                }
            }
        }
        #[cfg(feature = "mod-suite")]
        reg.extend_mod_blocks();
        // Loader-agnostic dynamic blocks: appended after the adapter registry so the id
        // spaces stay contiguous, and a no-op when no loader contributed any.
        reg.extend_dynamic_blocks();
        Some(reg)
    }
    /// Dynamic mod blockstate extension (`mod-suite`): the one authoritative
    /// JAR-first modded block table is appended after the vanilla states at
    /// `DEFAULT_BASE_STATE_ID`, so `state_of("create:shaft")`, `name_of`,
    /// `with_prop`, `properties_of`, `canonical_state`, `is_solid_render`,
    /// drops, and hardness all answer through the same dense columns as
    /// vanilla ids — chunk-section palettes and the `0x09` block-update
    /// varints then carry mod states naturally.
    ///
    /// The table comes from [`live_mod_block_registry`], the frozen table the
    /// `MEGU_MODS_DIR` scan published and the MRS1 plan is projected from. The
    /// built-in Create catalog is only the seeding/fallback arm inside that
    /// builder, which is why the publish path and the catalog path can never
    /// assign two ids to one `namespace:path`.
    #[cfg(feature = "mod-suite")]
    fn extend_mod_blocks(&mut self) {
        if let Some(registry) = live_mod_block_registry() {
            self.extend_create_registry(registry);
            return;
        }
        if !live_create_enabled() {
            return;
        }
        // No `MEGU_MODS_DIR` blockstate table exists: the built-in catalog is
        // the only source, and the bridge logs that as an explicit
        // `Provenance::NameFallback` table instead of passing it off as JAR
        // data.
        live_mod_log_catalog_name_fallback();
        let registry = create_adapter::blockstates::core_create_registry(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
        );
        self.extend_create_registry(std::sync::Arc::new(registry));
    }
    /// The work of [`BReg::extend_mod_blocks`] once the armed Create
    /// registry is built: appends its blocks and expanded states to the
    /// dense columns, derives each state's physical facts from the block id
    /// and property pairs via [`derive_mod_block_facts`], then grows the tag
    /// bitsets so `in_tag` covers the modded block indices.
    #[cfg(feature = "mod-suite")]
    fn extend_create_registry(
        &mut self,
        create: std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>,
    ) {
        let base = create.base_state_id() as usize;
        if self.st_blk.len() > base {
            // A vanilla table that already reaches into the mod range would
            // collide; refuse rather than corrupting both id spaces.
            return;
        }
        let need = base + create.state_count();
        self.st_blk.resize(need, 0);
        self.st_fl.resize(need, 0);
        self.hardness.resize(need, 0.6);
        self.drops.resize(need, -1);
        self.drops_second.resize(need, -1);
        self.stack_size.resize(need, 64);
        self.col_range.resize(need, (0, 0));
        self.pred.resize(need, 0);
        self.light.resize(need, 0);
        self.postproc.resize(need, 0);
        self.faces.resize(need, 0);
        // The state-id-indexed byte tables are boxed slices; grow them too so
        // the derived rows land instead of reading as absent-table defaults.
        let mut predicates = std::mem::take(&mut self.predicates).into_vec();
        predicates.resize(need, 0);
        self.predicates = predicates.into_boxed_slice();
        let mut template_solid = std::mem::take(&mut self.template_solid).into_vec();
        template_solid.resize(need, 0);
        self.template_solid = template_solid.into_boxed_slice();
        let mut full_cube: Option<u16> = None;
        let mut mod_block_ids = Vec::with_capacity(create.blocks().len());
        for (ci, def) in create.blocks().iter().enumerate() {
            let bi = self.bname.len() as u32;
            mod_block_ids.push(bi);
            self.idx.insert(def.id.clone(), bi);
            self.bname.push(def.id.clone());
            self.props.push(
                def.properties
                    .iter()
                    .map(|p| Prop {
                        name: p.name.clone(),
                        vals: p.values.clone(),
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            );
            let first = create.default_state(&def.id).unwrap_or(0);
            self.dfl.push(first);
            self.st_lo.push(first);
            // The flag LUT classifies modded ids by vanilla vocabulary (the
            // namespace is ignored, so `mymod:sand` still reads as sand): its
            // replaceable/gravity verdicts feed the `st_fl` and `behaviour`
            // columns the pinned table never shipped for these ids.
            let lut_word = megu_core::block_flags_lut::classify_name(&def.id);
            let mut n = 0u32;
            for entry in create.states().iter().filter(|e| e.block_index == ci) {
                let st = entry.state_id as usize;
                self.st_blk[st] = bi;
                self.hardness[st] = 1.0;
                self.drops[st] = live_create_block_item_id(&def.id);
                self.stack_size[st] = 64;
                if lut_word & megu_core::block_flags_lut::FLAG_REPLACEABLE != 0 {
                    self.st_fl[st] |= FL_REPLACEABLE;
                }
                let facts = derive_mod_block_facts(&def.id, &entry.properties);
                self.pred[st] = facts.pred;
                self.light[st] = facts.light;
                self.faces[st] = facts.faces;
                self.predicates[st] = facts.native;
                if facts.pred & FACT_COLLISION_FULL != 0 {
                    // A full-collision modded block is a template solid and
                    // collides with the unit cube, so entities and
                    // fence/pane/wall connection updates treat it like any
                    // other opaque cube.
                    self.template_solid[st] = 1;
                    let shape = *full_cube.get_or_insert_with(|| {
                        self.shapes.push(([0.0; 3], [1.0; 3]));
                        (self.shapes.len() - 1) as u16
                    });
                    let start = self.col_idx.len() as u32;
                    self.col_idx.push(shape);
                    self.col_range[st] = (start, 1);
                }
                n += 1;
            }
            self.n_states.push(n);
            self.htools.push(Vec::new());
            self.tool_kind.push(2); // pickaxe family
            self.behaviour.push(
                if lut_word & megu_core::block_flags_lut::FLAG_GRAVITY_AFFECTED != 0 {
                    B_FALLING
                } else {
                    B_NONE
                },
            );
        }
        // The tag bitsets were sized for the vanilla block list before this
        // extension ran; grow each to cover the appended indices, then tag
        // every modded block under the vanilla names its id implies
        // (`*_planks` -> `minecraft:planks`, a solid `*_casing` ->
        // `minecraft:mineable/pickaxe`), so `in_tag` answers for modded
        // states instead of reading past the bitsets' end.
        let words = self.bname.len().div_ceil(64);
        for bits in self.tag_bits.iter_mut() {
            let mut grown = std::mem::take(bits).into_vec();
            grown.resize(words, 0);
            *bits = grown.into_boxed_slice();
        }
        for &bi in &mod_block_ids {
            let id = self.bname[bi as usize].clone();
            let path = id.rsplit(':').next().unwrap_or(&id);
            for tag in mod_block_tag_names(path, mod_block_shape(path)) {
                let tid = self.tag_id_or_insert(tag, words);
                self.tag_bits[tid as usize][(bi >> 6) as usize] |= 1u64 << (bi & 63);
                self.tag_order.entry(tag.to_string()).or_default().push(bi);
            }
        }
        self.create_reg = Some(create);
    }

    /// The dense id of `tag`, creating the tag's name row, empty bitset and
    /// lookup entry when the pack did not declare it — modded-only tags
    /// such as `minecraft:mineable/pickaxe` for a stripped pack.
    #[cfg(feature = "mod-suite")]
    fn tag_id_or_insert(&mut self, tag: &'static str, words: usize) -> u32 {
        if let Some(&id) = self.tag_ids.get(tag) {
            return id;
        }
        let id = self.tag_names.len() as u32;
        self.tag_names.push(tag.into());
        self.tag_bits.push(vec![0u64; words].into_boxed_slice());
        self.tag_ids.insert(tag.to_string(), id);
        id
    }
    /// The armed JAR-first modded block table, when the extension ran.
    #[cfg(feature = "mod-suite")]
    pub(crate) fn create_registry(
        &self,
    ) -> Option<&create_adapter::blockstates::CreateBlockRegistry> {
        self.create_reg.as_deref()
    }
    /// The shared table the MRS1 plan and the live Create runtime project, so
    /// callers that need ownership clone the `Arc` instead of the registry.
    #[cfg(feature = "mod-suite")]
    pub(crate) fn create_registry_arc(
        &self,
    ) -> Option<&std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>> {
        self.create_reg.as_ref()
    }
    /// Loader-agnostic dynamic block extension: appends every entry registered through
    /// [`register_dynamic_mod_blocks`] after the states this registry already carries.
    ///
    /// Each entry's light emission, light opacity, hardness, solidity and replaceability are
    /// written verbatim into the dense columns. The neutral path has no name vocabulary — a
    /// loader states what its block is — so none of the `*_leaves`/`*_planks` heuristics the
    /// adapter path applies can run here, and a block's metadata is exactly what it declared.
    /// A block whose name also registered a dynamic item drops that item; any other block
    /// drops nothing, which is a real answer and not an inferred one.
    ///
    /// Returns the number of blocks appended, i.e. the entries that were new and whose
    /// property table expanded inside [`MAX_DYNAMIC_BLOCK_STATES`].
    fn extend_dynamic_blocks(&mut self) -> usize {
        let entries = dynamic_mod_blocks_snapshot();
        let mut appended = 0;
        for entry in &entries {
            if self.idx.contains_key(&entry.name) {
                continue;
            }
            let states = dynamic_block_state_count(&entry.properties);
            if states == 0 {
                continue;
            }
            let base = self.st_blk.len();
            let need = base + states;
            self.st_blk.resize(need, 0);
            self.st_fl.resize(need, 0);
            self.hardness.resize(need, 0.6);
            self.drops.resize(need, -1);
            self.drops_second.resize(need, -1);
            self.stack_size.resize(need, 64);
            self.col_range.resize(need, (0, 0));
            self.pred.resize(need, 0);
            self.light.resize(need, 0);
            self.postproc.resize(need, 0);
            self.faces.resize(need, 0);
            let mut predicates = std::mem::take(&mut self.predicates).into_vec();
            predicates.resize(need, 0);
            self.predicates = predicates.into_boxed_slice();
            let mut template_solid = std::mem::take(&mut self.template_solid).into_vec();
            template_solid.resize(need, 0);
            self.template_solid = template_solid.into_boxed_slice();

            let bi = self.bname.len() as u32;
            let light = (entry.light_emission.min(15) << 4) | entry.light_opacity.min(15);
            // A solid entry is a full cube: it blocks motion, renders solid, collides with
            // the unit cube and supports a full face on every side. A non-solid entry keeps
            // the empty-shape facts a decorative block needs and no support.
            let pred = if entry.is_solid {
                FACT_BLOCKS_MOTION | FACT_SOLID_RENDER | FACT_COLLISION_FULL | FACT_FLUID_EMPTY
            } else {
                // Not air, and nothing else claimed: a block the loader did not call solid does
                // not block motion, does not render solid and does not fill its cube. Its
                // collision shape is *not* reported empty either, so a fluid cannot pass
                // through it on this registry's word alone.
                FACT_FLUID_EMPTY
            };
            let faces: u32 = if entry.is_solid { 0x003f_3f3f } else { 0 };
            // `native_predicates`: `WORLD_SURFACE` counts every non-air state, and the
            // heightmap/fluid bits follow a collider.
            let native: u8 = if entry.is_solid { 2 | 4 | 8 | 16 } else { 2 };
            let mut flags = 0u16;
            if entry.is_replaceable {
                flags |= FL_REPLACEABLE;
            }
            if entry.is_solid {
                flags |= FL_LEGACY_SOLID;
            }
            let full_cube = if entry.is_solid {
                let existing = self
                    .shapes
                    .iter()
                    .position(|shape| *shape == ([0.0; 3], [1.0; 3]));
                Some(match existing {
                    Some(index) => index as u16,
                    None => {
                        self.shapes.push(([0.0; 3], [1.0; 3]));
                        (self.shapes.len() - 1) as u16
                    }
                })
            } else {
                None
            };
            let item = dynamic_mod_item_facts(&entry.name);
            for offset in 0..states {
                let st = base + offset;
                self.st_blk[st] = bi;
                self.st_fl[st] = flags;
                self.hardness[st] = entry.hardness;
                self.drops[st] = item.map_or(-1, |(id, _)| id);
                self.stack_size[st] = item.map_or(64, |(_, max_stack)| i64::from(max_stack));
                self.pred[st] = pred;
                self.light[st] = light;
                self.faces[st] = faces;
                self.predicates[st] = native;
                self.template_solid[st] = u8::from(entry.is_solid);
                self.col_range[st] = match full_cube {
                    Some(shape) => {
                        let start = self.col_idx.len() as u32;
                        self.col_idx.push(shape);
                        (start, 1)
                    }
                    None => (self.col_idx.len() as u32, 0),
                };
            }
            self.idx.insert(entry.name.clone(), bi);
            self.bname.push(entry.name.clone());
            self.props.push(
                entry
                    .properties
                    .iter()
                    .map(|(name, values)| Prop {
                        name: name.clone(),
                        vals: values.clone(),
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            );
            self.dfl.push(base as u32);
            self.st_lo.push(base as u32);
            self.n_states.push(states as u32);
            self.htools.push(Vec::new());
            // No tool is faster than bare hands on a block whose loader declared none.
            self.tool_kind.push(-1);
            self.behaviour.push(B_NONE);
            appended += 1;
        }
        if appended == 0 {
            return 0;
        }
        // The tag bitsets were sized for the block list before this extension ran; grow each
        // so `in_tag` covers the appended indices. A neutral block claims no tag: its loader
        // stated its properties, not a vanilla family it belongs to.
        let words = self.bname.len().div_ceil(64);
        for bits in self.tag_bits.iter_mut() {
            let mut grown = std::mem::take(bits).into_vec();
            grown.resize(words, 0);
            *bits = grown.into_boxed_slice();
        }
        appended
    }
    /// resolve (name, props) to a 1.21.1 state id
    pub(crate) fn state_of(&self, name: &str, props: Option<&J>) -> u32 {
        let name = ns_name(name);
        let bi = match self.idx.get(&name) {
            Some(&b) => b,
            None => return 0,
        };
        let base = match props {
            Some(J::Obj(m)) => m,
            _ => return self.dfl[bi as usize],
        };
        let ps = &self.props[bi as usize];
        let mut off = 0u64;
        for (i, p) in ps.iter().enumerate() {
            let want = base
                .iter()
                .find(|(kk, _)| kk == &p.name)
                .map(|(_, v)| v.str().to_string());
            let mult: u64 = ps[i + 1..]
                .iter()
                .map(|q| q.vals.len().max(1) as u64)
                .product();
            if let Some(w) = want {
                match p.vals.iter().position(|v| *v == w) {
                    Some(d) => off += d as u64 * mult,
                    None => return self.dfl[bi as usize], // bad value -> default
                }
            }
        }
        let st = self.st_lo[bi as usize] + off as u32;
        if off >= self.n_states[bi as usize] as u64 {
            return self.dfl[bi as usize];
        }
        st
    }
    /// The block registry's raw id (`Registries.BLOCK`), which is what the wire
    /// carries where a packet names a *block* rather than a state - for example
    /// `ClientboundBlockEventPacket`'s trailing VarInt. It is not a state id.
    pub(crate) fn block_id_of(&self, st: u32) -> Option<i32> {
        self.st_blk.get(st as usize).map(|block| *block as i32)
    }
    pub(crate) fn name_of(&self, st: u32) -> &str {
        self.st_blk
            .get(st as usize)
            .and_then(|&b| self.bname.get(b as usize))
            .map(|s| s.as_str())
            .unwrap_or("minecraft:air")
    }

    /// Structure palettes start from the block's default state. Invalid names
    /// or properties are errors for the template loader, not air substitutes.
    pub(crate) fn checked_state(&self, name: &str, properties: &[(String, String)]) -> Option<u32> {
        let bi = *self.idx.get(&ns_name(name))? as usize;
        let mut state = self.dfl[bi];
        for (key, value) in properties {
            let property = self.props[bi].iter().find(|p| p.name == *key)?;
            if !property.vals.contains(value) {
                return None;
            }
            state = self.with_prop(state, key, value);
        }
        Some(state)
    }

    pub(crate) fn properties_of(&self, state: u32) -> Option<Vec<(String, String)>> {
        let bi = *self.st_blk.get(state as usize)? as usize;
        self.props[bi]
            .iter()
            .map(|p| Some((p.name.clone(), self.get_prop(state, &p.name)?)))
            .collect()
    }

    pub(crate) fn is_template_solid(&self, state: u32) -> Option<bool> {
        self.template_solid
            .get(state as usize)
            .map(|v| *v != 0)
    }
    /// Number of states the registry knows. Callers that walk the state space need
    /// this rather than a literal, so the extent has one owner.
    pub(crate) fn state_count(&self) -> usize {
        self.st_blk.len()
    }

    /// Vanilla `canHarvest`: whether this tool gets the block's drop, and whether
    /// mining uses the fast multiplier. A block with no harvestTools entry can be
    /// harvested by anything.
    pub(crate) fn can_harvest(&self, st: u32, item: i64) -> bool {
        let Some(&bi) = self.st_blk.get(st as usize) else {
            return true;
        };
        match self.htools.get(bi as usize) {
            Some(ht) if !ht.is_empty() => ht.contains(&item),
            _ => true,
        }
    }

    /// The packed predicate byte for `st`, or 0 outside the table — the same
    /// answer `state_fact`'s zero fill gave, at one indexed load.
    #[inline]
    fn pred_of(&self, st: u32) -> u8 {
        self.pred.get(st as usize).copied().unwrap_or(0)
    }

    /// The packed light byte for `st` (`emission << 4 | opacity`), or 0 outside
    /// the table.
    #[inline]
    fn light_of_byte(&self, st: u32) -> u8 {
        self.light.get(st as usize).copied().unwrap_or(0)
    }

    /// Light this state emits, 0..15, from the pinned `getLightEmission()`.
    pub(crate) fn luminance_of(&self, st: u32) -> u8 {
        self.light_of_byte(st) >> 4
    }

    /// How much light this state stops, 0..15, from the pinned `getLightBlock(level, pos)`.
    /// Zero is fully transparent.
    pub(crate) fn opacity_of(&self, st: u32) -> u8 {
        self.light_of_byte(st) & 0xf
    }

    /// `BlockStateBase.hasPostProcess(BlockGetter, BlockPos)` (`dtb$a.q`): the predicate
    /// `WorldGenRegion.setBlock` reads to decide whether the written cell is filed with
    /// `ChunkAccess.markPosForPostprocessing`. Constant true for exactly three blocks in 1.21.1
    /// (`brown_mushroom`, `red_mushroom`, `magma_block`) and false for every other state. The
    /// table column behind this is re-derived from `Blocks.<clinit>` by
    /// `tools/block_state_facts_from_jar.py`, so no block name is typed in here.
    pub(crate) fn has_post_process(&self, st: u32) -> bool {
        self.postproc
            .get(st as usize)
            .is_some_and(|b| b & FACT_POSTPROCESS != 0)
    }

    /// The random-tick behaviour of this block, or B_NONE.
    pub(crate) fn behaviour_of(&self, st: u32) -> u8 {
        let Some(&bi) = self.st_blk.get(st as usize) else {
            return B_NONE;
        };
        self.behaviour.get(bi as usize).copied().unwrap_or(B_NONE)
    }

    /// How many of this item fit in one slot, as the asset states it.
    pub(crate) fn stack_size_of(&self, st: u32) -> i64 {
        self.stack_size.get(st as usize).copied().unwrap_or(64)
    }

    /// The item this block drops when broken with no enchantment, or None when it
    /// drops nothing (glass, ice, tall grass) - which is a real answer, not a missing
    /// one, and the reason this cannot be inferred from the block's own item.
    pub(crate) fn block_drop(&self, st: u32) -> Option<i64> {
        match self.drops.get(st as usize).copied() {
            Some(d) if d >= 0 => Some(d),
            _ => None,
        }
    }

    /// The second item a block drops, when the asset lists one.
    pub(crate) fn block_drop_second(&self, st: u32) -> Option<i64> {
        match self.drops_second.get(st as usize).copied() {
            Some(d) if d >= 0 => Some(d),
            _ => None,
        }
    }

    /// Which tool type (0 sword, 1 shovel, 2 pickaxe, 3 axe, 4 hoe) mines this block
    /// at full speed, or -1 when no tool is faster than bare hands.
    pub(crate) fn tool_kind_of(&self, st: u32) -> i8 {
        let Some(&bi) = self.st_blk.get(st as usize) else {
            return -1;
        };
        self.tool_kind.get(bi as usize).copied().unwrap_or(-1)
    }

    /// Vanilla destroy time in seconds. Negative means unbreakable.
    pub(crate) fn hardness_of(&self, st: u32) -> f32 {
        self.hardness.get(st as usize).copied().unwrap_or(0.6)
    }

    /// Pinned `isAir()`. Three states answer true (air, cave air, void air); the old
    /// `state_flags` bit happened to agree on all 26,684, and the table removes the guess.
    pub(crate) fn is_air(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_IS_AIR != 0
    }
    /// Pinned `blocksMotion()`: whether the state's collision shape stops an entity. Named for
    /// the native method; `is_solid` remains the name the generation callers use.
    pub(crate) fn blocks_motion(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_BLOCKS_MOTION != 0
    }
    /// The name the generation callers use for `blocksMotion`, kept because forty call sites
    /// read better as "is this solid"; the value is the native predicate, not a second one.
    pub(crate) fn is_solid(&self, st: u32) -> bool {
        self.blocks_motion(st)
    }
    /// Pinned `canOcclude()`: the state's occlusion shape is a full cube. A different question
    /// from `isSolidRender`, and the looser of the two: every solid render occludes, while 14,747
    /// states (pistons, walls, dirt paths) occlude as a full cube without being one. Exported for
    /// the audit; no generation caller asks it yet, which is why it is allowed to be idle rather
    /// than plumbed through a call site that does not want it.
    pub(crate) fn can_occlude(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_CAN_OCCLUDE != 0
    }
    /// The state's collision boxes, from the same `getCollisionShape(EmptyBlockView, ORIGIN)`
    /// answer the fact table records as `COLLISION_EMPTY`/`COLLISION_FULL`: `collision_boxes`
    /// and those two bits agree on all 26,684 states. This is the geometry; the table owns the
    /// predicates, so a caller that only asks "does it collide" reads the table.
    pub(crate) fn collision_boxes(
        &self,
        st: u32,
    ) -> impl Iterator<Item = ([f64; 3], [f64; 3])> + '_ {
        let (start, len) = self.col_range.get(st as usize).copied().unwrap_or((0, 0));
        let slice = &self.col_idx[start as usize..start as usize + len as usize];
        slice.iter().map(|&idx| self.shapes[idx as usize])
    }
    /// `Block.isFaceFull(getCollisionShape(level, pos), Direction.UP)`: the
    /// collision shape's top slice (`VoxelShape.getFaceShape(UP)` takes the
    /// layer containing y = 0.9999999) covers the whole unit square. Computed
    /// from the same pinned collision boxes as [`BReg::collision_boxes`].
    pub(crate) fn collision_top_face_full(&self, st: u32) -> bool {
        const TOP_SLICE: f64 = 0.9999999;
        let top: Vec<([f64; 3], [f64; 3])> = self
            .collision_boxes(st)
            .filter(|(min, max)| min[1] <= TOP_SLICE && TOP_SLICE < max[1])
            .collect();
        if top.is_empty() {
            return false;
        }
        let edges = |axis: usize| {
            let mut cuts: Vec<f64> = vec![0.0, 1.0];
            for (min, max) in &top {
                cuts.extend([min[axis].clamp(0.0, 1.0), max[axis].clamp(0.0, 1.0)]);
            }
            cuts.sort_by(f64::total_cmp);
            cuts.dedup();
            cuts
        };
        let (xs, zs) = (edges(0), edges(2));
        xs.windows(2).all(|x| {
            let cx = (x[0] + x[1]) * 0.5;
            zs.windows(2).all(|z| {
                let cz = (z[0] + z[1]) * 0.5;
                top.iter().any(|(min, max)| {
                    min[0] <= cx && cx < max[0] && min[2] <= cz && cz < max[2]
                })
            })
        })
    }
    /// Pinned BlockState.isSolidRender, not isSolid or light opacity: e.g.
    /// tinted glass blocks light but does not orient a dungeon chest.
    pub(crate) fn is_solid_render(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_SOLID_RENDER != 0
    }
    /// Pinned legacy `BlockState.isSolid()` (`dtb$a.e`), the shape-heuristic
    /// predicate standing signs and banners still ask. This is not
    /// `isSolidRender(level, pos)`: the two are separate native methods.
    pub(crate) fn is_legacy_solid(&self, st: u32) -> bool {
        self.st_fl
            .get(st as usize)
            .map(|f| f & FL_LEGACY_SOLID != 0)
            .unwrap_or(false)
    }
    /// Pinned `getCollisionShape(level, pos).isEmpty()`. `collision_boxes` is the geometry of the
    /// same call and agrees with this bit on all 26,684 states; a caller that needs the boxes
    /// rather than the predicate reads that, and the two cannot drift because one asset exports
    /// both from one invocation.
    pub(crate) fn is_collision_empty(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_COLLISION_EMPTY != 0
    }
    /// Pinned `BlockStateBase.isCollisionShapeFullBlock`; distinct from render, heightmap,
    /// and sturdy-face predicates.
    pub(crate) fn is_collision_shape_full_block(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_COLLISION_FULL != 0
    }
    /// Pinned `BlockStateBase.isRedstoneConductor(level, pos)` (`dtb$a.g`).
    ///
    /// VANILLA OWNER: `BlockBehaviour.Properties.isRedstoneConductor`'s builder default
    /// (`blocksMotion && isCollisionShapeFullBlock`) plus the per-block overrides
    /// `Blocks.<clinit>` installs — `always` for `mud` and `soul_sand`, `never` for glass, the
    /// stained and tinted glasses, ice, frosted ice, leaves, copper grates, copper bulbs, beacon,
    /// glowstone, sea lantern, redstone block, TNT, observer, piston and sticky piston. Verified
    /// across all 26,684 states of the pinned 1.21.1 server jar.
    /// MEGU OWNER: `assets/block_behaviour_facts_1211.json`'s `isRedstoneConductor`
    /// (`tools/block_behaviour_facts.py`, read on each block's default state) for which side of
    /// the override the block is on, and this function's shape formula for every state — a
    /// slab's `type=double` half and a piston's `extended` head still answer their own state,
    /// because the fact's provenance is the default state alone.
    pub(crate) fn is_redstone_conductor(&self, st: u32) -> bool {
        if let Some(override_) = self.redstone_conductor_override(st) {
            return override_;
        }
        self.blocks_motion(st) && self.is_collision_shape_full_block(st)
    }

    /// The block-level side of vanilla's `isRedstoneConductor` override, or `None` when the block
    /// keeps the builder default and the shape formula answers every state.
    ///
    /// The classification is measured, not listed: the pinned default-state fact against the
    /// formula's own answer for that same state. They disagree exactly for a block vanilla
    /// overrode to `always` or `never`, and agree for every block left on the default — including
    /// the shape-varying families the fact cannot speak for. The block and its default state are
    /// read from the dense columns the state already has, so this is two indexed loads and one
    /// hash look-up rather than a name allocation.
    ///
    /// A checkout with no generated artifact classifies nothing, so every block keeps the builder
    /// default and the loader's single log line names the generator to run. That mode answers the
    /// default for every fact-driven behaviour in this crate — friction, redstone components, the
    /// replaceable set, the falling set — so it is the same degraded mode, not a second one.
    fn redstone_conductor_override(&self, st: u32) -> Option<bool> {
        let facts = block_behaviour_facts()?;
        let bi = *self.st_blk.get(st as usize)? as usize;
        let name = self.bname.get(bi)?.as_str();
        let fact = facts.redstone_conductor_of(name)?;
        let default = *self.dfl.get(bi)?;
        let formula = self.blocks_motion(default) && self.is_collision_shape_full_block(default);
        (fact != formula).then_some(fact)
    }
    /// Pinned `isFaceSturdy(level, pos, direction, supportType)`. `direction` uses the native
    /// DOWN/UP/NORTH/SOUTH/WEST/EAST indices. `Support::Center` is the `canSupportCenter`
    /// question (torches, plants, signs) and differs from `Full` on 10,621 states for one
    /// direction alone: a fence post, a piston or a wall supports a centre but covers no
    /// whole face.
    pub(crate) fn is_face_sturdy(&self, st: u32, direction: u8, support: Support) -> bool {
        if direction >= 6 {
            return false;
        }
        let faces = self.faces.get(st as usize).copied().unwrap_or(0);
        (faces >> (support as usize * 6)) & 0x3f & (1 << direction) != 0
    }
    /// The pinned FULL face, which is what vanilla's three-argument
    /// `BlockStateBase.isFaceSturdy(level, pos, dir)` answers and what every caller of this
    /// older name asks.
    pub(crate) fn side_solid(&self, st: u32, dir: usize) -> bool {
        dir < 6 && self.is_face_sturdy(st, dir as u8, Support::Full)
    }
    /// The remaining bits of `assets/block_predicates_1211.bin`: the four heightmap predicate
    /// bits, the double-plant flag and the water/source-water pair. The solid-render bit that
    /// table also carries is read from [`BReg::is_solid_render`] instead, from the pinned facts.
    fn native_predicates(&self, st: u32) -> u8 {
        self.predicates.get(st as usize).copied().unwrap_or(0)
    }
    /// Native FULL support face for the mineshaft floor and chain anchors.
    pub(crate) fn mineshaft_sturdy_face(&self, st: u32, face: u8) -> bool {
        face < 6 && self.is_face_sturdy(st, face, Support::Full)
    }
    /// The chain anchor also asks whether the block is an instance of the chain class, which is
    /// the one fact `assets/mineshaft_support_1211.bin` records that the pinned table does not.
    pub(crate) fn mineshaft_chain_anchor(&self, st: u32) -> bool {
        self.mineshaft
            .get(st as usize)
            .is_some_and(|v| v & 192 == 64)
            && !self.in_tag(st, "minecraft:unstable_bottom_center")
    }
    /// Pinned `Heightmap.Types` predicate bits, from `assets/block_predicates_1211.bin`.
    pub(crate) fn heightmap_counts(&self, st: u32, kind: HeightmapKind) -> bool {
        self.native_predicates(st) & kind.mask() != 0
    }
    pub(crate) fn is_double_plant(&self, st: u32) -> bool {
        self.native_predicates(st) & 32 != 0
    }
    pub(crate) fn has_water(&self, st: u32) -> bool {
        self.native_predicates(st) & 64 != 0
    }
    /// Native MultifaceBlock.canAttachTo on this state, seen in the attachment
    /// direction from the growth cell (the tested support face is opposite).
    pub(crate) fn supports_multiface(&self, st: u32, direction: u8) -> bool {
        self.multiface
            .get(st as usize)
            .is_some_and(|faces| faces & (1 << direction) != 0)
    }
    /// The actual FluidState type, not the block name (waterlogged plants and
    /// solids contain source water; liquid block levels may contain flowing fluid).
    pub(crate) fn fluid_name(&self, st: u32) -> &'static str {
        let source = self.native_predicates(st) & 128 != 0;
        if self.has_water(st) {
            if source {
                "minecraft:water"
            } else {
                "minecraft:flowing_water"
            }
        } else if self.name_of(st) == "minecraft:lava" {
            if source {
                "minecraft:lava"
            } else {
                "minecraft:flowing_lava"
            }
        } else {
            "minecraft:empty"
        }
    }
    /// Pinned `!getFluidState().isEmpty()`: the state carries fluid, which includes waterlogged
    /// plants and corals. The narrower native `liquid()` - only water, lava and bubble columns -
    /// is [`BReg::is_liquid_block`].
    pub(crate) fn is_liquid(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_FLUID_EMPTY == 0
    }
    /// Pinned `BlockStateBase.liquid()`. Exported for the audit; generation asks
    /// [`BReg::is_liquid`], which is the fluid-state question the call sites mean.
    pub(crate) fn is_liquid_block(&self, st: u32) -> bool {
        self.pred_of(st) & FACT_LIQUID != 0
    }
    /// The pinned `SupportType` face planes as a six-bit mask, for the audit and for the
    /// cross-check against the older single-plane assets.
    #[cfg(all(test, megu_vanilla_data))]
    pub(crate) fn face_plane(&self, st: u32, support: Support) -> u8 {
        let faces = self.faces.get(st as usize).copied().unwrap_or(0);
        ((faces >> (support as usize * 6)) & 0x3f) as u8
    }
    pub(crate) fn is_replaceable(&self, st: u32) -> bool {
        self.is_air(st)
            || self
                .st_fl
                .get(st as usize)
                .map(|f| f & FL_REPLACEABLE != 0)
                .unwrap_or(false)
    }
    /// Bounded shape update when an exposed template face supplies a newly
    /// placed ordinary full cube to an existing horizontal fence. The direction
    /// points FROM the fence TOWARDS the new neighbour, using the native
    /// DOWN/UP/NORTH/SOUTH/WEST/EAST indices.
    ///
    /// This is deliberately not a general BlockState.updateShape implementation.
    /// Fences also connect to eligible gates/fences and some non-full faces,
    /// and other block families have different rules. The solid-template path
    /// only adds full-cube neighbours, so it can prove this positive transition
    /// without fabricating negative/replacement transitions or runtime behavior.
    pub(crate) fn fence_after_full_neighbor(
        &self,
        state: u32,
        neighbor: u32,
        toward_neighbor: u8,
    ) -> Option<u32> {
        if !self.name_of(state).ends_with("_fence") {
            return None;
        }
        let key = match toward_neighbor {
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => return None,
        };
        // A fully colliding cube is not necessarily a valid fence support:
        // non-occluding blocks and vanilla's connection exceptions are excluded.
        if self.is_template_solid(neighbor) != Some(true)
            || !self.is_collision_shape_full_block(neighbor)
            || !self.is_solid_render(neighbor)
            || matches!(
                self.name_of(neighbor),
                "minecraft:barrier"
                    | "minecraft:carved_pumpkin"
                    | "minecraft:jack_o_lantern"
                    | "minecraft:melon"
                    | "minecraft:pumpkin"
            )
        {
            return None;
        }
        (self.get_prop(state, key).as_deref() == Some("false"))
            .then(|| self.with_prop(state, key, "true"))
    }

    /// The solid-template placer admits only ordinary full cube outputs.
    /// Adjacent panes connect to that face (including iron bars, whose name
    /// does not end in "_pane"). Other, non-full neighbors need their own
    /// native updateShape contract.
    pub(crate) fn pane_after_full_neighbor(
        &self,
        state: u32,
        neighbor: u32,
        toward_neighbor: u8,
    ) -> Option<u32> {
        let name = self.name_of(state);
        if !name.ends_with("_pane") && name != "minecraft:iron_bars" {
            return None;
        }
        let key = match toward_neighbor {
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => return None,
        };
        if self.is_template_solid(neighbor) != Some(true)
            || !self.is_collision_shape_full_block(neighbor)
            || !self.is_solid_render(neighbor)
        {
            return None;
        }
        (self.get_prop(state, key).as_deref() == Some("false"))
            .then(|| self.with_prop(state, key, "true"))
    }

    /// Recompute LOW/NONE wall sides for horizontal changes that are ordinary
    /// opaque full cubes, other walls, or air. With air above, a straight
    /// opposite two-sided wall suppresses its central post; corners, endpoints
    /// and T junctions retain it. Native TALL/covered walls need shape coverage
    /// checks and are intentionally not rewritten by this bounded rule.
    pub(crate) fn wall_after_full_neighbor(
        &self,
        state: u32,
        neighbor: u32,
        above: u32,
        toward_neighbor: u8,
    ) -> Option<u32> {
        if !self.name_of(state).ends_with("_wall") || !self.is_air(above) {
            return None;
        }
        let key = match toward_neighbor {
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => return None,
        };
        let other_name = self.name_of(neighbor);
        let cube = self.is_template_solid(neighbor) == Some(true)
            && self.is_collision_shape_full_block(neighbor)
            && self.is_solid_render(neighbor);
        let wanted = if cube || other_name.ends_with("_wall") {
            "low"
        } else if self.is_air(neighbor) {
            "none"
        } else {
            return None;
        };
        if ["north", "south", "west", "east"]
            .iter()
            .any(|side| self.get_prop(state, side).as_deref() == Some("tall"))
        {
            return None;
        }
        let next = self.with_prop(state, key, wanted);
        let north = self.get_prop(next, "north").as_deref() == Some("low");
        let south = self.get_prop(next, "south").as_deref() == Some("low");
        let east = self.get_prop(next, "east").as_deref() == Some("low");
        let west = self.get_prop(next, "west").as_deref() == Some("low");
        let straight = (north && south && !east && !west)
            || (east && west && !north && !south);
        let result = self.with_prop(next, "up", if straight { "false" } else { "true" });
        (result != state).then_some(result)
    }

    /// Bounded runtime counterpart for immediate air removal / full-cube
    /// replacement. This can disconnect a previously connected side. For
    /// non-full neighbors, other connection types (gates, fences, walls and
    /// panes) require independent native classification and are not guessed.
    pub(crate) fn connection_after_neighbor(
        &self,
        state: u32,
        neighbor: u32,
        above: u32,
        direction: u8,
    ) -> Option<u32> {
        if let Some(connected) = self.fence_after_full_neighbor(state, neighbor, direction) {
            return Some(connected);
        }
        if let Some(connected) = self.pane_after_full_neighbor(state, neighbor, direction) {
            return Some(connected);
        }
        if let Some(connected) = self.wall_after_full_neighbor(state, neighbor, above, direction) {
            return Some(connected);
        }
        let key = match direction {
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => return None,
        };
        let name = self.name_of(state);
        let other = self.name_of(neighbor);
        let fence = name.ends_with("_fence");
        let other_fence = other.ends_with("_fence");
        let fence_connect = fence && other_fence
            && ((name == "minecraft:nether_brick_fence")
                == (other == "minecraft:nether_brick_fence"));
        let pane = name.ends_with("_pane") || name == "minecraft:iron_bars";
        let other_pane = other.ends_with("_pane") || other == "minecraft:iron_bars";
        if fence_connect || (pane && other_pane) {
            return (self.get_prop(state, key).as_deref() != Some("true"))
                .then(|| self.with_prop(state, key, "true"));
        }
        if self.is_air(neighbor) && (fence || pane) {
            return (self.get_prop(state, key).as_deref() == Some("true"))
                .then(|| self.with_prop(state, key, "false"));
        }
        // The isolated post remains raised in this case. Do not silently
        // overwrite tall/multi-sided wall shape geometry with a guessed post.
        // This cleanup exists only for neighbors `wall_after_full_neighbor`
        // cannot classify; cubes, walls and air are already decided there, and
        // overriding their "low"/"none" verdicts here makes two adjacent walls
        // alternately disconnect and reconnect each other forever.
        let cube = self.is_template_solid(neighbor) == Some(true)
            && self.is_collision_shape_full_block(neighbor)
            && self.is_solid_render(neighbor);
        let unclassified = !cube && !other.ends_with("_wall") && !self.is_air(neighbor);
        if name.ends_with("_wall")
            && unclassified
            && self.is_air(above)
            && self.get_prop(state, "up").as_deref() == Some("true")
            && self.get_prop(state, key).as_deref() == Some("low")
            && ["north", "south", "west", "east"].iter().all(|other| {
                *other == key || self.get_prop(state, other).as_deref() == Some("none")
            })
        {
            return Some(self.with_prop(state, key, "none"));
        }
        None
    }

    /// Stair shape selection is a function of surrounding STAIR orientations,
    /// not whether the changed neighbor is a solid cube. After template writes,
    /// the caller supplies a write-through world view. The result is the state
    /// change only; waterlogged, half and facing properties are preserved.
    pub(crate) fn stair_after_neighbors(
        &self,
        state: u32,
        pos: (i32, i32, i32),
        mut get: impl FnMut((i32, i32, i32)) -> u32,
    ) -> Option<u32> {
        if !self.name_of(state).ends_with("_stairs") {
            return None;
        }
        let facing = self.get_prop(state, "facing")?;
        let half = self.get_prop(state, "half")?;
        let offset = |direction: &str| -> Option<(i32, i32, i32)> {
            Some(match direction {
                "north" => (0, 0, -1),
                "south" => (0, 0, 1),
                "west" => (-1, 0, 0),
                "east" => (1, 0, 0),
                _ => return None,
            })
        };
        let at = |(dx, dy, dz): (i32, i32, i32)| {
            (pos.0.wrapping_add(dx), pos.1.wrapping_add(dy), pos.2.wrapping_add(dz))
        };
        let (dx, _, dz) = offset(&facing)?;
        let front = get(at((dx, 0, dz)));
        let stair_face = |other: u32| -> Option<String> {
            (self.name_of(other).ends_with("_stairs")
                && self.get_prop(other, "half").as_deref() == Some(half.as_str()))
                .then(|| self.get_prop(other, "facing"))
                .flatten()
        };
        let perpendicular = |direction: &str| match facing.as_str() {
            "north" | "south" => matches!(direction, "east" | "west"),
            "east" | "west" => matches!(direction, "north" | "south"),
            _ => false,
        };
        let ccw = match facing.as_str() {
            "north" => "west",
            "south" => "east",
            "west" => "south",
            "east" => "north",
            _ => return None,
        };
        // Vanilla's canTakeShape checks the flank opposite the front stair's
        // turn, or the same direction as the back stair's turn. Without that
        // check a third aligned stair becomes an incorrect inside corner.
        let can_take = |side: &str, get: &mut dyn FnMut((i32, i32, i32)) -> u32| -> bool {
            let Some(o) = offset(side) else { return false };
            let s = get(at(o));
            !self.name_of(s).ends_with("_stairs")
                || self.get_prop(s, "half").as_deref() != Some(half.as_str())
                || self.get_prop(s, "facing").as_deref() != Some(facing.as_str())
        };
        let mut shape = "straight";
        if let Some(dir) = stair_face(front) {
            if perpendicular(&dir) {
                let opposite = match dir.as_str() {
                    "north" => "south",
                    "south" => "north",
                    "west" => "east",
                    "east" => "west",
                    _ => return None,
                };
                if can_take(opposite, &mut get) {
                    shape = if dir == ccw { "outer_left" } else { "outer_right" };
                }
            }
        }
        if shape == "straight" {
            // Native only reads the rear stair if the front did not already
            // establish an outer corner; keep scripted-world reads bounded.
            let back = get(at((-dx, 0, -dz)));
            if let Some(dir) = stair_face(back) {
                if perpendicular(&dir) && can_take(&dir, &mut get) {
                    shape = if dir == ccw { "inner_left" } else { "inner_right" };
                }
            }
        }
        (self.get_prop(state, "shape").as_deref() != Some(shape))
            .then(|| self.with_prop(state, "shape", shape))
    }

    /// `!Shapes.joinIsNotEmpty(testBox, faceShape, BooleanOp.ONLY_FIRST)`:
    /// every sub-cell of `test` (`[tx0, tz0, tx1, tz1]`) is inside at least one rect.
    pub(crate) fn rects_cover(rects: &[[f64; 4]], test: [f64; 4]) -> bool {
        if rects.is_empty() {
            return false;
        }
        let [tx0, tz0, tx1, tz1] = test;
        let mut xs = Vec::with_capacity(rects.len() * 2 + 2);
        let mut zs = Vec::with_capacity(rects.len() * 2 + 2);
        xs.push(tx0);
        xs.push(tx1);
        zs.push(tz0);
        zs.push(tz1);
        for &[bx0, bz0, bx1, bz1] in rects {
            if bx1 > tx0 + 1.0e-9 && bx0 < tx1 - 1.0e-9 && bz1 > tz0 + 1.0e-9 && bz0 < tz1 - 1.0e-9
            {
                xs.push(bx0.clamp(tx0, tx1));
                xs.push(bx1.clamp(tx0, tx1));
                zs.push(bz0.clamp(tz0, tz1));
                zs.push(bz1.clamp(tz0, tz1));
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        zs.sort_by(|a, b| a.total_cmp(b));
        for xw in xs.windows(2) {
            if xw[1] - xw[0] <= 1.0e-9 {
                continue;
            }
            let mx = 0.5 * (xw[0] + xw[1]);
            for zw in zs.windows(2) {
                if zw[1] - zw[0] <= 1.0e-9 {
                    continue;
                }
                let mz = 0.5 * (zw[0] + zw[1]);
                if !rects
                    .iter()
                    .any(|&[bx0, bz0, bx1, bz1]| bx0 <= mx && mx <= bx1 && bz0 <= mz && mz <= bz1)
                {
                    return false;
                }
            }
        }
        true
    }

    fn wall_exception_for_connection(&self, state: u32) -> bool {
        let name = self.name_of(state);
        let bare = name.strip_prefix("minecraft:").unwrap_or(name);
        name.ends_with("_leaves")
            || matches!(
                bare,
                "barrier" | "carved_pumpkin" | "jack_o_lantern" | "melon" | "pumpkin"
            )
            || self.in_tag(state, "minecraft:shulker_boxes")
    }

    fn wall_connects_to(&self, neighbor: u32, direction_toward_neighbor: u8) -> bool {
        let opposite = direction_toward_neighbor ^ 1;
        let sturdy = self.is_face_sturdy(neighbor, opposite, Support::Full);
        let name = self.name_of(neighbor);
        let bare = name.strip_prefix("minecraft:").unwrap_or(name);
        let fence_gate = bare.ends_with("_fence_gate")
            && match self.get_prop(neighbor, "facing").as_deref() {
                Some("north" | "south") => matches!(opposite, 4 | 5),
                Some("west" | "east") => matches!(opposite, 2 | 3),
                _ => false,
            };
        self.in_tag(neighbor, "minecraft:walls")
            || (!self.wall_exception_for_connection(neighbor) && sturdy)
            || bare.ends_with("_pane")
            || bare == "iron_bars"
            || fence_gate
    }

    /// Full vanilla `WallBlock.updateShape`.
    pub(crate) fn wall_after_neighbor(
        &self,
        state: u32,
        direction: u8,
        neighbor: u32,
        above_fn: impl FnOnce() -> u32,
    ) -> u32 {
        if direction == 0 {
            return state;
        }
        let connected = |key: &str| self.get_prop(state, key).as_deref() != Some("none");
        let (north, south, west, east, above) = if direction == 1 {
            (
                connected("north"),
                connected("south"),
                connected("west"),
                connected("east"),
                neighbor,
            )
        } else {
            let north = if direction == 2 {
                self.wall_connects_to(neighbor, 2)
            } else {
                connected("north")
            };
            let south = if direction == 3 {
                self.wall_connects_to(neighbor, 3)
            } else {
                connected("south")
            };
            let west = if direction == 4 {
                self.wall_connects_to(neighbor, 4)
            } else {
                connected("west")
            };
            let east = if direction == 5 {
                self.wall_connects_to(neighbor, 5)
            } else {
                connected("east")
            };
            (north, south, west, east, above_fn())
        };
        let rects: Vec<[f64; 4]> = self
            .collision_boxes(above)
            .filter(|(min, max)| min[1] <= 1.0e-7 && max[1] > 1.0e-7)
            .map(|(min, max)| [min[0], min[2], max[0], max[2]])
            .collect();
        let side_val = |want: bool, t: [f64; 4]| -> &'static str {
            if !want {
                "none"
            } else if Self::rects_cover(&rects, t) {
                "tall"
            } else {
                "low"
            }
        };
        let n_val = side_val(north, [7.0 / 16.0, 0.0, 9.0 / 16.0, 9.0 / 16.0]);
        let s_val = side_val(south, [7.0 / 16.0, 7.0 / 16.0, 9.0 / 16.0, 1.0]);
        let w_val = side_val(west, [0.0, 7.0 / 16.0, 9.0 / 16.0, 9.0 / 16.0]);
        let e_val = side_val(east, [7.0 / 16.0, 7.0 / 16.0, 1.0, 9.0 / 16.0]);

        let above_wall_up = (self.name_of(above).ends_with("_wall")
            || self.in_tag(above, "minecraft:walls"))
            && self.get_prop(above, "up").as_deref() == Some("true");
        let up_val = if above_wall_up {
            true
        } else {
            let n_none = n_val == "none";
            let s_none = s_val == "none";
            let w_none = w_val == "none";
            let e_none = e_val == "none";
            let raise = (n_none && s_none && w_none && e_none)
                || (n_none != s_none)
                || (w_none != e_none);
            if raise {
                true
            } else if (n_val == "tall" && s_val == "tall") || (w_val == "tall" && e_val == "tall")
            {
                false
            } else {
                self.in_tag(above, "minecraft:wall_post_override")
                    || Self::rects_cover(&rects, [7.0 / 16.0, 7.0 / 16.0, 9.0 / 16.0, 9.0 / 16.0])
            }
        };
        let mut next = self.with_prop(state, "north", n_val);
        next = self.with_prop(next, "south", s_val);
        next = self.with_prop(next, "west", w_val);
        next = self.with_prop(next, "east", e_val);
        self.with_prop(next, "up", if up_val { "true" } else { "false" })
    }

    /// `StructurePiece.SHAPE_CHECK_BLOCKS.contains(state.getBlock())`: the blocks whose
    /// `placeBlock` marks the cell with `ChunkAccess.markPosForPostprocessing`, so the owning
    /// chunk's `LevelChunk.postProcessGeneration` recomputes the connection shape when it is
    /// promoted.
    ///
    /// The membership is a code identity set of exactly eleven blocks, which the pinned
    /// behaviour artifact carries as the per-block `shapeCheckBlock` column — the other fence
    /// woods, glass panes and the soul/redstone torch family are deliberately absent, and
    /// `#minecraft:fences` would broaden the predicate, so a tag is not the owner here. A
    /// checkout without the artifact answers `false`, the direction that skips a post-process
    /// mark rather than marking every placement.
    pub(crate) fn needs_postprocess_shape(&self, st: u32) -> bool {
        block_behaviour_facts().is_some_and(|facts| facts.shape_check_block(self.name_of(st)))
    }

    /// The side a torch/lantern family member reads as its support and the
    /// `Support` plane vanilla asks on it:
    ///
    /// - floor torches and floor lanterns: `canSupportCenter` of the block
    ///   below (`TorchBlock.canSurvive` / `LanternBlock.canSurvive`)
    /// - hanging lanterns: `canSupportCenter` of the block above
    /// - wall torches: the three-argument `isFaceSturdy` (FULL) of the block
    ///   behind (`WallTorchBlock.canSurvive` -> `WallTorchBlock.canAttach`)
    ///
    /// Returns `(direction_from_the_block_toward_its_support, plane)` using the
    /// native direction indices (`down/up/north/south/west/east` = `0..=5`), or
    /// `None` for states outside the family. `updateShape` re-asks this face
    /// whenever a change lands on the support side, so a support replaced by a
    /// non-sturdy block (not only air/liquid) also drops the attached block.
    pub(crate) fn attached_support(&self, state: u32) -> Option<(u8, Support)> {
        let name = self.name_of(state);
        match name {
            "minecraft:torch" | "minecraft:soul_torch" | "minecraft:redstone_torch" => {
                Some((0, Support::Center))
            }
            "minecraft:wall_torch"
            | "minecraft:soul_wall_torch"
            | "minecraft:redstone_wall_torch" => {
                let face = self.get_prop(state, "facing");
                let behind = match face.as_deref() {
                    Some("north") => 3,
                    Some("south") => 2,
                    Some("west") => 5,
                    Some("east") => 4,
                    _ => return None,
                };
                Some((behind, Support::Full))
            }
            "minecraft:lantern" | "minecraft:soul_lantern" => {
                let hanging = self.get_prop(state, "hanging");
                Some((
                    if hanging.as_deref() == Some("true") { 1 } else { 0 },
                    Support::Center,
                ))
            }
            _ => None,
        }
    }

    /// Re-ask a torch/lantern family's support rule after the direct support
    /// cell changes. The direction points FROM the fragile block TOWARDS its
    /// support, in the six native direction indices. Vanilla `updateShape`
    /// does not merely test air/liquid: replacing stone with leaves, a fence,
    /// or another non-supporting block breaks the attachment too.
    ///
    /// Rails, buttons, plates, plants and conditional multi-block shapes are
    /// separate contracts; `attached_support` owns this shared attachment
    /// table for the families whose support rule is a single face.
    pub(crate) fn fragile_loses_support(
        &self,
        state: u32,
        toward_support: u8,
        new_support: u32,
    ) -> bool {
        self.attached_support(state)
            .is_some_and(|(attach, plane)| {
                attach == toward_support
                    && !self.is_face_sturdy(new_support, toward_support ^ 1, plane)
            })
    }

    /// set a property by name on a resolved state; missing -> unchanged
    pub(crate) fn with_prop(&self, st: u32, prop: &str, val: &str) -> u32 {
        let bi = match self.st_blk.get(st as usize) {
            Some(&b) => b,
            None => return st,
        };
        let ps = &self.props[bi as usize];
        let off = st.saturating_sub(self.st_lo[bi as usize]);
        for (i, p) in ps.iter().enumerate() {
            if p.name != prop {
                continue;
            }
            let mult: u64 = ps[i + 1..]
                .iter()
                .map(|q| q.vals.len().max(1) as u64)
                .product();
            let len = p.vals.len().max(1) as u64;
            let digit = (off as u64).checked_div(mult).map_or(0, |q| q % len);
            if let Some(nd) = p.vals.iter().position(|v| v == val) {
                // Move this property's digit to `nd` by the difference, NOT by
                // (nd + len - digit) % len. The offset already carries digit*mult, so
                // the wrapping form adds a positive delta where the answer needed a
                // negative one: setting age 15 back to 0 landed one state past the end
                // of the block and produced a jukebox.
                let o = off as i64 + (nd as i64 - digit as i64) * mult as i64;
                if o < 0 {
                    return st;
                }
                return self.st_lo[bi as usize] + o as u32;
            }
            return st;
        }
        st
    }
    /// LeavesBlock.getOptionalDistance: LOGS are zero; otherwise require
    /// the integer `distance` property with domain 1..=7, not scaffolding's 0..=7.
    pub(crate) fn distance_from_log(&self, st: u32) -> Option<u8> {
        if self.in_tag(st, "minecraft:logs") {
            return Some(0);
        }
        let bi = *self.st_blk.get(st as usize)? as usize;
        let p = self.props[bi].iter().find(|p| p.name == "distance")?;
        if p.vals.len() != 7
            || !p
                .vals
                .iter()
                .zip(1..=7)
                .all(|(v, d)| v.parse::<u8>().ok() == Some(d))
        {
            return None;
        }
        self.get_prop(st, "distance")?.parse().ok()
    }

    /// `minecraft:name[a=1,b=2]` with the property names sorted, the same spelling the
    /// region reader emits for a saved chunk. Whole-chunk comparison needs this: a name-only
    /// diff counts a stair facing the wrong way as equal.
    pub(crate) fn canonical_state(&self, st: u32) -> String {
        let Some(blk) = self.st_blk.get(st as usize).map(|b| *b as usize) else {
            return format!("<state {st} outside the registry>");
        };
        let name = self.bname.get(blk).cloned().unwrap_or_default();
        let mut parts: Vec<String> = self
            .props
            .get(blk)
            .map(|props| {
                props
                    .iter()
                    .filter_map(|p| self.get_prop(st, &p.name).map(|v| format!("{}={}", p.name, v)))
                    .collect()
            })
            .unwrap_or_default();
        parts.sort();
        if parts.is_empty() {
            name
        } else {
            format!("{}[{}]", name, parts.join(","))
        }
    }

    pub(crate) fn get_prop(&self, st: u32, prop: &str) -> Option<String> {
        let bi = *self.st_blk.get(st as usize)?;
        let ps = &self.props[bi as usize];
        let off = st.saturating_sub(self.st_lo[bi as usize]);
        for (i, p) in ps.iter().enumerate() {
            if p.name != prop {
                continue;
            }
            let mult: u64 = ps[i + 1..]
                .iter()
                .map(|q| q.vals.len().max(1) as u64)
                .product();
            let len = p.vals.len().max(1) as u64;
            let d = (off as u64).checked_div(mult).map_or(0, |q| q % len);
            return p.vals.get(d as usize).cloned();
        }
        None
    }
    /// Maximum numeric value of an integer blockstate property (e.g. `age`),
    /// read directly from the loaded 1.21.1 blockstate property table.
    pub(crate) fn prop_max_u8(&self, st: u32, prop: &str) -> Option<u8> {
        let bi = *self.st_blk.get(st as usize)?;
        self.props[bi as usize]
            .iter()
            .find(|p| p.name == prop)?
            .vals
            .iter()
            .filter_map(|v| v.parse::<u8>().ok())
            .max()
    }
    pub(crate) fn has_prop(&self, name: &str, prop: &str) -> bool {
        self.idx
            .get(&ns_name(name))
            .map(|&bi| self.props[bi as usize].iter().any(|p| p.name == prop))
            .unwrap_or(false)
    }
    /// Ordered members of a block tag, as `getRandomElement(tag, random)` sees them.
    pub(crate) fn tag_members(&self, tag: &str) -> &[u32] {
        self.tag_order
            .get(&ns_name(tag))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// A block index (a tag member) as its default state id.
    pub(crate) fn default_state(&self, block_idx: u32) -> u32 {
        self.dfl.get(block_idx as usize).copied().unwrap_or(0)
    }

    /// Packed tag membership for `st`. The name resolves through a memoized
    /// slot and the state test is one bit AND — no hashing or set probing per
    /// candidate cell.
    pub(crate) fn in_tag(&self, st: u32, tag: &str) -> bool {
        let Some(&bi) = self.st_blk.get(st as usize) else {
            return false;
        };
        let Some(id) = self.tag_id(tag) else {
            return false;
        };
        let bits = &self.tag_bits[id as usize];
        let u = bi as usize;
        u >> 6 < bits.len() && (bits[u >> 6] & (1u64 << (u & 63))) != 0
    }

    /// Resolve a tag name to its dense id. Call-site names are string literals,
    /// so the same `&str` recurs for thousands of cells; a direct-mapped slot
    /// keyed on the pointer's bits memoizes the resolution. The stored name is
    /// always compared before trusting the slot, so a collision — or a
    /// recycled allocation — costs a miss, never a wrong answer.
    #[inline]
    fn tag_id(&self, tag: &str) -> Option<u32> {
        let slot = (tag.as_ptr() as usize).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            >> (usize::BITS - TAG_CACHE_SLOTS.trailing_zeros());
        let entry = self.tag_cache[slot].load(Ordering::Relaxed);
        if entry != 0 {
            let id = (entry - 1) as usize;
            if self.tag_name_eq(id, tag) {
                return Some(id as u32);
            }
        }
        let id = self.resolve_tag(tag)?;
        self.tag_cache[slot].store(id as u64 + 1, Ordering::Relaxed);
        Some(id)
    }

    /// Whether dense tag `id`'s canonical name is what `tag` resolves to —
    /// either verbatim or through the `minecraft:` prefix `ns_name` adds.
    #[inline]
    fn tag_name_eq(&self, id: usize, tag: &str) -> bool {
        let name = self.tag_names[id].as_ref();
        name == tag
            || (!tag.contains(':') && name.strip_prefix("minecraft:") == Some(tag))
    }

    /// The cold half of `in_tag`: canonical-name lookup in `tag_ids`, with the
    /// `minecraft:` prefix fallback `ns_name` documents. Runs once per distinct
    /// name thanks to `tag_cache`.
    fn resolve_tag(&self, tag: &str) -> Option<u32> {
        if let Some(&id) = self.tag_ids.get(tag) {
            return Some(id);
        }
        if !tag.contains(':') {
            let qualified = format!("minecraft:{tag}");
            return self.tag_ids.get(qualified.as_str()).copied();
        }
        None
    }
}

// ---------- dynamic mod block facts (`mod-suite`) ----------
//
// A dynamically registered block arrives with no generated fact-table row, so
// `extend_create_registry` derives per-state physical facts from the block id
// and this state's property pairs. The derivation is namespace-agnostic and
// generic — name and property vocabulary only, never a mod id — so any mod
// block registered through this path gets vanilla-like opacity, luminance,
// collision, face sturdiness and tag membership without a per-mod table.

/// Shape family a mod block's id implies. First match wins, in the order
/// [`mod_block_shape`] checks them.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModShape {
    /// Torches, rails, plants and wire: no collision, no opacity.
    Empty,
    /// Glassy fittings and thin mechanical mounts block motion without a
    /// full-cube collision and pass light.
    Thin,
    /// Slabs, stairs, fences and friends cover part of the cube and dim
    /// light by one level.
    Partial,
    /// `*leaves*`: a full-cube body that still passes most light.
    Leaves,
    /// Fluid blocks by name (`*_water`, `*_lava`, `*_fluid`, `*_liquid`).
    Liquid,
    /// The default: an opaque full cube.
    Full,
}

/// Classify a mod block by its path (the part after `namespace:`). The
/// keyword lists are deliberately generic; an unrecognised block answers
/// `Full`, the safe opaque-cube default.
#[cfg(feature = "mod-suite")]
fn mod_block_shape(path: &str) -> ModShape {
    // `_block` names are cubes first: `grass_block` must not read as `grass`.
    if path == "block" || path.ends_with("_block") {
        return ModShape::Full;
    }
    // Suffixes, not substrings: `fluid_pipe` and `water_wheel` are mounts,
    // not fluids.
    if ["water", "lava", "fluid", "liquid"]
        .iter()
        .any(|k| path.ends_with(k))
    {
        return ModShape::Liquid;
    }
    if path.contains("leaves") {
        return ModShape::Leaves;
    }
    // Empty-collision fittings: they stop neither light nor entities.
    const EMPTY: &[&str] = &[
        "torch", "rail", "flower", "sapling", "crop", "vine", "wire", "button",
        "lever", "sign", "banner", "candle", "mushroom", "fern", "coral",
        "reed", "lichen", "grass", "plant", "seed",
    ];
    if EMPTY.iter().any(|k| path.contains(k)) {
        return ModShape::Empty;
    }
    // Thin mounts and glassy fittings block motion — usually carrying the
    // machine's working parts — without a full-cube collision.
    const THIN: &[&str] = &[
        "glass", "pane", "grate", "bars", "chain", "lantern", "pipe", "shaft",
        "belt", "cogwheel", "wheel", "funnel", "chute", "spout", "depot",
        "basin", "pump", "bearing", "ladder", "scaffold", "frame",
        "pressure_plate", "door", "trapdoor", "hopper", "cauldron", "anvil",
        "conduit",
    ];
    if THIN.iter().any(|k| path.contains(k)) {
        return ModShape::Thin;
    }
    // Partial occluders cover part of the cube; `bed` is a suffix so
    // `bedrock` still reads as the full cube it is.
    const PARTIAL: &[&str] = &[
        "slab", "stair", "fence", "wall", "carpet", "snow", "path", "farmland",
    ];
    if PARTIAL.iter().any(|k| path.contains(k)) || path.ends_with("_bed") {
        return ModShape::Partial;
    }
    ModShape::Full
}

/// Emission a mod block state's name implies, before properties adjust it:
/// `magma` is a dull 7, the rest of the emitter vocabulary a torch-like 14.
/// `lit`/`powered`/`blaze` properties then raise or clear it per state.
#[cfg(feature = "mod-suite")]
fn mod_state_luminance(path: &str, prop_pairs: &[(String, String)]) -> u8 {
    let base = if path.contains("magma") {
        7
    } else if [
        "lamp",
        "lantern",
        "torch",
        "glow",
        "blaze_burner",
        "light",
        "crystal",
        "luminous",
        "forge",
    ]
    .iter()
    .any(|k| path.contains(k))
    {
        14
    } else {
        0
    };
    let mut luminance = base;
    for (key, value) in prop_pairs {
        match (key.as_str(), value.as_str()) {
            ("lit", "true") => luminance = 15,
            ("lit", _) => luminance = 0,
            ("blaze", level) => {
                luminance = match level {
                    "seething" => 15,
                    "kindled" => 11,
                    "smouldering" => 7,
                    _ => 0,
                }
            }
            // `powered` only lights blocks that read as lamps or burners.
            ("powered", "true") if base > 0 => luminance = 15,
            _ => {}
        }
    }
    luminance.min(15)
}

/// The resolved per-state facts `extend_create_registry` writes into the
/// dense columns.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModBlockFacts {
    /// The packed predicate byte (`pred` column).
    pub(crate) pred: u8,
    /// The packed light byte, `emission << 4 | opacity`.
    pub(crate) light: u8,
    /// The three `Support` face planes (`faces` column).
    pub(crate) faces: u32,
    /// The `native_predicates` byte: heightmap bits plus the water pair.
    pub(crate) native: u8,
}

/// Derive one modded state's physical facts from its block id and resolved
/// property pairs. Full solids answer like vanilla stone: opacity 15,
/// `BLOCKS_MOTION | SOLID_RENDER | COLLISION_FULL | FLUID_EMPTY`, all six
/// faces sturdy on every support plane, so sunlight is blocked, entities
/// collide, redstone conducts and torches/rails/buttons attach. Decorative
/// shapes answer the transparent/partial facts their family implies, and
/// `waterlogged=true` always clears the empty-fluid bit.
#[cfg(feature = "mod-suite")]
pub(crate) fn derive_mod_block_facts(
    block_id: &str,
    prop_pairs: &[(String, String)],
) -> ModBlockFacts {
    let path = block_id.rsplit(':').next().unwrap_or(block_id);
    let shape = mod_block_shape(path);
    let waterlogged = prop_pairs
        .iter()
        .any(|(k, v)| k == "waterlogged" && v == "true");
    let mut opacity = match shape {
        ModShape::Empty | ModShape::Thin => 0,
        ModShape::Partial | ModShape::Leaves | ModShape::Liquid => 1,
        ModShape::Full => 15,
    };
    if waterlogged {
        opacity = opacity.max(1);
    }
    let mut pred = match shape {
        ModShape::Empty => FACT_COLLISION_EMPTY | FACT_FLUID_EMPTY,
        ModShape::Thin | ModShape::Partial => FACT_BLOCKS_MOTION | FACT_FLUID_EMPTY,
        ModShape::Leaves => {
            FACT_BLOCKS_MOTION | FACT_SOLID_RENDER | FACT_COLLISION_FULL
                | FACT_FLUID_EMPTY
        }
        ModShape::Liquid => FACT_LIQUID | FACT_COLLISION_EMPTY,
        ModShape::Full => {
            FACT_BLOCKS_MOTION | FACT_SOLID_RENDER | FACT_FLUID_EMPTY
                | FACT_COLLISION_FULL
        }
    };
    if waterlogged {
        pred &= !FACT_FLUID_EMPTY;
    }
    let faces = match shape {
        ModShape::Full | ModShape::Leaves => 0x003f_3f3f,
        _ => 0,
    };
    // `native_predicates`: WORLD_SURFACE counts every non-air state,
    // OCEAN_FLOOR and MOTION_BLOCKING count colliders and fluids with the
    // no-leaves variant skipping Leaves, and bits 64/128 mark water
    // carriers (a waterlogged mount or a `*_water` fluid).
    let mut native = 2;
    if pred & FACT_BLOCKS_MOTION != 0 || pred & FACT_LIQUID != 0 {
        native |= 4 | 8;
        if shape != ModShape::Leaves {
            native |= 16;
        }
    }
    if waterlogged || path.ends_with("water") {
        native |= 64 | 128;
    }
    ModBlockFacts {
        pred,
        light: (mod_state_luminance(path, prop_pairs) << 4) | (opacity & 0x0f),
        faces,
        native,
    }
}

/// The vanilla block tags a modded block's id implies, namespace-agnostic:
/// `*_planks` -> `minecraft:planks`, `*_leaves` -> `minecraft:leaves`,
/// `*_ore` and solid blocks -> `minecraft:mineable/pickaxe`, wood-family
/// solids -> `minecraft:mineable/axe`.
#[cfg(feature = "mod-suite")]
fn mod_block_tag_names(path: &str, shape: ModShape) -> Vec<&'static str> {
    let mut tags = Vec::new();
    if path.contains("leaves") {
        tags.push("minecraft:leaves");
        tags.push("minecraft:mineable/hoe");
    }
    if path.ends_with("_bed") {
        tags.push("minecraft:beds");
    }
    if path.ends_with("_planks") {
        tags.push("minecraft:planks");
    }
    if path.ends_with("_log") || path.ends_with("_logs") {
        tags.push("minecraft:logs");
    }
    if path.ends_with("_slab") {
        tags.push("minecraft:slabs");
    }
    if path.ends_with("_stairs") {
        tags.push("minecraft:stairs");
    }
    if path.ends_with("_fence") {
        tags.push("minecraft:fences");
    }
    if path.ends_with("_fence_gate") {
        tags.push("minecraft:fence_gates");
    }
    if path.ends_with("_wall") {
        tags.push("minecraft:walls");
    }
    if path.ends_with("_door") {
        tags.push("minecraft:doors");
    }
    if path.ends_with("_trapdoor") {
        tags.push("minecraft:trapdoors");
    }
    if path.ends_with("_rail") {
        tags.push("minecraft:rails");
    }
    // The flag LUT's climbable table (ladders, vines, scaffolding) names the
    // modded ids that belong on the vanilla climbable tag.
    if megu_core::block_flags_lut::classify_name(path)
        & megu_core::block_flags_lut::FLAG_CLIMBABLE
        != 0
    {
        tags.push("minecraft:climbable");
    }
    let woody =
        path.contains("plank") || path.ends_with("_log") || path.contains("wood");
    if path.ends_with("_ore") || matches!(shape, ModShape::Full | ModShape::Partial) {
        tags.push(if woody {
            "minecraft:mineable/axe"
        } else {
            "minecraft:mineable/pickaxe"
        });
    }
    tags
}

/// Every `datapacks/<pack>/data/<ns>/tags/<sub>/**.json` as `ns:path` -> bytes.
///
/// The packs are walked in precedence order — `datapacks/vanilla` first, because
/// it is the lowest-priority layer, then the rest by name — and `insert` keeps
/// the last write, so the highest-priority pack supplies a tag id that two packs
/// define. Walking `read_dir("datapacks")` left that to the filesystem, so a pack
/// that redefined a tag applied or vanished with the directory's on-disk order.
/// The explicit `/datapack enable` order is a runtime overlay this disk-only
/// reader cannot see, exactly like every other `datapacks/` scan at boot.
fn dp_tag_files(sub: &str) -> HashMap<String, Vec<u8>> {
    let mut m = HashMap::new();
    // Base vanilla tags from `MEGU_VANILLA_JAR` when no extracted
    // `datapacks/vanilla` directory is present (mirrors `datapack.rs` /
    // `worldgen.rs` / `commands_core.rs`); filesystem packs override below.
    let jar_prefix = format!("minecraft/tags/{sub}/");
    for (rel, bytes) in crate::pack_source::vanilla_jar_data_files(&jar_prefix) {
        if let Some(stem) = rel.strip_suffix(".json") {
            m.insert(format!("minecraft:{stem}"), bytes.to_vec());
        }
    }
    for pack in crate::pack_source::pack_dirs() {
        let root = pack.join("data");
        if let Ok(nss) = std::fs::read_dir(&root) {
            for ns in nss.flatten() {
                let dir = ns.path().join(format!("tags/{}", sub));
                let mut stack = vec![dir.clone()];
                while let Some(d) = stack.pop() {
                    if let Ok(rd) = std::fs::read_dir(&d) {
                        for e in rd.flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                stack.push(p);
                            } else if p.extension().map(|x| x == "json").unwrap_or(false) {
                                if let Ok(rel) = p.strip_prefix(&dir) {
                                    let key = format!(
                                        "{}:{}",
                                        ns.file_name().to_string_lossy(),
                                        rel.with_extension("").to_string_lossy()
                                    );
                                    if let Ok(b) = std::fs::read(&p) {
                                        m.insert(key, b);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    m
}

pub(crate) fn reg_props_axis(name: &str) -> Option<()> {
    breg().and_then(|r| r.has_prop(name, "axis").then_some(()))
}

// ---------- loader-agnostic dynamic blocks and items ----------
//
// A loader — Fabric, NeoForge, the WASM runtime, a datapack — states what a block or an item
// is; this section is the neutral vocabulary it states it in. Nothing here reads a name's
// spelling to decide a property: light emission, opacity, hardness, solidity and
// replaceability come from the entry, and a block's drop is the item its loader registered
// under the same name. The Create adapter keeps its own path (`BReg::extend_mod_blocks`), so
// nothing about that lane moves.

/// One loader-supplied block: the vocabulary every loader maps its own block properties into.
#[derive(Clone, Debug)]
pub(crate) struct DynamicBlockEntry {
    /// The canonical `namespace:path` the block registers under, e.g. `mymod:glow_crystal`.
    pub(crate) name: String,
    /// `getLightEmission()`, clamped into `0..=15` when the columns are built.
    pub(crate) light_emission: u8,
    /// `getLightBlock()`, clamped into `0..=15` when the columns are built.
    pub(crate) light_opacity: u8,
    /// `destroyTime`: negative means unbreakable, exactly as in vanilla.
    pub(crate) hardness: f32,
    /// `blocksMotion()` with a full collision cube: what an opaque block answers.
    pub(crate) is_solid: bool,
    /// `isReplaceable()`: whether a placement may overwrite the block.
    pub(crate) is_replaceable: bool,
    /// The block's own property table in `state_of` order — the last property varies fastest,
    /// exactly like a vanilla block's.
    pub(crate) properties: Vec<(String, Vec<String>)>,
}

impl DynamicBlockEntry {
    /// An opaque, unreplaceable block at `hardness`, with no light and no properties: the shape
    /// most loaders' plain blocks take. The other fields stay writable, so a loader states the
    /// rest by assignment instead of through a builder that would guess at it.
    pub(crate) fn new(name: &str, hardness: f32) -> Self {
        Self {
            name: name.to_string(),
            light_emission: 0,
            light_opacity: 15,
            hardness,
            is_solid: true,
            is_replaceable: false,
            properties: Vec::new(),
        }
    }
}

/// How many loader-supplied blocks one process may register: the bound that keeps a hostile or
/// broken pack from growing the table without limit.
pub(crate) const MAX_DYNAMIC_MOD_BLOCKS: usize = 4096;
/// How many loader-supplied items one process may register, for the same reason.
pub(crate) const MAX_DYNAMIC_MOD_ITEMS: usize = 4096;
/// Cartesian states one loader-supplied block may expand to. A property table past this is
/// refused rather than truncated: a state id the loader cannot address is a loader bug, and
/// keeping a subset would hide it behind wrong state ids.
pub(crate) const MAX_DYNAMIC_BLOCK_STATES: usize = 4096;

/// One loader-supplied item: its canonical name and the stack size it declared.
struct DynamicModItem {
    name: String,
    max_stack: u8,
}

/// What loaders have contributed, in registration order.
#[derive(Default)]
struct DynamicModRegistry {
    blocks: Vec<DynamicBlockEntry>,
    /// Canonical block name -> index in `blocks`.
    block_by_name: HashMap<String, usize>,
    items: Vec<DynamicModItem>,
    /// Canonical item name -> index in `items`, which is also its id offset.
    item_by_name: HashMap<String, usize>,
}

static DYNAMIC_MOD: std::sync::OnceLock<std::sync::RwLock<DynamicModRegistry>> =
    std::sync::OnceLock::new();

/// How many blocks and items are registered, mirrored outside the lock: a world no loader
/// touched answers a lookup without taking it.
static DYNAMIC_MOD_BLOCK_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static DYNAMIC_MOD_ITEM_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn dynamic_mod_registry() -> &'static std::sync::RwLock<DynamicModRegistry> {
    DYNAMIC_MOD.get_or_init(|| std::sync::RwLock::new(DynamicModRegistry::default()))
}

/// The id of the item in `index`-th registration slot. The adapter range sits between
/// [`DYNAMIC_MOD_ITEM_BASE`] and it, so the two tables cannot overlap.
fn dynamic_mod_item_id_at(index: usize) -> i64 {
    DYNAMIC_MOD_ITEM_BASE + ADAPTER_ITEM_RANGE + index as i64
}

/// Register loader-supplied blocks and answer how many of `entries` are now registered.
///
/// A name that is not a valid [`megu_core::id::ResourceLocation`] is refused, as is anything
/// past [`MAX_DYNAMIC_MOD_BLOCKS`]. Registering a name twice keeps one block with the metadata
/// of its **first** declaration — the state ids a loaded world already carries were built from
/// it — so a loader that needs a different value clears the table and registers again.
///
/// The blocks reach the dense registry columns through [`BReg::extend_dynamic_blocks`], which
/// runs when the registry loads; registering after that answers metadata through
/// [`dynamic_mod_block`] but appends no states, because a state id already handed out cannot
/// change meaning.
pub(crate) fn register_dynamic_mod_blocks(entries: &[DynamicBlockEntry]) -> usize {
    let mut registry = dynamic_mod_registry()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    let mut accepted = 0;
    for entry in entries {
        let Ok(name) = megu_core::id::ResourceLocation::parse(entry.name.trim()) else {
            continue;
        };
        if registry.block_by_name.contains_key(name.as_str()) {
            accepted += 1;
            continue;
        }
        if registry.blocks.len() >= MAX_DYNAMIC_MOD_BLOCKS {
            continue;
        }
        let mut stored = entry.clone();
        stored.name = name.as_str().to_string();
        let idx = registry.blocks.len();
        registry.block_by_name.insert(stored.name.clone(), idx);
        registry.blocks.push(stored);
        accepted += 1;
    }
    DYNAMIC_MOD_BLOCK_COUNT.store(registry.blocks.len(), Ordering::Release);
    accepted
}

/// Register a loader-supplied item and answer its id, or the id its name already owns.
///
/// Ids are deterministic and bounded: the first item a process registers is
/// `DYNAMIC_MOD_ITEM_BASE + ADAPTER_ITEM_RANGE` and each later one takes the next slot, so the
/// answer depends only on the loader's registration order. `None` means the name is not a valid
/// resource location or the item table is already at [`MAX_DYNAMIC_MOD_ITEMS`]. `max_stack` is
/// clamped into `1..=64`.
pub(crate) fn register_dynamic_mod_item(name: &str, max_stack: u8) -> Option<i64> {
    let name = megu_core::id::ResourceLocation::parse(name.trim()).ok()?;
    let max_stack = max_stack.clamp(1, 64);
    let mut registry = dynamic_mod_registry()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(&index) = registry.item_by_name.get(name.as_str()) {
        return Some(dynamic_mod_item_id_at(index));
    }
    if registry.items.len() >= MAX_DYNAMIC_MOD_ITEMS {
        return None;
    }
    let index = registry.items.len();
    registry
        .item_by_name
        .insert(name.as_str().to_string(), index);
    registry.items.push(DynamicModItem {
        name: name.as_str().to_string(),
        max_stack,
    });
    DYNAMIC_MOD_ITEM_COUNT.store(registry.items.len(), Ordering::Release);
    Some(dynamic_mod_item_id_at(index))
}

/// A registered block's entry, or `None` for a name nothing registered.
pub(crate) fn dynamic_mod_block(name: &str) -> Option<DynamicBlockEntry> {
    if DYNAMIC_MOD_BLOCK_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let name = megu_core::id::ResourceLocation::parse(name.trim()).ok()?;
    let registry = dynamic_mod_registry()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let index = *registry.block_by_name.get(name.as_str())?;
    registry.blocks.get(index).cloned()
}

/// The id of a registered item, by name.
pub(crate) fn dynamic_mod_item_id(name: &str) -> Option<i64> {
    dynamic_mod_item_facts(name).map(|(id, _)| id)
}

/// A registered item's canonical name and stack size, by id.
pub(crate) fn dynamic_mod_item(id: i64) -> Option<(String, u8)> {
    let index = usize::try_from(
        id.checked_sub(DYNAMIC_MOD_ITEM_BASE)?
            .checked_sub(ADAPTER_ITEM_RANGE)?,
    )
    .ok()?;
    if DYNAMIC_MOD_ITEM_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let registry = dynamic_mod_registry()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    registry
        .items
        .get(index)
        .map(|item| (item.name.clone(), item.max_stack))
}

/// A registered item's id and stack size in one read: what a block's drop and stack columns
/// need, so the registry lock is taken once per block instead of once per value.
fn dynamic_mod_item_facts(name: &str) -> Option<(i64, u8)> {
    if DYNAMIC_MOD_ITEM_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let registry = dynamic_mod_registry()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let index = *registry.item_by_name.get(name)?;
    Some((
        dynamic_mod_item_id_at(index),
        registry.items[index].max_stack,
    ))
}

/// Every registered block, sorted by canonical name so the state ids they take depend on the
/// set a loader contributed and not on the order it registered them in.
fn dynamic_mod_blocks_snapshot() -> Vec<DynamicBlockEntry> {
    if DYNAMIC_MOD_BLOCK_COUNT.load(Ordering::Acquire) == 0 {
        return Vec::new();
    }
    let mut blocks = dynamic_mod_registry()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .blocks
        .clone();
    blocks.sort_by(|a, b| a.name.cmp(&b.name));
    blocks
}

/// The states a block's property table expands to — the Cartesian product of the value lists —
/// or `0` when a list is empty or the product passes [`MAX_DYNAMIC_BLOCK_STATES`].
fn dynamic_block_state_count(properties: &[(String, Vec<String>)]) -> usize {
    let mut states = 1usize;
    for (_, values) in properties {
        if values.is_empty() {
            return 0;
        }
        let Some(next) = states.checked_mul(values.len()) else {
            return 0;
        };
        if next > MAX_DYNAMIC_BLOCK_STATES {
            return 0;
        }
        states = next;
    }
    states
}

/// Drop every loader-supplied block and item: the reload path a loader runs before it
/// contributes its registry again.
pub(crate) fn clear_dynamic_mod_registry() {
    {
        let mut registry = dynamic_mod_registry()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        registry.blocks.clear();
        registry.block_by_name.clear();
        registry.items.clear();
        registry.item_by_name.clear();
    }
    DYNAMIC_MOD_BLOCK_COUNT.store(0, Ordering::Release);
    DYNAMIC_MOD_ITEM_COUNT.store(0, Ordering::Release);
}

// Loader-only entry points: one pin per signature. Registration happens in a loader, which
// this crate does not contain, so without these the compiler would report every one of them as
// dead code in a build that does not compile the tests.
const _: fn(&[DynamicBlockEntry]) -> usize = register_dynamic_mod_blocks;
const _: fn(&str, u8) -> Option<i64> = register_dynamic_mod_item;
const _: fn(&str) -> Option<i64> = dynamic_mod_item_id;
const _: fn(i64) -> Option<(String, u8)> = dynamic_mod_item;
const _: fn(&str) -> Option<DynamicBlockEntry> = dynamic_mod_block;
const _: fn() = clear_dynamic_mod_registry;
const _: fn(&str, f32) -> DynamicBlockEntry = DynamicBlockEntry::new;
// The borrowed view of the modded table: the live bridge reads it through
// `create_registry_arc` (it needs ownership) and the live-create tests read it
// directly, so the borrow accessor is pinned rather than left looking unused.
#[cfg(feature = "mod-suite")]
const _: fn(&BReg) -> Option<&create_adapter::blockstates::CreateBlockRegistry> =
    BReg::create_registry;

// The dense registry is immutable for a production run, but it is derived
// from the mod-registry authority published before it. Tests replace that
// authority repeatedly; the cell leaks each immutable generation so
// borrowers keep valid `&'static` tables while the next read rebuilds from
// the authority the test just installed. `BREG_MISSING` is the
// aligned-dangling sentinel the cell publishes for "assets absent" — stored
// as an address, never dereferenced.
const BREG_MISSING: usize = std::mem::align_of::<BReg>();
static BREG: crate::registry_cell::OptRegistryCell<BReg> =
    crate::registry_cell::OptRegistryCell::new(BREG_MISSING);

fn breg_harvest_tool_kind(item_id: i64) -> Option<i8> {
    const MAX_HARVEST_TOOL_ENTRIES: usize = 4096;
    static MAP: std::sync::OnceLock<HashMap<i64, i8>> = std::sync::OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut out = HashMap::new();
        let Ok(bytes) = std::fs::read("assets/item_facts_1211.json") else {
            return out;
        };
        let Some(doc) = jparse(&bytes) else {
            return out;
        };
        let Some(items) = jarr(&doc, "items") else {
            return out;
        };
        for row in items {
            let J::Arr(cols) = row else { continue };
            let (Some(J::Num(id)), Some(J::Str(name))) = (cols.first(), cols.get(1)) else {
                continue;
            };
            let bare = name.strip_prefix("minecraft:").unwrap_or(name.as_str());
            let kind = if bare.ends_with("_sword") {
                Some(0i8)
            } else if bare.ends_with("_shovel") {
                Some(1)
            } else if bare.ends_with("_pickaxe") {
                Some(2)
            } else if bare.ends_with("_axe") {
                Some(3)
            } else if bare.ends_with("_hoe") {
                Some(4)
            } else {
                None
            };
            if let Some(kind) = kind {
                if out.len() < MAX_HARVEST_TOOL_ENTRIES {
                    out.insert(*id as i64, kind);
                }
            }
        }
        out
    });
    map.get(&item_id).copied()
}

pub(crate) fn breg() -> Option<&'static BReg> {
    BREG.get_or_init(|| BReg::load().map(Box::new))
}

#[cfg(all(test, feature = "mod-suite"))]
pub(crate) mod block_registry_test_support {
    use super::BREG;

    /// Start a fresh dense-registry generation. Old generations are leaked
    /// immutable tables, so borrowers remain valid; the next `breg()` call
    /// rebuilds from the mod-registry authority the test just installed.
    pub(crate) fn reset_dense_registry() {
        BREG.reset();
    }
}

// ---------- block-entity facts ----------
//
// `assets/block_entity_facts_1211.json`, written by
// `tools/block_entity_facts_from_jar.py` from the pinned server jar: for every
// protocol state id whose block sits in a `BlockEntityType.validBlocks` set,
// the `BLOCK_ENTITY_TYPE` registry id and the exact `NbtIo.writeTag` bytes
// `BlockEntity.getUpdateTag` produces for a freshly created entity at that
// state. This is the same table vanilla's `ClientboundLevelChunkPacketData`
// consults when it emits one `BlockEntityInfo` per block entity in a chunk —
// the chunk packet, the redstone `hasBlockEntity` predicate and any per-change
// `block_entity_data` packet all read it here instead of keeping their own
// lists.
//
// The artifact is a generated local output (`.gitignore` keeps
// `assets/**/*_1211*` out of the index), so the loader's absent/damaged path is
// a supported state: it logs the file and the generator once and every consumer
// answers its registry default, never a panic and never a silent drop.

/// The generator recorded in the artifact header. A file from another producer
/// is not read as data.
const BLOCK_ENTITY_FACTS_GENERATOR: &str = "tools/block_entity_facts_from_jar.py";
const BLOCK_ENTITY_FACTS_EXTRACTOR_VERSION: f64 = 1.0;
/// The 1.21.1 server jar every row was measured from, the same digest
/// `tools/vanilla_java.py` pins.
const BLOCK_ENTITY_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const BLOCK_ENTITY_FACTS_MINECRAFT: &str = "1.21.1";

/// The loaded `block_entity_facts` pack file.
pub(crate) struct BlockEntityFacts {
    /// `BLOCK_ENTITY_TYPE` registry names in wire-id order.
    types: Vec<String>,
    /// Dedup'd `NbtIo.writeTag` payloads (type byte + compound body).
    tags: Vec<Vec<u8>>,
    /// Per protocol state id, `(type_id + 1) << 8 | (tag_index + 1)`; `0` is
    /// "no block entity". The low byte is the tag-table index plus one, so `0`
    /// there means the empty `getUpdateTag` compound — which the packet
    /// encodes as a single `TAG_End` byte — and a nonzero byte indexes `tags`.
    /// The high part is the registry id plus one so a type-0 entry with an
    /// empty tag still reads nonzero.
    states: Vec<u32>,
    /// Sorted bare block names appearing in some type's `validBlocks` — the
    /// membership answer for callers holding a name rather than a state id.
    blocks: Vec<String>,
    /// Dedup'd `saveWithFullMetadata` payloads (type byte + compound body) with
    /// `x`/`y`/`z`/`id`/`keepPacked` already stripped: the record an Anvil chunk
    /// stores for the same fresh entity, minus the position and type id the
    /// writer fills in.
    save_tags: Vec<Vec<u8>>,
    /// Per protocol state id, `save_tags` index plus one; `0` is "no row". Empty
    /// when the artifact predates the full-save column, which is why
    /// `save_tag_for_state` falls back to the `getUpdateTag` column.
    save_states: Vec<u32>,
}

/// RFC 4648 base64 decode for the `tags` table; `None` on any invalid input.
fn b64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let b = s.as_bytes();
    let (quads, rest) = b.as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for quad in quads {
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || quad[..4 - pad].contains(&b'=') {
            return None;
        }
        let mut acc = 0u32;
        for &c in &quad[..4 - pad] {
            acc = (acc << 6) | val(c)?;
        }
        acc <<= 6 * pad;
        out.push((acc >> 16) as u8);
        if pad < 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

fn load_block_entity_facts(paths: &VersionAssetPaths) -> Option<BlockEntityFacts> {
    let path = &paths.block_entity_facts;
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            // A generated local input, not a committed pack file: an absent one
            // is a checkout/regeneration problem, so name the file and the tool
            // instead of dropping every block entity silently. The fallbacks
            // are listed because they are observable answers, not vanilla ones.
            eprintln!(
                "megu-server: block entity facts: {}: {error} (run `python3 {} \
                 --write`); chunk block-entity rows, 0x07 block-entity updates and the \
                 piston hasBlockEntity predicate fall back to their registry defaults",
                path.display(),
                BLOCK_ENTITY_FACTS_GENERATOR,
            );
            return None;
        }
    };
    match parse_block_entity_facts(&bytes) {
        Ok(facts) => {
            // The full-save column is what a fresh entity's Anvil record is
            // built from; an artifact from before it existed only carries
            // `getUpdateTag`, which a syncing-nothing type (a sculk sensor, a
            // bed, a chest) answers with nothing at all. Name the regeneration
            // instead of silently saving the older, thinner shape.
            if facts.save_states.is_empty() {
                eprintln!(
                    "megu-server: block entity facts: {}: no saveWithFullMetadata column \
                     (artifact predates it: run `python3 {} --write`); fresh block entities fall \
                     back to their getUpdateTag fields, so types that sync nothing save only \
                     their id and position",
                    path.display(),
                    BLOCK_ENTITY_FACTS_GENERATOR,
                );
            }
            Some(facts)
        }
        Err(error) => {
            eprintln!(
                "megu-server: block entity facts: {}: {error}; chunk block-entity rows, \
                 0x07 block-entity updates and the piston hasBlockEntity predicate fall \
                 back to their registry defaults",
                path.display(),
            );
            None
        }
    }
}

/// The header the loader accepts and one entry per state whose block has a
/// block entity. A document from another generator or another jar is refused:
/// the state ids and `getUpdateTag` bytes are only meaningful for the pinned
/// build.
fn parse_block_entity_facts(bytes: &[u8]) -> Result<BlockEntityFacts, String> {
    let doc = jparse(bytes).ok_or("not a JSON document")?;
    if jnum(&doc, "extractor_version") != Some(BLOCK_ENTITY_FACTS_EXTRACTOR_VERSION) {
        return Err(format!(
            "extractor_version {:?} != {BLOCK_ENTITY_FACTS_EXTRACTOR_VERSION}",
            jnum(&doc, "extractor_version")
        ));
    }
    if jstr(&doc, "extractor").as_deref() != Some(BLOCK_ENTITY_FACTS_GENERATOR) {
        return Err(format!(
            "extractor {:?} != {BLOCK_ENTITY_FACTS_GENERATOR}",
            jstr(&doc, "extractor")
        ));
    }
    if jstr(&doc, "minecraft").as_deref() != Some(BLOCK_ENTITY_FACTS_MINECRAFT) {
        return Err(format!(
            "minecraft {:?} != {BLOCK_ENTITY_FACTS_MINECRAFT}",
            jstr(&doc, "minecraft")
        ));
    }
    if jstr(&doc, "jar_sha1").as_deref() != Some(BLOCK_ENTITY_FACTS_JAR_SHA1) {
        return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
    }
    let mut types = Vec::new();
    for t in jarr(&doc, "types").ok_or("no types array")? {
        match t {
            J::Str(s) => types.push(s.clone()),
            _ => return Err("types carries a non-string entry".to_string()),
        }
    }
    if types.is_empty() {
        return Err("types is empty".to_string());
    }
    let mut tags = Vec::new();
    for t in jarr(&doc, "tags").ok_or("no tags array")? {
        let text = match t {
            J::Str(s) => s,
            _ => return Err("tags carries a non-string entry".to_string()),
        };
        tags.push(b64_decode(text).ok_or("tags carries invalid base64")?);
    }
    let mut max_state = 0usize;
    let state_obj = match js(&doc, "states") {
        Some(J::Obj(entries)) => {
            for (k, _) in entries {
                let sid = k
                    .parse::<usize>()
                    .map_err(|_| format!("state key {k:?} is not a state id"))?;
                max_state = max_state.max(sid);
            }
            entries
        }
        _ => return Err("states is not an object".to_string()),
    };
    let mut states = vec![0u32; max_state + 1];
    for (k, v) in state_obj {
        let sid = k
            .parse::<usize>()
            .map_err(|_| format!("state key {k:?} is not a state id"))?;
        let pair = v
            .as_arr()
            .ok_or_else(|| format!("state {sid} is not a (type, tag) pair"))?;
        if pair.len() != 2 {
            return Err(format!("state {sid} is not a (type, tag) pair"));
        }
        let type_id = pair[0].num();
        let tag_idx = pair[1].num();
        if !(type_id >= 0.0
            && type_id < types.len() as f64
            && tag_idx >= -1.0
            && tag_idx < tags.len() as f64)
        {
            return Err(format!(
                "state {sid} names type {type_id} of {} or tag {tag_idx} of {}",
                types.len(),
                tags.len()
            ));
        }
        // `tag_idx + 1` keeps the empty-compound marker at slot 0; a bare
        // `as u32` cast would saturate -1 to 0 and alias tag table entry 0.
        states[sid] = (((type_id as u32) + 1) << 8) | ((tag_idx + 1.0) as u32);
    }
    // The full-save column is additive: an artifact written before it existed
    // carries no `save_tags`, and every consumer then reads `getUpdateTag`.
    let mut save_tags = Vec::new();
    let mut save_states = Vec::new();
    if let Some(list) = jarr(&doc, "save_tags") {
        for t in list {
            let text = match t {
                J::Str(s) => s,
                _ => return Err("save_tags carries a non-string entry".to_string()),
            };
            save_tags.push(b64_decode(text).ok_or("save_tags carries invalid base64")?);
        }
        let save_obj = match js(&doc, "save_states") {
            Some(J::Obj(entries)) => entries,
            _ => return Err("save_states is not an object".to_string()),
        };
        let mut max_save_state = 0usize;
        for (k, _) in save_obj {
            let sid = k
                .parse::<usize>()
                .map_err(|_| format!("save state key {k:?} is not a state id"))?;
            max_save_state = max_save_state.max(sid);
        }
        save_states = vec![0u32; max_save_state + 1];
        for (k, v) in save_obj {
            let sid = k
                .parse::<usize>()
                .map_err(|_| format!("save state key {k:?} is not a state id"))?;
            let idx = v.num();
            if !(idx >= 0.0 && idx < save_tags.len() as f64) {
                return Err(format!(
                    "save state {sid} names save tag {idx} of {}",
                    save_tags.len()
                ));
            }
            // `+ 1` keeps slot 0 for "no row": a bare cast would let index 0
            // alias the absent marker.
            save_states[sid] = idx as u32 + 1;
        }
    }
    let mut blocks = Vec::new();
    for b in jarr(&doc, "blocks").ok_or("no blocks array")? {
        match b {
            J::Str(s) => blocks.push(s.clone()),
            _ => return Err("blocks carries a non-string entry".to_string()),
        }
    }
    if !blocks.windows(2).all(|w| w[0] <= w[1]) {
        return Err("blocks is not sorted, so membership lookup is wrong".to_string());
    }
    Ok(BlockEntityFacts {
        types,
        tags,
        states,
        blocks,
        save_tags,
        save_states,
    })
}

static BLOCK_ENTITY_FACTS: std::sync::OnceLock<Option<BlockEntityFacts>> =
    std::sync::OnceLock::new();

/// The pinned `BlockEntityType` facts for this version pack, `None` when the
/// pack does not carry `block_entity_facts` (same degradation contract as
/// `breg()`; the loader logged the file and the generator once).
pub(crate) fn block_entity_facts() -> Option<&'static BlockEntityFacts> {
    BLOCK_ENTITY_FACTS
        .get_or_init(|| load_block_entity_facts(&VersionAssetPaths::resolve()))
        .as_ref()
}

/// The artifact probe the block-entity fixtures gate on. Test-only: it reads
/// the same loader production does, so a checkout without the generated pack
/// skips instead of failing.
#[cfg(test)]
pub(crate) mod block_facts_test_support {
    use super::*;

    /// `true` when the pinned artifact loaded, `false` (with one line naming
    /// the generator) when this checkout has no generated data.
    pub(crate) fn block_entity_facts_test_ready() -> bool {
        if block_entity_facts().is_some() {
            return true;
        }
        eprintln!(
            "skipping a block-entity-facts assertion: run `python3 {} --write` to generate \
             the pinned artifact",
            BLOCK_ENTITY_FACTS_GENERATOR
        );
        false
    }

    /// The probe is only reachable from `#[cfg(megu_vanilla_data)]` tests, so a
    /// test build without the committed pack would otherwise report it as dead
    /// code. One signature pin, the same idiom the loader-only entry points use,
    /// keeps the build warning-free in every configuration.
    const _: fn() -> bool = block_entity_facts_test_ready;
}

impl BlockEntityFacts {
    /// The `BLOCK_ENTITY_TYPE` wire id and `getUpdateTag` bytes a fresh block
    /// entity of `st`'s block carries into the chunk packet. `None` tag means
    /// the empty compound, which `ClientboundLevelChunkPacketData` writes as
    /// a single `TAG_End` byte; `Some` is the full `NbtIo.writeTag` payload.
    pub(crate) fn state_entry(&self, st: u32) -> Option<(u32, Option<&[u8]>)> {
        let entry = *self.states.get(st as usize)?;
        if entry == 0 {
            return None;
        }
        let type_id = (entry >> 8) - 1;
        let tag_slot = entry & 0xff;
        let tag = if tag_slot == 0 {
            None
        } else {
            Some(self.tags[(tag_slot - 1) as usize].as_slice())
        };
        Some((type_id, tag))
    }

    /// Whether `name` (bare, no `minecraft:` prefix) sits in some
    /// `BlockEntityType.validBlocks` set — the `hasBlockEntity` predicate the
    /// piston-pushability check asks for.
    pub(crate) fn block_has_block_entity(&self, name: &str) -> bool {
        self.blocks
            .binary_search_by(|b| b.as_str().cmp(name))
            .is_ok()
    }

    /// The `saveWithFullMetadata` payload vanilla's chunk writer stores for a
    /// freshly created block entity at `st`: `saveAdditional`'s output plus the
    /// defaults a type that syncs nothing never sends, with `x`/`y`/`z`, `id`
    /// and `keepPacked` already stripped (the writer owns the position and the
    /// type id). `Some` is the full `NbtIo.writeTag` payload; `None` when the
    /// state has no row.
    ///
    /// An artifact that predates the column answers the `getUpdateTag` payload
    /// instead — the loader logged the regeneration — which is the thinner
    /// record this replaces, never a dropped block entity.
    pub(crate) fn save_tag_for_state(&self, st: u32) -> Option<&[u8]> {
        if self.save_states.is_empty() {
            return self.state_entry(st).and_then(|(_, tag)| tag);
        }
        let slot = *self.save_states.get(st as usize)?;
        if slot == 0 {
            return None;
        }
        self.save_tags.get((slot - 1) as usize).map(Vec::as_slice)
    }

    /// The `BLOCK_ENTITY_TYPE` wire id for a registry name such as
    /// `minecraft:sign`; `None` when the pack does not know the type.
    pub(crate) fn type_id_of(&self, name: &str) -> Option<u32> {
        self.types
            .iter()
            .position(|t| t == name)
            .map(|i| i as u32)
    }

    /// The `BLOCK_ENTITY_TYPE` registry name (such as `minecraft:trapped_chest`)
    /// for block state `st`, or `None` when `st` has no block entity.
    pub(crate) fn type_name_for_state(&self, st: u32) -> Option<&str> {
        let (type_id, _) = self.state_entry(st)?;
        self.types.get(type_id as usize).map(String::as_str)
    }
}

pub(crate) fn mkprops(pairs: &[(&str, &str)]) -> J {
    J::Obj(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), J::Str(v.to_string())))
            .collect(),
    )
}

#[cfg(test)]
mod tag_tests {
    /// `ore_*` features target `#minecraft:base_stone_overworld`; if the tag lookup
    /// also matched `gravel`/`dirt`, a later ore would overwrite the gravel and dirt
    /// an earlier one placed (measured: this port's gravel set was a strict subset of
    /// vanilla's, 121 cells missing, while its stone-variant sets were supersets).
    #[test]
    #[cfg(megu_vanilla_data)]
    fn base_stone_overworld_excludes_gravel_and_dirt() {
        let reg = super::breg().expect("registry");
        for name in [
            "stone",
            "granite",
            "diorite",
            "andesite",
            "tuff",
            "deepslate",
        ] {
            let st = reg.state_of(name, None);
            assert!(
                reg.in_tag(st, "minecraft:base_stone_overworld"),
                "{name} should match"
            );
        }
        for name in [
            "gravel",
            "dirt",
            "grass_block",
            "sand",
            "clay",
            "andesite_slab",
        ] {
            let st = reg.state_of(name, None);
            assert!(
                !reg.in_tag(st, "minecraft:base_stone_overworld"),
                "{name} must not match base_stone_overworld"
            );
        }
    }

    /// Support-loss for flowers/saplings re-reads `#minecraft:flowers`, which is a
    /// nested tag (`#small_flowers` + `#tall_flowers` + direct members). The
    /// expansion must reach members two levels deep or flowers never pop.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn nested_flowers_tag_reaches_small_flower_members() {
        let reg = super::breg().expect("registry");
        for name in ["poppy", "dandelion", "torchflower", "sunflower"] {
            let st = reg.state_of(name, None);
            assert!(
                reg.in_tag(st, "minecraft:flowers"),
                "{name} must be in #minecraft:flowers"
            );
        }
        assert!(reg.in_tag(reg.state_of("grass_block", None), "minecraft:dirt"));
        assert!(!reg.in_tag(reg.state_of("stone", None), "minecraft:dirt"));
    }

    /// `DeadBushBlock.mayPlaceOn` (`dhx.b(dtc,dcc,jd)` @0-7) is a single
    /// `state.is(BlockTags.DEAD_BUSH_MAY_PLACE_ON)` test, so the tag has to be published by
    /// this registry or worldgen survival for `minecraft:dead_bush` silently refuses every
    /// cell again (the shape that cost 387 dead bushes across 268 badlands/desert chunks).
    /// The pinned tag is `#minecraft:sand` + `#minecraft:terracotta` + `#minecraft:dirt`,
    /// all three nested, so this also pins that two levels of tag expansion survive.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn dead_bush_may_place_on_tag_reaches_sand_terracotta_and_dirt() {
        let reg = super::breg().expect("registry");
        for name in [
            "sand",
            "red_sand",
            "terracotta",
            "red_terracotta",
            "white_terracotta",
            "dirt",
            "grass_block",
            "coarse_dirt",
            "podzol",
        ] {
            let st = reg.state_of(name, None);
            assert!(
                reg.in_tag(st, "minecraft:dead_bush_may_place_on"),
                "{name} must be in #minecraft:dead_bush_may_place_on"
            );
        }
        for name in ["farmland", "dirt_path", "stone", "gravel", "clay", "cobblestone"] {
            let st = reg.state_of(name, None);
            assert!(
                !reg.in_tag(st, "minecraft:dead_bush_may_place_on"),
                "{name} must not be in #minecraft:dead_bush_may_place_on"
            );
        }
    }
}

#[cfg(test)]
mod block_entity_facts_tests {
    /// A minimal provenance-valid document, used to prove the loader's header
    /// check without the generated artifact: two types, one tag, two states.
    fn fixture() -> String {
        r#"{"extractor":"tools/block_entity_facts_from_jar.py",
            "extractor_version":1,"jar_sha1":
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c","minecraft":"1.21.1",
            "types":["minecraft:chest","minecraft:sign"],
            "tags":["CgA="],
            "states":{"3":[0,-1],"9":[1,0]},
            "blocks":["chest","oak_sign"]}"#
            .to_string()
    }

    /// The same document with the full-save column the oracle now emits: one
    /// dedup'd payload per state, the chest's empty `Items` list and the empty
    /// compound a type that saves nothing beyond its identity reduces to.
    fn fixture_with_save() -> String {
        fixture().replace(
            r#""blocks":["chest","oak_sign"]}"#,
            r#""blocks":["chest","oak_sign"],
            "save_tags":["CgkABUl0ZW1zAAAAAAAA","CgA="],
            "save_states":{"3":0,"9":1}}"#,
        )
    }

    /// The full-save column is optional and preferred: an artifact that carries
    /// it answers `save_tag_for_state` from it, and one that predates it answers
    /// the `getUpdateTag` payload instead of dropping the block entity.
    #[test]
    fn facts_save_column_is_optional_and_preferred() {
        let older =
            super::parse_block_entity_facts(fixture().as_bytes()).expect("fixture parses");
        assert!(
            older.save_states.is_empty(),
            "a document without save_states carries no full-save rows"
        );
        // A sign's update tag is what an older artifact has for it; a chest's is
        // the empty compound, so that older artifact saves only id and position.
        assert_eq!(older.save_tag_for_state(9), Some(&[10, 0][..]));
        assert_eq!(older.save_tag_for_state(3), None);

        let facts = super::parse_block_entity_facts(fixture_with_save().as_bytes())
            .expect("fixture with the save column parses");
        assert_eq!(
            facts.save_tag_for_state(3),
            Some(&b"\n\t\x00\x05Items\x00\x00\x00\x00\x00\x00"[..])
        );
        assert_eq!(facts.save_tag_for_state(9), Some(&[10, 0][..]));
        assert!(facts.save_tag_for_state(4).is_none(), "state without a row");
        assert!(facts.save_tag_for_state(u32::MAX).is_none());

        // A save index past the table is a broken row, not slot 0.
        for broken in [
            fixture_with_save().replace(r#""3":0"#, r#""3":2"#),
            fixture_with_save().replace(r#""save_states""#, r#""save_state""#),
        ] {
            assert!(
                super::parse_block_entity_facts(broken.as_bytes()).is_err(),
                "accepted a broken save column: {broken}"
            );
        }
    }

    /// The header is what makes the table data: a document from another
    /// generator or another jar must not be read as the pinned build's rows.
    #[test]
    fn facts_loader_rejects_a_document_from_another_jar_or_generator() {
        let facts = super::parse_block_entity_facts(fixture().as_bytes())
            .expect("fixture parses");
        assert_eq!(facts.type_id_of("minecraft:sign"), Some(1));
        assert_eq!(facts.state_entry(3), Some((0, None)));
        assert_eq!(facts.state_entry(9), Some((1, Some(&[10, 0][..]))));
        assert!(facts.state_entry(4).is_none(), "state without a row");
        assert!(facts.block_has_block_entity("oak_sign"));
        assert!(!facts.block_has_block_entity("sign"));

        for edited in [
            fixture().replace(
                "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
                "0000000000000000000000000000000000000000",
            ),
            fixture().replace("tools/block_entity_facts_from_jar.py", "hand-written"),
            // A type index past the registry is a broken row, not type 0.
            fixture().replace("\"9\":[1,0]", "\"9\":[2,0]"),
        ] {
            assert!(
                super::parse_block_entity_facts(edited.as_bytes()).is_err(),
                "accepted a document the pinned jar did not produce: {edited}"
            );
        }
    }

    /// The `BLOCK_ENTITY_TYPE` wire ids the oracle anchored against the ids
    /// other lanes already spelled by hand, plus the fresh-entity
    /// `getUpdateTag` shapes `ClientboundLevelChunkPacketData` writes.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn facts_pin_registry_ids_membership_and_update_tags() {
        if !super::block_facts_test_support::block_entity_facts_test_ready() {
            return;
        }
        let facts = super::block_entity_facts().expect("block entity facts");
        let reg = super::breg().expect("registry");
        for (name, id) in [
            ("minecraft:furnace", 0),
            ("minecraft:chest", 1),
            ("minecraft:sign", 7),
            ("minecraft:hanging_sign", 8),
            ("minecraft:mob_spawner", 9),
            ("minecraft:beacon", 14),
            ("minecraft:skull", 15),
            ("minecraft:banner", 19),
            ("minecraft:lectern", 29),
            ("minecraft:campfire", 32),
            ("minecraft:chiseled_bookshelf", 38),
            ("minecraft:brushable_block", 39),
            ("minecraft:decorated_pot", 40),
            ("minecraft:crafter", 41),
            ("minecraft:trial_spawner", 42),
            ("minecraft:vault", 43),
        ] {
            assert_eq!(facts.type_id_of(name), Some(id), "{name}");
        }
        // A fresh chest's `getUpdateTag` is the empty compound: `state_entry`
        // reports the type with no tag bytes, which the packet writes as the
        // single `TAG_End` byte.
        let chest = reg.state_of("chest", None);
        assert_eq!(facts.state_entry(chest), Some((1, None)));
        // A sign's update tag carries `front_text`; a sculk sensor's is empty.
        let sign = reg.state_of("oak_sign", None);
        let (_, sign_tag) = facts.state_entry(sign).expect("sign has a block entity");
        let sign_tag = sign_tag.expect("sign update tag is not empty");
        assert!(
            sign_tag
                .windows(b"front_text".len())
                .any(|w| w == b"front_text"),
            "sign update tag must carry front_text"
        );
        let sensor = reg.state_of("sculk_sensor", None);
        assert_eq!(
            facts.state_entry(sensor),
            Some((34, None)),
            "sculk_sensor: type 34, empty update tag"
        );
        // `moving_piston` sits in the piston type's `validBlocks` yet its block
        // never implements `EntityBlock`: the name-level membership answers
        // true while every state row correctly reports no block entity.
        assert!(facts.block_has_block_entity("moving_piston"));
        let piston = reg.state_of("moving_piston", None);
        assert!(facts.state_entry(piston).is_none());
        assert!(facts.state_entry(reg.state_of("stone", None)).is_none());
        assert!(facts.block_has_block_entity("chest"));
        assert!(!facts.block_has_block_entity("stone"));
        assert!(facts.state_entry(u32::MAX).is_none());
    }
}

#[cfg(test)]
mod version_asset_tests {
    use super::VersionAssetPaths;
    #[cfg(megu_vanilla_data)]
    use std::path::Path;

    /// With no `MEGU_VERSION_DIR` override the resolver must produce the
    /// same `assets/*_1211.*` paths the hardcoded reads used — the zero
    /// behavior change contract for default 1.21.1 runs.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn default_pack_resolves_the_bundled_1211_paths() {
        // A set override is an operator choice; this test only proves the
        // default branch, so it declines rather than fight the environment.
        if std::env::var_os("MEGU_VERSION_DIR").is_some() {
            return;
        }
        let dir = Path::new("assets");
        let paths = VersionAssetPaths::resolve();
        assert_eq!(paths.blocks, dir.join("blocks_1211.json"));
        assert_eq!(paths.block_states, dir.join("block_states_1211.json"));
        assert_eq!(paths.block_predicates, dir.join("block_predicates_1211.bin"));
        assert_eq!(paths.block_state_facts, dir.join("block_state_facts_1211.bin"));
        assert_eq!(
            paths.mineshaft_support,
            dir.join("mineshaft_support_1211.bin")
        );
        assert_eq!(
            paths.multiface_support,
            dir.join("multiface_support_1211.bin")
        );
        assert_eq!(paths.template_solid, dir.join("template_solid_1211.bin"));
        assert_eq!(paths.map_colors, dir.join("map_colors_1211.json"));
        assert_eq!(
            paths.block_entity_facts,
            dir.join("block_entity_facts_1211.json")
        );
        // The pack the default run reads is the pack the tests ship.
        for path in [
            &paths.blocks,
            &paths.block_states,
            &paths.block_predicates,
            &paths.block_state_facts,
            &paths.mineshaft_support,
            &paths.multiface_support,
            &paths.template_solid,
            &paths.map_colors,
        ] {
            assert!(path.is_file(), "bundled pack missing {}", path.display());
        }
        // `block_entity_facts` is a generated local output like the behaviour
        // facts, not a committed pack file: the resolver still names its path,
        // and only a checkout that ran the extractor can claim the file.
        if super::block_facts_test_support::block_entity_facts_test_ready() {
            assert!(
                paths.block_entity_facts.is_file(),
                "bundled pack missing {}",
                paths.block_entity_facts.display()
            );
        }
    }

    /// A custom version dir resolves version-neutral names first, falls back to
    /// the `_1211` spelling inside the same dir, and still names the neutral
    /// file when neither exists so the read error points at what is missing.
    #[test]
    fn version_dir_prefers_neutral_and_falls_back_to_the_tagged_names() {
        let dir = std::env::temp_dir().join(format!("megu-vpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Neutral + tagged both present: the neutral file is the pack's own.
        std::fs::write(dir.join("blocks.json"), b"[]").unwrap();
        std::fs::write(dir.join("blocks_1211.json"), b"[]").unwrap();
        // Only the tagged file present: fallback picks it up unrenamed.
        std::fs::write(dir.join("block_states_1211.json"), b"{}").unwrap();
        let paths = VersionAssetPaths::from_dir(&dir);
        assert_eq!(paths.blocks, dir.join("blocks.json"));
        assert_eq!(paths.block_states, dir.join("block_states_1211.json"));
        // Neither spelling: the neutral name is what the error should report.
        assert_eq!(paths.block_predicates, dir.join("block_predicates.bin"));
        assert_eq!(paths.template_solid, dir.join("template_solid.bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod synthesized_block_registry_tests {
    use super::*;
    use std::fs;

    const BLOCKS: &[u8] = br#"[
      {"name":"air","minStateId":0,"maxStateId":0,"boundingBox":"empty","transparent":true},
      {"name":"stone","minStateId":1,"maxStateId":1,"boundingBox":"block","hardness":1.5,"filterLight":15},
      {"name":"water","minStateId":2,"maxStateId":3,"boundingBox":"empty","transparent":true,"filterLight":1,
       "states":[{"name":"level","type":"int","values":["0","1"]}]},
      {"name":"lava","minStateId":4,"maxStateId":5,"boundingBox":"empty","transparent":true,"filterLight":1,"emitLight":15,
       "states":[{"name":"level","type":"int","values":["0","1"]}]},
      {"name":"torch","minStateId":6,"maxStateId":6,"boundingBox":"empty","transparent":true,"emitLight":14},
      {"name":"oak_slab","minStateId":7,"maxStateId":12,"defaultState":10,"boundingBox":"block","filterLight":0,
       "states":[{"name":"type","type":"enum","values":["top","bottom","double"]},{"name":"waterlogged","type":"bool"}]},
      {"name":"cave_air","minStateId":13,"maxStateId":13,"boundingBox":"empty","transparent":true},
      {"name":"void_air","minStateId":14,"maxStateId":14,"boundingBox":"empty","transparent":true},
      {"name":"kelp","minStateId":15,"maxStateId":15,"boundingBox":"empty","transparent":true,"filterLight":1},
      {"name":"seagrass","minStateId":16,"maxStateId":16,"boundingBox":"empty","transparent":true,"filterLight":1},
      {"name":"bubble_column","minStateId":17,"maxStateId":17,"boundingBox":"empty","transparent":true,"filterLight":1},
      {"name":"glass","minStateId":18,"maxStateId":18,"boundingBox":"block","transparent":true,"filterLight":0}
    ]"#;

    fn local_pack(label: &str, bytes: &[u8]) -> (PathBuf, VersionAssetPaths) {
        let dir = std::env::temp_dir().join(format!("megu-breg-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("blocks_1211.json"), bytes).unwrap();
        let paths = VersionAssetPaths::from_dir(&dir);
        (dir, paths)
    }

    #[test]
    fn blocks_only_derives_survival_facts() {
        let (dir, paths) = local_pack("blocks-only", BLOCKS);
        // Partial files must not leak into synthesized facts.
        fs::write(&paths.block_state_facts, [0; 108]).unwrap();
        let reg = BReg::load_paths(&paths).unwrap();
        assert!(reg.unpaired.is_empty());
        for air in ["air", "cave_air", "void_air"] {
            let st = reg.state_of(air, None);
            assert!(reg.is_air(st) && reg.is_replaceable(st));
            assert!(!reg.blocks_motion(st) && !reg.can_occlude(st) && !reg.is_liquid(st));
            assert_eq!(reg.fluid_name(st), "minecraft:empty");
            assert!(!reg.heightmap_counts(st, HeightmapKind::WorldSurface));
            assert!(reg.is_collision_empty(st));
            assert_eq!(reg.collision_boxes(st).count(), 0);
        }
        for (name, level, fluid, liquid_block) in [
            ("water", "0", "minecraft:water", true),
            ("water", "1", "minecraft:flowing_water", true),
            ("lava", "0", "minecraft:lava", true),
            ("lava", "1", "minecraft:flowing_lava", true),
            ("kelp", "0", "minecraft:water", false),
            ("seagrass", "0", "minecraft:water", false),
            ("bubble_column", "0", "minecraft:water", true),
        ] {
            let st = reg.state_of(name, Some(&mkprops(&[("level", level)])));
            assert_eq!(reg.fluid_name(st), fluid);
            assert_eq!(reg.is_liquid_block(st), liquid_block);
            assert!(reg.is_liquid(st) && reg.is_collision_empty(st));
            assert!(reg.heightmap_counts(st, HeightmapKind::MotionBlocking));
            assert!(!reg.heightmap_counts(st, HeightmapKind::OceanFloor));
            assert_eq!(reg.opacity_of(st), 1);
        }
        let stone = reg.state_of("stone", None);
        assert_eq!(
            reg.collision_boxes(stone).collect::<Vec<_>>(),
            [([0.0; 3], [1.0; 3])]
        );
        assert_eq!(reg.hardness_of(stone), 1.5);
        assert!(reg.is_collision_shape_full_block(stone));
        assert!(reg.blocks_motion(stone) && reg.can_occlude(stone) && reg.is_solid_render(stone));
        assert_eq!(reg.opacity_of(stone), 15);
        assert_eq!(reg.is_template_solid(stone), Some(true));
        assert!(reg.mineshaft_chain_anchor(stone));
        for face in 0..6 {
            assert!(reg.is_face_sturdy(stone, face, Support::Full));
            assert!(reg.is_face_sturdy(stone, face, Support::Center));
            assert!(reg.is_face_sturdy(stone, face, Support::Rigid));
            assert!(reg.supports_multiface(stone, face));
        }
        for kind in [
            HeightmapKind::WorldSurface,
            HeightmapKind::OceanFloor,
            HeightmapKind::MotionBlocking,
            HeightmapKind::MotionBlockingNoLeaves,
        ] {
            assert!(reg.heightmap_counts(stone, kind));
        }
        let torch = reg.state_of("torch", None);
        assert!(reg.is_collision_empty(torch));
        assert!(!reg.blocks_motion(torch) && !reg.can_occlude(torch));
        assert_eq!((reg.luminance_of(torch), reg.opacity_of(torch)), (14, 0));
        assert_eq!((reg.luminance_of(4), reg.opacity_of(4)), (15, 1));
        let glass = reg.state_of("glass", None);
        assert!(reg.is_collision_shape_full_block(glass) && !reg.is_solid_render(glass));
        assert_eq!(reg.opacity_of(glass), 0);

        let slab = reg.state_of("oak_slab", None);
        assert_eq!(
            reg.collision_boxes(slab).collect::<Vec<_>>(),
            [([0.0; 3], [1.0, 0.5, 1.0])]
        );
        assert!(reg.blocks_motion(slab) && !reg.is_solid_render(slab));
        assert!(!reg.is_liquid(slab));
        assert_eq!(reg.is_template_solid(slab), Some(false));
        assert!(reg.supports_multiface(slab, 1)); // bottom face, viewed from below
        assert!(!reg.supports_multiface(slab, 0));
        let wet_top = reg.state_of(
            "oak_slab",
            Some(&mkprops(&[("type", "top"), ("waterlogged", "true")])),
        );
        assert_eq!(
            reg.collision_boxes(wet_top).collect::<Vec<_>>(),
            [([0.0, 0.5, 0.0], [1.0; 3])]
        );
        assert_eq!(reg.fluid_name(wet_top), "minecraft:water");
        assert!(!reg.is_liquid_block(wet_top));
        assert_eq!(reg.opacity_of(wet_top), 1);
        let double = reg.with_prop(slab, "type", "double");
        assert!(reg.is_collision_shape_full_block(double) && reg.is_solid_render(double));
        assert_eq!(reg.opacity_of(double), 15);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn complete_oracle_tables_take_precedence() {
        let (dir, paths) = local_pack("full-oracle", BLOCKS);
        let state_count = 19;
        let json = format!(
            r#"{{"shapes":[],"flags":{:?},"collision_shapes":{:?}}}"#,
            vec![0; state_count],
            vec![Vec::<u8>::new(); state_count]
        );
        fs::write(&paths.block_states, json).unwrap();
        let mut facts = vec![0; state_count * STATE_FACT_BYTES];
        facts[6 * STATE_FACT_BYTES + 1] = 0x72;
        fs::write(&paths.block_state_facts, &facts).unwrap();
        for path in [
            &paths.block_predicates,
            &paths.mineshaft_support,
            &paths.multiface_support,
            &paths.template_solid,
        ] {
            fs::write(path, vec![0; state_count]).unwrap();
        }
        let reg = BReg::load_paths(&paths).unwrap();
        assert_eq!(&*reg.facts, facts);
        assert_eq!((reg.luminance_of(6), reg.opacity_of(6)), (7, 2));
        fs::write(&paths.block_states, b"invalid JSON").unwrap();
        assert!(
            BReg::load_paths(&paths).is_none(),
            "do not mask broken full packs"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn pinned_mit_metadata_decodes_every_state_without_oracle_tables() {
        let bytes = fs::read(VersionAssetPaths::default_pack().blocks).unwrap();
        let (dir, paths) = local_pack("pinned-mit", &bytes);
        let reg = BReg::load_paths(&paths).unwrap();
        assert!(reg.state_count() >= 26_684);
        assert!(reg.unpaired.is_empty());
        for name in [
            "short_grass",
            "redstone_wire",
            "poppy",
            "rail",
            "oak_sign",
            "oak_button",
            "oak_pressure_plate",
            "vine",
        ] {
            assert!(
                !reg.is_air(reg.state_of(name, None)),
                "{name} resolved to air"
            );
            assert!(
                reg.is_collision_empty(reg.state_of(name, None)),
                "{name} obstructed movement"
            );
        }
        for (name, y) in [
            ("oak_stairs", 1.0),
            ("oak_fence", 1.5),
            ("cobblestone_wall", 1.5),
            ("red_bed", 0.5625),
            ("chest", 0.875),
            ("white_carpet", 0.0625),
        ] {
            let st = reg.state_of(name, None);
            assert!(
                reg.collision_boxes(st).any(|(_, hi)| hi[1] == y),
                "{name} lacks its support height"
            );
            assert!(!reg.is_collision_shape_full_block(st));
        }
        let ladder = reg.state_of("ladder", None);
        assert!(!reg.blocks_motion(ladder) && !reg.is_collision_empty(ladder));
        let door = reg.state_of("oak_door", None);
        let opened = reg.with_prop(door, "open", "true");
        assert_ne!(
            reg.collision_boxes(door).next(),
            reg.collision_boxes(opened).next()
        );
        let gate = reg.state_of("oak_fence_gate", None);
        assert!(!reg.is_collision_empty(gate));
        assert!(reg.is_collision_empty(reg.with_prop(gate, "open", "true")));
        let furnace = reg.state_of("furnace", None);
        assert_eq!(reg.luminance_of(furnace), 0);
        assert_eq!(reg.luminance_of(reg.with_prop(furnace, "lit", "true")), 13);
        fs::remove_dir_all(dir).unwrap();
    }

    /// The behaviour id, the replaced-ability predicate and the solid-render predicate the
    /// synthesizer used to spell as hand-written vanilla tables come from the pinned behaviour
    /// artifact, so a block the list forgot is answered by the jar's class rather than by the
    /// list's silence.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn pinned_behaviour_facts_drive_the_falling_replaceable_and_render_predicates() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let bytes = fs::read(VersionAssetPaths::default_pack().blocks).unwrap();
        let (dir, paths) = local_pack("pinned-behaviour", &bytes);
        let reg = BReg::load_paths(&paths).unwrap();
        let behaviour = |name: &str| reg.behaviour_of(reg.state_of(name, None));

        // The `FallingBlock` class: the three anvils, the concrete powders and the dragon egg.
        for name in [
            "sand",
            "red_sand",
            "gravel",
            "anvil",
            "chipped_anvil",
            "damaged_anvil",
            "dragon_egg",
            "white_concrete_powder",
            "black_concrete_powder",
        ] {
            assert_eq!(behaviour(name), B_FALLING, "{name} is a FallingBlock");
        }
        // `suspicious_sand`/`suspicious_gravel` are `BrushableBlock`s, so the class membership
        // says they never fall; the same artifact names the block entity that owns them, which is
        // the fact the hand-written table had wrong.
        let facts = block_behaviour_facts().expect("artifact loaded");
        for name in ["suspicious_sand", "suspicious_gravel"] {
            assert_eq!(behaviour(name), B_NONE, "{name} is not a FallingBlock");
            assert_eq!(
                facts.block(name).and_then(|fact| fact.block_entity_type),
                Some("minecraft:brushable_block"),
                "{name}"
            );
        }
        assert_eq!(behaviour("sugar_cane"), B_SUGAR_CANE);
        assert_eq!(behaviour("stone"), B_NONE);

        // `canBeReplaced`: a placement may overwrite these cells and may not overwrite those.
        for name in [
            "air",
            "cave_air",
            "void_air",
            "water",
            "lava",
            "short_grass",
            "seagrass",
            "snow",
            "vine",
            "glow_lichen",
            "structure_void",
            "crimson_roots",
        ] {
            assert!(
                reg.is_replaceable(reg.state_of(name, None)),
                "{name} is replaceable in vanilla"
            );
        }
        for name in ["stone", "oak_planks", "glass", "bedrock", "cactus", "oak_slab"] {
            assert!(
                !reg.is_replaceable(reg.state_of(name, None)),
                "{name} is not replaceable in vanilla"
            );
        }

        // `isSolidRender`: the two blocks that render solid without a full collision cube are
        // the ones the shape formula used to miss (the table had `soul_sand` named by hand and
        // `mud` not at all), and the thin shapes stay non-solid.
        for name in ["soul_sand", "mud", "stone", "glowstone"] {
            assert!(
                reg.is_solid_render(reg.state_of(name, None)),
                "{name} renders solid"
            );
        }
        for name in ["glass", "ladder", "chain", "hopper", "torch"] {
            assert!(
                !reg.is_solid_render(reg.state_of(name, None)),
                "{name} is not a solid renderer"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// `isRedstoneConductor`'s per-block override is measured from the artifact instead of a
    /// hand-written block list, and a shape-varying state still answers the builder default.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn pinned_redstone_conductor_override_matches_the_vanilla_blocks() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let bytes = fs::read(VersionAssetPaths::default_pack().blocks).unwrap();
        let (dir, paths) = local_pack("pinned-conductor", &bytes);
        let reg = BReg::load_paths(&paths).unwrap();
        for name in [
            "glass",
            "tinted_glass",
            "white_stained_glass",
            "ice",
            "frosted_ice",
            "beacon",
            "glowstone",
            "sea_lantern",
            "redstone_block",
            "tnt",
            "observer",
            "piston",
            "sticky_piston",
            "oak_leaves",
            "cherry_leaves",
            "copper_grate",
            "copper_bulb",
        ] {
            assert!(
                !reg.is_redstone_conductor(reg.state_of(name, None)),
                "{name} never conducts"
            );
        }
        for name in ["stone", "dirt", "oak_planks", "sandstone", "mud", "soul_sand"] {
            assert!(
                reg.is_redstone_conductor(reg.state_of(name, None)),
                "{name} conducts"
            );
        }
        // A slab's default `type=bottom` half agrees with its block-level fact, so no override is
        // classified and the formula answers every state: the `type=double` half is the full cube
        // the builder default names.
        let slab = reg.state_of("oak_slab", None);
        assert!(!reg.is_redstone_conductor(slab));
        assert!(reg.is_redstone_conductor(reg.with_prop(slab, "type", "double")));
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod dynamic_extension_tests {
    use super::*;

    /// The neutral extension registers what a loader declares — light, opacity, hardness,
    /// solidity, replaceability, properties — under a canonical name, and answers it back
    /// without reading the name's spelling. Items get a bounded, deterministic id above the
    /// adapter range and resolve both ways.
    #[test]
    fn dynamic_blocks_and_items_register_neutral_metadata() {
        let _guard = crate::world_guard();
        clear_dynamic_mod_registry();
        assert!(dynamic_mod_block("mymod:glow_crystal").is_none());
        assert!(dynamic_mod_item(0).is_none());
        assert_eq!(dynamic_mod_item_id("mymod:wrench"), None);

        let mut crystal = DynamicBlockEntry::new("mymod:glow_crystal", 3.5);
        crystal.light_emission = 14;
        crystal.light_opacity = 12;
        crystal.properties.push((
            "lit".to_string(),
            vec!["false".to_string(), "true".to_string()],
        ));
        let mut scaffolding = DynamicBlockEntry::new("mymod:scaffolding", 0.4);
        scaffolding.is_replaceable = true;
        scaffolding.light_opacity = 0;
        assert_eq!(
            register_dynamic_mod_blocks(&[crystal.clone(), scaffolding]),
            2
        );
        // One name, one block: a second declaration counts once and keeps the first metadata.
        crystal.light_emission = 0;
        assert_eq!(register_dynamic_mod_blocks(&[crystal]), 1);

        let stored = dynamic_mod_block("mymod:glow_crystal").expect("registered");
        assert_eq!(stored.name, "mymod:glow_crystal");
        assert_eq!(stored.light_emission, 14, "the first declaration wins");
        assert_eq!(stored.light_opacity, 12);
        assert_eq!(stored.hardness, 3.5);
        assert!(stored.is_solid);
        assert!(!stored.is_replaceable);
        assert_eq!(stored.properties.len(), 1);
        let scaffolding = dynamic_mod_block("mymod:scaffolding").expect("registered");
        assert!(scaffolding.is_replaceable);
        assert_eq!(scaffolding.light_opacity, 0);

        // A name that is not a resource location is refused, not repaired.
        assert_eq!(
            register_dynamic_mod_blocks(&[DynamicBlockEntry::new("Not A Block", 1.0)]),
            0
        );
        assert!(dynamic_mod_block("Not A Block").is_none());

        // The state count is the Cartesian product of the property table, refused past the cap.
        assert_eq!(dynamic_block_state_count(&[]), 1);
        assert_eq!(dynamic_block_state_count(&stored.properties), 2);
        assert_eq!(
            dynamic_block_state_count(&[("a".to_string(), Vec::new())]),
            0
        );
        assert_eq!(
            dynamic_block_state_count(&[(
                "a".to_string(),
                vec!["0".to_string(); MAX_DYNAMIC_BLOCK_STATES + 1]
            )]),
            0
        );

        // Items: the first id sits above the adapter range, so no adapter table can collide
        // with it, and the same name answers the same id.
        let wrench = register_dynamic_mod_item("mymod:wrench", 1).expect("registered");
        assert_eq!(wrench, DYNAMIC_MOD_ITEM_BASE + ADAPTER_ITEM_RANGE);
        assert!(wrench > DYNAMIC_MOD_ITEM_BASE);
        assert_eq!(register_dynamic_mod_item("mymod:wrench", 1), Some(wrench));
        assert_eq!(dynamic_mod_item_id("mymod:wrench"), Some(wrench));
        let (name, max_stack) = dynamic_mod_item(wrench).expect("registered");
        assert_eq!(name, "mymod:wrench");
        assert_eq!(max_stack, 1);
        // A stack size outside `1..=64` is clamped rather than stored.
        let torch = register_dynamic_mod_item("mymod:torch", 0).expect("registered");
        assert_eq!(
            dynamic_mod_item(torch),
            Some(("mymod:torch".to_string(), 1))
        );
        assert_eq!(register_dynamic_mod_item("not a name", 1), None);
        assert!(dynamic_mod_item(wrench + 1_000).is_none());

        // A block drops the item its loader registered under the same name, and a block with
        // no such item drops nothing.
        assert_eq!(dynamic_mod_item_facts("mymod:wrench"), Some((wrench, 1)));
        assert_eq!(dynamic_mod_item_facts("mymod:glow_crystal"), None);

        clear_dynamic_mod_registry();
        assert!(dynamic_mod_block("mymod:glow_crystal").is_none());
        assert!(dynamic_mod_item(wrench).is_none());
    }
}

/// Modded-state fact derivation and the `extend_create_registry` wiring.
/// The fixtures build a bare `BReg` — no vanilla pack needed — so they run
/// on strict-public exports too.
#[cfg(all(test, feature = "mod-suite"))]
mod mod_block_facts_tests {
    use super::*;
    use create_adapter::blockstates::{core_create_registry, DEFAULT_BASE_STATE_ID};

    fn empty_breg() -> BReg {
        BReg {
            bname: vec![],
            idx: HashMap::new(),
            props: vec![],
            dfl: vec![],
            st_lo: vec![],
            n_states: vec![],
            st_blk: vec![],
            st_fl: vec![],
            hardness: vec![],
            htools: vec![],
            tool_kind: vec![],
            unpaired: vec![],
            drops: vec![],
            drops_second: vec![],
            stack_size: vec![],
            behaviour: vec![],
            shapes: vec![],
            col_range: vec![],
            col_idx: vec![],
            pred: vec![],
            light: vec![],
            postproc: vec![],
            faces: vec![],
            tag_names: vec![],
            tag_bits: vec![],
            tag_ids: HashMap::default(),
            tag_cache: std::array::from_fn(|_| AtomicU64::new(0)),
            tag_order: HashMap::new(),
            facts: Vec::new().into_boxed_slice(),
            predicates: Vec::new().into_boxed_slice(),
            mineshaft: Vec::new().into_boxed_slice(),
            multiface: Vec::new().into_boxed_slice(),
            template_solid: Vec::new().into_boxed_slice(),
            create_reg: None,
        }
    }

    fn create_breg() -> BReg {
        let mut reg = empty_breg();
        reg.extend_create_registry(std::sync::Arc::new(core_create_registry(
            DEFAULT_BASE_STATE_ID,
        )));
        reg
    }

    /// A full solid modded block must behave like vanilla stone: opaque,
    /// full collision, all faces sturdy, redstone-conducting, and inside
    /// the pickaxe-mineable tag — the facts the zero-filled extension lost.
    #[test]
    fn modded_solid_blocks_are_opaque_sturdy_conducting_and_tagged() {
        let reg = create_breg();
        let casing = reg.state_of("create:andesite_casing", None);
        assert!(casing >= DEFAULT_BASE_STATE_ID);
        assert_eq!(reg.opacity_of(casing), 15);
        assert_eq!(reg.luminance_of(casing), 0);
        assert!(reg.is_solid_render(casing));
        assert!(reg.is_collision_shape_full_block(casing));
        assert!(!reg.is_collision_empty(casing));
        assert!(reg.is_redstone_conductor(casing));
        for direction in 0..6 {
            assert!(
                reg.is_face_sturdy(casing, direction, Support::Full),
                "direction {direction} must support torches and rails"
            );
            assert!(reg.side_solid(casing, direction as usize));
        }
        // A full-collision modded block collides with the unit cube and is
        // a template solid for structure connection updates.
        assert_eq!(reg.collision_boxes(casing).count(), 1);
        assert_eq!(reg.is_template_solid(casing), Some(true));
        assert!(reg.in_tag(casing, "minecraft:mineable/pickaxe"));
        assert!(reg.tag_members("minecraft:mineable/pickaxe").contains(
            &(reg.st_blk[casing as usize])
        ));
    }

    /// Decorative mounts keep their partial facts: a shaft passes light,
    /// has no full-cube collision, conducts no redstone and is not sturdy,
    /// while `waterlogged=true` still reports its carried fluid.
    #[test]
    fn modded_thin_blocks_stay_transparent_and_non_conducting() {
        let reg = create_breg();
        let shaft = reg.state_of(
            "create:shaft",
            Some(&mkprops(&[("axis", "y"), ("waterlogged", "false")])),
        );
        assert!(shaft >= DEFAULT_BASE_STATE_ID);
        assert_eq!(reg.opacity_of(shaft), 0);
        assert_eq!(reg.luminance_of(shaft), 0);
        assert!(reg.blocks_motion(shaft));
        assert!(!reg.is_solid_render(shaft));
        assert!(!reg.is_collision_shape_full_block(shaft));
        assert!(!reg.is_redstone_conductor(shaft));
        for direction in 0..6 {
            assert!(!reg.is_face_sturdy(shaft, direction, Support::Full));
        }
        assert!(!reg.in_tag(shaft, "minecraft:mineable/pickaxe"));
        let wet = reg.state_of(
            "create:hand_crank",
            Some(&mkprops(&[("facing", "north"), ("waterlogged", "true")])),
        );
        assert!(reg.is_liquid(wet));
        assert_eq!(reg.fluid_name(wet), "minecraft:water");
    }

    /// The derivation itself: emitters light up, `lit`/`blaze`/`powered`
    /// adjust per state, glass passes light, partial shapes dim it by one,
    /// and `*_block`/unknown names stay opaque cubes.
    #[test]
    fn derived_facts_follow_names_and_properties_generically() {
        let lum = |id: &str, props: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = props
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            derive_mod_block_facts(id, &pairs).light >> 4
        };
        assert_eq!(lum("mymod:rose_lamp", &[]), 14);
        assert_eq!(lum("mymod:glow_panel", &[]), 14);
        assert_eq!(lum("mymod:magma_vent", &[]), 7);
        assert_eq!(lum("mymod:arc_lamp", &[("lit", "true")]), 15);
        assert_eq!(lum("mymod:arc_lamp", &[("lit", "false")]), 0);
        assert_eq!(lum("mymod:arc_lamp", &[("powered", "true")]), 15);
        assert_eq!(lum("mymod:plain_box", &[("powered", "true")]), 0);
        assert_eq!(
            lum("create:blaze_burner", &[("blaze", "kindled")]),
            11
        );
        assert_eq!(lum("create:blaze_burner", &[("blaze", "none")]), 0);

        let glass = derive_mod_block_facts("mymod:framed_glass", &[]);
        assert_eq!(glass.light & 0x0f, 0);
        assert_ne!(glass.pred & FACT_BLOCKS_MOTION, 0);
        assert_eq!(glass.pred & FACT_COLLISION_FULL, 0);
        assert_eq!(glass.faces, 0);
        let slab = derive_mod_block_facts("mymod:basalt_slab", &[]);
        assert_eq!(slab.light & 0x0f, 1);
        assert_eq!(slab.pred & FACT_COLLISION_FULL, 0);
        let ore = derive_mod_block_facts("mymod:tin_ore", &[]);
        assert_eq!(ore.light & 0x0f, 15);
        assert_eq!(ore.faces, 0x003f_3f3f);
        // `grass_block`/`bedrock` must not read as `grass`/`bed`.
        assert_eq!(mod_block_shape("grass_block"), ModShape::Full);
        assert_eq!(mod_block_shape("bedrock"), ModShape::Full);
        assert_eq!(mod_block_shape("fluid_pipe"), ModShape::Thin);
        assert_eq!(mod_block_shape("water_wheel"), ModShape::Thin);
        assert_eq!(mod_block_shape("sump_water"), ModShape::Liquid);
        // Tag vocabulary is namespace-agnostic.
        assert!(mod_block_tag_names("oak_planks", ModShape::Full)
            .contains(&"minecraft:planks"));
        assert!(mod_block_tag_names("palm_leaves", ModShape::Leaves)
            .contains(&"minecraft:leaves"));
        assert!(mod_block_tag_names("tin_ore", ModShape::Full)
            .contains(&"minecraft:mineable/pickaxe"));
        assert!(mod_block_tag_names("cedar_planks", ModShape::Full)
            .contains(&"minecraft:mineable/axe"));
    }

    /// A vanilla table already reaching the mod range refuses the
    /// extension rather than corrupting both id spaces.
    #[test]
    fn extension_refuses_a_colliding_base() {
        let mut reg = empty_breg();
        reg.st_blk = vec![0; DEFAULT_BASE_STATE_ID as usize + 1];
        reg.extend_create_registry(std::sync::Arc::new(core_create_registry(
            DEFAULT_BASE_STATE_ID,
        )));
        assert!(reg.create_reg.is_none());
        assert_eq!(reg.state_count(), DEFAULT_BASE_STATE_ID as usize + 1);
    }

    /// The loader-agnostic extension writes its columns from what the entry declared, with no
    /// name heuristic anywhere: light emission, light opacity, hardness, solidity and the drop
    /// come from the entry (and from the item registered under the same name), so a block whose
    /// name ends in `_leaves` carries exactly what its loader stated and nothing else.
    #[test]
    fn dynamic_blocks_reach_the_dense_columns_without_name_heuristics() {
        let _guard = crate::world_guard();
        super::clear_dynamic_mod_registry();
        let mut crystal = DynamicBlockEntry::new("mymod:glow_crystal", 3.5);
        crystal.light_emission = 14;
        crystal.light_opacity = 12;
        crystal.properties.push((
            "lit".to_string(),
            vec!["false".to_string(), "true".to_string()],
        ));
        let mut pale_leaves = DynamicBlockEntry::new("mymod:pale_leaves", 0.2);
        pale_leaves.is_solid = false;
        pale_leaves.light_opacity = 1;
        assert_eq!(
            super::register_dynamic_mod_blocks(&[crystal, pale_leaves]),
            2
        );
        let item = super::register_dynamic_mod_item("mymod:glow_crystal", 1);
        assert_eq!(item, Some(DYNAMIC_MOD_ITEM_BASE + ADAPTER_ITEM_RANGE));
        let item = item.unwrap_or(-1);
        let mut reg = empty_breg();
        assert_eq!(reg.extend_dynamic_blocks(), 2);

        // Sorted by canonical name, so the ids depend on the set and not the load order.
        let base = reg.state_count() - 3;
        assert_eq!(reg.state_of("mymod:glow_crystal", None), base as u32);
        assert_eq!(
            reg.state_of("mymod:glow_crystal", Some(&mkprops(&[("lit", "true")]))),
            base as u32 + 1,
            "the property table expands in `state_of` order"
        );
        let crystal_state = reg.state_of("mymod:glow_crystal", None);
        assert_eq!(reg.luminance_of(crystal_state), 14);
        assert_eq!(reg.opacity_of(crystal_state), 12);
        assert_eq!(reg.hardness_of(crystal_state), 3.5);
        assert!(reg.is_solid(crystal_state));
        assert!(reg.is_collision_shape_full_block(crystal_state));
        assert!(reg.is_face_sturdy(crystal_state, 0, Support::Full));
        assert_eq!(reg.block_drop(crystal_state), Some(item));
        assert_eq!(reg.stack_size_of(crystal_state), 1);

        // `*_leaves` is not a rule on this path: the entry is the only input.
        let leaves_state = reg.state_of("mymod:pale_leaves", None);
        assert_eq!(reg.opacity_of(leaves_state), 1);
        assert!(!reg.is_solid(leaves_state));
        assert!(!reg.is_collision_shape_full_block(leaves_state));
        assert_eq!(reg.block_drop(leaves_state), None);

        // A second extension appends nothing: these names already own states.
        assert_eq!(reg.extend_dynamic_blocks(), 0);
        super::clear_dynamic_mod_registry();
    }
}

/// The modded item table's JAR-first contract: a synthetic mod that registers a
/// block item and an item that places nothing gets deterministic item ids with
/// zero hand-written `create:*` entry in the table, and the built-in catalog
/// stays a declared, counted `ItemProvenance::NameFallback` arm.
#[cfg(all(test, feature = "mod-suite"))]
mod mod_item_table_tests {
    use super::*;
    use create_adapter::blockstates::{
        create_jar_first_registry, CreateBlockRegistry, ItemProvenance, JarDeclaredItems,
        PropertyDef, DEFAULT_BASE_STATE_ID,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// A synthetic `zzzmod` JAR: `assets/zzzmod/blockstates/gearbox.json`
    /// declares one block and `assets/zzzmod/models/item/spanner.json` declares
    /// one item that no block owns — the two facts the item table projects.
    fn zzzmod_jar() -> (CreateBlockRegistry, JarDeclaredItems) {
        let mut blockstates: BTreeMap<String, Vec<PropertyDef>> = BTreeMap::new();
        blockstates.insert(
            "zzzmod:gearbox".to_string(),
            vec![PropertyDef::new("axis", &["x", "y", "z"])],
        );
        let registry = create_jar_first_registry(DEFAULT_BASE_STATE_ID, &[], &blockstates)
            .expect("synthetic JAR block table")
            .into_registry();
        let declared = JarDeclaredItems {
            items: ["zzzmod:gearbox", "zzzmod:spanner"]
                .iter()
                .map(|id| id.to_string())
                .collect::<BTreeSet<_>>(),
            jars_indexed: 1,
            jars_rejected: 0,
        };
        (registry, declared)
    }

    /// A JAR-registered block item and a JAR-registered item-only id resolve to
    /// their frozen table index, and the table carries no `create:*` name at
    /// all: the catalog is not consulted while a JAR declares items.
    #[test]
    fn jar_registered_mod_items_get_deterministic_ids_without_create_entries() {
        let (registry, declared) = zzzmod_jar();
        let table = live_create_item_registry_from(Some(&registry), &declared);
        let entries = table.entries();

        let names: Vec<&str> = entries.iter().map(|(item, _)| item.as_str()).collect();
        assert_eq!(
            names,
            vec!["zzzmod:gearbox", "zzzmod:spanner"],
            "the item table must be exactly what the JAR declared"
        );

        // The block owns the item of its own id; the item-only id places
        // nothing. Both ids are `LIVE_CREATE_ITEM_BASE` + the sorted index.
        assert_eq!(entries[0].1.as_deref(), Some("zzzmod:gearbox"));
        assert_eq!(entries[1].1, None);
        assert_eq!(
            create_item_id_in(entries, "zzzmod:gearbox", LIVE_CREATE_ITEM_BASE),
            LIVE_CREATE_ITEM_BASE
        );
        assert_eq!(
            create_item_id_in(entries, "zzzmod:spanner", LIVE_CREATE_ITEM_BASE),
            LIVE_CREATE_ITEM_BASE + 1
        );
        assert_eq!(
            table.provenance_of("zzzmod:gearbox"),
            Some(ItemProvenance::JarBlockItem)
        );
        assert_eq!(
            table.provenance_of("zzzmod:spanner"),
            Some(ItemProvenance::JarItemModel)
        );
        let provenance = table.provenance();
        assert!(provenance.jar_items_loaded);
        assert_eq!(provenance.name_fallback_items, 0);
        assert_eq!(provenance.jar_item_models, 1);
        assert_eq!(provenance.jars_indexed, 1);

        // An id no JAR declared resolves to no item, and the same sources
        // reproduce the same ids on a rebuild.
        assert_eq!(
            create_item_id_in(entries, "zzzmod:unregistered", LIVE_CREATE_ITEM_BASE),
            -1
        );
        let again = live_create_item_registry_from(Some(&registry), &declared);
        assert_eq!(again.entries(), entries);
        assert_eq!(again.provenance(), provenance);
    }

    /// A JAR-declared id wins over the catalog even when the catalog knows the
    /// same name, and the catalog's other item-only entries are not added
    /// under a mounted JAR.
    #[test]
    fn a_jar_declared_item_supersedes_the_catalog_seed_entry() {
        let (registry, mut declared) = zzzmod_jar();
        declared.items.insert("create:wrench".to_string());
        let table = live_create_item_registry_from(Some(&registry), &declared);

        assert_eq!(
            table.provenance_of("create:wrench"),
            Some(ItemProvenance::JarItemModel),
            "a JAR-declared wrench is JAR provenance, not the catalog seed"
        );
        assert_eq!(table.provenance().name_fallback_items, 0);
        assert_eq!(
            table.provenance_of("create:brass_ingot"),
            None,
            "the catalog seed must not add an item the mounted JAR did not declare"
        );
    }

    /// With no published block table and no declared item the whole table is the
    /// declared, counted `NameFallback` arm — and it says so.
    #[test]
    fn catalog_item_seed_is_a_counted_fallback_only_without_jar_items() {
        let table = live_create_item_registry_from(None, &JarDeclaredItems::default());
        let provenance = table.provenance();

        assert!(!provenance.jar_items_loaded);
        assert_eq!(provenance.jar_block_items, 0);
        assert_eq!(provenance.jar_item_models, 0);
        assert_eq!(provenance.alias_items, 1);
        // 31 catalog block items + the legacy belt alias + 8 item-only ids.
        assert_eq!(provenance.total_items, 40);
        assert_eq!(provenance.name_fallback_items, 39);
        assert!(table.summary().contains("no JAR-declared items"));

        // The item-only catalog entries place nothing; the canonical belt block
        // is what the legacy alias item places.
        let placed = |item: &str| {
            table
                .entries()
                .iter()
                .find(|(name, _)| name == item)
                .unwrap_or_else(|| panic!("missing item {item}"))
                .1
                .clone()
        };
        assert_eq!(placed("create:wrench"), None);
        assert_eq!(placed("create:zinc_ingot"), None);
        assert_eq!(placed("create:belt"), Some("create:belt".to_string()));
        assert_eq!(
            placed("create:mechanical_belt"),
            Some("create:belt".to_string())
        );
        assert_eq!(
            table.provenance_of("create:mechanical_belt"),
            Some(ItemProvenance::BlockAlias)
        );
    }

    /// The item ids the frozen table hands out are exactly its indices, so a
    /// block drop and the `MRS1` item map can never disagree.
    #[test]
    fn frozen_table_index_is_the_item_id() {
        let table = live_create_item_table();
        let mut sorted = table.to_vec();
        sorted.sort();
        assert_eq!(
            sorted, table,
            "item ids must be sorted to stay deterministic"
        );
        for (index, (item, _)) in table.iter().enumerate() {
            assert_eq!(
                live_create_block_item_id(item),
                LIVE_CREATE_ITEM_BASE + index as i64,
                "{item}"
            );
            assert_eq!(
                create_item_id_in(table, item, LIVE_CREATE_ITEM_BASE),
                LIVE_CREATE_ITEM_BASE + index as i64,
                "{item}"
            );
        }
        assert_eq!(live_create_block_item_id("zzzmod:absent"), -1);
    }
}

/// The leaked-generation cells behind `breg()` and the modded item table: a
/// reset must publish a fresh generation while every borrowed `&'static`
/// stays valid. Assertions are authority-agnostic — a concurrent
/// `fresh_suite` may swap the mod-registry authority mid-test, so each
/// generation is checked for internal consistency rather than equality with
/// its sibling.
#[cfg(all(test, feature = "mod-suite"))]
mod registry_generation_tests {
    use super::*;

    /// Every complete `BReg` pushes `bname`, `props` and `n_states` together
    /// per block and resizes the state-indexed columns as one, so a freed or
    /// half-built table cannot satisfy that — reading it off the leaked old
    /// generation proves the generation stayed intact. (`idx` is excluded:
    /// a modded id that shadows an existing name overwrites its slot.)
    fn assert_complete(reg: &BReg) {
        assert_eq!(reg.props.len(), reg.bname.len());
        assert_eq!(reg.n_states.len(), reg.bname.len());
        assert_eq!(reg.st_blk.len(), reg.st_fl.len());
    }

    #[test]
    fn dense_registry_reset_publishes_a_fresh_valid_generation() {
        let first = breg();
        block_registry_test_support::reset_dense_registry();
        let second = breg();

        assert!(
            matches!((first, second), (None, None) | (Some(_), Some(_))),
            "breg() availability must not flip across a reset"
        );
        if let (Some(old), Some(new)) = (first, second) {
            assert_ne!(
                old as *const BReg, new as *const BReg,
                "reset must publish a newly built generation"
            );
            assert_complete(old);
            assert_complete(new);
        }
        // (None, None): the pack is absent in minimal checkouts, so the
        // cell republishes its absent answer — still exercising reset.
    }

    /// The item table is infallible — the catalog fallback arm guarantees a
    /// table even with no JARs — so both generations always exist.
    #[test]
    fn item_registry_reset_publishes_a_fresh_valid_generation() {
        let old = live_create_item_registry();
        let old_addr = old as *const _ as usize;
        mod_registry_test_support::reset_item_registry();
        let new = live_create_item_registry();

        assert_ne!(
            new as *const _ as usize, old_addr,
            "reset must publish a newly built generation"
        );
        for table in [old, new] {
            let entries = table.entries();
            for (index, (item, _)) in entries.iter().enumerate() {
                assert_eq!(
                    create_item_id_in(entries, item, LIVE_CREATE_ITEM_BASE),
                    LIVE_CREATE_ITEM_BASE + index as i64,
                    "{item}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Pinned block/item behaviour facts (`assets/block_behaviour_facts_1211.json`).
//
// The per-block facts a block state answers, which is the owner this module
// already is for the block-entity facts, and the pack layout they are read from
// (`VersionAssetPaths`) is this module's own. The datapack loader re-exports
// them for the flat crate-root callers.
//
// Vanilla owns these facts in code, not in a datapack: `BlockBehaviour.Properties
// .pushReaction(...)`/`.instrument(...)`/`.friction(...)`, `BlockStateBase.isSignalSource()`
// and the redstone device classes, the `BlockEntityType`
// valid-block sets, the `Container` a block entity type creates, the `FoodProperties`
// an item's `food` component default carries, `ComposterBlock.COMPOSTABLES` and
// `AbstractFurnaceBlockEntity.getFuel()`. The server used to spell each of them as a
// hand-written Rust table, which is the defect class the data-driven rule targets: a
// partial copy cannot fail, it just answers wrongly for the blocks it forgot.
//
// `tools/block_behaviour_facts.py` reads them from the pinned jar's live registries
// and writes `assets/block_behaviour_facts_1211.json`; this loader is the only reader.
// Rows are keyed by bare registry name (`oak_planks`, not `minecraft:oak_planks`), the
// spelling every consumer here already has.
static BLOCK_BEHAVIOUR_FACTS: std::sync::OnceLock<Option<BlockBehaviourFacts>> =
    std::sync::OnceLock::new();

/// The generator, pinned in the artifact header so a hand-written or stale file is
/// rejected instead of being read as data.
const BEHAVIOUR_FACTS_GENERATOR: &str = "tools/block_behaviour_facts.py";
/// Format and extractor versions the loader understands. The `friction`,
/// `openSound`/`closeSound`, `redstoneComponent`, `suspiciousStewEffects`, `walkPathLand` and
/// `placementFacing` columns are additive — a row without them still loads and answers the
/// builder default, "no sound", "not a redstone device", "no suspicious stew effect", "no
/// pathfinding answer" and "no placement facing" — so `format` stays 1; `extractor_version`
/// moves with each column so an artifact written before one existed cannot pass as one whose
/// every block carries it. The four `v8` top-level sections (`basalt_columns_cannot_place_on`,
/// `blackstone_replacements`, `boss_bar_colors`, `chat_formattings`) are not additive: they are
/// the whole table a consumer asks for, so a document without them is rejected rather than
/// answering an empty list that would silently change a feature, a processor or a command.
const BEHAVIOUR_FACTS_FORMAT: u64 = 1;
const BEHAVIOUR_FACTS_EXTRACTOR_VERSION: u64 = 8;
/// The 1.21.1 server jar every fact was read from, the same digest
/// `tools/vanilla_java.py` pins.
const BEHAVIOUR_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const BEHAVIOUR_FACTS_MINECRAFT: &str = "1.21.1";
/// Artifact stem; the pack's version tag is appended, so `MEGU_VERSION_DIR` selects a
/// matching file the same way `block_registry`'s pack files do (`blocks_1211.json` /
/// `blocks.json` -> `block_behaviour_facts_1211.json` / `block_behaviour_facts.json`).
const BEHAVIOUR_FACTS_STEM: &str = "block_behaviour_facts";

/// `BlockBehaviour.Properties`' own friction default, the answer for a block the artifact
/// carries no value for (a row written before the column, or a block outside the vanilla
/// registry). The physics crate already owns that number, so this names it instead of
/// repeating the literal.
const BEHAVIOUR_FACTS_DEFAULT_FRICTION: f32 =
    megu_core::vanilla_physics::VANILLA_GROUND_FRICTION_DEFAULT;

/// The per-block behaviour facts a consumer needs, in the artifact's own vocabulary.
pub(crate) struct BlockBehaviourFact {
    /// `BlockStateBase.getPistonPushReaction()`, lower-case (`normal`, `destroy`,
    /// `block`, `push_only`, `ignore`).
    pub(crate) push_reaction: &'static str,
    /// `BlockStateBase.instrument()`, the vanilla `NoteBlockInstrument` serialized name.
    pub(crate) instrument: &'static str,
    /// The `BlockEntityType` registry id that lists this block, if any.
    pub(crate) block_entity_type: Option<&'static str>,
    /// `Container.getContainerSize()` of that block entity, or 0 when it is not a
    /// `Container` (a beacon or a campfire has a block entity and slots but is not a
    /// `Container`, which is the question the container paths ask).
    pub(crate) container_slots: u16,
    /// `BlockBehaviour.getFriction()`: the ground friction `Entity.move` multiplies the
    /// horizontal delta by. `None` only when the row predates the column, which
    /// [`BlockBehaviourFacts::friction_of`] answers with the builder default.
    pub(crate) friction: Option<f32>,
    /// The `BlockSetType`/`WoodType` sound `DoorBlock`/`TrapDoorBlock`/
    /// `FenceGateBlock.neighborChanged` plays when `OPEN` flips on — bare
    /// sound-event id, `None` for every other block.
    pub(crate) open_sound: Option<&'static str>,
    /// The matching `OPEN -> false` sound.
    pub(crate) close_sound: Option<&'static str>,
    /// The block participates in redstone: `BlockStateBase.isSignalSource()` answered true,
    /// or the block is a member of one of the jar's redstone device classes (door, trapdoor,
    /// fence gate, piston, rail, bulb, hopper, dispenser/dropper, crafter, note block, TNT,
    /// lamp, bell, tripwire, structure block, command blocks, big dripleaf). A container a
    /// comparator can read but nothing else reacts to (`chest`, `barrel`, `furnace`, ...) is
    /// not a device, so its placement does not wake a redstone pass.
    pub(crate) redstone_component: bool,
    /// `SuspiciousEffectHolder.getSuspiciousEffects()`: what the suspicious-stew recipe copies
    /// into the bowl. `None` for a block that is not an effect holder (and for a row written
    /// before the column existed), which is the answer the recipe's own input test asks.
    pub(crate) suspicious_stew_effects: Option<&'static [StewEffect]>,
    /// The rule that reproduces `BlockStateBase.isPathfindable(PathComputationType.LAND)` for
    /// every state of the block — the predicate `WalkNodeEvaluator.getPathTypeFromState` asks
    /// last. `None` only when the row predates the column.
    pub(crate) walk_path_land: Option<WalkPathLand>,
    /// How `Block.getStateForPlacement(BlockPlaceContext)` derives `FACING`, or `None` when the
    /// block's default state carries no `facing` property (and for a row written before the
    /// column existed).
    pub(crate) placement_facing: Option<PlacementFacing>,
    /// `BlockStateBase.canBeReplaced()`: whether a placement may overwrite this cell (air, the
    /// three air kinds, the fluids, the grasses, ferns and seagrasses, fire, snow, vines, glow
    /// lichen, the light block, `structure_void` and the roots). `false` for a row written
    /// before the column, which is the answer "this cell is occupied" that a placement may act
    /// on rather than a signal to overwrite an occupied vanilla cell.
    pub(crate) can_be_replaced: bool,
    /// Membership of vanilla's falling-block class (`FallingBlock`): sand, red sand, gravel,
    /// the three anvils, the 16 concrete powders and the dragon egg. `suspicious_sand` and
    /// `suspicious_gravel` are `BrushableBlock`s and do not fall, so a consumer that spelled
    /// them as falling blocks was reading a class fact wrong rather than missing one.
    pub(crate) is_falling_block: bool,
    /// `BlockStateBase.isRedstoneConductor(EmptyBlockGetter.INSTANCE, origin)` on the block's
    /// default state: the full cube a signal crosses, which glass, tinted glass, glowstone, a
    /// sea lantern, ice, TNT, a piston, a beacon and an observer are not.
    ///
    /// `None` only for a row written before the column. A consumer keeps the builder default
    /// (`blocksMotion && isCollisionShapeFullBlock`) in that case, which is why absence must not
    /// collapse into `false`: a stale artifact would then claim stone conducts nothing.
    pub(crate) is_redstone_conductor: Option<bool>,
    /// `BlockStateBase.isSolidRender(EmptyBlockGetter.INSTANCE, origin)` on the block's default
    /// state: the solid full-cube renderer, which glass, chain, a lantern, a ladder, a hopper, a
    /// cauldron, an anvil, a conduit, a lily pad, bamboo, a sea pickle and scaffolding are not.
    /// `None` for a row written before the column, for the same reason as the conductor.
    pub(crate) is_solid_render: Option<bool>,
    /// `BlockStateBase.isSuffocating(EmptyBlockGetter.INSTANCE, origin)` on the block's default
    /// state: the block an entity suffocates inside. `false` for a row written before the
    /// column, which is the answer a suffocation gate must not act on for a cell it cannot
    /// prove.
    pub(crate) is_suffocating: bool,
    /// `FireBlock.getIgniteOdds`/`getBurnOdds` for the default state: the `(ignite, burn)`
    /// chances `FireBlock.setFlammable` installed (TNT `(15, 100)`, planks `(5, 20)`, wool
    /// `(30, 60)`), or `None` when the block neither ignites nor burns.
    pub(crate) fire_odds: Option<(u16, u16)>,
    /// `BlockBehaviour.blocksMotion()` on the block's default state: whether the block stops a
    /// moving entity. Vanilla's builder default is `true`, and the shape formula
    /// (`!collisionShape.isEmpty()`) is what a synthesizer can only approximate, because a
    /// ladder, a lily pad, snow, a sign, bamboo, a sea pickle, scaffolding, an azalea and a
    /// carpet have a collision box and answer `false`.
    pub(crate) blocks_motion: bool,
    /// `StructurePiece.SHAPE_CHECK_BLOCKS.contains(state.getBlock())`: the blocks whose
    /// `StructurePiece.placeBlock` marks the cell for post-processing, so the owning chunk
    /// recomputes the connection shape when it is promoted. Exactly eleven `Blocks` identities,
    /// so a consumer that read a tag (`#minecraft:fences` holds the newer woods this set
    /// deliberately omits) would broaden the predicate.
    pub(crate) shape_check_block: bool,
    /// `BlockBehaviour.updateShape` is **not** the identity for this block: something in the
    /// block's class graph specializes the neighbour update, or overrides `canSurvive` in a way
    /// that makes the update observable. The negation is the sound fast-skip for a shape pass —
    /// a block whose `updateShape` is the identity cannot answer differently.
    pub(crate) overrides_update_shape: bool,
    /// Membership of `RandomizableContainer`: the block entity `setBlockEntityLootTable`
    /// fills by spending a `nextLong` for its `LootTableSeed`. A furnace and a brewing stand are
    /// containers that spend no draw; `decorated_pot` and `hopper` are not containers in the
    /// `Container` sense but do spend one.
    pub(crate) randomizable_container: bool,
    /// Membership of `SpawnUtil`'s legacy iron-golem floor blacklist: the blocks
    /// `!state.is(COBWEB|...)` and the `instanceof StainedGlassPaneBlock|StainedGlassBlock|
    /// LeavesBlock` exclusions fold into one per-block answer, which is a class fact no block
    /// tag spans.
    pub(crate) legacy_iron_golem_floor_blocked: bool,
}

/// One `SuspiciousStewEffects.Entry`: a `MobEffect` registry id (bare, no namespace) and the
/// effect's duration in game ticks.
pub(crate) struct StewEffect {
    pub(crate) effect: &'static str,
    pub(crate) duration: i32,
}

/// The `walkPathLand` column's rule vocabulary. Each variant reproduces
/// `BlockStateBase.isPathfindable(PathComputationType.LAND)` for every state of one block, so a
/// caller answers the predicate from one rule instead of a per-state copy of a boolean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WalkPathLand {
    /// Every state of the block answers the same.
    Constant(bool),
    /// The answer is this boolean property's value: doors, trapdoors and fence gates answer
    /// their `open` state.
    Property(&'static str),
    /// The answer is `value < below` on this integer property: snow answers `layers < 5`.
    Below { property: &'static str, below: u8 },
}

/// The `placementFacing` column's vocabulary: how the block's own
/// `getStateForPlacement` derives `FACING` from the placement context, measured by probing
/// three horizontal directions against all six clicked faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlacementFacing {
    /// The opposite of the player's horizontal direction (a furnace, a lectern, glazed
    /// terracotta).
    OppositeHorizontal,
    /// The player's horizontal direction itself (stairs, doors, fence gates, a decorated pot).
    Horizontal,
    /// That direction rotated clockwise (an anvil).
    RightHorizontal,
    /// That direction rotated counter-clockwise.
    LeftHorizontal,
    /// The clicked face (a shulker box).
    ClickedFace,
    /// The nearest looking direction, flipped (a dispenser, a piston, a barrel).
    VerticalUp,
    /// The nearest looking direction, unflipped (an observer).
    VerticalDown,
    /// One absolute direction whatever the context, and a block no player places (a piston
    /// head).
    Fixed(&'static str),
    /// A formula the vocabulary does not name (a hopper flips the clicked face except on the
    /// top face, which is the horizontal direction).
    ProbeDependent,
    /// The block answered no placement state.
    NoState,
}

impl PlacementFacing {
    /// The artifact token for this answer, or `None` for a token outside the vocabulary (which
    /// a reader treats as "no fact" rather than as one of the answers).
    fn from_token(token: &str) -> Option<PlacementFacing> {
        Some(match token {
            "opposite_horizontal" => PlacementFacing::OppositeHorizontal,
            "horizontal" => PlacementFacing::Horizontal,
            "right_horizontal" => PlacementFacing::RightHorizontal,
            "left_horizontal" => PlacementFacing::LeftHorizontal,
            "clicked_face" => PlacementFacing::ClickedFace,
            "vertical_up" => PlacementFacing::VerticalUp,
            "vertical_down" => PlacementFacing::VerticalDown,
            "fixed_north" => PlacementFacing::Fixed("north"),
            "fixed_south" => PlacementFacing::Fixed("south"),
            "fixed_east" => PlacementFacing::Fixed("east"),
            "fixed_west" => PlacementFacing::Fixed("west"),
            "fixed_up" => PlacementFacing::Fixed("up"),
            "fixed_down" => PlacementFacing::Fixed("down"),
            "probe_dependent" => PlacementFacing::ProbeDependent,
            "none" => PlacementFacing::NoState,
            _ => return None,
        })
    }
}

/// The per-item behaviour facts a consumer needs.
pub(crate) struct ItemBehaviourFact {
    /// `FoodProperties.nutrition()`; 0 for a non-food item.
    pub(crate) nutrition: u8,
    /// `FoodProperties.saturation()`, already `nutrition * modifier * 2`.
    pub(crate) saturation: f32,
    /// `ComposterBlock.COMPOSTABLES`' chance for the item.
    pub(crate) composter_chance: Option<f32>,
    /// `AbstractFurnaceBlockEntity.getFuel()`'s single-item value. Tag-driven fuel is
    /// resolved by the caller from the loaded item tags, exactly like vanilla.
    pub(crate) burn_ticks: i32,
}

/// The loaded artifact: bare-name lookups for both sections, plus the four document-level
/// tables vanilla keeps in a class initializer rather than in a datapack.
pub(crate) struct BlockBehaviourFacts {
    blocks: std::collections::HashMap<&'static str, BlockBehaviourFact>,
    items: std::collections::HashMap<&'static str, ItemBehaviourFact>,
    /// `BasaltColumnsFeature.CANNOT_PLACE_ON`, as `minecraft:`-prefixed block ids.
    basalt_columns_cannot_place_on: std::collections::HashSet<&'static str>,
    /// `BlackstoneReplaceProcessor`'s `ImmutableMap<Block, Block>`, input id -> replacement id,
    /// both `minecraft:`-prefixed.
    blackstone_replacements: std::collections::HashMap<&'static str, &'static str>,
    /// `BossBarColor.values()` in ordinal order: the wire id is the index, the name is the
    /// enum's `StringRepresentable` spelling.
    boss_bar_colors: Vec<&'static str>,
    /// `ChatFormatting.values()` in ordinal order: the id is the index and the name is the
    /// serialized spelling (lower case, non-letters stripped).
    chat_formattings: Vec<&'static str>,
}

impl BlockBehaviourFacts {
    /// The facts for a block id, bare or `minecraft:`-prefixed. A name outside the
    /// `minecraft` namespace is a modded block and has no vanilla fact.
    pub(crate) fn block(&self, name: &str) -> Option<&BlockBehaviourFact> {
        self.blocks.get(behaviour_fact_key(name)?)
    }

    /// The facts for an item id, bare or `minecraft:`-prefixed.
    pub(crate) fn item(&self, name: &str) -> Option<&ItemBehaviourFact> {
        self.items.get(behaviour_fact_key(name)?)
    }

    /// `BlockBehaviour.getFriction()` for a block id, bare or `minecraft:`-prefixed,
    /// answering only what the artifact extracted.
    ///
    /// `None` means the artifact has no value for this block: a row written before the
    /// `friction` column existed, or an id outside the vanilla registry. Callers that need
    /// a number use [`Self::friction_of`]; callers that must not silently substitute the
    /// default (for example one that logs a missing fact) ask here.
    pub(crate) fn explicit_friction_of(&self, name: &str) -> Option<f32> {
        self.block(name).and_then(|fact| fact.friction)
    }

    /// `BlockBehaviour.getFriction()` for a block id, with `BlockBehaviour.Properties`'
    /// own default for a block the artifact carries no value for.
    ///
    /// Vanilla reads this from the block the entity stands on (`Entity.move`), so every
    /// caller already has the block; the default covers a modded block and a stale
    /// artifact, never a vanilla block that loaded successfully.
    pub(crate) fn friction_of(&self, name: &str) -> f32 {
        self.explicit_friction_of(name)
            .unwrap_or(BEHAVIOUR_FACTS_DEFAULT_FRICTION)
    }

    /// Whether the block participates in redstone, for a block id that is bare or
    /// `minecraft:`-prefixed.
    ///
    /// `false` means the artifact has no device fact for the id: a modded block (the
    /// artifact only carries vanilla blocks), or a block that is not a redstone source,
    /// conductor, diode or reactive device. Callers use this to decide whether a block
    /// write can move a redstone network, so a block the artifact does not carry — and a
    /// missing artifact — must answer `false` rather than waking a pass for every edit.
    pub(crate) fn is_redstone_component(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.redstone_component)
    }

    /// `SuspiciousEffectHolder.getSuspiciousEffects()` for a block id that is bare or
    /// `minecraft:`-prefixed: the effect list the suspicious-stew recipe copies into the bowl.
    ///
    /// `None` means the block is not an effect holder (or the artifact predates the column), and
    /// that is exactly the answer the recipe's input test asks — a mushroom, a bowl or a modded
    /// block is not a flower.
    pub(crate) fn suspicious_stew_effects(&self, name: &str) -> Option<&'static [StewEffect]> {
        self.block(name).and_then(|fact| fact.suspicious_stew_effects)
    }

    /// The rule that reproduces `BlockStateBase.isPathfindable(PathComputationType.LAND)` for
    /// every state of the block, or `None` for an id outside the artifact.
    ///
    /// A caller needs the rule rather than a value because three vanilla families answer their
    /// states differently: doors, trapdoors and fence gates answer their `open` property and snow
    /// answers `layers < 5`. Both come out of the artifact, so the caller carries no formula.
    pub(crate) fn walk_path_land(&self, name: &str) -> Option<WalkPathLand> {
        self.block(name).and_then(|fact| fact.walk_path_land)
    }

    /// How the block's `getStateForPlacement` derives `FACING`, or `None` when the block has no
    /// `facing` property or the artifact predates the column.
    pub(crate) fn placement_facing(&self, name: &str) -> Option<PlacementFacing> {
        self.block(name).and_then(|fact| fact.placement_facing)
    }

    /// `BlockStateBase.canBeReplaced()` for a block id that is bare or `minecraft:`-prefixed:
    /// whether a placement may overwrite the cell.
    ///
    /// `false` means the artifact carries no replaceable fact for the id — a modded block (the
    /// artifact only carries vanilla blocks), a block outside the vanilla registry, or a missing
    /// artifact — and "occupied" is the answer a placement may act on: an unproven cell is never
    /// overwritten.
    pub(crate) fn can_be_replaced(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.can_be_replaced)
    }

    /// Membership of vanilla's falling-block class, for a block id that is bare or
    /// `minecraft:`-prefixed. `false` for a block the artifact does not carry (a modded block)
    /// and for a vanilla block outside the class, exactly like the registry's own default.
    pub(crate) fn is_falling_block(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.is_falling_block)
    }

    /// `BlockStateBase.isRedstoneConductor(...)` on the block's default state, or `None` when the
    /// block is not in the artifact (a modded block, or a missing artifact).
    ///
    /// A caller needs the distinction because vanilla overrides the builder default
    /// (`blocksMotion && isCollisionShapeFullBlock`) *per block* to always (mud, soul sand) or
    /// never (glass, ice, a beacon, ...), and the answer for a shape-varying block — a slab's
    /// `type=double` half, a piston's `extended` head — is still the state formula. `Some` that
    /// differs from the default state's formula is that override; `Some` that agrees means the
    /// formula answers every state.
    pub(crate) fn redstone_conductor_of(&self, name: &str) -> Option<bool> {
        self.block(name).and_then(|fact| fact.is_redstone_conductor)
    }

    /// `BlockStateBase.isSolidRender(...)` on the block's default state, or `None` when the block
    /// is not in the artifact. Same `Some`/`None` contract as [`Self::redstone_conductor_of`]:
    /// the caller compares the answer against the shape formula so snow's `layers` and a slab's
    /// `type` keep answering their own state.
    pub(crate) fn solid_render_of(&self, name: &str) -> Option<bool> {
        self.block(name).and_then(|fact| fact.is_solid_render)
    }

    /// `BlockStateBase.isSuffocating(...)` on the block's default state; `false` for a block the
    /// artifact does not carry, the answer that never suffocates a cell it cannot prove.
    pub(crate) fn is_suffocating(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.is_suffocating)
    }

    /// `FireBlock.getIgniteOdds`/`getBurnOdds` for the block's default state, or `None` when the
    /// block neither ignites nor burns (and for an id outside the artifact).
    pub(crate) fn fire_odds(&self, name: &str) -> Option<(u16, u16)> {
        self.block(name).and_then(|fact| fact.fire_odds)
    }

    /// `BlockBehaviour.blocksMotion()` for a block id, bare or `minecraft:`-prefixed, or `None`
    /// when the id is outside the artifact.
    ///
    /// The distinction the caller needs is `None` versus `Some(false)`: a modded block (and a
    /// missing artifact) has no vanilla answer, so a synthesizer that must produce *some* motion
    /// flag keeps its collision-shape guess, while a vanilla block answers the class fact that no
    /// shape formula reproduces.
    pub(crate) fn blocks_motion_of(&self, name: &str) -> Option<bool> {
        self.block(name).map(|fact| fact.blocks_motion)
    }

    /// `StructurePiece.SHAPE_CHECK_BLOCKS.contains(state.getBlock())`; `false` for an id outside
    /// the artifact, which is the answer "this block's placement marks nothing".
    pub(crate) fn shape_check_block(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.shape_check_block)
    }

    /// Whether `BlockBehaviour.updateShape` is something other than the identity for this block,
    /// or `None` for an id outside the artifact. A shape fast-skip reads this as
    /// `!overrides_update_shape_of(name)`, so absence must stay distinguishable from `false`.
    pub(crate) fn overrides_update_shape_of(&self, name: &str) -> Option<bool> {
        self.block(name).map(|fact| fact.overrides_update_shape)
    }

    /// Membership of `RandomizableContainer`; `false` for an id outside the artifact, the answer
    /// that spends no `LootTableSeed` draw for a block the data cannot name.
    pub(crate) fn is_randomizable_container(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.randomizable_container)
    }

    /// Whether `SpawnUtil`'s legacy iron-golem floor test rejects this block, or `None` for an id
    /// outside the artifact. A caller folds `None` into `false` — the direction that keeps a spawn
    /// attempt alive rather than dropping it for a block the data does not carry.
    pub(crate) fn legacy_iron_golem_floor_blocked(&self, name: &str) -> Option<bool> {
        self.block(name).map(|fact| fact.legacy_iron_golem_floor_blocked)
    }

    /// `BasaltColumnsFeature.CANNOT_PLACE_ON.contains(block)`, for a block id bare or
    /// `minecraft:`-prefixed.
    pub(crate) fn basalt_columns_cannot_place_on(&self, name: &str) -> bool {
        match document_table_key(name) {
            Some(key) => self.basalt_columns_cannot_place_on.contains(key),
            None => false,
        }
    }

    /// `BlackstoneReplaceProcessor`'s replacement for a block id, bare or
    /// `minecraft:`-prefixed, as the canonical `minecraft:` id the map stores.
    pub(crate) fn blackstone_replacement(&self, name: &str) -> Option<&str> {
        self.blackstone_replacements
            .get(document_table_key(name)?)
            .copied()
    }

    /// The `BossBarColor` ordinal for a serialized name, i.e. the id the `boss_event` packet
    /// carries.
    pub(crate) fn boss_bar_color_id(&self, name: &str) -> Option<u8> {
        let index = self.boss_bar_colors.iter().position(|color| *color == name)?;
        u8::try_from(index).ok()
    }

    /// The `ChatFormatting` id for a serialized name — the bare spelling a
    /// `/team modify <team> color <value>` argument and a `TeamColor` NBT string both use.
    pub(crate) fn chat_formatting_id(&self, name: &str) -> Option<i32> {
        let index = self.chat_formattings.iter().position(|format| *format == name)?;
        i32::try_from(index).ok()
    }

    /// The serialized `ChatFormatting` name for an id, or `None` for an id past the end.
    pub(crate) fn chat_formatting_name(&self, id: usize) -> Option<&str> {
        self.chat_formattings.get(id).copied()
    }

    /// Parse one artifact document. Header fields are checked here, not at the call
    /// site, so every consumer gets the same fail-closed answer.
    fn parse(bytes: &[u8]) -> Result<BlockBehaviourFacts, String> {
        let doc = jparse(bytes).ok_or("not a JSON document")?;
        if crate::json::jnum(&doc, "format") != Some(BEHAVIOUR_FACTS_FORMAT as f64) {
            return Err(format!("format {:?} != {BEHAVIOUR_FACTS_FORMAT}",
                               crate::json::jnum(&doc, "format")));
        }
        if crate::json::jnum(&doc, "extractor_version") != Some(BEHAVIOUR_FACTS_EXTRACTOR_VERSION as f64) {
            return Err(format!("extractor_version {:?} != {BEHAVIOUR_FACTS_EXTRACTOR_VERSION}",
                               crate::json::jnum(&doc, "extractor_version")));
        }
        if crate::json::jstr(&doc, "generated_by").as_deref() != Some(BEHAVIOUR_FACTS_GENERATOR) {
            return Err(format!("generated_by {:?} != {BEHAVIOUR_FACTS_GENERATOR}",
                               crate::json::jstr(&doc, "generated_by")));
        }
        if crate::json::jstr(&doc, "minecraft").as_deref() != Some(BEHAVIOUR_FACTS_MINECRAFT) {
            return Err(format!("minecraft {:?} != {BEHAVIOUR_FACTS_MINECRAFT}",
                               crate::json::jstr(&doc, "minecraft")));
        }
        if crate::json::jstr(&doc, "jar_sha1").as_deref() != Some(BEHAVIOUR_FACTS_JAR_SHA1) {
            return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
        }
        let mut blocks = std::collections::HashMap::new();
        for row in crate::json::jarr(&doc, "blocks").ok_or("no blocks array")? {
            let name = behaviour_text(row, "name").ok_or("block row without a name")?;
            let push_reaction =
                behaviour_text(row, "pushReaction").ok_or("block row without pushReaction")?;
            let instrument =
                behaviour_text(row, "instrument").ok_or("block row without instrument")?;
            let slots = behaviour_number(row, "containerSlots")
                .ok_or("block row without containerSlots")?;
            if !(0.0..=64.0).contains(&slots) || slots.fract() != 0.0 {
                return Err(format!("{name}: containerSlots {slots} out of range"));
            }
            // `friction` is additive: a row written before the column existed answers
            // `None` and the accessor supplies the builder default. A present value is
            // held to the vanilla range instead of being clamped.
            let friction = match behaviour_number(row, "friction") {
                Some(value) if (0.0..=1.0).contains(&value) => Some(value as f32),
                Some(value) => return Err(format!("{name}: friction {value} out of range")),
                None => None,
            };
            let fact = BlockBehaviourFact {
                push_reaction: leak_str(push_reaction),
                instrument: leak_str(instrument),
                block_entity_type: behaviour_text(row, "blockEntityType").map(leak_str),
                container_slots: slots as u16,
                friction,
                open_sound: behaviour_text(row, "openSound").map(leak_str),
                close_sound: behaviour_text(row, "closeSound").map(leak_str),
                // Additive like `friction`: a row written before the column existed answers
                // `false`, which is the answer for "not a vanilla redstone device" that a
                // consumer may act on, never a signal to wake a pass.
                redstone_component: crate::json::jbool(row, "redstoneComponent", false),
                suspicious_stew_effects: behaviour_stew_effects(row, "suspiciousStewEffects")
                    .map_err(|error| format!("{name}: {error}"))?,
                walk_path_land: behaviour_walk_path_land(row, "walkPathLand")
                    .map_err(|error| format!("{name}: {error}"))?,
                placement_facing: behaviour_placement_facing(row, "placementFacing")
                    .map_err(|error| format!("{name}: {error}"))?,
                // Additive like `friction`: a row written before the column existed answers
                // `false` (or `None` for the two predicates whose absence must keep the shape
                // formula authoritative). Neither answer can invert a vanilla block.
                can_be_replaced: crate::json::jbool(row, "canBeReplaced", false),
                is_falling_block: crate::json::jbool(row, "isFallingBlock", false),
                is_redstone_conductor: behaviour_flag(row, "isRedstoneConductor", &name)?,
                is_solid_render: behaviour_flag(row, "isSolidRender", &name)?,
                is_suffocating: crate::json::jbool(row, "isSuffocating", false),
                fire_odds: behaviour_fire_odds(row, "fireOdds")
                    .map_err(|error| format!("{name}: {error}"))?,
                // The `v8` class predicates. Additive like `friction`: a row written before the
                // columns existed answers `false`, which for `blocksMotion` is the conservative
                // "does not stop an entity" and for the other four is the answer "the class fact
                // is not true of this block".
                blocks_motion: crate::json::jbool(row, "blocksMotion", false),
                shape_check_block: crate::json::jbool(row, "shapeCheckBlock", false),
                overrides_update_shape: crate::json::jbool(row, "overridesUpdateShape", false),
                randomizable_container: crate::json::jbool(row, "randomizableContainer", false),
                legacy_iron_golem_floor_blocked: crate::json::jbool(
                    row,
                    "legacyIronGolemFloorBlocked",
                    false,
                ),
            };
            if blocks.insert(leak_str(name), fact).is_some() {
                return Err("artifact repeats a block name".to_string());
            }
        }
        let mut items = std::collections::HashMap::new();
        for row in crate::json::jarr(&doc, "items").ok_or("no items array")? {
            let name = behaviour_text(row, "name").ok_or("item row without a name")?;
            let nutrition = behaviour_number(row, "nutrition")
                .ok_or("item row without nutrition")?;
            let saturation = behaviour_number(row, "saturation")
                .ok_or("item row without saturation")?;
            let burn = behaviour_number(row, "burnTicks").ok_or("item row without burnTicks")?;
            if !(0.0..=255.0).contains(&nutrition) || nutrition.fract() != 0.0 {
                return Err(format!("{name}: nutrition {nutrition} out of range"));
            }
            if !(0.0..=100_000.0).contains(&burn) || burn.fract() != 0.0 {
                return Err(format!("{name}: burnTicks {burn} out of range"));
            }
            let fact = ItemBehaviourFact {
                nutrition: nutrition as u8,
                saturation: saturation as f32,
                composter_chance: behaviour_number(row, "composterChance")
                    .map(|chance| chance as f32),
                burn_ticks: burn as i32,
            };
            if items.insert(leak_str(name), fact).is_some() {
                return Err("artifact repeats an item name".to_string());
            }
        }
        if blocks.is_empty() || items.is_empty() {
            return Err("artifact section is empty".to_string());
        }
        // The four `v8` document tables are not additive: each one *is* the table a consumer
        // asks for, so an absent or empty section is a broken document, not "no entries". A
        // consumer that treated absence as an empty answer would silently stop a feature
        // (`CANNOT_PLACE_ON`), skip a processor (the blackstone map) or reject every colour
        // (`bossbar`/`team`), which is the fail-open shape this loader exists to prevent.
        let basalt_columns_cannot_place_on =
            behaviour_text_set(&doc, "basalt_columns_cannot_place_on")?;
        let blackstone_replacements = behaviour_text_map(&doc, "blackstone_replacements")?;
        let boss_bar_colors = behaviour_text_list(&doc, "boss_bar_colors")?;
        let chat_formattings = behaviour_text_list(&doc, "chat_formattings")?;
        Ok(BlockBehaviourFacts {
            blocks,
            items,
            basalt_columns_cannot_place_on,
            blackstone_replacements,
            boss_bar_colors,
            chat_formattings,
        })
    }
}

/// A required, non-empty list of registry ids, in the document's own order.
///
/// A missing key, a non-list, an entry that is not a string, an empty string and a repeated
/// entry are all broken documents: the order *is* the ordinal (`BossBarColor.values()`,
/// `ChatFormatting.values()`), so a duplicate would make two names answer one id.
fn behaviour_text_list(doc: &J, key: &str) -> Result<Vec<&'static str>, String> {
    let entries = match crate::json::js(doc, key) {
        None => return Err(format!("no {key} section")),
        Some(J::Arr(entries)) => entries,
        Some(_) => return Err(format!("{key} is not a list")),
    };
    if entries.is_empty() {
        return Err(format!("{key} is an empty list"));
    }
    let mut values: Vec<&'static str> = Vec::with_capacity(entries.len());
    for entry in entries {
        let J::Str(text) = entry else {
            return Err(format!("{key} entry is not a string"));
        };
        if text.is_empty() {
            return Err(format!("{key} entry is empty"));
        }
        let text = leak_str(text.clone());
        if values.contains(&text) {
            return Err(format!("{key} repeats {text}"));
        }
        values.push(text);
    }
    Ok(values)
}

/// A required, non-empty set of registry ids. Membership is the whole fact, so an empty set is a
/// broken document rather than "nothing is excluded".
///
/// Each id is stored under both spellings (`minecraft:lava` and `lava`), so a caller that carries
/// a bare name — the spelling most of `src/` uses — asks the table directly instead of building a
/// `minecraft:` copy per lookup in a per-cell loop.
fn behaviour_text_set(
    doc: &J,
    key: &str,
) -> Result<std::collections::HashSet<&'static str>, String> {
    let ids = behaviour_text_list(doc, key)?;
    let mut set = std::collections::HashSet::with_capacity(ids.len() * 2);
    for id in ids {
        if let Some(bare) = bare_block_id(id) {
            set.insert(leak_str(bare.to_string()));
        }
        set.insert(id);
    }
    Ok(set)
}

/// A required, non-empty `id -> id` map, keys and values both strings. `null` is not "no
/// replacement": the map's membership is the processor's whole behaviour.
///
/// As in [`behaviour_text_set`], every input id is stored under both its `minecraft:` and bare
/// spellings; the value is always the canonical id the processor places.
fn behaviour_text_map(
    doc: &J,
    key: &str,
) -> Result<std::collections::HashMap<&'static str, &'static str>, String> {
    let entries = match crate::json::js(doc, key) {
        None => return Err(format!("no {key} section")),
        Some(J::Obj(entries)) => entries,
        Some(_) => return Err(format!("{key} is not an object")),
    };
    if entries.is_empty() {
        return Err(format!("{key} is an empty object"));
    }
    let mut map = std::collections::HashMap::with_capacity(entries.len() * 2);
    for (input, output) in entries {
        let J::Str(output) = output else {
            return Err(format!("{key} {input} is not a string"));
        };
        if input.is_empty() || output.is_empty() {
            return Err(format!("{key} entry is empty"));
        }
        let output = leak_str(output.clone());
        if let Some(bare) = bare_block_id(input) {
            map.insert(leak_str(bare.to_string()), output);
        }
        if map.insert(leak_str(input.clone()), output).is_some() {
            return Err(format!("{key} repeats {input}"));
        }
    }
    Ok(map)
}

/// A required string field. Unlike [`jstr`], a JSON `null` is not "" here: a missing
/// value in this artifact is a broken row, not an empty string.
pub(crate) fn behaviour_text(row: &J, key: &str) -> Option<String> {
    match crate::json::js(row, key) {
        Some(J::Str(value)) => Some(value.clone()),
        _ => None,
    }
}

/// An optional-or-required number field; `null` and a non-number both answer `None`.
pub(crate) fn behaviour_number(row: &J, key: &str) -> Option<f64> {
    match crate::json::js(row, key) {
        Some(J::Num(value)) => Some(*value),
        _ => None,
    }
}

/// The `suspiciousStewEffects` column: `null` for a block that is not a
/// `SuspiciousEffectHolder`, else the `SuspiciousStewEffects` entries in the jar's own order.
///
/// An empty list, a missing effect id and a duration outside the tick range are broken rows
/// rather than "no effect": the column either names the effects vanilla copies into the stew or
/// says the block has none.
fn behaviour_stew_effects(row: &J, key: &str) -> Result<Option<&'static [StewEffect]>, String> {
    let entries = match crate::json::js(row, key) {
        None | Some(J::Null) => return Ok(None),
        Some(J::Arr(entries)) => entries,
        Some(_) => return Err(format!("{key} is not a list")),
    };
    if entries.is_empty() {
        return Err(format!("{key} is an empty list"));
    }
    let mut effects = Vec::with_capacity(entries.len());
    for entry in entries {
        let effect = behaviour_text(entry, "effect").ok_or("stew effect without an id")?;
        let duration = behaviour_number(entry, "duration")
            .ok_or("stew effect without a duration")?;
        if !(1.0..=100_000.0).contains(&duration) || duration.fract() != 0.0 {
            return Err(format!("stew effect duration {duration} out of range"));
        }
        effects.push(StewEffect { effect: leak_str(effect), duration: duration as i32 });
    }
    for (index, entry) in effects.iter().enumerate() {
        if effects[..index].iter().any(|earlier| earlier.effect == entry.effect) {
            return Err(format!("{key} repeats an effect"));
        }
    }
    Ok(Some(Box::leak(effects.into_boxed_slice())))
}

/// The `walkPathLand` column: the folded `isPathfindable(LAND)` rule for the block.
///
/// The three rules the extractor can write are the three shapes vanilla answers in —
/// a constant, a boolean property, or an integer threshold — so an unknown rule is a broken row,
/// not a value to guess at.
fn behaviour_walk_path_land(row: &J, key: &str) -> Result<Option<WalkPathLand>, String> {
    let rule = match crate::json::js(row, key) {
        None | Some(J::Null) => return Ok(None),
        Some(value) => behaviour_text(value, "rule").ok_or(format!("{key} without a rule"))?,
    };
    let value = crate::json::js(row, key).ok_or(format!("{key} disappeared"))?;
    let property = || {
        behaviour_text(value, "property")
            .ok_or(format!("{key} {rule} rule without a property"))
    };
    match rule.as_str() {
        "constant" => {
            let flag = match crate::json::js(value, "value") {
                Some(J::Num(number)) => *number != 0.0,
                Some(J::Str(text)) => text == "true",
                _ => return Err(format!("{key} constant without a boolean value")),
            };
            Ok(Some(WalkPathLand::Constant(flag)))
        }
        "property" => Ok(Some(WalkPathLand::Property(leak_str(property()?)))),
        "below" => {
            let below = behaviour_number(value, "below")
                .ok_or(format!("{key} below rule without a bound"))?;
            if !(0.0..=255.0).contains(&below) || below.fract() != 0.0 {
                return Err(format!("{key} bound {below} out of range"));
            }
            Ok(Some(WalkPathLand::Below { property: leak_str(property()?), below: below as u8 }))
        }
        other => Err(format!("{key} rule {other} is not one of constant/property/below")),
    }
}

/// The `placementFacing` column: how the block's own `getStateForPlacement` derives `FACING`.
///
/// `null` is "this block has no `facing` property"; a token outside the vocabulary is a broken
/// row, because a consumer must never mistake an unknown answer for one it acts on.
fn behaviour_placement_facing(row: &J, key: &str) -> Result<Option<PlacementFacing>, String> {
    let Some(token) = behaviour_text(row, key) else {
        return Ok(None);
    };
    PlacementFacing::from_token(&token)
        .map(Some)
        .ok_or(format!("{key} {token} is not in the vocabulary"))
}

/// An optional predicate column whose absence must keep the caller's shape formula authoritative.
///
/// `None` is "the row predates the column", which is why the two predicates a caller compares
/// against a formula are read here instead of through `jbool`: a `false` that means "the artifact
/// never said" would claim every block fails the predicate. A present value that is not a JSON
/// boolean is a broken row, not an answer.
fn behaviour_flag(row: &J, key: &str, name: &str) -> Result<Option<bool>, String> {
    match crate::json::js(row, key) {
        None | Some(J::Null) => Ok(None),
        Some(J::Num(value)) if *value == 0.0 || *value == 1.0 => Ok(Some(*value != 0.0)),
        Some(_) => Err(format!("{name}: {key} is not a boolean")),
    }
}

/// The `fireOdds` column: `[ignite, burn]`, `null` when the block neither ignites nor burns.
///
/// An unpaired, fractional or out-of-range chance is a broken row rather than a block that does
/// not burn: the column either names the pair `FireBlock.setFlammable` installed or says the
/// block has none. The `(0, 0)` pair is the extractor's `null`, so it cannot appear as a value.
fn behaviour_fire_odds(row: &J, key: &str) -> Result<Option<(u16, u16)>, String> {
    let Some(value) = crate::json::js(row, key) else {
        return Ok(None);
    };
    let pair = match value {
        J::Null => return Ok(None),
        J::Arr(pair) => pair,
        _ => return Err(format!("{key} is not a list")),
    };
    if pair.len() != 2 {
        return Err(format!("{key} is not an (ignite, burn) pair"));
    }
    let chance = |index: usize| match &pair[index] {
        J::Num(value) if (0.0..=1000.0).contains(value) && value.fract() == 0.0 => {
            Ok(*value as u16)
        }
        _ => Err(format!("{key} entry {index} is not a chance out of 1000")),
    };
    let odds = (chance(0)?, chance(1)?);
    if odds == (0, 0) {
        return Err(format!("{key} 0,0 is written as null"));
    }
    Ok(Some(odds))
}

/// The bare-name key for a registry id: `minecraft:oak_planks` -> `oak_planks`, a
/// modded id -> `None` (the artifact only carries vanilla facts).
pub(crate) fn behaviour_fact_key(name: &str) -> Option<&str> {
    match name.split_once(':') {
        Some(("minecraft", path)) => Some(path),
        Some(_) => None,
        None => Some(name),
    }
}

/// The key a document-level block table is asked with: a bare id or a `minecraft:`-prefixed one,
/// both of which the loader stores; a modded id has no vanilla answer, so it asks nothing.
///
/// `None` rather than a re-namespaced `minecraft:` copy, because a modded block that happens to
/// share a path with a vanilla block must not inherit the vanilla block's answer.
fn document_table_key(name: &str) -> Option<&str> {
    match name.split_once(':') {
        Some(("minecraft", _)) => Some(name),
        Some(_) => None,
        None if name.is_empty() => None,
        None => Some(name),
    }
}

/// The bare spelling of a `minecraft:` registry id, or `None` for any other id.
fn bare_block_id(id: &str) -> Option<&str> {
    match id.split_once(':') {
        Some(("minecraft", path)) => Some(path),
        Some(_) => None,
        None => Some(id),
    }
}

/// Intern a row's text so the facts can carry the `&'static str` their consumers borrow. Shared
/// with the datapack loader's sound-facts rows, which are read the same way.
pub(crate) fn leak_str(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

/// The pack file a `*_facts` artifact lives at, derived from the block pack's own
/// name so the version tag is the pack's and not a literal here.
pub(crate) fn versioned_facts_path(stem: &str) -> Option<std::path::PathBuf> {
    let blocks = VersionAssetPaths::resolve().blocks;
    let dir = blocks.parent()?;
    let stem_name = blocks.file_stem()?.to_str()?;
    let tag = stem_name.strip_prefix("blocks")?;
    Some(dir.join(format!("{stem}{tag}.json")))
}

fn behaviour_facts_path() -> Option<std::path::PathBuf> {
    versioned_facts_path(BEHAVIOUR_FACTS_STEM)
}

fn install_block_behaviour_facts() -> &'static Option<BlockBehaviourFacts> {
    BLOCK_BEHAVIOUR_FACTS.get_or_init(|| {
        let Some(path) = behaviour_facts_path() else {
            eprintln!("megu-server: block behaviour facts: no block pack directory");
            return None;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                // The generated artifact is a local input, so an absent file is a
                // checkout/regeneration problem: say which file and which tool.
                eprintln!(
                    "megu-server: block behaviour facts: {}: {error} (run \
                     `python3 {BEHAVIOUR_FACTS_GENERATOR} --write`); vanilla block and item \
                     behaviour falls back to the registry defaults",
                    path.display()
                );
                return None;
            }
        };
        match BlockBehaviourFacts::parse(&bytes) {
            Ok(facts) => Some(facts),
            Err(error) => {
                eprintln!(
                    "megu-server: block behaviour facts: {}: {error}; vanilla block and item \
                     behaviour falls back to the registry defaults",
                    path.display()
                );
                None
            }
        }
    })
}

/// The pinned behaviour facts, or `None` when the artifact is absent or fails its
/// header (already logged). Callers answer with the registry default in that case.
pub(crate) fn block_behaviour_facts() -> Option<&'static BlockBehaviourFacts> {
    install_block_behaviour_facts().as_ref()
}

#[cfg(test)]
mod block_behaviour_facts_tests {
    use super::*;

    /// A minimal provenance-valid document with three blocks and two items, used to prove
    /// the loader's header and key handling without the generated artifact. Only `stone` carries
    /// `friction`, only `oak_door` carries `redstoneComponent`, only `stone` carries
    /// `suspiciousStewEffects` (an empty list would be a broken row), only `oak_door` carries a
    /// non-constant `walkPathLand` rule and only `oak_door` carries `placementFacing`. That pins
    /// each column's shape and the answer for a row written before the column existed; which
    /// block carries which answer here is not a claim about vanilla.
    ///
    /// The `v7` predicate columns follow the same split: `stone` carries all five predicates and
    /// no fire odds, `oak_door` carries the predicates and a fire pair, and `chest` carries none
    /// of them, so one document pins the present answer and the absent one. The `v8` class
    /// columns and the four document tables split the same way: `oak_door` carries all five class
    /// flags, `chest` carries none, and every table names a block this fixture already loads.
    fn fixture() -> String {
        r#"{"format":1,"extractor_version":8,
            "generated_by":"tools/block_behaviour_facts.py","minecraft":"1.21.1",
            "jar_sha1":"59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "blocks":[
              {"name":"stone","pushReaction":"normal","instrument":"basedrum",
               "blockEntityType":null,"containerSlots":0,"friction":0.98,
               "suspiciousStewEffects":[{"effect":"regeneration","duration":160}],
               "walkPathLand":{"rule":"constant","value":false},
               "canBeReplaced":false,"isFallingBlock":false,"isRedstoneConductor":true,
               "isSolidRender":true,"isSuffocating":true,"fireOdds":null,
               "blocksMotion":true,"shapeCheckBlock":false,"overridesUpdateShape":false,
               "randomizableContainer":false,"legacyIronGolemFloorBlocked":false},
              {"name":"chest","pushReaction":"normal","instrument":"bass",
               "blockEntityType":"minecraft:chest","containerSlots":27},
              {"name":"oak_door","pushReaction":"normal","instrument":"bass",
               "blockEntityType":null,"containerSlots":0,
               "openSound":"block.wooden_door.open","closeSound":"block.wooden_door.close",
               "redstoneComponent":true,
               "walkPathLand":{"rule":"property","property":"open"},
               "placementFacing":"horizontal",
               "canBeReplaced":false,"isFallingBlock":true,"isRedstoneConductor":false,
               "isSolidRender":false,"isSuffocating":false,"fireOdds":[5,20],
               "blocksMotion":true,"shapeCheckBlock":true,"overridesUpdateShape":true,
               "randomizableContainer":true,"legacyIronGolemFloorBlocked":true}],
            "items":[
              {"name":"apple","nutrition":4,"saturation":2.4,"composterChance":0.65,
               "burnTicks":0},
              {"name":"coal","nutrition":0,"saturation":0.0,"composterChance":null,
               "burnTicks":1600}],
            "basalt_columns_cannot_place_on":["minecraft:chest"],
            "blackstone_replacements":{"minecraft:stone":"minecraft:oak_door"},
            "boss_bar_colors":["pink","blue"],
            "chat_formattings":["black","white","reset"]}"#
            .to_string()
    }

    #[test]
    fn facts_loader_reads_both_sections_and_rejects_a_foreign_document() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        let chest = facts.block("chest").expect("chest row");
        assert_eq!(chest.container_slots, 27);
        assert_eq!(chest.block_entity_type, Some("minecraft:chest"));
        assert_eq!(chest.instrument, "bass");
        assert_eq!(facts.block("minecraft:chest").map(|f| f.container_slots), Some(27));
        assert!(facts.block("create:chest").is_none(), "modded ids have no vanilla fact");
        let door = facts.block("oak_door").expect("oak_door row");
        assert_eq!(door.open_sound, Some("block.wooden_door.open"));
        assert_eq!(door.close_sound, Some("block.wooden_door.close"));
        assert!(facts.block("chest").and_then(|f| f.open_sound).is_none());
        let coal = facts.item("coal").expect("coal row");
        assert_eq!(coal.burn_ticks, 1600);
        assert_eq!(facts.item("apple").map(|f| f.nutrition), Some(4));
        let apple_saturation = facts.item("apple").map(|f| f.saturation).unwrap_or_default();
        assert!((apple_saturation - 2.4).abs() < 1e-6);

        let edited = fixture().replace(
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "0000000000000000000000000000000000000000",
        );
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "a document from another jar is not read as data");
        let edited = fixture().replace("tools/block_behaviour_facts.py", "hand-written");
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "a hand-written table is not read as data");
    }

    #[test]
    fn facts_loader_reads_friction_and_defaults_only_where_the_column_is_absent() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // The row's own value, not the builder default.
        assert_eq!(facts.explicit_friction_of("stone"), Some(0.98));
        assert_eq!(facts.friction_of("stone"), 0.98);
        assert_eq!(facts.friction_of("minecraft:stone"), 0.98);
        // A row written before the column answers no value, and the accessor supplies
        // `BlockBehaviour.Properties`' default instead of inventing a slippery block.
        assert_eq!(facts.explicit_friction_of("chest"), None);
        assert_eq!(facts.friction_of("chest"), 0.6);
        assert_eq!(facts.explicit_friction_of("create:stone"), None);
        assert_eq!(facts.friction_of("create:stone"), 0.6);

        // A present value outside the vanilla range is a broken row, not a clamp.
        let edited = fixture().replace("\"friction\":0.98", "\"friction\":1.5");
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "friction above 1 is not a BlockBehaviour property");
    }

    #[test]
    fn facts_loader_reads_the_redstone_component_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        assert!(facts.is_redstone_component("oak_door"));
        assert!(facts.is_redstone_component("minecraft:oak_door"));
        // A row written before the column existed, and a container a comparator can read,
        // both answer "not a device" — the answer the redstone gate must not wake a pass on.
        assert!(!facts.is_redstone_component("stone"));
        assert!(!facts.is_redstone_component("chest"));
        // A modded id has no vanilla fact at all.
        assert!(!facts.is_redstone_component("create:oak_door"));
    }

    #[test]
    fn facts_loader_reads_the_suspicious_stew_effect_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        let effects = facts.suspicious_stew_effects("stone").expect("stone carries effects");
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].effect, "regeneration");
        assert_eq!(effects[0].duration, 160);
        assert_eq!(facts.suspicious_stew_effects("minecraft:stone").map(|effects| effects.len()),
                   Some(1));
        // A block that is not a `SuspiciousEffectHolder` and a row written before the column
        // both answer "no effect", which is exactly the recipe's own input test.
        assert!(facts.suspicious_stew_effects("chest").is_none());
        assert!(facts.suspicious_stew_effects("create:stone").is_none());

        // A broken row is not "no effect": an empty list, a missing id and a duration outside
        // the tick range all fail the whole document.
        for (from, to) in [
            ("[{\"effect\":\"regeneration\",\"duration\":160}]", "[]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]", "[{\"duration\":160}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]", "[{\"effect\":\"regeneration\"}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]",
             "[{\"effect\":\"regeneration\",\"duration\":0}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]",
             "[{\"effect\":\"regeneration\",\"duration\":-5}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]",
             "[{\"effect\":\"regeneration\",\"duration\":160},{\"effect\":\"regeneration\",\"duration\":80}]"),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{to} is not a SuspiciousStewEffects list");
        }
    }

    #[test]
    fn facts_loader_reads_the_walk_path_land_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        assert_eq!(facts.walk_path_land("stone"), Some(WalkPathLand::Constant(false)));
        assert_eq!(facts.walk_path_land("minecraft:stone"), Some(WalkPathLand::Constant(false)));
        assert_eq!(facts.walk_path_land("oak_door"), Some(WalkPathLand::Property("open")));
        // A row written before the column and a modded id answer no rule at all.
        assert_eq!(facts.walk_path_land("chest"), None);
        assert_eq!(facts.walk_path_land("create:stone"), None);

        // The threshold rule and the vocabulary are read from the artifact's own words.
        let threshold = fixture().replacen("{\"rule\":\"property\",\"property\":\"open\"}",
                                           "{\"rule\":\"below\",\"property\":\"layers\",\"below\":5}", 1);
        let facts = BlockBehaviourFacts::parse(threshold.as_bytes()).expect("threshold parses");
        assert_eq!(facts.walk_path_land("oak_door"),
                   Some(WalkPathLand::Below { property: "layers", below: 5 }));

        for (from, to) in [
            ("{\"rule\":\"constant\",\"value\":false}", "{\"rule\":\"guessed\",\"value\":false}"),
            ("{\"rule\":\"constant\",\"value\":false}", "{\"rule\":\"constant\"}"),
            ("{\"rule\":\"property\",\"property\":\"open\"}", "{\"rule\":\"property\"}"),
            ("{\"rule\":\"property\",\"property\":\"open\"}", "{\"rule\":\"below\",\"property\":\"open\"}"),
            ("{\"rule\":\"property\",\"property\":\"open\"}",
             "{\"rule\":\"below\",\"property\":\"layers\",\"below\":-1}"),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{to} is not a walkPathLand rule");
        }
    }

    #[test]
    fn facts_loader_reads_the_placement_facing_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        assert_eq!(facts.placement_facing("oak_door"), Some(PlacementFacing::Horizontal));
        assert_eq!(facts.placement_facing("minecraft:oak_door"),
                   Some(PlacementFacing::Horizontal));
        // A block without a `facing` property and a row written before the column answer no
        // facing at all, so a consumer never acts on a default.
        assert_eq!(facts.placement_facing("stone"), None);
        assert_eq!(facts.placement_facing("create:oak_door"), None);

        // Every token the extractor can write resolves; one it cannot is a broken row.
        for (token, expected) in [
            ("opposite_horizontal", PlacementFacing::OppositeHorizontal),
            ("right_horizontal", PlacementFacing::RightHorizontal),
            ("left_horizontal", PlacementFacing::LeftHorizontal),
            ("clicked_face", PlacementFacing::ClickedFace),
            ("vertical_up", PlacementFacing::VerticalUp),
            ("vertical_down", PlacementFacing::VerticalDown),
            ("fixed_north", PlacementFacing::Fixed("north")),
            ("probe_dependent", PlacementFacing::ProbeDependent),
            ("none", PlacementFacing::NoState),
        ] {
            let edited = fixture().replacen("\"placementFacing\":\"horizontal\"",
                                            &format!("\"placementFacing\":\"{token}\""), 1);
            let facts = BlockBehaviourFacts::parse(edited.as_bytes()).expect("token parses");
            assert_eq!(facts.placement_facing("oak_door"), Some(expected), "{token}");
        }
        let edited = fixture().replacen("\"placementFacing\":\"horizontal\"",
                                        "\"placementFacing\":\"sideways\"", 1);
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "a token outside the vocabulary is not a fact");
    }

    #[test]
    fn facts_loader_reads_the_v7_predicate_columns() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // A present answer reads back, and the id's own spelling does not matter.
        assert!(!facts.can_be_replaced("stone"));
        assert!(!facts.can_be_replaced("minecraft:stone"));
        assert_eq!(facts.redstone_conductor_of("stone"), Some(true));
        assert_eq!(facts.redstone_conductor_of("minecraft:stone"), Some(true));
        assert_eq!(facts.solid_render_of("stone"), Some(true));
        assert!(facts.is_suffocating("stone"));
        assert!(!facts.is_falling_block("stone"));
        assert_eq!(facts.fire_odds("stone"), None);
        assert_eq!(facts.redstone_conductor_of("oak_door"), Some(false));
        assert_eq!(facts.solid_render_of("oak_door"), Some(false));
        assert!(!facts.is_suffocating("oak_door"));
        assert!(facts.is_falling_block("oak_door"));
        assert_eq!(facts.fire_odds("oak_door"), Some((5, 20)));
        assert_eq!(facts.fire_odds("minecraft:oak_door"), Some((5, 20)));

        // A row written before the columns answers "no fact" for the two predicates a caller
        // compares against a shape formula, and the answer a gate may act on for the rest. A
        // `false` here would claim every block fails the predicate, so absence is `None`.
        assert_eq!(facts.redstone_conductor_of("chest"), None);
        assert_eq!(facts.solid_render_of("chest"), None);
        assert!(!facts.is_suffocating("chest"));
        assert!(!facts.can_be_replaced("chest"));
        assert!(!facts.is_falling_block("chest"));
        assert_eq!(facts.fire_odds("chest"), None);

        // A modded id has no vanilla fact at all.
        for id in ["create:stone", "create:oak_door"] {
            assert_eq!(facts.redstone_conductor_of(id), None);
            assert_eq!(facts.solid_render_of(id), None);
            assert!(!facts.is_suffocating(id));
            assert!(!facts.can_be_replaced(id));
            assert!(!facts.is_falling_block(id));
            assert_eq!(facts.fire_odds(id), None);
        }
    }

    #[test]
    fn facts_loader_rejects_a_broken_v7_predicate_row() {
        // A predicate column that is neither a boolean nor `null` is a broken row: an answer
        // the loader cannot read is never an answer it defaults.
        for (from, to) in [
            ("\"isRedstoneConductor\":true", "\"isRedstoneConductor\":2"),
            ("\"isRedstoneConductor\":true", "\"isRedstoneConductor\":\"yes\""),
            ("\"isSolidRender\":true", "\"isSolidRender\":\"no\""),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{to} is not a boolean predicate");
        }
        // The fire pair is two chances out of 1000, or `null`; every other shape is broken.
        for odds in ["[5]", "[5,20,30]", "5", "[5,-1]", "[5,1001]", "[5,20.5]", "[0,0]", "[\"a\",20]"] {
            let edited = fixture().replacen("\"fireOdds\":[5,20]", &format!("\"fireOdds\":{odds}"), 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{odds} is not a FireBlock (ignite, burn) pair");
        }
        // `null` stays the "never ignites and never burns" answer, not a broken row.
        let edited = fixture().replacen("\"fireOdds\":[5,20]", "\"fireOdds\":null", 1);
        let facts = BlockBehaviourFacts::parse(edited.as_bytes()).expect("null parses");
        assert_eq!(facts.fire_odds("oak_door"), None);
    }

    /// The `v8` class columns: five per-block booleans, each read through the accessor a
    /// consumer calls, with the present/absent/modded split the earlier columns use.
    #[test]
    fn facts_loader_reads_the_v8_class_columns() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // A present answer, under both spellings.
        assert_eq!(facts.blocks_motion_of("oak_door"), Some(true));
        assert_eq!(facts.blocks_motion_of("minecraft:oak_door"), Some(true));
        assert!(facts.shape_check_block("oak_door"));
        assert!(facts.shape_check_block("minecraft:oak_door"));
        assert_eq!(facts.overrides_update_shape_of("oak_door"), Some(true));
        assert!(facts.is_randomizable_container("oak_door"));
        assert_eq!(facts.legacy_iron_golem_floor_blocked("oak_door"), Some(true));
        // A row written before the columns answers "the class fact is not true of this block",
        // and `None` for the two accessors whose absence a caller must tell from `false`.
        assert_eq!(facts.blocks_motion_of("chest"), Some(false));
        assert!(!facts.shape_check_block("chest"));
        assert_eq!(facts.overrides_update_shape_of("chest"), Some(false));
        assert!(!facts.is_randomizable_container("chest"));
        assert_eq!(facts.legacy_iron_golem_floor_blocked("chest"), Some(false));
        // A modded id has no vanilla fact at all: the two `Option` accessors answer `None` and
        // the three plain predicates answer the "not true of this block" direction.
        for id in ["create:oak_door", "create:chest"] {
            assert_eq!(facts.blocks_motion_of(id), None);
            assert!(!facts.shape_check_block(id));
            assert_eq!(facts.overrides_update_shape_of(id), None);
            assert!(!facts.is_randomizable_container(id));
            assert_eq!(facts.legacy_iron_golem_floor_blocked(id), None);
        }
    }

    /// The four `v8` document tables: both spellings of a block id resolve, and the map answers
    /// the canonical replacement id the processor places.
    #[test]
    fn facts_loader_reads_the_v8_document_tables() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // `CANNOT_PLACE_ON` membership, asked bare and prefixed.
        assert!(facts.basalt_columns_cannot_place_on("chest"));
        assert!(facts.basalt_columns_cannot_place_on("minecraft:chest"));
        assert!(!facts.basalt_columns_cannot_place_on("stone"));
        assert!(!facts.basalt_columns_cannot_place_on("create:chest"));
        // The blackstone map: input in either spelling, output always canonical.
        assert_eq!(facts.blackstone_replacement("stone"), Some("minecraft:oak_door"));
        assert_eq!(facts.blackstone_replacement("minecraft:stone"), Some("minecraft:oak_door"));
        assert_eq!(facts.blackstone_replacement("chest"), None);
        assert_eq!(facts.blackstone_replacement("create:stone"), None);
        // `BossBarColor.values()` order is the wire id.
        assert_eq!(facts.boss_bar_color_id("pink"), Some(0));
        assert_eq!(facts.boss_bar_color_id("blue"), Some(1));
        assert_eq!(facts.boss_bar_color_id("cyan"), None);
        // `ChatFormatting.values()` order, in both directions.
        assert_eq!(facts.chat_formatting_id("black"), Some(0));
        assert_eq!(facts.chat_formatting_id("reset"), Some(2));
        assert_eq!(facts.chat_formatting_id("purple"), None);
        assert_eq!(facts.chat_formatting_name(0), Some("black"));
        assert_eq!(facts.chat_formatting_name(2), Some("reset"));
        assert_eq!(facts.chat_formatting_name(3), None);
    }

    /// The four document tables are not additive: a document without one is rejected instead of
    /// answering an empty table, which is what would silently disable a feature, a processor or
    /// every colour.
    #[test]
    fn facts_loader_rejects_a_missing_or_broken_v8_document_table() {
        let table = |key: &str, body: &str| format!("\"{key}\":{body}");
        for (key, body) in [
            ("basalt_columns_cannot_place_on", "[\"minecraft:chest\"]"),
            ("blackstone_replacements", "{\"minecraft:stone\":\"minecraft:oak_door\"}"),
            ("boss_bar_colors", "[\"pink\",\"blue\"]"),
            ("chat_formattings", "[\"black\",\"white\",\"reset\"]"),
        ] {
            let present = table(key, body);
            assert!(fixture().contains(present.as_str()), "fixture carries {present}");
            // Rename the key rather than cutting it out, so the rest of the document stays valid
            // JSON and only the missing section can be what the loader rejects.
            let renamed = fixture()
                .replace(format!("\"{key}\":").as_str(), format!("\"{key}_absent\":").as_str());
            assert!(!renamed.contains(present.as_str()), "{key} was removed");
            assert!(
                BlockBehaviourFacts::parse(renamed.as_bytes()).is_err(),
                "a document without {key} is not data"
            );
        }
        // An empty table, a repeated name (the order *is* the ordinal) and a malformed row are
        // broken documents, not "no entries".
        for (from, to) in [
            (
                "\"basalt_columns_cannot_place_on\":[\"minecraft:chest\"]",
                "\"basalt_columns_cannot_place_on\":[]",
            ),
            (
                "\"basalt_columns_cannot_place_on\":[\"minecraft:chest\"]",
                "\"basalt_columns_cannot_place_on\":\"minecraft:chest\"",
            ),
            (
                "\"blackstone_replacements\":{\"minecraft:stone\":\"minecraft:oak_door\"}",
                "\"blackstone_replacements\":{}",
            ),
            (
                "\"blackstone_replacements\":{\"minecraft:stone\":\"minecraft:oak_door\"}",
                "\"blackstone_replacements\":{\"minecraft:stone\":null}",
            ),
            ("\"boss_bar_colors\":[\"pink\",\"blue\"]", "\"boss_bar_colors\":[\"pink\",\"pink\"]"),
            ("\"boss_bar_colors\":[\"pink\",\"blue\"]", "\"boss_bar_colors\":[0]"),
            ("\"boss_bar_colors\":[\"pink\",\"blue\"]", "\"boss_bar_colors\":[]"),
            ("\"chat_formattings\":[\"black\",\"white\",\"reset\"]", "\"chat_formattings\":[]"),
            (
                "\"chat_formattings\":[\"black\",\"white\",\"reset\"]",
                "\"chat_formattings\":[\"black\",\"\"]",
            ),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(), "{to} is not data");
        }
    }

    /// The pinned artifact's `v8` answers, read through the accessors the consumers call.
    #[test]
    fn pinned_v8_artifact_carries_the_jar_answers() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `blocksMotion`: the families whose collision shape is not empty while the class
        // answers `false` are exactly what the hand-written synthesizer table got wrong — and
        // `bamboo` is the reverse, a block that table excluded and the class answers `true` for.
        for block in ["ladder", "lily_pad", "snow", "sea_pickle", "scaffolding", "azalea",
                      "flowering_azalea", "white_carpet"] {
            assert_eq!(facts.blocks_motion_of(block), Some(false), "{block} does not block motion");
        }
        for block in ["stone", "oak_planks", "oak_leaves", "oak_sign", "oak_slab", "bamboo"] {
            assert_eq!(facts.blocks_motion_of(block), Some(true), "{block} blocks motion");
        }
        // `SHAPE_CHECK_BLOCKS` is a code identity set, not a tag: the newer woods a fence tag
        // carries are deliberately absent.
        for block in ["nether_brick_fence", "oak_fence", "spruce_fence", "birch_fence",
                      "jungle_fence", "acacia_fence", "dark_oak_fence", "torch", "wall_torch",
                      "ladder", "iron_bars"] {
            assert!(facts.shape_check_block(block), "{block} is in SHAPE_CHECK_BLOCKS");
        }
        for block in ["stone", "crimson_fence", "warped_fence", "glass_pane", "soul_torch",
                      "redstone_torch", "oak_planks"] {
            assert!(!facts.shape_check_block(block), "{block} is not in SHAPE_CHECK_BLOCKS");
        }
        // `updateShape` is the identity for inert terrain and is specialized for anything that
        // watches a neighbour or a substrate.
        for block in ["stone", "dirt", "oak_planks", "iron_ore", "oak_log", "glass", "bedrock"] {
            assert_eq!(facts.overrides_update_shape_of(block), Some(false), "{block}");
        }
        for block in ["oak_leaves", "oak_slab", "oak_fence", "sand", "farmland", "dirt_path",
                      "magma_block", "oak_sapling"] {
            assert_eq!(facts.overrides_update_shape_of(block), Some(true), "{block}");
        }
        // `RandomizableContainer`: the block entities that spend a `LootTableSeed` draw. A
        // furnace and a brewing stand are containers that do not; a decorated pot is not a
        // container and does.
        for block in ["chest", "trapped_chest", "barrel", "shulker_box", "white_shulker_box",
                      "hopper", "dispenser", "dropper", "crafter", "decorated_pot"] {
            assert!(facts.is_randomizable_container(block), "{block} is randomizable");
        }
        for block in ["furnace", "blast_furnace", "brewing_stand", "ender_chest", "stone"] {
            assert!(!facts.is_randomizable_container(block), "{block} is not randomizable");
        }
        // `SpawnUtil`'s legacy floor blacklist: the class facts no block tag spans.
        for block in ["cobweb", "cactus", "glass_pane", "white_stained_glass_pane", "conduit",
                      "ice", "tnt", "glowstone", "beacon", "sea_lantern", "frosted_ice",
                      "tinted_glass", "glass", "red_stained_glass", "oak_leaves"] {
            assert_eq!(facts.legacy_iron_golem_floor_blocked(block), Some(true), "{block}");
        }
        for block in ["stone", "dirt_path", "hopper", "powder_snow", "moss_block"] {
            assert_eq!(facts.legacy_iron_golem_floor_blocked(block), Some(false), "{block}");
        }
        // `BasaltColumnsFeature.CANNOT_PLACE_ON`, asked bare and prefixed.
        for block in ["lava", "bedrock", "magma_block", "soul_sand", "nether_bricks",
                      "nether_brick_fence", "nether_brick_stairs", "nether_wart", "chest",
                      "spawner"] {
            assert!(facts.basalt_columns_cannot_place_on(block), "{block}");
            assert!(
                facts.basalt_columns_cannot_place_on(&format!("minecraft:{block}")),
                "minecraft:{block}"
            );
        }
        for block in ["stone", "netherrack", "basalt", "blackstone"] {
            assert!(!facts.basalt_columns_cannot_place_on(block), "{block}");
        }
        // `BlackstoneReplaceProcessor`'s map.
        for (input, output) in [
            ("cobblestone", "minecraft:blackstone"),
            ("mossy_cobblestone", "minecraft:blackstone"),
            ("stone", "minecraft:polished_blackstone"),
            ("stone_bricks", "minecraft:polished_blackstone_bricks"),
            ("mossy_stone_bricks", "minecraft:polished_blackstone_bricks"),
            ("cobblestone_stairs", "minecraft:blackstone_stairs"),
            ("cobblestone_slab", "minecraft:blackstone_slab"),
            ("cobblestone_wall", "minecraft:blackstone_wall"),
            ("chiseled_stone_bricks", "minecraft:chiseled_polished_blackstone"),
            ("cracked_stone_bricks", "minecraft:cracked_polished_blackstone_bricks"),
            ("iron_bars", "minecraft:chain"),
        ] {
            assert_eq!(facts.blackstone_replacement(input), Some(output), "{input}");
            assert_eq!(
                facts.blackstone_replacement(&format!("minecraft:{input}")),
                Some(output),
                "minecraft:{input}"
            );
        }
        for block in ["gold_block", "iron_bars_not_a_block"] {
            assert_eq!(facts.blackstone_replacement(block), None, "{block}");
        }
        // `BossBarColor.values()`: the ordinal is the `boss_event` colour id.
        for (color, id) in [("pink", 0u8), ("blue", 1), ("red", 2), ("green", 3), ("yellow", 4),
                            ("purple", 5), ("white", 6)] {
            assert_eq!(facts.boss_bar_color_id(color), Some(id), "{color}");
        }
        for color in ["cyan", "black", "reset", ""] {
            assert_eq!(facts.boss_bar_color_id(color), None, "{color}");
        }
        // `ChatFormatting.values()`: ids 0..=15 are the colours, 16..=20 are the format codes
        // and 21 is `reset`.
        for (name, id) in [("black", 0i32), ("dark_blue", 1), ("dark_purple", 5), ("gold", 6),
                           ("gray", 7), ("red", 12), ("white", 15), ("obfuscated", 16),
                           ("bold", 17), ("italic", 20), ("reset", 21)] {
            assert_eq!(facts.chat_formatting_id(name), Some(id), "{name}");
            assert_eq!(facts.chat_formatting_name(id as usize), Some(name), "{id}");
        }
        for name in ["purple", "light_blue", "dark_grey", "reset_", ""] {
            assert_eq!(facts.chat_formatting_id(name), None, "{name}");
        }
        assert_eq!(facts.chat_formatting_name(22), None);
    }

    #[test]
    fn pinned_v7_artifact_carries_the_jar_answers() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `canBeReplaced`: the exact set a placement may overwrite, and the blocks it may not.
        for block in ["air", "cave_air", "void_air", "water", "lava", "short_grass", "fern",
                      "tall_grass", "seagrass", "fire", "snow", "vine", "glow_lichen", "light",
                      "structure_void", "crimson_roots"] {
            assert!(facts.can_be_replaced(block), "{block} is replaceable in vanilla");
        }
        for block in ["stone", "oak_planks", "glass", "oak_slab", "bedrock", "cactus"] {
            assert!(!facts.can_be_replaced(block), "{block} is not replaceable in vanilla");
        }
        // The FallingBlock class: the three anvils, the concrete powders and the dragon egg
        // fall; suspicious sand and gravel are `BrushableBlock`s and never do.
        for block in ["sand", "red_sand", "gravel", "anvil", "chipped_anvil", "damaged_anvil",
                      "dragon_egg", "white_concrete_powder", "black_concrete_powder"] {
            assert!(facts.is_falling_block(block), "{block} is a FallingBlock");
        }
        for block in ["suspicious_sand", "suspicious_gravel", "stone", "sandstone", "dirt"] {
            assert!(!facts.is_falling_block(block), "{block} does not fall");
        }
        // `isRedstoneConductor` overrides the builder default to never for these and stays the
        // default (a full cube) for stone; mud and soul sand are the two `always` overrides.
        for block in ["glass", "tinted_glass", "glass_pane", "ice", "frosted_ice", "beacon",
                      "glowstone", "sea_lantern", "redstone_block", "tnt", "observer", "piston",
                      "sticky_piston", "oak_leaves", "white_stained_glass", "copper_grate"] {
            assert_eq!(facts.redstone_conductor_of(block), Some(false), "{block}");
        }
        for block in ["stone", "dirt", "oak_planks", "mud", "soul_sand"] {
            assert_eq!(facts.redstone_conductor_of(block), Some(true), "{block}");
        }
        // `isSolidRender`: the solid full-cube renderer, which these thin shapes are not.
        for block in ["glass", "chain", "lantern", "ladder", "hopper", "cauldron", "anvil",
                      "conduit", "lily_pad", "bamboo", "sea_pickle", "scaffolding"] {
            assert_eq!(facts.solid_render_of(block), Some(false), "{block}");
        }
        for block in ["stone", "dirt", "soul_sand", "glowstone", "tnt"] {
            assert_eq!(facts.solid_render_of(block), Some(true), "{block}");
        }
        // `isSuffocating`: a full cube suffocates, glass and thin shapes do not.
        for block in ["stone", "dirt", "ice", "beacon", "soul_sand"] {
            assert!(facts.is_suffocating(block), "{block}");
        }
        for block in ["glass", "oak_leaves", "cobweb", "torch", "ladder", "oak_slab"] {
            assert!(!facts.is_suffocating(block), "{block}");
        }
        // `FireBlock`'s pair, as `FireBlock.setFlammable` installed it.
        assert_eq!(facts.fire_odds("tnt"), Some((15, 100)));
        assert_eq!(facts.fire_odds("oak_planks"), Some((5, 20)));
        assert_eq!(facts.fire_odds("white_wool"), Some((30, 60)));
        assert_eq!(facts.fire_odds("short_grass"), Some((60, 100)));
        assert_eq!(facts.fire_odds("coal_block"), Some((5, 5)));
        assert_eq!(facts.fire_odds("stone"), None);
    }

    #[test]
    fn pinned_artifact_carries_the_jar_answers() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `Container.getContainerSize()` on the block entity each type creates.
        for (block, slots) in [("chest", 27u16), ("barrel", 27), ("hopper", 5),
                               ("furnace", 3), ("dispenser", 9), ("shulker_box", 27),
                               ("chiseled_bookshelf", 6), ("brewing_stand", 5)] {
            let fact = facts.block(block).unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(fact.container_slots, slots, "{block}");
        }
        // A block entity that is not a `Container` answers 0 even though it has slots.
        for block in ["beacon", "campfire", "lectern", "stone"] {
            let fact = facts.block(block).unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(fact.container_slots, 0, "{block}");
        }
        // `BlockEntityType` registry ids, including the shared families.
        assert_eq!(facts.block("chest").and_then(|f| f.block_entity_type),
                   Some("minecraft:chest"));
        assert_eq!(facts.block("soul_campfire").and_then(|f| f.block_entity_type),
                   Some("minecraft:campfire"));
        assert_eq!(facts.block("white_banner").and_then(|f| f.block_entity_type),
                   Some("minecraft:banner"));
        assert_eq!(facts.block("stone").and_then(|f| f.block_entity_type), None);
        // `PushReaction` and `NoteBlockInstrument` columns.
        assert_eq!(facts.block("torch").map(|f| f.push_reaction), Some("destroy"));
        assert_eq!(facts.block("white_glazed_terracotta").map(|f| f.push_reaction),
                   Some("push_only"));
        assert_eq!(facts.block("oak_planks").map(|f| f.instrument), Some("bass"));
        assert_eq!(facts.block("air").map(|f| f.instrument), Some("harp"));
        // `FoodProperties`, `COMPOSTABLES` and `getFuel`.
        assert_eq!(facts.item("cooked_beef").map(|f| f.nutrition), Some(8));
        assert_eq!(facts.item("wheat_seeds").and_then(|f| f.composter_chance), Some(0.3));
        assert_eq!(facts.item("coal").map(|f| f.burn_ticks), Some(1600));
        assert_eq!(facts.item("diamond").map(|f| f.burn_ticks), Some(0));
        // `BlockSetType` button & pressure-plate sounds and container open/close
        // sounds (extractor_version 4).
        for (block, open, close) in [
            ("oak_button", "block.wooden_button.click_on", "block.wooden_button.click_off"),
            ("bamboo_button", "block.bamboo_wood_button.click_on", "block.bamboo_wood_button.click_off"),
            ("stone_button", "block.stone_button.click_on", "block.stone_button.click_off"),
            ("stone_pressure_plate", "block.stone_pressure_plate.click_on", "block.stone_pressure_plate.click_off"),
            ("heavy_weighted_pressure_plate", "block.metal_pressure_plate.click_on", "block.metal_pressure_plate.click_off"),
            ("chest", "block.chest.open", "block.chest.close"),
            ("ender_chest", "block.ender_chest.open", "block.ender_chest.close"),
            ("barrel", "block.barrel.open", "block.barrel.close"),
            ("shulker_box", "block.shulker_box.open", "block.shulker_box.close"),
        ] {
            let fact = facts.block(block).unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(fact.open_sound, Some(open), "{block} open_sound");
            assert_eq!(fact.close_sound, Some(close), "{block} close_sound");
        }
    }

    #[test]
    fn pinned_artifact_carries_the_block_friction() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `BlockBehaviour.Properties.friction(...)`: the five blocks that leave the
        // builder's `0.6F` default, read through the accessor a consumer calls.
        for (block, friction) in [("ice", 0.98f32), ("packed_ice", 0.98),
                                  ("frosted_ice", 0.98), ("blue_ice", 0.989),
                                  ("slime_block", 0.8)] {
            assert_eq!(facts.block(block).and_then(|f| f.friction), Some(friction), "{block}");
            assert_eq!(facts.friction_of(block), friction, "{block}");
        }
        // `getSpeedFactor` and `getJumpFactor` are different builder floats: soul sand and
        // honey answer their defaults there and the plain friction default here.
        for block in ["stone", "soul_sand", "honey_block", "oak_planks"] {
            assert_eq!(facts.explicit_friction_of(block), Some(0.6), "{block}");
            assert_eq!(facts.friction_of(block), 0.6, "{block}");
        }
        // The default is not a substitute for a block the artifact does carry.
        assert_eq!(facts.explicit_friction_of("not_a_block"), None);
        assert_eq!(facts.friction_of("not_a_block"), BEHAVIOUR_FACTS_DEFAULT_FRICTION);
    }

    #[test]
    fn pinned_artifact_carries_the_redstone_components() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `BlockStateBase.isSignalSource()`: every block whose state emits a signal.
        for block in ["redstone_wire", "redstone_block", "redstone_torch", "redstone_wall_torch",
                      "lever", "repeater", "comparator", "observer", "daylight_detector",
                      "target", "sculk_sensor", "calibrated_sculk_sensor", "tripwire_hook",
                      "lightning_rod", "jukebox", "lectern", "trapped_chest", "detector_rail",
                      "oak_button", "stone_button", "polished_blackstone_button",
                      "oak_pressure_plate", "stone_pressure_plate",
                      "light_weighted_pressure_plate", "heavy_weighted_pressure_plate"] {
            assert!(facts.is_redstone_component(block), "{block} emits a signal");
        }
        // The redstone device classes: every door, trapdoor, gate, piston, rail, bulb, hopper,
        // dispenser/dropper, crafter, note block, TNT, lamp, bell, tripwire, structure and
        // command block, and big dripleaf.
        for block in ["redstone_lamp", "piston", "sticky_piston", "powered_rail",
                      "activator_rail", "hopper", "dispenser", "dropper", "crafter",
                      "note_block", "tnt", "bell", "tripwire", "structure_block",
                      "command_block", "repeating_command_block", "chain_command_block",
                      "copper_bulb", "exposed_copper_bulb", "oxidized_copper_bulb",
                      "waxed_weathered_copper_bulb", "oak_door", "iron_door",
                      "waxed_oxidized_copper_door", "crimson_door", "oak_trapdoor",
                      "iron_trapdoor", "oak_fence_gate", "bamboo_fence_gate", "big_dripleaf"] {
            assert!(facts.is_redstone_component(block), "{block} is a redstone device");
        }
        // Plain blocks and comparator-readable containers are not devices: their placement
        // must not wake a redstone pass.
        for block in ["stone", "dirt", "oak_planks", "air", "water", "glass", "oak_log", "sand",
                      "chest", "ender_chest", "barrel", "furnace", "brewing_stand", "cake",
                      "composter", "cauldron", "beehive", "bee_nest", "shulker_box",
                      "decorated_pot", "chiseled_bookshelf", "respawn_anchor",
                      "end_portal_frame", "ice", "frosted_ice", "sponge", "cactus", "rail",
                      "piston_head", "moving_piston"] {
            assert!(!facts.is_redstone_component(block), "{block} is not a redstone device");
        }
    }

    #[test]
    fn pinned_artifact_carries_the_suspicious_stew_effects() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `SuspiciousEffectHolder.getSuspiciousEffects()`: every flower's one entry, with the
        // jar's effect and the jar's duration.
        for (block, effect, duration) in [
            ("oxeye_daisy", "regeneration", 160),
            ("cornflower", "jump_boost", 120),
            ("lily_of_the_valley", "poison", 240),
            ("wither_rose", "wither", 160),
            ("poppy", "night_vision", 100),
            ("torchflower", "night_vision", 100),
            ("dandelion", "saturation", 7),
            ("blue_orchid", "saturation", 7),
            ("allium", "fire_resistance", 80),
            ("azure_bluet", "blindness", 160),
            ("red_tulip", "weakness", 180),
            ("pink_tulip", "weakness", 180),
            ("orange_tulip", "weakness", 180),
            ("white_tulip", "weakness", 180),
        ] {
            let effects = facts.suspicious_stew_effects(block)
                .unwrap_or_else(|| panic!("{block} carries a stew effect"));
            assert_eq!(effects.len(), 1, "{block}");
            assert_eq!(effects[0].effect, effect, "{block}");
            assert_eq!(effects[0].duration, duration, "{block}");
        }
        // The recipe's own out-of-list answer: a mushroom, a sapling or a plain block is not a
        // holder, so the special crafting recipe must reject it.
        for block in ["red_mushroom", "brown_mushroom", "stone", "oak_sapling", "sunflower"] {
            assert!(facts.suspicious_stew_effects(block).is_none(), "{block}");
        }
        assert_eq!(facts.suspicious_stew_effects("minecraft:poppy").map(|e| e.len()), Some(1));
    }

    #[test]
    fn pinned_artifact_carries_the_land_path_rules() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `BlockStateBase.isPathfindable(LAND)`: the passable partial shapes and the fluids.
        for block in ["air", "amethyst_cluster", "azalea", "comparator", "daylight_detector",
                      "large_amethyst_bud", "medium_amethyst_bud", "small_amethyst_bud",
                      "moss_carpet", "white_carpet", "pitcher_crop", "sculk_shrieker",
                      "turtle_egg", "ladder", "water", "lava", "flowering_azalea"] {
            assert_eq!(facts.walk_path_land(block), Some(WalkPathLand::Constant(true)), "{block}");
        }
        // The solid shapes that block a path, including the moving piston the retired Rust
        // approximation had to special-case by name.
        for block in ["stone", "oak_planks", "oak_slab", "oak_stairs", "moving_piston",
                      "piston_head", "oak_fence"] {
            assert_eq!(facts.walk_path_land(block), Some(WalkPathLand::Constant(false)), "{block}");
        }
        // The two shapes that are not a constant: a gate's `open` state and snow's layers.
        for block in ["oak_door", "iron_door", "oak_trapdoor", "oak_fence_gate",
                      "crimson_fence_gate", "waxed_copper_trapdoor"] {
            assert_eq!(facts.walk_path_land(block), Some(WalkPathLand::Property("open")), "{block}");
        }
        assert_eq!(facts.walk_path_land("snow"),
                   Some(WalkPathLand::Below { property: "layers", below: 5 }));
        assert_eq!(facts.walk_path_land("create:stone"), None);
    }

    #[test]
    fn pinned_artifact_carries_the_placement_facings() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `getStateForPlacement` faces the player for a furnace-class block, and the retired
        // hand-written Rust list's whole membership answers the same.
        for block in ["furnace", "smoker", "blast_furnace", "stonecutter", "loom", "lectern",
                      "carved_pumpkin", "jack_o_lantern", "end_portal_frame", "bee_nest",
                      "beehive", "chiseled_bookshelf", "big_dripleaf", "small_dripleaf",
                      "white_glazed_terracotta", "black_glazed_terracotta", "vault"] {
            assert_eq!(facts.placement_facing(block),
                       Some(PlacementFacing::OppositeHorizontal), "{block}");
        }
        // The neighbouring formulas that must not be folded into it.
        assert_eq!(facts.placement_facing("anvil"), Some(PlacementFacing::RightHorizontal));
        assert_eq!(facts.placement_facing("oak_stairs"), Some(PlacementFacing::Horizontal));
        assert_eq!(facts.placement_facing("decorated_pot"), Some(PlacementFacing::Horizontal));
        assert_eq!(facts.placement_facing("dispenser"), Some(PlacementFacing::VerticalUp));
        assert_eq!(facts.placement_facing("piston"), Some(PlacementFacing::VerticalUp));
        assert_eq!(facts.placement_facing("observer"), Some(PlacementFacing::VerticalDown));
        assert_eq!(facts.placement_facing("shulker_box"), Some(PlacementFacing::ClickedFace));
        assert_eq!(facts.placement_facing("hopper"), Some(PlacementFacing::ProbeDependent));
        assert_eq!(facts.placement_facing("piston_head"),
                   Some(PlacementFacing::Fixed("north")));
        // A block whose default state carries no `facing` property has no placement facing.
        for block in ["stone", "oak_planks", "water", "jukebox"] {
            assert_eq!(facts.placement_facing(block), None, "{block}");
        }
        assert_eq!(facts.placement_facing("create:furnace"), None);
    }

    #[test]
    fn facts_path_follows_the_pack_tag() {
        let path = behaviour_facts_path().expect("pack path");
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        assert!(name.starts_with(BEHAVIOUR_FACTS_STEM), "{name}");
        assert!(name.ends_with(".json"), "{name}");
        assert_eq!(
            path.parent(),
            VersionAssetPaths::resolve().blocks.parent(),
            "the artifact lives beside the block pack it is ordered like"
        );
    }
}
