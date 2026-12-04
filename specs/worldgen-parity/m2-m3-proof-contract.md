# M2/M3 worldgen proof contract

Status: implementation harness for the [worldgen parity programme](README.md). This
document is the authority for what the two proof receipts claim, which gates a receipt
must clear, and the exact commands central runs. It declares gates, not results: a
receipt either carries the evidence below or it is `FAIL`.

Two harnesses, both pure Python 3, both driven through environment variables the binary
already reads. Neither invokes cargo, and neither builds anything.

| Harness | Question it answers |
|---|---|
| `tools/m2_worldgen_parity_proof.py` | Do all 64 vanilla biomes, all 34 vanilla structures and all 3 dimensions match vanilla cell-for-cell and block-entity-for-block-entity on signed seeds and negative coordinates? |
| `tools/m3_worldgen_perf_proof.py` | On provably equal work, is the port's cold/warm chunk generation and its 50 ms tick budget at least as good as vanilla's? |

## M2 — full-range worldgen parity

### Where the expected set comes from

The harness has no vanilla content list in it. Every expectation is read from the
installed datapack on every run (`--datapack <root|pack>`, else `$MEGU_DATAPACK_ROOT`,
else the repository `datapacks/`, else the main checkout's `datapacks/` when this tree is
a worktree):

| Fact | Source |
|---|---|
| biome set (64) | `data/<ns>/worldgen/biome/*.json` |
| structure set (34) | `data/<ns>/worldgen/structure/*.json` |
| dimension set (3) | `data/<ns>/worldgen/world_preset/normal.json` |
| biome → dimension | `data/<ns>/tags/worldgen/biome/is_overworld`, `is_nether`, `is_end` |
| structure → dimension | the structure's own `biomes` reference expanded through the biome tags, intersected with the dimension tags |
| structure scan radius | the `structure_set` placement (`random_spread` spacing, or the `concentric_rings` distance) |
| comparison y window | `dimension.*.type` → `data/<ns>/dimension_type/<id>.json` `min_y`/`height` (the window a chunk can *store*) |
| terrain y window | `dimension.*.generator.settings` → `worldgen/noise_settings/<id>.json` `noise.min_y`/`noise.height` (recorded, not gated) |

A biome that no dimension tag contains (`minecraft:the_void`) can never appear in a
generated chunk. It is recorded as `inventory.unreachable_biomes` — derived, never
hand-listed — and the verifier rejects any receipt that declares a *reachable* biome
unreachable. That is the difference between a data-derived exemption and fixture
filtering.

### What is compared

Both sides are Anvil worlds produced by existing plumbing:

* native: `tools/carve-agent/native_fixture.sh` with `MC_FIXTURE_STAGE=structures`,
  `MC_FIXTURE_DIMENSION=<dimension>`, `MC_FIXTURE_HEIGHT_WINDOW=dimension`;
* port: the built binary's world save, exported with `<binary> --export-anvil <out>`.

Chunks are enumerated from the region header tables, then read by
`tools/chunk_triage.py` (`load_native_chunk`), so a comparison sees canonical block
states *and* the block-entity payloads. Per chunk the harness compares:

1. every cell of the window, air-by-default, with `min_y`/`height` required to agree;
2. every block entity, keyed by `(x, y, z)` and compared by id plus a canonical digest of
   its payload (loot table and seed included).

Capture layout (the plan writes the commands that produce it):

```
<native-root>/seed<SEED>/<dimension>/world/   native world for that dimension
<megu-root>/seed<SEED>/<dimension>/world/     port world for that dimension
```

`<dimension>` is the part after `:` (`overworld`, `the_nether`, `the_end`). A single
multi-dimension world root (`seed<SEED>/world` with `region/`, `DIM-1/`, `DIM1/`) is also
accepted, as is a bare world pair with `--seed`.

### Declared coverage (the matrix)

* seeds: `0`, `4242`, `-1`, `-4291758`, `9223372036854775807`, `-9223372036854775808` —
  zero, positive, two negatives, and both 64-bit extremes;
* per (seed, dimension): two `3x3` windows, one at the origin and one entirely in the
  negative quadrant (`-33,-17`), so x/z are covered at zero, positive and negative;
* per structure: a candidate scan per the pack's own placement (`structure_capture.py`
  `--scan-radius`), on seeds `0`, `-1`, `4242`, in the structure's data-derived
  dimension. `concentric_rings` sets (stronghold) have no spread grid: name the ring
  point the candidate probe printed with `--chunk`.

### M2 acceptance gates

A receipt verifies `PASS` only when **all** of these hold. Each is a finding otherwise.

| Gate | Rule |
|---|---|
| schema | `schema == "megu-m2-worldgen-parity/1"` |
| artifact binding | `jar.sha1 == 59353fb40c36d304f2035d51e7d6e6baa98dc05c`, `jar.sha256` and `megu.sha256` are sha256 digests, `git_sha` is a revision id |
| inventory binding | the receipt's inventory digest matches its own content, and — when a pack is resolvable — matches the current pack exactly (a changed biome/structure file invalidates the receipt) |
| no vacuous pass | `totals.cells > 0`; per dimension `chunks_compared > 0` |
| cells | `totals.block_mismatches == 0` |
| block entities | `totals.block_entity_mismatches == 0` |
| capture completeness | `missing_chunks == 0`, `extra_chunks == 0`, `window_mismatches == 0`, `missing_seeds == 0`, `extra_seeds == 0` |
| dimensions | every inventory dimension is covered |
| y window | the compared window covers the dimension type's declared window |
| biomes | every reachable biome has positive quart cells; no covered biome is declared unreachable; no reachable biome is declared unreachable |
| structures | every inventory structure has positive structure cells and at least one slice |
| signed seeds | every declared plan seed is covered, and the covered set contains a negative, a zero, a positive and a 64-bit-extreme seed |
| signed coordinates | per dimension: a chunk with x<0, with z<0, with both<0, with x>0 and with z>0 |
| verdict | the recorded `verdict` must agree with the recomputed evidence |

Exit codes: `0` pass, `1` any finding, `2` invalid input — including a missing datapack,
a missing `--jar`/`--megu-binary` binding, or an unreadable capture. A receipt can never
report `PASS` because the reference or the binary was absent.

### M2 receipt schema (version 1)

```json
{
  "schema": "megu-m2-worldgen-parity/1",
  "verdict": "PASS | FAIL",
  "findings": ["..."],
  "git_sha": "…",
  "jar": {"sha1": "…", "sha256": "…", "path": "…", "present": true},
  "megu": {"sha256": "…", "path": "…"},
  "inventory": {"schema": "megu-m2-worldgen-inventory/1", "digest": "…",
                "dimensions": {"…": {"dimension_type": "…", "y_min": -64, "y_height": 384,
                                     "noise_y_min": -64, "noise_y_height": 384,
                                     "biome_tag": "is_overworld", "biomes": ["…"]}},
                "biomes": {"minecraft:plains": {"dimensions": ["minecraft:overworld"],
                                                "sha256": "…"}},
                "structures": {"minecraft:igloo": {"dimensions": ["minecraft:overworld"],
                                                   "biomes": ["…"], "placements": [{"…": "…"}],
                                                   "sha256": "…"}},
                "unreachable_biomes": ["minecraft:the_void"],
                "counts": {"dimensions": 3, "biomes": 64, "structures": 34,
                           "reachable_biomes": 63}},
  "inventory_digest": "…",
  "captures": {"native_root": "…", "megu_root": "…"},
  "plan_seeds": [0, 4242, -1, -4291758, 9223372036854775807, -9223372036854775808],
  "full_range_seed_bound": 4611686018427387904,
  "coverage": {
    "seeds": [0, 4242, -1, "…"],
    "dimensions": {"minecraft:overworld": {"chunks_compared": 54, "min_y": -64,
                                           "height": 384, "seeds": [0, "…"]}},
    "biomes": {"minecraft:plains": {"quart_cells": 34560,
                                    "dimensions": ["minecraft:overworld"], "seeds": [0]}},
    "structures": {"minecraft:igloo": {"cells": 152, "slices": 3,
                                       "dimensions": ["minecraft:overworld"], "seeds": [4242]}}
  },
  "dimensions": {"minecraft:overworld": {"chunks_compared": 54, "cells": 655360,
                                         "block_mismatches": 0,
                                         "block_entity_mismatches": 0,
                                         "missing_chunks": [], "extra_chunks": [],
                                         "window_mismatches": [], "min_y": -64, "height": 384,
                                         "chunks": [{"seed": 0, "chunk": [-33, -17],
                                                     "cells": 98304, "block_mismatches": 0,
                                                     "block_entity_mismatches": 0,
                                                     "block_entities": 3,
                                                     "structures": ["minecraft:igloo"]}]}},
  "totals": {"cells": 1966080, "block_mismatches": 0, "block_entity_mismatches": 0,
             "missing_chunks": 0, "extra_chunks": 0, "window_mismatches": 0,
             "missing_seeds": 0, "extra_seeds": 0},
  "samples": [],
  "unknown_biome_quarts": 0
}
```

`samples` holds up to `--sample-limit` (default 20) mismatch records with absolute
position and both sides, so a failure is diagnosable without re-running the comparison.

## M3 — equal-work performance

### What is measured

Per dimension (Overworld, Nether, End) over the signed seed set `0`, `4242`, `-1`, on a
declared chunk window (`3x3` at the origin by default):

* **cold**: an empty `MEGU_DATAPACK_CACHE_DIR` per process — pack data is first-touch;
* **warm**: the same window against the cache directory the cold pass populated;
* **aggregate** (one process per seed): `wall_ms` (process), `phase_ms` (the binary's own
  `[wgdump] N chunks -> … in T` line), `chunks_per_sec`, `ms_per_chunk`, `dump_bytes`,
  `dump_sha256`, `non_air_blocks` (counted from that run's canonical dump);
* **distribution**: one `MEGU_WG_DUMP_N=1` process per chunk, hence real per-chunk
  samples: `p50_ms`, `p95_ms`, `p99_ms`, `max_ms`, `mean_ms`;
* **peak RSS**: `/proc/<pid>/status` `VmHWM` sampled while each process runs;
* **tick budget**: `[tick] observed_tps=… avg_work_ms=… max_work_ms=… over_budget=o/100`
  lines from a live chunk-streaming server (`--tick-log`), parsed by the same regex
  `tools/tick_spike_gate.py` owns.

Per-seed arms are pooled into one dimension-level arm: chunk counts, non-air totals and
phase times are sums (the seeds are separate runs) and the per-chunk percentiles are
recomputed over all pooled samples.

`ticks.p99_ms` is the p99 **of the per-100-tick window maxima**, which is at least the p99
of the individual tick costs (the server never reports individual ticks). Passing it
implies the real p99 passes; `ticks.max_ms` then checks the single worst window.

### Equal-work invariant

Two receipts may be compared **only** when, per dimension, all five fields agree:

```
seeds, chunk_window (origin + n), total_chunks, non_air_blocks, dimension
```

Any difference is a finding and the timings are not compared at all — no
apples-to-oranges speedup. `work.total_chunks` and `work.non_air_blocks` must also equal
the measured arms, so the identity cannot be asserted independently of the measurement.

`non_air_blocks` is the one field vanilla cannot reproduce against itself:
overlapping-feature write ordering (MC-239247) makes two frozen-clock vanilla
runs of the same window differ in their non-air totals. When `--order-contract`
names a `megu-m3-order-contract/1` receipt whose units cover the dimension's
seed set and window **and** whose measured `megu.sha256` equals this receipt's
binary, `non_air_blocks` alone may be excused — and only after the port's pooled
count is confirmed inside the contract's vanilla self-envelope. Every other
field stays strict. The contract's own semantics, evidence tiers, and limits are
authoritative in
[m3-order-tolerant-contract.md](m3-order-tolerant-contract.md); without a covering
contract the invariant above is unchanged and fail-closed.

### M3 acceptance gates

| Gate | Rule |
|---|---|
| schema | `schema == "megu-m3-worldgen-perf/1"` |
| engine | the receipt under test has `engine == "megu"`; a baseline has `engine == "vanilla"` |
| artifact binding | `binary.sha256` is a sha256 digest, `git_sha` is a revision id |
| seed set | at least 3 distinct seeds, including a negative one |
| dimensions | Overworld, Nether and End are all measured |
| measured work | per arm: `chunks > 0`, `non_air_blocks > 0`, `phase_ms`/`wall_ms`/`chunks_per_sec` > 0, peak RSS > 0 |
| distribution | `sample_count >= 3`, `p50 <= p95 <= p99 <= max`, none of them `None` |
| work identity | `work.total_chunks`/`work.non_air_blocks` equal **both** measured arms (cold and warm) |
| self-consistency | both the port receipt and the vanilla baseline must report identical `chunks` and `non_air_blocks` across their own cold and warm passes (pooled and per seed); a baseline that mutates its own chunks between passes cannot prove equal work |
| vanilla runner contract | a `vanilla` baseline must declare `config.runner` matching `tools/m3_worldgen_perf_proof.py --print-vanilla-runner` (`world_policy == "fresh-per-arm"`, `players == 0`, `post_generation_ticks == 0`, `tick_freeze == true`, `randomTickSpeed == 0`, and mutation gamerules disabled so cold and warm measure pure worldgen only) |
| equal work | every field of the invariant matches the vanilla receipt; `non_air_blocks` alone may be order-tolerant for a contract-covered dimension whose port count sits inside the contract's vanilla envelope (see [m3-order-tolerant-contract.md](m3-order-tolerant-contract.md)) |
| throughput | per dimension and per arm, `megu phase_ms / vanilla phase_ms <= --max-ratio` (default `1.0`) |
| tick telemetry | measured, non-empty, `mean_ms <= 50`, `p99_ms <= --max-p99-tick-ms` (default `50.0`), `overrun_rate <= --max-overrun-rate` (default `0.01`) |
| baseline presence | without `--vanilla` the equal-work comparison is unmeasured and the run cannot pass |
| verdict | the recorded `verdict` must agree with the recomputed evidence |

Exit codes: `0` pass, `1` any finding, `2` invalid input (missing binary, unreadable
receipt, no `[wgdump]` phase line, a dump whose chunk count or canonical header count does
not match the window).

### M3 receipt schema (version 1)

```json
{
  "schema": "megu-m3-worldgen-perf/1",
  "engine": "megu",
  "verdict": "PASS | FAIL",
  "findings": ["..."],
  "git_sha": "…",
  "binary": {"path": "…", "sha256": "…"},
  "host": {"platform": "…", "machine": "…", "cpu_count": 8},
  "config": {"seeds": [0, 4242, -1],
             "chunk_window": {"origin": [0, 0], "n": 3},
             "presets": ["overworld", "nether", "end"],
             "tick_budget_ms": 50.0,
             "cache_contract": "cold = empty cache per process; warm = the populated one"},
  "dimensions": {"minecraft:overworld": {
      "preset": "overworld",
      "seeds": [0, 4242, -1],
      "work": {"dimension": "minecraft:overworld", "seeds": [0, 4242, -1],
               "chunk_window": {"origin": [0, 0], "n": 3},
               "total_chunks": 27, "non_air_blocks": 812345},
      "cold": {"wall_ms": 910.2, "phase_ms": 812.4, "chunks": 27,
               "chunks_per_sec": 33.2, "ms_per_chunk": 30.1,
               "p50_ms": 28.4, "p95_ms": 41.2, "p99_ms": 44.0, "max_ms": 45.1,
               "mean_ms": 30.1, "sample_count": 27, "samples_ms": ["…"],
               "peak_rss_mib": 640.5, "non_air_blocks": 812345,
               "dump_bytes": 25165824, "dump_sha256": "…", "seeds_measured": 3},
      "warm": {"…": "same shape"},
      "per_seed": {"0": {"cold": {"…": "…"}, "warm": {"…": "…"}}}}},
  "ticks": {"measured": true, "samples": 12, "ticks": 1200, "mean_ms": 11.5,
            "p95_ms": 25.4, "p99_ms": 44.0, "max_ms": 45.1, "overruns": 0,
            "overrun_rate": 0.0, "min_observed_tps": 19.6, "mean_observed_tps": 19.9,
            "budget_ms": 50.0, "statistic": "p99 of the server's per-100-tick window maxima",
            "source": "…"},
  "totals": {"chunks": 81, "non_air_blocks": 2437035},
  "comparison": {"minecraft:overworld": {"cold": {"megu_phase_ms": 812.4,
                                                  "vanilla_phase_ms": 900.1,
                                                  "ratio": 0.902, "max_ratio": 1.0}}}
}
```

The **vanilla receipt** has the same schema with `engine: "vanilla"` and the same
per-dimension `work`/`cold`/`warm` fields; it is produced by the central vanilla
measurement (the pinned server generating the same window, non-air counted from the saved
world's region files). `ticks` may be absent on the baseline: the tick gate reads the
receipt under test.

## Central invocation

All commands run from the repository root, after the batch build. `TMPDIR` and work
directories on `/data`.

```sh
# 1. M2 coverage matrix (data-driven; writes the plan, prints the counts)
/usr/bin/python3 tools/m2_worldgen_parity_proof.py --plan /data/m2/plan.json

# 2. M2 captures: for every world_slice in the plan, run its `native.argv` with its
#    `native.env` (that is native_fixture.sh with the pinned jar), then produce the port
#    world with its `megu.argv` (`<megu> --export-anvil …`) under the same MEGU_SEED.
# 3. M2 comparison + receipt
/usr/bin/python3 tools/m2_worldgen_parity_proof.py \
    --compare /data/m2/native /data/m2/megu \
    --jar /tmp/carverfresh/server.jar \
    --megu-binary target/release/megu \
    --out /data/m2/receipt.json

# 4. M2 re-verification (independent of the comparison run; binds to the current pack)
/usr/bin/python3 tools/m2_worldgen_parity_proof.py \
    --verify-receipt /data/m2/receipt.json

# 5. M3 measurement (drives the built binary; needs a live streaming log for the tick gate)
/usr/bin/python3 tools/m3_worldgen_perf_proof.py --run \
    --binary target/release/megu \
    --tick-log /data/m3/live-streaming-server.log \
    --vanilla /data/m3/vanilla-receipt.json \
    --out /data/m3/megu-receipt.json

# 6. M3 verification against the equal-work baseline
/usr/bin/python3 tools/m3_worldgen_perf_proof.py \
    --verify-receipt /data/m3/megu-receipt.json \
    --vanilla /data/m3/vanilla-receipt.json \
    --max-ratio 1.0 --max-p99-tick-ms 50.0

# 7. (when vanilla's ordering noise makes non_air_blocks unequal) the
#    order-tolerant contract — collect from a manifest of port + vanilla run
#    worlds, then pass --order-contract to --run/--verify-receipt/--interleaved.
#    Semantics and limits: m3-order-tolerant-contract.md
/usr/bin/python3 tools/m3_order_contract.py collect \
    --manifest /data/m3-order/manifest.json --out /data/m3-order/contract.json
/usr/bin/python3 tools/m3_order_contract.py verify-receipt /data/m3-order/contract.json
```

The `--tick-log` has to come from a live session that actually streams chunks (players
moving outward at view distance ≥ 8); a server that stands idle reports a tick budget
nobody loaded. `tools/tick_spike_gate.py --server-bin <binary> --live-seconds 25` produces
such a log for a bounded run.

## What these receipts do not claim

* M2 says the declared windows match; it does not claim all seeds or all coordinates.
  Anything outside the plan's seeds and windows stays unverified, and the receipt lists
  what it covered.
* M2's biome coverage is measured from native chunks; a biome absent from the captured
  windows is a finding, never an exemption.
* M3 measures the offline generation path the binary's dump contract exposes plus the
  live tick budget. It does not claim throughput under arbitrary player load, and the
  ratio gate is meaningful only on the declared equal work. Where the order-tolerant
  contract excuses `non_air_blocks`, the port's count is bounded by the vanilla
  self-envelope the contract measured — not by bit equality, which vanilla itself
  cannot reproduce.
* Neither harness asserts that a *future* change is still parity: a receipt is evidence
  for the artifact sha and revision it records.
