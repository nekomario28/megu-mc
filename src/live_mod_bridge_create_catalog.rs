// SPDX-License-Identifier: LGPL-3.0-or-later
// ===========================================================================
// Live Create runtime (`mod-suite` only): binds `create-adapter`'s
// `CreateFactory` to the real world — block placement/break hooks, wrench
// rotation, a per-tick kinetic step, the Play S2C `0x19` broadcast, the
// late-join snapshot, `create:*` item resolution, and the
// `create_factory.bin` world sidecar.
//
// Wire contract (mirrors `create-adapter/src/neoforge_wire.rs`):
//   packet id : Play S2C custom_payload `0x19`
//   channel   : `"create:kinetic_sync_v1"` (CHANNEL_CREATE_KINETIC_SYNC)
//   body      : write_str(channel) + VarInt count + per-record 29 bytes
//               [ i32be dim | i32be x | i32be y | i32be z
//               | f32be speed_rpm | f32be stress_capacity | f32be stress_load
//               | u8 overstressed (0|1) ]
// ===========================================================================

#[cfg(feature = "mod-suite")]
use crate::block_registry::{live_create_enabled, live_create_item_table, LIVE_CREATE_ITEM_BASE};

/// `/give` resolution: `"create:shaft"` -> a stable `1_000_000+` item id.
/// Returns `None` for every non-Create name so the vanilla tables below it
/// still answer first.
#[cfg(feature = "mod-suite")]
fn live_create_resolve_item(name: &str) -> Option<i64> {
    if !live_create_enabled() || !name.starts_with("create:") {
        return None;
    }
    live_create_item_table()
        .iter()
        .position(|(n, _)| n == name)
        .map(|i| LIVE_CREATE_ITEM_BASE + i as i64)
}

/// Reverse of [`live_create_resolve_item`]; `None` for vanilla item ids.
#[cfg(feature = "mod-suite")]
fn live_create_item_name(item: i64) -> Option<&'static str> {
    if !live_create_enabled() {
        return None;
    }
    live_create_item_entry(item).map(|(n, _)| n.as_str())
}

/// The block id a `create:*` item places, or `None` for the wrench.
#[cfg(feature = "mod-suite")]
fn live_create_item_block_name(item: i64) -> Option<&'static str> {
    live_create_item_entry(item)?.1.as_deref()
}

#[cfg(feature = "mod-suite")]
fn live_create_item_entry(item: i64) -> Option<&'static (String, Option<String>)> {
    let idx = usize::try_from(item.checked_sub(LIVE_CREATE_ITEM_BASE)?).ok()?;
    live_create_item_table().get(idx)
}

/// The ONE modded block table every live consumer resolves against: the
/// JAR-first table a `MEGU_MODS_DIR` scan published (Create catalog merged with
/// every admitted JAR's blockstates, one state id per `namespace:path`), else
/// the catalog table the dense vanilla registry carries, else — with no JAR
/// data at all — the catalog itself, logged as `Provenance::NameFallback`.
#[cfg(feature = "mod-suite")]
fn live_create_block_registry(
) -> Option<std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>> {
    // The published JAR-first table is the authority: it owns every modded
    // `namespace:path` from `DEFAULT_BASE_STATE_ID` upward, Create catalog
    // included, and it answers even when the Create adapter itself is not
    // armed (a generic mod JAR still registers its own blocks).
    if let Some(registry) = live_mod_block_registry() {
        return Some(registry);
    }
    // No JAR blockstate table was scanned: the dense vanilla registry carries
    // the catalog the `NameFallback` arm produced.
    if let Some(registry) = breg().and_then(|reg| reg.create_registry_arc()) {
        return Some(std::sync::Arc::clone(registry));
    }
    if !live_create_enabled() {
        return None;
    }
    // Last resort, logged as an explicit catalog `Provenance::NameFallback`
    // table rather than presented as JAR data.
    live_mod_log_catalog_name_fallback();
    static FALLBACK: OnceLock<std::sync::Arc<create_adapter::blockstates::CreateBlockRegistry>> =
        OnceLock::new();
    Some(std::sync::Arc::clone(FALLBACK.get_or_init(|| {
        std::sync::Arc::new(create_adapter::blockstates::core_create_registry(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
        ))
    })))
}

/// The block table state ids are resolved against on the Create runtime and
/// the `create_factory.bin` sidecar: the one authoritative JAR-first table
/// when a `MEGU_MODS_DIR` scan published one, else the catalog table the
/// `NameFallback` arm built. Never a third, independently-built table.
#[cfg(feature = "mod-suite")]
fn live_create_state_registry() -> create_adapter::blockstates::CreateBlockRegistry {
    live_create_block_registry().map_or_else(
        || {
            create_adapter::blockstates::core_create_registry(
                create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
            )
        },
        |registry| (*registry).clone(),
    )
}

/// `(block_name, partial_props)` → runtime state id in the ONE modded id
/// space: the JAR-first table (alias ids included — `create:mechanical_belt`
/// → `create:belt`) first, then the `MRS1` plan it was projected from. Under a
/// successful scan both answer the same id for every id they share, so `/fill`,
/// `/setblock`, mod block placement and the client palette cannot disagree.
/// `None` for unknown blocks or invalid properties — the same fail-closed
/// contract `BReg::checked_state` keeps.
#[cfg(feature = "mod-suite")]
fn live_mod_state_for_name(name: &str, properties: &[(String, String)]) -> Option<u32> {
    if let Some(create_reg) = live_create_block_registry() {
        if let Some(mut st) = create_reg.default_state(name) {
            for (key, value) in properties {
                st = create_reg.with_property(st, key, value)?;
            }
            return Some(st);
        }
    }
    live_mod_with_registry_plan(|plan| plan.checked_block_state(name, properties))
}

/// Reverse of [`live_mod_state_for_name`]: the canonical block id a live
/// plan state resolves to, or `None` for vanilla/Create-catalog ids.
#[cfg(feature = "mod-suite")]
fn live_mod_name_for_state(st: u32) -> Option<String> {
    live_mod_with_state(st, |entry| entry.block_id.clone())
}

/// Canonical `name[k=v]` spelling for a plan state — the MCF2 sidecar's
/// JAR-table counterpart of `CreateBlockRegistry::encode_canonical`.
#[cfg(feature = "mod-suite")]
fn live_mod_state_canonical(st: u32) -> Option<String> {
    live_mod_with_state(st, |entry| {
        mod_adapter_core::blockstates::format_canonical(&entry.block_id, &entry.properties)
    })
}

#[cfg(feature = "mod-suite")]
fn live_mod_with_state<R>(
    st: u32,
    convert: impl FnOnce(&DynamicBlockStateEntry) -> R,
) -> Option<R> {
    live_mod_with_registry_plan(|plan| plan.resolve_block_state(st).map(convert))
}

/// `name[k=v,...]` argument form of [`live_mod_state_for_name`], shared by
/// `/fill`/`/clone` (`modification_block_state`), `/setblock`
/// (`state_from_arg`), and the MCF2 sidecar decoder. Only namespaced
/// non-`minecraft:` names consult the live mod tables so vanilla
/// spellings keep their existing resolution order untouched.
#[cfg(feature = "mod-suite")]
fn live_mod_state_for_arg(arg: &str) -> Option<u32> {
    let (name, props) = match arg.split_once('[') {
        Some((n, rest)) => {
            let inner = rest.strip_suffix(']')?;
            let mut pairs = Vec::new();
            for part in inner.split(',') {
                let (k, v) = part.split_once('=')?;
                pairs.push((k.trim().to_string(), v.trim().to_string()));
            }
            (n.trim(), pairs)
        }
        None => (arg.trim(), Vec::new()),
    };
    if !name.contains(':') || name.starts_with("minecraft:") {
        return None;
    }
    live_mod_state_for_name(name, &props)
}

/// Non-mod-suite stub: no live mod registries exist, so modded names
/// never resolve.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_state_for_arg(_arg: &str) -> Option<u32> {
    None
}

/// Water check used by the wheel rule: the block registry's own name for the
/// state, so `water`/`flowing_water` (and any fluid rename) answers from the
/// vanilla table instead of a numeric state window.
///
/// A process with no mounted vanilla block table has no water identity to
/// read at all; that is reported once rather than answered from a guessed
/// state range, because a wrong guess would arm or idle a wheel off a
/// hardcoded numeric fact.
#[cfg(feature = "mod-suite")]
fn live_create_is_water(st: u32) -> bool {
    match breg() {
        Some(reg) => matches!(
            reg.name_of(st),
            "minecraft:water" | "minecraft:flowing_water"
        ),
        None => {
            static LOGGED: OnceLock<()> = OnceLock::new();
            LOGGED.get_or_init(|| {
                eprintln!(
                    "[live-mods] water wheel rule: no vanilla block registry mounted — \
                     water cells cannot be identified (water wheels stay dormant)"
                );
            });
            false
        }
    }
}

/// Processing duration in ticks at `REFERENCE_RPM` — progress accrues in
/// rpm·tick units so a faster shaft finishes proportionally sooner. Used for a
/// machine recipe that declares no `processing_time` of its own; a declared
/// duration always wins.
#[cfg(feature = "mod-suite")]
const LIVE_CREATE_PROCESS_TICKS: u32 = 40;

/// One processing ingredient: an exact item id, or a `#tag` membership
/// probe resolved live against the shared cross-mod tag index so
/// `#c:ingots/iron` and `#forge:ingots/iron` (and a mod JAR's nested
/// equivalents) match uniformly.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
enum LiveCreateIngredient {
    Item(u32),
    Tag(String),
}

/// One resolved live machine recipe, in the runtime's ingredient vocabulary.
/// `id` is assigned once over the whole catalog, so the `active` pin on
/// [`LiveCreateHeld`] identifies a row unambiguously across every recipe type
/// one machine can process.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
struct LiveCreateRecipe {
    id: u32,
    base_ticks: u32,
    inputs: Vec<(LiveCreateIngredient, u32)>,
    outputs: Vec<(u32, u32)>,
}

/// Every machine recipe and machine binding the mounted mod datapacks declared,
/// plus the extracted per-block behaviour profiles they came from.
///
/// This is the only owner of "which items a machine turns into what". Nothing
/// here is written by hand: `data/<ns>/recipe/*.json` supplies the rows, and the
/// JAR's own facts (blockstate property tables, tags, recipe JSON and the
/// `.class` registration/recipe-type facts) supply the block-to-recipe-type
/// bindings through
/// [`mod_adapter_core::auto_adapter::block_behavior_profiles_from_bundle`].
/// With no datapack mounted the catalog stays empty and
/// [`LiveMachineCatalog::report_if_empty`] says so once instead of substituting
/// a table of its own.
#[cfg(feature = "mod-suite")]
#[derive(Default)]
struct LiveMachineCatalog {
    /// Extracted facts over every admitted JAR, with per-fact provenance.
    behavior: mod_adapter_core::block_behavior::BlockBehaviorProfileSet,
    /// `block id -> recipe types its facts bind`, rebuilt on every fold.
    bindings: BTreeMap<String, Vec<String>>,
    /// `recipe type -> rows`, in the datapack's own declaration order.
    recipes: BTreeMap<String, Vec<LiveCreateRecipe>>,
    /// JARs folded in, and rows the runtime could not represent (counted, never
    /// silently dropped).
    jars: usize,
    skipped_rows: usize,
    /// Bumped on every fold so a live runtime refreshes its snapshot.
    revision: u64,
    /// `true` once the empty-catalog report has been emitted.
    reported_empty: bool,
}

#[cfg(feature = "mod-suite")]
fn live_machine_catalog() -> &'static Mutex<LiveMachineCatalog> {
    static CATALOG: OnceLock<Mutex<LiveMachineCatalog>> = OnceLock::new();
    CATALOG.get_or_init(|| Mutex::new(LiveMachineCatalog::default()))
}

#[cfg(feature = "mod-suite")]
impl LiveMachineCatalog {
    /// Fold one admitted JAR's parsed `data/` bundle plus its extracted
    /// registration facts into the catalog: the facts become the profile set
    /// (bytecode over datastate over tag over recipe, each with provenance),
    /// and the recipe JSON becomes the rows a machine can run.
    fn fold(
        &mut self,
        bundle: &mod_adapter_core::auto_adapter::ModDataBundle,
        namespace: &str,
        jar: &str,
        facts: &mod_adapter_core::block_behavior::JarBehaviorFacts,
    ) {
        let profiles = mod_adapter_core::auto_adapter::block_behavior_profiles_from_bundle(
            bundle, namespace, facts,
        );
        for profile in profiles.profiles() {
            self.behavior.insert(profile.clone());
        }
        for binding in profiles.bindings() {
            self.behavior.bind(binding.clone(), true);
        }
        for block_id in profiles.name_fallback_blocks() {
            self.behavior.note_name_fallback(block_id.clone());
        }
        let (rows, skipped) = live_create_recipe_rows(bundle);
        self.skipped_rows += skipped;
        for (recipe_type, mut type_rows) in rows {
            self.recipes
                .entry(recipe_type)
                .or_default()
                .append(&mut type_rows);
        }
        self.jars += 1;
        self.rebuild_bindings();
        self.reindex_recipes();
        self.revision = self.revision.wrapping_add(1);
        let rows = self.recipe_count();
        eprintln!(
            "[live-mods] machine catalog: {jar} ({namespace}) -> {rows} recipe row(s) over \
             {} recipe type(s), {} machine binding(s), {} row(s) with no resolvable item id \
             ({} JAR(s) folded)",
            self.recipes.len(),
            self.binding_count(),
            self.skipped_rows,
            self.jars,
        );
    }

    fn recipe_count(&self) -> usize {
        self.recipes.values().map(Vec::len).sum()
    }

    fn binding_count(&self) -> usize {
        self.bindings.values().map(Vec::len).sum()
    }

    /// Rebuild `block id -> recipe types` from the profile set's
    /// [`MachineRecipeBinding`](mod_adapter_core::MachineRecipeBinding)s.
    ///
    /// A recipe type no extracted fact bound gets the compatibility convention
    /// ([`live_machine_convention_matches`]) applied against adapter-classified
    /// processors in the same namespace — the convention every block it
    /// classified is written into the set's name-fallback list, so a
    /// convention-derived machine is always visible as such.
    fn rebuild_bindings(&mut self) {
        let mut bindings: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut bound_types: BTreeSet<String> = BTreeSet::new();
        for binding in self.behavior.bindings() {
            bindings
                .entry(binding.block_id.clone())
                .or_default()
                .push(binding.recipe_type.clone());
            bound_types.insert(binding.recipe_type.clone());
        }
        let unmatched: Vec<String> = self
            .recipes
            .keys()
            .filter(|recipe_type| !bound_types.contains(*recipe_type))
            .cloned()
            .collect();
        if !unmatched.is_empty() {
            let processors = live_machine_processor_blocks();
            for recipe_type in unmatched {
                for block_id in &processors {
                    if !live_machine_convention_matches(&recipe_type, block_id) {
                        continue;
                    }
                    bindings
                        .entry(block_id.clone())
                        .or_default()
                        .push(recipe_type.clone());
                    self.behavior.note_name_fallback(block_id.clone());
                }
            }
        }
        for types in bindings.values_mut() {
            types.sort();
            types.dedup();
        }
        self.bindings = bindings;
    }

    /// Assign every row its catalog-wide id, in `(recipe type, declaration
    /// order)` order, so a rescan of the same content keeps every `active` pin.
    fn reindex_recipes(&mut self) {
        let mut next = 1u32;
        for rows in self.recipes.values_mut() {
            for row in rows {
                row.id = next;
                next = next.wrapping_add(1).max(1);
            }
        }
    }

    /// Say once, per catalog lifetime, that no recipe datapack is mounted —
    /// machines then run nothing rather than falling back to a table of
    /// hardcoded recipes.
    fn report_if_empty(&mut self) {
        if !self.recipes.is_empty() || self.reported_empty {
            return;
        }
        self.reported_empty = true;
        eprintln!(
            "[live-mods] machine recipes: no mod recipe datapack is mounted — \
             machine processing stays idle (mount the mod JAR or a data/ datapack \
             under MEGU_MODS_DIR to arm it)"
        );
    }
}

/// `true` when `recipe_type` and `block_id` share a namespace and the recipe
/// type's stem names the block (`create:pressing` -> `press`,
/// `zzzmod:compacting` -> `compact`).
///
/// This is the compatibility convention Create-family mods follow, and it is
/// only ever consulted for a recipe type no extracted fact bound; every block
/// it classifies is recorded as a `NameFallback` block in the catalog's profile
/// set.
#[cfg(feature = "mod-suite")]
fn live_machine_convention_matches(recipe_type: &str, block_id: &str) -> bool {
    let (Some((recipe_ns, recipe_path)), Some((block_ns, block_path))) =
        (recipe_type.split_once(':'), block_id.split_once(':'))
    else {
        return false;
    };
    if recipe_ns != block_ns {
        return false;
    }
    let stem = recipe_path.strip_suffix("ing").unwrap_or(recipe_path);
    stem.len() >= 3 && (block_path.contains(stem) || stem.contains(block_path))
}

/// Block ids the adapter classifies as processors — the only blocks the
/// compatibility convention may bind a recipe type to. Read from the one
/// authoritative modded table, so an addon processor is included and a casing,
/// shaft or belt never is.
#[cfg(feature = "mod-suite")]
fn live_machine_processor_blocks() -> Vec<String> {
    let Some(registry) = live_create_block_registry() else {
        return Vec::new();
    };
    registry
        .blocks()
        .iter()
        .filter(|def| def.role == create_adapter::blockstates::CreateBlockRole::Processor)
        .map(|def| def.id.clone())
        .collect()
}

/// Turn one JAR's parsed recipes into runtime rows, one row per declared recipe
/// file. Rows whose operands the live item tables cannot name are counted (the
/// caller logs the running total) rather than dropped silently.
#[cfg(feature = "mod-suite")]
fn live_create_recipe_rows(
    bundle: &mod_adapter_core::auto_adapter::ModDataBundle,
) -> (BTreeMap<String, Vec<LiveCreateRecipe>>, usize) {
    let mut rows: BTreeMap<String, Vec<LiveCreateRecipe>> = BTreeMap::new();
    let mut skipped = 0usize;
    for (idx, recipe) in bundle.recipes.iter().enumerate() {
        let metadata = bundle.recipe_metadata.get(idx);
        let mut inputs: Vec<(LiveCreateIngredient, u32)> = Vec::new();
        let mut outputs: Vec<(u32, u32)> = Vec::new();
        if let Some(metadata) = metadata {
            for operand in &metadata.ingredients {
                if let Some((ingredient, count)) = live_recipe_operand_ingredient(operand) {
                    inputs.push((ingredient, count));
                }
            }
            for operand in &metadata.outputs {
                let Some((name, count)) = live_recipe_operand_item(&operand.value) else {
                    continue;
                };
                let Some(item) = name_to_item(&name).and_then(|item| u32::try_from(item).ok())
                else {
                    continue;
                };
                outputs.push((item, count));
            }
        }
        if inputs.is_empty() || outputs.is_empty() {
            skipped += 1;
            continue;
        }
        let base_ticks = metadata
            .and_then(|metadata| metadata.processing_time)
            .filter(|&ticks| ticks > 0)
            .unwrap_or(LIVE_CREATE_PROCESS_TICKS);
        rows.entry(recipe.recipe_type.clone())
            .or_default()
            .push(LiveCreateRecipe {
                id: 0,
                base_ticks,
                inputs,
                outputs,
            });
    }
    (rows, skipped)
}

/// The item id or `#tag` one recipe operand names, plus the amount it declares.
///
/// Handles the loader's scalar spelling, the `item`/`tag`/`id` object spellings
/// and the `difference`/`intersection` wrappers (whose first named alternative is
/// what the runtime can match). `None` for operands no live item table can name,
/// which the caller counts.
#[cfg(feature = "mod-suite")]
fn live_recipe_operand_ingredient(
    operand: &mod_adapter_core::data_loader::JsonValue,
) -> Option<(LiveCreateIngredient, u32)> {
    use mod_adapter_core::data_loader::JsonValue;
    let count = live_recipe_operand_count(operand);
    match operand {
        JsonValue::String(name) => Some((live_recipe_ingredient_named(name)?, count)),
        JsonValue::Object(fields) => {
            if let Some(JsonValue::String(tag)) = fields.get("tag") {
                return Some((LiveCreateIngredient::Tag(tag.clone()), count));
            }
            for key in ["item", "id", "base", "items", "ingredient", "name"] {
                if let Some(nested) = fields.get(key) {
                    if let Some((ingredient, _)) = live_recipe_operand_ingredient(nested) {
                        return Some((ingredient, count));
                    }
                }
            }
            None
        }
        JsonValue::Array(items) => items.iter().find_map(live_recipe_operand_ingredient),
        _ => None,
    }
}

/// The item id one recipe output operand names, plus its amount.
#[cfg(feature = "mod-suite")]
fn live_recipe_operand_item(
    operand: &mod_adapter_core::data_loader::JsonValue,
) -> Option<(String, u32)> {
    use mod_adapter_core::data_loader::JsonValue;
    let count = live_recipe_operand_count(operand);
    match operand {
        JsonValue::String(name) => Some((name.clone(), count)),
        JsonValue::Object(fields) => {
            for key in ["item", "id", "result", "output", "name"] {
                if let Some(JsonValue::String(name)) = fields.get(key) {
                    return Some((name.clone(), count));
                }
            }
            for key in ["items", "results", "outputs", "value"] {
                if let Some(nested) = fields.get(key) {
                    if let Some(found) = live_recipe_operand_item(nested) {
                        return Some(found);
                    }
                }
            }
            None
        }
        JsonValue::Array(items) => items.iter().find_map(live_recipe_operand_item),
        _ => None,
    }
}

/// The `count`/`amount` one recipe operand declares, defaulting to one item.
#[cfg(feature = "mod-suite")]
fn live_recipe_operand_count(operand: &mod_adapter_core::data_loader::JsonValue) -> u32 {
    if let Some(fields) = operand.as_object() {
        for key in ["count", "amount"] {
            if let Some(count) = fields
                .get(key)
                .and_then(|value| value.as_u64())
                .filter(|&count| count > 0)
            {
                return u32::try_from(count).unwrap_or(u32::MAX);
            }
        }
    }
    1
}

/// An operand name resolved into an exact item id or a `#tag` probe.
#[cfg(feature = "mod-suite")]
fn live_recipe_ingredient_named(name: &str) -> Option<LiveCreateIngredient> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    match name.strip_prefix('#') {
        Some(tag) => Some(LiveCreateIngredient::Tag(tag.to_string())),
        None => name_to_item(name)
            .and_then(|item| u32::try_from(item).ok())
            .map(LiveCreateIngredient::Item),
    }
}

/// Memoizer key for one machine: the recipe types it processes, hashed so two
/// machines with the same binding set share a memo space and two with different
/// bindings never cross-hit.
#[cfg(feature = "mod-suite")]
fn live_machine_kind_key(recipe_types: &[String]) -> u32 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for recipe_type in recipe_types {
        for byte in recipe_type.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= u64::from(b':');
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash ^ (hash >> 32)) as u32
}


/// `true` when the tracked item satisfies `ingredient`: exact ids compare
/// numerically; `#tag` inputs probe the shared unified index through the
/// live item name so a mod JAR's `#c:`/`#forge:` table decides.
#[cfg(feature = "mod-suite")]
fn live_create_ingredient_matches(ingredient: &LiveCreateIngredient, item: i64) -> bool {
    match ingredient {
        LiveCreateIngredient::Item(id) => u32::try_from(item).ok() == Some(*id),
        LiveCreateIngredient::Tag(tag) => item_to_name(item)
            .is_some_and(|name| live_unified_tag_matches(TagDomain::Item, tag, name)),
    }
}

/// Items resting in a held-slot terminal. `progress` accrues rpm·ticks while a
/// powered machine two blocks above has a recipe type bound to it that matches
/// `items`; `active` pins the accruing row's catalog id so a changed match
/// restarts cleanly.
#[cfg(feature = "mod-suite")]
#[derive(Default)]
struct LiveCreateHeld {
    items: Vec<i64>,
    progress: f64,
    active: Option<u32>,
}

/// The item-transport contract one tracked block carries through the live
/// `SleepingTransport` layer. Moving ducts (belts, chutes, funnels) shift items
/// between cells; held-slot terminals (depot, basin) own the slots the rest of
/// the runtime (`held`, machine processing) understands.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveDuctKind {
    Belt,
    Chute,
    Funnel,
    BeltFunnel,
    Depot,
    Basin,
}

#[cfg(feature = "mod-suite")]
impl LiveDuctKind {
    /// `SleepingTransport` machine capacity for this duct — input and
    /// output FIFOs each hold at most this many item ids. A held terminal
    /// mirrors its slot count.
    fn capacity(self) -> u32 {
        match self {
            Self::Belt => 1,
            Self::Chute => 4,
            Self::Funnel | Self::BeltFunnel | Self::Depot => 1,
            Self::Basin => 9,
        }
    }

    fn uses_held_slots(self) -> bool {
        matches!(self, Self::Depot | Self::Basin)
    }

    /// Capacity of the `held` slot overlay — only a terminal owns one.
    fn held_capacity(self) -> usize {
        match self {
            Self::Basin => 9,
            _ => 1,
        }
    }
}

/// The item-transport role one block carries, derived from the facts the one
/// authoritative modded table transports for it rather than from its id.
///
/// Two independent fact sources decide it, both carried in the [`BlockDef`]:
/// the adapter's structural role (itself inferred from the JAR's blockstate
/// table, never from a name table here) and the property vocabulary the block's
/// own blockstate declares. A block the table does not hold — a kinetic part, a
/// casing, a processor — answers `None` and never becomes a duct.
///
/// The property reads are the transport vocabulary itself, not a block list:
/// `extracting` is the insert/extract mode a funnel state machine declares,
/// `shape` distinguishes a belt funnel's belt-side state machine
/// (`pulling`/`pushing`) from a chute's casing shape, `facing` is the mouth a
/// chute or funnel pushes through, and a held terminal is the processor whose
/// own `facing` can point down (it is the container, not the machine above it).
///
/// DEBT (AGENTS.md exception): the terminal's exact slot count belongs to its
/// block entity (`ContainerFacts.slot_count`), which the bytecode extractor
/// reports as `None` today, so [`LiveDuctKind::held_capacity`] keeps the
/// transport contract's slot count. The missing piece is a `container_slots`
/// column in `assets/block_behaviour_facts_*.json`'s block-entity rows.
#[cfg(feature = "mod-suite")]
fn live_duct_kind_for_def(
    def: &create_adapter::blockstates::BlockDef<create_adapter::blockstates::CreateBlockRole>,
) -> Option<LiveDuctKind> {
    use create_adapter::blockstates::CreateBlockRole as Role;
    let property = |name: &str| def.properties.iter().find(|prop| prop.name == name);
    match def.role {
        Role::Belt => Some(LiveDuctKind::Belt),
        Role::Transport => {
            if property("extracting").is_some() {
                return Some(LiveDuctKind::Funnel);
            }
            let belt_side_state_machine = property("shape").is_some_and(|shape| {
                shape
                    .values
                    .iter()
                    .any(|value| value.starts_with("pulling") || value.starts_with("pushing"))
            });
            if belt_side_state_machine {
                return Some(LiveDuctKind::BeltFunnel);
            }
            if property("facing").is_some() {
                return Some(LiveDuctKind::Chute);
            }
            Some(LiveDuctKind::Depot)
        }
        Role::Processor => property("facing")
            .filter(|facing| facing.values.iter().any(|value| value == "down"))
            .map(|_| LiveDuctKind::Basin),
        _ => None,
    }
}

/// [`live_duct_kind_for_def`] for a block id, resolved against the one
/// authoritative modded table.
#[cfg(feature = "mod-suite")]
fn live_duct_kind(block_id: &str) -> Option<LiveDuctKind> {
    let registry = live_create_block_registry()?;
    live_duct_kind_for_def(registry.block_def(block_id)?)
}

/// `(dx, dy, dz)` for a `facing` property value — all six directions so
/// chutes, funnels and belts share one mapping.
#[cfg(feature = "mod-suite")]
fn live_facing_offset(facing: &str) -> Option<(i32, i32, i32)> {
    RsDir::from_property(facing).map(RsDir::offset)
}

/// Live `CreateFactory` bound to the server world. `placed` mirrors every
/// modded block currently in the world (the authoritative set for
/// persistence); `dormant` marks the subset — water wheels with no adjacent
/// water — that are placed but intentionally NOT registered in the kinetic
/// graph so they contribute no RPM until flow arrives. `held` is the
/// terminal item slot state persisted beside `placed`; `duct_machines`
/// maps every item-transport cell onto its lazily-registered
/// `SleepingTransport` machine id. `machines`/`machine_recipes` are the
/// catalog snapshot (`machine_catalog_revision`) a machine poll reads.
#[cfg(feature = "mod-suite")]
struct LiveCreateRuntime {
    factory: create_adapter::factory::CreateFactory,
    placed: std::collections::BTreeMap<create_adapter::factory::DimBlockPos, u32>,
    dormant: std::collections::BTreeSet<create_adapter::factory::DimBlockPos>,
    held: std::collections::BTreeMap<create_adapter::factory::DimBlockPos, LiveCreateHeld>,
    duct_machines: std::collections::BTreeMap<create_adapter::factory::DimBlockPos, u32>,
    next_machine_id: u32,
    /// `block id -> recipe types its own facts bind` — the machines the mounted
    /// datapacks declared, never a table here.
    machines: BTreeMap<String, Vec<String>>,
    /// `recipe type -> rows` those machines run.
    machine_recipes: BTreeMap<String, Vec<LiveCreateRecipe>>,
    /// Catalog revision this runtime's snapshot was taken at.
    machine_catalog_revision: u64,
    /// Number of non-empty kinetic batches drained since boot (test hook).
    kinetic_batches_emitted: u64,
}

#[cfg(feature = "mod-suite")]
type FactoryPos = create_adapter::factory::DimBlockPos;

#[cfg(feature = "mod-suite")]
fn live_create_state() -> &'static Mutex<Option<LiveCreateRuntime>> {
    static RT: OnceLock<Mutex<Option<LiveCreateRuntime>>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(None))
}

#[cfg(feature = "mod-suite")]
fn live_create_runtime_init() -> Option<LiveCreateRuntime> {
    if !live_create_enabled() {
        return None;
    }
    // The runtime resolves every tracked cell against the SAME authoritative
    // table the plan and `/setblock` use, so a JAR-only Create block (the ~570
    // the 31-block catalog never listed) is a first-class cell instead of an
    // unknown state.
    Some(LiveCreateRuntime {
        factory: create_adapter::factory::CreateFactory::new(live_create_state_registry()),
        placed: std::collections::BTreeMap::new(),
        dormant: std::collections::BTreeSet::new(),
        held: std::collections::BTreeMap::new(),
        duct_machines: std::collections::BTreeMap::new(),
        next_machine_id: 1,
        machines: BTreeMap::new(),
        machine_recipes: BTreeMap::new(),
        machine_catalog_revision: u64::MAX,
        kinetic_batches_emitted: 0,
    })
}

/// Replace the runtime's machine snapshot with the catalog's current one when a
/// datapack fold moved the catalog on. Called once per processing pass (never
/// per machine), so a rescan after the runtime armed still reaches the world.
#[cfg(feature = "mod-suite")]
fn live_create_refresh_machines(rt: &mut LiveCreateRuntime) {
    let mut catalog = live_machine_catalog()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    catalog.report_if_empty();
    if rt.machine_catalog_revision == catalog.revision {
        return;
    }
    rt.machines = catalog.bindings.clone();
    rt.machine_recipes = catalog.recipes.clone();
    rt.machine_catalog_revision = catalog.revision;
    let mut bound: Vec<String> = rt
        .machines
        .iter()
        .filter(|(_, types)| !types.is_empty())
        .map(|(block_id, types)| format!("{block_id} -> {}", types.join("+")))
        .collect();
    bound.sort();
    let listed = bound.len().min(12);
    eprintln!(
        "[live-mods] machine catalog revision {}: {} machine(s) [{}{}], \
         {} recipe row(s) live",
        rt.machine_catalog_revision,
        bound.len(),
        bound[..listed].join(", "),
        if bound.len() > listed { ", ..." } else { "" },
        rt.machine_recipes.values().map(Vec::len).sum::<usize>(),
    );
}

/// Borrow the armed runtime, lazily arming it on first use. `None` when
/// Create is disabled — every caller treats that as a zero-cost no-op, so
/// default builds and unconfigured mod-suite builds stay byte-identical.
#[cfg(feature = "mod-suite")]
fn live_create_with<R>(f: impl FnOnce(&mut LiveCreateRuntime) -> R) -> Option<R> {
    if !live_create_enabled() {
        return None;
    }
    let mut guard = live_create_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = live_create_runtime_init();
    }
    guard.as_mut().map(f)
}
