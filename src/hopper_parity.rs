// Hopper parity helpers and tests (Lane 3-FIX-8), `include!`d into
// `menus_and_items.rs` at crate root so they share the hopper code's flat scope.

/// Ordered double-chest halves for hopper push/pull: vanilla
/// `ChestBlock.getBlockType` maps RIGHT to FIRST (slots 0..=26) and LEFT to
/// SECOND (slots 27..=53), so `DoubleBlockCombiner` always orders the combined
/// container `(right, left)` whichever half the hopper touches. `None` for a
/// single or non-paired container.
fn hopper_double_chest_halves(dim: DimId, pos: BlockPos) -> Option<(BlockPos, BlockPos)> {
    chest_pair_of_dim(dim, block_at_dim(dim, pos.0, pos.1, pos.2), pos)
}

/// Peek one DOWN-exposed furnace slot without consuming it:
/// `AbstractFurnaceBlockEntity.SLOTS_FOR_DOWN` is `{2, 1}`, and
/// `canTakeItemThroughFace` exposes slot 1 to the DOWN face only while it
/// holds a `bucket` or `water_bucket`.
fn hopper_furnace_peek_slot(pos: DimBlockPos, slot: u8) -> Option<(i64, Comps)> {
    let store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
    let furnace = store.furnace(pos)?;
    match slot {
        2 if furnace.output.1 > 0 => Some((furnace.output.0, furnace.output.2.clone())),
        1 if furnace_fuel_take_ok(&furnace.fuel) => {
            Some((furnace.fuel.0, furnace.fuel.2.clone()))
        }
        _ => None,
    }
}

/// Consume one item from a DOWN-exposed furnace slot. Callers only invoke this
/// after the peeked item was accepted by the hopper, so a refused `addItem`
/// never consumes the furnace slot.
fn hopper_pull_furnace_slot(pos: DimBlockPos, slot: u8) -> Option<(i64, Comps)> {
    let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
    let furnace = store.furnace_mut(pos)?;
    let take_output = slot == 2 && furnace.output.1 > 0;
    let take_fuel = slot == 1 && furnace_fuel_take_ok(&furnace.fuel);
    if !take_output && !take_fuel {
        return None;
    }
    let target = if take_output {
        &mut furnace.output
    } else {
        &mut furnace.fuel
    };
    let result = (target.0, target.2.clone());
    target.1 -= 1;
    if target.1 == 0 {
        *target = (0, 0, Vec::new());
    }
    drop(store);
    wake_furnace_at(pos.0, pos.1, pos.2, pos.3);
    hopper_furnace_sync(pos);
    Some(result)
}

/// Sided `AbstractFurnaceBlockEntity` extraction for a hopper below the
/// furnace, in `SLOTS_FOR_DOWN` order `{2, 1}`.
fn hopper_pull_furnace(pos: DimBlockPos) -> Option<(i64, Comps)> {
    hopper_pull_furnace_slot(pos, 2).or_else(|| hopper_pull_furnace_slot(pos, 1))
}

/// Vanilla `HopperBlockEntity.tryTakeInItemFromSlot` over
/// `AbstractFurnaceBlockEntity.SLOTS_FOR_DOWN = {2, 1}`: attempt to insert the
/// output (slot 2) into the hopper first; only when the hopper cannot accept
/// it fall back to the bucket-only fuel slot (slot 1). The furnace slot is
/// consumed only after the hopper insertion succeeds.
fn hopper_pull_furnace_into(own_pos: ContainerKey, pos: DimBlockPos) -> bool {
    for slot in [2u8, 1u8] {
        let Some((item, comps)) = hopper_furnace_peek_slot(pos, slot) else {
            continue;
        };
        if hopper_insert_own_one(own_pos, item, comps) {
            let removed = hopper_pull_furnace_slot(pos, slot);
            debug_assert!(removed.is_some());
            return removed.is_some();
        }
    }
    false
}

#[cfg(all(test, megu_vanilla_data))]
mod lane3_fix8_hopper_parity_tests {
    use super::*;

    const PY: i32 = 160;

    /// Minimal per-test overlay-cell restore, matching the other hopper
    /// fixtures: direct block writes keep the test off the scheduler paths.
    struct Cells(Vec<(DimId, i32, i32, i32, Option<u32>)>);
    impl Cells {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn set(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
            let key = (dim, x >> 4, z >> 4);
            let cell = local_idx(x, y, z);
            let prev = {
                let mut w = world().write(&key);
                let chunk = w.entry(key).or_default();
                let prev = chunk.get(&cell).copied();
                chunk.insert(cell, st);
                prev
            };
            self.0.push((dim, x, y, z, prev));
        }
    }
    impl Drop for Cells {
        fn drop(&mut self) {
            let mut w = world().write_all();
            for (dim, x, y, z, prev) in self.0.drain(..).rev() {
                if let Some(chunk) = w.get_mut(&(dim, x >> 4, z >> 4)) {
                    match prev {
                        Some(st) => {
                            chunk.insert(local_idx(x, y, z), st);
                        }
                        None => {
                            chunk.remove(&local_idx(x, y, z));
                        }
                    }
                }
            }
        }
    }

    struct Saved {
        chests: HashMap<ContainerKey, HashMap<i16, Stack>>,
        furnaces: Vec<(DimBlockPos, UnifiedFurnaceBe)>,
        furnace_due: tick_queue::DueMachineQueue<DimBlockPos>,
        drops: Vec<Drop>,
        drop_dims: HashMap<i32, DimId>,
        pending: HashSet<i32>,
        cells: DropCells,
        redstone: HashMap<DimId, LiveRedstoneState>,
        loot: HashMap<DimBlockPos, PendingBlockLoot>,
        tick_idx: u64,
    }

    fn save() -> Saved {
        // One let binding per store so no two global locks are held at once.
        let chests = std::mem::take(&mut *chests().lock().unwrap_or_else(|e| e.into_inner()));
        let furnaces = {
            let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<DimBlockPos> = store
                .iter()
                .filter_map(|(&k, e)| matches!(e, BlockEntity::Furnace(_)).then_some(k))
                .collect();
            keys.into_iter()
                .filter_map(|k| match store.remove(k) {
                    Some(BlockEntity::Furnace(f)) => Some((k, f)),
                    _ => None,
                })
                .collect()
        };
        let furnace_due = std::mem::replace(
            &mut *furnace_due_queue()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            tick_queue::DueMachineQueue::new(),
        );
        let drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let drop_dims = std::mem::take(&mut *drop_dims().lock().unwrap_or_else(|e| e.into_inner()));
        let pending = std::mem::take(&mut *drop_pending().lock().unwrap_or_else(|e| e.into_inner()));
        let cells = std::mem::replace(
            &mut *drop_cells().lock().unwrap_or_else(|e| e.into_inner()),
            DropCells {
                len: usize::MAX,
                mark: 0,
                first_eid: 0,
                last_eid: 0,
                built_tick: u64::MAX,
                map: HashMap::new(),
            },
        );
        let redstone =
            std::mem::take(&mut *live_redstone().lock().unwrap_or_else(|e| e.into_inner()));
        let loot =
            std::mem::take(&mut *pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()));
        let tick_idx = TICK_IDX.swap(3_000_000, Ordering::Relaxed);
        Saved {
            chests,
            furnaces,
            furnace_due,
            drops,
            drop_dims,
            pending,
            cells,
            redstone,
            loot,
            tick_idx,
        }
    }

    fn restore(saved: Saved) {
        *chests().lock().unwrap_or_else(|e| e.into_inner()) = saved.chests;
        {
            let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            store.retain(|_, e| !matches!(e, BlockEntity::Furnace(_)));
            for (k, f) in saved.furnaces {
                store.insert(k, BlockEntity::Furnace(f));
            }
        }
        *furnace_due_queue().lock().unwrap_or_else(|e| e.into_inner()) = saved.furnace_due;
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = saved.drops;
        *drop_dims().lock().unwrap_or_else(|e| e.into_inner()) = saved.drop_dims;
        *drop_pending().lock().unwrap_or_else(|e| e.into_inner()) = saved.pending;
        *drop_cells().lock().unwrap_or_else(|e| e.into_inner()) = saved.cells;
        *live_redstone().lock().unwrap_or_else(|e| e.into_inner()) = saved.redstone;
        *pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()) = saved.loot;
        TICK_IDX.store(saved.tick_idx, Ordering::Relaxed);
    }

    fn put_container(dim: DimId, pos: BlockPos, slot: i16, stack: Stack) {
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(ContainerKey::at(dim, pos))
            .or_default()
            .insert(slot, stack);
    }

    fn container_row(dim: DimId, pos: BlockPos) -> Vec<(i16, i64, u8)> {
        let mut rows: Vec<_> = chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&ContainerKey::at(dim, pos))
            .map(|slots| {
                slots
                    .iter()
                    .map(|(slot, (item, count, _))| (*slot, *item, *count))
                    .collect()
            })
            .unwrap_or_default();
        rows.sort();
        rows
    }

    fn chest_half_state(kind: &str) -> u32 {
        let reg = breg().expect("block registry");
        let base = reg.state_of("minecraft:chest", None);
        let north = reg.with_prop(base, "facing", "north");
        reg.with_prop(north, "type", kind)
    }

    /// Vanilla `Hopper.SUCK_AABB` starts at `hy + 11/16`, while a drop's box
    /// is `[y, y+0.25]`, so strict intersection needs `y + 0.25 > hy + 0.6875`
    /// (`y > hy + 0.4375`): a drop at exactly `hy + 0.4375` is rejected and one
    /// at `hy + 0.44` is sucked.
    #[test]
    fn suction_rejects_drop_below_suck_aabb_bottom() {
        let _guard = world_guard();
        let saved = save();
        let dim = DimId::Nether;
        let (hx, hy, hz) = (9_100_001, PY, -9_100_001);
        let item = name_to_item("dirt").expect("dirt item");
        let spawn = |y: f64| {
            drop_spawn_in_dim(
                dim,
                DropSpawn {
                    x: hx as f64 + 0.5,
                    y,
                    z: hz as f64 + 0.5,
                    item,
                    cnt: 1,
                    comps: Vec::new(),
                    age: 0,
                    target: None,
                    thrower: None,
                },
            )
        };

        let below = spawn(hy as f64 + 0.4375);
        assert!(
            !hopper_suck_in_dim(dim, hx, hy, hz),
            "a drop whose bbox top touches hy+0.6875 must not intersect SUCK_AABB"
        );
        assert!(
            drops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|d| d.eid == below),
            "the rejected drop stays in the world"
        );
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| d.eid != below);
        drop_dims()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&below);
        drop_pending()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&below);

        spawn(hy as f64 + 0.44);
        assert!(
            hopper_suck_in_dim(dim, hx, hy, hz),
            "a drop just above the suction floor must be collected"
        );
        assert_eq!(
            container_row(dim, (hx, hy, hz)),
            vec![(0, item, 1)],
            "the accepted drop lands in the hopper"
        );
        restore(saved);
    }

    /// `ChestBlock.getBlockType` orders a double chest as `(right, left)`
    /// (RIGHT = FIRST slots 0..26, LEFT = SECOND slots 27..53): a hopper
    /// pushing into the LEFT half fills the RIGHT half first, and a hopper
    /// pulling from above the LEFT half drains the RIGHT half first.
    #[test]
    fn double_chest_push_and_pull_query_left_half_but_use_right_first() {
        let _guard = world_guard();
        let saved = save();
        let dim = DimId::Nether;
        let iron = name_to_item("iron_ingot").expect("iron_ingot item");
        let coal = name_to_item("coal").expect("coal item");
        let left_st = chest_half_state("left");
        let right_st = chest_half_state("right");
        let mut cells = Cells::new();

        // Push: hopper west of the LEFT half, pushing into that left cell.
        let lx = 9_200_010;
        let left = (lx, PY, 0);
        let right = (lx + 1, PY, 0);
        let hopper = (lx - 1, PY, 0);
        cells.set(dim, left.0, left.1, left.2, left_st);
        cells.set(dim, right.0, right.1, right.2, right_st);
        assert_eq!(
            chest_pair_of_dim(dim, left_st, left),
            Some((right, left)),
            "fixture must be a valid double chest in (right, left) order"
        );
        put_container(dim, hopper, 0, (iron, 1, Vec::new()));
        assert!(hopper_push_dim(dim, hopper.0, hopper.1, hopper.2, left));
        assert_eq!(
            container_row(dim, right),
            vec![(0, iron, 1)],
            "pushing into the LEFT half must fill the RIGHT half first"
        );
        assert!(container_row(dim, left).is_empty());
        assert!(container_row(dim, hopper).is_empty());

        // Pull: hopper directly below the LEFT half, with the right half
        // holding the lower-slot item.
        let px = 9_200_020;
        let top_left = (px, PY + 1, 0);
        let top_right = (px + 1, PY + 1, 0);
        let below = (px, PY, 0);
        cells.set(dim, top_left.0, top_left.1, top_left.2, left_st);
        cells.set(dim, top_right.0, top_right.1, top_right.2, right_st);
        put_container(dim, top_left, 0, (coal, 1, Vec::new()));
        put_container(dim, top_right, 0, (iron, 1, Vec::new()));
        assert!(hopper_pull_dim(dim, below.0, below.1, below.2));
        assert_eq!(
            container_row(dim, below),
            vec![(0, iron, 1)],
            "pulling from above the LEFT half must drain the RIGHT half first"
        );
        assert_eq!(
            container_row(dim, top_left),
            vec![(0, coal, 1)],
            "the LEFT half stays untouched while the RIGHT half has an item"
        );
        assert!(container_row(dim, top_right).is_empty());
        restore(saved);
    }

    /// `AbstractFurnaceBlockEntity.SLOTS_FOR_DOWN = {2, 1}`: when the hopper
    /// cannot accept the output (slot 2), Vanilla falls through to the fuel
    /// slot (slot 1) only for a bucket/water bucket, and consumes the slot
    /// only after the hopper insertion succeeds.
    #[test]
    fn furnace_pull_falls_back_to_bucket_fuel_when_hopper_rejects_output() {
        let _guard = world_guard();
        let saved = save();
        let dim = DimId::Nether;
        let (hx, hy, hz) = (9_300_001, PY, 0);
        let furnace_pos = (hx, hy + 1, hz);
        let hopper_pos = (hx, hy, hz);
        let ingot = name_to_item("iron_ingot").expect("iron_ingot item");
        let bucket = name_to_item("bucket").expect("bucket item");
        let stone = name_to_item("stone").expect("stone item");
        let mut cells = Cells::new();
        cells.set(
            dim,
            furnace_pos.0,
            furnace_pos.1,
            furnace_pos.2,
            name_to_state("furnace").expect("furnace state"),
        );
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert_furnace(
                (dim, furnace_pos.0, furnace_pos.1, furnace_pos.2),
                Furnace {
                    output: (ingot, 1, Vec::new()),
                    fuel: (bucket, 1, Vec::new()),
                    ..Furnace::empty()
                },
            );
        // No empty slot and nothing compatible with iron_ingot: slot 2 is
        // refused, while the partial bucket stack can still take slot 1.
        put_container(dim, hopper_pos, 0, (bucket, 1, Vec::new()));
        for slot in 1..HOPPER_SLOTS {
            put_container(dim, hopper_pos, slot, (stone, 64, Vec::new()));
        }
        assert!(hopper_pull_dim(dim, hx, hy, hz));
        assert_eq!(
            container_row(dim, hopper_pos)[0],
            (0, bucket, 2),
            "the bucket fuel item lands in the hopper"
        );
        {
            let store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let furnace = store
                .furnace((dim, furnace_pos.0, furnace_pos.1, furnace_pos.2))
                .expect("furnace entry");
            assert_eq!(
                furnace.output,
                (ingot, 1, Vec::new()),
                "the rejected output stays in slot 2"
            );
            assert_eq!(furnace.fuel, (0, 0, Vec::new()), "the pulled bucket is consumed");
        }

        // Now reject both slots: neither output nor fuel may be consumed.
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert_furnace(
                (dim, furnace_pos.0, furnace_pos.1, furnace_pos.2),
                Furnace {
                    output: (ingot, 1, Vec::new()),
                    fuel: (bucket, 1, Vec::new()),
                    ..Furnace::empty()
                },
            );
        for slot in 0..HOPPER_SLOTS {
            put_container(dim, hopper_pos, slot, (stone, 64, Vec::new()));
        }
        assert!(!hopper_pull_dim(dim, hx, hy, hz));
        let store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
        let furnace = store
            .furnace((dim, furnace_pos.0, furnace_pos.1, furnace_pos.2))
            .expect("furnace entry");
        assert_eq!(furnace.output, (ingot, 1, Vec::new()));
        assert_eq!(furnace.fuel, (bucket, 1, Vec::new()));
        drop(store);
        restore(saved);
    }
}
