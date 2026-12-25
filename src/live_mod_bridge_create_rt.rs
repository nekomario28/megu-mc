// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(feature = "mod-suite")]
impl LiveCreateRuntime {
    fn is_create_state(&self, st: u32) -> bool {
        self.factory.registry().state(st).is_some()
    }

    fn is_water_wheel(&self, st: u32) -> bool {
        self.factory
            .registry()
            .block_def_for_state(st)
            .is_some_and(|def| {
                matches!(
                    def.id
                        .rsplit_once(':')
                        .map_or(def.id.as_str(), |(_, path)| path),
                    "water_wheel" | "large_water_wheel"
                )
            })
    }

    /// Any of the six orthogonally adjacent cells holds water.
    fn adjacent_water(&self, pos: FactoryPos) -> bool {
        let dim = DimId::from_raw(pos.dim as u32);
        [
            (1i32, 0i32, 0i32),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ]
        .iter()
        .any(|&(dx, dy, dz)| {
            live_create_is_water(block_at_dim(dim, pos.x + dx, pos.y + dy, pos.z + dz))
        })
    }

    /// Bring the kinetic graph in line with `st` at `pos`. A water wheel
    /// beside no water stays in `placed`/`dormant` (visible block, inert
    /// node); everything else registers directly.
    fn sync_cell(&mut self, pos: FactoryPos, st: u32) {
        if !self.is_create_state(st) {
            // Unlink the orphaned machine so upstream ducts stop routing
            // into a cell that no longer accepts items.
            if let Some(&id) = self.duct_machines.get(&pos) {
                let _ = self.factory.link_belt(pos, id, None);
            }
            self.placed.remove(&pos);
            self.dormant.remove(&pos);
            self.held.remove(&pos);
            self.duct_machines.remove(&pos);
            let _ = self.factory.remove_block(pos);
            // The cell exposed no Create capability anymore — drop any
            // bus endpoints it carried.
            self.cap_sync_cell(pos);
            return;
        }
        // The block keeps its cell: drop slot/machine state the new state
        // can no longer own (e.g. a terminal swapped for a shaft). Every duct
        // keeps its lazily-registered machine; only a held-slot terminal owns
        // `held` slots, and its role comes from the block's own facts.
        match self
            .factory
            .registry()
            .block_def_for_state(st)
            .and_then(live_duct_kind_for_def)
        {
            Some(kind) if kind.uses_held_slots() => {}
            Some(_) => {
                self.held.remove(&pos);
            }
            None => {
                self.held.remove(&pos);
                if let Some(&id) = self.duct_machines.get(&pos) {
                    let _ = self.factory.link_belt(pos, id, None);
                }
                self.duct_machines.remove(&pos);
            }
        }
        let active = !self.is_water_wheel(st) || self.adjacent_water(pos);
        if active
            && self.placed.get(&pos) == Some(&st)
            && !self.dormant.contains(&pos)
            && self.factory.kinetic_solution(pos).is_some()
        {
            // Already registered with this exact state — the wrench path
            // pre-committed the factory node; skip the redundant re-solve.
            return;
        }
        if active {
            self.dormant.remove(&pos);
            self.placed.insert(pos, st);
            let _ = self.factory.place_block(pos, st);
            // Every duct cell owns a transport machine from placement on:
            // links are only meaningful while the target machine exists,
            // and funnels need their staging input registered before their
            // pull cycle can run.
            if self.duct_kind_at(pos).is_some() {
                let _ = self.duct_machine(pos);
            }
        } else {
            let _ = self.factory.remove_block(pos);
            self.placed.insert(pos, st);
            self.dormant.insert(pos);
        }
        live_create_tick_arm();
        // Register/drop the cell's capability-bus endpoints to match the
        // new block id — `cap_sync_cell` no-ops when nothing changed, so
        // facing/powered flips keep stored cargo.
        self.cap_sync_cell(pos);
    }

    /// A water cell appeared/vanished at `pos`: re-evaluate every tracked
    /// water wheel in the adjacent cells so a wheel activates when flow
    /// arrives and idles when it leaves.
    fn reeval_wheel_neighbors(&mut self, pos: FactoryPos) {
        for (dx, dy, dz) in [
            (1i32, 0i32, 0i32),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let npos = pos.offset(dx, dy, dz);
            let Some(&st) = self.placed.get(&npos) else {
                continue;
            };
            if self.is_water_wheel(st) {
                self.sync_cell(npos, st);
            }
        }
    }

    /// Rebuild the whole runtime from saved entries (`load_entries` is only
    /// reached after the world overlay is applied, so `adjacent_water`
    /// already sees the restored fluids). Each entry carries the items
    /// resting on the cell at save time; they are re-seated only when the
    /// restored block still reads as a held-slot terminal, otherwise dropped —
    /// in-flight progress is intentionally not saved.
    fn load_entries(&mut self, entries: Vec<(FactoryPos, u32, Vec<i64>)>) {
        self.factory = create_adapter::factory::CreateFactory::new(live_create_state_registry());
        self.placed.clear();
        self.dormant.clear();
        self.held.clear();
        self.duct_machines.clear();
        self.next_machine_id = 1;
        // Rebuilt runtime: drop every bus endpoint the previous graph
        // owned; each `sync_cell` below re-registers the restored cells.
        let stale: Vec<FactoryPos> = {
            let mut state = live_cap_state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut state.create_cells)
                .into_keys()
                .collect()
        };
        if !stale.is_empty() {
            let mut bus = live_cap_bus_guard();
            for pos in stale {
                live_cap_remove_endpoints(&mut bus, &live_cap_coord_of(pos));
            }
        }
        for (pos, st, items) in entries {
            self.sync_cell(pos, st);
            if items.is_empty() {
                continue;
            }
            let Some(cap) = self.terminal_kind_at(st).map(LiveDuctKind::held_capacity) else {
                continue;
            };
            let held = LiveCreateHeld {
                items: items.into_iter().take(cap).collect(),
                ..Default::default()
            };
            self.held.insert(pos, held);
            // AUTO-OPT: a restored machine starts awake — its inputs just
            // (re)appeared, so the recipe scan runs next poll.
            live_auto_machine_wake_positions(&[pos]);
        }
    }

    /// Which `SleepingTransport` machine carries the duct cell at `pos` —
    /// `None` when the cell holds no duct.
    fn duct_kind_at(&self, pos: FactoryPos) -> Option<LiveDuctKind> {
        let st = *self.placed.get(&pos)?;
        let def = self.factory.registry().block_def_for_state(st)?;
        live_duct_kind_for_def(def)
    }

    fn insert_duct_item(&mut self, pos: FactoryPos, kind: LiveDuctKind, item: i64) -> Option<()> {
        if kind.uses_held_slots() {
            if self
                .held
                .get(&pos)
                .is_some_and(|h| h.items.len() >= kind.held_capacity())
            {
                return None;
            }
            let slot = self.held.entry(pos).or_default();
            slot.items.push(item);
            slot.progress = 0.0;
            slot.active = None;
        } else {
            let machine = self.duct_machine(pos)?;
            self.factory
                .insert_belt_item(pos, machine, u32::try_from(item).ok()?)
                .ok()?;
        }
        Some(())
    }

    /// The `MachineState` of the registered duct machine at `pos`, when the
    /// machine exists.
    fn duct_machine_state(
        &self,
        pos: FactoryPos,
    ) -> Option<mod_offload::sleeping_transport::MachineState> {
        let &id = self.duct_machines.get(&pos)?;
        self.factory
            .scheduler()
            .region(pos.region_key())?
            .transport()
            .machine(id)
    }

    /// Lazily register the `SleepingTransport` machine behind a duct block
    /// and return its region-local id. Belts scale their traversal delay
    /// inversely with the solved RPM (floor 8 rpm -> 8 ticks); every other
    /// duct moves items on a fixed short cadence.
    fn duct_machine(&mut self, pos: FactoryPos) -> Option<u32> {
        if let Some(&id) = self.duct_machines.get(&pos) {
            return Some(id);
        }
        let kind = self.duct_kind_at(pos)?;
        let delay = if kind == LiveDuctKind::Belt {
            let rpm = self
                .factory
                .kinetic_solution(pos)
                .map(|sol| sol.speed.abs())
                .unwrap_or(0.0);
            // The fixed-point belt kernel: one block of travel is
            // `SUB_UNITS_PER_BLOCK` at `rpm_to_belt_step(rpm)` per tick, so
            // the delay is `256 / step == 64 / rpm` computed in integers —
            // the same conversion `CreateBeltLine` runs at runtime.
            let step = create_adapter::automation_sim::rpm_to_belt_step(rpm.max(8.0).round() as i32)
                .max(1) as u64;
            let units = u64::from(create_adapter::automation_sim::SUB_UNITS_PER_BLOCK);
            ((units * 2 + step) / (step * 2)).clamp(1, 64)
        } else {
            2
        };
        let id = self.next_machine_id;
        self.next_machine_id = self.next_machine_id.saturating_add(1).max(1);
        self.factory
            .add_belt_segment(pos, id, kind.capacity(), delay)
            .ok()?;
        self.duct_machines.insert(pos, id);
        Some(id)
    }

    /// The cell `pos`'s duct pushes items toward under the live topology,
    /// plus the direction the push travels — `None` for sinks, blocked
    /// ducts and powered-off funnels. Unlike [`Self::duct_downstream_pos`]
    /// the target is NOT required to be a duct cell: this is the
    /// capability-bus counterpart, so a chute can feed a cooking pot or a
    /// foreign mod's storage block.
    fn cap_push_target(&self, pos: FactoryPos, st: u32) -> Option<(FactoryPos, (i32, i32, i32))> {
        let def = self.factory.registry().block_def_for_state(st)?;
        let kind = live_duct_kind_for_def(def)?;
        let entry = self.factory.registry().state(st)?;
        if entry.property("powered") == Some("true") {
            return None;
        }
        let facing = entry.property("facing").and_then(live_facing_offset);
        let extracting = entry.property("extracting") == Some("true");
        Some(match kind {
            // Belts run items toward their horizontal `facing` direction.
            LiveDuctKind::Belt => {
                let d = facing?;
                (pos.offset(d.0, d.1, d.2), d)
            }
            // Chutes are gravity ducts: straight down into the cell below.
            LiveDuctKind::Chute => (pos.offset(0, -1, 0), (0, -1, 0)),
            // Insert-mode funnels push out of the mouth (`facing`); in
            // extracting mode staged items ride back into the attached
            // container (the cell behind the mouth).
            LiveDuctKind::Funnel => {
                let d = facing?;
                if extracting {
                    (pos.offset(-d.0, -d.1, -d.2), (-d.0, -d.1, -d.2))
                } else {
                    (pos.offset(d.0, d.1, d.2), d)
                }
            }
            // Belt funnels sit one cell over their belt. Insert mode drops
            // onto the belt below; extracting mode serves the container the
            // mouth points at.
            LiveDuctKind::BeltFunnel => {
                if extracting {
                    let d = facing?;
                    (pos.offset(d.0, d.1, d.2), d)
                } else {
                    (pos.offset(0, -1, 0), (0, -1, 0))
                }
            }
            LiveDuctKind::Depot | LiveDuctKind::Basin => return None,
        })
    }

    /// The cell `pos`'s duct pushes items toward under the live topology,
    /// or `None` for sinks, blocked ducts and powered-off funnels. The
    /// target must itself be a duct cell — the machine it owns is what the
    /// `SleepingTransport` link actually points at.
    fn duct_downstream_pos(&self, pos: FactoryPos, st: u32) -> Option<FactoryPos> {
        let (target, _) = self.cap_push_target(pos, st)?;
        self.duct_kind_at(target)?;
        Some(target)
    }

    /// Keep the shared capability bus in step with `pos`: register the
    /// endpoints the placed block's id declares (first registration or
    /// capability-shape change only — a mere facing/powered flip must not
    /// drop stored cargo), unregister when the cell stops exposing any.
    fn cap_sync_cell(&mut self, pos: FactoryPos) {
        let block_id = self
            .placed
            .get(&pos)
            .and_then(|&st| self.factory.registry().block_def_for_state(st))
            .map(|def| def.id.clone());
        let endpoints = block_id
            .as_deref()
            .map(create_adapter::factory::create_capability_endpoints_for)
            .filter(|eps| !eps.is_empty());
        let coord = live_cap_coord_of(pos);
        // Lock order is global: cap_state -> bus.
        let mut state = live_cap_state().lock().unwrap_or_else(|e| e.into_inner());
        // A Create endpoint always wins the cell over a stale profile
        // registration — the profile row can go, the bus handlers below
        // get replaced in place.
        state.profile_cells.remove(&coord);
        let tracked = state.create_cells.get(&pos).map(String::as_str);
        if tracked == block_id.as_deref().filter(|_| endpoints.is_some()) {
            return;
        }
        let mut bus = live_cap_bus_guard();
        match (endpoints, block_id) {
            (Some(eps), Some(id)) => {
                eps.register_into(&mut bus, &coord);
                state.create_cells.insert(pos, id);
                live_cap_bus_arm();
            }
            _ => {
                state.create_cells.remove(&pos);
                live_cap_remove_endpoints(&mut bus, &coord);
            }
        }
    }

    /// One cross-mod transfer pass on the shared bus: every armed duct
    /// pushes up to [`LIVE_CAP_STEP_ITEMS`] items toward its live
    /// downstream cell when that cell hosts a foreign bus item endpoint
    /// (duct-to-duct flow stays on `SleepingTransport`), and Create fluid
    /// pipes/pumps push up to [`LIVE_CAP_STEP_FLUID_MB`] toward adjacent
    /// fluid endpoints. The bus's simulate-then-commit keeps every hop
    /// atomic. Returns the `BlockCoord`s that received items so callers
    /// can re-arm cooking-pot deadlines outside the bus lock.
    fn cap_bus_step(&mut self) -> Vec<BlockCoord> {
        let cells: Vec<(FactoryPos, u32)> = {
            let state = live_cap_state().lock().unwrap_or_else(|e| e.into_inner());
            state
                .create_cells
                .keys()
                .filter_map(|pos| self.placed.get(pos).map(|&st| (*pos, st)))
                .collect()
        };
        if cells.is_empty() {
            return Vec::new();
        }
        let mut fed = Vec::new();
        let mut bus = live_cap_bus_guard();
        for (pos, st) in cells {
            let from = live_cap_coord_of(pos);
            if let Some((dst, push)) = self.cap_push_target(pos, st) {
                // Only push into foreign endpoints — a duct target's items
                // ride the `SleepingTransport` link, not the bus.
                if self.duct_kind_at(dst).is_none() {
                    let to = live_cap_coord_of(dst);
                    if bus.item_endpoint(&to).is_some() {
                        let to_face = live_cap_face_of((-push.0, -push.1, -push.2));
                        let mut moved = 0u32;
                        // (a) Staged transport output first — items that
                        //     entered the duct through
                        //     `live_create_duct_insert` ride the machine
                        //     FIFO, not the slot store. A refused item
                        //     recirculates through the input FIFO instead
                        //     of vanishing.
                        if let Some(&machine) = self.duct_machines.get(&pos) {
                            while moved < LIVE_CAP_STEP_ITEMS {
                                let Some(item) = self
                                    .factory
                                    .scheduler_mut()
                                    .region_mut(pos.region_key())
                                    .extract_output(machine)
                                    .ok()
                                    .flatten()
                                else {
                                    break;
                                };
                                let name = live_cap_item_name(i64::from(item));
                                let stack = CapabilityItemStack::new(name, 1);
                                let refused = bus
                                    .item_endpoint_mut(&to)
                                    .map(|ep| ep.insert_item(Some(to_face), &stack, true).count)
                                    .unwrap_or(1);
                                if refused > 0 {
                                    let _ = self.factory.insert_belt_item(pos, machine, item);
                                    break;
                                }
                                if let Some(ep) = bus.item_endpoint_mut(&to) {
                                    let _ = ep.insert_item(Some(to_face), &stack, false);
                                }
                                moved += 1;
                            }
                        }
                        // (b) The endpoint slot store — component-tagged and
                        //     foreign-id stacks the transport machinery
                        //     cannot carry.
                        if moved < LIVE_CAP_STEP_ITEMS {
                            moved += bus.transfer_item_between(
                                &from,
                                Some(live_cap_face_of(push)),
                                &to,
                                Some(to_face),
                                LIVE_CAP_STEP_ITEMS - moved,
                                None,
                            );
                        }
                        if moved > 0 {
                            fed.push(to);
                        }
                    }
                }
            }
            let fluid_pusher = self
                .factory
                .registry()
                .block_def_for_state(st)
                .is_some_and(|def| {
                    matches!(
                        def.role,
                        create_adapter::blockstates::CreateBlockRole::FluidPipe
                            | create_adapter::blockstates::CreateBlockRole::FluidPump
                    )
                });
            if fluid_pusher && bus.fluid_endpoint(&from).is_some() {
                for d in [
                    (0i32, -1i32, 0i32),
                    (0, 1, 0),
                    (0, 0, -1),
                    (0, 0, 1),
                    (-1, 0, 0),
                    (1, 0, 0),
                ] {
                    let to = live_cap_coord_of(pos.offset(d.0, d.1, d.2));
                    if bus.fluid_endpoint(&to).is_some() {
                        bus.transfer_fluid_between(
                            &from,
                            Some(live_cap_face_of(d)),
                            &to,
                            Some(live_cap_face_of((-d.0, -d.1, -d.2))),
                            LIVE_CAP_STEP_FLUID_MB,
                        );
                    }
                }
            }
        }
        fed
    }

    /// Re-point every registered duct machine's downstream at the machine
    /// owning its desired target cell. Links are recomputed each tick so
    /// belt-facing changes, fresh placements and removed cells all take
    /// effect without an explicit rewire pass; `set_downstream` is a no-op
    /// when the link already matches. Cross-region and contested targets
    /// (one upstream per machine) are skipped fail-soft — items stall in
    /// the source's output FIFO instead of vanishing.
    fn relink_ducts(&mut self) {
        if self.duct_machines.is_empty() {
            return;
        }
        let sources: Vec<FactoryPos> = self.duct_machines.keys().copied().collect();
        for pos in sources {
            let desired = self
                .placed
                .get(&pos)
                .copied()
                .and_then(|st| self.duct_downstream_pos(pos, st))
                .filter(|dst| dst.region_key() == pos.region_key())
                .and_then(|dst| self.duct_machine(dst));
            let Some(from) = self.duct_machines.get(&pos).copied() else {
                continue;
            };
            let _ = self.factory.link_belt(pos, from, desired);
        }
    }

    /// Settle pass run after each transport advance: depot/basin machine
    /// outputs drain into their `held` slot (capacity-bounded, so full
    /// slots backpressure the machine), then funnels pull one item each
    /// from their source cell into their staging input — the downstream
    /// link carries it onward from there.
    fn drain_ducts(&mut self) {
        if self.duct_machines.is_empty() {
            return;
        }
        let positions: Vec<FactoryPos> = self.duct_machines.keys().copied().collect();
        let mut fed: Vec<FactoryPos> = Vec::new();
        for pos in positions {
            let Some(kind) = self.duct_kind_at(pos) else {
                continue;
            };
            match kind {
                LiveDuctKind::Depot | LiveDuctKind::Basin => {
                    let cap = kind.held_capacity();
                    let Some(&machine) = self.duct_machines.get(&pos) else {
                        continue;
                    };
                    loop {
                        let filled = self.held.get(&pos).map_or(0, |h| h.items.len());
                        if filled >= cap {
                            break;
                        }
                        match self
                            .factory
                            .scheduler_mut()
                            .region_mut(pos.region_key())
                            .extract_output(machine)
                        {
                            Ok(Some(item)) => {
                                self.held
                                    .entry(pos)
                                    .or_default()
                                    .items
                                    .push(i64::from(item));
                                fed.push(pos);
                            }
                            _ => break,
                        }
                    }
                }
                LiveDuctKind::Funnel | LiveDuctKind::BeltFunnel => {
                    self.funnel_pull(pos, kind);
                }
                _ => {}
            }
        }
        // AUTO-OPT: a duct delivery changes a machine's inputs — the
        // recipe fingerprint moves, so its cadence resets to 1.
        live_auto_machine_wake_positions(&fed);
    }

    /// One funnel transfer cycle at `pos`: when the funnel's staging input
    /// is free, pull a single item out of its source cell — a depot/basin
    /// `held` slot or an upstream duct's output FIFO — and queue it into
    /// the funnel machine, whose downstream link completes the hop.
    /// Extracting funnels pull from the block the mouth faces (belt
    /// funnels: the belt below) toward the attached container; inserting
    /// funnels pull from the attached container (belt funnels: the faced
    /// one) toward the mouth / the belt below.
    fn funnel_pull(&mut self, pos: FactoryPos, kind: LiveDuctKind) {
        let Some(st) = self.placed.get(&pos).copied() else {
            return;
        };
        let Some(entry) = self.factory.registry().state(st) else {
            return;
        };
        if entry.property("powered") == Some("true") {
            return;
        }
        let extracting = entry.property("extracting") == Some("true");
        let Some(d) = entry.property("facing").and_then(live_facing_offset) else {
            return;
        };
        let (src, dst) = match kind {
            LiveDuctKind::Funnel => {
                let front = pos.offset(d.0, d.1, d.2);
                let back = pos.offset(-d.0, -d.1, -d.2);
                if extracting {
                    (front, back)
                } else {
                    (back, front)
                }
            }
            LiveDuctKind::BeltFunnel => {
                let belt = pos.offset(0, -1, 0);
                if self.duct_kind_at(belt) != Some(LiveDuctKind::Belt) {
                    return;
                }
                let served = pos.offset(d.0, d.1, d.2);
                if extracting {
                    (belt, served)
                } else {
                    (served, belt)
                }
            }
            _ => return,
        };
        // The destination must be a duct the staging machine can link into;
        // anything else means the funnel ejects into open air, which this
        // model leaves staged in its output FIFO for manual pickup.
        if self.duct_kind_at(dst).is_none() {
            return;
        }
        let Some(&funnel_id) = self.duct_machines.get(&pos) else {
            return;
        };
        if self
            .duct_machine_state(pos)
            .is_none_or(|m| m.input_items != 0)
        {
            return;
        }
        let src_kind = self.duct_kind_at(src);
        let item: Option<i64> = match src_kind {
            Some(LiveDuctKind::Depot | LiveDuctKind::Basin) => {
                self.held.get_mut(&src).and_then(|h| h.items.pop())
            }
            Some(_) => self
                .duct_machines
                .get(&src)
                .copied()
                .and_then(|id| {
                    self.factory
                        .scheduler_mut()
                        .region_mut(src.region_key())
                        .extract_output(id)
                        .ok()
                        .flatten()
                })
                .map(i64::from),
            None => None,
        };
        let Some(item) = item else {
            return;
        };
        // AUTO-OPT: a funnel pull emptied or shrank a source slot — the
        // recipe fingerprint moved, so the source's cadence resets.
        if matches!(src_kind, Some(LiveDuctKind::Depot | LiveDuctKind::Basin)) {
            live_auto_machine_wake_positions(&[src]);
            if self.held.get(&src).is_some_and(|h| h.items.is_empty()) {
                self.held.remove(&src);
            }
        }
        match u32::try_from(item) {
            Ok(item) => {
                let _ = self.factory.insert_belt_item(pos, funnel_id, item);
            }
            Err(_) => {
                // Transport item ids are u32; an out-of-range slot entry
                // returns to its source instead of silently disappearing.
                if matches!(src_kind, Some(LiveDuctKind::Depot | LiveDuctKind::Basin)) {
                    self.held.entry(src).or_default().items.push(item);
                }
            }
        }
    }

    /// Active machine pass, run once per `live_create_tick` before the
    /// factory steps: every held-slot terminal holding items looks for a
    /// powered machine two blocks above whose own facts bind a recipe type, and
    /// accrues `rpm` progress on the first row of those types that its items
    /// satisfy. Reaching `base_ticks * REFERENCE_RPM` consumes the recipe inputs
    /// and leaves the product in the same slot — deterministic and proportional
    /// to the solved speed.
    ///
    /// The machine set, the recipe types each machine processes and the rows
    /// themselves all come from the mounted mod datapacks (see
    /// [`LiveMachineCatalog`]); with no datapack mounted nothing binds and no
    /// terminal runs a recipe.
    fn tick_processing(&mut self) {
        if self.held.is_empty() {
            return;
        }
        live_create_refresh_machines(self);
        if self.machines.is_empty() || self.machine_recipes.is_empty() {
            return;
        }
        let tick = TICK_IDX.load(Ordering::Relaxed);
        let positions: Vec<FactoryPos> = self.held.keys().copied().collect();
        for pos in positions {
            // AUTO-OPT: an idle machine polls on the adaptive
            // `1 -> 2 -> 4 -> 8 -> 20` backoff ladder — a skipped poll
            // costs one backoff-table probe; inventory/structure writes
            // wake the entry back to cadence 1 immediately.
            if !live_auto_machine_should_tick(pos, tick) {
                continue;
            }
            let changed = self.tick_processing_cell(pos);
            if self.held.contains_key(&pos) {
                live_auto_machine_record(pos, changed);
            } else {
                live_auto_machine_remove(pos);
            }
        }
    }

    /// The held-slot terminal at `pos` — `None` for any cell that is not one.
    fn terminal_kind_at(&self, st: u32) -> Option<LiveDuctKind> {
        self.factory
            .registry()
            .block_def_for_state(st)
            .and_then(live_duct_kind_for_def)
            .filter(|kind| kind.uses_held_slots())
    }

    /// One granted processing poll at `pos`, reporting whether observable
    /// machine state changed (progress accrued, items consumed/produced,
    /// a match lost or gained). `false` lets the backoff ladder stretch
    /// the cell's cadence; `true` snaps it back to every-tick polling.
    fn tick_processing_cell(&mut self, pos: FactoryPos) -> bool {
        let Some(&st) = self.placed.get(&pos) else {
            self.held.remove(&pos);
            return false;
        };
        let Some(terminal) = self.terminal_kind_at(st) else {
            self.held.remove(&pos);
            return false;
        };
        let proc_pos = pos.offset(0, 2, 0);
        let Some(&pst) = self.placed.get(&proc_pos) else {
            return false;
        };
        let Some(pdef) = self.factory.registry().block_def_for_state(pst) else {
            return false;
        };
        let Some(recipe_types) = self
            .machines
            .get(pdef.id.as_str())
            .filter(|types| !types.is_empty())
            .cloned()
        else {
            return false;
        };
        let Some(sol) = self.factory.kinetic_solution(proc_pos) else {
            return false;
        };
        if !matches!(
            sol.status,
            mod_offload::kinetic_graph::NetworkStatus::Running
        ) || sol.speed.abs() < 1e-6
        {
            return false;
        }
        let rpm = sol.speed.abs();
        // A row needing more ingredient slots than this terminal owns can never
        // match its own container: a single-slot terminal never runs a
        // two-ingredient recipe, whatever machine is above it.
        let slots = terminal.held_capacity();
        let recipes: Vec<&LiveCreateRecipe> = recipe_types
            .iter()
            .filter_map(|recipe_type| self.machine_recipes.get(recipe_type))
            .flatten()
            .filter(|row| row.inputs.len() <= slots)
            .collect();
        if recipes.is_empty() {
            return false;
        }
        let kind = live_machine_kind_key(&recipe_types);
        let Some(slot) = self.held.get_mut(&pos) else {
            return false;
        };
        // AUTO-OPT: the recipe scan is memoized per `(machine kind, items
        // fingerprint)` — an idle machine holding unmatched items runs
        // its matcher once, not once per granted poll.
        let fingerprint = live_fingerprint_held_items(&slot.items);
        let items = &slot.items;
        let Some(recipe_idx) = live_auto_recipe_lookup(kind, fingerprint, |tags| {
            let count_item = |need: &(LiveCreateIngredient, u32)| {
                items
                    .iter()
                    .filter(|item| live_create_ingredient_matches_tags(&need.0, **item, tags))
                    .count()
            };
            recipes
                .iter()
                .position(|r| {
                    r.inputs
                        .iter()
                        .all(|need| count_item(need) >= need.1 as usize)
                })
                .map(|idx| idx as u32)
        }) else {
            if slot.progress != 0.0 || slot.active.is_some() {
                slot.progress = 0.0;
                slot.active = None;
                return true;
            }
            return false;
        };
        let recipe = recipes[recipe_idx as usize];
        if slot.active != Some(recipe.id) {
            slot.active = Some(recipe.id);
            slot.progress = 0.0;
        }
        slot.progress += rpm;
        let need =
            f64::from(recipe.base_ticks) * f64::from(mod_offload::recipe_processor::REFERENCE_RPM);
        if slot.progress < need {
            return true;
        }
        for (ingredient, amount) in &recipe.inputs {
            for _ in 0..*amount {
                if let Some(at) = slot
                    .items
                    .iter()
                    .position(|item| live_create_ingredient_matches(ingredient, *item))
                {
                    slot.items.remove(at);
                }
            }
        }
        for &(output, amount) in &recipe.outputs {
            for _ in 0..amount {
                slot.items.push(i64::from(output));
            }
        }
        slot.progress = 0.0;
        slot.active = None;
        true
    }

    /// Full kinetic snapshot used by the join packet.
    fn snapshot_tags(&self) -> Vec<create_adapter::factory::KineticUpdateTag> {
        let mut tags = Vec::with_capacity(self.placed.len());
        for &pos in self.placed.keys() {
            if self.dormant.contains(&pos) {
                continue;
            }
            if let Some(sol) = self.factory.kinetic_solution(pos) {
                tags.push(create_adapter::factory::KineticUpdateTag {
                    pos,
                    speed_rpm: sol.speed,
                    stress_capacity: sol.capacity,
                    stress_load: sol.load,
                    overstressed: matches!(
                        sol.status,
                        mod_offload::kinetic_graph::NetworkStatus::Overstressed
                    ),
                });
            }
        }
        tags
    }
}

/// World-write hook wired beside `live_block_changed` in every block
/// mutation path (`set_block_if_inner_dim`, `set_block_if_dim_edit`,
/// `set_blocks_bulk_dim`). Vanilla-only writes pay two compares and exit;
/// a water<->non-water edge additionally probes the runtime so flow
/// arriving next to a wheel activates it.
#[cfg(feature = "mod-suite")]
fn live_create_on_block_set(dim: DimId, x: i32, y: i32, z: i32, old: u32, st: u32) {
    if !live_create_enabled() {
        return;
    }
    let base = create_adapter::blockstates::DEFAULT_BASE_STATE_ID;
    let was_mod = old >= base;
    let is_mod = st >= base;
    let water_edge = !was_mod && !is_mod && live_create_is_water(old) != live_create_is_water(st);
    if !was_mod && !is_mod && !water_edge {
        return;
    }
    let pos = FactoryPos::new(dim.raw() as i32, x, y, z);
    live_create_with(|rt| {
        if was_mod || is_mod {
            rt.sync_cell(pos, st);
        }
        if water_edge {
            rt.reeval_wheel_neighbors(pos);
        }
    });
    // AUTO-OPT: a block write may (dis)arm the depot/basin below or the
    // processor two cells above — wake every machine this cell could feed
    // so a sleeping one resumes at cadence 1.
    if was_mod || is_mod {
        live_auto_machine_wake_positions(&[pos, pos.offset(0, -2, 0), pos.offset(0, 2, 0)]);
    }
    // XMOD1: generic plan blocks expose their declared profile endpoints
    // on the shared bus (and a cell that stopped being one drops them).
    if was_mod || is_mod {
        live_cap_sync_profile_endpoint(dim, x, y, z, st);
    }
}

/// `BlockItem.place` for `create:*` block items, invoked from
/// `try_live_block_placement` before the vanilla item table is consulted.
/// Reproduces the vanilla placement contract: clicked-replaceable absorbs,
/// face offsets otherwise; `axis` follows the clicked face, `facing`
/// follows the look direction (or the clicked face for all-direction
/// blocks), `powered=false`, `waterlogged` follows the replaced fluid.
/// The write goes through `set_block_if_inner_dim`, so the kinetic-graph
/// hook, save guard, and client resync all see one ordinary block write.
#[cfg(feature = "mod-suite")]
fn live_create_block_place(
    c: &Client,
    (dim, x, y, z): (DimId, i32, i32, i32),
    face: usize,
    held: i16,
    item: i64,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let Some(block_id) = live_create_item_block_name(item) else {
        return false;
    };
    let clicked_st = block_at_dim(dim, x, y, z);
    if reg.is_air(clicked_st) {
        return false;
    }
    let fdir = RsDir::ALL[face.min(5)];
    let (dx, dy, dz) = fdir.offset();
    let (tx, ty, tz) = if reg.is_replaceable(clicked_st) {
        (x, y, z)
    } else {
        (x + dx, y + dy, z + dz)
    };
    let target_old = block_at_dim(dim, tx, ty, tz);
    if !reg.is_replaceable(target_old) {
        return true;
    }
    if matches!(*c.gm.lock().unwrap_or_else(|e| e.into_inner()), 2 | 3) {
        return true;
    }
    let yaw = c.pos.lock().unwrap_or_else(|e| e.into_inner()).3;
    let look = placement_look(yaw);
    let Some(st) = live_create_with(|rt| {
        let registry = rt.factory.registry();
        let def = registry.block_def(block_id)?;
        let mut st = registry.default_state(block_id)?;
        if def.properties.iter().any(|p| p.name == "axis") {
            let axis = match fdir.axis() {
                RsAxis::X => "x",
                RsAxis::Y => "y",
                RsAxis::Z => "z",
            };
            st = registry.with_property(st, "axis", axis).unwrap_or(st);
        }
        if let Some(prop) = def.properties.iter().find(|p| p.name == "facing") {
            let wanted = fdir.opposite().property();
            let facing = if prop.values.iter().any(|v| v == wanted) {
                wanted
            } else {
                let horiz = look.opposite().property();
                if prop.values.iter().any(|v| v == horiz) {
                    horiz
                } else {
                    prop.values[0].as_str()
                }
            };
            st = registry.with_property(st, "facing", facing).unwrap_or(st);
        }
        if def.properties.iter().any(|p| p.name == "powered") {
            st = registry.with_property(st, "powered", "false").unwrap_or(st);
        }
        if def.properties.iter().any(|p| p.name == "waterlogged") {
            let wet = reg.fluid_name(target_old) == "minecraft:water";
            st = registry
                .with_property(st, "waterlogged", if wet { "true" } else { "false" })
                .unwrap_or(st);
        }
        Some(st)
    })
    .flatten() else {
        return false;
    };
    with_save_guard(|| {
        if set_block_if_inner_dim(dim, tx, ty, tz, st, Some(target_old)) {
            note_block_update_dim(dim, tx, ty, tz, block_at_dim(dim, tx, ty, tz));
            ac_consume_placed_item(c, held);
        }
    });
    true
}

/// `create:wrench` right-click on a tracked Create block: cycle `axis`
/// first, then `facing` (press/pump/funnel/bearing family), re-solve the
/// network through `CreateFactory::wrench_rotate`, and write the rotated
/// state back so clients see the new blockstate. Rotation while sneaking
/// follows the same contract.
#[cfg(feature = "mod-suite")]
fn live_create_wrench_use(
    me: &Client,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    clicked: u32,
    held_slot: i16,
) -> bool {
    if !live_create_enabled() {
        return false;
    }
    let item = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(36 + held_slot))
        .map(|s| s.0)
        .unwrap_or(0);
    if live_create_item_name(item) != Some("create:wrench") {
        return false;
    }
    let pos = FactoryPos::new(dim.raw() as i32, x, y, z);
    let Some(next) = live_create_wrench_rotate(pos, clicked) else {
        return false;
    };
    if set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
        note_block_update_dim(dim, x, y, z, next);
    }
    true
}

/// The runtime half of the wrench interaction — separated from `Client` so
/// tests exercise the exact factory + world-write contract.
#[cfg(feature = "mod-suite")]
fn live_create_wrench_rotate(pos: FactoryPos, clicked: u32) -> Option<u32> {
    live_create_with(|rt| {
        if rt.factory.kinetic_solution(pos).is_none() && !rt.placed.contains_key(&pos) {
            return None;
        }
        if let Some((next, _diffs)) = rt.factory.wrench_rotate(pos) {
            rt.placed.insert(pos, next);
            return Some(next);
        }
        let st = *rt.placed.get(&pos).unwrap_or(&clicked);
        let next = rt
            .factory
            .registry()
            .cycle_property(st, "facing")
            .or_else(|| rt.factory.registry().cycle_property(st, "axis"))?;
        if rt.dormant.contains(&pos) {
            rt.placed.insert(pos, next);
        } else {
            let _ = rt.factory.place_block(pos, next);
            rt.placed.insert(pos, next);
        }
        Some(next)
    })
    .flatten()
}

/// Right-click on a tracked duct cell — `create:depot`, `create:belt`,
/// `create:basin`, `create:chute` or any `create:*funnel` — without the
/// wrench. A held item inserts one unit into the machine's item slot
/// (depot 1, basin 9, belt/chute/funnel machine inputs per
/// [`LiveDuctKind::capacity`]) and the caller consumes it like a
/// placement; an empty hand — or any sneak-click — pulls the stored or
/// processed item back through the vanilla `Inventory.add` pickup path.
/// Returns `false` when the click is not handled so the normal
/// placement/interaction flow still runs.
#[cfg(feature = "mod-suite")]
fn live_create_interact_block(
    me: &Client,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    clicked: u32,
    held_slot: i16,
) -> bool {
    if !live_create_enabled() || *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3 {
        return false;
    }
    let held_item = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(36 + held_slot))
        .map(|s| s.0)
        .unwrap_or(0);
    if live_create_item_name(held_item) == Some("create:wrench") {
        return false;
    }
    let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let pos = FactoryPos::new(dim.raw() as i32, x, y, z);
    enum LiveCreateInteract {
        Inserted,
        Gave(Vec<(i16, Stack)>),
    }
    let Some(outcome) = live_create_with(|rt| {
        if rt.placed.get(&pos).copied() != Some(clicked) {
            return None;
        }
        let kind = rt.duct_kind_at(pos)?;
        if held_item != 0 && !sneaking {
            rt.insert_duct_item(pos, kind, held_item)?;
            return Some(LiveCreateInteract::Inserted);
        }
        let slot_kind = kind.uses_held_slots();
        // Retrieval: extract first, then `Inventory.add`; a full inventory
        // re-seats the item so a failed grab never deletes it.
        let item: i64 = if slot_kind {
            rt.held.get_mut(&pos)?.items.pop()?
        } else {
            let machine = *rt.duct_machines.get(&pos)?;
            rt.factory
                .scheduler_mut()
                .region_mut(pos.region_key())
                .extract_output(machine)
                .ok()?
                .map(i64::from)?
        };
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
        let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
        let before = inv.clone();
        let mut source = (item, 1u8, Vec::new());
        let accepted = pickup_into_inventory(&mut inv, selected, creative, &mut source);
        if !accepted || source.1 != 0 {
            if slot_kind {
                if let Some(slot) = rt.held.get_mut(&pos) {
                    slot.items.push(item);
                }
            } else if let (Some(&machine), Ok(item)) =
                (rt.duct_machines.get(&pos), u32::try_from(item))
            {
                let _ = rt.factory.insert_belt_item(pos, machine, item);
            }
            return None;
        }
        if slot_kind && rt.held.get(&pos).is_some_and(|h| h.items.is_empty()) {
            rt.held.remove(&pos);
        }
        let changed: Vec<(i16, Stack)> = (5..=45)
            .filter_map(|slot| {
                inv.get(&slot)
                    .filter(|st| before.get(&slot) != Some(st))
                    .map(|st| (slot, st.clone()))
            })
            .collect();
        Some(LiveCreateInteract::Gave(changed))
    })
    .flatten() else {
        return false;
    };
    // AUTO-OPT: an inserted or retrieved item moved the machine's recipe
    // fingerprint — reset its cadence so processing resumes at once.
    live_auto_machine_wake_positions(&[pos]);
    match outcome {
        LiveCreateInteract::Inserted => {
            ac_consume_placed_item(me, held_slot);
        }
        LiveCreateInteract::Gave(changed) => {
            for (slot, st) in changed {
                let mut p = vec![0u8];
                write_varint(&mut p, i64::from(inv_state_next(me)));
                p.extend_from_slice(&slot.to_be_bytes());
                p.extend_from_slice(&slot_wire(&st));
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x15,
                    p,
                );
            }
        }
    }
    true
}

/// Drop one `item` onto the duct cell at `(x, y, z)` — the shared
/// non-interaction entry point for thrown items, scripted feeds and the
/// schematic end-to-end path. Depot/basin land in their `held` slot;
/// every other duct queues into its `SleepingTransport` machine input so
/// links and funnel pulls carry it onward. `false` when the cell holds no
/// duct, is full, or the item id is out of range.
#[cfg(feature = "mod-suite")]
fn live_create_duct_insert(dim: DimId, x: i32, y: i32, z: i32, item: i64) -> bool {
    live_create_with(|rt| {
        let pos = FactoryPos::new(dim.raw() as i32, x, y, z);
        let kind = rt.duct_kind_at(pos)?;
        rt.insert_duct_item(pos, kind, item)?;
        if kind.uses_held_slots() {
            // A scripted feed into a held slot resets recipe polling cadence.
            live_auto_machine_wake_positions(&[pos]);
        }
        Some(())
    })
    .flatten()
    .is_some()
}

#[cfg(feature = "mod-suite")]
fn schematic_nbt_to_live_tag(value: &create_adapter::schematic::SchematicNbt) -> Option<Tag> {
    use create_adapter::schematic::SchematicNbt as S;
    match value {
        S::Byte(v) => Some(Tag::Byte(*v)),
        S::Short(v) => Some(Tag::Short(*v)),
        S::Int(v) => Some(Tag::Int(*v)),
        S::Long(v) => Some(Tag::Long(*v)),
        S::Float(v) => Some(Tag::Float(v.to_bits())),
        S::Double(v) => Some(Tag::Double(v.to_bits())),
        S::ByteArray(v) => Some(Tag::ByteArray(v.clone())),
        S::String(v) => Some(Tag::String(nbt::NbtString::text(v))),
        S::List(values) => {
            let converted: Vec<Tag> = values
                .iter()
                .map(schematic_nbt_to_live_tag)
                .collect::<Option<_>>()?;
            let element = converted.first().map(Tag::id).unwrap_or(0);
            Some(Tag::List(element, converted))
        }
        S::Compound(values) => {
            let mut out = std::collections::BTreeMap::new();
            for (key, value) in values {
                out.insert(nbt::NbtString::text(key), schematic_nbt_to_live_tag(value)?);
            }
            Some(Tag::Compound(out))
        }
        S::IntArray(v) => Some(Tag::IntArray(v.clone())),
        S::LongArray(v) => Some(Tag::LongArray(v.clone())),
    }
}

#[cfg(feature = "mod-suite")]
fn restore_schematic_block_entity(
    dim: DimId,
    pos: [i32; 3],
    state: u32,
    value: Option<&create_adapter::schematic::SchematicNbt>,
) {
    let Some(value) = value else { return };
    let Some(mut tag) = schematic_nbt_to_live_tag(value) else {
        return;
    };
    let Some(reg) = breg() else { return };
    let Some(id) = live_block_entity_id(reg.name_of(state)) else {
        return;
    };
    if let Tag::Compound(mut fields) = tag {
        for (key, value) in [("x", pos[0]), ("y", pos[1]), ("z", pos[2])] {
            block_entity_put(&mut fields, key, Tag::Int(value));
        }
        block_entity_put(&mut fields, "id", block_entity_string(id));
        tag = Tag::Compound(fields);
        let _ = restore_live_block_entity((dim, pos[0], pos[1], pos[2]), &tag);
    }
}

/// Place one `.nbt` structure — the format Structure Blocks write and
/// Create ships for its Ponder/showcase factories — at `origin` inside any
/// dimension. Each palette entry resolves once through `state_from_arg`
/// (canonical `name[k=v]` spelling), so vanilla, Create-catalog and
/// `MEGU_MODS_DIR` JAR blocks all land through one path; every write goes
/// through `set_block_if_dim`, which fires `live_create_on_block_set` and
/// thereby arms the Create runtime exactly like a player-driven edit.
/// Fails closed: a malformed or over-cap schematic rejects before any
/// world write.
#[cfg(feature = "mod-suite")]
fn live_place_nbt_schematic_in_dim(
    dim: DimId,
    origin: (i32, i32, i32),
    nbt_bytes: &[u8],
) -> Result<create_adapter::schematic::SchematicPlacementReport, String> {
    let structure =
        create_adapter::schematic::parse_nbt_schematic(nbt_bytes).map_err(|err| err.to_string())?;
    let plan = create_adapter::schematic::SchematicPlacementPlan::preflight(
        &structure,
        [origin.0, origin.1, origin.2],
        state_from_arg,
        |[x, y, z]| {
            if !(-30_000_000..30_000_000).contains(&x)
                || !(-30_000_000..30_000_000).contains(&z)
                || !(dim.min_y()..dim.min_y() + dim.height()).contains(&y)
            {
                return false;
            }
            let existing = block_at_dim(dim, x, y, z);
            breg().map_or(existing == 0, |reg| reg.is_air(existing))
        },
    )
    .map_err(|err| err.to_string())?;
    let mut placed_positions: Vec<FactoryPos> = Vec::new();
    let report = plan.apply(|pos, state, entity_nbt| {
        if set_block_if_dim(dim, pos[0], pos[1], pos[2], state, None) {
            restore_schematic_block_entity(dim, pos, state, entity_nbt);
            placed_positions.push(FactoryPos::new(dim.raw() as i32, pos[0], pos[1], pos[2]));
        }
    });
    let mut report = report;
    report.kinetic_nodes_armed = live_create_with(|rt| {
        placed_positions
            .iter()
            .filter(|pos| rt.placed.contains_key(pos) && !rt.dormant.contains(*pos))
            .count()
    })
    .unwrap_or(0);
    Ok(report)
}

/// Wire-facing `.nbt` schematic placement: `dim` is the raw dimension
/// slot ([`DimId::raw`]). Same fail-closed semantics as
/// [`live_place_nbt_schematic_in_dim`].
#[cfg(feature = "mod-suite")]
pub fn live_place_nbt_schematic(
    dim: u32,
    origin: (i32, i32, i32),
    nbt_bytes: &[u8],
) -> Result<create_adapter::schematic::SchematicPlacementReport, String> {
    live_place_nbt_schematic_in_dim(DimId::from_raw(dim), origin, nbt_bytes)
}

/// Per-region per-tick wall-clock budget handed to
/// `CreateFactory::step_tick`, shed by the server mspt governor
/// (`live_server_budget_scale`) under load — idle regions never consume it
/// at all thanks to the factory's sleep bookkeeping.
#[cfg(feature = "mod-suite")]
const LIVE_CREATE_REGION_BUDGET_US: u32 = 2_000;

#[cfg(feature = "mod-suite")]
fn live_create_tick_tags() -> Option<Vec<create_adapter::factory::KineticUpdateTag>> {
    if !live_create_enabled() {
        return None;
    }
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let budget_us = ((f64::from(LIVE_CREATE_REGION_BUDGET_US)
        * f64::from(live_server_budget_scale()))
    .max(1.0)) as u64;
    live_create_with(|rt| {
        rt.tick_processing();
        rt.relink_ducts();
        let _ = rt.factory.step_tick(tick, 1_024, Some(budget_us));
        rt.drain_ducts();
        let mut drained = Vec::new();
        rt.factory.drain_update_batch_into(&mut drained);
        if drained.is_empty() {
            return None;
        }
        let tags: Vec<create_adapter::factory::KineticUpdateTag> =
            drained.into_iter().map(|(_, tag)| tag).collect();
        rt.kinetic_batches_emitted += 1;
        Some(tags)
    })
    .flatten()
}

/// Per-game-tick stage (`run("live_create", live_create_tick)`): broadcast
/// the drained kinetic batch to every connected client over Play S2C
/// `0x19` on channel `create:kinetic_sync_v1`. The factory lock is released
/// before any socket is touched.
#[cfg(feature = "mod-suite")]
fn live_create_tick() {
    if !live_mod_gate_active(&LIVE_CREATE_TICK_ACTIVE) {
        return;
    }
    let word_before_scan = LIVE_CREATE_TICK_ACTIVE.load(Ordering::Acquire);
    if !live_create_tick_has_work() {
        live_mod_park_gate_when_idle(&LIVE_CREATE_TICK_ACTIVE, word_before_scan);
        return;
    }
    let Some(tags) = live_create_tick_tags() else {
        return;
    };
    let generation = TICK_IDX.load(Ordering::Relaxed);
    let frames = create_adapter::neoforge_wire::encode_kinetic_batches(&tags, generation);
    for client in client_snapshot() {
        let dim = (*client.dim.lock().unwrap_or_else(|e| e.into_inner())).raw() as i32;
        let mut socket = client.sock.lock().unwrap_or_else(|e| e.into_inner());
        live_create_send_kinetic_frames(&mut socket, &frames, Some(dim));
    }
}

/// Full kinetic snapshot packet for a joining client, sent right after
/// `live_mod_sync_on_join` so late joiners see spinning wheels/shafts
/// without waiting for the next delta.
#[cfg(feature = "mod-suite")]
fn live_create_sync_on_join(s: &mut TcpStream) {
    // MRS1 is a strict prerequisite for interpreting dynamic Create state ids
    // in the kinetic snapshot. `play_protocol` also emits the registry sync in
    // its ordered join sequence; sending it here as well keeps this helper
    // safe when tests or future call sites invoke it directly.
    live_mod_registry_sync_on_join(s);
    let Some(tags) = live_create_with(|rt| {
        let tags = rt.snapshot_tags();
        (!tags.is_empty()).then_some(tags)
    })
    .flatten() else {
        return;
    };
    let generation = TICK_IDX.load(Ordering::Relaxed);
    let frames = create_adapter::neoforge_wire::encode_kinetic_batches(&tags, generation);
    let peer = s.peer_addr().ok();
    let client_dim = peer.and_then(|peer| {
        client_snapshot().into_iter().find_map(|client| {
            let addr = client
                .sock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .peer_addr()
                .ok()?;
            (addr == peer)
                .then(|| (*client.dim.lock().unwrap_or_else(|e| e.into_inner())).raw() as i32)
        })
    });
    live_create_send_kinetic_frames(s, &frames, client_dim);
}

#[cfg(feature = "mod-suite")]
fn live_create_send_kinetic_frames(s: &mut TcpStream, frames: &[Vec<u8>], dim: Option<i32>) {
    use create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC;

    for frame in frames {
        // Kinetic batch header: magic, version, then the dimension ID.
        if dim.is_some_and(|dim| frame.get(5..9) != Some(&dim.to_be_bytes())) {
            continue;
        }
        let _ = live_mod_send_payload(s, CHANNEL_CREATE_KINETIC_SYNC, frame);
    }
}

// ---- create_factory.bin sidecar ------------------------------------------
//
// Format (`MCF2`): magic(4) + VarInt entry_count + per entry
// [ i32be dim | i32be x | i32be y | i32be z | VarStr canonical
// | VarInt held_count | held_count x VarStr item_name ], then a
// big-endian u32 FNV-1a checksum over every preceding byte. `canonical` is
// `BlockRegistry::encode_canonical(state_id)` — e.g.
// `create:shaft[axis=x]` — so the sidecar survives table
// reordering; on load each entry is re-decoded through
// `decode_canonical`. `item_name` is the `item_to_name` form of an item
// resting on a depot/basin (processing progress is not saved). `MCF1`
// files — the same layout without the item tail — still decode with empty
// item lists. Any malformed tail fails the load closed.

#[cfg(feature = "mod-suite")]
const LIVE_CREATE_SIDECAR_MAGIC: &[u8; 4] = b"MCF2";
#[cfg(feature = "mod-suite")]
const LIVE_CREATE_SIDECAR_MAGIC_V1: &[u8; 4] = b"MCF1";
#[cfg(feature = "mod-suite")]
const LIVE_CREATE_SIDECAR_FILE: &str = "create_factory.bin";

#[cfg(feature = "mod-suite")]
fn live_create_fnv32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// MCF2 canonical spelling for a tracked state: the Create registry's
/// `encode_canonical` first, then the [`UnifiedModRegistryPlan`] JAR block
/// table (a `create:*` state the core catalog does not own still gets a
/// name), and finally a deterministic non-empty fallback — a state that
/// resolves nowhere must never serialize as `""`, which previously made
/// the whole sidecar fail closed on reload.
#[cfg(feature = "mod-suite")]
fn live_create_encode_state(
    registry: &create_adapter::blockstates::CreateBlockRegistry,
    st: u32,
) -> String {
    if let Some(canon) = registry.encode_canonical(st) {
        return canon.to_string();
    }
    if let Some(canon) = live_mod_state_canonical(st) {
        return canon;
    }
    format!("megu:unresolved_block_state[{st}]")
}

/// `megu:unresolved_block_state[<id>]` — the non-empty fallback
/// [`live_create_encode_state`] writes for a state no registry names.
/// Decoding hands the raw id back so `load_entries` drops the cell
/// through the ordinary `sync_cell` gate instead of rejecting the whole
/// sidecar.
#[cfg(feature = "mod-suite")]
fn live_create_unresolved_state(canon: &str) -> Option<u32> {
    canon
        .strip_prefix("megu:unresolved_block_state[")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|num| num.parse::<u32>().ok())
}

/// Bytes for `create_factory.bin`, or `None` while Create is unarmed —
/// callers must not write the file in that case.
#[cfg(feature = "mod-suite")]
fn live_create_serialize() -> Option<Vec<u8>> {
    if !live_create_enabled() {
        return None;
    }
    live_create_with(|rt| {
        let registry = live_create_state_registry();
        let mut out = Vec::new();
        out.extend_from_slice(LIVE_CREATE_SIDECAR_MAGIC);
        write_varint(&mut out, rt.placed.len() as i64);
        for (pos, st) in &rt.placed {
            out.extend_from_slice(&pos.dim.to_be_bytes());
            out.extend_from_slice(&pos.x.to_be_bytes());
            out.extend_from_slice(&pos.y.to_be_bytes());
            out.extend_from_slice(&pos.z.to_be_bytes());
            let canon = live_create_encode_state(&registry, *st);
            write_str(&mut out, &canon);
            let names: Vec<&'static str> = rt
                .held
                .get(pos)
                .map(|held| {
                    held.items
                        .iter()
                        .filter_map(|item| item_to_name(*item))
                        .collect()
                })
                .unwrap_or_default();
            write_varint(&mut out, names.len() as i64);
            for name in names {
                write_str(&mut out, name);
            }
        }
        let sum = live_create_fnv32(&out);
        out.extend_from_slice(&sum.to_be_bytes());
        out
    })
}

/// Decode + validate the sidecar into `(pos, state_id, held_items)`
/// entries. `MCF1` entries carry no item tail and decode with an empty
/// list. Every malformed tail — bad magic, bad checksum, truncation,
/// unknown canonical or item name, impossible count — is `Err` so
/// `load_world_in` fails closed.
#[cfg(feature = "mod-suite")]
type LiveCreateSidecarEntry = (FactoryPos, u32, Vec<i64>);

#[cfg(feature = "mod-suite")]
fn live_create_decode_sidecar(raw: &[u8]) -> Result<Vec<LiveCreateSidecarEntry>, &'static str> {
    const ERR: &str = "corrupt create factory save";
    let v2 = raw.len() >= 4 && raw[..4] == *LIVE_CREATE_SIDECAR_MAGIC;
    if raw.len() < 9 || !(v2 || raw[..4] == *LIVE_CREATE_SIDECAR_MAGIC_V1) {
        return Err(ERR);
    }
    let (body, check) = raw.split_at(raw.len() - 4);
    let want = u32::from_be_bytes(check.try_into().map_err(|_| ERR)?);
    if live_create_fnv32(body) != want {
        return Err(ERR);
    }
    let mut rest = &body[4..];
    let count = read_varint(&mut rest).ok_or(ERR)?;
    if !(0..=1_000_000).contains(&count) {
        return Err(ERR);
    }
    let registry = live_create_state_registry();
    // A crafted `count` (up to 1_000_000) must not become a ~44 MB
    // pre-allocation before the entry bytes are validated: every entry costs
    // at least 16 B position + 1 B length VarInt + 1 B string minimum (18 B
    // for `MCF2`'s item-count VarInt), so the decodable count can never exceed
    // `rest.len() / 18`. The capacity is only a hint — a smaller `rest` still
    // decodes correctly, it just reallocates.
    let mut entries = Vec::with_capacity((count as usize).min(rest.len() / 18));
    for _ in 0..count {
        if rest.len() < 16 {
            return Err(ERR);
        }
        let dim = i32::from_be_bytes(rest[0..4].try_into().map_err(|_| ERR)?);
        let x = i32::from_be_bytes(rest[4..8].try_into().map_err(|_| ERR)?);
        let y = i32::from_be_bytes(rest[8..12].try_into().map_err(|_| ERR)?);
        let z = i32::from_be_bytes(rest[12..16].try_into().map_err(|_| ERR)?);
        rest = &rest[16..];
        let strlen = read_varint(&mut rest).ok_or(ERR)?;
        if !(0..=256).contains(&strlen) || rest.len() < strlen as usize {
            return Err(ERR);
        }
        let canon = std::str::from_utf8(&rest[..strlen as usize]).map_err(|_| ERR)?;
        rest = &rest[strlen as usize..];
        let st = live_create_unresolved_state(canon)
            .or_else(|| registry.decode_canonical(canon))
            .or_else(|| live_mod_state_for_arg(canon))
            .ok_or(ERR)?;
        let mut items = Vec::new();
        if v2 {
            let item_count = read_varint(&mut rest).ok_or(ERR)?;
            if !(0..=64).contains(&item_count) {
                return Err(ERR);
            }
            for _ in 0..item_count {
                let slen = read_varint(&mut rest).ok_or(ERR)?;
                if !(0..=256).contains(&slen) || rest.len() < slen as usize {
                    return Err(ERR);
                }
                let name = std::str::from_utf8(&rest[..slen as usize]).map_err(|_| ERR)?;
                rest = &rest[slen as usize..];
                items.push(name_to_item(name).ok_or(ERR)?);
            }
        }
        entries.push((FactoryPos::new(dim, x, y, z), st, items));
    }
    if !rest.is_empty() {
        return Err(ERR);
    }
    Ok(entries)
}

/// Called by `load_world_in` after the dim overlays are applied. A missing
/// file means an empty factory; a corrupt file fails the whole load
/// (fail-closed, same contract as the protected world save).
#[cfg(feature = "mod-suite")]
fn live_create_load_sidecar(dir: &std::path::Path) -> Result<(), &'static str> {
    if !live_create_enabled() {
        return Ok(());
    }
    let path = dir.join(LIVE_CREATE_SIDECAR_FILE);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("failed to read create factory save"),
    };
    let entries = live_create_decode_sidecar(&raw)?;
    live_create_with(|rt| rt.load_entries(entries));
    Ok(())
}

