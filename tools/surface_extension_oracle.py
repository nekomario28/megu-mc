#!/usr/bin/env python3
"""Run the real 1.21.1 SurfaceSystem extensions against synthetic columns."""
import argparse
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from vanilla_java import DEFAULT_JAR, JAR_SHA1, pinned_runtime, run_probe  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "tools" / "surface-context-oracle" / "SurfaceExtensionOracle.java"
FIXTURE = ROOT / "evidence" / "foundation" / "surface-context" / "extensions.json"


def validate(data):
    assert set(data) == {"minecraft", "server_sha1", "inner_game_sha256",
                         "oracle_sha256", "rows", "cases"}
    assert data["minecraft"] == "1.21.1" and data["server_sha1"] == JAR_SHA1
    assert data["oracle_sha256"] == hashlib.sha256(SOURCE.read_bytes()).hexdigest()
    rows = data["cases"]
    assert len(rows) == data["rows"], (len(rows), data["rows"])
    assert len(rows) == 1125, len(rows)
    kinds = {r["kind"] for r in rows}
    assert kinds == {"badlands", "frozen_ocean"}, kinds
    biomes = {r["biome"] for r in rows}
    assert biomes == {"minecraft:eroded_badlands", "minecraft:frozen_ocean",
                      "minecraft:deep_frozen_ocean", "minecraft:plains"}, biomes
    keys = {(r["kind"], r["biome"], r["x"], r["z"], r["stone_top"], r["water_top"]) for r in rows}
    assert len(keys) == len(rows), "duplicate sample"
    states = {w[1] for r in rows for w in r["writes"]}
    assert states <= {"minecraft:stone", "minecraft:packed_ice", "minecraft:snow_block"}, states
    assert "minecraft:stone" in states and "minecraft:packed_ice" in states, states
    assert "minecraft:snow_block" in states, states
    filled = [r for r in rows if r["writes"]]
    assert len(filled) >= 100, len(filled)
    assert len(rows) - len(filled) >= 100, len(rows) - len(filled)
    for r in rows:
        ys = [w[0] for w in r["writes"]]
        assert ys == sorted(set(ys)), r
        for y, _ in r["writes"]:
            assert r["stone_top"] < y <= 320, (r, y)
    return {"rows": len(rows), "filled": len(filled),
            "writes": sum(len(r["writes"]) for r in rows), "states": sorted(states)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--check", type=Path, nargs="?", const=FIXTURE, default=FIXTURE)
    group.add_argument("--output", type=Path)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    args = parser.parse_args()
    if args.jar.exists() and hashlib.sha1(args.jar.read_bytes()).hexdigest() != JAR_SHA1:
        parser.exit(2, "not the pinned 1.21.1 server jar: %s\n" % args.jar)
    with pinned_runtime(args.jar) as (work, classpath, inner):
        out = work / "extensions.json"
        run_probe(work, classpath, SOURCE, "dev.megu.tools.SurfaceExtensionOracle", out)
        payload = json.loads(out.read_text())
    fixture = {"minecraft": "1.21.1", "server_sha1": JAR_SHA1,
               "inner_game_sha256": hashlib.sha256(inner).hexdigest(),
               "oracle_sha256": hashlib.sha256(SOURCE.read_bytes()).hexdigest(),
               "rows": payload["rows"], "cases": payload["cases"]}
    counts = validate(fixture)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(fixture, indent=2, sort_keys=True) + "\n")
        print("wrote", args.output, counts)
        return
    expected = json.loads(args.check.read_text())
    validate(expected)
    if expected != fixture:
        for key in fixture:
            if expected.get(key) != fixture.get(key):
                print("fixture mismatch:", key, file=sys.stderr)
        raise SystemExit(1)
    print("surface extension oracle: %d rows (%d filled, %d writes) match the pinned classes"
          % (counts["rows"], counts["filled"], counts["writes"]))


if __name__ == "__main__":
    main()
