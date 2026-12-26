#!/usr/bin/env python3
"""Extract every Vanilla 1.21.1 entity model layer from the client jar.

`LayerDefinitions.createRoots()` is the single static Java method in Vanilla
1.21.1 that declares every entity model (213 `ModelLayerLocation` entries,
including `minecraft:sheep#main` and `minecraft:sheep#fur`). This script
compiles and runs `ExtractEntityModels.java` against the pinned client jar,
resolving obfuscated names through the official ProGuard mappings, and writes
the canonical sorted JSON catalog:

    assets/entity_models_1211.json

plus its tracked digest pin:

    tools/vanilla_data/entity_models.pin.json

The generated asset is gitignored by `/assets/**/*_1211*`, matching every other
local vanilla data table.

    extract_entity_models.py --write
    extract_entity_models.py --verify
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
HERE = Path(__file__).resolve().parent
JAVA_SOURCE = HERE / "ExtractEntityModels.java"
ASSET = ROOT / "assets" / "entity_models_1211.json"
PIN = HERE / "entity_models.pin.json"

MINECRAFT = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"
MAPPINGS_SHA256 = "140c47931cccc8fc9e4c22d7603e2d714d1a953a146f51ea7397d95c955536ec"
EXTRACTOR = "tools/vanilla_data/extract_entity_models.py"
EXTRACTOR_VERSION = 1
MIN_LAYERS = 200

JAR_CANDIDATES = (
    "/data/mcaudit/1.21.1.jar",
    "~/.minecraft/versions/1.21.1/1.21.1.jar",
    "~/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar",
)
MAPPINGS_CANDIDATES = (
    "/data/mcaudit/client.txt",
    "~/.minecraft/megu-runtime/client-mappings-1.21.1.txt",
    "/data/mcaudit/client-mappings-1.21.1.txt",
    "/data/tmp/client.txt",
    "/data/tmp/mc-vanilla/client.txt",
)
LIBRARY_CANDIDATES = (
    "~/.minecraft/libraries",
    "~/.var/app/com.mojang.Minecraft/.minecraft/libraries",
)


def expand(path: str | Path) -> Path:
    return Path(os.path.expanduser(str(path)))


def first_existing(candidates, override=None) -> Path:
    if override:
        path = expand(override)
        if not path.is_file():
            raise SystemExit(f"input does not exist: {path}")
        return path
    for candidate in candidates:
        path = expand(candidate)
        if path.exists():
            return path
    raise SystemExit("none of these inputs exist:\n  " + "\n  ".join(candidates))


def jar_libraries(root: Path) -> list[Path]:
    if not root.is_dir():
        raise SystemExit(f"library directory does not exist: {root}")
    return sorted(path for path in root.rglob("*.jar") if path.is_file())


def extract_unsigned_client_tree(jar: Path, dest: Path) -> None:
    """Extract the client jar tree so signed/unsigned default-package clashes vanish.

    The client jar is signed, while library jars carry unsigned module-info
    classes in the default package. Running from an extracted directory keeps
    every class unsigned without modifying the input jar. Resources (`version.json`,
    `assets/minecraft/lang/en_us.json` used by the game bootstrap) are extracted too.
    """
    dest.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(jar) as archive:
        for info in archive.infolist():
            name = info.filename
            if info.is_dir() or name.startswith("META-INF/"):
                continue
            target = (dest / name).resolve()
            if dest.resolve() not in target.parents:
                raise SystemExit(f"refusing archive path outside extraction root: {name}")
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(archive.read(info))


def run_extractor(jar: Path, mappings: Path, libraries: Path, out_path: Path) -> None:
    if shutil.which("javac") is None or shutil.which("java") is None:
        raise SystemExit("a JDK (java + javac) is required to run ExtractEntityModels.java")
    libs = jar_libraries(libraries)
    if not libs:
        raise SystemExit(f"no jars found under {libraries}")
    with tempfile.TemporaryDirectory(prefix="megu-entity-models-") as tmp_name:
        tmp = Path(tmp_name)
        client_dir = tmp / "client"
        extract_unsigned_client_tree(jar, client_dir)
        classpath = os.pathsep.join([str(client_dir), *map(str, libs)])
        classes = tmp / "classes"
        classes.mkdir()
        subprocess.run(
            ["javac", "-proc:none", "-cp", classpath, "-d", str(classes), str(JAVA_SOURCE)],
            check=True,
            timeout=120,
            capture_output=True,
            text=True,
        )
        proc = subprocess.run(
            [
                "java",
                "-Xmx1024m",
                "-cp",
                os.pathsep.join([str(classes), classpath]),
                "ExtractEntityModels",
                str(mappings),
                str(out_path),
            ],
            check=False,
            timeout=300,
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            sys.stderr.write(proc.stdout)
            sys.stderr.write(proc.stderr)
            raise SystemExit(f"ExtractEntityModels failed with exit code {proc.returncode}")


def validate_document(doc: dict) -> None:
    layers = doc.get("layers")
    if not isinstance(layers, dict):
        raise ValueError("catalog has no layers object")
    if len(layers) < MIN_LAYERS:
        raise ValueError(f"only {len(layers)} model layers extracted (expected >= {MIN_LAYERS})")

    def check_part(part: object, where: str) -> None:
        if not isinstance(part, dict):
            raise ValueError(f"{where}: part is not an object")
        pose = part.get("pose")
        if not (isinstance(pose, list) and len(pose) == 6 and all(isinstance(v, (int, float)) for v in pose)):
            raise ValueError(f"{where}: invalid pose {pose!r}")
        cubes = part.get("cubes")
        if not isinstance(cubes, list):
            raise ValueError(f"{where}: cubes is not a list")
        for index, cube in enumerate(cubes):
            cw = f"{where}/cube[{index}]"
            if not isinstance(cube, dict):
                raise ValueError(f"{cw}: cube is not an object")
            for key in ("u", "v", "visible_faces"):
                if not isinstance(cube.get(key), int):
                    raise ValueError(f"{cw}: {key} is not an integer")
            if cube["visible_faces"] < 0 or cube["visible_faces"] > 0x3F:
                raise ValueError(f"{cw}: visible_faces out of range")
            for key in ("orig", "dim", "grow"):
                value = cube.get(key)
                if not (isinstance(value, list) and len(value) == 3
                        and all(isinstance(v, (int, float)) for v in value)):
                    raise ValueError(f"{cw}: invalid {key}")
            tex_scale = cube.get("tex_scale")
            if not (isinstance(tex_scale, list) and len(tex_scale) == 2
                    and all(isinstance(v, (int, float)) for v in tex_scale)):
                raise ValueError(f"{cw}: invalid tex_scale")
            if not isinstance(cube.get("mirror"), bool):
                raise ValueError(f"{cw}: mirror is not boolean")
        children = part.get("children")
        if not isinstance(children, dict):
            raise ValueError(f"{where}: children is not an object")
        for name, child in children.items():
            check_part(child, f"{where}/{name}")

    for key, layer in layers.items():
        if not isinstance(key, str) or "#" not in key:
            raise ValueError(f"invalid layer key {key!r}")
        if not isinstance(layer, dict):
            raise ValueError(f"{key}: layer is not an object")
        if not isinstance(layer.get("tex_w"), int) or not isinstance(layer.get("tex_h"), int):
            raise ValueError(f"{key}: invalid texture dimensions")
        if layer["tex_w"] <= 0 or layer["tex_h"] <= 0:
            raise ValueError(f"{key}: non-positive texture dimensions")
        check_part(layer.get("root"), key)

    # Independent anchors transcribed from Vanilla SheepModel / SheepFurModel.
    main = layers.get("minecraft:sheep#main")
    fur = layers.get("minecraft:sheep#fur")
    if main is None or fur is None:
        raise ValueError("sheep main/fur layers missing")
    if (main["tex_w"], main["tex_h"]) != (64, 32) or (fur["tex_w"], fur["tex_h"]) != (64, 32):
        raise ValueError("sheep texture dimensions do not match SheepModel 64x32")
    main_children = main["root"]["children"]
    if sorted(main_children) != sorted([
        "head", "body", "right_hind_leg", "left_hind_leg", "right_front_leg", "left_front_leg",
    ]):
        raise ValueError("sheep#main parts differ from SheepModel")
    if main_children["head"]["pose"] != [0.0, 6.0, -8.0, 0.0, 0.0, 0.0]:
        raise ValueError("sheep#main head pose differs from SheepModel")
    head_cube = main_children["head"]["cubes"][0]
    if (head_cube["u"], head_cube["v"], head_cube["orig"], head_cube["dim"]) != (
        0, 0, [-3.0, -4.0, -6.0], [6.0, 6.0, 8.0],
    ):
        raise ValueError("sheep#main head cube differs from SheepModel")
    body_cube = main_children["body"]["cubes"][0]
    if (body_cube["u"], body_cube["v"], body_cube["orig"], body_cube["dim"]) != (
        28, 8, [-4.0, -10.0, -7.0], [8.0, 16.0, 6.0],
    ):
        raise ValueError("sheep#main body cube differs from SheepModel")
    fur_children = fur["root"]["children"]
    fur_body = fur_children["body"]["cubes"][0]
    if fur_body["grow"] != [1.75, 1.75, 1.75]:
        raise ValueError("sheep#fur body grow differs from SheepFurModel")
    fur_leg = fur_children["right_hind_leg"]["cubes"][0]
    if fur_leg["dim"] != [4.0, 6.0, 4.0] or fur_leg["grow"] != [0.5, 0.5, 0.5]:
        raise ValueError("sheep#fur leg cube differs from SheepFurModel")


def canonical_artifact(raw: bytes, jar_sha1: str, mappings_sha256: str) -> tuple[bytes, dict]:
    doc = json.loads(raw)
    validate_document(doc)
    layers = doc["layers"]
    doc = {
        "minecraft": MINECRAFT,
        "jar_sha1": jar_sha1,
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "layer_count": len(layers),
        "layers": layers,
    }
    data = (json.dumps(doc, separators=(",", ":"), sort_keys=True, ensure_ascii=True) + "\n").encode()
    # Guard the mapping digest input by writing it into the pin only; artifact stays canonical.
    return data, {"mappings_sha256": mappings_sha256, "layer_count": len(layers)}


def pin_document(data: bytes, jar_sha1: str, mappings_sha256: str, layer_count: int) -> str:
    return json.dumps({
        "artifact": "assets/entity_models_1211.json",
        "artifact_bytes": len(data),
        "artifact_sha256": hashlib.sha256(data).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": 1,
        "jar_sha1": jar_sha1,
        "layer_count": layer_count,
        "mappings_sha256": mappings_sha256,
        "minecraft": MINECRAFT,
        "note": "Digests only: the generated artifact itself is a local output that .gitignore "
                "keeps out of the index, the same as every other assets/**/*_1211* table. "
                "tools/vanilla_data/extract_entity_models.py --write regenerates both files "
                "from the pinned client jar; --verify checks the artifact and this manifest.",
    }, indent=2, sort_keys=True) + "\n"


def generate(jar: Path, mappings: Path, libraries: Path) -> tuple[bytes, str, str, int]:
    jar_data = jar.read_bytes()
    jar_sha1 = hashlib.sha1(jar_data).hexdigest()
    if jar_sha1 != CLIENT_JAR_SHA1:
        raise SystemExit(f"jar sha1 is {jar_sha1}, expected pinned 1.21.1 client {CLIENT_JAR_SHA1}: {jar}")
    mappings_sha256 = hashlib.sha256(mappings.read_bytes()).hexdigest()
    if mappings_sha256 != MAPPINGS_SHA256:
        raise SystemExit(
            f"mapping sha256 is {mappings_sha256}, expected pinned client mappings {MAPPINGS_SHA256}: {mappings}"
        )
    with tempfile.TemporaryDirectory(prefix="megu-entity-models-out-") as tmp_name:
        out_path = Path(tmp_name) / "entity_models_raw.json"
        run_extractor(jar, mappings, libraries, out_path)
        raw = out_path.read_bytes()
    data, info = canonical_artifact(raw, jar_sha1, mappings_sha256)
    return data, jar_sha1, mappings_sha256, info["layer_count"]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jar", help="pinned 1.21.1 client jar (default: /data/mcaudit/1.21.1.jar)")
    parser.add_argument("--mappings", help="official ProGuard client mappings (client.txt)")
    parser.add_argument("--libraries", help="Minecraft libraries directory")
    parser.add_argument("--write", action="store_true", help="write artifact + pin")
    parser.add_argument("--verify", action="store_true", help="verify artifact + pin against a fresh run")
    args = parser.parse_args()
    if args.write and args.verify:
        parser.error("--write and --verify are mutually exclusive")

    jar = first_existing(JAR_CANDIDATES, args.jar)
    mappings = first_existing(MAPPINGS_CANDIDATES, args.mappings)
    libraries = expand(args.libraries) if args.libraries else first_existing(
        [c for c in LIBRARY_CANDIDATES if expand(c).exists()], None
    )
    if not expand(libraries).is_dir():
        raise SystemExit(f"library directory does not exist: {libraries}")
    libraries = expand(libraries)

    data, jar_sha1, mappings_sha256, layer_count = generate(jar, mappings, libraries)
    pin_text = pin_document(data, jar_sha1, mappings_sha256, layer_count)

    if args.write:
        ASSET.parent.mkdir(parents=True, exist_ok=True)
        ASSET.write_bytes(data)
        PIN.write_text(pin_text)
        print(f"entity models oracle: {layer_count} layers, {len(data)} bytes written to "
              f"{ASSET.relative_to(ROOT)} (sha256 {hashlib.sha256(data).hexdigest()})")
        return

    if not ASSET.is_file():
        raise SystemExit(f"missing generated artifact: {ASSET} (run with --write)")
    if not PIN.is_file():
        raise SystemExit(f"missing digest pin: {PIN} (run with --write)")
    if ASSET.read_bytes() != data:
        raise SystemExit(f"{ASSET.name} differs from the pinned client jar")
    if PIN.read_text() != pin_text:
        raise SystemExit(f"{PIN.name} differs from the pinned client jar")
    print(f"entity models oracle: {layer_count} layers verified "
          f"(sha256 {hashlib.sha256(data).hexdigest()})")


if __name__ == "__main__":
    main()
