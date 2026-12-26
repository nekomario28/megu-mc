// Lane 3-FIX-13: shared Vanilla 1.21.1 survival parity rules for crops,
// fluids, fire, bubble columns, respawn anchors and nether portals.
//
// Spliced at the bottom of `world_mechanisms.rs`, which `main.rs` includes at
// the crate root, so these helpers read the live registry, world and tick
// seams directly.

// ---------- crops ----------

/// `CropBlock.getGrowthSpeed`: the diagonal same-crop sample. Kept next to the
/// other crop math so `crop_random_tick` can pass the four diagonal cells into
/// the species evaluator without repeating the halving rule.
pub(crate) fn crop_has_same_diagonal(
    same_crop: impl Fn(i32, i32) -> bool,
) -> bool {
    same_crop(-1, -1) || same_crop(1, -1) || same_crop(-1, 1) || same_crop(1, 1)
}

// ---------- fluids ----------

/// `FlowingFluid.getNewLiquid` for a non-source cell of `kind`.
///
/// Reads the four horizontal neighbours plus the cell above, exactly like the
/// Java rule: sources/amounts come from the same fluid, waterlogged water hosts
/// count as water sources for water, `canConvertToSource` promotes a cell with
/// two source neighbours and a solid/source support below, and an incoming
/// column from above forces the falling level 8.
pub(crate) fn recompute_fluid_flowing_level(
    reg: &BReg,
    kind: flowing_fluid::Kind,
    drop_off: u32,
    source_conversion: bool,
    x: i32,
    y: i32,
    z: i32,
    read_block: impl Fn(i32, i32, i32) -> u32,
) -> Option<u32> {
    let name = match kind {
        flowing_fluid::Kind::Water => "minecraft:water",
        flowing_fluid::Kind::Lava => "minecraft:lava",
    };
    let is_water = kind == flowing_fluid::Kind::Water;
    let mut max_amount = 0u32;
    let mut sources = 0u8;
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let nst = read_block(x + dx, y, z + dz);
        let neighbour = fluid_cell_level(reg, nst, name)
            .map(|level| (level, level == 0))
            .or_else(|| (is_water && waterlogged_source(nst)).then_some((0, true)));
        let Some((level, source)) = neighbour else {
            continue;
        };
        let amount = if level == 0 || level >= 8 {
            8
        } else {
            8 - level
        };
        max_amount = max_amount.max(amount);
        if source {
            sources += 1;
        }
    }
    if source_conversion && sources >= 2 {
        let below = read_block(x, y - 1, z);
        let below_source = fluid_cell_level(reg, below, name) == Some(0)
            || (is_water && waterlogged_source(below));
        if reg.is_solid(below) || below_source {
            return Some(0);
        }
    }
    let above = read_block(x, y + 1, z);
    if fluid_cell_level(reg, above, name).is_some()
        || (is_water && waterlogged_source(above))
    {
        return Some(8);
    }
    let amount = max_amount.saturating_sub(drop_off);
    (amount > 0).then_some(8 - amount)
}

pub(crate) fn lava_recompute_flowing_level(
    reg: &BReg,
    ultra_warm: bool,
    x: i32,
    y: i32,
    z: i32,
    read_block: impl Fn(i32, i32, i32) -> u32,
) -> Option<u32> {
    recompute_fluid_flowing_level(
        reg,
        flowing_fluid::Kind::Lava,
        u32::from(flowing_fluid::lava_drop_off(ultra_warm)),
        source_conversion_enabled(flowing_fluid::Kind::Lava),
        x,
        y,
        z,
        read_block,
    )
}

/// The block level a sideways spread from `level` writes into an empty
/// neighbour, or `None` when the fluid is too thin to spread. Unlike the old
/// `lvl + drop_off`/`lvl >= 7` gate this treats a falling column (`level == 8`,
/// amount 8) as spread strength 7, so it spreads sideways onto a supporting
/// floor exactly like `FlowingFluid.spreadToSides`.
pub(crate) fn fluid_side_spread_level(level: u32, drop_off: u32) -> Option<u32> {
    let amount = if level == 0 || level >= 8 {
        8
    } else {
        8 - level
    };
    let new_amount = amount.checked_sub(drop_off)?;
    (new_amount > 0).then_some(8 - new_amount)
}

/// `LavaFluid.getSpreadDelay`'s height comparison: a non-falling lava step whose
/// amount grew raises its own height and quadruples its next delay unless
/// `nextInt(4) == 0`.
pub(crate) fn lava_height_rises(old_level: u32, new_level: u32) -> bool {
    let falling = |level: u32| level >= 8;
    if falling(old_level) || falling(new_level) {
        return false;
    }
    let amount = |level: u32| if level == 0 { 8 } else { 8 - level };
    amount(new_level) > amount(old_level)
}

/// Record one live lava tick's result, applying the 4x rising-lava delay to the
/// legacy lava queue's backoff map. The random draw happens only when the cell
/// actually rose, matching `LavaFluid.getSpreadDelay`'s short-circuit.
pub(crate) fn lava_sched_result(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    did_work: bool,
    rising: bool,
) {
    let ultra_warm = dim_ultrawarm(dim);
    let base = u64::from(flowing_fluid::lava_tick_delay(ultra_warm));
    let period = server_ticks(base);
    let delay_gt = flowing_fluid::fluid_spread_delay(
        flowing_fluid::Kind::Lava,
        ultra_warm,
        rising && did_work,
        || world_rng::next_below(4),
    );
    let invocations = (delay_gt / base).max(1);
    if did_work && rising && invocations > 1 {
        let now = TICK_IDX.load(Ordering::Relaxed);
        let due = now.saturating_add(invocations.saturating_mul(period));
        backoff()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((dim, x, y, z), (due, 0));
        return;
    }
    sched_result_dim(dim, x, y, z, did_work);
}

/// Outcome of one shared fluid-cell step. The caller owns the queue loop and
/// only needs to know whether the cell should come back on a later invocation.
pub(crate) enum FluidStepOutcome {
    /// The cell is no longer fluid (or decayed to air); its index entry is
    /// already dropped and it must not be re-queued.
    Removed,
    /// Lava solidified on contact; the result was recorded and it must not be
    /// re-queued.
    Settled,
    /// The visit finished; re-queue the cell for its next due time.
    Requeue,
}

/// Shared Vanilla 1.21.1 water-cell tick for every dimension. The Overworld and
/// per-dimension tickers both drain their own queues and delegate the whole
/// `FlowingFluid.tick` cell body here, so the two copies can never drift.
pub(crate) fn step_water_cell(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32) -> FluidStepOutcome {
    let solid_for = |lava: u32| {
        let name = if fluid_cell_level(reg, lava, "minecraft:lava") == Some(0) {
            "minecraft:obsidian"
        } else {
            "minecraft:cobblestone"
        };
        block_state_named(reg, name)
    };
    let read = |bx: i32, by: i32, bz: i32| block_at_dim(dim, bx, by, bz);
    let st = block_at_dim(dim, x, y, z);
    let Some(mut lvl) = fluid_cell_level(reg, st, "minecraft:water") else {
        unregister_fluid_cell(dim, flowing_fluid::Kind::Water, x, y, z);
        return FluidStepOutcome::Removed;
    };
    if lvl > 0 {
        match recompute_fluid_flowing_level(
            reg,
            flowing_fluid::Kind::Water,
            1,
            source_conversion_enabled(flowing_fluid::Kind::Water),
            x,
            y,
            z,
            read,
        ) {
            None => {
                set_block_dim(dim, x, y, z, 0);
                note_block_update_dim(dim, x, y, z, 0);
                unregister_fluid_cell(dim, flowing_fluid::Kind::Water, x, y, z);
                return FluidStepOutcome::Removed;
            }
            Some(next_lvl) if next_lvl != lvl => {
                let weakening = (lvl >= 8 && next_lvl > 0) || (lvl < 8 && next_lvl > lvl);
                if let Some(nst) = fluid_cell_state(reg, "minecraft:water", next_lvl) {
                    set_block_dim(dim, x, y, z, nst);
                    note_block_update_dim(dim, x, y, z, nst);
                }
                sched_result_dim(dim, x, y, z, true);
                if weakening {
                    return FluidStepOutcome::Requeue;
                }
                lvl = next_lvl;
            }
            Some(_) => {}
        }
    }
    let below = block_at_dim(dim, x, y - 1, z);
    if fluid_cell_level(reg, below, "minecraft:lava").is_some() {
        if let Some(st) = solid_for(below) {
            set_block_dim(dim, x, y - 1, z, st);
            note_block_update_dim(dim, x, y - 1, z, st);
        }
        sched_result_dim(dim, x, y, z, true);
        return FluidStepOutcome::Requeue;
    }
    if water_intoable(below) {
        // Falls downward as the level-8 falling water sheet.
        wash_away_dim(dim, x, y - 1, z);
        if let Some(falling) = fluid_cell_state(reg, "minecraft:water", 8) {
            set_block_dim(dim, x, y - 1, z, falling);
            note_block_update_dim(dim, x, y - 1, z, falling);
        }
        sched_result_dim(dim, x, y, z, true);
        return FluidStepOutcome::Requeue;
    }
    if lvl > 0 && fluid_cell_level(reg, below, "minecraft:water").is_some() {
        // Vanilla `FlowingFluid.spread`: flowing water over a drop/water hole
        // pours straight down instead of spreading horizontally past the step-down.
        sched_result_dim(dim, x, y, z, false);
        return FluidStepOutcome::Requeue;
    }
    let Some(next_lvl) = fluid_side_spread_level(lvl, 1) else {
        sched_result_dim(dim, x, y, z, false);
        return FluidStepOutcome::Requeue;
    };
    let read_dim = |bx: i32, by: i32, bz: i32| block_at_dim(dim, bx, by, bz);
    let dir_mask = fluid_spread_dir_mask(reg, "minecraft:water", x, y, z, 4, &read_dim);
    let mut spread = false;
    for (idx, (dx, dz)) in [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().enumerate() {
        let cst = block_at_dim(dim, x + dx, y, z + dz);
        if fluid_cell_level(reg, cst, "minecraft:lava").is_some() {
            // Water flowing into lava: source -> obsidian, flowing -> cobble.
            if let Some(st) = solid_for(cst) {
                set_block_dim(dim, x + dx, y, z + dz, st);
                note_block_update_dim(dim, x + dx, y, z + dz, st);
            }
            spread = true;
            continue;
        }
        if (dir_mask & (1 << idx)) == 0 {
            continue;
        }
        if water_intoable(cst) {
            wash_away_dim(dim, x + dx, y, z + dz);
            if let Some(nst) = fluid_cell_state(reg, "minecraft:water", next_lvl) {
                set_block_dim(dim, x + dx, y, z + dz, nst);
                note_block_update_dim(dim, x + dx, y, z + dz, nst);
            }
            spread = true;
        }
    }
    sched_result_dim(dim, x, y, z, spread);
    FluidStepOutcome::Requeue
}

/// Shared Vanilla 1.21.1 lava-cell tick for every dimension. Both the
/// Overworld and per-dimension lava tickers call this exact function; only the
/// queue/dimension cadence lives in the caller.
pub(crate) fn step_lava_cell(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32) -> FluidStepOutcome {
    let st = block_at_dim(dim, x, y, z);
    let Some(mut lvl) = fluid_cell_level(reg, st, "minecraft:lava") else {
        unregister_fluid_cell(dim, flowing_fluid::Kind::Lava, x, y, z);
        return FluidStepOutcome::Removed;
    };
    if solidify_liquid_target_dim(dim, x, y, z, lvl) {
        lava_sched_result(dim, x, y, z, true, false);
        return FluidStepOutcome::Settled;
    }
    let mut self_rising = false;
    let ultra_warm = dim_ultrawarm(dim);
    let drop_off = u32::from(flowing_fluid::lava_drop_off(ultra_warm));
    if lvl > 0 {
        let read = |bx: i32, by: i32, bz: i32| block_at_dim(dim, bx, by, bz);
        match lava_recompute_flowing_level(reg, ultra_warm, x, y, z, read) {
            None => {
                set_block_dim(dim, x, y, z, 0);
                note_block_update_dim(dim, x, y, z, 0);
                unregister_fluid_cell(dim, flowing_fluid::Kind::Lava, x, y, z);
                return FluidStepOutcome::Removed;
            }
            Some(next_lvl) if next_lvl != lvl => {
                let weakening = (lvl >= 8 && next_lvl > 0) || (lvl < 8 && next_lvl > lvl);
                self_rising = lava_height_rises(lvl, next_lvl);
                if let Some(nst) = fluid_cell_state(reg, "minecraft:lava", next_lvl) {
                    set_block_dim(dim, x, y, z, nst);
                    note_block_update_dim(dim, x, y, z, nst);
                }
                if weakening {
                    lava_sched_result(dim, x, y, z, true, self_rising);
                    return FluidStepOutcome::Requeue;
                }
                lvl = next_lvl;
            }
            Some(_) => {}
        }
    }
    let below = block_at_dim(dim, x, y - 1, z);
    if fluid_cell_level(reg, below, "minecraft:water").is_some() {
        // Vanilla `LavaFluid.spreadTo(Direction.DOWN)`: lava flowing down onto
        // a water `LiquidBlock` converts the water block into `minecraft:stone`.
        if let Some(stone) = block_state_named(reg, "minecraft:stone") {
            set_block_dim(dim, x, y - 1, z, stone);
            note_block_update_dim(dim, x, y - 1, z, stone);
        }
        lava_sched_result(dim, x, y, z, true, self_rising);
        return FluidStepOutcome::Requeue;
    }
    if water_intoable(below) {
        if !solidify_liquid_target_dim(dim, x, y - 1, z, 8) {
            wash_away_dim(dim, x, y - 1, z);
            if let Some(falling) = fluid_cell_state(reg, "minecraft:lava", 8) {
                set_block_dim(dim, x, y - 1, z, falling);
                note_block_update_dim(dim, x, y - 1, z, falling);
            }
        }
        lava_sched_result(dim, x, y, z, true, self_rising);
        return FluidStepOutcome::Requeue;
    }
    if lvl > 0 && fluid_cell_level(reg, below, "minecraft:lava").is_some() {
        lava_sched_result(dim, x, y, z, self_rising, self_rising);
        return FluidStepOutcome::Requeue;
    }
    let Some(next_lvl) = fluid_side_spread_level(lvl, drop_off) else {
        lava_sched_result(dim, x, y, z, self_rising, self_rising);
        return FluidStepOutcome::Requeue;
    };
    let read_dim = |bx: i32, by: i32, bz: i32| block_at_dim(dim, bx, by, bz);
    let dir_mask = fluid_spread_dir_mask(
        reg,
        "minecraft:lava",
        x,
        y,
        z,
        flowing_fluid::lava_slope_find_distance(ultra_warm),
        &read_dim,
    );
    let mut spread = false;
    for (idx, (dx, dz)) in [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().enumerate() {
        if (dir_mask & (1 << idx)) == 0 {
            continue;
        }
        if water_intoable(block_at_dim(dim, x + dx, y, z + dz)) {
            if !solidify_liquid_target_dim(dim, x + dx, y, z + dz, next_lvl) {
                wash_away_dim(dim, x + dx, y, z + dz);
                if let Some(nst) = fluid_cell_state(reg, "minecraft:lava", next_lvl) {
                    set_block_dim(dim, x + dx, y, z + dz, nst);
                    note_block_update_dim(dim, x + dx, y, z + dz, nst);
                }
            }
            spread = true;
        }
    }
    lava_sched_result(dim, x, y, z, spread || self_rising, self_rising);
    FluidStepOutcome::Requeue
}

/// `LiquidBlock.POSSIBLE_FLOW_DIRECTIONS` is
/// `[DOWN, SOUTH, NORTH, EAST, WEST]` and `shouldSpreadLiquid` reads
/// `pos.relative(direction.getOpposite())`, so the cells it visits in order are
/// UP, NORTH, SOUTH, WEST, EAST. The first liquid/ice hit wins.
const SHOULD_SPREAD_LIQUID_DIRECTIONS: [(i32, i32, i32); 5] = [
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// `FluidState.is(FluidTags.WATER)`: source water, flowing water, waterlogged
/// hosts and the always-water plants (`kelp`, `seagrass`, `bubble_column`).
pub(crate) fn fluid_state_is_water(reg: &BReg, st: u32) -> bool {
    matches!(
        reg.fluid_name(st),
        "minecraft:water" | "minecraft:flowing_water"
    )
}

/// One pass of `LiquidBlock.shouldSpreadLiquid`'s lava arm: returns the solid
/// block the lava cell turns into, or `None` when it stays lava.
pub(crate) fn liquid_contact_reaction_at(
    reg: &BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    is_source: bool,
) -> Option<&'static str> {
    let soul_soil_below =
        reg.name_of(block_at_dim(dim, x, y - 1, z)) == "minecraft:soul_soil";
    for (dx, dy, dz) in SHOULD_SPREAD_LIQUID_DIRECTIONS {
        let neighbour = block_at_dim(dim, x + dx, y + dy, z + dz);
        if is_water_cell(reg, neighbour) {
            return Some(if is_source {
                "minecraft:obsidian"
            } else {
                "minecraft:cobblestone"
            });
        }
        if soul_soil_below && reg.name_of(neighbour) == "minecraft:blue_ice" {
            return Some("minecraft:basalt");
        }
    }
    None
}

/// Apply `LiquidBlock.shouldSpreadLiquid` to a work cell that is about to hold
/// lava at `lava_lvl` (the legacy ticker's pre-write solidification hook).
pub(crate) fn solidify_liquid_target_dim(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    lava_lvl: u32,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let Some(name) = liquid_contact_reaction_at(reg, dim, x, y, z, lava_lvl == 0) else {
        return false;
    };
    let Some(state) = block_state_named(reg, name) else {
        return false;
    };
    set_block_dim(dim, x, y, z, state);
    note_block_update_dim(dim, x, y, z, state);
    true
}

/// `LiquidBlock.shouldSpreadLiquid` on an already-written lava cell: returns
/// `true` when the fluid may still spread, `false` when it solidified into
/// obsidian, cobblestone or basalt.
pub(crate) fn liquid_should_spread_and_apply(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let Some(reg) = breg() else {
        return true;
    };
    let state = block_at_dim(dim, x, y, z);
    let Some(level) = fluid_cell_level(reg, state, "minecraft:lava") else {
        return true;
    };
    let Some(name) = liquid_contact_reaction_at(reg, dim, x, y, z, level == 0) else {
        return true;
    };
    if let Some(target) = block_state_named(reg, name) {
        set_block_dim(dim, x, y, z, target);
        note_block_update_dim(dim, x, y, z, target);
    }
    false
}

// ---------- fire ----------

const FIRE_DIRECTIONS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

fn fire_state_age(reg: &BReg, state: u32) -> u8 {
    reg.get_prop(state, "age")
        .and_then(|age| age.parse().ok())
        .unwrap_or(0)
}

fn fire_next_float() -> f32 {
    ((world_rng::next_u64() >> 40) as f32) / (1u32 << 24) as f32
}

/// `FireBlock.tick`'s rain-extinguish roll:
/// `random.nextFloat() < 0.2F + age * 0.03F`.
pub(crate) fn fire_rain_extinguishes(age: u8, roll: f32) -> bool {
    roll < 0.2 + f32::from(age) * 0.03
}

/// `FireBlock.tick`'s age step: `Math.min(15, age + nextInt(3) / 2)`.
pub(crate) fn fire_age_increment(age: u8, next_int_3: u32) -> u8 {
    (u16::from(age) + (next_int_3 / 2) as u16).min(15) as u8
}

/// `checkBurnOut` and spread's child fire age:
/// `Math.min(15, age + nextInt(5) / 4)`.
pub(crate) fn fire_child_age(age: u8, next_int_5: u32) -> u8 {
    (u16::from(age) + (next_int_5 / 4) as u16).min(15) as u8
}

/// `FireBlock.isNearRain`: the cell itself plus its four horizontal cardinal
/// neighbours (`west`, `east`, `north`, `south`).
pub(crate) fn fire_is_near_rain_with(
    x: i32,
    y: i32,
    z: i32,
    mut raining_at: impl FnMut(i32, i32, i32) -> bool,
) -> bool {
    raining_at(x, y, z)
        || raining_at(x - 1, y, z)
        || raining_at(x + 1, y, z)
        || raining_at(x, y, z - 1)
        || raining_at(x, y, z + 1)
}

fn fire_is_near_rain(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    fire_is_near_rain_with(x, y, z, |px, py, pz| {
        precipitation_rain_at(dim, px, py, pz)
    })
}

fn fire_level_is_raining(dim: DimId) -> bool {
    dim.has_skylight() && RAINING.load(Ordering::Relaxed) != 0
}

/// `FireBlock.getIgniteOdds(BlockState)` from the pinned behaviour facts;
/// waterlogged hosts never ignite.
pub(crate) fn fire_ignite_odds(reg: &BReg, state: u32) -> u32 {
    if reg.get_prop(state, "waterlogged").as_deref() == Some("true") {
        return 0;
    }
    crate::block_registry::block_behaviour_facts()
        .and_then(|facts| facts.fire_odds(reg.name_of(state)))
        .map_or(0, |(ignite, _)| u32::from(ignite))
}

/// `FireBlock.getBurnOdds(BlockState)` from the pinned behaviour facts;
/// waterlogged hosts never burn.
pub(crate) fn fire_burn_odds(reg: &BReg, state: u32) -> u32 {
    if reg.get_prop(state, "waterlogged").as_deref() == Some("true") {
        return 0;
    }
    crate::block_registry::block_behaviour_facts()
        .and_then(|facts| facts.fire_odds(reg.name_of(state)))
        .map_or(0, |(_, burn)| u32::from(burn))
}

fn fire_can_burn(reg: &BReg, state: u32) -> bool {
    fire_ignite_odds(reg, state) > 0
}

fn fire_is_valid_location(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32) -> bool {
    FIRE_DIRECTIONS.into_iter().any(|(dx, dy, dz)| {
        fire_can_burn(reg, block_at_dim(dim, x + dx, y + dy, z + dz))
    })
}

fn dimension_infiniburn_tag(dim: DimId) -> String {
    if let Some(spec) = worldgen::dimension_spec(dim) {
        return spec.infiniburn;
    }
    let facts = worldgen::dimension_facts(dim);
    let (key, fallback) = if facts.has_skylight {
        ("minecraft:overworld", "minecraft:infiniburn_overworld")
    } else if facts.has_ceiling {
        ("minecraft:the_nether", "minecraft:infiniburn_nether")
    } else {
        ("minecraft:the_end", "minecraft:infiniburn_end")
    };
    worldgen::Gen::dp_resource("dimension_type", key, "json")
        .and_then(|bytes| jparse(&bytes))
        .and_then(|doc| {
            doc.get("infiniburn")
                .map(|value| value.str().to_owned())
        })
        .filter(|tag| !tag.is_empty())
        .unwrap_or_else(|| format!("#{fallback}"))
}

/// `BlockState.is(level.dimensionType().infiniburn())`.
pub(crate) fn fire_block_in_infiniburn(reg: &BReg, dim: DimId, state: u32) -> bool {
    let tag = dimension_infiniburn_tag(dim);
    let tag = tag.strip_prefix('#').unwrap_or(&tag);
    reg.in_tag(state, tag)
}

fn fire_state_with_age(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32, age: u8) -> u32 {
    let below = block_at_dim(dim, x, y - 1, z);
    if reg.in_tag(below, "minecraft:soul_fire_base_blocks") {
        return reg.state_of("minecraft:soul_fire", None);
    }
    let base = reg.state_of("minecraft:fire", None);
    reg.with_prop(base, "age", &age.to_string())
}

fn fire_write(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32, state: u32) {
    if block_at_dim(dim, x, y, z) == state {
        return;
    }
    set_block_dim(dim, x, y, z, state);
    note_block_update_dim(dim, x, y, z, state);
    if matches!(
        reg.name_of(state),
        "minecraft:fire" | "minecraft:soul_fire"
    ) {
        let _ = try_ignite_nether_portal(reg, dim, x, y, z);
    }
}

fn fire_prime_tnt(dim: DimId, x: i32, y: i32, z: i32) {
    let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    primed()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Primed {
            eid,
            x: f64::from(x) + 0.5,
            y: f64::from(y),
            z: f64::from(z) + 0.5,
            left: server_ticks(TNT_FUSE_GT) as i32,
        });
    set_entity_dim(eid, dim);
    play_world_sound(
        dim,
        "entity.tnt.primed",
        SOUND_SOURCE_BLOCKS,
        f64::from(x) + 0.5,
        f64::from(y),
        f64::from(z) + 0.5,
        1.0,
        1.0,
    );
    emit_game_event(dim, "prime_fuse", x, y, z);
}

/// `FireBlock.checkBurnOut`: the outer burn roll always consumes one
/// `nextInt(bound)` draw; on a hit the inner `nextInt(age + 10) < 5` gate keeps
/// the cell burning unless it is raining at the target, otherwise the cell is
/// removed. A destroyed TNT block primes a `PrimedTnt` entity.
#[allow(clippy::too_many_arguments)]
fn fire_check_burn_out(
    reg: &BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    bound: u32,
    fire_age: u8,
) {
    let target = block_at_dim(dim, x, y, z);
    let burn = fire_burn_odds(reg, target);
    if world_rng::next_below(bound) >= burn {
        return;
    }
    let keep = world_rng::next_below(u32::from(fire_age) + 10) < 5
        && !precipitation_rain_at(dim, x, y, z);
    if keep {
        let new_age = fire_child_age(fire_age, world_rng::next_below(5));
        let state = fire_state_with_age(reg, dim, x, y, z, new_age);
        fire_write(reg, dim, x, y, z, state);
    } else {
        fire_write(reg, dim, x, y, z, 0);
    }
    if reg.name_of(target) == "minecraft:tnt" {
        fire_prime_tnt(dim, x, y, z);
    }
}

/// `cond` for the spread loop's chance: integer division, halved in
/// `INCREASED_FIRE_BURNOUT` biomes.
pub(crate) fn fire_spread_chance(
    odds: u32,
    difficulty: u32,
    age: u8,
    increased_burnout: bool,
) -> u32 {
    let chance = (odds + 40 + difficulty * 7) / (u32::from(age) + 30);
    if increased_burnout {
        chance / 2
    } else {
        chance
    }
}

/// The spread loop's exact skip polarity: `nextInt(limit) > chance` skips,
/// `chance <= 0` skips and a raining target skips; equality places fire.
pub(crate) fn fire_spread_places(chance: u32, roll: u32, near_rain: bool) -> bool {
    !(chance == 0 || roll > chance || near_rain)
}

fn fire_position_ignite_odds(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32) -> u32 {
    if !reg.is_air(block_at_dim(dim, x, y, z)) {
        return 0;
    }
    let mut max_odds = 0u32;
    for (dx, dy, dz) in FIRE_DIRECTIONS {
        max_odds = max_odds.max(fire_ignite_odds(
            reg,
            block_at_dim(dim, x + dx, y + dy, z + dz),
        ));
    }
    max_odds
}

/// Test installer for the scheduled-only fire callback used by the existing
/// live random-tick fixtures: drives `FireBlock.tick` through its scheduled
/// entry point instead of the retired random-tick arm.
#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn fire_tick_until(
    reg: &BReg,
    x: i32,
    y: i32,
    z: i32,
    cap: usize,
    done: impl Fn() -> bool,
) -> bool {
    for _ in 0..cap {
        let st = block_at_dim(DimId::Overworld, x, y, z);
        if reg.name_of(st) == "minecraft:fire" {
            fire_scheduled_tick(reg, DimId::Overworld, x, y, z, st);
        }
        if done() {
            return true;
        }
    }
    false
}

fn biome_increased_fire_burnout(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    worldgen::biome_name_at_dim_lockfree(dim, x, y, z)
        .is_some_and(|biome| biome_tag_contains("increased_fire_burnout", &biome))
}

/// Authentic `FireBlock.tick`, run only from the `30 + nextInt(10)` scheduled
/// callback (never random ticks). The timer re-arms before the gamerule gate so
/// toggling `doFireTick` wakes existing fire, then the fire survives/rain/age,
/// burnout and 3x4x4 spread passes run in vanilla order.
pub(crate) fn fire_scheduled_tick(
    reg: &BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) {
    let delay = u64::from(30 + world_rng::next_below(10));
    // Schedule the canonical FireBlock identity: Megu's ScheduledTicks keys on
    // (pos, block-state id), while vanilla keys on the Block identity, so an
    // age/property rewrite must not leave a second pending fire timer.
    schedule_block_tick_gt(dim, x, y, z, reg.state_of("minecraft:fire", None), delay);
    if GR_DO_FIRE_TICK.load(Ordering::Relaxed) == 0 {
        return;
    }
    let can_survive = {
        let below = block_at_dim(dim, x, y - 1, z);
        reg.is_face_sturdy(below, 1, Support::Full)
            || fire_is_valid_location(reg, dim, x, y, z)
    };
    if !can_survive {
        fire_write(reg, dim, x, y, z, 0);
    }
    let below = block_at_dim(dim, x, y - 1, z);
    let infiniburn = fire_block_in_infiniburn(reg, dim, below);
    let age = fire_state_age(reg, st);
    if !infiniburn
        && fire_level_is_raining(dim)
        && fire_is_near_rain(dim, x, y, z)
        && fire_rain_extinguishes(age, fire_next_float())
    {
        fire_write(reg, dim, x, y, z, 0);
        return;
    }
    let new_age = fire_age_increment(age, world_rng::next_below(3));
    if new_age != age {
        let aged = reg.with_prop(st, "age", &new_age.to_string());
        fire_write(reg, dim, x, y, z, aged);
    }
    if !infiniburn {
        if !fire_is_valid_location(reg, dim, x, y, z) {
            let below = block_at_dim(dim, x, y - 1, z);
            if !reg.is_face_sturdy(below, 1, Support::Full) || age > 3 {
                fire_write(reg, dim, x, y, z, 0);
            }
            return;
        }
        if age == 15 && world_rng::next_below(4) == 0 && !fire_can_burn(reg, below) {
            fire_write(reg, dim, x, y, z, 0);
            return;
        }
    }
    let increased = biome_increased_fire_burnout(dim, x, y, z);
    let offset = if increased { 50u32 } else { 0 };
    let horizontal_bound = 300 - offset;
    let vertical_bound = 250 - offset;
    fire_check_burn_out(reg, dim, x + 1, y, z, horizontal_bound, age);
    fire_check_burn_out(reg, dim, x - 1, y, z, horizontal_bound, age);
    fire_check_burn_out(reg, dim, x, y - 1, z, vertical_bound, age);
    fire_check_burn_out(reg, dim, x, y + 1, z, vertical_bound, age);
    fire_check_burn_out(reg, dim, x, y, z - 1, horizontal_bound, age);
    fire_check_burn_out(reg, dim, x, y, z + 1, horizontal_bound, age);
    let difficulty = u32::from(DIFFICULTY.load(Ordering::Relaxed));
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in -1..=4 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                let mut limit = 100u32;
                if dy > 1 {
                    limit += (dy as u32 - 1) * 100;
                }
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                let odds = fire_position_ignite_odds(reg, dim, nx, ny, nz);
                if odds == 0 {
                    continue;
                }
                let chance = fire_spread_chance(odds, difficulty, age, increased);
                if chance == 0 {
                    continue;
                }
                let roll = world_rng::next_below(limit);
                let near_rain = roll <= chance
                    && fire_level_is_raining(dim)
                    && fire_is_near_rain(dim, nx, ny, nz);
                if !fire_spread_places(chance, roll, near_rain) {
                    continue;
                }
                let new_age = fire_child_age(age, world_rng::next_below(5));
                let state = fire_state_with_age(reg, dim, nx, ny, nz, new_age);
                fire_write(reg, dim, nx, ny, nz, state);
            }
        }
    }
}

// ---------- bubble columns ----------

/// The exact Vanilla `Entity.onAboveBubbleCol` / `onInsideBubbleColumn`
/// velocity update. `onAboveBubbleCol` does not reset fall distance;
/// `onInsideBubbleColumn` does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BubbleColumnStep {
    pub next_vy: f64,
    pub reset_fall_distance: bool,
}

pub(crate) fn bubble_column_step(
    current_vy: f64,
    drag_down: bool,
    above_is_air: bool,
) -> BubbleColumnStep {
    let next_vy = if !current_vy.is_finite() {
        0.0
    } else {
        match (above_is_air, drag_down) {
            (true, true) => (current_vy - 0.03).max(-0.9),
            (true, false) => (current_vy + 0.1).min(1.8),
            (false, true) => (current_vy - 0.03).max(-0.3),
            (false, false) => (current_vy + 0.06).min(0.7),
        }
    };
    BubbleColumnStep {
        next_vy,
        reset_fall_distance: !above_is_air,
    }
}

/// `BubbleColumnBlock.entityInside`'s two inputs for the cell `(bx, by, bz)`:
/// `(drag_down, above_is_air)`, or `None` when the cell is not a bubble column.
pub(crate) fn bubble_column_rule(
    reg: &BReg,
    dim: DimId,
    bx: i32,
    by: i32,
    bz: i32,
) -> Option<(bool, bool)> {
    let state = block_at_loaded_dim(dim, bx, by, bz)?;
    if reg.name_of(state) != "minecraft:bubble_column" {
        return None;
    }
    let drag_down = reg.get_prop(state, "drag").as_deref() == Some("true");
    let above_is_air = block_at_loaded_dim(dim, bx, by + 1, bz)
        .is_none_or(|above| reg.is_air(above));
    Some((drag_down, above_is_air))
}

/// `dispatch_entity_inside_block`'s bubble-column arm: the block state never
/// changes, so this only resolves the shared rule and reports "no edit".
pub(crate) fn bubble_column_entity_inside_block(
    reg: &BReg,
    dim: DimId,
    bx: i32,
    by: i32,
    bz: i32,
) -> bool {
    let _ = bubble_column_rule(reg, dim, bx, by, bz);
    false
}

/// `BubbleColumnBlock.entityInside` for a mob, run every server tick from the
/// mob tick loop even when the mob is stationary.
pub(crate) fn tick_mob_bubble_column(mob: &Mob, reg: &BReg) {
    let (mx, my, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    let (bx, by, bz) = (mx.floor() as i32, my.floor() as i32, mz.floor() as i32);
    let Some((drag_down, above_is_air)) = bubble_column_rule(reg, mob.dim, bx, by, bz) else {
        return;
    };
    let current = mob.vel.lock().unwrap_or_else(|e| e.into_inner())[1];
    let step = bubble_column_step(current, drag_down, above_is_air);
    mob.vel.lock().unwrap_or_else(|e| e.into_inner())[1] = step.next_vy;
    if step.reset_fall_distance {
        mob_reset_fall_distance(mob.eid);
    }
}

static PLAYER_BUBBLE_VY: OnceLock<Mutex<EntityIntMap<f64>>> = OnceLock::new();

fn player_bubble_vy() -> &'static Mutex<EntityIntMap<f64>> {
    PLAYER_BUBBLE_VY.get_or_init(|| Mutex::new(EntityIntMap::default()))
}

/// `BubbleColumnBlock.entityInside` for a player, run every server tick from the
/// player environment pass so a stationary player inside a bubble column still
/// gets the Vanilla velocity, fall-distance reset and air refresh.
pub(crate) fn bubble_column_player_tick(c: &Client, reg: &BReg) {
    let eid = c.eid;
    let game_mode = *c.gm.lock().unwrap_or_else(|e| e.into_inner());
    if game_mode == 3 {
        player_bubble_vy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        return;
    }
    if *c.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
        return;
    }
    let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
    let (x, y, z, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let Some((drag_down, above_is_air)) = bubble_column_rule(reg, dim, bx, by, bz) else {
        player_bubble_vy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        return;
    };
    let current = player_bubble_vy()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .copied()
        .unwrap_or(0.0);
    let step = bubble_column_step(current, drag_down, above_is_air);
    player_bubble_vy()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid, step.next_vy);
    let (lx, _, lz) = *c.lastp.lock().unwrap_or_else(|e| e.into_inner());
    crate::landing::send_player_velocity(c, x - lx, step.next_vy, z - lz);
    let max_air = server_ticks(AIR_SUPPLY_GT) as i32;
    {
        let mut air = c.air.lock().unwrap_or_else(|e| e.into_inner());
        *air = (*air + 4).min(max_air);
    }
    if step.reset_fall_distance {
        *c.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = y;
        crate::landing::save_player_fall_state(eid, 0.0, y);
    }
}

// ---------- respawn anchor ----------

/// `RespawnAnchorBlock.isWaterThatWouldFlow`: a water source, or a flowing water
/// cell with amount >= 2 that has no water directly below it.
pub(crate) fn respawn_anchor_is_water_that_would_flow(
    reg: &BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    let state = block_at_dim(dim, x, y, z);
    if !is_water_cell(reg, state) {
        return false;
    }
    let (source, amount) = if let Some(level) = fluid_cell_level(reg, state, "minecraft:water") {
        (
            level == 0,
            if level == 0 || level >= 8 {
                8
            } else {
                8 - level
            },
        )
    } else if waterlogged_source(state) {
        (true, 8)
    } else {
        return false;
    };
    if source {
        return true;
    }
    if amount < 2 {
        return false;
    }
    !is_water_cell(reg, block_at_dim(dim, x, y - 1, z))
}

/// `RespawnAnchorBlock.explode`: remove the anchor first, then explode with
/// power 5, fire and the anchor cell's blast resistance overridden to water's
/// when water would flow into it, and emit the explode game event.
pub(crate) fn respawn_anchor_explode(dim: DimId, x: i32, y: i32, z: i32, power: f32) {
    let Some(reg) = breg() else {
        return;
    };
    set_block_dim(dim, x, y, z, 0);
    note_block_update_dim(dim, x, y, z, 0);
    let water_flows = [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)]
        .into_iter()
        .any(|(dx, dy, dz)| {
            respawn_anchor_is_water_that_would_flow(reg, dim, x + dx, y + dy, z + dz)
        });
    let flooded = water_flows || is_water_cell(reg, block_at_dim(dim, x, y + 1, z));
    let mut temporary_water = false;
    if flooded {
        if let Some(water) = block_state_named(reg, "minecraft:water") {
            set_block_dim(dim, x, y, z, water);
            note_block_update_dim(dim, x, y, z, water);
            temporary_water = true;
        }
    }
    let (ex, ey, ez) = (
        f64::from(x) + 0.5,
        f64::from(y) + 0.5,
        f64::from(z) + 0.5,
    );
    explode_level(
        &ExplosionSpec::new(
            dim,
            [ex, ey, ez],
            power,
            ExplosionInteraction::Block,
            DamageSource::new("bad_respawn_point"),
        )
        .with_fire(true),
    );
    if temporary_water && reg.name_of(block_at_dim(dim, x, y, z)) == "minecraft:water" {
        set_block_dim(dim, x, y, z, 0);
        note_block_update_dim(dim, x, y, z, 0);
    }
    emit_game_event(dim, "explode", x, y, z);
}

// ---------- nether portal ----------

/// `DimensionType.natural()`: the NetherPortalBlock.randomTick gate. Built-in
/// dimensions read the same dimension facts row; custom dimensions read their
/// registered spec.
pub(crate) fn dimension_is_natural(dim: DimId) -> bool {
    worldgen::dimension_spec(dim).map_or_else(|| worldgen::dim_bed_works(dim), |spec| spec.natural)
}

#[cfg(test)]
mod fluid_fire_parity_tests {
    use super::*;

    #[test]
    fn fire_pure_formulas_match_vanilla_1_21_1() {
        // Rain gate: 0.2F + age * 0.03F.
        assert!(fire_rain_extinguishes(0, 0.19));
        assert!(!fire_rain_extinguishes(0, 0.2));
        assert!(fire_rain_extinguishes(15, 0.649));
        assert!(!fire_rain_extinguishes(15, 0.65));

        // age increment: nextInt(3) / 2 -> 0,0,1; capped at 15.
        assert_eq!(fire_age_increment(3, 0), 3);
        assert_eq!(fire_age_increment(3, 1), 3);
        assert_eq!(fire_age_increment(3, 2), 4);
        assert_eq!(fire_age_increment(15, 2), 15);

        // child fire age: nextInt(5) / 4 -> 0,0,0,0,1; capped at 15.
        for roll in 0..4 {
            assert_eq!(fire_child_age(4, roll), 4);
        }
        assert_eq!(fire_child_age(4, 4), 5);
        assert_eq!(fire_child_age(15, 4), 15);

        // isNearRain visits the cell plus west/east/north/south.
        let mut seen = Vec::new();
        let hit = fire_is_near_rain_with(10, 70, 20, |x, y, z| {
            seen.push((x, y, z));
            false
        });
        assert!(!hit);
        assert_eq!(
            seen,
            vec![
                (10, 70, 20),
                (9, 70, 20),
                (11, 70, 20),
                (10, 70, 19),
                (10, 70, 21)
            ]
        );
        assert!(fire_is_near_rain_with(10, 70, 20, |x, y, z| {
            (x, y, z) == (10, 70, 21)
        }));

        // Spread chance integer division and INCREASED_FIRE_BURNOUT halving.
        assert_eq!(fire_spread_chance(5, 2, 0, false), (5 + 40 + 14) / 30);
        assert_eq!(fire_spread_chance(5, 2, 0, true), (5 + 40 + 14) / 30 / 2);
        // Exact polarity: nextInt(limit) > chance skips, equality sparks.
        assert!(fire_spread_places(1, 0, false));
        assert!(fire_spread_places(1, 1, false));
        assert!(!fire_spread_places(1, 2, false));
        assert!(!fire_spread_places(0, 0, false));
        assert!(!fire_spread_places(1, 0, true));

        // Bubble column caps and fall-distance split.
        let above_up = bubble_column_step(0.0, false, true);
        assert!((above_up.next_vy - 0.1).abs() < 1e-12);
        assert!(!above_up.reset_fall_distance);
        assert!((bubble_column_step(1.75, false, true).next_vy - 1.8).abs() < 1e-12);
        assert!((bubble_column_step(0.0, true, true).next_vy - (-0.03)).abs() < 1e-12);
        assert!((bubble_column_step(-0.89, true, true).next_vy - (-0.9)).abs() < 1e-12);
        let inside_up = bubble_column_step(0.0, false, false);
        assert!((inside_up.next_vy - 0.06).abs() < 1e-12);
        assert!(inside_up.reset_fall_distance);
        assert!((bubble_column_step(0.68, false, false).next_vy - 0.7).abs() < 1e-12);
        assert!((bubble_column_step(0.0, true, false).next_vy - (-0.03)).abs() < 1e-12);
        assert!((bubble_column_step(-0.29, true, false).next_vy - (-0.3)).abs() < 1e-12);
        assert_eq!(bubble_column_step(f64::NAN, false, false).next_vy, 0.0);

        // Fluid spread levels: falling level 8 has strength 7.
        assert_eq!(fluid_side_spread_level(8, 1), Some(1));
        assert_eq!(fluid_side_spread_level(8, 2), Some(2));
        assert_eq!(fluid_side_spread_level(0, 2), Some(2));
        assert_eq!(fluid_side_spread_level(6, 2), None);
        assert_eq!(fluid_side_spread_level(7, 1), None);
        assert!(lava_height_rises(4, 2));
        assert!(!lava_height_rises(2, 4));
        assert!(!lava_height_rises(8, 2));
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod fluid_fire_parity_world_tests {
    use super::*;

    // Simpler restore list carrying dimension explicitly.
    struct Cells(Vec<(DimId, i32, i32, i32, u32)>);

    impl Cells {
        fn new() -> Self {
            Cells(Vec::new())
        }
        fn set(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
            self.0.push((dim, x, y, z, block_at_dim(dim, x, y, z)));
            set_block_dim(dim, x, y, z, st);
        }
    }

    impl std::ops::Drop for Cells {
        fn drop(&mut self) {
            for &(dim, x, y, z, st) in self.0.iter().rev() {
                set_block_dim(dim, x, y, z, st);
            }
        }
    }

    #[test]
    fn diagonal_same_crop_halves_production_crop_growth() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        let old_rng = world_rng::saved_state();
        let dim = DimId::Overworld;
        let (x, y, z) = (5000, 180, 5000);
        let mut cells = Cells::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                cells.set(
                    dim,
                    x + dx,
                    y - 1,
                    z + dz,
                    reg.with_prop(reg.state_of("minecraft:farmland", None), "moisture", "7"),
                );
                if dx != 0 || dz != 0 {
                    cells.set(dim, x + dx, y, z + dz, 0);
                }
            }
        }
        let wheat3 = reg.with_prop(reg.state_of("minecraft:wheat", None), "age", "3");
        cells.set(dim, x, y, z, wheat3);

        // Find a deterministic stream value that grows at speed 10 (bound 3)
        // but not at speed 5 (bound 6): roll % 6 == 3.
        let mut chosen_seed = None;
        for seed in 1..10_000u64 {
            world_rng::seed(seed);
            let roll = world_rng::next_u64() as u32;
            if roll % 6 == 3 {
                chosen_seed = Some(seed);
                break;
            }
        }
        let seed = chosen_seed.expect("seed yielding roll % 6 == 3");

        // No diagonal same crop: speed 10, bound 3, roll % 3 == 0 -> grows.
        world_rng::seed(seed);
        crop_random_tick(reg, dim, x, y, z, wheat3);
        let grown = block_at_dim(dim, x, y, z);
        assert_eq!(reg.get_prop(grown, "age").as_deref(), Some("4"));

        // A single diagonal same crop halves the speed to 5, bound 6 -> the
        // same production roll does not grow.
        cells.set(dim, x, y, z, wheat3);
        cells.set(dim, x + 1, y, z + 1, wheat3);
        world_rng::seed(seed);
        crop_random_tick(reg, dim, x, y, z, wheat3);
        assert_eq!(
            reg.get_prop(block_at_dim(dim, x, y, z), "age").as_deref(),
            Some("3"),
            "a diagonal same-crop neighbour must halve production crop growth"
        );
        world_rng::restore(old_rng);
    }

    #[test]
    fn falling_water_spreads_sideways_onto_a_supporting_floor() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        let old_waters = std::mem::take(&mut *waters().lock().unwrap_or_else(|e| e.into_inner()));
        let old_queue = std::mem::replace(
            &mut *water_queue().lock().unwrap_or_else(|e| e.into_inner()),
            tick_queue::TickQueue::new(),
        );
        let old_backoff = std::mem::take(&mut *backoff().lock().unwrap_or_else(|e| e.into_inner()));
        let old_forced =
            std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        let old_owner = std::mem::replace(
            &mut *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()),
            GeneratedFluidOwner::new(),
        );
        let old_tick = TICK.swap(1, Ordering::Relaxed);
        let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
        let (old_hot, old_warm) = test_region();
        let (x, y, z) = (5200, 150, 5200);
        forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((x >> 4, z >> 4));
        refresh_hot();
        let stone = reg.state_of("minecraft:stone", None);
        for dx in -1..=1 {
            for dz in -1..=1 {
                set_block(x + dx, y - 1, z + dz, stone);
                set_block(x + dx, y, z + dz, 0);
                set_block(x + dx, y + 1, z + dz, 0);
            }
        }
        let water_src = reg.state_of("minecraft:water", None);
        let falling = reg.with_prop(water_src, "level", "8");
        set_block(x, y, z, falling);
        set_block(x, y + 1, z, water_src);
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            set_block(x + dx, y + 1, z + dz, stone);
        }
        for step in 1..=20u64 {
            TICK_IDX.store(step, Ordering::Relaxed);
            water_tick();
        }
        let side = block_at_dim(DimId::Overworld, x + 1, y, z);
        let side_level = reg.get_prop(side, "level").and_then(|l| l.parse::<u32>().ok());
        assert_eq!(
            (reg.name_of(side), side_level),
            ("minecraft:water", Some(1)),
            "a level-8 falling water cell must spread sideways with level 1"
        );
        for dx in -1..=1 {
            for dz in -1..=1 {
                set_block(x + dx, y - 1, z + dz, 0);
                set_block(x + dx, y, z + dz, 0);
                set_block(x + dx, y + 1, z + dz, 0);
            }
        }
        *waters().lock().unwrap_or_else(|e| e.into_inner()) = old_waters;
        *water_queue().lock().unwrap_or_else(|e| e.into_inner()) = old_queue;
        *backoff().lock().unwrap_or_else(|e| e.into_inner()) = old_backoff;
        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
        *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()) = old_owner;
        WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
        TICK.store(old_tick, Ordering::Relaxed);
        TICK_IDX.store(old_index, Ordering::Relaxed);
        set_test_region(old_hot, old_warm);
    }

    #[test]
    fn flowing_lava_recomputes_and_decays_when_its_source_is_removed() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        let old_lavas = std::mem::take(&mut *lavas().lock().unwrap_or_else(|e| e.into_inner()));
        let old_queue = std::mem::replace(
            &mut *lava_queue().lock().unwrap_or_else(|e| e.into_inner()),
            tick_queue::TickQueue::new(),
        );
        let old_backoff = std::mem::take(&mut *backoff().lock().unwrap_or_else(|e| e.into_inner()));
        let old_forced =
            std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        let old_owner = std::mem::replace(
            &mut *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()),
            GeneratedFluidOwner::new(),
        );
        let old_tick = TICK.swap(1, Ordering::Relaxed);
        let old_index = TICK_IDX.swap(0, Ordering::Relaxed);
        let (old_hot, old_warm) = test_region();
        let (x, y, z) = (5240, 150, 5240);
        forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((x >> 4, z >> 4));
        refresh_hot();
        let stone = reg.state_of("minecraft:stone", None);
        // Supported floor, walls on every side except east, so only east opens.
        for dx in -1..=2 {
            for dz in -1..=1 {
                set_block(x + dx, y - 1, z + dz, stone);
                set_block(x + dx, y, z + dz, 0);
            }
        }
        for dz in -1..=1 {
            set_block(x - 1, y, z + dz, stone);
            set_block(x + 2, y, z + dz, stone);
        }
        for dx in 0..=1 {
            set_block(x + dx, y, z - 1, stone);
            set_block(x + dx, y, z + 1, stone);
        }
        let lava_src = reg.state_of("minecraft:lava", None);
        set_block(x, y, z, lava_src);
        let lava_period = server_ticks(FLUID_TICK_GT);
        for step in 1..=90u64 {
            TICK_IDX.store(step, Ordering::Relaxed);
            if step.is_multiple_of(lava_period) {
                lava_tick();
            }
        }
        let east = block_at_dim(DimId::Overworld, x + 1, y, z);
        assert_eq!(reg.name_of(east), "minecraft:lava");
        assert_eq!(
            reg.get_prop(east, "level").as_deref(),
            Some("2"),
            "Overworld lava drop-off is 2"
        );
        // Removing the source leaves the flowing cell with no same-fluid
        // neighbour, so getNewLiquid decays it to empty.
        set_block(x, y, z, 0);
        for step in 91..=210u64 {
            TICK_IDX.store(step, Ordering::Relaxed);
            if step.is_multiple_of(lava_period) {
                lava_tick();
            }
        }
        assert_eq!(
            block_at_dim(DimId::Overworld, x + 1, y, z),
            0,
            "flowing lava must decay to air once its source disappears"
        );
        for dx in -1..=2 {
            for dz in -1..=1 {
                set_block(x + dx, y - 1, z + dz, 0);
                set_block(x + dx, y, z + dz, 0);
            }
        }
        *lavas().lock().unwrap_or_else(|e| e.into_inner()) = old_lavas;
        *lava_queue().lock().unwrap_or_else(|e| e.into_inner()) = old_queue;
        *backoff().lock().unwrap_or_else(|e| e.into_inner()) = old_backoff;
        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
        *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()) = old_owner;
        WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
        TICK.store(old_tick, Ordering::Relaxed);
        TICK_IDX.store(old_index, Ordering::Relaxed);
        set_test_region(old_hot, old_warm);

        // Falling-lava spread strength and rising-lava delay formula.
        assert!(lava_height_rises(6, 4));
        let delay = flowing_fluid::fluid_spread_delay(
            flowing_fluid::Kind::Lava,
            false,
            true,
            || 1,
        );
        assert_eq!(delay, 120, "rising Overworld lava waits 4x30 GT");
        let fast = flowing_fluid::fluid_spread_delay(
            flowing_fluid::Kind::Lava,
            false,
            true,
            || 0,
        );
        assert_eq!(fast, 30, "nextInt(4)==0 keeps the base delay");
    }

    #[test]
    fn lava_contact_uses_fluid_state_and_possible_flow_direction_order() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        let dim = DimId::Overworld;
        let old_owner = std::mem::replace(
            &mut *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()),
            GeneratedFluidOwner::new(),
        );
        let (x, y, z) = (5280, 150, 5280);
        let mut cells = Cells::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                cells.set(dim, x + dx, y - 1, z + dz, reg.state_of("minecraft:stone", None));
                cells.set(dim, x + dx, y, z + dz, 0);
            }
        }
        let lava_src = reg.state_of("minecraft:lava", None);
        // Waterlogged oak slab on WEST, and seagrass on SOUTH: both are a
        // water fluid state even though neither is a LiquidBlock.
        let wet_slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "waterlogged", "true");
        cells.set(dim, x + 1, y, z, reg.with_prop(lava_src, "level", "2"));
        cells.set(dim, x, y, z, wet_slab);
        assert_eq!(
            liquid_contact_reaction_at(reg, dim, x + 1, y, z, false),
            Some("minecraft:cobblestone")
        );
        cells.set(dim, x, y, z, 0);
        cells.set(dim, x + 1, y, z, lava_src);
        cells.set(dim, x + 1, y, z + 1, reg.state_of("minecraft:seagrass", None));
        assert_eq!(
            liquid_contact_reaction_at(reg, dim, x + 1, y, z, true),
            Some("minecraft:obsidian")
        );
        // Exact POSSIBLE_FLOW_DIRECTIONS order: UP is visited before NORTH, so
        // a blue_ice above (with soul_soil below) wins over water to the north.
        cells.set(dim, x + 1, y, z, lava_src);
        cells.set(dim, x + 1, y, z + 1, 0);
        cells.set(dim, x + 1, y - 1, z, reg.state_of("minecraft:soul_soil", None));
        cells.set(dim, x + 1, y + 1, z, reg.state_of("minecraft:blue_ice", None));
        cells.set(dim, x + 1, y, z - 1, reg.state_of("minecraft:water", None));
        assert_eq!(
            liquid_contact_reaction_at(reg, dim, x + 1, y, z, true),
            Some("minecraft:basalt"),
            "UP must be tested before NORTH"
        );
        // Production apply path: placing flowing lava next to a waterlogged
        // slab immediately solidifies it through `block_updated_dim` ->
        // `note_fluid_contact_dim` -> `liquid_should_spread_and_apply`, and a
        // quiet lava cell directly passed to `liquid_should_spread_and_apply`
        // returns `false` and solidifies to cobblestone.
        cells.set(dim, x + 1, y + 1, z, 0);
        cells.set(dim, x + 1, y, z - 1, 0);
        cells.set(dim, x + 1, y - 1, z, reg.state_of("minecraft:stone", None));
        cells.set(dim, x, y, z, wet_slab);
        let lava_flow = reg.with_prop(lava_src, "level", "2");
        cells.set(dim, x + 1, y, z, lava_flow);
        assert_eq!(
            reg.name_of(block_at_dim(dim, x + 1, y, z)),
            "minecraft:cobblestone"
        );
        assert!(set_block_if_inner_dim_opts(
            dim,
            x + 1,
            y,
            z,
            lava_flow,
            None,
            true
        ));
        assert!(!liquid_should_spread_and_apply(dim, x + 1, y, z));
        assert_eq!(
            reg.name_of(block_at_dim(dim, x + 1, y, z)),
            "minecraft:cobblestone"
        );
        *generated_fluid_owner().lock().unwrap_or_else(|e| e.into_inner()) = old_owner;
        WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
    }

    #[test]
    fn fire_tick_uses_fire_odds_infiniburn_and_production_schedule() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        let dim = DimId::Overworld;
        let (x, y, z) = (5320, 150, 5320);
        let mut cells = Cells::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    cells.set(dim, x + dx, y + dy, z + dz, 0);
                }
            }
        }
        // Extracted behaviour facts drive the odds, not hardcoded 60/20.
        let planks = reg.state_of("minecraft:oak_planks", None);
        let wool = reg.state_of("minecraft:white_wool", None);
        assert_eq!(fire_ignite_odds(reg, planks), 5);
        assert_eq!(fire_burn_odds(reg, planks), 20);
        assert_eq!(fire_ignite_odds(reg, wool), 30);
        assert_eq!(fire_burn_odds(reg, wool), 60);
        let wet_slab = reg.with_prop(
            reg.state_of("minecraft:oak_slab", None),
            "waterlogged",
            "true",
        );
        assert_eq!(fire_ignite_odds(reg, wet_slab), 0);
        assert_eq!(fire_burn_odds(reg, wet_slab), 0);

        // Infiniburn comes from the dimension's tag, not soul_fire alone.
        let netherrack = reg.state_of("minecraft:netherrack", None);
        let bedrock = reg.state_of("minecraft:bedrock", None);
        assert!(fire_block_in_infiniburn(reg, DimId::Overworld, netherrack));
        assert!(!fire_block_in_infiniburn(reg, DimId::Overworld, bedrock));
        assert!(fire_block_in_infiniburn(reg, DimId::Nether, netherrack));
        assert!(fire_block_in_infiniburn(reg, DimId::End, bedrock));

        // A fire on netherrack is exempt from rain extinction and from the
        // unsupported-location removal (infiniburn branch).
        cells.set(dim, x, y - 1, z, netherrack);
        let fire = reg.state_of("minecraft:fire", None);
        cells.set(dim, x, y, z, fire);
        let old_ticks = std::mem::replace(
            &mut *block_ticks().lock().unwrap_or_else(|e| e.into_inner()),
            scheduled_ticks::ScheduledTicks::new(),
        );
        let old_rain = RAINING.swap(60, Ordering::Relaxed);
        for _ in 0..16 {
            fire_scheduled_tick(reg, dim, x, y, z, fire);
        }
        RAINING.store(old_rain, Ordering::Relaxed);
        assert_eq!(
            reg.name_of(block_at_dim(dim, x, y, z)),
            "minecraft:fire",
            "infiniburn fire must not rain-extinguish"
        );

        // A TNT block burned out by fire is primed as an entity, not left as
        // a block.
        cells.set(dim, x, y - 1, z, reg.state_of("minecraft:stone", None));
        cells.set(dim, x, y, z, fire);
        cells.set(dim, x + 1, y, z, reg.state_of("minecraft:tnt", None));
        let old_tnt = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
        let old_rules = GR_DO_FIRE_TICK.swap(1, Ordering::Relaxed);
        for _ in 0..200 {
            let st = block_at_dim(dim, x, y, z);
            if reg.name_of(st) == "minecraft:fire" {
                fire_scheduled_tick(reg, dim, x, y, z, st);
            }
            if primed().lock().unwrap_or_else(|e| e.into_inner()).len() > old_tnt.len() {
                break;
            }
        }
        let primed_now = primed().lock().unwrap_or_else(|e| e.into_inner()).len();
        *primed().lock().unwrap_or_else(|e| e.into_inner()) = old_tnt;
        GR_DO_FIRE_TICK.store(old_rules, Ordering::Relaxed);
        assert!(
            primed_now > 0 || reg.name_of(block_at_dim(dim, x + 1, y, z)) != "minecraft:tnt",
            "checkBurnOut must consume a TNT neighbour"
        );
        *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = old_ticks;
    }

    #[test]
    fn bubble_column_caps_and_player_tick_apply_every_server_tick() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        let dim = DimId::Overworld;
        let (x, y, z) = (5360, 150, 5360);
        let mut cells = Cells::new();
        let up = reg.with_prop(reg.state_of("minecraft:bubble_column", None), "drag", "false");
        let down = reg.with_prop(up, "drag", "true");
        cells.set(dim, x, y, z, up);
        cells.set(dim, x, y + 1, z, 0);
        let (client, _peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, 0.0, 0.0, false);
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        *client.air.lock().unwrap_or_else(|e| e.into_inner()) = 100;
        bubble_column_player_tick(&client, reg);
        assert_eq!(*client.air.lock().unwrap_or_else(|e| e.into_inner()), 104);
        bubble_column_player_tick(&client, reg);
        assert_eq!(*client.air.lock().unwrap_or_else(|e| e.into_inner()), 108);
        // Above-air bubble column never resets fall distance; with a ceiling
        // block above (inside column) it does.
        *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 160.0;
        cells.set(dim, x, y + 1, z, reg.state_of("minecraft:stone", None));
        bubble_column_player_tick(&client, reg);
        assert_eq!(*client.fall_from.lock().unwrap_or_else(|e| e.into_inner()), f64::from(y));
        // Drag-down caps at -0.3 inside and -0.9 above air.
        cells.set(dim, x, y, z, down);
        cells.set(dim, x, y + 1, z, 0);
        let mut vy = 0.0;
        for _ in 0..10 {
            vy = bubble_column_step(vy, true, true).next_vy;
        }
        assert!((vy - (-0.3)).abs() < 1e-9);
        let mut inside_down = 0.0;
        for _ in 0..10 {
            inside_down = bubble_column_step(inside_down, true, false).next_vy;
        }
        assert!((inside_down - (-0.3)).abs() < 1e-9);

        // Mobs receive the same rule from the per-tick helper.
        let mob = Arc::new(Mob {
            dim,
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            uuid: [0; 16],
            etype: entity_spec_by_name("zombie").map_or(54, |s| s.id),
            pos: Mutex::new((f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(Instant::now()),
            hurt_at: Mutex::new(Instant::now()),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(300),
            vel: Mutex::new([0.0; 3]),
        });
        cells.set(dim, x, y, z, up);
        cells.set(dim, x, y + 1, z, 0);
        tick_mob_bubble_column(&mob, reg);
        assert!(mob.vel.lock().unwrap_or_else(|e| e.into_inner())[1] > 0.0);
        cells.set(dim, x, y + 1, z, reg.state_of("minecraft:stone", None));
        mob_reset_fall_distance(mob.eid);
        let _ = mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob.eid, 4.0);
        tick_mob_bubble_column(&mob, reg);
        assert!(!mob_fall_distances()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&mob.eid));

        // dispatch_entity_inside_block has a bubble_column arm that does not
        // pretend to have changed the block state.
        assert!(!bubble_column_entity_inside_block(reg, dim, x, y, z));
        // Item drops already receive their bubble-column movement every server
        // tick in drop_tick; drive that production path once.
        let drop = Drop {
            eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
            x: f64::from(x) + 0.5,
            y: f64::from(y),
            z: f64::from(z) + 0.5,
            item: name_to_item("stone").unwrap_or(1),
            cnt: 1,
            comps: Vec::new(),
            age: 0,
            target: None,
            thrower: None,
        };
        let old_drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let old_forced =
            std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        let old_dim = {
            let mut dims = drop_dims().lock().unwrap_or_else(|e| e.into_inner());
            let old = dims.clone();
            dims.insert(drop.eid, dim);
            old
        };
        forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((x >> 4, z >> 4));
        refresh_hot();
        let start_y = drop.y;
        drops().lock().unwrap_or_else(|e| e.into_inner()).push(drop.clone());
        drop_tick();
        let moved_y = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|d| d.eid == drop.eid)
            .map(|d| d.y);
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = old_drops;
        *drop_dims().lock().unwrap_or_else(|e| e.into_inner()) = old_dim;
        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = old_forced;
        assert!(
            moved_y.is_some_and(|moved| (moved - start_y).abs() > 1e-6),
            "an item drop inside a bubble column must move on the server tick"
        );
        WATERLOGGED_DEFER.with(|v| v.borrow_mut().clear());
    }

    #[test]
    fn respawn_anchor_and_portal_gates_use_dimension_facts() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let reg = breg().expect("registry");
        assert!(!worldgen::dim_respawn_anchor_works(DimId::Overworld));
        assert!(worldgen::dim_respawn_anchor_works(DimId::Nether));
        assert!(!worldgen::dim_respawn_anchor_works(DimId::End));
        let dim = DimId::Overworld;
        let (x, y, z) = (5400, 150, 5400);
        let mut cells = Cells::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                cells.set(dim, x + dx, y - 1, z + dz, reg.state_of("minecraft:stone", None));
                cells.set(dim, x + dx, y, z + dz, 0);
                cells.set(dim, x + dx, y + 1, z + dz, 0);
            }
        }
        let water_src = reg.state_of("minecraft:water", None);
        let flowing = reg.with_prop(water_src, "level", "1");
        let still = reg.with_prop(water_src, "level", "7");
        cells.set(dim, x + 1, y, z, water_src);
        assert!(respawn_anchor_is_water_that_would_flow(reg, dim, x + 1, y, z));
        cells.set(dim, x + 1, y, z, flowing);
        assert!(respawn_anchor_is_water_that_would_flow(reg, dim, x + 1, y, z));
        cells.set(dim, x + 1, y, z, still);
        assert!(!respawn_anchor_is_water_that_would_flow(reg, dim, x + 1, y, z));
        // Above-water check for the anchor cell's explosion resistance.
        cells.set(dim, x, y + 1, z, water_src);
        assert!(fluid_state_is_water(reg, block_at_dim(dim, x, y + 1, z)));
        cells.set(dim, x, y + 1, z, 0);
        // Portal natural gate: Overworld natural, Nether/End not; matches the
        // vanilla dimensionType().natural() predicate.
        assert!(dimension_is_natural(DimId::Overworld));
        assert!(!dimension_is_natural(DimId::Nether));
        assert!(!dimension_is_natural(DimId::End));
    }
}
