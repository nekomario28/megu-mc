// SPDX-License-Identifier: LGPL-3.0-or-later

//! Create Mod factory adapter bridging world block edits onto `mod-offload`'s
//! region-isolated `KineticGraph`, `SleepingTransport`, `RecipeProcessor`, and
//! `FluidNetwork` kernels across arbitrary dynamic dimensions (`dim: i32`).
//!
//! Regions isolate scheduled work, not kinetic topology. Vanilla
//! `RotationPropagator` propagates rotation across chunk and region boundaries,
//! so a kinetic component — not the block that happens to host it — owns the
//! region whose graph solves it: every node of a connected network lives in the
//! graph of the component's lowest block coordinate, and a boundary edit
//! re-homes each resulting piece onto its own lowest region.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use megu_core::perf_kit::{
    BoundedScratchVec, CoalescedDeltaBatch, DirtyFingerprintGate, FingerprintBuilder,
    FingerprintStats,
};
use mod_adapter_core::capability_bus::{
    BlockCapabilityBus, BlockCoord, CapabilityFluidStack, CapabilityItemStack, FaceDirection,
    FluidTransferHandler, ItemTransferHandler, SimpleFluidTank, SimpleSlotInventory,
};
use mod_offload::fluid_network::FluidError;
use mod_offload::kinetic_graph::{GraphError, KineticNode, NetworkStatus, Solution};
use mod_offload::portal_link::{PortalGateLink, PortalLinkError, PortalLinkTable};
use mod_offload::recipe_processor::{Drive, Recipe, RecipeError, Stack};
use mod_offload::region_scheduler::{
    BatchReport, RegionBudget, RegionKey, RegionReport, RegionScheduler, MAX_BATCH_BYTES,
    MAX_BATCH_RECORDS,
};
use mod_offload::sleeping_transport::TransportError;

use crate::blockstates::{CreateBlockRegistry, CreateBlockRole};
use crate::create_compat::{create_gearbox_transfer_sign, CreateFace, CREATE_MAX_RPM};
use crate::portal_coupling::{
    create_portal_kinetic_candidates, PortalKineticBlock, PortalKineticEdge,
};

/// Create 6.0.x's default symmetric rotation-speed ceiling.
pub const CREATE_MAX_ROTATION_RPM: f64 = CREATE_MAX_RPM as f64;

/// Capacity (elements) the reconcile scratch vecs retain across calls —
/// past this, [`BoundedScratchVec::clear_bounded`] shrinks them back so a
/// one-off huge region doesn't inflate idle RSS.
const RECONCILE_SCRATCH_RETAIN: usize = 4096;

/// World-space block coordinate with arbitrary dynamic dimension ID (`0=Overworld`,
/// `1=Nether`, `2=End`, `3+=custom`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DimBlockPos {
    pub dim: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl DimBlockPos {
    pub const fn new(dim: i32, x: i32, y: i32, z: i32) -> Self {
        Self { dim, x, y, z }
    }

    pub fn region_key(self) -> RegionKey {
        RegionKey::for_block(self.dim, self.x, self.z)
    }

    pub const fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            dim: self.dim,
            x: self.x + dx,
            y: self.y + dy,
            z: self.z + dz,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    /// `x`/`y`/`z` axis name (`"x"`, `"y"`, `"z"`).
    pub fn name(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
        }
    }

    /// Parse `x`/`y`/`z` into an [`Axis`].
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            "z" => Some(Self::Z),
            _ => None,
        }
    }

    /// Component index (`x`->0, `y`->1, `z`->2) into `[f64; 3]` vectors.
    pub fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }

    fn from_prop(s: Option<&str>) -> Option<Self> {
        match s {
            Some("x") => Some(Self::X),
            Some("y") => Some(Self::Y),
            Some("z") => Some(Self::Z),
            _ => None,
        }
    }

    fn from_facing(s: Option<&str>) -> Option<Self> {
        match s {
            Some("east" | "west") => Some(Self::X),
            Some("up" | "down") => Some(Self::Y),
            Some("north" | "south") => Some(Self::Z),
            _ => None,
        }
    }

    fn unit_deltas(self) -> [(i32, i32, i32); 2] {
        match self {
            Self::X => [(1, 0, 0), (-1, 0, 0)],
            Self::Y => [(0, 1, 0), (0, -1, 0)],
            Self::Z => [(0, 0, 1), (0, 0, -1)],
        }
    }

    fn perpendicular_deltas(self) -> [(i32, i32, i32); 4] {
        match self {
            Self::X => [(0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)],
            Self::Y => [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)],
            Self::Z => [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0)],
        }
    }

    fn diagonal_deltas(self) -> [(i32, i32, i32); 4] {
        match self {
            Self::X => [(0, 1, 1), (0, 1, -1), (0, -1, 1), (0, -1, -1)],
            Self::Y => [(1, 0, 1), (1, 0, -1), (-1, 0, 1), (-1, 0, -1)],
            Self::Z => [(1, 1, 0), (1, -1, 0), (-1, 1, 0), (-1, -1, 0)],
        }
    }
}

/// Minimal BlockEntity UpdateTag delta emitted only when a node's solved
/// kinetic state changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KineticUpdateTag {
    pub pos: DimBlockPos,
    pub speed_rpm: f64,
    pub stress_capacity: f64,
    pub stress_load: f64,
    pub overstressed: bool,
}

#[derive(Clone, Copy, Debug)]
struct PlacedKinetic {
    id: u32,
    state_id: u32,
    role: CreateBlockRole,
    axis: Axis,
    powered: bool,
    stress_impact: f64,
    stress_capacity: f64,
    /// Region whose `KineticGraph` holds this node. Shared by every node of a
    /// connected component, and equal to the component's lowest block region.
    home: RegionKey,
}

/// Per-tick region execution summary returned by [`CreateFactory::step_tick`].
#[derive(Clone, Debug)]
pub struct RegionStepOutput {
    pub region: RegionKey,
    pub report: RegionReport,
    pub batch: BatchReport,
    pub s5_frame: Vec<u8>,
}

/// Native Rust Create factory engine owning a [`CreateBlockRegistry`] and a
/// [`RegionScheduler`] partitioned by `(dim, region_x, region_z)`.
pub struct CreateFactory {
    registry: CreateBlockRegistry,
    scheduler: RegionScheduler,
    active_regions: BTreeSet<RegionKey>,
    active_regions_last_tick: usize,
    next_node_id: u32,
    kinetics: HashMap<DimBlockPos, PlacedKinetic>,
    /// Kinetic edges in canonical `(min, max)` orientation. The ratio is
    /// stored as `speed[max] = speed[min] * ratio`, so a component that
    /// changes region graph replays the identical bits.
    kinetic_edges: BTreeMap<(DimBlockPos, DimBlockPos), f64>,
    /// Undirected adjacency mirror of [`Self::kinetic_edges`], letting a
    /// component be walked in O(members) when its home region changes.
    kinetic_neighbors: BTreeMap<DimBlockPos, BTreeSet<DimBlockPos>>,
    /// Placed kinetic nodes grouped by the region whose graph holds them —
    /// reconcile operates on one home region's node set at a time.
    nodes_by_region: BTreeMap<RegionKey, BTreeSet<DimBlockPos>>,
    /// Per-node publish gate: the committed fingerprint of each block
    /// entity's last-exported [`Solution`], replacing a full `Solution`
    /// map with 64-bit entries. A re-solved state whose fingerprint
    /// matches is skipped in O(1) — no UpdateTag is emitted.
    update_gate: DirtyFingerprintGate<DimBlockPos>,
    /// Last-write-wins UpdateTag accumulator for the per-tick sync flush;
    /// a node re-solved several times inside one window emits one delta.
    update_batch: CoalescedDeltaBatch<DimBlockPos, KineticUpdateTag>,
    processors_by_pos: HashMap<DimBlockPos, u32>,
    /// Belt segments marked as their line's controller. In Create only the
    /// controller segment of a belt applies kinetic stress; every other
    /// segment is stress-free.
    belt_controllers: BTreeSet<DimBlockPos>,
    /// Kinetic nodes whose solved (pre-clamp) speed exceeded Create's
    /// ±256 RPM ceiling — vanilla `RotationPropagator` destroys these
    /// blocks; the factory flags them for the caller to break.
    oversped_nodes: BTreeSet<DimBlockPos>,
    /// Regions whose batch queue may hold unexported records. Only work
    /// processed by `advance_to` (or an external `queue_delta`) pushes
    /// records, so a region absent from this set provably exports nothing
    /// and its `export_into` call is skipped in O(1).
    pending_exports: BTreeSet<RegionKey>,
    /// `export_into` calls skipped because the batch was provably empty.
    idle_export_skips: u64,
    /// Shared export window — one buffer for every region, every tick.
    export_scratch: BoundedScratchVec<u8>,
    /// Reusable region-node snapshot for [`Self::reconcile_stress_and_diffs`].
    reconcile_nodes: BoundedScratchVec<(DimBlockPos, PlacedKinetic)>,
    /// Reusable nominal-RPM snapshot for the same reconcile pass.
    reconcile_rpms: BoundedScratchVec<(PlacedKinetic, f64)>,
    /// Live portal gates bridging this factory's kinetic blocks across
    /// dimensions. Empty by default — with no gate registered every candidate
    /// query is one `is_empty` check, so a world without portals pays nothing
    /// and coincident coordinates in two dimensions stay unlinked.
    portal_links: PortalLinkTable,
}

impl CreateFactory {
    pub fn new(registry: CreateBlockRegistry) -> Self {
        let mut export_scratch = BoundedScratchVec::new();
        export_scratch.resize(MAX_BATCH_BYTES, 0);
        Self {
            registry,
            scheduler: RegionScheduler::default(),
            active_regions: BTreeSet::new(),
            active_regions_last_tick: 0,
            next_node_id: 1,
            kinetics: HashMap::new(),
            kinetic_edges: BTreeMap::new(),
            kinetic_neighbors: BTreeMap::new(),
            nodes_by_region: BTreeMap::new(),
            update_gate: DirtyFingerprintGate::new(),
            update_batch: CoalescedDeltaBatch::new(),
            processors_by_pos: HashMap::new(),
            belt_controllers: BTreeSet::new(),
            oversped_nodes: BTreeSet::new(),
            pending_exports: BTreeSet::new(),
            idle_export_skips: 0,
            export_scratch,
            reconcile_nodes: BoundedScratchVec::new(),
            reconcile_rpms: BoundedScratchVec::new(),
            portal_links: PortalLinkTable::new(),
        }
    }

    /// Build a factory whose registry merges the core `create:*` catalog with
    /// every [`crate::addon_profile::CreateAddonProfile`]'s flagship block
    /// definitions. Addon ids colliding with `create:*` or each other fail
    /// closed via [`crate::blockstates::RegistryError`].
    pub fn new_with_addons(
        base_state_id: u32,
        addons: &[crate::addon_profile::CreateAddonProfile],
    ) -> Result<Self, crate::blockstates::RegistryError> {
        Ok(Self::new(crate::addon_profile::create_registry_with_addons(
            base_state_id,
            addons,
        )?))
    }

    pub fn registry(&self) -> &CreateBlockRegistry {
        &self.registry
    }

    pub fn scheduler(&self) -> &RegionScheduler {
        &self.scheduler
    }

    pub fn scheduler_mut(&mut self) -> &mut RegionScheduler {
        // Direct region access can push batch records (`queue_delta`) or
        // reschedule work through paths the factory cannot see. Mark every
        // active region as possibly-pending so the next `step_tick`
        // re-checks them instead of skipping a queue that silently filled.
        self.pending_exports
            .extend(self.active_regions.iter().copied());
        &mut self.scheduler
    }

    pub fn kinetic_node_count(&self) -> usize {
        self.kinetics.len()
    }

    /// Skip/update counters for the UpdateTag publish gate: `skips` counts
    /// re-solved states identical to the last publish (no tag emitted),
    /// `updates` counts committed state changes.
    pub fn update_gate_stats(&self) -> FingerprintStats {
        self.update_gate.stats()
    }

    /// UpdateTags coalesced since the last
    /// [`drain_update_batch_into`](Self::drain_update_batch_into) flush.
    pub fn pending_update_deltas(&self) -> usize {
        self.update_batch.len()
    }

    /// Append every coalesced UpdateTag delta to `out` in sorted
    /// `DimBlockPos` order, emptying the batch — one tag per touched block
    /// entity no matter how many times it re-solved inside the window.
    pub fn drain_update_batch_into(&mut self, out: &mut Vec<(DimBlockPos, KineticUpdateTag)>) {
        self.update_batch.drain_sorted_into(out);
    }

    /// `export_into` calls skipped because the region's batch queue was
    /// provably empty — the measurable "idle regions cost O(1)" counter.
    pub fn idle_export_skips(&self) -> u64 {
        self.idle_export_skips
    }

    /// Active factory regions parked until a mutation or scheduled deadline.
    pub fn sleeping_regions(&self) -> usize {
        self.active_regions
            .iter()
            .filter(|&&key| self.scheduler.is_sleeping(key))
            .count()
    }

    /// Regions advanced during the most recent factory tick.
    pub fn active_regions_last_tick(&self) -> usize {
        self.active_regions_last_tick
    }

    pub fn kinetic_solution(&self, pos: DimBlockPos) -> Option<Solution> {
        let placed = self.kinetics.get(&pos)?;
        let region = self.scheduler.region(placed.home)?;
        region
            .kinetic
            .solution(placed.id)
            .map(clamp_create_solution)
    }

    /// Place or replace a Create block at `pos`, updating the kinetic graph
    /// topology and returning only the nodes whose solved state changed.
    pub fn place_block(&mut self, pos: DimBlockPos, state_id: u32) -> Vec<KineticUpdateTag> {
        let removed_diffs = if self.kinetics.contains_key(&pos) {
            // Re-placement keeps the segment's controller designation: the
            // mark belongs to the belt line's slot, not the block entity,
            // and `set_belt_controller` relies on it surviving the swap.
            let was_controller = self.belt_controllers.contains(&pos);
            let diffs = self.remove_block(pos);
            if was_controller {
                self.belt_controllers.insert(pos);
            }
            diffs
        } else {
            Vec::new()
        };
        let Some(entry) = self.registry.state(state_id) else {
            return Vec::new();
        };
        let Some(def) = self.registry.block_def_for_state(state_id) else {
            return Vec::new();
        };

        let axis = Axis::from_prop(entry.property("axis"))
            .or_else(|| Axis::from_facing(entry.property("facing")))
            .unwrap_or(Axis::Y);
        let powered = entry.property("powered") == Some("true");
        // Only a belt's controller segment contributes belt stress; plain
        // segments carry zero impact until `set_belt_controller` marks one.
        let stress_impact = if matches!(def.role, CreateBlockRole::Belt)
            && !self.belt_controllers.contains(&pos)
        {
            0.0
        } else {
            def.load_factor
        };

        let region_key = pos.region_key();
        self.active_regions.insert(region_key);

        let mut placed = PlacedKinetic {
            id: 0,
            state_id,
            role: def.role,
            axis,
            powered,
            stress_impact,
            stress_capacity: def.capacity_factor,
            home: region_key,
        };
        // Candidate links are pure geometry/role predicates: region membership
        // never gates an edge, because vanilla `RotationPropagator` propagates
        // rotation across chunk and region boundaries alike.
        let candidates = self.candidate_links(pos, placed);

        // The component, not the block, owns the region: the lowest block
        // region among its members keeps the choice deterministic and
        // independent of the order edits arrive in (a save replay sorts them).
        let mut home = region_key;
        for &(neighbor_pos, _) in &candidates {
            if let Some(neighbor) = self.kinetics.get(&neighbor_pos) {
                home = home.min(neighbor.home);
            }
        }
        placed.home = home;

        let input = kinetic_node_input(placed, 1.0);
        let region = self.scheduler.region_mut(home);
        // Draw ids until the graph accepts one: next_node_id wraps rather
        // than panicking past u32::MAX, and an id still live in the graph
        // is skipped (DuplicateNode) instead of panic-colliding. Any other
        // failure means the registry-derived input itself was rejected —
        // placement aborts rather than panicking.
        placed.id = loop {
            let id = self.next_node_id;
            self.next_node_id = self.next_node_id.wrapping_add(1).max(1);
            match region.kinetic.add_node(id, input) {
                Ok(()) => break id,
                Err(GraphError::DuplicateNode(_)) => continue,
                Err(_) => return Vec::new(),
            }
        };
        self.kinetics.insert(pos, placed);
        self.nodes_by_region.entry(home).or_default().insert(pos);

        // Move every joined component into `home` before wiring the new edges
        // so both endpoints of each edge share one graph. Components are
        // walked, not regions: two unrelated networks can already share a
        // region, and only the ones this block joins may move.
        let mut walked = BTreeSet::new();
        for &(neighbor_pos, _) in &candidates {
            if !walked.insert(neighbor_pos) {
                continue;
            }
            let Some(neighbor_home) = self.kinetics.get(&neighbor_pos).map(|node| node.home) else {
                continue;
            };
            let members = self.kinetic_component_members(neighbor_pos);
            walked.extend(members.iter().copied());
            if neighbor_home != home {
                self.relocate_kinetic_component(&members, home);
            }
        }

        for (neighbor_pos, ratio) in candidates {
            self.connect_kinetic_edge(home, pos, neighbor_pos, ratio);
        }

        let placed_diffs = self.reconcile_stress_and_diffs(&BTreeSet::from([home]));
        if removed_diffs.is_empty() {
            return placed_diffs;
        }
        let mut merged = BTreeMap::new();
        for tag in removed_diffs {
            merged.insert(tag.pos, tag);
        }
        for tag in placed_diffs {
            merged.insert(tag.pos, tag);
        }
        merged.into_values().collect()
    }

    /// Remove a placed Create block and re-solve affected components.
    pub fn remove_block(&mut self, pos: DimBlockPos) -> Vec<KineticUpdateTag> {
        let Some(removed) = self.kinetics.remove(&pos) else {
            return Vec::new();
        };
        self.update_gate.remove(&pos);
        self.update_batch.remove(&pos);
        self.belt_controllers.remove(&pos);
        self.oversped_nodes.remove(&pos);
        let survivors = self.unlink_kinetic_edges(pos);
        if let Some(region) = self.scheduler.region_mut_if_present(removed.home) {
            let _ = region.kinetic.remove_node(removed.id);
        }
        let emptied = match self.nodes_by_region.get_mut(&removed.home) {
            Some(bucket) => {
                bucket.remove(&pos);
                bucket.is_empty()
            }
            None => false,
        };
        if emptied {
            self.nodes_by_region.remove(&removed.home);
        }

        // Dropping one block splits its network: each surviving piece re-homes
        // onto its own lowest block region, so a boundary link that breaks
        // leaves the pieces solving (and reporting diffs) where they belong.
        let mut homes = BTreeSet::new();
        let mut walked = BTreeSet::new();
        for survivor in survivors {
            if !self.kinetics.contains_key(&survivor) || !walked.insert(survivor) {
                continue;
            }
            let members = self.kinetic_component_members(survivor);
            walked.extend(members.iter().copied());
            let home = members
                .iter()
                .map(|member| member.region_key())
                .min()
                .unwrap_or(removed.home);
            if self
                .kinetics
                .get(&survivor)
                .is_some_and(|placed| placed.home != home)
            {
                self.relocate_kinetic_component(&members, home);
            }
            homes.insert(home);
        }

        self.reconcile_stress_and_diffs(&homes)
    }

    /// Cycle a block's rotation property (Create wrench action) and update
    /// topology — `axis` for shafts/cogs, `facing` for wheels/cranks.
    pub fn wrench_rotate(&mut self, pos: DimBlockPos) -> Option<(u32, Vec<KineticUpdateTag>)> {
        let current_state = self.kinetics.get(&pos)?.state_id;
        let next_state = self
            .registry
            .cycle_property(current_state, "axis")
            .or_else(|| self.registry.cycle_property(current_state, "facing"))?;
        let diffs = self.place_block(pos, next_state);
        Some((next_state, diffs))
    }

    /// Mark or unmark the belt controller segment at `pos`. In Create only
    /// the controller segment of a belt line applies kinetic stress —
    /// every other segment is stress-free. Re-places the block so the
    /// solved network picks up the changed load; returns the UpdateTag
    /// diffs (empty when `pos` is not a placed belt).
    pub fn set_belt_controller(
        &mut self,
        pos: DimBlockPos,
        controller: bool,
    ) -> Vec<KineticUpdateTag> {
        let Some(placed) = self.kinetics.get(&pos) else {
            return Vec::new();
        };
        if placed.role != CreateBlockRole::Belt {
            return Vec::new();
        }
        if controller {
            self.belt_controllers.insert(pos);
        } else {
            self.belt_controllers.remove(&pos);
        }
        let state_id = placed.state_id;
        self.place_block(pos, state_id)
    }

    /// `true` while the kinetic node at `pos` is flagged over-speed: its
    /// solved pre-clamp speed exceeded Create's ±256 RPM ceiling, matching
    /// the destructive over-speed check in vanilla `RotationPropagator`.
    /// The flag persists until the block is replaced or removed.
    pub fn is_kinetic_node_oversped(&self, pos: DimBlockPos) -> bool {
        self.oversped_nodes.contains(&pos)
    }

    /// Positions of every kinetic node currently flagged over-speed.
    pub fn oversped_kinetic_nodes(&self) -> impl Iterator<Item = DimBlockPos> + '_ {
        self.oversped_nodes.iter().copied()
    }

    /// Set a block's redstone `powered` property (Clutch / Gearshift) and re-solve.
    pub fn set_powered(
        &mut self,
        pos: DimBlockPos,
        powered: bool,
    ) -> Option<(u32, Vec<KineticUpdateTag>)> {
        let current_state = self.kinetics.get(&pos)?.state_id;
        let next_state = self.registry.with_property(
            current_state,
            "powered",
            if powered { "true" } else { "false" },
        )?;
        let diffs = self.place_block(pos, next_state);
        Some((next_state, diffs))
    }

    /// Register or replace one portal gate and reconcile the blocks already
    /// standing in its apertures.
    ///
    /// Kinetic coupling is topology, not work scheduling: a gate that appears
    /// after both sides were built has to join the two components now, so this
    /// re-places every block whose step crosses this gate — the ordinary
    /// placement path, portal branch included — and reports the nodes whose
    /// solved state changed.
    pub fn upsert_portal_gate(
        &mut self,
        gate: PortalGateLink,
    ) -> Result<Vec<KineticUpdateTag>, PortalLinkError> {
        let gate_id = gate.gate_id;
        self.portal_links.upsert_gate(gate)?;
        let touched = self.portal_touching_cells(|id| id == gate_id);
        Ok(self.rebuild_cells(&touched))
    }

    /// Drop one portal gate, cutting every kinetic edge that crossed it.
    ///
    /// The affected blocks are collected before the gate goes away — once it is
    /// gone its aperture no longer resolves — and then re-placed, which splits
    /// each cross-dimension component back onto its own lowest region.
    pub fn remove_portal_gate(&mut self, gate_id: u64) -> Vec<KineticUpdateTag> {
        let touched = self.portal_touching_cells(|id| id == gate_id);
        self.portal_links.remove_gate(gate_id);
        self.rebuild_cells(&touched)
    }

    /// The live gate table. Empty unless a portal source registered a gate, and
    /// persisted as the `PLK1` frame its owner already speaks.
    pub fn portal_links(&self) -> &PortalLinkTable {
        &self.portal_links
    }

    /// Register a sleeping belt/chute transport node in the region of `pos`.
    pub fn add_belt_segment(
        &mut self,
        pos: DimBlockPos,
        id: u32,
        capacity: u32,
        delay_ticks: u64,
    ) -> Result<(), TransportError> {
        let key = pos.region_key();
        self.active_regions.insert(key);
        self.scheduler
            .region_mut(key)
            .add_machine(id, capacity, delay_ticks)
    }

    pub fn link_belt(
        &mut self,
        pos: DimBlockPos,
        from: u32,
        to: Option<u32>,
    ) -> Result<(), TransportError> {
        self.scheduler
            .region_mut(pos.region_key())
            .set_downstream(from, to)
    }

    pub fn insert_belt_item(
        &mut self,
        pos: DimBlockPos,
        id: u32,
        item_id: u32,
    ) -> Result<(), TransportError> {
        self.scheduler
            .region_mut(pos.region_key())
            .insert_item(id, item_id)
    }

    /// Register a mechanical processor (Press / Mixer / Millstone / Spout) tied
    /// to the solved kinetic speed at `pos`.
    pub fn add_processor(
        &mut self,
        pos: DimBlockPos,
        machine_id: u32,
        input_capacity: u32,
        output_capacity: u32,
        recipes: Vec<Recipe>,
    ) -> Result<(), RecipeError> {
        let key = pos.region_key();
        self.active_regions.insert(key);
        let drive = self.drive_for_pos(pos);
        self.scheduler.region_mut(key).add_processor(
            machine_id,
            input_capacity,
            output_capacity,
            recipes,
            drive,
        )?;
        self.processors_by_pos.insert(pos, machine_id);
        Ok(())
    }

    pub fn insert_processor_ingredient(
        &mut self,
        pos: DimBlockPos,
        machine_id: u32,
        stack: Stack,
    ) -> Result<u32, RecipeError> {
        self.scheduler
            .region_mut(pos.region_key())
            .insert_ingredient(machine_id, stack)
    }

    pub fn extract_processor_product(
        &mut self,
        pos: DimBlockPos,
        machine_id: u32,
        stack: Stack,
    ) -> Result<u32, RecipeError> {
        self.scheduler
            .region_mut(pos.region_key())
            .extract_product(machine_id, stack)
    }

    /// Register a fluid tank in the region of `pos`.
    pub fn add_fluid_tank(
        &mut self,
        pos: DimBlockPos,
        tank_id: u32,
        capacity_mb: u32,
    ) -> Result<(), FluidError> {
        let key = pos.region_key();
        self.active_regions.insert(key);
        self.scheduler
            .region_mut(key)
            .add_tank(tank_id, capacity_mb, pos.y)
    }

    pub fn link_fluid_tanks(
        &mut self,
        pos: DimBlockPos,
        a: u32,
        b: u32,
        pump_head: Option<i32>,
    ) -> Result<(), FluidError> {
        self.scheduler
            .region_mut(pos.region_key())
            .set_fluid_link(a, b, pump_head)
    }

    pub fn insert_fluid(
        &mut self,
        pos: DimBlockPos,
        tank_id: u32,
        fluid_id: u32,
        amount_mb: u32,
    ) -> Result<u32, FluidError> {
        self.scheduler
            .region_mut(pos.region_key())
            .insert_fluid(tank_id, fluid_id, amount_mb)
    }

    /// Advance all active regions to `tick` under per-region work and time
    /// budgets, exporting S5 delta frames for regions that produced output.
    pub fn step_tick(
        &mut self,
        tick: u64,
        max_steps_per_region: usize,
        max_us_per_region: Option<u64>,
    ) -> Result<Vec<RegionStepOutput>, TransportError> {
        if self.active_regions.is_empty() {
            self.active_regions_last_tick = 0;
            return Ok(Vec::new());
        }
        let due_count = self
            .scheduler
            .runnable_region_count_for(&self.active_regions, tick);
        let workers = if due_count >= 2 { 4 } else { 1 };
        self.step_tick_parallel(tick, max_steps_per_region, max_us_per_region, workers)
    }

    /// Advance factory regions using deterministic per-region parallelism.
    /// Worker counts are capped at four; region stepping and output merging
    /// remain in sorted `(dimension, rx, rz)` order.
    pub fn step_tick_parallel(
        &mut self,
        tick: u64,
        max_steps_per_region: usize,
        max_us_per_region: Option<u64>,
        max_workers: usize,
    ) -> Result<Vec<RegionStepOutput>, TransportError> {
        if self.active_regions.is_empty() {
            self.active_regions_last_tick = 0;
            return Ok(Vec::new());
        }
        let budget = RegionBudget {
            max_steps: max_steps_per_region,
            max_time: max_us_per_region.map(Duration::from_micros),
        };
        let mut outputs = Vec::new();
        let stepped = self.scheduler.advance_active_parallel_for(
            &self.active_regions,
            tick,
            budget,
            max_workers.clamp(1, 4),
        );
        self.idle_export_skips += self.active_regions.len().saturating_sub(stepped.len()) as u64;
        self.active_regions_last_tick = stepped.len();
        for (key, result) in stepped {
            let report = result?;
            let region = self.scheduler.region_mut(key);
            // `advance_to` pushes one batch record per processed work unit
            // and `output_blocked` only fires when the queue was full, so
            // `processed == 0` with no pending residue means the export
            // queue is provably empty: `export_into` would return an empty
            // `BatchReport` anyway, and skipping it is byte-identical.
            let may_hold_records = report.processed > 0
                || report.output_blocked
                || self.pending_exports.contains(&key);
            let batch = if may_hold_records {
                let batch = region
                    .export_into(&mut self.export_scratch, MAX_BATCH_RECORDS)
                    .expect("scratch buffer matches MAX_BATCH_BYTES");
                if batch.records > 0 {
                    self.pending_exports.insert(key);
                } else {
                    self.pending_exports.remove(&key);
                }
                batch
            } else {
                self.idle_export_skips += 1;
                BatchReport {
                    bytes: 0,
                    records: 0,
                    sequence: None,
                }
            };
            if report.processed > 0 || batch.records > 0 {
                outputs.push(RegionStepOutput {
                    region: key,
                    report,
                    batch,
                    s5_frame: self.export_scratch[..batch.bytes].to_vec(),
                });
            }
            self.scheduler.refresh_region_sleep(key);
        }
        Ok(outputs)
    }

    fn drive_for_pos(&self, pos: DimBlockPos) -> Drive {
        match self.kinetic_solution(pos) {
            Some(sol) if sol.status == NetworkStatus::Running => Drive::Mechanical {
                rpm: sol.speed.abs().round() as u32,
                overstressed: false,
            },
            Some(sol) if sol.status == NetworkStatus::Overstressed => Drive::Mechanical {
                rpm: 0,
                overstressed: true,
            },
            _ => Drive::Mechanical {
                rpm: 0,
                overstressed: false,
            },
        }
    }

    fn candidate_links(&self, pos: DimBlockPos, placed: PlacedKinetic) -> Vec<(DimBlockPos, f64)> {
        let mut out = Vec::new();

        // 1. Axial shaft connections along `placed.axis`.
        let allows_axial = !matches!(placed.role, CreateBlockRole::Clutch if placed.powered);
        if allows_axial {
            let ratio = if matches!(placed.role, CreateBlockRole::Gearshift if placed.powered) {
                -1.0
            } else {
                1.0
            };
            for (dx, dy, dz) in placed.axis.unit_deltas() {
                let npos = pos.offset(dx, dy, dz);
                if let Some(&neighbor) = self.kinetics.get(&npos) {
                    if neighbor.axis == placed.axis
                        && !matches!(neighbor.role, CreateBlockRole::Clutch if neighbor.powered)
                    {
                        let mut effective = if matches!(neighbor.role, CreateBlockRole::Gearshift if neighbor.powered)
                        {
                            -ratio
                        } else {
                            ratio
                        };
                        // A gearbox port is not a plain shaft splice. Pin its
                        // static scalar sign to Create's direction-sensitive
                        // bevel-gear rule using the positive end of the
                        // gearbox axis as the canonical input port; as in the
                        // upstream propagator, the input-port sign cancels
                        // when power enters from the opposite axial end.
                        if placed.role == CreateBlockRole::Gearbox {
                            if let Some(face) = face_from_delta(dx, dy, dz) {
                                effective = gearbox_port_ratio(placed.axis, face);
                            }
                        } else if neighbor.role == CreateBlockRole::Gearbox {
                            if let Some(face) = face_from_delta(-dx, -dy, -dz) {
                                effective = gearbox_port_ratio(neighbor.axis, face);
                            }
                        }
                        out.push((npos, effective));
                    }
                }
            }
        }

        // 2. Small Cogwheel <-> Small Cogwheel: same axis, perpendicular
        //    neighbor, exact meshing inversion (-1:1). Large cogwheels occupy
        //    a 2x2 plane in Create and cannot mesh in that coplanar-adjacent
        //    arrangement; their valid large-to-large mesh is cross-axis and
        //    diagonal, handled separately below.
        if placed.role == CreateBlockRole::Cogwheel {
            for (dx, dy, dz) in placed.axis.perpendicular_deltas() {
                let npos = pos.offset(dx, dy, dz);
                if let Some(&neighbor) = self.kinetics.get(&npos) {
                    if neighbor.axis == placed.axis && neighbor.role == CreateBlockRole::Cogwheel {
                        out.push((npos, -1.0));
                    }
                }
            }
        }
        if matches!(
            placed.role,
            CreateBlockRole::Cogwheel | CreateBlockRole::LargeCogwheel
        ) {
            // Large Cogwheel <-> Large Cogwheel: both center offsets must be
            // nonzero along their two different rotation axes and zero along
            // the remaining axis. The sign is the xor of those two offsets.
            if placed.role == CreateBlockRole::LargeCogwheel {
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            if dx == 0 && dy == 0 && dz == 0 {
                                continue;
                            }
                            let npos = pos.offset(dx, dy, dz);
                            if let Some(&neighbor) = self.kinetics.get(&npos) {
                                if neighbor.role == CreateBlockRole::LargeCogwheel {
                                    if let Some(ratio) = large_cog_mesh_ratio(
                                        placed.axis,
                                        neighbor.axis,
                                        dx,
                                        dy,
                                        dz,
                                    ) {
                                        out.push((npos, ratio));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // 3. Large Cogwheel <-> Small Cogwheel diagonal meshing (2:1 / 0.5:1).
            for (dx, dy, dz) in placed.axis.diagonal_deltas() {
                let npos = pos.offset(dx, dy, dz);
                if let Some(&neighbor) = self.kinetics.get(&npos) {
                    if neighbor.axis == placed.axis {
                        match (placed.role, neighbor.role) {
                            (CreateBlockRole::LargeCogwheel, CreateBlockRole::Cogwheel) => {
                                out.push((npos, -2.0));
                            }
                            (CreateBlockRole::Cogwheel, CreateBlockRole::LargeCogwheel) => {
                                out.push((npos, -0.5));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // 4. Gearbox: links perpendicular neighbors whose axis points into the gearbox.
        if placed.role == CreateBlockRole::Gearbox {
            for (dx, dy, dz) in placed.axis.perpendicular_deltas() {
                let npos = pos.offset(dx, dy, dz);
                let dir_axis = if dx != 0 {
                    Axis::X
                } else if dy != 0 {
                    Axis::Y
                } else {
                    Axis::Z
                };
                if let Some(&neighbor) = self.kinetics.get(&npos) {
                    if neighbor.axis == dir_axis
                        && !matches!(neighbor.role, CreateBlockRole::Clutch if neighbor.powered)
                    {
                        if let Some(face) = face_from_delta(dx, dy, dz) {
                            out.push((npos, gearbox_port_ratio(placed.axis, face)));
                        }
                    }
                }
            }
        } else {
            // Non-gearbox block placed next to an existing gearbox along its axis.
            for (dx, dy, dz) in placed.axis.unit_deltas() {
                let npos = pos.offset(dx, dy, dz);
                if let Some(&neighbor) = self.kinetics.get(&npos) {
                    if neighbor.role == CreateBlockRole::Gearbox && neighbor.axis != placed.axis {
                        if let Some(face) = face_from_delta(-dx, -dy, -dz) {
                            out.push((npos, gearbox_port_ratio(neighbor.axis, face)));
                        }
                    }
                }
            }
        }

        // 5. Cross-gate splices: the same axial rule, one dimension over. The
        //    table is empty unless a portal registered a gate, so a world
        //    without portals stops at one `is_empty` check.
        if !self.portal_links.is_empty() {
            out.extend(
                self.portal_kinetic_candidates(pos, placed)
                    .into_iter()
                    .map(PortalKineticEdge::into_pair),
            );
        }

        out
    }

    /// Cross-gate kinetic splices for one placed block. The adapter's existing
    /// bevel-port sign is passed through, so the same-dimension rule stays the
    /// only owner of that polarity.
    fn portal_kinetic_candidates(
        &self,
        pos: DimBlockPos,
        placed: PlacedKinetic,
    ) -> Vec<PortalKineticEdge> {
        create_portal_kinetic_candidates(
            &self.portal_links,
            PortalKineticBlock {
                pos,
                axis: placed.axis,
                role: placed.role,
                powered: placed.powered,
            },
            |cell| {
                self.kinetics.get(&cell).map(|far| PortalKineticBlock {
                    pos: cell,
                    axis: far.axis,
                    role: far.role,
                    powered: far.powered,
                })
            },
            gearbox_port_ratio,
        )
    }

    /// Placed blocks whose cross-gate candidates run through a gate matching
    /// `filter`, in sorted order — `HashMap` iteration order must not decide
    /// which block a rebuild re-places first.
    fn portal_touching_cells(&self, filter: impl Fn(u64) -> bool) -> BTreeSet<DimBlockPos> {
        let mut cells = BTreeSet::new();
        for (&pos, placed) in &self.kinetics {
            if self
                .portal_kinetic_candidates(pos, *placed)
                .iter()
                .any(|edge| filter(edge.coupling.gate_id))
            {
                cells.insert(pos);
            }
        }
        cells
    }

    /// Re-place each cell with its own state and merge the diffs, so a node
    /// re-solved by two rebuilds reports once.
    fn rebuild_cells(&mut self, cells: &BTreeSet<DimBlockPos>) -> Vec<KineticUpdateTag> {
        let mut merged = BTreeMap::new();
        for &pos in cells {
            let Some(state_id) = self.kinetics.get(&pos).map(|placed| placed.state_id) else {
                continue;
            };
            for tag in self.place_block(pos, state_id) {
                merged.insert(tag.pos, tag);
            }
        }
        merged.into_values().collect()
    }

    /// Every placed node connected to `start`, sorted by position. Walks
    /// [`Self::kinetic_neighbors`] so the cost is the component's size, which
    /// is exactly the set that must share one region graph.
    fn kinetic_component_members(&self, start: DimBlockPos) -> Vec<DimBlockPos> {
        let mut members = Vec::new();
        if !self.kinetics.contains_key(&start) {
            return members;
        }
        let mut seen = BTreeSet::from([start]);
        let mut stack = vec![start];
        while let Some(pos) = stack.pop() {
            members.push(pos);
            let Some(neighbors) = self.kinetic_neighbors.get(&pos) else {
                continue;
            };
            for &neighbor in neighbors {
                if self.kinetics.contains_key(&neighbor) && seen.insert(neighbor) {
                    stack.push(neighbor);
                }
            }
        }
        members.sort_unstable();
        members
    }

    /// Move a whole kinetic component into `target`'s region graph, keeping
    /// every node id and edge ratio so the solve is bit-identical wherever the
    /// component ends up. Consumer loads are re-seeded at zero; the reconcile
    /// pass that follows recomputes every RPM-scaled load exactly.
    fn relocate_kinetic_component(&mut self, members: &[DimBlockPos], target: RegionKey) {
        let mut moved = Vec::with_capacity(members.len());
        for &pos in members {
            let Some(placed) = self.kinetics.get(&pos).copied() else {
                continue;
            };
            if placed.home == target {
                continue;
            }
            if let Some(region) = self.scheduler.region_mut_if_present(placed.home) {
                let _ = region.kinetic.remove_node(placed.id);
            }
            let emptied = match self.nodes_by_region.get_mut(&placed.home) {
                Some(bucket) => {
                    bucket.remove(&pos);
                    bucket.is_empty()
                }
                None => false,
            };
            if emptied {
                self.nodes_by_region.remove(&placed.home);
            }
            moved.push((pos, placed));
        }
        if moved.is_empty() {
            return;
        }

        let mut moved_positions = BTreeSet::new();
        for (pos, mut placed) in moved {
            let input = kinetic_node_input(placed, 0.0);
            let region = self.scheduler.region_mut(target);
            // The node's own id is free in the target graph (ids are drawn
            // globally), so reuse it and fall back to the allocator only if
            // that assumption is ever violated.
            let mut candidate = placed.id;
            let id = loop {
                match region.kinetic.add_node(candidate, input) {
                    Ok(()) => break Some(candidate),
                    Err(GraphError::DuplicateNode(_)) => {
                        candidate = self.next_node_id;
                        self.next_node_id = self.next_node_id.wrapping_add(1).max(1);
                    }
                    Err(_) => break None,
                }
            };
            let Some(id) = id else {
                continue;
            };
            placed.id = id;
            placed.home = target;
            self.kinetics.insert(pos, placed);
            self.nodes_by_region.entry(target).or_default().insert(pos);
            moved_positions.insert(pos);
        }

        let mut edges = Vec::new();
        for &(a, b) in self.kinetic_edges.keys() {
            if moved_positions.contains(&a) && moved_positions.contains(&b) {
                edges.push((a, b));
            }
        }
        for (a, b) in edges {
            self.replay_kinetic_edge(a, b);
        }
    }

    /// Connect two placed nodes and record the edge in canonical orientation.
    fn connect_kinetic_edge(
        &mut self,
        home: RegionKey,
        a: DimBlockPos,
        b: DimBlockPos,
        ratio: f64,
    ) -> bool {
        let (lo, hi, canonical) = if a <= b {
            (a, b, ratio)
        } else {
            (b, a, ratio.recip())
        };
        if self.kinetic_edges.contains_key(&(lo, hi)) {
            return false;
        }
        let (Some(&lo_placed), Some(&hi_placed)) = (self.kinetics.get(&lo), self.kinetics.get(&hi))
        else {
            return false;
        };
        let connected = self
            .scheduler
            .region_mut(home)
            .kinetic
            .connect(lo_placed.id, hi_placed.id, canonical)
            .is_ok();
        if !connected {
            return false;
        }
        self.kinetic_edges.insert((lo, hi), canonical);
        self.kinetic_neighbors.entry(lo).or_default().insert(hi);
        self.kinetic_neighbors.entry(hi).or_default().insert(lo);
        true
    }

    /// Re-attach an already recorded edge to the graph that now owns both
    /// endpoints — the migration half of [`Self::connect_kinetic_edge`].
    fn replay_kinetic_edge(&mut self, a: DimBlockPos, b: DimBlockPos) {
        let key = canonical_pair(a, b);
        let Some(&ratio) = self.kinetic_edges.get(&key) else {
            return;
        };
        let (Some(&lo_placed), Some(&hi_placed)) =
            (self.kinetics.get(&key.0), self.kinetics.get(&key.1))
        else {
            return;
        };
        if lo_placed.home != hi_placed.home {
            return;
        }
        let _ = self.scheduler.region_mut(lo_placed.home).kinetic.connect(
            lo_placed.id,
            hi_placed.id,
            ratio,
        );
    }

    /// Drop every recorded edge incident to `pos`, returning the surviving
    /// neighbors: the split candidates of the component `pos` used to join.
    fn unlink_kinetic_edges(&mut self, pos: DimBlockPos) -> Vec<DimBlockPos> {
        let Some(neighbors) = self.kinetic_neighbors.remove(&pos) else {
            return Vec::new();
        };
        for &neighbor in &neighbors {
            let emptied = match self.kinetic_neighbors.get_mut(&neighbor) {
                Some(set) => {
                    set.remove(&pos);
                    set.is_empty()
                }
                None => false,
            };
            if emptied {
                self.kinetic_neighbors.remove(&neighbor);
            }
            self.kinetic_edges.remove(&canonical_pair(pos, neighbor));
        }
        neighbors.into_iter().collect()
    }

    /// Reconcile RPM-scaled Create stress loads (`|RPM| * stress_impact`) for
    /// every node homed in one of `homes` and return UpdateTag diffs for the
    /// nodes whose solved state changed.
    fn reconcile_stress_and_diffs(&mut self, homes: &BTreeSet<RegionKey>) -> Vec<KineticUpdateTag> {
        // `mem::take` the scratch vecs so the collection borrows don't
        // overlap the `self` field borrows below; both go back at the end
        // with their capacity intact for the next reconcile.
        let mut region_nodes = std::mem::take(&mut self.reconcile_nodes);
        let mut nominal_rpms = std::mem::take(&mut self.reconcile_rpms);
        let mut diffs = Vec::new();

        for &home in homes {
            region_nodes.clear_bounded(RECONCILE_SCRATCH_RETAIN);
            // `nodes_by_region` is a `BTreeSet`, so this snapshot is already in
            // deterministic position order.
            region_nodes.extend(
                self.nodes_by_region
                    .get(&home)
                    .into_iter()
                    .flatten()
                    .filter_map(|pos| self.kinetics.get(pos).map(|placed| (*pos, *placed))),
            );

            nominal_rpms.clear_bounded(RECONCILE_SCRATCH_RETAIN);

            if let Some(region) = self.scheduler.region_mut_if_present(home) {
                // Pass 1: clear consumer loads so KineticGraph computes exact
                // kinematic RPMs even when a component was previously overstressed.
                for &(_, placed) in region_nodes.iter() {
                    if !matches!(placed.role, CreateBlockRole::Generator { .. }) {
                        let _ = region
                            .kinetic
                            .update_node(placed.id, kinetic_node_input(placed, 0.0));
                    }
                }
                // Snapshot nominal kinematic RPMs before applying RPM-scaled
                // loads. The unclamped solution is also the destructive
                // over-speed check: vanilla `RotationPropagator` breaks any
                // block whose propagated speed exceeds ±256 RPM.
                for &(pos, placed) in region_nodes.iter() {
                    let Some(raw) = region.kinetic.solution(placed.id) else {
                        continue;
                    };
                    if raw.status == NetworkStatus::Running
                        && raw.speed.abs() > CREATE_MAX_ROTATION_RPM
                    {
                        self.oversped_nodes.insert(pos);
                    }
                    let rpm = clamp_create_solution(raw).speed.abs();
                    nominal_rpms.push((placed, rpm));
                }
                // Pass 2: apply exact `stress_impact * |nominal_rpm|` to consumers
                // so Running vs Overstressed is deterministic and oscillation-free.
                for &(placed, rpm) in nominal_rpms.iter() {
                    if !matches!(placed.role, CreateBlockRole::Generator { .. }) {
                        let _ = region
                            .kinetic
                            .update_node(placed.id, kinetic_node_input(placed, rpm));
                    }
                }
            }

            for &(pos, placed) in region_nodes.iter() {
                let Some(sol) = self
                    .scheduler
                    .region(home)
                    .and_then(|r| r.kinetic.solution(placed.id))
                    .map(clamp_create_solution)
                else {
                    continue;
                };
                // Sync any co-located mechanical processor drive to the solved
                // RPM. The machine stays in its own block region's
                // `RecipeProcessor` — only the kinetic node travels with the
                // component's home region.
                if let Some(&machine_id) = self.processors_by_pos.get(&pos) {
                    let drive = match sol.status {
                        NetworkStatus::Running => Drive::Mechanical {
                            rpm: sol.speed.abs().round() as u32,
                            overstressed: false,
                        },
                        NetworkStatus::Overstressed => Drive::Mechanical {
                            rpm: 0,
                            overstressed: true,
                        },
                        _ => Drive::Mechanical {
                            rpm: 0,
                            overstressed: false,
                        },
                    };
                    let _ = self
                        .scheduler
                        .region_mut(pos.region_key())
                        .set_processor_drive(machine_id, drive);
                }

                // Fingerprint gate: a re-solved state identical to the last
                // publish is skipped in O(1); a changed one commits and emits.
                // `NaN != NaN` under `PartialEq`, so a NaN solution always
                // diffs in the reference semantics — invalidate instead of
                // committing to keep that exactly.
                let changed = if sol.capacity.is_nan() || sol.load.is_nan() || sol.speed.is_nan() {
                    self.update_gate.invalidate(&pos);
                    true
                } else {
                    self.update_gate.observe(pos, solution_fingerprint(&sol))
                };
                if changed {
                    let tag = KineticUpdateTag {
                        pos,
                        speed_rpm: sol.speed,
                        stress_capacity: sol.capacity,
                        stress_load: sol.load,
                        overstressed: sol.status == NetworkStatus::Overstressed,
                    };
                    self.update_batch.record(pos, tag);
                    diffs.push(tag);
                }
            }
        }

        self.reconcile_nodes = region_nodes;
        self.reconcile_rpms = nominal_rpms;
        diffs.sort_by_key(|tag| tag.pos);
        diffs
    }
}

trait RegionSchedulerExt {
    fn region_mut_if_present(
        &mut self,
        key: RegionKey,
    ) -> Option<&mut mod_offload::region_scheduler::Region>;
}

impl RegionSchedulerExt for RegionScheduler {
    fn region_mut_if_present(
        &mut self,
        key: RegionKey,
    ) -> Option<&mut mod_offload::region_scheduler::Region> {
        if self.region(key).is_some() {
            Some(self.region_mut(key))
        } else {
            None
        }
    }
}

/// Adapter-facing Create RPM presentation. Graph algebra intentionally keeps
/// theoretical uncapped ratios so conflict detection remains exact; blocks,
/// update tags, stress scaling, and machine drives observe Create's ±256 cap.
fn clamp_create_solution(mut solution: Solution) -> Solution {
    if solution.status == NetworkStatus::Running {
        solution.speed = solution
            .speed
            .clamp(-CREATE_MAX_ROTATION_RPM, CREATE_MAX_ROTATION_RPM);
    }
    solution
}

fn face_from_delta(dx: i32, dy: i32, dz: i32) -> Option<CreateFace> {
    match (dx, dy, dz) {
        (1, 0, 0) => Some(CreateFace::East),
        (-1, 0, 0) => Some(CreateFace::West),
        (0, 1, 0) => Some(CreateFace::Up),
        (0, -1, 0) => Some(CreateFace::Down),
        (0, 0, 1) => Some(CreateFace::South),
        (0, 0, -1) => Some(CreateFace::North),
        _ => None,
    }
}

fn positive_face_for_axis(axis: Axis) -> CreateFace {
    match axis {
        Axis::X => CreateFace::East,
        Axis::Y => CreateFace::Up,
        Axis::Z => CreateFace::South,
    }
}

/// Static scalar sign for one gearbox port. The positive end of the gearbox
/// axis is the canonical input face; upstream input-face signs cancel across
/// a driven path, while perpendicular ports keep their exact polarity rule.
fn gearbox_port_ratio(gearbox_axis: Axis, port_face: CreateFace) -> f64 {
    f64::from(create_gearbox_transfer_sign(
        positive_face_for_axis(gearbox_axis),
        port_face,
    ))
}

/// Rotation-speed ratio for a diagonal large-cogwheel mesh, mirroring
/// `RotationPropagator.isLargeToLargeGear` and its xor sign rule.
fn large_cog_mesh_ratio(from_axis: Axis, to_axis: Axis, dx: i32, dy: i32, dz: i32) -> Option<f64> {
    if from_axis == to_axis {
        return None;
    }
    let component = |axis: Axis| match axis {
        Axis::X => dx,
        Axis::Y => dy,
        Axis::Z => dz,
    };
    for axis in [Axis::X, Axis::Y, Axis::Z] {
        let diff = component(axis);
        if axis == from_axis || axis == to_axis {
            if diff == 0 {
                return None;
            }
        } else if diff != 0 {
            return None;
        }
    }
    let inverted = (component(from_axis) > 0) != (component(to_axis) > 0);
    Some(if inverted { -1.0 } else { 1.0 })
}

fn kinetic_node_input(placed: PlacedKinetic, rpm_scale: f64) -> KineticNode {
    match placed.role {
        CreateBlockRole::Generator { driven_rpm } => {
            let speed = f64::from(driven_rpm);
            KineticNode {
                capacity: placed.stress_capacity * speed.abs(),
                load: 0.0,
                driven_speed: Some(speed),
            }
        }
        _ => KineticNode {
            capacity: 0.0,
            load: placed.stress_impact * rpm_scale,
            driven_speed: None,
        },
    }
}

/// 64-bit fingerprint of a solved kinetic state — component id, stress
/// numbers, speed, and status discriminant.
///
/// The encoding mirrors `Solution`'s `PartialEq` so the gate's skip set is
/// exactly the reference `!=` set (modulo the negligible 64-bit collision
/// bound): `0.0` and `-0.0` fold to the same bytes because `==` says
/// they're equal, and every NaN maps to one canonical value because NaN
/// never reaches the gate — callers invalidate instead of committing.
fn solution_fingerprint(sol: &Solution) -> u64 {
    fn push_f64(f: &mut FingerprintBuilder, v: f64) {
        if v == 0.0 {
            // `-0.0 == 0.0` under `PartialEq`, so both fold to one slot.
            f.write_u64(0);
        } else if v.is_nan() {
            f.write_u64(u64::MAX);
        } else {
            f.write_u64(v.to_bits());
        }
    }
    let mut f = FingerprintBuilder::new();
    f.write_u64(u64::from(sol.component));
    push_f64(&mut f, sol.capacity);
    push_f64(&mut f, sol.load);
    push_f64(&mut f, sol.speed);
    f.write_u8(match sol.status {
        NetworkStatus::Unpowered => 0,
        NetworkStatus::Running => 1,
        NetworkStatus::Overstressed => 2,
        NetworkStatus::Conflict => 3,
    });
    f.finish()
}

fn canonical_pair(a: DimBlockPos, b: DimBlockPos) -> (DimBlockPos, DimBlockPos) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

// ---------------------------------------------------------------------------
// Cross-mod capability endpoints (XMOD1-CORE)
// ---------------------------------------------------------------------------

/// Per-cell Create fluid storage a `create:fluid_tank` — and the
/// pipe/pump cells buffering alongside it — exposes on the shared
/// capability bus. Create's tank holds 8 000 mB per block.
pub const CREATE_FLUID_TANK_CAPACITY_MB: u64 = 8_000;

/// Item slots a `create:basin` exposes on the capability bus.
pub const CREATE_BASIN_SLOTS: usize = 9;
/// Staging-buffer slots a `create:chute` exposes.
pub const CREATE_CHUTE_SLOTS: usize = 4;
/// Working slots a mechanical processor (press, mixer, millstone, spout)
/// shares with the block it works on.
pub const CREATE_PROCESSOR_SLOTS: usize = 4;
/// Max stack size every Create item endpoint honors (the vanilla 64).
pub const CREATE_MAX_STACK: u32 = 64;

/// [`ItemTransferHandler`] a placed Create block exposes on the shared
/// cross-mod [`BlockCapabilityBus`]: belts carry their transit slot,
/// chutes and funnels their staging buffers, depots and basins their
/// storage, processors their working inventory. `raw_components` ride
/// each slot untouched, so 1.21.1 Data Components survive every hop into
/// or out of foreign mod storage.
pub struct CreateItemEndpoint {
    inner: SimpleSlotInventory,
}

impl CreateItemEndpoint {
    fn new(slots: usize) -> Self {
        Self {
            inner: SimpleSlotInventory::new(slots, CREATE_MAX_STACK),
        }
    }

    /// Slot storage for a `create:*` block id, or `None` for blocks that
    /// expose no item capability (shafts, casings, cogwheels).
    pub fn for_block_id(block_id: &str) -> Option<Self> {
        let slots = match block_id {
            "create:belt" | "create:depot" => 1,
            "create:chute" => CREATE_CHUTE_SLOTS,
            "create:andesite_funnel" | "create:brass_funnel"
            | "create:andesite_belt_funnel" | "create:brass_belt_funnel" => 1,
            "create:basin" => CREATE_BASIN_SLOTS,
            "create:mechanical_press" | "create:mechanical_mixer"
            | "create:millstone" | "create:spout" => CREATE_PROCESSOR_SLOTS,
            _ => return None,
        };
        Some(Self::new(slots))
    }
}

impl ItemTransferHandler for CreateItemEndpoint {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn insert_item(
        &mut self,
        face: Option<FaceDirection>,
        stack: &CapabilityItemStack,
        simulate: bool,
    ) -> CapabilityItemStack {
        self.inner.insert_item(face, stack, simulate)
    }

    fn extract_item(
        &mut self,
        face: Option<FaceDirection>,
        max_count: u32,
        filter: Option<&dyn Fn(&CapabilityItemStack) -> bool>,
        simulate: bool,
    ) -> Option<CapabilityItemStack> {
        self.inner.extract_item(face, max_count, filter, simulate)
    }

    fn slots(&self) -> usize {
        self.inner.slots()
    }
}

/// [`FluidTransferHandler`] for Create fluid cells: `create:fluid_tank`
/// blocks and the `create:fluid_pipe`/`create:mechanical_pump` cells
/// buffering flow between them, one 8-bucket tank per cell.
pub struct CreateFluidEndpoint {
    inner: SimpleFluidTank,
}

impl CreateFluidEndpoint {
    /// Tank storage for a `create:*` block id, or `None` when the block
    /// carries no fluid capability.
    pub fn for_block_id(block_id: &str) -> Option<Self> {
        matches!(
            block_id,
            "create:fluid_tank" | "create:fluid_pipe" | "create:mechanical_pump"
        )
        .then(|| Self {
            inner: SimpleFluidTank::new(CREATE_FLUID_TANK_CAPACITY_MB),
        })
    }
}

impl FluidTransferHandler for CreateFluidEndpoint {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn fill_fluid(
        &mut self,
        face: Option<FaceDirection>,
        stack: &CapabilityFluidStack,
        simulate: bool,
    ) -> u64 {
        self.inner.fill_fluid(face, stack, simulate)
    }

    fn drain_fluid(
        &mut self,
        face: Option<FaceDirection>,
        max_mb: u64,
        filter_fluid: Option<&str>,
        simulate: bool,
    ) -> Option<CapabilityFluidStack> {
        self.inner.drain_fluid(face, max_mb, filter_fluid, simulate)
    }
}

/// The capability surface one Create block id exposes on the shared
/// cross-mod bus — at most one handler per kind, mirroring what a real
/// Create block entity registers under NeoForge `BlockCapabilities`.
#[derive(Default)]
pub struct CreateCapabilityEndpoints {
    pub item: Option<Box<dyn ItemTransferHandler + Send>>,
    pub fluid: Option<Box<dyn FluidTransferHandler + Send>>,
}

impl CreateCapabilityEndpoints {
    /// `true` when the block exposes no capability at all.
    pub fn is_empty(&self) -> bool {
        self.item.is_none() && self.fluid.is_none()
    }

    /// Register every non-empty handler onto `bus` at `coord`.
    pub fn register_into(self, bus: &mut BlockCapabilityBus, coord: &BlockCoord) {
        if let Some(handler) = self.item {
            bus.register_item_handler(coord.clone(), handler);
        }
        if let Some(handler) = self.fluid {
            bus.register_fluid_handler(coord.clone(), handler);
        }
    }
}

/// Map a `create:*` block id onto its live capability surface. Ducts and
/// storage blocks expose item storage, fluid blocks a tank, kinetic-only
/// blocks nothing — one shared lookup so the live bridge and any future
/// declarative caller agree on a block's face contract.
pub fn create_capability_endpoints_for(block_id: &str) -> CreateCapabilityEndpoints {
    CreateCapabilityEndpoints {
        item: CreateItemEndpoint::for_block_id(block_id)
            .map(|ep| Box::new(ep) as Box<dyn ItemTransferHandler + Send>),
        fluid: CreateFluidEndpoint::for_block_id(block_id)
            .map(|ep| Box::new(ep) as Box<dyn FluidTransferHandler + Send>),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockstates::{core_create_registry, DEFAULT_BASE_STATE_ID};
    use crate::data_loader::{parse_create_recipe_json, ItemFluidIdTable};
    use mod_offload::recipe_processor::{Resource, ResourceKind};

    #[test]
    fn idle_factory_ticks_do_not_export_and_active_ticks_are_bounded() {
        let mut factory = CreateFactory::new(core_create_registry(DEFAULT_BASE_STATE_ID));
        for tick in 1..=32 {
            assert!(factory.step_tick(tick, 4, None).unwrap().is_empty());
        }

        let pos = DimBlockPos::new(0, 0, 64, 0);
        factory.add_belt_segment(pos, 1, 4, 1).unwrap();
        factory.add_belt_segment(pos, 2, 4, 1).unwrap();
        factory.link_belt(pos, 1, Some(2)).unwrap();
        factory.insert_belt_item(pos, 1, 42).unwrap();

        let mut produced = 0;
        for tick in 33..=40 {
            for output in factory.step_tick(tick, 4, None).unwrap() {
                assert_eq!(output.region, pos.region_key());
                assert!(output.report.processed <= 4);
                assert_eq!(output.s5_frame.len(), output.batch.bytes);
                produced += output.batch.records;
            }
        }
        assert!(produced > 0);
        for tick in 41..=48 {
            assert!(factory.step_tick(tick, 4, None).unwrap().is_empty());
        }
    }

    #[test]
    fn one_item_wakes_only_its_region_after_one_hundred_regions_sleep() {
        let mut factory = CreateFactory::new(core_create_registry(DEFAULT_BASE_STATE_ID));
        let mut target = None;
        for index in 0..100 {
            let rx = index % 10;
            let rz = index / 10;
            let pos = DimBlockPos::new(0, rx * 32, 64, rz * 32);
            factory.add_belt_segment(pos, 1, 4, 1).unwrap();
            factory.add_belt_segment(pos, 2, 4, 1).unwrap();
            factory.link_belt(pos, 1, Some(2)).unwrap();
            if rx == 5 && rz == 7 {
                target = Some(pos);
            }
        }
        let target = target.expect("target region is among the 100 belt regions");

        assert!(factory.step_tick(1, 16, None).unwrap().is_empty());
        assert_eq!(factory.active_regions_last_tick(), 100);
        assert_eq!(factory.sleeping_regions(), 100);
        assert!(factory.step_tick(2, 16, None).unwrap().is_empty());
        assert_eq!(factory.active_regions_last_tick(), 0);

        factory.insert_belt_item(target, 1, 0x51ee_0001).unwrap();
        let outputs = factory.step_tick(3, 16, None).unwrap();
        assert_eq!(factory.active_regions_last_tick(), 1);
        assert!(outputs
            .iter()
            .all(|output| output.region == target.region_key()));
        assert_eq!(factory.sleeping_regions(), 100);
        let outputs = factory.step_tick(4, 16, None).unwrap();
        assert_eq!(factory.active_regions_last_tick(), 1);
        assert!(outputs
            .iter()
            .all(|output| output.region == target.region_key()));
        assert_eq!(
            factory
                .scheduler_mut()
                .region_mut(target.region_key())
                .extract_output(2),
            Ok(Some(0x51ee_0001))
        );
    }

    #[test]
    fn sixteen_region_serial_and_parallel_runs_are_bit_identical() {
        fn build_world() -> (CreateFactory, Vec<(RegionKey, DimBlockPos, DimBlockPos)>) {
            let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
            let wheel = registry
                .with_property(
                    registry.default_state("create:water_wheel").unwrap(),
                    "facing",
                    "north",
                )
                .unwrap();
            let press = registry
                .with_property(
                    registry.default_state("create:mechanical_press").unwrap(),
                    "facing",
                    "north",
                )
                .unwrap();
            let gearbox = registry
                .with_property(
                    registry.default_state("create:gearbox").unwrap(),
                    "axis",
                    "x",
                )
                .unwrap();
            let mixer = registry.default_state("create:mechanical_mixer").unwrap();
            let mut factory = CreateFactory::new(registry);
            let input_a = Resource {
                kind: ResourceKind::Item,
                id: 11,
            };
            let output_a = Resource {
                kind: ResourceKind::Item,
                id: 12,
            };
            let input_b = Resource {
                kind: ResourceKind::Item,
                id: 13,
            };
            let output_b = Resource {
                kind: ResourceKind::Item,
                id: 14,
            };
            let recipe_a = Recipe {
                id: 100,
                base_ticks: 20,
                inputs: vec![Stack {
                    resource: input_a,
                    amount: 1,
                }],
                outputs: vec![Stack {
                    resource: output_a,
                    amount: 1,
                }],
            };
            let recipe_b = Recipe {
                id: 101,
                base_ticks: 24,
                inputs: vec![Stack {
                    resource: input_b,
                    amount: 1,
                }],
                outputs: vec![Stack {
                    resource: output_b,
                    amount: 1,
                }],
            };
            let mut regions = Vec::new();
            for index in 0..16 {
                let rx = index % 4;
                let rz = index / 4;
                let base = DimBlockPos::new(0, rx * 32, 64, rz * 32);
                let press_pos = base.offset(0, 0, 2);
                let mixer_pos = base.offset(0, 1, 0);
                let wheel_pos = base.offset(0, 0, 1);
                factory.place_block(base, gearbox);
                factory.place_block(wheel_pos, wheel);
                factory.place_block(press_pos, press);
                factory.place_block(mixer_pos, mixer);
                factory
                    .add_processor(press_pos, 20, 8, 8, vec![recipe_a.clone()])
                    .unwrap();
                factory
                    .add_processor(mixer_pos, 21, 8, 8, vec![recipe_b.clone()])
                    .unwrap();
                factory
                    .insert_processor_ingredient(
                        press_pos,
                        20,
                        Stack {
                            resource: input_a,
                            amount: 1,
                        },
                    )
                    .unwrap();
                factory
                    .insert_processor_ingredient(
                        mixer_pos,
                        21,
                        Stack {
                            resource: input_b,
                            amount: 1,
                        },
                    )
                    .unwrap();
                factory.add_belt_segment(base, 1, 4, 2).unwrap();
                factory.add_belt_segment(base, 2, 4, 2).unwrap();
                factory.link_belt(base, 1, Some(2)).unwrap();
                factory
                    .insert_belt_item(base, 1, 0x7000 + index as u32)
                    .unwrap();
                let tank_a = base.offset(3, 0, 0);
                let tank_b = base.offset(4, 0, 0);
                factory.add_fluid_tank(tank_a, 30, 8000).unwrap();
                factory.add_fluid_tank(tank_b, 31, 8000).unwrap();
                factory.link_fluid_tanks(tank_a, 30, 31, Some(0)).unwrap();
                factory.insert_fluid(tank_a, 30, 50, 4000).unwrap();
                regions.push((base.region_key(), press_pos, mixer_pos));
            }
            (factory, regions)
        }

        let (mut serial, regions) = build_world();
        let (mut parallel, parallel_regions) = build_world();
        assert_eq!(regions, parallel_regions);
        let mut serial_trace = Vec::new();
        let mut parallel_trace = Vec::new();
        for tick in 1..=200 {
            for (factory, trace, workers) in [
                (&mut serial, &mut serial_trace, 1),
                (&mut parallel, &mut parallel_trace, 4),
            ] {
                for output in factory
                    .step_tick_parallel(tick, 1024, None, workers)
                    .unwrap()
                {
                    trace.push((output.region, output.report, output.batch, output.s5_frame));
                }
            }
        }
        assert_eq!(serial_trace, parallel_trace);

        for ((region, press_pos, mixer_pos), (_, parallel_press_pos, parallel_mixer_pos)) in
            regions.iter().zip(&parallel_regions)
        {
            let left = serial.scheduler().region(*region).unwrap();
            let right = parallel.scheduler().region(*region).unwrap();
            let left_solution = serial.kinetic_solution(*press_pos).unwrap();
            let right_solution = parallel.kinetic_solution(*parallel_press_pos).unwrap();
            assert_eq!(left_solution.component, right_solution.component);
            assert_eq!(
                left_solution.capacity.to_bits(),
                right_solution.capacity.to_bits()
            );
            assert_eq!(left_solution.load.to_bits(), right_solution.load.to_bits());
            assert_eq!(
                left_solution.speed.to_bits(),
                right_solution.speed.to_bits()
            );
            assert_eq!(left_solution.status, right_solution.status);
            let left_mixer = serial.kinetic_solution(*mixer_pos).unwrap();
            let right_mixer = parallel.kinetic_solution(*parallel_mixer_pos).unwrap();
            assert_eq!(left_mixer.speed.to_bits(), right_mixer.speed.to_bits());
            assert_eq!(left_mixer.status, right_mixer.status);
            assert_eq!(left.fluid().tank(30), right.fluid().tank(30));
            assert_eq!(left.fluid().tank(31), right.fluid().tank(31));
        }

        for (_, press_pos, mixer_pos) in &regions {
            for factory in [&mut serial, &mut parallel] {
                for (pos, machine_id, resource_id) in [(*press_pos, 20, 12), (*mixer_pos, 21, 14)] {
                    assert_eq!(
                        factory
                            .extract_processor_product(
                                pos,
                                machine_id,
                                Stack {
                                    resource: Resource {
                                        kind: ResourceKind::Item,
                                        id: resource_id,
                                    },
                                    amount: 1,
                                },
                            )
                            .unwrap(),
                        1
                    );
                }
            }
        }
        for ((region, _, _), (parallel_region, _, _)) in regions.iter().zip(&parallel_regions) {
            assert_eq!(region, parallel_region);
            for factory in [&mut serial, &mut parallel] {
                assert_eq!(
                    factory
                        .scheduler_mut()
                        .region_mut(*region)
                        .extract_output(2),
                    Ok(Some(0x7000 + region.x as u32 + 4 * region.z as u32))
                );
            }
        }
    }

    #[test]
    fn cogwheel_gearing_clutch_gearshift_overstress_and_recovery() {
        let reg = core_create_registry(DEFAULT_BASE_STATE_ID);
        let water_wheel_z = reg
            .with_property(
                reg.default_state("create:water_wheel").unwrap(),
                "facing",
                "north",
            )
            .unwrap();
        let large_cog_z = reg
            .with_property(
                reg.default_state("create:large_cogwheel").unwrap(),
                "axis",
                "z",
            )
            .unwrap();
        let small_cog_z = reg
            .with_property(reg.default_state("create:cogwheel").unwrap(), "axis", "z")
            .unwrap();
        let clutch_z = reg
            .with_property(reg.default_state("create:clutch").unwrap(), "axis", "z")
            .unwrap();
        let gearshift_z = reg
            .with_property(reg.default_state("create:gearshift").unwrap(), "axis", "z")
            .unwrap();
        let press = reg.default_state("create:mechanical_press").unwrap();

        let mut factory = CreateFactory::new(reg);
        // Water wheel (8 RPM, 256 SU) -> Large Cog -> diagonal Small Cog (-16 RPM) -> Clutch -> Gearshift
        let p_wheel = DimBlockPos::new(0, 0, 64, 0);
        let p_large = DimBlockPos::new(0, 0, 64, 1);
        let p_small = DimBlockPos::new(0, 1, 65, 1);
        let p_clutch = DimBlockPos::new(0, 1, 65, 2);
        let p_shift = DimBlockPos::new(0, 1, 65, 3);

        let diffs = factory.place_block(p_wheel, water_wheel_z);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].speed_rpm, 8.0);
        assert_eq!(diffs[0].stress_capacity, 256.0);

        factory.place_block(p_large, large_cog_z);
        factory.place_block(p_small, small_cog_z);
        factory.place_block(p_clutch, clutch_z);
        factory.place_block(p_shift, gearshift_z);

        let sol_small = factory.kinetic_solution(p_small).unwrap();
        assert_eq!(sol_small.status, NetworkStatus::Running);
        assert!((sol_small.speed - (-16.0)).abs() < 1e-9);

        // Engage gearshift -> downstream speed flips to +16 RPM.
        let (_, _) = factory.set_powered(p_shift, true).unwrap();
        let sol_shift = factory.kinetic_solution(p_shift).unwrap();
        assert!((sol_shift.speed - 16.0).abs() < 1e-9);

        // Engage clutch -> gearshift disconnects and becomes unpowered (0 RPM).
        let (_, clutch_diffs) = factory.set_powered(p_clutch, true).unwrap();
        assert!(!clutch_diffs.is_empty());
        assert_eq!(
            factory.kinetic_solution(p_shift).unwrap().status,
            NetworkStatus::Unpowered
        );

        // Disengage clutch -> power returns.
        factory.set_powered(p_clutch, false).unwrap();
        assert_eq!(
            factory.kinetic_solution(p_shift).unwrap().status,
            NetworkStatus::Running
        );

        // Add 3 mechanical presses (each 8 SU/RPM * 16 RPM = 128 SU -> 384 SU > 256 SU) -> OVERSTRESSED!
        let p_press1 = DimBlockPos::new(0, 1, 65, 4);
        let p_press2 = DimBlockPos::new(0, 1, 65, 5);
        let p_press3 = DimBlockPos::new(0, 1, 65, 6);
        let press_z = factory
            .registry()
            .with_property(press, "facing", "north")
            .unwrap();
        factory.place_block(p_press1, press_z);
        factory.place_block(p_press2, press_z);
        assert_eq!(
            factory.kinetic_solution(p_press2).unwrap().status,
            NetworkStatus::Running
        );
        factory.place_block(p_press3, press_z);
        assert_eq!(
            factory.kinetic_solution(p_press3).unwrap().status,
            NetworkStatus::Overstressed
        );

        // Remove 1 press -> network recovers cleanly!
        factory.remove_block(p_press3);
        assert_eq!(
            factory.kinetic_solution(p_press2).unwrap().status,
            NetworkStatus::Running
        );
    }

    #[test]
    fn wrench_rotation_disconnects_and_reconnects_shafts() {
        let reg = core_create_registry(DEFAULT_BASE_STATE_ID);
        let wheel_x = reg
            .with_property(
                reg.default_state("create:water_wheel").unwrap(),
                "facing",
                "east",
            )
            .unwrap();
        let shaft_x = reg
            .with_property(reg.default_state("create:shaft").unwrap(), "axis", "x")
            .unwrap();

        let mut factory = CreateFactory::new(reg);
        let p0 = DimBlockPos::new(0, 0, 64, 0);
        let p1 = DimBlockPos::new(0, 1, 64, 0);
        factory.place_block(p0, wheel_x);
        factory.place_block(p1, shaft_x);
        assert_eq!(
            factory.kinetic_solution(p1).unwrap().status,
            NetworkStatus::Running
        );

        // Wrench shaft from X -> Y -> disconnects from X-axis water wheel.
        factory.wrench_rotate(p1).unwrap();
        assert_eq!(
            factory.kinetic_solution(p1).unwrap().status,
            NetworkStatus::Unpowered
        );
        // Wrench Y -> Z -> still disconnected.
        factory.wrench_rotate(p1).unwrap();
        assert_eq!(
            factory.kinetic_solution(p1).unwrap().status,
            NetworkStatus::Unpowered
        );
        // Wrench Z -> X -> reconnects!
        factory.wrench_rotate(p1).unwrap();
        assert_eq!(
            factory.kinetic_solution(p1).unwrap().status,
            NetworkStatus::Running
        );
    }

    #[test]
    fn end_to_end_recipes_belts_fluids_and_custom_dimension_isolation() {
        let reg = core_create_registry(DEFAULT_BASE_STATE_ID);
        let wheel = reg
            .with_property(
                reg.default_state("create:windmill_bearing").unwrap(),
                "facing",
                "south",
            )
            .unwrap();
        let press = reg
            .with_property(
                reg.default_state("create:mechanical_press").unwrap(),
                "facing",
                "north",
            )
            .unwrap();
        let mut factory = CreateFactory::new(reg);

        // Parse a real Create pressing recipe JSON.
        let mut ids = ItemFluidIdTable::new();
        let parsed = parse_create_recipe_json(
            "create:pressing/iron_sheet",
            1,
            br#"{"type":"create:pressing","ingredients":[{"item":"minecraft:iron_ingot"}],"results":[{"id":"create:iron_sheet","count":1}],"processing_time":10}"#,
            &mut ids,
        )
        .unwrap()
        .unwrap();
        let ingot = ids.item_id("minecraft:iron_ingot").unwrap();
        let sheet = ids.item_id("create:iron_sheet").unwrap();
        let water = ids.intern_fluid("minecraft:water");

        // Build factory in Overworld (dim = 0) AND custom dimension (dim = 3)!
        for dim in [0, 3] {
            let p_gen = DimBlockPos::new(dim, 0, 64, 0);
            let p_press = DimBlockPos::new(dim, 0, 64, 1);
            factory.place_block(p_gen, wheel);
            factory.place_block(p_press, press);
            assert_eq!(
                factory.kinetic_solution(p_press).unwrap().status,
                NetworkStatus::Running
            );
            factory
                .add_processor(p_press, 100, 64, 64, vec![parsed.recipe.clone()])
                .unwrap();
            factory
                .insert_processor_ingredient(
                    p_press,
                    100,
                    Stack {
                        resource: Resource {
                            kind: ResourceKind::Item,
                            id: ingot,
                        },
                        amount: 1,
                    },
                )
                .unwrap();
            factory.add_belt_segment(p_gen, 1, 4, 2).unwrap();
            factory.add_belt_segment(p_gen, 2, 4, 2).unwrap();
            factory.link_belt(p_gen, 1, Some(2)).unwrap();
            factory.insert_belt_item(p_gen, 1, ingot).unwrap();

            let t1 = DimBlockPos::new(dim, 2, 64, 0);
            let t2 = DimBlockPos::new(dim, 3, 64, 0);
            factory.add_fluid_tank(t1, 10, 8000).unwrap();
            factory.add_fluid_tank(t2, 11, 8000).unwrap();
            factory.link_fluid_tanks(t1, 10, 11, Some(0)).unwrap();
            factory.insert_fluid(t1, 10, water, 4000).unwrap();
        }

        // Advance 12 ticks: both dimensions independently complete fluid balance,
        // belt transfer, and pressing recipe!
        let mut total_records = 0usize;
        for tick in 1..=12 {
            let outs = factory.step_tick(tick, 1024, None).unwrap();
            for o in outs {
                total_records += o.batch.records;
            }
        }
        assert!(total_records >= 8);

        for dim in [0, 3] {
            let p_press = DimBlockPos::new(dim, 0, 64, 1);
            let got = factory
                .extract_processor_product(
                    p_press,
                    100,
                    Stack {
                        resource: Resource {
                            kind: ResourceKind::Item,
                            id: sheet,
                        },
                        amount: 1,
                    },
                )
                .unwrap();
            assert_eq!(got, 1);

            let region = factory.scheduler().region(p_press.region_key()).unwrap();
            assert_eq!(region.fluid().tank(10).unwrap().amount, 2000);
            assert_eq!(region.fluid().tank(11).unwrap().amount, 2000);
        }
    }

    // ------------------------------------------------------------------
    // Kinetic topology is not region-partitioned (vanilla RotationPropagator)
    // ------------------------------------------------------------------

    /// Water wheel -> shaft -> press laid out across a 32-block region
    /// boundary, plus a pressing recipe that only progresses while the press
    /// is actually driven.
    struct CrossRegionLine {
        factory: CreateFactory,
        wheel: DimBlockPos,
        shaft: DimBlockPos,
        press: DimBlockPos,
        shaft_state: u32,
    }

    fn cross_region_line(origin: i32) -> CrossRegionLine {
        let reg = core_create_registry(DEFAULT_BASE_STATE_ID);
        let wheel = reg
            .with_property(
                reg.default_state("create:water_wheel").unwrap(),
                "facing",
                "east",
            )
            .unwrap();
        let shaft = reg
            .with_property(reg.default_state("create:shaft").unwrap(), "axis", "x")
            .unwrap();
        let press = reg
            .with_property(
                reg.default_state("create:mechanical_press").unwrap(),
                "facing",
                "east",
            )
            .unwrap();

        let mut factory = CreateFactory::new(reg);
        let p_wheel = DimBlockPos::new(0, origin, 64, 0);
        let p_shaft = DimBlockPos::new(0, origin + 1, 64, 0);
        let p_press = DimBlockPos::new(0, origin + 2, 64, 0);
        factory.place_block(p_wheel, wheel);
        factory.place_block(p_shaft, shaft);
        factory.place_block(p_press, press);
        CrossRegionLine {
            factory,
            wheel: p_wheel,
            shaft: p_shaft,
            press: p_press,
            shaft_state: shaft,
        }
    }

    fn pressing_recipe() -> Recipe {
        Recipe {
            id: 31,
            base_ticks: 4,
            inputs: vec![Stack {
                resource: Resource {
                    kind: ResourceKind::Item,
                    id: 41,
                },
                amount: 1,
            }],
            outputs: vec![Stack {
                resource: Resource {
                    kind: ResourceKind::Item,
                    id: 42,
                },
                amount: 1,
            }],
        }
    }

    #[test]
    fn kinetic_network_transmits_across_the_region_boundary() {
        // `x = 31 -> 32` is one block past `REGION_SIDE_BLOCKS`; the second
        // origin sits on a region boundary nine million blocks out so the
        // behaviour is the boundary rule, not a small-coordinate accident.
        for origin in [31, 8_999_999] {
            let line = cross_region_line(origin);
            assert_ne!(
                line.wheel.region_key(),
                line.shaft.region_key(),
                "the shaft must sit in the next region: {origin}"
            );
            assert_eq!(line.shaft.region_key(), line.press.region_key());

            let wheel = line.factory.kinetic_solution(line.wheel).unwrap();
            let press = line.factory.kinetic_solution(line.press).unwrap();
            assert_eq!(
                press.status,
                NetworkStatus::Running,
                "the far side of the boundary is powered: {origin}"
            );
            assert_eq!(press.speed, 8.0, "RPM crosses the boundary: {origin}");
            assert_eq!(press.capacity, 256.0, "wheel capacity: {origin}");
            assert_eq!(press.load, 64.0, "8 SU/RPM press load at 8 RPM: {origin}");
            assert_eq!(
                press.component, wheel.component,
                "one network, one component: {origin}"
            );
        }
    }

    #[test]
    fn far_region_machine_runs_on_cross_boundary_rpm() {
        let mut line = cross_region_line(31);
        let press = line.press;
        let recipe = pressing_recipe();
        let input = recipe.inputs[0];
        let output = recipe.outputs[0];
        line.factory
            .add_processor(press, 20, 4, 4, vec![recipe])
            .unwrap();
        line.factory
            .insert_processor_ingredient(press, 20, input)
            .unwrap();
        for tick in 1..=16 {
            line.factory.step_tick(tick, 16, None).unwrap();
        }
        assert_eq!(
            line.factory
                .extract_processor_product(press, 20, output)
                .unwrap(),
            1,
            "the press in the secondary region processed a full cycle"
        );
    }

    #[test]
    fn breaking_the_boundary_shaft_unpowers_the_far_region_only() {
        let mut line = cross_region_line(31);
        let diffs = line.factory.remove_block(line.shaft);

        // The far node lives in the secondary region; its diff must survive.
        let far = diffs
            .iter()
            .find(|tag| tag.pos == line.press)
            .expect("far-region node diff is emitted");
        assert_eq!(far.speed_rpm, 0.0);
        assert!(!far.overstressed);

        let press = line.factory.kinetic_solution(line.press).unwrap();
        assert_eq!(press.status, NetworkStatus::Unpowered);
        assert_eq!(press.speed, 0.0);

        let wheel = line.factory.kinetic_solution(line.wheel).unwrap();
        assert_eq!(wheel.status, NetworkStatus::Running);
        assert_eq!(wheel.speed, 8.0, "the wheel keeps turning on its own side");

        // Restoring the link re-powers the far machine.
        line.factory.place_block(line.shaft, line.shaft_state);
        assert_eq!(
            line.factory.kinetic_solution(line.press).unwrap().speed,
            8.0
        );
    }

    #[test]
    fn coincident_coordinates_in_another_dimension_never_link() {
        let line = cross_region_line(31);
        // Same `(x, y, z)` column as the shaft, one dimension over: rotation
        // does not cross dimensions, so the nether shaft stays unpowered.
        let nether_shaft = DimBlockPos::new(-1, line.shaft.x, line.shaft.y, line.shaft.z);
        let mut factory = line.factory;
        let shaft_state = line.shaft_state;
        factory.place_block(nether_shaft, shaft_state);

        let overworld = factory.kinetic_solution(line.wheel).unwrap();
        let nether = factory.kinetic_solution(nether_shaft).unwrap();
        assert_eq!(nether.status, NetworkStatus::Unpowered);
        assert_ne!(
            nether.component, overworld.component,
            "a foreign dimension is its own network"
        );
        assert_eq!(overworld.speed, 8.0, "the overworld line is undisturbed");

        // A generator in that same dimension does power it, so the isolation
        // above is the dimension rule and not a broken link.
        let reg = factory.registry();
        let nether_wheel = reg
            .with_property(
                reg.default_state("create:water_wheel").unwrap(),
                "facing",
                "east",
            )
            .unwrap();
        factory.place_block(DimBlockPos::new(-1, line.wheel.x, 64, 0), nether_wheel);
        assert_eq!(
            factory.kinetic_solution(nether_shaft).unwrap().speed,
            8.0,
            "same-dimension neighbours still link across the region boundary"
        );
    }

    #[test]
    fn cross_region_network_survives_a_save_replay_round_trip() {
        // The bridge restores a factory by replaying its placement log in
        // sorted position order into a fresh instance. The rebuilt network must
        // match the live one, which here was built in the opposite edit order.
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let wheel = registry
            .with_property(
                registry.default_state("create:water_wheel").unwrap(),
                "facing",
                "east",
            )
            .unwrap();
        let shaft = registry
            .with_property(registry.default_state("create:shaft").unwrap(), "axis", "x")
            .unwrap();
        let press = registry
            .with_property(
                registry.default_state("create:mechanical_press").unwrap(),
                "facing",
                "east",
            )
            .unwrap();
        let placements = [
            (DimBlockPos::new(0, 31, 64, 0), wheel),
            (DimBlockPos::new(0, 32, 64, 0), shaft),
            (DimBlockPos::new(0, 33, 64, 0), press),
        ];

        let mut live = CreateFactory::new(registry.clone());
        for (pos, state) in placements.iter().rev() {
            live.place_block(*pos, *state);
        }
        let mut replayed = CreateFactory::new(registry);
        let mut save_order = placements.to_vec();
        save_order.sort();
        for (pos, state) in save_order {
            replayed.place_block(pos, state);
        }

        assert_eq!(live.kinetic_node_count(), replayed.kinetic_node_count());
        for (pos, _) in placements {
            let left = live.kinetic_solution(pos).unwrap();
            let right = replayed.kinetic_solution(pos).unwrap();
            assert_eq!(left.status, right.status);
            assert_eq!(left.speed.to_bits(), right.speed.to_bits());
            assert_eq!(left.capacity.to_bits(), right.capacity.to_bits());
            assert_eq!(left.load.to_bits(), right.load.to_bits());
        }

        // The rebuilt network is still one component that spans the boundary,
        // so breaking the boundary shaft splits it exactly like the live world.
        let boundary = DimBlockPos::new(0, 32, 64, 0);
        let far = DimBlockPos::new(0, 33, 64, 0);
        assert_eq!(replayed.kinetic_solution(far).unwrap().speed, 8.0);
        let diffs = replayed.remove_block(boundary);
        assert!(diffs.iter().any(|tag| tag.pos == far));
        assert_eq!(
            replayed.kinetic_solution(far).unwrap().status,
            NetworkStatus::Unpowered
        );
    }
}
