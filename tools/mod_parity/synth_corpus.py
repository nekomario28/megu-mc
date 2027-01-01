# SPDX-License-Identifier: LGPL-3.0-or-later
"""Deterministic, zero-external-dependency synthetic Mod JAR corpus generator.

Generates unknown, arbitrary-namespace Fabric, NeoForge, Forge, Jar-in-Jar,
namespace-collision, and malicious/corrupt JARs on the fly using Python stdlib
only (zlib + struct + zipfile). Because none of the mod IDs exist in any
hardcoded table, passing this corpus proves genuinely generic mod handling.
"""
from __future__ import annotations

import io
import json
import struct
import zipfile
import zlib
from pathlib import Path
from typing import Any


def make_rgba_png(w: int, h: int, rgba: tuple[int, int, int, int]) -> bytes:
    """Create a valid minimal RGBA8 PNG with uniform color `rgba`."""
    r, g, b, a = rgba
    row = bytes([0]) + bytes([r, g, b, a]) * w
    raw = row * h

    def chunk(tag: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(tag + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(raw, level=6))
        + chunk(b"IEND", b"")
    )


def _write_jar(path: Path, entries: dict[str, bytes]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_STORED) as zf:
        for name, data in sorted(entries.items()):
            zi = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_STORED
            zf.writestr(zi, data)


def _jar_bytes(entries: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_STORED) as zf:
        for name, data in sorted(entries.items()):
            zi = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_STORED
            zf.writestr(zi, data)
    return buf.getvalue()


def _cube_all_model(tex: str) -> bytes:
    return json.dumps(
        {
            "textures": {"all": tex, "particle": tex},
            "elements": [
                {
                    "from": [0, 0, 0],
                    "to": [16, 16, 16],
                    "faces": {
                        d: {"uv": [0, 0, 16, 16], "texture": "#all"}
                        for d in ("down", "up", "north", "south", "west", "east")
                    },
                }
            ],
        },
        indent=2,
    ).encode("utf-8")


def _single_variant_bs(model_id: str) -> bytes:
    return json.dumps({"variants": {"": {"model": model_id}}}, indent=2).encode("utf-8")


def _pipe_multipart_bs(core_model: str, arm_model: str) -> bytes:
    return json.dumps(
        {
            "multipart": [
                {"apply": {"model": core_model}},
                {"when": {"north": "true"}, "apply": {"model": arm_model}},
                {"when": {"east": "true"}, "apply": {"model": arm_model, "y": 90}},
                {"when": {"south": "true"}, "apply": {"model": arm_model, "y": 180}},
                {"when": {"west": "true"}, "apply": {"model": arm_model, "y": 270}},
            ]
        },
        indent=2,
    ).encode("utf-8")


def _small_box_model(tex: str, lo: list[int], hi: list[int]) -> bytes:
    return json.dumps(
        {
            "textures": {"all": tex},
            "elements": [
                {
                    "from": lo,
                    "to": hi,
                    "faces": {
                        d: {"uv": [0, 0, 16, 16], "texture": "#all"}
                        for d in ("down", "up", "north", "south", "west", "east")
                    },
                }
            ],
        },
        indent=2,
    ).encode("utf-8")


def build_synthetic_mod_corpus(out_dir: Path) -> dict[str, Any]:
    """Generate the full synthetic unknown-mod corpus and return its ground-truth spec."""
    mods_dir = out_dir / "mods"
    security_dir = out_dir / "security_jars"
    mods_dir.mkdir(parents=True, exist_ok=True)
    security_dir.mkdir(parents=True, exist_ok=True)

    # 1. Fabric 1.21.1 unknown mod: synth_alpha
    alpha_entries: dict[str, bytes] = {
        "fabric.mod.json": json.dumps(
            {
                "schemaVersion": 1,
                "id": "synth_alpha",
                "version": "1.2.3",
                "name": "Synthetic Alpha Mod",
                "environment": "*",
                "depends": {"minecraft": "~1.21.1"},
            },
            indent=2,
        ).encode("utf-8"),
        "assets/synth_alpha/textures/block/ruby_ore.png": make_rgba_png(16, 16, (210, 32, 48, 255)),
        "assets/synth_alpha/textures/block/crystal_grate.png": make_rgba_png(16, 16, (64, 220, 220, 180)),
        "assets/synth_alpha/textures/block/shared_ore.png": make_rgba_png(16, 16, (240, 20, 20, 255)),
        "assets/synth_alpha/textures/block/pipe_metal.png": make_rgba_png(16, 16, (140, 145, 155, 255)),
        "assets/synth_alpha/textures/item/ruby_ingot.png": make_rgba_png(16, 16, (230, 40, 60, 255)),
        "assets/synth_alpha/blockstates/ruby_ore.json": _single_variant_bs("synth_alpha:block/ruby_ore"),
        "assets/synth_alpha/blockstates/crystal_grate.json": _single_variant_bs("synth_alpha:block/crystal_grate"),
        "assets/synth_alpha/blockstates/shared_ore.json": _single_variant_bs("synth_alpha:block/shared_ore"),
        "assets/synth_alpha/blockstates/pipe_node.json": _pipe_multipart_bs(
            "synth_alpha:block/pipe_core", "synth_alpha:block/pipe_arm"
        ),
        "assets/synth_alpha/models/block/ruby_ore.json": _cube_all_model("synth_alpha:block/ruby_ore"),
        "assets/synth_alpha/models/block/crystal_grate.json": _cube_all_model("synth_alpha:block/crystal_grate"),
        "assets/synth_alpha/models/block/shared_ore.json": _cube_all_model("synth_alpha:block/shared_ore"),
        "assets/synth_alpha/models/block/pipe_core.json": _small_box_model(
            "synth_alpha:block/pipe_metal", [5, 5, 5], [11, 11, 11]
        ),
        "assets/synth_alpha/models/block/pipe_arm.json": _small_box_model(
            "synth_alpha:block/pipe_metal", [6, 6, 0], [10, 10, 5]
        ),
        "assets/synth_alpha/models/item/ruby_ingot.json": json.dumps(
            {"parent": "minecraft:item/generated", "textures": {"layer0": "synth_alpha:item/ruby_ingot"}}
        ).encode("utf-8"),
        "assets/synth_alpha/lang/en_us.json": json.dumps(
            {
                "block.synth_alpha.ruby_ore": "Ruby Ore",
                "block.synth_alpha.crystal_grate": "Crystal Grate",
                "item.synth_alpha.ruby_ingot": "Ruby Ingot",
            },
            ensure_ascii=False,
        ).encode("utf-8"),
        "assets/synth_alpha/lang/ja_jp.json": json.dumps(
            {
                "block.synth_alpha.ruby_ore": "ルビー鉱石",
                "block.synth_alpha.crystal_grate": "クリスタル格子",
                "item.synth_alpha.ruby_ingot": "ルビーインゴット",
            },
            ensure_ascii=False,
        ).encode("utf-8"),
        "data/synth_alpha/recipe/ruby_ingot.json": json.dumps(
            {
                "type": "minecraft:crafting_shapeless",
                "ingredients": [{"item": "synth_alpha:ruby_ore"}],
                "result": {"id": "synth_alpha:ruby_ingot", "count": 2},
            }
        ).encode("utf-8"),
        "data/c/tags/item/ingots.json": json.dumps(
            {"replace": False, "values": ["synth_alpha:ruby_ingot"]}
        ).encode("utf-8"),
        "data/synth_alpha/loot_table/blocks/ruby_ore.json": json.dumps(
            {
                "type": "minecraft:block",
                "pools": [
                    {
                        "rolls": 1,
                        "entries": [{"type": "minecraft:item", "name": "synth_alpha:ruby_ore"}],
                    }
                ],
            }
        ).encode("utf-8"),
    }
    alpha_jar = mods_dir / "synth_alpha-1.2.3.jar"
    _write_jar(alpha_jar, alpha_entries)

    # 2. NeoForge 1.21.1 unknown mod: synth_beta (shares bare path `block/shared_ore` with alpha!)
    beta_toml = (
        'modLoader="javafml"\n'
        'loaderVersion="[4,)"\n'
        'license="MIT"\n'
        '[[mods]]\n'
        'modId="synth_beta"\n'
        'version="2.0.1"\n'
        'displayName="Synthetic Beta Mod"\n'
        '[[dependencies.synth_beta]]\n'
        'modId="minecraft"\n'
        'type="required"\n'
        'versionRange="[1.21.1,1.22)"\n'
    ).encode("utf-8")
    beta_entries: dict[str, bytes] = {
        "META-INF/neoforge.mods.toml": beta_toml,
        # Intentionally DIFFERENT RGB (green) on identical bare path `block/shared_ore`
        "assets/synth_beta/textures/block/shared_ore.png": make_rgba_png(16, 16, (20, 220, 40, 255)),
        "assets/synth_beta/textures/block/glow_lantern.png": make_rgba_png(16, 16, (255, 225, 90, 255)),
        "assets/synth_beta/textures/item/sapphire_gem.png": make_rgba_png(16, 16, (40, 100, 245, 255)),
        "assets/synth_beta/blockstates/shared_ore.json": _single_variant_bs("synth_beta:block/shared_ore"),
        "assets/synth_beta/blockstates/glow_lantern.json": _single_variant_bs("synth_beta:block/glow_lantern"),
        "assets/synth_beta/models/block/shared_ore.json": _cube_all_model("synth_beta:block/shared_ore"),
        "assets/synth_beta/models/block/glow_lantern.json": _small_box_model(
            "synth_beta:block/glow_lantern", [4, 0, 4], [12, 10, 12]
        ),
        "assets/synth_beta/models/item/sapphire_gem.json": json.dumps(
            {"parent": "minecraft:item/generated", "textures": {"layer0": "synth_beta:item/sapphire_gem"}}
        ).encode("utf-8"),
        "assets/synth_beta/lang/en_us.json": json.dumps(
            {"block.synth_beta.shared_ore": "Beta Shared Ore", "item.synth_beta.sapphire_gem": "Sapphire Gem"}
        ).encode("utf-8"),
        "assets/synth_beta/lang/ja_jp.json": json.dumps(
            {"block.synth_beta.shared_ore": "ベータ共有鉱石", "item.synth_beta.sapphire_gem": "サファイア"},
            ensure_ascii=False,
        ).encode("utf-8"),
        "data/synth_beta/recipe/sapphire_gem.json": json.dumps(
            {
                "type": "minecraft:crafting_shapeless",
                "ingredients": [{"item": "synth_beta:shared_ore"}],
                "result": {"id": "synth_beta:sapphire_gem", "count": 1},
            }
        ).encode("utf-8"),
        "data/c/tags/item/gems.json": json.dumps(
            {"replace": False, "values": ["synth_beta:sapphire_gem"]}
        ).encode("utf-8"),
    }
    beta_jar = mods_dir / "synth_beta-2.0.1.jar"
    _write_jar(beta_jar, beta_entries)

    # 3. Forge-style `META-INF/mods.toml` + legacy plural `recipes/` dir
    gamma_toml = (
        'modLoader="javafml"\n'
        'loaderVersion="[52,)"\n'
        'license="MIT"\n'
        '[[mods]]\n'
        'modId="synth_gamma"\n'
        'version="0.9.0"\n'
        'displayName="Synthetic Gamma Forge Mod"\n'
    ).encode("utf-8")
    gamma_entries: dict[str, bytes] = {
        "META-INF/mods.toml": gamma_toml,
        "assets/synth_gamma/textures/block/bronze_block.png": make_rgba_png(16, 16, (190, 125, 65, 255)),
        "assets/synth_gamma/blockstates/bronze_block.json": _single_variant_bs("synth_gamma:block/bronze_block"),
        "assets/synth_gamma/models/block/bronze_block.json": _cube_all_model("synth_gamma:block/bronze_block"),
        "data/synth_gamma/recipes/bronze_ingot.json": json.dumps(
            {
                "type": "minecraft:crafting_shapeless",
                "ingredients": [{"item": "synth_gamma:bronze_block"}],
                "result": {"id": "synth_gamma:bronze_ingot", "count": 9},
            }
        ).encode("utf-8"),
    }
    gamma_jar = mods_dir / "synth_gamma-0.9.0.jar"
    _write_jar(gamma_jar, gamma_entries)

    # 4. Fabric Jar-in-Jar host embedding `synth_jij_child`
    jij_child_bytes = _jar_bytes(
        {
            "fabric.mod.json": json.dumps(
                {
                    "schemaVersion": 1,
                    "id": "synth_jij_child",
                    "version": "0.1.0",
                    "name": "Synthetic JiJ Child",
                    "environment": "*",
                }
            ).encode("utf-8"),
            "data/synth_jij_child/recipe/jij_token.json": json.dumps(
                {
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": [{"item": "minecraft:stick"}],
                    "result": {"id": "synth_jij_child:token", "count": 1},
                }
            ).encode("utf-8"),
        }
    )
    jij_host_jar = mods_dir / "synth_jij_host-1.0.0.jar"
    _write_jar(
        jij_host_jar,
        {
            "fabric.mod.json": json.dumps(
                {
                    "schemaVersion": 1,
                    "id": "synth_jij_host",
                    "version": "1.0.0",
                    "name": "Synthetic JiJ Host",
                    "environment": "*",
                    "jars": [{"file": "META-INF/jars/synth_jij_child-0.1.0.jar"}],
                }
            ).encode("utf-8"),
            "META-INF/jars/synth_jij_child-0.1.0.jar": jij_child_bytes,
        },
    )

    # 5. Security / fail-closed negative corpus (stored in separate security_dir)
    evil_traversal_jar = security_dir / "synth_evil_traversal.jar"
    _write_jar(
        evil_traversal_jar,
        {
            "fabric.mod.json": json.dumps({"schemaVersion": 1, "id": "synth_evil", "version": "0.0.1"}).encode("utf-8"),
            "../evil_escape.txt": b"pwned",
            "assets/synth_evil/../../outside.png": make_rgba_png(16, 16, (255, 0, 255, 255)),
        },
    )
    corrupt_jar = security_dir / "synth_corrupt.jar"
    corrupt_jar.write_bytes(b"NOT_A_VALID_ZIP_ARCHIVE_0123456789")

    return {
        "schema": "megu-synth-mod-corpus/1",
        "mods_dir": str(mods_dir),
        "security_dir": str(security_dir),
        "expected_mods": [
            {"mod_id": "synth_alpha", "loader": "fabric", "jar": str(alpha_jar), "min_recipes": 1, "min_tags": 1},
            {"mod_id": "synth_beta", "loader": "neoforge", "jar": str(beta_jar), "min_recipes": 1, "min_tags": 1},
            {"mod_id": "synth_gamma", "loader": "forge", "jar": str(gamma_jar), "min_recipes": 1, "min_tags": 0},
            {"mod_id": "synth_jij_host", "loader": "fabric", "jar": str(jij_host_jar), "nested_mod_ids": ["synth_jij_child"]},
        ],
        "expected_textures": {
            "synth_alpha:block/ruby_ore": {"w": 16, "h": 16, "rgba": [210, 32, 48, 255]},
            "synth_alpha:block/crystal_grate": {"w": 16, "h": 16, "rgba": [64, 220, 220, 180]},
            "synth_alpha:block/shared_ore": {"w": 16, "h": 16, "rgba": [240, 20, 20, 255]},
            "synth_alpha:item/ruby_ingot": {"w": 16, "h": 16, "rgba": [230, 40, 60, 255]},
            "synth_beta:block/shared_ore": {"w": 16, "h": 16, "rgba": [20, 220, 40, 255]},
            "synth_beta:block/glow_lantern": {"w": 16, "h": 16, "rgba": [255, 225, 90, 255]},
            "synth_beta:item/sapphire_gem": {"w": 16, "h": 16, "rgba": [40, 100, 245, 255]},
            "synth_gamma:block/bronze_block": {"w": 16, "h": 16, "rgba": [190, 125, 65, 255]},
        },
        "expected_blockstates": [
            {"state": "synth_alpha:ruby_ore", "min_quads": 6},
            {"state": "synth_alpha:crystal_grate", "min_quads": 6},
            {"state": "synth_alpha:shared_ore", "min_quads": 6},
            {"state": "synth_alpha:pipe_node[east=true,north=true,south=false,west=false]", "min_quads": 12},
            {"state": "synth_beta:shared_ore", "min_quads": 6},
            {"state": "synth_beta:glow_lantern", "min_quads": 6},
            {"state": "synth_gamma:bronze_block", "min_quads": 6},
        ],
        "expected_translations": {
            "en_us": {
                "block.synth_alpha.ruby_ore": "Ruby Ore",
                "item.synth_alpha.ruby_ingot": "Ruby Ingot",
                "block.synth_beta.shared_ore": "Beta Shared Ore",
                "item.synth_beta.sapphire_gem": "Sapphire Gem",
            },
            "ja_jp": {
                "block.synth_alpha.ruby_ore": "ルビー鉱石",
                "item.synth_alpha.ruby_ingot": "ルビーインゴット",
                "block.synth_beta.shared_ore": "ベータ共有鉱石",
                "item.synth_beta.sapphire_gem": "サファイア",
            },
        },
        "security_cases": {
            "evil_traversal_jar": str(evil_traversal_jar),
            "corrupt_jar": str(corrupt_jar),
        },
    }
