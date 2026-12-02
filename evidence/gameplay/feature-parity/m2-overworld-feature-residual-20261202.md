# M2 Overworld feature residual: root_system, sculk_patch, flower_meadow (2026-12-02)

Three diff classes were left over in the M2 capture comparison (`/data/m2/native` vs
`/data/m2/megu`, six seeds x three dimensions). Each was re-read against the pinned
1.21.1 `server.jar` (`META-INF/versions/1.21.1/server-1.21.1.jar`) through `javap -c -p`
plus the official Mojang server mappings, and each is attributed below to the vanilla
owner, the Megu owner and the smallest incorrect link between them.

Reference jar: `<home>/.cache/mc-spine-audit/load/vanilla/server.jar` (inner
`META-INF/versions/1.21.1/server-1.21.1.jar`). Mappings: the 1.21.1 server proguard file.

## 1. `rooted_dirt` / `hanging_roots`: 567 diffs, one chunk (`seed-4291758 (0,0)`)

* Vanilla owner: `RootSystemFeature` (`edg`) + `TreeFeature`/`FoliagePlacer.placeLeaf`
  (`edq`/`efu.a`).
* Megu owner: `gen_root_system` (`src/feature.rs`) and the canopy write in
  `src/tree.rs` (`put_leaf`).
* Incorrect link: the **nested azalea tree consumed one random value per tree instead of
  one per placed leaf**, so the root column and the hanging roots - which are drawn after
  the tree - started from a different `RandomSource` state.

Evidence, in order:

1. The trunk is byte-identical on both sides (every `oak_log` cell of the azalea tree), so
   the draws up to the trunk match and the divergence starts inside the canopy.
2. Native places 62 `azalea_leaves` and 27 `flowering_azalea_leaves` in the chunk; the port
   placed 85 `azalea_leaves` and **no** `flowering_azalea_leaves`. `azalea_tree`'s
   `foliage_provider` is a `weighted_state_provider` (azalea 3 : flowering 1), and
   `FoliagePlacer.placeLeaf` (`efu.a`) resolves it **per cell**, after the free-position
   gate:
   ```java
   if (!TreeFeature.validTreePos(level, pos)) return false;   // edq.c
   BlockState state = config.foliageProvider.getState(random, pos);
   if (state.hasProperty(WATERLOGGED)) state = state.setValue(WATERLOGGED, level.isFluidAtPosition(pos, fs -> fs.is(FluidTags.WATER)));
   setter.set(pos, state);
   ```
   The port resolved the provider once per tree, before the canopy loop.
3. Per-layer `rooted_dirt` counts differ in every layer of the root column
   (y 17..67): native 12,14,10,13,13... vs port 13,10,13,12,12... . The column geometry
   is identical on both sides (same origin, same layer range, same 20 attempts of 4
   `nextInt(root_radius)` per layer - `edg` was re-read and matches the port exactly), so
   the only free variable left is the entry state of the stream.
4. The 7 vs 9 `hanging_roots` cells follow: `placeHangingRoots` draws after the column.

Correction: `src/tree.rs` now carries the provider down to the leaf write and resolves it
per accepted cell, with the `WATERLOGGED` rewrite reading the fluid at that cell
(`water` is in `#minecraft:replaceable_by_trees`, so a canopy cell can hold it).

## 2. `flower_meadow` (`dual_noise_provider`): 47 diffs across 10 meadow chunks

* Vanilla owner: `DualNoiseProvider` (`egl`) on top of `NoiseProvider` (`egn`) and
  `NormalNoise` (`eoh`).
* Megu owner: `Bsp::Dual` in `src/generation_providers.rs`.
* Incorrect link: one `Normal` was used for both roles, the key `slow_noise_scale` (absent
  from 1.21.1) was read instead of `slow_scale`, and the state list was **sliced** into
  `variety` contiguous buckets instead of being built from the slow noise.

`egl.a(RandomSource, BlockPos)` is (bytecode, decoded with the mappings):

```java
double d = this.a(pos);                                   // slow noise at pos * slowScale
int i = (int) Mth.map(d, -1.0, 1.0, variety.min, variety.max + 1);
List<BlockState> list = Lists.newArrayListWithCapacity(i);
for (int j = 0; j < i; j++) {
    list.add(this.a(this.states, this.a(pos.offset(j * 54545, 0, j * 34234))));
}
return this.a(list, pos, this.fastScale);                 // fast noise indexes `list`
```

`egn.a(List, double)` is `states.get((int) Mth.clamp((1 + v) / 2, 0.0, 0.9999) * size)`,
which the port already had. `egm`/`egl` both build their noise from the *same* `seed`
(`eoh.b(new dzx(new dyz(seed)), params)`), so a second `normal_new_l` with the same seed is
the faithful construction. `egl.a(BlockPos)` multiplies in **float** (`i2f`, `fmul`,
`f2d`), so the slow coordinate goes through `f32` before the noise sees it.

The measured signature matched this reading: the port's answer was consistently the next
state in `flower_meadow`'s list (dandelion where native had azure_bluet, cornflower where
native had dandelion).

## 3. `sculk` / `sculk_vein`: 261 diffs, four chunks

Two correctable divergences were found and fixed; the residual is attributed to the
population stream of *other* features, with the evidence stated at the end.

* Vanilla owner: `SculkPatchFeature.canSpreadFrom` (`edi.a`), `SculkBlock.canPlaceGrowth`
  (`dmq.a`), `SculkSpreader` (`dmu`) / `ChargeCursor` (`dmu$a`).
* Megu owner: `spc_can_spread_from`, `spc_can_place_growth`, `SculkSpreader` in
  `src/feature.rs`.
* Corrected: both gates accepted a water **source**. The bytecode arms are
  `state.is(Blocks.WATER) && state.getFluidState().isEmpty()` (`edi`) and
  `state.is(Blocks.WATER) && !state.getFluidState().is(FluidTags.WATER)` (`dmq`); with
  `dga.G` = `Blocks.WATER` (mappings) neither can hold, so both gates are `isAir()`-only.

The rest of the spreader was re-read against `dmu`/`dmu$a`/`dmq`/`dmv`/`dmp`/`dmp$1` and
matches: `createWorldGenSpreader()` = `(true, SCULK_REPLACEABLE_WORLD_GEN, 50, 1, 5, 10)`
(`growthSpawnCost`, `noGrowthRadius`, `chargeDecayRate`, `additionalDecayRate`),
`addCursors` split at `MAX_CHARGE` with a 32-cursor cap, `updateCursors` never merging
while `isWorldGeneration()`, `attemptUseCharge`'s draw order, `getDecayPenalty`
(`floor((float)sqrt(distSqr) - noGrowthRadius)` squared over `square(24 - noGrowthRadius)`,
`max(1, (int)(charge * ratio * 0.5f))`), `getSculkSpreadDelay()` = 1,
`updateDecayDelay` = 1 for sculk/vein and `max(d-1, 0)` for the default behaviour,
`SculkVeinBlock.attemptUseCharge` and `regrow`.

Residual attribution. Across the whole capture, 40+ chunks carrying sculk patches (up to
735 sculk-family cells) are **byte-identical**, and only four chunks differ:

| chunk | native sculk family | port sculk family | diffs | other diffs in the same chunk |
|---|---:|---:|---:|---|
| `seed-9223372036854775808 (1,0)` | 179 | 134 | 79 | 14 coal_ore, 6 granite/andesite (UNDERGROUND_ORES) |
| `seed-9223372036854775808 (2,0)` | 149 | 177 | 72 | 173 ore-blob cells (UNDERGROUND_ORES) |
| `seed9223372036854775807 (-31,-16)` | 200 | 239 | 103 | village farm crops at y=106 |
| `seed9223372036854775807 (-31,-15)` | 126 | 128 | 7 | village farm crops at y=106 |

`sculk_patch_deep_dark` is 256 placement attempts in the deep dark's seventh feature step,
i.e. *after* `UNDERGROUND_ORES`; every accepted patch then draws a variable number of
values. A chunk whose ore step already diverges therefore hands the patch a different
`RandomSource`, which is exactly the observed shape (a shifted patch set: an extra
`sculk_catalyst` at `(3,-16,2)` in megu, `sculk_sensor` growths where native has air, and
a larger/smaller blob boundary). The same is true of the two chunk sets whose earlier step
carries village-crop diffs. No sculk-family divergence is left to attribute to the
spreader itself.

## What central must verify

* `cargo test` for `feature::generation_contract_tests::` and `tree::tests::` - in
  particular the two new sculk gate tests, `canopy_state_provider_is_drawn_once_per_placed_leaf`
  and the two `dual_noise_provider_*` tests.
* `provider-baseline.bin` (`src/generation_contract_tests.rs`'s frozen provider trace) must
  be re-recorded with `UPDATE_BASELINE=1` for the reviewed `Bsp::Dual` change: the trace
  feeds both `Dual` variants through `Bsp::get`, so its bytes move. That is the mechanism
  the test documents for a verified provider correction; it cannot be re-recorded here
  without running the test binary.
* A fresh M2 capture: class 1 and class 3 are expected to go to zero (the root column and
  the hanging roots follow the tree's stream; the meadow flowers follow the dual provider).
  Class 2 is expected to stay non-zero until the earlier feature steps (ore blobs, village
  crops) are fixed - it is a downstream symptom, not a spreader defect.
