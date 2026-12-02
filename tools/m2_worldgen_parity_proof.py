#!/usr/bin/env python3
"""M2 full-range worldgen parity proof: coverage matrix, world comparison, receipt verifier.

    tools/m2_worldgen_parity_proof.py --plan <plan.json>
    tools/m2_worldgen_parity_proof.py --compare <native-root> <megu-root> \
        --jar /path/server.jar --megu-binary target/release/megu --out <receipt.json>
    tools/m2_worldgen_parity_proof.py --verify-receipt <receipt.json> [--datapack <dir>]

Why this exists: "all vanilla biomes and structures, in all three dimensions, on signed
seeds and negative coordinates" is a claim a single fixture cannot make, and a matrix
that is written by hand drifts from the pack the moment a biome is added. This harness
derives the *expected* set from the installed datapack every run and then measures what
was actually captured:

* the biome list, the structure list and the dimension list come from
  `datapacks/*/data/<ns>/worldgen/{biome,structure}/*.json` and the pack's own
  `tags/worldgen/biome/is_*` tags (never a literal list in this file);
* the y window of each dimension comes from `worldgen/world_preset/normal.json` ->
  `dimension.*.generator.settings` -> `worldgen/noise_settings/<id>.json`'s
  `noise.min_y`/`noise.height`;
* a structure's dimension comes from its own `biomes` reference expanded through the
  biome tags and intersected with the dimension tags - the same graph the port resolves
  at load time;
* a biome no dimension tag contains (`the_void`) cannot appear in generated chunks, so
  it is declared `unreachable` *by data*; the verifier rejects a receipt that excludes a
  biome the pack's tags do reach, which is what keeps the exemption from becoming
  fixture filtering.

Both sides of a comparison are Anvil worlds, which is what the existing plumbing already
produces and reads: `tools/carve-agent/native_fixture.sh` saves the pinned server's
chunks, `megu --export-anvil <out>` saves the port's, and every cell and block entity is
read by `tools/chunk_triage.py` - the same reader `tools/chunk_triage.py` uses for its
single-chunk triage. A parity claim therefore sees canonical block states *and* the
block-entity payloads (chest loot seeds, spawner tags), which a name-level dump cannot.

Layout (the plan emits the exact commands that produce it):

    <native-root>/seed<SEED>/<dimension>/world   pinned-server world of that dimension
    <megu-root>/seed<SEED>/<dimension>/world     the port's world of that dimension

`<dimension>` is the part after `:` (`overworld`, `the_nether`, `the_end`); the reader
also accepts a world root directly under `seed<SEED>/`, and `--seed N` for a bare world
root pair.

Exit codes:
  0  plan written / comparison matched (PASS) / receipt verified
  1  comparison found a mismatch, or the receipt failed a gate (FAIL)
  2  invalid input, missing datapack, missing jar or binary binding, unreadable capture

Self-checks that exist because the alternative is a green harness that proves nothing:
zero compared cells, a chunk absent on one side, a differing `min_y`/`height` window, a
missing biome/structure/dimension, a seed set without a negative or full-range value, a
capture window that does not cover the dimension's declared y range, or a `verdict`
field that disagrees with the evidence - each is a finding, never a silent pass.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
sys.path.insert(0, str(TOOLS))
import chunk_triage  # noqa: E402

SCHEMA = "megu-m2-worldgen-parity/1"
PLAN_SCHEMA = "megu-m2-worldgen-coverage-plan/1"
INVENTORY_SCHEMA = "megu-m2-worldgen-inventory/1"

# The pinned 1.21.1 server bundler (the same identity every capture recipe checks).
JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"

# Signed seed ladder: zero, a positive matrix seed, negatives, and the two 64-bit
# extremes. The extremes are the values that make `nextInt(bound)` reduce the low bits
# of a saturated seed; a harness that only ever sees 0 and 4242 cannot see that class.
SEEDS = (0, 4242, -1, -4291758, 9223372036854775807, -9223372036854775808)
# Structure slices run a narrower seed ladder: one candidate scan per structure is
# already a full admission sweep, and the seed ladder above is proven by the world
# windows. These are the seeds the frozen acceptance set uses (0, -1, 4242).
STRUCTURE_SEEDS = (0, -1, 4242)
# Two 3x3 windows per (seed, dimension): one around the origin, one entirely in the
# negative quadrant. Together they hold x/y/z at zero, positive and negative.
WORLD_WINDOWS = ({"origin": (0, 0), "n": 3}, {"origin": (-33, -17), "n": 3})
# Placement cells per side of a structure scan: a random-spread set of spacing S puts at
# most one candidate per S-chunk cell, so 2*SCAN_CELLS+1 cells covers a square window
# with S*SCAN_CELLS chunks of margin.
SCAN_CELLS = 1
# A seed whose magnitude reaches this bound is "full-range" (the extremes above).
FULL_RANGE_SEED = 1 << 62

SEED_DIR_RE = re.compile(r"^seed(-?\d+)$")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
GIT_SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")


class ProofError(Exception):
    """Invalid input, or evidence that cannot be read: always exit 2, never a pass."""


# --------------------------------------------------------------------------- helpers


def canonical_json(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def sha256_hex(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def normalize_id(name):
    """`plains` / `minecraft:plains` -> `minecraft:plains`; the pack mixes both forms."""
    text = str(name)
    return text if ":" in text else "minecraft:" + text


def split_id(name):
    namespace, _, path = normalize_id(name).partition(":")
    return namespace, path


def git_sha():
    try:
        proc = subprocess.run(["git", "rev-parse", "HEAD"], cwd=str(ROOT),
                              capture_output=True, text=True, check=False, timeout=30)
    except OSError:
        return "unknown"
    return proc.stdout.strip() if proc.returncode == 0 else "unknown"


# ------------------------------------------------------------------------- datapacks


def _pack_dirs(base):
    base = Path(base)
    if (base / "data").is_dir():
        return [base]
    if not base.is_dir():
        return []
    return [child for child in sorted(base.iterdir()) if (child / "data").is_dir()]


def _has_worldgen(packs):
    for pack in packs:
        for namespace in sorted((pack / "data").iterdir()):
            if (namespace / "worldgen" / "biome").is_dir():
                return True
    return False


def _main_checkout_datapacks():
    """`datapacks/` of the main checkout, when this tree is a git worktree.

    `datapacks/vanilla` is generated game data and is not tracked, so a worktree has no
    copy of it. The data still exists in the checkout that owns the git directory, and
    resolving it there is what lets a lane run the plan and its tests without copying
    Mojang-derived files into a second tree.
    """
    try:
        proc = subprocess.run(["git", "rev-parse", "--git-common-dir"], cwd=str(ROOT),
                              capture_output=True, text=True, check=False, timeout=30)
    except OSError:
        return []
    if proc.returncode != 0 or not proc.stdout.strip():
        return []
    common = Path(proc.stdout.strip())
    if not common.is_absolute():
        common = (ROOT / common).resolve()
    candidate = common.parent / "datapacks"
    return [candidate] if candidate.is_dir() else []


def datapack_packs(explicit=None):
    """The pack directories the inventory is read from, in load order.

    Fail-closed: a missing worldgen tree is exit 2, never an empty inventory. An empty
    inventory would make every coverage gate vacuously true.
    """
    tried = []
    candidates = []
    if explicit is not None:
        candidates.append(Path(explicit))
    env = os.environ.get("MEGU_DATAPACK_ROOT")
    if env:
        candidates.append(Path(env))
    candidates.append(ROOT / "datapacks")
    candidates.extend(_main_checkout_datapacks())
    for candidate in candidates:
        tried.append(str(candidate))
        packs = _pack_dirs(candidate)
        if packs and _has_worldgen(packs):
            return packs
    raise ProofError(
        "no vanilla datapack worldgen tree (data/<ns>/worldgen/biome) under "
        + ", ".join(tried)
        + "; pass --datapack or set MEGU_DATAPACK_ROOT"
    )


def pack_files(packs, subdir):
    """`<ns>:<path>` -> file path for `data/<ns>/<subdir>`; later packs win."""
    found = {}
    for pack in packs:
        for namespace in sorted((pack / "data").iterdir()):
            base = namespace / subdir
            if not base.is_dir():
                continue
            for path in sorted(base.rglob("*.json")):
                rel = path.relative_to(base).with_suffix("").as_posix()
                found[f"{namespace.name}:{rel}"] = path
    return found


def worldgen_files(packs, subdir):
    """`<ns>:<path>` -> file path for one `data/<ns>/worldgen/<subdir>` tree."""
    return pack_files(packs, "worldgen/" + subdir)


def resolve_packs(packs=None):
    """Pack directories from a path, an already-resolved list, or the repository default."""
    if packs is None:
        return datapack_packs()
    if isinstance(packs, (str, bytes, Path)):
        return datapack_packs(packs)
    resolved = [Path(pack) for pack in packs]
    if not resolved:
        raise ProofError("an empty pack list would make every coverage gate vacuous")
    return resolved


def read_json(path, what):
    try:
        return json.loads(Path(path).read_bytes())
    except OSError as error:
        raise ProofError(f"{what}: {path} is unreadable ({error})") from error
    except json.JSONDecodeError as error:
        raise ProofError(f"{what}: {path} is not valid JSON ({error})") from error


def tag_members(tags, reference, depth=0):
    """Expand `#minecraft:is_overworld` into concrete namespaced biome ids."""
    if depth > 8:
        raise ProofError(f"biome tag nesting deeper than 8 at {reference}")
    ref = str(reference)
    if not ref.startswith("#"):
        return {normalize_id(ref)}
    tag_id = normalize_id(ref[1:])
    path = tags.get(tag_id)
    if path is None:
        raise ProofError(
            f"biome tag {tag_id} has no file under worldgen/tags/worldgen/biome; the "
            f"dimension/structure biome graph cannot be resolved"
        )
    document = read_json(path, "biome tag")
    values = document.get("values")
    if not isinstance(values, list):
        raise ProofError(f"{path}: `values` is not a list")
    members = set()
    for value in values:
        if isinstance(value, dict):
            value = value.get("id")
        if not isinstance(value, str):
            raise ProofError(f"{path}: tag entry {value!r} is not a string or {{'id': ...}}")
        members |= tag_members(tags, value, depth + 1)
    return members


def dimension_tag_name(dimension_id):
    """`minecraft:the_nether` -> `minecraft:is_nether` (the pack's dimension tag)."""
    namespace, path = split_id(dimension_id)
    if path.startswith("the_"):
        path = path[4:]
    return f"{namespace}:is_{path}"


def dimension_key(dimension_id):
    """`minecraft:the_nether` -> `the_nether`: the capture directory name."""
    return split_id(dimension_id)[1]


def build_inventory(packs):
    """The expected set: dimensions, biomes, structures and their data-derived links."""
    biomes = worldgen_files(packs, "biome")
    structures = worldgen_files(packs, "structure")
    structure_sets = worldgen_files(packs, "structure_set")
    tags = pack_files(packs, "tags/worldgen/biome")
    presets = worldgen_files(packs, "world_preset")
    noises = worldgen_files(packs, "noise_settings")
    dimension_types = pack_files(packs, "dimension_type")
    if not biomes:
        raise ProofError("the pack has no worldgen/biome files; the biome gate would be vacuous")
    if not structures:
        raise ProofError("the pack has no worldgen/structure files; the structure gate would be vacuous")
    preset_path = presets.get("minecraft:normal")
    if preset_path is None:
        raise ProofError("the pack has no worldgen/world_preset/normal.json; dimensions are unknown")

    preset = read_json(preset_path, "world preset")
    dimensions = {}
    for dimension_id, entry in sorted((preset.get("dimensions") or {}).items()):
        generator = (entry or {}).get("generator") or {}
        settings_id = generator.get("settings")
        if not isinstance(settings_id, str):
            raise ProofError(f"{dimension_id}: generator.settings is not an id ({settings_id!r})")
        settings_path = noises.get(normalize_id(settings_id))
        if settings_path is None:
            raise ProofError(f"{dimension_id}: noise settings {settings_id} is not in the pack")
        noise = (read_json(settings_path, "noise settings") or {}).get("noise") or {}
        try:
            noise_min_y = int(noise["min_y"])
            noise_height = int(noise["height"])
        except (KeyError, TypeError, ValueError) as error:
            raise ProofError(f"{settings_id}: noise.min_y/height is unusable ({noise!r})") from error
        # The comparison window is the dimension *type*'s stored window: a chunk can hold
        # content the terrain pass never writes (the End's 128..255), and a gate that only
        # demanded the noise window would not look at it.
        type_id = (entry or {}).get("type")
        if not isinstance(type_id, str):
            raise ProofError(f"{dimension_id}: dimension type is not an id ({type_id!r})")
        type_path = dimension_types.get(normalize_id(type_id))
        if type_path is None:
            raise ProofError(f"{dimension_id}: dimension type {type_id} is not in the pack")
        type_document = read_json(type_path, "dimension type")
        try:
            y_min = int(type_document["min_y"])
            y_height = int(type_document["height"])
        except (KeyError, TypeError, ValueError) as error:
            raise ProofError(f"{type_id}: min_y/height is unusable") from error
        tag_id = dimension_tag_name(dimension_id)
        members = tag_members(tags, "#" + tag_id)
        dimensions[normalize_id(dimension_id)] = {
            "dimension": normalize_id(dimension_id),
            "key": dimension_key(dimension_id),
            "biome_tag": tag_id,
            "dimension_type": normalize_id(type_id),
            "noise_settings": normalize_id(settings_id),
            "biome_source": ((generator.get("biome_source") or {}).get("type")),
            "biome_preset": ((generator.get("biome_source") or {}).get("preset")),
            "y_min": y_min,
            "y_height": y_height,
            "noise_y_min": noise_min_y,
            "noise_y_height": noise_height,
            "biomes": sorted(members),
        }
    if not dimensions:
        raise ProofError("the world preset declares no dimensions")

    biome_records = {}
    for biome_id, path in sorted(biomes.items()):
        owners = sorted(dim for dim, record in dimensions.items()
                        if normalize_id(biome_id) in record["biomes"])
        biome_records[normalize_id(biome_id)] = {
            "dimensions": owners,
            "sha256": sha256_file(path),
        }
    tagged = {biome for record in dimensions.values() for biome in record["biomes"]}
    unknown_tag_members = sorted(tagged - set(biome_records))
    if unknown_tag_members:
        raise ProofError(
            "dimension biome tags name ids with no biome file: " + ", ".join(unknown_tag_members)
        )

    set_membership = {}
    for set_id, path in sorted(structure_sets.items()):
        document = read_json(path, "structure set")
        placement = document.get("placement") or {}
        for entry in document.get("structures") or []:
            member = entry.get("structure")
            if not isinstance(member, str):
                continue
            set_membership.setdefault(normalize_id(member), []).append({
                "set": normalize_id(set_id),
                "type": placement.get("type"),
                "spacing": placement.get("spacing"),
                "separation": placement.get("separation"),
                "distance": placement.get("distance"),
                "spread": placement.get("spread"),
                "count": placement.get("count"),
            })

    structure_records = {}
    for structure_id, path in sorted(structures.items()):
        document = read_json(path, "structure")
        reference = document.get("biomes")
        if not isinstance(reference, str):
            raise ProofError(f"{structure_id}: `biomes` is not a string ({reference!r})")
        biome_ids = tag_members(tags, reference)
        placements = sorted(set_membership.get(normalize_id(structure_id), []),
                            key=lambda item: (item["set"], str(item["type"])))
        owners = sorted(dim for dim, record in dimensions.items()
                        if biome_ids & set(record["biomes"]))
        structure_records[normalize_id(structure_id)] = {
            "type": document.get("type"),
            "step": document.get("step"),
            "biomes": sorted(biome_ids),
            "dimensions": owners,
            "placements": placements,
            "sha256": sha256_file(path),
        }
    unreachable = [bid for bid, record in sorted(biome_records.items())
                   if not record["dimensions"]]
    unplaceable = [sid for sid, record in sorted(structure_records.items())
                   if not record["dimensions"]]
    if unplaceable:
        raise ProofError(
            "structures whose biome tags match no dimension (they can never place, so the "
            "structure gate would be unsatisfiable): " + ", ".join(unplaceable)
        )

    inventory = {
        "schema": INVENTORY_SCHEMA,
        "pack_roots": [str(pack) for pack in packs],
        "dimensions": dimensions,
        "biomes": biome_records,
        "structures": structure_records,
        "unreachable_biomes": unreachable,
        "counts": {
            "dimensions": len(dimensions),
            "biomes": len(biome_records),
            "structures": len(structure_records),
            "reachable_biomes": len(biome_records) - len(unreachable),
        },
    }
    inventory["digest"] = sha256_hex(canonical_json(inventory).encode())
    return inventory


# ------------------------------------------------------------------------------ plan


def scan_radius_chunks(structure):
    """Scan radius (chunks) for one structure, from its own structure set placement.

    A `random_spread` set of spacing S has one candidate per S-chunk cell, so a scan of
    `2*SCAN_CELLS+1` cells needs `S*(SCAN_CELLS+1)` chunks of half-width at most. A
    `concentric_rings` set (stronghold) has no spacing: its points are the placement, so
    the slice says so and the capture names the ring point it wants.
    """
    spreads = [p for p in structure["placements"] if p.get("type") == "minecraft:random_spread"]
    if spreads:
        spacing = max(int(p["spacing"]) for p in spreads if isinstance(p["spacing"], int))
        return spacing * (SCAN_CELLS + 1)
    rings = [p for p in structure["placements"] if p.get("type") == "minecraft:concentric_rings"]
    if rings:
        distance = max(int(p["distance"]) for p in rings if isinstance(p["distance"], int))
        return max(1, distance // 16)
    return 1


def build_plan(packs=None):
    inventory = build_inventory(resolve_packs(packs))
    native_root = "<native-root>"
    megu_root = "<megu-root>"
    world_slices = []
    for dimension_id in sorted(inventory["dimensions"]):
        key = inventory["dimensions"][dimension_id]["key"]
        for seed in SEEDS:
            for window in WORLD_WINDOWS:
                ox, oz = window["origin"]
                n = window["n"]
                chunks = [[ox + dx, oz + dz] for dz in range(n) for dx in range(n)]
                seed_dir = f"{native_root}/seed{seed}/{key}"
                world_slices.append({
                    "seed": seed,
                    "dimension": dimension_id,
                    "origin": [ox, oz],
                    "n": n,
                    "chunks": chunks,
                    "native": {
                        "world": seed_dir + "/world",
                        "argv": ["bash", "tools/carve-agent/native_fixture.sh",
                                 seed_dir, str(ox), str(oz), str(n), "frozen"],
                        "env": {
                            "MEGU_SEED": str(seed),
                            "MC_FIXTURE_DIMENSION": dimension_id,
                            "MC_FIXTURE_STAGE": "structures",
                            "MC_FIXTURE_HEIGHT_WINDOW": "dimension",
                            "CARVER_FIXTURE_BASE": "<pinned 1.21.1 fixture base>",
                        },
                    },
                    "megu": {
                        "world": f"{megu_root}/seed{seed}/{key}/world",
                        "argv": ["<megu-binary>", "--export-anvil",
                                 f"{megu_root}/seed{seed}/{key}"],
                        "env": {"MEGU_SEED": str(seed)},
                    },
                })
    structure_slices = []
    for structure_id in sorted(inventory["structures"]):
        record = inventory["structures"][structure_id]
        radius = scan_radius_chunks(record)
        kinds = sorted({str(p.get("type")) for p in record["placements"]})
        for dimension_id in record["dimensions"]:
            key = inventory["dimensions"][dimension_id]["key"]
            for seed in STRUCTURE_SEEDS:
                capture = f"<captures>/m2/structures/seed{seed}/{split_id(structure_id)[1]}"
                structure_slices.append({
                    "structure": structure_id,
                    "dimension": dimension_id,
                    "seed": seed,
                    "scan": {
                        "kinds": kinds,
                        "origin": [0, 0],
                        "radius_chunks": radius,
                        "cells": SCAN_CELLS,
                        "note": ("a concentric_rings set has no spread grid; pass --chunk with "
                                 "the ring point the candidate probe printed"),
                    },
                    "argv": ["python3", "tools/structure_capture.py",
                             "--structure", structure_id, "--seed", str(seed),
                             "--dimension", key, "--root", capture,
                             "--scan-radius", str(radius),
                             "--height-window", "dimension"],
                })
    return {
        "schema": PLAN_SCHEMA,
        "inventory": inventory,
        "inventory_digest": inventory["digest"],
        "seeds": list(SEEDS),
        "structure_seeds": list(STRUCTURE_SEEDS),
        "world_windows": [{"origin": list(w["origin"]), "n": w["n"]} for w in WORLD_WINDOWS],
        "full_range_seed_bound": FULL_RANGE_SEED,
        "scan_cells": SCAN_CELLS,
        "world_slices": world_slices,
        "structure_slices": structure_slices,
        "requirements": {
            "dimensions": sorted(inventory["dimensions"]),
            "biomes": sorted(inventory["biomes"]),
            "unreachable_biomes": inventory["unreachable_biomes"],
            "structures": sorted(inventory["structures"]),
            "y_windows": {dim: [record["y_min"], record["y_min"] + record["y_height"]]
                          for dim, record in sorted(inventory["dimensions"].items())},
        },
        "commands": {
            "compare": ["python3", "tools/m2_worldgen_parity_proof.py",
                        "--compare", native_root, megu_root,
                        "--jar", "<pinned server.jar>",
                        "--megu-binary", "<megu-binary>",
                        "--out", "<receipt.json>"],
            "verify": ["python3", "tools/m2_worldgen_parity_proof.py",
                       "--verify-receipt", "<receipt.json>"],
        },
    }


# ------------------------------------------------------------------------- world read


def list_region_chunks(region_dir):
    """Chunk coordinates allocated in a region directory, from the Anvil header table."""
    chunks = []
    for mca in sorted(Path(region_dir).glob("r.*.*.mca")):
        match = re.fullmatch(r"r\.(-?\d+)\.(-?\d+)\.mca", mca.name)
        if match is None:
            continue
        rx, rz = int(match.group(1)), int(match.group(2))
        with mca.open("rb") as handle:
            header = handle.read(4096)
        if len(header) < 4096:
            raise ProofError(f"{mca}: region header is truncated ({len(header)} bytes)")
        for index in range(1024):
            entry = int.from_bytes(header[index * 4:index * 4 + 4], "big")
            if entry >> 8:
                chunks.append((rx * 32 + (index & 31), rz * 32 + (index >> 5)))
    return sorted(chunks)


def seed_worlds(root, fallback_seed=None):
    """`seed<SEED>` directories under a capture root, or the root itself with a seed."""
    root = Path(root)
    if not root.is_dir():
        raise ProofError(f"capture root {root} does not exist")
    worlds = {}
    for child in sorted(root.iterdir()):
        match = SEED_DIR_RE.match(child.name)
        if match and child.is_dir():
            worlds[int(match.group(1))] = child
    if worlds:
        return worlds
    if fallback_seed is not None:
        return {int(fallback_seed): root}
    raise ProofError(
        f"{root} holds no seed<SEED>/ directories and no --seed was given; a comparison "
        f"without a seed identity cannot bind the two sides to the same world"
    )


def dimension_world(seed_dir, dimension_id):
    """The directory whose `region/` holds `dimension_id`'s chunks.

    Two layouts are accepted, because the two producers write them differently: the
    per-dimension capture tree (`seed<SEED>/<dimension>/world`, what
    `native_fixture.sh` saves) and a single multi-dimension world root
    (`seed<SEED>/world` with `region/`, `DIM-1/`, `DIM1/`). The candidate that actually
    holds the requested dimension's `region/` wins; a candidate that does not is skipped
    rather than silently compared.
    """
    key = dimension_key(dimension_id)
    base = Path(seed_dir)
    tried = []
    for candidate in (base / key / "world", base / key, base / "world", base):
        if not candidate.is_dir():
            continue
        try:
            # `key` is the spelling `chunk_triage` resolves; it owns the dimension
            # directory mapping (`DIM-1`, `DIM1`, or `region/`).
            resolved = Path(chunk_triage.resolve_dimension_world(candidate, dim=key))
        except chunk_triage.TriageError as error:
            tried.append(f"{candidate} ({error})")
            continue
        tried.append(str(candidate))
        if (resolved / "region").is_dir():
            return resolved
    raise ProofError(
        f"no {dimension_id} region directory under {base}; tried: " + ", ".join(tried))


def load_chunk(world, cx, cz, cache):
    try:
        return chunk_triage.load_native_chunk(world, cx, cz, nbt_cache=cache)
    except chunk_triage.TriageError as error:
        raise ProofError(str(error)) from error


def block_entity_map(chunk):
    """`(x, y, z) -> (id, payload digest)` from a saved chunk's own block entities."""
    entries = {}
    for entry in chunk["nbt"].get("block_entities") or []:
        if not isinstance(entry, dict):
            continue
        try:
            position = (int(entry["x"]), int(entry["y"]), int(entry["z"]))
        except (KeyError, TypeError, ValueError) as error:
            raise ProofError(f"block entity {entry!r} has no integral x/y/z") from error
        payload = {key: value for key, value in entry.items()
                   if key not in ("x", "y", "z", "keepPacked")}
        entries[position] = (normalize_id(payload.get("id") or "<unknown>"),
                             sha256_hex(canonical_json(payload).encode()))
    return entries


def box_cells(box, container):
    """Block positions in `box` that are also in `container` (both inclusive boxes)."""
    low = [max(box[0], container[0]), max(box[1], container[1]), max(box[2], container[2])]
    high = [min(box[3], container[3]), min(box[4], container[4]), min(box[5], container[5])]
    if any(hi < lo for lo, hi in zip(low, high)):
        return 0
    return (high[0] - low[0] + 1) * (high[1] - low[1] + 1) * (high[2] - low[2] + 1)


def structure_cells(chunk):
    """`structure id -> block cells` the chunk's own starts cover inside the chunk window.

    A start is native evidence that the structure placed; the count is how much of this
    chunk that start occupies, so a slice that claims a structure but carries no cells
    is visible as a zero instead of a name in a list.
    """
    cx, cz, min_y, height = chunk["cx"], chunk["cz"], chunk["min_y"], chunk["height"]
    chunk_box = (cx * 16, min_y, cz * 16, cx * 16 + 15, min_y + height - 1, cz * 16 + 15)
    structures = (chunk["nbt"].get("structures") or {})
    cells = Counter()
    for structure_id, start in sorted((structures.get("starts") or {}).items()):
        if not isinstance(start, dict):
            continue
        for child in start.get("Children") or []:
            box = child.get("BB")
            if not isinstance(box, list) or len(box) != 6:
                continue
            covered = box_cells(tuple(int(v) for v in box), chunk_box)
            if covered:
                cells[normalize_id(structure_id)] += covered
    return cells


def biome_cells(chunk):
    """`biome id -> quart cells`, from the chunk's own section biome palettes."""
    counts = Counter()
    for biome, cells in (chunk.get("biome_counts") or {}).items():
        counts[normalize_id(biome)] += int(cells)
    return counts


# --------------------------------------------------------------------------- compare


def compare_roots(native_root, megu_root, *, packs=None, jar_path=None, jar_sha256=None,
                  binary_path=None, binary_sha256=None, fallback_seed=None,
                  sample_limit=20):
    inventory = build_inventory(resolve_packs(packs))
    if jar_path is not None:
        jar_present = Path(jar_path).is_file()
        if not jar_present:
            raise ProofError(f"--jar {jar_path} does not exist; no native identity to bind")
        jar_sha256 = sha256_file(jar_path)
    else:
        jar_present = False
    if jar_sha256 is None:
        raise ProofError(
            "--compare needs the native artifact identity: pass --jar <server.jar> (hashed "
            "here) or --jar-sha256 <sha256>; without it the receipt cannot say which jar "
            "produced the reference side"
        )
    if not HEX64_RE.match(str(jar_sha256)):
        raise ProofError(f"--jar-sha256 {jar_sha256!r} is not a sha256 hex digest")
    if binary_path is not None:
        if not Path(binary_path).is_file():
            raise ProofError(f"--megu-binary {binary_path} does not exist; the port side is unbound")
        binary_sha256 = sha256_file(binary_path)
    if binary_sha256 is None:
        raise ProofError(
            "--compare needs the port artifact identity: pass --megu-binary <path> (hashed "
            "here) or --megu-binary-sha256 <sha256>; an unbound binary cannot support a claim"
        )
    if not HEX64_RE.match(str(binary_sha256)):
        raise ProofError(f"--megu-binary-sha256 {binary_sha256!r} is not a sha256 hex digest")

    native_seeds = seed_worlds(native_root, fallback_seed)
    megu_seeds = seed_worlds(megu_root, fallback_seed)
    # A seed only the port produced is not part of the claim either: it is counted so a
    # capture tree that drifted between the two sides cannot be read as complete.
    extra_seeds = sorted(set(megu_seeds) - set(native_seeds))
    coverage = {
        "dimensions": {},
        "biomes": {},
        "structures": {},
        "seeds": sorted(native_seeds),
    }
    dimension_rows = {}
    totals = Counter()
    totals["extra_seeds"] = len(extra_seeds)
    samples = []
    unknown_biomes = 0
    for dimension_id, record in sorted(inventory["dimensions"].items()):
        row = {
            "dimension": dimension_id,
            "chunks": [],
            "chunks_compared": 0,
            "missing_chunks": [],
            "extra_chunks": [],
            "window_mismatches": [],
            "cells": 0,
            "block_mismatches": 0,
            "block_entity_mismatches": 0,
            "min_y": None,
            "height": None,
        }
        for seed in sorted(native_seeds):
            native_seed_root = native_seeds[seed]
            megu_seed_root = megu_seeds.get(seed)
            if megu_seed_root is None:
                totals["missing_seeds"] += 1
                row["missing_chunks"].append({"seed": seed, "reason": "seed absent on the port side"})
                continue
            try:
                native_world = dimension_world(native_seed_root, dimension_id)
                megu_world = dimension_world(megu_seed_root, dimension_id)
            except ProofError as error:
                # A dimension absent from one side is a coverage shortfall, not a crash:
                # the receipt has to show it so the verifier can fail on it.
                row["missing_chunks"].append({"seed": seed, "reason": str(error)})
                continue
            native_chunks = set(list_region_chunks(native_world / "region"))
            megu_chunks = set(list_region_chunks(megu_world / "region"))
            if not native_chunks and not megu_chunks:
                row["missing_chunks"].append(
                    {"seed": seed, "reason": f"no chunks under {native_world}/region"})
                continue
            for cx, cz in sorted(native_chunks - megu_chunks):
                # A reference chunk the port never produced is a missing chunk, not a
                # chunk to skip: comparing only the intersection would let a capture that
                # silently dropped a perfectly matched chunk look complete.
                row["missing_chunks"].append([seed, cx, cz])
            for cx, cz in sorted(megu_chunks - native_chunks):
                row["extra_chunks"].append([seed, cx, cz])
            native_cache, megu_cache = {}, {}
            for cx, cz in sorted(native_chunks & megu_chunks):
                reference = load_chunk(native_world, cx, cz, native_cache)
                candidate = load_chunk(megu_world, cx, cz, megu_cache)
                if (reference["min_y"], reference["height"]) != (candidate["min_y"], candidate["height"]):
                    row["window_mismatches"].append(
                        [seed, cx, cz, [reference["min_y"], reference["height"]],
                         [candidate["min_y"], candidate["height"]]])
                    continue
                min_y, height = reference["min_y"], reference["height"]
                row["min_y"] = min_y if row["min_y"] is None else min(row["min_y"], min_y)
                row["height"] = height if row["height"] is None else max(row["height"], height)
                cells = len(reference["cells"])
                if cells != len(candidate["cells"]):
                    raise ProofError(
                        f"chunk ({cx},{cz}) seed {seed} {dimension_id}: {cells} vs "
                        f"{len(candidate['cells'])} cells at the same window; the readers disagree")
                diffs = 0
                for index, (left, right) in enumerate(zip(reference["cells"], candidate["cells"])):
                    if left != right:
                        diffs += 1
                        if len(samples) < sample_limit:
                            section, rest = divmod(index, 4096)
                            local_y, rest = divmod(rest, 256)
                            local_z, local_x = divmod(rest, 16)
                            samples.append({
                                "dimension": dimension_id,
                                "seed": seed,
                                "chunk": [cx, cz],
                                "pos": [cx * 16 + local_x, min_y + section * 16 + local_y,
                                        cz * 16 + local_z],
                                "native": left,
                                "megu": right,
                            })
                left_entities = block_entity_map(reference)
                right_entities = block_entity_map(candidate)
                entity_diffs = 0
                for position in sorted(set(left_entities) | set(right_entities)):
                    if left_entities.get(position) != right_entities.get(position):
                        entity_diffs += 1
                        if len(samples) < sample_limit:
                            samples.append({
                                "dimension": dimension_id,
                                "seed": seed,
                                "chunk": [cx, cz],
                                "pos": list(position),
                                "native": left_entities.get(position),
                                "megu": right_entities.get(position),
                                "kind": "block_entity",
                            })
                for biome, count in biome_cells(reference).items():
                    if biome == "<unknown>":
                        unknown_biomes += count
                        continue
                    entry = coverage["biomes"].setdefault(
                        biome, {"quart_cells": 0, "dimensions": [], "seeds": []})
                    entry["quart_cells"] += count
                    if dimension_id not in entry["dimensions"]:
                        entry["dimensions"].append(dimension_id)
                    if seed not in entry["seeds"]:
                        entry["seeds"].append(seed)
                for structure_id, count in structure_cells(reference).items():
                    entry = coverage["structures"].setdefault(
                        structure_id, {"cells": 0, "slices": 0, "dimensions": [], "seeds": []})
                    entry["cells"] += count
                    entry["slices"] += 1
                    if dimension_id not in entry["dimensions"]:
                        entry["dimensions"].append(dimension_id)
                    if seed not in entry["seeds"]:
                        entry["seeds"].append(seed)
                row["chunks_compared"] += 1
                row["cells"] += cells
                row["block_mismatches"] += diffs
                row["block_entity_mismatches"] += entity_diffs
                totals["block_mismatches"] += diffs
                totals["block_entity_mismatches"] += entity_diffs
                totals["cells"] += cells
                row["chunks"].append({
                    "seed": seed,
                    "chunk": [cx, cz],
                    "cells": cells,
                    "block_mismatches": diffs,
                    "block_entity_mismatches": entity_diffs,
                    "block_entities": len(left_entities),
                    "structures": sorted(structure_cells(reference)),
                })
        if row["chunks_compared"]:
            coverage["dimensions"][dimension_id] = {
                "chunks_compared": row["chunks_compared"],
                "min_y": row["min_y"],
                "height": row["height"],
                "seeds": sorted({entry["seed"] for entry in row["chunks"]}),
            }
        totals["missing_chunks"] += len(row["missing_chunks"])
        totals["extra_chunks"] += len(row["extra_chunks"])
        totals["window_mismatches"] += len(row["window_mismatches"])
        dimension_rows[dimension_id] = row

    receipt = {
        "schema": SCHEMA,
        "verdict": None,
        "git_sha": git_sha(),
        "jar": {"sha1": JAR_SHA1, "sha256": jar_sha256, "path": str(jar_path or ""),
                "present": jar_present},
        "megu": {"sha256": binary_sha256, "path": str(binary_path or "")},
        "inventory": inventory,
        "inventory_digest": inventory["digest"],
        "captures": {"native_root": str(native_root), "megu_root": str(megu_root)},
        "plan_seeds": list(SEEDS),
        "full_range_seed_bound": FULL_RANGE_SEED,
        "coverage": coverage,
        "dimensions": dimension_rows,
        "totals": dict(totals),
        "samples": samples,
        "unknown_biome_quarts": unknown_biomes,
    }
    findings = verify_receipt(receipt, packs=resolve_packs(packs))
    receipt["findings"] = findings
    receipt["verdict"] = "PASS" if not findings else "FAIL"
    return receipt


# ---------------------------------------------------------------------------- verify


def _findings_for_inventory(receipt, packs):
    findings = []
    recorded = receipt.get("inventory") or {}
    if recorded.get("schema") != INVENTORY_SCHEMA:
        findings.append(f"receipt inventory schema {recorded.get('schema')!r} is not {INVENTORY_SCHEMA}")
        return findings
    recomputed = sha256_hex(canonical_json(
        {key: value for key, value in recorded.items() if key != "digest"}).encode())
    if recorded.get("digest") != recomputed or receipt.get("inventory_digest") != recomputed:
        findings.append("receipt inventory digest does not match its own content")
    if packs is not None:
        current = build_inventory(resolve_packs(packs))
        for key in ("dimensions", "biomes", "structures", "unreachable_biomes"):
            left = sorted(recorded.get(key) or {})
            right = sorted(current.get(key) or {})
            if left != right:
                missing = sorted(set(right) - set(left))
                extra = sorted(set(left) - set(right))
                findings.append(
                    f"receipt inventory `{key}` drifted from the pack: missing={missing[:8]} "
                    f"extra={extra[:8]}")
        if recorded.get("digest") != current["digest"]:
            findings.append(
                "receipt inventory content differs from the current pack (biome/structure "
                "files changed); re-capture before claiming parity")
    return findings


def verify_receipt(receipt, packs=None):
    """Every gate that makes the word "M2 parity" mean something. Returns the findings."""
    if receipt.get("schema") != SCHEMA:
        return [f"receipt schema {receipt.get('schema')!r} is not {SCHEMA}"]
    findings = _findings_for_inventory(receipt, packs)
    inventory = receipt.get("inventory") or {}
    dimensions = inventory.get("dimensions") or {}
    biomes = inventory.get("biomes") or {}
    structures = inventory.get("structures") or {}
    unreachable = sorted(inventory.get("unreachable_biomes") or [])
    coverage = receipt.get("coverage") or {}
    covered_dimensions = coverage.get("dimensions") or {}
    covered_biomes = coverage.get("biomes") or {}
    covered_structures = coverage.get("structures") or {}

    if not dimensions or not biomes or not structures:
        findings.append("receipt inventory is empty; a coverage gate over nothing cannot pass")

    artefact = receipt.get("jar") or {}
    if artefact.get("sha1") != JAR_SHA1:
        findings.append(
            f"jar sha1 {artefact.get('sha1')!r} is not the pinned {JAR_SHA1}")
    if not HEX64_RE.match(str(artefact.get("sha256") or "")):
        findings.append("jar sha256 is missing or malformed; the reference side is unbound")
    port = receipt.get("megu") or {}
    if not HEX64_RE.match(str(port.get("sha256") or "")):
        findings.append("megu binary sha256 is missing or malformed; the port side is unbound")
    if not GIT_SHA_RE.match(str(receipt.get("git_sha") or "")):
        findings.append(f"git_sha {receipt.get('git_sha')!r} is not a revision id")

    totals = receipt.get("totals") or {}
    cells = int(totals.get("cells") or 0)
    if cells <= 0:
        findings.append("zero compared cells; an empty comparison is not parity")
    for key in ("block_mismatches", "block_entity_mismatches", "missing_chunks",
                "extra_chunks", "window_mismatches", "missing_seeds", "extra_seeds"):
        value = int(totals.get(key) or 0)
        if value:
            findings.append(f"{key}={value}; every mismatch stays counted (no exclusions)")
    if int(receipt.get("unknown_biome_quarts") or 0):
        findings.append(
            f"{receipt['unknown_biome_quarts']} biome quart(s) had no palette; biome coverage "
            "would be under-counted")

    for dimension_id, record in sorted(dimensions.items()):
        entry = covered_dimensions.get(dimension_id)
        if not entry or int(entry.get("chunks_compared") or 0) <= 0:
            findings.append(f"{dimension_id}: no compared chunk (dimension uncovered)")
            continue
        min_y = entry.get("min_y")
        height = entry.get("height")
        if not isinstance(min_y, int) or not isinstance(height, int):
            findings.append(f"{dimension_id}: compared window {min_y!r}/{height!r} is not recorded")
            continue
        want_min = record.get("y_min")
        want_height = record.get("y_height")
        if not isinstance(want_min, int) or not isinstance(want_height, int):
            findings.append(f"{dimension_id}: inventory records no usable y window")
            continue
        want_hi = want_min + want_height
        if min_y > want_min or min_y + height - 1 < want_hi - 1:
            findings.append(
                f"{dimension_id}: compared y window {min_y}..{min_y + height - 1} does not cover "
                f"the declared {want_min}..{want_hi - 1}")
        compared = (receipt.get("dimensions") or {}).get(dimension_id, {}).get("chunks") or []
        if len(compared) != int(entry.get("chunks_compared") or 0):
            findings.append(
                f"{dimension_id}: {len(compared)} chunk rows for "
                f"{entry.get('chunks_compared')} compared chunks")
        rows = [row for row in compared
                if isinstance(row, dict) and isinstance(row.get("chunk"), list)
                and len(row["chunk"]) == 2]
        if len(rows) != len(compared):
            findings.append(
                f"{dimension_id}: {len(compared) - len(rows)} chunk row(s) carry no [cx, cz]")
            compared = rows
        xs = {row["chunk"][0] for row in compared}
        zs = {row["chunk"][1] for row in compared}
        if not any(x < 0 for x in xs) or not any(z < 0 for z in zs):
            findings.append(f"{dimension_id}: no chunk with a negative x and z (signed coords untested)")
        if not any(x < 0 and z < 0 for x, z in (tuple(row["chunk"]) for row in compared)):
            findings.append(f"{dimension_id}: no chunk is in the negative quadrant")
        if not any(x > 0 for x in xs) or not any(z > 0 for z in zs):
            findings.append(f"{dimension_id}: no chunk with a positive x and z")

    missing_biomes = [bid for bid in sorted(biomes)
                      if bid not in unreachable
                      and int((covered_biomes.get(bid) or {}).get("quart_cells") or 0) <= 0]
    if missing_biomes:
        findings.append(
            f"{len(missing_biomes)} reachable biome(s) with no covered quart cells: "
            + ", ".join(missing_biomes[:10]))
    for bid in unreachable:
        if bid in covered_biomes:
            findings.append(f"{bid} is declared unreachable but was covered; the declaration is stale")
    undeclared = sorted(set(unreachable) - {bid for bid, record in biomes.items()
                                            if not (record.get("dimensions") or [])})
    if undeclared:
        findings.append(
            "biomes declared unreachable although the pack reaches them (fixture filtering): "
            + ", ".join(undeclared[:10]))

    missing_structures = [sid for sid in sorted(structures)
                          if int((covered_structures.get(sid) or {}).get("cells") or 0) <= 0]
    if missing_structures:
        findings.append(
            f"{len(missing_structures)} structure(s) with zero positive structure cells: "
            + ", ".join(missing_structures[:10]))
    for sid in sorted(structures):
        entry = covered_structures.get(sid) or {}
        if int(entry.get("slices") or 0) <= 0 and int(entry.get("cells") or 0) > 0:
            findings.append(f"{sid}: covered cells with no slice counted")
        claimed = sorted(entry.get("dimensions") or [])
        allowed = sorted(structures[sid].get("dimensions") or []) if sid in structures else []
        if claimed and allowed and set(claimed) - set(allowed):
            findings.append(
                f"{sid}: covered in {sorted(set(claimed) - set(allowed))} but its biome tags "
                "name no such dimension")

    seeds = sorted(int(seed) for seed in (coverage.get("seeds") or []))
    plan_seeds = sorted(int(seed) for seed in (receipt.get("plan_seeds") or []))
    if not seeds:
        findings.append("no seed covered")
    if plan_seeds and seeds != plan_seeds:
        findings.append(f"covered seeds {seeds} are not the declared plan seeds {plan_seeds}")
    if not any(seed < 0 for seed in seeds):
        findings.append("no negative seed covered")
    if not any(seed == 0 for seed in seeds):
        findings.append("seed 0 not covered (the committed fixture seed)")
    if not any(seed > 0 for seed in seeds):
        findings.append("no positive seed covered")
    bound = int(receipt.get("full_range_seed_bound") or FULL_RANGE_SEED)
    if not any(abs(seed) >= bound for seed in seeds):
        findings.append(f"no seed reaches the full-range bound {bound}")

    computed = "PASS" if not findings else "FAIL"
    if receipt.get("verdict") not in (None, computed):
        findings.append(
            f"verdict {receipt.get('verdict')!r} disagrees with the evidence ({computed})")
    return findings


# ------------------------------------------------------------------------------ main


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--plan", metavar="PATH",
                        help="write the coverage matrix JSON here (and print a summary)")
    parser.add_argument("--compare", nargs=2, metavar=("NATIVE", "MEGU"),
                        help="compare two capture roots cell by cell")
    parser.add_argument("--verify-receipt", metavar="PATH",
                        help="verify a receipt fail-closed")
    parser.add_argument("--out", metavar="PATH", help="receipt path for --compare")
    parser.add_argument("--datapack", metavar="PATH",
                        help="datapack root or pack directory (default: repository datapacks)")
    parser.add_argument("--jar", metavar="PATH", help="pinned 1.21.1 server jar (hashed)")
    parser.add_argument("--jar-sha256", help="recorded sha256 of the pinned jar")
    parser.add_argument("--megu-binary", metavar="PATH", help="port binary (hashed)")
    parser.add_argument("--megu-binary-sha256", help="recorded sha256 of the port binary")
    parser.add_argument("--seed", type=int,
                        help="seed of a bare world-root pair (no seed<SEED>/ directories)")
    parser.add_argument("--sample-limit", type=int, default=20,
                        help="mismatch samples recorded in the receipt (default 20)")
    args = parser.parse_args(argv)

    packs = None
    if args.datapack is not None:
        packs = _pack_dirs(args.datapack)
        if not packs or not _has_worldgen(packs):
            print(f"m2 proof: {args.datapack} holds no data/<ns>/worldgen tree", file=sys.stderr)
            return 2
    try:
        if args.plan is not None:
            plan = build_plan(packs)
            destination = Path(args.plan)
            if destination.is_dir():
                raise ProofError(f"--plan {destination} is a directory")
            destination.write_text(json.dumps(plan, indent=2, sort_keys=True) + "\n")
            counts = plan["inventory"]["counts"]
            print(f"m2 plan: {counts['dimensions']} dimension(s), {counts['biomes']} biome(s) "
                  f"({counts['reachable_biomes']} reachable), {counts['structures']} structure(s); "
                  f"{len(plan['world_slices'])} world slice(s), "
                  f"{len(plan['structure_slices'])} structure slice(s) -> {destination}")
            return 0
        if args.compare is not None:
            if args.out is None:
                raise ProofError("--compare needs --out <receipt.json>")
            receipt = compare_roots(
                args.compare[0], args.compare[1], packs=packs,
                jar_path=args.jar, jar_sha256=args.jar_sha256,
                binary_path=args.megu_binary, binary_sha256=args.megu_binary_sha256,
                fallback_seed=args.seed, sample_limit=args.sample_limit)
            out = Path(args.out)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
            totals = receipt["totals"]
            print(f"m2 compare: {receipt['verdict']} — {totals.get('cells', 0)} cell(s) over "
                  f"{sum(row['chunks_compared'] for row in receipt['dimensions'].values())} "
                  f"chunk(s); block mismatches {totals.get('block_mismatches', 0)}, block-entity "
                  f"mismatches {totals.get('block_entity_mismatches', 0)} -> {out}")
            for finding in receipt.get("findings") or []:
                print(f"  FAIL {finding}")
            return 0 if receipt["verdict"] == "PASS" else 1
        if args.verify_receipt is not None:
            path = Path(args.verify_receipt)
            try:
                receipt = json.loads(path.read_bytes())
            except OSError as error:
                raise ProofError(f"{path} is unreadable ({error})") from error
            except json.JSONDecodeError as error:
                raise ProofError(f"{path} is not valid JSON ({error})") from error
            findings = verify_receipt(receipt, packs=packs)
            verdict = "PASS" if not findings else "FAIL"
            print(f"m2 verify: {verdict} — {path}")
            for finding in findings:
                print(f"  FAIL {finding}")
            return 0 if not findings else 1
        parser.error("give --plan, --compare NATIVE MEGU or --verify-receipt RECEIPT")
    except ProofError as error:
        print(f"m2 proof: ERROR: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
