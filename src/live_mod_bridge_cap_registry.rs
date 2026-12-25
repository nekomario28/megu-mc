// SPDX-License-Identifier: LGPL-3.0-or-later

// ---------------------------------------------------------------------------
// Generic mod-block capability auto-registration (name-shape classification
// over JAR-declared block ids — never a mod-id literal).
// ---------------------------------------------------------------------------

/// The capability family a JAR-declared block id implies, classified from
/// the block path's shape vocabulary — the same generic convention
/// `mod_block_shape`/`capability_endpoints_for` already use, so any mod's
/// `*tank*`/`*generator*`/`*chest*` blocks expose bus endpoints without a
/// per-mod profile.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GenericCapShape {
    /// Item slots — chest/barrel/crate/drawer/storage vocabulary.
    ItemStorage,
    /// Fluid capacity — tank/vat/reservoir/cistern vocabulary.
    FluidTank,
    /// Stored FE — battery/capacitor/accumulator vocabulary.
    EnergyBuffer,
    /// Energy source — generator/reactor vocabulary; also produces FE
    /// each tick through [`live_cap_receive_energy`].
    EnergyGenerator,
}

#[cfg(feature = "mod-suite")]
impl GenericCapShape {
    /// Remove only the endpoint kind this shape registered, preserving
    /// foreign handlers (cooking-pot adapters, profile endpoints) that may
    /// share the cell.
    fn unregister_from(self, bus: &mut BlockCapabilityBus, coord: &BlockCoord) {
        match self {
            Self::ItemStorage => {
                bus.unregister_item_handler(coord);
            }
            Self::FluidTank => {
                bus.unregister_fluid_handler(coord);
            }
            Self::EnergyBuffer | Self::EnergyGenerator => {
                bus.unregister_energy_handler(coord);
            }
        }
    }
}

/// Classify a JAR-declared block id into a generic capability shape, or
/// `None` when its path carries no capability vocabulary. Classification
/// order matters: containment words win over generation words so a
/// `fluid_generator` still reads as a tank, and storage words are checked
/// last so `item_pipe`-style transport names never become chests.
#[cfg(feature = "mod-suite")]
fn live_cap_generic_shape(block_id: &str) -> Option<GenericCapShape> {
    let path = block_id.rsplit(':').next().unwrap_or(block_id);
    const FLUID: &[&str] = &["tank", "vat", "reservoir", "cistern", "pool"];
    const ENERGY_GEN: &[&str] = &["generator", "reactor", "dynamos"];
    const ENERGY_STORE: &[&str] = &["battery", "capacitor", "accumulator", "energy_cell"];
    const STORAGE: &[&str] = &[
        "chest", "barrel", "crate", "drawer", "storage", "satchel", "backpack", "cabinet",
        "locker", "vault", "silo",
    ];
    if FLUID.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::FluidTank)
    } else if ENERGY_GEN.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::EnergyGenerator)
    } else if ENERGY_STORE.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::EnergyBuffer)
    } else if STORAGE.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::ItemStorage)
    } else {
        None
    }
}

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
    let mut state = live_cap_state().lock().unwrap_or_else(|e| e.into_inner());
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
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if bridge.profiles.iter().any(|p| p.declares_capability_block(block_id)) {
            return true;
        }
    }
    #[cfg(not(feature = "create-offload"))]
    let _ = block_id;
    false
}

/// FE a generic generator produces per tick through its own buffer.
#[cfg(feature = "mod-suite")]
const LIVE_CAP_GENERIC_GEN_FE_PER_TICK: u64 = 40;

/// Generic endpoint cells visited per `live_cap_generic_step` — bounds
/// the per-tick transfer scan independently of how many mod storage
/// blocks a world accumulates.
#[cfg(feature = "mod-suite")]
const LIVE_CAP_GENERIC_STEP_CELLS: usize = 256;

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
    let cells: Vec<((DimId, i32, i32, i32), GenericCapShape)> = {
        let state = live_cap_state().lock().unwrap_or_else(|e| e.into_inner());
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
