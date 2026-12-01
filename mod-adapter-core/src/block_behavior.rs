// SPDX-License-Identifier: LGPL-3.0-or-later

//! Data-driven block behaviour profiles extracted from a mod JAR's own facts.
//!
//! Vanilla and mods own a block's behaviour in code and in data, never in its
//! *name*: `BlockBehaviour.Properties.pushReaction/strength/noOcclusion`
//! (bytecode), blockstate property tables and block/item tags (datapack JSON),
//! recipe serializers and their recipe types (datapack JSON), and
//! `RegisterCapabilitiesEvent`/`BlockEntityType`/`RecipeType` registration calls
//! (bytecode). This module is the single owner of that fact set:
//!
//! - [`BlockBehaviorProfile`]: one block id -> its extracted facts plus the
//!   [`BehaviorProvenance`] each fact came from.
//! - [`MachineRecipeBinding`]: a recipe type bound to the block that processes
//!   it, with the evidence that bound them.
//! - [`BlockBehaviorProfileSet`]: the per-archive collection adapters consume
//!   instead of matching block names.
//! - [`JarBehaviorFacts`]: the registration-call/class-fact records
//!   [`crate::bytecode_property_extractor`] emits per `.class`.
//!
//! Every fact carries provenance so a `Bytecode`/`Datastate`/`Tag`/`Recipe`
//! verdict is distinguishable from the [`BehaviorProvenance::NameFallback`]
//! compatibility layer, which is consulted last and is always observable
//! through [`BlockBehaviorProfileSet::name_fallback_blocks`].
//!
//! Data-driven exceptions in this module are documented where they occur and are
//! debt, not parity completion: the culinary *heat* convention (see
//! [`heat_source_fact`]) is not a vanilla block property at all, so no pinned
//! artifact carries it today.

use std::collections::{BTreeMap, BTreeSet};

use crate::blockstates::PropertyDef;
use crate::data_loader::LoadedModData;

/// Where one behaviour fact came from, strongest first.
///
/// The ordering is the consultation order: a `Bytecode` fact wins over a
/// `Datastate` property, which wins over a `Tag`, which wins over a `Recipe`
/// declaration, and [`BehaviorProvenance::NameFallback`] is consulted only when
/// none of the four produced a fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BehaviorProvenance {
    /// Registration-call/class bytecode in the mod's own `.class` members.
    Bytecode,
    /// Blockstate property tables (`assets/<ns>/blockstates/*.json`).
    Datastate,
    /// Block/item tag membership (any namespace, including `c:` unions).
    Tag,
    /// Recipe JSON declaring the recipe type this block processes.
    Recipe,
    /// Compatibility keyword layer for blocks that shipped no fact at all.
    NameFallback,
}

impl BehaviorProvenance {
    /// Stable short spelling for logs and test reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bytecode => "bytecode",
            Self::Datastate => "datastate",
            Self::Tag => "tag",
            Self::Recipe => "recipe",
            Self::NameFallback => "name_fallback",
        }
    }
}

/// One face of a block; [`BlockFace::All`] means "every face".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockFace {
    All,
    Top,
    Bottom,
    North,
    South,
    East,
    West,
}

impl BlockFace {
    /// Parse the side spelling a registration call uses (`null` = all faces).
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "all" | "null" | "any" => Some(Self::All),
            "top" | "up" => Some(Self::Top),
            "bottom" | "down" => Some(Self::Bottom),
            "north" => Some(Self::North),
            "south" => Some(Self::South),
            "east" => Some(Self::East),
            "west" => Some(Self::West),
            _ => None,
        }
    }
}

/// A cross-mod block capability a block exposes through a registration call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CapabilityPort {
    ItemHandler,
    FluidHandler,
    EnergyHandler,
}

impl CapabilityPort {
    /// Recognise the capability a `RegisterCapabilitiesEvent` call wires up.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "itemhandler" => Some(Self::ItemHandler),
            "fluidhandler" => Some(Self::FluidHandler),
            "energyhandler" => Some(Self::EnergyHandler),
            _ => None,
        }
    }

    /// Stable short spelling for logs and test reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ItemHandler => "item_handler",
            Self::FluidHandler => "fluid_handler",
            Self::EnergyHandler => "energy_handler",
        }
    }
}

/// One face -> capability port the block exposes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortSpec {
    pub face: BlockFace,
    pub capability: CapabilityPort,
    pub provenance: BehaviorProvenance,
}

/// The vanilla `PushReaction` a block declares in its `BlockBehaviour`.
///
/// This is transported, never interpreted: `block` is what vanilla answers for
/// `minecraft:barrier`, so a consumer that needs "never moves" must consult the
/// block's hardness/`strength(-1)` fact as well instead of assuming this value
/// implies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockPushReaction {
    Normal,
    Destroy,
    Block,
    PushOnly,
    Ignore,
}

impl BlockPushReaction {
    /// Parse the spelling `assets/block_behaviour_facts_*.json` uses.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "normal" => Some(Self::Normal),
            "destroy" => Some(Self::Destroy),
            "block" => Some(Self::Block),
            "push_only" => Some(Self::PushOnly),
            "ignore" => Some(Self::Ignore),
            _ => None,
        }
    }

    /// Parse the `PushReaction` enum constant bytecode passes to
    /// `BlockBehaviour.Properties#pushReaction`.
    pub fn from_enum_constant(value: &str) -> Option<Self> {
        Self::parse(value)
    }

    /// Stable short spelling for logs and test reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Destroy => "destroy",
            Self::Block => "block",
            Self::PushOnly => "push_only",
            Self::Ignore => "ignore",
        }
    }
}

/// What a block does on a kinetic network, as its own properties declare it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KineticRole {
    /// Injects rotation: a positive `rpm` or `stress_capacity` property.
    Generate,
    /// Draws stress: a positive `stress_impact` property.
    Consume,
    /// Transmits rotation without a coefficient: a rotational `axis` property.
    Transmit,
}

/// Kinetic coefficients a block's blockstate properties establish.
#[derive(Clone, Debug, PartialEq)]
pub struct KineticFacts {
    pub role: KineticRole,
    pub base_rpm: Option<i32>,
    pub stress_capacity: Option<f64>,
    pub stress_impact: Option<f64>,
    /// Declared rotation axis (`x`/`y`/`z`) when the blockstate has one.
    pub axis: Option<String>,
    pub provenance: BehaviorProvenance,
}

/// Container shape of a block entity, when a registration fact carries it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ContainerFacts {
    pub slot_count: u16,
    /// Item ids or slot-size classes the container declares.
    pub slot_kinds: Vec<String>,
}

/// Culinary heat classification of one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatBehavior {
    /// Always emits heat regardless of state properties.
    AlwaysHeat,
    /// Emits heat while its `lit` property is `true` (or absent).
    LitGated,
    /// Conducts heat from a source one block further down.
    Conductor,
}

/// A heat classification plus where it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeatFact {
    pub behavior: HeatBehavior,
    pub provenance: BehaviorProvenance,
}

/// Evidence that bound a recipe type to a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BindingEvidence {
    /// Bytecode: the block's class references the recipe type's own class.
    RecipeTypeReference,
    /// The block declares the recipe type in its own JSON (`create_kinetics`).
    Declaration,
    /// The compatibility convention that bound them (`<stem>ing` serializer).
    NameConvention,
}

/// One recipe type bound to the block that processes it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MachineRecipeBinding {
    pub block_id: String,
    pub recipe_type: String,
    pub evidence: BindingEvidence,
    pub provenance: BehaviorProvenance,
}

impl MachineRecipeBinding {
    /// `true` when the binding rests on extracted facts rather than the
    /// compatibility convention.
    pub fn is_evidence_backed(&self) -> bool {
        self.provenance != BehaviorProvenance::NameFallback
    }
}

/// Everything the extractor learned about one block, with per-fact provenance.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BlockBehaviorProfile {
    pub block_id: String,
    pub kinetic: Option<KineticFacts>,
    pub push_reaction: Option<BlockPushReaction>,
    /// `true` when `strength(-1)`/`hardness < 0` made the block indestructible.
    pub indestructible: Option<bool>,
    pub no_occlusion: Option<bool>,
    pub light_level: Option<i32>,
    pub ports: Vec<PortSpec>,
    pub container: Option<ContainerFacts>,
    pub heat: Option<HeatFact>,
    /// JVM internal name of the block class that declared this block.
    pub block_class: Option<String>,
    /// `BlockEntityType` registry id listing this block, when one does.
    pub block_entity_type: Option<String>,
    /// Recipe classes the block's own bytecode references.
    pub recipe_evidence: Vec<String>,
    /// Fact name -> the provenance that produced it.
    pub provenance: BTreeMap<&'static str, BehaviorProvenance>,
}

impl BlockBehaviorProfile {
    /// Empty profile for `block_id`.
    pub fn new(block_id: impl Into<String>) -> Self {
        Self {
            block_id: block_id.into(),
            ..Self::default()
        }
    }

    /// Provenance recorded for `fact` (`"kinetic"`, `"ports"`, `"push_reaction"`,
    /// `"container"`, `"heat"`, `"recipe_binding"`), when the fact was present.
    pub fn provenance_of(&self, fact: &str) -> Option<BehaviorProvenance> {
        self.provenance.get(fact).copied()
    }

    /// Record a fact's provenance; a stronger source overwrites a weaker one.
    fn note(&mut self, fact: &'static str, provenance: BehaviorProvenance) {
        let slot = self.provenance.entry(fact).or_insert(provenance);
        if provenance < *slot {
            *slot = provenance;
        }
    }

    /// Whether the block's own facts say a contraption must leave it alone.
    ///
    /// Only the facts that actually mean "never relocated" count: an
    /// indestructible block (`strength(-1)`) or an explicit
    /// `PushReaction.IGNORE`. `PushReaction.BLOCK` does not, because vanilla
    /// spells `minecraft:barrier` that way and a contraption may still never
    /// pull it.
    pub fn is_immovable(&self) -> bool {
        self.indestructible == Some(true) || self.push_reaction == Some(BlockPushReaction::Ignore)
    }
}

/// Facts one `.class` member's registration calls and class header established.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct JarBlockFacts {
    /// Fully-namespaced block id (`namespace:path`).
    pub block_id: String,
    pub block_class: Option<String>,
    pub push_reaction: Option<BlockPushReaction>,
    pub destroy_time: Option<i32>,
    pub explosion_resistance: Option<i32>,
    pub no_occlusion: Option<bool>,
    pub light_level: Option<i32>,
    pub ports: Vec<PortSpec>,
    pub container_slots: Option<u16>,
    pub block_entity_type: Option<String>,
    /// Recipe classes the block class references (short class names).
    pub recipe_classes: Vec<String>,
}

/// One `RecipeType` registration: its id and the class that declares it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct JarRecipeTypeFact {
    pub recipe_type: String,
    pub class_name: String,
}

/// Everything the bytecode pass extracted for one archive.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct JarBehaviorFacts {
    /// Namespace the facts' block ids are qualified with.
    pub namespace: String,
    pub blocks: Vec<JarBlockFacts>,
    pub recipe_types: Vec<JarRecipeTypeFact>,
    /// `.class` members the pass could not read. Counted rather than dropped:
    /// a nonzero value means the fact set may be incomplete.
    pub rejected_classes: usize,
}

/// Per-archive behaviour profiles plus the recipe bindings between them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BlockBehaviorProfileSet {
    profiles: BTreeMap<String, BlockBehaviorProfile>,
    bindings: Vec<MachineRecipeBinding>,
    name_fallback: BTreeSet<String>,
}

impl BlockBehaviorProfileSet {
    /// Empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the set from a datapack/JAR `data/`+`assets/` scan: blockstate
    /// properties ([`BehaviorProvenance::Datastate`]), tag membership
    /// ([`BehaviorProvenance::Tag`]), and recipe JSON
    /// ([`BehaviorProvenance::Recipe`]).
    pub fn from_loaded_data(data: &LoadedModData) -> Self {
        let mut set = Self::new();
        for (block_id, properties) in &data.blockstates {
            let mut profile = BlockBehaviorProfile::new(block_id.clone());
            if let Some(kinetic) = kinetic_from_properties(properties) {
                profile.kinetic = Some(kinetic);
                profile.note("kinetic", BehaviorProvenance::Datastate);
            }
            set.insert(profile);
        }
        set.absorb_tag_facts(data);
        set.absorb_recipe_bindings(data);
        set
    }

    /// Fold a JAR's registration-call/class facts over the datapack facts.
    /// Bytecode is the stronger source: it overwrites a datastate or tag
    /// verdict for the same fact and records [`BehaviorProvenance::Bytecode`].
    pub fn extend_from_jar_facts(&mut self, facts: &JarBehaviorFacts) {
        for block in &facts.blocks {
            let id = if block.block_id.contains(':') {
                block.block_id.clone()
            } else if facts.namespace.is_empty() {
                block.block_id.clone()
            } else {
                format!("{}:{}", facts.namespace, block.block_id)
            };
            let profile = self
                .profiles
                .entry(id.clone())
                .or_insert_with(|| BlockBehaviorProfile::new(id.clone()));
            if let Some(reaction) = block.push_reaction {
                profile.push_reaction = Some(reaction);
                profile.note("push_reaction", BehaviorProvenance::Bytecode);
            }
            if let Some(destroy_time) = block.destroy_time {
                profile.indestructible = Some(destroy_time < 0);
                profile.note("hardness", BehaviorProvenance::Bytecode);
            }
            if let Some(no_occlusion) = block.no_occlusion {
                profile.no_occlusion = Some(no_occlusion);
                profile.note("no_occlusion", BehaviorProvenance::Bytecode);
            }
            if let Some(light_level) = block.light_level {
                profile.light_level = Some(light_level);
                profile.note("light_level", BehaviorProvenance::Bytecode);
            }
            if block.block_class.is_some() {
                profile.block_class = block.block_class.clone();
            }
            if block.block_entity_type.is_some() {
                profile.block_entity_type = block.block_entity_type.clone();
            }
            if let Some(slots) = block.container_slots {
                profile.container = Some(ContainerFacts {
                    slot_count: slots,
                    slot_kinds: Vec::new(),
                });
                profile.note("container", BehaviorProvenance::Bytecode);
            }
            if !block.ports.is_empty() {
                profile.ports = block.ports.clone();
                profile.note("ports", BehaviorProvenance::Bytecode);
            }
            for class in &block.recipe_classes {
                if !profile.recipe_evidence.contains(class) {
                    profile.recipe_evidence.push(class.clone());
                }
            }
            if !block.recipe_classes.is_empty() {
                profile.note("recipe_evidence", BehaviorProvenance::Bytecode);
            }
        }
        for recipe in &facts.recipe_types {
            if recipe.recipe_type.is_empty() {
                continue;
            }
            let recipe_type = if recipe.recipe_type.contains(':') {
                recipe.recipe_type.clone()
            } else if facts.namespace.is_empty() {
                recipe.recipe_type.clone()
            } else {
                format!("{}:{}", facts.namespace, recipe.recipe_type)
            };
            let class = short_class_name(&recipe.class_name);
            let blocks: Vec<String> = self
                .profiles
                .values()
                .filter(|profile| profile.recipe_evidence.iter().any(|seen| seen == &class))
                .map(|profile| profile.block_id.clone())
                .collect();
            for block_id in blocks {
                self.bind(
                    MachineRecipeBinding {
                        block_id,
                        recipe_type: recipe_type.clone(),
                        evidence: BindingEvidence::RecipeTypeReference,
                        provenance: BehaviorProvenance::Bytecode,
                    },
                    true,
                );
            }
        }
    }

    /// Insert or replace one profile.
    pub fn insert(&mut self, profile: BlockBehaviorProfile) {
        self.profiles.insert(profile.block_id.clone(), profile);
    }

    /// One profile by block id.
    pub fn profile(&self, block_id: &str) -> Option<&BlockBehaviorProfile> {
        self.profiles.get(block_id)
    }

    /// Every profile in block id order.
    pub fn profiles(&self) -> impl Iterator<Item = &BlockBehaviorProfile> {
        self.profiles.values()
    }

    /// Number of blocks carrying a profile.
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// `true` when the set carries no profile at all.
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Every recipe binding, in `(block_id, recipe_type)` order.
    pub fn bindings(&self) -> &[MachineRecipeBinding] {
        &self.bindings
    }

    /// Bindings whose block is `block_id`.
    pub fn bindings_for_block<'a>(
        &'a self,
        block_id: &'a str,
    ) -> impl Iterator<Item = &'a MachineRecipeBinding> + 'a {
        self.bindings
            .iter()
            .filter(move |binding| binding.block_id == block_id)
    }

    /// Recipe types `block_id` processes, in sorted order.
    pub fn recipe_types_for_block(&self, block_id: &str) -> Vec<String> {
        let mut types: Vec<String> = self
            .bindings_for_block(block_id)
            .map(|binding| binding.recipe_type.clone())
            .collect();
        types.sort();
        types.dedup();
        types
    }

    /// Heat classification for `block_id`, tag/policy only. Adapter callers that
    /// hold a profile set use [`Self::heat_fact`], which prefers bytecode facts.
    pub fn heat_fact(&self, block_id: &str) -> Option<HeatFact> {
        self.profile(block_id)
            .and_then(|profile| profile.heat)
            .or_else(|| policy_heat_fact(block_id))
    }

    /// Whether the block's own facts say a contraption must leave it alone.
    pub fn is_immovable(&self, block_id: &str) -> bool {
        self.profile(block_id)
            .is_some_and(BlockBehaviorProfile::is_immovable)
    }

    /// Blocks whose only classification came from the compatibility keyword
    /// layer. Never empty silently: adapters log this set.
    pub fn name_fallback_blocks(&self) -> &BTreeSet<String> {
        &self.name_fallback
    }

    /// Count the blocks whose strongest provenance is each [`BehaviorProvenance`],
    /// for logs and tests.
    pub fn provenance_summary(&self) -> BTreeMap<BehaviorProvenance, usize> {
        let mut summary = BTreeMap::new();
        for profile in self.profiles.values() {
            let provenance = profile
                .provenance
                .values()
                .copied()
                .min()
                .unwrap_or(BehaviorProvenance::NameFallback);
            *summary.entry(provenance).or_insert(0) += 1;
        }
        let orphaned = self
            .name_fallback
            .iter()
            .filter(|block_id| !self.profiles.contains_key(*block_id))
            .count();
        if orphaned > 0 {
            *summary.entry(BehaviorProvenance::NameFallback).or_insert(0) += orphaned;
        }
        summary
    }

    /// Record that `block_id` was classified by the compatibility keyword layer.
    pub fn note_name_fallback(&mut self, block_id: impl Into<String>) {
        self.name_fallback.insert(block_id.into());
    }

    /// Add one binding, keeping the strongest evidence for a repeated pair.
    pub fn bind(&mut self, binding: MachineRecipeBinding, replace: bool) {
        if let Some(existing) = self.bindings.iter_mut().find(|seen| {
            seen.block_id == binding.block_id && seen.recipe_type == binding.recipe_type
        }) {
            if replace && binding.provenance < existing.provenance {
                *existing = binding;
            }
            return;
        }
        self.bindings.push(binding);
        self.bindings
            .sort_by(|a, b| (&a.block_id, &a.recipe_type).cmp(&(&b.block_id, &b.recipe_type)));
    }

    fn absorb_tag_facts(&mut self, data: &LoadedModData) {
        for (tag, members) in &data.tags {
            // Only block tags can classify a block; an item tag that happens to
            // share the heat family's name must not.
            let path = tag.split_once(':').map(|(_, path)| path).unwrap_or(tag);
            if path
                .split_once('/')
                .is_some_and(|(folder, _)| folder != "block" && folder != "blocks")
            {
                continue;
            }
            let Some(heat) = heat_fact_for_tag(tag) else {
                continue;
            };
            for member in members {
                let member = member.strip_prefix('#').unwrap_or(member);
                if !data.blockstates.contains_key(member) {
                    continue;
                }
                let id = member.to_string();
                let profile = self
                    .profiles
                    .entry(id.clone())
                    .or_insert_with(|| BlockBehaviorProfile::new(id));
                profile.heat = Some(heat);
                profile.note("heat", BehaviorProvenance::Tag);
            }
        }
    }

    fn absorb_recipe_bindings(&mut self, data: &LoadedModData) {
        for recipe in &data.recipes {
            let Some((namespace, recipe_path)) = recipe.recipe_type.split_once(':') else {
                continue;
            };
            for (block_id, _) in &data.blockstates {
                let Some((block_namespace, block_path)) = block_id.split_once(':') else {
                    continue;
                };
                if block_namespace != namespace
                    || !serializer_convention_matches(recipe_path, block_path)
                {
                    continue;
                }
                let block_id = block_id.clone();
                let profile = self
                    .profiles
                    .entry(block_id.clone())
                    .or_insert_with(|| BlockBehaviorProfile::new(block_id.clone()));
                profile.note("recipe_binding", BehaviorProvenance::NameFallback);
                self.bind(
                    MachineRecipeBinding {
                        block_id: block_id.clone(),
                        recipe_type: recipe.recipe_type.clone(),
                        evidence: BindingEvidence::NameConvention,
                        provenance: BehaviorProvenance::NameFallback,
                    },
                    false,
                );
            }
        }
    }
}

/// Kinetic facts established by a blockstate property table.
///
/// The property names are the mod-ecosystem's kinetic vocabulary
/// (`rpm`/`stress_capacity`/`stress_impact`/`axis`), and only a property that
/// declares exactly one value can be read as a fixed coefficient.
pub fn kinetic_from_properties(properties: &[PropertyDef]) -> Option<KineticFacts> {
    let base_rpm = single_property_value(properties, "rpm")
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|&rpm| rpm > 0);
    let stress_capacity = positive_property_f64(properties, "stress_capacity");
    let stress_impact = positive_property_f64(properties, "stress_impact");
    let axis = property_axis(properties);
    let role = if base_rpm.is_some() || stress_capacity.is_some() {
        KineticRole::Generate
    } else if stress_impact.is_some() {
        KineticRole::Consume
    } else if properties
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case("axis") || p.name.eq_ignore_ascii_case("rpm"))
    {
        KineticRole::Transmit
    } else {
        return None;
    };
    Some(KineticFacts {
        role,
        base_rpm,
        stress_capacity,
        stress_impact,
        axis,
        provenance: BehaviorProvenance::Datastate,
    })
}

/// One value of a property that declares exactly one, or `None` when the
/// property is absent or variable.
pub fn single_property_value<'a>(properties: &'a [PropertyDef], name: &str) -> Option<&'a str> {
    properties
        .iter()
        .find(|prop| prop.name == name && prop.values.len() == 1)
        .map(|prop| prop.values[0].as_str())
}

/// A positive finite `f64` from a single-valued property.
pub fn positive_property_f64(properties: &[PropertyDef], name: &str) -> Option<f64> {
    single_property_value(properties, name)
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
}

/// The rotation axis a blockstate declares, from `axis` or a six-way `facing`.
pub fn property_axis(properties: &[PropertyDef]) -> Option<String> {
    if let Some(axis) = single_property_value(properties, "axis") {
        return Some(axis.to_ascii_lowercase());
    }
    match single_property_value(properties, "facing")? {
        "east" | "west" => Some("x".to_string()),
        "up" | "down" => Some("y".to_string()),
        "north" | "south" => Some("z".to_string()),
        _ => None,
    }
}

/// Heat fact a tag declares: `*:heat_sources` heats, `*:heat_conductors`
/// conducts, `*:campfires` heats (the vanilla campfire family a culinary mod
/// reuses).
fn heat_fact_for_tag(tag: &str) -> Option<HeatFact> {
    let path = tag.split_once(':').map(|(_, path)| path).unwrap_or(tag);
    // Tag ids keep the registry folder in a datapack scan (`ns:block/heat_sources`)
    // and drop it in the culinary registry (`ns:heat_sources`); the leaf is the
    // same either way.
    let path = path.rsplit('/').next().unwrap_or(path);
    if path == "heat_sources" {
        Some(HeatFact {
            behavior: HeatBehavior::AlwaysHeat,
            provenance: BehaviorProvenance::Tag,
        })
    } else if path == "heat_conductors" {
        Some(HeatFact {
            behavior: HeatBehavior::Conductor,
            provenance: BehaviorProvenance::Tag,
        })
    } else if path == "campfires" {
        Some(HeatFact {
            behavior: HeatBehavior::AlwaysHeat,
            provenance: BehaviorProvenance::Tag,
        })
    } else {
        None
    }
}

/// Heat classification for one block from tags and the interop policy.
///
/// Heat is a *culinary-mod* convention, not a vanilla block property: vanilla
/// carries no `heatSource` column in any block class and no vanilla block tag
/// lists heat emitters, so `assets/block_behaviour_facts_*.json` has no column
/// to read. The facts this function can use are therefore (1) the
/// `*:heat_sources`/`*:heat_conductors`/`*:campfires` tag families any mod or
/// datapack may declare and (2) [`HEAT_SOURCE_POLICY`], the documented
/// compatibility row set for the pre-tag generations of those blocks.
///
/// The policy is debt: the missing pipeline piece is a culinary oracle
/// (`tools/culinary_heat_facts.py`) that reads the audited culinary JAR's
/// `heat_sources` block tag plus the `lit` property of its stove-like blocks, so
/// the row set becomes a generated artifact instead of a table here.
///
/// `tags` is the culinary registry's [`crate::culinary_adapter::TagIndex`]
/// shape (`BTreeMap<String, BTreeSet<String>>`); datapack scans hand
/// [`BlockBehaviorProfileSet::from_loaded_data`] a [`LoadedModData`] whose tag
/// table is `BTreeMap<String, Vec<String>>`. Both are member lists — tag
/// membership is resolved here for the runtime state query and in
/// [`BlockBehaviorProfileSet::absorb_tag_facts`] for the extracted profile.
pub fn heat_source_fact(
    block_id: &str,
    tags: &BTreeMap<String, BTreeSet<String>>,
) -> Option<HeatFact> {
    // A block tagged as both a source and a conductor is a source: heat it
    // emits directly outweighs heat it merely relays.
    let mut best: Option<HeatFact> = None;
    for (tag, fact) in tags
        .keys()
        .filter_map(|tag| heat_fact_for_tag(tag).map(|fact| (tag, fact)))
    {
        if !tag_closure_contains(tags, tag, block_id) {
            continue;
        }
        let stronger = match best {
            None => true,
            Some(current) => heat_rank(fact.behavior) < heat_rank(current.behavior),
        };
        if stronger {
            best = Some(fact);
        }
    }
    best.or_else(|| policy_heat_fact(block_id))
}

/// Consultation order for the heat behaviours: a direct emitter first, a
/// lit-gated emitter next, a pure conductor last.
fn heat_rank(behavior: HeatBehavior) -> u8 {
    match behavior {
        HeatBehavior::AlwaysHeat => 0,
        HeatBehavior::LitGated => 1,
        HeatBehavior::Conductor => 2,
    }
}

/// [`heat_source_fact`] restricted to [`HEAT_SOURCE_POLICY`] (no tag index).
fn policy_heat_fact(block_id: &str) -> Option<HeatFact> {
    let (namespace, path) = block_id.split_once(':').unwrap_or(("", block_id));
    HEAT_SOURCE_POLICY
        .iter()
        .find(|row| {
            row.namespace.is_none_or(|ns| ns == namespace)
                && (row.path == path || row.path == block_id)
        })
        .map(|row| HeatFact {
            behavior: row.behavior,
            provenance: BehaviorProvenance::NameFallback,
        })
}

/// One [`HEAT_SOURCE_POLICY`] row.
struct HeatPolicyRow {
    /// Namespace the row applies to; `None` = every namespace.
    namespace: Option<&'static str>,
    /// Exact block path (or full id when `namespace` is `None` and the path is
    /// itself namespaced).
    path: &'static str,
    behavior: HeatBehavior,
}

/// Compatibility row set for culinary heat emitters that predate the
/// `#*:heat_sources` tag family. See [`heat_source_fact`] for why this is debt
/// and which extractor replaces it.
const HEAT_SOURCE_POLICY: &[HeatPolicyRow] = &[
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "campfire",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "soul_campfire",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "fire",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "soul_fire",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "magma_block",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "lava",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: Some("minecraft"),
        path: "lava_cauldron",
        behavior: HeatBehavior::AlwaysHeat,
    },
    HeatPolicyRow {
        namespace: None,
        path: "stove",
        behavior: HeatBehavior::LitGated,
    },
    HeatPolicyRow {
        namespace: None,
        path: "cooktop",
        behavior: HeatBehavior::LitGated,
    },
    HeatPolicyRow {
        namespace: None,
        path: "brazier",
        behavior: HeatBehavior::LitGated,
    },
];

/// Depth-bounded nested-tag membership test (`#` members recurse).
fn tag_closure_contains(
    tags: &BTreeMap<String, BTreeSet<String>>,
    tag: &str,
    member: &str,
) -> bool {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack = vec![tag.to_string()];
    while let Some(current) = stack.pop() {
        if !visited.insert(current.clone()) {
            continue;
        }
        let Some(members) = tags.get(&current) else {
            continue;
        };
        for entry in members {
            if entry == member {
                return true;
            }
            if let Some(nested) = entry.strip_prefix('#') {
                stack.push(nested.to_string());
            }
        }
    }
    false
}

/// The mod-ecosystem serializer convention: a machine block path and its
/// serializer path share a stem (`rolling_mill`/`rolling`, `mixer`/`mixing`).
///
/// This is the *last* binding evidence consulted and it is recorded as
/// [`BehaviorProvenance::NameFallback`]; bytecode that references the recipe
/// type's own class replaces it.
fn serializer_convention_matches(recipe_path: &str, block_path: &str) -> bool {
    if block_path.starts_with(recipe_path) || recipe_path.starts_with(block_path) {
        return true;
    }
    let stem = recipe_path.strip_suffix("ing").unwrap_or(recipe_path);
    !stem.is_empty() && (block_path.starts_with(stem) || stem.starts_with(block_path))
}

/// Last path segment of a JVM class name (`a/b/Blocks` -> `Blocks`), dropping a
/// nested-class suffix.
fn short_class_name(class_name: &str) -> String {
    let leaf = class_name.rsplit('/').next().unwrap_or(class_name);
    leaf.split('$').next().unwrap_or(leaf).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic archive in a namespace no adapter knows, whose block names
    /// say nothing true about the blocks.
    fn nonsense_archive() -> (LoadedModData, JarBehaviorFacts) {
        let mut data = LoadedModData::default();
        data.blockstates.insert(
            "zzzmod:widget_01".to_string(),
            vec![
                PropertyDef::new("rpm", &["32"]),
                PropertyDef::new("axis", &["y"]),
                PropertyDef::new("stress_capacity", &["64"]),
                PropertyDef::new("lit", &["true", "false"]),
            ],
        );
        // A block whose name advertises heat and a recipe type it does not have:
        // no property, tag, recipe or registration fact backs a single claim.
        data.blockstates
            .insert("zzzmod:stove_tank_pipe_shaft_ore".to_string(), Vec::new());
        data.tags.insert(
            "zzzmod:heat_sources".to_string(),
            vec!["zzzmod:widget_01".to_string()],
        );
        data.recipes.push(crate::data_loader::ParsedModRecipe {
            name: "zzzmod:smelting/plate".to_string(),
            recipe_type: "zzzmod:smelting".to_string(),
            recipe: mod_offload::recipe_processor::Recipe {
                id: 1,
                base_ticks: 200,
                inputs: Vec::new(),
                outputs: Vec::new(),
            },
        });
        let facts = JarBehaviorFacts {
            namespace: "zzzmod".to_string(),
            blocks: vec![
                JarBlockFacts {
                    block_id: "widget_01".to_string(),
                    block_class: Some("zzzmod/blocks/Gadget".to_string()),
                    push_reaction: Some(BlockPushReaction::Ignore),
                    destroy_time: Some(-1),
                    no_occlusion: Some(true),
                    light_level: Some(7),
                    ports: vec![PortSpec {
                        face: BlockFace::All,
                        capability: CapabilityPort::ItemHandler,
                        provenance: BehaviorProvenance::Bytecode,
                    }],
                    container_slots: Some(9),
                    recipe_classes: vec!["SmeltingRecipe".to_string()],
                    ..JarBlockFacts::default()
                },
                JarBlockFacts {
                    block_id: "stove_tank_pipe_shaft_ore".to_string(),
                    block_class: Some("zzzmod/blocks/Gadget".to_string()),
                    ..JarBlockFacts::default()
                },
            ],
            recipe_types: vec![JarRecipeTypeFact {
                recipe_type: "smelting".to_string(),
                class_name: "zzzmod/recipe/SmeltingRecipe".to_string(),
            }],
            rejected_classes: 0,
        };
        (data, facts)
    }

    #[test]
    fn nonsense_block_names_do_not_govern_facts() {
        let (data, facts) = nonsense_archive();
        let mut set = BlockBehaviorProfileSet::from_loaded_data(&data);
        set.extend_from_jar_facts(&facts);

        let widget = set.profile("zzzmod:widget_01").expect("widget profile");
        assert_eq!(
            widget.kinetic.as_ref().map(|k| k.role),
            Some(KineticRole::Generate)
        );
        assert_eq!(widget.kinetic.as_ref().and_then(|k| k.base_rpm), Some(32));
        assert_eq!(widget.push_reaction, Some(BlockPushReaction::Ignore));
        assert_eq!(widget.indestructible, Some(true));
        assert_eq!(widget.ports.len(), 1);
        assert_eq!(widget.ports[0].capability, CapabilityPort::ItemHandler);
        assert_eq!(widget.container.as_ref().map(|c| c.slot_count), Some(9));
        assert_eq!(
            widget.provenance_of("push_reaction"),
            Some(BehaviorProvenance::Bytecode)
        );
        assert_eq!(
            widget.provenance_of("kinetic"),
            Some(BehaviorProvenance::Datastate)
        );
        assert_eq!(
            set.recipe_types_for_block("zzzmod:widget_01"),
            vec!["zzzmod:smelting".to_string()]
        );
        assert_eq!(
            set.bindings()[0].evidence,
            BindingEvidence::RecipeTypeReference
        );
        assert!(set.bindings()[0].is_evidence_backed());
        assert_eq!(
            set.heat_fact("zzzmod:widget_01").map(|f| f.provenance),
            Some(BehaviorProvenance::Tag)
        );
        assert!(set.is_immovable("zzzmod:widget_01"));

        // The name says `stove`, `tank`, `pipe`, `shaft` and `ore`; nothing but
        // bytecode evidence exists, and bytecode says none of those things.
        let lookalike = set
            .profile("zzzmod:stove_tank_pipe_shaft_ore")
            .expect("lookalike profile");
        assert!(lookalike.kinetic.is_none());
        assert!(lookalike.ports.is_empty());
        assert!(lookalike.indestructible.is_none());
        assert!(!set.is_immovable("zzzmod:stove_tank_pipe_shaft_ore"));
        assert!(set
            .recipe_types_for_block("zzzmod:stove_tank_pipe_shaft_ore")
            .is_empty());
    }

    #[test]
    fn renamed_block_keeps_the_same_verdict() {
        let (data, facts) = nonsense_archive();
        let mut renamed = data.clone();
        let properties = renamed
            .blockstates
            .remove("zzzmod:widget_01")
            .expect("widget blockstate");
        renamed
            .blockstates
            .insert("zzzmod:qqq_000".to_string(), properties);
        renamed.tags.insert(
            "zzzmod:heat_sources".to_string(),
            vec!["zzzmod:qqq_000".to_string()],
        );
        let mut renamed_facts = facts.clone();
        for block in &mut renamed_facts.blocks {
            if block.block_id == "widget_01" {
                block.block_id = "qqq_000".to_string();
            }
        }

        let mut original = BlockBehaviorProfileSet::from_loaded_data(&data);
        original.extend_from_jar_facts(&facts);
        let mut renamed_set = BlockBehaviorProfileSet::from_loaded_data(&renamed);
        renamed_set.extend_from_jar_facts(&renamed_facts);

        let a = original.profile("zzzmod:widget_01").expect("original");
        let b = renamed_set.profile("zzzmod:qqq_000").expect("renamed");
        assert_eq!(a.kinetic, b.kinetic);
        assert_eq!(a.push_reaction, b.push_reaction);
        assert_eq!(a.ports, b.ports);
        assert_eq!(a.container, b.container);
        assert_eq!(a.indestructible, b.indestructible);
        assert_eq!(
            original.heat_fact("zzzmod:widget_01").map(|f| f.behavior),
            renamed_set.heat_fact("zzzmod:qqq_000").map(|f| f.behavior)
        );
        assert_eq!(
            original.recipe_types_for_block("zzzmod:widget_01"),
            renamed_set.recipe_types_for_block("zzzmod:qqq_000")
        );
    }

    #[test]
    fn kinetic_coefficients_come_from_single_valued_properties() {
        let fixed = vec![
            PropertyDef::new("stress_impact", &["6.5"]),
            PropertyDef::new("facing", &["north"]),
        ];
        let kinetic = kinetic_from_properties(&fixed).expect("consumer");
        assert_eq!(kinetic.role, KineticRole::Consume);
        assert_eq!(kinetic.stress_impact, Some(6.5));
        assert_eq!(kinetic.axis.as_deref(), Some("z"));

        // A variable property is not a coefficient, but it is still behaviour.
        let variable = vec![PropertyDef::new("rpm", &["64", "128"])];
        let kinetic = kinetic_from_properties(&variable).expect("variable");
        assert_eq!(kinetic.role, KineticRole::Transmit);
        assert_eq!(kinetic.base_rpm, None);

        assert!(kinetic_from_properties(&[PropertyDef::new("facing", &["north"])]).is_none());
    }

    #[test]
    fn heat_policy_and_tags_are_distinguishable() {
        let tags = BTreeMap::from([(
            "c:heat_sources".to_string(),
            BTreeSet::from(["zzzmod:oven".to_string()]),
        )]);
        assert_eq!(
            heat_source_fact("zzzmod:oven", &tags).map(|f| (f.behavior, f.provenance)),
            Some((HeatBehavior::AlwaysHeat, BehaviorProvenance::Tag))
        );
        assert_eq!(
            heat_source_fact("minecraft:campfire", &tags).map(|f| (f.behavior, f.provenance)),
            Some((HeatBehavior::AlwaysHeat, BehaviorProvenance::NameFallback))
        );
        assert_eq!(
            heat_source_fact("othermod:brazier", &tags).map(|f| f.behavior),
            Some(HeatBehavior::LitGated)
        );
        assert!(heat_source_fact("minecraft:stone", &tags).is_none());
        // A nested `#` member resolves through the same walk.
        let nested = BTreeMap::from([
            (
                "c:heat_sources".to_string(),
                BTreeSet::from(["#zzzmod:hot".to_string()]),
            ),
            (
                "zzzmod:hot".to_string(),
                BTreeSet::from(["zzzmod:burner".to_string()]),
            ),
        ]);
        assert!(heat_source_fact("zzzmod:burner", &nested).is_some());
    }
}
