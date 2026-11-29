// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! `mod_adapter_core::engine_primitives` — declarative parallel engine
//! primitives for the unified mod API.
//!
//! The goal: ~80% of tech/machine/culinary mods (Create-style kinetic
//! factories, Farmer's Delight cooking pots and cutting boards,
//! Mekanism-style processors) run **natively at full speed with zero
//! per-tick guest callbacks**. A mod declares its machines as data —
//! storage specs, a [`RecipeProcessorSpec`], a [`KineticNodeSpec`], an
//! [`AnimatedBerSpec`] — and the host's `mod-offload` parallel regions
//! (server) and GPU instancing path (client) execute the pure steppers
//! below:
//!
//! * [`step_recipe_processor`] — multi-input item/fluid matching, optional
//!   heat-source / catalyst / power requirements *below* the block,
//!   container remainders (bowls, buckets), tick-duration progress, and
//!   output slots. Expresses the Farmer's Delight cooking pot, cutting
//!   board and Create press/mixer shapes.
//! * [`solve_kinetic_network`] — RPM + direction propagation across a
//!   shaft/cogwheel graph with per-node gear ratios and meshing reversal,
//!   plus stress supply/demand accounting that flags overstressed
//!   components and slows them proportionally.
//! * [`eval_animated_ber_transforms`] — client-side GPU-ready part
//!   transforms driven by live block-entity state: continuous axis
//!   rotation from `rpm × elapsed`, linear slides from `progress`, and
//!   static item-slot display offsets.
//!
//! Everything here is pure `std`, deterministic, and allocation-light —
//! the same functions run inside `mod_offload::RegionScheduler`
//! parallel regions on the server and inside the client render prep on
//! the GPU-prepare thread.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use megu_core::id::ResourceLocation;

// ---------------------------------------------------------------------------
// Shared value types
// ---------------------------------------------------------------------------

/// An item stack: registry id + count.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemStack {
    /// Item id (`"namespace:path"`).
    pub item: ResourceLocation,
    /// Stack size.
    pub count: u32,
}

impl ItemStack {
    /// A stack of `count` `item`.
    pub fn new(item: ResourceLocation, count: u32) -> Self {
        Self { item, count }
    }

    /// `true` when `count == 0` (treated as empty/absent everywhere).
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// A fluid quantity in whole millibuckets.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FluidStack {
    /// Fluid id (`"namespace:path"`).
    pub fluid: ResourceLocation,
    /// Amount in millibuckets (1 bucket = 1000 mB).
    pub mb: u64,
}

impl FluidStack {
    /// `amount` mB of `fluid`.
    pub fn new(fluid: ResourceLocation, mb: u64) -> Self {
        Self { fluid, mb }
    }

    /// `true` when `mb == 0`.
    pub fn is_empty(&self) -> bool {
        self.mb == 0
    }
}

// ---------------------------------------------------------------------------
// Storage / transport specs
// ---------------------------------------------------------------------------

/// Declarative item storage (input hoppers, internal buffers, output
/// slots). The host instantiates one per declared storage region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStorageSpec {
    /// Number of slots.
    pub slots: u32,
    /// Max stack size per slot (vanilla default 64; modded machines often
    /// declare 1 for recipe-shaped slots).
    pub max_stack: u32,
    /// Optional whitelist of acceptable item ids; `None` accepts all.
    pub allowed_items: Option<BTreeSet<ResourceLocation>>,
}

impl ItemStorageSpec {
    /// `true` when the spec is well-formed.
    pub fn is_valid(&self) -> bool {
        self.slots > 0 && self.max_stack > 0
    }
}

/// Declarative fluid tank.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluidTankSpec {
    /// Capacity in millibuckets.
    pub capacity_mb: u64,
    /// Optional whitelist of acceptable fluid ids; `None` accepts all.
    pub allowed_fluids: Option<BTreeSet<ResourceLocation>>,
}

impl FluidTankSpec {
    /// `true` when the spec is well-formed.
    pub fn is_valid(&self) -> bool {
        self.capacity_mb > 0
    }
}

/// Declarative energy buffer (FE/RF/EU normalized to FE by the host's
/// `capability_bus::EnergyConversionRates`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnergyBufferSpec {
    /// Stored-energy capacity in FE.
    pub capacity_fe: u64,
    /// Max FE accepted per tick.
    pub max_input_fe_per_tick: u64,
    /// Max FE emitted per tick.
    pub max_output_fe_per_tick: u64,
}

impl EnergyBufferSpec {
    /// `true` when the spec is well-formed.
    pub fn is_valid(&self) -> bool {
        self.capacity_fe > 0
    }
}

/// What a [`PipeNetworkSpec`] transports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PipeKind {
    /// Item pipes (hoppers, belts, chutes).
    Item,
    /// Fluid pipes.
    Fluid,
    /// Energy cables.
    Energy,
}

/// Declarative pipe/cable network: per-tick throughput budget and max
/// hop distance for routing. Actual routing is the host's job; the spec
/// pins the rate limits so balance math stays data-driven.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipeNetworkSpec {
    /// Transported resource kind.
    pub kind: PipeKind,
    /// Units moved per tick along the whole network (items: count,
    /// fluids: mB, energy: FE).
    pub throughput_per_tick: u64,
    /// Maximum pipe segments a packet may traverse before dropping.
    pub max_hops: u32,
}

impl PipeNetworkSpec {
    /// `true` when the spec is well-formed.
    pub fn is_valid(&self) -> bool {
        self.throughput_per_tick > 0 && self.max_hops > 0
    }
}

// ---------------------------------------------------------------------------
// RecipeProcessorSpec — the workhorse declarative machine
// ---------------------------------------------------------------------------

/// How a recipe's heat requirement is satisfied by the block *below* the
/// machine (cooking pot over a campfire, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeatRequirement {
    /// No heat needed (cutting board, mechanical press).
    None,
    /// Any heat-source block below satisfies it.
    AnyHeatBelow,
    /// A specific block below is required (e.g. a blaze burner).
    SpecificHeatBelow(ResourceLocation),
}

/// One item input line. `container` is the remainder returned to the
/// output side per unit consumed — a bowl for soup, a bucket for a fluid
/// container recipe, etc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeItemInput {
    /// Required item id.
    pub item: ResourceLocation,
    /// Units required per craft.
    pub count: u32,
    /// Item returned per unit consumed (container remainder); `None` for
    /// fully consumed inputs.
    pub container: Option<ResourceLocation>,
}

/// One fluid input line (mB per craft).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeFluidInput {
    /// Required fluid id.
    pub fluid: ResourceLocation,
    /// Millibuckets required per craft.
    pub mb: u64,
}

/// One output line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeOutput {
    /// Item output; `count` units of `item`.
    Item {
        /// Output item id.
        item: ResourceLocation,
        /// Units produced.
        count: u32,
    },
    /// Fluid output; `mb` millibuckets of `fluid`.
    Fluid {
        /// Output fluid id.
        fluid: ResourceLocation,
        /// Millibuckets produced.
        mb: u64,
    },
}

/// One declarative recipe inside a [`RecipeProcessorSpec`]. Recipes are
/// tried in declaration order — first full match wins, matching vanilla's
/// deterministic recipe iteration.
#[derive(Clone, Debug, PartialEq)]
pub struct RecipeSpec {
    /// Unique recipe id within the processor.
    pub id: ResourceLocation,
    /// Item inputs (aggregated by id before matching).
    pub item_inputs: Vec<RecipeItemInput>,
    /// Fluid inputs.
    pub fluid_inputs: Vec<RecipeFluidInput>,
    /// Heat requirement satisfied by the block below.
    pub heat: HeatRequirement,
    /// Optional catalyst block id required below the machine.
    pub catalyst_below: Option<ResourceLocation>,
    /// Whether the machine must be powered (kinetic drive connected).
    pub requires_power: bool,
    /// Ticks the recipe takes once started.
    pub duration_ticks: u32,
    /// What one completion produces.
    pub outputs: Vec<RecipeOutput>,
}

/// A complete declarative processor: which recipes it knows plus its
/// external-condition requirements are per-recipe, so one spec cleanly
/// covers mixed machines (a pot that boils some recipes and ferments
/// others).
#[derive(Clone, Debug, PartialEq)]
pub struct RecipeProcessorSpec {
    /// Processor type id (e.g. `"mymod:cooking_pot"`).
    pub processor: ResourceLocation,
    /// Candidate recipes, tried in order.
    pub recipes: Vec<RecipeSpec>,
}

/// Live input/output state of one processor instance. Pure data — the
/// host maps it onto its inventory/tank types; the stepper never touches
/// the world.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessorState {
    /// Input-side item stacks (consumed by matching recipes).
    pub input_items: Vec<ItemStack>,
    /// Input-side fluid stacks.
    pub input_fluids: Vec<FluidStack>,
    /// Output-side item stacks (produced; remainder lands here too).
    pub output_items: Vec<ItemStack>,
    /// Output-side fluid stacks.
    pub output_fluids: Vec<FluidStack>,
    /// Block id directly below the machine, if it is a heat source.
    /// `Some` satisfies [`HeatRequirement::AnyHeatBelow`].
    pub heat_source_below: Option<ResourceLocation>,
    /// Block id directly below the machine when it acts as a catalyst.
    pub catalyst_below: Option<ResourceLocation>,
    /// Whether the machine currently has kinetic/power drive.
    pub powered: bool,
    /// Ticks accumulated into the active recipe.
    pub progress_ticks: u32,
    /// Recipe currently in progress, if any.
    pub active_recipe: Option<ResourceLocation>,
}

/// Result of one [`step_recipe_processor`] call.
#[derive(Clone, Debug, PartialEq)]
pub enum StepOutcome {
    /// No recipe matched — nothing consumed, nothing produced.
    Idle,
    /// A recipe is mid-flight.
    Running {
        /// Active recipe id.
        recipe: ResourceLocation,
        /// Ticks accumulated so far.
        progress_ticks: u32,
        /// Required duration.
        duration_ticks: u32,
    },
    /// A recipe completed this step: inputs consumed, outputs and
    /// container remainders produced.
    Completed {
        /// Completed recipe id.
        recipe: ResourceLocation,
        /// Item outputs (merged where possible).
        produced_items: Vec<ItemStack>,
        /// Fluid outputs (merged where possible).
        produced_fluids: Vec<FluidStack>,
        /// Container remainders returned (bowls, buckets, …).
        remainders: Vec<ItemStack>,
    },
}

fn stack_total(stacks: &[ItemStack], item: &ResourceLocation) -> u64 {
    stacks
        .iter()
        .filter(|s| &s.item == item)
        .map(|s| s.count as u64)
        .sum()
}

fn fluid_total(stacks: &[FluidStack], fluid: &ResourceLocation) -> u64 {
    stacks
        .iter()
        .filter(|s| &s.fluid == fluid)
        .map(|s| s.mb)
        .sum()
}

/// `true` when `recipe`'s inputs are fully present in `state` and its
/// below-block conditions hold.
pub fn recipe_matches(state: &ProcessorState, recipe: &RecipeSpec) -> bool {
    // Aggregate item requirements by id first so two input lines of the
    // same item can't double-count one stack.
    let mut required: BTreeMap<&ResourceLocation, u64> = BTreeMap::new();
    for input in &recipe.item_inputs {
        *required.entry(&input.item).or_insert(0) += input.count as u64;
    }
    for (item, need) in required {
        if stack_total(&state.input_items, item) < need {
            return false;
        }
    }
    let mut required_fluids: BTreeMap<&ResourceLocation, u64> = BTreeMap::new();
    for input in &recipe.fluid_inputs {
        *required_fluids.entry(&input.fluid).or_insert(0) += input.mb;
    }
    for (fluid, need) in required_fluids {
        if fluid_total(&state.input_fluids, fluid) < need {
            return false;
        }
    }
    match &recipe.heat {
        HeatRequirement::None => {}
        HeatRequirement::AnyHeatBelow => {
            if state.heat_source_below.is_none() {
                return false;
            }
        }
        HeatRequirement::SpecificHeatBelow(want) => {
            if state.heat_source_below.as_ref() != Some(want) {
                return false;
            }
        }
    }
    if let Some(catalyst) = &recipe.catalyst_below {
        if state.catalyst_below.as_ref() != Some(catalyst) {
            return false;
        }
    }
    if recipe.requires_power && !state.powered {
        return false;
    }
    true
}

/// Find the first recipe (declaration order) that fully matches.
pub fn match_recipe<'a>(
    state: &ProcessorState,
    spec: &'a RecipeProcessorSpec,
) -> Option<&'a RecipeSpec> {
    spec.recipes.iter().find(|r| recipe_matches(state, r))
}

fn consume_items(state: &mut ProcessorState, recipe: &RecipeSpec) {
    for input in &recipe.item_inputs {
        let mut remaining = input.count;
        let mut i = 0;
        while remaining > 0 && i < state.input_items.len() {
            if state.input_items[i].item == input.item {
                let take = remaining.min(state.input_items[i].count);
                state.input_items[i].count -= take;
                remaining -= take;
            }
            i += 1;
        }
        state.input_items.retain(|s| !s.is_empty());
    }
}

fn consume_fluids(state: &mut ProcessorState, recipe: &RecipeSpec) {
    for input in &recipe.fluid_inputs {
        let mut remaining = input.mb;
        let mut i = 0;
        while remaining > 0 && i < state.input_fluids.len() {
            if state.input_fluids[i].fluid == input.fluid {
                let take = remaining.min(state.input_fluids[i].mb);
                state.input_fluids[i].mb -= take;
                remaining -= take;
            }
            i += 1;
        }
        state.input_fluids.retain(|s| !s.is_empty());
    }
}

fn push_item_merged(list: &mut Vec<ItemStack>, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    if let Some(existing) = list.iter_mut().find(|s| s.item == stack.item) {
        existing.count = existing.count.saturating_add(stack.count);
    } else {
        list.push(stack);
    }
}

fn push_fluid_merged(list: &mut Vec<FluidStack>, stack: FluidStack) {
    if stack.is_empty() {
        return;
    }
    if let Some(existing) = list.iter_mut().find(|s| s.fluid == stack.fluid) {
        existing.mb = existing.mb.saturating_add(stack.mb);
    } else {
        list.push(stack);
    }
}

/// Advance one processor instance by `ticks` ticks.
///
/// Semantics:
/// * If `active_recipe` no longer matches (inputs withdrawn), progress
///   resets and matching restarts from scratch — a half-cooked pot does
///   not resume into a different recipe.
/// * On completion, inputs are consumed, `outputs` are appended to the
///   output side (merged per id), and each item input's `container`
///   remainder is returned once per unit consumed.
pub fn step_recipe_processor(
    state: &mut ProcessorState,
    spec: &RecipeProcessorSpec,
    ticks: u32,
) -> StepOutcome {
    if ticks == 0 {
        return StepOutcome::Idle;
    }

    // Invalidate a stale active recipe, then find the current match.
    let still_matches = state
        .active_recipe
        .as_ref()
        .and_then(|id| spec.recipes.iter().find(|r| &r.id == id))
        .map_or(false, |r| recipe_matches(state, r));
    if state.active_recipe.is_some() && !still_matches {
        state.active_recipe = None;
        state.progress_ticks = 0;
    }

    let Some(recipe) = match_recipe(state, spec) else {
        // `active_recipe` was either already cleared above or never set —
        // with no match there is nothing to run.
        debug_assert!(state.active_recipe.is_none());
        return StepOutcome::Idle;
    };

    if state.active_recipe.as_ref() != Some(&recipe.id) {
        state.active_recipe = Some(recipe.id.clone());
        state.progress_ticks = 0;
    }
    state.progress_ticks = state.progress_ticks.saturating_add(ticks);

    if state.progress_ticks < recipe.duration_ticks {
        return StepOutcome::Running {
            recipe: recipe.id.clone(),
            progress_ticks: state.progress_ticks,
            duration_ticks: recipe.duration_ticks,
        };
    }

    // Complete: consume inputs, emit outputs + remainders.
    let recipe_id = recipe.id.clone();
    consume_items(state, recipe);
    consume_fluids(state, recipe);

    let mut produced_items = Vec::new();
    let mut produced_fluids = Vec::new();
    let mut remainders = Vec::new();
    for output in &recipe.outputs {
        match output {
            RecipeOutput::Item { item, count } => {
                produced_items.push(ItemStack::new(item.clone(), *count));
            }
            RecipeOutput::Fluid { fluid, mb } => {
                produced_fluids.push(FluidStack::new(fluid.clone(), *mb));
            }
        }
    }
    for input in &recipe.item_inputs {
        if let Some(container) = &input.container {
            // One remainder per consumed unit.
            remainders.push(ItemStack::new(container.clone(), input.count));
        }
    }
    for stack in &produced_items {
        push_item_merged(&mut state.output_items, stack.clone());
    }
    for stack in &produced_fluids {
        push_fluid_merged(&mut state.output_fluids, stack.clone());
    }
    for stack in &remainders {
        push_item_merged(&mut state.output_items, stack.clone());
    }

    state.progress_ticks = 0;
    state.active_recipe = None;

    StepOutcome::Completed {
        recipe: recipe_id,
        produced_items,
        produced_fluids,
        remainders,
    }
}

// ---------------------------------------------------------------------------
// KineticNodeSpec / solve_kinetic_network — RPM & direction solver
// ---------------------------------------------------------------------------

/// Shaft axis a kinetic node spins around.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShaftAxis {
    /// X axis.
    X,
    /// Y axis.
    Y,
    /// Z axis.
    Z,
}

/// One node in a declarative kinetic network (shaft segment, cogwheel,
/// gearbox, generator, or consumer).
#[derive(Clone, Debug, PartialEq)]
pub struct KineticNodeSpec {
    /// Host-assigned node id (dense `u32`, e.g. a packed chunk-local
    /// index).
    pub id: u32,
    /// Rotation axis.
    pub axis: ShaftAxis,
    /// RPM this node *sources* when it is a driver (water wheel, motor,
    /// creative source). `None` for pure consumers/passthroughs.
    pub source_rpm: Option<f64>,
    /// Stress units per tick this node *generates* (drivers/generators).
    /// Consumers leave this `0.0`.
    pub stress_capacity: f64,
    /// Stress units per tick this node *consumes* when running.
    pub stress_demand: f64,
    /// Gear ratio applied when RPM propagates INTO this node:
    /// `rpm_in × gear_ratio`. Negative values reverse direction.
    pub gear_ratio: f64,
}

impl KineticNodeSpec {
    /// `true` when this node drives the network (has a source RPM or
    /// generates stress).
    pub fn is_driver(&self) -> bool {
        self.source_rpm.is_some() || self.stress_capacity > 0.0
    }
}

/// An undirected adjacency between two kinetic nodes. `meshed` marks a
/// cogwheel mesh — RPM crossing a meshed edge flips sign (opposite
/// rotation), while a shaft/axle connection preserves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KineticEdge {
    /// First node id.
    pub a: u32,
    /// Second node id.
    pub b: u32,
    /// `true` when the edge represents meshed cogwheels (direction
    /// reverses); `false` for coaxial shafts.
    pub meshed: bool,
}

/// A declarative kinetic network: nodes + edges, all data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KineticNetwork {
    /// Nodes by id.
    pub nodes: BTreeMap<u32, KineticNodeSpec>,
    /// Undirected edges.
    pub edges: Vec<KineticEdge>,
}

/// Per-node solved state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KineticNodeSolution {
    /// Propagated RPM (signed: sign = direction). `0.0` when unpowered.
    pub rpm: f64,
    /// `1` / `-1` direction, `0` when unpowered.
    pub direction: i8,
    /// Speed factor applied for overstress `0.0..=1.0` (1.0 = full speed).
    pub speed_factor: f64,
    /// Effective RPM the node actually turns at (`rpm × speed_factor`).
    pub effective_rpm: f64,
    /// Whether the node is powered at all.
    pub powered: bool,
    /// Whether this node's component is overstressed.
    pub overstressed: bool,
}

/// Whole-network solve result.
#[derive(Clone, Debug, PartialEq)]
pub struct KineticNetworkSolution {
    /// Per-node solutions, keyed by node id.
    pub nodes: BTreeMap<u32, KineticNodeSolution>,
    /// Aggregate status.
    pub status: KineticStatus,
}

/// Aggregate network status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KineticStatus {
    /// No node receives RPM.
    Unpowered,
    /// Every powered component has sufficient stress.
    Stable,
    /// At least one component's demand exceeds supply; affected consumers
    /// run at reduced `speed_factor`.
    Overstressed,
}

/// Solve RPM/direction/stress for a whole [`KineticNetwork`]. Pure,
/// deterministic, O(V+E): multi-source BFS for RPM, then per-component
/// stress accounting.
pub fn solve_kinetic_network(net: &KineticNetwork) -> KineticNetworkSolution {
    // Adjacency: node -> [(neighbor, meshed)], sorted for determinism.
    let mut adj: BTreeMap<u32, Vec<(u32, bool)>> = BTreeMap::new();
    for edge in &net.edges {
        adj.entry(edge.a).or_default().push((edge.b, edge.meshed));
        adj.entry(edge.b).or_default().push((edge.a, edge.meshed));
    }
    for list in adj.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    // BFS propagate RPM from every driver. rpm_b = rpm_a * gear(b) *
    // (meshed ? -1 : +1). First writer wins; node ids iterate in sorted
    // order so multi-source networks resolve deterministically.
    let mut rpm: BTreeMap<u32, f64> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    for (id, node) in &net.nodes {
        if let Some(source) = node.source_rpm {
            rpm.insert(*id, source);
            queue.push_back(*id);
        }
    }
    while let Some(a) = queue.pop_front() {
        let Some(rpm_a) = rpm.get(&a).copied() else {
            continue;
        };
        let Some(neighbors) = adj.get(&a) else {
            continue;
        };
        for &(b, meshed) in neighbors {
            if rpm.contains_key(&b) {
                continue;
            }
            let Some(node_b) = net.nodes.get(&b) else {
                continue;
            };
            let sign = if meshed { -1.0 } else { 1.0 };
            let propagated = rpm_a * node_b.gear_ratio * sign;
            rpm.insert(b, propagated);
            queue.push_back(b);
        }
    }

    // Component stress accounting: group powered nodes by connectivity
    // (any edge, meshed or not). Supply = Σ stress_capacity of drivers in
    // the component; demand = Σ stress_demand of powered non-drivers.
    let mut component_of: BTreeMap<u32, usize> = BTreeMap::new();
    let mut components: Vec<Vec<u32>> = Vec::new();
    for &start in rpm.keys() {
        if component_of.contains_key(&start) {
            continue;
        }
        let comp_id = components.len();
        let mut members = Vec::new();
        let mut stack = vec![start];
        while let Some(n) = stack.pop() {
            if component_of.contains_key(&n) {
                continue;
            }
            component_of.insert(n, comp_id);
            members.push(n);
            if let Some(neighbors) = adj.get(&n) {
                for &(m, _) in neighbors {
                    if !component_of.contains_key(&m) {
                        stack.push(m);
                    }
                }
            }
        }
        components.push(members);
    }

    let mut per_node_factor: BTreeMap<u32, (f64, bool)> = BTreeMap::new();
    let mut any_overstressed = false;
    for members in &components {
        let mut supply = 0.0f64;
        let mut demand = 0.0f64;
        for &id in members {
            if let Some(node) = net.nodes.get(&id) {
                if node.is_driver() {
                    supply += node.stress_capacity.max(0.0);
                }
                if rpm.get(&id).map_or(false, |r| *r != 0.0) && node.stress_demand > 0.0 {
                    demand += node.stress_demand;
                }
            }
        }
        let factor = if demand > 0.0 {
            (supply / demand).min(1.0).max(0.0)
        } else {
            1.0
        };
        let overstressed = demand > supply && demand > 0.0;
        if overstressed {
            any_overstressed = true;
        }
        for &id in members {
            per_node_factor.insert(id, (factor, overstressed));
        }
    }

    let mut out = BTreeMap::new();
    let mut any_powered = false;
    for id in net.nodes.keys() {
        let rpm_val = rpm.get(id).copied().unwrap_or(0.0);
        let powered = rpm_val != 0.0;
        if powered {
            any_powered = true;
        }
        let (factor, overstressed) = per_node_factor
            .get(id)
            .copied()
            .unwrap_or((1.0, false));
        let direction = if rpm_val > 0.0 {
            1
        } else if rpm_val < 0.0 {
            -1
        } else {
            0
        };
        let effective = rpm_val * factor;
        out.insert(
            *id,
            KineticNodeSolution {
                rpm: rpm_val,
                direction,
                speed_factor: factor,
                effective_rpm: effective,
                powered,
                overstressed: overstressed && powered,
            },
        );
    }

    let status = if !any_powered {
        KineticStatus::Unpowered
    } else if any_overstressed {
        KineticStatus::Overstressed
    } else {
        KineticStatus::Stable
    };

    KineticNetworkSolution { nodes: out, status }
}

// ---------------------------------------------------------------------------
// AnimatedBerSpec — client GPU-ready declarative part transforms
// ---------------------------------------------------------------------------

/// One declarative transform applied to a BER part.
#[derive(Clone, Debug, PartialEq)]
pub enum BerTransformKind {
    /// Continuous rotation about `axis` (need not be normalized; angle is
    /// computed in the axis's own frame) at `rpm_scale` × the block
    /// entity's live RPM.
    Rotate {
        /// Rotation axis `[x, y, z]`.
        axis: [f32; 3],
        /// Multiplier on live RPM (gear steps: press head vs shaft).
        rpm_scale: f32,
    },
    /// Linear slide along `axis` from `from` to `to`, driven by
    /// `progress` clamped to `0.0..=1.0`.
    Slide {
        /// Slide axis `[x, y, z]` (typically a unit axis).
        axis: [f32; 3],
        /// Offset at `progress == 0`.
        from: f32,
        /// Offset at `progress == 1`.
        to: f32,
    },
    /// Static local offset — fixed trims, display pedestals.
    Offset {
        /// `[x, y, z]` offset in blocks.
        offset: [f32; 3],
    },
    /// Static item-slot display: the part renders the item stack in
    /// `slot` at `offset`, billboarded/laid flat per `scale`.
    ItemDisplay {
        /// Inventory slot index shown.
        slot: u8,
        /// `[x, y, z]` display offset in blocks.
        offset: [f32; 3],
        /// Display scale multiplier.
        scale: f32,
    },
}

/// One animated part: stable id + its transform description.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimatedBerPart {
    /// Stable part id within the spec (e.g. `"shaft"`, `"press_head"`).
    pub part_id: ResourceLocation,
    /// The declarative transform.
    pub transform: BerTransformKind,
}

/// A complete declarative BER animation spec — one per block-entity
/// type. The client evaluates it every render prep; the server never
/// sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimatedBerSpec {
    /// Parts in stable draw order.
    pub parts: Vec<AnimatedBerPart>,
}

/// Live block-entity state snapshot the spec evaluates against.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BerEvalState {
    /// Current RPM of the machine's kinetic network (signed).
    pub rpm: f32,
    /// Seconds since the BER started animating (or since last state
    /// sync for phase-locked parts).
    pub elapsed_seconds: f32,
    /// Recipe/process progress `0.0..=1.0` for slide transforms.
    pub progress: f32,
}

/// One evaluated part transform — GPU-ready: translation, axis-angle
/// rotation, optional item display.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedBerTransform {
    /// Part id from the spec.
    pub part_id: ResourceLocation,
    /// World-space (model-space) translation `[x, y, z]` in blocks.
    pub translation: [f32; 3],
    /// Rotation axis `[x, y, z]`.
    pub rotation_axis: [f32; 3],
    /// Rotation angle in radians about `rotation_axis`.
    pub rotation_angle_radians: f32,
    /// `Some(slot)` for [`BerTransformKind::ItemDisplay`] parts.
    pub item_slot: Option<u8>,
    /// Item display scale (`1.0` for non-item parts).
    pub item_scale: f32,
}

const TAU: f32 = std::f32::consts::TAU;
const RPM_TO_RAD_PER_SEC: f32 = TAU / 60.0;

/// Evaluate every part of `spec` against `state`. Pure and deterministic —
/// safe to run inside a parallel region or on the render-prep thread.
pub fn eval_animated_ber_transforms(
    spec: &AnimatedBerSpec,
    state: &BerEvalState,
) -> Vec<EvaluatedBerTransform> {
    let progress = state.progress.clamp(0.0, 1.0);
    spec.parts
        .iter()
        .map(|part| {
            let mut t = EvaluatedBerTransform {
                part_id: part.part_id.clone(),
                translation: [0.0; 3],
                rotation_axis: [0.0; 3],
                rotation_angle_radians: 0.0,
                item_slot: None,
                item_scale: 1.0,
            };
            match &part.transform {
                BerTransformKind::Rotate { axis, rpm_scale } => {
                    t.rotation_axis = *axis;
                    // angle = rpm * scale * seconds * 2π/60 — sign of rpm
                    // gives direction, so negative RPM reverses rotation.
                    t.rotation_angle_radians =
                        state.rpm * rpm_scale * state.elapsed_seconds * RPM_TO_RAD_PER_SEC;
                }
                BerTransformKind::Slide {
                    axis,
                    from,
                    to,
                } => {
                    let offset = from + (to - from) * progress;
                    t.translation = [
                        axis[0] * offset,
                        axis[1] * offset,
                        axis[2] * offset,
                    ];
                }
                BerTransformKind::Offset { offset } => {
                    t.translation = *offset;
                }
                BerTransformKind::ItemDisplay {
                    slot,
                    offset,
                    scale,
                } => {
                    t.translation = *offset;
                    t.item_slot = Some(*slot);
                    t.item_scale = *scale;
                }
            }
            t
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rl(text: &str) -> ResourceLocation {
        ResourceLocation::parse(text).expect("test id must parse")
    }

    fn stack(item: &str, count: u32) -> ItemStack {
        ItemStack::new(rl(item), count)
    }

    // -- storage specs ----------------------------------------------------

    #[test]
    fn storage_specs_validate() {
        assert!(ItemStorageSpec {
            slots: 9,
            max_stack: 64,
            allowed_items: None,
        }
        .is_valid());
        assert!(!ItemStorageSpec {
            slots: 0,
            max_stack: 64,
            allowed_items: None,
        }
        .is_valid());
        assert!(FluidTankSpec {
            capacity_mb: 8000,
            allowed_fluids: None,
        }
        .is_valid());
        assert!(EnergyBufferSpec {
            capacity_fe: 100_000,
            max_input_fe_per_tick: 2048,
            max_output_fe_per_tick: 2048,
        }
        .is_valid());
        assert!(PipeNetworkSpec {
            kind: PipeKind::Fluid,
            throughput_per_tick: 1000,
            max_hops: 16,
        }
        .is_valid());
    }

    // -- step_recipe_processor --------------------------------------------

    fn cooking_pot_spec() -> RecipeProcessorSpec {
        RecipeProcessorSpec {
            processor: rl("mymod:cooking_pot"),
            recipes: vec![
                // Farmer's-Delight-shaped: meal + cut veg + fluid, heat
                // below, bowl remainder, 100-tick cook.
                RecipeSpec {
                    id: rl("mymod:cooking/veggie_noodle"),
                    item_inputs: vec![
                        RecipeItemInput {
                            item: rl("minecraft:mushroom_stew"),
                            count: 1,
                            container: Some(rl("minecraft:bowl")),
                        },
                        RecipeItemInput {
                            item: rl("mymod:cut_cabbage"),
                            count: 3,
                            container: None,
                        },
                    ],
                    fluid_inputs: vec![RecipeFluidInput {
                        fluid: rl("minecraft:water"),
                        mb: 250,
                    }],
                    heat: HeatRequirement::AnyHeatBelow,
                    catalyst_below: None,
                    requires_power: false,
                    duration_ticks: 100,
                    outputs: vec![RecipeOutput::Item {
                        item: rl("mymod:veggie_noodle"),
                        count: 1,
                    }],
                },
            ],
        }
    }

    fn pot_state() -> ProcessorState {
        ProcessorState {
            input_items: vec![stack("minecraft:mushroom_stew", 1), stack("mymod:cut_cabbage", 3)],
            input_fluids: vec![FluidStack::new(rl("minecraft:water"), 250)],
            heat_source_below: Some(rl("minecraft:campfire")),
            ..ProcessorState::default()
        }
    }

    #[test]
    fn recipe_processor_requires_heat_and_inputs() {
        let spec = cooking_pot_spec();
        // No heat below → no match at all.
        let mut cold = pot_state();
        cold.heat_source_below = None;
        assert!(matches!(
            step_recipe_processor(&mut cold, &spec, 10),
            StepOutcome::Idle
        ));
        // Missing one cabbage → idle.
        let mut short = pot_state();
        short.input_items = vec![stack("minecraft:mushroom_stew", 1), stack("mymod:cut_cabbage", 2)];
        assert!(matches!(
            step_recipe_processor(&mut short, &spec, 10),
            StepOutcome::Idle
        ));
        // Insufficient fluid → idle.
        let mut dry = pot_state();
        dry.input_fluids = vec![FluidStack::new(rl("minecraft:water"), 249)];
        assert!(matches!(
            step_recipe_processor(&mut dry, &spec, 10),
            StepOutcome::Idle
        ));
    }

    #[test]
    fn recipe_processor_cooks_multi_input_with_container_remainder() {
        let spec = cooking_pot_spec();
        let mut state = pot_state();

        // First slice: starts the recipe, accumulates 60/100 ticks.
        let outcome = step_recipe_processor(&mut state, &spec, 60);
        match outcome {
            StepOutcome::Running {
                recipe,
                progress_ticks,
                duration_ticks,
            } => {
                assert_eq!(recipe, rl("mymod:cooking/veggie_noodle"));
                assert_eq!(progress_ticks, 60);
                assert_eq!(duration_ticks, 100);
            }
            other => panic!("expected Running, got {other:?}"),
        }
        assert_eq!(state.active_recipe, Some(rl("mymod:cooking/veggie_noodle")));
        // Inputs untouched while cooking.
        assert_eq!(state.input_items.len(), 2);

        // Second slice completes the cook.
        let outcome = step_recipe_processor(&mut state, &spec, 40);
        match outcome {
            StepOutcome::Completed {
                recipe,
                produced_items,
                produced_fluids,
                remainders,
            } => {
                assert_eq!(recipe, rl("mymod:cooking/veggie_noodle"));
                assert!(produced_items
                    .iter()
                    .any(|s| s.item == rl("mymod:veggie_noodle") && s.count == 1));
                assert!(produced_fluids.is_empty());
                // Container remainder: one bowl per consumed stew.
                assert_eq!(remainders, vec![stack("minecraft:bowl", 1)]);
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        // Inputs fully consumed; outputs hold the dish AND the bowl.
        assert!(state.input_items.is_empty());
        assert!(state.input_fluids.is_empty());
        assert!(state.output_items
            .iter()
            .any(|s| s.item == rl("mymod:veggie_noodle") && s.count == 1));
        assert!(state.output_items
            .iter()
            .any(|s| s.item == rl("minecraft:bowl") && s.count == 1));
        assert_eq!(state.progress_ticks, 0);
        assert_eq!(state.active_recipe, None);

        // Idle now — nothing left to cook.
        assert!(matches!(
            step_recipe_processor(&mut state, &spec, 10),
            StepOutcome::Idle
        ));
    }

    #[test]
    fn recipe_processor_resets_when_active_recipe_stops_matching() {
        let spec = cooking_pot_spec();
        let mut state = pot_state();
        step_recipe_processor(&mut state, &spec, 50);
        assert_eq!(state.progress_ticks, 50);
        // Pull the heat source mid-cook: recipe invalidates, progress resets.
        state.heat_source_below = None;
        assert!(matches!(
            step_recipe_processor(&mut state, &spec, 10),
            StepOutcome::Idle
        ));
        assert_eq!(state.progress_ticks, 0);
        assert_eq!(state.active_recipe, None);
        // Restore heat: recipe restarts from zero, does not resume at 50.
        state.heat_source_below = Some(rl("minecraft:campfire"));
        match step_recipe_processor(&mut state, &spec, 10) {
            StepOutcome::Running { progress_ticks, .. } => {
                assert_eq!(progress_ticks, 10);
            }
            other => panic!("expected Running restart, got {other:?}"),
        }
    }

    #[test]
    fn recipe_processor_requires_power_and_catalyst() {
        let mut spec = cooking_pot_spec();
        spec.recipes[0].requires_power = true;
        spec.recipes[0].catalyst_below = Some(rl("mymod:catalyst_block"));
        let mut state = pot_state();
        state.powered = false;
        state.catalyst_below = Some(rl("mymod:catalyst_block"));
        // Unpowered → idle even with everything else satisfied.
        assert!(matches!(
            step_recipe_processor(&mut state, &spec, 10),
            StepOutcome::Idle
        ));
        state.powered = true;
        // Wrong catalyst → idle.
        state.catalyst_below = Some(rl("minecraft:stone"));
        assert!(matches!(
            step_recipe_processor(&mut state, &spec, 10),
            StepOutcome::Idle
        ));
        state.catalyst_below = Some(rl("mymod:catalyst_block"));
        match step_recipe_processor(&mut state, &spec, 10) {
            StepOutcome::Running { .. } => {}
            other => panic!("expected Running, got {other:?}"),
        }
    }

    // -- solve_kinetic_network ---------------------------------------------

    fn kinetic_node(
        id: u32,
        source_rpm: Option<f64>,
        capacity: f64,
        demand: f64,
        gear_ratio: f64,
    ) -> KineticNodeSpec {
        KineticNodeSpec {
            id,
            axis: ShaftAxis::Y,
            source_rpm,
            stress_capacity: capacity,
            stress_demand: demand,
            gear_ratio,
        }
    }

    #[test]
    fn kinetic_propagates_rpm_ratio_and_mesh_reversal() {
        // motor(100rpm) --shaft--> cogA --mesh--> cogB(0.5 ratio)
        let mut net = KineticNetwork::default();
        net.nodes.insert(0, kinetic_node(0, Some(100.0), 32.0, 0.0, 1.0));
        net.nodes.insert(1, kinetic_node(1, None, 0.0, 8.0, 1.0));
        net.nodes.insert(2, kinetic_node(2, None, 0.0, 4.0, 0.5));
        net.edges.push(KineticEdge { a: 0, b: 1, meshed: false });
        net.edges.push(KineticEdge { a: 1, b: 2, meshed: true });

        let sol = solve_kinetic_network(&net);
        assert_eq!(sol.status, KineticStatus::Stable);

        let motor = sol.nodes[&0];
        assert_eq!(motor.rpm, 100.0);
        assert_eq!(motor.direction, 1);
        assert!(motor.powered);

        // Shaft preserves direction; gear ratio 1.0.
        let cog_a = sol.nodes[&1];
        assert_eq!(cog_a.rpm, 100.0);
        assert_eq!(cog_a.direction, 1);

        // Meshed cogwheel reverses direction AND applies its 0.5 ratio:
        // 100 * 0.5 * -1 = -50.
        let cog_b = sol.nodes[&2];
        assert_eq!(cog_b.rpm, -50.0);
        assert_eq!(cog_b.direction, -1);
        assert!(cog_b.powered);
        assert_eq!(cog_b.effective_rpm, -50.0);

        // Stress: supply 32, demand 8+4=12 → full speed.
        assert_eq!(cog_a.speed_factor, 1.0);
        assert_eq!(cog_b.speed_factor, 1.0);
        assert!(!cog_a.overstressed);
    }

    #[test]
    fn kinetic_detects_overstress_and_sheds_speed() {
        // 4 Su motor feeding 8 Su consumer → 50% speed, Overstressed.
        let mut net = KineticNetwork::default();
        net.nodes.insert(0, kinetic_node(0, Some(60.0), 4.0, 0.0, 1.0));
        net.nodes.insert(1, kinetic_node(1, None, 0.0, 8.0, 1.0));
        net.edges.push(KineticEdge { a: 0, b: 1, meshed: false });

        let sol = solve_kinetic_network(&net);
        assert_eq!(sol.status, KineticStatus::Overstressed);
        let consumer = sol.nodes[&1];
        assert!(consumer.powered);
        assert!(consumer.overstressed);
        assert_eq!(consumer.speed_factor, 0.5);
        // RPM propagates but effective speed is halved.
        assert_eq!(consumer.rpm, 60.0);
        assert_eq!(consumer.effective_rpm, 30.0);
    }

    #[test]
    fn kinetic_unpowered_and_isolated_nodes() {
        let mut net = KineticNetwork::default();
        net.nodes.insert(0, kinetic_node(0, None, 0.0, 4.0, 1.0));
        net.nodes.insert(1, kinetic_node(1, Some(40.0), 8.0, 0.0, 1.0));
        // No edges: node 1 powered alone, node 0 isolated.
        let sol = solve_kinetic_network(&net);
        assert_eq!(sol.nodes[&0].powered, false);
        assert_eq!(sol.nodes[&0].rpm, 0.0);
        assert_eq!(sol.nodes[&1].rpm, 40.0);
        assert_eq!(sol.status, KineticStatus::Stable);

        // Completely driverless network → Unpowered.
        let mut dead = KineticNetwork::default();
        dead.nodes.insert(0, kinetic_node(0, None, 0.0, 4.0, 1.0));
        dead.nodes.insert(1, kinetic_node(1, None, 0.0, 4.0, 1.0));
        dead.edges.push(KineticEdge { a: 0, b: 1, meshed: false });
        let sol = solve_kinetic_network(&dead);
        assert_eq!(sol.status, KineticStatus::Unpowered);
    }

    // -- eval_animated_ber_transforms --------------------------------------

    fn ber_spec() -> AnimatedBerSpec {
        AnimatedBerSpec {
            parts: vec![
                AnimatedBerPart {
                    part_id: rl("mymod:shaft"),
                    transform: BerTransformKind::Rotate {
                        axis: [0.0, 1.0, 0.0],
                        rpm_scale: 1.0,
                    },
                },
                AnimatedBerPart {
                    part_id: rl("mymod:press_head"),
                    transform: BerTransformKind::Slide {
                        axis: [0.0, 1.0, 0.0],
                        from: 0.0,
                        to: 0.5,
                    },
                },
                AnimatedBerPart {
                    part_id: rl("mymod:item_display"),
                    transform: BerTransformKind::ItemDisplay {
                        slot: 2,
                        offset: [0.25, 0.1, 0.0],
                        scale: 1.5,
                    },
                },
            ],
        }
    }

    #[test]
    fn animated_ber_rotation_angle_is_exact_rpm_times_seconds() {
        let spec = ber_spec();
        // 60 RPM for 0.5 s → exactly half a revolution = π radians.
        let state = BerEvalState {
            rpm: 60.0,
            elapsed_seconds: 0.5,
            progress: 0.0,
        };
        let out = eval_animated_ber_transforms(&spec, &state);
        assert_eq!(out.len(), 3);
        let shaft = &out[0];
        assert_eq!(shaft.part_id, rl("mymod:shaft"));
        assert_eq!(shaft.rotation_axis, [0.0, 1.0, 0.0]);
        assert!((shaft.rotation_angle_radians - std::f32::consts::PI).abs() < 1e-6);
        assert_eq!(shaft.item_slot, None);

        // Negative RPM reverses the angle sign.
        let state = BerEvalState {
            rpm: -30.0,
            elapsed_seconds: 1.0,
            progress: 0.0,
        };
        let out = eval_animated_ber_transforms(&spec, &state);
        // -30 * 1 * 1 * 2π/60 = -π.
        assert!((out[0].rotation_angle_radians + std::f32::consts::PI).abs() < 1e-6);

        // Zero elapsed → zero angle regardless of RPM.
        let state = BerEvalState {
            rpm: 120.0,
            elapsed_seconds: 0.0,
            progress: 0.0,
        };
        let out = eval_animated_ber_transforms(&spec, &state);
        assert_eq!(out[0].rotation_angle_radians, 0.0);
    }

    #[test]
    fn animated_ber_slide_and_item_display() {
        let spec = ber_spec();
        // progress 0.5 → slide halfway: 0.5 * 0.5 = 0.25 along Y.
        let state = BerEvalState {
            rpm: 0.0,
            elapsed_seconds: 0.0,
            progress: 0.5,
        };
        let out = eval_animated_ber_transforms(&spec, &state);
        let head = &out[1];
        assert_eq!(head.translation, [0.0, 0.25, 0.0]);
        assert_eq!(head.rotation_angle_radians, 0.0);

        // progress clamps: >1 behaves as 1.
        let state = BerEvalState {
            rpm: 0.0,
            elapsed_seconds: 0.0,
            progress: 1.7,
        };
        let out = eval_animated_ber_transforms(&spec, &state);
        assert_eq!(out[1].translation, [0.0, 0.5, 0.0]);

        // Item display carries slot + scale + static offset.
        let display = &out[2];
        assert_eq!(display.item_slot, Some(2));
        assert_eq!(display.item_scale, 1.5);
        assert_eq!(display.translation, [0.25, 0.1, 0.0]);
        assert_eq!(display.rotation_angle_radians, 0.0);
    }
}
