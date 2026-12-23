#!/usr/bin/env python3
"""M2 full-range worldgen parity proof: coverage matrix, world comparison, receipt verifier.

    tools/m2_worldgen_parity_proof.py --plan <plan.json>
    tools/m2_worldgen_parity_proof.py --compare <native-root> <megu-root> \
        --jar /path/server.jar --megu-binary target/release/megu --out <receipt.json>
    tools/m2_worldgen_parity_proof.py --verify-receipt <receipt.json> [--datapack <dir>]

Targeted capture of what a fixed window never reaches (see `--locate-missing`):

    tools/m2_worldgen_parity_proof.py --locate-missing --receipt /data/m2/receipt.json \\
        --jar <pinned server.jar> --plan-out targeted-plan.json \\
        --native-root /data/m2/targeted/native [--work-dir <dir>] [--locate-seed 0]
    tools/m2_worldgen_parity_proof.py --capture-megu targeted-plan.json \\
        --megu-bin target/release/megu --out-dir /data/m2/targeted/megu
    tools/m2_worldgen_parity_proof.py --compare /data/m2/targeted/native \\
        /data/m2/targeted/megu --jar <pinned server.jar> --megu-binary <megu> \\
        --out targeted-receipt.json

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

The matrix is a *breadth* proof: six signed seeds, two windows each. Breadth cannot put a
chunk on a rare biome or inside a rare structure - a fixed window is a lottery on those,
and a receipt that covers 24 of 64 biomes says so. `--locate-missing` inverts the search
for the remainder: the uncovered ids are read from an existing receipt (or from the pack),
an authentic 1.21.1 server is asked `locate biome <id>` / `locate structure <id>` for each
of them, and a `n x n` window is captured around every answer on both sides. Nothing about
which biome or structure exists enters this file; the targets are the receipt's own
inventory and the positions are the server's own answers. The located windows are written
to a deterministic `targeted-plan.json` that `--capture-megu` then replays into the port.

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
import tempfile
import threading
import time
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"
sys.path.insert(0, str(TOOLS))
import chunk_triage  # noqa: E402

SCHEMA = "megu-m2-worldgen-parity/1"
PLAN_SCHEMA = "megu-m2-worldgen-coverage-plan/1"
INVENTORY_SCHEMA = "megu-m2-worldgen-inventory/1"
TARGETED_CAPTURE_SCHEMA = "megu-m2-worldgen-targeted-capture/1"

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
        # Resolved roots, not the spelling the caller happened to pass: relative
        # and absolute spellings of the same directory must digest identically,
        # while a genuinely different directory still binds a different digest.
        "pack_roots": [str(Path(pack).resolve()) for pack in packs],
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


# --------------------------------------------------------------- targeted discovery
#
# The matrix plan above proves *breadth*: six signed seeds, two windows each. Breadth
# cannot put a chunk on a rare biome (`badlands`, `mushroom_fields`) or inside a rare
# structure (`mansion`, `end_city`); a fixed window is a lottery on those, and a receipt
# that covers 24 of 64 biomes says exactly that. A targeted pass inverts the search: ask
# the authentic server *where* each uncovered target is (`/locate`), then capture a
# `n x n` window there on both sides. Which biomes and structures exist still comes from
# the pack (or from an existing receipt's verified inventory); only the positions come
# from the server's own answer.

TARGETED_PLAN_SCHEMA = "megu-m2-worldgen-targeted-plan/1"
# The capture unit: a 3x3 chunk box centred on the located chunk. 3 is also the widest
# window `tools/carve-agent/native_fixture.sh` accepts (its `N` is 1..3), so a targeted
# window can always be captured by the same authenticated fixture recipe as the matrix.
TARGETED_WINDOW = 3
# Search origins for a target the first `locate` did not find. `/locate` is bounded by the
# server's own radius (a biome scan reads 6400 blocks, a structure scan 100 chunks = 1600
# blocks), so a retry has to come from ground the previous radius could not cover: the
# biome ladder steps 12800 blocks (> 2 x 6400) and the structure ladder 4096 (> 2 x 1600).
# Both start at the origin, so a discovery run on a seed is reproducible.
LOCATE_ORIGINS = {
    "biome": ((0, 0), (12800, 0), (0, 12800), (-12800, 0), (0, -12800)),
    "structure": ((0, 0), (4096, 0), (0, 4096), (-4096, 0), (0, -4096),
                  (8192, 8192), (-8192, -8192)),
}
# `[x, ~, z]` is what 1.21.1 prints for a located target: the y is a literal `~` because
# `/locate` resolves a column, not a block. A numeric y is accepted as well, so a locale
# pack or a later version that prints one still parses.
LOCATE_COORD_RE = re.compile(r"is at \[(?P<x>-?\d+), (?P<y>~|-?\d+), (?P<z>-?\d+)\]")
LOCATE_MISS_RE = re.compile(r"Could not find .*?(?P<id>[a-z0-9_.\-]+:[a-z0-9_./\-]+)")
# One token per (window, chunk) the server confirmed fully loaded.
READY_TOKEN_RE = re.compile(r"M2_WINDOW_(\d+)_(\d+)")
# The line the vanilla server prints once it accepts console commands.
SERVER_READY = "Done ("


def coverage_inventory(receipt, packs=None):
    """The inventory a discovery run works from: the receipt's own, else the pack's.

    A receipt's inventory is the one the receipt was *verified* against, so a plan built
    from it names exactly the ids `verify_receipt` will demand. A receipt without an
    inventory is exit 2 rather than a fresh inventory that could silently disagree with
    it - a plan that targets a different set than the receipt checks would capture
    chunks nothing ever reads.
    """
    if receipt is None:
        return build_inventory(resolve_packs(packs))
    if receipt.get("schema") != SCHEMA:
        raise ProofError(f"receipt schema {receipt.get('schema')!r} is not {SCHEMA}")
    inventory = receipt.get("inventory") or {}
    if not inventory.get("biomes") or not inventory.get("structures"):
        raise ProofError(
            "receipt carries no biome/structure inventory; the uncovered set would be a "
            "guess instead of the set the verifier demands (pass --datapack instead)")
    return inventory


def missing_targets(receipt=None, packs=None):
    """`{"biomes": [...], "structures": [...]}` the receipt (or a fresh inventory) misses.

    The same two rules `verify_receipt` applies, so a plan cannot ask for less than the
    verifier demands: a reachable biome with no covered quart cell, and a structure with
    no positive structure cell. The one exclusion is the inventory's own
    `unreachable_biomes` declaration - the data-derived `the_void` exemption, never a
    hand-written skip list.
    """
    inventory = coverage_inventory(receipt, packs)
    coverage = (receipt or {}).get("coverage") or {}
    covered_biomes = coverage.get("biomes") or {}
    covered_structures = coverage.get("structures") or {}
    unreachable = {normalize_id(bid) for bid in inventory.get("unreachable_biomes") or []}
    biomes = [normalize_id(bid) for bid in sorted(inventory.get("biomes") or {})
              if normalize_id(bid) not in unreachable
              and int((covered_biomes.get(bid) or {}).get("quart_cells") or 0) <= 0]
    structures = [normalize_id(sid) for sid in sorted(inventory.get("structures") or {})
                  if int((covered_structures.get(sid) or {}).get("cells") or 0) <= 0]
    return {"biomes": biomes, "structures": structures}


def locate_targets(inventory, missing):
    """`[{kind, id, dimension}]`: one console target per (id, dimension) the pack reaches.

    A biome or structure that a dimension tag does not reach is not asked for: `/locate`
    cannot answer for content that never generates there, and the inventory already
    resolves that graph (`build_inventory`).
    """
    targets = []
    for kind, key in (("biome", "biomes"), ("structure", "structures")):
        for target_id in missing.get(key) or []:
            normalized = normalize_id(target_id)
            record = (inventory.get(key) or {}).get(normalized)
            if record is None:
                raise ProofError(f"{kind} {normalized} is not in the inventory")
            dimensions = list(record.get("dimensions") or [])
            if not dimensions:
                raise ProofError(
                    f"{kind} {normalized} names no dimension; it cannot be located")
            for dimension_id in dimensions:
                targets.append({"kind": kind, "id": normalized,
                                "dimension": normalize_id(dimension_id)})
    return sorted(targets, key=lambda item: (item["dimension"], item["kind"], item["id"]))


def parse_locate_line(line):
    """One `/locate` console line -> a result dict, or `None` for other server output.

    The success line does not carry the requested id (1.21.1 prints the structure or biome
    *display name*), so the caller pairs responses with the commands it issued, in order;
    a miss line does carry the quoted id, and that id is returned as `reported` so a
    desynchronised console aborts instead of being attributed to the wrong target.
    """
    text = str(line)
    if "Could not find" in text:
        match = LOCATE_MISS_RE.search(text)
        reported = normalize_id(match.group("id")) if match is not None else None
        return {"status": "miss", "reported": reported}
    match = LOCATE_COORD_RE.search(text)
    if match is None:
        return None
    x, z = int(match.group("x")), int(match.group("z"))
    return {"status": "found", "block": [x, z], "chunk": [x // 16, z // 16]}


def attribute_locate_results(lines, targets):
    """Pair the responses in `lines` with the `targets` that were asked, in issue order.

    The vanilla console answers commands in the order it read them, so the n-th locate
    response is the n-th locate command. A response that names a different id than the
    command at that position is a hard error: silently shifting every later answer by one
    would produce a plan whose windows point at the wrong biome.
    """
    results, index = [], 0
    for line in lines:
        parsed = parse_locate_line(line)
        if parsed is None:
            continue
        if index >= len(targets):
            break
        target = targets[index]
        index += 1
        reported = parsed.get("reported")
        if reported is not None and reported != target["id"]:
            raise ProofError(
                f"the server answered for {reported} while {target['kind']} {target['id']} "
                f"was asked; console responses are out of order")
        results.append({**parsed, "target": dict(target)})
    return results


def locate_command(target, origin=(0, 0)):
    """The console line that asks a running server where one target is.

    `execute in <dimension>` is what makes the search dimension-specific (`LocateCommand`
    reads `source.getLevel()`), and `positioned` is where the radius starts. y is 64: every
    dimension's window contains it, and the y `/locate` resolves is a column anyway.
    """
    return (f"execute in {target['dimension']} positioned {int(origin[0])} 64 "
            f"{int(origin[1])} run locate {target['kind']} {target['id']}")


def window_chunks(window):
    """The `[cx, cz]` cells a planned window covers (`[ox..ox+n) x [oz..oz+n)`)."""
    ox, oz = window["origin"]
    n = int(window["n"])
    return [[ox + dx, oz + dz] for dz in range(n) for dx in range(n)]


def window_origin(chunk, n=TARGETED_WINDOW):
    """The origin of the `n x n` window centred on a located chunk."""
    half = n // 2
    return [int(chunk[0]) - half, int(chunk[1]) - half]


def windows_for_results(results, seed, n=TARGETED_WINDOW):
    """The deduplicated windows a set of locate answers implies, in a stable order.

    Each window is centred on the first located chunk it covers, and a located chunk that
    already falls inside a window joins that window instead of opening a second box that
    would re-generate chunks the first one already produces: targets cluster, so a receipt
    that leaves 40 biomes uncovered usually needs far fewer than 40 windows. The cover is
    computed over the *sorted* chunk coordinates, which makes the plan a function of the
    answers and not of the order the server happened to reply in. A miss contributes no
    window - there is nothing to capture for a target the server cannot place - and stays
    in the plan's `results`, so the uncovered set is never silently narrowed.
    """
    groups = {}
    for result in results:
        if result.get("status") != "found" or not result.get("chunk"):
            continue
        dimension_id = normalize_id(result["dimension"])
        chunk = (int(result["chunk"][0]), int(result["chunk"][1]))
        groups.setdefault(dimension_id, {}).setdefault(chunk, []).append(result)
    windows = []
    for dimension_id in sorted(groups):
        found = groups[dimension_id]
        boxes = []
        for chunk in sorted(found):
            box = None
            for entry in boxes:
                ox, oz = entry["origin"]
                if ox <= chunk[0] < ox + n and oz <= chunk[1] < oz + n:
                    box = entry
                    break
            if box is None:
                box = {"seed": int(seed), "dimension": dimension_id,
                       "origin": window_origin(chunk, n), "n": int(n), "targets": []}
                boxes.append(box)
            for result in found[chunk]:
                target = {"kind": result["kind"], "id": normalize_id(result["id"])}
                if target not in box["targets"]:
                    box["targets"].append(target)
        for box in boxes:
            box["targets"].sort(key=lambda item: (item["kind"], item["id"]))
        windows.extend(boxes)
    return sorted(windows, key=lambda item: (item["seed"], item["dimension"],
                                             item["origin"][0], item["origin"][1]))


def plan_totals(windows):
    """Window/chunk accounting: slots captured versus chunks that are actually distinct."""
    slots = Counter()
    unique = {}
    targets = set()
    for window in windows:
        chunks = window_chunks(window)
        slots[window["dimension"]] += len(chunks)
        unique.setdefault(window["dimension"], set()).update(tuple(c) for c in chunks)
        for target in window["targets"]:
            targets.add((target["kind"], target["id"]))
    total_slots = sum(slots.values())
    total_unique = sum(len(cells) for cells in unique.values())
    return {
        "windows": len(windows),
        "targets": len(targets),
        "chunk_slots": total_slots,
        "unique_chunks": total_unique,
        "overlap_chunks": total_slots - total_unique,
        "by_dimension": {
            dimension_id: {"slots": slots[dimension_id], "unique": len(cells)}
            for dimension_id, cells in sorted(unique.items())
        },
    }


def targeted_plan(results, *, seed, missing, inventory_digest=None, window=TARGETED_WINDOW,
                  native_root=None, native_chunks=None, megu_root=None, commands=None):
    """The deterministic discovery document: results, windows and their accounting.

    Sorted on every axis so two runs against the same jar and seed produce byte-identical
    JSON, which is what makes the plan reviewable and cacheable.
    """
    ordered_results = sorted(
        (dict(result) for result in results),
        key=lambda item: (normalize_id(item["dimension"]), item["kind"],
                          normalize_id(item["id"])))
    windows = windows_for_results(ordered_results, seed, window)
    plan = {
        "schema": TARGETED_PLAN_SCHEMA,
        "seed": int(seed),
        "window": int(window),
        "inventory_digest": inventory_digest,
        "locate_origins": {kind: [list(origin) for origin in origins]
                           for kind, origins in sorted(LOCATE_ORIGINS.items())},
        "missing": {"biomes": sorted(normalize_id(bid) for bid in missing.get("biomes") or []),
                    "structures": sorted(normalize_id(sid)
                                         for sid in missing.get("structures") or [])},
        "results": ordered_results,
        "windows": windows,
        "totals": plan_totals(windows),
        "native_root": str(native_root) if native_root is not None else None,
        "native_chunks": dict(native_chunks or {}),
        "megu_root": str(megu_root) if megu_root is not None else None,
        "commands": commands or {},
    }
    body = {key: value for key, value in plan.items() if key != "digest"}
    plan["digest"] = sha256_hex(canonical_json(body).encode())
    return plan


class ConsoleProcess:
    """A live process console: write one command line, read the lines it answers.

    The vanilla server reads its commands from stdin and echoes command feedback into its
    log; that pair is how every capture recipe in this tree drives it
    (`tools/carve-agent/native_fixture.sh`). A discovery run is the same console with
    `locate`/`forceload` lines instead of the fixture's instrumentation, so nothing here
    needs a mod, an agent or a patched jar. Every wait is bounded and fails as
    `ProofError`: a server that stalls or dies is exit 2, never a plan built from a
    fraction of the answers.
    """

    def __init__(self, argv, cwd, *, log_path=None, env=None):
        self.argv = [str(part) for part in argv]
        self.cwd = Path(cwd)
        self.log_path = Path(log_path) if log_path is not None else None
        self.env = dict(os.environ if env is None else env)
        self.lines = []
        self.returncode = None
        self._process = None
        self._log = None
        self._thread = None

    def start(self):
        self.cwd.mkdir(parents=True, exist_ok=True)
        if self.log_path is not None:
            self.log_path.parent.mkdir(parents=True, exist_ok=True)
            self._log = self.log_path.open("w", encoding="utf-8", errors="replace")
        try:
            self._process = subprocess.Popen(
                self.argv, cwd=str(self.cwd), env=self.env, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
        except OSError as error:
            raise ProofError(f"cannot start {self.argv[0]}: {error}") from error
        self._thread = threading.Thread(target=self._pump, daemon=True)
        self._thread.start()

    def _pump(self):
        try:
            for line in self._process.stdout:
                stripped = line.rstrip("\r\n")
                self.lines.append(stripped)
                log = self._log
                if log is None:
                    continue
                try:
                    log.write(stripped + "\n")
                    log.flush()
                except ValueError:
                    # `close()` ran while this thread was still draining (a join
                    # timeout, or a pipe a grandchild kept open); `lines` keeps
                    # the line either way, so only the echo is lost.
                    pass
        except (OSError, ValueError):
            # The stream was closed under a still-draining reader; EOF and a
            # dead pipe end the pump the same way.
            pass

    def mark(self):
        """The current line count: the boundary of the answers still to come."""
        return len(self.lines)

    def send(self, command):
        if self._process is None or self._process.poll() is not None:
            raise ProofError(f"console is not running; cannot send {command!r}")
        try:
            self._process.stdin.write(command + "\n")
            self._process.stdin.flush()
        except (BrokenPipeError, ValueError) as error:
            raise ProofError(f"console closed while sending {command!r} ({error})") from error

    def tail(self, count=8):
        return " | ".join(self.lines[-count:]) or "<no output>"

    def poll(self, predicate, timeout, *, since=0):
        """Wait up to `timeout` seconds for `predicate(lines)`; `False` on deadline."""
        deadline = time.monotonic() + max(0.0, float(timeout))
        while True:
            if predicate(self.lines[since:] if since else self.lines):
                return True
            if self._process is not None and self._process.poll() is not None:
                raise ProofError(
                    f"console exited with {self._process.returncode} before answering; "
                    f"last lines: {self.tail()}")
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.2)

    def wait(self, predicate, timeout, what, *, since=0):
        if not self.poll(predicate, timeout, since=since):
            raise ProofError(f"{what}: no answer within {timeout:g}s; last lines: {self.tail()}")
        return self.lines

    def close(self, *, command="stop", timeout=180):
        """Stop the process: send `stop`, then escalate so a wedged JVM cannot leak."""
        if self._process is None:
            return self.returncode
        if command and self._process.poll() is None:
            try:
                self.send(command)
            except ProofError:
                pass
        try:
            self.returncode = self._process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            self._process.terminate()
            try:
                self.returncode = self._process.wait(timeout=60)
            except subprocess.TimeoutExpired:
                self._process.kill()
                self.returncode = self._process.wait(timeout=60)
        finally:
            if self._thread is not None:
                self._thread.join(timeout=10)
                self._thread = None
            for stream in (self._process.stdin, self._process.stdout):
                try:
                    stream.close()
                except (OSError, ValueError):
                    pass
            if self._log is not None:
                self._log.close()
                self._log = None
        return self.returncode


def server_properties(seed, *, level_name="world"):
    """The properties a discovery server runs with: no listener, no players, no tickets.

    `function-permission-level=3` enables the Tick-0 `minecraft:load` freeze
    datapack installed by `install_tick_zero_freeze_datapack`, so spawn chunks
    cannot run live leaf-decay or fluid-flow ticks before `Done (` + stdin
    `tick freeze`. `prune_world_chunks` narrows the capture to the planned
    windows afterwards, so both sides produce the same chunk set.
    """
    return "".join(f"{line}\n" for line in (
        f"level-name={level_name}",
        f"level-seed={int(seed)}",
        "generate-structures=true",
        "server-ip=127.0.0.1",
        "server-port=0",
        "online-mode=false",
        "spawn-protection=0",
        "max-players=1",
        "view-distance=2",
        "simulation-distance=2",
        "sync-chunk-writes=true",
        "max-tick-time=-1",
        "function-permission-level=3",
    ))


def install_tick_zero_freeze_datapack(seed_dir, *, level_name="world"):
    """Install a world datapack that executes `tick freeze` and `gamerule
    spawnChunkRadius 0` via `#minecraft:load` before tick 1 runs.

    Without this, vanilla 1.21.1 ticks spawn chunks around `(0, 0)` for 1-4
    server ticks between `Done (` and the stdin `tick freeze` command, causing
    post-generation fluid flow (`water[level=1]`, `lava[level=2]`) and
    scheduled `LeavesBlock.tick` distance mutations to pollute the reference
    worldgen snapshot. The pack touches zero worldgen data.
    """
    pack_root = Path(seed_dir) / level_name / "datapacks" / "m2_tick_zero_freeze"
    tag_dir = pack_root / "data" / "minecraft" / "tags" / "function"
    fn_dir = pack_root / "data" / "m2_tick_zero_freeze" / "function"
    tag_dir.mkdir(parents=True, exist_ok=True)
    fn_dir.mkdir(parents=True, exist_ok=True)
    (pack_root / "pack.mcmeta").write_text(
        json.dumps(
            {
                "pack": {
                    "pack_format": 48,
                    "description": "Freeze ticks at tick 0 for deterministic M2 worldgen capture",
                }
            },
            indent=2,
            sort_keys=True,
        )
        + "\n"
    )
    (tag_dir / "load.json").write_text(
        json.dumps({"values": ["m2_tick_zero_freeze:init"]}, indent=2, sort_keys=True) + "\n"
    )
    (fn_dir / "init.mcfunction").write_text("tick freeze\ngamerule spawnChunkRadius 0\n")
    return pack_root


def _locate_answer_count(count):
    """A predicate that holds once `count` locate responses have been seen."""
    def predicate(lines):
        return sum(1 for line in lines if parse_locate_line(line) is not None) >= count
    return predicate


def run_locate_rounds(console, targets, *, timeout, ladder=None):
    """Ask `/locate` for every target, retrying a miss from the next search origin.

    A miss is evidence, not a failure: vanilla prints "Could not find ..." when a target
    has no placement inside its search radius, and a second origin is how a rare biome or
    a widely spaced structure is reached without touching the jar. A target that misses
    from every listed origin stays a miss, which the plan records as an uncovered target
    instead of quietly dropping it.
    """
    ladders = ladder or LOCATE_ORIGINS
    rounds = max([len(origins) for origins in ladders.values()] or [0])
    answers = {}
    pending = list(targets)
    for round_index in range(rounds):
        if not pending:
            break
        asked = []
        for target in pending:
            origins = ladders.get(target["kind"]) or ((0, 0),)
            if round_index >= len(origins):
                continue
            asked.append(target)
        if not asked:
            break
        since = console.mark()
        for target in asked:
            origins = ladders.get(target["kind"]) or ((0, 0),)
            console.send(locate_command(target, origins[round_index]))

        console.wait(_locate_answer_count(len(asked)), timeout,
                     f"locate round {round_index} ({len(asked)} target(s))", since=since)
        pending = []
        for result in attribute_locate_results(console.lines[since:], asked):
            target = result["target"]
            key = (target["kind"], target["id"], target["dimension"])
            if result["status"] == "found":
                origins = ladders.get(target["kind"]) or ((0, 0),)
                answers[key] = {
                    "kind": target["kind"],
                    "id": target["id"],
                    "dimension": target["dimension"],
                    "status": "found",
                    "chunk": result["chunk"],
                    "block": result["block"],
                    "origin": list(origins[round_index]),
                }
            else:
                pending.append(target)
    return answers


def located_results(targets, answers):
    """One record per asked target: where it is, or that the server could not find it."""
    results = []
    for target in targets:
        key = (target["kind"], target["id"], target["dimension"])
        answer = answers.get(key)
        results.append({
            "kind": target["kind"],
            "id": target["id"],
            "dimension": target["dimension"],
            "status": "found" if answer is not None else "miss",
            "chunk": answer["chunk"] if answer is not None else None,
            "block": answer["block"] if answer is not None else None,
            "origin": answer["origin"] if answer is not None else None,
        })
    return results


def prune_world_chunks(dimension_world, wanted):
    """Zero the region headers of chunks outside `wanted` (chunk records stay on disk).

    A vanilla server generates its own spawn chunks and no property turns that off, so a
    discovery run necessarily holds chunks the plan never asked for. An Anvil chunk exists
    iff its header slot is non-zero, so zeroing the slot removes it from every reader in
    this tree (`list_region_chunks`, `chunk_triage`) without rewriting a record. The port
    exports exactly the planned windows, so narrowing the native side keeps both sides at
    one chunk set instead of reporting the spawn area as a port-side `missing_chunks`.
    """
    region_dir = Path(dimension_world) / "region"
    if not region_dir.is_dir():
        return 0
    keep = {(int(chunk[0]), int(chunk[1])) for chunk in wanted}
    removed = 0
    for mca in sorted(region_dir.glob("r.*.*.mca")):
        match = re.fullmatch(r"r\.(-?\d+)\.(-?\d+)\.mca", mca.name)
        if match is None:
            continue
        rx, rz = int(match.group(1)), int(match.group(2))
        with mca.open("r+b") as handle:
            header = bytearray(handle.read(4096))
            if not header:
                continue
            if len(header) < 4096:
                raise ProofError(f"{mca}: region header is truncated ({len(header)} bytes)")
            dropped = 0
            for index in range(1024):
                entry = int.from_bytes(header[index * 4:index * 4 + 4], "big")
                if not entry >> 8:
                    continue
                cx, cz = rx * 32 + (index & 31), rz * 32 + (index >> 5)
                if (cx, cz) in keep:
                    continue
                header[index * 4:index * 4 + 4] = b"\x00\x00\x00\x00"
                dropped += 1
            if dropped:
                handle.seek(0)
                handle.write(bytes(header))
                removed += dropped
    return removed


def captured_chunks(seed_dir, dimension_id):
    """The chunk coordinates a capture tree holds for one dimension."""
    world = dimension_world(Path(seed_dir), dimension_id)
    return {tuple(chunk) for chunk in list_region_chunks(Path(world) / "region")}


def megu_window_env(seed, base=None, *, pop_order=None):
    """The environment of one export: `MEGU_SEED`, and no inherited `MEGU_*` state.

    Every `MEGU_*` variable is dropped before `MEGU_SEED` is written, because an inherited
    `MEGU_ANVIL_WORLD_DIR` makes the runtime treat a *different* directory as its live
    world store, and the export would then save over a store it does not own.
    """
    env = {key: value for key, value in (os.environ if base is None else base).items()
           if not key.startswith("MEGU_")}
    env["MEGU_SEED"] = str(int(seed))
    if pop_order is not None:
        env["MEGU_POP_ORDER"] = str(pop_order)
        env["MEGU_POP_ORDER_SCOPE"] = "recorded"
    return env


def megu_window_command(binary, dimension_id, window, out_world):
    """`megu --export-anvil-window <dim> <cx> <cz> <n> <out>` for one planned window.

    The dimension argument is the inventory's own `key` (`overworld`, `the_nether`,
    `the_end`), which `src/main.rs` accepts verbatim.
    `src/anvil_io.rs::export_anvil_world_window` writes `<out>/region`, `<out>/DIM-1/region`
    or `<out>/DIM1/region` and *merges* into the region files already there
    (`read_region_file_selected` + `update_region_file_raw_with_existing`), so every window
    of a `(seed, dimension)` pair accumulates in one world directory and an overlapping
    window rewrites only the chunks it owns.
    """
    return [str(binary), "--export-anvil-window", dimension_key(dimension_id),
            str(int(window["origin"][0])), str(int(window["origin"][1])),
            str(int(window["n"])), str(out_world)]


def forceload_command(window):
    """The console line that force-loads one planned window inside its own dimension."""
    ox, oz = window["origin"]
    n = int(window["n"])
    return (f"execute in {window['dimension']} run forceload add "
            f"{ox * 16} {oz * 16} {(ox + n) * 16 - 1} {(oz + n) * 16 - 1}")


def forceload_chunk_command(dimension, cx, cz):
    """The console line that force-loads a single chunk inside its own dimension."""
    bx, bz = int(cx) * 16, int(cz) * 16
    return f"execute in {dimension} run forceload add {bx} {bz} {bx + 15} {bz + 15}"


def chunk_readiness_probe(dimension, cx, cz, window_index, chunk_index):
    """One `if loaded` probe for a single planned chunk."""
    return (f"execute in {dimension} if loaded {int(cx) * 16 + 8} 64 {int(cz) * 16 + 8} "
            f"run say M2_WINDOW_{window_index}_{chunk_index}")


def readiness_probes(windows):
    """One `if loaded` probe per planned chunk, each tagged with the window it belongs to.

    A force-loaded chunk is generated to `minecraft:full` before `if loaded` answers, which
    is the readiness contract `tools/carve-agent/native_fixture.sh` relies on; the token
    carries the window index so a partial capture is visible instead of inferred.
    """
    probes = []
    for index, window in enumerate(windows):
        for chunk_index, (cx, cz) in enumerate(window_chunks(window)):
            probes.append(chunk_readiness_probe(
                window["dimension"], cx, cz, index, chunk_index))
    return probes


def ready_tokens(lines):
    """The `(window, chunk)` pairs a running server has confirmed as fully loaded."""
    tokens = set()
    for line in lines:
        for match in READY_TOKEN_RE.finditer(line):
            tokens.add((int(match.group(1)), int(match.group(2))))
    return tokens


def _run_export(command, env):
    return subprocess.run(command, cwd=str(ROOT), env=env, capture_output=True, text=True,
                          check=False)


def capture_megu(plan, megu_binary, out_dir, *, runner=None, verify=True):
    """Replay a targeted plan into the port: one `--export-anvil-window` per window.

    Every window lands in `out_dir/seed<SEED>/world`, the multi-dimension shape a vanilla
    server saves (`region/`, `DIM-1/`, `DIM1/`), so `--compare` reads both sides through
    the same `dimension_world` path. `verify` reads the region headers back afterwards and
    fails when a planned chunk is absent: a binary that exported nothing must not leave a
    plan that looks captured.
    """
    if plan.get("schema") != TARGETED_PLAN_SCHEMA:
        raise ProofError(
            f"targeted plan schema {plan.get('schema')!r} is not {TARGETED_PLAN_SCHEMA}")
    binary = Path(megu_binary)
    if not binary.is_file():
        raise ProofError(f"--megu-bin {megu_binary} does not exist; the port side is unbound")
    windows = plan.get("windows") or []
    if not windows:
        raise ProofError("the targeted plan holds no window; there is nothing to export")
    root = Path(out_dir)
    run = runner or _run_export
    commands = []
    for window in sorted(windows, key=lambda item: (int(item["seed"]),
                                                   normalize_id(item["dimension"]),
                                                   int(item["origin"][0]),
                                                   int(item["origin"][1]))):
        seed = int(window["seed"])
        world = root / f"seed{seed}" / "world"
        world.mkdir(parents=True, exist_ok=True)
        command = megu_window_command(binary, window["dimension"], window, world)
        proc = run(command, megu_window_env(seed, pop_order=window.get("pop_order")))
        if getattr(proc, "returncode", 0) != 0:
            output = (getattr(proc, "stdout", "") or "") + (getattr(proc, "stderr", "") or "")
            tail = " | ".join(output.strip().splitlines()[-5:]) or "<no output>"
            raise ProofError(f"{' '.join(command)} failed with {proc.returncode}: {tail}")
        commands.append({"argv": [str(part) for part in command], "seed": seed,
                         "dimension": normalize_id(window["dimension"]),
                         "origin": list(window["origin"]), "n": int(window["n"]),
                         "out_world": str(world)})
    chunks = {}
    seeds = sorted({int(window["seed"]) for window in windows})
    for seed in seeds:
        seed_dir = root / f"seed{seed}"
        dimensions = sorted({normalize_id(window["dimension"]) for window in windows
                             if int(window["seed"]) == seed})
        for dimension_id in dimensions:
            planned = {tuple(chunk) for window in windows
                       if int(window["seed"]) == seed
                       and normalize_id(window["dimension"]) == dimension_id
                       for chunk in window_chunks(window)}
            present = captured_chunks(seed_dir, dimension_id) if verify else set()
            absent = sorted(planned - present)
            if verify and absent:
                raise ProofError(
                    f"seed {seed} {dimension_id}: {len(absent)} planned chunk(s) absent from "
                    f"{seed_dir}/world after export: {absent[:8]}")
            chunks.setdefault(f"seed{seed}", {})[dimension_id] = {
                "planned": len(planned),
                "present": len(present) if verify else None,
            }
    report = {
        "schema": TARGETED_CAPTURE_SCHEMA,
        "plan_digest": plan.get("digest"),
        "inventory_digest": plan.get("inventory_digest"),
        "seed": plan.get("seed"),
        "megu": {"path": str(binary), "sha256": sha256_file(binary)},
        "out_dir": str(root),
        "seeds": seeds,
        "windows": commands,
        "chunks": chunks,
    }
    root.mkdir(parents=True, exist_ok=True)
    (root / "capture-receipt.json").write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n")
    return report


def locate_missing(*, jar_path, plan_out, receipt=None, packs=None, native_root=None,
                   work_dir=None, seed=0, java_bin="java", java_xmx="1G",
                   startup_timeout=300, locate_timeout=120, capture_timeout=1800,
                   sequential_forceload=False):
    """Locate a receipt's uncovered targets on an authentic server and plan their capture.

    One server instance per seed serves all three dimensions (`execute in <dimension>`
    switches the search), so a discovery run is one JVM instead of three; the host is
    shared with other lanes and a second and third JVM buy nothing. The run has the same
    shape as `tools/carve-agent/native_fixture.sh`: a fixed `server.properties`, console
    commands on stdin, a bounded readiness poll, `save-all flush` and `stop`.

    With `native_root` the same run captures the native side too: every located window is
    force-loaded, the world is saved, and each region header is then narrowed to the
    planned chunks (`prune_world_chunks`) so the tree holds exactly what the plan asks for
    and the port's window exports line up with it chunk for chunk.
    """
    jar = Path(jar_path)
    if not jar.is_file():
        raise ProofError(f"--jar {jar_path} does not exist; the reference side is unbound")
    inventory = coverage_inventory(receipt, packs)
    missing = missing_targets(receipt, packs)
    targets = locate_targets(inventory, missing)
    if not targets:
        raise ProofError(
            "the receipt already covers every reachable biome and structure; there is "
            "nothing to locate")
    scratch = (Path(work_dir) if work_dir is not None
               else Path(tempfile.mkdtemp(prefix="m2-locate-")))
    seed_dir = (Path(native_root) if native_root is not None else scratch) / f"seed{int(seed)}"
    seed_dir.mkdir(parents=True, exist_ok=True)
    # The bundler extracts its libraries next to the running directory; reusing the ones
    # that ship beside the jar avoids a second extraction pass on a shared host.
    for name in ("libraries", "versions"):
        source, target = jar.parent / name, seed_dir / name
        if source.is_dir() and not target.exists():
            target.symlink_to(source, target_is_directory=True)
    (seed_dir / "eula.txt").write_text("eula=true\n")
    (seed_dir / "server.properties").write_text(server_properties(seed))
    install_tick_zero_freeze_datapack(seed_dir)

    agent_args = []
    if native_root is not None:
        agent_dir = seed_dir / "agent"
        agent_dir.mkdir(parents=True, exist_ok=True)
        agent_jar = agent_dir / "carveagent.jar"
        if not agent_jar.is_file():
            build = subprocess.run(
                ["bash", str(TOOLS / "build_carve_agent.sh"), str(agent_dir)],
                cwd=str(ROOT), capture_output=True, text=True, check=False,
            )
            if build.returncode != 0 or not agent_jar.is_file():
                raise ProofError(f"failed to build carveagent.jar: {build.stderr or build.stdout}")
        agent_args = [f"-javaagent:{agent_jar.resolve()}", "-Dcarverquiet=true", "-Ddecoorder=all"]

    command = [java_bin, "-Xms256M", f"-Xmx{java_xmx}", "-XX:ActiveProcessorCount=1",
               *agent_args, "-jar", str(jar.resolve()), "nogui"]
    session = ConsoleProcess(command, seed_dir, log_path=seed_dir / "locate.log")
    results = []
    windows = []
    deco_re = re.compile(r"DECO (-?\d+) (-?\d+)")
    dim_decos = {}
    window_deco_end = {}
    session.start()
    try:
        session.wait(lambda lines: any(SERVER_READY in line for line in lines),
                     startup_timeout, "server startup (Done)")
        session.send("tick freeze")
        answers = run_locate_rounds(session, targets, timeout=locate_timeout)
        results = located_results(targets, answers)
        windows = windows_for_results(results, seed)
        if windows and native_root is not None:
            deadline = time.monotonic() + float(capture_timeout)
            if sequential_forceload:
                # Force-load one chunk at a time in deterministic `(dz, dx)` order (`window_chunks`),
                # waiting for each chunk to reach `minecraft:full` before scheduling the next so
                # vanilla's worker pool does not invert cross-chunk feature population order.
                for win_index, window in enumerate(windows):
                    dim = window["dimension"]
                    dim_id = normalize_id(dim)
                    # Startup spawn-area generation emits overworld DECO lines
                    # before `Done (`; capture from index 0 on the first
                    # overworld window so spawn-adjacent windows record their
                    # complete causal populate order.
                    win_mark = (
                        0
                        if (dim_id == "minecraft:overworld" and dim_id not in dim_decos)
                        else session.mark()
                    )
                    for chunk_index, (cx, cz) in enumerate(window_chunks(window)):
                        since = session.mark()
                        session.send(forceload_chunk_command(dim, cx, cz))
                        probe = chunk_readiness_probe(dim, cx, cz, win_index, chunk_index)
                        token = (win_index, chunk_index)
                        while True:
                            session.send(probe)
                            if session.poll(
                                lambda lines, tok=token: tok in ready_tokens(lines),
                                2.0,
                                since=since,
                            ):
                                break
                            if time.monotonic() >= deadline:
                                raise ProofError(
                                    f"force-loaded chunk ({cx},{cz}) in window {win_index} "
                                    f"never reported loaded within {capture_timeout:g}s; "
                                    f"last lines: {session.tail()}")
                    save_mark = session.mark()
                    session.send("save-all flush")
                    session.wait(lambda lines: any("Saved the game" in line for line in lines),
                                 max(30.0, deadline - time.monotonic()),
                                 "save-all flush", since=save_mark)
                    session.send(f"execute in {dim} run forceload remove all")
                    lst = dim_decos.setdefault(dim_id, [])
                    seen = set(lst)
                    for line in session.lines[win_mark:]:
                        m = deco_re.search(line)
                        if m:
                            coord = (int(m.group(1)), int(m.group(2)))
                            if coord not in seen:
                                seen.add(coord)
                                lst.append(coord)
                    window_deco_end[win_index] = len(lst)
            else:
                batch_size = 4
                for batch_start in range(0, len(windows), batch_size):
                    batch = windows[batch_start:batch_start + batch_size]
                    since = session.mark()
                    for window in batch:
                        session.send(forceload_command(window))
                    probes = readiness_probes(batch)
                    expected = len(probes)
                    while True:
                        for probe in probes:
                            session.send(probe)
                        if session.poll(
                            lambda lines, n=expected: len(ready_tokens(lines)) >= n,
                            2.0,
                            since=since,
                        ):
                            break
                        if time.monotonic() >= deadline:
                            raise ProofError(
                                f"{len(probes) - len(ready_tokens(session.lines[since:]))} force-loaded "
                                f"chunk(s) in batch {batch_start} never reported loaded within "
                                f"{capture_timeout:g}s; last lines: {session.tail()}")
                    save_mark = session.mark()
                    session.send("save-all flush")
                    session.wait(lambda lines: any("Saved the game" in line for line in lines),
                                 max(30.0, deadline - time.monotonic()),
                                 "save-all flush", since=save_mark)
                    for dim in sorted({window["dimension"] for window in batch}):
                        session.send(f"execute in {dim} run forceload remove all")
    finally:
        session.close()

    native_chunks = {}
    if windows and native_root is not None:
        for dimension_id in sorted({window["dimension"] for window in windows}):
            wanted = [chunk for window in windows if window["dimension"] == dimension_id
                      for chunk in window_chunks(window)]
            prune_world_chunks(dimension_world(seed_dir, dimension_id), wanted)
            present = captured_chunks(seed_dir, dimension_id)
            absent = sorted({tuple(chunk) for chunk in wanted} - present)
            if absent:
                raise ProofError(
                    f"{dimension_id}: {len(absent)} planned chunk(s) absent from the native "
                    f"capture under {seed_dir}: {absent[:8]}")
            native_chunks[dimension_id] = len(present)

    pop_orders = {}
    if windows and native_root is not None and dim_decos:
        order_dir = seed_dir / "pop_orders"
        order_dir.mkdir(parents=True, exist_ok=True)
        for win_index, window in enumerate(windows):
            dim_id = normalize_id(window["dimension"])
            ox, oz = int(window["origin"][0]), int(window["origin"][1])
            wn = int(window["n"])
            prefix = dim_decos.get(dim_id, ())[:window_deco_end.get(win_index, None)]
            # Exact transitive backward causal cone under `WorldGenRegion`'s
            # 1-chunk `writeRadiusCutoff`: multi-chunk sculk cascades (e.g.
            # ancient_city) can propagate across >4 chunks in recorded order.
            reach = {tuple(c) for c in window_chunks(window)}
            cone_rev = []
            for x, z in reversed(prefix):
                if any((x + dx, z + dz) in reach for dx in (-1, 0, 1) for dz in (-1, 0, 1)):
                    cone_rev.append((x, z))
                    reach.add((x, z))
            cone = list(reversed(cone_rev))
            if cone:
                opath = order_dir / f"w{win_index:02d}_{dimension_key(dim_id)}_{ox}_{oz}.tsv"
                opath.write_text("".join(f"{x}\t{z}\n" for x, z in cone))
                pop_orders[(dim_id, ox, oz, wn)] = str(opath)

    native_path = Path(native_root) if native_root is not None else scratch
    plan = targeted_plan(
        results, seed=seed, missing=missing, inventory_digest=inventory.get("digest"),
        native_root=native_path, native_chunks=native_chunks, commands={
            "locate": [str(part) for part in command],
            "capture_megu": ["python3", "tools/m2_worldgen_parity_proof.py",
                             "--capture-megu", str(plan_out), "--megu-bin", "<megu-binary>",
                             "--out-dir", "<megu-root>"],
            "compare": ["python3", "tools/m2_worldgen_parity_proof.py", "--compare",
                        str(native_path), "<megu-root>",
                        "--jar", str(jar), "--megu-binary", "<megu-binary>",
                        "--out", "<receipt.json>"],
            "verify": ["python3", "tools/m2_worldgen_parity_proof.py",
                       "--verify-receipt", "<receipt.json>"],
        })
    destination = Path(plan_out)
    if destination.is_dir():
        raise ProofError(f"--plan-out {destination} is a directory")
    if pop_orders:
        for window in plan.get("windows", ()):
            key = (normalize_id(window["dimension"]), int(window["origin"][0]),
                   int(window["origin"][1]), int(window["n"]))
            if key in pop_orders:
                window["pop_order"] = pop_orders[key]
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(json.dumps(plan, indent=2, sort_keys=True) + "\n")
    return plan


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
        if not header:
            continue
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
    for dimension_id in sorted(inventory["dimensions"]):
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
    parser.add_argument("--locate-missing", "--plan-targeted", dest="locate_missing",
                        action="store_true",
                        help="locate the uncovered biomes/structures on an authentic server "
                             "and write a targeted capture plan")
    parser.add_argument("--receipt", metavar="PATH",
                        help="existing M2 receipt whose uncovered targets are located "
                             "(default: every reachable biome/structure of the pack)")
    parser.add_argument("--plan-out", metavar="PATH",
                        help="targeted plan JSON written by --locate-missing")
    parser.add_argument("--native-root", metavar="PATH",
                        help="capture root for the located windows; the server world lands "
                             "at <root>/seed<SEED>/world")
    parser.add_argument("--work-dir", metavar="PATH",
                        help="scratch directory (default: a tempfile.mkdtemp under TMPDIR)")
    parser.add_argument("--locate-seed", type=int, default=0,
                        help="seed the locate/capture run generates with (default 0)")
    parser.add_argument("--java-bin", default="java", help="java executable (default: java)")
    parser.add_argument("--java-xmx", default="1G", help="server heap (default: 1G)")
    parser.add_argument("--startup-timeout", type=int, default=300,
                        help="seconds to wait for the server's `Done (` line (default 300)")
    parser.add_argument("--locate-timeout", type=int, default=120,
                        help="seconds to wait for one locate round's answers (default 120)")
    parser.add_argument("--capture-timeout", type=int, default=1800,
                        help="seconds to wait for the located windows to load and save "
                             "(default 1800)")
    parser.add_argument("--sequential-forceload", action="store_true",
                        help="force-load one chunk at a time in deterministic (dz, dx) order "
                             "during --locate-missing capture to eliminate worker-order drift")
    parser.add_argument("--capture-megu", nargs="?", const="", metavar="TARGETED_PLAN",
                        help="replay a targeted plan into the port; the value may be omitted "
                             "when --plan names the plan instead")
    parser.add_argument("--megu-bin", metavar="PATH",
                        help="port binary for --capture-megu (--megu-binary also works)")
    parser.add_argument("--out-dir", metavar="PATH",
                        help="port capture root for --capture-megu")
    parser.add_argument("--no-verify-capture", dest="verify_capture", action="store_false",
                        help="skip reading the exported region headers back")
    args = parser.parse_args(argv)

    packs = None
    if args.datapack is not None:
        packs = _pack_dirs(args.datapack)
        if not packs or not _has_worldgen(packs):
            print(f"m2 proof: {args.datapack} holds no data/<ns>/worldgen tree", file=sys.stderr)
            return 2
    try:
        if args.capture_megu is not None:
            plan_path = args.capture_megu or args.plan
            if not plan_path:
                raise ProofError(
                    "--capture-megu needs the targeted plan: --capture-megu <plan.json>, or "
                    "--capture-megu --plan <plan.json>")
            binary = args.megu_bin or args.megu_binary
            if binary is None:
                raise ProofError("--capture-megu needs --megu-bin <megu binary>")
            if args.out_dir is None:
                raise ProofError("--capture-megu needs --out-dir <capture root>")
            report = capture_megu(read_json(plan_path, "targeted plan"), binary, args.out_dir,
                                  verify=args.verify_capture)
            pairs = sum(len(entry) for entry in report["chunks"].values())
            print(f"m2 capture: {len(report['windows'])} window(s) over {pairs} "
                  f"(seed, dimension) pair(s) -> {report['out_dir']}")
            return 0
        if args.locate_missing:
            if args.plan_out is None:
                raise ProofError("--locate-missing needs --plan-out <targeted-plan.json>")
            if args.jar is None:
                raise ProofError("--locate-missing needs --jar <pinned server.jar>")
            receipt = None
            if args.receipt is not None:
                receipt = read_json(args.receipt, "M2 receipt")
            targeted = locate_missing(
                jar_path=args.jar, plan_out=args.plan_out, receipt=receipt, packs=packs,
                native_root=args.native_root, work_dir=args.work_dir,
                seed=args.locate_seed, java_bin=args.java_bin, java_xmx=args.java_xmx,
                startup_timeout=args.startup_timeout, locate_timeout=args.locate_timeout,
                capture_timeout=args.capture_timeout,
                sequential_forceload=args.sequential_forceload)
            totals = targeted["totals"]
            found = sum(1 for item in targeted["results"] if item["status"] == "found")
            print(f"m2 locate: {found}/{len(targeted['results'])} target(s) found, "
                  f"{totals['windows']} window(s), {totals['unique_chunks']} unique chunk(s) "
                  f"({totals['overlap_chunks']} overlapping) on seed {targeted['seed']} -> "
                  f"{args.plan_out}")
            for item in targeted["results"]:
                if item["status"] != "found":
                    print(f"  MISS {item['kind']} {item['id']} ({item['dimension']})")
            return 0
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
        parser.error("give --plan, --compare NATIVE MEGU, --verify-receipt RECEIPT, "
                     "--locate-missing or --capture-megu PLAN")
    except ProofError as error:
        print(f"m2 proof: ERROR: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
