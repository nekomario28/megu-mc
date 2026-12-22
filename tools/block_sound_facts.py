#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Export the pinned 1.21.1 per-block sound-group facts.

    block_sound_facts.py --write [--jar PATH]
    block_sound_facts.py --verify [--allow-missing-oracle]
    block_sound_facts.py --dump SECTION

`--write` produces the artifact `assets/block_sound_facts_1211.json` (a local
generator output that `.gitignore` keeps out of the index, exactly like every other
`assets/**/*_1211*` table) and `tools/block_sound_facts.pin.json`, the tracked
digest manifest with no content in it. Production Rust reads the artifact at runtime;
it never carries a copy of the facts.

The fact, and the vanilla object it is read from by
`tools/block-sound-facts-oracle/BlockSoundFactsOracle.java`:

  soundGroup   BlockState.getSoundGroup() -> BlockBehaviour.SoundType (obf `dnm`):
               two floats (volume, pitch) and five SoundEvents in declaration
               order (break, step, place, hit, fall). The server plays
               `place` on placement, the client plays `break` for level event
               2001, `step` for footsteps and `fall` for landing thuds; `hit`
               is the mining-crack sound the client derives locally.

  note_block_instruments
               the `note_block` state's `INSTRUMENT` property -> the
               `NoteBlockInstrument` enum, one row per constant: its serialized
               name (`harp`, `iron_xylophone`, `zombie`, ...) and the
               `SoundEvent` its holder answers, as a bare path
               (`block.note_block.harp`, `block.note_block.imitate.zombie`).
               `custom_head` carries `ui.button.click`: that is vanilla's stored
               placeholder, because `NoteBlock` resolves a real custom-head sound
               per position from the head itself, so nothing may play that path
               for a head.

Blocks are emitted in `assets/blocks_1211.json` order, so the artifact shares the
block-registry numbering every other `*_1211` table uses. The oracle deduplicates
groups by their full signature, so `groups` holds one row per distinct
(volume, pitch, five-event) tuple and each block row carries only the group index.

The instrument section is additive: `format` stays 1 because every earlier section
keeps its shape, and `extractor_version` 2 marks the artifact that carries it.

The oracle reflection reads the jar's live registries; the obfuscated class names it
spells (`dfy`, `dtc`, `dnm`, `avo`, `akr`) are the pinned mappings' names for Block,
BlockState, BlockSoundGroup, SoundEvent and ResourceLocation, and the oracle asserts
named anchors per column so a wrong name fails the run.

Exit status: 0 match, 1 mismatch, 2 invalid input (including a missing oracle input,
which is never reported as a pass).
"""
import argparse
import hashlib
import json
from pathlib import Path
import sys

from vanilla_java import DEFAULT_JAR, pinned_runtime, run_probe

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/block_sound_facts_1211.json"
PIN = ROOT / "tools/block_sound_facts.pin.json"
BLOCKS = ROOT / "assets/blocks_1211.json"
ORACLE = ROOT / "tools/block-sound-facts-oracle/BlockSoundFactsOracle.java"
MAIN = "dev.megu.tools.BlockSoundFactsOracle"
EXTRACTOR = "tools/block_sound_facts.py"
EXTRACTOR_VERSION = 2
FORMAT = 1
MINECRAFT = "1.21.1"
PREFIX = "minecraft:"
BLOCK_COUNT = 1060
# Sound names are `block.<family>.<kind>` for block groups, but a few vanilla
# groups point at non-block events (e.g. intentionally_empty). The extractor
# only requires a plausible dotted path; the oracle's anchors pin the columns.
DERIVATION = {
    "bytecode": (
        "tools/block_sound_facts.py runs BlockSoundFactsOracle against the pinned "
        "server jar's live registries: Block.BLOCK_STATE_REGISTRY for the block "
        "order, BlockState.getSoundGroup() for the SoundType, and the group's "
        "declared float + SoundEvent fields for volume, pitch and the five events; "
        "the note block instrument section reads the note_block state's enum "
        "property and each NoteBlockInstrument constant's serialized name and "
        "holding SoundEvent"
    ),
    "resource": (
        "assets/blocks_1211.json supplies the block order; the extractor fails "
        "when the jar registry and that order disagree"
    ),
}
PIN_NOTE = (
    "Digests only: the generated artifact itself is a local output that .gitignore keeps out "
    "of the index, the same as every other assets/**/*_1211* table. "
    "tools/block_sound_facts.py --verify regenerates from the pinned jar and fails when "
    "either the artifact or this manifest no longer matches the generator."
)


def fail(message):
    raise SystemExit(f"block sound facts: {message}")


def read_blocks(path=None):
    path = BLOCKS if path is None else Path(path)
    raw = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(raw, list) or len(raw) != BLOCK_COUNT:
        fail(f"{path.name} must carry {BLOCK_COUNT} blocks")
    names = []
    for entry in raw:
        name = entry.get("name") if isinstance(entry, dict) else None
        if not isinstance(name, str) or not name:
            fail(f"{path.name} carries a block without a name")
        names.append(name)
    if len(set(names)) != len(names):
        fail(f"{path.name} repeats a block name")
    return names


def bare_path(value):
    """A sound-name fact: no namespace, no path separator, never empty."""
    return bool(value) and ":" not in value and "/" not in value


def parse(rows, blocks):
    """Turn the oracle's TSV into the artifact's three sections."""
    groups = {}
    block_group = {}
    instruments = {}
    for row in rows.splitlines():
        fields = row.split("\t")
        if fields[0] == "G":
            if len(fields) != 9:
                fail("invalid group row: " + row)
            _, index, volume, pitch, brk, place, step, hit, fall = fields
            if int(index) != len(groups):
                fail(f"group {index} out of order")
            try:
                vol, pit = float(volume), float(pitch)
            except ValueError:
                fail(f"group {index}: invalid volume/pitch {volume}/{pitch}")
            for kind, sound in (("break", brk), ("place", place), ("step", step),
                                ("hit", hit), ("fall", fall)):
                if not bare_path(sound):
                    fail(f"group {index}: invalid {kind} sound {sound!r}")
            groups[int(index)] = {
                "volume": vol,
                "pitch": pit,
                "break": brk,
                "place": place,
                "step": step,
                "hit": hit,
                "fall": fall,
            }
        elif fields[0] == "B":
            if len(fields) != 3:
                fail("invalid block row: " + row)
            _, name, group_index = fields
            if name in block_group:
                fail("duplicate block row: " + name)
            if not group_index.isdigit() or int(group_index) not in groups:
                fail(f"{name}: invalid group index {group_index}")
            block_group[name] = int(group_index)
        elif fields[0] == "N":
            if len(fields) != 3:
                fail("invalid note block instrument row: " + row)
            _, name, sound = fields
            if not bare_path(name):
                fail(f"invalid instrument name {name!r}")
            if not bare_path(sound):
                fail(f"instrument {name}: invalid sound {sound!r}")
            if name in instruments:
                fail("duplicate note block instrument: " + name)
            instruments[name] = sound
        else:
            fail("unknown row kind: " + row)
    invented = sorted(set(block_group) - set(blocks))
    missing = sorted(set(blocks) - set(block_group))
    if invented or missing:
        fail(f"block set differs from {BLOCKS.name}: "
             f"invented={invented[:4]} missing={missing[:4]}")
    # The oracle only writes this section when it resolved the enum property; an
    # artifact without it would silently answer no instrument for every note block.
    if not instruments:
        fail("the oracle emitted no note block instrument rows")
    # Emit groups as a list (index = position) and blocks in registry order.
    group_list = [groups[i] for i in range(len(groups))]
    return {
        "groups": group_list,
        "blocks": [{"name": name, "group": block_group[name]} for name in blocks],
        "note_block_instruments": {name: instruments[name] for name in sorted(instruments)},
    }


def render(facts, jar_sha1):
    artifact = {
        "format": FORMAT,
        "extractor_version": EXTRACTOR_VERSION,
        "generated_by": EXTRACTOR,
        "minecraft": MINECRAFT,
        "jar_sha1": jar_sha1,
        "derivation": DERIVATION,
        "groups": facts["groups"],
        "blocks": facts["blocks"],
        "note_block_instruments": facts["note_block_instruments"],
    }
    return json.dumps(artifact, indent=1, ensure_ascii=False) + "\n"


def collect(work, classpath, blocks, jar_sha1, oracle=None):
    """Run the oracle in an already-open pinned runtime and render the artifact.

    Split out so the installer's `export_block_registry_assets.py` can reuse the
    one extraction step with the runtime it already opened, instead of unpacking
    the jar a second time. The caller supplies the block-name list (its order is
    the artifact's block numbering).
    """
    rows = work / "block-sound-facts.tsv"
    run_probe(work, classpath, ORACLE if oracle is None else oracle, MAIN, rows)
    facts = parse(rows.read_text(encoding="utf-8"), blocks)
    return render(facts, jar_sha1).encode("utf-8")


def generate(jar, blocks_path=None):
    if not ORACLE.is_file():
        fail(f"missing oracle {ORACLE}")
    payload = Path(jar).read_bytes()
    jar_sha1 = hashlib.sha1(payload).hexdigest()
    blocks = read_blocks(blocks_path)
    with pinned_runtime(Path(jar)) as (work, classpath, _):
        data = collect(work, classpath, blocks, jar_sha1)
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
            print(f"block sound facts: no pinned jar ({error}); skipped")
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
            problems.append(f"{ASSET.name} differs from the pinned classes")
    if problems:
        for problem in problems:
            print(f"block sound facts: FAIL {problem}", file=sys.stderr)
        return 1
    print(f"block sound facts: {json.loads(expected)['artifact_bytes']} bytes match")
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
            print(f"block sound facts: FAIL {error}", file=sys.stderr)
            return 1
    try:
        data, jar_sha1 = generate(args.jar)
    except (OSError, ValueError) as error:
        print(f"block sound facts: FAIL {error}", file=sys.stderr)
        return 1
    ASSET.write_bytes(data)
    PIN.write_text(manifest(data, jar_sha1), encoding="utf-8")
    print(f"block sound facts: wrote {ASSET.relative_to(ROOT).as_posix()} "
          f"({len(data)} bytes) and {PIN.relative_to(ROOT).as_posix()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
