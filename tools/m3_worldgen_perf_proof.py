#!/usr/bin/env python3
"""M3 equal-work worldgen performance proof: cold/warm generation, tick budget, ratio gate.

    tools/m3_worldgen_perf_proof.py --run --binary target/release/megu \
        --tick-log <live-streaming-server.log> --out <megu-receipt.json>
    tools/m3_worldgen_perf_proof.py --run-vanilla --jar <server.jar> \
        --out <vanilla-receipt.json> [--java <java>] [--fixture-base <dir>]
    tools/m3_worldgen_perf_proof.py --interleaved --binary target/release/megu \
        --jar <server.jar> --out-dir <dir> [--rounds 2] [--live-tick-seconds 20]
    tools/m3_worldgen_perf_proof.py --verify-receipt <megu.json> --vanilla <vanilla.json> \
        [--max-ratio 1.0] [--max-p99-tick-ms 50.0]
    tools/m3_worldgen_perf_proof.py --print-vanilla-runner

Why this exists: "the port generates as fast as vanilla" is a comparison, and a
comparison is only a measurement when both sides did the same work. This harness
therefore carries the work identity with every number it records - seed set, dimension,
chunk window, total chunks and non-air blocks - and the verifier compares the Megu
receipt against the vanilla receipt **only** when those five fields agree. A faster
number over fewer chunks, a different seed or a lighter window is not a speedup; it is
a finding.

What `--run` measures, per dimension (Overworld, Nether, End), over the declared signed
seed set:

* **aggregate**: one process generates the whole window from one datapack-cache state.
  `wall_ms` is the process, `phase_ms` is the binary's own
  `[wgdump] N chunks -> ... in T` line (the generation loop only), `chunks_per_sec` is
  the window over the phase time, and `non_air_blocks` is counted from that same run's
  canonical dump, so the work identity is measured rather than asserted;
* **cold**: a fresh, empty `MEGU_DATAPACK_CACHE_DIR` per process (pack data is
  first-touch) and one process per chunk (`MEGU_WG_DUMP_N=1`), which is what gives a
  real per-chunk distribution instead of one average;
* **warm**: the same per-chunk runs against the one cache directory the cold pass
  populated (the two arms differ in cache state and in nothing else);
* **peak RSS**: sampled from `/proc/<pid>/status` `VmHWM` while each process runs, so
  the number is that process's high-water mark and not a host-wide maximum.

Nothing in between the two arms is allowed to change the measured world, so the pair must
report the *same* non-air total and the harness treats a difference as a failed
measurement rather than as evidence (`self_consistency_findings`). That gate is applied to
both receipts, because the port and the baseline can each break it:

* the port's dump is generated from (seed, dimension, window) and saves nothing in between,
  so its cold and warm passes agree by construction;
* a vanilla baseline is a *saved world*, and a running server mutates a saved world. If the
  runner leaves a player in, keeps `randomTickSpeed` on, lets weather precipitation run, or
  reuses the world directory the cold pass wrote, then the counted window holds worldgen
  **plus** live simulation, and two passes disagree — vanilla's tick RNG is not derived from
  the world seed, so the drift is not even reproducible. `VANILLA_RUNNER_RECIPE` (printed by
  `--print-vanilla-runner`) is the recipe the harness requires the baseline to declare in
  `config.runner`; a baseline that does not declare it cannot show its window was pure
  worldgen.

Worldgen itself is **not** a pure function of (seed, dimension, window): overlapping
feature passes resolve contested writes in wall-clock-derived order (MC-239247), so even a
frozen-clock vanilla baseline disagrees with itself run to run — measured at ~2k contested
cells on a jungle chunk, ~40 non-air blocks on the M3 window. `non_air_blocks` is therefore
not an exact-equality work field; it is compared against the *vanilla self-envelope* the
order-tolerant contract (`tools/m3_order_contract.py`, schema
`megu-m3-order-contract/1`) measures from K independent vanilla runs. Pass `--order-contract`
to `--verify-receipt`/`--run`/`--interleaved` to make that substitution; without it the
strict equality stands and fails closed, because an unbounded nondeterministic field cannot
be called equal work. Live-tick mutation is still caught independently by
`vanilla_runner_findings` (the frozen recipe) and by the contract's cell/canonical checks —
count drift alone no longer reads as mutation once ordering is accounted for.

`p99_ms` in the tick section needs one explanation. The working server reports rolling
tick health once per 100 ticks (`[tick] observed_tps=... avg_work_ms=... max_work_ms=...
over_budget=o/100`), i.e. a mean and a maximum per window, never individual ticks. The
harness gates on the p99 **of the window maxima**, a statistic that is at least the p99
of the individual tick costs, so passing it implies the real p99 passes. The `max_ms`
gate then checks the single worst window.

Two more modes close the other two halves of the comparison, because a baseline produced
by a running server is a baseline measured against a moving world (`vanilla-receipt.json`
drifted 177 non-air blocks on seed `0` between its two passes, which is why that receipt
never verified):

* **`--run-vanilla`** produces the baseline itself: the pinned 1.21.1 bundler, driven over
  its own console exactly as `tools/carve-agent/native_fixture.sh` drives it (no agent, no
  mod, no patched jar), with `VANILLA_RUNNER_RECIPE` in force - a fresh world directory per
  arm, zero players, zero post-generation ticks, the mutation gamerules off, and `tick
  freeze` held from before the `forceload` through `stop` so the saved window is pure
  worldgen (a ticking window let scheduled fluid ticks and precipitation add cells the
  port's dump never produces - the 177-block drift and the non-air mismatches this gate
  was built for). `phase_ms` is
  the wall time from the console marker before the `forceload` of the window to the moment
  every chunk of it answers `if loaded`, i.e. the same generation-only phase the port's own
  `[wgdump]` line reports; JVM startup and the save are recorded beside it, never inside it.

  A window the server already generated is not a generation measurement: vanilla builds its
  spawn area during startup, so both modes take `--window-origin x,z` (the equal-work gate
  compares it) and a window that answers `if loaded` before the forceload fails closed
  instead of being timed.
* **`--interleaved`** runs the two engines as **alternating A/B pairs per round**, with the
  order swapped every round (ABBA), so a thermal or load drift on the host lands on both
  engines instead of on whichever ran second. Each pair records its order and timestamps,
  and the summary carries per-pair ratios, the median/mean ratio, and the 4% noise-floor
  classification from `specs/PLAN.md` (`FASTER` below `0.96`, `WITHIN_NOISE` in
  `0.96..=1.04`, `SLOWER` above `1.04`). With `--live-tick-seconds` it also launches the
  built binary on an ephemeral port, captures its own `[tick]` telemetry into
  `live-streaming-server.log`, and feeds that log into the 50 ms gate, so the tick evidence
  comes from the same artifact as the throughput number.

Both sides count non-air with **one** definition (`AIR_DEFINITION`): a cell whose state is
not `minecraft:air`, `minecraft:cave_air` or `minecraft:void_air` - vanilla's own
`isAir()` - over the dimension type's stored window (`worldgen/world_preset/normal.json`
-> `dimension_type`), which is the window the port dumps by default
(`MEGU_WG_DUMP_WINDOW=world`). The port's dump rows are filtered by their state name and
the baseline's saved chunks are counted by `tools/chunk_triage.py`, so the totals are the
same quantity and not two similar ones.

`--run` never invokes cargo and never builds anything: it drives an already built
binary through the environment variables the binary already reads (`MEGU_WG_DUMP*`,
`MEGU_WG_PRESET`, `MEGU_SEED`, `MEGU_DATAPACK_CACHE_DIR`). The vanilla receipt is
produced once by the central measurement (schema in
`specs/worldgen-parity/m2-m3-proof-contract.md`) and passed to the verifier; that
measurement has to follow `VANILLA_RUNNER_RECIPE` and record it in `config.runner`, or
the verifier rejects the baseline as impure worldgen.

Exit codes:
  0  receipt written and PASS, or verification passed
  1  a gate failed (unequal work, ratio regression, tick budget overrun)
  2  invalid input: missing binary, unreadable receipt, unreproducible measurement
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
sys.path.insert(0, str(TOOLS))
import chunk_triage  # noqa: E402
import m2_worldgen_parity_proof as m2  # noqa: E402
import m3_order_contract as moc  # noqa: E402
import perf_bench  # noqa: E402
import tick_spike_gate  # noqa: E402
import vanilla_java  # noqa: E402

SCHEMA = "megu-m3-worldgen-perf/1"
INTERLEAVED_SCHEMA = "megu-m3-interleaved-ab/1"
# The binary's own preset contract (`MEGU_WG_PRESET`), not a vanilla content list.
PRESETS = (
    ("minecraft:overworld", "overworld"),
    ("minecraft:the_nether", "nether"),
    ("minecraft:the_end", "end"),
)
SEEDS = (0, 4242, -1)
CHUNK_WINDOW = {"origin": [0, 0], "n": 3}
# The server promises 50 ms per tick at 20 TPS; `src/tick_stats.rs` is its owner.
TICK_BUDGET_MS = 50.0
DEFAULT_MAX_RATIO = 1.0
DEFAULT_MAX_OVERRUN_RATE = 0.01
MIN_SAMPLES = 3
# `specs/PLAN.md`: the noise floor is 4%, and an improvement under x1.10 is not claimed.
NOISE_FLOOR = 0.04
CLAIM_RATIO = 0.90
DEFAULT_ROUNDS = 2
# The server reports `[tick]` once per 100 ticks, so three windows need >= 300 ticks
# (~15 s at 20 TPS); 16 s is the smallest window that can satisfy the gate.
TICK_WINDOW_TICKS = 100
LIVE_TICK_MIN_WINDOWS = 3
# 300 ticks is 15.0 s of wall clock at 20 TPS; the extra second is the tick the last window
# is still completing, so a capture at the floor cannot end one window short.
MIN_LIVE_TICK_SECONDS = TICK_WINDOW_TICKS * LIVE_TICK_MIN_WINDOWS / 20.0 + 1.0
SPAWN_GUARD_REASON = (
    "the chunk already answered `if loaded` before the forceload phase, so the server "
    "generated it during spawn preparation. Timing it would measure a disk load, not "
    "generation: move the window away from the world spawn with --window-origin x,z")
SPAWN_CHUNK_HINT = (
    "the window contains chunk (0,0), which is where the server anchors the world spawn and "
    "generates its spawn area during startup; every chunk of that area would be timed as a "
    "disk load instead of generation. Pass the same --window-origin x,z to the port's "
    "measurement as well (the equal-work gate compares the window origin), for example "
    "--window-origin 200,200; the runtime guard checks every chunk too")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
GIT_SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")
# `# chunk <cx>,<cz> min_y <y> height <h> cells <n>` — the header the binary's own
# canonical dump writer emits (`src/main.rs`, `MEGU_WG_DUMP_CANON`).
CANON_HEADER_RE = re.compile(
    r"^# chunk (-?\d+),(-?\d+) min_y (-?\d+) height (\d+) cells (\d+)$")

# One definition of "air" for both engines. `minecraft:air`, `minecraft:cave_air` and
# `minecraft:void_air` are the states vanilla's `isAir()` answers true for, and
# `tools/chunk_triage.py` is where this tree already keeps that set; importing it keeps the
# harness from growing a second, slightly different membership list.
AIR_STATES = chunk_triage.AIR_STATES
AIR_DEFINITION = (
    "non-air = a cell whose block state is not one of " + ", ".join(AIR_STATES) +
    " (vanilla `isAir()`), counted over the dimension type's stored window on both sides: "
    "the port's canonical dump rows by state name, the baseline's saved chunks by "
    "tools/chunk_triage.py")
DEFAULT_JAVA_ARGS = ("-Xmx2G", "-Xms512M")
JAVA_CANDIDATES = ("/usr/lib/jvm/java-21-openjdk/bin/java",)
# One `if loaded` probe costs a tick of server work, so the phase clock is read at that
# granularity; the receipt records it instead of pretending to sub-tick resolution.
TICK_POLL_S = 0.01
PROBE_REASK_S = 0.25
PHASE_START_TOKEN = "MC_M3_PHASE_START"


class PerfError(Exception):
    """Invalid input, or a measurement that cannot be trusted: exit 2, never a pass."""


# --------------------------------------------------------------------------- helpers


def canonical_json(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def sha1_file(path):
    digest = hashlib.sha1()
    with Path(path).open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def percentile(values, quantile):
    """Linear-interpolated percentile; `None` for no samples (never a fake zero)."""
    ordered = sorted(float(value) for value in values)
    if not ordered:
        return None
    if len(ordered) == 1:
        return ordered[0]
    position = (len(ordered) - 1) * (float(quantile) / 100.0)
    low = int(position)
    high = min(low + 1, len(ordered) - 1)
    return ordered[low] + (ordered[high] - ordered[low]) * (position - low)


def distribution(values):
    """`n`/`p50`/`p95`/`p99`/`max` for a per-chunk millisecond sample list."""
    samples = [float(value) for value in values]
    if not samples:
        return {"n": 0}
    return {
        "n": len(samples),
        "p50_ms": percentile(samples, 50),
        "p95_ms": percentile(samples, 95),
        "p99_ms": percentile(samples, 99),
        "max_ms": max(samples),
        "mean_ms": sum(samples) / len(samples),
    }


def window_chunks(window):
    origin = window["origin"]
    n = int(window["n"])
    return [(int(origin[0]) + dx, int(origin[1]) + dz) for dz in range(n) for dx in range(n)]


def window_pair(y_window):
    """`(min_y, height)` from a recorded window dict, or `None` when it was not measured."""
    if not y_window:
        return None
    return (int(y_window["min_y"]), int(y_window["height"]))


def work_identity(dimension, seeds, window, total_chunks, non_air_blocks, y_window=None):
    """The fields two receipts must share before their timings may be compared.

    `y_window` is optional because it is only recorded where both sides can prove it (the
    port's own dump header and the baseline's counted window); when it is present on both
    receipts it is compared like every other field, since a totals equality over different
    rectangles would be a coincidence rather than equal work.
    """
    identity = {
        "dimension": dimension,
        "seeds": sorted(int(seed) for seed in seeds),
        "chunk_window": {"origin": [int(window["origin"][0]), int(window["origin"][1])],
                         "n": int(window["n"])},
        "total_chunks": int(total_chunks),
        "non_air_blocks": int(non_air_blocks),
    }
    if y_window is not None:
        identity["y_window"] = {"min_y": int(y_window[0]), "height": int(y_window[1])}
    return identity


def equal_work_findings(left, right, label, hint="", excuse_fields=()):
    """Compare two work identities field by field; any difference is a finding.

    `excuse_fields` names fields the order-tolerant contract has already bounded
    (today only `non_air_blocks`, the one field vanilla itself cannot reproduce).
    An excused field is still compared for *presence* — a missing value is never
    silently equal — but a measured difference inside the contract's envelope is
    not unequal work.
    """
    findings = []
    for field in ("seeds", "chunk_window", "total_chunks", "non_air_blocks", "y_window"):
        if field == "y_window" and (left.get(field) is None or right.get(field) is None):
            # Compared only when both sides prove the rectangle. A receipt written before
            # the window was recorded has none to disagree with, and an absent field is not
            # unequal work; when both are present they must match.
            continue
        if left.get(field) != right.get(field):
            if field in excuse_fields:
                continue
            findings.append(
                f"{label}: unequal work on `{field}`: megu={left.get(field)!r} "
                f"vanilla={right.get(field)!r}{hint}")
    return findings


# ------------------------------------------------------------- baseline self-consistency

# A baseline measured with a live server is a baseline measured against a moving world.
# These are the settings that keep vanilla's own simulation away from the counted window,
# and the harness requires the vanilla receipt to declare them in `config.runner`.
VANILLA_RUNNER_RECIPE = {
    "world_policy": "fresh-per-arm",
    "post_generation_ticks": 0,
    "players": 0,
    # `tick freeze` is what makes `post_generation_ticks: 0` true rather than aspirational:
    # gamerules cannot stop the scheduled block/fluid ticks worldgen queues (fluid spread is
    # the observed drift), and a forceloaded chunk is entity-ticking, so every tick between
    # generation and save mutates the counted window. Freezing stops `ServerLevel.tick`
    # entirely (weather, scheduled block/fluid ticks, raids, entities, chunk ticks,
    # precipitation) while `ServerChunkCache.tick` keeps promoting and draining generation
    # tasks - the same contract `tools/carve-agent/native_fixture.sh` captures M2 with.
    "tick_freeze": True,
    "gamerules": {
        "randomTickSpeed": 0,
        "doFireTick": False,
        "doWeatherCycle": False,
        "doMobSpawning": False,
        "mobGriefing": False,
        "doTraderSpawning": False,
        "doPatrolSpawning": False,
        "doWardenSpawning": False,
        "doInsomnia": False,
        "naturalRegeneration": False,
        "waterSourceConversion": False,
        "lavaSourceConversion": False,
        "doVinesSpread": False,
    },
    "server_properties": {
        "level-type": "minecraft:normal",
        "generate-structures": True,
        "spawn-protection": 0,
        "view-distance": 10,
        "simulation-distance": 10,
    },
}
# A world directory may be reused *within* a pass (per-chunk processes need the same world
# to be loadable) but never *between* the two passes: a warm pass that finds the chunks
# already generated is not measuring chunk generation at all.
WORLD_POLICIES = ("fresh-per-arm", "fresh-per-process")


def pass_drift_pairs(row):
    """`(label, cold, warm)` for every non-air total the arm pair reports.

    The pooled pair is always checked; `per_seed` pairs are checked too when the receipt
    carries them, because the drift is what names the seed that moved (`0` in the failure
    that motivated this gate).
    """
    cold = row.get("cold") or {}
    warm = row.get("warm") or {}
    pairs = [("pooled", cold.get("non_air_blocks"), warm.get("non_air_blocks"))]
    per_seed = row.get("per_seed") or {}
    for seed in sorted(per_seed, key=str):
        entry = per_seed[seed] or {}
        pairs.append((f"seed {seed}",
                      (entry.get("cold") or {}).get("non_air_blocks"),
                      (entry.get("warm") or {}).get("non_air_blocks")))
    return pairs


def drifting_dimensions(dimensions):
    """Dimensions whose own cold and warm passes disagree (chunk count or non-air)."""
    drifting = set()
    for dimension_id, row in (dimensions or {}).items():
        if not isinstance(row, dict):
            continue
        cold = row.get("cold") or {}
        warm = row.get("warm") or {}
        if cold.get("chunks") != warm.get("chunks"):
            drifting.add(dimension_id)
            continue
        for _label, left, right in pass_drift_pairs(row):
            if left is not None and right is not None and int(left) != int(right):
                drifting.add(dimension_id)
                break
    return drifting


def work_identity_findings(dimension_id, row, *, excuse_non_air=False):
    """`work` is what the comparison is keyed on, so it must be both measured arms.

    `excuse_non_air` is set only for a vanilla dimension the order-tolerant
    contract covers: there `work.non_air_blocks` records the cold sample and the
    warm sample may legitimately differ by ordering noise, so the non-air
    identity check is bounded by the contract's envelope instead of equality.
    """
    findings = []
    work = row.get("work") or {}
    if work.get("total_chunks") is None:
        return findings
    for arm_name in ("cold", "warm"):
        arm = row.get(arm_name) or {}
        if not arm:
            continue
        measured_chunks = int(arm.get("chunks") or 0)
        if int(work["total_chunks"]) != measured_chunks:
            findings.append(
                f"{dimension_id}: work.total_chunks {work.get('total_chunks')} is not the "
                f"measured {arm_name} {arm.get('chunks')} chunk(s)")
        if excuse_non_air or work.get("non_air_blocks") is None:
            continue
        measured_non_air = int(arm.get("non_air_blocks") or 0)
        if int(work["non_air_blocks"]) != measured_non_air:
            findings.append(
                f"{dimension_id}: work.non_air_blocks {work.get('non_air_blocks')} is not the "
                f"measured {arm_name} {arm.get('non_air_blocks')}")
    return findings


def self_consistency_findings(engine, dimensions, *, order_tolerant_dims=None):
    """Both passes of one engine must report the same work on the same window.

    Worldgen is *not* a pure function of (seed, dimension, window): overlapping
    feature passes order contested writes by wall-clock (MC-239247), so a frozen
    vanilla baseline disagrees with itself on non-air by ordering noise. For a
    dimension the order-tolerant contract covers (`order_tolerant_dims`), that
    non-air drift is expected and bounded by the contract's envelope — it is
    excused here, while chunk-count drift (which ordering cannot move) still
    fails. The port (megu) is deterministic and is never excused.
    """
    who = "the vanilla baseline" if engine == "vanilla" else "the port (megu)"
    remedy = ("re-measure the baseline with the recipe `--print-vanilla-runner` prints"
              if engine == "vanilla"
              else "the port's dump must be a pure function of (seed, dimension, window)")
    tolerant = set(order_tolerant_dims or ())
    findings = []
    for dimension_id in sorted(dimensions or {}):
        row = dimensions[dimension_id]
        if not isinstance(row, dict):
            continue
        excuse = engine == "vanilla" and dimension_id in tolerant
        findings.extend(work_identity_findings(dimension_id, row,
                                               excuse_non_air=excuse))
        cold = row.get("cold") or {}
        warm = row.get("warm") or {}
        if cold.get("chunks") != warm.get("chunks"):
            findings.append(
                f"{dimension_id}: {who} measured a different chunk count in its own two "
                f"passes (cold {cold.get('chunks')}, warm {warm.get('chunks')}); the pair is "
                "not the same work")
        if excuse:
            # non-air self-drift on a contract-covered vanilla dimension is
            # ordering noise, already bounded by the contract envelope.
            continue
        for label, left, right in pass_drift_pairs(row):
            if left is None or right is None or int(left) == int(right):
                continue
            delta = int(left) - int(right)
            direction = (f"cold exceeds warm by {delta}" if delta > 0
                         else f"cold is {-delta} below warm")
            findings.append(
                f"{dimension_id}/{label}: {who} disagrees with itself on non-air blocks: "
                f"cold {int(left)}, warm {int(right)} ({direction}). Worldgen "
                "is a pure function of (seed, dimension, window), so two passes over the same "
                "window cannot differ: the measured world was mutated after generation (live "
                "ticks, weather precipitation, fluid or mob activity) or a pass reused the "
                f"other's world directory. No ratio is claimed for this work; {remedy}.")
    return findings


def vanilla_runner_findings(vanilla):
    """A baseline that cannot prove its window was pure worldgen is not a baseline."""
    findings = []
    runner = (vanilla.get("config") or {}).get("runner")
    if not isinstance(runner, dict):
        findings.append(
            "the vanilla baseline declares no `config.runner`, so the receipt cannot show its "
            "measured window was pure worldgen; a running server mutates the window between "
            "generation and save, which makes the baseline's own cold and warm passes disagree. "
            "Re-measure it with the recipe `--print-vanilla-runner` prints.")
        return findings
    policy = str(runner.get("world_policy") or "").strip().lower()
    if policy not in WORLD_POLICIES:
        findings.append(
            f"the vanilla baseline's runner world_policy is {runner.get('world_policy')!r}, not "
            f"one of {list(WORLD_POLICIES)}; a warm pass over a world directory the cold pass "
            "already generated is not chunk generation")
    ticks = runner.get("post_generation_ticks")
    if ticks != 0:
        findings.append(
            f"the vanilla baseline declares {ticks!r} post-generation tick(s); the window has to "
            "be saved the moment it is full, or the count includes live simulation")
    if runner.get("players") != 0:
        findings.append(
            f"the vanilla baseline declares {runner.get('players')!r} player(s) in the world; a "
            "joined player loads, spawns and ticks the measured window")
    if runner.get("tick_freeze") is not True:
        findings.append(
            "the vanilla baseline does not declare `tick_freeze`; without `tick freeze` the "
            "forceloaded window keeps ticking between generation and save, so scheduled "
            "block/fluid ticks queued by worldgen (fluid spread), precipitation and entity "
            "ticks mutate the counted cells - the drift this gate exists to reject")
    gamerules = runner.get("gamerules")
    if not isinstance(gamerules, dict):
        findings.append("the vanilla baseline's runner declares no gamerules; the mutation "
                        "switches (at least `randomTickSpeed`) must be recorded")
        return findings
    speed = gamerules.get("randomTickSpeed")
    if speed != 0:
        findings.append(
            f"the vanilla baseline's runner sets randomTickSpeed={speed!r}, not 0; random ticks "
            "grow crops, spread grass, decay leaves, melt snow and flow fluids inside the "
            "counted window")
    return findings


# ------------------------------------------------------------------- process driving


def _peak_rss_sampler(proc, stop, peak):
    """Poll `/proc/<pid>/status` VmHWM until the process exits."""
    path = f"/proc/{proc.pid}/status"
    while not stop.is_set():
        try:
            with open(path, encoding="utf-8", errors="replace") as handle:
                for line in handle:
                    if line.startswith("VmHWM:"):
                        peak[0] = max(peak[0], int(line.split()[1]))
                        break
        except OSError:
            return
        time.sleep(0.02)


def run_process(argv, env, cwd, timeout_s):
    """Run one child, returning (returncode, stdout, stderr, wall_ms, peak_rss_mib)."""
    started = time.monotonic()
    peak = [0]
    stop = threading.Event()
    proc = subprocess.Popen(argv, cwd=str(cwd), env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, text=True, errors="replace")
    sampler = threading.Thread(target=_peak_rss_sampler, args=(proc, stop, peak), daemon=True)
    sampler.start()
    try:
        stdout, stderr = proc.communicate(timeout=timeout_s)
    except subprocess.TimeoutExpired as exc:
        proc.kill()
        stdout, stderr = proc.communicate()
        stop.set()
        sampler.join(timeout=1)
        raise PerfError(f"measurement exceeded {timeout_s}s: {' '.join(argv)}") from exc
    stop.set()
    sampler.join(timeout=1)
    wall_ms = (time.monotonic() - started) * 1000.0
    return proc.returncode, stdout, stderr, wall_ms, peak[0] / 1024.0


def dump_env(binary_env, preset, seed, dump_n, origin, cache_dir, dump_path, canon_path):
    env = {key: value for key, value in os.environ.items() if not key.startswith("MEGU_WG_")}
    env.pop("MEGU_M3_PROFILE", None)
    env.update({
        "MEGU_SEED": str(seed),
        "MEGU_WG_PRESET": preset,
        "MEGU_WG_PROFILE": "0",
        "MEGU_WG_DUMP": str(dump_path),
        "MEGU_WG_DUMP_CANON": str(canon_path),
        "MEGU_WG_DUMP_N": str(dump_n),
        "MEGU_WG_DUMP_X": str(int(origin[0])),
        "MEGU_WG_DUMP_Z": str(int(origin[1])),
        "MEGU_WG_DUMP_WINDOW": "world",
        "MEGU_DATAPACK_CACHE_DIR": str(cache_dir),
    })
    env.update(binary_env)
    return env


def count_canon_cells(path, window_out=None):
    """Non-air cells and chunk count of one canonical dump (`# chunk` header rows).

    Each chunk header declares its own `cells N`, and the count is cross-checked against
    it: a truncated or hand-edited dump would otherwise turn into a smaller non-air total
    and then into a fake "unequal work" finding instead of an unreadable measurement.

    A row counts as non-air only when its state is not one of `AIR_STATES`, which is the
    same predicate the baseline's saved chunks are counted with; counting every row would
    make the port's total a different quantity the moment a feature writes `cave_air`.
    The dump's own header window is handed back through `window_out`, so the port's y
    rectangle is measured rather than assumed.
    """
    non_air = 0
    chunks = 0
    open_chunk = None
    declared = 0
    held = 0
    header_window = None
    try:
        with Path(path).open("r", encoding="utf-8", errors="replace") as handle:
            for line in handle:
                if line.startswith("#"):
                    match = CANON_HEADER_RE.match(line.rstrip("\n"))
                    if match is None:
                        raise PerfError(
                            f"canonical dump {path} holds an unrecognized header row "
                            f"{line.strip()!r}")
                    if open_chunk is not None and held != declared:
                        raise PerfError(
                            f"canonical dump {path} chunk {open_chunk} declares {declared} "
                            f"cell(s) and holds {held}; the dump is truncated")
                    open_chunk = (int(match.group(1)), int(match.group(2)))
                    declared = int(match.group(5))
                    held = 0
                    chunks += 1
                    found = (int(match.group(3)), int(match.group(4)))
                    if header_window is None:
                        header_window = found
                    elif header_window != found:
                        raise PerfError(
                            f"canonical dump {path} mixes y windows {header_window} and "
                            f"{found}; the chunks are not one comparison rectangle")
                elif line.split("\t", 1)[0].strip():
                    fields = line.rstrip("\n").split("\t")
                    if len(fields) < 4:
                        raise PerfError(
                            f"canonical dump {path} chunk {open_chunk} holds a cell row with "
                            f"no state {line.strip()!r}; it cannot be counted as air or not")
                    held += 1
                    if fields[3] not in AIR_STATES:
                        non_air += 1
    except OSError as error:
        raise PerfError(f"canonical dump {path} is unreadable ({error})") from error
    finally:
        Path(path).unlink(missing_ok=True)
    if open_chunk is not None and held != declared:
        raise PerfError(
            f"canonical dump {path} chunk {open_chunk} declares {declared} cell(s) and holds "
            f"{held}; the dump is truncated")
    if window_out is not None and header_window is not None:
        window_out.update({"min_y": header_window[0], "height": header_window[1]})
    return {"chunks": chunks, "non_air_blocks": non_air}


def measure_arm(binary, binary_env, preset, seed, window, *, cold, workdir, timeout_s):
    """Aggregate + per-chunk distribution for one (preset, seed) window and cache state.

    `cold` starts from an empty datapack cache directory; `warm` reuses the directory the
    cold pass populated. Both arms run the same window, so the pair differs only in cache
    state - which is exactly the cold/warm question.
    """
    chunks = window_chunks(window)
    # One directory per (preset, seed) window. The cold pass empties it and the warm pass
    # reads what the cold pass left; pointing the warm pass at a *different* directory
    # (as this did) left it reading an empty cache, i.e. the "warm" arm was a second cold
    # run and the cold/warm pair measured nothing.
    aggregate_cache = Path(workdir) / "cache"
    aggregate_cache.mkdir(parents=True, exist_ok=True)
    if cold:
        for stale in aggregate_cache.rglob("*"):
            if stale.is_file():
                stale.unlink()
    dump_path = Path(workdir) / "aggregate.bin"
    canon_path = Path(workdir) / "aggregate.canon"
    env = dump_env(binary_env, preset, seed, int(window["n"]), window["origin"],
                   aggregate_cache, dump_path, canon_path)
    code, stdout, stderr, wall_ms, peak_mib = run_process(
        [binary], env, ROOT, timeout_s)
    if code != 0:
        tail = "\n".join((stdout + stderr).splitlines()[-15:])
        raise PerfError(f"{preset} seed {seed}: dump exited {code}:\n{tail}")
    parsed = perf_bench.parse_wgdump(stdout + stderr)
    if parsed is None:
        raise PerfError(f"{preset} seed {seed}: no `[wgdump]` phase line; nothing was measured")
    if parsed["chunks"] != len(chunks):
        raise PerfError(
            f"{preset} seed {seed}: the binary dumped {parsed['chunks']} chunk(s), the window "
            f"declares {len(chunks)}")
    dump_bytes = Path(dump_path).stat().st_size if Path(dump_path).is_file() else 0
    dump_sha256 = sha256_file(dump_path) if dump_bytes else ""
    Path(dump_path).unlink(missing_ok=True)
    dump_window = {}
    counts = count_canon_cells(canon_path, dump_window)
    if counts["chunks"] != len(chunks):
        raise PerfError(
            f"{preset} seed {seed}: canonical dump holds {counts['chunks']} chunk header(s), "
            f"expected {len(chunks)}")

    samples = []
    sample_peak = 0.0
    for index, (cx, cz) in enumerate(chunks):
        sample_cache = Path(workdir) / "cache-sample"
        sample_cache.mkdir(parents=True, exist_ok=True)
        if cold:
            for stale in sample_cache.rglob("*"):
                if stale.is_file():
                    stale.unlink()
        sample_dump = Path(workdir) / f"sample-{index}.bin"
        sample_env = dump_env(binary_env, preset, seed, 1, (cx, cz), sample_cache,
                              sample_dump, Path(workdir) / f"sample-{index}.canon")
        code, stdout, stderr, _wall, peak = run_process([binary], sample_env, ROOT, timeout_s)
        if code != 0:
            tail = "\n".join((stdout + stderr).splitlines()[-15:])
            raise PerfError(f"{preset} seed {seed} chunk ({cx},{cz}): exited {code}:\n{tail}")
        parsed_sample = perf_bench.parse_wgdump(stdout + stderr)
        if parsed_sample is None:
            raise PerfError(
                f"{preset} seed {seed} chunk ({cx},{cz}): no `[wgdump]` phase line")
        samples.append(parsed_sample["seconds"] * 1000.0)
        sample_peak = max(sample_peak, peak)
        Path(sample_dump).unlink(missing_ok=True)
        Path(workdir, f"sample-{index}.canon").unlink(missing_ok=True)

    phase_ms = parsed["seconds"] * 1000.0
    arm = {
        "wall_ms": wall_ms,
        "phase_ms": phase_ms,
        "chunks": len(chunks),
        "chunks_per_sec": (len(chunks) / parsed["seconds"]) if parsed["seconds"] else None,
        "peak_rss_mib": max(peak_mib, sample_peak),
        "ms_per_chunk": phase_ms / len(chunks),
        "non_air_blocks": counts["non_air_blocks"],
        "dump_bytes": dump_bytes,
        "dump_sha256": dump_sha256,
        "y_window": dump_window or None,
        "samples_ms": samples,
        "sample_count": len(samples),
    }
    arm.update(distribution(samples))
    return arm


def pool_arms(arms):
    """Pool per-seed arms of the same cache state into one dimension-level arm.

    The pooled arm's chunk count, non-air total and phase time are sums because the
    seeds are separate runs; the per-chunk percentiles are recomputed over every pooled
    sample, so the distribution belongs to the same population as the totals.
    """
    arms = [arm for arm in arms if arm]
    if not arms:
        return {}
    samples = [value for arm in arms for value in (arm.get("samples_ms") or [])]
    phase = sum(float(arm["phase_ms"]) for arm in arms)
    wall = sum(float(arm["wall_ms"]) for arm in arms)
    chunks = sum(int(arm["chunks"]) for arm in arms)
    pooled = {
        "wall_ms": wall,
        "phase_ms": phase,
        "chunks": chunks,
        "chunks_per_sec": (chunks / (phase / 1000.0)) if phase else None,
        "peak_rss_mib": max(float(arm["peak_rss_mib"]) for arm in arms),
        "ms_per_chunk": (phase / chunks) if chunks else None,
        "non_air_blocks": sum(int(arm["non_air_blocks"]) for arm in arms),
        "dump_bytes": sum(int(arm.get("dump_bytes") or 0) for arm in arms),
        "samples_ms": samples,
        "sample_count": len(samples),
        "seeds_measured": len(arms),
    }
    pooled.update(distribution(samples))
    return pooled


# ------------------------------------------------------------------ vanilla baseline

# A baseline measured with a live server is a baseline measured against a moving world.


def java_executable(preferred=None):
    """`--java`, else the pinned JDK 21, else `java` on PATH, else exit 2.

    The pinned 1.21.1 bundler needs a JDK 21 runtime; picking it explicitly keeps the
    baseline's runtime out of "whatever PATH happens to hold today".
    """
    candidates = []
    if preferred:
        candidates.append(Path(preferred))
    else:
        found = shutil.which("java")
        candidates.extend(Path(path) for path in JAVA_CANDIDATES)
        if found:
            candidates.append(Path(found))
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    raise PerfError(
        "no java runtime for the vanilla baseline: pass --java <path> (looked at "
        + ", ".join(str(candidate) for candidate in candidates) + ")")


def fixture_base_for(jar, fixture_base=None):
    """The directory whose `libraries/` the pinned bundler extracts into.

    `server.jar` is the bundler, not a plain jar: it reads `libraries/` beside itself, so a
    run directory needs both. `--fixture-base`, then `CARVER_FIXTURE_BASE`, then the jar's
    own directory - the same three shapes `tools/carve-agent/native_fixture.sh` accepts.
    """
    jar = Path(jar).resolve()
    base = fixture_base or os.environ.get("CARVER_FIXTURE_BASE") or jar.parent
    base = Path(base).resolve()
    if not (base / "libraries").is_dir():
        raise PerfError(
            f"the pinned bundler needs `libraries/` beside server.jar and {base} has none; "
            "pass --fixture-base <dir with server.jar, libraries/, versions/>")
    return base


def pin_jar(path):
    """The baseline's jar identity, or a failed measurement: the bundler is pinned."""
    jar = Path(path)
    if not jar.is_file():
        raise PerfError(f"--jar {jar} does not exist; the vanilla baseline cannot be measured")
    digest = sha1_file(jar)
    if digest != vanilla_java.JAR_SHA1:
        raise PerfError(
            f"--jar {jar} is not the pinned 1.21.1 bundler (sha1 {digest}, expected "
            f"{vanilla_java.JAR_SHA1}); a different jar is a different baseline")
    return {"path": str(jar.resolve()), "sha1": digest, "sha256": sha256_file(jar)}


def vanilla_dimension_windows(packs=None):
    """`{dimension_id: (min_y, height)}` from the pack's own preset and dimension types.

    The port dumps this rectangle by default (`MEGU_WG_DUMP_WINDOW=world`), so a baseline
    counted over the same rectangle is comparing the same cells. The window is read from
    the datapack (`worldgen/world_preset/normal.json` -> `dimension_type`), never listed
    here, and a missing one is exit 2 rather than a guessed default.
    """
    try:
        inventory = m2.build_inventory(m2.resolve_packs(packs))
    except m2.ProofError as error:
        raise PerfError(f"the datapack's dimension windows are unreadable ({error}); "
                        "--run-vanilla needs the pack to know which cells to count") from error
    records = inventory.get("dimensions") or {}
    windows = {dimension: (int(record["y_min"]), int(record["y_height"]))
               for dimension, record in records.items()}
    missing = [dimension for dimension, _preset in PRESETS if dimension not in windows]
    if missing:
        raise PerfError("the pack's world preset declares no window for "
                        + ", ".join(missing))
    return windows


def server_properties_text(seed, recipe, *, level_name="world"):
    """`server.properties` for one pure-worldgen arm, from the recipe and nothing else."""
    props = recipe.get("server_properties") or {}
    lines = [
        f"level-name={level_name}",
        f"level-seed={int(seed)}",
        f"level-type={props.get('level-type', 'minecraft:normal')}",
        "generate-structures="
        + ("true" if props.get("generate-structures", True) else "false"),
        "server-ip=127.0.0.1",
        "server-port=0",
        "online-mode=false",
        "spawn-protection=" + str(int(props.get("spawn-protection", 0))),
        "max-players=1",
        "view-distance=" + str(int(props.get("view-distance", 10))),
        "simulation-distance=" + str(int(props.get("simulation-distance", 10))),
        # A bounded run must not be paused for having no players, and a tick that overruns
        # must not be reported as a watchdog kill: the phase is measured, not survived.
        "pause-when-empty-seconds=0",
        "max-tick-time=-1",
        "sync-chunk-writes=true",
    ]
    return "".join(line + "\n" for line in lines)


def gamerule_commands(recipe):
    """The recipe's gamerules as console lines (the mutation switches, applied verbatim)."""
    commands = []
    for name, value in sorted((recipe.get("gamerules") or {}).items()):
        if isinstance(value, bool):
            text = "true" if value else "false"
        else:
            text = str(value)
        commands.append(f"gamerule {name} {text}")
    return commands


def prepare_server_dir(rundir, *, jar, base, seed, recipe):
    """A fresh run directory: the pinned inputs linked in, no world, no player, no pack."""
    rundir = Path(rundir)
    rundir.mkdir(parents=True, exist_ok=True)
    for name, target in (("server.jar", Path(jar).resolve()),
                         ("libraries", Path(base) / "libraries"),
                         ("versions", Path(base) / "versions")):
        if not target.exists():
            continue
        link = rundir / name
        if link.exists() or link.is_symlink():
            link.unlink()
        link.symlink_to(target)
    (rundir / "eula.txt").write_text("eula=true\n", encoding="utf-8")
    (rundir / "server.properties").write_text(server_properties_text(seed, recipe),
                                             encoding="utf-8")
    return rundir


def spawn_window_check(window):
    """Refuse a window that covers the spawn anchor before spending a JVM launch on it.

    The runtime guard (`SPAWN_GUARD_REASON`) is the authority: it observes which chunks the
    server already generated. This check is the same finding one step earlier, at the only
    place it can be fixed without a run - the window the caller asked for.
    """
    origin = (int(window["origin"][0]), int(window["origin"][1]))
    n = int(window["n"])
    if origin[0] <= 0 < origin[0] + n and origin[1] <= 0 < origin[1] + n:
        raise PerfError(SPAWN_CHUNK_HINT)
    return window


def m2_window(window, dimension_id):
    """The window dict the m2 console helpers take (`dimension` + `origin` + `n`)."""
    return {"dimension": dimension_id,
            "origin": (int(window["origin"][0]), int(window["origin"][1])),
            "n": int(window["n"])}


def read_vmhwm_mib(pid):
    """`VmHWM` for one process, in MiB: the high-water mark, so one read at the end is the peak."""
    try:
        with open(f"/proc/{pid}/status", encoding="utf-8", errors="replace") as handle:
            for line in handle:
                if line.startswith("VmHWM:"):
                    return int(line.split()[1]) / 1024.0
    except OSError as error:
        raise PerfError(f"/proc/{pid}/status is unreadable ({error}); peak RSS is "
                        "unmeasured") from error
    raise PerfError(f"/proc/{pid}/status has no VmHWM; peak RSS unmeasured")


def preset_for(dimension_id):
    """The port's preset name for a dimension id (`minecraft:the_nether` -> `nether`)."""
    for dimension, preset in PRESETS:
        if dimension == dimension_id:
            return preset
    raise PerfError(f"{dimension_id!r} is not one of "
                    f"{[dimension for dimension, _preset in PRESETS]}")


def count_vanilla_window(world, dimension_id, chunks, min_y, height):
    """Non-air cells of one saved window, counted by `tools/chunk_triage.py`.

    The same `AIR_STATES` predicate as the port's dump (see `AIR_DEFINITION`) and the same
    `min_y`/`height` rectangle, so a totals equality is equal work and not equal luck. The
    dimension directory is resolved through the reader's own preset contract (`DIM-1`,
    `DIM1`), so a Nether window can never be counted from the Overworld's region files.
    """
    try:
        dimension_dir = chunk_triage.resolve_dimension_world(world, preset=preset_for(dimension_id))
    except chunk_triage.TriageError as error:
        raise PerfError(f"{world}: {error}") from error
    non_air = 0
    air_cells = Counter()
    for cx, cz in chunks:
        try:
            chunk = chunk_triage.load_native_chunk(
                dimension_dir, int(cx), int(cz),
                min_y_override=int(min_y), height_override=int(height))
        except chunk_triage.TriageError as error:
            raise PerfError(
                f"{dimension_id} chunk ({cx},{cz}) in {world}: {error}") from error
        meta = chunk["meta"]
        non_air += int(meta["non_air"])
        for name in ("air", "cave_air", "void_air"):
            air_cells[name] += int(meta[name])
    return {
        "chunks": len(chunks),
        "non_air_blocks": non_air,
        "air_cells": dict(air_cells),
        "min_y": int(min_y),
        "height": int(height),
        "world": str(world),
    }


def _console_pid(console):
    """The child pid of a `ConsoleProcess`; `/proc` needs it and it has no accessor."""
    process = getattr(console, "_process", None)
    if process is None:
        raise PerfError("the server console is not running; there is nothing to read")
    return process.pid


def _wait_for(console, predicate, timeout, what, *, since=0, sleep=TICK_POLL_S):
    """Wait for `predicate(lines[since:])`, failing closed on a dead or silent server."""
    deadline = time.monotonic() + max(0.0, float(timeout))
    while True:
        if predicate(console.lines[since:]):
            return True
        process = getattr(console, "_process", None)
        if process is not None and process.poll() is not None:
            raise PerfError(
                f"{what}: the server exited with {process.returncode}; last lines: "
                f"{console.tail()}")
        if time.monotonic() >= deadline:
            raise PerfError(f"{what}: no answer within {float(timeout):g}s; last lines: "
                            f"{console.tail()}")
        time.sleep(sleep)


def _loaded_tokens(console, window, chunks, *, settle_s):
    """Probe the window once and report the chunks that answer `if loaded`.

    A force-loaded chunk answers `if loaded` only after it reaches `minecraft:full`, so this
    is the readiness contract the fixture drives. Before the phase it is also the spawn
    guard: an already-answered chunk was generated by the server, not by the measurement.
    """
    mark = console.mark()
    probes = m2.readiness_probes([window])
    for probe in probes:
        console.send(probe)
    deadline = time.monotonic() + settle_s
    while time.monotonic() < deadline:
        tokens = m2.ready_tokens(console.lines[mark:])
        if len(tokens) >= len(chunks):
            return tokens
        time.sleep(TICK_POLL_S)
    return m2.ready_tokens(console.lines[mark:])


def measure_vanilla_arm(java, jar, base, dimension_id, seed, window, *, arm_label, workdir,
                        y_window, recipe=None, java_args=None, timeout_s=900,
                        startup_timeout_s=None, phase_timeout_s=None, save_timeout_s=300.0,
                        freeze_timeout_s=15.0):
    """One pure-worldgen arm of the baseline: fresh world, frozen clock, zero ticks.

    `phase_ms` is the generation phase alone - the console marker immediately before the
    window's `forceload` to the moment every chunk of the window answers `if loaded` - so it
    is the same quantity as the port's `[wgdump] ... in T` line. The game clock is frozen
    (`tick freeze`) before the `forceload` and stays frozen through `save-all` and `stop`,
    so the saved chunks hold generation output only - no scheduled fluid ticks, no
    precipitation, no entity ticks. Startup and the save are
    recorded beside it (`startup_ms`, `save_ms`) and are not part of it.
    """
    recipe = json.loads(json.dumps(recipe or VANILLA_RUNNER_RECIPE))
    startup_timeout_s = float(timeout_s if startup_timeout_s is None else startup_timeout_s)
    phase_timeout_s = float(timeout_s if phase_timeout_s is None else phase_timeout_s)
    console_window = m2_window(window, dimension_id)
    chunks = m2.window_chunks(console_window)
    min_y, height = int(y_window[0]), int(y_window[1])
    rundir = prepare_server_dir(Path(workdir) / f"server-{arm_label}", jar=jar, base=base,
                                seed=seed, recipe=recipe)
    argv = [java, *(java_args or DEFAULT_JAVA_ARGS), "-jar", "server.jar", "nogui"]
    console = m2.ConsoleProcess(argv, rundir, log_path=rundir / "run.log")
    startup_ms = phase_ms = save_ms = None
    peak_rss_mib = None
    try:
        console.start()
        started = time.monotonic()
        _wait_for(console, lambda lines: any("Done (" in line for line in lines),
                  startup_timeout_s, f"{dimension_id} seed {seed}: server startup")
        startup_ms = (time.monotonic() - started) * 1000.0
        for command in gamerule_commands(recipe):
            console.send(command)
        preloaded = _loaded_tokens(console, console_window, chunks, settle_s=2.0)
        if preloaded:
            raise PerfError(f"{dimension_id} seed {seed} ({arm_label}): {SPAWN_GUARD_REASON}")

        # Freeze the game clock before the window exists: `tick freeze` clears
        # `runGameElements`, so `ServerLevel.tick` skips weather, the scheduled
        # block/fluid tick queues, raids, entities and chunk ticks, while
        # `ServerChunkCache.tick` still promotes chunks and drains the generation
        # tasks. The saved window is then pure worldgen - the same state the port's
        # dump measures - instead of worldgen plus whatever the live ticks added
        # before `save-all` (the baseline's own cold/warm drift was that mutation).
        freeze_mark = console.mark()
        console.send("tick freeze")
        _wait_for(console, lambda lines: any("frozen" in line.lower() for line in lines),
                  freeze_timeout_s, f"{dimension_id} seed {seed} ({arm_label}): tick freeze",
                  since=freeze_mark)

        mark = console.mark()
        console.send(f"say {PHASE_START_TOKEN}")
        console.send(m2.forceload_command(console_window))
        probes = m2.readiness_probes([console_window])
        for probe in probes:
            console.send(probe)
        phase_started = None
        ready = set()
        deadline = time.monotonic() + phase_timeout_s
        last_probe = time.monotonic()
        process = getattr(console, "_process", None)
        while True:
            lines = console.lines[mark:]
            if phase_started is None and any(PHASE_START_TOKEN in line for line in lines):
                phase_started = time.monotonic()
            ready = m2.ready_tokens(lines)
            if phase_started is not None and len(ready) >= len(chunks):
                phase_ms = (time.monotonic() - phase_started) * 1000.0
                break
            if process is not None and process.poll() is not None:
                raise PerfError(
                    f"{dimension_id} seed {seed} ({arm_label}): the server exited with "
                    f"{process.returncode} during the generation phase; last lines: "
                    f"{console.tail()}")
            if time.monotonic() >= deadline:
                raise PerfError(
                    f"{dimension_id} seed {seed} ({arm_label}): {len(ready)} of "
                    f"{len(chunks)} chunk(s) answered `if loaded` within "
                    f"{phase_timeout_s:g}s; last lines: {console.tail()}")
            # A probe answers for the tick that ran it, so a chunk that finished later needs
            # a fresh one; re-asking too often would only add console work to the phase.
            if time.monotonic() - last_probe > PROBE_REASK_S:
                for probe in probes:
                    console.send(probe)
                last_probe = time.monotonic()
            time.sleep(TICK_POLL_S)

        peak_rss_mib = read_vmhwm_mib(_console_pid(console))
        save_mark = console.mark()
        save_started = time.monotonic()
        console.send("save-all flush")
        _wait_for(console, lambda lines: any("Saved the game" in line for line in lines),
                  save_timeout_s, f"{dimension_id} seed {seed}: save-all flush",
                  since=save_mark)
        save_ms = (time.monotonic() - save_started) * 1000.0
    finally:
        console.close()

    world = rundir / "world"
    counts = count_vanilla_window(world, dimension_id, chunks, min_y, height)
    arm = {
        "wall_ms": float(phase_ms) + float(save_ms),
        "phase_ms": float(phase_ms),
        "startup_ms": startup_ms,
        "save_ms": save_ms,
        "chunks": counts["chunks"],
        "chunks_per_sec": counts["chunks"] / (phase_ms / 1000.0) if phase_ms else None,
        "ms_per_chunk": (phase_ms / counts["chunks"]) if counts["chunks"] else None,
        "peak_rss_mib": peak_rss_mib,
        "non_air_blocks": counts["non_air_blocks"],
        "air_cells": counts["air_cells"],
        "y_window": {"min_y": min_y, "height": height},
        # The console protocol answers on a tick boundary, so a single chunk cannot be timed
        # below ~50 ms; the aggregate phase is the comparable number and the distribution is
        # declared unmeasured instead of being faked from that noise.
        "samples_ms": [],
        "sample_count": 0,
        "distribution": {
            "measured": False,
            "reason": (f"the console protocol resolves a chunk at one {TICK_BUDGET_MS:.0f} ms "
                       "tick, so per-chunk samples are not claimed; phase_ms is the whole "
                       "window and is the number the ratio uses"),
        },
        "world": str(world),
        "log": str(rundir / "run.log"),
    }
    return arm


def _runner_record(recipe, *, jar_binding, java_path, java_args):
    """`config.runner`: the recipe the baseline ran under, plus how it was measured."""
    runner = json.loads(json.dumps(recipe))
    runner["jar"] = jar_binding
    runner["java"] = {"path": str(java_path), "args": list(java_args or DEFAULT_JAVA_ARGS)}
    runner["measure"] = {
        "phase": ("console `say` marker -> every window chunk answers `if loaded`"),
        "phase_resolution_ms": TICK_BUDGET_MS,
        "probe_interval_ms": TICK_POLL_S * 1000.0,
        "distribution": "aggregate only (see the arm's `distribution`)",
        "spawn_guard": SPAWN_GUARD_REASON,
        "tick_freeze": ("`tick freeze` is sent after startup and before the forceload; "
                        "the game clock stays frozen through save-all and stop, so the "
                        "saved window is pure worldgen"),
        "air_definition": AIR_DEFINITION,
    }
    return runner


def build_vanilla_receipt(jar, *, java=None, fixture_base=None, seeds=SEEDS, window=CHUNK_WINDOW,
                          dimensions=None, workdir_parent=None, timeout_s=900, java_args=None,
                          packs=None, recipe=None, progress=None):
    """Measure the baseline the way `VANILLA_RUNNER_RECIPE` declares it.

    Both arms start from a world directory that did not exist: vanilla has no datapack
    cache, so the second (warm) pass differs from the first only in the OS page cache of the
    pinned jar and its libraries - never in generated chunks. That is what makes the two
    passes comparable and what the previous baseline broke by reusing one world.
    """
    jar_binding = pin_jar(jar)
    java_path = java_executable(java)
    base = fixture_base_for(jar_binding["path"], fixture_base)
    spawn_window_check(window)
    windows = vanilla_dimension_windows(packs)
    recipe = json.loads(json.dumps(recipe or VANILLA_RUNNER_RECIPE))
    selected = [(dimension, preset) for dimension, preset in PRESETS
                if dimensions is None or dimension in dimensions]
    if not selected:
        raise PerfError("no dimension selected; there is nothing to measure")
    receipt = {
        "schema": SCHEMA,
        "engine": "vanilla",
        "verdict": None,
        "git_sha": perf_bench.git_rev(ROOT),
        "jar": jar_binding,
        "binary": {"path": jar_binding["path"], "sha256": jar_binding["sha256"]},
        "host": perf_bench.host_cpu_info(),
        "machine": {"platform": platform.platform(), "python": platform.python_version()},
        "config": {
            "seeds": sorted(int(seed) for seed in seeds),
            "chunk_window": {"origin": [int(window["origin"][0]), int(window["origin"][1])],
                             "n": int(window["n"])},
            "presets": [preset for _dimension, preset in selected],
            "tick_budget_ms": TICK_BUDGET_MS,
            "air_definition": AIR_DEFINITION,
            "dimension_windows": {dimension: {"min_y": windows[dimension][0],
                                             "height": windows[dimension][1]}
                                  for dimension, _preset in selected},
            "cache_contract": ("vanilla has no datapack cache: each arm gets a fresh world "
                               "directory, so the warm pass reuses only the OS page cache of "
                               "the pinned jar and libraries, never a generated chunk"),
            "runner": _runner_record(recipe, jar_binding=jar_binding, java_path=java_path,
                                     java_args=java_args),
        },
        "dimensions": {},
        "ticks": {"measured": False, "samples": 0, "ticks": 0},
    }
    totals = {"chunks": 0, "non_air_blocks": 0}
    with tempfile.TemporaryDirectory(prefix="megu-m3-vanilla-", dir=workdir_parent) as workroot:
        for dimension_id, preset in selected:
            cold_arms = []
            warm_arms = []
            per_seed = {}
            for seed in seeds:
                workdir = Path(workroot) / preset / f"seed{seed}"
                workdir.mkdir(parents=True, exist_ok=True)
                for label, sink in (("cold", cold_arms), ("warm", warm_arms)):
                    if progress is not None:
                        progress(f"vanilla {dimension_id} seed {seed} {label}")
                    sink.append(measure_vanilla_arm(
                        java_path, jar_binding["path"], base, dimension_id, seed, window,
                        arm_label=label, workdir=workdir, y_window=windows[dimension_id],
                        recipe=recipe, java_args=java_args, timeout_s=timeout_s))
                per_seed[str(seed)] = {
                    label: {key: arm[key] for key in
                            ("phase_ms", "wall_ms", "startup_ms", "save_ms", "chunks",
                             "chunks_per_sec", "ms_per_chunk", "peak_rss_mib",
                             "non_air_blocks", "sample_count", "y_window")}
                    for label, arm in (("cold", cold_arms[-1]), ("warm", warm_arms[-1]))}
            cold = pool_arms(cold_arms)
            warm = pool_arms(warm_arms)
            non_air = cold["non_air_blocks"]
            chunks = cold["chunks"]
            receipt["dimensions"][dimension_id] = {
                "preset": preset,
                "seeds": sorted(int(seed) for seed in seeds),
                "work": work_identity(dimension_id, seeds, window, chunks, non_air,
                                      windows[dimension_id]),
                "cold": cold,
                "warm": warm,
                "per_seed": per_seed,
            }
            totals["chunks"] += chunks
            totals["non_air_blocks"] += non_air
    receipt["totals"] = totals
    return receipt


def vanilla_receipt_findings(receipt):
    """What a baseline must show about itself before it may be compared with anything."""
    findings = list(vanilla_runner_findings(receipt))
    findings.extend(self_consistency_findings("vanilla", receipt.get("dimensions") or {}))
    jar = receipt.get("jar") or {}
    if jar.get("sha1") != vanilla_java.JAR_SHA1:
        findings.append(
            f"the baseline's jar sha1 is {jar.get('sha1')!r}, not the pinned "
            f"{vanilla_java.JAR_SHA1}; the reference is not the artifact under test")
    return findings


# ------------------------------------------------------------------ live tick capture


def free_port():
    """An ephemeral loopback port, so a captured run cannot collide with a live server."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def capture_live_ticks(argv, seconds, log_path, *, env=None, cwd=None, listen_deadline=60.0,
                       min_windows=LIVE_TICK_MIN_WINDOWS, workdir=None):
    """Run the built binary briefly and capture its own `[tick]` telemetry.

    The M3 tick gate may not read a log produced by something else: this launches *this*
    artifact on an ephemeral loopback port with its own overlay directory, writes every
    line it emits to `log_path`, stops it, and returns the parsed count. Three windows need
    >= 300 ticks (the server reports once per 100), so a window shorter than `MIN_LIVE_TICK_SECONDS`
    fails closed instead of producing a one-sample gate that proves nothing.
    """
    argv = [str(part) for part in argv]
    log_path = Path(log_path)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    owned = None
    if workdir is None:
        owned = tempfile.TemporaryDirectory(prefix="megu-m3-live-")
        workdir = Path(owned.name)
    workdir = Path(workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    overlay = workdir / "overlay"
    overlay.mkdir(parents=True, exist_ok=True)
    child_env = {key: value for key, value in os.environ.items() if not key.startswith("MEGU_")}
    child_env.update({
        "MEGU_BIND_ADDR": "127.0.0.1",
        "MEGU_PORT": str(free_port()),
        "MEGU_OVERLAY_DIR": str(overlay),
    })
    child_env.update(env or {})
    lines = []

    def pump(handle, sink):
        try:
            for line in handle:
                sink(line.rstrip("\r\n"))
        except (OSError, ValueError):
            # The pipe was closed under a still-draining reader; EOF ends the
            # pump the same way.
            pass

    process = None
    pump_thread = None
    run_cwd = str(Path(cwd).resolve()) if cwd is not None else str(ROOT)
    # The log owns `keep()`'s write end, so it must outlive the pump thread that
    # calls it: closing at the end of the collect window let shutdown lines hit
    # `log.write` on a closed file (ValueError) instead of reaching the evidence.
    with log_path.open("w", encoding="utf-8") as log:
        def keep(line):
            lines.append(line)
            try:
                log.write(line + "\n")
                log.flush()
            except ValueError:
                # Only reachable when the join below timed out with the pipe still
                # open; `lines` still carries the line for the tick metrics.
                pass

        try:
            process = subprocess.Popen(argv, cwd=run_cwd, env=child_env,
                                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                       stderr=subprocess.PIPE, text=True, errors="replace",
                                       bufsize=1)
            pump_thread = threading.Thread(target=pump, args=(process.stderr, keep),
                                           daemon=True)
            pump_thread.start()
            deadline = time.monotonic() + float(listen_deadline)
            while not any(" listening " in line for line in lines):
                if process.poll() is not None:
                    break
                if time.monotonic() >= deadline:
                    raise PerfError(
                        f"no 'listening' banner within {listen_deadline:g}s from "
                        f"{' '.join(argv)}; the live tick log would gate on nothing")
                time.sleep(TICK_POLL_S)
            if not any(" listening " in line for line in lines):
                raise PerfError(
                    f"{' '.join(argv)} exited before listening (code {process.poll()}); "
                    f"last lines: {' | '.join(lines[-5:]) or '<none>'}")
            collect_until = time.monotonic() + float(seconds)
            while time.monotonic() < collect_until:
                if process.poll() is not None:
                    break
                time.sleep(TICK_POLL_S)
        finally:
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=10)
            if pump_thread is not None:
                pump_thread.join(timeout=10)
            if process is not None and process.stderr is not None:
                try:
                    process.stderr.close()
                except (OSError, ValueError):
                    pass
            if owned is not None:
                owned.cleanup()
    metrics = tick_metrics(lines)
    if metrics.get("samples", 0) < min_windows:
        raise PerfError(
            f"only {metrics.get('samples', 0)} `[tick]` window(s) in {float(seconds):g}s "
            f"({metrics.get('ticks', 0)} tick(s)); the gate needs {min_windows} (the server "
            f"reports once per {TICK_WINDOW_TICKS} ticks, i.e. ~{TICK_WINDOW_TICKS / 20.0:g}s "
            f"each, so pass --live-tick-seconds {MIN_LIVE_TICK_SECONDS:g} or more)")
    return {
        "log": str(log_path),
        "seconds": float(seconds),
        "samples": metrics["samples"],
        "ticks": metrics["ticks"],
        "min_windows": min_windows,
        "lines": len(lines),
        "argv": argv,
        "pid": process.pid if process is not None else None,
    }


# --------------------------------------------------------------- interleaved A/B pairs


def noise_floor_class(ratio, floor=NOISE_FLOOR):
    """`FASTER` / `WITHIN_NOISE` / `SLOWER` against the plan's 4% noise floor."""
    if ratio is None:
        return None
    ratio = float(ratio)
    if ratio < 1.0 - float(floor):
        return "FASTER"
    if ratio > 1.0 + float(floor):
        return "SLOWER"
    return "WITHIN_NOISE"


def ratio_summary(values, floor=NOISE_FLOOR):
    """Median/mean/min/max of a ratio sample and how many fell in each noise class."""
    ratios = [float(value) for value in values if value is not None]
    if not ratios:
        return {"n": 0, "median": None, "mean": None, "min": None, "max": None,
                "classifications": {}}
    classes = Counter(noise_floor_class(value, floor) for value in ratios)
    return {
        "n": len(ratios),
        "median": percentile(ratios, 50),
        "mean": sum(ratios) / len(ratios),
        "min": min(ratios),
        "max": max(ratios),
        "classifications": dict(sorted(classes.items())),
        "noise_floor": float(floor),
    }


def interleaved_schedule(dimensions, seeds, rounds):
    """The A/B schedule: one pair per (round, dimension, seed), order swapped every round.

    Round 0 runs Megu then Vanilla, round 1 Vanilla then Megu (and the dimension and seed
    order is reversed too), so neither engine is systematically the one measured into a
    warmer host, and no (dimension, seed) is always measured first. An odd `rounds` would
    leave that balance broken, which is why the caller refuses it.
    """
    dimensions = list(dimensions)
    seeds = [int(seed) for seed in seeds]
    if rounds < 2 or rounds % 2:
        raise PerfError(f"--rounds must be an even number >= 2 (got {rounds}); an odd count "
                        "leaves one engine first in every pair")
    steps = []
    for rnd in range(int(rounds)):
        order = ("megu", "vanilla") if rnd % 2 == 0 else ("vanilla", "megu")
        dims = dimensions if rnd % 2 == 0 else list(reversed(dimensions))
        order_seeds = seeds if rnd % 2 == 0 else list(reversed(seeds))
        for dimension in dims:
            for seed in order_seeds:
                steps.append({"round": rnd, "dimension": dimension, "seed": int(seed),
                              "order": list(order),
                              "cache_state": "cold" if rnd % 2 == 0 else "warm"})
    return steps


def combine_rounds(arms, *, label):
    """One arm from the same (dimension, seed) measured in several rounds.

    Chunks and non-air are the same work in every round, so they are taken from the first
    arm and every other round has to agree: a disagreement is that engine mutating its own
    window between rounds, which is not a timing difference. The timings are medians,
    because the rounds are repeats of one measurement - summing them would claim work that
    was never done twice over one window.
    """
    arms = [arm for arm in arms if arm]
    if not arms:
        return {}
    work = [(int(arm["chunks"]), int(arm["non_air_blocks"])) for arm in arms]
    if len(set(work)) != 1:
        raise PerfError(
            f"{label}: the same window produced different work in different rounds "
            f"{sorted(set(work))}; the engine is not reproducible, so no ratio is claimed")
    first = arms[0]
    phases = [float(arm["phase_ms"]) for arm in arms]
    walls = [float(arm["wall_ms"]) for arm in arms]
    samples = [value for arm in arms for value in (arm.get("samples_ms") or [])]
    combined = {
        "phase_ms": percentile(phases, 50),
        "wall_ms": percentile(walls, 50),
        "chunks": work[0][0],
        "chunks_per_sec": (work[0][0] / (percentile(phases, 50) / 1000.0)) if phases else None,
        "ms_per_chunk": (percentile(phases, 50) / work[0][0]) if work[0][0] else None,
        "peak_rss_mib": max(float(arm["peak_rss_mib"]) for arm in arms),
        "non_air_blocks": work[0][1],
        "rounds": len(arms),
        "samples_ms": samples,
        "sample_count": len(samples),
        "y_window": first.get("y_window"),
    }
    for key in ("startup_ms", "save_ms", "dump_bytes", "air_cells", "distribution"):
        if first.get(key) is not None:
            combined[key] = first[key]
    combined.update(distribution(samples))
    if not samples:
        # No per-chunk distribution on this engine (see the arm's own `distribution`).
        combined["sample_count"] = 0
    return combined


def interleaved_summary(results, *, max_ratio=DEFAULT_MAX_RATIO, noise_floor=NOISE_FLOOR,
                        order_contract=None):
    """Per-pair ratios in the order they ran, plus the noise-floor classification.

    `order_contract` is a parsed `megu-m3-order-contract/1` receipt. When present,
    a pair's `equal_work` treats `non_air_blocks` order-tolerantly: the port's
    count must lie inside the contract's vanilla self-envelope for that
    (dimension, seed) rather than equal the single vanilla sample bit-for-bit.
    Chunk count stays exact — ordering cannot move it.
    """
    pairs = []
    for row in results:
        mine = row.get("megu") or {}
        theirs = row.get("vanilla") or {}
        chunks_equal = mine.get("chunks") == theirs.get("chunks")
        non_air_equal = mine.get("non_air_blocks") == theirs.get("non_air_blocks")
        non_air_ok = non_air_equal
        if not non_air_equal and order_contract is not None:
            non_air_ok = moc.unit_non_air_within(
                order_contract, row.get("dimension"), row.get("seed"),
                mine.get("non_air_blocks"))
        equal = chunks_equal and non_air_ok
        ratio = None
        if equal and mine.get("phase_ms") and theirs.get("phase_ms"):
            ratio = float(mine["phase_ms"]) / float(theirs["phase_ms"])
        pairs.append({
            "round": row.get("round"),
            "dimension": row.get("dimension"),
            "seed": row.get("seed"),
            "order": row.get("order"),
            "cache_state": row.get("cache_state"),
            "equal_work": bool(equal),
            "non_air_order_tolerant": bool(non_air_ok and not non_air_equal),
            "megu_started": row.get("megu_started"),
            "vanilla_started": row.get("vanilla_started"),
            "megu_phase_ms": mine.get("phase_ms"),
            "vanilla_phase_ms": theirs.get("phase_ms"),
            "megu_chunks": mine.get("chunks"),
            "vanilla_chunks": theirs.get("chunks"),
            "megu_non_air_blocks": mine.get("non_air_blocks"),
            "vanilla_non_air_blocks": theirs.get("non_air_blocks"),
            "ratio": ratio,
            "classification": (noise_floor_class(ratio, noise_floor) if equal
                               else "UNEQUAL_WORK"),
        })
    groups = {}
    for pair in pairs:
        if pair["ratio"] is None or not pair["equal_work"]:
            continue
        groups.setdefault(pair["dimension"], []).append(pair["ratio"])
    findings = []
    for pair in pairs:
        if pair["equal_work"]:
            continue
        findings.append(
            f"round {pair['round']} {pair['dimension']} seed {pair['seed']}: unequal work — "
            f"chunks {pair['megu_chunks']} vs {pair['vanilla_chunks']}, non-air "
            f"{pair['megu_non_air_blocks']} vs {pair['vanilla_non_air_blocks']}; the pair "
            "reports no ratio")
    per_dimension = {}
    for dimension, ratios in sorted(groups.items()):
        stats = ratio_summary(ratios, noise_floor)
        per_dimension[dimension] = stats
        if stats["median"] is not None and stats["median"] > float(max_ratio):
            findings.append(
                f"{dimension}: median ratio {stats['median']:.3f} over {stats['n']} "
                f"pair(s) exceeds the {float(max_ratio):.3f} gate")
    overall = ratio_summary([pair["ratio"] for pair in pairs
                            if pair["ratio"] is not None and pair["equal_work"]], noise_floor)
    if overall["median"] is not None and overall["median"] > float(max_ratio):
        findings.append(f"overall median ratio {overall['median']:.3f} exceeds the "
                        f"{float(max_ratio):.3f} gate")
    return {
        "schema": INTERLEAVED_SCHEMA,
        "noise_floor": float(noise_floor),
        "claim_ratio": CLAIM_RATIO,
        "max_ratio": float(max_ratio),
        "claim_rule": (f"an improvement under x{1.0 / CLAIM_RATIO:.2f} is not claimed "
                       "(specs/PLAN.md); the 4% floor classifies every pair"),
        "pairs": pairs,
        "per_dimension": per_dimension,
        "overall": overall,
        "findings": findings,
    }


ARM_KEYS = ("phase_ms", "wall_ms", "chunks", "chunks_per_sec", "ms_per_chunk", "p50_ms",
            "p95_ms", "p99_ms", "max_ms", "peak_rss_mib", "non_air_blocks", "sample_count",
            "dump_sha256", "startup_ms", "save_ms", "rounds", "y_window")


def _interleaved_engine_receipt(results, *, engine, window, seeds, selected, **binding):
    """One engine's receipt, assembled from the interleaved rounds it contributed to."""
    receipt = {
        "schema": SCHEMA,
        "engine": engine,
        "verdict": None,
        "git_sha": perf_bench.git_rev(ROOT),
        "host": perf_bench.host_cpu_info(),
        "machine": {"platform": platform.platform(), "python": platform.python_version()},
        "config": {
            "seeds": sorted(int(seed) for seed in seeds),
            "chunk_window": {"origin": [int(window["origin"][0]), int(window["origin"][1])],
                             "n": int(window["n"])},
            "presets": [preset for _dimension, preset in selected],
            "tick_budget_ms": TICK_BUDGET_MS,
            "air_definition": AIR_DEFINITION,
            "measured_by": "interleaved A/B pairs (interleaved-summary.json holds the order)",
            "cache_contract": (
                "cold = the even rounds, warm = the odd rounds; the port empties its "
                "datapack cache on a cold round and reads it on a warm one, the baseline "
                "always starts from a fresh world directory"),
        },
        "dimensions": {},
        "ticks": {"measured": False, "samples": 0, "ticks": 0},
    }
    receipt.update(binding)
    totals = {"chunks": 0, "non_air_blocks": 0}
    for dimension_id, preset in selected:
        cold_arms = []
        warm_arms = []
        per_seed = {}
        for seed in sorted(int(seed) for seed in seeds):
            by_state = {"cold": [], "warm": []}
            for row in results:
                if row["dimension"] != dimension_id or row["seed"] != seed:
                    continue
                if engine in row:
                    by_state[row["cache_state"]].append(row[engine])
            arms = {}
            for state in ("cold", "warm"):
                arms[state] = combine_rounds(
                    by_state[state], label=f"{engine} {dimension_id} seed {seed} {state}")
                if arms[state]:
                    (cold_arms if state == "cold" else warm_arms).append(arms[state])
            per_seed[str(seed)] = {
                state: {key: arms[state][key] for key in ARM_KEYS if key in arms[state]}
                for state in ("cold", "warm")}
        # Each seed's own window is the proof the rectangle was the same everywhere; the
        # pooled arm loses it, so it is taken from the arms before they are pooled.
        y_windows = [window_pair(arm.get("y_window"))
                     for arm in list(cold_arms) + list(warm_arms)]
        y_window = next((pair for pair in y_windows if pair is not None), None)
        cold = pool_arms(cold_arms)
        warm = pool_arms(warm_arms)
        measured = cold or warm
        if not measured:
            continue
        non_air = int(measured["non_air_blocks"])
        chunks = int(measured["chunks"])
        receipt["dimensions"][dimension_id] = {
            "preset": preset,
            "seeds": sorted(int(seed) for seed in seeds),
            "work": work_identity(dimension_id, seeds, window, chunks, non_air, y_window),
            "cold": cold,
            "warm": warm,
            "per_seed": per_seed,
        }
        totals["chunks"] += chunks
        totals["non_air_blocks"] += non_air
    receipt["totals"] = totals
    return receipt


def build_interleaved(binary, jar, *, dimensions=None, seeds=SEEDS, window=CHUNK_WINDOW,
                      rounds=DEFAULT_ROUNDS, workdir_parent=None, timeout_s=900, java=None,
                      fixture_base=None, java_args=None, packs=None, recipe=None,
                      binary_env=None, live_tick_seconds=None, live_tick_log=None,
                      tick_log=None, max_ratio=DEFAULT_MAX_RATIO,
                      max_p99_tick_ms=TICK_BUDGET_MS,
                      max_overrun_rate=DEFAULT_MAX_OVERRUN_RATE,
                      order_contract=None, progress=None):
    """Alternate the two engines per (round, dimension, seed) and report the pairs.

    Returns `(megu_receipt, vanilla_receipt, summary)`. The receipts are the same schema the
    verifier already reads (so the equal-work gate is unchanged), assembled from the rounds:
    `cold` is the even rounds and `warm` the odd ones, which is also what proves each engine
    reproduced its own window across the alternating order.
    """
    if rounds < 2 or rounds % 2:
        raise PerfError(f"--rounds must be an even number >= 2 (got {rounds}); an odd count "
                        "leaves one engine first in every pair")
    if live_tick_seconds is not None and tick_log is not None:
        raise PerfError("--live-tick-seconds and --tick-log both name the tick evidence; pass "
                        "one, so the receipt's tick gate cannot read a log the run did not "
                        "produce or ignore the one it did")
    if live_tick_seconds is not None and float(live_tick_seconds) < MIN_LIVE_TICK_SECONDS:
        # Checked before the (long) measurement: a capture too short for three windows would
        # only be found after the whole interleaved run.
        raise PerfError(
            f"--live-tick-seconds {float(live_tick_seconds):g} is below the "
            f"{MIN_LIVE_TICK_SECONDS:g}s floor: the server reports `[tick]` once per "
            f"{TICK_WINDOW_TICKS} ticks, so {LIVE_TICK_MIN_WINDOWS} windows need ~"
            f"{MIN_LIVE_TICK_SECONDS:g}s at 20 TPS")
    binary = Path(binary).resolve()
    if not binary.is_file():
        raise PerfError(f"--binary {binary} does not exist; there is nothing to measure")
    jar_binding = pin_jar(jar)
    java_path = java_executable(java)
    base = fixture_base_for(jar_binding["path"], fixture_base)
    spawn_window_check(window)
    windows = vanilla_dimension_windows(packs)
    recipe = json.loads(json.dumps(recipe or VANILLA_RUNNER_RECIPE))
    binary_env = dict(binary_env or {})
    selected = [(dimension, preset) for dimension, preset in PRESETS
                if dimensions is None or dimension in dimensions]
    if not selected:
        raise PerfError("no dimension selected; there is nothing to interleave")
    preset_of = dict(PRESETS)
    steps = interleaved_schedule([dimension for dimension, _preset in selected], seeds, rounds)
    results = []
    with tempfile.TemporaryDirectory(prefix="megu-m3-interleaved-",
                                     dir=workdir_parent) as workroot:
        for step in steps:
            dimension = step["dimension"]
            seed = step["seed"]
            rnd = step["round"]
            state = step["cache_state"]
            preset = preset_of[dimension]
            row = {"round": rnd, "dimension": dimension, "seed": seed,
                   "order": list(step["order"]), "cache_state": state}
            for engine in step["order"]:
                if progress is not None:
                    progress(f"round {rnd} {dimension} seed {seed} {engine}")
                row[f"{engine}_started"] = datetime.now(timezone.utc).isoformat()
                begin = time.monotonic()
                if engine == "megu":
                    arm = measure_arm(binary, binary_env, preset, seed, window,
                                      cold=(state == "cold"),
                                      workdir=Path(workroot) / "megu" / preset / f"seed{seed}",
                                      timeout_s=timeout_s)
                else:
                    arm = measure_vanilla_arm(
                        java_path, jar_binding["path"], base, dimension, seed, window,
                        arm_label=f"{state}-round{rnd}",
                        workdir=Path(workroot) / "vanilla" / preset / f"seed{seed}",
                        y_window=windows[dimension], recipe=recipe, java_args=java_args,
                        timeout_s=timeout_s)
                row[engine] = arm
                row[f"{engine}_finished"] = datetime.now(timezone.utc).isoformat()
                row[f"{engine}_elapsed_ms"] = (time.monotonic() - begin) * 1000.0
            results.append(row)

    megu_receipt = _interleaved_engine_receipt(
        results, engine="megu", window=window, seeds=seeds, selected=selected,
        binary={"path": str(binary), "sha256": sha256_file(binary)})
    vanilla_receipt = _interleaved_engine_receipt(
        results, engine="vanilla", window=window, seeds=seeds, selected=selected,
        jar=jar_binding,
        binary={"path": jar_binding["path"], "sha256": jar_binding["sha256"]})
    vanilla_receipt["config"]["runner"] = _runner_record(
        recipe, jar_binding=jar_binding, java_path=java_path, java_args=java_args)
    vanilla_receipt["config"]["dimension_windows"] = {
        dimension: {"min_y": windows[dimension][0], "height": windows[dimension][1]}
        for dimension, _preset in selected}

    tick_source = None
    live = None
    if live_tick_seconds is not None:
        if not live_tick_log:
            raise PerfError("--live-tick-seconds needs a log path to write")
        live = capture_live_ticks(
            [str(binary)],
            float(live_tick_seconds),
            live_tick_log,
            env={"MEGU_VANILLA_JAR": str(jar)},
            cwd=ROOT,
        )
        tick_source = live["log"]
    if tick_log is not None:
        tick_source = str(tick_log)
    if tick_source is not None:
        try:
            lines = Path(tick_source).read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as error:
            raise PerfError(f"tick log {tick_source} is unreadable ({error})") from error
        megu_receipt["ticks"] = tick_metrics(lines)
        megu_receipt["ticks"]["source"] = tick_source
        if live is not None:
            megu_receipt["ticks"]["capture"] = live

    summary = interleaved_summary(results, max_ratio=max_ratio,
                                  order_contract=order_contract)
    findings = verify_receipt(megu_receipt, vanilla_receipt, max_ratio=max_ratio,
                              max_p99_tick_ms=max_p99_tick_ms,
                              max_overrun_rate=max_overrun_rate,
                              order_contract=order_contract)
    findings.extend(summary["findings"])
    verdict = "PASS" if not findings else "FAIL"
    megu_receipt["findings"] = findings
    megu_receipt["verdict"] = verdict
    megu_receipt["comparison"] = comparison_summary(megu_receipt, vanilla_receipt, max_ratio)
    baseline_findings = vanilla_receipt_findings(vanilla_receipt)
    vanilla_receipt["findings"] = baseline_findings
    vanilla_receipt["verdict"] = "PASS" if not baseline_findings else "FAIL"
    summary["verdict"] = verdict
    summary["findings"] = findings
    return megu_receipt, vanilla_receipt, summary


# ------------------------------------------------------------------------- tick gate


def tick_metrics(lines):
    """Parse `[tick]` telemetry into the tick-budget metrics the gate reads."""
    samples = 0
    ticks = 0
    weighted = 0.0
    peaks = []
    overruns = 0
    tps = []
    for line in lines:
        match = tick_spike_gate.TICK.search(line)
        if not match:
            continue
        samples += 1
        window_ticks = int(match.group(5))
        ticks += window_ticks
        average = float(match.group(2))
        peak = float(match.group(3))
        weighted += average * window_ticks
        peaks.append(peak)
        overruns += int(match.group(4))
        tps.append(float(match.group(1)))
    if not samples:
        return {"measured": False, "samples": 0, "ticks": 0}
    return {
        "measured": True,
        "samples": samples,
        "ticks": ticks,
        "mean_ms": (weighted / ticks) if ticks else None,
        "p99_ms": percentile(peaks, 99),
        "p95_ms": percentile(peaks, 95),
        "max_ms": max(peaks),
        "overruns": overruns,
        "overrun_rate": (overruns / ticks) if ticks else None,
        "min_observed_tps": min(tps),
        "mean_observed_tps": sum(tps) / len(tps),
        "budget_ms": TICK_BUDGET_MS,
        "statistic": "p99 of the server's per-100-tick window maxima",
    }


# ------------------------------------------------------------------------------ run


def build_receipt(binary, *, seeds=SEEDS, window=CHUNK_WINDOW, tick_log=None,
                  binary_env=None, timeout_s=900, workdir_parent=None, dimensions=None):
    binary = Path(binary).resolve()
    if not binary.is_file():
        raise PerfError(f"--binary {binary} does not exist; there is nothing to measure")
    binary_env = dict(binary_env or {})
    selected = [(dimension, preset) for dimension, preset in PRESETS
                if dimensions is None or dimension in dimensions]
    if not selected:
        raise PerfError("no dimension selected; there is nothing to measure")
    receipt = {
        "schema": SCHEMA,
        "engine": "megu",
        "verdict": None,
        "git_sha": perf_bench.git_rev(ROOT),
        "binary": {"path": str(binary), "sha256": sha256_file(binary)},
        "host": perf_bench.host_cpu_info(),
        "machine": {"platform": platform.platform(), "python": platform.python_version()},
        "config": {
            "seeds": sorted(seeds),
            "chunk_window": {"origin": [int(window["origin"][0]), int(window["origin"][1])],
                             "n": int(window["n"])},
            "presets": [preset for _dimension, preset in selected],
            "tick_budget_ms": TICK_BUDGET_MS,
            "air_definition": AIR_DEFINITION,
            "cache_contract": ("cold = empty MEGU_DATAPACK_CACHE_DIR per process; warm = the "
                              "directory the cold pass populated"),
        },
        "dimensions": {},
        "ticks": {"measured": False, "samples": 0, "ticks": 0},
    }
    total_non_air = Counter()
    total_chunks = Counter()
    with tempfile.TemporaryDirectory(prefix="megu-m3-", dir=workdir_parent) as workroot:
        for dimension_id, preset in selected:
            cold_arms = []
            warm_arms = []
            per_seed = {}
            for seed in seeds:
                workdir = Path(workroot) / preset / f"seed{seed}"
                workdir.mkdir(parents=True, exist_ok=True)
                cold = measure_arm(binary, binary_env, preset, seed, window, cold=True,
                                   workdir=workdir, timeout_s=timeout_s)
                warm = measure_arm(binary, binary_env, preset, seed, window, cold=False,
                                   workdir=workdir, timeout_s=timeout_s)
                cold_arms.append(cold)
                warm_arms.append(warm)
                per_seed[str(seed)] = {
                    "cold": {key: cold[key] for key in
                             ("phase_ms", "wall_ms", "chunks", "chunks_per_sec", "p50_ms",
                              "p95_ms", "p99_ms", "max_ms", "peak_rss_mib", "non_air_blocks",
                              "sample_count", "dump_sha256")},
                    "warm": {key: warm[key] for key in
                             ("phase_ms", "wall_ms", "chunks", "chunks_per_sec", "p50_ms",
                              "p95_ms", "p99_ms", "max_ms", "peak_rss_mib", "non_air_blocks",
                              "sample_count", "dump_sha256")},
                }
            cold = pool_arms(cold_arms)
            warm = pool_arms(warm_arms)
            non_air = cold["non_air_blocks"]
            chunks = cold["chunks"]
            receipt["dimensions"][dimension_id] = {
                "preset": preset,
                "seeds": sorted(seeds),
                "work": work_identity(dimension_id, seeds, window, chunks, non_air,
                                      window_pair(cold_arms[0].get("y_window"))),
                "cold": cold,
                "warm": warm,
                "per_seed": per_seed,
            }
            total_non_air[dimension_id] = non_air
            total_chunks[dimension_id] = chunks
    receipt["totals"] = {
        "chunks": sum(total_chunks.values()),
        "non_air_blocks": sum(total_non_air.values()),
    }
    if tick_log is not None:
        try:
            lines = Path(tick_log).read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as error:
            raise PerfError(f"--tick-log {tick_log} is unreadable ({error})") from error
        receipt["ticks"] = tick_metrics(lines)
        receipt["ticks"]["source"] = str(tick_log)
        if receipt["ticks"].get("p99_ms") is not None:
            receipt["ticks"]["gate"] = {
                "max_p99_tick_ms": TICK_BUDGET_MS,
                "max_overrun_rate": DEFAULT_MAX_OVERRUN_RATE,
            }
    return receipt


# ---------------------------------------------------------------------------- verify


def _verify_arm(arm, label, findings, minimum=MIN_SAMPLES):
    if not isinstance(arm, dict):
        findings.append(f"{label}: missing")
        return
    # An explicit 0 must not fall back to `n`: a receipt that says "no samples" has no
    # distribution, and reading the distribution's own count instead would hide it.
    samples = arm["sample_count"] if "sample_count" in arm else arm.get("n")
    samples = int(samples or 0)
    if samples < minimum:
        findings.append(f"{label}: {samples} per-chunk sample(s) < {minimum}; no distribution")
    for field in ("p50_ms", "p95_ms", "p99_ms", "max_ms", "mean_ms"):
        if arm.get(field) is None:
            findings.append(f"{label}: `{field}` is not measured")
    ordered = [arm.get("p50_ms"), arm.get("p95_ms"), arm.get("p99_ms"), arm.get("max_ms")]
    if all(value is not None for value in ordered) and ordered != sorted(ordered):
        findings.append(f"{label}: percentiles are not monotone {ordered}")
    chunks = int(arm.get("chunks") or 0)
    if chunks <= 0:
        findings.append(f"{label}: no chunk generated")
    if int(arm.get("non_air_blocks") or 0) <= 0:
        findings.append(f"{label}: zero non-air blocks; the work identity would be vacuous")
    for field in ("phase_ms", "wall_ms", "chunks_per_sec", "ms_per_chunk"):
        value = arm.get(field)
        if value is None or float(value) <= 0:
            findings.append(f"{label}: `{field}` is {value!r}")
    if arm.get("peak_rss_mib") is None or float(arm["peak_rss_mib"]) <= 0:
        findings.append(f"{label}: peak RSS is not measured")


def _verify_ticks(ticks, findings, max_p99_tick_ms, max_overrun_rate):
    if not isinstance(ticks, dict) or not ticks.get("measured"):
        findings.append(
            "tick telemetry was not measured; the 50 ms budget gate has no evidence "
            "(pass --tick-log with the live streaming server's log)")
        return
    if int(ticks.get("samples") or 0) <= 0 or int(ticks.get("ticks") or 0) <= 0:
        findings.append("tick telemetry holds no sample window")
        return
    mean = ticks.get("mean_ms")
    p99 = ticks.get("p99_ms")
    overrun = ticks.get("overrun_rate")
    if mean is None or p99 is None or overrun is None:
        findings.append("tick telemetry is missing mean/p99/overrun_rate")
        return
    if float(mean) > TICK_BUDGET_MS:
        findings.append(f"tick mean {float(mean):.2f} ms exceeds the {TICK_BUDGET_MS:.0f} ms budget")
    if float(p99) > float(max_p99_tick_ms):
        findings.append(
            f"tick p99 {float(p99):.2f} ms exceeds the {float(max_p99_tick_ms):.2f} ms gate")
    if float(overrun) > float(max_overrun_rate):
        findings.append(
            f"tick overrun rate {float(overrun):.4f} exceeds {float(max_overrun_rate):.4f}")


def _order_contract_coverage(receipt, vanilla, order_contract):
    """Order-tolerant non-air coverage for the dimensions a contract proves.

    Returns `(coverage, tolerant_dims, findings)`. `coverage` maps a covered
    dimension to its pooled vanilla envelope; `tolerant_dims` is the subset
    whose *measured* port non-air also lies inside that envelope — only those
    get the strict `non_air_blocks` equality excused. Anything the contract
    does not cover, or covers but the port falls outside, stays strict (fail
    closed).
    """
    findings = []
    if order_contract is None:
        return {}, set(), findings
    if order_contract.get("schema") != moc.SCHEMA:
        findings.append(
            f"order contract schema {order_contract.get('schema')!r} is not "
            f"{moc.SCHEMA}; non_air_blocks stays strict")
        return {}, set(), findings
    config = receipt.get("config") or {}
    seeds = [int(s) for s in (config.get("seeds") or [])]
    window = config.get("chunk_window") or {}
    coverage = moc.dimension_coverage(order_contract, seeds, window)
    # The contract must have measured *this* binary, or its envelope says
    # nothing about the port in this receipt.
    contract_megu = (order_contract.get("megu") or {}).get("sha256")
    receipt_megu = ((receipt.get("binary") or {}).get("sha256"))
    if contract_megu != receipt_megu:
        findings.append(
            "order contract megu sha256 does not match this receipt's binary; "
            "the envelope was measured on a different build")
        return {}, set(), findings
    tolerant = set()
    dimensions = receipt.get("dimensions") or {}
    for dim_id, cov in coverage.items():
        work = ((dimensions.get(dim_id) or {}).get("work") or {})
        port_non_air = work.get("non_air_blocks")
        if port_non_air is None:
            continue
        if moc.non_air_within(port_non_air, cov):
            tolerant.add(dim_id)
        else:
            findings.append(
                f"{dim_id}: megu non-air {port_non_air} is outside the order "
                f"contract's vanilla envelope [{cov['non_air_min']}, "
                f"{cov['non_air_max']}] — the port generated a different amount "
                "of world than any vanilla run produced")
    return coverage, tolerant, findings


def verify_receipt(receipt, vanilla=None, *, max_ratio=DEFAULT_MAX_RATIO,
                   max_p99_tick_ms=TICK_BUDGET_MS,
                   max_overrun_rate=DEFAULT_MAX_OVERRUN_RATE,
                   order_contract=None):
    """Every gate behind the equal-work claim. Returns the findings (empty == PASS)."""
    if not isinstance(receipt, dict):
        return ["receipt is not an object"]
    if receipt.get("schema") != SCHEMA:
        return [f"receipt schema {receipt.get('schema')!r} is not {SCHEMA}"]
    if receipt.get("engine") != "megu":
        return [f"receipt engine {receipt.get('engine')!r} is not 'megu'"]
    findings = []
    binary = receipt.get("binary") or {}
    if not HEX64_RE.match(str(binary.get("sha256") or "")):
        findings.append("megu binary sha256 is missing or malformed")
    if not GIT_SHA_RE.match(str(receipt.get("git_sha") or "")):
        findings.append(f"git_sha {receipt.get('git_sha')!r} is not a revision id")
    config = receipt.get("config") or {}
    seeds = [int(seed) for seed in (config.get("seeds") or [])]
    if not any(seed < 0 for seed in seeds):
        findings.append("no negative seed measured")
    if len(set(seeds)) < 3:
        findings.append(f"{len(set(seeds))} distinct seed(s); the seed set is too small")

    dimensions = receipt.get("dimensions") or {}
    expected = {dimension for dimension, _preset in PRESETS}
    missing = sorted(expected - set(dimensions))
    if missing:
        findings.append("dimensions not measured: " + ", ".join(missing))
    for dimension_id in sorted(dimensions):
        row = dimensions[dimension_id]
        if not isinstance(row, dict):
            findings.append(f"{dimension_id}: dimension entry is not an object")
            continue
        work = row.get("work") or {}
        if not work.get("seeds"):
            findings.append(f"{dimension_id}: work identity carries no seed")
        for arm_name in ("cold", "warm"):
            _verify_arm(row.get(arm_name), f"{dimension_id}/{arm_name}", findings)
    # The two passes of one receipt must be the same measurement before either can be
    # compared against another engine (see `self_consistency_findings`).
    findings.extend(self_consistency_findings("megu", dimensions))

    _verify_ticks(receipt.get("ticks") or {}, findings, max_p99_tick_ms, max_overrun_rate)

    if vanilla is None:
        findings.append(
            "no vanilla receipt: the equal-work comparison is unmeasured, so no throughput "
            "claim can be verified (pass --vanilla)")
    else:
        if vanilla.get("schema") != SCHEMA:
            findings.append(f"vanilla receipt schema {vanilla.get('schema')!r} is not {SCHEMA}")
        elif vanilla.get("engine") != "vanilla":
            findings.append(
                f"vanilla receipt engine {vanilla.get('engine')!r} is not 'vanilla'; a receipt "
                "that does not name the reference engine cannot be the baseline")
        else:
            findings.extend(vanilla_runner_findings(vanilla))
            vanilla_dimensions = vanilla.get("dimensions") or {}
            coverage, tolerant_dims, contract_findings = _order_contract_coverage(
                receipt, vanilla, order_contract)
            findings.extend(contract_findings)
            findings.extend(self_consistency_findings(
                "vanilla", vanilla_dimensions, order_tolerant_dims=tolerant_dims))
            # Which dimension the baseline failed to reproduce against itself, so an
            # unequal-arm finding does not read as the port having generated less.
            # Order-tolerant dimensions are excused from this hint: their non-air
            # self-drift is the ordering noise the contract already bounded.
            baseline_drift = drifting_dimensions(vanilla_dimensions) - tolerant_dims
            if sorted(vanilla_dimensions) != sorted(dimensions):
                findings.append(
                    f"dimension sets differ: megu={sorted(dimensions)} "
                    f"vanilla={sorted(vanilla_dimensions)}")
            for dimension_id in sorted(set(dimensions) & set(vanilla_dimensions)):
                mine = dimensions[dimension_id]
                reference = vanilla_dimensions[dimension_id]
                label = f"{dimension_id}"
                hint = ""
                if dimension_id in baseline_drift:
                    hint = (" (the vanilla baseline's own cold and warm passes disagree on this "
                            "dimension, so the baseline - not the port - is the side that is not "
                            "reproducible; re-measure it before reading this as a port "
                            "difference)")
                excuse = ("non_air_blocks",) if dimension_id in tolerant_dims else ()
                findings.extend(equal_work_findings(
                    mine.get("work") or {}, reference.get("work") or {}, label, hint,
                    excuse_fields=excuse))
                for arm_name in ("cold", "warm"):
                    left = mine.get(arm_name) or {}
                    right = reference.get(arm_name) or {}
                    if not right:
                        findings.append(f"{label}/{arm_name}: vanilla arm is missing")
                        continue
                    non_air_diff = left.get("non_air_blocks") != right.get("non_air_blocks")
                    if (left.get("chunks") != right.get("chunks")
                            or (non_air_diff and dimension_id not in tolerant_dims)):
                        findings.append(
                            f"{label}/{arm_name}: unequal work — chunks "
                            f"{left.get('chunks')} vs {right.get('chunks')}, non-air "
                            f"{left.get('non_air_blocks')} vs {right.get('non_air_blocks')}; "
                            f"timings are not comparable{hint}")
                        continue
                    ratio = (float(left["phase_ms"]) / float(right["phase_ms"])
                             if right.get("phase_ms") else None)
                    if ratio is None:
                        findings.append(f"{label}/{arm_name}: vanilla phase_ms is not measured")
                        continue
                    if ratio > float(max_ratio):
                        findings.append(
                            f"{label}/{arm_name}: ratio {ratio:.3f} exceeds the "
                            f"{float(max_ratio):.3f} gate (megu {float(left['phase_ms']):.1f} ms "
                            f"vs vanilla {float(right['phase_ms']):.1f} ms on equal work)")
    computed = "PASS" if not findings else "FAIL"
    if receipt.get("verdict") not in (None, computed):
        findings.append(
            f"verdict {receipt.get('verdict')!r} disagrees with the evidence ({computed})")
    return findings


def comparison_summary(receipt, vanilla, max_ratio, order_contract=None):
    """Per-dimension ratios for the receipt (evidence, not just a verdict).

    An arm whose measured work differs from the baseline reports no ratio at all: the number
    would be a speedup claim over a different amount of work, which is the one thing this
    harness exists to prevent. For a dimension the order-tolerant contract covers *and* the
    port's non-air lies inside its vanilla envelope, the non-air difference is ordering
    noise, not unequal work, so the ratio is reported (marked `order_tolerant`).
    """
    _, tolerant_dims, _ = _order_contract_coverage(receipt, vanilla, order_contract)
    summary = {}
    for dimension_id, row in sorted((receipt.get("dimensions") or {}).items()):
        reference = ((vanilla or {}).get("dimensions") or {}).get(dimension_id) or {}
        tolerant = dimension_id in tolerant_dims
        entry = {}
        for arm_name in ("cold", "warm"):
            mine = row.get(arm_name) or {}
            theirs = reference.get(arm_name) or {}
            non_air_diff = mine.get("non_air_blocks") != theirs.get("non_air_blocks")
            if (mine.get("chunks") != theirs.get("chunks")
                    or (non_air_diff and not tolerant)):
                entry[arm_name] = {
                    "skipped": "unequal work: chunk count or non-air blocks differ",
                    "megu_chunks": mine.get("chunks"),
                    "vanilla_chunks": theirs.get("chunks"),
                    "megu_non_air_blocks": mine.get("non_air_blocks"),
                    "vanilla_non_air_blocks": theirs.get("non_air_blocks"),
                }
                continue
            if mine.get("phase_ms") and theirs.get("phase_ms"):
                entry[arm_name] = {
                    "megu_phase_ms": mine["phase_ms"],
                    "vanilla_phase_ms": theirs["phase_ms"],
                    "ratio": float(mine["phase_ms"]) / float(theirs["phase_ms"]),
                    "max_ratio": float(max_ratio),
                    "order_tolerant": bool(tolerant and non_air_diff),
                }
        summary[dimension_id] = entry
    return summary


# ------------------------------------------------------------------------------ main


def parse_seeds(text):
    """`--seeds 0,4242,-1`: signed 64-bit seeds, or exit 2."""
    if not text:
        return SEEDS
    seeds = []
    for part in str(text).split(","):
        part = part.strip()
        if not part:
            continue
        try:
            value = int(part)
        except ValueError as error:
            raise PerfError(f"--seeds {text!r}: {part!r} is not an integer") from error
        if not -(1 << 63) <= value < (1 << 63):
            raise PerfError(f"--seeds {text!r}: {value} is not a signed 64-bit seed")
        if value not in seeds:
            seeds.append(value)
    if not seeds:
        raise PerfError(f"--seeds {text!r} names no seed")
    return tuple(seeds)


def parse_dimensions(text):
    """`--dimensions overworld,the_nether`: dimension ids the preset contract knows."""
    known = [dimension for dimension, _preset in PRESETS]
    if not text:
        return tuple(known)
    selected = []
    for part in str(text).split(","):
        part = part.strip()
        if not part:
            continue
        key = part if ":" in part else "minecraft:" + part
        if key not in known:
            raise PerfError(f"--dimensions {text!r}: {part!r} is not one of {known}")
        if key not in selected:
            selected.append(key)
    if not selected:
        raise PerfError(f"--dimensions {text!r} names no dimension")
    return tuple(selected)


def parse_window(origin_text=None, n_text=None):
    """`--window-origin x,z --window-n N`: the rectangle both engines must generate."""
    window = {"origin": [int(CHUNK_WINDOW["origin"][0]), int(CHUNK_WINDOW["origin"][1])],
              "n": int(CHUNK_WINDOW["n"])}
    if origin_text:
        parts = [part.strip() for part in str(origin_text).split(",")]
        if len(parts) != 2:
            raise PerfError(f"--window-origin {origin_text!r} is not `x,z`")
        try:
            window["origin"] = [int(parts[0]), int(parts[1])]
        except ValueError as error:
            raise PerfError(f"--window-origin {origin_text!r} is not `x,z`") from error
    if n_text is not None:
        try:
            n = int(n_text)
        except ValueError as error:
            raise PerfError(f"--window-n {n_text!r} is not an integer") from error
        if n < 1:
            raise PerfError(f"--window-n {n} must be at least 1 chunk")
        window["n"] = n
    return window


def split_args(text):
    """`--java-args "-Xmx2G -Xms512M"`: JVM arguments, or the default when unset."""
    if not text:
        return None
    return [part for part in str(text).split() if part]


def _print_progress(message):
    """Long measurements say which arm they are on; stdout stays the receipt summary."""
    print(f"  ... {message}", file=sys.stderr, flush=True)


def _load_json(path, what):
    """Read a JSON document or raise PerfError naming the unreadable input."""
    try:
        return json.loads(Path(path).read_bytes())
    except OSError as error:
        raise PerfError(f"{what} {path} is unreadable ({error})") from error
    except json.JSONDecodeError as error:
        raise PerfError(f"{what} {path} is not valid JSON ({error})") from error


def _load_order_contract(path):
    """Parse an `--order-contract` receipt; None when the flag was not given."""
    if not path:
        return None
    contract = _load_json(path, "order contract")
    if contract.get("schema") != moc.SCHEMA:
        raise PerfError(
            f"order contract {path} schema {contract.get('schema')!r} is not "
            f"{moc.SCHEMA}")
    return contract


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--run", action="store_true",
                        help="measure the built binary (never builds it)")
    parser.add_argument("--run-vanilla", action="store_true",
                        help="measure the pinned vanilla 1.21.1 baseline (--jar --out); the "
                             "window must not cover chunk 0,0 (see --window-origin)")
    parser.add_argument("--interleaved", action="store_true",
                        help="alternating A/B pairs of both engines into --out-dir")
    parser.add_argument("--binary", metavar="PATH", help="built megu binary to drive")
    parser.add_argument("--jar", metavar="PATH", help="pinned 1.21.1 server.jar (the baseline)")
    parser.add_argument("--java", metavar="PATH",
                        help="java runtime for the baseline (default: pinned JDK 21, else PATH)")
    parser.add_argument("--fixture-base", metavar="PATH",
                        help="directory holding server.jar, libraries/ and versions/")
    parser.add_argument("--java-args", metavar="ARGS", help="JVM arguments for the baseline")
    parser.add_argument("--out", metavar="PATH", help="receipt path for --run / --run-vanilla")
    parser.add_argument("--out-dir", metavar="PATH",
                        help="directory for --interleaved's three receipts")
    parser.add_argument("--rounds", type=int, default=DEFAULT_ROUNDS,
                        help=f"interleaved A/B rounds, even (default {DEFAULT_ROUNDS})")
    parser.add_argument("--live-tick-seconds", type=float, default=None,
                        help="launch the built binary this long to capture its own [tick] log "
                             f"(>= {MIN_LIVE_TICK_SECONDS:g}s for {LIVE_TICK_MIN_WINDOWS} windows, "
                             "interleaved only)")
    parser.add_argument("--seeds", metavar="LIST",
                        help="comma separated signed seeds (default: 0,4242,-1)")
    parser.add_argument("--dimensions", metavar="LIST",
                        help="comma separated dimensions (default: all three)")
    parser.add_argument("--window-origin", metavar="X,Z",
                        help="window origin in chunks (default 0,0)")
    parser.add_argument("--window-n", type=int, default=None,
                        help=f"window side in chunks (default {CHUNK_WINDOW['n']})")
    parser.add_argument("--tick-log", metavar="PATH",
                        help="live streaming server log with [tick] telemetry")
    parser.add_argument("--verify-receipt", metavar="PATH", help="megu receipt to verify")
    parser.add_argument("--vanilla", metavar="PATH", help="vanilla receipt (equal-work baseline)")
    parser.add_argument("--order-contract", metavar="PATH",
                        help="megu-m3-order-contract/1 receipt bounding the vanilla "
                             "non-air self-envelope (MC-239247); without it non_air_blocks "
                             "is strict equality and fails closed")
    parser.add_argument("--max-ratio", type=float, default=DEFAULT_MAX_RATIO,
                        help=f"largest megu/vanilla phase-time ratio (default {DEFAULT_MAX_RATIO})")
    parser.add_argument("--max-p99-tick-ms", type=float, default=TICK_BUDGET_MS,
                        help=f"largest acceptable tick p99 (default {TICK_BUDGET_MS:.0f} ms)")
    parser.add_argument("--max-overrun-rate", type=float, default=DEFAULT_MAX_OVERRUN_RATE,
                        help=f"largest acceptable overrun rate (default {DEFAULT_MAX_OVERRUN_RATE})")
    parser.add_argument("--timeout", type=float, default=900.0,
                        help="per-process timeout in seconds (default 900)")
    parser.add_argument("--workdir", metavar="PATH",
                        help="parent directory for scratch dumps (default: system temp)")
    parser.add_argument("--print-vanilla-runner", action="store_true",
                        help="print the recipe the vanilla baseline must declare in "
                             "config.runner, then exit")
    args = parser.parse_args(argv)

    try:
        if args.print_vanilla_runner:
            print(json.dumps(VANILLA_RUNNER_RECIPE, indent=2, sort_keys=True))
            return 0
        if args.run_vanilla:
            if not args.jar:
                raise PerfError("--run-vanilla needs --jar <pinned 1.21.1 server.jar>")
            if not args.out:
                raise PerfError("--run-vanilla needs --out <vanilla-receipt.json>")
            receipt = build_vanilla_receipt(
                args.jar, java=args.java, fixture_base=args.fixture_base,
                seeds=parse_seeds(args.seeds),
                window=parse_window(args.window_origin, args.window_n),
                dimensions=parse_dimensions(args.dimensions),
                workdir_parent=args.workdir, timeout_s=args.timeout,
                java_args=split_args(args.java_args),
                progress=_print_progress)
            findings = vanilla_receipt_findings(receipt)
            receipt["findings"] = findings
            receipt["verdict"] = "PASS" if not findings else "FAIL"
            out = Path(args.out)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
            print(f"m3 vanilla: {receipt['verdict']} — "
                  f"{receipt['totals']['chunks']} chunk(s), "
                  f"{receipt['totals']['non_air_blocks']} non-air block(s) -> {out}")
            for finding in findings:
                print(f"  FAIL {finding}")
            return 0 if receipt["verdict"] == "PASS" else 1
        if args.interleaved:
            if not args.binary:
                raise PerfError("--interleaved needs --binary <path> (the built binary)")
            if not args.jar:
                raise PerfError("--interleaved needs --jar <pinned 1.21.1 server.jar>")
            if not args.out_dir:
                raise PerfError("--interleaved needs --out-dir <dir>")
            out_dir = Path(args.out_dir)
            if out_dir.exists() and not out_dir.is_dir():
                raise PerfError(f"--out-dir {out_dir} is not a directory")
            out_dir.mkdir(parents=True, exist_ok=True)
            live_log = out_dir / "live-streaming-server.log"
            order_contract = _load_order_contract(args.order_contract)
            megu_receipt, vanilla_receipt, summary = build_interleaved(
                args.binary, args.jar, dimensions=parse_dimensions(args.dimensions),
                seeds=parse_seeds(args.seeds),
                window=parse_window(args.window_origin, args.window_n),
                rounds=args.rounds, workdir_parent=args.workdir, timeout_s=args.timeout,
                java=args.java, fixture_base=args.fixture_base,
                java_args=split_args(args.java_args),
                live_tick_seconds=args.live_tick_seconds,
                live_tick_log=str(live_log) if args.live_tick_seconds is not None else None,
                tick_log=args.tick_log, max_ratio=args.max_ratio,
                max_p99_tick_ms=args.max_p99_tick_ms,
                max_overrun_rate=args.max_overrun_rate,
                order_contract=order_contract, progress=_print_progress)
            paths = {
                "megu": out_dir / "megu-receipt.json",
                "vanilla": out_dir / "vanilla-receipt.json",
                "interleaved": out_dir / "interleaved-summary.json",
            }
            for key, document in (("megu", megu_receipt), ("vanilla", vanilla_receipt),
                                  ("interleaved", summary)):
                paths[key].write_text(json.dumps(document, indent=2, sort_keys=True) + "\n")
            overall = summary["overall"]
            ratio_text = ("n/a" if overall["median"] is None
                          else f"{overall['median']:.3f}")
            print(f"m3 interleaved: {summary['verdict']} — {len(summary['pairs'])} pair(s), "
                  f"median ratio {ratio_text} ({summary['overall']['classifications']})")
            for path in paths.values():
                print(f"  wrote {path}")
            for finding in summary["findings"]:
                print(f"  FAIL {finding}")
            return 0 if summary["verdict"] == "PASS" else 1
        if args.run:
            if not args.binary:
                raise PerfError("--run needs --binary <path> (the built binary to measure)")
            if not args.out:
                raise PerfError("--run needs --out <receipt.json>")
            receipt = build_receipt(args.binary, seeds=parse_seeds(args.seeds),
                                    window=parse_window(args.window_origin, args.window_n),
                                    dimensions=parse_dimensions(args.dimensions),
                                    tick_log=args.tick_log,
                                    timeout_s=args.timeout, workdir_parent=args.workdir)
            vanilla = None
            if args.vanilla:
                vanilla = _load_json(args.vanilla, "vanilla receipt")
            order_contract = _load_order_contract(args.order_contract)
            findings = verify_receipt(receipt, vanilla, max_ratio=args.max_ratio,
                                      max_p99_tick_ms=args.max_p99_tick_ms,
                                      max_overrun_rate=args.max_overrun_rate,
                                      order_contract=order_contract)
            receipt["findings"] = findings
            receipt["verdict"] = "PASS" if not findings else "FAIL"
            if vanilla is not None:
                receipt["comparison"] = comparison_summary(
                    receipt, vanilla, args.max_ratio, order_contract=order_contract)
            out = Path(args.out)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
            print(f"m3 run: {receipt['verdict']} — {receipt['totals']['chunks']} chunk(s), "
                  f"{receipt['totals']['non_air_blocks']} non-air block(s) -> {out}")
            for finding in findings:
                print(f"  FAIL {finding}")
            return 0 if receipt["verdict"] == "PASS" else 1
        if args.verify_receipt:
            path = Path(args.verify_receipt)
            try:
                receipt = json.loads(path.read_bytes())
            except OSError as error:
                raise PerfError(f"{path} is unreadable ({error})") from error
            except json.JSONDecodeError as error:
                raise PerfError(f"{path} is not valid JSON ({error})") from error
            vanilla = None
            if args.vanilla:
                vanilla = _load_json(args.vanilla, "vanilla receipt")
            order_contract = _load_order_contract(args.order_contract)
            findings = verify_receipt(receipt, vanilla, max_ratio=args.max_ratio,
                                      max_p99_tick_ms=args.max_p99_tick_ms,
                                      max_overrun_rate=args.max_overrun_rate,
                                      order_contract=order_contract)
            verdict = "PASS" if not findings else "FAIL"
            print(f"m3 verify: {verdict} — {path}")
            for finding in findings:
                print(f"  FAIL {finding}")
            return 0 if not findings else 1
        parser.error("give --run --binary ... , --verify-receipt RECEIPT, or "
                     "--print-vanilla-runner")
    except PerfError as error:
        print(f"m3 proof: ERROR: {error}", file=sys.stderr)
        return 2
    except OSError as error:
        # An unwritable receipt path is invalid input, not a failed gate (exit 2, not 1).
        print(f"m3 proof: ERROR: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
