// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla resource-pack metadata and priority layering: ordered pack layers
//! (directory, `.zip`, or `.jar`) resolved path-first, matching vanilla
//! `PackResources` / `FallbackResourceManager` semantics — the
//! highest-priority layer that contains a path supplies it, a higher layer's
//! `pack.mcmeta` `filter.block` rules hide matching paths from every lower
//! layer, and a layer's `overlays` entries apply format-appropriate extras
//! above its own tree.
//!
//! Every rule below is transcribed from the pinned 1.21.1 client JAR
//! (`~/.megu-mc/versions/1.21.1/1.21.1.jar`, obfuscation resolved through
//! `~/.cache/megu-audit/client-1.21.1.txt`):
//!
//! | vanilla owner | obf | fact this file consumes |
//! |---|---|---|
//! | `ResourceFilterSection` | `aud` | `filter.block` is `Codec.list(ResourceLocationPattern)` — an **array** — and `filter` is a **top-level** `pack.mcmeta` section, not a `pack` member |
//! | `ResourceLocationPattern` | `ayx` | each pattern is an `Optional<namespace>` + `Optional<path>` regex pair; an absent half is an always-true predicate, and halves match through `Pattern.asPredicate()` (`Matcher.find`), not `Matcher.matches` |
//! | `OverlayMetadataSection` | `aso`, `aso$a` | `overlays.entries[] = {formats, directory}`; `formats` is an `InclusiveRange` and `directory` must full-match `[-_a-zA-Z0-9.]+` |
//! | `CompositePackResources` | `asj` | overlay directories stack **above** the pack root and the **last** applicable entry wins |
//! | `PackCompatibility` | `atn` | `forVersion(range, 34)`: `max < 34` → `TOO_OLD`, `34 < min` → `TOO_NEW`, else `COMPATIBLE` |
//! | `Pack.rangeFor` | `atm.a(String,atf)` | `supported_formats` only applies when it covers `pack_format`; otherwise vanilla warns and narrows to `[pack_format, pack_format]` |
//!
//! Facts are data-driven: `pack.mcmeta` is parsed per pack
//! ([`megu_core::json`]) and `filter.block` regexes are evaluated by the
//! bounded matcher below (Java `Pattern.asPredicate`/`Matcher.find`
//! semantics over the namespace/path halves of an `assets/` location). No
//! vanilla content tables live here; [`VANILLA_RESOURCE_PACK_FORMAT`] is the
//! only pinned number and comes from that jar's `version.json`
//! (`pack_version.resource = 34`).
//!
//! Audit trail: lane PROTO-SAVE-AUDIT-1 (P2 item 6) reported
//! [`ResourcePackStack`] as a "dead duplicate of the pack-layering owner".
//! `git grep -n ResourcePackStack` has zero hits outside this file, so
//! nothing duplicates it — it is simply not wired to a caller yet, and it is
//! the only owner of these vanilla semantics in the tree. Deleting it would
//! delete the owner rather than a duplicate, so it stays; wiring it into the
//! client's pack loader is the follow-up that retires the debt.
//!
//! Safety contract (fail-closed):
//! * pack paths are rejected on `..`/`.` components, absolute prefixes,
//!   backslashes, drive prefixes, or NUL bytes before any filesystem/zip
//!   lookup, and directory layers never follow symlinks escaping the root;
//! * archive and directory reads go through
//!   [`megu_core::resource_source`] — [`DirResourceSource`] and
//!   [`ZipResourceSource`] behind a [`LayeredResourceStack`], which bounds
//!   every read through a [`ResourceReadBudget`], verifies CRC-32, and
//!   fails closed on traversal, ZIP64, encryption and oversized entries;
//! * `overlays.entries[i].directory` is validated against vanilla's
//!   `DIR_VALIDATOR` and additionally rejects `.`/`..`, so an overlay can
//!   never resolve outside its own pack root;
//! * regex patterns and inputs are length-capped and the NFA simulation is
//!   step-bounded — hostile `pack.mcmeta` filters cannot hang the client;
//! * a `filter.block` or `overlays` section this engine cannot decode is *not*
//!   silently ignored: the layer still loads, unfiltered and without overlays,
//!   but the failure is recorded in [`ResourcePackStack::warnings`] so the
//!   degradation is observable. An incompatible `pack_format` is reported the
//!   same way instead of applying silently.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use megu_core::json::{self, JsonValue};
use megu_core::resource_source::{
    DirResourceSource, LayeredResourceStack, ResourceError, ResourceReadBudget, ResourceSource,
    ZipResourceSource,
};

/// Decompressed bytes we will materialize for one pack entry (128 MiB).
const MAX_ENTRY_BYTES: usize = 128 * 1024 * 1024;
/// `pack.mcmeta` input cap.
const MAX_MCMETA_BYTES: usize = 1024 * 1024;
/// `filter.block` regex source cap.
const MAX_PATTERN_LEN: usize = 4096;
/// Regex group nesting cap.
const MAX_REGEX_DEPTH: usize = 64;
/// NFA program size cap.
const MAX_REGEX_INSTS: usize = 16_384;
/// `overlays.entries` element cap — vanilla has no bound, so this only keeps a
/// hostile `pack.mcmeta` from turning into an unbounded layer list.
const MAX_OVERLAY_ENTRIES: usize = 64;
/// `overlays.entries[i].directory` length cap (vanilla's `DIR_VALIDATOR` is
/// unbounded, but every directory becomes a filesystem lookup).
const MAX_OVERLAY_DIR_LEN: usize = 128;

/// Vanilla 1.21.1 resource `pack_format`. The pinned jar's `version.json`
/// reports `pack_version.resource = 34`; the data-pack format (`48`) is a
/// different number and is not used here.
pub const VANILLA_RESOURCE_PACK_FORMAT: i64 = 34;

// ---------------------------------------------------------------------------
// Public surface
// ---------------------------------------------------------------------------

/// Vanilla `net.minecraft.server.packs.repository.PackCompatibility` (`atn`).
///
/// `PackCompatibility.forVersion(InclusiveRange, int)` is
/// `if (range.max() < version) TOO_OLD; else if (version < range.min())
/// TOO_NEW; else COMPATIBLE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackCompatibility {
    /// The pack's newest accepted format is older than the client's.
    TooOld,
    /// The pack's oldest accepted format is newer than the client's.
    TooNew,
    /// The client format falls inside the pack's accepted range.
    Compatible,
}

impl PackCompatibility {
    /// Vanilla `PackCompatibility.forVersion`.
    pub fn for_version(range: (i64, i64), version: i64) -> Self {
        let (min, max) = range;
        if max < version {
            Self::TooOld
        } else if version < min {
            Self::TooNew
        } else {
            Self::Compatible
        }
    }

    /// Vanilla `PackCompatibility.isCompatible`.
    pub fn is_compatible(self) -> bool {
        matches!(self, Self::Compatible)
    }

    /// Enum name, for warnings and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooOld => "TOO_OLD",
            Self::TooNew => "TOO_NEW",
            Self::Compatible => "COMPATIBLE",
        }
    }
}

/// One `overlays.entries[]` element (vanilla
/// `OverlayMetadataSection.OverlayEntry`): an inclusive pack-format span plus
/// the pack-relative directory those formats get.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackOverlay {
    /// Lowest pack format the entry applies to (`formats.min_inclusive`).
    pub min_format: i64,
    /// Highest pack format the entry applies to (`formats.max_inclusive`).
    pub max_format: i64,
    /// Validated pack-relative overlay directory.
    pub directory: String,
}

impl PackOverlay {
    /// Vanilla `OverlayEntry.isApplicable` = `InclusiveRange.contains`.
    pub fn is_applicable(&self, format: i64) -> bool {
        self.min_format <= format && format <= self.max_format
    }
}

/// Ordered resource-pack stack. Layers are stored **highest priority
/// first**: [`ResourcePackStack::from_paths`] takes paths in that order, so
/// `from_paths(&[override_dir, official_jar])` layers the override over the
/// official 1.21.1 JAR exactly like vanilla's pack stack.
#[derive(Default)]
pub struct ResourcePackStack {
    layers: Vec<PackLayer>,
    warnings: Vec<String>,
}

/// Parsed `pack.mcmeta` facts for one layer. Filter internals stay private;
/// the compiled patterns are what `BlockFilter::hides` consults.
#[derive(Clone, Debug, Default)]
pub struct PackMeta {
    pub pack_format: Option<i64>,
    pub description: Option<String>,
    /// `supported_formats` exactly as declared, as an inclusive span.
    pub supported_formats: Option<(i64, i64)>,
    /// The span vanilla actually compares: `supported_formats` when it covers
    /// `pack_format`, otherwise `[pack_format, pack_format]`
    /// (vanilla `Pack.rangeFor`).
    pub format_range: Option<(i64, i64)>,
    /// `PackCompatibility::for_version(format_range, VANILLA_RESOURCE_PACK_FORMAT)`,
    /// or `None` when the pack declares no usable `pack_format`.
    pub compatibility: Option<PackCompatibility>,
    /// Number of `filter.block` regex halves compiled successfully.
    pub block_filter_count: usize,
    /// Every well-formed `overlays.entries` element, in declaration order.
    pub overlays: Vec<PackOverlay>,
}

impl PackMeta {
    /// Overlay entries applicable to `format`, in declaration order.
    pub fn applicable_overlays(&self, format: i64) -> Vec<&PackOverlay> {
        self.overlays
            .iter()
            .filter(|overlay| overlay.is_applicable(format))
            .collect()
    }
}

struct PackLayer {
    id: String,
    meta: PackMeta,
    /// `filter.block` rules of this pack. Shared so the per-query
    /// [`LayeredResourceStack`] rebuild stays cheap.
    block_filter: Option<Arc<BlockFilter>>,
    /// This pack's own resource view, highest priority first: the overlay
    /// directories applicable to [`VANILLA_RESOURCE_PACK_FORMAT`] (last
    /// declared first) followed by the pack root, mirroring vanilla
    /// `CompositePackResources` (`asj.<init>` = `reverse(overlays) + primary`).
    sources: Vec<Arc<dyn ResourceSource>>,
}

/// Parsed `filter.block` (`ResourceFilterSection`): an ordered list of
/// `ResourceLocationPattern`s.
struct BlockFilter {
    patterns: Vec<BlockPattern>,
}

/// One `ResourceLocationPattern`: two optional regexes. An absent half is
/// vanilla's always-true predicate (`ayx.<init>` maps each `Optional` through
/// `Pattern.asPredicate` and falls back to `s -> true`).
struct BlockPattern {
    namespace: Option<Regex>,
    path: Option<Regex>,
}

impl BlockFilter {
    /// Vanilla hides a location when the section is namespace-filtered *and*
    /// path-filtered, and each side is its own independent `anyMatch`
    /// (`ResourceFilterSection.isNamespaceFiltered` / `isPathFiltered`). The
    /// two matching halves therefore need not come from the same pattern —
    /// `[{"namespace": "a"}, {"path": "b"}]` hides everything, because both
    /// sides always have a match.
    fn hides(&self, namespace: &str, path: &str) -> bool {
        let namespace_hit = self.patterns.iter().any(|pattern| {
            pattern
                .namespace
                .as_ref()
                .is_none_or(|re| re.is_match(namespace))
        });
        let path_hit = self
            .patterns
            .iter()
            .any(|pattern| pattern.path.as_ref().is_none_or(|re| re.is_match(path)));
        namespace_hit && path_hit
    }
}

/// `Arc`-shared [`ResourceSource`] so [`ResourcePackStack`] can hand every
/// query a fresh [`LayeredResourceStack`] view — including mid-stack
/// insertions — without re-opening or re-reading any pack.
#[derive(Clone)]
struct SharedSource(Arc<dyn ResourceSource>);

impl ResourceSource for SharedSource {
    fn id(&self) -> &str {
        self.0.id()
    }

    fn contains(&self, rel_path: &str) -> bool {
        self.0.contains(rel_path)
    }

    fn read_bytes(
        &self,
        rel_path: &str,
        budget: &ResourceReadBudget,
    ) -> Result<Option<Vec<u8>>, ResourceError> {
        self.0.read_bytes(rel_path, budget)
    }

    fn list_prefix(&self, prefix: &str) -> Vec<String> {
        self.0.list_prefix(prefix)
    }

    fn fingerprint(&self) -> u64 {
        self.0.fingerprint()
    }
}

/// Re-root a source at `<prefix>/`: the archive equivalent of vanilla's
/// `PathPackResources` rooted at `pack/<overlay_dir>`. Every lookup is
/// translated instead of re-indexing the archive, and the directory rides
/// along in the fingerprint so an overlay change still moves it.
struct PrefixedSource {
    id: String,
    prefix: String,
    inner: Arc<dyn ResourceSource>,
}

impl PrefixedSource {
    fn new(id: String, prefix: &str, inner: Arc<dyn ResourceSource>) -> Self {
        Self {
            id,
            prefix: prefix.to_owned(),
            inner,
        }
    }

    fn translate(&self, rel_path: &str) -> String {
        if rel_path.is_empty() {
            self.prefix.clone()
        } else {
            format!("{}/{}", self.prefix, rel_path)
        }
    }
}

impl ResourceSource for PrefixedSource {
    fn id(&self) -> &str {
        &self.id
    }

    fn contains(&self, rel_path: &str) -> bool {
        self.inner.contains(&self.translate(rel_path))
    }

    fn read_bytes(
        &self,
        rel_path: &str,
        budget: &ResourceReadBudget,
    ) -> Result<Option<Vec<u8>>, ResourceError> {
        self.inner.read_bytes(&self.translate(rel_path), budget)
    }

    fn list_prefix(&self, prefix: &str) -> Vec<String> {
        let inner_prefix = self.translate(prefix.trim_end_matches('/'));
        let strip = format!("{}/", self.prefix);
        let mut names: Vec<String> = self
            .inner
            .list_prefix(&inner_prefix)
            .into_iter()
            .filter_map(|name| {
                if name == self.prefix {
                    Some(String::new())
                } else {
                    name.strip_prefix(strip.as_str()).map(str::to_owned)
                }
            })
            .filter(|name| !name.is_empty())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn fingerprint(&self) -> u64 {
        let mut hash = megu_core::hash::Fnv1a64::new();
        hash.update_u64(self.inner.fingerprint());
        hash.update_str(&self.prefix);
        hash.finish()
    }
}

impl ResourcePackStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a stack from pack roots ordered **highest priority first** —
    /// directories, `.zip`, or `.jar` files. The first failing pack aborts
    /// the build (fail-closed: a half-loaded stack must not silently serve
    /// lower layers for paths the broken pack was meant to override).
    pub fn from_paths(paths: &[PathBuf]) -> Result<Self, String> {
        let mut stack = Self::new();
        for path in paths {
            stack.add_pack(path)?;
        }
        Ok(stack)
    }

    /// Append `path` as the **lowest** priority layer. Use [`Self::from_paths`]
    /// (or [`Self::insert_pack_at`]) when the pack must sit above existing
    /// layers — appending never re-orders an already-loaded stack.
    pub fn add_pack(&mut self, path: &Path) -> Result<(), String> {
        self.insert_pack_at(self.layers.len(), path)
    }

    /// Insert `path` at `index` (0 = highest priority) and load its
    /// `pack.mcmeta`.
    pub fn insert_pack_at(&mut self, index: usize, path: &Path) -> Result<(), String> {
        if index > self.layers.len() {
            return Err(format!(
                "pack layer index {index} out of range ({} layers)",
                self.layers.len()
            ));
        }
        let layer = load_layer(path, &mut self.warnings)?;
        self.layers.insert(index, layer);
        Ok(())
    }

    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Layer ids in priority order (highest first).
    pub fn layer_ids(&self) -> Vec<&str> {
        self.layers.iter().map(|l| l.id.as_str()).collect()
    }

    /// `pack.mcmeta` facts for the layer at `index`.
    pub fn meta(&self, index: usize) -> Option<&PackMeta> {
        self.layers.get(index).map(|l| &l.meta)
    }

    /// Non-fatal degradations observed while loading (missing `pack.mcmeta`,
    /// unparseable `filter.block` regex, ...). Empty on a clean stack.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Change-detection fingerprint over every layer's backing store,
    /// order-sensitive: rewriting, adding or removing a pack file moves it.
    /// Directory layers pay a full metadata walk per call — callers throttle.
    pub fn fingerprint(&self) -> u64 {
        self.resource_stack().stack.fingerprint()
    }

    /// Fresh [`LayeredResourceStack`] view of the current layer order.
    ///
    /// `filter.block` is cumulative downward: a pack's own filter never hides
    /// its own files (including its overlays), only every pack below it. Each
    /// pushed source therefore carries the disjunction of all
    /// higher-priority *layers'* filters, matching vanilla
    /// `MultiPackResourceManager`, which composes one hide predicate per pack
    /// and reuses it for every source of that pack.
    fn resource_stack(&self) -> StackView {
        let filters: Arc<Vec<Option<Arc<BlockFilter>>>> = Arc::new(
            self.layers
                .iter()
                .map(|layer| layer.block_filter.clone())
                .collect(),
        );
        let mut stack = LayeredResourceStack::new();
        let mut layer_of_source = Vec::new();
        for (index, layer) in self.layers.iter().enumerate() {
            for source in &layer.sources {
                layer_of_source.push(index);
                let higher = filters.clone();
                stack.push_with_hide(Box::new(SharedSource(source.clone())), move |path| {
                    let (namespace, resource_path) = filter_halves(path);
                    higher[..index]
                        .iter()
                        .flatten()
                        .any(|filter| filter.hides(namespace, resource_path))
                });
            }
        }
        StackView {
            stack,
            layer_of_source,
        }
    }

    /// Resolve `assets/<ns>/<path>` (or any pack-relative path) to the
    /// winning layer id and its bytes. Returns `None` when no layer
    /// contains the path or a higher layer's `filter.block` hides it.
    pub fn resolve_bytes(&self, path: &str) -> Option<(&str, Vec<u8>)> {
        if !valid_pack_path(path) {
            return None;
        }
        // Per-call budget preserves the old per-entry bound: at most
        // MAX_ENTRY_BYTES of uncompressed payload materializes per read.
        let budget = ResourceReadBudget::new(MAX_ENTRY_BYTES as u64);
        let view = self.resource_stack();
        let (winner, bytes) = view.stack.read_bytes(path, &budget).ok().flatten()?;
        // The winner id borrows from the temporary stack view; re-anchor it to
        // this stack's layer so the returned &str lives as long as `self`. The
        // winning *source* is the overlay or the pack root, and both belong to
        // the same layer.
        let source_index = view.stack.layer_ids().iter().position(|id| *id == winner)?;
        let layer = self.layers.get(*view.layer_of_source.get(source_index)?)?;
        Some((layer.id.as_str(), bytes))
    }

    /// All entry names under `prefix` that resolve to some layer, merged
    /// across the stack and sorted. `filter.block`-hidden paths are omitted.
    pub fn list_resources(&self, prefix: &str) -> Vec<String> {
        if !prefix.is_empty() && !valid_pack_path(prefix.trim_end_matches('/')) {
            return Vec::new();
        }
        self.resource_stack().stack.list_prefix(prefix)
    }
}

/// A [`LayeredResourceStack`] plus the layer index each of its sources came
/// from, in stack order.
struct StackView {
    stack: LayeredResourceStack,
    layer_of_source: Vec<usize>,
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

fn load_layer(path: &Path, warnings: &mut Vec<String>) -> Result<PackLayer, String> {
    let id = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let base: Arc<dyn ResourceSource> = if path.is_dir() {
        Arc::new(
            DirResourceSource::open(id.clone(), path)
                .map_err(|e| format!("resource pack {}: {e}", path.display()))?,
        )
    } else {
        Arc::new(
            ZipResourceSource::open(id.clone(), path)
                .map_err(|e| format!("resource pack {}: {e}", path.display()))?,
        )
    };
    let (meta, block_filter) = match read_pack_mcmeta(base.as_ref()) {
        Ok(Some(bytes)) => parse_pack_mcmeta(&bytes, &id, warnings),
        Ok(None) => {
            warnings.push(format!("{id}: no pack.mcmeta; treated as unfiltered"));
            (PackMeta::default(), None)
        }
        Err(err) => {
            warnings.push(format!("{id}: unreadable pack.mcmeta: {err}"));
            (PackMeta::default(), None)
        }
    };
    if let Some(compatibility) = meta.compatibility.filter(|c| !c.is_compatible()) {
        let range = meta.format_range.unwrap_or_default();
        warnings.push(format!(
            "{id}: pack_format {range:?} is {} against vanilla 1.21.1 resource format \
             {VANILLA_RESOURCE_PACK_FORMAT}; loading it anyway, vanilla marks it incompatible",
            compatibility.as_str(),
        ));
    }
    // Applicable overlays stack above the pack root, last declared first
    // (vanilla `CompositePackResources` reverses the overlay list).
    let mut sources: Vec<Arc<dyn ResourceSource>> = Vec::new();
    for overlay in meta
        .applicable_overlays(VANILLA_RESOURCE_PACK_FORMAT)
        .into_iter()
        .rev()
    {
        match open_overlay(path, &id, &overlay.directory, base.clone()) {
            Ok(source) => sources.push(source),
            Err(err) => warnings.push(format!(
                "{id}: overlay {:?} skipped: {err}",
                overlay.directory
            )),
        }
    }
    sources.push(base);
    Ok(PackLayer {
        id,
        meta,
        block_filter: block_filter.map(Arc::new),
        sources,
    })
}

/// Open `<pack>/<directory>` as a resource source.
///
/// Vanilla creates a second `PathPackResources` rooted at that directory; a
/// directory pack gets the same here. Archives have no sub-path source, so
/// every lookup is translated through [`PrefixedSource`] instead of
/// re-indexing the ZIP. A missing overlay directory yields a source that
/// serves nothing, which is vanilla's behaviour for an absent overlay.
fn open_overlay(
    pack_root: &Path,
    id: &str,
    directory: &str,
    base: Arc<dyn ResourceSource>,
) -> Result<Arc<dyn ResourceSource>, String> {
    let source_id = format!("{id}/{directory}");
    if pack_root.is_dir() {
        let root = pack_root.join(directory);
        let source = DirResourceSource::open(source_id, &root)
            .map_err(|e| format!("overlay directory {}: {e}", root.display()))?;
        Ok(Arc::new(source))
    } else {
        Ok(Arc::new(PrefixedSource::new(source_id, directory, base)))
    }
}

/// `pack.mcmeta` lives at the pack root for both directory and archive
/// layers. The [`ResourceReadBudget`] doubles as the size bound: a file
/// over [`MAX_MCMETA_BYTES`] is refused before its payload materializes.
fn read_pack_mcmeta(source: &dyn ResourceSource) -> Result<Option<Vec<u8>>, String> {
    let budget = ResourceReadBudget::new(MAX_MCMETA_BYTES as u64);
    source
        .read_bytes("pack.mcmeta", &budget)
        .map_err(|e| e.to_string())
}

fn parse_pack_mcmeta(
    bytes: &[u8],
    id: &str,
    warnings: &mut Vec<String>,
) -> (PackMeta, Option<BlockFilter>) {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            warnings.push(format!("{id}: pack.mcmeta is not UTF-8"));
            return (PackMeta::default(), None);
        }
    };
    let doc = match json::parse_json_with_limits(
        text,
        json::JsonLimits {
            max_depth: 32,
            max_nodes: 4096,
            max_bytes: MAX_MCMETA_BYTES,
        },
        true,
    ) {
        Ok(doc) => doc,
        Err(err) => {
            warnings.push(format!("{id}: pack.mcmeta parse failed: {}", err.message));
            return (PackMeta::default(), None);
        }
    };
    let pack = doc.get("pack");
    let pack_format = pack.and_then(|p| p.get("pack_format")).and_then(|value| {
        let format = json_int(value);
        if format.is_none() {
            warnings.push(format!(
                "{id}: pack.pack_format {value:?} is not an integer; format unknown"
            ));
        }
        format
    });
    // Vanilla logs "Missing metadata in pack {}" and drops the pack when the
    // `pack` section is absent or `pack_format` is not an int. Megu keeps
    // loading it so a malformed override cannot take the whole stack down, but
    // the divergence is reported instead of being silent.
    match pack {
        None => warnings.push(format!(
            "{id}: pack.mcmeta has no `pack` section (vanilla rejects this pack); \
             loading it with unknown format"
        )),
        Some(section) if section.get("pack_format").is_none() => warnings.push(format!(
            "{id}: pack.pack_format is missing (vanilla requires it); format unknown"
        )),
        Some(_) => {}
    }
    let description = pack.and_then(|p| p.get("description")).map(|v| match v {
        JsonValue::String(s) => s.clone(),
        other => other.to_json_string(),
    });
    let supported_formats = pack.and_then(|p| p.get("supported_formats")).and_then(|v| {
        let range = parse_format_range(v);
        if range.is_none() {
            warnings.push(format!(
                "{id}: pack.supported_formats is not an int, a [min, max] pair, or \
                 {{min_inclusive, max_inclusive}}; ignored"
            ));
        }
        range
    });
    let format_range = pack_format.map(|format| match supported_formats {
        Some((min, max)) if min <= format && format <= max => (min, max),
        Some(range) => {
            warnings.push(format!(
                "{id}: supported_formats {range:?} does not cover pack_format {format}; \
                 narrowing to [{format}, {format}] (vanilla Pack.rangeFor)"
            ));
            (format, format)
        }
        None => (format, format),
    });
    let compatibility = format_range
        .map(|range| PackCompatibility::for_version(range, VANILLA_RESOURCE_PACK_FORMAT));
    // `filter` and `overlays` are top-level `pack.mcmeta` sections, siblings
    // of `pack` (vanilla `MetadataSectionType` names "filter" / "overlays").
    let (block_filter_count, block_filter) =
        parse_block_filter(doc.get("filter").and_then(|f| f.get("block")), id, warnings);
    let overlays = parse_overlays(doc.get("overlays"), id, warnings);
    let meta = PackMeta {
        pack_format,
        description,
        supported_formats,
        format_range,
        compatibility,
        block_filter_count,
        overlays,
    };
    (meta, block_filter)
}

/// A JSON number with no fractional part, i.e. what `Codec.INT` accepts.
/// [`JsonValue::as_i64`] truncates like a Java cast, so `1.5` must be rejected
/// here rather than silently becoming `1`.
fn json_int(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Number(n)
            if n.is_finite()
                && n.fract() == 0.0
                && *n >= i64::MIN as f64
                && *n <= i64::MAX as f64 =>
        {
            Some(*n as i64)
        }
        _ => None,
    }
}

/// `InclusiveRange<Codec.INT>` (`ExtraCodecs` range codec, `axw.a`): a bare
/// int means `[v, v]`, `[min, max]` is the array form, and
/// `{min_inclusive, max_inclusive}` is the object form. An inverted range is
/// rejected (`InclusiveRange.<init>` throws
/// "min_inclusive must be less than or equal to max_inclusive").
fn parse_format_range(value: &JsonValue) -> Option<(i64, i64)> {
    let (min, max) = match value {
        JsonValue::Number(_) => {
            let single = json_int(value)?;
            (single, single)
        }
        JsonValue::Array(items) if items.len() == 2 => (json_int(&items[0])?, json_int(&items[1])?),
        JsonValue::Object(_) => (
            json_int(value.get("min_inclusive")?)?,
            json_int(value.get("max_inclusive")?)?,
        ),
        _ => return None,
    };
    (min <= max).then_some((min, max))
}

/// Parse `filter.block` (`ResourceFilterSection`):
/// `Codec.list(ResourceLocationPattern).fieldOf("block")`.
///
/// The section is all-or-nothing, like vanilla's `Codec.list`: one element
/// that is not an object, one non-string regex half, or one regex the bounded
/// engine rejects invalidates the whole section, and the pack then loads
/// unfiltered with a warning naming the reason. Returns
/// `(compiled regex halves, filter)`.
fn parse_block_filter(
    block: Option<&JsonValue>,
    id: &str,
    warnings: &mut Vec<String>,
) -> (usize, Option<BlockFilter>) {
    let Some(block) = block else {
        return (0, None);
    };
    let Some(entries) = block.as_array() else {
        warnings.push(format!(
            "{id}: filter.block is not a JSON array of {{namespace, path}} patterns; \
             filter ignored (vanilla ResourceFilterSection is Codec.list)"
        ));
        return (0, None);
    };
    let mut patterns = Vec::with_capacity(entries.len());
    let mut halves = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        let Some(fields) = entry.as_object() else {
            warnings.push(format!(
                "{id}: filter.block[{index}] is not an object; filter ignored"
            ));
            return (0, None);
        };
        let mut pattern = BlockPattern {
            namespace: None,
            path: None,
        };
        for (key, value) in fields {
            match key.as_str() {
                "namespace" | "path" => {
                    let Some(source) = value.as_str() else {
                        warnings.push(format!(
                            "{id}: filter.block[{index}].{key} is not a string; filter ignored"
                        ));
                        return (0, None);
                    };
                    let compiled = match compile_regex(source) {
                        Ok(re) => re,
                        Err(err) => {
                            warnings.push(format!(
                                "{id}: filter.block[{index}].{key} regex rejected: {err}; \
                                 filter ignored"
                            ));
                            return (0, None);
                        }
                    };
                    halves += 1;
                    if key == "namespace" {
                        pattern.namespace = Some(compiled);
                    } else {
                        pattern.path = Some(compiled);
                    }
                }
                // `RecordCodecBuilder` ignores unknown keys; report them so a
                // typo is visible without changing matching.
                other => warnings.push(format!(
                    "{id}: filter.block[{index}] has unknown key {other:?}; ignored"
                )),
            }
        }
        patterns.push(pattern);
    }
    if patterns.is_empty() {
        return (0, None);
    }
    (halves, Some(BlockFilter { patterns }))
}

/// Parse `overlays` (`OverlayMetadataSection`):
/// `{"entries": [{"formats": <range>, "directory": "<dir>"}]}`.
///
/// Also all-or-nothing: one entry with an unusable `formats`, a non-string
/// `directory`, or a directory outside vanilla's `DIR_VALIDATOR` drops every
/// overlay and warns, because vanilla's `Codec.list` fails the whole section
/// on a single bad element.
fn parse_overlays(
    overlays: Option<&JsonValue>,
    id: &str,
    warnings: &mut Vec<String>,
) -> Vec<PackOverlay> {
    let Some(overlays) = overlays else {
        return Vec::new();
    };
    let Some(entries) = overlays.get("entries").and_then(JsonValue::as_array) else {
        warnings.push(format!(
            "{id}: overlays.entries is missing or not a JSON array; overlays ignored"
        ));
        return Vec::new();
    };
    if entries.len() > MAX_OVERLAY_ENTRIES {
        warnings.push(format!(
            "{id}: {} overlays.entries exceed the {MAX_OVERLAY_ENTRIES} bound; overlays ignored",
            entries.len()
        ));
        return Vec::new();
    }
    let mut parsed = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let Some(formats) = entry.get("formats").and_then(parse_format_range) else {
            warnings.push(format!(
                "{id}: overlays.entries[{index}].formats is not an int, a [min, max] pair, or \
                 {{min_inclusive, max_inclusive}}; overlays ignored"
            ));
            return Vec::new();
        };
        let Some(directory) = entry.get("directory").and_then(JsonValue::as_str) else {
            warnings.push(format!(
                "{id}: overlays.entries[{index}].directory is missing or not a string; \
                 overlays ignored"
            ));
            return Vec::new();
        };
        if !valid_overlay_directory(directory) {
            warnings.push(format!(
                "{id}: overlays.entries[{index}].directory {directory:?} rejected \
                 (single [-_a-zA-Z0-9.] component required); overlays ignored"
            ));
            return Vec::new();
        }
        parsed.push(PackOverlay {
            min_format: formats.0,
            max_format: formats.1,
            directory: directory.to_owned(),
        });
    }
    parsed
}

/// Vanilla `OverlayMetadataSection.DIR_VALIDATOR` is
/// `Pattern.compile("[-_a-zA-Z0-9.]+")` used with `Matcher.matches()`
/// (`aso.<clinit>`, `validateOverlayDir`); its charset already excludes
/// separators, drive prefixes, NUL and whitespace. Megu additionally rejects
/// the lone `.` and `..` tokens: vanilla's charset admits them, but resolving
/// either would step outside the pack root.
fn valid_overlay_directory(directory: &str) -> bool {
    !directory.is_empty()
        && directory.len() <= MAX_OVERLAY_DIR_LEN
        && directory != "."
        && directory != ".."
        && directory
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

// ---------------------------------------------------------------------------
// Path handling
// ---------------------------------------------------------------------------

/// Pack-relative lookup safety: `/` separators only, no `.`/`..`/empty
/// components, no backslash, drive prefix, NUL, or `~` home prefix.
fn valid_pack_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 1024 || path.contains('\0') || path.contains('\\') {
        return false;
    }
    if path.starts_with('/') || path.starts_with("~/") {
        return false;
    }
    let bytes = path.as_bytes();
    if bytes.len() > 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    !path.split('/').any(|c| c.is_empty() || c == "." || c == "..")
}

/// Split `assets/<ns>/<rest>` into the halves `filter.block` matches
/// against. Non-`assets/` paths get empty halves (filters don't apply —
/// vanilla resource filters only govern the `assets` tree).
fn filter_halves(path: &str) -> (&str, &str) {
    let Some(rest) = path.strip_prefix("assets/") else {
        return ("", "");
    };
    match rest.split_once('/') {
        Some((ns, tail)) => (ns, tail),
        None => (rest, ""),
    }
}

// ---------------------------------------------------------------------------
// SHA-1 verification (delegates to the canonical megu-core digest)
// ---------------------------------------------------------------------------

/// `true` when `expected_hex` is empty (vanilla's "no integrity check") or
/// exactly 40 hexadecimal characters.
pub fn is_sha1_hex(expected_hex: &str) -> bool {
    let s = expected_hex.trim();
    s.is_empty() || (s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Verify `bytes` against a pushed pack SHA-1 hex digest. Empty
/// `expected_hex` passes (vanilla semantics: no hash advertised, no
/// check); a malformed non-empty digest fails closed.
pub fn validate_sha1(bytes: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim();
    if expected.is_empty() {
        return true;
    }
    if !is_sha1_hex(expected) {
        return false;
    }
    megu_core::crypto::sha1_hex(bytes).eq_ignore_ascii_case(expected)
}

// ---------------------------------------------------------------------------
// Bounded regex engine (Java `Pattern.matches` = full-match semantics)
// ---------------------------------------------------------------------------

/// A compiled `filter.block` pattern. Matching is byte-wise.
struct Regex {
    prog: Vec<Inst>,
}

impl Regex {
    /// Vanilla matches both halves of a `ResourceLocationPattern` with
    /// `Pattern.asPredicate()` (`ayx` bootstrap method #0), i.e.
    /// `Matcher.find()`: the pattern may start at any offset and need not
    /// consume the whole namespace/path.
    fn is_match(&self, input: &str) -> bool {
        regex_search(&self.prog, input.as_bytes())
    }
}

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    Atom(Atom),
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat(Box<Ast>, u32, Option<u32>),
}

#[derive(Clone, Debug)]
enum Atom {
    Char(u8),
    Any,
    Class { negated: bool, ranges: Vec<(u8, u8)> },
    AssertStart,
    AssertEnd,
}

#[derive(Clone, Debug)]
enum Inst {
    Char(u8),
    Any,
    Class { negated: bool, ranges: Vec<(u8, u8)> },
    Split(usize, usize),
    Jmp(usize),
    AssertStart,
    AssertEnd,
    Match,
}

fn compile_regex(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err("pattern exceeds length bound".into());
    }
    let mut parser = ReParser {
        pat: pattern.as_bytes(),
        i: 0,
        depth: 0,
    };
    let ast = parser.parse_alt()?;
    if parser.i != parser.pat.len() {
        return Err("trailing pattern input".into());
    }
    let mut compiler = Compiler { code: Vec::new() };
    let frag = compiler.compile(&ast);
    let match_pc = compiler.code.len();
    compiler.code.push(Inst::Match);
    for (pc, field) in frag.outs {
        patch(&mut compiler.code, pc, field, match_pc);
    }
    if compiler.code.len() > MAX_REGEX_INSTS {
        return Err("compiled pattern exceeds instruction bound".into());
    }
    Ok(Regex {
        prog: compiler.code,
    })
}

struct ReParser<'a> {
    pat: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> ReParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.pat.get(self.i).copied()
    }

    fn peek_at(&self, off: usize) -> Option<u8> {
        self.pat.get(self.i + off).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.i += 1;
        Some(b)
    }

    fn parse_alt(&mut self) -> Result<Ast, String> {
        let first = self.parse_seq()?;
        if self.peek() != Some(b'|') {
            return Ok(first);
        }
        let mut branches = vec![first];
        while self.peek() == Some(b'|') {
            self.i += 1;
            branches.push(self.parse_seq()?);
        }
        Ok(Ast::Alt(branches))
    }

    fn parse_seq(&mut self) -> Result<Ast, String> {
        let mut items = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            items.push(self.parse_repeat()?);
        }
        if items.is_empty() {
            return Ok(Ast::Empty);
        }
        if items.len() == 1 {
            if let Some(only) = items.pop() {
                return Ok(only);
            }
        }
        Ok(Ast::Seq(items))
    }

    fn parse_repeat(&mut self) -> Result<Ast, String> {
        let mut node = self.parse_atom()?;
        loop {
            let (min, max) = match self.peek() {
                Some(b'*') => {
                    self.i += 1;
                    (0, None)
                }
                Some(b'+') => {
                    self.i += 1;
                    (1, None)
                }
                Some(b'?') => {
                    self.i += 1;
                    (0, Some(1))
                }
                Some(b'{') => match self.parse_braces()? {
                    Some(bounds) => bounds,
                    None => break, // literal '{'
                },
                _ => break,
            };
            // Lazy suffix (`*?`, `+?`, `??`, `{n,m}?`): existence-only
            // matching ignores greediness, but the suffix must be consumed.
            if self.peek() == Some(b'?') {
                self.i += 1;
            }
            node = Ast::Repeat(Box::new(node), min, max);
        }
        Ok(node)
    }

    /// `{n}`, `{n,}`, `{n,m}` → bounds; `Ok(None)` when the `{` is literal.
    fn parse_braces(&mut self) -> Result<Option<(u32, Option<u32>)>, String> {
        let save = self.i;
        self.i += 1; // '{'
        let mut min_buf = Vec::new();
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                min_buf.push(b);
                self.i += 1;
            } else {
                break;
            }
        }
        if min_buf.is_empty() {
            self.i = save;
            return Ok(None);
        }
        let min: u32 = std::str::from_utf8(&min_buf)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or("bad repeat bound")?;
        match self.peek() {
            Some(b',') => {
                self.i += 1;
                let mut max_buf = Vec::new();
                while let Some(b) = self.peek() {
                    if b.is_ascii_digit() {
                        max_buf.push(b);
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                if self.peek() != Some(b'}') {
                    self.i = save;
                    return Ok(None);
                }
                self.i += 1;
                let max = if max_buf.is_empty() {
                    None
                } else {
                    Some(
                        std::str::from_utf8(&max_buf)
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .ok_or("bad repeat bound")?,
                    )
                };
                if let Some(m) = max {
                    if m < min {
                        return Err("repeat max below min".into());
                    }
                }
                Ok(Some((min, max)))
            }
            Some(b'}') => {
                self.i += 1;
                Ok(Some((min, Some(min))))
            }
            _ => {
                self.i = save;
                Ok(None)
            }
        }
    }

    /// Parse one atom; groups return their inner AST transparently.
    fn parse_atom(&mut self) -> Result<Ast, String> {
        match self.bump() {
            Some(b'(') => {
                self.depth += 1;
                if self.depth > MAX_REGEX_DEPTH {
                    return Err("group nesting too deep".into());
                }
                // Non-capturing `(?:` is accepted; other `(?` constructs
                // (lookaround, flags, named groups) are out of scope.
                if self.peek() == Some(b'?') {
                    self.i += 1;
                    if self.peek() == Some(b':') {
                        self.i += 1;
                    } else {
                        return Err("unsupported group syntax".into());
                    }
                }
                let inner = self.parse_alt()?;
                if self.bump() != Some(b')') {
                    return Err("unclosed group".into());
                }
                self.depth -= 1;
                Ok(inner)
            }
            Some(b'[') => self.parse_class().map(Ast::Atom),
            Some(b'.') => Ok(Ast::Atom(Atom::Any)),
            Some(b'^') => Ok(Ast::Atom(Atom::AssertStart)),
            Some(b'$') => Ok(Ast::Atom(Atom::AssertEnd)),
            Some(b'\\') => self.parse_escape().map(Ast::Atom),
            Some(b) if is_regex_meta(b) => Err(format!("unexpected metachar {}", b as char)),
            Some(b) => Ok(Ast::Atom(Atom::Char(b))),
            None => Err("unexpected end of pattern".into()),
        }
    }

    fn parse_escape(&mut self) -> Result<Atom, String> {
        let b = self.bump().ok_or("trailing escape")?;
        match b {
            b'd' => Ok(class_atom(digit_ranges(), false)),
            b'D' => Ok(class_atom(digit_ranges(), true)),
            b'w' => Ok(class_atom(word_ranges(), false)),
            b'W' => Ok(class_atom(word_ranges(), true)),
            b's' => Ok(class_atom(space_ranges(), false)),
            b'S' => Ok(class_atom(space_ranges(), true)),
            b'n' => Ok(Atom::Char(b'\n')),
            b't' => Ok(Atom::Char(b'\t')),
            b'r' => Ok(Atom::Char(b'\r')),
            b'f' => Ok(Atom::Char(0x0c)),
            // Escaped literal (covers \., \*, \\, \-, etc.).
            other => Ok(Atom::Char(other)),
        }
    }

    fn parse_class(&mut self) -> Result<Atom, String> {
        let mut negated = false;
        if self.peek() == Some(b'^') {
            negated = true;
            self.i += 1;
        }
        let mut ranges: Vec<(u8, u8)> = Vec::new();
        let mut first = true;
        loop {
            let Some(b) = self.peek() else {
                return Err("unclosed character class".into());
            };
            if b == b']' && !first {
                self.i += 1;
                break;
            }
            first = false;
            let lo = if b == b'\\' {
                self.i += 1;
                let esc = self.bump().ok_or("trailing class escape")?;
                match esc {
                    b'd' => {
                        ranges.extend(digit_ranges());
                        continue;
                    }
                    b'w' => {
                        ranges.extend(word_ranges());
                        continue;
                    }
                    b's' => {
                        ranges.extend(space_ranges());
                        continue;
                    }
                    b'D' | b'W' | b'S' => {
                        return Err("negated class escape unsupported".into());
                    }
                    b'n' => b'\n',
                    b't' => b'\t',
                    b'r' => b'\r',
                    b'f' => 0x0c,
                    other => other,
                }
            } else {
                self.i += 1;
                b
            };
            // Range `a-z`; a `-` before `]` is a literal.
            if self.peek() == Some(b'-') && self.peek_at(1).is_some_and(|n| n != b']') {
                self.i += 1;
                let hi_b = self.bump().ok_or("truncated class range")?;
                let hi = if hi_b == b'\\' {
                    self.bump().ok_or("truncated class range")?
                } else {
                    hi_b
                };
                if hi < lo {
                    return Err("class range out of order".into());
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Ok(Atom::Class { negated, ranges })
    }
}

fn is_regex_meta(b: u8) -> bool {
    // `{`/`}` are NOT meta here: a `{` that does not open a valid `{n,m}`
    // quantifier is a literal (Java leniency), handled by parse_braces'
    // rewind.
    matches!(b, b'*' | b'+' | b'?' | b'(' | b')' | b'|' | b'[' | b']')
}

fn digit_ranges() -> Vec<(u8, u8)> {
    vec![(b'0', b'9')]
}

fn word_ranges() -> Vec<(u8, u8)> {
    vec![(b'0', b'9'), (b'A', b'Z'), (b'_', b'_'), (b'a', b'z')]
}

fn space_ranges() -> Vec<(u8, u8)> {
    vec![(0x09, 0x0d), (b' ', b' ')]
}

fn class_atom(ranges: Vec<(u8, u8)>, negated: bool) -> Atom {
    Atom::Class {
        negated,
        ranges: if negated {
            complement_ranges(&ranges)
        } else {
            ranges
        },
    }
}

/// Complement of `ranges` over the byte domain, used for `\D`/`\W`/`\S`.
fn complement_ranges(ranges: &[(u8, u8)]) -> Vec<(u8, u8)> {
    let mut sorted = ranges.to_vec();
    sorted.sort_unstable();
    let mut out = Vec::new();
    let mut next: u16 = 0;
    for &(lo, hi) in &sorted {
        if u16::from(lo) > next {
            out.push((next as u8, lo - 1));
        }
        next = next.max(u16::from(hi) + 1);
    }
    if next <= 255 {
        out.push((next as u8, 255));
    }
    out
}

struct Compiler {
    code: Vec<Inst>,
}

/// `(inst index, field)` patch: field 0 = Jmp target, 1 = Split second arm.
type Patch = (usize, u8);

struct Frag {
    start: usize,
    /// Positions whose target is "the instruction after this fragment".
    outs: Vec<Patch>,
}

impl Compiler {
    fn compile(&mut self, ast: &Ast) -> Frag {
        match ast {
            Ast::Empty => Frag {
                start: self.code.len(),
                outs: Vec::new(),
            },
            Ast::Atom(atom) => {
                let inst = match atom {
                    Atom::Char(c) => Inst::Char(*c),
                    Atom::Any => Inst::Any,
                    Atom::Class { negated, ranges } => Inst::Class {
                        negated: *negated,
                        ranges: ranges.clone(),
                    },
                    Atom::AssertStart => Inst::AssertStart,
                    Atom::AssertEnd => Inst::AssertEnd,
                };
                let pc = self.code.len();
                self.code.push(inst);
                Frag {
                    start: pc,
                    outs: Vec::new(),
                }
            }
            Ast::Seq(items) => {
                let mut frag: Option<Frag> = None;
                for item in items {
                    let next = self.compile(item);
                    if let Some(prev) = frag.take() {
                        for (pc, field) in prev.outs {
                            patch(&mut self.code, pc, field, next.start);
                        }
                        frag = Some(Frag {
                            start: prev.start,
                            outs: next.outs,
                        });
                    } else {
                        frag = Some(next);
                    }
                }
                frag.unwrap_or(Frag {
                    start: self.code.len(),
                    outs: Vec::new(),
                })
            }
            Ast::Alt(branches) => {
                let start = self.code.len();
                let n = branches.len();
                let mut split_pcs = Vec::with_capacity(n.saturating_sub(1));
                let mut outs = Vec::new();
                let mut last_branch_start = start;
                for (i, branch) in branches.iter().enumerate() {
                    last_branch_start = self.code.len();
                    if i + 1 < n {
                        let sp = self.code.len();
                        self.code.push(Inst::Split(usize::MAX, usize::MAX));
                        split_pcs.push(sp);
                        let branch_start = self.code.len();
                        if let Inst::Split(first, _) = &mut self.code[sp] {
                            *first = branch_start;
                        }
                    }
                    let frag = self.compile(branch);
                    if i + 1 < n {
                        // This branch's internal jumps continue at the
                        // Jmp-over-rest instruction.
                        let jp = self.code.len();
                        for (pc, field) in &frag.outs {
                            patch(&mut self.code, *pc, *field, jp);
                        }
                        self.code.push(Inst::Jmp(usize::MAX));
                        outs.push((jp, 0));
                    } else {
                        outs.extend(frag.outs);
                    }
                }
                for (k, sp) in split_pcs.iter().enumerate() {
                    let target = if k + 1 < split_pcs.len() {
                        split_pcs[k + 1]
                    } else {
                        last_branch_start
                    };
                    if let Inst::Split(_, second) = &mut self.code[*sp] {
                        *second = target;
                    }
                }
                Frag { start, outs }
            }
            Ast::Repeat(node, min, max) => {
                // Mandatory copies chained in sequence.
                let mut frag = Frag {
                    start: self.code.len(),
                    outs: Vec::new(),
                };
                let mut emitted = 0u32;
                for _ in 0..*min {
                    let part = self.compile(node);
                    if emitted == 0 {
                        frag.start = part.start;
                    } else {
                        for (pc, field) in frag.outs.drain(..) {
                            patch(&mut self.code, pc, field, part.start);
                        }
                    }
                    frag.outs = part.outs;
                    emitted += 1;
                }
                if emitted == 0 {
                    frag.start = self.code.len();
                }
                match max {
                    Some(m) => {
                        // The mandatory chain continues at the first
                        // optional's Split (or the fragment end when there
                        // are no extras).
                        let extras = m.saturating_sub(*min);
                        if extras > 0 {
                            let tail_start = self.code.len();
                            for (pc, field) in frag.outs.drain(..) {
                                patch(&mut self.code, pc, field, tail_start);
                            }
                        }
                        // `max - min` optional copies; each is
                        // `Split(body, CONT)` with the body falling through
                        // to the next optional.
                        for k in 0..extras {
                            let sp = self.code.len();
                            self.code.push(Inst::Split(usize::MAX, usize::MAX));
                            let body_start = self.code.len();
                            if let Inst::Split(first, _) = &mut self.code[sp] {
                                *first = body_start;
                            }
                            frag.outs.push((sp, 1));
                            let part = self.compile(node);
                            if k + 1 < extras {
                                // Body's internal jumps land on the next
                                // optional's Split (the next emitted inst).
                                let next_pc = self.code.len();
                                for (pc, field) in part.outs {
                                    patch(&mut self.code, pc, field, next_pc);
                                }
                            } else {
                                frag.outs.extend(part.outs);
                            }
                        }
                    }
                    None => {
                        // Unbounded tail is a `*` loop appended after the
                        // mandatory copies (`a+`/`a{n,}` = copies then `a*`).
                        // The mandatory chain's continuation enters the loop.
                        let loop_start = self.code.len();
                        for (pc, field) in frag.outs.drain(..) {
                            patch(&mut self.code, pc, field, loop_start);
                        }
                        let sp = self.code.len();
                        self.code.push(Inst::Split(usize::MAX, usize::MAX));
                        let body_start = self.code.len();
                        if let Inst::Split(first, _) = &mut self.code[sp] {
                            *first = body_start;
                        }
                        frag.outs.push((sp, 1)); // loop exit = continuation
                        let part = self.compile(node);
                        // Body's internal jumps continue at the Jmp back.
                        let jp = self.code.len();
                        for (pc, field) in &part.outs {
                            patch(&mut self.code, *pc, *field, jp);
                        }
                        self.code.push(Inst::Jmp(loop_start));
                        if *min == 0 {
                            frag.start = loop_start;
                        }
                    }
                }
                frag
            }
        }
    }
}

fn patch(code: &mut [Inst], pc: usize, field: u8, target: usize) {
    match (&mut code[pc], field) {
        (Inst::Jmp(slot), 0) => *slot = target,
        (Inst::Split(_, second), 1) => *second = target,
        _ => {}
    }
}

/// `Matcher.find()` over the NFA: every input offset is a candidate start, so
/// a fresh start state is seeded alongside the states that already consumed
/// bytes. Anchors keep their meaning (`^` only accepts offset 0, `$` only the
/// end), which is exactly how a `filter.block` pattern with anchors behaves.
fn regex_search(prog: &[Inst], input: &[u8]) -> bool {
    let mut current = vec![false; prog.len()];
    current[0] = true;
    current = epsilon_closure(prog, current, 0, input.len());
    if accepts(prog, &current) {
        return true;
    }
    for (idx, &byte) in input.iter().enumerate() {
        let mut next = vec![false; prog.len()];
        // A new attempt may begin at the byte about to be consumed.
        next[0] = true;
        for (pc, inst) in prog.iter().enumerate() {
            if current[pc] && steps(inst, byte) && pc + 1 < prog.len() {
                next[pc + 1] = true;
            }
        }
        current = epsilon_closure(prog, next, idx + 1, input.len());
        if accepts(prog, &current) {
            return true;
        }
    }
    false
}

fn accepts(prog: &[Inst], states: &[bool]) -> bool {
    prog.iter()
        .enumerate()
        .any(|(pc, inst)| matches!(inst, Inst::Match) && states[pc])
}

fn steps(inst: &Inst, byte: u8) -> bool {
    match inst {
        Inst::Char(c) => *c == byte,
        Inst::Any => true,
        Inst::Class { negated, ranges } => class_contains(ranges, byte) != *negated,
        _ => false,
    }
}

/// Expand `states` through Jmp/Split/Assert epsilon edges. `pos` is the
/// input offset the states correspond to (0 before consuming, `len` after).
fn epsilon_closure(prog: &[Inst], states: Vec<bool>, pos: usize, len: usize) -> Vec<bool> {
    let mut out = states;
    let mut stack: Vec<usize> = (0..prog.len()).filter(|&pc| out[pc]).collect();
    while let Some(pc) = stack.pop() {
        let targets: [usize; 2] = match &prog[pc] {
            Inst::Jmp(target) => [*target, usize::MAX],
            Inst::Split(a, b) => [*a, *b],
            Inst::AssertStart if pos == 0 => [pc + 1, usize::MAX],
            Inst::AssertEnd if pos == len => [pc + 1, usize::MAX],
            _ => [usize::MAX, usize::MAX],
        };
        for &next in &targets {
            if next != usize::MAX && next < prog.len() && !out[next] {
                out[next] = true;
                stack.push(next);
            }
        }
    }
    out
}

fn class_contains(ranges: &[(u8, u8)], byte: u8) -> bool {
    ranges.iter().any(|&(lo, hi)| lo <= byte && byte <= hi)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_pack_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "megu-rp-test-{}-{}-{tag}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// Write a vanilla-shaped `pack.mcmeta`: `filter` is a **top-level**
    /// section (`MetadataSectionType.fromCodec("filter", ...)`), and its
    /// `block` member is a list of `{namespace, path}` patterns.
    fn write_mcmeta(root: &Path, block: &str) {
        write_file(
            root,
            "pack.mcmeta",
            format!(r#"{{"pack":{{"pack_format":34,"description":"test"}},"filter":{{"block":{block}}}}}"#)
                .as_bytes(),
        );
    }

    fn write_mcmeta_raw(root: &Path, text: &str) {
        write_file(root, "pack.mcmeta", text.as_bytes());
    }

    /// Minimal stored (method 0) ZIP writer — just enough to exercise the
    /// archive code path without a zip dependency.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name_b = name.as_bytes();
            let crc = megu_core::hash::crc32_ieee(data);
            let offset = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_b);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&0u16.to_le_bytes()); // method
            central.extend_from_slice(&0u16.to_le_bytes()); // mod time
            central.extend_from_slice(&0u16.to_le_bytes()); // mod date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk
            central.extend_from_slice(&0u16.to_le_bytes()); // internal
            central.extend_from_slice(&0u32.to_le_bytes()); // external
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_b);
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    #[test]
    fn higher_priority_pack_overrides_lower() {
        let high = temp_pack_dir("high");
        let low = temp_pack_dir("low");
        write_file(&high, "assets/minecraft/textures/block/stone.png", b"HIGH");
        write_file(&low, "assets/minecraft/textures/block/stone.png", b"LOW");
        write_file(&low, "assets/minecraft/textures/block/dirt.png", b"DIRT");

        let stack = ResourcePackStack::from_paths(&[high.clone(), low.clone()]).unwrap();
        let (winner, bytes) = stack
            .resolve_bytes("assets/minecraft/textures/block/stone.png")
            .expect("stone.png must resolve");
        assert!(winner.contains("high"), "winner was {winner}");
        assert_eq!(bytes, b"HIGH");
        let (winner, bytes) = stack
            .resolve_bytes("assets/minecraft/textures/block/dirt.png")
            .expect("dirt.png must resolve from the low pack");
        assert!(winner.contains("low"), "winner was {winner}");
        assert_eq!(bytes, b"DIRT");
        let _ = fs::remove_dir_all(&high);
        let _ = fs::remove_dir_all(&low);
    }

    #[test]
    fn zip_pack_layer_resolves_and_lists() {
        let dir = temp_pack_dir("ziproot");
        let zip_path = dir.join("overlay.zip");
        let blob = stored_zip(&[
            ("pack.mcmeta", br#"{"pack":{"pack_format":34,"description":"z"}}"#),
            ("assets/demo/textures/a.png", b"ZIPA"),
            ("assets/demo/textures/b.png", b"ZIPB"),
        ]);
        fs::write(&zip_path, blob).unwrap();

        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&zip_path)).unwrap();
        let (winner, bytes) = stack
            .resolve_bytes("assets/demo/textures/a.png")
            .expect("zip entry must resolve");
        assert!(winner.contains("overlay"), "winner was {winner}");
        assert_eq!(bytes, b"ZIPA");
        let names = stack.list_resources("assets/demo/textures");
        assert_eq!(
            names,
            vec![
                "assets/demo/textures/a.png".to_string(),
                "assets/demo/textures/b.png".to_string()
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_block_hides_lower_layer_paths() {
        let high = temp_pack_dir("filter-high");
        let low = temp_pack_dir("filter-low");
        // High pack filters minecraft:textures/** — it hides those paths in
        // every lower layer but keeps its own entries. Vanilla shape: a list
        // of {namespace, path} patterns under a top-level `filter` section.
        write_mcmeta(
            &high,
            r#"[{"namespace":"minecraft","path":"textures/.*"}]"#,
        );
        write_file(&high, "assets/minecraft/textures/block/own.png", b"OWN");
        write_file(&low, "assets/minecraft/textures/block/stolen.png", b"STOLEN");
        write_file(&low, "assets/minecraft/sounds/hit.ogg", b"OGG");

        let stack = ResourcePackStack::from_paths(&[high.clone(), low.clone()]).unwrap();
        // Hidden: low's minecraft:textures/** is filtered by the high pack.
        assert!(
            stack
                .resolve_bytes("assets/minecraft/textures/block/stolen.png")
                .is_none(),
            "filter.block must hide the lower layer's matching path"
        );
        // Unaffected: high's own texture still resolves to high.
        let (winner, _) = stack
            .resolve_bytes("assets/minecraft/textures/block/own.png")
            .unwrap();
        assert!(winner.contains("filter-high"));
        // Unaffected: non-matching path in the low pack still resolves.
        let (winner, bytes) = stack
            .resolve_bytes("assets/minecraft/sounds/hit.ogg")
            .unwrap();
        assert!(winner.contains("filter-low"));
        assert_eq!(bytes, b"OGG");
        // list_resources omits the hidden path.
        let names = stack.list_resources("assets/minecraft");
        assert!(names.contains(&"assets/minecraft/textures/block/own.png".to_string()));
        assert!(names.contains(&"assets/minecraft/sounds/hit.ogg".to_string()));
        assert!(!names.contains(&"assets/minecraft/textures/block/stolen.png".to_string()));
        let _ = fs::remove_dir_all(&high);
        let _ = fs::remove_dir_all(&low);
    }

    #[test]
    fn filter_block_regex_semantics() {
        // `Pattern.asPredicate` = `Matcher.find`: unanchored patterns may match
        // anywhere in the input (vanilla `ayx` bootstrap method #0).
        let re = compile_regex(r"textures/.*\.png").unwrap();
        assert!(re.is_match("block/textures/stone.png"));
        assert!(!re.is_match("textures/stone.txt"));
        // Anchors keep their meaning, so an anchored pattern still has to
        // cover the whole half.
        let re = compile_regex(r"^(textures|font)/.*\.png$").unwrap();
        assert!(re.is_match("textures/block/stone.png"));
        assert!(re.is_match("font/a.png"));
        assert!(!re.is_match("models/item/x.png"));
        assert!(!re.is_match("textures/block/stone.png.extra"));
        // Quantifiers.
        let re = compile_regex(r"a+b?c{2,3}").unwrap();
        assert!(re.is_match("aaabcc"));
        assert!(re.is_match("abccc"));
        assert!(!re.is_match("ac"));
        // Unanchored: "aaabccc" is found inside the longer input.
        assert!(re.is_match("aaabcccc"));
        // Escapes and classes.
        let re = compile_regex(r"\d\d/[a-z_]+").unwrap();
        assert!(re.is_match("12/abc_def"));
        assert!(!re.is_match("1a/abc"));
        // Rejected syntax fails closed at compile time.
        assert!(compile_regex("(").is_err());
        assert!(compile_regex("a{3,1}").is_err());
        assert!(compile_regex("[z-a]").is_err());
        assert!(compile_regex("(?=x)y").is_err());
    }

    /// Parse `pack.mcmeta` text through the production entry point.
    fn parse_meta(text: &str) -> (PackMeta, Vec<String>) {
        let mut warnings = Vec::new();
        let (meta, _) = parse_pack_mcmeta(text.as_bytes(), "test", &mut warnings);
        (meta, warnings)
    }

    #[test]
    fn filter_block_is_a_vanilla_pattern_list() {
        let high = temp_pack_dir("list-high");
        let low = temp_pack_dir("list-low");
        // Vanilla shape: top-level `filter` section, `block` a list.
        write_mcmeta(&high, r#"[{"namespace":"minecraft","path":"textures/.*"}]"#);
        write_mcmeta_raw(&low, r#"{"pack":{"pack_format":34}}"#);
        write_file(&high, "assets/minecraft/textures/block/own.png", b"OWN");
        write_file(
            &low,
            "assets/minecraft/textures/block/hidden.png",
            b"HIDDEN",
        );
        write_file(&low, "assets/other/textures/kept.png", b"KEPT");
        write_file(&low, "assets/minecraft/sounds/kept.ogg", b"OGG");

        let stack = ResourcePackStack::from_paths(&[high.clone(), low.clone()]).unwrap();
        assert!(
            stack.warnings().is_empty(),
            "vanilla-shaped metadata must not degrade: {:?}",
            stack.warnings()
        );
        assert_eq!(stack.meta(0).unwrap().block_filter_count, 2);
        // Namespace and path halves both match -> the lower copy is hidden.
        assert!(stack
            .resolve_bytes("assets/minecraft/textures/block/hidden.png")
            .is_none());
        // A pack's own entries are never hidden by its own filter.
        assert!(stack
            .resolve_bytes("assets/minecraft/textures/block/own.png")
            .is_some());
        // Only one half matches -> not hidden.
        assert!(stack
            .resolve_bytes("assets/other/textures/kept.png")
            .is_some());
        assert!(stack
            .resolve_bytes("assets/minecraft/sounds/kept.ogg")
            .is_some());
        let _ = fs::remove_dir_all(&high);
        let _ = fs::remove_dir_all(&low);
    }

    #[test]
    fn filter_block_halves_are_independent_any_matches() {
        // `ResourceFilterSection` asks two separate questions (`aud.a` /
        // `aud.b`, each its own `anyMatch`) and an absent half is the
        // always-true predicate (`ayx.<init>`), so a namespace-only rule plus
        // a path-only rule filters everything. Pinned so this is not
        // "corrected" into a per-pattern AND, which vanilla does not do.
        let mut warnings = Vec::new();
        let (meta, filter) = parse_pack_mcmeta(
            br#"{"pack":{"pack_format":34},"filter":{"block":[{"namespace":"minecraft"},{"path":"lang/.*"}]}}"#,
            "test",
            &mut warnings,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(meta.block_filter_count, 2);
        let filter = filter.expect("vanilla list must parse");
        assert!(filter.hides("minecraft", "lang/en_us.json"));
        assert!(filter.hides("anything", "nothing"));

        // A single object is not vanilla's shape: the section is dropped
        // observably instead of being half-applied.
        let mut warnings = Vec::new();
        let (_, filter) = parse_pack_mcmeta(
            br#"{"pack":{"pack_format":34},"filter":{"block":{"path":"lang/.*"}}}"#,
            "test",
            &mut warnings,
        );
        assert!(filter.is_none());
        assert!(
            warnings.iter().any(|w| w.contains("not a JSON array")),
            "{warnings:?}"
        );

        // One unusable pattern invalidates the list, like `Codec.list`.
        let mut warnings = Vec::new();
        let (_, filter) = parse_pack_mcmeta(
            br#"{"pack":{"pack_format":34},"filter":{"block":[{"path":"lang/.*"},{"path":"["}]}}"#,
            "test",
            &mut warnings,
        );
        assert!(filter.is_none());
        assert!(
            warnings.iter().any(|w| w.contains("regex rejected")),
            "{warnings:?}"
        );
    }

    #[test]
    fn overlays_layer_the_matching_format_above_the_pack() {
        let pack = temp_pack_dir("overlay-pack");
        write_mcmeta_raw(
            &pack,
            r#"{"pack":{"pack_format":34,"supported_formats":[32,34]},
                "overlays":{"entries":[
                    {"formats":[15,22],"directory":"old_assets"},
                    {"formats":{"min_inclusive":32,"max_inclusive":34},"directory":"new_assets"}
                ]}}"#,
        );
        write_file(&pack, "assets/demo/textures/a.png", b"BASE");
        write_file(&pack, "assets/demo/textures/base_only.png", b"BASE_ONLY");
        write_file(
            &pack,
            "old_assets/assets/demo/textures/a.png",
            b"OLD_OVERLAY",
        );
        write_file(&pack, "new_assets/assets/demo/textures/a.png", b"OVERLAY");

        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&pack)).unwrap();
        assert!(stack.warnings().is_empty(), "{:?}", stack.warnings());
        let meta = stack.meta(0).unwrap();
        assert_eq!(meta.overlays.len(), 2);
        assert_eq!(meta.compatibility, Some(PackCompatibility::Compatible));
        let applicable: Vec<&str> = meta
            .overlays
            .iter()
            .filter(|overlay| overlay.is_applicable(VANILLA_RESOURCE_PACK_FORMAT))
            .map(|overlay| overlay.directory.as_str())
            .collect();
        assert_eq!(applicable, vec!["new_assets"]);

        // The entry covering 34 overrides the pack root; [15, 22] does not.
        let (_, bytes) = stack.resolve_bytes("assets/demo/textures/a.png").unwrap();
        assert_eq!(bytes, b"OVERLAY");
        let (_, bytes) = stack
            .resolve_bytes("assets/demo/textures/base_only.png")
            .unwrap();
        assert_eq!(bytes, b"BASE_ONLY");
        // Both overlay directories stay addressable as ordinary pack paths,
        // exactly like vanilla's PathPackResources root.
        let (_, bytes) = stack
            .resolve_bytes("old_assets/assets/demo/textures/a.png")
            .unwrap();
        assert_eq!(bytes, b"OLD_OVERLAY");
        assert_eq!(
            stack.list_resources("assets/demo/textures"),
            vec![
                "assets/demo/textures/a.png".to_string(),
                "assets/demo/textures/base_only.png".to_string()
            ]
        );
        let _ = fs::remove_dir_all(&pack);
    }

    #[test]
    fn overlay_last_declared_entry_wins() {
        // `CompositePackResources` stores `reverse(overlays) + primary`, so the
        // last applicable entry is the highest-priority overlay.
        let pack = temp_pack_dir("overlay-order");
        write_mcmeta_raw(
            &pack,
            r#"{"pack":{"pack_format":34},"overlays":{"entries":[
                {"formats":34,"directory":"first"},
                {"formats":34,"directory":"second"}
            ]}}"#,
        );
        write_file(&pack, "assets/demo/x.txt", b"BASE");
        write_file(&pack, "first/assets/demo/x.txt", b"FIRST");
        write_file(&pack, "second/assets/demo/x.txt", b"SECOND");

        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&pack)).unwrap();
        let (_, bytes) = stack.resolve_bytes("assets/demo/x.txt").unwrap();
        assert_eq!(bytes, b"SECOND");
        let _ = fs::remove_dir_all(&pack);
    }

    #[test]
    fn overlay_entries_resolve_inside_archives() {
        let dir = temp_pack_dir("overlay-zip");
        let zip_path = dir.join("overlay.zip");
        let blob = stored_zip(&[
            (
                "pack.mcmeta",
                br#"{"pack":{"pack_format":34},"overlays":{"entries":[{"formats":34,"directory":"ov"}]}}"#,
            ),
            ("assets/demo/a.png", b"BASE"),
            ("assets/demo/only_base.png", b"ONLY"),
            ("ov/assets/demo/a.png", b"OVERLAY"),
        ]);
        fs::write(&zip_path, blob).unwrap();

        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&zip_path)).unwrap();
        assert!(stack.warnings().is_empty(), "{:?}", stack.warnings());
        let (_, bytes) = stack.resolve_bytes("assets/demo/a.png").unwrap();
        assert_eq!(bytes, b"OVERLAY");
        let (_, bytes) = stack.resolve_bytes("assets/demo/only_base.png").unwrap();
        assert_eq!(bytes, b"ONLY");
        assert_eq!(
            stack.list_resources("assets/demo"),
            vec![
                "assets/demo/a.png".to_string(),
                "assets/demo/only_base.png".to_string()
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlay_directory_traversal_is_rejected() {
        for bad in ["../evil", "..", ".", "/abs", "a/b", "with space", ""] {
            let text = format!(
                r#"{{"pack":{{"pack_format":34}},"overlays":{{"entries":[{{"formats":34,"directory":"{bad}"}}]}}}}"#
            );
            let (meta, warnings) = parse_meta(&text);
            assert!(
                meta.overlays.is_empty(),
                "directory {bad:?} must not be stored"
            );
            assert!(
                warnings
                    .iter()
                    .any(|w| w.contains("overlays.entries[0].directory")),
                "directory {bad:?} must be reported: {warnings:?}"
            );
        }

        // A pack with a hostile overlay still loads, just without overlays.
        let pack = temp_pack_dir("overlay-traversal");
        write_mcmeta_raw(
            &pack,
            r#"{"pack":{"pack_format":34},"overlays":{"entries":[{"formats":34,"directory":"../evil"}]}}"#,
        );
        write_file(&pack, "assets/demo/x.txt", b"BASE");
        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&pack)).unwrap();
        assert!(stack.meta(0).unwrap().overlays.is_empty());
        assert!(
            stack
                .warnings()
                .iter()
                .any(|w| w.contains("overlays.entries[0].directory")),
            "{:?}",
            stack.warnings()
        );
        let (_, bytes) = stack.resolve_bytes("assets/demo/x.txt").unwrap();
        assert_eq!(bytes, b"BASE");
        let _ = fs::remove_dir_all(&pack);
    }

    #[test]
    fn pack_compatibility_classifies_formats_against_vanilla_34() {
        assert_eq!(
            PackCompatibility::for_version((32, 34), VANILLA_RESOURCE_PACK_FORMAT),
            PackCompatibility::Compatible
        );
        assert_eq!(
            PackCompatibility::for_version((15, 22), VANILLA_RESOURCE_PACK_FORMAT),
            PackCompatibility::TooOld
        );
        assert_eq!(
            PackCompatibility::for_version((40, 44), VANILLA_RESOURCE_PACK_FORMAT),
            PackCompatibility::TooNew
        );
        assert!(PackCompatibility::Compatible.is_compatible());
        assert!(!PackCompatibility::TooNew.is_compatible());

        let cases: [(&str, PackCompatibility, (i64, i64)); 5] = [
            (
                r#"{"pack":{"pack_format":34}}"#,
                PackCompatibility::Compatible,
                (34, 34),
            ),
            (
                r#"{"pack":{"pack_format":34,"supported_formats":[32,34]}}"#,
                PackCompatibility::Compatible,
                (32, 34),
            ),
            (
                r#"{"pack":{"pack_format":34,"supported_formats":{"min_inclusive":32,"max_inclusive":34}}}"#,
                PackCompatibility::Compatible,
                (32, 34),
            ),
            (
                r#"{"pack":{"pack_format":15}}"#,
                PackCompatibility::TooOld,
                (15, 15),
            ),
            (
                r#"{"pack":{"pack_format":42}}"#,
                PackCompatibility::TooNew,
                (42, 42),
            ),
        ];
        for (text, compatibility, range) in cases {
            let (meta, warnings) = parse_meta(text);
            assert_eq!(meta.compatibility, Some(compatibility), "{text}");
            assert_eq!(meta.format_range, Some(range), "{text}");
            assert!(warnings.is_empty(), "{text}: {warnings:?}");
        }

        // The scalar form is a single-format range (ExtraCodecs range codec).
        let (meta, _) = parse_meta(r#"{"pack":{"pack_format":34,"supported_formats":34}}"#);
        assert_eq!(meta.format_range, Some((34, 34)));

        // No `pack` section -> unknown, never silently "compatible".
        let (meta, _) = parse_meta("{}");
        assert_eq!(meta.pack_format, None);
        assert_eq!(meta.compatibility, None);

        // `supported_formats` that excludes `pack_format` narrows to the
        // declared format with a warning (vanilla `Pack.rangeFor`).
        let (meta, warnings) =
            parse_meta(r#"{"pack":{"pack_format":15,"supported_formats":[32,34]}}"#);
        assert_eq!(meta.format_range, Some((15, 15)));
        assert_eq!(meta.compatibility, Some(PackCompatibility::TooOld));
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("does not cover pack_format")),
            "{warnings:?}"
        );

        // An inverted range is rejected rather than trusted.
        let (meta, warnings) =
            parse_meta(r#"{"pack":{"pack_format":34,"supported_formats":[34,32]}}"#);
        assert_eq!(meta.supported_formats, None);
        assert_eq!(meta.format_range, Some((34, 34)));
        assert!(
            warnings.iter().any(|w| w.contains("supported_formats")),
            "{warnings:?}"
        );

        // An incompatible pack still loads (vanilla marks, never drops) but the
        // divergence is reported where a caller can see it.
        let old = temp_pack_dir("compat-old");
        write_mcmeta_raw(&old, r#"{"pack":{"pack_format":15}}"#);
        write_file(&old, "assets/demo/x.txt", b"OLD");
        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&old)).unwrap();
        assert!(
            stack.warnings().iter().any(|w| w.contains("TOO_OLD")),
            "{:?}",
            stack.warnings()
        );
        assert!(stack.resolve_bytes("assets/demo/x.txt").is_some());
        let _ = fs::remove_dir_all(&old);
    }

    #[test]
    fn validate_sha1_accepts_and_rejects() {
        let data = b"pack bytes";
        let good = megu_core::crypto::sha1_hex(data);
        assert!(validate_sha1(data, &good));
        assert!(validate_sha1(data, &good.to_uppercase()));
        assert!(validate_sha1(data, "")); // no hash advertised
        // Tampered bytes fail.
        assert!(!validate_sha1(b"pack bytfs", &good));
        // Malformed digests fail closed.
        assert!(!validate_sha1(data, "zzzz"));
        assert!(!validate_sha1(data, &"a".repeat(39)));
        assert!(!validate_sha1(data, &"a".repeat(41)));
        assert!(is_sha1_hex(&good));
        assert!(!is_sha1_hex("not-hex-not-hex-not-hex-not-hex-1234"));
    }

    #[test]
    fn fingerprint_tracks_pack_content_changes() {
        let dir = temp_pack_dir("fingerprint");
        write_file(&dir, "assets/minecraft/textures/a.png", b"AAA");
        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&dir)).unwrap();
        let first = stack.fingerprint();
        assert_ne!(first, 0);

        // Rewriting a member with different bytes moves the fingerprint.
        write_file(&dir, "assets/minecraft/textures/a.png", b"BBB-DIFFERENT");
        let second = stack.fingerprint();
        assert_ne!(first, second, "content rewrite must move the fingerprint");

        // Adding a member moves it again — the same stack object observes
        // the change because fingerprints are computed live per call.
        write_file(&dir, "assets/minecraft/textures/b.png", b"B");
        let third = stack.fingerprint();
        assert_ne!(second, third, "member add must move the fingerprint");

        // A second layer joins the fold: order and membership both count.
        let other = temp_pack_dir("fingerprint-other");
        write_file(&other, "assets/minecraft/textures/c.png", b"C");
        let mut two = ResourcePackStack::from_paths(&[dir.clone(), other.clone()]).unwrap();
        let layered = two.fingerprint();
        assert_ne!(layered, third);
        two.insert_pack_at(0, &other).unwrap();
        assert_ne!(two.fingerprint(), layered, "layer insert must move it");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn unsafe_paths_never_resolve() {
        let dir = temp_pack_dir("unsafe");
        write_file(&dir, "assets/minecraft/textures/a.png", b"A");
        let stack = ResourcePackStack::from_paths(std::slice::from_ref(&dir)).unwrap();
        for bad in [
            "../escape.png",
            "assets/../escape.png",
            "/abs/path.png",
            "assets//double.png",
            "assets/minecraft/./a.png",
            "assets\\win.png",
            "C:/win.png",
            "",
        ] {
            assert!(
                stack.resolve_bytes(bad).is_none(),
                "unsafe path {bad:?} resolved"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
