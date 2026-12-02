#!/usr/bin/env python3
"""Export the pinned 1.21.1 data-component wire vectors for protocol 767.

Every row is one `minecraft:data_component_type` id in protocol registry order,
with the bytes the pinned jar itself writes for a representative live value:

    {"id": 19, "name": "minecraft:intangible_projectile",
     "patch_hex": "0100130a00", "roundtrip_verified": true,
     "value_hex": "0a00"}

`value_hex` is `DataComponentType.streamCodec()` writing the value into a real
`RegistryFriendlyByteBuf`; `patch_hex` is the same value inside a one-entry
`DataComponentPatch.STREAM_CODEC`, whose header is `added=1`, `removed=0`, then
the type id. `roundtrip_verified` means vanilla's own decoder read those bytes
back and re-encoded them to the identical bytes.

`negative` rows are payloads vanilla's decoder refuses, which is what makes a
component payload self-delimiting: `minecraft:intangible_projectile` is the
empty compound `0a 00`, never zero bytes.

`pinned_payloads` run the repository's own hand-written table
(`proto/src/codec.rs` `VANILLA_COMPONENT_PAYLOADS`, the single source
`src/menus_and_items.rs` and `client-app/src/protocol.rs` mirror) back through
the pinned jar: `accepted` is vanilla decoding the payload, `canonical` is
vanilla re-encoding it to the same bytes. Both are properties of this jar, not
of this script.

Rows come from `tools/component-wire-oracle/ComponentWireOracle.java`, which
boots the jar's own `SharedConstants`/`Bootstrap`, loads the datapack registries
(`enchantment`, `trim_material`, `trim_pattern`, `jukebox_song`,
`banner_pattern`, ...) from the data pack the same jar ships, and then encodes
through the real codecs.

    tools/component_wire_oracle.py --write     # regenerate asset and pin
    tools/component_wire_oracle.py             # verify both match the jar

The artifact and its digest-only pin follow the local-output convention
(`assets/**/*_1211*` is not tracked); `--write` regenerates both, `--verify`
fails closed when either drifts from the pinned jar.
"""
import argparse
import hashlib
import io
import json
import re
import zipfile
from pathlib import Path

from vanilla_java import DEFAULT_JAR, JAR_SHA1, pinned_runtime, run_probe

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/component_wire_vectors_1211.json"
PIN = ROOT / "tools/component_wire_vectors.pin.json"
ORACLE = ROOT / "tools/component-wire-oracle/ComponentWireOracle.java"
ORACLE_MAIN = "dev.megu.tools.ComponentWireOracle"
# The repository's single hand-written component table. Both other owners
# mirror this one, so the cross-check reads it from here only.
PINNED_TABLE = ROOT / "proto/src/codec.rs"
PINNED_TABLE_MARKER = "const VANILLA_COMPONENT_PAYLOADS: [&str; 57] = ["
EXTRACTOR = "tools/component_wire_oracle.py"
EXTRACTOR_VERSION = 1
PROTOCOL = 767
COMPONENT_COUNT = 57

ROW_RE = re.compile(r'^"([0-9a-f]*)",\s*//\s*(\d+)\s+(\S+)$')


def artifact_bytes(doc):
    """Render the artifact with one component row per line.

    The Rust lanes read this artifact without a JSON dependency, so each array
    element stays on a single line and every value is a scalar. The rendering is
    deterministic, which is what `--verify` compares.
    """
    lines = ["{"]
    for key in ("minecraft", "protocol", "extractor", "extractor_version", "jar_sha1",
                "jar_sha256", "component_count"):
        lines.append(f'  "{key}": {json.dumps(doc[key])},')
    for section in ("components", "negative", "pinned_payloads"):
        lines.append(f'  "{section}": [')
        rows = doc[section]
        for index, row in enumerate(rows):
            body = ", ".join(f'"{name}": {json.dumps(row[name])}' for name in sorted(row))
            lines.append("    {" + body + "}" + ("," if index + 1 < len(rows) else ""))
        lines.append("  ]" + ("," if section != "pinned_payloads" else ""))
    lines.append("}")
    return ("\n".join(lines) + "\n").encode()


def pinned_payloads(path=None):
    """The `VANILLA_COMPONENT_PAYLOADS` rows: (id, name, hex)."""
    text = (PINNED_TABLE if path is None else Path(path)).read_text()
    if PINNED_TABLE_MARKER not in text:
        raise SystemExit(f"{PINNED_TABLE.name} has no {PINNED_TABLE_MARKER!r} table")
    block = text.split(PINNED_TABLE_MARKER, 1)[1].split("];", 1)[0]
    rows = []
    for line in block.splitlines():
        match = ROW_RE.match(line.strip())
        if match is None:
            continue
        hex_payload, index, name = match.groups()
        if int(index) != len(rows):
            raise SystemExit(f"{PINNED_TABLE.name} component id gap at {index}")
        rows.append((int(index), name, hex_payload))
    if len(rows) != COMPONENT_COUNT:
        raise SystemExit(f"{PINNED_TABLE.name} pins {len(rows)} payloads, expected {COMPONENT_COUNT}")
    return rows


def write_inputs(work, inner):
    """The vanilla data pack and the repo's pinned payloads, as oracle inputs.

    `RegistryDataLoader` needs a real pack root, so the datapack directories come
    straight out of the pinned jar's nested server jar instead of being
    re-typed here.
    """
    pack = work / "vanilla-data"
    with zipfile.ZipFile(io.BytesIO(inner)) as jar:
        names = [n for n in jar.namelist() if n.startswith("data/") or n == "pack.mcmeta"]
        if not any(name.endswith("/trim_pattern/sentry.json") for name in names):
            raise SystemExit("pinned jar ships no trim_pattern data; wrong jar")
        for name in names:
            target = pack / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(jar.read(name))
    payloads = work / "pinned-payloads.tsv"
    payloads.write_text("".join(f"{index}\t{hex_payload}\n"
                                for index, _name, hex_payload in pinned_payloads()))
    return pack, payloads


def encode(rows_text):
    components = []
    negative = []
    pinned = []
    for line in rows_text.splitlines():
        fields = line.split("\t")
        kind = fields[0]
        if kind == "#COMPONENT":
            if len(fields) != 7:
                raise SystemExit("invalid component row: " + line)
            index, name, value_hex, patch_hex, seed_kind, seed = fields[1:]
            if int(index) != len(components):
                raise SystemExit(f"component id gap at {index}")
            if not patch_hex.endswith(value_hex):
                raise SystemExit(f"component {index} patch does not carry its value: {patch_hex}")
            components.append({
                "id": int(index),
                "name": name,
                "value_hex": value_hex,
                "patch_hex": patch_hex,
                "roundtrip_verified": True,
                "seed_kind": seed_kind,
                "seed": seed,
            })
            continue
        if kind == "#REJECT":
            if len(fields) != 4:
                raise SystemExit("invalid reject row: " + line)
            index, name, rejected_hex = fields[1:]
            negative.append({"id": int(index), "name": name, "rejected_hex": rejected_hex,
                             "roundtrip_verified": False})
            continue
        if kind == "#PINNED":
            if len(fields) != 6:
                raise SystemExit("invalid pinned row: " + line)
            index, name, accepted, vanilla_hex, verdict = fields[1:]
            pinned.append({
                "id": int(index),
                "name": name,
                "accepted": accepted == "1",
                "canonical": verdict == "canonical",
                "vanilla_hex": vanilla_hex,
                "verdict": verdict,
            })
            continue
        raise SystemExit("unknown row kind: " + line)
    if len(components) != COMPONENT_COUNT:
        raise SystemExit(f"oracle emitted {len(components)} components, expected {COMPONENT_COUNT}")
    if not negative:
        raise SystemExit("oracle emitted no negative cases")
    if len(pinned) != COMPONENT_COUNT:
        raise SystemExit(f"oracle cross-checked {len(pinned)} pinned payloads, expected {COMPONENT_COUNT}")
    return components, negative, pinned


def generate(jar):
    """The artifact bytes, the pin manifest and the resolved jar digests."""
    payload = Path(jar).read_bytes()
    digests = {
        "jar_sha1": hashlib.sha1(payload).hexdigest(),
        "jar_sha256": hashlib.sha256(payload).hexdigest(),
    }
    with pinned_runtime(Path(jar)) as (work, classpath, inner):
        pack, payloads = write_inputs(work, inner)
        rows = work / "component-wire.tsv"
        run_probe(work, classpath, ORACLE, ORACLE_MAIN, pack, rows, payloads)
        components, negative, pinned = encode(rows.read_text())
    doc = {
        "minecraft": "1.21.1",
        "protocol": PROTOCOL,
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        **digests,
        "component_count": COMPONENT_COUNT,
        "components": components,
        "negative": negative,
        "pinned_payloads": pinned,
    }
    return artifact_bytes(doc), digests


def manifest(data, digests):
    return json.dumps({
        "artifact": "assets/component_wire_vectors_1211.json",
        "artifact_bytes": len(data),
        "artifact_sha256": hashlib.sha256(data).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": 1,
        "jar_sha1": JAR_SHA1,
        "jar_sha256": digests["jar_sha256"],
        "minecraft": "1.21.1",
        "protocol": PROTOCOL,
        "component_count": COMPONENT_COUNT,
        "note": "Digests only: the generated artifact itself is a local output that "
                ".gitignore keeps out of the index, the same as every other "
                "assets/**/*_1211* table. tools/component_wire_oracle.py --write "
                "regenerates both files from the pinned jar.",
    }, indent=2, sort_keys=True) + "\n"


def validate_document(doc):
    """Structural invariants, independent of the digests.

    `--verify` compares bytes, so a tampered artifact and pin that agree with
    each other would otherwise pass; these checks are what fail closed on a
    missing, duplicated or reordered component id.
    """
    if doc.get("protocol") != PROTOCOL:
        raise SystemExit(f"component wire oracle: protocol {doc.get('protocol')}, expected {PROTOCOL}")
    if doc.get("jar_sha1") != JAR_SHA1:
        raise SystemExit(f"component wire oracle: artifact came from jar {doc.get('jar_sha1')}")
    components = doc.get("components") or []
    if doc.get("component_count") != COMPONENT_COUNT or len(components) != COMPONENT_COUNT:
        raise SystemExit(f"component wire oracle: {len(components)} component rows, "
                         f"header {doc.get('component_count')}, expected {COMPONENT_COUNT}")
    names = set()
    for index, row in enumerate(components):
        if row.get("id") != index:
            raise SystemExit(f"component wire oracle: row {index} names id {row.get('id')}")
        name = row.get("name")
        if not name or not name.startswith("minecraft:"):
            raise SystemExit(f"component wire oracle: row {index} has no registry name")
        if name in names:
            raise SystemExit(f"component wire oracle: duplicate component {name}")
        names.add(name)
        value_hex = row.get("value_hex") or ""
        patch_hex = row.get("patch_hex") or ""
        for label, text in (("value_hex", value_hex), ("patch_hex", patch_hex)):
            if len(text) % 2 or any(c not in "0123456789abcdef" for c in text):
                raise SystemExit(f"component wire oracle: {name} {label} is not hex")
        if not patch_hex.endswith(value_hex) or not patch_hex.startswith("0100"):
            raise SystemExit(f"component wire oracle: {name} patch does not carry its value")
        if row.get("roundtrip_verified") is not True:
            raise SystemExit(f"component wire oracle: {name} is not marked round-trip verified")
    witness = components[19]
    if witness.get("name") != "minecraft:intangible_projectile":
        raise SystemExit("component wire oracle: id 19 is not minecraft:intangible_projectile")
    if witness.get("value_hex") != "0a00":
        raise SystemExit(f"component wire oracle: id 19 wire value {witness.get('value_hex')}, expected 0a00")
    negative = doc.get("negative") or []
    if not negative:
        raise SystemExit("component wire oracle: no payload is recorded as refused")
    for row in negative:
        text = row.get("rejected_hex") or ""
        if len(text) % 2 or any(c not in "0123456789abcdef" for c in text):
            raise SystemExit("component wire oracle: refused payload is not hex")
    pinned = doc.get("pinned_payloads") or []
    if len(pinned) != COMPONENT_COUNT:
        raise SystemExit(f"component wire oracle: {len(pinned)} pinned payload rows, "
                         f"expected {COMPONENT_COUNT}")
    for index, row in enumerate(pinned):
        if row.get("id") != index:
            raise SystemExit(f"component wire oracle: pinned row {index} names id {row.get('id')}")
        if row.get("accepted") and not row.get("canonical"):
            raise SystemExit(f"component wire oracle: pinned payload {index} is not canonical")
    return doc


def verify(data, digests, asset=ASSET, pin=PIN):
    """Fail closed on any drift from the pinned jar, naming the drifted file."""
    if not asset.exists():
        raise SystemExit(f"component wire oracle: {asset} is missing; run --write")
    if asset.read_bytes() != data:
        raise SystemExit(f"component wire oracle: {asset.name} differs from the pinned classes")
    if not pin.exists():
        raise SystemExit(f"component wire oracle: {pin} is missing; run --write")
    if pin.read_text() != manifest(data, digests):
        raise SystemExit(f"component wire oracle: {pin.name} differs from the pinned classes")
    validate_document(json.loads(data))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true",
                      help="regenerate the artifact and pin")
    mode.add_argument("--verify", action="store_true",
                      help="re-extract from the pinned jar and fail closed on any drift")
    args = parser.parse_args()
    data, digests = generate(args.jar)
    if args.write:
        ASSET.parent.mkdir(parents=True, exist_ok=True)
        ASSET.write_bytes(data)
        PIN.write_text(manifest(data, digests))
    else:
        verify(data, digests)
    doc = json.loads(data)
    accepted = sum(1 for row in doc["pinned_payloads"] if row["accepted"])
    canonical = sum(1 for row in doc["pinned_payloads"] if row["canonical"])
    print(f"component wire oracle: {doc['component_count']} components, "
          f"{len(doc['negative'])} negative cases, "
          f"{accepted}/{doc['component_count']} pinned payloads accepted, "
          f"{canonical} canonical "
          + ("written" if args.write else "match"))


if __name__ == "__main__":
    main()
