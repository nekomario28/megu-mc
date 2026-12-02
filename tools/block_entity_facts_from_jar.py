#!/usr/bin/env python3
"""Export the pinned 1.21.1 block-entity wire facts for every protocol block state.

One entry per state id whose block belongs to a `BlockEntityType.validBlocks`
set, in the `assets/blocks_1211.json` state-id numbering:

    {"types": [...registry names in wire-id order...],
     "tags":  [...deduplicated getUpdateTag wire bytes, base64...],
     "states": {"<state id>": [type index, tag index]},
     "save_tags":  [...deduplicated saveWithFullMetadata bytes, base64...],
     "save_states": {"<state id>": save tag index}}

`tag index` -1 is the empty `getUpdateTag` compound, which
`ClientboundLevelChunkPacketData` encodes as a single `TAG_End` byte; any other
index names the exact `NbtIo.writeTag` bytes (type byte + payload) the pinned
jar produced for a freshly created block entity at that state.

`save_states` is the record an Anvil chunk stores for the same freshly created
block entity: `BlockEntity.saveWithFullMetadata` with `x`/`y`/`z`, `id` and
`keepPacked` stripped, because the chunk writer's caller owns the position and
the type id. A type whose `getUpdateTag` syncs nothing (`sculk_sensor`,
`sculk_shrieker`, `sculk_catalyst`, a bed, a chest) has an empty `tag` and a
full `save` payload here, which is exactly the M2 delta those fresh entities
carried.

Rows come from `tools/block-entity-facts-oracle/BlockEntityFactsOracle.java`,
which instantiates every `BlockEntityType` factory on every state of every
valid block and serializes the real `getUpdateTag` — data-component merges,
custom `saveAdditional` output and per-state variance included — so this table
is a property of the pinned jar, not a re-implementation. The oracle's own
anchors pin the registry size and the wire ids other lanes already spell.

    block_entity_facts_from_jar.py --write
    block_entity_facts_from_jar.py           # verify the artifact matches

The artifact and its digest-only pin are local outputs (`.gitignore` keeps
`assets/**/*_1211*` out of the index). `collect()` is the single extraction step
shared with the installer's `tools/vanilla_data/export_block_registry_assets.py`,
which runs this oracle inside the pinned runtime it already opened instead of
unpacking the jar a second time.
"""
import argparse
import base64
import hashlib
import json
from pathlib import Path

from block_predicate_oracle import native_key, wire_states
from vanilla_java import DEFAULT_JAR, JAR_SHA1, pinned_runtime, run_probe

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/block_entity_facts_1211.json"
BLOCKS = ROOT / "assets/blocks_1211.json"
PIN = ROOT / "tools/vanilla_block_entity_facts.pin.json"
EXTRACTOR = "tools/block_entity_facts_from_jar.py"
ORACLE = ROOT / "tools/block-entity-facts-oracle/BlockEntityFactsOracle.java"
ORACLE_MAIN = "dev.megu.tools.BlockEntityFactsOracle"
EXTRACTOR_VERSION = 1


def artifact_bytes(doc):
    return (json.dumps(doc, separators=(",", ":"), sort_keys=True) + "\n").encode()


def encode(rows_text, blocks):
    types = []
    refused = []  # (state text, type index) the factory could not build
    native = {}  # native_key -> (type index, update tag bytes or None, save bytes)
    for line in rows_text.splitlines():
        fields = line.split("\t")
        if not fields:
            continue
        if fields[0] == "#TYPE":
            if len(fields) != 3 or not fields[1].isdigit():
                raise ValueError("invalid type row: " + line)
            index, name = int(fields[1]), fields[2]
            if index != len(types):
                raise ValueError("type index out of order: " + line)
            types.append(name)
            continue
        if len(fields) != 4:
            raise ValueError("invalid state row: " + line)
        text, tidx, tag, save = fields
        if not tidx.isdigit() or int(tidx) >= len(types):
            raise ValueError("state row names unknown type: " + line)
        # `!` marks a state whose type factory refuses to instantiate — e.g.
        # PistonMovingBlockEntity's two-arg constructor rejects moving_piston,
        # whose block does not implement EntityBlock, so vanilla has no
        # auto-created block entity there either. Those states are recorded
        # for audit and carry no entry.
        if tag == "!":
            if save != "!":
                raise ValueError("half-refused state row: " + line)
            refused.append((text, int(tidx)))
            continue
        if tag == "-":
            data = None
        else:
            data = decode_tag(tag, line)
        # The full-save column is always a payload: it is what the chunk writer
        # stores, so it has no empty marker of its own.
        save_data = decode_tag(save, line)
        key = native_key(text)
        if key in native:
            raise ValueError("duplicate native state: " + text)
        native[key] = (int(tidx), data, save_data)

    # Every wire state of a BE-bearing block must have exactly one native row;
    # a wire state the oracle never emitted would silently drop its block
    # entity from the chunk packet. BE-bearing blocks are the names the native
    # rows carry, so a whole block missing from `native` is caught here too.
    be_blocks = {key[0] for key in native}
    states = {}
    covered = set()
    uncovered = []
    for state, key in wire_states(blocks):
        if key[0] not in be_blocks:
            continue
        if key not in native:
            uncovered.append((state, key))
            continue
        covered.add(key)
        states[state] = native[key]
    if uncovered:
        raise ValueError(f"{len(uncovered)} wire states of BE blocks have no native row: "
                         f"{uncovered[:3]}")
    missing = set(native) - covered
    if missing:
        raise ValueError(f"{len(missing)} native BE states have no wire state")

    tags = []
    tag_ids = {}
    out_states = {}
    save_tags = []
    save_ids = {}
    out_save_states = {}
    for state in sorted(states):
        tidx, data, save_data = states[state]
        if data is None:
            tag_idx = -1
        else:
            if data not in tag_ids:
                tag_ids[data] = len(tags)
                tags.append(base64.b64encode(data).decode())
            tag_idx = tag_ids[data]
        out_states[str(state)] = [tidx, tag_idx]
        if save_data not in save_ids:
            save_ids[save_data] = len(save_tags)
            save_tags.append(base64.b64encode(save_data).decode())
        out_save_states[str(state)] = save_ids[save_data]

    return {
        "minecraft": "1.21.1",
        "jar_sha1": JAR_SHA1,
        "extractor": "tools/block_entity_facts_from_jar.py",
        "extractor_version": EXTRACTOR_VERSION,
        "types": types,
        "tags": tags,
        "states": out_states,
        # The chunk writer's per-state record, parallel to `states`: dedup'd
        # `saveWithFullMetadata` bytes without the position and type id the
        # caller fills in. A consumer that finds no `save_states` reads the
        # `getUpdateTag` column instead (an artifact written before this column
        # existed), which is what a syncing-nothing type would then lose.
        "save_tags": save_tags,
        "save_states": out_save_states,
        # States whose type factory cannot instantiate a block entity (the
        # block does not implement EntityBlock on the vanilla path either).
        # Kept so a future coverage check can tell "no BE" from "missed row".
        "refused": sorted({(native_key(text)[0], t) for text, t in refused}),
        # Bare block names in some type's validBlocks — including refused
        # states like moving_piston, whose block is still a valid-block member
        # even though its entity cannot be auto-created. This is the
        # membership list the redstone pushability predicate asks for.
        "blocks": sorted(be_blocks | {native_key(text)[0] for text, _ in refused}),
    }


def decode_tag(text, line):
    """One column of an oracle row as compound `writeTag` bytes."""
    try:
        data = base64.b64decode(text, validate=True)
    except ValueError:
        raise ValueError("invalid tag base64: " + line) from None
    if not data or data[0] != 10:
        raise ValueError("tag is not a compound writeTag payload: " + line)
    return data


def read_blocks(path=None):
    """The pinned block table, whose state-id numbering this artifact shares."""
    return json.loads((BLOCKS if path is None else Path(path)).read_text())


def collect(work, classpath, blocks, jar_sha1, oracle=None):
    """Run the oracle in an already-open pinned runtime and render the artifact.

    Split out so the installer's `export_block_registry_assets.py` can reuse the
    one extraction step with the runtime it already opened. The caller supplies
    the parsed block table (`assets/blocks_1211.json` order and state ids) and
    the sha1 of the jar it opened, which is recorded in the header.
    """
    output = work / "block-entity-facts.tsv"
    run_probe(work, classpath, ORACLE if oracle is None else oracle, ORACLE_MAIN, output)
    return artifact_bytes(encode(output.read_text(), blocks))


def generate(jar, blocks=None):
    """The artifact bytes and the pinned-jar sha1, from one runtime."""
    jar_sha1 = hashlib.sha1(Path(jar).read_bytes()).hexdigest()
    blocks = read_blocks() if blocks is None else blocks
    with pinned_runtime(Path(jar)) as (work, classpath, _):
        return collect(work, classpath, blocks, jar_sha1), jar_sha1


def manifest(data, jar_sha1):
    return json.dumps({
        "artifact": "assets/block_entity_facts_1211.json",
        "artifact_bytes": len(data),
        "artifact_sha256": hashlib.sha256(data).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": 1,
        "jar_sha1": JAR_SHA1,
        "minecraft": "1.21.1",
        "note": "Digests only: the generated artifact itself is a local output that "
                ".gitignore keeps out of the index, the same as every other "
                "assets/**/*_1211* table. tools/block_entity_facts_from_jar.py "
                "--write regenerates both files from the pinned jar.",
    }, indent=2) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--write", action="store_true")
    args = parser.parse_args()
    data, jar_sha1 = generate(args.jar)
    doc = json.loads(data)
    if args.write:
        ASSET.write_bytes(data)
        PIN.write_text(manifest(data, jar_sha1))
    elif data != ASSET.read_bytes():
        raise SystemExit(f"{ASSET.name} differs from the pinned classes")
    print(f"block entity facts oracle: {len(doc['types'])} types, "
          f"{len(doc['states'])} states, {len(doc['tags'])} tags "
          + ("written" if args.write else "match"))


if __name__ == "__main__":
    main()
