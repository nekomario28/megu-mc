// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure dependency ordering, JSON escaping, ZIP `.class` scanning, and report
//! types extracted from `src/live_mod_bridge/suite_runtime.rs`.

#[cfg(feature = "mod-suite")]
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "mod-suite")]
use mod_adapter_core::auto_adapter::{AdaptationTier, JarAdaptationResult};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::ecosystem_compat::{
    DualLoaderPlan, MissingDependencyPlan, ModDependencyKind, ModDependencyOrdering,
    ModEnvironment,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::mixin_lifter::LiftedBinding;

/// Protocol 767 Play-phase clientbound Custom Payload packet id — the
/// verified `proto/src/data_v767.rs` entry `(Play, Clientbound,
/// "custom_payload", 0x19)`.
pub const LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID: i64 = 0x19;

/// Feature-independent mirror of
/// `mod_adapter_core::world_extensions::ProgressionVerdict`, so
/// `live_check_progression_barrier` keeps one signature (and one return
/// type) with or without `mod-suite`.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveProgressionVerdict {
    /// No locked rule matched — the player may act freely.
    Allowed,
    /// A rule's advancement predicate is unmet; the area stays sealed.
    Locked {
        rule_id: String,
        missing_advancements: Vec<String>,
        block_break_blocked: bool,
        block_place_blocked: bool,
        effects: Vec<(String, u32, u8)>,
        periodic_damage: Option<(f32, u32)>,
    },
}

/// The bounded mod-facing explosion specification: `Level.explode` with the
/// blast's own argument shape, routed through the same owner vanilla TNT uses.
#[derive(Clone, Copy, Debug)]
pub struct LiveModExplosion {
    /// Raw dimension slot (`DimId::raw`).
    pub dim: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub power: f32,
    pub fire: bool,
    pub interaction: &'static str,
    pub owner: Option<i32>,
    pub direct: Option<i32>,
    pub damage_type: &'static str,
}

/// Filename-stem fallback for a JAR the adapter reported without a mod id:
/// the bare name lowercased.
#[cfg(feature = "mod-suite")]
pub fn live_mod_file_stem(file_name: &str) -> String {
    file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name)
        .to_lowercase()
}

/// Mod ids a native adapter installed beside this bridge owns, read from the
/// adapter's own declared block catalog rather than a privileged id list.
#[cfg(feature = "mod-suite")]
pub fn live_mod_flagship_ids() -> BTreeSet<String> {
    let mut namespaces = BTreeSet::new();
    for def in create_adapter::blockstates::core_create_block_defs() {
        if let Some((namespace, _)) = def.id.split_once(':') {
            namespaces.insert(namespace.to_string());
        }
    }
    namespaces
}

/// Startup classification report for one JAR in `mods/`.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
pub struct LiveModJarReport {
    pub file_name: String,
    pub mod_id: String,
    pub tier: AdaptationTier,
    pub diagnostic: String,
    pub classes_scanned: usize,
    pub mixin_sites: usize,
    pub skipped_client_mixins: usize,
}

#[cfg(feature = "mod-suite")]
impl LiveModJarReport {
    pub fn from_result(file_name: &str, result: &JarAdaptationResult, diagnostic: String) -> Self {
        let scan = result.mixin_scan.as_ref();
        Self {
            file_name: file_name.to_string(),
            mod_id: result
                .mod_id()
                .map_or_else(|| live_mod_file_stem(file_name), str::to_string),
            tier: result.tier,
            diagnostic,
            classes_scanned: scan.map_or(0, |s| s.classes_scanned),
            mixin_sites: scan.map_or(0, |s| s.sites.len()),
            skipped_client_mixins: scan.map_or(0, |s| s.skipped_client_mixins),
        }
    }
}

/// What was automatically onboarded from a JAR.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
pub struct AutoAdaptedModSummary {
    pub file_name: String,
    pub mod_id: String,
    pub tier: AdaptationTier,
    pub lifted_hooks: Vec<LiftedBinding>,
    pub cooking_recipes: usize,
    pub cutting_recipes: usize,
    pub tag_files: usize,
    pub tag_values: usize,
}

/// Deterministic topological load order for admitted mods in `plan`.
#[cfg(feature = "mod-suite")]
pub fn live_mod_mod_load_order(plan: &DualLoaderPlan) -> Vec<String> {
    let mut provider: BTreeMap<&str, &str> = BTreeMap::new();
    for planned in &plan.unified_mods {
        for declared in &planned.declared_mod_ids {
            provider
                .entry(declared.as_str())
                .or_insert(planned.mod_id.as_str());
        }
    }
    let mut graph: BTreeMap<String, BTreeSet<String>> = plan
        .unified_mods
        .iter()
        .map(|planned| (planned.mod_id.clone(), BTreeSet::new()))
        .collect();
    for planned in &plan.unified_mods {
        for dependency in &planned.dependencies {
            if dependency.condition.is_some()
                || dependency.kind == ModDependencyKind::Incompatible
                || dependency.side == ModEnvironment::Client
            {
                continue;
            }
            let Some(dependency_owner) = provider.get(dependency.mod_id.as_str()) else {
                continue;
            };
            let required = dependency.solver_required();
            match dependency.ordering {
                ModDependencyOrdering::Before => {
                    if let Some(edges) = graph.get_mut(*dependency_owner) {
                        edges.insert(planned.mod_id.clone());
                    }
                }
                ModDependencyOrdering::None if required => {
                    if let Some(edges) = graph.get_mut(*dependency_owner) {
                        edges.insert(planned.mod_id.clone());
                    }
                }
                ModDependencyOrdering::After => {
                    if let Some(edges) = graph.get_mut(&planned.mod_id) {
                        edges.insert((*dependency_owner).to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let mut indegree: BTreeMap<String, usize> = graph.keys().map(|id| (id.clone(), 0)).collect();
    for edges in graph.values() {
        for target in edges {
            if let Some(degree) = indegree.get_mut(target) {
                *degree += 1;
            }
        }
    }
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::with_capacity(indegree.len());
    while let Some(node) = ready.iter().next().cloned() {
        ready.remove(&node);
        for target in graph.get(&node).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(target) {
                *degree -= 1;
                if *degree == 0 {
                    ready.insert(target.clone());
                }
            }
        }
        order.push(node);
    }
    let mut cyclic: Vec<String> = indegree
        .into_iter()
        .filter(|(id, degree)| *degree > 0 && !order.contains(id))
        .map(|(id, _)| id)
        .collect();
    cyclic.sort();
    order.extend(cyclic);
    order
}

/// Adoption rank for one adapted JAR: its position in the dependency order,
/// then its own mod id.
#[cfg(feature = "mod-suite")]
pub fn live_mod_adoption_rank(
    result: Option<&JarAdaptationResult>,
    file_name: &str,
    positions: &BTreeMap<String, usize>,
) -> (usize, String) {
    let mod_id = result
        .and_then(JarAdaptationResult::mod_id)
        .map_or_else(|| live_mod_file_stem(file_name), str::to_string);
    let position = positions.get(&mod_id).copied().unwrap_or(positions.len());
    (position, mod_id)
}

#[cfg(feature = "mod-suite")]
pub fn live_loot_table_id_from_path(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 4 || parts[0] != "data" {
        return None;
    }
    if parts[2] != "loot_table" && parts[2] != "loot_tables" {
        return None;
    }
    let stem = parts[3..].join("/");
    let stem = stem.strip_suffix(".json")?;
    Some(format!("{}:{stem}", parts[1]))
}

#[cfg(feature = "mod-suite")]
pub fn live_namespaced_item_name(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    }
}

#[cfg(feature = "mod-suite")]
pub fn live_json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(feature = "mod-suite")]
pub fn live_missing_dependency_plan_json(report: &MissingDependencyPlan) -> String {
    fn strings(values: &[String]) -> String {
        format!(
            "[{}]",
            values
                .iter()
                .map(|v| live_json_escape(v))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    let missing = report
        .missing_required
        .iter()
        .map(|m| {
            format!(
                "{{\"mod_id\":{},\"required_mod_id\":{},\"version_range\":{}}}",
                live_json_escape(&m.mod_id),
                live_json_escape(&m.required_mod_id),
                m.version_range
                    .as_deref()
                    .map(live_json_escape)
                    .unwrap_or_else(|| "null".into())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"admitted\":{},\"missing_required\":[{}],\"client_only_skipped\":{},\"modrinth_candidates\":{}}}",
        strings(&report.admitted),
        missing,
        strings(&report.client_only_skipped),
        report.modrinth_candidates.len()
    )
}

/// Bounded ZIP central-directory reader for `.class` member bytes.
/// Accepts STORE and DEFLATE, checks size and CRC, and never executes classes.
#[cfg(feature = "mod-suite")]
pub fn live_mod_class_members(jar: &[u8]) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    const MAX_CLASSES: usize = 8192;
    const MAX_CLASS_BYTES: usize = 2 * 1024 * 1024;
    const MAX_TOTAL_CLASS_BYTES: usize = 64 * 1024 * 1024;

    let index = megu_core::zip_archive::ZipSliceIndex::open_filtered(jar, |name| {
        name.ends_with(".class")
    })
    .map_err(|_| "invalid zip archive")?;
    let mut decoded_total = 0usize;
    let mut classes = Vec::new();
    for meta in index.entries() {
        if meta.archive_id != 0 {
            continue;
        }
        if classes.len() >= MAX_CLASSES || meta.uncompressed_size > MAX_CLASS_BYTES as u64 {
            return Err("class count or size bound exceeded");
        }
        let decoded = index
            .read_entry(&meta.name, MAX_CLASS_BYTES)
            .map_err(|_| "invalid class zip member")?;
        decoded_total = decoded_total
            .checked_add(decoded.len())
            .ok_or("class total size overflow")?;
        if decoded.len() as u64 != meta.uncompressed_size || decoded_total > MAX_TOTAL_CLASS_BYTES {
            return Err("class expanded size mismatch or total bound exceeded");
        }
        if megu_core::hash::crc32_ieee(&decoded) != meta.crc32 {
            return Err("class crc mismatch");
        }
        classes.push((meta.name.clone(), decoded));
    }
    Ok(classes)
}

#[cfg(all(test, feature = "mod-suite"))]
mod tests {
    use super::*;

    #[test]
    fn loot_path_escape_and_file_stem_helpers() {
        assert_eq!(LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID, 0x19);
        assert_eq!(live_mod_file_stem("Example-Mod.JAR"), "example-mod");
        assert_eq!(
            live_loot_table_id_from_path("data/mymod/loot_table/chests/basic.json"),
            Some("mymod:chests/basic".to_string())
        );
        assert_eq!(
            live_loot_table_id_from_path("data/mymod/loot_tables/blocks/ore.json"),
            Some("mymod:blocks/ore".to_string())
        );
        assert_eq!(live_loot_table_id_from_path("assets/mymod/block.json"), None);
        assert_eq!(live_namespaced_item_name("wheat"), "minecraft:wheat");
        assert_eq!(live_namespaced_item_name("create:shaft"), "create:shaft");
        assert_eq!(live_json_escape("a\"b\n\t\\"), "\"a\\\"b\\n\\t\\\\\"");
        assert!(live_mod_class_members(b"not-a-zip").is_err());
    }
}
