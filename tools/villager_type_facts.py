#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Export the pinned 1.21.1 villager type facts.

    villager_type_facts.py --write [--jar PATH]
    villager_type_facts.py --verify [--allow-missing-oracle]
    villager_type_facts.py --dump SECTION

`--write` produces the artifact `assets/villager_type_facts_1211.json` (a local
generator output that `.gitignore` keeps out of the index, exactly like every
other `assets/**/*_1211*` table) and `tools/villager_type_facts.pin.json`, the
tracked digest manifest with no content in it. Production Rust reads the
artifact at runtime through `src/entity_synched_data.rs`; it never carries a
copy of the facts.

The facts, and the vanilla object each one is read from by
`tools/villager-type-facts-oracle/VillagerTypeFactsOracle.java`:

  villager_type_order        BuiltInRegistries.VILLAGER_TYPE registration order
                             (the ids `VillagerData`'s kind field carries)
  villager_profession_order  BuiltInRegistries.VILLAGER_PROFESSION registration
                             order (the ids `VillagerData`'s profession carries)
  biome_to_villager_type     VillagerType's static BY_BIOME map: the
                             `ResourceKey<Biome>` its `HashMap.put` calls name ->
                             the VillagerType `VillagerType.byBiome` answers with
  default_villager_type      `VillagerType.PLAINS`, the constant `byBiome`'s
                             `Optional.orElse` falls back to for a biome the map
                             does not name (meadow, cherry grove, ...)

Vanilla owns these facts in code, not in a datapack: `Villager.finalizeSpawn`
sets `VillagerData` from `VillagerType.byBiome(Holder<Biome>)` at the spawn
position, and both fields are registry ids, so the registration order is part of
the wire contract rather than a presentation detail.

Rows land in a deterministic order (villager type id, then biome id), so the
artifact is a pure function of the jar even though the oracle reads a `HashMap`
whose iteration order is not insertion order.

Exit status: 0 match, 1 mismatch, 2 invalid input (including a missing oracle
input, which is never reported as a pass).
"""
import argparse
import hashlib
import json
from pathlib import Path
import sys

from vanilla_java import DEFAULT_JAR, pinned_runtime, run_probe

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/villager_type_facts_1211.json"
PIN = ROOT / "tools/villager_type_facts.pin.json"
ORACLE = ROOT / "tools/villager-type-facts-oracle/VillagerTypeFactsOracle.java"
MAIN = "dev.megu.tools.VillagerTypeFactsOracle"
EXTRACTOR = "tools/villager_type_facts.py"
EXTRACTOR_VERSION = 1
FORMAT = 1
MINECRAFT = "1.21.1"
PREFIX = "minecraft:"
TYPE_COUNT = 7
PROFESSION_COUNT = 15
BIOME_COUNT = 29
DERIVATION = {
    "bytecode": (
        "tools/villager_type_facts.py runs VillagerTypeFactsOracle against the pinned "
        "server jar's live objects: net.minecraft.world.entity.npc.VillagerType's static "
        "BY_BIOME ResourceKey<Biome> map, the BuiltInRegistries.VILLAGER_TYPE and "
        "BuiltInRegistries.VILLAGER_PROFESSION registration order (the ids the "
        "VillagerData wire field carries), and VillagerType.PLAINS, the constant "
        "byBiome's Optional.orElse falls back to"
    ),
    "order": (
        "villager_type_order and villager_profession_order are registry ids counted from "
        "0; biome_to_villager_type is keyed by the biome id the spawn position resolves "
        "to and sorted by (villager type id, biome id) so the artifact depends only on "
        "the jar"
    ),
}
PIN_NOTE = (
    "Digests only: the generated artifact itself is a local output that .gitignore keeps "
    "out of the index, the same as every other assets/**/*_1211* table. "
    "tools/villager_type_facts.py --verify regenerates from the pinned jar and fails when "
    "either the artifact or this manifest no longer matches the generator."
)


def fail(message):
    raise SystemExit(f"villager type facts: {message}")


def bare(name, what):
    """`minecraft:x` -> `x`. A non-vanilla namespace is not this artifact's data."""
    if not name.startswith(PREFIX):
        fail(f"{what} {name!r} is outside the {PREFIX} namespace")
    rest = name[len(PREFIX):]
    if not rest or "/" in rest or any(char.isspace() for char in rest):
        fail(f"{what} {name!r} is not a bare minecraft registry id")
    return rest


def biome_id(name):
    """A biome key is a namespaced id with a path: `minecraft:badlands`."""
    namespace, separator, path = name.partition(":")
    if namespace != PREFIX.rstrip(":") or not separator or not path:
        fail(f"biome {name!r} is not a {PREFIX} registry id")
    if "/" in path or any(char.isspace() for char in path):
        fail(f"biome {name!r} is not a plain minecraft biome id")
    return name


def parse(rows):
    """Turn the oracle's TSV into the artifact's four sections."""
    types = []
    professions = []
    biomes = {}
    default = None
    for line in rows.splitlines():
        if not line.strip():
            continue
        fields = line.split("\t")
        kind = fields[0]
        if kind == "#TYPE":
            if len(fields) != 3 or not fields[1].isdigit():
                fail("invalid villager type row: " + line)
            if int(fields[1]) != len(types):
                fail("villager type id out of order: " + line)
            types.append(bare(fields[2], "villager type"))
        elif kind == "#PROFESSION":
            if len(fields) != 3 or not fields[1].isdigit():
                fail("invalid villager profession row: " + line)
            if int(fields[1]) != len(professions):
                fail("villager profession id out of order: " + line)
            professions.append(bare(fields[2], "villager profession"))
        elif kind == "#DEFAULT":
            if len(fields) != 2 or default is not None:
                fail("invalid default row: " + line)
            default = bare(fields[1], "default villager type")
        elif kind == "#BIOME":
            if len(fields) != 3:
                fail("invalid biome row: " + line)
            biome = biome_id(fields[1])
            if biome in biomes:
                fail("duplicate biome row: " + line)
            biomes[biome] = bare(fields[2], "villager type")
        else:
            fail("unknown row kind: " + line)

    if len(types) != TYPE_COUNT:
        fail(f"{len(types)} villager types, expected {TYPE_COUNT}")
    if len(set(types)) != TYPE_COUNT:
        fail("artifact repeats a villager type")
    if len(professions) != PROFESSION_COUNT:
        fail(f"{len(professions)} villager professions, expected {PROFESSION_COUNT}")
    if len(set(professions)) != PROFESSION_COUNT:
        fail("artifact repeats a villager profession")
    if len(biomes) != BIOME_COUNT:
        fail(f"{len(biomes)} biome rows, expected {BIOME_COUNT}")
    if default is None:
        fail("no default villager type row")
    if default not in types:
        fail(f"default villager type {default!r} is not in villager_type_order")
    unknown = sorted(set(biomes.values()) - set(types))
    if unknown:
        fail(f"biome rows name villager types outside the registry: {unknown[:4]}")

    # Grouped by villager type id, then biome id: the artifact stays a function
    # of the jar even though the oracle read a `HashMap`.
    ordered = {}
    for name in types:
        for biome in sorted(biome for biome, ty in biomes.items() if ty == name):
            ordered[biome] = name
    return {
        "villager_type_order": types,
        "villager_profession_order": professions,
        "biome_to_villager_type": ordered,
        "default_villager_type": default,
    }


def render(facts, jar_sha1):
    artifact = {
        "format": FORMAT,
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "minecraft": MINECRAFT,
        "jar_sha1": jar_sha1,
        "derivation": DERIVATION,
        "villager_type_order": facts["villager_type_order"],
        "villager_profession_order": facts["villager_profession_order"],
        "biome_to_villager_type": facts["biome_to_villager_type"],
        "default_villager_type": facts["default_villager_type"],
    }
    return (json.dumps(artifact, indent=2, ensure_ascii=False) + "\n").encode("utf-8")


def collect(work, classpath, jar_sha1, oracle=None):
    """Run the oracle in an already-open pinned runtime and render the artifact.

    Split out so the installer's `export_block_registry_assets.py` can reuse the
    one extraction step with the runtime it already opened, instead of unpacking
    the jar a second time. The caller supplies the sha1 of the jar it opened,
    which is recorded in the header.
    """
    rows = work / "villager-type-facts.tsv"
    run_probe(work, classpath, ORACLE if oracle is None else oracle, MAIN, rows)
    return render(parse(rows.read_text(encoding="utf-8")), jar_sha1)


def generate(jar):
    if not ORACLE.is_file():
        fail(f"missing oracle {ORACLE}")
    payload = Path(jar).read_bytes()
    jar_sha1 = hashlib.sha1(payload).hexdigest()
    with pinned_runtime(Path(jar)) as (work, classpath, _):
        data = collect(work, classpath, jar_sha1)
    return data, jar_sha1


def manifest(data, jar_sha1):
    return json.dumps({
        "artifact": ASSET.relative_to(ROOT).as_posix(),
        "artifact_bytes": len(data),
        "artifact_sha256": hashlib.sha256(data).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": FORMAT,
        "jar_sha1": jar_sha1,
        "minecraft": MINECRAFT,
        "note": PIN_NOTE,
    }, indent=2) + "\n"


def verify(jar, allow_missing):
    try:
        data, jar_sha1 = generate(jar)
    except (OSError, ValueError) as error:
        if allow_missing and isinstance(error, FileNotFoundError):
            print(f"villager type facts: no pinned jar ({error}); skipped")
            return 0
        fail(str(error))
    pin = json.loads(PIN.read_text(encoding="utf-8")) if PIN.is_file() else None
    expected = manifest(data, jar_sha1)
    problems = []
    if pin is None:
        problems.append(f"missing {PIN.relative_to(ROOT).as_posix()}")
    else:
        for key, value in json.loads(expected).items():
            if pin.get(key) != value:
                problems.append(f"{key}: pin {pin.get(key)!r} != generated {value!r}")
    if ASSET.is_file():
        current = ASSET.read_bytes()
        if current != data:
            problems.append(f"{ASSET.name} differs from the pinned facts")
    if problems:
        for problem in problems:
            print(f"villager type facts: FAIL {problem}", file=sys.stderr)
        return 1
    print(f"villager type facts: {json.loads(expected)['artifact_bytes']} bytes match")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true")
    mode.add_argument("--verify", action="store_true")
    mode.add_argument("--dump", metavar="SECTION")
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--allow-missing-oracle", action="store_true")
    args = parser.parse_args()
    if args.dump:
        artifact = json.loads(ASSET.read_text(encoding="utf-8"))
        if args.dump not in artifact:
            fail(f"no section {args.dump}")
        print(json.dumps(artifact[args.dump], indent=1))
        return 0
    if args.verify:
        try:
            return verify(args.jar, args.allow_missing_oracle)
        except (OSError, ValueError) as error:
            print(f"villager type facts: FAIL {error}", file=sys.stderr)
            return 1
    try:
        data, jar_sha1 = generate(args.jar)
    except (OSError, ValueError) as error:
        print(f"villager type facts: FAIL {error}", file=sys.stderr)
        return 1
    ASSET.parent.mkdir(parents=True, exist_ok=True)
    ASSET.write_bytes(data)
    PIN.write_text(manifest(data, jar_sha1), encoding="utf-8")
    print(f"villager type facts: wrote {ASSET.relative_to(ROOT).as_posix()} "
          f"({len(data)} bytes) and {PIN.relative_to(ROOT).as_posix()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
