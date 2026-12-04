# M3 order-tolerant parity contract

Status: implementation contract for the [worldgen parity programme](README.md),
amending the M3 equal-work invariant in
[m2-m3-proof-contract.md](m2-m3-proof-contract.md). This document is the authority
for what `tools/m3_order_contract.py` proves, which evidence tiers a unit must
clear, and the exact commands central runs. It declares gates, not results: a
receipt either carries the evidence below or it is `FAIL`.

## Why the contract exists

Vanilla worldgen is **nondeterministic even with a frozen clock**. Overlapping
feature passes resolve contested block writes in wall-clock-derived order
(MC-239247), so two vanilla runs of the same `(seed, dimension, chunk window)`
produce different cells and different non-air totals. Measured on the wave-11
probe at chunk `(-28,45)`, seed `0`: vanilla-A vs vanilla-B differed by **2,153
cells** (2,088 tree-class, y 64–111, 525 on the border ring), while the port sat
*inside* that noise envelope (port vs vanilla-B **1,938** < vanilla-A vs
vanilla-B **2,153**).

Byte-exact vanilla-vs-port cell equality is therefore **impossible even in
principle** — vanilla cannot reproduce itself. The M3 equal-work contract's
`non_air_blocks` equality, which assumes the same inputs produce the same count,
cannot hold against a nondeterministic reference. This contract replaces that
impossible requirement with one that is sensitive to real implementation defects
(wrong noise, wrong placement logic, wrong block palettes) but insensitive to
overlap-ordering noise.

This is the M3-level generalisation of
[finite-acceptance-set.md Revision 1](finite-acceptance-set.md): population order
is a *discipline* (level-priority plus a declared tie-break), not a bit-exact
schedule, and order is an *input* (`MEGU_POP_ORDER`) rather than an emergent
property the port must guess.

## Work unit and evidence tiers

The contract is evaluated per **work unit** — one `(dimension, seed,
chunk_window, y_window)`. Each unit carries three evidence tiers; a unit `PASS`es
only when every tier it can measure is clean.

### Tier 1 — order-free invariants (always required when worlds are supplied)

These are pure functions of `(seed, dimension, position)` and **cannot be moved
by feature-write ordering**, so any difference is a real defect:

* **chunk set** — every declared `(cx, cz)` in the window must load on both
  sides; a missing chunk is a hard error, never a skipped comparison.
* **structure-start names** — `structures.starts` keys per chunk must be
  identical between the port and every vanilla run.
* **biome quart assignment** — the per-section 16-name biome palette (`quarts`)
  must be identical. Biomes are noise-determined before features run.

A run may declare only `non_air_blocks` with no world; then the invariant payload
is legitimately absent and the unit degrades to the count-level contract. A
declared count that disagrees with the world's measured count is a stale
manifest and fails closed (`ContractError`, exit 2).

### Tier 2 — vanilla self-envelope (required)

The port's non-air total must lie inside the range the vanilla runs themselves
produced:

```
min(vanilla non_air) <= port non_air <= max(vanilla non_air)
```

`config.min_vanilla_runs` (default **2**) bounds how thin this envelope may be —
a single vanilla sample is not an envelope, it is a point. When worlds are
supplied, the **cell envelope** additionally requires the port's *nearest*
cell distance to any vanilla run to be `<=` the *largest* vanilla-vs-vanilla cell
distance: a port further from every vanilla run than vanilla runs are from each
other is a defect signal, not ordering noise.

### Tier 3 — canonical-order replay (the strong check, when supplied)

When a recorded decoration order (`order_tsv`) and a port artifact produced
under it are declared, the port replayed under a vanilla run's recorded
population order must reproduce that run's **cells exactly** (`diffs == 0`).
With ordering controlled on both sides, any remaining difference is an
implementation defect — this is the check that catches a wrong-noise or
wrong-palette bug the envelope would miss.

The replay is bound to its vanilla run by hashing: `sha256(order_tsv)` on the
replay side must equal `sha256(order_tsv)` recorded for the target vanilla run.
A replay whose order file hashes differently is not bound to the recorded order
and fails closed. When a unit has canonical replays, the free-running cell
envelope is informational only — the replay is the stronger check.

## Manifest and receipt schemas

`collect` reads a `megu-m3-order-manifest/1` and writes a
`megu-m3-order-contract/1` receipt.

Manifest:

```json
{
  "schema": "megu-m3-order-manifest/1",
  "git_sha": "…", "jar": {"path": "…", "sha1": "…"},
  "megu": {"sha256": "…"},
  "config": {
    "seeds": [0, 4242, -1],
    "chunk_window": {"origin": [0, 0], "n": 3},
    "y_window": {"min_y": -64, "height": 384},
    "min_vanilla_runs": 2,
    "dimensions": {"minecraft:overworld": {"preset": "overworld"}}
  },
  "units": [{
    "dimension": "minecraft:overworld", "seed": 0,
    "port": {"world": "…", "order_binding": "default",
             "replays": [{"vanilla_run": "a", "world": "…",
                          "order_tsv": "…"}]},
    "vanilla_runs": [
      {"label": "a", "world": "…", "order_tsv": "…", "order_sha256": "…"},
      {"label": "b", "world": "…"}
    ],
    "canonical_replays": [{"vanilla_run": "a", "world": "…", "order_tsv": "…"}]
  }]
}
```

Each `vanilla_runs[]` / `port` / `canonical_replays[]` entry names either a
`world` (an Anvil dimension directory read through `chunk_triage`) or a bare
`non_air_blocks` count. `order_tsv` is the recorded population-order file;
`order_sha256` may pin it and is verified against the file's real hash.

Receipt: schema `megu-m3-order-contract/1` carries `verdict`, `findings`,
`config`, per-unit records under `units` keyed `"<dimension>/<seed>"`, and
`dimensions` rollups (`verdict`, `seeds`, pooled `non_air_min`/`non_air_max`).
Each unit records the port's `non_air`/`structure_starts`/`biomes`, every vanilla
run's `non_air`/`structure_starts`/`biomes`, `cell_metrics`
(`port_vs_vanilla` / `vanilla_pairs` diff counts with `air_boundary`/`content`
splits), `non_air_envelope`, `cell_envelope`, and `canonical_replays` diffs. The
invariant payloads are recorded **precisely so `verify-receipt` needs no worlds**
and can re-derive every verdict from the metrics alone.

`verify-receipt` is fail-closed: it re-checks the schema, `git_sha`, the `megu`
binary sha256, re-derives each unit's envelope and cell-envelope verdicts from
the recorded samples, confirms every recorded `PASS` agrees with its metrics,
and confirms dimension rollups and the overall verdict are consistent. A forged
or incomplete receipt fails; a recorded `FAIL` is never upgraded without
re-collecting.

## Integration with the M3 verifier

`tools/m3_worldgen_perf_proof.py` accepts `--order-contract PATH` on `--run`,
`--verify-receipt`, and `--interleaved`. When a contract receipt is supplied:

* `_order_contract_coverage` maps each contract `PASS` dimension whose measured
  port non-air also lies inside the pooled vanilla envelope to a *tolerant*
  dimension. The pooled envelope is the sum of per-seed envelopes, matching how
  `work.non_air_blocks` pools seeds.
* For a tolerant dimension, `non_air_blocks` is **excused** from strict equality
  in `equal_work_findings`, `self_consistency_findings`, and the per-arm
  `unequal work` check — but only after the port's own `work.non_air_blocks` is
  confirmed inside the envelope. A port count outside the envelope produces an
  explicit finding and the strict checks stay on.
* The contract must name the **same binary**: `contract.megu.sha256` must equal
  the receipt's `binary.sha256`, or coverage is refused and strict equality
  applies. A contract measured on a different build says nothing about this port.
* A dimension the contract does not cover — absent, `FAIL`, wrong seed set,
  wrong window, or no envelope — falls back to strict `non_air_blocks` equality.
  Coverage is opt-in per dimension and never weakens the other four equal-work
  fields (`seeds`, `chunk_window`, `total_chunks`, `dimension`, `y_window`).
* `interleaved_summary` applies the per-`(dimension, seed)` envelope so an
  AB/BA pair whose non-air differs only by ordering noise still counts as equal
  work, flagged `non_air_order_tolerant`.

## What the contract proves — and what it cannot

**Proves**, per covered `(dimension, seed, window)`:

* the port generates the same *kind* and *amount* of world vanilla produces —
  non-air inside the vanilla self-envelope, cell distance within the
  vanilla-vs-vanilla floor;
* order-free structure (starts, biome quarts, chunk set) is identical — these
  cannot be moved by ordering, so a match is real parity evidence;
* when a canonical replay is supplied, the port reproduces a vanilla run
  cell-for-cell under a controlled order — catching wrong noise, placement, or
  palette that the envelope alone would miss.

**Cannot prove**:

* it does **not** claim bit-exact cell equality against live vanilla — that is
  impossible even for vanilla against itself;
* the envelope bounds *how much* world the port may differ by, not *which* cells
  — a port could swap one solid block for another and stay inside the count;
* coverage is per declared `(dimension, seed, window)` — anything outside the
  manifest's units stays unverified, exactly as the M2 receipt's coverage caveat;
* the contract is evidence for the `megu.sha256` and `git_sha` it records; a
  future binary is not covered until re-collected;
* `verify-receipt` re-derives verdicts from recorded metrics; it does not
  re-measure worlds, so it proves the receipt is self-consistent and fail-closed,
  not that the worlds still exist.

## Central invocation

All commands run from the repository root. `TMPDIR` and work directories on
`/data`.

```sh
# 1. Collect the contract receipt from a manifest of port + vanilla run worlds.
/usr/bin/python3 tools/m3_order_contract.py collect \
    --manifest /data/m3-order/manifest.json \
    --out /data/m3-order/contract.json

# 2. Re-verify the receipt independently (no worlds needed; fails closed).
/usr/bin/python3 tools/m3_order_contract.py verify-receipt \
    /data/m3-order/contract.json

# 3. Self-test the verdict math (hermetic, no worlds).
/usr/bin/python3 tools/m3_order_contract.py --self-test

# 4. M3 measurement with the contract bound to the binary.
/usr/bin/python3 tools/m3_worldgen_perf_proof.py --run \
    --binary target/release/megu \
    --tick-log /data/m3/live-streaming-server.log \
    --vanilla /data/m3/vanilla-receipt.json \
    --order-contract /data/m3-order/contract.json \
    --out /data/m3/megu-receipt.json

# 5. M3 verification — non_air_blocks is order-tolerant only for covered dims.
/usr/bin/python3 tools/m3_worldgen_perf_proof.py \
    --verify-receipt /data/m3/megu-receipt.json \
    --vanilla /data/m3/vanilla-receipt.json \
    --order-contract /data/m3-order/contract.json \
    --max-ratio 1.0 --max-p99-tick-ms 50.0
```

The contract receipt must be collected from the **same binary sha256** the M3
receipt records; collect it after the batch build, before `--verify-receipt`.
