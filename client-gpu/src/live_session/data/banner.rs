// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla fact tables loaded from the pinned extractor output.

use super::*;

/// `data/minecraft/tags/banner_pattern/` — the datapack root the loom's
/// `HolderSet.Named<BannerPattern>` tags live under inside the client JAR.
pub(in crate::live_session) const BANNER_PATTERN_TAG_ROOT: &str =
    "data/minecraft/tags/banner_pattern/";

/// Nested `#tag` expansion depth for banner-pattern tags — the same bound the
/// item-tag reader applies, so a cyclic pack tag cannot recurse forever.
pub(in crate::live_session) const MAX_BANNER_PATTERN_TAG_DEPTH: usize = 8;

/// The `minecraft:banner_pattern` tags a loom can offer, as
/// `tag path → member ids` in tag-file member order.
///
/// Vanilla owner: `LoomMenu.getSelectablePatterns` resolves the pattern stack's
/// `PROVIDES_BANNER_PATTERNS` tag through
/// `BuiltInRegistries.BANNER_PATTERN.getTag(...)` and offers the resulting
/// `HolderSet.Named` in the order its tag document lists the members. Megu
/// owner: this catalog, read from the resolved 1.21.1 client JAR — the same
/// `data/minecraft/tags/banner_pattern/` documents `src/datapack.rs` loads into
/// the server's registry — so the button index the client sends addresses the
/// pattern `src/menus_and_items.rs::live_loom_patterns` will pick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BannerPatternCatalog {
    pub(in crate::live_session) tags: BTreeMap<String, Vec<String>>,
    /// The archive the members were read from; `None` for a catalog that
    /// resolved no data path at all (as opposed to one that read a JAR
    /// carrying no `banner_pattern` tags).
    pub(in crate::live_session) source: Option<PathBuf>,
}

impl BannerPatternCatalog {
    /// The archive `tags` came from, or `None` when no client JAR resolved.
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// Whether any tag was read — `false` means the loom has no data path and
    /// must not silently pass as "vanilla offers nothing".
    pub fn is_loaded(&self) -> bool {
        !self.tags.is_empty()
    }

    /// Members of one tag path, in tag-file order, nested `#tag` entries
    /// expanded in place — `HolderSet.Named` resolves nested tags exactly this
    /// way, and `#minecraft:no_item_required` vs `#minecraft:pattern_item/x`
    /// are addressed by the same key.
    pub fn expanded_members(&self, tag: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut visited = BTreeSet::new();
        self.expand_tag(tag, 0, &mut visited, &mut out);
        out
    }

    pub(in crate::live_session) fn expand_tag(
        &self,
        tag: &str,
        depth: usize,
        visited: &mut BTreeSet<String>,
        out: &mut Vec<String>,
    ) {
        if depth > MAX_BANNER_PATTERN_TAG_DEPTH || !visited.insert(tag.to_owned()) {
            return;
        }
        let Some(members) = self.tags.get(tag) else {
            return;
        };
        for member in members {
            if let Some(nested) = member.strip_prefix('#') {
                self.expand_tag(registry_path(nested), depth + 1, visited, out);
            } else {
                out.push(member.clone());
            }
        }
    }
}

/// The `minecraft:banner_pattern` tags the loom offers, read once per resolved
/// client JAR and shared by `Arc`.
///
/// The read is bounded (`read_selected_entries` refuses unsafe member names and
/// caps the unpacked budget) and inflates only the tag documents, never the
/// whole archive.
pub fn banner_pattern_catalog(paths: &SessionPaths) -> Arc<BannerPatternCatalog> {
    type Cache = (Option<PathBuf>, Arc<BannerPatternCatalog>);
    static CACHE: OnceLock<std::sync::Mutex<Cache>> = OnceLock::new();
    let jar = crate::vanilla_bootstrap::VanillaAssetResolver::for_session(paths).resolve_jar();
    let mut cached = CACHE
        .get_or_init(|| std::sync::Mutex::new((None, Arc::default())))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if cached.0 != jar {
        cached.1 = Arc::new(load_banner_pattern_catalog(jar.as_deref()));
        cached.0 = jar;
    }
    Arc::clone(&cached.1)
}

/// Read every `data/minecraft/tags/banner_pattern/**/*.json` document out of
/// `jar`. A JAR that cannot be opened, or that carries no `banner_pattern`
/// tags, is reported and yields an empty catalog instead of a silent
/// "vanilla offers no patterns".
pub(in crate::live_session) fn load_banner_pattern_catalog(
    jar: Option<&Path>,
) -> BannerPatternCatalog {
    let (catalog, warning) = load_banner_pattern_catalog_with_warning(jar);
    if let Some(reason) = warning {
        note_missing_banner_pattern_data(&reason);
    }
    catalog
}

/// Core loader returning the parsed catalog plus any observable warning reason
/// for missing, unreadable, or malformed tag documents.
pub(in crate::live_session) fn load_banner_pattern_catalog_with_warning(
    jar: Option<&Path>,
) -> (BannerPatternCatalog, Option<String>) {
    let Some(jar) = jar else {
        return (
            BannerPatternCatalog::default(),
            Some("no 1.21.1 client JAR resolves for this session".to_owned()),
        );
    };
    let entries = match crate::vanilla_jar::read_selected_entries(jar, |name| {
        name.starts_with(BANNER_PATTERN_TAG_ROOT)
    }) {
        Ok((entries, _report)) => entries,
        Err(error) => {
            return (
                BannerPatternCatalog::default(),
                Some(format!("{}: {error}", jar.display())),
            );
        }
    };
    let (catalog, bad_entries) = parse_banner_pattern_entries(jar, &entries);
    let warning = if catalog.tags.is_empty() {
        Some(if bad_entries.is_empty() {
            format!(
                "{} carries no data/minecraft/tags/banner_pattern documents",
                jar.display()
            )
        } else {
            format!(
                "{} yielded no valid banner_pattern tags ({} malformed: {})",
                jar.display(),
                bad_entries.len(),
                bad_entries.join(", ")
            )
        })
    } else if !bad_entries.is_empty() {
        Some(format!(
            "{} skipped {} malformed banner_pattern tag(s): {}",
            jar.display(),
            bad_entries.len(),
            bad_entries.join(", ")
        ))
    } else {
        None
    };
    (catalog, warning)
}

/// Parse selected JAR entries into a catalog, collecting any malformed or
/// non-UTF-8 tag paths so callers report them instead of dropping them silently.
pub(in crate::live_session) fn parse_banner_pattern_entries(
    source: &Path,
    entries: &[crate::vanilla_jar::JarEntry],
) -> (BannerPatternCatalog, Vec<String>) {
    let mut catalog = BannerPatternCatalog {
        tags: BTreeMap::new(),
        source: Some(source.to_path_buf()),
    };
    let mut bad_entries = Vec::new();
    for entry in entries {
        let Some(path) = entry.name.strip_prefix(BANNER_PATTERN_TAG_ROOT) else {
            continue;
        };
        let Some(tag) = path.strip_suffix(".json") else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&entry.bytes) else {
            bad_entries.push(format!("{tag} (non-UTF-8)"));
            continue;
        };
        if let Some(members) = banner_pattern_tag_members(text) {
            catalog.tags.insert(tag.to_owned(), members);
        } else {
            bad_entries.push(format!("{tag} (invalid JSON)"));
        }
    }
    (catalog, bad_entries)
}

/// `values` of one tag document, namespaced and in document order. Both the
/// plain (`"minecraft:creeper"`) and the optional-entry
/// (`{"id": "minecraft:creeper", "required": false}`) grammar forms resolve.
pub(in crate::live_session) fn banner_pattern_tag_members(text: &str) -> Option<Vec<String>> {
    use megu_core::json::JsonValue;
    let JsonValue::Object(fields) = megu_core::json::parse_json(text).ok()? else {
        return None;
    };
    let values = fields
        .into_iter()
        .find_map(|(key, value)| match (key.as_str(), value) {
            ("values", JsonValue::Array(values)) => Some(values),
            _ => None,
        })?;
    Some(
        values
            .into_iter()
            .filter_map(|value| match value {
                JsonValue::String(name) => Some(name),
                JsonValue::Object(fields) => {
                    fields
                        .into_iter()
                        .find_map(|(key, value)| match (key.as_str(), value) {
                            ("id", JsonValue::String(name)) => Some(name),
                            _ => None,
                        })
                }
                _ => None,
            })
            .map(|name| namespaced_id(&name).into_owned())
            .collect(),
    )
}

/// One line per distinct reason when the loom has missing or malformed
/// banner-pattern data (a changed JAR error is still reported instead of being
/// swallowed by an earlier missing-JAR warning).
pub(in crate::live_session) fn note_missing_banner_pattern_data(reason: &str) {
    static LAST_REASON: OnceLock<std::sync::Mutex<Option<String>>> = OnceLock::new();
    let mut last = LAST_REASON
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if last.as_deref() == Some(reason) {
        return;
    }
    *last = Some(reason.to_owned());
    eprintln!(
        "megu-client: loom patterns: {reason}; the loom offers no shapes until a JAR with \
         data/minecraft/tags/banner_pattern is readable"
    );
}

/// `BannerPatternItem`'s `banner_pattern` tag path for one pattern item, i.e.
/// `minecraft:creeper_banner_pattern` → `pattern_item/creeper`.
///
/// DEBT (AGENTS.md exception, mirroring `src/workstations_and_mounts.rs`'s
/// `wm_pattern_item_name`): the item → tag edge is a constructor argument of
/// `BannerPatternItem` (the `PROVIDES_BANNER_PATTERNS` component), so no
/// datapack file carries it; the packs carry the tag's *members*. The vanilla
/// item ids spell the tag path, so the edge is the item id's own stem and the
/// missing extractor is a `provides_banner_patterns` column of
/// `assets/item_facts_1211.json`. A tag the catalog does not carry yields no
/// members, which is what keeps a non-pattern item out.
pub(in crate::live_session) fn loom_pattern_tag_for_item(item: &str) -> Option<String> {
    let stem = registry_path(item).strip_suffix("_banner_pattern")?;
    Some(format!("pattern_item/{stem}"))
}
