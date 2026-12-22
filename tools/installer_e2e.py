#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""End-to-end validation harness for the `megu-installer` binary.

The Rust unit tests pin the installer's *validators*, but nothing drives the
shipped binary end to end: a beta.3 release proved that gaps slip through when
the install path and the installed result are never checked together. This
harness closes that loop without building anything:

* it consumes a **prebuilt** `megu-installer` binary and a **prebuilt**
  runtime artifact tree from environment variables (it never invokes cargo,
  rustc, java, or a downloader),
* runs real installs into a sandboxed fake `.minecraft`, a dedicated-server
  directory, a portable bundle, and a Prism instance,
* then validates the installed result against the same strict contracts the
  installer's own validators enforce — every `RUNTIME_REQUIRED` artifact at
  the right path with the right content, JSON provenance keys, datapack
  manifest membership, and profile JSON binary references — and fails closed
  on any violation.

It complements `tests/release_bundle_test.py`: that suite proves the release
*tarball* carries the right members; this harness proves the installer
*produces* the right installed tree from those members.

Configuration (all optional; absent inputs skip observably, never silently):

    MEGU_E2E_INSTALLER       path to a prebuilt megu-installer binary
    MEGU_E2E_RUNTIME_DIR     runtime artifact tree root containing
                             assets/*_1211.*, config_packets.bin and
                             datapacks/vanilla/ (e.g. a generated checkout
                             root, or any installed .minecraft / server dir)
    MEGU_E2E_CLIENT_BIN      optional real client binary to stage instead of
                             the synthetic in-sandbox payload
    MEGU_E2E_SERVER_BIN      optional real server binary likewise
    MEGU_E2E_BOOTSTRAP_JAR   optional real bootstrapper jar likewise

Usage:

    python3 tools/installer_e2e.py --self-test   # hermetic, synthetic only
    MEGU_E2E_INSTALLER=... MEGU_E2E_RUNTIME_DIR=... \\
        python3 tools/installer_e2e.py          # live run, exits 1 on FAIL
    python3 tools/installer_e2e.py --keep --sandbox DIR

Exit status: 0 when every executed scenario passes or skips with a printed
reason; 1 on any FAIL (a provided-but-invalid input is a failure, never a
skip); 2 on usage errors. `--self-test` builds a synthetic runtime tree and a
fake installer script — no real jars, no network, no cargo — then proves the
validators accept the good tree and reject every sabotage class.
"""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import tempfile

TOOLS_DIR = Path(__file__).resolve().parent

# ---------------------------------------------------------------------------
# Contract constants — mirrored from server-files/src/bin/megu_installer.rs and
# server-files/src/installer.rs. When the Rust side changes, this file must be
# updated in the same commit; the self-test pins the mirrored shapes.
# ---------------------------------------------------------------------------

VANILLA_SERVER_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"

BLOCK_COUNT = 1_060
BLOCK_STATE_COUNT = 26_684
ITEM_COUNT = 1_333
INSTRUMENT_COUNT = 8
POTION_COUNT = 46
MOB_EFFECT_COUNT = 39
SOUND_EVENT_COUNT = 1_611
GAME_EVENT_FREQUENCY_COUNT = 55
BLOCK_ENTITY_TYPE_COUNT = 44
BLOCK_ENTITY_STATE_COUNT = 3_455
VILLAGER_TYPE_COUNT = 7
VILLAGER_PROFESSION_COUNT = 15
VILLAGER_TYPE_BIOME_COUNT = 29
NBT_TAG_COMPOUND = 10

BEHAVIOUR_FACTS_GENERATOR = "tools/block_behaviour_facts.py"
BLOCK_ENTITY_FACTS_GENERATOR = "tools/block_entity_facts_from_jar.py"
VILLAGER_TYPE_FACTS_GENERATOR = "tools/villager_type_facts.py"
VANILLA_DATA_EXTRACTOR = "tools/vanilla_data/Extract.java"
VANILLA_DATA_GENERATOR = "tools/vanilla_data/gen_vanilla_data.sh"

BOOTSTRAP_LIBRARY_COORD = "net.megu:bootstrapper:1.0.0"
BOOTSTRAP_LIBRARY_REL = "net/megu/bootstrapper/1.0.0/bootstrapper-1.0.0.jar"
BOOTSTRAP_MAIN_CLASS = "net.megu.launcher.Main"
BOOTSTRAP_PATCH_UID = "net.megu.bootstrapper"
BOOTSTRAP_PATCH_FILE = "net.megu.bootstrapper.json"
PRISM_BOOTSTRAP_LIBRARY_FILE = "bootstrapper-1.0.0.jar"
PRISM_BOOTSTRAP_NAME = "Megu"
PRISM_BOOTSTRAP_VERSION = "1.0.0"
MAX_BOOTSTRAP_JAR_BYTES = 32 * 1024

LAUNCHER_PROFILES_FILE = "launcher_profiles.json"
LAUNCHER_PROFILES_STORE_FILE = "launcher_profiles_microsoft_store.json"
CLIENT_STANDARD_FOLDERS = (
    "mods", "config", "resourcepacks", "shaderpacks",
    "saves", "screenshots", "logs", "crash-reports",
)
SERVER_STANDARD_FOLDERS = (
    "mods", "config", "defaultconfigs", "logs", "crash-reports", "backups",
)

RUNTIME_REQUIRED = (
    "config_packets.bin",
    "assets/block_states_1211.json",
    "assets/blocks_1211.json",
    "assets/item_facts_1211.json",
    "assets/potion_facts_1211.json",
    "assets/sound_facts_1211.json",
    "assets/block_predicates_1211.bin",
    "assets/block_state_facts_1211.bin",
    "assets/block_behaviour_facts_1211.json",
    "assets/block_entity_facts_1211.json",
    "assets/villager_type_facts_1211.json",
    "assets/collision_shape_full_1211.bin",
    "assets/mineshaft_support_1211.bin",
    "assets/multiface_support_1211.bin",
    "assets/structure_state_transforms_1211.bin",
    "assets/template_solid_1211.bin",
    "assets/feature_order_1211.json",
    "datapacks/vanilla/pack.mcmeta",
    "datapacks/vanilla/multi_noise_biome_tree.json",
    "datapacks/vanilla/structure-provenance.json",
    "datapacks/vanilla/data",
    "datapacks/vanilla/data/minecraft",
    "datapacks/vanilla/data/minecraft/worldgen",
    "datapacks/vanilla/data/minecraft/worldgen/biome",
    "datapacks/vanilla/data/minecraft/dimension_type",
    "datapacks/vanilla/data/minecraft/tags/block",
    "datapacks/vanilla/data/minecraft/tags/worldgen",
    "datapacks/vanilla/data/minecraft/structure",
)

# Byte-identical to the bodies the installer stages (installer.rs /
# megu_installer.rs). The fake installer and the validators share them.
EULA_BODY = (
    "#By changing the setting below to TRUE you are indicating your agreement "
    "to our EULA (https://aka.ms/MinecraftEULA).\n"
    "eula=false\n"
)
SERVER_PROPERTIES_STARTER = (
    "# megu server.properties — starter file.\n"
    "# Edit and restart the server to apply. Keys not listed keep the vanilla\n"
    "# dedicated-server defaults.\n"
    "server-port=25565\n"
    "motd=Megu Server\n"
    "max-players=20\n"
    "online-mode=true\n"
    "white-list=false\n"
    "enforce-whitelist=false\n"
    "view-distance=10\n"
    "simulation-distance=10\n"
    "difficulty=easy\n"
    "gamemode=survival\n"
    "level-name=world\n"
    "level-seed=\n"
    "spawn-protection=16\n"
)
RUN_SH = (
    "#!/bin/sh\n"
    "# megu dedicated server launcher (Linux/macOS).\n"
    'cd "$(dirname "$0")" || exit 1\n'
    'if [ "$EULA" != "TRUE" ] && ! grep -q \'^eula=true\' eula.txt 2>/dev/null; then\n'
    '    echo "megu: agree to the Minecraft EULA first:" >&2\n'
    '    echo "  put \'eula=true\' into eula.txt, or re-run with EULA=TRUE." >&2\n'
    "    exit 1\n"
    "fi\n"
    "if [ -x ./megu ]; then\n"
    '    exec ./megu "$@"\n'
    "fi\n"
    'exec megu "$@"\n'
)
RUN_BAT = (
    "@echo off\r\n"
    "rem megu dedicated server launcher (Windows).\r\n"
    'cd /d "%~dp0"\r\n'
    'if /i "%EULA%"=="TRUE" goto :run\r\n'
    'findstr /b /l /c:"eula=true" eula.txt >nul 2>&1\r\n'
    "if errorlevel 1 (\r\n"
    "    echo megu: agree to the Minecraft EULA first ^(eula=true in eula.txt, or EULA=TRUE^) 1>&2\r\n"
    "    exit /b 1\r\n"
    ")\r\n"
    ":run\r\n"
    "megu.exe %*\r\n"
)
START_SH = '#!/bin/sh\nexec "$(dirname "$0")/run.sh" "$@"\n'
START_BAT = "@echo off\r\ncall \"%~dp0run.bat\" %*\r\n"
SERVER_README = (
    "megu dedicated server\n"
    "=========================\n"
    "\n"
    "1. Accept the Minecraft EULA before the first launch. This installer\n"
    "   NEVER sets eula=true for you. Edit eula.txt so it reads:\n"
    "       eula=true\n"
    "   or pass the environment variable EULA=TRUE.\n"
    "\n"
    "2. Start the server:\n"
    "       ./run.sh      (Linux / macOS)\n"
    "       run.bat       (Windows)\n"
    "   Extra arguments are forwarded to the server binary via \"$@\" / %*.\n"
    "\n"
    "3. --server-bin stages the native binary next to these scripts as\n"
    "   megu / megu.exe. Without it the scripts use megu(.exe)\n"
    "   from this directory or PATH.\n"
)
PORTABLE_README = (
    "Megu portable install\n"
    "=======================\n"
    "\n"
    "This folder holds the megu binaries only — nothing was written outside it.\n"
    "\n"
    "  megu(.exe)              dedicated server (run.sh / run.bat launch it)\n"
    "  megu-client-gpu(.exe)   native wgpu client\n"
    "  megu-installer(.exe)    this installer; run it again for client/server setup\n"
    "  megu-bootstrapper.jar   optional launcher bootstrapper, when staged\n"
    "\n"
    "Accept the Minecraft EULA yourself (eula=true in eula.txt) before serving.\n"
)

# The jar-member prefixes `tools/vanilla_data/verify_pack.py` treats as the
# manifest's membership domain (no trailing slash here; membership is checked
# on `prefix + "/"` boundaries).
DATAPACK_MEMBER_PREFIXES = (
    "data/minecraft/advancement",
    "data/minecraft/banner_pattern",
    "data/minecraft/chat_type",
    "data/minecraft/damage_type",
    "data/minecraft/dimension_type",
    "data/minecraft/enchantment",
    "data/minecraft/enchantment_provider",
    "data/minecraft/jukebox_song",
    "data/minecraft/loot_table",
    "data/minecraft/painting_variant",
    "data/minecraft/recipe",
    "data/minecraft/structure",
    "data/minecraft/tags",
    "data/minecraft/trim_material",
    "data/minecraft/trim_pattern",
    "data/minecraft/wolf_variant",
    "data/minecraft/worldgen",
)

MC_NAME_OK = frozenset(
    "abcdefghijklmnopqrstuvwxyz0123456789_-."
)
MC_SELECTOR_OK = frozenset(
    "abcdefghijklmnopqrstuvwxyz0123456789_-. /"
)
OPERATION_VALUES = frozenset(
    {"add_value", "add_multiplied_base", "add_multiplied_total"}
)
SLOT_VALUES = frozenset(
    {"any", "mainhand", "offhand", "hand", "feet", "legs", "chest",
     "head", "armor", "body"}
)
BLOCK_ATTACK_VALUES = frozenset({"not_creative", "never"})
EQUIPMENT_SLOT_VALUES = frozenset(
    {"head", "chest", "legs", "feet", "offhand", "body"}
)

BINARY_EXPECTED_SIZE = {
    "assets/block_predicates_1211.bin": BLOCK_STATE_COUNT,
    "assets/collision_shape_full_1211.bin": BLOCK_STATE_COUNT,
    "assets/mineshaft_support_1211.bin": BLOCK_STATE_COUNT,
    "assets/multiface_support_1211.bin": BLOCK_STATE_COUNT,
    "assets/template_solid_1211.bin": BLOCK_STATE_COUNT,
    "assets/block_state_facts_1211.bin": BLOCK_STATE_COUNT * 6,
    "assets/structure_state_transforms_1211.bin": BLOCK_STATE_COUNT * 12 * 4,
}

# ---------------------------------------------------------------------------
# JSON layer — a faithful port of megu_core::json semantics: strict RFC 8259
# grammar, duplicate keys tolerated with first-match lookup, per-document
# node/depth/byte limits, lone surrogates rejected.
# ---------------------------------------------------------------------------

_ABSENT = object()


class _JObj:
    """A JSON object keeping every (key, value) pair in document order."""

    __slots__ = ("pairs",)

    def __init__(self, pairs):
        self.pairs = tuple(pairs)

    def get(self, key):
        for k, v in self.pairs:
            if k == key:
                return v
        return None

    def had_duplicates(self):
        return len({k for k, _ in self.pairs}) != len(self.pairs)


def _reject_constant(_name):
    raise ValueError("non-finite JSON constant")


def _document_acceptable(root, max_nodes, max_depth=64):
    """Post-parse port of the parser's node/depth/UTF-16 limits.

    The Rust parser counts every JsonValue node (containers and scalars,
    object member values but not keys), rejects a value nested at
    ``depth >= max_depth`` (root is depth 0), caps the input at max_bytes
    before parsing, and rejects lone surrogates while scanning strings.
    """
    nodes = 0
    stack = [(root, 0)]
    while stack:
        value, depth = stack.pop()
        if depth >= max_depth:
            return False
        nodes += 1
        if nodes > max_nodes:
            return False
        if isinstance(value, _JObj):
            for _, child in value.pairs:
                stack.append((child, depth + 1))
        elif isinstance(value, list):
            for child in value:
                stack.append((child, depth + 1))
        elif isinstance(value, str):
            for ch in value:
                if 0xD800 <= ord(ch) <= 0xDFFF:
                    return False
    return True


def _parse_json_text(text, max_nodes, max_bytes):
    if len(text.encode("utf-8")) > max_bytes:
        return None
    try:
        value = json.loads(
            text,
            parse_constant=_reject_constant,
            parse_int=float,
            parse_float=float,
            object_pairs_hook=_JObj,
        )
    except (json.JSONDecodeError, RecursionError, ValueError, OverflowError):
        return None
    if not _document_acceptable(value, max_nodes):
        return None
    return value


def _load_json(path, max_nodes, max_bytes=64 * 1024 * 1024):
    """Read + parse like the Rust validators; None on any failure."""
    try:
        raw = Path(path).read_bytes()
    except OSError:
        return None
    if len(raw) > max_bytes:
        return None
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return None
    return _parse_json_text(text, max_nodes, max_bytes)


def _default_json(path):
    """megu_server_files::json::parse defaults: 200k nodes, 16 MiB, depth 64."""
    return _load_json(path, 200_000, 16 * 1024 * 1024)


def _jget(value, key):
    """Object member lookup returning _ABSENT when the key is missing.

    Unlike dict.get this distinguishes a missing key from an explicit JSON
    null — the Rust validators do (`if let Some(x) = v.get(k)` matches a
    present null and then rejects it downstream).
    """
    if not isinstance(value, _JObj):
        return _ABSENT
    for k, v in value.pairs:
        if k == key:
            return v
    return _ABSENT


def _gv(value, key):
    """Member value or None (missing or JSON null)."""
    found = _jget(value, key)
    return None if found is _ABSENT else found


def _as_str(value):
    return value if isinstance(value, str) else None


def _as_num(value):
    """JsonValue::as_f64: numbers only, non-finite allowed (callers filter)."""
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        return float(value)
    return None


def _as_arr(value):
    return value if isinstance(value, list) else None


def _as_obj(value):
    return value.pairs if isinstance(value, _JObj) else None


def _as_bool(value):
    return value if isinstance(value, bool) else None


def _json_u64(value):
    n = _as_num(value)
    if (
        n is None
        or not math.isfinite(n)
        or n != math.floor(n)
        or n < 0.0
        or n > 18446744073709551616.0
    ):
        return None
    return int(n)


def _json_number(value):
    n = _as_num(value)
    return n if n is not None and math.isfinite(n) else None


def _integer_number(value):
    n = _json_number(value)
    return n if n is not None and n == math.floor(n) else None


def _unique_object_entries(value):
    """as_object + duplicate-key rejection, document order preserved."""
    if not isinstance(value, _JObj):
        return None
    seen = set()
    for key, _ in value.pairs:
        if key in seen:
            return None
        seen.add(key)
    return list(value.pairs)


def _valid_minecraft_name(name):
    return (
        isinstance(name, str)
        and 0 < len(name) <= 128
        and all(c in MC_NAME_OK for c in name)
    )


def _valid_namespaced_name(name):
    return (
        isinstance(name, str)
        and name.startswith("minecraft:")
        and _valid_minecraft_name(name[len("minecraft:"):])
    )


def _bare_block_id(value):
    """The bare registry name of a block id, `minecraft:`-prefixed or not, else None."""
    name = _as_str(value)
    if name is None or not name:
        return None
    if name.startswith("minecraft:"):
        name = name[len("minecraft:"):]
    return name if _valid_minecraft_name(name) else None


def _valid_block_selector(selector):
    if not isinstance(selector, str):
        return False
    body = selector[1:] if selector.startswith("#") else selector
    if not body.startswith("minecraft:"):
        return False
    path = body[len("minecraft:"):]
    return bool(path) and all(c in MC_SELECTOR_OK for c in path)


def _namespaced_field(row, key):
    value = _as_str(_gv(row, key))
    return value is not None and _valid_namespaced_name(value)


# ---------------------------------------------------------------------------
# Runtime artifact validators — line-for-line ports of the functions in
# server-files/src/bin/megu_installer.rs. Each returns True only when the
# artifact satisfies the install contract; anything else fails closed.
# ---------------------------------------------------------------------------


def _numeric_column(asset, key):
    column = _gv(asset, key)
    if not isinstance(column, list) or not column:
        return None
    if not all(_as_num(v) is not None for v in column):
        return None
    return column


def _canonical_block_state_asset_valid(path):
    asset = _load_json(path, 1_000_000)
    if asset is None:
        return False
    flags = _numeric_column(asset, "flags")
    luminance = _numeric_column(asset, "luminance")
    light_block = _numeric_column(asset, "light_block")
    full_sides = _numeric_column(asset, "full_sides")
    collision_shapes = _gv(asset, "collision_shapes")
    if not isinstance(collision_shapes, list):
        collision_shapes = None
    shapes = _gv(asset, "shapes")
    shapes_valid = (
        isinstance(shapes, list)
        and bool(shapes)
        and all(
            isinstance(_gv(shape, "min"), list)
            and len(_gv(shape, "min")) == 3
            and isinstance(_gv(shape, "max"), list)
            and len(_gv(shape, "max")) == 3
            for shape in shapes
        )
    )
    blocks = _gv(asset, "blocks")
    blocks_valid = (
        isinstance(blocks, list)
        and bool(blocks)
        and all(
            isinstance(row, list)
            and len(row) == 3
            and isinstance(row[0], str)
            and _as_num(row[1]) is not None
            and _as_num(row[2]) is not None
            for row in blocks
        )
    )
    column_len = len(flags) if flags is not None else None
    return (
        blocks_valid
        and shapes_valid
        and column_len is not None
        and luminance is not None
        and len(luminance) == column_len
        and light_block is not None
        and len(light_block) == column_len
        and full_sides is not None
        and len(full_sides) == column_len
        and collision_shapes is not None
        and len(collision_shapes) == column_len
        and all(
            isinstance(entry, list)
            and all(_as_num(index) is not None for index in entry)
            for entry in collision_shapes
        )
    )


def _pack_mcmeta_valid(path):
    meta = _default_json(path)
    if meta is None:
        return False
    pack_format = _as_num(_gv(_gv(meta, "pack"), "pack_format"))
    return pack_format == 48.0


def _canonical_blocks_semantics_valid(blocks):
    if len(blocks) != BLOCK_COUNT:
        return False
    expected_state = 0
    names = set()
    for index, block in enumerate(blocks):
        for key in (
            "id", "name", "hardness", "resistance", "stackSize",
            "defaultState", "minStateId", "maxStateId", "states", "drops",
        ):
            if _jget(block, key) is _ABSENT:
                return False
        if _json_u64(_gv(block, "id")) != index:
            return False
        name = _as_str(_gv(block, "name"))
        if name is None or not _valid_minecraft_name(name) or name in names:
            return False
        names.add(name)
        if (
            _json_number(_gv(block, "hardness")) is None
            or _json_number(_gv(block, "resistance")) is None
            or _json_u64(_gv(block, "stackSize")) not in (1, 16, 64)
        ):
            return False
        lo = _json_u64(_gv(block, "minStateId"))
        hi = _json_u64(_gv(block, "maxStateId"))
        default = _json_u64(_gv(block, "defaultState"))
        if lo is None or hi is None or default is None:
            return False
        if lo != expected_state or hi < lo or default < lo or default > hi:
            return False
        range_len = hi - lo + 1
        states = _as_arr(_gv(block, "states"))
        if states is None:
            return False
        cardinality = 1
        for prop in states:
            prop_name = _as_str(_gv(prop, "name"))
            if prop_name is None or not _valid_minecraft_name(prop_name):
                return False
            values = _gv(prop, "values")
            if isinstance(values, list):
                if (
                    not values
                    or len(values) > 64
                    or not all(
                        isinstance(v, str) and _valid_minecraft_name(v)
                        for v in values
                    )
                ):
                    return False
                values_len = len(values)
            else:
                values_len = 2
            num_values = _json_u64(_gv(prop, "num_values"))
            if num_values is not None and num_values != values_len:
                return False
            cardinality *= values_len
        if cardinality != range_len:
            return False
        drops = _gv(block, "drops")
        if not (
            isinstance(drops, list)
            and all(_json_u64(drop) is not None for drop in drops)
        ):
            return False
        expected_state = hi + 1
    if expected_state != BLOCK_STATE_COUNT:
        return False

    def name_at(position):
        if position >= len(blocks):
            return None
        return _as_str(_gv(blocks[position], "name"))

    return (
        name_at(0) == "air"
        and name_at(1) == "stone"
        and name_at(len(blocks) - 1) == "heavy_core"
    )


def _canonical_blocks_asset_valid(path):
    blocks = _default_json(path)
    if blocks is None:
        return False
    rows = _as_arr(blocks)
    if rows is None:
        return False
    return _canonical_blocks_semantics_valid(rows)


_FEATURE_ORDER = (
    ("overworld", 53, 11, 151),
    ("nether", 5, 10, 37),
    ("end", 5, 11, 5),
)


def _feature_order_asset_valid(path):
    order = _default_json(path)
    if order is None:
        return False
    for dimension, biome_count, step_count, feature_count in _FEATURE_ORDER:
        dim = _gv(order, dimension)
        biomes = _as_arr(_gv(dim, "biomes"))
        if (
            biomes is None
            or len(biomes) != biome_count
            or not all(
                isinstance(b, str) and _valid_namespaced_name(b) for b in biomes
            )
            or len(set(biomes)) != len(biomes)
        ):
            return False
        steps = _as_arr(_gv(dim, "steps"))
        if steps is None or len(steps) != step_count:
            return False
        features = set()
        for step in steps:
            listing = _as_arr(step)
            if listing is None:
                return False
            for feature in listing:
                if (
                    not isinstance(feature, str)
                    or not _valid_namespaced_name(feature)
                    or feature in features
                ):
                    return False
                features.add(feature)
        if len(features) != feature_count:
            return False
        if dimension == "overworld" and biomes[0] != "minecraft:mushroom_fields":
            return False
        if dimension == "end" and "minecraft:end_island_decorated" not in features:
            return False
    return True


def _behaviour_facts_asset_valid(path):
    asset = _load_json(path, 4_000_000)
    if asset is None:
        return False
    if (
        _as_num(_gv(asset, "format")) != 1.0
        or _as_num(_gv(asset, "extractor_version")) != 8.0
        or _as_str(_gv(asset, "generated_by")) != BEHAVIOUR_FACTS_GENERATOR
        or _as_str(_gv(asset, "minecraft")) != "1.21.1"
        or _as_str(_gv(asset, "jar_sha1")) != VANILLA_SERVER_SHA1
    ):
        return False
    blocks = _as_arr(_gv(asset, "blocks"))
    if blocks is None or len(blocks) != BLOCK_COUNT:
        return False
    block_names = set()
    for block in blocks:
        name = _as_str(_gv(block, "name"))
        if name is None or not _valid_minecraft_name(name) or name in block_names:
            return False
        block_names.add(name)

        def column(key, block=block):
            value = _as_str(_gv(block, key))
            return value is not None and value != ""

        slots = _as_num(_gv(block, "containerSlots"))
        friction = _as_num(_gv(block, "friction"))
        if (
            not column("pushReaction")
            or not column("instrument")
            or (
                slots is not None
                and not (0.0 <= slots <= 64.0 and slots == math.floor(slots))
            )
            or (friction is not None and not (0.0 <= friction <= 1.0))
            or _as_bool(_gv(block, "redstoneComponent")) is None
        ):
            return False
        # The `v8` class columns: five required per-block booleans. A row without one is a
        # document whose predicates a consumer would read as "not true of this block", so the
        # installer refuses it instead of shipping a silently empty answer.
        for key in (
            "blocksMotion",
            "shapeCheckBlock",
            "overridesUpdateShape",
            "randomizableContainer",
            "legacyIronGolemFloorBlocked",
        ):
            if _as_bool(_gv(block, key)) is None:
                return False
        block_entity = _gv(block, "blockEntityType")
        if block_entity is not None and not (
            isinstance(block_entity, str)
            and _valid_namespaced_name(block_entity)
        ):
            return False
        open_sound = _gv(block, "openSound")
        close_sound = _gv(block, "closeSound")
        if (open_sound is None) != (close_sound is None):
            return False
        for sound in (open_sound, close_sound):
            if sound is not None and not (
                isinstance(sound, str) and sound.startswith("block.")
            ):
                return False
    # The four `v8` document tables are the whole answer a consumer gets, so each has to be
    # present, non-empty and free of duplicates.
    basalt = _as_arr(_gv(asset, "basalt_columns_cannot_place_on"))
    if not basalt:
        return False
    seen = set()
    for entry in basalt:
        bare = _bare_block_id(entry)
        if bare is None or bare not in block_names or bare in seen:
            return False
        seen.add(bare)
    blackstone = _as_obj(_gv(asset, "blackstone_replacements"))
    if not blackstone:
        return False
    replaced = set()
    for pair in blackstone:
        source = _as_str(pair[0])
        target = _bare_block_id(pair[1])
        if source is None or target is None:
            return False
        if source in replaced:
            return False
        replaced.add(source)
        if target not in block_names:
            return False
    for key in ("boss_bar_colors", "chat_formattings"):
        names = _as_arr(_gv(asset, key))
        if not names:
            return False
        seen = set()
        for name in names:
            text = _as_str(name)
            if text is None or text == "" or text in seen:
                return False
            seen.add(text)
    items = _as_arr(_gv(asset, "items"))
    if items is None or len(items) != ITEM_COUNT:
        return False
    item_names = set()
    for item in items:
        name = _as_str(_gv(item, "name"))
        if name is None or not _valid_minecraft_name(name) or name in item_names:
            return False
        item_names.add(name)
        if (
            _as_num(_gv(item, "nutrition")) is None
            or _as_num(_gv(item, "saturation")) is None
            or _as_num(_gv(item, "burnTicks")) is None
        ):
            return False
        chance = _gv(item, "composterChance")
        if chance is not None:
            value = _as_num(chance)
            if value is None or not (0.0 <= value <= 1.0):
                return False
    return True


def _base64_first_byte(text):
    if not isinstance(text, str) or not text or len(text) % 4 != 0:
        return None

    def value(char):
        o = ord(char)
        if 65 <= o <= 90:
            return o - 65
        if 97 <= o <= 122:
            return o - 97 + 26
        if 48 <= o <= 57:
            return o - 48 + 52
        if char == "+":
            return 62
        if char == "/":
            return 63
        return None

    padding = 0
    for char in reversed(text):
        if char != "=":
            break
        padding += 1
    if padding > 2 or "=" in text[: len(text) - padding]:
        return None
    first, second = value(text[0]), value(text[1])
    if first is None or second is None:
        return None
    return (first << 2) | (second >> 4)


def _block_entity_facts_asset_valid(path):
    asset = _load_json(path, 2_000_000)
    if asset is None:
        return False
    if (
        _as_num(_gv(asset, "extractor_version")) != 1.0
        or _as_str(_gv(asset, "extractor")) != BLOCK_ENTITY_FACTS_GENERATOR
        or _as_str(_gv(asset, "minecraft")) != "1.21.1"
        or _as_str(_gv(asset, "jar_sha1")) != VANILLA_SERVER_SHA1
    ):
        return False
    types = _as_arr(_gv(asset, "types"))
    if types is None or len(types) != BLOCK_ENTITY_TYPE_COUNT:
        return False
    type_names = set()
    for name in types:
        if not isinstance(name, str) or not _valid_namespaced_name(name):
            return False
        if name in type_names:
            return False
        type_names.add(name)
    tags = _as_arr(_gv(asset, "tags"))
    if tags is None:
        return False
    for tag in tags:
        if _base64_first_byte(tag) != NBT_TAG_COMPOUND:
            return False
    states = _as_obj(_gv(asset, "states"))
    if states is None or len(states) != BLOCK_ENTITY_STATE_COUNT:
        return False
    for key, value in states:
        if not (isinstance(key, str) and key.isascii() and key.isdigit()):
            return False
        state = int(key)
        if state >= BLOCK_STATE_COUNT:
            return False
        pair = _as_arr(value)
        if pair is None or len(pair) != 2:
            return False
        type_index = _json_u64(pair[0])
        tag_index = _as_num(pair[1])
        if type_index is None or tag_index is None:
            return False
        if (
            type_index >= BLOCK_ENTITY_TYPE_COUNT
            or tag_index < -1.0
            or tag_index >= len(tags)
            or (tag_index != -1.0 and tag_index != math.floor(tag_index))
        ):
            return False
    blocks = _as_arr(_gv(asset, "blocks"))
    if blocks is None:
        return False
    previous = None
    for block in blocks:
        if not isinstance(block, str) or not _valid_minecraft_name(block):
            return False
        if previous is not None and previous >= block:
            return False
        previous = block
    return True


def _villager_type_facts_asset_valid(path):
    asset = _load_json(path, 100_000, 8 * 1024 * 1024)
    if asset is None:
        return False
    if (
        _as_num(_gv(asset, "format")) != 1.0
        or _as_num(_gv(asset, "extractor_version")) != 1.0
        or _as_str(_gv(asset, "extractor")) != VILLAGER_TYPE_FACTS_GENERATOR
        or _as_str(_gv(asset, "minecraft")) != "1.21.1"
        or _as_str(_gv(asset, "jar_sha1")) != VANILLA_SERVER_SHA1
    ):
        return False
    types = _as_arr(_gv(asset, "villager_type_order"))
    if types is None or len(types) != VILLAGER_TYPE_COUNT:
        return False
    type_names = set()
    for name in types:
        if not isinstance(name, str) or not _valid_minecraft_name(name):
            return False
        if name in type_names:
            return False
        type_names.add(name)
    professions = _as_arr(_gv(asset, "villager_profession_order"))
    if professions is None or len(professions) != VILLAGER_PROFESSION_COUNT:
        return False
    profession_names = set()
    for name in professions:
        if not isinstance(name, str) or not _valid_minecraft_name(name):
            return False
        if name in profession_names:
            return False
        profession_names.add(name)
    default = _as_str(_gv(asset, "default_villager_type"))
    if default is None or default not in type_names:
        return False
    biomes = _as_obj(_gv(asset, "biome_to_villager_type"))
    if biomes is None or len(biomes) != VILLAGER_TYPE_BIOME_COUNT:
        return False
    for biome, kind in biomes:
        if not isinstance(kind, str) or kind not in type_names:
            return False
        if not _valid_namespaced_name(biome):
            return False
    return True


def _item_fact_section(asset, section):
    return _unique_object_entries(_gv(asset, section))


def _item_facts_asset_valid(path):
    asset = _load_json(path, 4_000_000)
    if asset is None:
        return False
    if (
        _as_num(_gv(asset, "format")) != 1.0
        or _as_str(_gv(asset, "minecraft")) != "1.21.1"
        or _as_str(_gv(asset, "jar_sha1")) != VANILLA_SERVER_SHA1
        or _as_str(_gv(asset, "extractor")) != VANILLA_DATA_EXTRACTOR
        or _as_str(_gv(asset, "generated_by")) != VANILLA_DATA_GENERATOR
    ):
        return False
    items = _as_arr(_gv(asset, "items"))
    if items is None or len(items) != ITEM_COUNT:
        return False
    item_names = set()
    for expected, row in enumerate(items):
        fields = _as_arr(row)
        if fields is None or len(fields) != 5:
            return False
        if _as_num(fields[0]) != float(expected):
            return False
        name = _as_str(fields[1])
        max_count = _integer_number(fields[2] if len(fields) > 2 else None)
        max_damage = _integer_number(fields[3] if len(fields) > 3 else None)
        enchantability = _integer_number(fields[4] if len(fields) > 4 else None)
        if (
            name is None
            or not _valid_namespaced_name(name)
            or name in item_names
            or max_count is None
            or not (1.0 <= max_count <= 99.0)
            or max_damage is None
            or not (0.0 <= max_damage <= 65535.0)
            or enchantability is None
            or not (0.0 <= enchantability <= 100.0)
        ):
            return False
        item_names.add(name)
    instruments = _as_arr(_gv(asset, "instruments"))
    if instruments is None or len(instruments) != INSTRUMENT_COUNT:
        return False
    instrument_names = set()
    for expected, row in enumerate(instruments):
        fields = _as_arr(row)
        if fields is None or len(fields) != 2:
            return False
        if _as_num(fields[0]) != float(expected):
            return False
        name = _as_str(fields[1])
        if name is None or not _valid_namespaced_name(name):
            return False
        if name in instrument_names:
            return False
        instrument_names.add(name)

    attribute_modifiers = _item_fact_section(asset, "attribute_modifiers")
    if attribute_modifiers is None or not attribute_modifiers:
        return False
    for name, rows in attribute_modifiers:
        row_list = _as_arr(rows)
        if (
            row_list is None
            or not row_list
            or not _valid_namespaced_name(name)
            or name not in item_names
        ):
            return False
        for row in row_list:
            if (
                not _namespaced_field(row, "attribute")
                or not _namespaced_field(row, "id")
                or _json_number(_gv(row, "amount")) is None
                or _as_str(_gv(row, "operation")) not in OPERATION_VALUES
                or _as_str(_gv(row, "slot")) not in SLOT_VALUES
            ):
                return False

    food_effects = _item_fact_section(asset, "food_effects")
    if food_effects is None or not food_effects:
        return False
    for name, rows in food_effects:
        row_list = _as_arr(rows)
        if (
            row_list is None
            or not row_list
            or not _valid_namespaced_name(name)
            or name not in item_names
        ):
            return False
        for row in row_list:
            duration = _integer_number(_gv(row, "duration_ticks"))
            amplifier = _integer_number(_gv(row, "amplifier"))
            probability = _json_number(_gv(row, "probability"))
            if (
                not _namespaced_field(row, "effect_id")
                or duration is None
                or duration < 0.0
                or amplifier is None
                or amplifier < 0.0
                or probability is None
                or not (0.0 <= probability <= 1.0)
                or _as_bool(_gv(row, "ambient")) is None
                or _as_bool(_gv(row, "show_particles")) is None
                or _as_bool(_gv(row, "show_icon")) is None
            ):
                return False

    tools = _item_fact_section(asset, "tools")
    if tools is None or not tools:
        return False
    for name, spec in tools:
        if not _valid_namespaced_name(name) or name not in item_names:
            return False
        default_speed = _json_number(_gv(spec, "default_mining_speed"))
        damage = _integer_number(_gv(spec, "damage_per_block"))
        if (
            default_speed is None
            or default_speed < 0.0
            or damage is None
            or damage < 0.0
        ):
            return False
        rules = _as_arr(_gv(spec, "rules"))
        if rules is None:
            return False
        for rule in rules:
            blocks = _as_arr(_gv(rule, "blocks"))
            if (
                blocks is None
                or not blocks
                or not all(
                    isinstance(selector, str) and _valid_block_selector(selector)
                    for selector in blocks
                )
            ):
                return False
            speed = _gv(rule, "speed")
            if speed is not None:
                number = _json_number(speed)
                if number is None or number < 0.0:
                    return False
            correct = _gv(rule, "correct_for_drops")
            if correct is not None and not isinstance(correct, bool):
                return False

    for section, values_are_names in (
        ("block_attack", False),
        ("equipment_slots", True),
    ):
        entries = _item_fact_section(asset, section)
        if entries is None or not entries:
            return False
        allowed = EQUIPMENT_SLOT_VALUES if values_are_names else BLOCK_ATTACK_VALUES
        for name, value in entries:
            if (
                not _valid_namespaced_name(name)
                or name not in item_names
                or _as_str(value) not in allowed
            ):
                return False
    return True


def _potion_facts_asset_valid(path):
    asset = _load_json(path, 500_000)
    if asset is None:
        return False
    if (
        _as_str(_gv(asset, "schema")) != "megu.potion_facts.v1"
        or _as_num(_gv(asset, "format")) != 1.0
        or _as_str(_gv(asset, "minecraft_version")) != "1.21.1"
        or _as_num(_gv(asset, "protocol_version")) != 767.0
    ):
        return False
    provenance = _gv(asset, "provenance")
    if (
        _as_str(_gv(provenance, "jar_sha1")) != VANILLA_SERVER_SHA1
        or _as_str(_gv(provenance, "minecraft")) != "1.21.1"
        or _as_str(_gv(provenance, "extractor")) != VANILLA_DATA_EXTRACTOR
        or _as_str(_gv(provenance, "generated_by")) != VANILLA_DATA_GENERATOR
    ):
        return False
    mob_effects = _as_arr(_gv(asset, "mob_effects"))
    if mob_effects is None or len(mob_effects) != MOB_EFFECT_COUNT:
        return False
    effect_names = set()
    for expected, row in enumerate(mob_effects):
        if _integer_number(_gv(row, "registry_id")) != float(expected):
            return False
        name = _as_str(_gv(row, "id"))
        color = _integer_number(_gv(row, "color"))
        category = _as_str(_gv(row, "category"))
        if (
            name is None
            or not _valid_namespaced_name(name)
            or name in effect_names
            or color is None
            or not (0.0 <= color <= 16777215.0)
            or _as_bool(_gv(row, "is_instantenous")) is None
            or category is None
            or category == ""
        ):
            return False
        effect_names.add(name)
    potions = _as_arr(_gv(asset, "potions"))
    if potions is None or len(potions) != POTION_COUNT:
        return False
    potion_names = set()
    for expected, row in enumerate(potions):
        if _integer_number(_gv(row, "registry_id")) != float(expected):
            return False
        name = _as_str(_gv(row, "id"))
        if name is None or not _valid_namespaced_name(name) or name in potion_names:
            return False
        potion_names.add(name)
    for row in potions:
        base_name = _jget(row, "base_name")
        if base_name is not _ABSENT:
            text = _as_str(base_name)
            if (
                text is None
                or not _valid_minecraft_name(text)
                or f"minecraft:{text}" not in potion_names
            ):
                return False
        effects = _as_arr(_gv(row, "effects"))
        if effects is None:
            return False
        for effect in effects:
            effect_id = _as_str(_gv(effect, "effect_id"))
            effect_registry_id = _integer_number(_gv(effect, "effect_registry_id"))
            duration = _integer_number(_gv(effect, "duration_ticks"))
            amplifier = _integer_number(_gv(effect, "amplifier"))
            if (
                effect_id is None
                or not _valid_namespaced_name(effect_id)
                or effect_id not in effect_names
                or effect_registry_id is None
                or not (0.0 <= effect_registry_id < MOB_EFFECT_COUNT)
                or duration is None
                or duration < 0.0
                or amplifier is None
                or amplifier < 0.0
                or _as_bool(_gv(effect, "ambient")) is None
                or _as_bool(_gv(effect, "visible")) is None
                or _as_bool(_gv(effect, "show_icon")) is None
            ):
                return False
    return True


def _sound_facts_asset_valid(path):
    asset = _load_json(path, 500_000)
    if asset is None:
        return False
    if (
        _as_num(_gv(asset, "format")) != 1.0
        or _as_str(_gv(asset, "minecraft")) != "1.21.1"
        or _as_str(_gv(asset, "jar_sha1")) != VANILLA_SERVER_SHA1
        or _as_str(_gv(asset, "extractor")) != VANILLA_DATA_EXTRACTOR
        or _as_str(_gv(asset, "generated_by")) != VANILLA_DATA_GENERATOR
    ):
        return False
    events = _as_arr(_gv(asset, "sound_events"))
    if events is None or len(events) != SOUND_EVENT_COUNT:
        return False
    names = set()
    for event in events:
        if not isinstance(event, str) or not _valid_minecraft_name(event):
            return False
        if event in names:
            return False
        names.add(event)
    frequencies = _unique_object_entries(_gv(asset, "game_event_frequencies"))
    if frequencies is None or len(frequencies) != GAME_EVENT_FREQUENCY_COUNT:
        return False
    for name, frequency in frequencies:
        value = _integer_number(frequency)
        if (
            not _valid_minecraft_name(name)
            or value is None
            or not (1.0 <= value <= 15.0)
        ):
            return False
    return True


def _binary_runtime_asset_valid(path, rel):
    expected = BINARY_EXPECTED_SIZE.get(rel)
    if expected is None:
        return False
    try:
        data = Path(path).read_bytes()
    except OSError:
        return False
    if len(data) != expected or len(data) < 2:
        return False
    distinct = len(set(data))
    if rel == "assets/block_predicates_1211.bin":
        return data[0] == 0 and data[1] == 31 and distinct > 2
    if rel == "assets/multiface_support_1211.bin":
        return (
            all(byte < 64 for byte in data)
            and data[0] == 0
            and data[1] == 63
            and distinct > 1
        )
    if rel == "assets/mineshaft_support_1211.bin":
        return data[0] == 0 and data[1] == 127 and distinct > 2
    if rel in (
        "assets/collision_shape_full_1211.bin",
        "assets/template_solid_1211.bin",
    ):
        return (
            all(byte in (0, 1) for byte in data)
            and data[0] == 0
            and data[1] == 1
            and distinct == 2
        )
    if rel == "assets/block_state_facts_1211.bin":
        return (
            data[0:6] == bytes([161, 0, 0, 0, 0, 0])
            and data[6:12] == bytes([220, 15, 255, 255, 3, 0])
            and distinct > 8
        )
    if rel == "assets/structure_state_transforms_1211.bin":
        return (
            all(byte == 0 for byte in data[:48])
            and all(
                data[offset : offset + 4] == bytes([0, 0, 0, 1])
                for offset in range(48, 96, 4)
            )
            and distinct > 8
        )
    return False


_ASSET_VALIDATORS = {
    "assets/blocks_1211.json": _canonical_blocks_asset_valid,
    "assets/feature_order_1211.json": _feature_order_asset_valid,
    "assets/item_facts_1211.json": _item_facts_asset_valid,
    "assets/potion_facts_1211.json": _potion_facts_asset_valid,
    "assets/sound_facts_1211.json": _sound_facts_asset_valid,
    "assets/block_behaviour_facts_1211.json": _behaviour_facts_asset_valid,
    "assets/block_entity_facts_1211.json": _block_entity_facts_asset_valid,
    "assets/villager_type_facts_1211.json": _villager_type_facts_asset_valid,
}


def _runtime_asset_file_valid(path, rel):
    try:
        meta = os.lstat(path)
    except OSError:
        return False
    if not stat.S_ISREG(meta.st_mode):
        return False
    validator = _ASSET_VALIDATORS.get(rel)
    if validator is not None:
        return validator(path)
    return _binary_runtime_asset_valid(path, rel)


def _runtime_path_status(root, rel):
    """None when `rel` satisfies the install contract, else the reason."""
    path = Path(root) / rel
    try:
        meta = os.lstat(path)
    except OSError:
        return "missing"
    mode = meta.st_mode
    if stat.S_ISLNK(mode):
        return "is a symlink"
    if rel == "assets/block_states_1211.json":
        if not stat.S_ISREG(mode):
            return "not a regular file"
        if not _canonical_block_state_asset_valid(path):
            return "invalid block-state asset"
        return None
    if rel == "config_packets.bin":
        if not stat.S_ISREG(mode) or meta.st_size < 1024:
            return "missing or under 1024 bytes"
        return None
    if rel == "datapacks/vanilla/pack.mcmeta":
        if not stat.S_ISREG(mode):
            return "not a regular file"
        if not _pack_mcmeta_valid(path):
            return "invalid pack.mcmeta"
        return None
    if rel.startswith("assets/") and (
        rel.endswith(".json") or rel.endswith(".bin")
    ):
        if not stat.S_ISREG(mode):
            return "not a regular file"
        if not _runtime_asset_file_valid(path, rel):
            return "invalid runtime asset"
        return None
    if rel.endswith(".json") or rel.endswith(".bin"):
        if not stat.S_ISREG(mode):
            return "not a regular file"
        return None
    if not stat.S_ISDIR(mode):
        return "not a directory"
    return None


def runtime_data_missing(root):
    """RUNTIME_REQUIRED entries whose install contract is not satisfied."""
    return [
        rel
        for rel in RUNTIME_REQUIRED
        if _runtime_path_status(root, rel) is not None
    ]


def runtime_data_partially_present(root):
    return any(
        os.path.lexists(str(Path(root) / rel)) for rel in RUNTIME_REQUIRED
    )


def validate_runtime_tree(root):
    """Detailed problems for the installed runtime tree (empty = valid)."""
    problems = []
    for rel in RUNTIME_REQUIRED:
        status = _runtime_path_status(root, rel)
        if status is not None:
            problems.append(f"{rel}: {status}")
    return problems


# ---------------------------------------------------------------------------
# Datapack manifest validation — the install-time half of
# tools/vanilla_data/verify_pack.py's contract: structure-provenance.json pins
# the jar and records members_sha256; every recorded member must exist with a
# matching digest and no unmanifested file may live under data/minecraft.
# ---------------------------------------------------------------------------


def _sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _is_hex64(text):
    return (
        isinstance(text, str)
        and len(text) == 64
        and all(c in "0123456789abcdef" for c in text)
    )


def _safe_member_rel(key):
    if not isinstance(key, str) or not key:
        return False
    if key.startswith("/") or "\\" in key:
        return False
    parts = key.split("/")
    return (
        len(parts) > 2
        and parts[0] == "data"
        and parts[1] == "minecraft"
        and all(part not in ("", ".", "..") for part in parts)
    )


def validate_datapack(pack):
    """Problems with `datapacks/vanilla` manifest membership (empty = ok)."""
    problems = []
    pack = Path(pack)
    provenance_path = pack / "structure-provenance.json"
    provenance = _load_json(provenance_path, 1_000_000)
    if provenance is None:
        return ["structure-provenance.json: missing or unparseable"]
    if _as_str(_gv(provenance, "minecraft")) != "1.21.1":
        problems.append("structure-provenance.json: minecraft != 1.21.1")
    if _as_str(_gv(provenance, "server_sha1")) != VANILLA_SERVER_SHA1:
        problems.append("structure-provenance.json: server_sha1 mismatch")
    inner = _gv(provenance, "inner_sha256")
    if not _is_hex64(inner):
        problems.append("structure-provenance.json: inner_sha256 missing/malformed")
    members = _gv(provenance, "members_sha256")
    member_pairs = _as_obj(members)
    if member_pairs is None or not member_pairs:
        problems.append("structure-provenance.json: members_sha256 missing/empty")
        member_pairs = []
    member_map = {}
    for key, digest in member_pairs:
        if not _safe_member_rel(key):
            problems.append(f"members_sha256: unsafe member path {key!r}")
            continue
        if not any(key.startswith(p + "/") for p in DATAPACK_MEMBER_PREFIXES):
            problems.append(f"members_sha256: member outside canonical prefixes {key!r}")
            continue
        if not _is_hex64(digest):
            problems.append(f"members_sha256: malformed digest for {key!r}")
            continue
        member_map[key] = digest

    # Every recorded member: present, regular, non-symlink, hash-exact.
    for key in sorted(member_map):
        target = pack.joinpath(*PurePosixPath(key).parts)
        try:
            meta = os.lstat(target)
        except OSError:
            problems.append(f"member missing: {key}")
            continue
        if stat.S_ISLNK(meta.st_mode) or not stat.S_ISREG(meta.st_mode):
            problems.append(f"member not a regular file: {key}")
            continue
        got = _sha256_file(target)
        if got != member_map[key]:
            problems.append(f"member hash mismatch: {key}")

    # No unmanifested content under data/minecraft (files and symlinks).
    data_root = pack / "data" / "minecraft"
    installed = set()
    if data_root.is_dir():
        for dirpath, dirnames, filenames in os.walk(data_root, followlinks=False):
            for name in dirnames + filenames:
                entry = Path(dirpath) / name
                rel = entry.relative_to(pack).as_posix()
                try:
                    meta = os.lstat(entry)
                except OSError:
                    problems.append(f"unreadable datapack entry: {rel}")
                    continue
                if stat.S_ISLNK(meta.st_mode):
                    problems.append(f"symlink in datapack tree: {rel}")
                    continue
                if stat.S_ISREG(meta.st_mode):
                    installed.add(rel)
                elif not stat.S_ISDIR(meta.st_mode):
                    problems.append(f"special file in datapack tree: {rel}")
    for rel in sorted(installed - set(member_map)):
        problems.append(f"unmanifested datapack file: {rel}")
    for rel in sorted(set(member_map) - installed):
        problems.append(f"manifest member absent on disk: {rel}")

    # The climate tree carries its own jar provenance.
    tree = _load_json(pack / "multi_noise_biome_tree.json", 4_000_000)
    if tree is None:
        problems.append("multi_noise_biome_tree.json: missing or unparseable")
    else:
        provenance_block = _gv(tree, "_provenance")
        if _as_str(_gv(provenance_block, "server_sha1")) != VANILLA_SERVER_SHA1:
            problems.append("multi_noise_biome_tree.json: _provenance.server_sha1 mismatch")
        keys = {k for k, _ in tree.pairs} if isinstance(tree, _JObj) else set()
        if not {"overworld", "nether"} <= keys:
            problems.append("multi_noise_biome_tree.json: missing overworld/nether presets")
    return problems


# ---------------------------------------------------------------------------
# Installed-tree validators — what a correct install must look like on disk.
# ---------------------------------------------------------------------------


def _sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def _read_bytes(path):
    try:
        return Path(path).read_bytes()
    except OSError:
        return None


def _is_regular_file(path):
    try:
        meta = os.lstat(path)
    except OSError:
        return False
    return stat.S_ISREG(meta.st_mode)


def _is_executable(path):
    try:
        meta = os.stat(path)
    except OSError:
        return False
    return bool(meta.st_mode & 0o111)


def _parse_iso8601(text):
    from datetime import datetime
    try:
        return datetime.fromisoformat(text)
    except (ValueError, TypeError):
        return None


def _check_actions_within(report_paths, sandbox, label, problems):
    sandbox_real = Path(sandbox).resolve()
    for raw in report_paths:
        resolved = Path(raw).resolve()
        try:
            resolved.relative_to(sandbox_real)
        except ValueError:
            problems.append(f"{label}: report action escapes sandbox: {raw}")


def _check_report(stdout, command, sandbox, problems):
    """Parse the --json report; returns the parsed doc or None."""
    text = stdout.strip()
    if not text:
        problems.append(f"{command}: empty stdout (expected --json report)")
        return None
    try:
        report = json.loads(text)
    except json.JSONDecodeError as exc:
        problems.append(f"{command}: --json report is not valid JSON: {exc}")
        return None
    if not isinstance(report, dict):
        problems.append(f"{command}: --json report is not an object")
        return None
    if report.get("command") != command:
        problems.append(
            f"{command}: report command is {report.get('command')!r}"
        )
    actions = report.get("actions")
    if not isinstance(actions, list):
        problems.append(f"{command}: report actions is not an array")
        return report
    paths = []
    for entry in actions:
        if not isinstance(entry, dict):
            problems.append(f"{command}: malformed action entry {entry!r}")
            continue
        path = entry.get("path")
        action = entry.get("action")
        if not isinstance(path, str) or not isinstance(action, str):
            problems.append(f"{command}: malformed action entry {entry!r}")
            continue
        paths.append(path)
    _check_actions_within(paths, sandbox, command, problems)
    return report


def _top_level_set(directory):
    try:
        return {p.name for p in Path(directory).iterdir()}
    except OSError:
        return set()


def _validate_version_json(path, version_id, inherits, ctx, problems):
    doc = _default_json(path)
    if doc is None:
        problems.append(f"version JSON missing/unparseable: {path}")
        return
    checks = {
        "id": version_id,
        "inheritsFrom": inherits,
        "type": "release",
        "mainClass": BOOTSTRAP_MAIN_CLASS,
    }
    for key, want in checks.items():
        if _as_str(_gv(doc, key)) != want:
            problems.append(f"version JSON {key} is {_gv(doc, key)!r}, expected {want!r}")
    for key in ("releaseTime", "time"):
        stamp = _as_str(_gv(doc, key))
        if stamp is None or _parse_iso8601(stamp) is None:
            problems.append(f"version JSON {key} is not ISO-8601: {stamp!r}")
    libraries = _as_arr(_gv(doc, "libraries"))
    if libraries is None or len(libraries) != 1:
        problems.append("version JSON libraries is not the single bootstrapper entry")
    else:
        lib = libraries[0]
        if _as_str(_gv(lib, "name")) != BOOTSTRAP_LIBRARY_COORD:
            problems.append(
                f"version JSON library name is {_gv(lib, 'name')!r}"
            )
    arguments = _gv(doc, "arguments")
    jvm = _as_arr(_gv(arguments, "jvm"))
    if jvm is None:
        problems.append("version JSON arguments.jvm missing (client pin expected)")
        return
    bin_arg = None
    sha_arg = None
    for arg in jvm:
        if isinstance(arg, str) and arg.startswith("-Dmegu.clientBin="):
            bin_arg = arg[len("-Dmegu.clientBin="):]
        elif isinstance(arg, str) and arg.startswith("-Dmegu.clientSha256="):
            sha_arg = arg[len("-Dmegu.clientSha256="):]
    if bin_arg is None:
        problems.append("version JSON lacks -Dmegu.clientBin")
    else:
        target = Path(bin_arg)
        if not _is_regular_file(target):
            problems.append(f"version JSON clientBin does not exist: {bin_arg}")
        else:
            digest = _sha256_file(target)
            if sha_arg is None:
                problems.append("version JSON lacks -Dmegu.clientSha256")
            elif sha_arg != digest:
                problems.append(
                    f"version JSON clientSha256 {sha_arg} != sha256({bin_arg}) {digest}"
                )
            elif ctx.client_bin is not None and digest != ctx.client_sha256:
                problems.append(
                    "version JSON clientSha256 does not match the staged source payload"
                )
    if sha_arg is not None and not _is_hex64(sha_arg):
        problems.append(f"version JSON clientSha256 is not 64-hex: {sha_arg!r}")


def _validate_profiles_file(path, version_id, display_name, original_bytes, problems):
    doc = _default_json(path)
    if doc is None:
        problems.append(f"profiles file missing/unparseable: {path}")
        return
    profiles = _gv(doc, "profiles")
    entry = _gv(profiles, version_id)
    if entry is None:
        problems.append(f"profiles file lacks entry {version_id}: {path}")
        return
    expected = {
        "name": display_name,
        "type": "custom",
        "lastVersionId": version_id,
        "icon": "Furnace",
    }
    for key, want in expected.items():
        if _as_str(_gv(entry, key)) != want:
            problems.append(
                f"profile {version_id} {key} is {_gv(entry, key)!r}, expected {want!r}"
            )
    for key in ("created", "lastUsed"):
        stamp = _as_str(_gv(entry, key))
        if stamp is None or _parse_iso8601(stamp) is None:
            problems.append(f"profile {version_id} {key} is not ISO-8601")
    if _as_num(_gv(doc, "version")) != 3.0:
        problems.append(f"profiles file version is {_gv(doc, 'version')!r}, expected 3")
    if original_bytes is not None:
        backup = Path(str(path) + ".bak")
        if not backup.is_file():
            problems.append(f"missing profiles backup: {backup}")
        elif _read_bytes(backup) != original_bytes:
            problems.append(f"profiles backup does not hold pre-edit bytes: {backup}")


def _validate_client_install(mc_dir, ctx, problems, runtime_expected=True):
    mc_dir = Path(mc_dir)
    version_id = "megu-1.21.1"
    _validate_version_json(
        mc_dir / "versions" / version_id / f"{version_id}.json",
        version_id,
        "1.21.1",
        ctx,
        problems,
    )
    # Staged client binary + sibling server binary in <mc>/bin.
    bin_dir = mc_dir / "bin"
    client_name = Path(ctx.client_bin).name if ctx.client_bin else "megu-client-gpu"
    staged_client = bin_dir / client_name
    if not _is_regular_file(staged_client):
        problems.append(f"staged client missing: {staged_client}")
    elif _read_bytes(staged_client) != _read_bytes(ctx.client_bin):
        problems.append("staged client bytes differ from --client-bin source")
    if os.name == "posix" and _is_regular_file(staged_client) and not _is_executable(
        staged_client
    ):
        problems.append(f"staged client is not executable: {staged_client}")
    sibling = Path(ctx.client_bin).parent / "megu" if ctx.client_bin else None
    staged_sibling = bin_dir / "megu"
    if sibling is not None and _is_regular_file(sibling):
        if not _is_regular_file(staged_sibling):
            problems.append(f"staged sibling megu missing: {staged_sibling}")
        elif _read_bytes(staged_sibling) != _read_bytes(sibling):
            problems.append("staged sibling megu bytes differ from source")
    elif _is_regular_file(staged_sibling):
        problems.append(f"unexpected staged sibling megu: {staged_sibling}")
    # Bootstrapper library under the Maven layout.
    if ctx.bootstrap_jar is not None:
        lib = mc_dir / "libraries" / BOOTSTRAP_LIBRARY_REL
        if not _is_regular_file(lib):
            problems.append(f"bootstrapper library missing: {lib}")
        else:
            source = _read_bytes(ctx.bootstrap_jar)
            staged = _read_bytes(lib)
            if source is None or staged != source:
                problems.append("bootstrapper library bytes differ from --bootstrap-jar")
            if len(staged or b"") >= MAX_BOOTSTRAP_JAR_BYTES:
                problems.append("bootstrapper library exceeds 32 KiB budget")
    # Launcher profiles: entry present, foreign entries preserved, .bak intact.
    std_path = mc_dir / LAUNCHER_PROFILES_FILE
    store_path = mc_dir / LAUNCHER_PROFILES_STORE_FILE
    _validate_profiles_file(
        std_path, version_id, "Megu (1.21.1)",
        ctx.seeded_profiles_std, problems,
    )
    if ctx.seeded_profiles_store is not None:
        _validate_profiles_file(
            store_path, version_id, "Megu (1.21.1)",
            ctx.seeded_profiles_store, problems,
        )
    else:
        if store_path.exists():
            problems.append(
                f"unexpected store profiles file created: {store_path}"
            )
    # Pre-existing foreign state must survive byte-identical.
    if ctx.seeded_profiles_std is not None:
        doc = _default_json(std_path)
        if doc is not None:
            foreign = _gv(_gv(doc, "profiles"), "foreign")
            if foreign is None:
                problems.append("foreign profile entry was not preserved")
            elif _as_str(_gv(foreign, "name")) != "Foreign Profile":
                problems.append("foreign profile entry was modified")
        vanilla = mc_dir / "versions" / "1.21.1" / "1.21.1.json"
        if ctx.seeded_vanilla_json is not None and (
            _read_bytes(vanilla) != ctx.seeded_vanilla_json
        ):
            problems.append("pre-existing vanilla version JSON was modified")
    # Runtime tree contract.
    if runtime_expected:
        problems.extend(
            f"runtime: {p}" for p in validate_runtime_tree(mc_dir)
        )
        problems.extend(
            f"datapack: {p}" for p in validate_datapack(mc_dir / "datapacks" / "vanilla")
        )
        if (mc_dir / "megu-runtime").exists():
            problems.append("unexpected megu-runtime cache directory after install")
    else:
        # --no-runtime-data: the install must not materialize runtime payload.
        for rel in ("assets", "datapacks", "config_packets.bin", "megu-runtime"):
            if os.path.lexists(mc_dir / rel):
                problems.append(
                    f"--no-runtime-data install created runtime payload: {rel}"
                )


def _validate_server_install(server_dir, ctx, problems, runtime_expected=True):
    server_dir = Path(server_dir)
    staged = server_dir / "megu"
    if not _is_regular_file(staged):
        problems.append(f"staged server binary missing: {staged}")
    elif _read_bytes(staged) != _read_bytes(ctx.server_bin):
        problems.append("staged server binary bytes differ from --server-bin")
    if os.name == "posix" and _is_regular_file(staged) and not _is_executable(staged):
        problems.append(f"staged server binary is not executable: {staged}")
    eula = server_dir / "eula.txt"
    eula_bytes = _read_bytes(eula)
    if eula_bytes is None:
        problems.append("eula.txt missing")
    else:
        text = eula_bytes.decode("utf-8", errors="replace")
        if "eula=false" not in text:
            problems.append("eula.txt does not carry eula=false")
        if "eula=true" in text.replace("eula=false", ""):
            problems.append("eula.txt was auto-accepted (eula=true present)")
    props = server_dir / "server.properties"
    props_bytes = _read_bytes(props)
    if props_bytes is None:
        problems.append("server.properties missing")
    elif ctx.seeded_server_properties is not None and props_bytes != ctx.seeded_server_properties:
        problems.append("pre-existing server.properties was overwritten")
    run_sh = server_dir / "run.sh"
    sh_bytes = _read_bytes(run_sh)
    if sh_bytes is None:
        problems.append("run.sh missing")
    else:
        if b"\r" in sh_bytes:
            problems.append("run.sh is not LF-only")
        if not sh_bytes.startswith(b"#!/bin/sh"):
            problems.append("run.sh missing shebang")
        if b"eula=true" not in sh_bytes:
            problems.append("run.sh lacks the EULA gate")
    bat = _read_bytes(server_dir / "run.bat")
    if bat is None:
        problems.append("run.bat missing")
    else:
        if b"\r\n" not in bat or b"megu.exe %*" not in bat:
            problems.append("run.bat malformed (CRLF/megu.exe %* expected)")
        if b"eula=true" not in bat:
            problems.append("run.bat lacks the EULA gate")
    for name in ("start.sh", "start.bat", "README-SERVER.txt"):
        if not (server_dir / name).is_file():
            problems.append(f"{name} missing")
    # <level-name>/datapacks follows server.properties (default "world").
    level_name = "world"
    if props_bytes is not None:
        for line in props_bytes.decode("utf-8", errors="replace").splitlines():
            if line.startswith("level-name="):
                level_name = line.split("=", 1)[1].strip() or "world"
    for folder in SERVER_STANDARD_FOLDERS + (f"{level_name}/datapacks",):
        if not (server_dir / folder).is_dir():
            problems.append(f"standard folder missing: {folder}")
    if runtime_expected:
        problems.extend(
            f"runtime: {p}" for p in validate_runtime_tree(server_dir)
        )
        problems.extend(
            f"datapack: {p}"
            for p in validate_datapack(server_dir / "datapacks" / "vanilla")
        )


def _validate_portable_install(portable_dir, ctx, problems):
    portable_dir = Path(portable_dir)
    exe_suffix = ".exe" if os.name == "nt" else ""
    installer_staged = portable_dir / f"megu-installer{exe_suffix}"
    if not _is_regular_file(installer_staged):
        problems.append(f"portable megu-installer missing: {installer_staged}")
    elif _read_bytes(installer_staged) != _read_bytes(ctx.installer_path):
        problems.append("portable megu-installer bytes differ from the executed installer")
    staged = {
        f"megu{exe_suffix}": ctx.server_bin,
        f"megu-client-gpu{exe_suffix}": ctx.client_bin,
        "megu-bootstrapper.jar": ctx.bootstrap_jar,
    }
    for name, source in staged.items():
        if source is None:
            continue
        target = portable_dir / name
        if not _is_regular_file(target):
            problems.append(f"portable {name} missing")
        elif _read_bytes(target) != _read_bytes(source):
            problems.append(f"portable {name} bytes differ from source")
        elif os.name == "posix" and not _is_executable(target):
            problems.append(f"portable {name} is not executable")
    readme = _read_bytes(portable_dir / "README.txt")
    if readme is None or b"Megu portable install" not in readme:
        problems.append("portable README.txt missing or malformed")
    expected = {
        f"megu-installer{exe_suffix}",
        f"megu{exe_suffix}",
        f"megu-client-gpu{exe_suffix}",
        "megu-bootstrapper.jar",
        "README.txt",
    }
    extra = _top_level_set(portable_dir) - expected
    missing = expected - _top_level_set(portable_dir)
    for name in sorted(extra):
        problems.append(f"portable bundle has unexpected entry: {name}")
    for name in sorted(missing):
        problems.append(f"portable bundle is missing entry: {name}")


def _validate_prism_install(instances_dir, ctx, problems):
    instances_dir = Path(instances_dir)
    instance = instances_dir / "Megu-1.21.1"
    game_dir = instance / ".minecraft"
    cfg = _read_bytes(instance / "instance.cfg")
    if cfg is None:
        problems.append("instance.cfg missing")
    else:
        text = cfg.decode("utf-8", errors="replace")
        for needle in ("InstanceType=OneSix", "name=Megu 1.21.1", "OverrideCommands=false"):
            if needle not in text:
                problems.append(f"instance.cfg lacks {needle!r}")
    mmc = _default_json(instance / "mmc-pack.json")
    if mmc is None:
        problems.append("mmc-pack.json missing/unparseable")
    else:
        if _as_num(_gv(mmc, "formatVersion")) != 1.0:
            problems.append("mmc-pack.json formatVersion != 1")
        components = _as_arr(_gv(mmc, "components"))
        if components is None or len(components) != 2:
            problems.append("mmc-pack.json components is not [minecraft, bootstrapper]")
        else:
            first, second = components
            if (
                _as_str(_gv(first, "uid")) != "net.minecraft"
                or _as_str(_gv(first, "version")) != "1.21.1"
                or _as_bool(_gv(first, "important")) is not True
            ):
                problems.append("mmc-pack.json minecraft component wrong")
            if (
                _as_str(_gv(second, "uid")) != BOOTSTRAP_PATCH_UID
                or _as_str(_gv(second, "version")) != PRISM_BOOTSTRAP_VERSION
                or _as_str(_gv(second, "cachedName")) != PRISM_BOOTSTRAP_NAME
            ):
                problems.append("mmc-pack.json bootstrapper component wrong")
    patch = _default_json(instance / "patches" / BOOTSTRAP_PATCH_FILE)
    if patch is None:
        problems.append(f"{BOOTSTRAP_PATCH_FILE} missing/unparseable")
    else:
        if _as_str(_gv(patch, "uid")) != BOOTSTRAP_PATCH_UID:
            problems.append("bootstrap patch uid wrong")
        if _as_str(_gv(patch, "mainClass")) != BOOTSTRAP_MAIN_CLASS:
            problems.append("bootstrap patch mainClass wrong")
        libraries = _as_arr(_gv(patch, "libraries"))
        if libraries is None or len(libraries) != 1:
            problems.append("bootstrap patch libraries malformed")
        else:
            lib = libraries[0]
            if _as_str(_gv(lib, "name")) != BOOTSTRAP_LIBRARY_COORD:
                problems.append("bootstrap patch library coordinate wrong")
            if _as_str(_gv(lib, "MMC-hint")) != "local":
                problems.append("bootstrap patch MMC-hint != local")
            if _as_str(_gv(lib, "MMC-filename")) != PRISM_BOOTSTRAP_LIBRARY_FILE:
                problems.append("bootstrap patch MMC-filename wrong")
        jvm = _as_arr(_gv(patch, "+jvmArgs"))
        if jvm is None:
            problems.append("bootstrap patch lacks +jvmArgs")
        else:
            bin_arg = None
            sha_arg = None
            for arg in jvm:
                if isinstance(arg, str) and arg.startswith("-Dmegu.clientBin="):
                    bin_arg = arg[len("-Dmegu.clientBin="):]
                elif isinstance(arg, str) and arg.startswith("-Dmegu.clientSha256="):
                    sha_arg = arg[len("-Dmegu.clientSha256="):]
            if bin_arg is None:
                problems.append("bootstrap patch lacks -Dmegu.clientBin")
            elif not _is_regular_file(bin_arg):
                problems.append(f"bootstrap patch clientBin does not exist: {bin_arg}")
            if sha_arg is not None:
                target = Path(bin_arg) if bin_arg else None
                if target is not None and _is_regular_file(target):
                    if sha_arg != _sha256_file(target):
                        problems.append("bootstrap patch clientSha256 mismatch")
                elif not _is_hex64(sha_arg):
                    problems.append(f"bootstrap patch clientSha256 malformed: {sha_arg!r}")
    jar = instance / "libraries" / PRISM_BOOTSTRAP_LIBRARY_FILE
    if not _is_regular_file(jar):
        problems.append(f"prism bootstrapper jar missing: {jar}")
    elif _read_bytes(jar) != _read_bytes(ctx.bootstrap_jar):
        problems.append("prism bootstrapper jar bytes differ from source")
    staged_client = game_dir / "bin" / "megu-client"
    if not _is_regular_file(staged_client):
        problems.append(f"prism staged client missing: {staged_client}")
    elif _read_bytes(staged_client) != _read_bytes(ctx.client_bin):
        problems.append("prism staged client bytes differ from --client-bin")
    for folder in CLIENT_STANDARD_FOLDERS:
        if not (game_dir / folder).is_dir():
            problems.append(f"prism .minecraft folder missing: {folder}")
    problems.extend(
        f"runtime: {p}" for p in validate_runtime_tree(game_dir)
    )
    problems.extend(
        f"datapack: {p}"
        for p in validate_datapack(game_dir / "datapacks" / "vanilla")
    )
    expected_instance = {".minecraft", "instance.cfg", "libraries", "mmc-pack.json", "patches"}
    extra = _top_level_set(instance) - expected_instance
    for name in sorted(extra):
        problems.append(f"prism instance has unexpected entry: {name}")
    extra_top = _top_level_set(instances_dir) - {"Megu-1.21.1"}
    for name in sorted(extra_top):
        problems.append(f"instances dir has unexpected entry: {name}")


# ---------------------------------------------------------------------------
# Sandbox runner
# ---------------------------------------------------------------------------


class Ctx:
    def __init__(self, installer, runtime_dir, sandbox, payloads):
        self.installer = installer
        self.installer_path = Path(installer)
        self.runtime_dir = Path(runtime_dir) if runtime_dir else None
        self.sandbox = Path(sandbox)
        self.payloads = payloads
        self.client_bin = payloads["client_bin"]
        self.server_bin = payloads["server_bin"]
        self.bootstrap_jar = payloads["bootstrap_jar"]
        self.client_sha256 = _sha256_file(self.client_bin)
        self.seeded_profiles_std = None
        self.seeded_profiles_store = None
        self.seeded_vanilla_json = None
        self.seeded_server_properties = None
        self.runtime_source_problems = []


def _child_env(sandbox):
    env = dict(os.environ)
    env.pop("APPIMAGE", None)
    env["MEGU_NO_AUTO_FETCH"] = "1"
    env["MEGU_HEADLESS"] = "1"
    env["HOME"] = str(sandbox / "home")
    env["TMPDIR"] = str(sandbox / "tmp")
    for key in (
        "MEGU_VANILLA_SERVER_JAR",
        "MEGU_BLOCKS_JSON",
        "MEGU_FABRIC_MAPPINGS",
        "MEGU_GITHUB_REPO",
        "MEGU_RELEASE_TAG",
    ):
        env.pop(key, None)
    (sandbox / "home").mkdir(parents=True, exist_ok=True)
    (sandbox / "tmp").mkdir(parents=True, exist_ok=True)
    return env


def _run_installer(ctx, args, cwd):
    argv = [str(ctx.installer), *args]
    try:
        result = subprocess.run(
            argv,
            cwd=str(cwd),
            env=_child_env(ctx.sandbox),
            text=True,
            capture_output=True,
            timeout=180,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        return None, "", f"failed to execute installer: {exc}"
    return result.returncode, result.stdout, result.stderr


def _copy_runtime_file(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)


def _assert_no_symlinks(path):
    path = Path(path)
    try:
        meta = os.lstat(path)
    except OSError:
        return
    if stat.S_ISLNK(meta.st_mode):
        raise ValueError(f"runtime source contains a symlink: {path}")
    if stat.S_ISDIR(meta.st_mode):
        for dirpath, dirnames, filenames in os.walk(path, followlinks=False):
            for name in dirnames + filenames:
                entry = Path(dirpath) / name
                if stat.S_ISLNK(os.lstat(entry).st_mode):
                    raise ValueError(f"runtime source contains a symlink: {entry}")


def seed_runtime_tree(source_root, target_root):
    """Copy exactly the install contract's runtime payload.

    Mirrors RUNTIME_OUTPUT_MAPPINGS: the whole datapacks/vanilla tree plus the
    listed asset files and config_packets.bin. Generator scratch
    (megu-runtime/, reports/, vanilla_data_manifest.json) is not part of the
    installed contract and is never copied. Symlinks in the source are
    rejected: the install contract accepts only regular files and directories,
    so a linked source would silently change what is being validated.
    """
    source_root = Path(source_root)
    target_root = Path(target_root)
    pack_source = source_root / "datapacks" / "vanilla"
    _assert_no_symlinks(pack_source)
    for rel in RUNTIME_REQUIRED:
        if rel.startswith("datapacks/"):
            continue
        _assert_no_symlinks(source_root / rel)
    if pack_source.is_dir():
        shutil.copytree(pack_source, target_root / "datapacks" / "vanilla")
    for rel in RUNTIME_REQUIRED:
        if rel.startswith("datapacks/"):
            continue
        source = source_root / rel
        if source.is_file():
            _copy_runtime_file(source, target_root / rel)
        elif source.is_dir():
            shutil.copytree(source, target_root / rel)


def _write_json(path, doc):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")


def _seed_client_state(mc_dir, ctx):
    """Pre-existing Official-Launcher state the install must preserve."""
    versions = mc_dir / "versions" / "1.21.1"
    _write_json(
        versions / "1.21.1.json",
        {
            "id": "1.21.1",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "inheritsFrom": "com.mojang:1.21.1",
        },
    )
    ctx.seeded_vanilla_json = _read_bytes(versions / "1.21.1.json")
    std_profiles = {
        "profiles": {
            "foreign": {
                "name": "Foreign Profile",
                "type": "custom",
                "lastVersionId": "1.21.1",
                "nested": {"keep": [1, 2, {"x": "y"}]},
            }
        },
        "selectedProfile": "foreign",
        "version": 3,
    }
    store_profiles = {
        "profiles": {"store-one": {"name": "Store Profile", "type": "custom"}},
        "version": 3,
    }
    std_path = mc_dir / LAUNCHER_PROFILES_FILE
    store_path = mc_dir / LAUNCHER_PROFILES_STORE_FILE
    _write_json(std_path, std_profiles)
    _write_json(store_path, store_profiles)
    ctx.seeded_profiles_std = _read_bytes(std_path)
    ctx.seeded_profiles_store = _read_bytes(store_path)


def _scenario_client(ctx, runtime=True, seed_runtime=None):
    name = "client" if runtime else "client-no-runtime-data"
    mc_dir = ctx.sandbox / name / ".minecraft"
    mc_dir.mkdir(parents=True)
    _seed_client_state(mc_dir, ctx)
    if seed_runtime is None:
        seed_runtime = runtime
    if seed_runtime:
        seed_runtime_tree(ctx.runtime_dir, mc_dir)
    args = [
        "client",
        "--minecraft-dir", str(mc_dir),
        "--mc-version", "1.21.1",
        "--client-bin", str(ctx.client_bin),
        "--client-sha256", ctx.client_sha256,
        "--bootstrap-jar", str(ctx.bootstrap_jar),
        "--json",
    ]
    if not runtime:
        args.append("--no-runtime-data")
    rc, out, err = _run_installer(ctx, args, ctx.sandbox)
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"installer exited {rc}: {err.strip()[:400]}"]
    problems = []
    _check_report(out, "client", ctx.sandbox, problems)
    _validate_client_install(mc_dir, ctx, problems, runtime_expected=runtime)
    return name, ("FAIL" if problems else "PASS"), problems


def _scenario_client_missing_runtime(ctx):
    name = "client-missing-runtime"
    mc_dir = ctx.sandbox / name / ".minecraft"
    rc, _out, err = _run_installer(
        ctx,
        ["client", "--minecraft-dir", str(mc_dir), "--json"],
        ctx.sandbox,
    )
    problems = []
    if rc is None:
        problems.append(err)
    elif rc == 0:
        problems.append("installer accepted a fresh install with no runtime data and no consent flag")
    else:
        if "runtime data is missing" not in err:
            problems.append(f"refusal did not name the runtime-data contract: {err.strip()[:300]}")
        if (mc_dir / "versions" / "megu-1.21.1").exists():
            problems.append("refused install still wrote the version directory")
    return name, ("FAIL" if problems else "PASS"), problems


def _scenario_client_partial_runtime(ctx):
    name = "client-partial-runtime"
    mc_dir = ctx.sandbox / name / ".minecraft"
    mc_dir.mkdir(parents=True)
    _seed_client_state(mc_dir, ctx)
    seed_runtime_tree(ctx.runtime_dir, mc_dir)
    victim = mc_dir / "assets" / "sound_facts_1211.json"
    if victim.exists():
        victim.unlink()
    rc, _out, err = _run_installer(
        ctx,
        ["client", "--minecraft-dir", str(mc_dir), "--json"],
        ctx.sandbox,
    )
    problems = []
    if rc is None:
        problems.append(err)
    elif rc == 0:
        problems.append("installer accepted a half-installed runtime tree")
    else:
        if "incomplete" not in err:
            problems.append(f"refusal did not report the incomplete tree: {err.strip()[:300]}")
        if (mc_dir / "versions" / "megu-1.21.1").exists():
            problems.append("refused install still wrote the version directory")
    return name, ("FAIL" if problems else "PASS"), problems


def _scenario_server(ctx):
    name = "server"
    server_dir = ctx.sandbox / name / "megu-server"
    server_dir.mkdir(parents=True)
    ctx.seeded_server_properties = (
        b"server-port=25999\nlevel-name=megu-world\nmotd=E2E Sandbox\n"
    )
    (server_dir / "server.properties").write_bytes(ctx.seeded_server_properties)
    seed_runtime_tree(ctx.runtime_dir, server_dir)
    rc, out, err = _run_installer(
        ctx,
        [
            "server",
            "--dir", str(server_dir),
            "--mc-version", "1.21.1",
            "--server-bin", str(ctx.server_bin),
            "--json",
        ],
        ctx.sandbox,
    )
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"installer exited {rc}: {err.strip()[:400]}"]
    problems = []
    _check_report(out, "server", ctx.sandbox, problems)
    _validate_server_install(server_dir, ctx, problems)
    return name, ("FAIL" if problems else "PASS"), problems


def _scenario_portable(ctx):
    name = "portable"
    portable_dir = ctx.sandbox / name / "bundle"
    rc, out, err = _run_installer(
        ctx,
        [
            "portable",
            "--dir", str(portable_dir),
            "--client-bin", str(ctx.client_bin),
            "--bootstrap-jar", str(ctx.bootstrap_jar),
            "--server-bin", str(ctx.server_bin),
            "--json",
        ],
        ctx.sandbox,
    )
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"installer exited {rc}: {err.strip()[:400]}"]
    problems = []
    _check_report(out, "portable", ctx.sandbox, problems)
    _validate_portable_install(portable_dir, ctx, problems)
    return name, ("FAIL" if problems else "PASS"), problems


def _scenario_prism(ctx):
    name = "prism"
    instances_dir = ctx.sandbox / name / "instances"
    instances_dir.mkdir(parents=True)
    runtime_root = instances_dir / "Megu-1.21.1" / ".minecraft"
    runtime_root.mkdir(parents=True)
    seed_runtime_tree(ctx.runtime_dir, runtime_root)
    rc, out, err = _run_installer(
        ctx,
        [
            "prism",
            "--instances-dir", str(instances_dir),
            "--mc-version", "1.21.1",
            "--client-bin", str(ctx.client_bin),
            "--client-sha256", ctx.client_sha256,
            "--bootstrap-jar", str(ctx.bootstrap_jar),
            "--json",
        ],
        ctx.sandbox,
    )
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"installer exited {rc}: {err.strip()[:400]}"]
    problems = []
    _check_report(out, "prism", ctx.sandbox, problems)
    _validate_prism_install(instances_dir, ctx, problems)
    return name, ("FAIL" if problems else "PASS"), problems


SCENARIOS = {
    "client": _scenario_client,
    "client-no-runtime-data": lambda ctx: _scenario_client(ctx, runtime=False),
    "client-missing-runtime": _scenario_client_missing_runtime,
    "client-partial-runtime": _scenario_client_partial_runtime,
    "server": _scenario_server,
    "portable": _scenario_portable,
    "prism": _scenario_prism,
}
RUNTIME_SCENARIOS = {"client", "server", "prism", "client-partial-runtime"}


def _make_synthetic_payloads(payload_dir):
    payload_dir.mkdir(parents=True, exist_ok=True)
    payloads = {}
    for name, marker in (
        ("megu-client-gpu", b"megu-e2e synthetic client payload\n"),
        ("megu", b"#!/bin/sh\necho megu-e2e synthetic server payload\n"),
    ):
        path = payload_dir / name
        path.write_bytes(marker)
        path.chmod(0o755)
        payloads[name] = path
    jar = payload_dir / "megu-bootstrapper.jar"
    import zipfile
    with zipfile.ZipFile(jar, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\n")
        archive.writestr("net/megu/launcher/Main.class", b"\xca\xfe\xba\xbe")
    payloads["megu-bootstrapper.jar"] = jar
    return payloads


def run_scenarios(ctx, only=None):
    results = []
    names = list(SCENARIOS) if only is None else [n for n in only if n in SCENARIOS]
    unknown = set(only or ()) - set(SCENARIOS)
    for name in unknown:
        results.append((name, "FAIL", [f"unknown scenario {name!r}"]))
    for name in names:
        if name in RUNTIME_SCENARIOS and ctx.runtime_dir is None:
            results.append(
                (name, "SKIP", ["MEGU_E2E_RUNTIME_DIR is not set"])
            )
            continue
        fn = SCENARIOS[name]
        try:
            results.append(fn(ctx))
        except Exception as exc:  # harness bugs must fail closed, not crash
            results.append((name, "FAIL", [f"harness error: {exc!r}"]))
    return results


# ---------------------------------------------------------------------------
# Fake installer — a contract-faithful stand-in used only by --self-test. It
# imports this module for the runtime-data check so the self-test exercises the
# same validator the harness applies post-install.
# ---------------------------------------------------------------------------

FAKE_INSTALLER_TEMPLATE = '''#!/usr/bin/env python3
"""Fake megu-installer for installer_e2e --self-test. Contract-faithful."""
import json
import os
from pathlib import Path
import shutil
import stat
import sys

sys.path.insert(0, {tools_dir!r})
import installer_e2e as e2e

EXE = ".exe" if os.name == "nt" else ""
SABOTAGE = os.environ.get("MEGU_FAKE_SABOTAGE", "")


def fail(msg):
    sys.stderr.write("megu-installer: " + msg + "\\n")
    sys.exit(1)


def parse(argv):
    cli = {{"command": None, "minecraft_dir": None, "instances_dir": None,
            "dir": None, "mc_version": "1.21.1", "client_bin": None,
            "client_sha256": None, "bootstrap_jar": None, "server_bin": None,
            "no_runtime_data": False, "no_profile": False, "json": False}}
    i = 0
    while i < len(argv):
        a = argv[i]
        if a in ("client", "prism", "server", "portable", "uninstall"):
            cli["command"] = a
        elif a in ("--minecraft-dir", "--instances-dir", "--dir", "--client-bin",
                   "--bootstrap-jar", "--server-bin", "--mc-version",
                   "--client-sha256"):
            i += 1
            cli[a[2:].replace("-", "_")] = argv[i]
        elif a == "--no-runtime-data":
            cli["no_runtime_data"] = True
        elif a == "--no-profile":
            cli["no_profile"] = True
        elif a == "--json":
            cli["json"] = True
        else:
            fail("unrecognized argument " + a)
        i += 1
    if cli["command"] is None:
        fail("missing subcommand")
    return cli


def ensure_runtime(root, cli):
    if SABOTAGE == "skip-runtime":
        return
    if cli["no_runtime_data"]:
        sys.stderr.write("megu-installer: warning: installing without runtime data\\n")
        return
    missing = e2e.runtime_data_missing(root)
    if not missing:
        return
    if e2e.runtime_data_partially_present(root):
        fail("integrated-singleplayer runtime data at {{}} is incomplete (missing {{}}). "
             "Refusing to overwrite or silently continue".format(root, ", ".join(missing)))
    fail("integrated-singleplayer runtime data is missing ({{}}). Refusing a silent "
         "half-install. Rerun with --accept-eula".format(", ".join(missing)))


def stage(src, dst, executable=True):
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dst)
    if executable:
        os.chmod(dst, 0o755)


def tamper_runtime(root):
    if SABOTAGE == "drop-runtime-asset":
        victim = Path(root) / "assets" / "villager_type_facts_1211.json"
        if victim.exists():
            victim.unlink()
    elif SABOTAGE == "corrupt-blocks":
        victim = Path(root) / "assets" / "blocks_1211.json"
        if victim.exists():
            victim.write_text("[]")
    elif SABOTAGE in ("omit-datapack-member", "bad-member-bytes"):
        base = Path(root) / "datapacks" / "vanilla" / "data" / "minecraft"
        files = sorted(p for p in base.rglob("*") if p.is_file())
        if files:
            if SABOTAGE == "omit-datapack-member":
                files[0].unlink()
            else:
                with open(files[0], "ab") as fh:
                    fh.write(b"x")


def write_json(path, doc):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(doc) + "\\n")


def upsert_profiles(path, version_id, display, original):
    if original is not None:
        bak = Path(str(path) + ".bak")
        if not bak.exists():
            bak.write_bytes(original)
    try:
        doc = json.loads(path.read_text())
        members = doc if isinstance(doc, dict) else {{}}
    except Exception:
        members = {{}}
    profiles = members.get("profiles")
    if not isinstance(profiles, dict):
        profiles = {{}}
        members["profiles"] = profiles
    entry = profiles.get(version_id)
    if not isinstance(entry, dict):
        entry = {{}}
        profiles[version_id] = entry
    entry.setdefault("name", display)
    entry.setdefault("type", "custom")
    entry["lastUsed"] = "2025-01-01T00:00:00+00:00"
    entry["lastVersionId"] = version_id
    entry.setdefault("icon", "Furnace")
    entry.setdefault("created", "2025-01-01T00:00:00+00:00")
    members["version"] = 3
    write_json(path, members)


def version_json(version_id, inherits, pin_bin, pin_sha):
    doc = {{
        "id": version_id,
        "inheritsFrom": inherits,
        "type": "release",
        "mainClass": e2e.BOOTSTRAP_MAIN_CLASS,
        "releaseTime": "2025-01-01T00:00:00+00:00",
        "time": "2025-01-01T00:00:00+00:00",
        "libraries": [{{"name": e2e.BOOTSTRAP_LIBRARY_COORD}}],
    }}
    if pin_bin or pin_sha:
        jvm = []
        if pin_bin:
            jvm.append("-Dmegu.clientBin=" + pin_bin)
        if pin_sha:
            jvm.append("-Dmegu.clientSha256=" + pin_sha)
        doc["arguments"] = {{"jvm": jvm}}
    return doc


def client_pin(cli):
    pin_bin = cli["client_bin"]
    pin_sha = cli["client_sha256"]
    if pin_bin:
        pin_bin = os.path.realpath(pin_bin)
        if not pin_sha:
            pin_sha = e2e._sha256_file(pin_bin)
    return pin_bin, pin_sha


def recorded_pin(pin_bin, pin_sha):
    if SABOTAGE == "bad-client-bin":
        pin_bin = "/nonexistent/megu-client-gpu"
    return pin_bin, pin_sha


def cmd_client(cli):
    mc = Path(cli["minecraft_dir"])
    ensure_runtime(mc, cli)
    actions = []
    version_id = "megu-" + cli["mc_version"]
    pin_bin, pin_sha = client_pin(cli)
    if cli["client_bin"] and not cli["no_profile"]:
        bindir = mc / "bin"
        bindir.mkdir(parents=True, exist_ok=True)
        staged_bin = bindir / Path(cli["client_bin"]).name
        stage(cli["client_bin"], staged_bin)
        actions.append({{"path": str(staged_bin), "action": "staged"}})
        sibling = Path(cli["client_bin"]).parent / "megu"
        if sibling.is_file():
            stage(sibling, bindir / "megu")
        pin_bin = os.path.realpath(staged_bin)
    if cli["bootstrap_jar"]:
        lib = mc / "libraries" / e2e.BOOTSTRAP_LIBRARY_REL
        stage(cli["bootstrap_jar"], lib, executable=False)
        actions.append({{"path": str(lib), "action": "staged"}})
    if not cli["no_profile"]:
        vpath = mc / "versions" / version_id / (version_id + ".json")
        if SABOTAGE != "omit-version-json":
            rec_bin, rec_sha = recorded_pin(pin_bin, pin_sha)
            write_json(vpath, version_json(version_id, cli["mc_version"], rec_bin, rec_sha))
            actions.append({{"path": str(vpath), "action": "created"}})
        for name in (e2e.LAUNCHER_PROFILES_FILE, e2e.LAUNCHER_PROFILES_STORE_FILE):
            p = mc / name
            if name == e2e.LAUNCHER_PROFILES_STORE_FILE and not p.exists():
                continue
            original = p.read_bytes() if p.exists() else None
            vid = "megu-9.9.9" if SABOTAGE == "bad-profile" else version_id
            upsert_profiles(p, vid, "Megu (" + cli["mc_version"] + ")", original)
            actions.append({{"path": str(p), "action": "updated" if original else "created"}})
    tamper_runtime(mc)
    report = {{"command": "client", "dir": str(mc), "mc_version": cli["mc_version"],
              "summary": "Installed " + version_id,
              "actions": actions}}
    emit(cli, report)


def cmd_server(cli):
    d = Path(cli["dir"])
    ensure_runtime(d, cli)
    actions = []
    if cli["server_bin"]:
        dest_name = "megu.exe" if cli["server_bin"].lower().endswith(".exe") else "megu"
        stage(cli["server_bin"], d / dest_name)
        actions.append({{"path": str(d / dest_name), "action": "staged"}})
    eula = d / "eula.txt"
    if not eula.exists():
        eula.write_text(e2e.EULA_BODY)
        actions.append({{"path": str(eula), "action": "created"}})
    props = d / "server.properties"
    if props.exists():
        seeded_props = props.read_bytes()
        level = "world"
        for line in seeded_props.decode().splitlines():
            if line.startswith("level-name="):
                level = line.split("=", 1)[1].strip() or "world"
    else:
        props.write_text(e2e.SERVER_PROPERTIES_STARTER)
        actions.append({{"path": str(props), "action": "created"}})
        level = "world"
    for folder in e2e.SERVER_STANDARD_FOLDERS + (level + "/datapacks",):
        (d / folder).mkdir(parents=True, exist_ok=True)
    for name, body, executable in (
        ("run.sh", e2e.RUN_SH, True), ("run.bat", e2e.RUN_BAT, False),
        ("start.sh", e2e.START_SH, True), ("start.bat", e2e.START_BAT, True),
        ("README-SERVER.txt", e2e.SERVER_README, False),
    ):
        p = d / name
        if not p.exists():
            p.write_bytes(body.encode())
            if executable:
                os.chmod(p, 0o755)
            actions.append({{"path": str(p), "action": "created"}})
    tamper_runtime(d)
    emit(cli, {{"command": "server", "dir": str(d), "mc_version": cli["mc_version"],
               "summary": "Installed megu server launcher", "actions": actions}})


def cmd_portable(cli):
    d = Path(cli["dir"])
    d.mkdir(parents=True, exist_ok=True)
    actions = []
    me = Path(__file__).resolve()
    stage(me, d / ("megu-installer" + EXE))
    actions.append({{"path": str(d / ("megu-installer" + EXE)), "action": "staged"}})
    for stem, explicit, dest in (
        ("megu", cli["server_bin"], "megu" + EXE),
        ("megu-client-gpu", cli["client_bin"], "megu-client-gpu" + EXE),
        ("megu-bootstrapper.jar", cli["bootstrap_jar"], "megu-bootstrapper.jar"),
    ):
        src = explicit
        if src is None:
            for base in (me.parent, Path.cwd()):
                cand = base / (stem + EXE if not stem.endswith(".jar") else stem)
                if cand.is_file():
                    src = str(cand)
                    break
        if src:
            stage(src, d / dest)
            actions.append({{"path": str(d / dest), "action": "staged"}})
        else:
            sys.stderr.write("[megu-installer] warning: " + stem + " not found\\n")
    (d / "README.txt").write_text(e2e.PORTABLE_README)
    actions.append({{"path": str(d / "README.txt"), "action": "created"}})
    emit(cli, {{"command": "portable", "dir": str(d), "mc_version": cli["mc_version"],
               "summary": "Staged portable Megu install", "actions": actions}})


def cmd_prism(cli):
    instances = Path(cli["instances_dir"])
    instance = instances / ("Megu-" + cli["mc_version"])
    game = instance / ".minecraft"
    ensure_runtime(game, cli)
    actions = []
    pin_bin, pin_sha = client_pin(cli)
    staged_bin = None
    if cli["client_bin"]:
        bindir = game / "bin" if cli["bootstrap_jar"] else instance / "bin"
        client_name = (
            "megu-client.exe"
            if cli["client_bin"].lower().endswith(".exe")
            else "megu-client"
        )
        stage(cli["client_bin"], bindir / client_name)
        staged_bin = bindir / client_name
        actions.append({{"path": str(staged_bin), "action": "staged"}})
    if cli["bootstrap_jar"]:
        stage(cli["bootstrap_jar"], instance / "libraries" / e2e.PRISM_BOOTSTRAP_LIBRARY_FILE,
              executable=False)
        actions.append({{"path": str(instance / "libraries"), "action": "staged"}})
        patch = {{
            "formatVersion": 1.0,
            "uid": e2e.BOOTSTRAP_PATCH_UID,
            "name": e2e.PRISM_BOOTSTRAP_NAME,
            "version": e2e.PRISM_BOOTSTRAP_VERSION,
            "order": 5.0,
            "requires": [{{"uid": "net.minecraft", "equals": cli["mc_version"]}}],
            "mainClass": e2e.BOOTSTRAP_MAIN_CLASS,
            "libraries": [{{"name": e2e.BOOTSTRAP_LIBRARY_COORD, "MMC-hint": "local",
                            "MMC-filename": e2e.PRISM_BOOTSTRAP_LIBRARY_FILE}}],
        }}
        rec_bin, rec_sha = recorded_pin(pin_bin, pin_sha)
        if rec_bin or rec_sha:
            jvm = []
            if rec_bin:
                jvm.append("-Dmegu.clientBin=" + rec_bin)
            if rec_sha:
                jvm.append("-Dmegu.clientSha256=" + rec_sha)
            patch["+jvmArgs"] = jvm
        write_json(instance / "patches" / e2e.BOOTSTRAP_PATCH_FILE, patch)
        actions.append({{"path": str(instance / "patches"), "action": "created"}})
    components = [{{"uid": "net.minecraft", "version": cli["mc_version"],
                   "important": True}}]
    if cli["bootstrap_jar"]:
        components.append({{"uid": e2e.BOOTSTRAP_PATCH_UID,
                            "version": e2e.PRISM_BOOTSTRAP_VERSION,
                            "cachedName": e2e.PRISM_BOOTSTRAP_NAME,
                            "cachedVersion": e2e.PRISM_BOOTSTRAP_VERSION,
                            "cachedRequires": [{{"uid": "net.minecraft",
                                                 "equals": cli["mc_version"]}}]}})
    write_json(instance / "mmc-pack.json",
               {{"formatVersion": 1.0, "components": components}})
    actions.append({{"path": str(instance / "mmc-pack.json"), "action": "created"}})
    cfg = "[General]\\nInstanceType=OneSix\\nname=Megu " + cli["mc_version"] + "\\n"
    if staged_bin is not None and not cli["bootstrap_jar"]:
        cfg += "OverrideCommands=true\\nWrapperCommand=\\"" + str(staged_bin) + "\\"\\n"
    else:
        cfg += "OverrideCommands=false\\n"
    (instance / "instance.cfg").write_text(cfg)
    actions.append({{"path": str(instance / "instance.cfg"), "action": "created"}})
    for folder in e2e.CLIENT_STANDARD_FOLDERS:
        (game / folder).mkdir(parents=True, exist_ok=True)
    actions.append({{"path": str(game), "action": "created"}})
    tamper_runtime(game)
    emit(cli, {{"command": "prism", "dir": str(instances), "mc_version": cli["mc_version"],
               "summary": "Installed Prism instance", "actions": actions}})


def emit(cli, report):
    if cli["json"]:
        sys.stdout.write(json.dumps(report) + "\\n")
    else:
        sys.stdout.write(report["summary"] + "\\n")


def main():
    cli = parse(sys.argv[1:])
    if cli["command"] == "client":
        if cli["minecraft_dir"] is None and cli["dir"]:
            cli["minecraft_dir"] = cli["dir"]
        cmd_client(cli)
    elif cli["command"] == "server":
        cmd_server(cli)
    elif cli["command"] == "portable":
        cmd_portable(cli)
    elif cli["command"] == "prism":
        cmd_prism(cli)
    else:
        fail("uninstall is not implemented by the fake installer")


if __name__ == "__main__":
    main()
'''


def _write_fake_installer(path):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        FAKE_INSTALLER_TEMPLATE.format(tools_dir=str(TOOLS_DIR))
    )
    path.chmod(0o755)
    return path


# ---------------------------------------------------------------------------
# Synthetic runtime tree — the Python port of the Rust test fixtures in
# megu_installer.rs (runtime_blocks_json, write_block_states_asset,
# write_valid_binary_assets, write_minimal_runtime_tree) plus a real
# structure-provenance.json whose members_sha256 covers the synthetic
# datapack members, so the manifest-membership check is exercised too.
# ---------------------------------------------------------------------------


def _values_json(prefix, count):
    return "[" + ",".join(f'"{prefix}{i}"' for i in range(count)) + "]"


def _synthetic_blocks_json():
    parts = ["["]
    first = 0
    p41 = _values_json("v", 41)
    p5 = _values_json("w", 5)
    for block_id in range(BLOCK_COUNT):
        count = 25_625 if block_id == 0 else 1
        if block_id == 0:
            name = "air"
            states = (
                '[{"name":"p41","type":"enum","num_values":41,"values":'
                + p41
                + '},{"name":"p5a","type":"enum","num_values":5,"values":'
                + p5
                + '},{"name":"p5b","type":"enum","num_values":5,"values":'
                + p5
                + '},{"name":"p5c","type":"enum","num_values":5,"values":'
                + p5
                + '},{"name":"p5d","type":"enum","num_values":5,"values":'
                + p5
                + "}]"
            )
        else:
            name = {1: "stone", BLOCK_COUNT - 1: "heavy_core"}.get(
                block_id, f"block{block_id}"
            )
            states = "[]"
        if block_id:
            parts.append(",")
        parts.append(
            '{{"id":{},"name":"{}","hardness":1.0,"resistance":1.0,'
            '"stackSize":64,"defaultState":{},"minStateId":{},"maxStateId":{},'
            '"states":{},"drops":[]}}'.format(
                block_id, name, first, first, first + count - 1, states
            )
        )
        first += count
    parts.append("]")
    return "".join(parts)


def _synthetic_block_states_json():
    rows = []
    start = 0
    for block_id in range(BLOCK_COUNT):
        if block_id in (0, 1):
            count = 1
        elif block_id == 2:
            count = 25_624
        elif block_id == BLOCK_COUNT - 1:
            count = 2
        else:
            count = 1
        name = {0: "minecraft:air", 1: "minecraft:stone"}.get(
            block_id,
            "minecraft:heavy_core" if block_id == BLOCK_COUNT - 1 else f"minecraft:block{block_id}",
        )
        rows.append(f'["{name}",{start},{count}]')
        start += count
    assert start == BLOCK_STATE_COUNT
    flags = [8] * BLOCK_STATE_COUNT
    flags[0] = 3
    luminance = [0] * BLOCK_STATE_COUNT
    luminance[1] = 1
    light_block = [0] * BLOCK_STATE_COUNT
    light_block[1] = 1
    full_sides = [63] * BLOCK_STATE_COUNT
    collision = ["[0]"] * BLOCK_STATE_COUNT
    collision[0] = "[]"
    return (
        '{"format":1,"minecraft":"1.21.1","jar_sha1":"'
        + VANILLA_SERVER_SHA1
        + '","blocks":['
        + ",".join(rows)
        + '],"luminance":['
        + ",".join(map(str, luminance))
        + '],"light_block":['
        + ",".join(map(str, light_block))
        + '],"flags":['
        + ",".join(map(str, flags))
        + '],"full_sides":['
        + ",".join(map(str, full_sides))
        + '],"shapes":[{"min":[0.0,0.0,0.0],"max":[1.0,1.0,1.0]}],'
        '"collision_shapes":['
        + ",".join(collision)
        + "]}"
    )


def _synthetic_feature_order_json():
    out = ["{"]
    for dim_index, (dimension, biome_count, step_count, feature_count) in enumerate(
        _FEATURE_ORDER
    ):
        if dim_index:
            out.append(",")
        biomes = []
        for index in range(biome_count):
            if dimension == "overworld" and index == 0:
                biomes.append('"minecraft:mushroom_fields"')
            else:
                biomes.append(f'"minecraft:{dimension}_biome{index}"')
        features = []
        for index in range(feature_count):
            if dimension == "end" and index == 0:
                features.append('"minecraft:end_island_decorated"')
            else:
                features.append(f'"minecraft:{dimension}_feature{index}"')
        steps = [[] for _ in range(step_count)]
        for index, feature in enumerate(features):
            steps[index % step_count].append(feature)
        steps_json = ",".join(
            "[" + ",".join(step) + "]" for step in steps
        )
        out.append(
            '"{}":{{"biomes":[{}],"steps":[{}]}}'.format(
                dimension, ",".join(biomes), steps_json
            )
        )
    out.append("}")
    return "".join(out)


def _synthetic_behaviour_facts_json():
    out = [
        '{"format":1,"extractor_version":8,"generated_by":"'
        + BEHAVIOUR_FACTS_GENERATOR
        + '","minecraft":"1.21.1","jar_sha1":"'
        + VANILLA_SERVER_SHA1
        + '","blocks":['
    ]
    for index in range(BLOCK_COUNT):
        if index:
            out.append(",")
        out.append(
            '{{"name":"block{}","pushReaction":"normal","instrument":"harp",'
            '"blockEntityType":null,"containerSlots":0,"friction":0.6,'
            '"openSound":null,"closeSound":null,'
            '"redstoneComponent":false,"blocksMotion":false,"shapeCheckBlock":false,'
            '"overridesUpdateShape":false,"randomizableContainer":false,'
            '"legacyIronGolemFloorBlocked":false}}'.format(index)
        )
    out.append('],"items":[')
    for index in range(ITEM_COUNT):
        if index:
            out.append(",")
        out.append(
            '{{"name":"item{}","nutrition":0,"saturation":0.0,'
            '"composterChance":null,"burnTicks":0}}'.format(index)
        )
    # The four `v8` document tables, in the fixture's own vocabulary: every id names a block
    # the `blocks` section above already carries, so the validator's membership check has
    # something to agree with.
    out.append('],"basalt_columns_cannot_place_on":["block0"],')
    out.append('"blackstone_replacements":{"block0":"block1"},')
    out.append('"boss_bar_colors":["color0","color1"],')
    out.append('"chat_formattings":["format0","format1","format2"]}')
    return "".join(out)


def _synthetic_item_facts_json():
    out = [
        '{"format":1,"minecraft":"1.21.1","jar_sha1":"'
        + VANILLA_SERVER_SHA1
        + '","extractor":"' + VANILLA_DATA_EXTRACTOR + '","generated_by":"'
        + VANILLA_DATA_GENERATOR
        + '","items":['
    ]
    for index in range(ITEM_COUNT):
        if index:
            out.append(",")
        out.append(f'[{index},"minecraft:item{index}",64,0,1]')
    out.append('],"instruments":[')
    for index in range(INSTRUMENT_COUNT):
        if index:
            out.append(",")
        out.append(f'[{index},"minecraft:instrument{index}"]')
    out.append(
        '],"attribute_modifiers":{"minecraft:item0":[{"attribute":"minecraft:generic.attack_damage",'
        '"id":"minecraft:base_attack_damage","amount":1.0,"operation":"add_value","slot":"mainhand"}]},'
        '"food_effects":{"minecraft:item0":[{"effect_id":"minecraft:effect0","duration_ticks":1,'
        '"amplifier":0,"probability":1.0,"ambient":false,"show_particles":true,"show_icon":true}]},'
        '"tools":{"minecraft:item0":{"default_mining_speed":1.0,"damage_per_block":1,'
        '"rules":[{"blocks":["#minecraft:mineable/pickaxe"],"speed":1.0,"correct_for_drops":true}]}},'
        '"block_attack":{"minecraft:item0":"not_creative"},'
        '"equipment_slots":{"minecraft:item0":"head"}}'
    )
    return "".join(out)


def _synthetic_potion_facts_json():
    out = [
        '{"schema":"megu.potion_facts.v1","format":1,"minecraft_version":"1.21.1",'
        '"protocol_version":767,"provenance":{"extractor":"' + VANILLA_DATA_EXTRACTOR + '",'
        '"generated_by":"' + VANILLA_DATA_GENERATOR + '","jar_sha1":"'
        + VANILLA_SERVER_SHA1
        + '","minecraft":"1.21.1"},"mob_effects":['
    ]
    for index in range(MOB_EFFECT_COUNT):
        if index:
            out.append(",")
        out.append(
            '{{"registry_id":{},"id":"minecraft:effect{}","color":0,'
            '"is_instantenous":false,"category":"beneficial"}}'.format(index, index)
        )
    out.append('],"potions":[')
    for index in range(POTION_COUNT):
        if index:
            out.append(",")
        out.append(
            '{{"registry_id":{},"id":"minecraft:potion{}","effects":[]}}'.format(index, index)
        )
    out.append("]}")
    return "".join(out)


def _synthetic_sound_facts_json():
    out = [
        '{"format":1,"minecraft":"1.21.1","jar_sha1":"'
        + VANILLA_SERVER_SHA1
        + '","extractor":"' + VANILLA_DATA_EXTRACTOR + '","generated_by":"'
        + VANILLA_DATA_GENERATOR
        + '","sound_events":['
    ]
    out.append(",".join(f'"entity.event{i}"' for i in range(SOUND_EVENT_COUNT)))
    out.append('],"game_event_frequencies":{')
    out.append(
        ",".join(f'"event{i}":{i % 15 + 1}' for i in range(GAME_EVENT_FREQUENCY_COUNT))
    )
    out.append("}}")
    return "".join(out)


def _synthetic_block_entity_facts_json():
    out = [
        '{"extractor":"' + BLOCK_ENTITY_FACTS_GENERATOR + '","extractor_version":1,'
        '"minecraft":"1.21.1","jar_sha1":"' + VANILLA_SERVER_SHA1 + '","types":['
    ]
    out.append(",".join(f'"minecraft:type{i}"' for i in range(BLOCK_ENTITY_TYPE_COUNT)))
    out.append('],"tags":["CgA="],"states":{')
    out.append(
        ",".join(f'"{i * 7 + 1}":[0,-1]' for i in range(BLOCK_ENTITY_STATE_COUNT))
    )
    out.append('},"blocks":["chest","furnace"]}')
    return "".join(out)


def _synthetic_villager_type_facts_json():
    out = [
        '{"format":1,"extractor":"' + VILLAGER_TYPE_FACTS_GENERATOR + '",'
        '"extractor_version":1,"minecraft":"1.21.1","jar_sha1":"'
        + VANILLA_SERVER_SHA1
        + '","villager_type_order":['
    ]
    out.append(",".join(f'"type{i}"' for i in range(VILLAGER_TYPE_COUNT)))
    out.append('],"villager_profession_order":[')
    out.append(",".join(f'"profession{i}"' for i in range(VILLAGER_PROFESSION_COUNT)))
    out.append('],"biome_to_villager_type":{')
    out.append(
        ",".join(
            f'"minecraft:biome{i}":"type{i % VILLAGER_TYPE_COUNT}"'
            for i in range(VILLAGER_TYPE_BIOME_COUNT)
        )
    )
    out.append('},"default_villager_type":"type0"}')
    return "".join(out)


def _synthetic_binary_assets(root):
    assets = Path(root) / "assets"
    assets.mkdir(parents=True, exist_ok=True)
    predicates = bytearray([31] * BLOCK_STATE_COUNT)
    predicates[0] = 0
    predicates[2] = 30
    (assets / "block_predicates_1211.bin").write_bytes(bytes(predicates))
    facts = bytearray(BLOCK_STATE_COUNT * 6)
    for index in range(len(facts)):
        facts[index] = index % 251
    facts[0:6] = bytes([161, 0, 0, 0, 0, 0])
    facts[6:12] = bytes([220, 15, 255, 255, 3, 0])
    (assets / "block_state_facts_1211.bin").write_bytes(bytes(facts))
    collision = bytearray([1] * BLOCK_STATE_COUNT)
    collision[0] = 0
    (assets / "collision_shape_full_1211.bin").write_bytes(bytes(collision))
    mineshaft = bytearray([127] * BLOCK_STATE_COUNT)
    mineshaft[0] = 0
    mineshaft[2] = 1
    (assets / "mineshaft_support_1211.bin").write_bytes(bytes(mineshaft))
    multiface = bytearray([63] * BLOCK_STATE_COUNT)
    multiface[0] = 0
    multiface[2] = 1
    (assets / "multiface_support_1211.bin").write_bytes(bytes(multiface))
    transforms = bytearray(BLOCK_STATE_COUNT * 12 * 4)
    for index in range(96, len(transforms)):
        transforms[index] = index % 251
    for offset in range(48, 96, 4):
        transforms[offset : offset + 4] = bytes([0, 0, 0, 1])
    (assets / "structure_state_transforms_1211.bin").write_bytes(bytes(transforms))
    template = bytearray([1] * BLOCK_STATE_COUNT)
    template[0] = 0
    (assets / "template_solid_1211.bin").write_bytes(bytes(template))


# Synthetic datapack members: a small but real manifest — every file under
# data/minecraft is hashed into members_sha256, mirroring
# vanilla_structure_assets.py's contract at toy scale.
SYNTHETIC_DATAPACK_MEMBERS = {
    "data/minecraft/worldgen/biome/synthetic_plains.json": b'{"type":"minecraft:the_void"}\n',
    "data/minecraft/worldgen/biome/synthetic_cherry_grove.json": b'{"type":"minecraft:the_void"}\n',
    "data/minecraft/worldgen/configured_feature/synthetic_tree.json": b'{"type":"minecraft:tree"}\n',
    "data/minecraft/dimension_type/synthetic_overworld.json": b'{"ultrawarm":false}\n',
    "data/minecraft/structure/synthetic_village.nbt": b"\x0a\x00synthetic-structure\x00",
    "data/minecraft/tags/block/synthetic_logs.json": b'{"values":["minecraft:oak_log"]}\n',
    "data/minecraft/tags/worldgen/biome/synthetic_spooky.json": b'{"values":[]}\n',
    "data/minecraft/advancement/synthetic_root.json": b'{"display":{}}\n',
    "data/minecraft/recipe/synthetic_stick.json": b'{"type":"minecraft:crafting_shaped"}\n',
}


def _synthetic_datapack(root):
    pack = Path(root) / "datapacks" / "vanilla"
    members = {}
    for rel, content in SYNTHETIC_DATAPACK_MEMBERS.items():
        target = pack / PurePosixPath(rel)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)
        members[rel] = _sha256_bytes(content)
    # Dirs the installer requires even with no member files of their own.
    for rel in (
        "datapacks/vanilla/data/minecraft/worldgen/biome",
        "datapacks/vanilla/data/minecraft/dimension_type",
        "datapacks/vanilla/data/minecraft/tags/block",
        "datapacks/vanilla/data/minecraft/tags/worldgen",
        "datapacks/vanilla/data/minecraft/structure",
    ):
        (Path(root) / rel).mkdir(parents=True, exist_ok=True)
    provenance = {
        "minecraft": "1.21.1",
        "server_sha1": VANILLA_SERVER_SHA1,
        "inner_sha256": _sha256_bytes(b"synthetic-inner-jar"),
        "members_sha256": members,
    }
    _write_json(pack / "structure-provenance.json", provenance)
    _write_json(
        pack / "multi_noise_biome_tree.json",
        {
            "_provenance": {
                "minecraft": "1.21.1",
                "server_sha1": VANILLA_SERVER_SHA1,
                "exporter_sha256": _sha256_bytes(b"synthetic-exporter"),
            },
            "overworld": {"_type": "leaf", "biome": "minecraft:plains", "parameters": []},
            "nether": {"_type": "leaf", "biome": "minecraft:nether_wastes", "parameters": []},
        },
    )
    _write_json(
        pack / "pack.mcmeta",
        {"pack": {"pack_format": 48, "description": "synthetic e2e pack"}},
    )


def write_synthetic_runtime_tree(root):
    root = Path(root)
    (root / "assets").mkdir(parents=True, exist_ok=True)
    (root / "config_packets.bin").write_bytes(bytes([1]) * 1024)
    _synthetic_datapack(root)
    (root / "assets" / "block_states_1211.json").write_text(
        _synthetic_block_states_json(), encoding="utf-8"
    )
    (root / "assets" / "blocks_1211.json").write_text(
        _synthetic_blocks_json(), encoding="utf-8"
    )
    _synthetic_binary_assets(root)
    (root / "assets" / "feature_order_1211.json").write_text(
        _synthetic_feature_order_json(), encoding="utf-8"
    )
    (root / "assets" / "item_facts_1211.json").write_text(
        _synthetic_item_facts_json(), encoding="utf-8"
    )
    (root / "assets" / "potion_facts_1211.json").write_text(
        _synthetic_potion_facts_json(), encoding="utf-8"
    )
    (root / "assets" / "sound_facts_1211.json").write_text(
        _synthetic_sound_facts_json(), encoding="utf-8"
    )
    (root / "assets" / "block_behaviour_facts_1211.json").write_text(
        _synthetic_behaviour_facts_json(), encoding="utf-8"
    )
    (root / "assets" / "block_entity_facts_1211.json").write_text(
        _synthetic_block_entity_facts_json(), encoding="utf-8"
    )
    (root / "assets" / "villager_type_facts_1211.json").write_text(
        _synthetic_villager_type_facts_json(), encoding="utf-8"
    )
    return root


# ---------------------------------------------------------------------------
# Self-test
# ---------------------------------------------------------------------------


def _expect(cond, label, failures):
    if cond:
        print(f"  ok   {label}")
    else:
        print(f"  FAIL {label}")
        failures.append(label)


def _self_test_unit(failures):
    print("== synthetic runtime tree: validators")
    with tempfile.TemporaryDirectory(prefix="megu-e2e-unit-") as tmp:
        tree = write_synthetic_runtime_tree(Path(tmp) / "tree")
        missing = runtime_data_missing(tree)
        _expect(missing == [], f"runtime_data_missing clean (got {missing[:3]})", failures)
        problems = validate_runtime_tree(tree)
        _expect(problems == [], f"validate_runtime_tree clean (got {problems[:3]})", failures)
        pack_problems = validate_datapack(tree / "datapacks" / "vanilla")
        _expect(pack_problems == [], f"validate_datapack clean (got {pack_problems[:3]})", failures)

        tamper_root = Path(tmp) / "tamper"
        shutil.copytree(tree, tamper_root)

        def _clear(target):
            if target.is_dir() and not target.is_symlink():
                shutil.rmtree(target)
            elif target.exists() or target.is_symlink():
                target.unlink()

        def tamper(rel, mutate):
            target = tamper_root / rel
            if mutate == "delete":
                _clear(target)
                return
            if mutate == "dir":
                _clear(target)
                target.mkdir(parents=True)
                return
            if target.is_dir() and not target.is_symlink():
                _clear(target)
            target.parent.mkdir(parents=True, exist_ok=True)
            if mutate == "empty":
                target.write_bytes(b"")
            elif mutate == "zeros":
                target.write_bytes(bytes(2048))
            elif mutate == "bad-json":
                target.write_text("{not json", encoding="utf-8")
            elif mutate == "truncate-blocks":
                target.write_text("[]", encoding="utf-8")
            elif mutate == "wrong-sha":
                text = target.read_text(encoding="utf-8")
                target.write_text(
                    text.replace(VANILLA_SERVER_SHA1, "0" * 40, 1), encoding="utf-8"
                )
            elif mutate == "append":
                with open(target, "ab") as fh:
                    fh.write(b"x")

        def restore(rel):
            source = tree / rel
            target = tamper_root / rel
            _clear(target)
            if source.is_dir():
                shutil.copytree(source, target)
            elif source.is_file():
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, target)

        cases = [
            ("config_packets.bin", "delete", "config_packets.bin"),
            ("assets/blocks_1211.json", "bad-json", "assets/blocks_1211.json"),
            ("assets/blocks_1211.json", "truncate-blocks", "assets/blocks_1211.json"),
            ("assets/item_facts_1211.json", "wrong-sha", "assets/item_facts_1211.json"),
            ("assets/potion_facts_1211.json", "wrong-sha", "assets/potion_facts_1211.json"),
            ("assets/sound_facts_1211.json", "wrong-sha", "assets/sound_facts_1211.json"),
            ("assets/block_behaviour_facts_1211.json", "wrong-sha", "assets/block_behaviour_facts_1211.json"),
            ("assets/block_entity_facts_1211.json", "wrong-sha", "assets/block_entity_facts_1211.json"),
            ("assets/villager_type_facts_1211.json", "wrong-sha", "assets/villager_type_facts_1211.json"),
            ("assets/block_predicates_1211.bin", "zeros", "assets/block_predicates_1211.bin"),
            ("assets/block_state_facts_1211.bin", "append", "assets/block_state_facts_1211.bin"),
            ("assets/feature_order_1211.json", "bad-json", "assets/feature_order_1211.json"),
            ("datapacks/vanilla/pack.mcmeta", "bad-json", "datapacks/vanilla/pack.mcmeta"),
            ("datapacks/vanilla/data/minecraft/worldgen/biome", "delete", "datapacks/vanilla/data/minecraft/worldgen/biome"),
            ("config_packets.bin", "dir", "config_packets.bin"),
        ]
        for rel, mutate, expected in cases:
            tamper(rel, mutate)
            missing = runtime_data_missing(tamper_root)
            _expect(
                expected in missing,
                f"missing_runtime_data catches {rel} -> {mutate} (missing={missing[:4]})",
                failures,
            )
            restore(rel)
        _expect(
            runtime_data_missing(tamper_root) == [],
            "tamper tree restored clean",
            failures,
        )

        # Datapack manifest tamper cases on a fresh copy.
        pack_root = Path(tmp) / "pack-tamper"
        shutil.copytree(tree / "datapacks" / "vanilla", pack_root)
        clean_problems = validate_datapack(pack_root)
        _expect(clean_problems == [], "datapack clean copy validates", failures)

        member = sorted(SYNTHETIC_DATAPACK_MEMBERS)[0]
        (pack_root / PurePosixPath(member)).unlink()
        problems = validate_datapack(pack_root)
        _expect(
            any("member missing" in p or "manifest member absent" in p for p in problems),
            "datapack catches deleted member",
            failures,
        )
        shutil.copy2(tree / "datapacks" / "vanilla" / PurePosixPath(member), pack_root / PurePosixPath(member))
        extra = pack_root / "data" / "minecraft" / "worldgen" / "biome" / "stray.json"
        extra.write_text("{}", encoding="utf-8")
        problems = validate_datapack(pack_root)
        _expect(
            any("unmanifested" in p for p in problems),
            "datapack catches unmanifested extra file",
            failures,
        )
        extra.unlink()
        with open(pack_root / PurePosixPath(member), "ab") as fh:
            fh.write(b"x")
        problems = validate_datapack(pack_root)
        _expect(
            any("hash mismatch" in p for p in problems),
            "datapack catches member hash drift",
            failures,
        )
        prov = pack_root / "structure-provenance.json"
        doc = json.loads(prov.read_text())
        doc["server_sha1"] = "0" * 40
        prov.write_text(json.dumps(doc))
        problems = validate_datapack(pack_root)
        _expect(
            any("server_sha1" in p for p in problems),
            "datapack catches wrong jar pin",
            failures,
        )
        prov.write_text(json.dumps({
            "minecraft": "1.21.1",
            "server_sha1": VANILLA_SERVER_SHA1,
            "inner_sha256": _sha256_bytes(b"synthetic-inner-jar"),
            "members_sha256": {"data/minecraft/../escape.json": "0" * 64},
        }))
        problems = validate_datapack(pack_root)
        _expect(
            any("unsafe member path" in p for p in problems),
            "datapack catches traversal member path",
            failures,
        )


def _self_test_e2e(failures):
    print("== fake installer end-to-end")
    with tempfile.TemporaryDirectory(prefix="megu-e2e-self-") as tmp:
        base = Path(tmp)
        runtime_tree = write_synthetic_runtime_tree(base / "runtime-src")
        fake = _write_fake_installer(base / "fakebin" / "megu-installer")
        payloads = _make_synthetic_payloads(base / "payloads")

        def make_ctx(sandbox):
            return Ctx(fake, runtime_tree, sandbox, {
                "client_bin": payloads["megu-client-gpu"],
                "server_bin": payloads["megu"],
                "bootstrap_jar": payloads["megu-bootstrapper.jar"],
            })

        def with_sabotage(value, fn):
            old = os.environ.get("MEGU_FAKE_SABOTAGE")
            if value:
                os.environ["MEGU_FAKE_SABOTAGE"] = value
            else:
                os.environ.pop("MEGU_FAKE_SABOTAGE", None)
            try:
                return fn()
            finally:
                if old is None:
                    os.environ.pop("MEGU_FAKE_SABOTAGE", None)
                else:
                    os.environ["MEGU_FAKE_SABOTAGE"] = old

        # Full pass: every scenario against the faithful fake.
        sandbox = base / "run-good"
        sandbox.mkdir()
        results = with_sabotage("", lambda: run_scenarios(make_ctx(sandbox)))
        for name, status, problems in results:
            _expect(
                status == "PASS",
                f"scenario {name}: {status} {problems[:2] if problems else ''}",
                failures,
            )

        # Sabotage matrix: a broken installer must fail the scenario it hits.
        sabotage_cases = [
            ("omit-version-json", "client"),
            ("bad-client-bin", "client"),
            ("bad-profile", "client"),
            ("drop-runtime-asset", "client"),
            ("corrupt-blocks", "client"),
            ("omit-datapack-member", "server"),
            ("bad-member-bytes", "prism"),
            ("omit-datapack-member", "prism"),
        ]
        for sabotage, scenario in sabotage_cases:
            sandbox = base / f"run-{sabotage}-{scenario}"
            sandbox.mkdir()
            results = with_sabotage(
                sabotage,
                lambda sandbox=sandbox, scenario=scenario: run_scenarios(
                    make_ctx(sandbox), only=[scenario]
                ),
            )
            name, status, problems = results[0]
            _expect(
                status == "FAIL",
                f"sabotage {sabotage} on {scenario}: {status} {problems[:2]}",
                failures,
            )

        # skip-runtime: the fake ignores the runtime contract, so the install
        # "succeeds" into a bare .minecraft — post-validation must still fail.
        sandbox = base / "run-skip-runtime"
        sandbox.mkdir()
        mc_dir = sandbox / ".minecraft"
        mc_dir.mkdir(parents=True)
        ctx = make_ctx(sandbox)
        _seed_client_state(mc_dir, ctx)
        problems = []

        def skipped_install():
            rc, out, err = _run_installer(
                ctx,
                ["client", "--minecraft-dir", str(mc_dir), "--json"],
                sandbox,
            )
            if rc != 0:
                problems.append(f"installer exited {rc}: {err.strip()[:300]}")
            else:
                _check_report(out, "client", sandbox, problems)
                _validate_client_install(
                    mc_dir, ctx, problems, runtime_expected=True
                )
            return problems

        with_sabotage("skip-runtime", skipped_install)
        _expect(
            any(p.startswith("runtime:") for p in problems),
            f"skip-runtime sabotage caught post-install ({problems[:2]})",
            failures,
        )


def _self_test_skip(failures):
    print("== observable skip")
    code = _run_live(
        installer="",
        runtime_dir=None,
        sandbox=None,
        only=None,
        keep=False,
    )
    _expect(code == 0, "live run without MEGU_E2E_INSTALLER exits 0", failures)


def self_test():
    failures = []
    _self_test_unit(failures)
    _self_test_e2e(failures)
    _self_test_skip(failures)
    if failures:
        print(f"self-test: FAIL ({len(failures)} check(s))")
        return 1
    print("self-test: all checks passed")
    return 0


# ---------------------------------------------------------------------------
# Live entry point
# ---------------------------------------------------------------------------


def _run_live(installer, runtime_dir, sandbox, only, keep):
    """Run the scenario matrix against resolved inputs.

    `installer` empty => observable SKIP (the harness consumes prebuilt
    artifacts and never builds them). Provided-but-invalid inputs are FAIL.
    """
    if not installer:
        print(
            "SKIP: MEGU_E2E_INSTALLER is not set — the harness consumes a "
            "prebuilt installer and never builds one. Set it (plus "
            "MEGU_E2E_RUNTIME_DIR for the runtime-seeded scenarios) to run."
        )
        return 0
    installer_path = Path(installer)
    if not installer_path.is_file():
        print(f"FAIL: MEGU_E2E_INSTALLER does not name a file: {installer}")
        return 1
    resolved = {}
    for env_key, key in (
        ("MEGU_E2E_CLIENT_BIN", "client_bin"),
        ("MEGU_E2E_SERVER_BIN", "server_bin"),
        ("MEGU_E2E_BOOTSTRAP_JAR", "bootstrap_jar"),
    ):
        value = os.environ.get(env_key)
        if value:
            path = Path(value)
            if not path.is_file():
                print(f"FAIL: {env_key} does not name a file: {value}")
                return 1
            resolved[key] = path
    own_sandbox = sandbox is None
    sandbox_path = Path(sandbox) if sandbox else Path(
        tempfile.mkdtemp(prefix="megu-installer-e2e-")
    )
    sandbox_path.mkdir(parents=True, exist_ok=True)
    synthetic = _make_synthetic_payloads(sandbox_path / "payloads")
    ctx = Ctx(
        installer_path,
        runtime_dir,
        sandbox_path,
        {
            "client_bin": resolved.get("client_bin", synthetic["megu-client-gpu"]),
            "server_bin": resolved.get("server_bin", synthetic["megu"]),
            "bootstrap_jar": resolved.get(
                "bootstrap_jar", synthetic["megu-bootstrapper.jar"]
            ),
        },
    )
    if ctx.runtime_dir is not None:
        ctx.runtime_source_problems = validate_runtime_tree(ctx.runtime_dir)
        ctx.runtime_source_problems += [
            f"datapack: {p}"
            for p in validate_datapack(ctx.runtime_dir / "datapacks" / "vanilla")
        ]
        if ctx.runtime_source_problems:
            print(
                "FAIL: MEGU_E2E_RUNTIME_DIR failed validation before any install:\n  "
                + "\n  ".join(ctx.runtime_source_problems[:20])
            )
            return 1
    try:
        results = run_scenarios(ctx, only=only)
    finally:
        if own_sandbox and not keep:
            shutil.rmtree(sandbox_path, ignore_errors=True)
        elif keep:
            print(f"sandbox kept at {sandbox_path}")
    failures = 0
    for name, status, problems in results:
        print(f"{status:4} {name}")
        for problem in problems:
            print(f"      - {problem}")
        if status == "FAIL":
            failures += 1
    if failures:
        print(f"installer-e2e: {failures} scenario(s) FAILED")
        return 1
    ran = sum(1 for _, s, _ in results if s == "PASS")
    skipped = sum(1 for _, s, _ in results if s == "SKIP")
    print(f"installer-e2e: {ran} passed, {skipped} skipped, 0 failed")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--self-test", action="store_true",
                        help="run the hermetic synthetic-artifact suite")
    parser.add_argument("--keep", action="store_true",
                        help="keep the sandbox directory for inspection")
    parser.add_argument("--sandbox", type=Path, default=None,
                        help="use this directory as the sandbox root")
    parser.add_argument("--only", type=str, default=None,
                        help="comma-separated scenario names to run")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    only = args.only.split(",") if args.only else None
    return _run_live(
        os.environ.get("MEGU_E2E_INSTALLER"),
        os.environ.get("MEGU_E2E_RUNTIME_DIR"),
        args.sandbox,
        only,
        args.keep,
    )


if __name__ == "__main__":
    raise SystemExit(main())
