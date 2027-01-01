// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! Generic Mod-to-Substrate Auto-Connector (`UniversalModSubstrate`).
//!
//! Connects ANY unknown mod (Fabric, NeoForge, Forge, datapack, or WASM) to
//! Megu's high-efficiency Rust simulation substrates with **zero hardcoded mod
//! IDs** and **zero Create-specific coupling**:
//!
//! - [`ModSpineHost`] — O(1) section/chunk/block dirty wakeups (zero polling)
//!   and deterministic dimension indexing.
//! - [`BlockCapabilityBus`] — lossless 1.21.1 Data Component cross-mod Item,
//!   Fluid, and Energy atomic transfers (`simulate`-then-commit).
//! - [`mod_offload::recipe_processor::RecipeProcessor`] — due-event native
//!   machine execution (`UniversalKernelKind::DueProcessMachine`) with O(1)
//!   idle skip (`advance_idle_to`), automatically bound from any mod's
//!   extracted [`ModDataBundle`].

use std::collections::{BTreeMap, BTreeSet};

use megu_core::coords::{BlockPos, DimIndex, SectionKey};
use mod_offload::kernel_router::{GraphDomain, UniversalKernelKind};
use mod_offload::recipe_processor::{
    Drive, Recipe, RecipeEvent, RecipeProcessor, Resource, ResourceKind, Stack, REFERENCE_RPM,
};

use crate::auto_adapter::ModDataBundle;
use crate::capability_bus::{
    BlockCapabilityBus, BlockCoord, CapabilityFluidStack, CapabilityItemStack,
    EnergyTransferHandler, FaceDirection, FluidTransferHandler, ItemTransferHandler,
};
use crate::spine_bridge::{ModSpineHost, ModWakeEvent, ModWatch};

/// Which high-efficiency native substrate kernel(s) a mod automatically bound to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubstrateBindingReport {
    pub mod_id: String,
    pub kernels: Vec<UniversalKernelKind>,
    pub machine_id: Option<u32>,
    pub recipes_bound: usize,
    pub namespaces: Vec<String>,
    pub subscriptions: Vec<u64>,
}

/// Unified, mod-agnostic host connecting arbitrary unknown mods directly into
/// Megu's high-efficiency Rust substrates (`ModSpineHost`, `BlockCapabilityBus`,
/// and `mod_offload` due-event kernels).
pub struct UniversalModSubstrate {
    spine: ModSpineHost,
    cap_bus: BlockCapabilityBus,
    recipe_processor: RecipeProcessor,
    next_machine_id: u32,
    next_resource_id: u32,
    resource_ids: BTreeMap<String, u32>,
    resource_names: BTreeMap<u32, String>,
    bindings: Vec<SubstrateBindingReport>,
}

impl Default for UniversalModSubstrate {
    fn default() -> Self {
        Self::new()
    }
}

impl UniversalModSubstrate {
    pub fn new() -> Self {
        Self {
            spine: ModSpineHost::new(),
            cap_bus: BlockCapabilityBus::new(),
            recipe_processor: RecipeProcessor::default(),
            next_machine_id: 1,
            next_resource_id: 1,
            resource_ids: BTreeMap::new(),
            resource_names: BTreeMap::new(),
            bindings: Vec::new(),
        }
    }

    pub fn spine(&self) -> &ModSpineHost {
        &self.spine
    }

    pub fn spine_mut(&mut self) -> &mut ModSpineHost {
        &mut self.spine
    }

    pub fn cap_bus(&self) -> &BlockCapabilityBus {
        &self.cap_bus
    }

    pub fn cap_bus_mut(&mut self) -> &mut BlockCapabilityBus {
        &mut self.cap_bus
    }

    pub fn recipe_processor(&self) -> &RecipeProcessor {
        &self.recipe_processor
    }

    pub fn bindings(&self) -> &[SubstrateBindingReport] {
        &self.bindings
    }

    /// Intern a canonical `"namespace:item"` identifier into a dense
    /// `mod_offload::recipe_processor::Resource` id.
    pub fn intern_resource(&mut self, item_id: &str) -> Resource {
        if let Some(&id) = self.resource_ids.get(item_id) {
            return Resource {
                kind: ResourceKind::Item,
                id,
            };
        }
        let id = self.next_resource_id;
        self.next_resource_id = self.next_resource_id.saturating_add(1);
        self.resource_ids.insert(item_id.to_owned(), id);
        self.resource_names.insert(id, item_id.to_owned());
        Resource {
            kind: ResourceKind::Item,
            id,
        }
    }

    pub fn resource_name(&self, res: Resource) -> Option<&str> {
        self.resource_names.get(&res.id).map(String::as_str)
    }

    /// Automatically infer and bind high-efficiency native kernels from an
    /// unknown mod's extracted [`ModDataBundle`]. Zero mod-name special cases.
    pub fn bind_mod_bundle(
        &mut self,
        mod_id: &str,
        bundle: &ModDataBundle,
        watch_section: Option<SectionKey>,
    ) -> SubstrateBindingReport {
        let mut kernels: BTreeSet<UniversalKernelKind> = BTreeSet::new();
        let mut subscriptions = Vec::new();
        if let Some(sec) = watch_section {
            subscriptions.push(self.spine.subscribe(mod_id, ModWatch::Section(sec)));
        }

        // Convert every generic extracted recipe directly into a due-event
        // native `mod_offload::recipe_processor::Recipe` (no per-tick guest callback).
        let mut native_recipes: Vec<Recipe> = Vec::new();
        for (idx, parsed) in bundle.recipes.iter().enumerate() {
            if parsed.recipe.inputs.is_empty() || parsed.recipe.outputs.is_empty() {
                continue;
            }
            let mut r = parsed.recipe.clone();
            r.id = idx as u32 + 1;
            r.base_ticks = r.base_ticks.max(1);
            native_recipes.push(r);
        }

        let mut machine_id = None;
        if !native_recipes.is_empty() {
            let mid = self.next_machine_id;
            self.next_machine_id = self.next_machine_id.saturating_add(1);
            let drive = Drive::Mechanical {
                rpm: REFERENCE_RPM,
                overstressed: false,
            };
            if self
                .recipe_processor
                .add_machine(mid, 64, 64, native_recipes.clone(), drive)
                .is_ok()
            {
                machine_id = Some(mid);
                kernels.insert(UniversalKernelKind::DueProcessMachine);
            }
        }

        if bundle
            .tags
            .keys()
            .any(|k| k.starts_with("c:") || k.contains("ingots") || k.contains("gems"))
        {
            kernels.insert(UniversalKernelKind::ConservationTransfer);
            kernels.insert(UniversalKernelKind::GraphNetwork(GraphDomain::Logistics));
        }

        let report = SubstrateBindingReport {
            mod_id: mod_id.to_owned(),
            kernels: kernels.into_iter().collect(),
            machine_id,
            recipes_bound: native_recipes.len(),
            namespaces: bundle.namespaces.clone(),
            subscriptions,
        };
        self.bindings.push(report.clone());
        report
    }

    /// Feed an input stack into an auto-bound native `RecipeProcessor` machine
    /// and advance due-event ticks lazily (zero work on idle ticks).
    pub fn insert_and_run_machine(
        &mut self,
        machine_id: u32,
        input: Stack,
        target_tick: u64,
    ) -> Result<Vec<RecipeEvent>, String> {
        self.recipe_processor
            .insert(machine_id, input)
            .map_err(|e| format!("insert failed: {e:?}"))?;
        let mut events = Vec::new();
        while let Some(due) = self.recipe_processor.next_due() {
            if due > target_tick {
                break;
            }
            self.recipe_processor.advance_idle_to(due);
            if let Some(ev) = self.recipe_processor.step() {
                events.push(ev);
            }
        }
        Ok(events)
    }

    pub fn register_item_endpoint(
        &mut self,
        coord: BlockCoord,
        handler: Box<dyn ItemTransferHandler + Send>,
    ) {
        self.cap_bus.register_item_handler(coord, handler);
    }

    pub fn register_fluid_endpoint(
        &mut self,
        coord: BlockCoord,
        handler: Box<dyn FluidTransferHandler + Send>,
    ) {
        self.cap_bus.register_fluid_handler(coord, handler);
    }

    pub fn register_energy_endpoint(
        &mut self,
        coord: BlockCoord,
        handler: Box<dyn EnergyTransferHandler + Send>,
    ) {
        self.cap_bus.register_energy_handler(coord, handler);
    }

    pub fn transfer_item_between(
        &mut self,
        from: &BlockCoord,
        from_face: Option<FaceDirection>,
        to: &BlockCoord,
        to_face: Option<FaceDirection>,
        max_count: u32,
    ) -> u32 {
        self.cap_bus
            .transfer_item_between(from, from_face, to, to_face, max_count, None)
    }

    pub fn transfer_fluid_between(
        &mut self,
        from: &BlockCoord,
        from_face: Option<FaceDirection>,
        to: &BlockCoord,
        to_face: Option<FaceDirection>,
        max_mb: u64,
    ) -> u64 {
        self.cap_bus
            .transfer_fluid_between(from, from_face, to, to_face, max_mb)
    }

    pub fn transfer_energy_between(
        &mut self,
        from: &BlockCoord,
        from_face: Option<FaceDirection>,
        to: &BlockCoord,
        to_face: Option<FaceDirection>,
        max_fe: u64,
    ) -> u64 {
        self.cap_bus
            .transfer_energy_between(from, from_face, to, to_face, max_fe)
    }

    pub fn notify_block_changed(&mut self, dim: DimIndex, pos: BlockPos) -> (u64, u64) {
        self.spine.notify_block_changed(dim, pos)
    }

    pub fn drain_wakes_for(&mut self, mod_id: &str) -> Vec<ModWakeEvent> {
        self.spine.drain_wakes_for(mod_id)
    }

    pub fn probe_component_item_stack(
        item_id: &str,
        count: u32,
        components: Vec<u8>,
    ) -> CapabilityItemStack {
        CapabilityItemStack::with_components(item_id, count, components)
    }

    pub fn probe_fluid_stack(fluid_id: &str, amount_mb: u64) -> CapabilityFluidStack {
        CapabilityFluidStack::new(fluid_id, amount_mb)
    }
}

/// Execution lane assigned independently per mod when running a mixed modpack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HybridModLane {
    SupersededNative,
    NativeSubstrate,
    WasmZeroJvm,
    JvmIsolated,
    Unsupported,
}

/// Capability profile of one discovered mod for per-mod lane assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HybridModDescriptor {
    pub mod_id: String,
    pub superseded_by_native: bool,
    pub native_substrate_eligible: bool,
    pub wasm_liftable: bool,
    pub requires_jvm: bool,
}

/// Assign each mod independently to its fastest safe lane with guaranteed
/// unique ownership (zero double-execution across runtimes).
pub fn plan_hybrid_mod_lanes(
    mods: &[HybridModDescriptor],
    jvm_available: bool,
    wasm_built: bool,
) -> BTreeMap<String, HybridModLane> {
    let mut out = BTreeMap::new();
    for m in mods {
        if out.contains_key(&m.mod_id) {
            continue;
        }
        let lane = if m.superseded_by_native {
            HybridModLane::SupersededNative
        } else if m.native_substrate_eligible && !m.requires_jvm && !m.wasm_liftable {
            HybridModLane::NativeSubstrate
        } else if m.wasm_liftable && !m.requires_jvm && wasm_built {
            HybridModLane::WasmZeroJvm
        } else if m.native_substrate_eligible && !m.requires_jvm {
            HybridModLane::NativeSubstrate
        } else if jvm_available {
            HybridModLane::JvmIsolated
        } else {
            HybridModLane::Unsupported
        };
        out.insert(m.mod_id.clone(), lane);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability_bus::{SimpleEnergyBuffer, SimpleFluidTank, SimpleSlotInventory};
    use crate::data_loader::ParsedModRecipe;

    #[test]
    fn unknown_mods_bind_and_interoperate_across_all_three_substrates() {
        let mut sub = UniversalModSubstrate::new();
        let mut bundle = ModDataBundle::default();
        bundle.namespaces.push("synth_alpha".to_owned());
        let in_res = Resource {
            kind: ResourceKind::Item,
            id: 10,
        };
        let out_res = Resource {
            kind: ResourceKind::Item,
            id: 11,
        };
        bundle.recipes.push(ParsedModRecipe {
            name: "synth_alpha:smelt_ruby".to_owned(),
            recipe_type: "minecraft:crafting_shapeless".to_owned(),
            recipe: Recipe {
                id: 1,
                base_ticks: 10,
                inputs: vec![Stack {
                    resource: in_res,
                    amount: 1,
                }],
                outputs: vec![Stack {
                    resource: out_res,
                    amount: 2,
                }],
            },
        });
        bundle.tags.insert(
            "c:item/ingots".to_owned(),
            vec!["synth_alpha:ruby_ingot".to_owned()],
        );

        let sec = SectionKey::from_block_pos(DimIndex::OVERWORLD, 3, 64, 5);
        let rep = sub.bind_mod_bundle("synth_alpha", &bundle, Some(sec));
        assert!(rep.machine_id.is_some());
        assert_eq!(rep.recipes_bound, 1);
        assert!(rep.kernels.contains(&UniversalKernelKind::DueProcessMachine));
        assert!(rep.kernels.contains(&UniversalKernelKind::ConservationTransfer));

        // 1. O(1) ModSpineHost wakeup on block change inside watched section
        sub.notify_block_changed(DimIndex::OVERWORLD, BlockPos::new(3, 64, 5));
        let wakes = sub.drain_wakes_for("synth_alpha");
        assert_eq!(wakes.len(), 1);

        // 2. Native due-event RecipeProcessor execution (zero per-tick polling)
        let events = sub
            .insert_and_run_machine(
                rep.machine_id.unwrap(),
                Stack {
                    resource: in_res,
                    amount: 1,
                },
                100,
            )
            .expect("machine run");
        assert_eq!(events.len(), 1);

        // 3. Cross-mod atomic Item (with Data Components) + Fluid + Energy transfers
        let pos_a = BlockCoord::new("minecraft:overworld", 0, 64, 0);
        let pos_b = BlockCoord::new("minecraft:overworld", 1, 64, 0);
        let mut inv_a = SimpleSlotInventory::new(1, 64);
        inv_a.set_slot(
            0,
            Some(UniversalModSubstrate::probe_component_item_stack(
                "synth_alpha:ruby_ingot",
                4,
                vec![0xCA, 0xFE, 0x12, 0x11],
            )),
        );
        sub.register_item_endpoint(pos_a.clone(), Box::new(inv_a));
        sub.register_item_endpoint(pos_b.clone(), Box::new(SimpleSlotInventory::new(1, 64)));
        assert_eq!(
            sub.transfer_item_between(
                &pos_a,
                Some(FaceDirection::East),
                &pos_b,
                Some(FaceDirection::West),
                4,
            ),
            4
        );

        let mut tank_a = SimpleFluidTank::new(4000);
        tank_a.set_fluid(Some(UniversalModSubstrate::probe_fluid_stack(
            "synth_alpha:liquid_ruby",
            1000,
        )));
        sub.register_fluid_endpoint(pos_a.clone(), Box::new(tank_a));
        sub.register_fluid_endpoint(pos_b.clone(), Box::new(SimpleFluidTank::new(4000)));
        assert_eq!(sub.transfer_fluid_between(&pos_a, None, &pos_b, None, 500), 500);

        let mut bat_a = SimpleEnergyBuffer::new(10_000);
        bat_a.set_stored(2500);
        sub.register_energy_endpoint(pos_a.clone(), Box::new(bat_a));
        sub.register_energy_endpoint(pos_b.clone(), Box::new(SimpleEnergyBuffer::new(10_000)));
        assert_eq!(sub.transfer_energy_between(&pos_a, None, &pos_b, None, 1000), 1000);
    }
}
