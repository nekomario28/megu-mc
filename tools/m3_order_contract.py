#!/usr/bin/env python3
"""Order-tolerant M3 worldgen parity contract.

Vanilla worldgen is nondeterministic even with a frozen clock: overlapping
feature passes resolve contested writes in wall-clock-derived order
(MC-239247), so two vanilla runs of the same (seed, dimension, window) differ
at the cell level and in their non-air totals. Byte-exact vanilla-vs-port
equality is therefore impossible even in principle — vanilla cannot reproduce
itself. This tool replaces that impossible requirement with a contract that is
sensitive to real implementation defects (wrong noise, wrong placement logic,
wrong block palettes) but insensitive to overlap-ordering noise.

The contract is evaluated per work unit — one (dimension, seed, chunk_window,
y_window) — and has three evidence tiers:

* order-free invariants (always required): the chunk set, the structure-start
  names, and the biome quart assignment must be identical across the port and
  every vanilla run. These are pure functions of (seed, dimension, position)
  and cannot be moved by feature-write ordering, so any difference is a real
  defect.
* the vanilla self-envelope (required): the port's non-air total must lie
  inside the range the vanilla runs themselves produced, and — when worlds are
  supplied — the port's nearest cell distance to a vanilla run must not exceed
  the largest vanilla-vs-vanilla cell distance. A port outside the envelope the
  reference cannot reproduce is a defect signal, not ordering noise.
* canonical-order replay (the strong check, when a recorded decoration order
  and a port artifact produced under it are supplied): the port replayed under
  a vanilla run's recorded population order must reproduce that run's cells
  exactly. With ordering controlled on both sides, any remaining difference is
  an implementation defect — this is the check that catches a wrong-noise or
  wrong-palette bug the envelope would miss.

`collect` builds a `megu-m3-order-contract/1` receipt from a manifest that
declares the port and vanilla run artifacts; `verify-receipt` re-derives every
unit verdict from the recorded metrics alone — the receipt carries the
invariant payloads precisely so verification needs no worlds and fails closed
on a forged or incomplete receipt.

Run: python3 tools/m3_order_contract.py --self-test
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import chunk_triage as ct  # noqa: E402

SCHEMA = "megu-m3-order-contract/1"
MANIFEST_SCHEMA = "megu-m3-order-manifest/1"
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
GIT_SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")

# A work unit is one (dimension, seed) over the declared chunk/y window. The
# contract needs at least this many vanilla runs before it calls the observed
# non-air range an "envelope" rather than a single sample.
DEFAULT_MIN_VANILLA_RUNS = 2


class ContractError(Exception):
    """Invalid manifest/receipt input — reported as exit 2, never a verdict."""


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def chunk_window_coords(window):
    """`{origin:[x,z], n}` -> the list of (cx, cz) the window covers, row-major."""
    origin = window["origin"]
    n = int(window["n"])
    return [(int(origin[0]) + dx, int(origin[1]) + dz)
            for dz in range(n) for dx in range(n)]


def _require_int(mapping, key, where):
    value = mapping.get(key)
    if not isinstance(value, int) or isinstance(value, bool):
        raise ContractError(f"{where}.{key} must be an integer, got {value!r}")
    return value


def _window_dict(window, where):
    if not isinstance(window, dict):
        raise ContractError(f"{where} must be an object with origin/n")
    origin = window.get("origin")
    if (not isinstance(origin, list) or len(origin) != 2
            or not all(isinstance(v, int) and not isinstance(v, bool) for v in origin)):
        raise ContractError(f"{where}.origin must be [x, z] integers")
    n = _require_int(window, "n", where)
    if n < 1:
        raise ContractError(f"{where}.n must be >= 1, got {n}")
    return {"origin": [int(origin[0]), int(origin[1])], "n": n}


def _y_window_dict(y_window, where):
    if not isinstance(y_window, dict):
        raise ContractError(f"{where} must be an object with min_y/height")
    min_y = _require_int(y_window, "min_y", where)
    height = _require_int(y_window, "height", where)
    if height <= 0 or height % 16 != 0 or min_y % 16 != 0:
        raise ContractError(
            f"{where} must be section-aligned with positive height "
            f"(got min_y={min_y}, height={height})")
    return {"min_y": min_y, "height": height}


# ----------------------------------------------------------------- world metrics


def _structure_starts(chunk):
    """Structure-start names for a loaded chunk (order-free, seed-determined)."""
    nbt = chunk.get("nbt") or {}
    starts = (nbt.get("structures") or {}).get("starts") or {}
    return sorted(str(name) for name in starts)


def _load_window(world, coords, y_window, nbt_cache):
    """Load every window chunk of `world`; returns {coord: chunk} or raises.

    A chunk the world does not hold is a hard error here: the contract compares
    the same rectangle on both sides, and a silently skipped chunk would let a
    missing region read as parity.
    """
    loaded = {}
    for cx, cz in coords:
        loaded[(cx, cz)] = ct.load_native_chunk(
            world, cx, cz, min_y_override=y_window["min_y"],
            height_override=y_window["height"],
            nbt_cache=nbt_cache, out_of_window="report")
    return loaded


def _cells_diff_count(cells_a, cells_b):
    """(total diffs, air-boundary diffs) between two equal-length cell lists.

    Ordering noise resolves contested writes between *placed features* and the
    blocks they overwrite, so it shows up overwhelmingly as air<->block swaps at
    feature boundaries; a wrong-palette or wrong-noise defect moves solid
    blocks into other solid blocks. The split is evidence for the report.
    """
    if len(cells_a) != len(cells_b):
        raise ContractError(
            f"cell window length mismatch: {len(cells_a)} vs {len(cells_b)}")
    total = 0
    air_boundary = 0
    for sa, sb in zip(cells_a, cells_b):
        if sa == sb:
            continue
        total += 1
        if (sa in ct.AIR_STATES) != (sb in ct.AIR_STATES):
            air_boundary += 1
    return total, air_boundary


def _world_metrics(world, coords, y_window, nbt_cache):
    """non-air total, cell payload, structure starts and biome quarts."""
    chunks = _load_window(world, coords, y_window, nbt_cache)
    non_air = 0
    structure_starts = {}
    biomes = {}
    cells = {}
    for coord, chunk in chunks.items():
        non_air += int(chunk["meta"]["non_air"])
        structure_starts[f"{coord[0]},{coord[1]}"] = _structure_starts(chunk)
        # `quarts` maps section-Y -> the 16 biome names of that section's quart
        # columns; it is a pure function of (seed, position) and cannot be moved
        # by feature ordering, so it is an order-free invariant.
        biomes[f"{coord[0]},{coord[1]}"] = {
            str(sy): list(names) for sy, names in chunk["quarts"].items()}
        cells[f"{coord[0]},{coord[1]}"] = chunk["cells"]
    return {"non_air": non_air, "structure_starts": structure_starts,
            "biomes": biomes, "cells": cells}


def _diff_metrics(a_cells, b_cells, coords):
    """Cell diffs between two {coord: cells} maps that both cover `coords`."""
    total = air = 0
    per_chunk = {}
    for coord in coords:
        key = f"{coord[0]},{coord[1]}"
        ca = a_cells.get(key)
        cb = b_cells.get(key)
        if ca is None or cb is None:
            raise ContractError(f"chunk {coord} missing from a compared window")
        d, ab = _cells_diff_count(ca, cb)
        per_chunk[key] = {"diffs": d, "air_boundary": ab}
        total += d
        air += ab
    return {"diffs": total, "air_boundary": air,
            "content": total - air, "per_chunk": per_chunk}


# ------------------------------------------------------------------ verdicts


def _unit_envelope(vanilla_non_airs):
    """{min,max,samples} of the vanilla non-air samples; None when empty."""
    values = [int(v) for v in vanilla_non_airs if v is not None]
    if not values:
        return None
    return {"min": min(values), "max": max(values), "samples": sorted(values)}


def _order_free_findings(unit):
    """Structure starts and biome quarts must be identical on both sides.

    A count-only run (no world) records `None` for both payloads; the invariant
    is only checkable when *both* sides measured it, so `None` is skipped rather
    than read as a mismatch.
    """
    findings = []
    label = f"{unit['dimension']} seed {unit['seed']}"
    port = unit["port"]
    for run in unit.get("vanilla_runs") or []:
        rlabel = run.get("label") or "?"
        if (run.get("structure_starts") is not None
                and port.get("structure_starts") is not None
                and run.get("structure_starts") != port.get("structure_starts")):
            findings.append(
                f"{label}: structure-start sets differ between the port and "
                f"vanilla run {rlabel!r}; structure placement is seed-determined "
                "and cannot be moved by feature ordering")
        if (run.get("biomes") is not None and port.get("biomes") is not None
                and run.get("biomes") != port.get("biomes")):
            findings.append(
                f"{label}: biome quart assignment differs between the port and "
                f"vanilla run {rlabel!r}; biomes are noise-determined before "
                "features run and cannot be moved by feature ordering")
    return findings


def _envelope_findings(unit):
    """The port's non-air total must sit inside the vanilla self-envelope."""
    findings = []
    label = f"{unit['dimension']} seed {unit['seed']}"
    vanilla = [int(r["non_air"]) for r in (unit.get("vanilla_runs") or [])
               if r.get("non_air") is not None]
    envelope = _unit_envelope(vanilla)
    unit["non_air_envelope"] = envelope
    port_non_air = unit.get("port", {}).get("non_air")
    unit["port_non_air"] = port_non_air
    if port_non_air is None:
        findings.append(f"{label}: port non_air is not recorded")
        return findings
    if envelope is None:
        findings.append(f"{label}: no vanilla non-air sample recorded")
        return findings
    if not (envelope["min"] <= int(port_non_air) <= envelope["max"]):
        findings.append(
            f"{label}: port non-air {port_non_air} is outside the vanilla "
            f"self-envelope [{envelope['min']}, {envelope['max']}] over "
            f"{len(vanilla)} run(s); either a port defect or an order member "
            "vanilla never produces — resolve via canonical replay before "
            "reading this as ordering noise")
    return findings


def _cell_envelope_findings(unit):
    """Free-running cell distance must not exceed the vanilla noise floor.

    Only gates when no canonical replay pins the order down: with ordering
    controlled, the replay is the stronger check and the free-running distance
    (which still mixes ordering noise) is informational.
    """
    findings = []
    label = f"{unit['dimension']} seed {unit['seed']}"
    cell = unit.get("cell_metrics")
    if not cell:
        return findings
    port_diffs = cell.get("port_vs_vanilla") or []
    vanilla_pairs = cell.get("vanilla_pairs") or []
    pair_max = max((int(p["diffs"]) for p in vanilla_pairs), default=None)
    nearest = min((int(d["diffs"]) for d in port_diffs), default=None)
    unit["cell_envelope"] = {
        "port_nearest": nearest,
        "vanilla_furthest_pair": pair_max,
        "within": (nearest is not None and pair_max is not None
                   and nearest <= pair_max),
    }
    if unit.get("canonical_replays"):
        return findings
    if nearest is not None and pair_max is not None and nearest > pair_max:
        findings.append(
            f"{label}: nearest port-vs-vanilla cell distance {nearest} exceeds "
            f"the furthest vanilla-vs-vanilla distance {pair_max}; the port is "
            "further from every vanilla run than vanilla runs are from each "
            "other — a defect signal, not ordering noise")
    return findings


def _replay_findings(unit):
    """A canonical-order replay must reproduce its vanilla run exactly."""
    findings = []
    label = f"{unit['dimension']} seed {unit['seed']}"
    for replay in unit.get("canonical_replays") or []:
        diffs = int(replay.get("diffs") or 0)
        if diffs != 0:
            findings.append(
                f"{label}: canonical-order replay vs vanilla run "
                f"{replay.get('vanilla_run')!r} has {diffs} cell diff(s); with "
                "ordering controlled on both sides any difference is an "
                "implementation defect (noise, placement, or palette)")
    return findings


def evaluate_unit(unit, *, min_vanilla_runs=DEFAULT_MIN_VANILLA_RUNS):
    """Apply the contract rules to one measured unit. Returns findings."""
    label = f"{unit['dimension']} seed {unit['seed']}"
    vanilla = unit.get("vanilla_runs") or []
    if len(vanilla) < int(min_vanilla_runs):
        return [
            f"{label}: {len(vanilla)} vanilla run(s) < {min_vanilla_runs}; the "
            "self-envelope is unmeasured, so ordering noise cannot be bounded"
        ]
    findings = []
    findings.extend(_order_free_findings(unit))
    findings.extend(_envelope_findings(unit))
    findings.extend(_cell_envelope_findings(unit))
    findings.extend(_replay_findings(unit))
    return findings


def evaluate_contract(units, *, min_vanilla_runs=DEFAULT_MIN_VANILLA_RUNS):
    """Per-unit findings plus the dimension rollups the M3 verifier consumes."""
    all_findings = []
    dimensions = {}
    for unit in units:
        findings = evaluate_unit(unit, min_vanilla_runs=min_vanilla_runs)
        unit["verdict"] = "PASS" if not findings else "FAIL"
        unit["findings"] = findings
        all_findings.extend(findings)
        dim = dimensions.setdefault(unit["dimension"], {
            "verdict": "PASS", "seeds": set(), "units": {},
            "non_air_min": 0, "non_air_max": 0, "_units_seen": 0,
        })
        seed = int(unit["seed"])
        dim["seeds"].add(seed)
        dim["units"][str(seed)] = unit["verdict"]
        env = unit.get("non_air_envelope")
        if env is not None:
            # Pooled over seeds: the sum of per-seed envelopes bounds the pooled
            # total the M3 work identity compares.
            dim["non_air_min"] += env["min"]
            dim["non_air_max"] += env["max"]
            dim["_units_seen"] += 1
        if unit["verdict"] != "PASS":
            dim["verdict"] = "FAIL"
    for dim in dimensions.values():
        if dim["_units_seen"] == 0:
            dim["non_air_min"] = dim["non_air_max"] = None
        dim.pop("_units_seen", None)
        dim["seeds"] = sorted(dim["seeds"])
    return all_findings, dimensions


# ------------------------------------------------------------------ collect


def _run_metrics(entry, coords, y_window, nbt_cache, where):
    """Measure one declared run; non-air is counted from its world (authoritative).

    A run may declare only `non_air_blocks` (no world): then the order-free
    invariants and cell metrics are simply absent and the unit degrades to the
    count-level contract. A declared count that disagrees with the world is a
    stale manifest and fails closed.
    """
    world = entry.get("world")
    if not world:
        declared = entry.get("non_air_blocks")
        if declared is None:
            raise ContractError(
                f"{where} declares neither world nor non_air_blocks")
        return {"non_air": int(declared), "structure_starts": None,
                "biomes": None, "cells": None}
    metrics = _world_metrics(world, coords, y_window, nbt_cache)
    declared = entry.get("non_air_blocks")
    if declared is not None and int(declared) != metrics["non_air"]:
        raise ContractError(
            f"{where}: declared non_air_blocks {declared} disagrees with the "
            f"world's measured {metrics['non_air']}; the manifest is stale")
    return metrics


def collect_unit(spec, config, nbt_cache):
    """Measure one manifest unit into the receipt's per-unit record."""
    where = f"unit {spec.get('dimension')}/{spec.get('seed')}"
    dimension = spec.get("dimension")
    seed = _require_int(spec, "seed", where)
    coords = chunk_window_coords(config["chunk_window"])
    y_window = config["y_window"]

    port_entry = spec.get("port") or {}
    port = _run_metrics(port_entry, coords, y_window, nbt_cache, f"{where}.port")
    unit = {
        "dimension": dimension,
        "seed": seed,
        "chunk_window": config["chunk_window"],
        "y_window": y_window,
        "port": {
            "non_air": port["non_air"],
            "world": port_entry.get("world"),
            "order_binding": port_entry.get("order_binding", "default"),
            "structure_starts": port["structure_starts"],
            "biomes": port["biomes"],
        },
        "vanilla_runs": [],
        "cell_metrics": None,
        "canonical_replays": [],
    }

    vanilla_specs = spec.get("vanilla_runs") or []
    vanilla_metrics = []
    vanilla_order_sha = {}
    for index, run_spec in enumerate(vanilla_specs):
        rwhere = f"{where}.vanilla_runs[{index}]"
        label = run_spec.get("label") or f"run{index}"
        run = _run_metrics(run_spec, coords, y_window, nbt_cache, rwhere)
        order_tsv = run_spec.get("order_tsv")
        order_sha = sha256_file(order_tsv) if order_tsv else None
        declared_sha = run_spec.get("order_sha256")
        if declared_sha is not None and declared_sha != order_sha:
            raise ContractError(
                f"{rwhere}: order_sha256 {declared_sha} != sha256(order_tsv) "
                f"{order_sha}; the recorded order binding is stale")
        vanilla_order_sha[label] = order_sha
        unit["vanilla_runs"].append({
            "label": label,
            "non_air": run["non_air"],
            "world": run_spec.get("world"),
            "order_tsv": order_tsv,
            "order_sha256": order_sha,
            "structure_starts": run["structure_starts"],
            "biomes": run["biomes"],
        })
        vanilla_metrics.append((label, run_spec, run))

    # Cell diffs need every compared world to have been loaded.
    have_cells = bool(port["cells"]) and all(m["cells"] for _l, _s, m in vanilla_metrics)
    if have_cells:
        cell = {"port_vs_vanilla": [], "vanilla_pairs": []}
        for label, _rs, vmetrics in vanilla_metrics:
            cell["port_vs_vanilla"].append({
                "vanilla_run": label,
                **_diff_metrics(port["cells"], vmetrics["cells"], coords)})
        for i in range(len(vanilla_metrics)):
            for j in range(i + 1, len(vanilla_metrics)):
                la, ma = vanilla_metrics[i][0], vanilla_metrics[i][2]
                lb, mb = vanilla_metrics[j][0], vanilla_metrics[j][2]
                cell["vanilla_pairs"].append({
                    "a": la, "b": lb,
                    **_diff_metrics(ma["cells"], mb["cells"], coords)})
        unit["cell_metrics"] = cell

    # Canonical-order replays: each names the vanilla run whose order it replays.
    replay_specs = spec.get("canonical_replays") or port_entry.get("replays") or []
    vanilla_by_label = {label: (rs, m) for label, rs, m in vanilla_metrics}
    for index, replay in enumerate(replay_specs):
        rwhere = f"{where}.canonical_replays[{index}]"
        target = replay.get("vanilla_run")
        if target not in vanilla_by_label:
            raise ContractError(
                f"{rwhere}: vanilla_run {target!r} is not one of the declared "
                f"vanilla runs {[l for l, _s, _m in vanilla_metrics]}")
        _rs, vmetrics = vanilla_by_label[target]
        rworld = replay.get("world")
        if not rworld:
            raise ContractError(f"{rwhere} declares no world to diff")
        rmetrics = _run_metrics(
            {"world": rworld}, coords, y_window, nbt_cache, rwhere)
        diffs = _diff_metrics(rmetrics["cells"], vmetrics["cells"], coords)
        order_tsv = replay.get("order_tsv")
        order_sha = sha256_file(order_tsv) if order_tsv else None
        # The replay must be bound to the same recorded order as its vanilla run:
        # the order file it replayed must hash to the vanilla run's order file.
        target_order_sha = vanilla_order_sha.get(target)
        if order_tsv and target_order_sha and order_sha != target_order_sha:
            raise ContractError(
                f"{rwhere}: replay order_sha256 {order_sha} != vanilla run "
                f"{target!r} order {target_order_sha}; the replay is not bound "
                "to the recorded order")
        unit["canonical_replays"].append({
            "vanilla_run": target,
            "world": rworld,
            "order_tsv": order_tsv,
            "order_sha256": order_sha,
            "diffs": diffs["diffs"],
            "air_boundary": diffs["air_boundary"],
        })
    return unit


def collect(manifest_path, out_path):
    manifest = json.loads(Path(manifest_path).read_bytes())
    if manifest.get("schema") != MANIFEST_SCHEMA:
        raise ContractError(
            f"manifest schema {manifest.get('schema')!r} is not {MANIFEST_SCHEMA}")
    config_in = manifest.get("config") or {}
    chunk_window = _window_dict(config_in.get("chunk_window"), "config.chunk_window")
    y_window = _y_window_dict(config_in.get("y_window"), "config.y_window")
    min_runs = int(config_in.get("min_vanilla_runs", DEFAULT_MIN_VANILLA_RUNS))
    if min_runs < 2:
        raise ContractError("config.min_vanilla_runs must be >= 2")
    config = dict(config_in)
    config["chunk_window"] = chunk_window
    config["y_window"] = y_window

    nbt_cache = {}
    units = []
    for spec in manifest.get("units") or []:
        units.append(collect_unit(spec, config, nbt_cache))
    if not units:
        raise ContractError("manifest declares no units")

    findings, dimensions = evaluate_contract(units, min_vanilla_runs=min_runs)
    verdict = "PASS" if not findings else "FAIL"
    receipt = {
        "schema": SCHEMA,
        "verdict": verdict,
        "findings": findings,
        "git_sha": manifest.get("git_sha"),
        "jar": manifest.get("jar"),
        "megu": manifest.get("megu"),
        "config": {
            "seeds": sorted({int(u["seed"]) for u in units}),
            "chunk_window": chunk_window,
            "y_window": y_window,
            "min_vanilla_runs": min_runs,
            "dimensions": config.get("dimensions") or {},
        },
        "units": {f"{u['dimension']}/{u['seed']}": u for u in units},
        "dimensions": dimensions,
    }
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    Path(out_path).write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
    return receipt


# -------------------------------------------------------------- verify receipt


def _receipt_unit_findings(unit, min_vanilla_runs):
    """Re-derive one stored unit's verdict from its recorded metrics.

    The receipt keeps the order-free invariant payloads (structure starts,
    biome quarts) and the aggregate cell diffs, so every contract rule is
    recomputable without the worlds. Anything that cannot be re-derived is a
    finding, not a silent pass.
    """
    findings = []
    label = f"{unit.get('dimension')} seed {unit.get('seed')}"
    vanilla = unit.get("vanilla_runs") or []
    if len(vanilla) < int(min_vanilla_runs):
        return [f"{label}: {len(vanilla)} vanilla run(s) recorded"]
    port = unit.get("port") or {}
    if port.get("non_air") is None:
        findings.append(f"{label}: port non_air is not recorded")
    # Order-free invariants are only checkable when both sides recorded them;
    # a world-less (count-only) run legitimately has none.
    for run in vanilla:
        rlabel = run.get("label") or "?"
        if (run.get("structure_starts") is not None
                and port.get("structure_starts") is not None
                and run.get("structure_starts") != port.get("structure_starts")):
            findings.append(
                f"{label}: recorded structure-start sets differ for vanilla "
                f"run {rlabel!r}")
        if (run.get("biomes") is not None and port.get("biomes") is not None
                and run.get("biomes") != port.get("biomes")):
            findings.append(
                f"{label}: recorded biome quarts differ for vanilla run {rlabel!r}")
    # Non-air envelope.
    env = unit.get("non_air_envelope")
    vanilla_non_airs = [r.get("non_air") for r in vanilla]
    recomputed_env = _unit_envelope(vanilla_non_airs)
    if env != recomputed_env:
        findings.append(
            f"{label}: recorded non_air_envelope {env} disagrees with the "
            f"recorded vanilla samples ({recomputed_env})")
    elif env is not None and port.get("non_air") is not None:
        if not (env["min"] <= int(port["non_air"]) <= env["max"]):
            findings.append(
                f"{label}: recorded port non-air {port['non_air']} is outside "
                f"the recorded envelope [{env['min']}, {env['max']}]")
    # Cell envelope.
    cell = unit.get("cell_metrics")
    if cell:
        port_diffs = cell.get("port_vs_vanilla") or []
        pairs = cell.get("vanilla_pairs") or []
        pair_max = max((int(p.get("diffs", -1)) for p in pairs), default=None)
        nearest = min((int(d.get("diffs", 1 << 62)) for d in port_diffs),
                      default=None)
        recorded_env = unit.get("cell_envelope") or {}
        expected_within = (nearest is not None and pair_max is not None
                           and nearest <= pair_max)
        if bool(recorded_env.get("within")) != bool(expected_within):
            findings.append(
                f"{label}: recorded cell_envelope.within disagrees with the "
                "recorded diffs")
        if not unit.get("canonical_replays") and nearest is not None \
                and pair_max is not None and nearest > pair_max:
            findings.append(
                f"{label}: recorded nearest port-vs-vanilla distance {nearest} "
                f"exceeds the furthest vanilla-vs-vanilla distance {pair_max}")
    # Canonical replays.
    for replay in unit.get("canonical_replays") or []:
        if int(replay.get("diffs") or 0) != 0:
            findings.append(
                f"{label}: recorded canonical replay vs "
                f"{replay.get('vanilla_run')!r} has {replay.get('diffs')} diff(s)")
    return findings


def verify_receipt(path):
    """Re-check a `megu-m3-order-contract/1` receipt without touching worlds.

    Returns (findings, receipt). Fail-closed: schema, bindings, per-unit
    verdicts, and the overall verdict are all re-derived from the recorded
    evidence. A receipt whose recorded verdict disagrees with its own metrics
    fails.
    """
    receipt = json.loads(Path(path).read_bytes())
    findings = []
    if not isinstance(receipt, dict):
        return ["receipt is not an object"], receipt
    if receipt.get("schema") != SCHEMA:
        return [f"receipt schema {receipt.get('schema')!r} is not {SCHEMA}"], receipt
    config = receipt.get("config") or {}
    min_runs = int(config.get("min_vanilla_runs", DEFAULT_MIN_VANILLA_RUNS))
    git_sha = receipt.get("git_sha")
    if not GIT_SHA_RE.match(str(git_sha or "")):
        findings.append(f"git_sha {git_sha!r} is not a revision id")
    megu = receipt.get("megu") or {}
    if not HEX64_RE.match(str(megu.get("sha256") or "")):
        findings.append("megu binary sha256 is missing or malformed")

    units = receipt.get("units") or {}
    if not units:
        findings.append("receipt records no units")
    recomputed = []
    for key in sorted(units):
        unit = units[key]
        unit_findings = _receipt_unit_findings(unit, min_runs)
        recorded = unit.get("verdict")
        unit_clean = not unit_findings
        if recorded == "PASS" and not unit_clean:
            findings.append(
                f"{key}: recorded verdict PASS disagrees with its metrics")
        elif recorded == "FAIL" and unit_clean:
            # FAIL on evidence verify cannot see is still a FAIL; do not upgrade.
            pass
        elif recorded not in ("PASS", "FAIL"):
            findings.append(f"{key}: unit verdict {recorded!r} is invalid")
        recomputed.extend(unit_findings)
    findings.extend(recomputed)

    # Dimension rollups must be consistent with the unit verdicts.
    dims = receipt.get("dimensions") or {}
    for dim_id, dim in dims.items():
        unit_verdicts = dim.get("units") or {}
        expected = ("PASS" if unit_verdicts
                    and all(v == "PASS" for v in unit_verdicts.values())
                    else "FAIL")
        if dim.get("verdict") != expected:
            findings.append(
                f"{dim_id}: dimension verdict {dim.get('verdict')!r} disagrees "
                f"with its units {unit_verdicts}")
    # The overall verdict must agree with the recorded findings and the
    # recomputed evidence. A recorded FAIL stands; a recorded PASS must be clean.
    recorded_verdict = receipt.get("verdict")
    recorded_findings = receipt.get("findings") or []
    if recorded_verdict == "PASS":
        if recorded_findings:
            findings.append("verdict PASS but the receipt records findings")
        if findings:
            findings.append("verdict PASS disagrees with the recomputed evidence")
    elif recorded_verdict == "FAIL":
        pass  # a recorded FAIL is never upgraded without re-collecting
    else:
        findings.append(f"verdict {recorded_verdict!r} is invalid")
    return findings, receipt


# ------------------------------------------------------------- dimension view


def dimension_coverage(contract, seeds, chunk_window):
    """Per-dimension order-tolerant view for the M3 verifier.

    Returns {dimension: {"verdict", "non_air_min", "non_air_max",
    "non_air_port_pooled", "covered_seeds"}} for dimensions whose contract
    units cover every requested seed over the same window. A dimension absent
    here is *not* order-tolerant: the M3 verifier must fall back to strict
    non-air equality (fail closed).
    """
    wanted_seeds = sorted(int(s) for s in seeds)
    wanted_origin = [int(chunk_window["origin"][0]), int(chunk_window["origin"][1])]
    wanted_n = int(chunk_window["n"])
    out = {}
    config = contract.get("config") or {}
    contract_window = config.get("chunk_window") or {}
    same_window = (list(contract_window.get("origin") or []) == wanted_origin
                   and int(contract_window.get("n") or -1) == wanted_n)
    if not same_window:
        return out
    dims = contract.get("dimensions") or {}
    units = contract.get("units") or {}
    for dim_id, dim in dims.items():
        if dim.get("verdict") != "PASS":
            continue
        covered = sorted(int(s) for s in (dim.get("seeds") or []))
        if covered != wanted_seeds:
            continue
        lo = dim.get("non_air_min")
        hi = dim.get("non_air_max")
        if lo is None or hi is None:
            continue
        port_pooled = 0
        ok = True
        for seed in wanted_seeds:
            unit = units.get(f"{dim_id}/{seed}")
            port_non_air = ((unit or {}).get("port") or {}).get("non_air")
            if port_non_air is None:
                ok = False
                break
            port_pooled += int(port_non_air)
        if not ok:
            continue
        out[dim_id] = {
            "verdict": "PASS",
            "non_air_min": int(lo),
            "non_air_max": int(hi),
            "non_air_port_pooled": port_pooled,
            "covered_seeds": covered,
        }
    return out


def non_air_within(port_value, coverage):
    """True when `port_value` lies in the dimension's pooled vanilla envelope."""
    if coverage is None:
        return False
    return int(coverage["non_air_min"]) <= int(port_value) <= int(coverage["non_air_max"])


def unit_non_air_envelope(contract, dimension, seed):
    """The recorded per-(dimension,seed) non-air envelope, or None."""
    unit = (contract.get("units") or {}).get(f"{dimension}/{int(seed)}")
    if not unit:
        return None
    env = unit.get("non_air_envelope") or {}
    if env.get("min") is None or env.get("max") is None:
        return None
    return {"min": int(env["min"]), "max": int(env["max"])}


def unit_non_air_within(contract, dimension, seed, port_non_air):
    """Per-(dimension,seed) envelope check for the interleaved pair path."""
    env = unit_non_air_envelope(contract, dimension, seed)
    if env is None:
        return False
    return env["min"] <= int(port_non_air) <= env["max"]


# ------------------------------------------------------------------ self-test


def _self_test():
    """Hermetic checks of the verdict math (no worlds required)."""
    env = _unit_envelope([270122, 270111, 270151])
    assert env == {"min": 270111, "max": 270151,
                   "samples": [270111, 270122, 270151]}
    assert _unit_envelope([]) is None

    def make_unit(port_non_air):
        return {
            "dimension": "minecraft:overworld", "seed": -1,
            "port": {"non_air": port_non_air, "structure_starts": {}, "biomes": {}},
            "vanilla_runs": [
                {"label": "a", "non_air": 270122,
                 "structure_starts": {}, "biomes": {}},
                {"label": "b", "non_air": 270111,
                 "structure_starts": {}, "biomes": {}},
            ],
        }

    # A port inside the envelope passes; outside fails.
    assert evaluate_unit(make_unit(270115), min_vanilla_runs=2) == []
    f = evaluate_unit(make_unit(269000), min_vanilla_runs=2)
    assert any("outside the vanilla self-envelope" in x for x in f), f
    # Fewer than min runs fails closed.
    thin = make_unit(270115)
    thin["vanilla_runs"] = thin["vanilla_runs"][:1]
    f = evaluate_unit(thin, min_vanilla_runs=2)
    assert any("unmeasured" in x for x in f), f
    # A canonical replay with a nonzero diff is a defect.
    replay = make_unit(270115)
    replay["canonical_replays"] = [{"vanilla_run": "a", "diffs": 3}]
    f = evaluate_unit(replay, min_vanilla_runs=2)
    assert any("implementation defect" in x for x in f), f
    # Order-free invariant violations fail even inside the envelope.
    inv = make_unit(270115)
    inv["vanilla_runs"][0]["biomes"] = {"0,0": {"-4": ["minecraft:plains"]}}
    f = evaluate_unit(inv, min_vanilla_runs=2)
    assert any("biome quart" in x for x in f), f
    inv2 = make_unit(270115)
    inv2["vanilla_runs"][0]["structure_starts"] = {"0,0": ["minecraft:village"]}
    f = evaluate_unit(inv2, min_vanilla_runs=2)
    assert any("structure-start" in x for x in f), f

    # dimension_coverage / envelope helpers.
    contract = {
        "config": {"chunk_window": {"origin": [0, 0], "n": 3},
                   "y_window": {"min_y": -64, "height": 384}},
        "dimensions": {"minecraft:overworld": {
            "verdict": "PASS", "seeds": [0, -1],
            "non_air_min": 100, "non_air_max": 200}},
        "units": {
            "minecraft:overworld/0": {
                "port": {"non_air": 120},
                "non_air_envelope": {"min": 90, "max": 110}},
            "minecraft:overworld/-1": {
                "port": {"non_air": 130},
                "non_air_envelope": {"min": 95, "max": 115}},
        },
    }
    cov = dimension_coverage(contract, [0, -1], {"origin": [0, 0], "n": 3})
    assert "minecraft:overworld" in cov
    assert cov["minecraft:overworld"]["non_air_port_pooled"] == 250
    assert non_air_within(150, cov["minecraft:overworld"])
    assert not non_air_within(250, cov["minecraft:overworld"])
    assert unit_non_air_within(contract, "minecraft:overworld", -1, 100)
    assert not unit_non_air_within(contract, "minecraft:overworld", -1, 130)
    assert unit_non_air_envelope(contract, "minecraft:overworld", -1) == {
        "min": 95, "max": 115}
    # A FAIL dimension or a seed/window mismatch yields no coverage.
    bad = json.loads(json.dumps(contract))
    bad["dimensions"]["minecraft:overworld"]["verdict"] = "FAIL"
    assert dimension_coverage(bad, [0, -1], {"origin": [0, 0], "n": 3}) == {}
    assert dimension_coverage(contract, [0], {"origin": [0, 0], "n": 3}) == {}
    assert dimension_coverage(contract, [0, -1], {"origin": [1, 0], "n": 3}) == {}
    print("m3_order_contract self-test: ok")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--self-test", action="store_true")
    sub = parser.add_subparsers(dest="command")
    p_collect = sub.add_parser("collect", help="build a contract receipt from a manifest")
    p_collect.add_argument("--manifest", required=True)
    p_collect.add_argument("--out", required=True)
    p_verify = sub.add_parser("verify-receipt", help="re-check a contract receipt")
    p_verify.add_argument("receipt")
    args = parser.parse_args(argv)
    if args.self_test:
        return _self_test()
    try:
        if args.command == "collect":
            receipt = collect(args.manifest, args.out)
            print(f"m3 order contract: {receipt['verdict']} -> {args.out}")
            for finding in receipt["findings"]:
                print(f"  FAIL {finding}")
            return 0 if receipt["verdict"] == "PASS" else 1
        if args.command == "verify-receipt":
            findings, _receipt = verify_receipt(args.receipt)
            verdict = "PASS" if not findings else "FAIL"
            print(f"m3 order contract verify: {verdict} — {args.receipt}")
            for finding in findings:
                print(f"  FAIL {finding}")
            return 0 if not findings else 1
        parser.error("give collect or verify-receipt (or --self-test)")
    except ContractError as error:
        print(f"m3 order contract: ERROR: {error}", file=sys.stderr)
        return 2
    except (OSError, json.JSONDecodeError) as error:
        print(f"m3 order contract: ERROR: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
