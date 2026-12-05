#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 entity-metadata wire vectors, recorded from vanilla's own codecs.

`set_entity_data` is the packet a byte-level test cannot fake: nothing on the
wire names the field, the client resolves both the index and the serializer
against a per-class table it built at load time, and a payload written under
the wrong serializer misparses every following byte of the body. The vector
table below therefore pins, per `EntityDataSerializers` id, a payload that the
pinned server jar decodes with the serializer's own `codec()` and re-encodes to
exactly the same bytes. Bytes vanilla re-encodes differently, or refuses, are
recorded as `noncanonical`/`refused` and make this generator fail closed.

`tools/entity-metadata-oracle/EntityMetadataOracle.java` is the probe. It boots
the jar's `Bootstrap` pipeline, reads the `0..=30` registration table out of
`EntityDataSerializers.SERIALIZERS`, encodes real `Holder.Reference` values for
the built-in variant registries (the one place a serializer layout is an offset
rather than a primitive), and cross-checks the vector table. Obfuscated names
are resolved from Mojang's official 1.21.1 mappings at run time, so a different
jar or a different mapping file fails closed instead of reading the wrong
member.

Rows the artifact carries:

  header      minecraft version and protocol the vectors belong to
  serializers the `0..=30` id -> serializer codec table
  vectors     one row per pinned payload: bytes, canonicality, vanilla's own
              rendering of the decoded value
  refused     payloads vanilla's decoder refuses, so a layout cannot truncate
  holders     registry id -> bytes for `cat_variant`/`frog_variant` references
  shape       the `holder` (id + 1) versus `holderRegistry` (bare id) witness for
              the two variant registries only a datapack layer fills

The artifact is tracked (`evidence/wire/entity_metadata_1211.json`) because it
is the reference the Rust byte tests compare production encoders against;
`--verify` re-extracts it from the pinned jar and byte-compares.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from vanilla_java import DEFAULT_JAR, JAR_SHA1, pinned_runtime, run_probe  # noqa: E402

EXTRACTOR = "tools/entity_metadata_oracle.py"
EXTRACTOR_VERSION = 1
ORACLE = ROOT / "tools/entity-metadata-oracle/EntityMetadataOracle.java"
ORACLE_MAIN = "dev.megu.tools.EntityMetadataOracle"
FIXTURE = ROOT / "evidence/wire/entity_metadata_1211.json"
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS", str(Path.home() / ".cache/megu-work/mc121/server.txt")))
MAPPINGS_SHA1 = "03f8985492bda0afc0898465341eb0acef35f570"
MINECRAFT = "1.21.1"
PROTOCOL = 767
SERIALIZER_COUNT = 31

# ---------------------------------------------------------------------------
# Official 1.21.1 names -> the members the probe needs.
#
# Only official names appear here. The obfuscated spellings live in Mojang's
# mapping file, so this table says what the probe reads, never how the jar
# happens to spell it.
# ---------------------------------------------------------------------------

CLASS_KEYS = {
    "shared_constants": "net.minecraft.SharedConstants",
    "bootstrap": "net.minecraft.server.Bootstrap",
    "serializers": "net.minecraft.network.syncher.EntityDataSerializers",
    "serializer": "net.minecraft.network.syncher.EntityDataSerializer",
    "builtin_registries": "net.minecraft.core.registries.BuiltInRegistries",
    "registry": "net.minecraft.core.Registry",
    "registry_access": "net.minecraft.core.RegistryAccess",
    "friendly_buf": "net.minecraft.network.RegistryFriendlyByteBuf",
    "stream_codec": "net.minecraft.network.codec.StreamCodec",
    "resource_location": "net.minecraft.resources.ResourceLocation",
}

# key -> (owner class, member name, parameter list as the mappings spell it)
MEMBER_KEYS = {
    "try_detect_version": ("net.minecraft.SharedConstants", "tryDetectVersion", ""),
    "boot_strap": ("net.minecraft.server.Bootstrap", "bootStrap", ""),
    "from_registry_of_registries": (
        "net.minecraft.core.RegistryAccess", "fromRegistryOfRegistries",
        "net.minecraft.core.Registry"),
    "serializers_map": ("net.minecraft.network.syncher.EntityDataSerializers",
                        "SERIALIZERS", ""),
    "codec": ("net.minecraft.network.syncher.EntityDataSerializer", "codec", ""),
    "builtin_registry_root": ("net.minecraft.core.registries.BuiltInRegistries",
                              "REGISTRY", ""),
    "registry_cat_variant": ("net.minecraft.core.registries.BuiltInRegistries",
                             "CAT_VARIANT", ""),
    "registry_frog_variant": ("net.minecraft.core.registries.BuiltInRegistries",
                              "FROG_VARIANT", ""),
    "get_holder_by_location": ("net.minecraft.core.Registry", "getHolder",
                               "net.minecraft.resources.ResourceLocation"),
    "get_value_by_location": ("net.minecraft.core.Registry", "get",
                              "net.minecraft.resources.ResourceLocation"),
    "get_id": ("net.minecraft.core.Registry", "getId", "java.lang.Object"),
    "key_set": ("net.minecraft.core.Registry", "keySet", ""),
}


def pack_position(x, y, z):
    """`BlockPos.asLong`: x and z take 26 bits, y takes 12."""
    return (((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF))


def be_f32(*values):
    import struct
    return b"".join(struct.pack(">f", value) for value in values)


def varint(value):
    """`FriendlyByteBuf.writeVarLong` for a non-negative value."""
    out = bytearray()
    while True:
        bits = value & 0x7F
        value >>= 7
        if value:
            out.append(bits | 0x80)
        else:
            out.append(bits)
            return bytes(out)


# The component payload every text-component vector shares: `"megu"` as
# anonymous network NBT, i.e. a bare `TAG_String`. This is vanilla's canonical
# spelling of a plain-text component — the jar re-encodes the equivalent
# `{"text":"megu"}` compound as exactly these six bytes, and it is the same form
# `nbt_string` gives the server's custom-name writer.
TEXT_COMPONENT = bytes.fromhex("0800046d656775")
UUID_16 = bytes(range(1, 17))


def cases():
    """Every pinned payload: `(serializer id, label, bytes)`.

    A label is the contract the Rust byte tests match on. The bytes are the
    reference the probe proves vanilla itself writes; the Rust encoder must
    reproduce them for the value the label names.
    """
    rows = [
        (0, "byte_0x8a", b"\x8a"),
        (1, "int_300", varint(300)),
        (2, "long_2pow32", varint(1 << 32)),
        (3, "float_1.5", be_f32(1.5)),
        (4, "string_megu", varint(4) + b"megu"),
        (5, "component_text_megu", TEXT_COMPONENT),
        (6, "optional_component_absent", b"\x00"),
        (6, "optional_component_text_megu", b"\x01" + TEXT_COMPONENT),
        (7, "item_stack_empty", b"\x00"),
        (8, "boolean_true", b"\x01"),
        (9, "rotations_1.5_2.5_3", be_f32(1.5, 2.5, 3.0)),
        (10, "block_pos_1_64_-2", pack_position(1, 64, -2).to_bytes(8, "big")),
        (11, "optional_block_pos_absent", b"\x00"),
        (11, "optional_block_pos_1_64_-2",
         b"\x01" + pack_position(1, 64, -2).to_bytes(8, "big")),
        (12, "direction_3", varint(3)),
        (13, "optional_uuid_absent", b"\x00"),
        (13, "optional_uuid_1_to_16", b"\x01" + UUID_16),
        (14, "block_state_5", varint(5)),
        (15, "optional_block_state_0", varint(0)),
        (15, "optional_block_state_5", varint(5)),
        (16, "compound_tag_empty", bytes.fromhex("0a00")),
        (17, "particle_angry_villager", varint(0)),
        (18, "particles_empty", varint(0)),
        (18, "particles_one_angry_villager", varint(1) + varint(0)),
        (19, "villager_data_0_0_1", varint(0) + varint(0) + varint(1)),
        (20, "optional_unsigned_int_absent", varint(0)),
        (20, "optional_unsigned_int_5", varint(6)),
        (21, "pose_2", varint(2)),
        (22, "cat_variant_5", varint(5)),
        (24, "frog_variant_2", varint(2)),
        (25, "optional_global_pos_absent", b"\x00"),
        (27, "sniffer_state_3", varint(3)),
        (28, "armadillo_state_2", varint(2)),
        (29, "vector3_1_2_3", be_f32(1.0, 2.0, 3.0)),
        (30, "quaternion_1_2_3_4", be_f32(1.0, 2.0, 3.0, 4.0)),
    ]
    return [(index, label, payload.hex()) for index, label, payload in rows]


def refusals():
    """Payloads vanilla must refuse, so a layout cannot silently truncate."""
    return [
        (1, "int_empty", ""),
        (2, "long_empty", ""),
        (3, "float_three_bytes", "3fc000"),
        (5, "component_empty", ""),
        (9, "rotations_one_float", be_f32(1.5).hex()),
        (13, "optional_uuid_two_bytes", "0102"),
        (14, "block_state_empty", ""),
        (21, "pose_empty", ""),
    ]


def resolve_names(mappings_text):
    """The probe's name table, resolved from the official mappings.

    Returns `(names, official_by_obf)`: the probe's properties and the reverse
    map used to translate the obfuscated class names vanilla's own renderings
    mention into the classes they are.
    """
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
        # Method rows carry a `bytecode:source` line prefix; field rows do not.
        match = re.match(r"^\d+:\d+:", left)
        if match:
            left = left[match.end():]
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
    owners = {}
    for official, obf in classes.items():
        owners.setdefault(obf, []).append(official.rsplit(".", 1)[-1])
    # Only obfuscated names with exactly one owner are translated: a name shared
    # by two classes would be translated to whichever came first, which reads as
    # a fact and is not one.
    official_by_obf = {obf: names[0] for obf, names in owners.items() if len(names) == 1}
    return resolved, official_by_obf, member_names(mappings_text)


def member_names(mappings_text):
    """`(official class, obfuscated member) -> official member`, unique owners only."""
    owners = {}
    current = None
    for line in mappings_text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        if not line.startswith(" "):
            current = line.partition(" -> ")[0].strip() if " -> " in line else None
            continue
        if current is None or " -> " not in line:
            continue
        left, _, right = line.strip().partition(" -> ")
        match = re.match(r"^\d+:\d+:", left)
        if match:
            left = left[match.end():]
        if "(" in left:
            # Only fields: a method shares its obfuscated name with every
            # overload, and the constant names this resolves are field names.
            continue
        name = left.rsplit(" ", 1)[-1].strip()
        owners.setdefault((current, right.strip()), []).append(name)
    return {key: names[0] for key, names in owners.items() if len(names) == 1}


TOKEN = re.compile(r"[A-Za-z_$][A-Za-z0-9_$]*")


def official_rendering(text, official_by_obf):
    """Translate the obfuscated class names in a vanilla rendering.

    Vanilla renders a value with `toString`, which names the obfuscated class:
    `ke` is the rotations payload, `jd{x=1, y=64, z=-2}` a block position. The
    artifact is read by people, so the names are translated; the mapping is the
    same file the probe read, and an unknown token is left alone.
    """
    def translate(match):
        token = match.group(0)
        if len(token) < 2:
            # Single-letter obfuscated names collide with record component names
            # (`jd{x=1, y=64, z=-2}`).
            return token
        if match.start() > 0 and text[match.start() - 1] == ":":
            # The tail of a resource location is data, not a class (`air` is also
            # the obfuscated name of an unrelated packet class).
            return token
        return official_by_obf.get(token, token)

    return TOKEN.sub(translate, text)


def write_names(work, names):
    target = work / "names.properties"
    target.write_text("".join(f"{key}={value}\n" for key, value in sorted(names.items())))
    return target


def write_vectors(work):
    vectors = work / "vectors.tsv"
    rows = list(cases()) + list(refusals())
    vectors.write_text("".join(f"{index}\t{label}\t{payload}\n"
                               for index, label, payload in rows))
    return vectors


def parse_rows(rows_text):
    serializers = []
    vectors = []
    refused = []
    holders = {}
    shape = []
    header = None
    count = None
    for line in rows_text.splitlines():
        if not line.strip():
            continue
        fields = line.split("\t")
        kind = fields[0]
        if kind == "#HEADER":
            header = {"minecraft": fields[1], "protocol": int(fields[2])}
        elif kind == "#SERIALIZER":
            serializers.append({"id": int(fields[1]), "codec": fields[2], "name": fields[3]})
        elif kind == "#SERIALIZERS_COUNT":
            count = int(fields[1])
        elif kind == "#PAYLOAD":
            vectors.append({
                "id": int(fields[1]),
                "label": fields[2],
                "payload_hex": fields[3],
                "canonical": fields[4] == "1",
                "vanilla_hex": fields[5],
                "decoded": fields[6],
            })
        elif kind == "#REFUSE":
            refused.append({"id": int(fields[1]), "label": fields[2], "payload_hex": fields[3],
                            "error": fields[4]})
        elif kind == "#HOLDER":
            holders.setdefault(fields[1], []).append(
                {"id": int(fields[2]), "hex": fields[3], "name": fields[4]})
        elif kind == "#SHAPE":
            shape.append({"id": int(fields[1]), "probe": fields[2], "outcome": fields[3]})
        else:
            raise SystemExit("unknown oracle row kind: " + kind)
    return header, serializers, count, vectors, refused, holders, shape


def validate(doc):
    """Every invariant the artifact must satisfy, checked without the jar."""
    if doc.get("minecraft") != MINECRAFT or doc.get("protocol") != PROTOCOL:
        raise SystemExit("artifact is not 1.21.1 protocol 767")
    if doc.get("serializer_count") != SERIALIZER_COUNT:
        raise SystemExit(f"artifact records {doc.get('serializer_count')} serializers, "
                         f"expected {SERIALIZER_COUNT}")
    ids = [row["id"] for row in doc["serializers"]]
    if ids != list(range(SERIALIZER_COUNT)):
        raise SystemExit("serializer ids are not 0..=30 in order")
    if len({row["codec"] for row in doc["serializers"]}) < 2:
        raise SystemExit("every serializer shares one codec; the probe read nothing")
    names = [row["name"] for row in doc["serializers"]]
    if len(set(names)) != len(names) or not all(names):
        raise SystemExit("serializer constant names are missing or duplicated")
    expected = {(index, label): payload for index, label, payload in cases()}
    seen = set()
    for row in doc["vectors"]:
        key = (row["id"], row["label"])
        if key not in expected:
            raise SystemExit(f"vector {key} is not a requested case")
        if key in seen:
            raise SystemExit(f"vector {key} is duplicated")
        seen.add(key)
        if row["payload_hex"] != expected[key]:
            raise SystemExit(f"vector {key} bytes differ from the requested payload")
        if not row["canonical"]:
            raise SystemExit(f"vector {key} is not canonical: vanilla rewrote it as "
                             f"{row['vanilla_hex']}")
        if row["vanilla_hex"] != row["payload_hex"]:
            raise SystemExit(f"vector {key} re-encoded to {row['vanilla_hex']}")
        if not row["decoded"]:
            raise SystemExit(f"vector {key} has no decoded value")
    missing = set(expected) - seen
    if missing:
        raise SystemExit(f"artifact is missing vectors: {sorted(missing)}")
    refused = {(row["id"], row["label"]) for row in doc["refused"]}
    for index, label, _payload in refusals():
        if (index, label) not in refused:
            raise SystemExit(f"payload {index}/{label} was accepted; the layout is not "
                             "self-delimiting")
    for registry in ("cat_variant", "frog_variant"):
        rows = doc["holders"].get(registry) or []
        if not rows:
            raise SystemExit(f"no {registry} holder rows")
        ids = [row["id"] for row in rows]
        if ids != list(range(len(rows))):
            raise SystemExit(f"{registry} holder ids are not contiguous")
        for row in rows:
            if row["hex"] != varint(row["id"]).hex():
                raise SystemExit(f"{registry} id {row['id']} encodes as {row['hex']}, so the "
                                 "codec is not the bare registry id")
    for entry in doc["shape"]:
        if entry["id"] not in (22, 23, 24, 26):
            raise SystemExit(f"shape witness names serializer {entry['id']}")
    if not doc.get("oracle_sha256") or not doc.get("mappings_sha1"):
        raise SystemExit("artifact has no oracle/mapping provenance")


def generate(jar):
    """Run the probe against the pinned jar and return the artifact document."""
    payload = Path(jar).read_bytes()
    digests = {
        "jar_sha1": hashlib.sha1(payload).hexdigest(),
        "jar_sha256": hashlib.sha256(payload).hexdigest(),
    }
    mappings_text = MAPPINGS.read_text()
    names, official_by_obf, member_by_obf = resolve_names(mappings_text)
    with pinned_runtime(Path(jar)) as (work, classpath, _inner):
        names_file = write_names(work, names)
        vectors = write_vectors(work)
        rows = work / "entity-metadata-rows.tsv"
        run_probe(work, classpath, ORACLE, ORACLE_MAIN, names_file, vectors, rows)
        header, serializers, count, vector_rows, refused, holders, shape = parse_rows(
            rows.read_text())
    # Vanilla's own renderings name obfuscated classes; translate them so the
    # artifact reads as the types it is about.
    for row in vector_rows:
        row["decoded"] = official_rendering(row["decoded"], official_by_obf)
    for entry in shape:
        entry["outcome"] = official_rendering(entry["outcome"], official_by_obf)
    serializers_class = CLASS_KEYS["serializers"]
    for row in serializers:
        official = member_by_obf.get((serializers_class, row["name"]))
        if official is None:
            raise SystemExit(f"serializer {row['id']} constant {row['name']} has no official name")
        row["name"] = official
    doc = {
        "format": 1,
        "minecraft": header["minecraft"],
        "protocol": header["protocol"],
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "jar_sha1": digests["jar_sha1"],
        "jar_sha256": digests["jar_sha256"],
        "mappings_sha1": hashlib.sha1(mappings_text.encode("utf-8")).hexdigest(),
        "oracle_sha256": hashlib.sha256(ORACLE.read_bytes()).hexdigest(),
        "serializer_count": count,
        "serializers": serializers,
        "vectors": vector_rows,
        "refused": refused,
        "holders": holders,
        "shape": shape,
    }
    validate(doc)
    return artifact_bytes(doc), digests


def artifact_bytes(doc):
    return (json.dumps(doc, indent=2, sort_keys=True) + "\n").encode("utf-8")


def verify(data, digests, fixture=FIXTURE):
    doc = json.loads(data)
    validate(doc)
    if doc["jar_sha1"] != digests["jar_sha1"] or doc["jar_sha256"] != digests["jar_sha256"]:
        raise SystemExit("artifact was generated from a different jar")
    if doc["mappings_sha1"] != MAPPINGS_SHA1 and MAPPINGS.is_file():
        raise SystemExit(f"{MAPPINGS} is not the pinned 1.21.1 mappings")
    if doc["oracle_sha256"] != hashlib.sha256(ORACLE.read_bytes()).hexdigest():
        raise SystemExit("artifact was generated by a different probe; rerun --write")
    if not fixture.is_file():
        raise SystemExit(f"artifact missing ({fixture})")
    if fixture.read_bytes() != data:
        raise SystemExit("tracked artifact differs from the generator output")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", default=str(DEFAULT_JAR),
                        help="pinned 1.21.1 server jar (default: %(default)s)")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true",
                      help="regenerate the tracked artifact")
    mode.add_argument("--verify", action="store_true",
                      help="re-extract from the pinned jar and compare")
    args = parser.parse_args(argv)

    if args.write:
        data, digests = generate(Path(args.jar))
        FIXTURE.parent.mkdir(parents=True, exist_ok=True)
        FIXTURE.write_bytes(data)
        print(f"wrote {FIXTURE} ({len(data)} bytes, jar sha1 {digests['jar_sha1']})")
        return 0

    if not FIXTURE.is_file():
        raise SystemExit(f"entity metadata oracle: {FIXTURE} is missing; run --write")
    jar = Path(args.jar)
    if not jar.is_file():
        raise SystemExit(f"entity metadata oracle: pinned jar absent ({jar}); "
                         "set MEGU_VANILLA_SERVER_JAR or pass --jar")
    if hashlib.sha1(jar.read_bytes()).hexdigest() != JAR_SHA1:
        raise SystemExit(f"{jar} is not the pinned 1.21.1 server jar")
    data, digests = generate(jar)
    verify(data, digests)
    print(f"verified {FIXTURE} against the pinned jar")
    return 0


if __name__ == "__main__":
    sys.exit(main())
