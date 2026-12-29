// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from live_mod_bridge_caps.rs ===

// ---------------------------------------------------------------------------
// XMOD1: one shared cross-mod capability bus + one shared tag index.
// ---------------------------------------------------------------------------

/// One shared `#c:*`/`#forge:*`/`#neoforge:*` membership probe over the
/// merged index every scanned mod JAR (and Jar-in-Jar member) fed during
/// `scan_mods_dir`, seeded with the Vanilla 1.21.1 `c:` baseline. Nested
/// references expand at query time under the index's bounded-depth,
/// fail-closed rules; `tag` accepts the bare path or an already-prefixed
/// `#tag`/`ns:path` spelling the index canonicalizes.
#[cfg(feature = "mod-suite")]
fn live_unified_tag_matches(domain: TagDomain, tag: &str, id: &str) -> bool {
    live_mod_suite()
        .lock_unpoison()
        .unified_tags
        .matches(domain, tag, id)
}

/// Item-tag membership through the merged cross-mod index: every scanned mod
/// JAR's `data/<ns>/tags/item(s)/*.json` plus the Vanilla 1.21.1 `c:` baseline.
/// This is the half of `item_in_tag` (in `play_protocol_combat.rs`) that only a
/// scanned mod JAR can answer; the datapack and legacy mirrors are consulted
/// there before this is asked, which is why the default build returns `false`.
#[cfg(feature = "mod-suite")]
fn live_mod_item_in_tag(item: i64, tag: &str) -> bool {
    item_to_name(item).is_some_and(|name| live_unified_tag_matches(TagDomain::Item, tag, name))
}

/// `false` without `mod-suite`: no mod JAR was scanned, so no cross-mod tag
/// index exists and the datapack/mirror lookup is the whole answer.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_item_in_tag(_item: i64, _tag: &str) -> bool {
    false
}

/// The process-wide cross-mod capability bus: Create ducts and tanks,
/// culinary cooking pots, generic storage endpoints, and every
/// `ModOffloadProfile`-declared mod block register their
/// item/fluid/energy handlers here so transfers between mods need zero
/// per-mod glue. Poison-tolerant like every live bridge singleton.
#[cfg(feature = "mod-suite")]
fn live_cap_bus() -> &'static Mutex<BlockCapabilityBus> {
    &mod_suite_stores_root().live_cap_bus
}

#[cfg(feature = "mod-suite")]
fn live_cap_bus_guard() -> std::sync::MutexGuard<'static, BlockCapabilityBus> {
    live_cap_bus().lock_unpoison()
}

/// Endpoint-registration bookkeeping kept beside the bus: which cells
/// currently expose a Create or declarative-profile handler, so block
/// removal unregisters the right thing and plain state-id churn
/// (facing/powered flips) never silently drops stored cargo.
#[cfg(feature = "mod-suite")]
#[derive(Default)]
struct LiveCapState {
    /// `FactoryPos -> block_id` for every Create cell with a live bus
    /// endpoint.
    create_cells: BTreeMap<FactoryPos, String>,
    /// `BlockCoord`s registered from
    /// `ModOffloadProfile::capability_endpoints_for`.
    profile_cells: BTreeSet<BlockCoord>,
    /// `(dim, x, y, z) -> shape` for every JAR-declared block whose id
    /// implied a generic capability endpoint — the bookkeeping that lets
    /// `live_cap_sync_generic_endpoint` drop exactly the kind it
    /// registered and lets `live_cap_generic_step` find the cells.
    generic_cells: BTreeMap<DimBlockPos, GenericCapShape>,
}

#[cfg(feature = "mod-suite")]
fn live_cap_state() -> &'static Mutex<LiveCapState> {
    &mod_suite_stores_root().live_cap_state
}

/// Canonical `BlockCoord` for a world cell: vanilla dims keep their
/// `"minecraft:*"` ids, registered custom dims their datapack key, and
/// unregistered raw slots still get a stable unique id.
#[cfg(feature = "mod-suite")]
fn live_cap_coord(dim: DimId, x: i32, y: i32, z: i32) -> BlockCoord {
    let id = dim.dimension_id();
    BlockCoord::new(
        if id.is_empty() {
            format!("megu:dim_{}", dim.raw())
        } else {
            id.to_string()
        },
        x,
        y,
        z,
    )
}

#[cfg(feature = "mod-suite")]
fn live_cap_coord_of(pos: FactoryPos) -> BlockCoord {
    live_cap_coord(DimId::from_raw(pos.dim as u32), pos.x, pos.y, pos.z)
}

#[cfg(feature = "mod-suite")]
pub use megu_mod_bridge::caps_and_gui::{
    live_mod_gui_v1_encode, LiveModGuiEncodeError, LiveModGuiOp, LIVE_MOD_GUI_V1_CHANNEL,
};
#[cfg(feature = "mod-suite")]
pub(crate) use megu_mod_bridge::caps_and_gui::{
    live_cap_face_of, live_cap_generic_shape, live_cap_remove_endpoints,
    live_mod_gui_v1_cooking_pot_batch, GenericCapShape, LIVE_CAP_GENERIC_GEN_FE_PER_TICK,
    LIVE_CAP_GENERIC_STEP_CELLS, LIVE_CAP_STEP_FLUID_MB, LIVE_CAP_STEP_ITEMS,
};

/// Internal `i64` item id → the namespaced bus id. `item_to_name` yields
/// bare vanilla paths ("wheat"); the bus speaks namespaced ids, so
/// unqualified names re-qualify as `minecraft:*` while `create:*` and
/// other already-namespaced names pass through untouched. Unknown ids
/// get a stable `megu:item_*` placeholder so cargo never loses identity.
#[cfg(feature = "mod-suite")]
fn live_cap_item_name(item: i64) -> String {
    item_to_name(item)
        .map(live_namespaced_item_name)
        .unwrap_or_else(|| format!("megu:item_{item}"))
}

/// A bus endpoint backed by the same runtime the pot or forge scheduler
/// owns, so inserts/extracts mutate canonical state (not a shadow inventory).
#[cfg(feature = "mod-suite")]
struct LiveSharedItemEndpoint<T> {
    inner: Arc<Mutex<T>>,
}

#[cfg(feature = "mod-suite")]
impl<T: ItemTransferHandler + 'static> ItemTransferHandler for LiveSharedItemEndpoint<T> {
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
        self.inner
            .lock_unpoison()
            .insert_item(face, stack, simulate)
    }

    fn extract_item(
        &mut self,
        face: Option<FaceDirection>,
        max_count: u32,
        filter: Option<&dyn Fn(&CapabilityItemStack) -> bool>,
        simulate: bool,
    ) -> Option<CapabilityItemStack> {
        self.inner
            .lock_unpoison()
            .extract_item(face, max_count, filter, simulate)
    }

    fn slots(&self) -> usize {
        self.inner.lock_unpoison().slots()
    }
}

/// Insert `count` of `item_id` (with lossless 1.21.1 `raw_components`)
/// into the capability endpoint at `(dim, x, y, z)` through `face`
/// (`None` = internal access). Returns the accepted count; `simulate`
/// probes without mutating. `0` when no endpoint occupies the cell.
///
/// A live Create duct cell takes component-free stacks with a resolvable
/// live item id straight through [`live_create_duct_insert`] — the
/// transport FIFO for moving ducts, the `held` slot for depots/basins —
/// the same hopper-insert path vanilla-adjacent consumers use. That call
/// runs BEFORE the bus lock: it takes `live_create_state` internally and
/// the bus never nests inside it. Component-tagged stacks and foreign
/// item ids skip the duct and land in the endpoint's slot store where
/// their bytes and ids survive losslessly.
#[cfg(feature = "mod-suite")]
#[allow(clippy::too_many_arguments)]
fn live_cap_insert_item(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    face: Option<FaceDirection>,
    item_id: &str,
    count: u32,
    raw_components: &[u8],
    simulate: bool,
) -> u32 {
    let coord = live_cap_coord(dim, x, y, z);
    let mut stack = CapabilityItemStack::with_components(item_id, count, raw_components.to_vec());
    let pos = FactoryPos::new(dim.raw() as i32, x, y, z);
    if stack.raw_components.is_empty() {
        let is_duct = {
            let state = live_cap_state().lock_unpoison();
            state
                .create_cells
                .get(&pos)
                .is_some_and(|id| live_duct_kind(id).is_some())
        };
        if is_duct {
            if let Some(item) = name_to_item(item_id) {
                if simulate {
                    // Read-only probe of the live duct's room: `held` slot
                    // for depot/basin, staging-FIFO headroom elsewhere.
                    let room = live_create_with(|rt| {
                        let kind = rt.duct_kind_at(pos)?;
                        Some(match kind {
                            LiveDuctKind::Depot | LiveDuctKind::Basin => kind
                                .held_capacity()
                                .saturating_sub(rt.held.get(&pos).map_or(0, |h| h.items.len()))
                                as u32,
                            _ => {
                                let used = rt
                                    .duct_machines
                                    .get(&pos)
                                    .and_then(|_| rt.duct_machine_state(pos))
                                    .map(|m| m.input_items)
                                    .unwrap_or(0);
                                kind.capacity().saturating_sub(used as u32)
                            }
                        })
                    })
                    .flatten()
                    .unwrap_or(0);
                    stack.count = stack.count.saturating_sub(room);
                } else {
                    while stack.count > 0 && live_create_duct_insert(dim, x, y, z, item) {
                        stack.count -= 1;
                    }
                }
            }
        }
    }
    if stack.count == 0 {
        return count;
    }
    let refused = {
        let mut bus = live_cap_bus_guard();
        bus.item_endpoint_mut(&coord)
            .map_or(stack.count, |endpoint| {
                endpoint.insert_item(face, &stack, simulate).count
            })
    };
    let accepted = count.saturating_sub(refused);
    if accepted > 0 && !simulate {
        // A fed cooking pot may have become cookable — re-arm its
        // deadline outside the bus lock.
        live_cap_notify_pot_fed(&coord);
    }
    accepted
}

/// Extract up to `max_count` items from the endpoint at
/// `(dim, x, y, z)` through `face`; the returned stack keeps its
/// `raw_components` byte-identical. `None` when the cell hosts no
/// endpoint or holds nothing extractable. Depot/basin cells additionally
/// serve their `held` slot — hopper-style pulls read it here; cargo
/// inside the transport machinery itself is not pullable, matching real
/// Create.
#[cfg(feature = "mod-suite")]
fn live_cap_extract_item(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    face: Option<FaceDirection>,
    max_count: u32,
    simulate: bool,
) -> Option<CapabilityItemStack> {
    let coord = live_cap_coord(dim, x, y, z);
    {
        let mut bus = live_cap_bus_guard();
        if let out @ Some(_) = bus
            .item_endpoint_mut(&coord)
            .and_then(|ep| ep.extract_item(face, max_count, None, simulate))
        {
            return out;
        }
    }
    let pos = FactoryPos::new(dim.raw() as i32, x, y, z);
    let held_duct = {
        let state = live_cap_state().lock_unpoison();
        state.create_cells.get(&pos).is_some_and(|id| {
            matches!(
                live_duct_kind(id),
                Some(LiveDuctKind::Depot | LiveDuctKind::Basin)
            )
        })
    };
    if !held_duct {
        return None;
    }
    live_create_with(|rt| {
        let &item = rt.held.get(&pos)?.items.last()?;
        let name = live_cap_item_name(item);
        if !simulate {
            let h = rt.held.get_mut(&pos)?;
            h.items.pop();
            if h.items.is_empty() {
                rt.held.remove(&pos);
            }
            // AUTO-OPT: a pull changed the machine's inputs — reset its
            // cadence so the recipe fingerprint re-evaluates at once.
            live_auto_machine_wake_positions(&[pos]);
        }
        Some(CapabilityItemStack::new(name, 1))
    })
    .flatten()
}

/// Atomically move up to `max_count` items between the endpoints at
/// `from`/`to` inside `dim` — the bus's simulate-then-commit contract
/// makes every hop all-or-nothing, so a full destination can never
/// duplicate or vanish cargo.
#[cfg(feature = "mod-suite")]
fn live_cap_transfer_adjacent(
    dim: DimId,
    from: [i32; 3],
    from_face: FaceDirection,
    to: [i32; 3],
    to_face: FaceDirection,
    max_count: u32,
) -> u32 {
    live_cap_bus_guard().transfer_item_between(
        &live_cap_coord(dim, from[0], from[1], from[2]),
        Some(from_face),
        &live_cap_coord(dim, to[0], to[1], to[2]),
        Some(to_face),
        max_count,
        None,
    )
}

/// Atomically move up to `max_mb` of fluid between two bus endpoints.
#[cfg(feature = "mod-suite")]
fn live_cap_transfer_fluid(
    dim: DimId,
    from: [i32; 3],
    from_face: FaceDirection,
    to: [i32; 3],
    to_face: FaceDirection,
    max_mb: u64,
) -> u64 {
    live_cap_bus_guard().transfer_fluid_between(
        &live_cap_coord(dim, from[0], from[1], from[2]),
        Some(from_face),
        &live_cap_coord(dim, to[0], to[1], to[2]),
        Some(to_face),
        max_mb,
    )
}

/// Atomically move up to `max_fe` of FE energy between two bus endpoints.
#[cfg(feature = "mod-suite")]
fn live_cap_transfer_energy(
    dim: DimId,
    from: [i32; 3],
    from_face: FaceDirection,
    to: [i32; 3],
    to_face: FaceDirection,
    max_fe: u64,
) -> u64 {
    live_cap_bus_guard().transfer_energy_between(
        &live_cap_coord(dim, from[0], from[1], from[2]),
        Some(from_face),
        &live_cap_coord(dim, to[0], to[1], to[2]),
        Some(to_face),
        max_fe,
    )
}

/// Fill the fluid endpoint at `(dim, x, y, z)` with `fluid_id`
/// (component bytes preserved); returns accepted mB.
#[cfg(feature = "mod-suite")]
#[allow(clippy::too_many_arguments)]
fn live_cap_fill_fluid(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    fluid_id: &str,
    amount_mb: u64,
    raw_components: &[u8],
    simulate: bool,
) -> u64 {
    let stack = CapabilityFluidStack::with_components(fluid_id, amount_mb, raw_components.to_vec());
    live_cap_bus_guard()
        .fluid_endpoint_mut(&live_cap_coord(dim, x, y, z))
        .map_or(0, |ep| ep.fill_fluid(None, &stack, simulate))
}

/// Drain up to `max_mb` from the fluid endpoint at `(dim, x, y, z)`.
#[cfg(feature = "mod-suite")]
fn live_cap_drain_fluid(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    max_mb: u64,
    simulate: bool,
) -> Option<CapabilityFluidStack> {
    live_cap_bus_guard()
        .fluid_endpoint_mut(&live_cap_coord(dim, x, y, z))?
        .drain_fluid(None, max_mb, None, simulate)
}

/// Push `max_fe` into the energy endpoint at `(dim, x, y, z)`; returns
/// accepted FE.
#[cfg(feature = "mod-suite")]
fn live_cap_receive_energy(dim: DimId, x: i32, y: i32, z: i32, max_fe: u64, simulate: bool) -> u64 {
    live_cap_bus_guard()
        .energy_endpoint_mut(&live_cap_coord(dim, x, y, z))
        .map_or(0, |ep| ep.receive_energy(None, max_fe, simulate))
}

/// Register a generic `slots`-deep item endpoint (hopper/chest-shaped
/// storage — the shape vanilla containers and data-driven mod blocks
/// share) at `(dim, x, y, z)`.
#[cfg(feature = "mod-suite")]
fn live_cap_register_slot_inventory(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    slots: usize,
    max_stack: u32,
) {
    live_cap_bus_guard().register_item_handler(
        live_cap_coord(dim, x, y, z),
        Box::new(SimpleSlotInventory::new(slots, max_stack)),
    );
    live_cap_bus_arm();
}

/// Register a generic `capacity_mb` fluid endpoint at `(dim, x, y, z)`.
#[cfg(feature = "mod-suite")]
fn live_cap_register_fluid_tank(dim: DimId, x: i32, y: i32, z: i32, capacity_mb: u64) {
    live_cap_bus_guard().register_fluid_handler(
        live_cap_coord(dim, x, y, z),
        Box::new(SimpleFluidTank::new(capacity_mb)),
    );
    live_cap_bus_arm();
}

/// Register a generic `capacity_fe` FE buffer at `(dim, x, y, z)`.
#[cfg(feature = "mod-suite")]
fn live_cap_register_energy_buffer(dim: DimId, x: i32, y: i32, z: i32, capacity_fe: u64) {
    live_cap_bus_guard().register_energy_handler(
        live_cap_coord(dim, x, y, z),
        Box::new(SimpleEnergyBuffer::new(capacity_fe)),
    );
    live_cap_bus_arm();
}

/// Drop every capability handler at `(dim, x, y, z)` and forget the cell
/// in the registration table.
#[cfg(feature = "mod-suite")]
fn live_cap_unregister(dim: DimId, x: i32, y: i32, z: i32) {
    let coord = live_cap_coord(dim, x, y, z);
    live_cap_remove_endpoints(&mut live_cap_bus_guard(), &coord);
}

/// The first non-empty endpoint set any loaded universal profile declares
/// for `block_id` (`None` when no profile gives the block a capability —
/// including builds without `create-offload`).
#[cfg(feature = "mod-suite")]
fn live_cap_profile_endpoints(
    block_id: &str,
) -> Option<mod_adapter_core::profile::ProfileCapabilityEndpoints> {
    #[cfg(feature = "create-offload")]
    {
        let bridge = mod_offload_bridge()
            .lock_unpoison();
        for profile in &bridge.profiles {
            let endpoints = profile.capability_endpoints_for(block_id);
            if !endpoints.is_empty() {
                return Some(endpoints);
            }
        }
    }
    #[cfg(not(feature = "create-offload"))]
    let _ = block_id;
    None
}

/// Register the endpoints `ModOffloadProfile::capability_endpoints_for`
/// declares for `block_id` at `(dim, x, y, z)` on the shared bus — the
/// first loaded profile declaring the block wins. `false` when the block
/// carries no declared capability.
#[cfg(feature = "mod-suite")]
fn live_cap_register_profile_block(dim: DimId, x: i32, y: i32, z: i32, block_id: &str) -> bool {
    let coord = live_cap_coord(dim, x, y, z);
    let Some(endpoints) = live_cap_profile_endpoints(block_id) else {
        return false;
    };
    let mut state = live_cap_state().lock_unpoison();
    let mut bus = live_cap_bus_guard();
    endpoints.register_into(&mut bus, &coord);
    state.profile_cells.insert(coord);
    live_cap_bus_arm();
    true
}

/// Mirror a block write onto the capability-bus profile table: a plan
/// block id any loaded profile declares gets its endpoints (re)registered,
/// and a cell that stops being a capability block drops them. Called from
/// `live_create_on_block_set` after the Create runtime synced — a Create
/// state resolves to `None` here, so the two registration tables never
/// fight over a cell.
#[cfg(feature = "mod-suite")]
fn live_cap_sync_profile_endpoint(dim: DimId, x: i32, y: i32, z: i32, st: u32) {
    let coord = live_cap_coord(dim, x, y, z);
    let block_id = live_mod_name_for_state(st);
    let registered = block_id
        .as_deref()
        .is_some_and(|id| live_cap_register_profile_block(dim, x, y, z, id));
    if !registered {
        let mut state = live_cap_state().lock_unpoison();
        if state.profile_cells.remove(&coord) {
            live_cap_remove_endpoints(&mut live_cap_bus_guard(), &coord);
        }
    }
}

/// `coord` received items through the bus — when it addresses a live
/// cooking pot, re-arm its completion deadline so bus-fed ingredients
/// wake a sleeping pot like a manual insert would.
#[cfg(feature = "mod-suite")]
fn live_cap_notify_pot_fed(coord: &BlockCoord) {
    let mut suite = live_mod_suite().lock_unpoison();
    if !suite.active {
        return;
    }
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let key = suite
        .cooking_pots
        .keys()
        .copied()
        .find(|&(d, x, y, z)| live_cap_coord(d, x, y, z) == *coord);
    if let Some(key) = key {
        suite.refresh_cooking_pot(key, tick);
    }
}

/// One cross-mod transfer pass: every armed Create duct pushes toward its
/// live downstream cell when that cell hosts a *foreign* bus item endpoint
/// (duct-to-duct flow stays on `SleepingTransport`), and Create fluid
/// pipes/pumps push toward adjacent fluid endpoints. Called from
/// `live_mod_tick`, so the ordinary game tick moves cargo between mods
/// with zero per-mod glue.
#[cfg(feature = "mod-suite")]
fn live_cap_bus_step() {
    if !live_mod_gate_active(&LIVE_CAP_BUS_ACTIVE) {
        return;
    }
    let word_before_scan = LIVE_CAP_BUS_ACTIVE.load(Ordering::Acquire);
    let (create_work, generic_work) = live_cap_bus_work_bits();
    if !create_work {
        if !generic_work {
            live_mod_park_gate_when_idle(&LIVE_CAP_BUS_ACTIVE, word_before_scan);
        }
        return;
    }
    let fed: Vec<BlockCoord> = live_create_with(|rt| rt.cap_bus_step()).unwrap_or_default();
    for coord in &fed {
        live_cap_notify_pot_fed(coord);
    }
}

/// Drop every registered endpoint and the registration bookkeeping —
/// suite (re)install and test isolation both run through here so a fresh
/// boot never inherits stale handlers.
#[cfg(feature = "mod-suite")]
fn live_cap_reset() {
    *live_cap_bus_guard() = BlockCapabilityBus::new();
    *live_cap_state().lock_unpoison() = LiveCapState::default();
}

// === Consolidated from live_mod_bridge_cap_registry.rs ===

// ---------------------------------------------------------------------------
// Generic mod-block capability auto-registration (name-shape classification
// over JAR-declared block ids — never a mod-id literal).
// ---------------------------------------------------------------------------

/// Register the generic endpoints `shape` implies at `(dim, x, y, z)` on
/// the shared bus, sized by the same defaults `ModOffloadProfile`
/// endpoints use — zero mod-specific wiring.
#[cfg(feature = "mod-suite")]
fn live_cap_register_generic_shape(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    shape: GenericCapShape,
) {
    match shape {
        GenericCapShape::ItemStorage => live_cap_register_slot_inventory(
            dim,
            x,
            y,
            z,
            mod_adapter_core::profile::PROFILE_INVENTORY_SLOTS,
            mod_adapter_core::profile::PROFILE_MAX_STACK,
        ),
        GenericCapShape::FluidTank => live_cap_register_fluid_tank(
            dim,
            x,
            y,
            z,
            u64::from(mod_adapter_core::profile::DEFAULT_PROFILE_TANK_MB),
        ),
        GenericCapShape::EnergyBuffer | GenericCapShape::EnergyGenerator => {
            live_cap_register_energy_buffer(
                dim,
                x,
                y,
                z,
                mod_adapter_core::profile::DEFAULT_PROFILE_ENERGY_FE,
            );
        }
    }
}

/// Mirror a JAR-declared block write onto the capability bus: a plan
/// block whose id carries capability vocabulary gets its generic
/// endpoints (re)registered, a cell that stops being one drops exactly
/// the kind it registered, and a same-shape state flip (facing/powered)
/// keeps stored cargo because nothing is re-registered. Loaded
/// `ModOffloadProfile` declarations win — the generic layer yields to
/// `live_cap_sync_profile_endpoint`'s richer per-mod endpoints.
#[cfg(feature = "mod-suite")]
fn live_cap_sync_generic_endpoint(dim: DimId, x: i32, y: i32, z: i32, st: u32) {
    let coord = live_cap_coord(dim, x, y, z);
    let key = (dim, x, y, z);
    let shape = live_mod_name_for_state(st).and_then(|block_id| {
        if live_cap_profile_claims_block(&block_id) {
            None
        } else {
            live_cap_generic_shape(&block_id)
        }
    });
    let mut state = live_cap_state().lock_unpoison();
    match (shape, state.generic_cells.get(&key).copied()) {
        (Some(new), Some(old)) if new == old => {}
        (Some(new), old) => {
            if let Some(old) = old {
                old.unregister_from(&mut live_cap_bus_guard(), &coord);
            }
            live_cap_register_generic_shape(dim, x, y, z, new);
            state.generic_cells.insert(key, new);
            // The low-level endpoint registration already woke the bus, but
            // arm once more after the bookkeeping mutation lands: a tick
            // racing the registration must either observe this cell or see
            // a newer gate version and refuse to park.
            live_cap_bus_arm();
        }
        (None, Some(old)) => {
            old.unregister_from(&mut live_cap_bus_guard(), &coord);
            state.generic_cells.remove(&key);
        }
        (None, None) => {}
    }
}

/// `true` when a loaded `ModOffloadProfile` declares `block_id` — the
/// profile layer's claim beats the generic name-shape classification.
#[cfg(feature = "mod-suite")]
fn live_cap_profile_claims_block(block_id: &str) -> bool {
    #[cfg(feature = "create-offload")]
    {
        let bridge = mod_offload_bridge()
            .lock_unpoison();
        if bridge.profiles.iter().any(|p| p.declares_capability_block(block_id)) {
            return true;
        }
    }
    #[cfg(not(feature = "create-offload"))]
    let _ = block_id;
    false
}

/// One bounded cross-mod transfer pass over the generic endpoint table:
/// adjacent generic storage blocks share items, tanks and FE buffers
/// equalize through the same simulate-then-commit bus the Create pass
/// uses, and generator cells produce into their own buffers. Transfers
/// only flow toward the lexicographically larger neighbour coordinate so
/// two touching inventories can never ping-pong cargo every tick.
#[cfg(feature = "mod-suite")]
fn live_cap_generic_step() {
    if !live_mod_gate_active(&LIVE_CAP_BUS_ACTIVE) {
        return;
    }
    let cells: Vec<(DimBlockPos, GenericCapShape)> = {
        let state = live_cap_state().lock_unpoison();
        state
            .generic_cells
            .iter()
            .take(LIVE_CAP_GENERIC_STEP_CELLS)
            .map(|(key, shape)| (*key, *shape))
            .collect()
    };
    if cells.is_empty() {
        return;
    }
    for ((dim, x, y, z), shape) in cells {
        if shape == GenericCapShape::EnergyGenerator {
            let _ = live_cap_receive_energy(
                dim,
                x,
                y,
                z,
                LIVE_CAP_GENERIC_GEN_FE_PER_TICK,
                false,
            );
        }
        for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            let (nx, ny, nz) = (x + dx, y + dy, z + dz);
            // Directional gate: only the lower-sorting cell pushes, so a
            // pair never trades the same cargo back and forth per tick.
            if (nx, ny, nz) <= (x, y, z) {
                continue;
            }
            let from_face = live_cap_face_of((dx, dy, dz));
            let to_face = live_cap_face_of((-dx, -dy, -dz));
            match shape {
                GenericCapShape::ItemStorage => {
                    let _ = live_cap_transfer_adjacent(
                        dim,
                        [x, y, z],
                        from_face,
                        [nx, ny, nz],
                        to_face,
                        LIVE_CAP_STEP_ITEMS,
                    );
                }
                GenericCapShape::FluidTank => {
                    let _ = live_cap_transfer_fluid(
                        dim,
                        [x, y, z],
                        from_face,
                        [nx, ny, nz],
                        to_face,
                        LIVE_CAP_STEP_FLUID_MB,
                    );
                }
                GenericCapShape::EnergyBuffer | GenericCapShape::EnergyGenerator => {
                    let _ = live_cap_transfer_energy(
                        dim,
                        [x, y, z],
                        from_face,
                        [nx, ny, nz],
                        to_face,
                        LIVE_CAP_GENERIC_GEN_FE_PER_TICK,
                    );
                }
            }
        }
    }
}

// === Consolidated from live_mod_bridge_gui.rs ===
// Pure `megu:gui_v1` (`GGB1`) wire encoder lives in `megu_mod_bridge::caps_and_gui`
// and is re-exported at the top of this file.
