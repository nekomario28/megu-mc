#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 container-update wire vectors, recorded from vanilla's codecs.

`container_set_content` (0x13), `container_set_slot` (0x15) and
`container_set_data` (0x14) are rebuilt by hand at every emitter, and none of
them fails loudly:

* an empty slot and an absent slot are the same single zero byte, so a list that
  is one entry short reads as a sibling slot that happens to be empty;
* the state id is a `VarInt` next to a `u16`-style slot index, and a body that
  widens or narrows either one shifts every slot after it;
* the carried stack trails the list with no count of its own, so a list written
  without it truncates the packet.

`tools/container-oracle/ContainerPacketOracle.java` boots the pinned jar's
`Bootstrap` and encodes each case through the packet's own `STREAM_CODEC` (and
`ItemStack.OPTIONAL_STREAM_CODEC` for the slot rows), so the artifact carries
vanilla's bytes rather than a second model of them. Obfuscated names are
resolved from Mojang's official 1.21.1 mappings at run time, so a different jar
or mapping file fails closed.

The artifact is tracked (`evidence/wire/container_1211.json`) because it is the
reference the Rust byte tests compare the production encoders against;
`--verify` re-extracts it from the pinned jar and byte-compares.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from vanilla_java import DEFAULT_JAR, JAR_SHA1, pinned_runtime, run_probe  # noqa: E402

EXTRACTOR = "tools/container_wire_oracle.py"
EXTRACTOR_VERSION = 1
ORACLE = ROOT / "tools/container-oracle/ContainerPacketOracle.java"
ORACLE_MAIN = "dev.megu.tools.ContainerPacketOracle"
FIXTURE = ROOT / "evidence/wire/container_1211.json"
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS", str(Path.home() / ".cache/megu-work/mc121/server.txt")))
MINECRAFT = "1.21.1"
PROTOCOL = 767

# ---------------------------------------------------------------------------
# Official 1.21.1 names -> the members the probe needs. Only official names
# appear; the obfuscated spellings live in Mojang's mapping file.
# ---------------------------------------------------------------------------

CLASS_KEYS = {
    "shared_constants": "net.minecraft.SharedConstants",
    "bootstrap": "net.minecraft.server.Bootstrap",
    "builtin_registries": "net.minecraft.core.registries.BuiltInRegistries",
    "registry": "net.minecraft.core.Registry",
    "registry_access": "net.minecraft.core.RegistryAccess",
    "friendly_buf": "net.minecraft.network.RegistryFriendlyByteBuf",
    "item_stack": "net.minecraft.world.item.ItemStack",
    "items": "net.minecraft.world.item.Items",
    "set_content": "net.minecraft.network.protocol.game.ClientboundContainerSetContentPacket",
    "set_slot": "net.minecraft.network.protocol.game.ClientboundContainerSetSlotPacket",
    "set_data": "net.minecraft.network.protocol.game.ClientboundContainerSetDataPacket",
    "stream_codec": "net.minecraft.network.codec.StreamCodec",
    "non_null_list": "net.minecraft.core.NonNullList",
}

MEMBER_KEYS = {
    "try_detect_version": ("net.minecraft.SharedConstants", "tryDetectVersion", ""),
    "boot_strap": ("net.minecraft.server.Bootstrap", "bootStrap", ""),
    "from_registry_of_registries": (
        "net.minecraft.core.RegistryAccess", "fromRegistryOfRegistries",
        "net.minecraft.core.Registry"),
    "builtin_registry_root": ("net.minecraft.core.registries.BuiltInRegistries", "REGISTRY", ""),
    # The static codec every one of these packets encodes itself with.
    "codec_slot": ("net.minecraft.world.item.ItemStack", "OPTIONAL_STREAM_CODEC", ""),
    "codec_set_content": (
        "net.minecraft.network.protocol.game.ClientboundContainerSetContentPacket",
        "STREAM_CODEC", ""),
    "codec_set_slot": (
        "net.minecraft.network.protocol.game.ClientboundContainerSetSlotPacket",
        "STREAM_CODEC", ""),
    "codec_set_data": (
        "net.minecraft.network.protocol.game.ClientboundContainerSetDataPacket",
        "STREAM_CODEC", ""),
    "item_stone": ("net.minecraft.world.item.Items", "STONE", ""),
    "stack_empty": ("net.minecraft.world.item.ItemStack", "EMPTY", ""),
    "non_null_create": ("net.minecraft.core.NonNullList", "create", ""),
    "registry_items": ("net.minecraft.core.registries.BuiltInRegistries", "ITEM", ""),
    "get_id": ("net.minecraft.core.Registry", "getId", "java.lang.Object"),
    "item_diamond_sword": ("net.minecraft.world.item.Items", "DIAMOND_SWORD", ""),
}


def cases():
    """Every case, as `(kind, label, args)`; the labels are the test contract."""
    rows = [
        # The slot codec on its own: the empty stack is one byte, a count is a
        # VarInt, and the item id follows it.
        ("slot", "slot_empty", ("empty",)),
        ("slot", "slot_stone_1", ("stone:1",)),
        ("slot", "slot_stone_64", ("stone:64",)),
        ("slot", "slot_sword_1", ("diamond_sword:1",)),
        ("slot", "slot_sword_3", ("diamond_sword:3",)),
        # Content: the list count, the slots, then the carried stack with no
        # count of its own.
        ("set_content", "content_empty_list", (0, 0, "-", "empty")),
        ("set_content", "content_one_empty_slot", (0, 7, "empty", "empty")),
        ("set_content", "content_mixed", (2, 1, "empty,stone:1", "stone:64")),
        ("set_content", "content_two_byte_state", (0, 300, "stone:1,empty", "empty")),
        ("set_content", "content_max_state", (255, 2147483647, "stone:1", "empty")),
        ("set_content", "content_clamped_count", (0, 128, "diamond_sword:3", "empty")),
        # A 46-slot window is the shape a real inventory send has.
        ("set_content", "content_46_slots", (0, 5, ",".join(["stone:1"] * 46), "empty")),
        # Slot: the index is a signed 16-bit field, and `-1` is outside the
        # window rather than slot zero.
        ("set_slot", "slot_state_0_slot_0", (0, 0, 0, "empty")),
        ("set_slot", "slot_hotbar", (0, 5, 36, "stone:64")),
        ("set_slot", "slot_offhand", (3, 300, 45, "stone:1")),
        ("set_slot", "slot_outside", (0, 1, -1, "stone:1")),
        ("set_slot", "slot_max_state", (255, 2147483647, 200, "empty")),
        # Data: two signed 16-bit fields after the window id.
        ("set_data", "data_zero", (0, 0, 0)),
        ("set_data", "data_cooking", (1, 3, 300)),
        ("set_data", "data_min_value", (0, 32767, -32768)),
        ("set_data", "data_small", (2, 1, 5)),
    ]
    return rows


def row_id(kind, label):
    """The artifact row for one case, with the arguments it was given."""
    for case_kind, case_label, args in cases():
        if (case_kind, case_label) == (kind, label):
            return {"kind": kind, "label": label, "args": list(args)}
    raise SystemExit(f"oracle reported unknown case {kind}/{label}")


def resolve_names(mappings_text):
    """Map the probe's keys to obfuscated names via the official mappings."""
    classes = {}
    members = {}
    current = None
    for line in mappings_text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        if not line.startswith(" "):
            if " -> " not in line:
                current = None
                continue
            official, _, obf = line.partition(" -> ")
            current = official.strip()
            classes[current] = obf.rstrip(":").strip()
            continue
        if current is None or " -> " not in line:
            continue
        left, _, right = line.strip().partition(" -> ")
        name = left.split("(")[0].rsplit(" ", 1)[-1].strip()
        params = left.partition("(")[2].rpartition(")")[0]
        members[(current, name, params)] = right.strip()
    resolved = {}
    for key, official in CLASS_KEYS.items():
        if official not in classes:
            raise SystemExit(f"mappings lack class {official}")
        resolved[f"class.{key}"] = classes[official]
    for key, entry in MEMBER_KEYS.items():
        if entry not in members:
            raise SystemExit(f"mappings lack member {entry}")
        resolved[key] = members[entry]
    return resolved


def write_names(work, names):
    target = work / "container-names.properties"
    target.write_text("".join(f"{key}={value}\n" for key, value in sorted(names.items())))
    return target


def write_cases(work):
    target = work / "container-cases.tsv"
    lines = []
    for kind, label, args in cases():
        lines.append("\t".join([kind, label, *map(str, args)]) + "\n")
    target.write_text("".join(lines))
    return target


def parse_rows(rows_text):
    """`{(kind, label): hex}` rows plus the item registry ids the probe resolved."""
    rows = {}
    items = {}
    for line in rows_text.splitlines():
        if not line.strip():
            continue
        fields = line.split("\t")
        if fields[0] == "#ITEM":
            items[fields[1]] = int(fields[2])
            continue
        if fields[0] != "#PACKET":
            raise SystemExit("unknown oracle row kind: " + fields[0])
        rows[(fields[1], fields[2])] = fields[3]
    return rows, items


def validate(doc):
    """Every invariant the artifact must satisfy, checked without the jar."""
    if doc.get("minecraft") != MINECRAFT or doc.get("protocol") != PROTOCOL:
        raise SystemExit("artifact is not 1.21.1 protocol 767")
    expected = {(kind, label) for kind, label, _args in cases()}
    seen = {(row["kind"], row["label"]) for row in doc["rows"]}
    if seen != expected:
        missing = sorted(expected - seen)
        extra = sorted(seen - expected)
        raise SystemExit(f"artifact rows differ from the requested cases: "
                         f"missing {missing}, unexpected {extra}")
    by_label = {}
    for row in doc["rows"]:
        if not row["hex"]:
            raise SystemExit(f"{row['label']} carries no bytes")
        if len(row["hex"]) % 2:
            raise SystemExit(f"{row['label']} carries an odd hex length")
        by_label[row["label"]] = row["hex"]
    # Shapes that separate the layouts the mission names, pinned by name so a
    # reader does not have to decode hex to see them. Exact matches are the
    # whole body; prefixes are the fields whose width is the point.
    exact = {
        # An empty slot and an absent slot are the same single zero byte.
        "slot_empty": "00",
        # A non-empty stack carries its two component-list counts even when both
        # are empty, so it is four bytes where an empty slot is one.
        "slot_stone_1": "01010000",
        # The carried stack trails the list with no field of its own.
        "content_one_empty_slot": "0007010000",
        # Both `set_data` fields are signed 16-bit.
        "data_cooking": "010003012c",
        "data_min_value": "007fff8000",
    }
    for label, expected_hex in exact.items():
        if by_label[label] != expected_hex:
            raise SystemExit(f"{label} is {by_label[label]}, not {expected_hex}")
    prefix = {
        # A one-count stack leads with its count, whatever the item id is.
        "slot_sword_1": "01",
        # `03` count for a sword: vanilla does not clamp on the wire; the server
        # never builds one. The artifact records the encoding, not a legality
        # claim.
        "slot_sword_3": "03",
        # A state id past 127 needs two VarInt bytes, which is the bug a
        # fixed-width state id would not have.
        "content_two_byte_state": "00ac02",
        "content_max_state": "ff" + "ffffffff07",
        # The slot index is a signed short, so `-1` is `ffff` and not slot 0.
        "slot_outside": "0001ffff",
    }
    for label, expected_prefix in prefix.items():
        if not by_label[label].startswith(expected_prefix):
            raise SystemExit(f"{label} is {by_label[label]}, which does not start with "
                             f"{expected_prefix}")
    return doc


def generate(jar):
    payload = Path(jar).read_bytes()
    digests = {
        "jar_sha1": hashlib.sha1(payload).hexdigest(),
        "jar_sha256": hashlib.sha256(payload).hexdigest(),
    }
    mappings_text = MAPPINGS.read_text()
    names = resolve_names(mappings_text)
    with pinned_runtime(Path(jar)) as (work, classpath, _inner):
        names_file = write_names(work, names)
        cases_file = write_cases(work)
        rows = work / "container-rows.tsv"
        run_probe(work, classpath, ORACLE, ORACLE_MAIN, names_file, cases_file, rows)
        measured, items = parse_rows(rows.read_text())
    out = []
    for kind, label, args in cases():
        hex_bytes = measured.get((kind, label))
        if hex_bytes is None:
            raise SystemExit(f"the probe did not encode {kind}/{label}")
        row = {"kind": kind, "label": label, "args": list(args), "hex": hex_bytes}
        out.append(row)
    doc = {
        "format": 1,
        "minecraft": MINECRAFT,
        "protocol": PROTOCOL,
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "jar_sha1": digests["jar_sha1"],
        "jar_sha256": digests["jar_sha256"],
        "mappings_sha1": hashlib.sha1(mappings_text.encode("utf-8")).hexdigest(),
        "oracle_sha256": hashlib.sha256(ORACLE.read_bytes()).hexdigest(),
        "items": items,
        "rows": out,
    }
    validate(doc)
    return artifact_bytes(doc)


def artifact_bytes(doc):
    """Deterministic serialization: the tracked file is compared byte for byte."""
    return (json.dumps(doc, indent=1, sort_keys=True) + "\n").encode("utf-8")


def verify(data, digests, fixture=None):
    """`data` is a fresh generation; `fixture` is the tracked copy."""
    doc = json.loads(data)
    validate(doc)
    # Provenance before the byte comparison: an artifact from another jar or
    # another probe is not a stale build, and saying so would hide which input
    # changed.
    if doc["jar_sha1"] != JAR_SHA1 or doc["jar_sha1"] != digests["jar_sha1"]:
        raise SystemExit("artifact was generated from a different jar")
    if doc["oracle_sha256"] != hashlib.sha256(ORACLE.read_bytes()).hexdigest():
        raise SystemExit("artifact was generated by a different probe; rerun --write")
    fixture = Path(fixture or FIXTURE)
    if not fixture.is_file():
        raise SystemExit(f"container wire oracle: {fixture} is missing; run --write")
    if fixture.read_bytes() != data:
        raise SystemExit(f"tracked artifact differs from the generator output "
                         f"({fixture}); rerun --write")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", default=str(DEFAULT_JAR),
                        help="pinned 1.21.1 server jar (default: %(default)s)")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="regenerate the tracked artifact")
    mode.add_argument("--verify", action="store_true",
                      help="re-extract from the pinned jar and compare")
    args = parser.parse_args(argv)

    if args.write:
        data = generate(Path(args.jar))
        FIXTURE.parent.mkdir(parents=True, exist_ok=True)
        FIXTURE.write_bytes(data)
        print(f"wrote {FIXTURE} ({len(data)} bytes)")
        return 0

    if not FIXTURE.is_file():
        raise SystemExit(f"container wire oracle: {FIXTURE} is missing; run --write")
    jar = Path(args.jar)
    if not jar.is_file():
        raise SystemExit(f"container wire oracle: pinned jar absent ({jar}); "
                         "set MEGU_VANILLA_SERVER_JAR or pass --jar")
    if hashlib.sha1(jar.read_bytes()).hexdigest() != JAR_SHA1:
        raise SystemExit(f"{jar} is not the pinned 1.21.1 server jar")
    data = generate(jar)
    verify(data, {"jar_sha1": json.loads(data)["jar_sha1"]})
    print(f"container wire artifact matches the pinned jar ({FIXTURE})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
