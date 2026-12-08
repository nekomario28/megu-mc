#!/usr/bin/env python3
"""Registry-driven 1.21.1 differential fuzzer: Vanilla 1.21.1 vs Megu over RCON.

Inspired by Horizon's parity fuzzer, adapted natively for Minecraft Java Edition 1.21.1
(Protocol 767) and Megu's extracted Vanilla 1.21.1 registry JSONs:
  - assets/blocks_1211.json               (all 1,060 blocks + state properties)
  - assets/block_entity_facts_1211.json   (all block-entity block IDs)
  - assets/item_facts_1211.json           (all 1,333 items)
  - assets/component_wire_vectors_1211.json (all 57 data components + SNBT seeds)
  - assets/vanilla_world_facts_1211.json  (all 130 entity types)

Zero hardcoded block/item/entity/component tables.

Fuzz families:
  - blockstate           : /setblock with registry-valid properties + /execute if block + /data get block
  - summon_entity        : /summon with registry entity types + SNBT + /execute if entity + /data get entity
  - give_item_components : /give & /item replace block with registry items + data components + /data get
  - commands             : multi-step seeded command sequences (/fill, /clone, /gamerule, /scoreboard, /execute, /data)

Divergences are parsed (SNBT-aware), clustered by `(family, subject, first_diff_field)`,
and delta-shrunk to minimal reproducing command sequences.
"""

from __future__ import annotations

import argparse
import contextlib
import copy
import json
import os
from pathlib import Path
import random
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any, Callable
import zipfile

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_ASSETS_DIR = ROOT / "assets"
DEFAULT_VANILLA_JAR = Path(os.environ.get("MEGU_VANILLA_JAR", str(ROOT / "server.jar")))
DEFAULT_MEGU_BIN = ROOT / "target/release/megu"
RCON_PASS = "parity_fuzz_rcon"
BOT_NAME = "FuzzBot"

FAMILIES = ("blockstate", "summon_entity", "give_item_components", "commands")


# ---------------------------------------------------------------------------
# 1. Registry Loader (100% data-driven from Vanilla 1.21.1 JSONs)
# ---------------------------------------------------------------------------

def _unwrap_seed_value(seed_snbt: str) -> str | None:
    """Extract `<val>` from component_wire_vectors seed string `{v:<val>}`."""
    s = seed_snbt.strip()
    if s.startswith("{v:") and s.endswith("}"):
        return s[3:-1].strip()
    return None


class Registry1211:
    """Real Vanilla 1.21.1 registries loaded from extracted JSON assets."""

    def __init__(self, assets_dir: Path):
        self.assets_dir = Path(assets_dir)

        # Blocks (1,060 entries)
        blocks_raw = json.loads((self.assets_dir / "blocks_1211.json").read_text("utf-8"))
        self.blocks: list[dict[str, Any]] = []
        self.stateful_blocks: list[dict[str, Any]] = []
        for b in blocks_raw:
            name = b["name"]
            full_id = name if ":" in name else f"minecraft:{name}"
            props: list[tuple[str, list[str]]] = []
            for st in b.get("states") or []:
                vals = [str(v) for v in (st.get("values") or ["true", "false"])]
                props.append((st["name"], vals))
            entry = {"id": full_id, "name": name, "props": props}
            self.blocks.append(entry)
            if props:
                self.stateful_blocks.append(entry)

        # Block entities
        be_path = self.assets_dir / "block_entity_facts_1211.json"
        if be_path.is_file():
            be_raw = json.loads(be_path.read_text("utf-8"))
            self.block_entities: set[str] = {
                (n if ":" in n else f"minecraft:{n}") for n in be_raw.get("blocks", [])
            }
        else:
            self.block_entities = set()

        # Items (1,333 entries)
        items_raw = json.loads((self.assets_dir / "item_facts_1211.json").read_text("utf-8"))
        self.items: list[dict[str, Any]] = []
        for row in items_raw.get("items", []):
            item_id = row[1]
            if item_id == "minecraft:air":
                continue
            self.items.append({
                "num_id": row[0],
                "id": item_id,
                "max_stack": row[2],
                "max_damage": row[3],
            })

        # Item data components (57 entries with roundtrip-verified SNBT seeds)
        comp_path = self.assets_dir / "component_wire_vectors_1211.json"
        self.components: list[dict[str, str]] = []
        if comp_path.is_file():
            comp_raw = json.loads(comp_path.read_text("utf-8"))
            for c in comp_raw.get("components", []):
                val = _unwrap_seed_value(c.get("seed", ""))
                if val is not None:
                    self.components.append({
                        "id": c["name"],
                        "value": val,
                    })

        # Entities (130 entries)
        vwf_raw = json.loads((self.assets_dir / "vanilla_world_facts_1211.json").read_text("utf-8"))
        self.entities: list[dict[str, Any]] = []
        for e in vwf_raw.get("entity_types", []):
            eid = e["id"]
            # Skip non-summonable engine internals and arena-destroying bosses
            if eid in ("minecraft:player", "minecraft:fishing_bobber", "minecraft:ender_dragon", "minecraft:wither"):
                continue
            self.entities.append({
                "id": eid,
                "category": e.get("category", "MISC"),
                "max_health": e.get("max_health"),
            })

        assert self.blocks, f"No blocks loaded from {self.assets_dir}"
        assert self.items, f"No items loaded from {self.assets_dir}"
        assert self.entities, f"No entities loaded from {self.assets_dir}"


# ---------------------------------------------------------------------------
# 2. SNBT Parser & Structural Diff (Horizon-inspired)
# ---------------------------------------------------------------------------

_SNBT_TOKEN = re.compile(
    r'\s*(?:("(?:[^"\\]|\\.)*"|\'(?:[^\'\\]|\\.)*\')|([{}\[\]:,;])|([^\s{}\[\]:,;"\']+))'
)


def parse_snbt(text: str) -> Any:
    """Parse Vanilla /data get SNBT output into nested dicts, lists, and scalar strings."""
    tokens = [m.group(1) or m.group(2) or m.group(3) for m in _SNBT_TOKEN.finditer(text)]
    if not tokens:
        raise ValueError("Empty SNBT")
    pos = 0

    def value() -> Any:
        nonlocal pos
        tok = tokens[pos]
        pos += 1
        if tok == "{":
            out: dict[str, Any] = {}
            while tokens[pos] != "}":
                key = tokens[pos].strip("\"'")
                if tokens[pos + 1] != ":":
                    raise ValueError(f"Expected ':' after {key!r} in {text[:120]}")
                pos += 2
                out[key] = value()
                if tokens[pos] == ",":
                    pos += 1
            pos += 1
            return out
        if tok == "[":
            out_list: list[Any] = []
            if pos + 1 < len(tokens) and tokens[pos + 1] == ";":
                out_list.append(tokens[pos] + ";")
                pos += 2
            while tokens[pos] != "]":
                out_list.append(value())
                if tokens[pos] == ",":
                    pos += 1
            pos += 1
            return out_list
        return tok

    result = value()
    if pos != len(tokens):
        raise ValueError(f"Trailing SNBT tokens at {pos}/{len(tokens)}")
    return result


# Lists whose element order is non-deterministic in Vanilla (HashMap/HashSet iteration)
UNORDERED_LISTS: dict[str, str | None] = {
    "attributes": "id",
    "Attributes": "Name",
    "Tags": None,
}

# Dynamic per-run fields that legitimately differ between two independent server processes
ALLOWED_DIFF_PATTERNS: list[re.Pattern[str]] = [
    re.compile(r"^UUID(\[\])?$"),
    re.compile(r"^Pos(\[\])?$"),
    re.compile(r"^Motion(\[\])?$"),
    re.compile(r"^Rotation(\[\])?$"),
    re.compile(r"^FallDistance$"),
    re.compile(r"^OnGround$"),
    re.compile(r"^Air$"),
    re.compile(r"^Age$"),
    re.compile(r"^InLove$"),
    re.compile(r"^Brain(\..+)?$"),
    re.compile(r"^LastGossipDecay$"),
    re.compile(r"^scute_time$"),
    re.compile(r"^EggLayTime$"),
    re.compile(r"^Warmup$"),
    re.compile(r"^A[XYZ]$"),
    re.compile(r"^Has(Left|Right)Horn$"),
    re.compile(r"^attributes(\[#\])?$"),
    re.compile(r"^next_weather_age$"),
    re.compile(r"^server_data\.state_updating_resumes_at$"),
    re.compile(r"^WorldUUID(Least|Most)$"),
]

_ENTITY_TYPE_SELECTOR_RE = re.compile(r"\btype=([a-z0-9_.:-]+)")
_ENTITY_RANDOM_KEYS_CACHE: dict[str, set[str]] | None = None


def _load_entity_random_keys() -> dict[str, set[str]]:
    """Load per-entity random-on-spawn NBT keys from vanilla_entity_defaults_1211.json."""
    global _ENTITY_RANDOM_KEYS_CACHE
    if _ENTITY_RANDOM_KEYS_CACHE is not None:
        return _ENTITY_RANDOM_KEYS_CACHE
    mapping: dict[str, set[str]] = {}
    defaults_path = Path(__file__).resolve().parent.parent / "assets" / "vanilla_entity_defaults_1211.json"
    try:
        data = json.loads(defaults_path.read_text(encoding="utf-8"))
        for eid, keys_map in (data.get("random_on_spawn_keys") or {}).items():
            if isinstance(keys_map, dict):
                mapping.setdefault(eid, set()).update(keys_map.keys())
        for eid, entry in (data.get("entities") or {}).items():
            if isinstance(entry, dict) and isinstance(entry.get("random_keys"), list):
                mapping.setdefault(eid, set()).update(
                    k for k in entry["random_keys"] if isinstance(k, str)
                )
    except (OSError, json.JSONDecodeError):
        mapping = {}
    # Vanilla Llama.setRandomStrength rolls Strength in 1..=5 on spawn.
    mapping.setdefault("minecraft:llama", set()).add("Strength")
    mapping.setdefault("minecraft:trader_llama", set()).add("Strength")
    _ENTITY_RANDOM_KEYS_CACHE = mapping
    return mapping


def _entity_type_from_cmd(cmd: str) -> str | None:
    m = _ENTITY_TYPE_SELECTOR_RE.search(cmd)
    if not m:
        return None
    raw = m.group(1)
    return raw if ":" in raw else f"minecraft:{raw}"


def normalise_path(path: str) -> str:
    return re.sub(r"\[\d+\]", "[]", path)


def is_allowed_diff(path: str, extra_keys: set[str] | None = None) -> bool:
    norm = normalise_path(path)
    if any(pat.fullmatch(norm) for pat in ALLOWED_DIFF_PATTERNS):
        return True
    if extra_keys:
        root_key = norm.split(".", 1)[0].split("[", 1)[0]
        if root_key in extra_keys:
            return True
    return False


def _is_tick_boundary_diff(path: str, a: Any, b: Any) -> bool:
    """Allow single-tick RCON timing boundary transitions on freshly summoned entities."""
    # Entity.baseTick() transitions remainingFireTicks 0s -> -1s on the first tick.
    if path == "Fire" and {a, b} == {"0s", "-1s"}:
        return True
    # Projectile.tick() flips HasBeenShot 0b -> 1b and sets LeftOwner: 1b on tick 1.
    if path == "HasBeenShot" and {a, b} == {"0b", "1b"}:
        return True
    if path == "LeftOwner" and {a, b} == {None, "1b"}:
        return True
    return False


def diff_snbt(
    a: Any,
    b: Any,
    path: str = "",
    extra_keys: set[str] | None = None,
) -> list[tuple[str, Any, Any]]:
    """Return list of `(field_path, vanilla_val, megu_val)` excluding allowlisted noise."""
    name = path.rsplit(".", 1)[-1]
    if name in UNORDERED_LISTS and isinstance(a, list) and isinstance(b, list):
        key = UNORDERED_LISTS[name]
        a = sorted(a, key=lambda e: str(e.get(key)) if isinstance(e, dict) else str(e))
        b = sorted(b, key=lambda e: str(e.get(key)) if isinstance(e, dict) else str(e))
    if isinstance(a, dict) and isinstance(b, dict):
        diffs: list[tuple[str, Any, Any]] = []
        for k in sorted(set(a) | set(b)):
            child = f"{path}.{k}" if path else k
            if is_allowed_diff(child, extra_keys):
                continue
            diffs.extend(diff_snbt(a.get(k), b.get(k), child, extra_keys))
        return diffs
    if isinstance(a, list) and isinstance(b, list):
        diffs = []
        for i, (x, y) in enumerate(zip(a, b)):
            child = f"{path}[{i}]"
            if is_allowed_diff(child, extra_keys):
                continue
            diffs.extend(diff_snbt(x, y, child, extra_keys))
        if len(a) != len(b):
            child = f"{path}[#]"
            if not is_allowed_diff(child, extra_keys):
                diffs.append((child, len(a), len(b)))
        return diffs
    if is_allowed_diff(path, extra_keys) or _is_tick_boundary_diff(path, a, b):
        return []
    return [] if a == b else [(path or "<value>", a, b)]


# ---------------------------------------------------------------------------
# 3. RCON Response Comparison
# ---------------------------------------------------------------------------

_DATA_GET_RE = re.compile(r"^(.*?) has the following (?:entity|block|storage) data: (.*)$", re.S)
_ERROR_HINTS = (
    "unknown",
    "invalid",
    "expected",
    "could not",
    "unable to",
    "no entity was found",
    "no player was found",
    "target block is not a block entity",
    "nothing changed",
    "incorrect argument",
    "error",
    "failed",
)


def _strip_mc_formatting(text: str) -> str:
    return re.sub(r"§.", "", text).strip()


def _is_error_response(text: str) -> bool:
    low = _strip_mc_formatting(text).lower()
    if not low:
        return False
    return any(h in low for h in _ERROR_HINTS)


def _classify_execute_if(text: str) -> str:
    low = _strip_mc_formatting(text).lower()
    if "test passed" in low:
        return "passed"
    if "test failed" in low:
        return "failed"
    if _is_error_response(low):
        return f"error:{low[:80]}"
    return f"other:{low[:80]}"


def compare_rcon_step(cmd: str, vanilla_raw: str, megu_raw: str) -> list[tuple[str, Any, Any]]:
    """Compare Vanilla vs Megu RCON output for one command.

    Returns `[(field, vanilla_val, megu_val), ...]`; empty list means parity match.
    """
    v = _strip_mc_formatting(vanilla_raw)
    m = _strip_mc_formatting(megu_raw)
    verb = cmd.lstrip("/").split(None, 1)[0].lower()

    # 1) /data get ... -> SNBT structural comparison
    if cmd.lstrip("/").lower().startswith("data get "):
        vm = _DATA_GET_RE.match(v)
        mm = _DATA_GET_RE.match(m)
        if vm and mm:
            try:
                v_obj = parse_snbt(vm.group(2))
                m_obj = parse_snbt(mm.group(2))
                extra_keys: set[str] | None = None
                if cmd.lstrip("/").lower().startswith("data get entity "):
                    etype = _entity_type_from_cmd(cmd)
                    if etype:
                        extra_keys = _load_entity_random_keys().get(etype)
                return diff_snbt(v_obj, m_obj, extra_keys=extra_keys)
            except (ValueError, IndexError):
                return [] if vm.group(2) == mm.group(2) else [("<snbt_text>", vm.group(2)[:200], mm.group(2)[:200])]
        if bool(vm) != bool(mm):
            return [("<data_presence>", v[:200], m[:200])]
        # Both failed/empty: check if both are errors (acceptable parity)
        if _is_error_response(v) and _is_error_response(m):
            return []
        return [] if v == m else [("<data_result>", v[:200], m[:200])]

    # 2) /execute if ... / unless ... -> pass/fail boolean parity
    if verb == "execute":
        vc = _classify_execute_if(v)
        mc = _classify_execute_if(m)
        if vc != mc:
            return [("<execute_result>", vc, mc)]
        return []

    # 3) /gamerule <rule> (query or set) -> compare boolean/int value
    if verb == "gamerule":
        v_val = re.search(r"(?:is currently set to|is now set to):\s*(\S+)", v, re.I)
        m_val = re.search(r"(?:is currently set to|is now set to):\s*(\S+)", m, re.I)
        if v_val and m_val:
            return [] if v_val.group(1).lower() == m_val.group(1).lower() else [("<gamerule_value>", v_val.group(1), m_val.group(1))]
        if bool(v_val) != bool(m_val):
            return [("<gamerule_result>", v[:200], m[:200])]

    # 4) General mutating commands (/setblock, /summon, /give, /fill, /clone, /scoreboard, /item, /data merge)
    v_err = _is_error_response(v)
    m_err = _is_error_response(m)
    if v_err != m_err:
        return [("<accept_reject>", v[:200], m[:200])]
    if v_err and m_err:
        return []  # Both rejected the command

    # Check empty response vs non-empty success response
    if (not v) != (not m):
        return [("<empty_response>", v[:200], m[:200])]
    return []


# ---------------------------------------------------------------------------
# 4. Seeded Scenario Generators (Registry-Driven)
# ---------------------------------------------------------------------------

def _fmt_props(props: dict[str, str]) -> str:
    if not props:
        return ""
    return "[" + ",".join(f"{k}={props[k]}" for k in sorted(props)) + "]"


def _fmt_components(comps: dict[str, str]) -> str:
    if not comps:
        return ""
    return "[" + ",".join(f"{k}={comps[k]}" for k in sorted(comps)) + "]"


def _fmt_snbt_dict(nbt: dict[str, str]) -> str:
    if not nbt:
        return ""
    return "{" + ",".join(f"{k}:{nbt[k]}" for k in sorted(nbt)) + "}"


def gen_blockstate(rng: random.Random, seed: int, reg: Registry1211) -> dict[str, Any]:
    use_stateful = bool(reg.stateful_blocks) and rng.random() < 0.85
    block = rng.choice(reg.stateful_blocks if use_stateful else reg.blocks)
    chosen_props: dict[str, str] = {}
    if block["props"]:
        k = rng.randint(1, min(3, len(block["props"])))
        for pname, pvals in rng.sample(block["props"], k):
            chosen_props[pname] = rng.choice(pvals)

    steps: list[dict[str, Any]] = [
        {"op": "setblock", "at": [2, 1, 2], "block": block["id"], "props": chosen_props},
        {"op": "execute_if_block", "at": [2, 1, 2], "block": block["id"], "props": dict(chosen_props), "read": True},
    ]
    if block["id"] in reg.block_entities:
        steps.append({"op": "data_get_block", "at": [2, 1, 2], "read": True})

    # 40% of scenarios place a second block adjacent to exercise neighbor updates / transitions
    if rng.random() < 0.4:
        b2 = rng.choice(reg.stateful_blocks if reg.stateful_blocks else reg.blocks)
        p2 = {pname: rng.choice(pvals) for pname, pvals in b2["props"][:1]}
        steps.append({"op": "setblock", "at": [3, 1, 2], "block": b2["id"], "props": p2})
        steps.append({"op": "execute_if_block", "at": [3, 1, 2], "block": b2["id"], "props": dict(p2), "read": True})

    return {
        "seed": seed,
        "family": "blockstate",
        "subject": block["id"],
        "steps": steps,
    }


def gen_summon_entity(rng: random.Random, seed: int, reg: Registry1211) -> dict[str, Any]:
    ent = rng.choice(reg.entities)
    tag = f"fz_{seed}"
    nbt: dict[str, str] = {
        "Tags": f'["{tag}"]',
        "Silent": "1b",
        "Invulnerable": "1b",
    }
    if ent["max_health"] is not None:
        nbt["NoAI"] = "1b"
        nbt["PersistenceRequired"] = "1b"
        if rng.random() < 0.5:
            hp = max(1.0, round(rng.uniform(1.0, float(ent["max_health"])), 1))
            nbt["Health"] = f"{hp}f"
    if rng.random() < 0.6:
        nbt["CustomName"] = f'\'{{"text":"fuzz_{seed}"}}\''

    steps: list[dict[str, Any]] = [
        {"op": "summon", "at": [2.5, 1.0, 2.5], "entity": ent["id"], "nbt": nbt},
        {"op": "execute_if_entity", "entity": ent["id"], "tag": tag, "read": True},
        {"op": "data_get_entity", "entity": ent["id"], "tag": tag, "read": True},
    ]
    return {
        "seed": seed,
        "family": "summon_entity",
        "subject": ent["id"],
        "steps": steps,
    }


def gen_give_item_components(rng: random.Random, seed: int, reg: Registry1211) -> dict[str, Any]:
    item = rng.choice(reg.items)
    comps: dict[str, str] = {}
    if reg.components:
        # Filter out components that conflict with non-damageable items when possible
        pool = [
            c for c in reg.components
            if not (item["max_damage"] == 0 and c["id"] in ("minecraft:damage", "minecraft:max_damage"))
        ]
        if not pool:
            pool = reg.components
        k = rng.randint(1, min(2, len(pool)))
        for c in rng.sample(pool, k):
            comps[c["id"]] = c["value"]
    count = rng.randint(1, max(1, min(4, item["max_stack"])))

    steps: list[dict[str, Any]] = [
        {"op": "setblock", "at": [2, 1, 2], "block": "minecraft:chest", "props": {}},
        {"op": "item_replace_block", "at": [2, 1, 2], "slot": "container.0", "item": item["id"], "components": comps, "count": count},
        {"op": "data_get_block", "at": [2, 1, 2], "path": "Items", "read": True},
        {"op": "give", "item": item["id"], "components": dict(comps), "count": count, "read": True},
    ]
    return {
        "seed": seed,
        "family": "give_item_components",
        "subject": item["id"],
        "steps": steps,
    }


def gen_commands(rng: random.Random, seed: int, reg: Registry1211) -> dict[str, Any]:
    b1 = rng.choice(reg.blocks)
    b2 = rng.choice(reg.blocks)
    variant = rng.choice(["fill_check", "clone_check", "scoreboard_ops", "gamerule_toggle"])
    steps: list[dict[str, Any]] = []

    if variant == "fill_check":
        steps = [
            {"op": "fill", "from": [1, 1, 1], "to": [3, 1, 3], "block": b1["id"]},
            {"op": "execute_if_block", "at": [2, 1, 2], "block": b1["id"], "props": {}, "read": True},
            {"op": "fill", "from": [2, 1, 2], "to": [2, 1, 2], "block": b2["id"]},
            {"op": "execute_if_block", "at": [2, 1, 2], "block": b2["id"], "props": {}, "read": True},
        ]
        subject = f"fill:{b1['id']}"
    elif variant == "clone_check":
        p1 = {pname: rng.choice(pvals) for pname, pvals in b1["props"][:1]}
        steps = [
            {"op": "setblock", "at": [1, 1, 1], "block": b1["id"], "props": p1},
            {"op": "clone", "from": [1, 1, 1], "to": [1, 1, 1], "dest": [4, 1, 4]},
            {"op": "execute_if_block", "at": [4, 1, 4], "block": b1["id"], "props": dict(p1), "read": True},
        ]
        subject = f"clone:{b1['id']}"
    elif variant == "scoreboard_ops":
        obj = f"fz_{seed % 10000}"
        val = rng.randint(1, 50)
        steps = [
            {"op": "raw", "cmd": f"scoreboard objectives add {obj} dummy"},
            {"op": "raw", "cmd": f"scoreboard players set #fuzz {obj} {val}"},
            {"op": "raw", "cmd": f"scoreboard players add #fuzz {obj} 5"},
            {"op": "raw", "cmd": f"execute if score #fuzz {obj} matches {val + 5}", "read": True},
            {"op": "raw", "cmd": f"scoreboard objectives remove {obj}"},
        ]
        subject = "scoreboard"
    else:
        rule = rng.choice(["doTileDrops", "keepInventory", "mobGriefing", "fallDamage"])
        val = rng.choice(["true", "false"])
        steps = [
            {"op": "raw", "cmd": f"gamerule {rule} {val}"},
            {"op": "raw", "cmd": f"gamerule {rule}", "read": True},
        ]
        subject = f"gamerule:{rule}"

    return {
        "seed": seed,
        "family": "commands",
        "subject": subject,
        "steps": steps,
    }


GENERATORS: dict[str, Callable[[random.Random, int, Registry1211], dict[str, Any]]] = {
    "blockstate": gen_blockstate,
    "summon_entity": gen_summon_entity,
    "give_item_components": gen_give_item_components,
    "commands": gen_commands,
}


def generate_scenario(seed: int, family: str, reg: Registry1211) -> dict[str, Any]:
    rng = random.Random(seed)
    chosen = FAMILIES[seed % len(FAMILIES)] if family == "all" else family
    return GENERATORS[chosen](rng, seed, reg)


# ---------------------------------------------------------------------------
# 5. Step Rendering to Concrete RCON Commands
# ---------------------------------------------------------------------------

def render_steps(
    scenario: dict[str, Any],
    origin: tuple[int, int, int],
    bot_name: str | None = BOT_NAME,
) -> list[tuple[int, str, bool]]:
    """Render scenario steps to `[(step_idx, command_str, is_read), ...]`."""
    ox, oy, oz = origin

    def pos_i(rel: list[int | float]) -> str:
        return f"{ox + int(rel[0])} {oy + int(rel[1])} {oz + int(rel[2])}"

    def pos_f(rel: list[int | float]) -> str:
        return f"{ox + rel[0]} {oy + rel[1]} {oz + rel[2]}"

    out: list[tuple[int, str, bool]] = []
    for idx, step in enumerate(scenario["steps"]):
        op = step["op"]
        is_read = bool(step.get("read", False))
        if op == "setblock":
            b = f"{step['block']}{_fmt_props(step.get('props') or {})}"
            out.append((idx, f"setblock {pos_i(step['at'])} {b} replace", is_read))
        elif op == "execute_if_block":
            b = f"{step['block']}{_fmt_props(step.get('props') or {})}"
            out.append((idx, f"execute if block {pos_i(step['at'])} {b}", True))
        elif op == "data_get_block":
            path = f" {step['path']}" if step.get("path") else ""
            out.append((idx, f"data get block {pos_i(step['at'])}{path}", True))
        elif op == "summon":
            nbt = _fmt_snbt_dict(step.get("nbt") or {})
            cmd = f"summon {step['entity']} {pos_f(step['at'])}" + (f" {nbt}" if nbt else "")
            out.append((idx, cmd, is_read))
        elif op == "execute_if_entity":
            sel = f"@e[type={step['entity']},tag={step['tag']},x={ox},y={oy - 2},z={oz},dx=8,dy=8,dz=8,limit=1]"
            out.append((idx, f"execute if entity {sel}", True))
        elif op == "data_get_entity":
            sel = f"@e[type={step['entity']},tag={step['tag']},x={ox},y={oy - 2},z={oz},dx=8,dy=8,dz=8,limit=1]"
            path = f" {step['path']}" if step.get("path") else ""
            out.append((idx, f"data get entity {sel}{path}", True))
        elif op == "item_replace_block":
            item_spec = f"{step['item']}{_fmt_components(step.get('components') or {})}"
            out.append((idx, f"item replace block {pos_i(step['at'])} {step['slot']} with {item_spec} {step['count']}", is_read))
        elif op == "give":
            if bot_name:
                item_spec = f"{step['item']}{_fmt_components(step.get('components') or {})}"
                out.append((idx, f"give {bot_name} {item_spec} {step['count']}", is_read))
        elif op == "fill":
            out.append((idx, f"fill {pos_i(step['from'])} {pos_i(step['to'])} {step['block']}", is_read))
        elif op == "clone":
            out.append((idx, f"clone {pos_i(step['from'])} {pos_i(step['to'])} {pos_i(step['dest'])}", is_read))
        elif op == "raw":
            out.append((idx, step["cmd"], is_read))
        else:
            raise ValueError(f"Unknown step op: {op}")
    return out


# ---------------------------------------------------------------------------
# 6. Clustering & Delta-Shrinking
# ---------------------------------------------------------------------------

def make_signature(family: str, subject: str, first_diff_field: str) -> str:
    return f"{family}|{subject}|{normalise_path(first_diff_field)}"


def cluster_failures(
    results: list[tuple[dict[str, Any], dict[str, Any]]]
) -> dict[str, list[tuple[dict[str, Any], dict[str, Any]]]]:
    """Cluster failing `(scenario, eval_result)` pairs by `(family, subject, first_diff_field)`."""
    clusters: dict[str, list[tuple[dict[str, Any], dict[str, Any]]]] = {}
    for scenario, res in results:
        seen_in_scenario: set[str] = set()
        for f in res.get("failures", []):
            sig = f["signature"]
            if sig not in seen_in_scenario:
                seen_in_scenario.add(sig)
                clusters.setdefault(sig, []).append((scenario, res))
    return clusters


def _apply_edit(scenario: dict[str, Any], edit: tuple[Any, ...]) -> dict[str, Any]:
    s = copy.deepcopy(scenario)
    kind = edit[0]
    if kind == "drop_step":
        idx = edit[1]
        s["steps"] = [st for i, st in enumerate(s["steps"]) if i != idx]
    elif kind == "drop_steps":
        drop_set = set(edit[1])
        s["steps"] = [st for i, st in enumerate(s["steps"]) if i not in drop_set]
    elif kind == "drop_prop":
        idx, key = edit[1], edit[2]
        if 0 <= idx < len(s["steps"]) and "props" in s["steps"][idx]:
            s["steps"][idx]["props"].pop(key, None)
    elif kind == "drop_nbt":
        idx, key = edit[1], edit[2]
        if 0 <= idx < len(s["steps"]) and "nbt" in s["steps"][idx]:
            s["steps"][idx]["nbt"].pop(key, None)
    elif kind == "drop_comp":
        idx, key = edit[1], edit[2]
        if 0 <= idx < len(s["steps"]) and "components" in s["steps"][idx]:
            s["steps"][idx]["components"].pop(key, None)
    return s


def _scenario_size(scenario: dict[str, Any]) -> int:
    return len(json.dumps(scenario["steps"], sort_keys=True))


def _has_any_step(scenario: dict[str, Any]) -> bool:
    return bool(scenario.get("steps"))


def _candidate_edits(scenario: dict[str, Any]) -> list[tuple[Any, ...]]:
    edits: list[tuple[Any, ...]] = []
    steps = scenario["steps"]
    # Coarse ddmin halves for longer sequences
    if len(steps) >= 4:
        mid = len(steps) // 2
        edits.append(("drop_steps", tuple(range(0, mid))))
        edits.append(("drop_steps", tuple(range(mid, len(steps)))))
    # Single-step drops
    for i in range(len(steps)):
        edits.append(("drop_step", i))
    # Property / NBT / component drops
    for i, st in enumerate(steps):
        for k in sorted((st.get("props") or {}).keys()):
            edits.append(("drop_prop", i, k))
        for k in sorted((st.get("nbt") or {}).keys()):
            edits.append(("drop_nbt", i, k))
        for k in sorted((st.get("components") or {}).keys()):
            edits.append(("drop_comp", i, k))
    return edits


def _apply_edits_batch(scenario: dict[str, Any], edits: list[tuple[Any, ...]]) -> dict[str, Any]:
    s = copy.deepcopy(scenario)
    dropped: set[int] = set()
    for e in edits:
        if e[0] == "drop_step":
            dropped.add(e[1])
        elif e[0] == "drop_steps":
            dropped.update(e[1])
        elif e[0] == "drop_prop":
            idx, key = e[1], e[2]
            if 0 <= idx < len(s["steps"]) and "props" in s["steps"][idx]:
                s["steps"][idx]["props"].pop(key, None)
        elif e[0] == "drop_nbt":
            idx, key = e[1], e[2]
            if 0 <= idx < len(s["steps"]) and "nbt" in s["steps"][idx]:
                s["steps"][idx]["nbt"].pop(key, None)
        elif e[0] == "drop_comp":
            idx, key = e[1], e[2]
            if 0 <= idx < len(s["steps"]) and "components" in s["steps"][idx]:
                s["steps"][idx]["components"].pop(key, None)
    if dropped:
        s["steps"] = [st for i, st in enumerate(s["steps"]) if i not in dropped]
    return s


def delta_shrink(
    scenario: dict[str, Any],
    target_sig: str,
    eval_fn: Callable[[dict[str, Any]], dict[str, Any]],
    max_rounds: int = 4,
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Delta-shrink `scenario` while preserving `target_sig` in `eval_fn(candidate)`.

    Each round evaluates single edits, tries combining all winning edits together
    (Horizon-style batch shrinking), and falls back to the smallest winning single edit.
    """
    best_s = copy.deepcopy(scenario)
    best_r = eval_fn(best_s)

    for _ in range(max_rounds):
        winning_edits: list[tuple[Any, ...]] = []
        best_single: tuple[dict[str, Any], dict[str, Any]] | None = None
        for edit in _candidate_edits(best_s):
            cand = _apply_edit(best_s, edit)
            if not _has_any_step(cand) or _scenario_size(cand) >= _scenario_size(best_s):
                continue
            res = eval_fn(cand)
            sigs = {f["signature"] for f in res.get("failures", [])}
            if target_sig in sigs:
                winning_edits.append(edit)
                if best_single is None or _scenario_size(cand) < _scenario_size(best_single[0]):
                    best_single = (cand, res)
        if not winning_edits or best_single is None:
            break
        if len(winning_edits) > 1:
            combined = _apply_edits_batch(best_s, winning_edits)
            if _has_any_step(combined) and _scenario_size(combined) < _scenario_size(best_single[0]):
                comb_res = eval_fn(combined)
                comb_sigs = {f["signature"] for f in comb_res.get("failures", [])}
                if target_sig in comb_sigs:
                    best_s, best_r = combined, comb_res
                    continue
        best_s, best_r = best_single
    return best_s, best_r


# ---------------------------------------------------------------------------
# 7. Stdlib Source RCON Client & Dual-Server Launcher
# ---------------------------------------------------------------------------

def _recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError("Socket closed during RCON read")
        buf.extend(chunk)
    return bytes(buf)


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


class RconClient:
    """Minimal stdlib-only Minecraft Source RCON client."""

    def __init__(self, host: str, port: int, password: str, timeout: float = 8.0):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(timeout)
        self._req_id = 1
        self._lock = threading.Lock()
        rid, _rtype, _ = self._send(3, password)
        if rid == -1:
            raise RuntimeError("RCON authentication failed")

    def _send(self, ptype: int, payload: str) -> tuple[int, int, str]:
        rid = self._req_id
        self._req_id += 1
        body = struct.pack("<ii", rid, ptype) + payload.encode("utf-8") + b"\x00\x00"
        self.sock.sendall(struct.pack("<i", len(body)) + body)
        length = struct.unpack("<i", _recv_exact(self.sock, 4))[0]
        raw = _recv_exact(self.sock, length)
        resp_id, resp_type = struct.unpack("<ii", raw[:8])
        return resp_id, resp_type, raw[8:-2].decode("utf-8", "replace")

    def cmd(self, command: str) -> str:
        with self._lock:
            _rid, _rtype, text = self._send(2, command.lstrip("/"))
            return text.strip()

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


def _vanilla_cmd(jar: Path) -> list[str]:
    with zipfile.ZipFile(jar) as zf:
        names = zf.namelist()
        is_bundler = any(n.startswith("META-INF/versions/") for n in names)
    if is_bundler:
        return ["java", "-Xmx1G", "-jar", str(jar), "nogui"]
    libs = [str(p) for p in sorted((jar.parent / "libraries").rglob("*.jar"))]
    cp = os.pathsep.join([str(jar), *libs])
    return ["java", "-Xmx1G", "-cp", cp, "net.minecraft.server.Main", "nogui"]


def _wait_rcon(host: str, port: int, password: str, proc: subprocess.Popen[Any], deadline: float) -> RconClient:
    last_err: Exception | None = None
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"Server exited early with code {proc.returncode}")
        try:
            return RconClient(host, port, password, timeout=4.0)
        except Exception as e:
            last_err = e
            time.sleep(0.25)
    raise TimeoutError(f"Timed out waiting for RCON on {host}:{port}: {last_err}")


def _terminate_proc(proc: subprocess.Popen[Any], wait: float = 8.0) -> None:
    if proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=wait)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5.0)


@contextlib.contextmanager
def launch_dual_servers(
    vanilla_jar: Path,
    megu_bin: Path,
    assets_root: Path,
    use_bot: bool = True,
    startup_timeout: float = 90.0,
):
    """Boot Vanilla 1.21.1 and Megu in isolated temp dirs with RCON enabled."""
    v_game, v_rcon = _free_port(), _free_port()
    m_game, m_rcon = _free_port(), _free_port()

    with tempfile.TemporaryDirectory(prefix="pfuzz-vanilla-") as v_tmp, \
         tempfile.TemporaryDirectory(prefix="pfuzz-megu-") as m_tmp:
        v_dir, m_dir = Path(v_tmp), Path(m_tmp)

        # Vanilla setup
        (v_dir / "eula.txt").write_text("eula=true\n", encoding="utf-8")
        (v_dir / "server.properties").write_text(
            f"online-mode=false\nserver-ip=127.0.0.1\nserver-port={v_game}\n"
            f"level-type=minecraft\\:flat\nspawn-protection=0\n"
            f"enable-rcon=true\nrcon.port={v_rcon}\nrcon.password={RCON_PASS}\n"
            f"view-distance=6\nsimulation-distance=6\nsync-chunk-writes=false\n"
            f"enforce-secure-profile=false\ndifficulty=normal\n",
            encoding="utf-8",
        )

        # Megu setup (read-only symlinks into assets_root)
        repo_root = assets_root.parent
        for name in ("config_packets.bin", "assets", "datapacks"):
            target = repo_root / name
            if target.exists():
                (m_dir / name).symlink_to(target, target_is_directory=target.is_dir())
        (m_dir / "server.properties").write_text(
            f"online-mode=false\nserver-ip=127.0.0.1\nserver-port={m_game}\n"
            f"level-type=minecraft\\:flat\nspawn-protection=0\n"
            f"enable-rcon=true\nrcon.port={m_rcon}\nrcon.password={RCON_PASS}\n"
            f"view-distance=6\nsimulation-distance=6\n",
            encoding="utf-8",
        )
        m_env = dict(
            os.environ,
            MEGU_PORT=str(m_game),
            MEGU_BIND_ADDR="127.0.0.1",
            MEGU_ONLINE_MODE="false",
            MEGU_LEVEL_TYPE="minecraft:flat",
            MEGU_RESOURCE_PACK_URL="",
            MEGU_ANTICHEAT="off",
            MEGU_RCON_PORT=str(m_rcon),
            MEGU_RCON_PASS=RCON_PASS,
        )
        m_env.pop("MEGU_ENABLE_QUERY", None)

        v_log = (v_dir / "server.log").open("w+b")
        m_log = (m_dir / "server.log").open("w+b")
        v_proc = subprocess.Popen(
            _vanilla_cmd(vanilla_jar.resolve()),
            cwd=v_dir,
            stdin=subprocess.DEVNULL,
            stdout=v_log,
            stderr=subprocess.STDOUT,
        )
        m_proc = subprocess.Popen(
            [str(megu_bin.resolve())],
            cwd=m_dir,
            env=m_env,
            stdin=subprocess.DEVNULL,
            stdout=m_log,
            stderr=subprocess.STDOUT,
        )

        v_client = m_client = None
        v_bot = m_bot = None
        try:
            deadline = time.monotonic() + startup_timeout
            m_client = _wait_rcon("127.0.0.1", m_rcon, RCON_PASS, m_proc, deadline)
            v_client = _wait_rcon("127.0.0.1", v_rcon, RCON_PASS, v_proc, deadline)

            # Optional Protocol 767 bot so /give FuzzBot works on both servers
            bot_active = False
            if use_bot:
                try:
                    sys.path.insert(0, str(repo_root / "tools"))
                    import vanilla_live_diff as vld  # type: ignore

                    v_bot = vld.Client.play(("127.0.0.1", v_game), BOT_NAME, deadline=time.monotonic() + 20.0)
                    m_bot = vld.Client.play(("127.0.0.1", m_game), BOT_NAME, deadline=time.monotonic() + 20.0)
                    bot_active = True
                    time.sleep(0.3)
                except Exception as exc:
                    print(f"[warn] Bot connect skipped ({exc}); running pure RCON mode", file=sys.stderr)

            # Normalize world baseline
            for rc in (v_client, m_client):
                for init_cmd in (
                    "gamerule doMobSpawning false",
                    "gamerule doDaylightCycle false",
                    "gamerule doWeatherCycle false",
                    "gamerule doFireTick false",
                    "time set 6000",
                    "weather clear",
                    "difficulty normal",
                ):
                    rc.cmd(init_cmd)
                if bot_active:
                    rc.cmd(f"gamemode creative {BOT_NAME}")
            time.sleep(0.2)

            yield v_client, m_client, (BOT_NAME if bot_active else None)
        finally:
            for obj in (v_bot, m_bot, v_client, m_client):
                if obj is not None:
                    try:
                        obj.close()
                    except Exception:
                        pass
            _terminate_proc(m_proc, wait=6.0)
            _terminate_proc(v_proc, wait=10.0)
            v_log.close()
            m_log.close()


class LiveEvaluator:
    """Executes scenarios on paired Vanilla + Megu RCON sessions and returns diff reports."""

    def __init__(self, v_rcon: RconClient, m_rcon: RconClient, bot_name: str | None, origin: tuple[int, int, int] = (0, 20, 0)):
        self.v = v_rcon
        self.m = m_rcon
        self.bot_name = bot_name
        self.origin = origin
        self.runs = 0

    def _reset_arena(self) -> None:
        ox, oy, oz = self.origin
        for rc in (self.v, self.m):
            rc.cmd(f"kill @e[type=!player,x={ox - 2},y={oy - 2},z={oz - 2},dx=12,dy=12,dz=12]")
            rc.cmd(f"fill {ox} {oy} {oz} {ox + 6} {oy + 4} {oz + 6} minecraft:air")
            rc.cmd(f"fill {ox} {oy - 1} {oz} {ox + 6} {oy - 1} {oz + 6} minecraft:stone")
            if self.bot_name:
                rc.cmd(f"clear {self.bot_name}")

    def evaluate(self, scenario: dict[str, Any]) -> dict[str, Any]:
        self.runs += 1
        self._reset_arena()
        rendered = render_steps(scenario, self.origin, bot_name=self.bot_name)
        transcript: list[dict[str, Any]] = []
        failures: list[dict[str, Any]] = []

        for step_idx, cmd, is_read in rendered:
            v_out = self.v.cmd(cmd)
            m_out = self.m.cmd(cmd)
            diffs = compare_rcon_step(cmd, v_out, m_out)
            transcript.append({
                "step": step_idx,
                "cmd": cmd,
                "read": is_read,
                "vanilla": v_out,
                "megu": m_out,
                "diffs": diffs[:6],
            })
            if diffs:
                first_field = diffs[0][0]
                sig = make_signature(scenario["family"], scenario["subject"], first_field)
                failures.append({
                    "signature": sig,
                    "step": step_idx,
                    "cmd": cmd,
                    "first_diff_field": first_field,
                    "diffs": diffs[:6],
                })
        return {
            "seed": scenario["seed"],
            "family": scenario["family"],
            "subject": scenario["subject"],
            "failures": failures,
            "transcript": transcript,
        }


# ---------------------------------------------------------------------------
# 8. Offline Self-Test (`--self-test`)
# ---------------------------------------------------------------------------

def run_self_test(assets_dir: Path) -> None:
    print(f"[self-test] Loading Vanilla 1.21.1 registries from {assets_dir} ...")
    reg = Registry1211(assets_dir)
    assert len(reg.blocks) >= 1000, f"Expected >=1000 blocks, got {len(reg.blocks)}"
    assert len(reg.stateful_blocks) >= 500, f"Expected >=500 stateful blocks, got {len(reg.stateful_blocks)}"
    assert len(reg.items) >= 1300, f"Expected >=1300 items, got {len(reg.items)}"
    assert len(reg.components) >= 50, f"Expected >=50 components, got {len(reg.components)}"
    assert len(reg.entities) >= 120, f"Expected >=120 entities, got {len(reg.entities)}"
    print(
        f"[self-test] Registries OK: {len(reg.blocks)} blocks ({len(reg.stateful_blocks)} stateful), "
        f"{len(reg.items)} items, {len(reg.components)} components, {len(reg.entities)} entities"
    )

    # 1) Generator determinism & coverage across all 4 families
    for fam in FAMILIES:
        s1 = generate_scenario(100, fam, reg)
        s2 = generate_scenario(100, fam, reg)
        assert s1 == s2, f"Non-deterministic generator for {fam}"
        cmds = render_steps(s1, (0, 20, 0), bot_name=BOT_NAME)
        assert cmds, f"Empty commands rendered for {fam}"
    print(f"[self-test] Generators OK across all {len(FAMILIES)} families (deterministic)")

    # 2) SNBT parser + structural diff + allowlist + unordered lists
    v_snbt = '{UUID:[I;1,2,3,4],Pos:[0.0d,20.0d,0.0d],Health:20.0f,Tags:["a","b"],CustomName:\'{"text":"hi"}\',Items:[{Slot:0b,id:"minecraft:stone",count:3}]}'
    m_snbt = '{UUID:[I;9,9,9,9],Pos:[0.1d,20.0d,0.0d],Health:18.0f,Tags:["b","a"],CustomName:\'{"text":"hi"}\',Items:[{Slot:0b,id:"minecraft:stone",count:3}]}'
    diffs = diff_snbt(parse_snbt(v_snbt), parse_snbt(m_snbt))
    assert diffs == [("Health", "20.0f", "18.0f")], f"Unexpected SNBT diff: {diffs}"

    # Verify /data get comparison
    r_diffs = compare_rcon_step(
        "data get entity @e[limit=1]",
        f"Pig has the following entity data: {v_snbt}",
        f"Pig has the following entity data: {m_snbt}",
    )
    assert r_diffs == [("Health", "20.0f", "18.0f")], f"Unexpected RCON data diff: {r_diffs}"
    assert compare_rcon_step("execute if block 0 20 0 minecraft:stone", "Test passed", "Test failed") == [
        ("<execute_result>", "passed", "failed")
    ]
    assert compare_rcon_step("setblock 0 20 0 minecraft:stone", "Changed the block at 0, 20, 0", "Could not set the block") == [
        ("<accept_reject>", "Changed the block at 0, 20, 0", "Could not set the block")
    ]
    print("[self-test] SNBT parser & RCON diff comparator OK")

    # 3) Clustering by (family, subject, first_diff_field)
    fake_results = [
        ({"seed": 1, "family": "blockstate", "subject": "minecraft:oak_stairs", "steps": []},
         {"failures": [{"signature": make_signature("blockstate", "minecraft:oak_stairs", "<execute_result>")}]}),
        ({"seed": 2, "family": "blockstate", "subject": "minecraft:oak_stairs", "steps": []},
         {"failures": [{"signature": make_signature("blockstate", "minecraft:oak_stairs", "<execute_result>")}]}),
        ({"seed": 3, "family": "summon_entity", "subject": "minecraft:pig", "steps": []},
         {"failures": [{"signature": make_signature("summon_entity", "minecraft:pig", "Health")}]}),
    ]
    clusters = cluster_failures(fake_results)
    assert len(clusters) == 2, f"Expected 2 clusters, got {len(clusters)}"
    assert len(clusters["blockstate|minecraft:oak_stairs|<execute_result>"]) == 2
    assert len(clusters["summon_entity|minecraft:pig|Health"]) == 1
    print("[self-test] Clustering by (family, subject, first_diff_field) OK")

    # 4) Delta-shrinker: minimize a bloated 5-step scenario with extraneous props/steps
    bloated = {
        "seed": 77,
        "family": "blockstate",
        "subject": "minecraft:oak_stairs",
        "steps": [
            {"op": "setblock", "at": [1, 1, 1], "block": "minecraft:stone", "props": {}},
            {"op": "setblock", "at": [2, 1, 2], "block": "minecraft:oak_stairs", "props": {"facing": "north", "half": "top", "waterlogged": "true"}},
            {"op": "setblock", "at": [3, 1, 3], "block": "minecraft:dirt", "props": {}},
            {"op": "execute_if_block", "at": [2, 1, 2], "block": "minecraft:oak_stairs", "props": {"facing": "north", "half": "top", "waterlogged": "true"}, "read": True},
            {"op": "execute_if_block", "at": [3, 1, 3], "block": "minecraft:dirt", "props": {}, "read": True},
        ],
    }
    target = "blockstate|minecraft:oak_stairs|<execute_result>"

    def mock_eval(cand: dict[str, Any]) -> dict[str, Any]:
        # Bug triggers iff oak_stairs is placed with waterlogged=true AND checked
        placed = any(
            st["op"] == "setblock" and st["block"] == "minecraft:oak_stairs"
            and st.get("props", {}).get("waterlogged") == "true"
            for st in cand["steps"]
        )
        checked = any(
            st["op"] == "execute_if_block" and st["block"] == "minecraft:oak_stairs"
            for st in cand["steps"]
        )
        if placed and checked:
            return {"failures": [{"signature": target, "cmd": "mock", "diffs": [("<execute_result>", "passed", "failed")]}]}
        return {"failures": []}

    shrunk, _ = delta_shrink(bloated, target, mock_eval, max_rounds=6)
    assert len(shrunk["steps"]) == 2, f"Expected 2 shrunk steps, got {len(shrunk['steps'])}: {shrunk}"
    assert shrunk["steps"][0]["props"] == {"waterlogged": "true"}, f"Expected minimal prop, got {shrunk['steps'][0]['props']}"
    assert shrunk["steps"][1]["props"] == {}, f"Expected empty check props, got {shrunk['steps'][1]['props']}"
    print(f"[self-test] Delta-shrinker OK: 5 steps -> {len(shrunk['steps'])} steps, 3 props -> 1 minimal prop")
    print("[self-test] ALL PASSED")


# ---------------------------------------------------------------------------
# 9. CLI Main
# ---------------------------------------------------------------------------

def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--self-test", action="store_true", help="Run offline unit tests (registry, generator, diff, clustering, delta-shrinker)")
    parser.add_argument("--family", choices=("all", *FAMILIES), default="all", help="Fuzz family (default: all)")
    parser.add_argument("--seed", type=int, default=1, help="Starting seed (default: 1)")
    parser.add_argument("--count", type=int, default=25, help="Number of scenarios to run (default: 25)")
    parser.add_argument("--shrink-rounds", type=int, default=4, help="Delta-shrinking rounds per cluster (default: 4)")
    parser.add_argument("--assets-dir", type=Path, default=DEFAULT_ASSETS_DIR, help="Path to Vanilla 1.21.1 assets directory")
    parser.add_argument("--vanilla-jar", type=Path, default=DEFAULT_VANILLA_JAR, help="Path to Vanilla 1.21.1 server.jar")
    parser.add_argument("--megu-bin", type=Path, default=DEFAULT_MEGU_BIN, help="Path to Megu server binary")
    parser.add_argument("--no-bot", action="store_true", help="Skip connecting Protocol 767 bot (pure RCON only)")
    parser.add_argument("--report", type=Path, help="Optional JSON report output path")
    args = parser.parse_args()

    if args.self_test:
        run_self_test(args.assets_dir)
        return 0

    reg = Registry1211(args.assets_dir)
    scenarios = [generate_scenario(s, args.family, reg) for s in range(args.seed, args.seed + args.count)]
    print(
        f"[parity_fuzz] Loaded 1.21.1 registries ({len(reg.blocks)} blocks, {len(reg.items)} items, "
        f"{len(reg.components)} components, {len(reg.entities)} entities). "
        f"Running {len(scenarios)} scenarios (family={args.family}, seed={args.seed}..{args.seed + args.count - 1})...",
        flush=True,
    )

    with launch_dual_servers(args.vanilla_jar, args.megu_bin, args.assets_dir, use_bot=not args.no_bot) as (v_rc, m_rc, bot):
        evaluator = LiveEvaluator(v_rc, m_rc, bot_name=bot)
        raw_results: list[tuple[dict[str, Any], dict[str, Any]]] = []
        for idx, sc in enumerate(scenarios, 1):
            res = evaluator.evaluate(sc)
            raw_results.append((sc, res))
            status = "FAIL" if res["failures"] else "PASS"
            if res["failures"]:
                first_sig = res["failures"][0]["signature"]
                print(f"  [{idx:3d}/{len(scenarios)}] seed={sc['seed']} {status}  {first_sig}", flush=True)

        failing = [(s, r) for s, r in raw_results if r["failures"]]
        clusters = cluster_failures(failing)
        print(
            f"\n[parity_fuzz] Summary: {len(scenarios) - len(failing)}/{len(scenarios)} passed, "
            f"{len(failing)} diverged across {len(clusters)} unique cluster(s).",
            flush=True,
        )

        # Delta-shrink the smallest representative of each cluster
        cluster_reports: list[dict[str, Any]] = []
        for sig, members in sorted(clusters.items(), key=lambda kv: (-len(kv[1]), kv[0])):
            rep_s, rep_r = min(members, key=lambda pair: _scenario_size(pair[0]))
            if args.shrink_rounds > 0:
                shrunk_s, shrunk_r = delta_shrink(rep_s, sig, evaluator.evaluate, max_rounds=args.shrink_rounds)
                if not shrunk_r["failures"]:
                    shrunk_s, shrunk_r = rep_s, rep_r
            else:
                shrunk_s, shrunk_r = rep_s, rep_r
            matching_fail = next((f for f in shrunk_r["failures"] if f["signature"] == sig), shrunk_r["failures"][0])
            cluster_reports.append({
                "signature": sig,
                "count": len(members),
                "seeds": [s["seed"] for s, _ in members],
                "minimal_steps": shrunk_s["steps"],
                "minimal_commands": [cmd for _, cmd, _ in render_steps(shrunk_s, evaluator.origin, bot_name=bot)],
                "sample_failure": matching_fail,
            })
            print(
                f"  CLUSTER ({len(members):2d}x) {sig}  seeds={[s['seed'] for s, _ in members][:6]}\n"
                f"    cmd: {matching_fail['cmd']}\n"
                f"    diff: {matching_fail['diffs'][:2]}",
                flush=True,
            )

        report = {
            "seed_start": args.seed,
            "count": args.count,
            "family": args.family,
            "passed": len(scenarios) - len(failing),
            "diverged": len(failing),
            "total_eval_runs": evaluator.runs,
            "clusters": cluster_reports,
        }
        if args.report:
            args.report.parent.mkdir(parents=True, exist_ok=True)
            args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            print(f"[parity_fuzz] Report written to {args.report}", flush=True)

    return 0 if not failing else 1


if __name__ == "__main__":
    raise SystemExit(main())
