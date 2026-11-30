#!/usr/bin/env python3
"""Export the pinned 1.21.1 block-entity wire facts for every protocol block state.

One entry per state id whose block belongs to a `BlockEntityType.validBlocks`
set, in the `assets/blocks_1211.json` state-id numbering:

    {"types": [...registry names in wire-id order...],
     "tags":  [...deduplicated getUpdateTag wire bytes, base64...],
     "states": {"<state id>": [type index, tag index]}}

`tag index` -1 is the empty `getUpdateTag` compound, which
`ClientboundLevelChunkPacketData` encodes as a single `TAG_End` byte; any other
index names the exact `NbtIo.writeTag` bytes (type byte + payload) the pinned
jar produced for a freshly created block entity at that state.

Rows come from `tools/block-entity-facts-oracle/BlockEntityFactsOracle.java`,
which instantiates every `BlockEntityType` factory on every state of every
valid block and serializes the real `getUpdateTag` — data-component merges,
custom `saveAdditional` output and per-state variance included — so this table
is a property of the pinned jar, not a re-implementation. The oracle's own
anchors pin the registry size and the wire ids other lanes already spell.

    block_entity_facts_from_jar.py --write
    block_entity_facts_from_jar.py           # verify the artifact matches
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
PIN = ROOT / "tools/vanilla_block_entity_facts.pin.json"
ORACLE = ROOT / "tools/block-entity-facts-oracle/BlockEntityFactsOracle.java"
ORACLE_MAIN = "dev.megu.tools.BlockEntityFactsOracle"
EXTRACTOR_VERSION = 1


def artifact_bytes(doc):
    return (json.dumps(doc, separators=(",", ":"), sort_keys=True) + "\n").encode()


def encode(rows_text, blocks):
    types = []
    refused = []  # (state text, type index) the factory could not build
    native = {}  # native_key -> (type index, tag bytes or None)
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
        if len(fields) != 3:
            raise ValueError("invalid state row: " + line)
        text, tidx, tag = fields
        if not tidx.isdigit() or int(tidx) >= len(types):
            raise ValueError("state row names unknown type: " + line)
        # `!` marks a state whose type factory refuses to instantiate — e.g.
        # PistonMovingBlockEntity's two-arg constructor rejects moving_piston,
        # whose block does not implement EntityBlock, so vanilla has no
        # auto-created block entity there either. Those states are recorded
        # for audit and carry no entry.
        if tag == "!":
            refused.append((text, int(tidx)))
            continue
        if tag == "-":
            data = None
        else:
            try:
                data = base64.b64decode(tag, validate=True)
            except ValueError:
                raise ValueError("invalid tag base64: " + line) from None
            if not data or data[0] != 10:
                raise ValueError("tag is not a compound writeTag payload: " + line)
        key = native_key(text)
        if key in native:
            raise ValueError("duplicate native state: " + text)
        native[key] = (int(tidx), data)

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
        tidx, data = native[key]
        states[state] = (tidx, data)
    if uncovered:
        raise ValueError(f"{len(uncovered)} wire states of BE blocks have no native row: "
                         f"{uncovered[:3]}")
    missing = set(native) - covered
    if missing:
        raise ValueError(f"{len(missing)} native BE states have no wire state")

    tags = []
    tag_ids = {}
    out_states = {}
    for state in sorted(states):
        tidx, data = states[state]
        if data is None:
            tag_idx = -1
        else:
            if data not in tag_ids:
                tag_ids[data] = len(tags)
                tags.append(base64.b64encode(data).decode())
            tag_idx = tag_ids[data]
        out_states[str(state)] = [tidx, tag_idx]

    return {
        "minecraft": "1.21.1",
        "jar_sha1": JAR_SHA1,
        "extractor": "tools/block_entity_facts_from_jar.py",
        "extractor_version": EXTRACTOR_VERSION,
        "types": types,
        "tags": tags,
        "states": out_states,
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--write", action="store_true")
    args = parser.parse_args()
    with pinned_runtime(args.jar) as (work, classpath, _):
        output = work / "block-entity-facts.tsv"
        run_probe(work, classpath, ORACLE, ORACLE_MAIN, output)
        doc = encode(output.read_text(), json.loads((ROOT / "assets/blocks_1211.json").read_text()))
    data = artifact_bytes(doc)
    if args.write:
        ASSET.write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        PIN.write_text(json.dumps({
            "artifact": "assets/block_entity_facts_1211.json",
            "artifact_bytes": len(data),
            "artifact_sha256": digest,
            "extractor": "tools/block_entity_facts_from_jar.py",
            "extractor_version": EXTRACTOR_VERSION,
            "format": 1,
            "jar_sha1": JAR_SHA1,
            "minecraft": "1.21.1",
            "note": "Digests only: the generated artifact itself is a local output that "
                    ".gitignore keeps out of the index, the same as every other "
                    "assets/**/*_1211* table. tools/block_entity_facts_from_jar.py "
                    "--write regenerates both files from the pinned jar.",
        }, indent=2) + "\n")
    elif data != ASSET.read_bytes():
        raise SystemExit(f"{ASSET.name} differs from the pinned classes")
    print(f"block entity facts oracle: {len(doc['types'])} types, "
          f"{len(doc['states'])} states, {len(doc['tags'])} tags "
          + ("written" if args.write else "match"))


if __name__ == "__main__":
    main()
