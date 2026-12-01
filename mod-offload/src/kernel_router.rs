// SPDX-License-Identifier: LGPL-3.0-or-later

//! Structural routing from mod feature descriptions into shared simulation kernels.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    combat_motion::{ActionSpec, ActiveAction, Hand},
    contraption::{BlockCluster, Contraption, Pose},
    fluid_network::FluidNetwork,
    kinetic_graph::{KineticGraph, KineticNode},
    lazy_catchup::{catch_up_furnace, CatchUpLimits, FurnaceCatchUpState},
    logistics_graph::LogisticsGraph,
    me_network::{MeChannelGraph, MeNodeKind},
    recipe_processor::{Drive, Recipe, RecipeError, RecipeProcessor, Stack},
    sleeping_transport::SleepingTransport,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GraphDomain {
    Kinetic,
    Fluid,
    StorageMe,
    Energy,
    Mana,
    /// Package/stock/address logistics: item transport, stock requests, and
    /// addressable endpoints. See [`crate::logistics_graph`].
    Logistics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UniversalKernelKind {
    GraphNetwork(GraphDomain),
    DueProcessMachine,
    Subworld6Dof,
    ConservationTransfer,
    TrackGraph,
    TimelineAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModFeatureDescriptor {
    pub feature_id: String,
    pub has_network_ports: bool,
    pub network_domain: Option<GraphDomain>,
    pub processing_recipes: bool,
    pub sleep_on_idle: bool,
    pub subworld_assembly: bool,
    pub resource_ports: bool,
    pub track_node: bool,
    pub action_timeline: bool,
    pub unsupported_custom_hooks: Vec<String>,
}

impl ModFeatureDescriptor {
    pub fn new(feature_id: impl Into<String>) -> Self {
        Self {
            feature_id: feature_id.into(),
            has_network_ports: false,
            network_domain: None,
            processing_recipes: false,
            sleep_on_idle: false,
            subworld_assembly: false,
            resource_ports: false,
            track_node: false,
            action_timeline: false,
            unsupported_custom_hooks: Vec::new(),
        }
    }
}

/// Declarative structural profile; names are labels only and never affect routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureProfile {
    pub feature_id: String,
    pub network_domain: Option<GraphDomain>,
    pub processing_recipes: bool,
    pub sleep_on_idle: bool,
    pub subworld_assembly: bool,
    pub resource_ports: bool,
    pub track_node: bool,
    pub action_timeline: bool,
}

impl FeatureProfile {
    pub fn lower(&self) -> ModFeatureDescriptor {
        let mut d = ModFeatureDescriptor::new(self.feature_id.clone());
        d.has_network_ports = self.network_domain.is_some();
        d.network_domain = self.network_domain;
        d.processing_recipes = self.processing_recipes;
        d.sleep_on_idle = self.sleep_on_idle;
        d.subworld_assembly = self.subworld_assembly;
        d.resource_ports = self.resource_ports;
        d.track_node = self.track_node;
        d.action_timeline = self.action_timeline;
        d
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeclarativeProfile {
    pub features: Vec<FeatureProfile>,
}
impl DeclarativeProfile {
    pub fn lower(&self) -> Vec<ModFeatureDescriptor> {
        self.features.iter().map(FeatureProfile::lower).collect()
    }
}

/// Generic transport and structure capability of one extracted block or machine.
///
/// Domains are selected by the carrier the machine handles — kinetic stress,
/// fluid, energy, mana, ME content, or items/packages — never by a mod name,
/// registry path, or class name. [`Self::domains`] and [`Self::kernels`] are the
/// only translation from capability to [`UniversalKernelKind`], so an adapter
/// that extracts these booleans from a JAR needs no per-mod routing code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GraphCapability {
    /// Applies or accepts rotational stress on a kinetic graph.
    pub kinetic_stress: bool,
    /// Moves or stores fluid pressure/volume.
    pub fluid_pressure: bool,
    /// Loads or supplies FE-style energy.
    pub energy_fe: bool,
    /// Stores or moves pooled mana-style energy.
    pub mana_pool: bool,
    /// Exposes content channels over an ME-style storage graph.
    pub me_channels: bool,
    /// Moves items through a logistics network.
    pub item_transport: bool,
    /// Answers to package addresses (mail endpoint, interface, port).
    pub address_routing: bool,
    /// Issues stock requests for items it does not hold itself.
    pub stock_requests: bool,
    /// Bound to an extracted processing recipe.
    pub processes_recipes: bool,
    /// Goes dormant while it has nothing to do.
    pub sleeps_on_idle: bool,
    /// Assembles a moving subworld (contraption or vehicle frame).
    pub subworld_assembly: bool,
    /// Converts resources between containers (conservation transfer).
    pub resource_ports: bool,
    /// Occupies a node of a track graph.
    pub track_node: bool,
    /// Animates a timeline of actions.
    pub action_timeline: bool,
}

impl GraphCapability {
    /// Graph domains implied by the declared carriers, ascending.
    pub fn domains(&self) -> BTreeSet<GraphDomain> {
        let mut domains = BTreeSet::new();
        if self.kinetic_stress {
            domains.insert(GraphDomain::Kinetic);
        }
        if self.fluid_pressure {
            domains.insert(GraphDomain::Fluid);
        }
        if self.me_channels {
            domains.insert(GraphDomain::StorageMe);
        }
        if self.energy_fe {
            domains.insert(GraphDomain::Energy);
        }
        if self.mana_pool {
            domains.insert(GraphDomain::Mana);
        }
        if self.item_transport || self.address_routing || self.stock_requests {
            domains.insert(GraphDomain::Logistics);
        }
        domains
    }

    /// Universal kernels this capability selects, in [`targets`] order.
    pub fn kernels(&self) -> Vec<UniversalKernelKind> {
        let mut kernels: Vec<UniversalKernelKind> = self
            .domains()
            .into_iter()
            .map(UniversalKernelKind::GraphNetwork)
            .collect();
        if self.processes_recipes || self.sleeps_on_idle {
            kernels.push(UniversalKernelKind::DueProcessMachine);
        }
        if self.subworld_assembly {
            kernels.push(UniversalKernelKind::Subworld6Dof);
        }
        if self.resource_ports {
            kernels.push(UniversalKernelKind::ConservationTransfer);
        }
        if self.track_node {
            kernels.push(UniversalKernelKind::TrackGraph);
        }
        if self.action_timeline {
            kernels.push(UniversalKernelKind::TimelineAction);
        }
        kernels
    }
}

/// One declarative feature: an id and the capability facts extracted for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityFeature {
    pub feature_id: String,
    pub capability: GraphCapability,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapabilityProfile {
    pub features: Vec<CapabilityFeature>,
}
impl CapabilityProfile {
    pub fn lower(&self) -> Vec<CapabilityFeature> {
        self.features.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RouteHandle(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedBinding {
    pub mod_id: String,
    pub feature_id: String,
    pub handle: RouteHandle,
    pub target: UniversalKernelKind,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnroutedFeature {
    pub mod_id: String,
    pub feature_id: String,
    pub reason: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KernelRouteReport {
    pub routed: Vec<RoutedBinding>,
    pub unrouted_features: Vec<UnroutedFeature>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoutingBudget {
    pub max_features_per_mod: usize,
    pub max_total_routes: usize,
    pub max_nodes_per_tick: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouterError {
    BudgetExceeded,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RouterTickStats {
    pub sleeping: usize,
    pub woken: usize,
    pub routed_nodes_ticked: usize,
    pub budget_exhausted: bool,
}

#[derive(Default)]
struct Runtime {
    transport: Option<SleepingTransport>,
    recipes: Option<RecipeProcessor>,
    kinetic: Option<KineticGraph>,
    kinetic_dirty: bool,
    fluid: Option<FluidNetwork>,
    me: Option<MeChannelGraph>,
    me_dirty: bool,
    contraptions: Vec<Contraption>,
    actions: Vec<ActiveAction>,
    furnaces: Vec<(FurnaceCatchUpState, u64)>,
    logistics: Option<LogisticsGraph>,
}

fn furnace_can_progress(state: &FurnaceCatchUpState) -> bool {
    state.current_burn_remaining > 0
        || (state.input_count > 0
            && state.output_count < state.output_max_stack
            && state.fuel_count > 0
            && state.fuel_burn_ticks_each > 0)
}

#[derive(Default)]
pub struct ModKernelRouter {
    routes: BTreeMap<RouteHandle, RoutedBinding>,
    by_feature: BTreeMap<(String, String), RouteHandle>,
    runtimes: BTreeMap<String, Runtime>,
    next_handle: u32,
}

fn targets(d: &ModFeatureDescriptor) -> Vec<UniversalKernelKind> {
    let mut v = Vec::new();
    if d.has_network_ports {
        if let Some(domain) = d.network_domain {
            v.push(UniversalKernelKind::GraphNetwork(domain));
        }
    }
    if d.processing_recipes || d.sleep_on_idle {
        v.push(UniversalKernelKind::DueProcessMachine);
    }
    if d.subworld_assembly {
        v.push(UniversalKernelKind::Subworld6Dof);
    }
    if d.resource_ports {
        v.push(UniversalKernelKind::ConservationTransfer);
    }
    if d.track_node {
        v.push(UniversalKernelKind::TrackGraph);
    }
    if d.action_timeline {
        v.push(UniversalKernelKind::TimelineAction);
    }
    v
}

/// One feature awaiting routing. `unsupported` names why the feature cannot be
/// hosted at all; its targets still count against the route budget so a rejected
/// feature cannot smuggle extra routes in.
struct RouteRequest {
    feature_id: String,
    targets: Vec<UniversalKernelKind>,
    unsupported: Option<String>,
}

impl ModKernelRouter {
    pub fn register_mod_ir(
        &mut self,
        mod_id: &str,
        descriptors: Vec<ModFeatureDescriptor>,
        budget: RoutingBudget,
    ) -> Result<KernelRouteReport, RouterError> {
        let requests = descriptors
            .into_iter()
            .map(|descriptor| RouteRequest {
                targets: targets(&descriptor),
                unsupported: (!descriptor.unsupported_custom_hooks.is_empty()).then(|| {
                    format!(
                        "unsupported custom hooks: {}",
                        descriptor.unsupported_custom_hooks.join(", ")
                    )
                }),
                feature_id: descriptor.feature_id,
            })
            .collect();
        self.route_requests(mod_id, requests, budget)
    }

    /// Route declarative capability descriptors into universal kernels. Routing
    /// reads only the extracted capability booleans, so two mods that declare the
    /// same capabilities receive exactly the same kernels.
    pub fn register_capabilities(
        &mut self,
        mod_id: &str,
        features: Vec<CapabilityFeature>,
        budget: RoutingBudget,
    ) -> Result<KernelRouteReport, RouterError> {
        let requests = features
            .into_iter()
            .map(|feature| RouteRequest {
                targets: feature.capability.kernels(),
                unsupported: None,
                feature_id: feature.feature_id,
            })
            .collect();
        self.route_requests(mod_id, requests, budget)
    }

    fn route_requests(
        &mut self,
        mod_id: &str,
        requests: Vec<RouteRequest>,
        budget: RoutingBudget,
    ) -> Result<KernelRouteReport, RouterError> {
        if requests.len() > budget.max_features_per_mod
            || self.routes.len().saturating_add(
                requests
                    .iter()
                    .map(|request| request.targets.len())
                    .sum::<usize>(),
            ) > budget.max_total_routes
        {
            return Err(RouterError::BudgetExceeded);
        }
        let mut report = KernelRouteReport::default();
        for request in requests {
            let feature_id = request.feature_id;
            if let Some(reason) = request.unsupported {
                report.unrouted_features.push(UnroutedFeature {
                    mod_id: mod_id.into(),
                    feature_id,
                    reason,
                });
                continue;
            }
            if request.targets.is_empty() {
                report.unrouted_features.push(UnroutedFeature {
                    mod_id: mod_id.into(),
                    feature_id,
                    reason: "no supported structural traits".into(),
                });
                continue;
            }
            for target in request.targets {
                let Some(next) = self.next_handle.checked_add(1) else {
                    return Err(RouterError::BudgetExceeded);
                };
                let handle = RouteHandle(self.next_handle);
                self.next_handle = next;
                let binding = RoutedBinding {
                    mod_id: mod_id.into(),
                    feature_id: feature_id.clone(),
                    handle,
                    target,
                };
                self.routes.insert(handle, binding.clone());
                self.by_feature
                    .insert((mod_id.to_owned(), feature_id.clone()), handle);
                report.routed.push(binding);
            }
        }
        report.routed.sort_by(|a, b| {
            (&a.mod_id, &a.feature_id, a.target).cmp(&(&b.mod_id, &b.feature_id, b.target))
        });
        report
            .unrouted_features
            .sort_by(|a, b| (&a.mod_id, &a.feature_id).cmp(&(&b.mod_id, &b.feature_id)));
        Ok(report)
    }

    pub fn binding(&self, handle: RouteHandle) -> Option<&RoutedBinding> {
        self.routes.get(&handle)
    }
    pub fn handle(&self, mod_id: &str, feature_id: &str) -> Option<RouteHandle> {
        self.by_feature
            .get(&(mod_id.into(), feature_id.into()))
            .copied()
    }

    /// Advance bounded registered runtime work. Scheduled transport is advanced once
    /// per mod; dormant machines, clean graph topologies, idle actions, and stalled
    /// furnaces consume zero per-tick node budget.
    pub fn tick_routed_kernels(&mut self, now_tick: u64, budget: RoutingBudget) -> RouterTickStats {
        let mut stats = RouterTickStats::default();
        if self.runtimes.is_empty() {
            return stats;
        }
        if budget.max_nodes_per_tick == 0 {
            stats.budget_exhausted = true;
            return stats;
        }
        for runtime in self.runtimes.values_mut() {
            if stats.routed_nodes_ticked >= budget.max_nodes_per_tick {
                stats.budget_exhausted = true;
                break;
            }
            if let Some(t) = runtime.transport.as_mut() {
                let pending = t.next_wake_tick();
                if pending.is_some_and(|due| due <= now_tick) {
                    if let Ok(report) = t.advance_to(
                        now_tick,
                        budget.max_nodes_per_tick - stats.routed_nodes_ticked,
                    ) {
                        stats.woken += report.processed;
                        stats.routed_nodes_ticked += report.processed;
                    }
                } else {
                    stats.sleeping += 1;
                }
            }
            if let Some(g) = runtime.kinetic.as_ref() {
                if runtime.kinetic_dirty {
                    stats.routed_nodes_ticked = stats.routed_nodes_ticked.saturating_add(
                        g.tick().min(
                            budget
                                .max_nodes_per_tick
                                .saturating_sub(stats.routed_nodes_ticked),
                        ),
                    );
                    runtime.kinetic_dirty = false;
                } else {
                    stats.sleeping += 1;
                }
            }
            if let Some(f) = runtime.fluid.as_mut() {
                if stats.routed_nodes_ticked < budget.max_nodes_per_tick {
                    if f.step().is_some() {
                        stats.routed_nodes_ticked += 1;
                    } else {
                        stats.sleeping += 1;
                    }
                }
            }
            if let Some(m) = runtime.me.as_mut() {
                if runtime.me_dirty {
                    if stats.routed_nodes_ticked < budget.max_nodes_per_tick {
                        let allocation = m.solve_channels();
                        runtime.me_dirty = false;
                        if !allocation.online_devices.is_empty() || !allocation.conflicts.is_empty()
                        {
                            stats.routed_nodes_ticked += 1;
                        }
                    }
                } else {
                    stats.sleeping += 1;
                }
            }
            if let Some(r) = runtime.recipes.as_mut() {
                if stats.routed_nodes_ticked < budget.max_nodes_per_tick {
                    if r.next_due().is_some_and(|due| due <= now_tick) {
                        if r.step().is_some() {
                            stats.routed_nodes_ticked += 1;
                            stats.woken += 1;
                        }
                    } else {
                        stats.sleeping += 1;
                    }
                }
            }
            for action in &mut runtime.actions {
                if action.phase() == crate::combat_motion::ActionPhase::Idle {
                    stats.sleeping += 1;
                    continue;
                }
                if stats.routed_nodes_ticked >= budget.max_nodes_per_tick {
                    stats.budget_exhausted = true;
                    break;
                }
                let _ = action.advance_to(now_tick);
                stats.routed_nodes_ticked += 1;
            }
            if let Some(graph) = runtime.logistics.as_mut() {
                if stats.routed_nodes_ticked >= budget.max_nodes_per_tick {
                    stats.budget_exhausted = true;
                } else if graph.is_idle() {
                    stats.sleeping += 1;
                } else {
                    let report = graph.tick(1);
                    let touched = report
                        .moves
                        .max(usize::from(
                            report.delivered_items > 0
                                || report.returned_items > 0
                                || report.expired_packages > 0,
                        ))
                        .min(budget.max_nodes_per_tick - stats.routed_nodes_ticked);
                    stats.routed_nodes_ticked += touched;
                    if report.delivered_items > 0 || report.returned_items > 0 {
                        stats.woken += 1;
                    }
                }
            }
            if !runtime.contraptions.is_empty()
                && stats.routed_nodes_ticked < budget.max_nodes_per_tick
            {
                stats.routed_nodes_ticked += runtime
                    .contraptions
                    .len()
                    .min(budget.max_nodes_per_tick - stats.routed_nodes_ticked);
            }
            for (state, last_tick) in &mut runtime.furnaces {
                if !furnace_can_progress(state) {
                    *last_tick = (*last_tick).max(now_tick);
                    stats.sleeping += 1;
                    continue;
                }
                if *last_tick < now_tick && stats.routed_nodes_ticked < budget.max_nodes_per_tick {
                    let delta = now_tick - *last_tick;
                    *state = catch_up_furnace(
                        &CatchUpLimits {
                            enabled: true,
                            max_delta_ticks: delta,
                        },
                        state,
                        delta,
                    )
                    .state;
                    *last_tick = now_tick;
                    stats.routed_nodes_ticked += 1;
                    stats.woken += 1;
                }
            }
        }
        if stats.routed_nodes_ticked >= budget.max_nodes_per_tick {
            stats.budget_exhausted = true;
        }
        stats
    }

    /// Minimal explicit kernel attachment helpers used by adapters after structural routing.
    pub fn attach_sleeping_transport(&mut self, mod_id: &str, id: u32, delay: u64) -> bool {
        let runtime = self.runtimes.entry(mod_id.into()).or_default();
        let transport = runtime
            .transport
            .get_or_insert_with(SleepingTransport::default);
        transport.add_machine(id, 1, delay).is_ok()
    }
    pub fn insert_transport_item(&mut self, mod_id: &str, id: u32, item: u32) -> bool {
        self.runtimes
            .get_mut(mod_id)
            .and_then(|r| r.transport.as_mut())
            .is_some_and(|t| t.insert(id, item).is_ok())
    }
    pub fn attach_recipe_machine(
        &mut self,
        mod_id: &str,
        id: u32,
        input_capacity: u32,
        output_capacity: u32,
        recipes: Vec<Recipe>,
        drive: Drive,
    ) -> Result<(), RecipeError> {
        self.runtimes
            .entry(mod_id.into())
            .or_default()
            .recipes
            .get_or_insert_with(RecipeProcessor::default)
            .add_machine(id, input_capacity, output_capacity, recipes, drive)
    }
    pub fn insert_recipe_input(
        &mut self,
        mod_id: &str,
        id: u32,
        stack: Stack,
    ) -> Result<u32, RecipeError> {
        self.runtimes
            .get_mut(mod_id)
            .and_then(|r| r.recipes.as_mut())
            .ok_or(RecipeError::UnknownMachine)?
            .insert(id, stack)
    }
    pub fn attach_kinetic_node(&mut self, mod_id: &str, id: u32, node: KineticNode) -> bool {
        let runtime = self.runtimes.entry(mod_id.into()).or_default();
        let added = runtime
            .kinetic
            .get_or_insert_with(KineticGraph::default)
            .add_node(id, node)
            .is_ok();
        if added {
            runtime.kinetic_dirty = true;
        }
        added
    }
    pub fn attach_fluid_tank(&mut self, mod_id: &str, id: u32, capacity: u32) -> bool {
        self.runtimes
            .entry(mod_id.into())
            .or_default()
            .fluid
            .get_or_insert_with(FluidNetwork::default)
            .add_tank(id, capacity, 0)
            .is_ok()
    }
    pub fn attach_me_node(&mut self, mod_id: &str, id: u32, kind: MeNodeKind) -> bool {
        let runtime = self.runtimes.entry(mod_id.into()).or_default();
        let added = runtime
            .me
            .get_or_insert_with(MeChannelGraph::default)
            .add_node(id, kind)
            .is_ok();
        if added {
            runtime.me_dirty = true;
        }
        added
    }
    /// Hand one declarative logistics graph to the router. `tick_routed_kernels`
    /// then advances it inside the per-tick node budget, and an idle graph only
    /// reports dormancy instead of consuming budget.
    pub fn attach_logistics_graph(&mut self, mod_id: &str, graph: LogisticsGraph) -> bool {
        let runtime = self.runtimes.entry(mod_id.into()).or_default();
        if runtime.logistics.is_some() {
            return false;
        }
        runtime.logistics = Some(graph);
        true
    }
    pub fn logistics_graph(&self, mod_id: &str) -> Option<&LogisticsGraph> {
        self.runtimes.get(mod_id)?.logistics.as_ref()
    }
    pub fn logistics_graph_mut(&mut self, mod_id: &str) -> Option<&mut LogisticsGraph> {
        self.runtimes.get_mut(mod_id)?.logistics.as_mut()
    }
    pub fn attach_contraption(&mut self, mod_id: &str, cluster: BlockCluster, pose: Pose) {
        self.runtimes
            .entry(mod_id.into())
            .or_default()
            .contraptions
            .push(Contraption::new(cluster, pose));
    }
    pub fn attach_action(&mut self, mod_id: &str, spec: ActionSpec, start: u64) -> bool {
        if let Ok(action) = ActiveAction::start(spec, 1.0, start, Hand::MainHand) {
            self.runtimes
                .entry(mod_id.into())
                .or_default()
                .actions
                .push(action);
            true
        } else {
            false
        }
    }
    pub fn attach_furnace_catchup(
        &mut self,
        mod_id: &str,
        state: FurnaceCatchUpState,
        now_tick: u64,
    ) {
        self.runtimes
            .entry(mod_id.into())
            .or_default()
            .furnaces
            .push((state, now_tick));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logistics_graph::{
        DestinationSpec, FilterPredicate, ItemKey, LogisticsGraph, RelaySpec, StockAmount,
    };

    fn budget() -> RoutingBudget {
        RoutingBudget {
            max_features_per_mod: 8,
            max_total_routes: 32,
            max_nodes_per_tick: 32,
        }
    }

    fn full_capability() -> GraphCapability {
        GraphCapability {
            kinetic_stress: true,
            fluid_pressure: true,
            energy_fe: true,
            mana_pool: true,
            me_channels: true,
            item_transport: true,
            address_routing: true,
            stock_requests: true,
            processes_recipes: true,
            sleeps_on_idle: true,
            subworld_assembly: true,
            resource_ports: true,
            track_node: true,
            action_timeline: true,
        }
    }

    fn targets_of(router: &mut ModKernelRouter, mod_id: &str) -> BTreeSet<UniversalKernelKind> {
        router
            .register_capabilities(
                mod_id,
                vec![CapabilityFeature {
                    feature_id: "machine_core".into(),
                    capability: full_capability(),
                }],
                budget(),
            )
            .unwrap()
            .routed
            .iter()
            .map(|binding| binding.target)
            .collect()
    }

    #[test]
    fn capability_descriptors_route_to_every_domain_including_logistics() {
        let mut router = ModKernelRouter::default();
        let targets = targets_of(&mut router, "testmod");
        for domain in [
            GraphDomain::Kinetic,
            GraphDomain::Fluid,
            GraphDomain::StorageMe,
            GraphDomain::Energy,
            GraphDomain::Mana,
            GraphDomain::Logistics,
        ] {
            assert!(
                targets.contains(&UniversalKernelKind::GraphNetwork(domain)),
                "capability transport must select {domain:?}"
            );
        }
        for kind in [
            UniversalKernelKind::DueProcessMachine,
            UniversalKernelKind::Subworld6Dof,
            UniversalKernelKind::ConservationTransfer,
            UniversalKernelKind::TrackGraph,
            UniversalKernelKind::TimelineAction,
        ] {
            assert!(targets.contains(&kind), "capability must select {kind:?}");
        }
        assert_eq!(targets.len(), 11);
        // The routed handle is discoverable and stable for the feature.
        assert!(router.handle("testmod", "machine_core").is_some());
    }

    #[test]
    fn capability_routing_is_name_proof_across_mod_ids() {
        let mut first = ModKernelRouter::default();
        let mut second = ModKernelRouter::default();
        assert_eq!(
            targets_of(&mut first, "testmod"),
            targets_of(&mut second, "anothermod")
        );
        // A capability that carries no items never selects the logistics domain.
        let mut router = ModKernelRouter::default();
        let report = router
            .register_capabilities(
                "testmod",
                vec![CapabilityFeature {
                    feature_id: "shaft_only".into(),
                    capability: GraphCapability {
                        kinetic_stress: true,
                        ..GraphCapability::default()
                    },
                }],
                budget(),
            )
            .unwrap();
        assert_eq!(
            report
                .routed
                .iter()
                .map(|binding| binding.target)
                .collect::<Vec<_>>(),
            vec![UniversalKernelKind::GraphNetwork(GraphDomain::Kinetic)]
        );
    }

    #[test]
    fn stock_request_capabilities_route_to_the_logistics_graph_domain() {
        let mut router = ModKernelRouter::default();
        let report = router
            .register_capabilities(
                "testmod",
                vec![CapabilityFeature {
                    feature_id: "stock_endpoint".into(),
                    capability: GraphCapability {
                        stock_requests: true,
                        address_routing: true,
                        ..GraphCapability::default()
                    },
                }],
                budget(),
            )
            .unwrap();
        assert!(report.unrouted_features.is_empty());
        assert_eq!(report.routed.len(), 1);
        assert_eq!(
            report.routed[0].target,
            UniversalKernelKind::GraphNetwork(GraphDomain::Logistics)
        );
    }

    #[test]
    fn network_domain_logistics_routes_as_a_graph_network() {
        let mut router = ModKernelRouter::default();
        let mut descriptor = ModFeatureDescriptor::new("container_port");
        descriptor.has_network_ports = true;
        descriptor.network_domain = Some(GraphDomain::Logistics);
        let report = router
            .register_mod_ir("testmod", vec![descriptor], budget())
            .unwrap();
        assert_eq!(report.routed.len(), 1);
        assert_eq!(
            report.routed[0].target,
            UniversalKernelKind::GraphNetwork(GraphDomain::Logistics)
        );
    }

    fn attached_router() -> ModKernelRouter {
        // Source -> relay -> addressed endpoint, all identities supplied as data.
        let mut graph = LogisticsGraph::new();
        graph.add_source(1).unwrap();
        graph
            .add_relay(
                2,
                RelaySpec {
                    throughput_per_tick: 4,
                    transit_ticks: 0,
                },
            )
            .unwrap();
        graph
            .add_destination(
                3,
                DestinationSpec {
                    address: "testmod:post/dock".into(),
                    filter: FilterPredicate::ItemTag("#testmod:crate_ok".into()),
                    capacity: 8,
                },
            )
            .unwrap();
        graph.link(1, 2, 4).unwrap();
        graph.link(2, 3, 4).unwrap();
        let key = ItemKey::new("testmod:crate", 7);
        graph
            .deposit_stock(
                1,
                StockAmount {
                    key: key.clone(),
                    count: 3,
                    tags: vec!["testmod:crate_ok".into()],
                    component_keys: vec![],
                },
            )
            .unwrap();
        graph.dispatch(1, &key, 3, "testmod:post/*", 50).unwrap();
        let mut router = ModKernelRouter::default();
        assert!(router.attach_logistics_graph("testmod", graph));
        // A second graph for the same mod is rejected instead of replacing state.
        assert!(!router.attach_logistics_graph("testmod", LogisticsGraph::new()));
        router
    }

    #[test]
    fn attached_logistics_graph_advances_inside_the_router_tick_budget() {
        let mut router = attached_router();
        assert_eq!(
            router.logistics_graph("testmod").map(|g| g.package_count()),
            Some(1)
        );
        let first = router.tick_routed_kernels(10, budget());
        assert_eq!(first.routed_nodes_ticked, 1);
        let second = router.tick_routed_kernels(11, budget());
        assert_eq!(second.routed_nodes_ticked, 1);
        let third = router.tick_routed_kernels(12, budget());
        assert!(third.woken >= 1);

        let graph = router.logistics_graph("testmod").unwrap();
        assert_eq!(graph.destination_stored(3), Some(3));
        assert_eq!(graph.total_items(), 3);
        assert!(graph.is_idle());

        // An idle graph reports dormancy and costs no node budget.
        let idle = router.tick_routed_kernels(13, budget());
        assert_eq!(idle.routed_nodes_ticked, 0);
        assert!(idle.sleeping >= 1);
        assert!(router.logistics_graph_mut("testmod").is_some());
        assert!(router.logistics_graph("absentmod").is_none());
    }

    #[test]
    fn logistics_graph_ticks_are_bounded_by_the_node_budget() {
        let mut router = attached_router();
        let tiny = RoutingBudget {
            max_features_per_mod: 8,
            max_total_routes: 32,
            max_nodes_per_tick: 0,
        };
        let stats = router.tick_routed_kernels(10, tiny);
        assert!(stats.budget_exhausted);
        assert_eq!(stats.routed_nodes_ticked, 0);
        assert_eq!(
            router.logistics_graph("testmod").map(|g| g.tick_index()),
            Some(0)
        );
    }
}
