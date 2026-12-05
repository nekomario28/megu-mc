# Fluids/redstone jar audit — 2026-11-29

Re-verified against the pinned 1.21.1 server jar (sha1
`59353fb40c36d304f2035d51e7d6e6baa98dc05c`, official mappings
`~/.cache/megu-work/mc121/server.txt`) during the fluids/redstone root lane.
Method: `tools/bytecode_probe.sh` plus the member maps in `server.txt`
(`getTickDelay(LevelReader) -> a` etc.). Two rows of the first pass were
unearned and are corrected below.

## Divergences

- **`LavaFluid.getSpreadDelay` is not implemented** (corrected: the first pass
  filed this row under "verified equal"). `FlowingFluid.getSpreadDelay` is
  `return getTickDelay(level)`, `WaterFluid` does not override it, but
  `LavaFluid` does (`eph.a(Ldcw;Ljd;Lepe;Lepe;)I`, offsets 0-93): when both
  states are non-empty, neither has `FALLING`, `new.getHeight() >
  old.getHeight()`, and `level.getRandom().nextInt(4) != 0`, the delay is
  `* 4` (offset 85-89). `FlowingFluid.tick` calls it at offset 26 — before the
  empty/equals tests — so a rising lava step refreshes at 40 GT in an ultrawarm
  dimension and 120 GT elsewhere in three draws of four, and burns one
  `Level.random` value. Fixed this lane.
- **Fluid wake on neighbour shape change is gated by ownership and hoisted into
  the Overworld.** `LiquidBlock.updateShape` (`dko.a(...)`, offsets 0-58)
  schedules the block's own fluid at `pos` when its own fluid state is a source
  **or** the changed neighbour's fluid state is one — no ownership set, no
  same-fluid test, no dimension constant. `main.rs generated_fluid_changed`
  added an `owned.contains(&neighbour)` gate and pinned the owner to
  `DimId::Overworld` while reading `block_at`, so a Nether/End shape change woke
  nothing and an unscheduled spring stayed asleep. Fixed this lane.
- Falling blocks omit vanilla trailing velocity drag 0.98 after gravity+move;
  positions diverge after roughly 10 ticks. (Out of this lane's scope.)
- Dry waterloggable cells cannot accept water because the reader represents
  them as solid; vanilla `LiquidBlockContainer.canPlaceLiquid` makes dry
  waterloggable hosts water holes. (Out of this lane's scope: it needs a
  waterlogging write path, not a scheduling change.)
- Piston collision reorder uses rotation instead of vanilla true splice; final
  sets match but write/branch order differs.
- Falling blocks only re-arm at self/above rather than all six neighbor
  directions.
- `RsDir::HORIZONTAL` is `[N, S, W, E]`; `Direction.Plane.HORIZONTAL` is
  `[N, E, S, W]` (`ji$c.<clinit>` offsets 11-34, `ji.c/f/d/e`). Not changed:
  `wire.connections` is a fixed array *indexed* by `RsDir::HORIZONTAL`
  (`redstone_world.rs` zips it against the four `*_connection` state
  properties), so re-ordering the constant would silently mis-map wire
  geometry. Current consumers all normalise (max fold, `BTreeMap`, `BTreeSet`),
  so the order is not observable today.
- No `neighborChanged` fan-out exists. Vanilla's power change emits
  `{pos} ∪ Direction.values()` (HashSet order) × `NeighborUpdater.UPDATE_ORDER`
  `[W,E,D,U,N,S]`, i.e. 42 `neighborChanged` calls, and
  `updateNeighborsOfNeighboringWires`/`checkCornerChangeAt` extend that two hops
  out. Production only pushes observer pulses and sweeps a ±2 cube. Ordering
  constant `RS_NEIGHBOR_UPDATE_ORDER` is correct; the emission is not.

## Verified equal (bytecode-checked)

- Wire power calculation. `calculateTargetStrength` (`dmb.a(dcw,jd)`) is
  `max(level.getBestNeighborSignal(pos), max(wire sources) - 1)`; the `-1`
  (`iconst_1; isub` at 176-177) applies to wire sources only, never to the
  strong term, and the wire-source set per horizontal direction is
  `pos.relative(dir)` plus `blockPos.above()` iff the neighbour is a conductor
  and `pos.above()` is not, plus `blockPos.below()` iff the neighbour is not a
  conductor. `rs_wire_inputs`/`rs_settle_wires` reproduce the same max-plus
  fixed point (`saturating_sub` supplies the clamp).
- Neighbour-update order constant: `RS_NEIGHBOR_UPDATE_ORDER == [W,E,D,U,N,S]`
  matches `NeighborUpdater.UPDATE_ORDER`. Shape-update order constant does not
  exist in production (`UPDATE_SHAPES_ORDER == [W,E,N,S,D,U]` is unmodelled).
- Horizontal fluid spread side order. `getSpread` builds an
  `EnumMap<Direction,FluidState>` over `Plane.HORIZONTAL` `[N,E,S,W]` and
  `spreadToSides` then iterates `entrySet()` in ordinal order `[N,S,W,E]`;
  `flowing_fluid.rs` computes in `[N,E,S,W]` and applies in `[N,S,W,E]`.
- Piston pushability/depth/quasi-connectivity, diode scheduling priorities
  (repeater `DELAY*2` => 2/4/6/8, comparator 2, priorities
  HIGH/EXTREMELY_HIGH/VERY_HIGH), signal direction convention, fluid tick
  delays and drop-off/slope-find-distance constants (water 5/1/4, lava
  30-or-10 / 2-or-1 / 2-or-4), `FlowingFluid.tick` branch order.

Implementation note: the vanilla owners are `src/main.rs`,
`src/flowing_fluid.rs`, `src/redstone.rs`; `main.rs` is hot, so the remaining
divergences (neighbour fan-out, shape-update pass) are deferred rather than
stacked onto an uncompiled lane.
