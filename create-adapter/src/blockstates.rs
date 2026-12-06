// SPDX-License-Identifier: LGPL-3.0-or-later

//! Create 1.21.1 block catalog on top of [`mod_adapter_core::blockstates::BlockRegistry`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mod_adapter_core::blockstates::is_valid_resource_location;
use mod_adapter_core::data_loader::{parse_json, JsonValue, LoadedModData};

pub use mod_adapter_core::blockstates::{
    BlockDef, BlockRegistry, BlockStateEntry, PropertyDef, RegistryError, DEFAULT_BASE_STATE_ID,
};

/// Functional role of a Create block in the flagship native simulation adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateBlockRole {
    Shaft,
    Cogwheel,
    LargeCogwheel,
    Gearbox,
    Clutch,
    Gearshift,
    Generator { driven_rpm: i32 },
    StressConsumer,
    Belt,
    Transport,
    Processor,
    FluidPipe,
    FluidPump,
    FluidTank,
    ContraptionAnchor,
    Sensor,
    /// Inert addon block with no simulation behaviour (decorative blocks,
    /// buoyancy envelopes, control surfaces, ore/chest placeholders).
    Decorative,
}

/// Create-specialized block registry alias backed by the universal multi-property
/// `BlockRegistry` in `mod-adapter-core`.
pub type CreateBlockRegistry = BlockRegistry<CreateBlockRole>;

/// Legacy block ids accepted as aliases of the canonical Create catalog.
/// `create:mechanical_belt` predates real Create 6.x, which registers the
/// belt block as `create:belt`; legacy MCF1/MCF2 sidecars and callers
/// written against the old id keep resolving while `encode_canonical`
/// always emits the canonical id.
pub fn core_create_block_aliases() -> Vec<(String, String)> {
    vec![(
        "create:mechanical_belt".to_string(),
        "create:belt".to_string(),
    )]
}

/// Where one block of the authoritative modded table came from.
///
/// The table has exactly two sources and they are not interchangeable: the
/// mod JAR's own `assets/<namespace>/blockstates/<path>.json` declarations,
/// and the built-in Create catalog. The catalog arm is a *fallback* — it is
/// named, counted in [`RegistryProvenance::name_fallback_blocks`] and logged
/// by the live bridge, so a catalog-only block can never be mistaken for
/// something a JAR declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    /// Harvested from an admitted JAR's `assets/<ns>/blockstates/<path>.json`.
    JarBlockstates,
    /// No JAR declared the block; the built-in Create catalog supplied it.
    NameFallback,
}

impl Provenance {
    /// Whether the block's definition came from JAR data.
    pub fn is_jar(self) -> bool {
        matches!(self, Self::JarBlockstates)
    }
}

/// Aggregate provenance of one [`JarFirstRegistry`] — the observable half of
/// the fallback contract.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegistryProvenance {
    /// First state id the table owns.
    pub base_block_state_id: u32,
    /// Blocks in the table.
    pub total_blocks: usize,
    /// Expanded block states in the table.
    pub total_states: usize,
    /// Blocks an admitted JAR's blockstate table declared.
    pub jar_blockstate_blocks: usize,
    /// Blocks only the built-in catalog knows.
    pub name_fallback_blocks: usize,
    /// Whether the scan produced any `assets/**/blockstates/*.json` table at
    /// all. `false` means every block in the table is
    /// [`Provenance::NameFallback`].
    pub jar_blockstates_loaded: bool,
}

impl RegistryProvenance {
    /// One-line operator log / test-assertion string.
    pub fn summary(&self) -> String {
        format!(
            "{} blocks / {} states at base {} ({} JAR blockstate, {} name-fallback{})",
            self.total_blocks,
            self.total_states,
            self.base_block_state_id,
            self.jar_blockstate_blocks,
            self.name_fallback_blocks,
            if self.jar_blockstates_loaded {
                ""
            } else {
                "; no JAR blockstates loaded"
            }
        )
    }
}

/// One authoritative modded block table plus the provenance of every block in
/// it.
///
/// This is *the* table a modded server owns: `JarFirstRegistry::registry()` is
/// what the dense block registry (`BReg::extend_create_registry`) appends and
/// what the MRS1 plan is projected from, so a `namespace:path` has exactly one
/// state id on every consumer.
#[derive(Clone, Debug)]
pub struct JarFirstRegistry {
    registry: CreateBlockRegistry,
    provenance: BTreeMap<String, Provenance>,
    stats: RegistryProvenance,
}

impl JarFirstRegistry {
    /// The frozen block table.
    pub fn registry(&self) -> &CreateBlockRegistry {
        &self.registry
    }

    /// Consume the wrapper and hand the table over.
    pub fn into_registry(self) -> CreateBlockRegistry {
        self.registry
    }

    /// Provenance of one block id; `None` for ids the table does not hold.
    pub fn provenance_of(&self, block_id: &str) -> Option<Provenance> {
        self.provenance.get(block_id).copied()
    }

    /// Aggregate provenance counters.
    pub fn provenance(&self) -> RegistryProvenance {
        self.stats
    }

    /// [`RegistryProvenance::summary`] of this table.
    pub fn summary(&self) -> String {
        self.stats.summary()
    }
}

/// Build the one authoritative modded block table from `seed` plus every
/// `assets/<ns>/blockstates/*.json` table a JAR harvest produced.
///
/// `seed` is the built-in Create catalog while the flagship adapter is armed,
/// and empty when it is not (an unarmed Create adapter must not invent
/// `create:*` blocks). Seed blocks a JAR also declares take the JAR's exact
/// property names/values ([`merge_blockstate_table`] semantics); JAR-only ids
/// are appended with an inferred structural role and zero stress numbers, in
/// the deterministic `(namespace, path)` order [`BlockRegistry`] freezes.
pub fn create_jar_first_registry(
    base_state_id: u32,
    seed: &[BlockDef<CreateBlockRole>],
    blockstates: &BTreeMap<String, Vec<PropertyDef>>,
) -> Result<JarFirstRegistry, RegistryError> {
    let mut defs = seed.to_vec();
    let mut provenance: BTreeMap<String, Provenance> = defs
        .iter()
        .map(|def| (def.id.clone(), Provenance::NameFallback))
        .collect();
    let (_, declared) = merge_blockstates(&mut defs, blockstates, &mut provenance);
    let aliases: Vec<(String, String)> = core_create_block_aliases()
        .into_iter()
        .filter(|(_, canonical)| defs.iter().any(|def| def.id == *canonical))
        .collect();
    let registry = BlockRegistry::build_with_aliases(base_state_id, defs, &aliases)?;
    let mut jar_blockstate_blocks = 0usize;
    let mut name_fallback_blocks = 0usize;
    for def in registry.blocks() {
        if provenance
            .get(&def.id)
            .copied()
            .unwrap_or(Provenance::NameFallback)
            .is_jar()
        {
            jar_blockstate_blocks += 1;
        } else {
            name_fallback_blocks += 1;
        }
    }
    let stats = RegistryProvenance {
        base_block_state_id: registry.base_state_id(),
        total_blocks: registry.block_count(),
        total_states: registry.state_count(),
        jar_blockstate_blocks,
        name_fallback_blocks,
        jar_blockstates_loaded: declared > 0,
    };
    Ok(JarFirstRegistry {
        registry,
        provenance,
        stats,
    })
}

/// Build the default core Create 1.21.1 block catalog (31 blocks).
pub fn core_create_registry(base_state_id: u32) -> CreateBlockRegistry {
    BlockRegistry::build_with_aliases(
        base_state_id,
        core_create_block_defs(),
        &core_create_block_aliases(),
    )
    .expect("built-in Create catalog must be valid")
}

/// Build the core catalog with every `assets/*/blockstates/*.json` table
/// harvested from a loaded mod JAR ([`LoadedModData::blockstates`]) merged
/// on top: known catalog ids get the authoritative JAR property spelling,
/// unknown ids (the other ~600 Create blocks plus addon blocks) are
/// appended with an inferred role. This is the JAR-loaded counterpart of
/// [`core_create_registry`], and the production constructor of the one
/// authoritative modded table (see [`create_jar_first_registry`] for the
/// provenance-carrying form).
pub fn create_registry_with_mod_data(
    base_state_id: u32,
    data: &LoadedModData,
) -> Result<CreateBlockRegistry, RegistryError> {
    create_registry_with_blockstates(base_state_id, &data.blockstates)
}

/// [`create_registry_with_mod_data`] over a bare blockstate table — also
/// accepts [`crate::data_loader::LoadedCreateData::blockstates`].
pub fn create_registry_with_blockstates(
    base_state_id: u32,
    blockstates: &BTreeMap<String, Vec<PropertyDef>>,
) -> Result<CreateBlockRegistry, RegistryError> {
    create_jar_first_registry(base_state_id, &core_create_block_defs(), blockstates)
        .map(JarFirstRegistry::into_registry)
}

// ---------- JAR blockstates/*.json harvesting & expansion ----------

const MAX_BLOCKSTATE_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_WHEN_DEPTH: usize = 32;
const MAX_EXPANDED_COMBINATIONS: usize = 16_384;

/// Model-application keys inside a variant entry object; used to distinguish
/// a vanilla variant model object (`{"model": "...", "y": 90}`) from a
/// Forge/NeoForge nested property map (`{"x": {...}, "y": {...}, "z": {...}}`).
const VARIANT_MODEL_KEYS: &[&str] = &[
    "model",
    "x",
    "y",
    "z",
    "uvlock",
    "weight",
    "textures",
    "transform",
    "submodel",
    "custom",
];

/// The block id one `assets/<ns>/blockstates/<path>.json` archive member
/// declares, if any.
pub fn declared_blockstate_id(member: &str) -> Option<String> {
    let rest = member.strip_prefix("assets/")?;
    let stem = rest.strip_suffix(".json")?;
    let (namespace, path) = stem.split_once('/')?;
    if namespace.is_empty() {
        return None;
    }
    let block = path.strip_prefix("blockstates/")?;
    if block.is_empty() {
        return None;
    }
    let id = format!("{namespace}:{block}");
    is_valid_resource_location(&id).then_some(id)
}

/// Parse one `assets/<ns>/blockstates/<path>.json` payload into a deterministic
/// list of [`PropertyDef`]s (sorted by property name and value).
///
/// Covers:
/// - Vanilla `variants` selector keys (`"axis=x,powered=false"`, `"a|b"`, `""`,
///   `"normal"`),
/// - Forge/NeoForge nested property-map `variants` (`"axis": {"x": ..., "y": ...}`),
/// - `multipart[].when` clauses including nested `AND` / `OR` arrays, `"a|b"`
///   value unions, and JSON string / boolean / integer values,
/// - Automatic completion of single-sided boolean properties observed in
///   `multipart` conditions (e.g. `{"north": true}` expands to `["false", "true"]`).
///
/// Returns `None` only when the payload is not a valid blockstate JSON object.
pub fn parse_blockstate_json(bytes: &[u8]) -> Option<Vec<PropertyDef>> {
    let root = parse_json(bytes).ok()?;
    parse_blockstate_json_value(&root)
}

/// [`parse_blockstate_json`] over an already-parsed [`JsonValue`].
pub fn parse_blockstate_json_value(root: &JsonValue) -> Option<Vec<PropertyDef>> {
    let obj = root.as_object()?;
    let mut props: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut multipart_props: BTreeSet<String> = BTreeSet::new();
    let mut seen_form = false;

    if let Some(variants) = obj.get("variants").and_then(JsonValue::as_object) {
        seen_form = true;
        for (key, value) in variants {
            let trimmed = key.trim();
            if trimmed.is_empty() || trimmed == "normal" {
                continue;
            }
            if trimmed.contains('=') {
                record_selector_key(trimmed, &mut props);
            } else if let Some(sub_obj) = value.as_object() {
                // Nested Forge/NeoForge property map: `"axis": {"x": {...}, "y": {...}}`.
                if !sub_obj.is_empty() && !is_variant_model_object(sub_obj) {
                    for sub_key in sub_obj.keys() {
                        record_property_values(trimmed, sub_key, &mut props);
                    }
                }
            }
        }
    }

    if let Some(multipart) = obj.get("multipart").and_then(JsonValue::as_array) {
        seen_form = true;
        for part in multipart {
            if let Some(when) = part
                .as_object()
                .and_then(|o| o.get("when"))
                .and_then(JsonValue::as_object)
            {
                record_when_clause(when, &mut props, &mut multipart_props, 0);
            }
        }
    }

    if !seen_form {
        return None;
    }

    // In multipart blockstates (such as Create's `fluid_pipe`), boolean
    // properties frequently appear only on one side (`{"north": true}`) because
    // the `false` state simply omits that sub-model. Complete the boolean pair
    // so Cartesian state expansion matches the full blockstate space.
    for prop_name in &multipart_props {
        if let Some(values) = props.get_mut(prop_name) {
            if values.len() == 1 && (values.contains("true") || values.contains("false")) {
                values.insert("false".to_string());
                values.insert("true".to_string());
            }
        }
    }

    Some(
        props
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(name, values)| PropertyDef {
                name,
                values: values.into_iter().collect(),
            })
            .collect(),
    )
}

fn is_variant_model_object(obj: &BTreeMap<String, JsonValue>) -> bool {
    obj.iter().all(|(k, v)| {
        if !VARIANT_MODEL_KEYS.contains(&k.as_str()) {
            return false;
        }
        match k.as_str() {
            "x" | "y" | "z" | "weight" => matches!(v, JsonValue::Number(_)),
            "model" => matches!(v, JsonValue::String(_)),
            "uvlock" => matches!(v, JsonValue::Bool(_)),
            _ => true,
        }
    })
}

fn record_selector_key(key: &str, props: &mut BTreeMap<String, BTreeSet<String>>) {
    for pair in key.split(',') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        record_property_values(name.trim(), value.trim(), props);
    }
}

fn record_when_clause(
    when: &BTreeMap<String, JsonValue>,
    props: &mut BTreeMap<String, BTreeSet<String>>,
    multipart_props: &mut BTreeSet<String>,
    depth: usize,
) {
    if depth >= MAX_WHEN_DEPTH {
        return;
    }
    for (name, value) in when {
        if name == "OR" || name == "AND" {
            if let Some(sub_clauses) = value.as_array() {
                for sub in sub_clauses {
                    if let Some(sub_obj) = sub.as_object() {
                        record_when_clause(sub_obj, props, multipart_props, depth + 1);
                    }
                }
            }
            continue;
        }
        let prop_name = name.trim();
        if prop_name.is_empty() {
            continue;
        }
        match value {
            JsonValue::String(text) => {
                record_property_values(prop_name, text, props);
                multipart_props.insert(prop_name.to_string());
            }
            JsonValue::Bool(flag) => {
                record_property_values(prop_name, if *flag { "true" } else { "false" }, props);
                multipart_props.insert(prop_name.to_string());
            }
            JsonValue::Number(num) if num.is_finite() => {
                let text = if num.fract().abs() < f64::EPSILON
                    && *num >= i64::MIN as f64
                    && *num <= i64::MAX as f64
                {
                    format!("{}", *num as i64)
                } else {
                    num.to_string()
                };
                record_property_values(prop_name, &text, props);
                multipart_props.insert(prop_name.to_string());
            }
            _ => {}
        }
    }
}

fn record_property_values(
    name: &str,
    value: &str,
    props: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if name.is_empty() {
        return;
    }
    let entry = props.entry(name.to_string()).or_default();
    for v in value.split('|') {
        let v = v.trim();
        if !v.is_empty() {
            entry.insert(v.to_string());
        }
    }
}

fn merge_property_defs(existing: &mut Vec<PropertyDef>, incoming: Vec<PropertyDef>) {
    let mut merged: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for prop in existing.drain(..).chain(incoming) {
        let entry = merged.entry(prop.name).or_default();
        for val in prop.values {
            entry.insert(val);
        }
    }
    for (name, values) in merged {
        if !values.is_empty() {
            existing.push(PropertyDef {
                name,
                values: values.into_iter().collect(),
            });
        }
    }
}

/// Expand a block's [`PropertyDef`] list into all concrete `(property, value)`
/// combinations in deterministic Cartesian order. Returns `None` if any
/// property has no values or the Cartesian product exceeds
/// [`MAX_EXPANDED_COMBINATIONS`].
pub fn expand_property_combinations(
    properties: &[PropertyDef],
) -> Option<Vec<Vec<(String, String)>>> {
    let mut total = 1usize;
    for prop in properties {
        if prop.values.is_empty() {
            return None;
        }
        total = total.checked_mul(prop.values.len())?;
        if total > MAX_EXPANDED_COMBINATIONS {
            return None;
        }
    }
    let mut states: Vec<Vec<(String, String)>> = vec![Vec::with_capacity(properties.len())];
    for prop in properties {
        let mut next = Vec::with_capacity(states.len() * prop.values.len());
        for state in &states {
            for value in &prop.values {
                let mut extended = state.clone();
                extended.push((prop.name.clone(), value.clone()));
                next.push(extended);
            }
        }
        states = next;
    }
    Some(states)
}

/// Aggregate result of harvesting `assets/<ns>/blockstates/*.json` across a
/// directory of mod JARs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JarHarvestedBlockstates {
    /// Parsed blockstate property tables keyed by canonical `<ns>:<path>`.
    pub blockstates: BTreeMap<String, Vec<PropertyDef>>,
    /// Archives successfully indexed.
    pub jars_indexed: usize,
    /// Archives rejected as unreadable or malformed.
    pub jars_rejected: usize,
    /// Blockstate JSON entries that could not be parsed.
    pub malformed_entries: usize,
}

/// Harvest all `assets/<ns>/blockstates/*.json` tables from an in-memory JAR
/// (Stored or Deflate, including one level of nested Jar-in-Jar) using
/// [`parse_blockstate_json`].
pub fn harvest_blockstates_from_zip(
    zip_bytes: &[u8],
) -> Result<BTreeMap<String, Vec<PropertyDef>>, megu_core::zip_archive::ZipError> {
    let index = megu_core::zip_archive::ZipSliceIndex::open_filtered(zip_bytes, |member| {
        declared_blockstate_id(member).is_some()
    })?;
    let mut out: BTreeMap<String, Vec<PropertyDef>> = BTreeMap::new();
    for entry in index.entries() {
        let Some(block_id) = declared_blockstate_id(&entry.name) else {
            continue;
        };
        let Ok(payload) = index.read_entry(&entry.name, MAX_BLOCKSTATE_JSON_BYTES) else {
            continue;
        };
        let Some(props) = parse_blockstate_json(&payload) else {
            continue;
        };
        out.entry(block_id)
            .and_modify(|existing| merge_property_defs(existing, props.clone()))
            .or_insert(props);
    }
    Ok(out)
}

/// Harvest all `assets/<ns>/blockstates/*.json` tables from every `.jar` file
/// in `dir` in deterministic filename order.
pub fn harvest_blockstates_from_dir(dir: &Path) -> JarHarvestedBlockstates {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return JarHarvestedBlockstates::default();
    };
    let mut jars: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        })
        .collect();
    jars.sort();

    let mut harvested = JarHarvestedBlockstates::default();
    for jar in &jars {
        let Ok(index) = megu_core::zip_archive::LazyZipIndex::open_filtered(jar, |member| {
            declared_blockstate_id(member).is_some()
        }) else {
            harvested.jars_rejected += 1;
            continue;
        };
        harvested.jars_indexed += 1;
        for entry in index.entries() {
            let Some(block_id) = declared_blockstate_id(&entry.name) else {
                continue;
            };
            let Ok(payload) = index.read_entry(&entry.name, MAX_BLOCKSTATE_JSON_BYTES) else {
                harvested.malformed_entries += 1;
                continue;
            };
            let Some(props) = parse_blockstate_json(&payload) else {
                harvested.malformed_entries += 1;
                continue;
            };
            harvested
                .blockstates
                .entry(block_id)
                .and_modify(|existing| merge_property_defs(existing, props.clone()))
                .or_insert(props);
        }
    }
    harvested
}

// ---------- the modded item table ----------
//
// Item ids are the second half of the modded registry. Every registered block
// that ships a `BlockItem` owns the item of its own id, and a JAR can declare
// items that place nothing (`create:wrench`, processed materials). Both facts
// are JAR facts: the block in `assets/<ns>/blockstates/**`, the item in
// `assets/<ns>/models/item/**` or `assets/<ns>/items/**`. The table below is
// therefore a projection of JAR data — never a hand-written list — and the
// built-in catalog survives only as the declared, counted
// [`ItemProvenance::NameFallback`] arm that answers when the JAR side does not
// describe the table itself.

/// The item ids the JARs in one directory declare through their
/// `assets/<ns>/models/item/**` and `assets/<ns>/items/**` tables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JarDeclaredItems {
    /// Declared item ids, deduplicated across JARs and their nested JARs.
    pub items: BTreeSet<String>,
    /// Archives whose central directory was indexed.
    pub jars_indexed: usize,
    /// Archives the index refused (unreadable or malformed). Counted, never
    /// silently dropped: a JAR that cannot be indexed is a visible gap in the
    /// item table, not an empty one.
    pub jars_rejected: usize,
}

/// The item id one `assets/...` archive member declares, if any.
///
/// This is the predicate `mod_adapter_core::auto_adapter`'s
/// `ModDataBundle::items` applies to an archive member, verbatim:
/// `assets/<ns>/models/item/<path>.json` and `assets/<ns>/items/<path>.json`
/// declare an item (nested `<path>` allowed), `assets/<ns>/models/block/...`
/// does not, and an id that is not a legal resource location is not an item.
/// Keeping the two extractions identical is what lets the item table and the
/// `MRS1` plan name the same items.
fn declared_item_id(member: &str) -> Option<String> {
    let rest = member.strip_prefix("assets/")?;
    let stem = rest.strip_suffix(".json")?;
    let (namespace, path) = stem.split_once('/')?;
    if namespace.is_empty() {
        return None;
    }
    let item = match path.split_once('/')?.0 {
        "models" => path.strip_prefix("models/item/")?,
        "items" => path.strip_prefix("items/")?,
        _ => return None,
    };
    if item.is_empty() {
        return None;
    }
    let id = format!("{namespace}:{item}");
    is_valid_resource_location(&id).then_some(id)
}

/// Every item id the JARs in `dir` declare — see [`JarDeclaredItems`].
///
/// Reads each archive's central directory only
/// ([`megu_core::zip_archive::LazyZipIndex::open_filtered`]), so the scan costs
/// one index per JAR and inflates no member. A directory that does not exist
/// answers an empty set: an operator with no `mods/` directory has no modded
/// items, and that is a correct answer rather than a fallback.
pub fn jar_declared_items(dir: &Path) -> JarDeclaredItems {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return JarDeclaredItems::default();
    };
    let mut jars: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        })
        .collect();
    // Deterministic archive order: the id set is a `BTreeSet`, but the
    // rejection counter must not depend on `read_dir` order either.
    jars.sort();
    let mut declared = JarDeclaredItems::default();
    for jar in &jars {
        let Ok(index) = megu_core::zip_archive::LazyZipIndex::open_filtered(jar, |member| {
            declared_item_id(member).is_some()
        }) else {
            declared.jars_rejected += 1;
            continue;
        };
        declared.jars_indexed += 1;
        for entry in index.entries() {
            if let Some(id) = declared_item_id(&entry.name) {
                declared.items.insert(id);
            }
        }
    }
    declared
}

/// Where one item of the modded item table came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemProvenance {
    /// The item is a registered block: `<ns>:<path>` places the block of the
    /// same id, harvested from `assets/<ns>/blockstates/**`.
    JarBlockItem,
    /// A JAR declares `assets/<ns>/models/item/<path>.json` (or
    /// `assets/<ns>/items/<path>.json`) for an id no block of that name owns.
    JarItemModel,
    /// A declared legacy alias of a block (`create:mechanical_belt` →
    /// `create:belt`), see [`core_create_block_aliases`].
    BlockAlias,
    /// No JAR declared the item; the built-in Create catalog supplied it.
    NameFallback,
}

impl ItemProvenance {
    /// Whether the item's definition came from JAR data.
    pub fn is_jar(self) -> bool {
        !matches!(self, Self::NameFallback)
    }
}

/// Aggregate provenance of one [`JarFirstItemRegistry`] — the observable half
/// of the item table's fallback contract.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemRegistryProvenance {
    /// Items in the table.
    pub total_items: usize,
    /// Items that are registered blocks.
    pub jar_block_items: usize,
    /// Items a JAR's `models/item`/`items` table declares and no block owns.
    pub jar_item_models: usize,
    /// Items that only a block alias declares.
    pub alias_items: usize,
    /// Items only the built-in catalog knows.
    pub name_fallback_items: usize,
    /// Archives the item scan indexed.
    pub jars_indexed: usize,
    /// Archives the item scan refused.
    pub jars_rejected: usize,
    /// Whether any JAR contributed an item. `false` means the whole table is
    /// [`ItemProvenance::NameFallback`].
    pub jar_items_loaded: bool,
}

impl ItemRegistryProvenance {
    /// One-line operator log / test-assertion string.
    pub fn summary(&self) -> String {
        format!(
            "{} items ({} JAR block, {} JAR item model, {} alias, {} NameFallback; \
             {} JARs indexed, {} rejected{})",
            self.total_items,
            self.jar_block_items,
            self.jar_item_models,
            self.alias_items,
            self.name_fallback_items,
            self.jars_indexed,
            self.jars_rejected,
            if self.jar_items_loaded {
                ""
            } else {
                "; no JAR-declared items"
            }
        )
    }
}

/// The modded item table plus the provenance of every item in it.
///
/// Entries are sorted by item id, so `LIVE_CREATE_ITEM_BASE + index` is a
/// deterministic item id for a given JAR set and the same on every consumer.
#[derive(Clone, Debug)]
pub struct JarFirstItemRegistry {
    entries: Vec<(String, Option<String>)>,
    provenance: BTreeMap<String, ItemProvenance>,
    stats: ItemRegistryProvenance,
}

impl JarFirstItemRegistry {
    /// The frozen `(item id, placed block id)` table, sorted by item id.
    pub fn entries(&self) -> &[(String, Option<String>)] {
        &self.entries
    }

    /// Provenance of one item id; `None` for ids the table does not hold.
    pub fn provenance_of(&self, item_id: &str) -> Option<ItemProvenance> {
        self.provenance.get(item_id).copied()
    }

    /// Aggregate provenance counters.
    pub fn provenance(&self) -> ItemRegistryProvenance {
        self.stats
    }

    /// [`ItemRegistryProvenance::summary`] of this table.
    pub fn summary(&self) -> String {
        self.stats.summary()
    }
}

/// Build the one authoritative modded item table from the JAR facts — see the
/// module-level item-table note.
///
/// `jar_blocks` is the JAR-first block table the `MEGU_MODS_DIR` scan published
/// ([`create_jar_first_registry`]); `jar_items` is what
/// [`jar_declared_items`] read from the same JARs. Every published block
/// contributes its own [`ItemProvenance::JarBlockItem`], every declared item no
/// block owns contributes a [`ItemProvenance::JarItemModel`] that places
/// nothing, and a declared alias contributes the block it names.
///
/// The whole built-in catalog — its block items and
/// [`core_create_item_only_defs`] — participates only when the JAR side does not
/// describe the table: no declared item (`jar_items` empty), or no published
/// block table (`jar_blocks` `None`). The normal production shape — a mounted
/// JAR set that declares both — therefore never reaches it, and a `create:*`
/// item a JAR declares keeps [`ItemProvenance::JarBlockItem`] /
/// [`ItemProvenance::JarItemModel`] rather than the catalog verdict. Every
/// catalog entry is counted as [`ItemProvenance::NameFallback`] and the caller
/// logs the table once, so a catalog-derived id can never be presented as JAR
/// knowledge.
pub fn create_jar_first_item_table(
    jar_blocks: Option<&CreateBlockRegistry>,
    jar_items: &JarDeclaredItems,
) -> JarFirstItemRegistry {
    let mut entries: BTreeMap<String, (Option<String>, ItemProvenance)> = BTreeMap::new();
    match jar_blocks {
        Some(registry) => {
            for def in registry.blocks() {
                entries.insert(
                    def.id.clone(),
                    (Some(def.id.clone()), ItemProvenance::JarBlockItem),
                );
            }
        }
        None => {
            for def in core_create_block_defs() {
                entries.insert(
                    def.id.clone(),
                    (Some(def.id.clone()), ItemProvenance::NameFallback),
                );
            }
        }
    }
    for item in &jar_items.items {
        if entries.contains_key(item) {
            // A declared block owns the `BlockItem` of its own id, so the
            // `JarBlockItem` verdict stands.
            continue;
        }
        entries.insert(item.clone(), (None, ItemProvenance::JarItemModel));
    }
    for (alias, canonical) in core_create_block_aliases() {
        if entries.contains_key(&alias) {
            continue;
        }
        if entries
            .get(&canonical)
            .is_some_and(|(block, _)| block.is_some())
        {
            entries.insert(alias, (Some(canonical), ItemProvenance::BlockAlias));
        }
    }
    // The catalog arm answers only when the JAR side does not describe the
    // table: no declared item, or no published block table. It must never add
    // a `create:*` item the mounted JARs did describe.
    if jar_items.items.is_empty() || jar_blocks.is_none() {
        for (item, placed) in core_create_item_only_defs() {
            if entries.contains_key(&item) {
                continue;
            }
            entries.insert(item, (placed, ItemProvenance::NameFallback));
        }
    }

    let mut stats = ItemRegistryProvenance {
        jars_indexed: jar_items.jars_indexed,
        jars_rejected: jar_items.jars_rejected,
        total_items: entries.len(),
        ..ItemRegistryProvenance::default()
    };
    let mut provenance = BTreeMap::new();
    let mut table = Vec::with_capacity(entries.len());
    for (item, (placed, source)) in entries {
        match source {
            ItemProvenance::JarBlockItem => stats.jar_block_items += 1,
            ItemProvenance::JarItemModel => stats.jar_item_models += 1,
            ItemProvenance::BlockAlias => stats.alias_items += 1,
            ItemProvenance::NameFallback => stats.name_fallback_items += 1,
        }
        provenance.insert(item.clone(), source);
        table.push((item, placed));
    }
    stats.jar_items_loaded = stats.jar_block_items > 0 || stats.jar_item_models > 0;
    JarFirstItemRegistry {
        entries: table,
        provenance,
        stats,
    }
}

/// Items the built-in Create catalog knows that no block of the same id
/// places, and that only the [`ItemProvenance::NameFallback`] arm can supply.
///
/// # Structural exemption (AGENTS.md "Data-driven vanilla parity")
///
/// This is not a Vanilla fact and not a second copy of a loaded artifact: it is
/// the mod-catalogue arm of the flagship adapter's `NameFallback` seed, and it
/// lives in `create-adapter` — the crate `tools/hardcode_guard_audit.py` keeps
/// outside `SCANNED_PREFIXES` precisely because an adapter may name the mods it
/// adapts (`tools/hardcode_guard_audit.py:206-224`). The list is consulted only
/// after the JAR-declared tables ([`create_jar_first_item_table`]), is counted in
/// [`ItemRegistryProvenance::name_fallback_items`] and is logged by the live
/// bridge when it is used, so a session with an admitted Create JAR never
/// reaches it: Create 6.x ships `assets/create/models/item/<path>.json` for
/// every id below.
///
/// The structural reason it cannot be deleted yet: dropping the arm would leave
/// an offline session (`MEGU_ENABLE_CREATE=1`, no `MEGU_MODS_DIR`) without a
/// wrench or a processed material, and the wrench-use seam in
/// `src/live_mod_bridge.rs` plus the `/give` resolver both read item ids from
/// this table. Deleting the arm needs `MEGU_MODS_DIR` to be the only supported
/// arm, which is that seam's decision, not this table's.
fn core_create_item_only_defs() -> Vec<(String, Option<String>)> {
    let mut items: Vec<(String, Option<String>)> = Vec::new();
    // The wrench is a tool: it never places a block.
    items.push(("create:wrench".to_string(), None));
    // Processed material items: press/mixer outputs and mixing inputs. They
    // never place a block either.
    for item in [
        "create:andesite_alloy",
        "create:brass_ingot",
        "create:brass_sheet",
        "create:copper_sheet",
        "create:gold_sheet",
        "create:iron_sheet",
        "create:zinc_ingot",
    ] {
        items.push((item.to_string(), None));
    }
    items
}

/// Merge JAR-harvested blockstate property tables into `defs`. Blocks
/// already in the catalog keep their role and stress factors but take the
/// JAR's exact property names/values; unknown ids are appended via
/// [`jar_block_profile`]. Returns the number of defs appended.
pub fn merge_blockstate_table(
    defs: &mut Vec<BlockDef<CreateBlockRole>>,
    blockstates: &BTreeMap<String, Vec<PropertyDef>>,
) -> usize {
    merge_blockstates(defs, blockstates, &mut BTreeMap::new()).0
}

/// The work of [`merge_blockstate_table`], additionally recording which ids a
/// JAR declared as [`Provenance::JarBlockstates`] in `provenance`. Returns
/// `(appended, declared)`.
fn merge_blockstates(
    defs: &mut Vec<BlockDef<CreateBlockRole>>,
    blockstates: &BTreeMap<String, Vec<PropertyDef>>,
    provenance: &mut BTreeMap<String, Provenance>,
) -> (usize, usize) {
    let mut added = 0usize;
    let mut declared = 0usize;
    for (id, properties) in blockstates {
        if !mod_adapter_core::blockstates::is_valid_resource_location(id) {
            continue;
        }
        declared += 1;
        provenance.insert(id.clone(), Provenance::JarBlockstates);
        if let Some(def) = defs.iter_mut().find(|def| def.id == *id) {
            def.properties = properties.clone();
            continue;
        }
        let (role, load_factor, capacity_factor) = jar_block_profile(id);
        defs.push(BlockDef {
            id: id.clone(),
            properties: properties.clone(),
            load_factor,
            capacity_factor,
            role,
        });
        added += 1;
    }
    (added, declared)
}

/// Merge every blockstate table in a [`LoadedModData`] JAR scan into `defs`
/// — see [`merge_blockstate_table`].
pub fn merge_blockstates_from_mod_data(
    defs: &mut Vec<BlockDef<CreateBlockRole>>,
    data: &LoadedModData,
) -> usize {
    merge_blockstate_table(defs, &data.blockstates)
}

/// Role and stress factors for a block that exists only in JAR blockstate
/// data. Exact `create:*` ids reuse the verified Create 6.0.x `AllBlocks`
/// constants; other namespaces get structural roles with zero stress so an
/// addon shaft still transmits rotation without inventing balance numbers.
/// Returns `(role, load_factor, capacity_factor)`.
fn jar_block_profile(id: &str) -> (CreateBlockRole, f64, f64) {
    let path = id.rsplit(':').next().unwrap_or(id);
    if let Some(suffix) = id.strip_prefix("create:") {
        match suffix {
            // Verified AllBlocks constants: SU per RPM of stress capacity
            // and the generated speed in RPM.
            "water_wheel" => return (CreateBlockRole::Generator { driven_rpm: 8 }, 0.0, 32.0),
            "large_water_wheel" => {
                return (CreateBlockRole::Generator { driven_rpm: 4 }, 0.0, 128.0)
            }
            "windmill_bearing" => {
                return (CreateBlockRole::Generator { driven_rpm: 16 }, 0.0, 512.0)
            }
            "steam_engine" => return (CreateBlockRole::Generator { driven_rpm: 64 }, 0.0, 1024.0),
            "hand_crank" => return (CreateBlockRole::Generator { driven_rpm: 32 }, 0.0, 8.0),
            "creative_motor" => {
                return (CreateBlockRole::Generator { driven_rpm: 256 }, 0.0, 16384.0)
            }
            "mechanical_press" => return (CreateBlockRole::Processor, 8.0, 0.0),
            "mechanical_mixer" => return (CreateBlockRole::Processor, 4.0, 0.0),
            "millstone" => return (CreateBlockRole::Processor, 4.0, 0.0),
            "mechanical_pump" => return (CreateBlockRole::FluidPump, 4.0, 0.0),
            "mechanical_bearing" => return (CreateBlockRole::ContraptionAnchor, 4.0, 0.0),
            "crushing_wheel" => return (CreateBlockRole::Processor, 8.0, 0.0),
            "weighted_ejector" => return (CreateBlockRole::Processor, 2.0, 0.0),
            "mechanical_crafter" => return (CreateBlockRole::Processor, 2.0, 0.0),
            "mechanical_arm" => return (CreateBlockRole::Processor, 2.0, 0.0),
            "encased_fan" => return (CreateBlockRole::Processor, 2.0, 0.0),
            "deployer" | "mechanical_drill" | "mechanical_saw" => {
                return (CreateBlockRole::Processor, 4.0, 0.0)
            }
            "rope_pulley" | "hose_pulley" | "elevator_pulley" => {
                return (CreateBlockRole::StressConsumer, 4.0, 0.0)
            }
            "turntable" => return (CreateBlockRole::ContraptionAnchor, 4.0, 0.0),
            "belt" => return (CreateBlockRole::Belt, 1.0, 0.0),
            "depot" | "chute" | "smart_chute" | "andesite_funnel" | "brass_funnel"
            | "andesite_belt_funnel" | "brass_belt_funnel" => {
                return (CreateBlockRole::Transport, 0.0, 0.0)
            }
            "fluid_pipe" | "encased_fluid_pipe" => {
                return (CreateBlockRole::FluidPipe, 0.0, 0.0)
            }
            "fluid_tank" => return (CreateBlockRole::FluidTank, 0.0, 0.0),
            "basin" | "spout" => return (CreateBlockRole::Processor, 0.0, 0.0),
            "stressometer" => return (CreateBlockRole::Sensor, 0.0, 0.0),
            _ => {}
        }
        // Remaining `create:*` ids: kinetic passives by name, then inert.
        let role = match path {
            "shaft" | "powered_shaft" | "andesite_encased_shaft" | "brass_encased_shaft"
            | "metal_girder_encased_shaft" => CreateBlockRole::Shaft,
            "cogwheel" | "andesite_encased_cogwheel" | "brass_encased_cogwheel" => {
                CreateBlockRole::Cogwheel
            }
            "large_cogwheel" | "andesite_encased_large_cogwheel"
            | "brass_encased_large_cogwheel" => CreateBlockRole::LargeCogwheel,
            "gearbox" => CreateBlockRole::Gearbox,
            "clutch" => CreateBlockRole::Clutch,
            "gearshift" | "adjustable_chain_gearshift" | "sequenced_gearshift" => {
                CreateBlockRole::Gearshift
            }
            _ => CreateBlockRole::Decorative,
        };
        return (role, 0.0, 0.0);
    }
    // Addon/other namespaces: structural roles only, never stress numbers.
    let role = if path.contains("water_wheel") {
        CreateBlockRole::Generator { driven_rpm: 8 }
    } else if path.contains("large_cogwheel") {
        CreateBlockRole::LargeCogwheel
    } else if path.contains("cogwheel") {
        CreateBlockRole::Cogwheel
    } else if path.contains("gearbox") {
        CreateBlockRole::Gearbox
    } else if path.contains("clutch") {
        CreateBlockRole::Clutch
    } else if path.contains("gearshift") {
        CreateBlockRole::Gearshift
    } else if path.contains("shaft") {
        CreateBlockRole::Shaft
    } else if path == "belt" || path.ends_with("_belt") {
        CreateBlockRole::Belt
    } else if path.contains("funnel") || path == "depot" || path == "chute" {
        CreateBlockRole::Transport
    } else if path.contains("fluid_pipe") {
        CreateBlockRole::FluidPipe
    } else if path.contains("fluid_tank") || path.contains("_tank") {
        CreateBlockRole::FluidTank
    } else if path.contains("pump") {
        CreateBlockRole::FluidPump
    } else {
        CreateBlockRole::Decorative
    };
    (role, 0.0, 0.0)
}

/// Built-in Create 1.21.1 core block catalog (31 blocks covering kinetics,
/// belts/chutes/funnels, processing, fluids, casings, and contraption
/// anchors). Property tables mirror the Create 6.0.9/6.0.10 JAR
/// `assets/create/blockstates/*.json` spellings exactly (verified against
/// `create-1.21.1-6.0.10.jar`); when a real JAR is loaded,
/// [`merge_blockstate_table`] replaces them with the harvested tables.
/// The list is append-only: shipped save/MCF2 sidecars and MRS1 frames key
/// states by the index this order assigns, so new entries always land at
/// the end.
pub fn core_create_block_defs() -> Vec<BlockDef<CreateBlockRole>> {
    let axis = || PropertyDef::new("axis", &["x", "y", "z"]);
    // Value lists are alphabetically sorted to match the `BTreeSet` ordering
    // `mod_adapter_core` produces when harvesting JAR blockstates, keeping
    // cartesian-expansion order identical between fallback and JAR catalogs.
    let facing_all =
        || PropertyDef::new("facing", &["down", "east", "north", "south", "up", "west"]);
    let facing_horiz = || PropertyDef::new("facing", &["east", "north", "south", "west"]);
    let bool_values = || ["false", "true"];
    let waterlogged = || PropertyDef::new("waterlogged", &bool_values());
    let powered = || PropertyDef::new("powered", &bool_values());
    let extracting = || PropertyDef::new("extracting", &bool_values());

    vec![
        BlockDef {
            id: "create:shaft".into(),
            properties: vec![axis()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Shaft,
        },
        BlockDef {
            id: "create:cogwheel".into(),
            properties: vec![axis()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Cogwheel,
        },
        BlockDef {
            id: "create:large_cogwheel".into(),
            properties: vec![axis()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::LargeCogwheel,
        },
        BlockDef {
            id: "create:gearbox".into(),
            properties: vec![axis()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Gearbox,
        },
        BlockDef {
            id: "create:clutch".into(),
            properties: vec![axis(), powered()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Clutch,
        },
        BlockDef {
            id: "create:gearshift".into(),
            properties: vec![axis(), powered()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Gearshift,
        },
        BlockDef {
            // Create 6.x water wheels declare `facing` (all six directions),
            // not `axis` — the rotation axis derives from the facing.
            id: "create:water_wheel".into(),
            properties: vec![facing_all()],
            load_factor: 0.0,
            capacity_factor: 32.0,
            role: CreateBlockRole::Generator { driven_rpm: 8 },
        },
        BlockDef {
            id: "create:large_water_wheel".into(),
            properties: vec![
                axis(),
                PropertyDef::new("extension", &bool_values()),
            ],
            load_factor: 0.0,
            capacity_factor: 128.0,
            role: CreateBlockRole::Generator { driven_rpm: 4 },
        },
        BlockDef {
            id: "create:windmill_bearing".into(),
            properties: vec![facing_all()],
            load_factor: 0.0,
            capacity_factor: 512.0,
            role: CreateBlockRole::Generator { driven_rpm: 16 },
        },
        BlockDef {
            // Creative-mode constant-RPM kinetic source — the standard
            // power supply in Ponder/showcase schematics.
            id: "create:creative_motor".into(),
            properties: vec![facing_all()],
            load_factor: 0.0,
            capacity_factor: 16384.0,
            role: CreateBlockRole::Generator { driven_rpm: 256 },
        },
        BlockDef {
            // Create 6.x belt: casing x facing x part x slope x waterlogged
            // = 320 variants (`part` includes `pulley`, `slope` includes
            // `sideways`/`vertical`).
            id: "create:belt".into(),
            properties: vec![
                PropertyDef::new("casing", &bool_values()),
                facing_horiz(),
                PropertyDef::new("part", &["end", "middle", "pulley", "start"]),
                PropertyDef::new(
                    "slope",
                    &["downward", "horizontal", "sideways", "upward", "vertical"],
                ),
                waterlogged(),
            ],
            load_factor: 1.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Belt,
        },
        BlockDef {
            // Create 6.x depot declares no blockstate properties at all.
            id: "create:depot".into(),
            properties: vec![],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        },
        BlockDef {
            // Chute `facing` has no `up` value; `shape` gains `encased`.
            id: "create:chute".into(),
            properties: vec![
                PropertyDef::new("facing", &["down", "east", "north", "south", "west"]),
                PropertyDef::new("shape", &["encased", "intersection", "normal", "window"]),
                waterlogged(),
            ],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        },
        BlockDef {
            id: "create:andesite_funnel".into(),
            properties: vec![extracting(), facing_all(), powered(), waterlogged()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        },
        BlockDef {
            id: "create:mechanical_press".into(),
            properties: vec![facing_horiz()],
            load_factor: 8.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Processor,
        },
        BlockDef {
            id: "create:mechanical_mixer".into(),
            properties: vec![],
            load_factor: 4.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Processor,
        },
        BlockDef {
            id: "create:basin".into(),
            properties: vec![PropertyDef::new(
                "facing",
                &["down", "north", "south", "east", "west"],
            )],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Processor,
        },
        BlockDef {
            id: "create:millstone".into(),
            properties: vec![],
            load_factor: 4.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Processor,
        },
        BlockDef {
            id: "create:fluid_pipe".into(),
            properties: vec![
                PropertyDef::new("north", &bool_values()),
                PropertyDef::new("south", &bool_values()),
                PropertyDef::new("east", &bool_values()),
                PropertyDef::new("west", &bool_values()),
                PropertyDef::new("up", &bool_values()),
                PropertyDef::new("down", &bool_values()),
                waterlogged(),
            ],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::FluidPipe,
        },
        BlockDef {
            // Create 6.x mechanical pump declares `facing` only — no
            // `waterlogged` property.
            id: "create:mechanical_pump".into(),
            properties: vec![facing_all()],
            load_factor: 4.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::FluidPump,
        },
        BlockDef {
            id: "create:fluid_tank".into(),
            properties: vec![
                PropertyDef::new("top", &bool_values()),
                PropertyDef::new("bottom", &bool_values()),
                PropertyDef::new(
                    "shape",
                    &[
                        "plain",
                        "window",
                        "window_nw",
                        "window_sw",
                        "window_ne",
                        "window_se",
                    ],
                ),
            ],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::FluidTank,
        },
        BlockDef {
            id: "create:spout".into(),
            properties: vec![],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Processor,
        },
        BlockDef {
            id: "create:mechanical_bearing".into(),
            properties: vec![facing_all()],
            load_factor: 4.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::ContraptionAnchor,
        },
        BlockDef {
            // Create 6.x stressometer: `axis_along_first` x `facing`, no
            // `axis`/`waterlogged`.
            id: "create:stressometer".into(),
            properties: vec![
                PropertyDef::new("axis_along_first", &bool_values()),
                facing_all(),
            ],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Sensor,
        },
        // Append-only tail (C2): belt funnels + brass funnel + casings —
        // Ponder/showcase schematics ship all of them, and the live item
        // flow wires every `Transport`-role duct.
        BlockDef {
            // Sits on a belt edge; `facing` is the horizontal direction the
            // funnel's mouth opens toward. Create 6.x belt funnels use
            // `shape` (extended/pulling/pushing/retracted), not `extracting`.
            id: "create:andesite_belt_funnel".into(),
            properties: vec![
                facing_horiz(),
                powered(),
                PropertyDef::new("shape", &["extended", "pulling", "pushing", "retracted"]),
                waterlogged(),
            ],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        },
        BlockDef {
            id: "create:brass_belt_funnel".into(),
            properties: vec![
                facing_horiz(),
                powered(),
                PropertyDef::new("shape", &["extended", "pulling", "pushing", "retracted"]),
                waterlogged(),
            ],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        },
        BlockDef {
            id: "create:brass_funnel".into(),
            properties: vec![extracting(), facing_all(), powered(), waterlogged()],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Transport,
        },
        BlockDef {
            id: "create:andesite_casing".into(),
            properties: vec![],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Decorative,
        },
        BlockDef {
            id: "create:brass_casing".into(),
            properties: vec![],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Decorative,
        },
        // Append-only tail: core Create 6.x generators missing from the
        // original catalog.
        BlockDef {
            // Steam engine: `face` (mount side) x horizontal `facing` x
            // `waterlogged`; 1024 SU per RPM at 64 RPM.
            id: "create:steam_engine".into(),
            properties: vec![
                PropertyDef::new("face", &["ceiling", "floor", "wall"]),
                facing_horiz(),
                waterlogged(),
            ],
            load_factor: 0.0,
            capacity_factor: 1024.0,
            role: CreateBlockRole::Generator { driven_rpm: 64 },
        },
        BlockDef {
            // Hand crank: `facing` x `waterlogged`; 8 SU per RPM at 32 RPM.
            id: "create:hand_crank".into(),
            properties: vec![facing_all(), waterlogged()],
            load_factor: 0.0,
            capacity_factor: 8.0,
            role: CreateBlockRole::Generator { driven_rpm: 32 },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    /// Number of expanded blockstates for `block_id` in `registry`.
    fn state_count(registry: &CreateBlockRegistry, block_id: &str) -> usize {
        let def = registry.block_def(block_id).expect(block_id);
        let mut count = 1usize;
        for prop in &def.properties {
            count *= prop.values.len();
        }
        count
    }

    #[test]
    fn fallback_catalog_matches_create_6_0_10_jar_state_counts() {
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        assert_eq!(registry.block_count(), 31);
        // Counts verified against create-1.21.1-6.0.10.jar blockstates.
        for (id, expected) in [
            ("create:water_wheel", 6),
            ("create:belt", 320),
            ("create:shaft", 3),
            ("create:cogwheel", 3),
            ("create:large_cogwheel", 3),
            ("create:large_water_wheel", 6),
            ("create:stressometer", 12),
            ("create:andesite_belt_funnel", 64),
            ("create:brass_belt_funnel", 64),
            ("create:depot", 1),
            ("create:mechanical_pump", 6),
            ("create:chute", 40),
            ("create:andesite_funnel", 48),
            ("create:brass_funnel", 48),
            ("create:steam_engine", 24),
            ("create:hand_crank", 12),
        ] {
            assert_eq!(state_count(&registry, id), expected, "{id}");
        }
        // Phantom properties removed: shafts/cogs have no `waterlogged`,
        // the pump has no `waterlogged`, funnels have no `extracting`,
        // depot has no properties at all.
        for id in ["create:shaft", "create:cogwheel", "create:large_cogwheel"] {
            let def = registry.block_def(id).unwrap();
            assert_eq!(def.properties.len(), 1, "{id}");
            assert_eq!(def.properties[0].name, "axis");
        }
        let pump = registry.block_def("create:mechanical_pump").unwrap();
        assert_eq!(pump.properties.len(), 1);
        assert_eq!(pump.properties[0].name, "facing");
        let depot = registry.block_def("create:depot").unwrap();
        assert!(depot.properties.is_empty());
        let belt_funnel = registry
            .block_def("create:andesite_belt_funnel")
            .unwrap();
        assert!(
            belt_funnel
                .properties
                .iter()
                .all(|p| p.name != "extracting")
        );
    }

    #[test]
    fn jar_blockstate_merge_registers_harvested_tables() {
        // Synthetic `assets/<ns>/blockstates/*.json` harvest, as produced by
        // `mod_adapter_core::data_loader::load_from_stored_zip`.
        let mut table = BTreeMap::new();
        table.insert(
            "create:water_wheel".to_string(),
            vec![PropertyDef {
                name: "facing".into(),
                values: ["down", "east", "north", "south", "up", "west"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            }],
        );
        // A JAR-only Create block and an addon-namespace block.
        table.insert(
            "create:encased_fan".to_string(),
            vec![PropertyDef {
                name: "facing".into(),
                values: ["east", "north", "south", "west"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            }],
        );
        table.insert("my_mod:alloy_gearbox".to_string(), vec![]);
        table.insert("bad id!!".to_string(), vec![]);

        let mut defs = core_create_block_defs();
        assert_eq!(merge_blockstate_table(&mut defs, &table), 2);
        let registry =
            BlockRegistry::build_with_aliases(DEFAULT_BASE_STATE_ID, defs, &core_create_block_aliases())
                .unwrap();

        // Known id kept its role/factors and took the JAR table verbatim.
        let wheel = registry.block_def("create:water_wheel").unwrap();
        assert_eq!(
            wheel.role,
            CreateBlockRole::Generator { driven_rpm: 8 }
        );
        assert_eq!(wheel.properties.len(), 1);
        assert_eq!(wheel.properties[0].name, "facing");
        assert_eq!(wheel.properties[0].values.len(), 6);

        // JAR-only create block got the verified AllBlocks stress constants.
        let fan = registry.block_def("create:encased_fan").unwrap();
        assert_eq!(fan.role, CreateBlockRole::Processor);
        assert_eq!(fan.load_factor, 2.0);

        // Addon block registered as a structural/Decorative entry.
        assert!(registry.block_def("my_mod:alloy_gearbox").is_some());
        // Invalid ids never poison the registry build.
        assert!(registry.block_def("bad id!!").is_none());
    }

    #[test]
    fn jar_first_registry_marks_every_block_with_its_provenance() {
        // One JAR table that re-declares a catalog block and adds a foreign
        // namespace block; an invalid id must never poison the build.
        let mut table = BTreeMap::new();
        table.insert(
            "create:shaft".to_string(),
            vec![PropertyDef::new("axis", &["x", "y", "z"])],
        );
        table.insert("othermod:crusher".to_string(), vec![]);
        table.insert("bad id!!".to_string(), vec![]);

        let built =
            create_jar_first_registry(DEFAULT_BASE_STATE_ID, &core_create_block_defs(), &table)
                .expect("jar-first registry");
        let provenance = built.provenance();
        assert!(provenance.jar_blockstates_loaded);
        assert_eq!(provenance.base_block_state_id, DEFAULT_BASE_STATE_ID);
        assert_eq!(provenance.jar_blockstate_blocks, 2);
        // 31 catalog blocks, one of which the JAR re-declares.
        assert_eq!(provenance.name_fallback_blocks, 30);
        assert_eq!(provenance.total_blocks, 32);
        assert_eq!(
            built.provenance_of("create:shaft"),
            Some(Provenance::JarBlockstates)
        );
        assert_eq!(
            built.provenance_of("create:cogwheel"),
            Some(Provenance::NameFallback)
        );
        assert_eq!(
            built.provenance_of("othermod:crusher"),
            Some(Provenance::JarBlockstates)
        );
        assert_eq!(built.provenance_of("bad id!!"), None);
        assert!(built.summary().contains("2 JAR blockstate"));

        // The provenance-carrying builder freezes the same table the plain
        // constructor does — provenance is observation, not a second id space.
        let plain = create_registry_with_blockstates(DEFAULT_BASE_STATE_ID, &table)
            .expect("plain registry");
        assert_eq!(built.registry().states(), plain.states());
    }

    #[test]
    fn jar_first_registry_without_catalog_seed_registers_only_jar_namespaces() {
        let mut table = BTreeMap::new();
        table.insert(
            "othermod:crusher".to_string(),
            vec![PropertyDef::new("facing", &["north", "south"])],
        );
        table.insert("secondmod:pipe".to_string(), vec![]);

        // No seed = the flagship Create catalog is not armed, so it must not
        // contribute a single `create:*` block.
        let built = create_jar_first_registry(DEFAULT_BASE_STATE_ID, &[], &table)
            .expect("jar-only registry");
        assert_eq!(built.provenance().name_fallback_blocks, 0);
        assert_eq!(built.provenance().jar_blockstate_blocks, 2);
        assert_eq!(built.registry().block_count(), 2);
        assert_eq!(built.registry().base_state_id(), DEFAULT_BASE_STATE_ID);
        let ids: Vec<&str> = built
            .registry()
            .blocks()
            .iter()
            .map(|def| def.id.as_str())
            .collect();
        assert_eq!(ids, vec!["othermod:crusher", "secondmod:pipe"]);
        // Contiguous ids in canonical (namespace, path) order.
        assert_eq!(
            built.registry().default_state("othermod:crusher"),
            Some(DEFAULT_BASE_STATE_ID)
        );
        assert_eq!(
            built.registry().default_state("secondmod:pipe"),
            Some(DEFAULT_BASE_STATE_ID + 2)
        );
        assert!(built.registry().default_state("create:shaft").is_none());

        // No JAR blockstates at all: the table is empty and says so, instead
        // of pretending the fallback arm ran.
        let empty = create_jar_first_registry(DEFAULT_BASE_STATE_ID, &[], &BTreeMap::new())
            .expect("empty registry");
        assert!(!empty.provenance().jar_blockstates_loaded);
        assert_eq!(empty.registry().state_count(), 0);
    }

    #[test]
    fn cartesian_expansion_and_save_v2_remapping_survive_reorder() {
        let base = core_create_registry(DEFAULT_BASE_STATE_ID);
        assert_eq!(base.block_count(), 31);
        let shaft_default = base.default_state("create:shaft").unwrap();
        assert_eq!(
            base.encode_canonical(shaft_default),
            Some("create:shaft[axis=x]")
        );
        let y_shaft = base.cycle_property(shaft_default, "axis").unwrap();
        assert_eq!(
            base.encode_canonical(y_shaft),
            Some("create:shaft[axis=y]")
        );
        assert_eq!(
            base.decode_canonical("create:shaft[axis=y]"),
            Some(y_shaft)
        );

        let mut extended_defs = core_create_block_defs();
        extended_defs.push(BlockDef {
            id: "create:aa_addon_axle".into(),
            properties: vec![PropertyDef::new("axis", &["x", "y", "z"])],
            load_factor: 0.0,
            capacity_factor: 0.0,
            role: CreateBlockRole::Shaft,
        });
        let extended = BlockRegistry::build(DEFAULT_BASE_STATE_ID, extended_defs).unwrap();
        let saved = base.encode_canonical(y_shaft).unwrap();
        let remapped = extended.decode_canonical(saved).unwrap();
        assert_ne!(remapped, y_shaft);
        assert_eq!(extended.encode_canonical(remapped), Some(saved));
    }

    #[test]
    fn belt_canonical_id_with_legacy_alias_and_creative_motor() {
        let base = core_create_registry(DEFAULT_BASE_STATE_ID);

        // Real Create 6.x registers `create:belt`; the adapter's historical
        // `create:mechanical_belt` stays a resolvable alias.
        let belt = base
            .decode_canonical(
                "create:belt[casing=false,facing=east,part=end,slope=downward,waterlogged=false]",
            )
            .expect("canonical belt state");
        assert_eq!(
            base.decode_canonical(
                "create:mechanical_belt[casing=false,facing=east,part=end,slope=downward,waterlogged=false]",
            ),
            Some(belt),
            "legacy sidecar spellings must land on the canonical belt state"
        );
        assert_eq!(
            base.default_state("create:mechanical_belt"),
            base.default_state("create:belt")
        );
        assert_eq!(
            base.encode_canonical(belt),
            Some("create:belt[casing=false,facing=east,part=end,slope=downward,waterlogged=false]"),
            "encode always re-emits the canonical id"
        );
        assert_eq!(
            base.block_def("create:mechanical_belt").map(|d| &d.role),
            Some(&CreateBlockRole::Belt)
        );

        // The creative motor registers as a constant-RPM stress source with
        // Create's 16384 SU/RPM capacity.
        let motor = base
            .default_state("create:creative_motor")
            .expect("creative motor registered");
        assert_eq!(
            base.encode_canonical(motor),
            Some("create:creative_motor[facing=down]")
        );
        let def = base.block_def("create:creative_motor").unwrap();
        assert_eq!(
            def.role,
            CreateBlockRole::Generator { driven_rpm: 256 }
        );
        assert_eq!(def.capacity_factor, 16384.0);
    }

    // ---------- the modded item table ----------

    /// The JAR-first item table: a declared item that no block owns places
    /// nothing, a declared block owns the item of its own id, and a JAR that
    /// declares an id the catalog also knows wins over the catalog seed.
    #[test]
    fn jar_first_item_table_supersedes_the_name_fallback_seed() {
        let mut table = BTreeMap::new();
        table.insert(
            "zzzmod:gearbox".to_string(),
            vec![PropertyDef::new("axis", &["x", "y", "z"])],
        );
        let built = create_jar_first_registry(DEFAULT_BASE_STATE_ID, &[], &table)
            .expect("synthetic JAR block table");
        let declared = JarDeclaredItems {
            items: [
                "zzzmod:gearbox",
                "zzzmod:spanner",
                // The catalog seed knows this id too; the JAR verdict must win.
                "create:wrench",
            ]
            .iter()
            .map(|id| id.to_string())
            .collect(),
            jars_indexed: 1,
            jars_rejected: 0,
        };

        let items = create_jar_first_item_table(Some(built.registry()), &declared);
        let names: Vec<&str> = items.entries().iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            names,
            vec!["create:wrench", "zzzmod:gearbox", "zzzmod:spanner"],
            "the table is exactly what the JAR declared, sorted by id"
        );
        assert_eq!(
            items
                .entries()
                .iter()
                .find(|(id, _)| id == "zzzmod:gearbox")
                .map(|(_, block)| block.as_deref()),
            Some(Some("zzzmod:gearbox")),
            "a declared block owns the item of its own id"
        );
        assert_eq!(
            items
                .entries()
                .iter()
                .find(|(id, _)| id == "zzzmod:spanner")
                .map(|(_, block)| block.is_none()),
            Some(true),
            "an item-only id places nothing"
        );
        assert_eq!(
            items.provenance_of("zzzmod:gearbox"),
            Some(ItemProvenance::JarBlockItem)
        );
        assert_eq!(
            items.provenance_of("zzzmod:spanner"),
            Some(ItemProvenance::JarItemModel)
        );
        assert_eq!(
            items.provenance_of("create:wrench"),
            Some(ItemProvenance::JarItemModel),
            "a JAR-declared wrench is not the NameFallback seed"
        );
        let provenance = items.provenance();
        assert!(provenance.jar_items_loaded);
        assert_eq!(provenance.total_items, 3);
        assert_eq!(provenance.jar_block_items, 1);
        assert_eq!(provenance.jar_item_models, 2);
        assert_eq!(provenance.alias_items, 0);
        assert_eq!(provenance.name_fallback_items, 0);
        assert_eq!(provenance.jars_indexed, 1);
        // No `create:belt` block was published, so the legacy alias item has
        // nothing to place and the catalog's item-only ids stay absent.
        assert!(items.provenance_of("create:mechanical_belt").is_none());
        assert!(items.provenance_of("create:brass_ingot").is_none());

        // Determinism: the same sources reproduce the same table.
        let again = create_jar_first_item_table(Some(built.registry()), &declared);
        assert_eq!(again.entries(), items.entries());
        assert_eq!(again.provenance(), items.provenance());
    }

    /// With no JAR data at all the table is the built-in catalog, every entry
    /// carrying `NameFallback` provenance and the summary saying so.
    #[test]
    fn catalog_item_table_is_the_declared_name_fallback_arm() {
        let items = create_jar_first_item_table(None, &JarDeclaredItems::default());
        let provenance = items.provenance();
        assert!(!provenance.jar_items_loaded);
        assert_eq!(provenance.jar_block_items, 0);
        assert_eq!(provenance.jar_item_models, 0);
        // 31 catalog block items + the 8 item-only ids are the fallback arm;
        // the legacy belt alias is its own verdict.
        assert_eq!(provenance.total_items, 40);
        assert_eq!(provenance.name_fallback_items, 39);
        assert_eq!(provenance.alias_items, 1);
        assert!(items.summary().contains("no JAR-declared items"));
        for (id, _) in items.entries() {
            let expected = if id == "create:mechanical_belt" {
                ItemProvenance::BlockAlias
            } else {
                ItemProvenance::NameFallback
            };
            assert_eq!(items.provenance_of(id), Some(expected), "{id}");
        }

        let block_of = |id: &str| {
            items
                .entries()
                .iter()
                .find(|(name, _)| name == id)
                .unwrap_or_else(|| panic!("missing item {id}"))
                .1
                .clone()
        };
        assert_eq!(block_of("create:wrench"), None);
        assert_eq!(block_of("create:iron_sheet"), None);
        assert_eq!(block_of("create:belt"), Some("create:belt".to_string()));
        assert_eq!(
            block_of("create:mechanical_belt"),
            Some("create:belt".to_string()),
            "the legacy alias item places the canonical belt block"
        );
        assert_eq!(
            items.provenance_of("create:mechanical_belt"),
            Some(ItemProvenance::BlockAlias)
        );
    }

    /// An item id is a legal resource location and nothing else: the
    /// `models/item`/`items` prefixes are the only item declarations, model
    /// paths under `models/block/` are not items, and a malformed namespace
    /// never becomes one.
    #[test]
    fn declared_item_id_matches_the_jar_item_predicate() {
        assert_eq!(
            declared_item_id("assets/create/models/item/belt.json"),
            Some("create:belt".to_string())
        );
        assert_eq!(
            declared_item_id("assets/create/models/item/foo/bar.json"),
            Some("create:foo/bar".to_string()),
            "nested item paths are legal resource locations"
        );
        assert_eq!(
            declared_item_id("assets/zzzmod/items/spanner.json"),
            Some("zzzmod:spanner".to_string())
        );
        assert_eq!(
            declared_item_id("assets/create/models/block/shaft.json"),
            None
        );
        assert_eq!(
            declared_item_id("assets/create/models/item/belt.png"),
            None,
            "only JSON declarations are items"
        );
        assert_eq!(
            declared_item_id("assets/create/blockstates/belt.json"),
            None
        );
        assert_eq!(declared_item_id("data/create/recipe/belt.json"), None);
        assert_eq!(declared_item_id("assets//items/x.json"), None);
        assert_eq!(declared_item_id("assets/create/items/.json"), None);
        assert_eq!(
            declared_item_id("assets/Create/items/Belt.json"),
            None,
            "an id that is not a legal resource location is not an item"
        );
    }

    /// `jar_declared_items` reads the declarations out of a real archive's
    /// central directory, and reports an unreadable archive instead of
    /// pretending it declared nothing.
    #[test]
    fn jar_declared_items_reads_a_stored_jar() {
        let dir = temp_dir("jar-declared-items");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let jar = stored_zip(&[
            (
                "assets/zzzmod/models/item/gearbox.json",
                br#"{"parent":"zzzmod:block/gearbox"}"#.as_slice(),
            ),
            ("assets/zzzmod/models/item/spanner.json", b"{}".as_slice()),
            ("assets/zzzmod/items/wrench.json", b"{}".as_slice()),
            // Not item declarations: a block model, a blockstate table and a
            // non-JSON member.
            ("assets/zzzmod/models/block/gearbox.json", b"{}".as_slice()),
            ("assets/zzzmod/blockstates/gearbox.json", b"{}".as_slice()),
            (
                "assets/zzzmod/models/item/readme.txt",
                b"not an item".as_slice(),
            ),
        ]);
        std::fs::write(dir.join("zzzmod.jar"), &jar).expect("write jar");
        std::fs::write(dir.join("not-a-jar.txt"), b"ignored".as_slice()).expect("write noise");

        let declared = jar_declared_items(&dir);
        assert_eq!(declared.jars_indexed, 1);
        assert_eq!(declared.jars_rejected, 0);
        assert_eq!(
            declared.items,
            ["zzzmod:gearbox", "zzzmod:spanner", "zzzmod:wrench"]
                .iter()
                .map(|id| id.to_string())
                .collect::<BTreeSet<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);

        // A missing directory is an empty item set, not a failure.
        let absent = jar_declared_items(Path::new("/nonexistent/megu/mods"));
        assert!(absent.items.is_empty());
        assert_eq!(absent.jars_indexed, 0);
        assert_eq!(absent.jars_rejected, 0);
    }

    /// Minimal Stored-entry ZIP with a Central Directory and EOCD, the shape
    /// [`megu_core::zip_archive::LazyZipIndex`] indexes.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body) in entries {
            let name_b = name.as_bytes();
            let local_off = out.len() as u32;
            let crc = megu_core::hash::crc32_ieee(body);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_b);
            out.extend_from_slice(body);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_off.to_le_bytes());
            central.extend_from_slice(name_b);
        }
        let cd_off = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// A per-test scratch directory under the system temp dir.
    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "megu-blockstates-{tag}-{}-{unique}",
            std::process::id()
        ))
    }

    // ---------- JAR blockstates/*.json parser & fallback reduction ----------

    #[test]
    fn parse_blockstate_json_covers_variants_multipart_and_or_bool_number_and_nested() {
        // Create 6.x fluid_pipe-style multipart JSON using JSON boolean literals
        // on only the `true` side: single-sided booleans must expand to
        // `["false", "true"]` so the full 2^7 = 128 state space is recovered.
        let fluid_pipe_json = br#"{
            "multipart": [
                {"when": {"north": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"south": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"east": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"west": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"up": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"down": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"AND": [{"waterlogged": true}, {"OR": [{"north": false}, {"south": "true|false"}]}]}, "apply": {"model": "create:block/fluid_pipe/casing"}}
            ]
        }"#;
        let pipe_props = parse_blockstate_json(fluid_pipe_json).expect("fluid_pipe parses");
        let pipe_names: Vec<&str> = pipe_props.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            pipe_names,
            vec!["down", "east", "north", "south", "up", "waterlogged", "west"]
        );
        for prop in &pipe_props {
            assert_eq!(prop.values, vec!["false", "true"], "{}", prop.name);
        }
        let pipe_combos = expand_property_combinations(&pipe_props).expect("pipe expands");
        assert_eq!(pipe_combos.len(), 128);

        // Nested AND/OR + integer values in multipart.
        let tiered_json = br#"{
            "multipart": [
                {"when": {"AND": [{"level": 0}, {"facing": "north|south"}]}, "apply": {"model": "create:block/a"}},
                {"when": {"OR": [{"level": 1}, {"level": 2}]}, "apply": {"model": "create:block/b"}}
            ]
        }"#;
        let tiered_props = parse_blockstate_json(tiered_json).expect("tiered parses");
        assert_eq!(
            tiered_props,
            vec![
                PropertyDef::new("facing", &["north", "south"]),
                PropertyDef::new("level", &["0", "1", "2"]),
            ]
        );

        // Forge/NeoForge nested variants property map.
        let nested_variants_json = br#"{
            "variants": {
                "axis": {
                    "x": {"model": "create:block/shaft"},
                    "y": {"model": "create:block/shaft"},
                    "z": {"model": "create:block/shaft"}
                }
            }
        }"#;
        let nested_props = parse_blockstate_json(nested_variants_json).expect("nested parses");
        assert_eq!(nested_props, vec![PropertyDef::new("axis", &["x", "y", "z"])]);

        // Empty selector (`""` / `"normal"`) produces a valid 0-property block.
        assert_eq!(
            parse_blockstate_json(br#"{"variants":{"":{"model":"create:block/depot"}}}"#),
            Some(vec![])
        );
        assert_eq!(
            parse_blockstate_json(br#"{"variants":{"normal":{"model":"create:block/depot"}}}"#),
            Some(vec![])
        );

        // Non-blockstate JSON fails closed as `None`.
        assert_eq!(parse_blockstate_json(br#"{"parent":"block/cube_all"}"#), None);
        assert_eq!(parse_blockstate_json(b"not json"), None);
    }

    #[test]
    fn expand_property_combinations_produces_deterministic_cartesian_product() {
        let props = vec![
            PropertyDef::new("axis", &["x", "y", "z"]),
            PropertyDef::new("powered", &["false", "true"]),
        ];
        let combos = expand_property_combinations(&props).expect("expands");
        assert_eq!(combos.len(), 6);
        assert_eq!(
            combos[0],
            vec![
                ("axis".to_string(), "x".to_string()),
                ("powered".to_string(), "false".to_string()),
            ]
        );
        assert_eq!(
            combos[5],
            vec![
                ("axis".to_string(), "z".to_string()),
                ("powered".to_string(), "true".to_string()),
            ]
        );
        assert_eq!(expand_property_combinations(&[]), Some(vec![vec![]]));
        assert_eq!(
            expand_property_combinations(&[PropertyDef::new("empty", &[])]),
            None
        );
    }

    #[test]
    fn harvest_blockstates_from_zip_reduces_name_fallback_blocks_for_create_6x() {
        let baseline = create_jar_first_registry(
            DEFAULT_BASE_STATE_ID,
            &core_create_block_defs(),
            &BTreeMap::new(),
        )
        .expect("baseline registry");
        assert_eq!(baseline.provenance().name_fallback_blocks, 31);
        assert_eq!(baseline.provenance().jar_blockstate_blocks, 0);

        let fluid_pipe = br#"{
            "multipart": [
                {"when": {"north": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"south": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"east": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"west": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"up": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"down": true}, "apply": {"model": "create:block/fluid_pipe/side"}},
                {"when": {"waterlogged": true}, "apply": {"model": "create:block/fluid_pipe/rim"}}
            ]
        }"#;
        let clutch = br#"{
            "multipart": [
                {"when": {"AND": [{"axis": "x|y|z"}, {"powered": true}]}, "apply": {"model": "create:block/clutch_on"}}
            ]
        }"#;
        let shaft = br#"{
            "variants": {
                "axis": {
                    "x": {"model": "create:block/shaft"},
                    "y": {"model": "create:block/shaft"},
                    "z": {"model": "create:block/shaft"}
                }
            }
        }"#;
        let depot = br#"{"variants":{"":{"model":"create:block/depot"}}}"#;
        let steam_engine = br#"{
            "variants": {
                "face=ceiling,facing=east,waterlogged=false": {"model": "create:block/steam_engine"},
                "face=floor,facing=north,waterlogged=true": {"model": "create:block/steam_engine"},
                "face=wall,facing=south,waterlogged=false": {"model": "create:block/steam_engine"},
                "face=wall,facing=west,waterlogged=true": {"model": "create:block/steam_engine"}
            }
        }"#;
        let encased_pipe = br#"{
            "multipart": [
                {"when": {"north": true}, "apply": {"model": "create:block/encased_pipe/open"}},
                {"when": {"south": true}, "apply": {"model": "create:block/encased_pipe/open"}}
            ]
        }"#;

        let jar = stored_zip(&[
            ("assets/create/blockstates/fluid_pipe.json", fluid_pipe.as_slice()),
            ("assets/create/blockstates/clutch.json", clutch.as_slice()),
            ("assets/create/blockstates/shaft.json", shaft.as_slice()),
            ("assets/create/blockstates/depot.json", depot.as_slice()),
            (
                "assets/create/blockstates/steam_engine.json",
                steam_engine.as_slice(),
            ),
            (
                "assets/create/blockstates/encased_fluid_pipe.json",
                encased_pipe.as_slice(),
            ),
            // Non-blockstate JSON must be ignored.
            ("assets/create/models/block/depot.json", b"{}".as_slice()),
        ]);

        let harvested = harvest_blockstates_from_zip(&jar).expect("harvest zip");
        assert_eq!(harvested.len(), 6);

        let built = create_jar_first_registry(
            DEFAULT_BASE_STATE_ID,
            &core_create_block_defs(),
            &harvested,
        )
        .expect("merged registry");
        let prov = built.provenance();
        assert!(prov.jar_blockstates_loaded);
        assert_eq!(prov.jar_blockstate_blocks, 6);
        // 5 of the 31 built-in catalog blocks were promoted from NameFallback to
        // JarBlockstates (plus 1 JAR-only block `encased_fluid_pipe`).
        assert_eq!(prov.name_fallback_blocks, 26);
        assert!(prov.name_fallback_blocks < baseline.provenance().name_fallback_blocks);

        for id in [
            "create:fluid_pipe",
            "create:clutch",
            "create:shaft",
            "create:depot",
            "create:steam_engine",
            "create:encased_fluid_pipe",
        ] {
            assert_eq!(
                built.provenance_of(id),
                Some(Provenance::JarBlockstates),
                "{id}"
            );
        }
        assert_eq!(state_count(built.registry(), "create:fluid_pipe"), 128);
        assert_eq!(state_count(built.registry(), "create:clutch"), 6);
        assert_eq!(state_count(built.registry(), "create:shaft"), 3);
        assert_eq!(state_count(built.registry(), "create:depot"), 1);
        assert_eq!(state_count(built.registry(), "create:steam_engine"), 24);
        assert_eq!(state_count(built.registry(), "create:encased_fluid_pipe"), 4);
    }

    #[test]
    fn harvest_blockstates_from_dir_reads_jar_directory_and_reduces_fallback() {
        let dir = temp_dir("jar-blockstates-harvest");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let jar = stored_zip(&[
            (
                "assets/create/blockstates/hand_crank.json",
                br#"{"variants":{"facing=down|east|north|south|up|west,waterlogged=false|true":{"model":"create:block/hand_crank"}}}"#.as_slice(),
            ),
            (
                "assets/create/blockstates/stressometer.json",
                br#"{"multipart":[{"when":{"AND":[{"axis_along_first":true},{"facing":"down|east|north|south|up|west"}]},"apply":{"model":"create:block/stressometer"}}]}"#.as_slice(),
            ),
        ]);
        std::fs::write(dir.join("create-6.0.10.jar"), &jar).expect("write jar");

        let harvested = harvest_blockstates_from_dir(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(harvested.jars_indexed, 1);
        assert_eq!(harvested.jars_rejected, 0);
        assert_eq!(harvested.malformed_entries, 0);
        assert_eq!(harvested.blockstates.len(), 2);

        let built = create_jar_first_registry(
            DEFAULT_BASE_STATE_ID,
            &core_create_block_defs(),
            &harvested.blockstates,
        )
        .expect("registry from dir");
        assert_eq!(built.provenance().jar_blockstate_blocks, 2);
        assert_eq!(built.provenance().name_fallback_blocks, 29);
        assert_eq!(state_count(built.registry(), "create:hand_crank"), 12);
        assert_eq!(state_count(built.registry(), "create:stressometer"), 12);
    }
}
