#!/usr/bin/env python3
"""Export the pinned 1.21.1 map-colour facts the server's `MapItem.update` and the client's map
texture both need, from the vanilla server jar.

Output: `assets/map_colors_1211.json`

    palette_slots    64        `MapColor.MATERIAL_COLORS.length`
    material_rgb     64        raw `MapColor` colour per id, `null` for ids 62/63
    brightness       4         `(name, packed slot, modifier)` in slot order
    shaded_rgba      256       `MapColor.getColorFromPackedId(packed)` — the byte `MapItem`
                               stores, turned into the client's RGBA pixel
    water            1         the `MapColor.WATER` id the water-brightness branch compares
    state_colors     26 684    `BlockState.getMapColor(level, pos)` id per **protocol** state id

`state_colors` is indexed exactly like `assets/block_state_facts_1211.bin`: rows come out of the
oracle keyed by the game's own state text, and `block_predicate_oracle.wire_states` translates
them onto the protocol ids, so a renamed property fails the export instead of shifting the table.

The oracle also samples every state through a second `BlockGetter` and refuses the run when any
answer depends on the level, which is what makes a single per-state column correct here.

Rows come from `tools/map-colors-oracle/MapColorsOracle.java`. Its anchors pin the palette, the
brightness slots and the water id, so a drifted obfuscated name fails the export instead of
writing a plausible table.
"""
import argparse
import json
from pathlib import Path
import sys

from block_predicate_oracle import native_key, wire_states
from vanilla_java import DEFAULT_JAR, JAR_SHA1, pinned_runtime, run_probe

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/map_colors_1211.json"
BLOCKS = ROOT / "assets/blocks_1211.json"
ORACLE = ROOT / "tools/map-colors-oracle/MapColorsOracle.java"
MAIN = "dev.megu.tools.MapColorsOracle"
FORMAT = 1
EXTRACTOR_VERSION = 1
PALETTE_SLOTS = 64
PACKED_SLOTS = 256
BRIGHTNESS_SLOTS = 4


def shade(material, modifier):
    """`MapColor.calculateRGBColor`: the ABGR word `NativeImage.setPixelABGR` consumes.

    `MapColor.NONE` (id 0, colour 0) short-circuits to 0, i.e. a fully transparent pixel; no
    other material colour is 0, so the colour is the identity the short-circuit keys on.
    """
    if material == 0:
        return 0
    r = (material >> 16 & 0xFF) * modifier // 255
    g = (material >> 8 & 0xFF) * modifier // 255
    b = (material & 0xFF) * modifier // 255
    return (0xFF000000 | b << 16 | g << 8 | r) & 0xFFFFFFFF


def parse(rows):
    """Probe rows -> the four tables. Every row shape is validated, never guessed."""
    material = [None] * PALETTE_SLOTS
    brightness = [None] * BRIGHTNESS_SLOTS
    shaded = [None] * PACKED_SLOTS
    states = {}
    water = None
    for row in rows.splitlines():
        fields = row.split("\t")
        kind = fields[0]
        if kind == "MATERIAL" and len(fields) == 3:
            ident, colour = int(fields[1]), int(fields[2])
            if not 0 <= ident < PALETTE_SLOTS or material[ident] is not None:
                raise ValueError("invalid material row: " + row)
            material[ident] = colour
        elif kind == "BRIGHTNESS" and len(fields) == 4:
            name, slot, modifier = fields[1], int(fields[2]), int(fields[3])
            if not 0 <= slot < BRIGHTNESS_SLOTS or brightness[slot] is not None or not 0 < modifier <= 255:
                raise ValueError("invalid brightness row: " + row)
            brightness[slot] = {"name": name, "slot": slot, "modifier": modifier}
        elif kind == "PACKED" and len(fields) == 3:
            packed, rgba = int(fields[1]), int(fields[2]) & 0xFFFFFFFF
            if not 0 <= packed < PACKED_SLOTS or shaded[packed] is not None:
                raise ValueError("invalid packed row: " + row)
            shaded[packed] = rgba
        elif kind == "WATER" and len(fields) == 2:
            if water is not None:
                raise ValueError("duplicate water row: " + row)
            water = int(fields[1])
        elif kind == "STATE" and len(fields) == 3:
            ident, text = int(fields[1]), fields[2]
            key = native_key(text)
            if key in states:
                raise ValueError("duplicate native state: " + text)
            states[key] = ident
        else:
            raise ValueError("invalid oracle row: " + row)
    if any(entry is None for entry in material[:62]) or any(
            entry is not None for entry in material[62:]):
        raise ValueError("palette ids must be exactly 0..61")
    if material[0] != 0:
        raise ValueError("MapColor id 0 must be NONE with colour 0")
    if any(entry is None for entry in brightness) or any(entry is None for entry in shaded):
        raise ValueError("brightness or packed table is incomplete")
    if water is None or not 0 < water < 62:
        raise ValueError("water id missing")
    # `calculateRGBColor` short-circuits NONE to a fully transparent word.
    if any(shaded[slot] != 0 for slot in range(BRIGHTNESS_SLOTS)):
        raise ValueError("MapColor id 0 must shade to a transparent pixel")
    for ident in range(1, 62):
        for entry in brightness:
            want = shade(material[ident], entry["modifier"])
            got = shaded[ident << 2 | entry["slot"]]
            if got != want:
                raise ValueError(
                    f"packed colour {ident << 2 | entry['slot']} is {got:#010x}, "
                    f"calculateRGBColor says {want:#010x}")
    if shaded[0] != 0:
        raise ValueError("packed 0 must be fully transparent")
    if not states:
        raise ValueError("no states")
    return material, brightness, shaded, water, states


def state_colors(states, blocks):
    """Per protocol state id, in id order. A missing name or property fails the export."""
    out = []
    for state, key in wire_states(blocks):
        if state != len(out):
            raise ValueError(f"wire state {state} is out of order")
        try:
            out.append(states.pop(key))
        except KeyError:
            raise ValueError(f"wire state {state} {key} has no native row") from None
    if states:
        raise ValueError(f"{len(states)} native states have no wire id")
    return out


def build(rows, blocks):
    material, brightness, shaded, water, states = parse(rows)
    colors = state_colors(states, blocks)
    return {
        "format": FORMAT,
        "extractor_version": EXTRACTOR_VERSION,
        "generated_by": "tools/map_colors_from_jar.py",
        "about": (
            "MapColor palette, brightness modifiers, getColorFromPackedId output and "
            "BlockState.getMapColor per protocol state id, read out of the pinned 1.21.1 "
            "server jar by tools/map-colors-oracle/MapColorsOracle.java"),
        "jar_sha1": JAR_SHA1,
        "palette_slots": PALETTE_SLOTS,
        "material_rgb": material,
        "brightness": brightness,
        "shaded_rgba": shaded,
        "water": water,
        "state_colors": colors,
    }


def body(payload):
    return (json.dumps(payload, sort_keys=False, separators=(",", ":")) + "\n").encode()


BRIGHTNESS_ROWS = [
    ("LOW", 0, 180),
    ("NORMAL", 1, 220),
    ("HIGH", 2, 255),
    ("LOWEST", 3, 135),
]


def self_test_rows():
    material = [0] + [(i * 0x010101) & 0xFFFFFF for i in range(1, 62)]
    rows = [f"MATERIAL\t{i}\t{colour}" for i, colour in enumerate(material)]
    rows += [f"BRIGHTNESS\t{name}\t{slot}\t{modifier}" for name, slot, modifier in BRIGHTNESS_ROWS]
    for ident in range(62):
        for _name, slot, modifier in BRIGHTNESS_ROWS:
            packed = ident << 2 | slot
            rows.append(f"PACKED\t{packed}\t{shade(material[ident], modifier)}")
    for ident in (62, 63):
        for _name, slot, _modifier in BRIGHTNESS_ROWS:
            rows.append(f"PACKED\t{ident << 2 | slot}\t0")
    rows += ["WATER\t12", "STATE\t1\tBlock{minecraft:air}"]
    return "\n".join(rows)


def self_test():
    """The encoder must accept the shape the oracle writes and reject every drifted table."""
    material, brightness, _, water, states = parse(self_test_rows())
    assert material[61] == (61 * 0x010101) & 0xFFFFFF
    assert [entry["name"] for entry in brightness] == ["LOW", "NORMAL", "HIGH", "LOWEST"]
    assert water == 12
    assert states == {("air", ()): 1}
    good = self_test_rows()
    for broken in (
        good.replace("WATER\t12", "WATER\t0"),
        good.replace("MATERIAL\t61\t", "MATERIAL\t63\t"),
        good.replace("BRIGHTNESS\tLOW\t0\t180", "BRIGHTNESS\tLOW\t1\t180"),
        good.replace("STATE\t1\tBlock{minecraft:air}", "STATE\tnine\tx"),
        good.replace("PACKED\t0\t0", "PACKED\t0\t4"),
        good.replace("PACKED\t5\t", "PACKED\t5\t1"),
    ):
        try:
            parse(broken)
        except ValueError:
            continue
        raise SystemExit("self-test: broken table accepted\n" + broken)
    print("map colour export: self-test ok")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    with pinned_runtime(args.jar) as (work, classpath, _):
        output = work / "map-colors.tsv"
        run_probe(work, classpath, ORACLE, MAIN, output)
        payload = build(output.read_text(), json.loads(BLOCKS.read_text()))
    data = body(payload)
    if args.write:
        ASSET.write_bytes(data)
    elif not ASSET.is_file() or ASSET.read_bytes() != data:
        raise SystemExit(f"{ASSET.name} differs from the pinned classes")
    print(f"map colour export: {len(payload['state_colors'])} states, "
          f"{len(payload['material_rgb'])} material slots "
          + ("written" if args.write else "match"))


if __name__ == "__main__":
    sys.exit(main())
