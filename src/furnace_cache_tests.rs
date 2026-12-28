use super::*;

// Reference tick for the cached production path: a slow, uncached transcription
// of `AbstractFurnaceBlockEntity.serverTick` (1.21.1), written from the jar's
// bytecode rather than from `furnace_tick`. The resolver no longer takes its
// builtin argument and the smelt result no longer carries components, so the
// reference resolves uncached and tests the output stack for emptiness; the tick
// arithmetic (burn drain order, the emptiness guard, progress reset and decay)
// follows offsets 6-23 / 82-96 / 349-388, which is what the equality below pins.

/// Models a datapack reload. Production only changes these mutable tables through
/// `load_datapacks`, which bumps the revision on its single exit and rebuilds the
/// furnace due queue so sleeping furnaces re-resolve under the new content. A
/// test that writes them directly must say so too, or it would be asserting that
/// a cache observes content it has no way to know changed. Callers must not hold
/// the `unified_block_entities()` lock: the rebuild reads it.
fn pack_changed() {
    CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
    rebuild_furnace_due_queue();
}

fn reference_tick() {
    let mut fs = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
    let mut dirty_pos: Vec<(i32, i32, i32)> = Vec::new();
    for (pos, entity) in fs.iter_mut() {
        let BlockEntity::Furnace(entry) = entity else {
            continue;
        };
        let f = &mut entry.furnace;
        if !is_warm(pos.1, pos.3) {
            continue;
        }
        // `serverTick` offset 6-23: the banked burn drains before the input is
        // read, so it runs down on every lit tick rather than only on cook ticks.
        let lit_before = f.burn_left > 0;
        if f.burn_left > 0 {
            f.burn_left -= 1;
        }
        let out = smelt_out(f.input.0);
        // `canBurn`: the output merge rule is `count < 99 && count <
        // output.maxStack` OR `count < result.maxStack`, not a summed count.
        let can_smelt = f.input.1 > 0
            && out.is_some_and(|o| {
                f.output.1 == 0
                    || (f.output.0 == o.0
                        && f.output.2.is_empty()
                        && ((i32::from(f.output.1) < 99
                            && i64::from(f.output.1) < stack_max_of(&f.output))
                            || i64::from(f.output.1) < item_stack_max(o.0, &Vec::new())))
            });
        // `getTotalCookTime`: recipe cookTime orElse 200. Every fixture here is
        // a plain furnace, whose recipes all cook in 200 game ticks.
        let cook_total = server_ticks(200) as i32;
        if f.cook_total == 0 {
            f.cook_total = cook_total;
        }
        // Offset 82-96: `isLit() || !fuel.isEmpty() && !input.isEmpty()`.
        let gated = f.burn_left > 0 || (f.fuel.1 > 0 && f.input.1 > 0);
        if gated {
            // `!isLit() && canBurn` ignites: `u = t = getBurnDuration(fuel)`
            // stamps litDuration even at 0, then `h(1)` leaves the fuel's
            // crafting remainder (`lava_bucket` -> `bucket`).
            if f.burn_left <= 0 && can_smelt {
                let t = fuel_ticks(f.fuel.0);
                f.lit_duration = t;
                f.burn_left = t;
                if t > 0 {
                    f.dirty = true;
                    if f.fuel.1 > 0 {
                        let fuel_item = f.fuel.0;
                        f.fuel.1 -= 1;
                        if f.fuel.1 == 0 {
                            f.fuel =
                                crafting_remainder(fuel_item).unwrap_or((0, 0, Vec::new()));
                        }
                    }
                }
            }
            if f.burn_left > 0 && can_smelt {
                f.progress += 1;
                // `v == w` against the stored total; completion re-stamps `w`
                // before `burn()` shrinks the input.
                if f.progress == f.cook_total {
                    f.progress = 0;
                    f.cook_total = cook_total;
                    let r = out.unwrap();
                    f.xp += smelt_xp(f.input.0);
                    if f.output.1 == 0 {
                        f.output = (r.0, r.1, Vec::new());
                    } else if f.output.0 == r.0 && f.output.2.is_empty() {
                        f.output.1 += 1;
                    }
                    let wet_sponge = name_to_item("wet_sponge");
                    let bucket = name_to_item("bucket");
                    let water_bucket = name_to_item("water_bucket");
                    if wet_sponge == Some(f.input.0)
                        && f.fuel.1 > 0
                        && bucket == Some(f.fuel.0)
                    {
                        f.fuel = (water_bucket.unwrap_or(-1), 1, Vec::new());
                    }
                    f.input.1 -= 1;
                    if f.input.1 == 0 {
                        f.input = (0, 0, Vec::new());
                    }
                    f.dirty = true;
                }
            } else {
                // Offset 349-351: `else { cookingProgress = 0; }`.
                f.progress = 0;
            }
        } else if f.progress > 0 {
            // Offset 357-388: `clamp(progress - 2, 0, cookingTotalTime)`.
            f.progress = (f.progress - 2).clamp(0, f.cook_total);
        }
        if lit_before != (f.burn_left > 0) {
            f.dirty = true;
        }
        if f.dirty {
            f.dirty = false;
            dirty_pos.push((pos.1, pos.2, pos.3));
        }
    }
    drop(fs);
    if dirty_pos.is_empty() {
        return;
    }
    let cs: Vec<Arc<Client>> = { clients().lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect() };
    for c in cs {
        let fp = *c.open_furnace.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((DimId::Overworld, x, y, z)) = fp {
            let fp = (x, y, z);
            if dirty_pos.contains(&fp) {
                let inv = c.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
                furnace_push_items(&c, fp, &inv);
            }
        }
    }
}

fn new_furnace() -> Furnace {
    Furnace {
        input: (0, 0, Vec::new()),
        fuel: (0, 0, Vec::new()),
        output: (0, 0, Vec::new()),
        burn_left: 0,
        lit_duration: 0,
        cook_total: 0,
        progress: 0,
        dirty: false,
        xp: 0.0,
        recipe_cache: CachedLookup::default(),
        fuel_cache: CachedLookup::default(),
    }
}

#[derive(Debug, PartialEq)]
struct Frame {
    input: Stack,
    fuel: Stack,
    output: Stack,
    burn_left: i32,
    progress: i32,
    xp: f32,
}

fn run(scenario: usize, tick: fn()) -> Vec<Frame> {
    let pos = ow_block((0, 70, 0));
    let iron = name_to_item("raw_iron").unwrap();
    let ingot = name_to_item("iron_ingot").unwrap();
    let gold = name_to_item("gold_ingot").unwrap();
    let coal = name_to_item("coal").unwrap();
    let diamond = name_to_item("diamond").unwrap();
    json_smelts().lock().unwrap_or_else(|e| e.into_inner()).clear();
    item_tags().lock().unwrap_or_else(|e| e.into_inner()).remove("test:smelt");
    test_region_warm_insert((0, 0));
    {
        let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
        store.retain(|_, e| !matches!(e, BlockEntity::Furnace(_)));
        store.insert_furnace(pos, new_furnace());
    }
    let mut trace = Vec::new();
    // 160 ticks was 40s at 4TPS; the same 40s is 800 ticks at 20TPS.
    for time in 0..server_ticks(2000) as usize {
        // `pack_changed` re-reads `unified_block_entities()`, so it must run after the lock
        // is released; at most one pack change fires per iteration.
        let mut pack_dirty = false;
        {
            let mut fs = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let f = fs.furnace_mut(pos).unwrap();
            if time == server_ticks(50) as usize {
                f.input = (if scenario == 2 { diamond } else { iron }, 3, Vec::new());
                f.fuel = (coal, 1, Vec::new());
            }
            if scenario == 1 {
                if time == server_ticks(100) as usize {
                    f.output = (ingot, 64, Vec::new());
                }
                if time == server_ticks(175) as usize {
                    f.output = (0, 0, Vec::new());
                }
                if time == server_ticks(375) as usize {
                    f.input = (diamond, 1, Vec::new());
                }
                if time == server_ticks(450) as usize {
                    f.input = (iron, 1, Vec::new());
                }
            }
            if scenario == 2 {
                if time == server_ticks(100) as usize {
                    // Cached builtin miss must not conceal a newly added datapack recipe.
                    json_smelts()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((Ingr::Item(diamond), gold, 2, 1.5));
                    pack_dirty = true;
                }
                if time == server_ticks(325) as usize {
                    json_smelts().lock().unwrap_or_else(|e| e.into_inner()).clear();
                    json_smelts().lock().unwrap_or_else(|e| e.into_inner()).push((
                        Ingr::Tag("test:smelt".into()),
                        gold,
                        2,
                        1.5,
                    ));
                    pack_dirty = true;
                }
                if time == server_ticks(350) as usize {
                    item_tags()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert("test:smelt".into(), vec!["diamond".into()]);
                    pack_dirty = true;
                }
                if time == server_ticks(425) as usize {
                    item_tags().lock().unwrap_or_else(|e| e.into_inner()).remove("test:smelt");
                    pack_dirty = true;
                }
                if time == server_ticks(500) as usize {
                    f.input = (iron, 1, Vec::new());
                    f.output = (0, 0, Vec::new());
                    f.fuel = (coal, 1, Vec::new());
                }
            }
        }
        if pack_dirty {
            pack_changed();
        }
        // The direct slot writes above are what `wake_furnace_at` exists for:
        // production writers call it at their own mutation sites, and the old
        // full-scan tick this replaces observed every change unconditionally.
        wake_furnace_at(pos.0, pos.1, pos.2, pos.3);
        tick();
        let fs = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
        let f = fs.furnace(pos).unwrap();
        trace.push(Frame {
            input: f.input.clone(),
            fuel: f.fuel.clone(),
            output: f.output.clone(),
            burn_left: f.burn_left,
            progress: f.progress,
            xp: f.xp,
        });
    }
    trace
}

struct LegacySmeltFixtureGuard {
    saved_cooking: CookingRecipes,
    saved_packs: Vec<Datapack>,
}

impl LegacySmeltFixtureGuard {
    fn enter() -> Self {
        let saved_cooking = std::mem::take(
            &mut datapack_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cooking,
        );
        let saved_packs = std::mem::take(&mut *packs().lock().unwrap_or_else(|e| e.into_inner()));
        CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        Self {
            saved_cooking,
            saved_packs,
        }
    }
}

impl std::ops::Drop for LegacySmeltFixtureGuard {
    fn drop(&mut self) {
        datapack_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cooking = std::mem::take(&mut self.saved_cooking);
        *packs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.saved_packs);
        CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn cached_tick_matches_v237_with_input_output_recipe_and_tag_changes() {
    if !crate::block_behaviour_facts_test_ready() {
        return;
    }
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _world_guard = world_guard();

    let _legacy_guard = LegacySmeltFixtureGuard::enter();
    for scenario in 0..3 {
        let expected = run(scenario, reference_tick);
        let actual = run(scenario, furnace_tick);
        assert_eq!(actual, expected, "scenario {scenario}");
        let produced: Vec<usize> = actual
            .windows(2)
            .enumerate()
            .filter_map(|(i, w)| (w[1].output.1 > w[0].output.1).then_some(i + 1))
            .collect();
        if scenario == 0 {
            // Consecutive smelts are one cook time apart: 200 game ticks.
            assert_eq!(produced, vec![249, 449, 649]);
            let last = actual.last().unwrap();
            assert_eq!(
                last.output,
                (name_to_item("iron_ingot").unwrap(), 3, Vec::new())
            );
            assert_eq!(last.input.1, 0);
            assert_eq!(last.fuel.1, 0);
        }
        if scenario == 2 {
            assert_eq!(
                actual[299].output,
                (name_to_item("gold_ingot").unwrap(), 2, Vec::new())
            );
            assert_eq!(
                actual[699].output,
                (name_to_item("iron_ingot").unwrap(), 1, Vec::new())
            );
        }
    }
    unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, e| !matches!(e, BlockEntity::Furnace(_)));
    json_smelts().lock().unwrap_or_else(|e| e.into_inner()).clear();
    item_tags().lock().unwrap_or_else(|e| e.into_inner()).remove("test:smelt");
    test_region_warm_remove(&(0, 0));
}

#[test]
fn fuel_miss_does_not_delay_valid_fuel() {
    if !crate::block_behaviour_facts_test_ready() {
        return;
    }
    let mut cache = CachedLookup::default();
    let diamond = name_to_item("diamond").unwrap();
    let coal = name_to_item("coal").unwrap();
    assert_eq!(cache.get_or_compute(diamond, || fuel_ticks(diamond)), 0);
    assert_eq!(
        cache.get_or_compute(coal, || fuel_ticks(coal)),
        server_ticks(1600) as i32
    );
}

#[test]
fn nether_furnace_ticks_and_keeps_its_dimension_key() {
    if !crate::block_behaviour_facts_test_ready() {
        return;
    }
    let _world_guard = world_guard();
    let dim = DimId::Nether;
    let pos = (dim, 0, 70, 0);
    let input = name_to_item("raw_iron").unwrap();
    let coal = name_to_item("coal").unwrap();
    test_region_warm_insert((0, 0));
    {
        let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
        store.retain(|_, e| !matches!(e, BlockEntity::Furnace(_)));
        let mut furnace = new_furnace();
        furnace.input = (input, 1, Vec::new());
        furnace.fuel = (coal, 1, Vec::new());
        store.insert_furnace(pos, furnace);
    }
    wake_furnace_at(dim, 0, 70, 0);

    furnace_tick();

    let guard = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
    let furnace = guard.furnace(pos).unwrap();
    assert_eq!(furnace.progress, 1);
    assert_eq!(furnace.output, (0, 0, Vec::new()));
    assert!(guard.furnace(ow_block((0, 70, 0))).is_none());
    drop(guard);
    unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, e| !matches!(e, BlockEntity::Furnace(_)));
    furnace_due_queue()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    super::test_region_warm_remove(&(0, 0));
}

/// The cache is keyed on the content revision, so a datapack reload must make it
/// re-resolve. Without the revision in the key a reloaded recipe would keep
/// returning the pre-reload answer forever, which is why the loader bumps it on
/// its single exit.
#[test]
fn a_content_reload_invalidates_cached_smelting() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    let _legacy_guard = LegacySmeltFixtureGuard::enter();
    // `Ingr` is not Clone, so the pack recipe is appended and then truncated off
    // rather than saved and restored.
    let len_before = json_smelts().lock().unwrap_or_else(|e| e.into_inner()).len();
    let item = name_to_item("oak_log").expect("oak_log must exist");
    let mut cache: CachedLookup<(i64, u64), Option<(i64, u8)>> = CachedLookup::default();

    let rev = content_revision();
    let builtin = cache.get_or_compute((item, rev), || smelt_out(item));
    assert_eq!(
        builtin,
        smelt_result(item).map(|o| (o, 1)),
        "with no matching pack recipe the builtin answer must come through"
    );

    // A pack now overrides the recipe, but nothing has announced a reload yet.
    json_smelts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((Ingr::Item(item), 42, 3, 0.5));
    assert_eq!(
        cache.get_or_compute((item, rev), || smelt_out(item)),
        builtin,
        "the cache must not second-guess content that has not been reloaded"
    );

    // A reload is what bumps the revision, and that must invalidate the entry.
    CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
    assert_eq!(
        cache.get_or_compute((item, content_revision()), || smelt_out(item)),
        Some((42, 3)),
        "a new revision must re-resolve the recipe"
    );

    json_smelts().lock().unwrap_or_else(|e| e.into_inner()).truncate(len_before);
    CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
}

/// Pins the mechanism this change is for. The end-to-end fixtures define no
/// datapack recipes, so they cannot show this cost; this measures it directly.
/// Run with --nocapture to see the numbers. A one-entry cache measured x1.00 here,
/// which is why the cache holds several entries now.
#[test]
fn cached_smelting_beats_rescanning_datapack_recipes() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();

    let _legacy_guard = LegacySmeltFixtureGuard::enter();
    let len_before = json_smelts().lock().unwrap_or_else(|e| e.into_inner()).len();
    // Recipes that match nothing under test, so every scan runs to the end.
    for i in 0..40i64 {
        json_smelts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((Ingr::Item(900_000 + i), 42, 1, 0.0));
    }
    let names = ["oak_log", "raw_iron", "sand", "cobblestone", "raw_gold"];
    let items: Vec<i64> = (0..400i64)
        .filter_map(|i| name_to_item(names[i as usize % 5]))
        .collect();
    let rev = content_revision();

    let t0 = std::time::Instant::now();
    let mut uncached_sum = 0i64;
    for _ in 0..1000 {
        for it in &items {
            if let Some((o, _)) = smelt_out(*it) {
                uncached_sum += o
            }
        }
    }
    let uncached = t0.elapsed();

    let mut cache: CachedLookup<(i64, u64), Option<(i64, u8)>> = CachedLookup::default();
    let t1 = std::time::Instant::now();
    let mut cached_sum = 0i64;
    for _ in 0..1000 {
        for it in &items {
            if let Some((o, _)) = cache.get_or_compute((*it, rev), || smelt_out(*it)) {
                cached_sum += o
            }
        }
    }
    let cached = t1.elapsed();

    json_smelts().lock().unwrap_or_else(|e| e.into_inner()).truncate(len_before);
    CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
    assert_eq!(
        uncached_sum, cached_sum,
        "the cache must not change the answer"
    );
    assert!(cached_sum > 0, "the measurement must do real work");
    let ratio = uncached.as_secs_f64() / cached.as_secs_f64().max(1e-9);
    println!(
        "SMELT_COST uncached={uncached:?} cached={cached:?} speedup=x{ratio:.1}          ({} items x 40 pack recipes x 1000 rounds)",
        items.len()
    );
    // The font bench refused x1.10 claims. This one is far larger than the noise
    // floor, so a floor is asserted rather than the raw ratio.
    assert!(
        ratio > 10.0,
        "the revision-keyed cache must avoid the rescan (x{ratio:.1})"
    );
}
