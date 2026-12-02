#!/usr/bin/env python3
"""M3 equal-work worldgen performance proof: cold/warm generation, tick budget, ratio gate.

    tools/m3_worldgen_perf_proof.py --run --binary target/release/megu \
        --tick-log <live-streaming-server.log> --out <megu-receipt.json>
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

`p99_ms` in the tick section needs one explanation. The working server reports rolling
tick health once per 100 ticks (`[tick] observed_tps=... avg_work_ms=... max_work_ms=...
over_budget=o/100`), i.e. a mean and a maximum per window, never individual ticks. The
harness gates on the p99 **of the window maxima**, a statistic that is at least the p99
of the individual tick costs, so passing it implies the real p99 passes. The `max_ms`
gate then checks the single worst window.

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
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
sys.path.insert(0, str(TOOLS))
import perf_bench  # noqa: E402
import tick_spike_gate  # noqa: E402

SCHEMA = "megu-m3-worldgen-perf/1"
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
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
GIT_SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")
# `# chunk <cx>,<cz> min_y <y> height <h> cells <n>` — the header the binary's own
# canonical dump writer emits (`src/main.rs`, `MEGU_WG_DUMP_CANON`).
CANON_HEADER_RE = re.compile(
    r"^# chunk (-?\d+),(-?\d+) min_y (-?\d+) height (\d+) cells (\d+)$")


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


def work_identity(dimension, seeds, window, total_chunks, non_air_blocks):
    """The five fields two receipts must share before their timings may be compared."""
    return {
        "dimension": dimension,
        "seeds": sorted(int(seed) for seed in seeds),
        "chunk_window": {"origin": [int(window["origin"][0]), int(window["origin"][1])],
                         "n": int(window["n"])},
        "total_chunks": int(total_chunks),
        "non_air_blocks": int(non_air_blocks),
    }


def equal_work_findings(left, right, label, hint=""):
    """Compare two work identities field by field; any difference is a finding."""
    findings = []
    for field in ("seeds", "chunk_window", "total_chunks", "non_air_blocks"):
        if left.get(field) != right.get(field):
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


def work_identity_findings(dimension_id, row):
    """`work` is what the comparison is keyed on, so it must be both measured arms."""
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
        if work.get("non_air_blocks") is None:
            continue
        measured_non_air = int(arm.get("non_air_blocks") or 0)
        if int(work["non_air_blocks"]) != measured_non_air:
            findings.append(
                f"{dimension_id}: work.non_air_blocks {work.get('non_air_blocks')} is not the "
                f"measured {arm_name} {arm.get('non_air_blocks')}")
    return findings


def self_consistency_findings(engine, dimensions):
    """Both passes of one engine must report the same work on the same window.

    Worldgen is a pure function of (seed, dimension, window), so a difference here is not
    "unequal work between engines" - it is that engine's own measurement being
    irreproducible, and there is nothing left to compare a ratio against.
    """
    who = "the vanilla baseline" if engine == "vanilla" else "the port (megu)"
    remedy = ("re-measure the baseline with the recipe `--print-vanilla-runner` prints"
              if engine == "vanilla"
              else "the port's dump must be a pure function of (seed, dimension, window)")
    findings = []
    for dimension_id in sorted(dimensions or {}):
        row = dimensions[dimension_id]
        if not isinstance(row, dict):
            continue
        findings.extend(work_identity_findings(dimension_id, row))
        cold = row.get("cold") or {}
        warm = row.get("warm") or {}
        if cold.get("chunks") != warm.get("chunks"):
            findings.append(
                f"{dimension_id}: {who} measured a different chunk count in its own two "
                f"passes (cold {cold.get('chunks')}, warm {warm.get('chunks')}); the pair is "
                "not the same work")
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


def count_canon_cells(path):
    """Non-air cells and chunk count of one canonical dump (`# chunk` header rows).

    Each chunk header declares its own `cells N`, and the count is cross-checked against
    it: a truncated or hand-edited dump would otherwise turn into a smaller non-air total
    and then into a fake "unequal work" finding instead of an unreadable measurement.
    """
    non_air = 0
    chunks = 0
    open_chunk = None
    declared = 0
    held = 0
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
                elif line.split("\t", 1)[0].strip():
                    non_air += 1
                    held += 1
    except OSError as error:
        raise PerfError(f"canonical dump {path} is unreadable ({error})") from error
    finally:
        Path(path).unlink(missing_ok=True)
    if open_chunk is not None and held != declared:
        raise PerfError(
            f"canonical dump {path} chunk {open_chunk} declares {declared} cell(s) and holds "
            f"{held}; the dump is truncated")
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
    counts = count_canon_cells(canon_path)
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
                  binary_env=None, timeout_s=900, workdir_parent=None):
    binary = Path(binary).resolve()
    if not binary.is_file():
        raise PerfError(f"--binary {binary} does not exist; there is nothing to measure")
    binary_env = dict(binary_env or {})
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
            "presets": [preset for _dimension, preset in PRESETS],
            "tick_budget_ms": TICK_BUDGET_MS,
            "cache_contract": ("cold = empty MEGU_DATAPACK_CACHE_DIR per process; warm = the "
                              "directory the cold pass populated"),
        },
        "dimensions": {},
        "ticks": {"measured": False, "samples": 0, "ticks": 0},
    }
    total_non_air = Counter()
    total_chunks = Counter()
    with tempfile.TemporaryDirectory(prefix="megu-m3-", dir=workdir_parent) as workroot:
        for dimension_id, preset in PRESETS:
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
                "work": work_identity(dimension_id, seeds, window, chunks, non_air),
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


def verify_receipt(receipt, vanilla=None, *, max_ratio=DEFAULT_MAX_RATIO,
                   max_p99_tick_ms=TICK_BUDGET_MS,
                   max_overrun_rate=DEFAULT_MAX_OVERRUN_RATE):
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
            findings.extend(self_consistency_findings("vanilla", vanilla_dimensions))
            # Which dimension the baseline failed to reproduce against itself, so an
            # unequal-arm finding does not read as the port having generated less.
            baseline_drift = drifting_dimensions(vanilla_dimensions)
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
                findings.extend(equal_work_findings(
                    mine.get("work") or {}, reference.get("work") or {}, label, hint))
                for arm_name in ("cold", "warm"):
                    left = mine.get(arm_name) or {}
                    right = reference.get(arm_name) or {}
                    if not right:
                        findings.append(f"{label}/{arm_name}: vanilla arm is missing")
                        continue
                    if (left.get("chunks") != right.get("chunks")
                            or left.get("non_air_blocks") != right.get("non_air_blocks")):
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


def comparison_summary(receipt, vanilla, max_ratio):
    """Per-dimension ratios for the receipt (evidence, not just a verdict).

    An arm whose measured work differs from the baseline reports no ratio at all: the number
    would be a speedup claim over a different amount of work, which is the one thing this
    harness exists to prevent.
    """
    summary = {}
    for dimension_id, row in sorted((receipt.get("dimensions") or {}).items()):
        reference = ((vanilla or {}).get("dimensions") or {}).get(dimension_id) or {}
        entry = {}
        for arm_name in ("cold", "warm"):
            mine = row.get(arm_name) or {}
            theirs = reference.get(arm_name) or {}
            if ((mine.get("chunks"), mine.get("non_air_blocks"))
                    != (theirs.get("chunks"), theirs.get("non_air_blocks"))):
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
                }
        summary[dimension_id] = entry
    return summary


# ------------------------------------------------------------------------------ main


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--run", action="store_true",
                        help="measure the built binary (never builds it)")
    parser.add_argument("--binary", metavar="PATH", help="built megu binary to drive")
    parser.add_argument("--out", metavar="PATH", help="receipt path for --run")
    parser.add_argument("--tick-log", metavar="PATH",
                        help="live streaming server log with [tick] telemetry")
    parser.add_argument("--verify-receipt", metavar="PATH", help="megu receipt to verify")
    parser.add_argument("--vanilla", metavar="PATH", help="vanilla receipt (equal-work baseline)")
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
        if args.run:
            if not args.binary:
                raise PerfError("--run needs --binary <path> (the built binary to measure)")
            if not args.out:
                raise PerfError("--run needs --out <receipt.json>")
            receipt = build_receipt(args.binary, tick_log=args.tick_log,
                                    timeout_s=args.timeout, workdir_parent=args.workdir)
            vanilla = None
            if args.vanilla:
                vanilla = json.loads(Path(args.vanilla).read_bytes())
            findings = verify_receipt(receipt, vanilla, max_ratio=args.max_ratio,
                                      max_p99_tick_ms=args.max_p99_tick_ms,
                                      max_overrun_rate=args.max_overrun_rate)
            receipt["findings"] = findings
            receipt["verdict"] = "PASS" if not findings else "FAIL"
            if vanilla is not None:
                receipt["comparison"] = comparison_summary(receipt, vanilla, args.max_ratio)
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
                vanilla_path = Path(args.vanilla)
                try:
                    vanilla = json.loads(vanilla_path.read_bytes())
                except OSError as error:
                    raise PerfError(f"{vanilla_path} is unreadable ({error})") from error
                except json.JSONDecodeError as error:
                    raise PerfError(f"{vanilla_path} is not valid JSON ({error})") from error
            findings = verify_receipt(receipt, vanilla, max_ratio=args.max_ratio,
                                      max_p99_tick_ms=args.max_p99_tick_ms,
                                      max_overrun_rate=args.max_overrun_rate)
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
    return 0


if __name__ == "__main__":
    sys.exit(main())
