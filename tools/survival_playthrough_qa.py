#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""End-to-End Survival Playthrough Detector for Megu (MC 1.21.1, protocol 767).

Boots the real compiled `megu` binary in an isolated temp world with stdin
console access, connects a real Survival protocol-767 client, and executes 18
independent Survival Acts (Acts 1-6 and 8-19, with Act 7 aliased to Act 11).
Each Act runs inside its own try/except + timeout budget so a single run
detects every failing Act simultaneously instead of stopping on the first
failure.

Acts:
  1. mining_place_pickup         Mine block -> drop -> pickup -> place block
  2. stations_ui                 Crafting Table, Furnace, Enchanting, Anvil, Brewing
  3. villager_trade              Villager Interact -> Offers -> Shift-batch -> Nether
  4. combat_food_effects_respawn Combat kill/XP, bow, eating, effects, shield, bed+respawn
  5. nether_portal               Obsidian frame -> flint_and_steel -> Nether -> Overworld
  6. end_portal_dragon           End portal -> End -> dragon+crystal+damage+exit portal
  8. workstations_extended       Stonecutter, Grindstone, Smithing, Loom, Cartography, Blast Furnace
  9. world_interactions          Water bucket, lever+lamp, door+chest, bonemeal, campfire+cauldron, TNT
 10. pets_vehicles_nether_extras Wolf tame+tp, boat mount+dismount, respawn anchor, jukebox
 12. raid                        Ominous bottle -> Bad Omen -> Raid Omen -> Raid -> kill progress
 13. end_gateway_dragon_respawn  End gateway pearl warp, 4-crystal dragon respawn, dragon egg tp
 14. wither_and_beacon           Wither build+bossbar, kill+nether_star, beacon pyramid+effect
 15. redstone_circuits           Sticky piston, repeater delay, comparator, observer+dispenser, hopper
 16. multiplayer_2p_sync         2P mutual visibility/move, PvP+shield, shared chest, equipment sync
 17. trial_chambers_1211         Wind charge+lever, mace smash attack, breeze arrow deflection
 18. deep_dark_warden            Sculk catalyst bloom, warden summon+darkness, sculk sensor
 19. elytra_ocean_shulker        Elytra+firework, trident throw, shulker keep contents, underwater
 11. wire_protocol_audio_audit   Zero wire errors, Sound/LevelEvent audit, state_id sanity

Usage:
    python3 tools/survival_playthrough_qa.py [--server-bin PATH] [--acts act1,...]
        [--json] [--timeout SECS]
"""

from __future__ import annotations

import argparse
from collections import defaultdict
import json
import math
import os
import pathlib
import re
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any, Callable


REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
TESTS_DIR = REPO_ROOT / "tests"
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))
if str(REPO_ROOT / "tools") not in sys.path:
    sys.path.insert(0, str(REPO_ROOT / "tools"))

import protocol767 as p767  # noqa: E402
from live_invariants_qa import (  # noqa: E402
    decode_chunk,
    free_port,
    load_air_ids,
    make_server_env,
    send_console,
)

ALL_ACTS = (
    "mining_place_pickup",
    "stations_ui",
    "villager_trade",
    "combat_food_effects_respawn",
    "nether_portal",
    "end_portal_dragon",
    "workstations_extended",
    "world_interactions",
    "pets_vehicles_nether_extras",
    "raid",
    "end_gateway_dragon_respawn",
    "wither_and_beacon",
    "redstone_circuits",
    "multiplayer_2p_sync",
    "trial_chambers_1211",
    "deep_dark_warden",
    "elytra_ocean_shulker",
    "wire_protocol_audio_audit",
)

# Minimum wall-clock timeout budgets for Acts governed by real Vanilla 1.21.1
# timers (e.g., Raid Omen 30s + wave countdown 15s = 45s; Wither/Beacon 80t cycles).
ACT_MIN_TIMEOUTS: dict[str, float] = {
    "workstations_extended": 35.0,
    "raid": 75.0,
    "wither_and_beacon": 45.0,
    "multiplayer_2p_sync": 40.0,
    "trial_chambers_1211": 35.0,
    "deep_dark_warden": 40.0,
    "elytra_ocean_shulker": 35.0,
}

ACT_ALIASES = {
    "act1": "mining_place_pickup",
    "1": "mining_place_pickup",
    "mining_place_pickup": "mining_place_pickup",
    "act2": "stations_ui",
    "2": "stations_ui",
    "stations_ui": "stations_ui",
    "act3": "villager_trade",
    "3": "villager_trade",
    "villager_trade": "villager_trade",
    "act4": "combat_food_effects_respawn",
    "4": "combat_food_effects_respawn",
    "combat_food_effects_respawn": "combat_food_effects_respawn",
    "act5": "nether_portal",
    "5": "nether_portal",
    "nether_portal": "nether_portal",
    "act6": "end_portal_dragon",
    "6": "end_portal_dragon",
    "end_portal_dragon": "end_portal_dragon",
    "act7": "wire_protocol_audio_audit",
    "7": "wire_protocol_audio_audit",
    "wire_audio_audit": "wire_protocol_audio_audit",
    "act8": "workstations_extended",
    "8": "workstations_extended",
    "workstations_extended": "workstations_extended",
    "act9": "world_interactions",
    "9": "world_interactions",
    "world_interactions": "world_interactions",
    "act10": "pets_vehicles_nether_extras",
    "10": "pets_vehicles_nether_extras",
    "pets_vehicles_nether_extras": "pets_vehicles_nether_extras",
    "act11": "wire_protocol_audio_audit",
    "11": "wire_protocol_audio_audit",
    "wire_protocol_audio_audit": "wire_protocol_audio_audit",
    "act12": "raid",
    "12": "raid",
    "raid": "raid",
    "act_raid": "raid",
    "act13": "end_gateway_dragon_respawn",
    "13": "end_gateway_dragon_respawn",
    "end_post": "end_gateway_dragon_respawn",
    "end_gateway_dragon_respawn": "end_gateway_dragon_respawn",
    "act_end_gateway_dragon_respawn": "end_gateway_dragon_respawn",
    "act14": "wither_and_beacon",
    "14": "wither_and_beacon",
    "wither_beacon": "wither_and_beacon",
    "wither_and_beacon": "wither_and_beacon",
    "act_wither_and_beacon": "wither_and_beacon",
    "act15": "redstone_circuits",
    "15": "redstone_circuits",
    "redstone": "redstone_circuits",
    "redstone_circuits": "redstone_circuits",
    "act_redstone_circuits": "redstone_circuits",
    "act16": "multiplayer_2p_sync",
    "16": "multiplayer_2p_sync",
    "multiplayer": "multiplayer_2p_sync",
    "multiplayer_2p_sync": "multiplayer_2p_sync",
    "act_multiplayer_2p_sync": "multiplayer_2p_sync",
    "act17": "trial_chambers_1211",
    "17": "trial_chambers_1211",
    "trial_chambers": "trial_chambers_1211",
    "trial_chambers_1211": "trial_chambers_1211",
    "act_trial_chambers_1211": "trial_chambers_1211",
    "act18": "deep_dark_warden",
    "18": "deep_dark_warden",
    "deep_dark": "deep_dark_warden",
    "deep_dark_warden": "deep_dark_warden",
    "act_deep_dark_warden": "deep_dark_warden",
    "act19": "elytra_ocean_shulker",
    "19": "elytra_ocean_shulker",
    "elytra_ocean": "elytra_ocean_shulker",
    "elytra_ocean_shulker": "elytra_ocean_shulker",
    "act_elytra_ocean_shulker": "elytra_ocean_shulker",
}

DEFAULT_TARGET_DIR = "/data/tmp/megu-stepD-target"


def default_server_bin() -> pathlib.Path:
    target_dir = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", DEFAULT_TARGET_DIR))
    return target_dir / "dev-fast" / "megu"


# ---------------------------------------------------------------------------
# Data-driven protocol-767 registries loaded directly from repo sources
# ---------------------------------------------------------------------------

def _parse_rust_string_array(rs_text: str, static_name: str) -> list[str]:
    pat = re.compile(rf"static\s+{re.escape(static_name)}\s*:[^=]+=\s*\[(.*?)\];", re.S)
    m = pat.search(rs_text)
    if not m:
        raise RuntimeError(f"failed to locate {static_name} in proto/src/data_v767.rs")
    return re.findall(r'"(minecraft:[^"]+)"', m.group(1))


class Registries:
    def __init__(self) -> None:
        data_rs = (REPO_ROOT / "proto" / "src" / "data_v767.rs").read_text(encoding="utf-8")
        self.items = _parse_rust_string_array(data_rs, "V767_ITEMS")
        self.item_to_id = {name: i for i, name in enumerate(self.items)}
        self.entities = _parse_rust_string_array(data_rs, "V767_ENTITY_TYPES")
        self.entity_to_id = {name: i for i, name in enumerate(self.entities)}
        self.menus = _parse_rust_string_array(data_rs, "V767_MENUS")
        self.menu_to_id = {name: i for i, name in enumerate(self.menus)}
        self.components = _parse_rust_string_array(data_rs, "V767_COMPONENTS")
        self.component_to_id = {name: i for i, name in enumerate(self.components)}
        self.air_ids, self.state_to_block = load_air_ids()
        self.block_prop_defs: dict[str, tuple[int, int, list[tuple[str, list[str], int]]]] = {}
        blocks_json = json.loads((REPO_ROOT / "assets" / "blocks_1211.json").read_text(encoding="utf-8"))
        for entry in blocks_json:
            name = f"minecraft:{entry['name']}"
            prop_defs: list[tuple[str, list[str], int]] = []
            for st in entry.get("states", []):
                nvals = int(st["num_values"])
                vals = st.get("values")
                if vals is None:
                    vals = ["true", "false"] if st.get("type") == "bool" else [str(i) for i in range(nvals)]
                prop_defs.append((st["name"], list(vals), nvals))
            self.block_prop_defs[name] = (int(entry["minStateId"]), int(entry["maxStateId"]), prop_defs)
        sound_json = json.loads((REPO_ROOT / "assets" / "sound_facts_1211.json").read_text(encoding="utf-8"))
        self.sound_events: list[str] = [f"minecraft:{s}" for s in sound_json.get("sound_events", [])]
        potion_json = json.loads((REPO_ROOT / "assets" / "potion_facts_1211.json").read_text(encoding="utf-8"))
        self.effect_to_id: dict[str, int] = {
            e["id"]: int(e["registry_id"]) for e in potion_json.get("mob_effects", [])
        }
        self.id_to_effect: dict[int, str] = {v: k for k, v in self.effect_to_id.items()}

    def item_name(self, item_id: int) -> str:
        return self.items[item_id] if 0 <= item_id < len(self.items) else f"item:{item_id}"

    def item_id(self, name: str) -> int:
        full = name if ":" in name else f"minecraft:{name}"
        return self.item_to_id[full]

    def entity_name(self, etype: int) -> str:
        return self.entities[etype] if 0 <= etype < len(self.entities) else f"entity:{etype}"

    def entity_id(self, name: str) -> int:
        full = name if ":" in name else f"minecraft:{name}"
        return self.entity_to_id[full]

    def menu_id(self, name: str) -> int:
        full = name if ":" in name else f"minecraft:{name}"
        return self.menu_to_id[full]

    def comp_name(self, comp_id: int) -> str:
        return self.components[comp_id] if 0 <= comp_id < len(self.components) else f"comp:{comp_id}"

    def block_name(self, state_id: int) -> str:
        return self.state_to_block.get(state_id, f"state:{state_id}")

    def block_props(self, state_id: int) -> dict[str, str]:
        name = self.state_to_block.get(state_id)
        if not name:
            return {}
        spec = self.block_prop_defs.get(name)
        if not spec:
            return {}
        min_id, max_id, prop_defs = spec
        if not (min_id <= state_id <= max_id) or not prop_defs:
            return {}
        off = state_id - min_id
        props: dict[str, str] = {}
        for pname, vals, nvals in reversed(prop_defs):
            props[pname] = vals[off % nvals]
            off //= nvals
        return props

    def sound_name(self, holder_idx: int) -> str:
        if 0 <= holder_idx < len(self.sound_events):
            return self.sound_events[holder_idx]
        return f"registry:{holder_idx}"

    def effect_id(self, name: str) -> int:
        full = name if ":" in name else f"minecraft:{name}"
        return self.effect_to_id[full]

    def effect_name(self, eff_id: int) -> str:
        return self.id_to_effect.get(eff_id, f"effect:{eff_id}")


# ---------------------------------------------------------------------------
# Protocol-767 NBT, Slot & DataComponent wire helpers (matching proto/src/item_components.rs)
# ---------------------------------------------------------------------------

def _skip_nbt(r: p767.Reader, tag: int | None = None, depth: int = 0) -> None:
    if depth > 64:
        raise ValueError("NBT depth exceeded")
    if tag is None:
        tag = r.number("B")
    if tag == 0:
        return
    if tag == 1:
        r.take(1)
    elif tag == 2:
        r.take(2)
    elif tag in (3, 5):
        r.take(4)
    elif tag in (4, 6):
        r.take(8)
    elif tag == 7:
        n = r.number(">i")
        r.take(n)
    elif tag == 8:
        n = r.number(">H")
        r.take(n)
    elif tag == 9:
        et = r.number("B")
        n = r.number(">i")
        for _ in range(max(0, n)):
            _skip_nbt(r, et, depth + 1)
    elif tag == 10:
        while True:
            t = r.number("B")
            if t == 0:
                return
            nlen = r.number(">H")
            r.take(nlen)
            _skip_nbt(r, t, depth + 1)
    elif tag == 11:
        n = r.number(">i")
        r.take(n * 4)
    elif tag == 12:
        n = r.number(">i")
        r.take(n * 8)
    else:
        raise ValueError(f"unknown NBT tag {tag}")


def _read_nbt_text(r: p767.Reader) -> str | None:
    """Decode a network-NBT chat component title into plain text/key without losing sync."""
    tag = r.number("B")
    if tag == 0:
        return None
    if tag == 8:
        n = r.number(">H")
        return r.take(n).decode("utf-8", errors="replace")
    if tag == 10:
        text: str | None = None
        translate: str | None = None
        while True:
            t = r.number("B")
            if t == 0:
                return text if text is not None else translate
            nlen = r.number(">H")
            key = r.take(nlen).decode("utf-8", errors="replace")
            if t == 8 and key in ("text", "translate"):
                slen = r.number(">H")
                val = r.take(slen).decode("utf-8", errors="replace")
                if key == "text":
                    text = val
                else:
                    translate = val
            else:
                _skip_nbt(r, t, 1)
    _skip_nbt(r, tag, 0)
    return None


def _skip_id_set(r: p767.Reader) -> None:
    kind = r.varint()
    if kind == 0:
        r.string()
    else:
        for _ in range(kind - 1):
            r.varint()


def _skip_holder(r: p767.Reader, inline_fn: Callable[[p767.Reader], None]) -> None:
    if r.varint() == 0:
        inline_fn(r)


def _skip_block_predicate(r: p767.Reader) -> None:
    if r.number("B"):
        _skip_id_set(r)
    if r.number("B"):
        n = r.varint()
        for _ in range(n):
            r.string()
            exact = r.number("B")
            if exact:
                r.string()
            else:
                r.string()
                r.string()
    if r.number("B"):
        _skip_nbt(r)


def _skip_effect_details(r: p767.Reader, depth: int = 0) -> None:
    if depth >= 16:
        raise ValueError("potion effect nesting exceeded")
    r.varint()  # amplifier
    r.varint()  # duration
    r.take(3)   # ambient, show_particles, show_icon
    if r.number("B"):
        _skip_effect_details(r, depth + 1)


def _skip_mob_effect(r: p767.Reader) -> None:
    r.varint()  # id
    _skip_effect_details(r)


def _skip_explosion(r: p767.Reader) -> None:
    r.varint()  # shape
    for _ in range(r.varint()):
        r.take(4)
    for _ in range(r.varint()):
        r.take(4)
    r.take(2)  # has_trail, has_twinkle


def _skip_component(r: p767.Reader, reg: Registries, type_id: int, depth: int = 0) -> None:
    cname = reg.comp_name(type_id)
    if cname in (
        "minecraft:custom_data",
        "minecraft:intangible_projectile",
        "minecraft:debug_stick_state",
        "minecraft:entity_data",
        "minecraft:bucket_entity_data",
        "minecraft:block_entity_data",
        "minecraft:recipes",
        "minecraft:container_loot",
        "minecraft:lock",
        "minecraft:custom_name",
        "minecraft:item_name",
    ):
        _skip_nbt(r)
    elif cname in (
        "minecraft:max_stack_size",
        "minecraft:max_damage",
        "minecraft:damage",
        "minecraft:custom_model_data",
        "minecraft:rarity",
        "minecraft:repair_cost",
        "minecraft:map_id",
        "minecraft:map_post_processing",
        "minecraft:ominous_bottle_amplifier",
        "minecraft:base_color",
    ):
        r.varint()
    elif cname in ("minecraft:unbreakable", "minecraft:enchantment_glint_override"):
        r.take(1)
    elif cname in (
        "minecraft:creative_slot_lock",
        "minecraft:fire_resistant",
        "minecraft:hide_additional_tooltip",
        "minecraft:hide_tooltip",
    ):
        return
    elif cname in ("minecraft:enchantments", "minecraft:stored_enchantments"):
        for _ in range(r.varint()):
            r.varint()
            r.varint()
        r.take(1)
    elif cname == "minecraft:lore":
        for _ in range(r.varint()):
            _skip_nbt(r)
    elif cname in ("minecraft:can_place_on", "minecraft:can_break"):
        for _ in range(r.varint()):
            _skip_block_predicate(r)
        r.take(1)
    elif cname == "minecraft:attribute_modifiers":
        for _ in range(r.varint()):
            r.varint()
            r.string()
            r.take(8)
            r.varint()
            r.varint()
        r.take(1)
    elif cname == "minecraft:food":
        r.varint()
        r.take(4)
        r.take(1)
        r.take(4)
        if r.number("B"):
            parse_slot(r, reg, depth + 1)
        for _ in range(r.varint()):
            _skip_mob_effect(r)
            r.take(4)
    elif cname == "minecraft:tool":
        for _ in range(r.varint()):
            _skip_id_set(r)
            if r.number("B"):
                r.take(4)
            if r.number("B"):
                r.take(1)
        r.take(4)
        r.varint()
    elif cname == "minecraft:dyed_color":
        r.take(5)
    elif cname == "minecraft:map_color":
        r.take(4)
    elif cname == "minecraft:map_decorations":
        _skip_nbt(r)
    elif cname in ("minecraft:charged_projectiles", "minecraft:bundle_contents", "minecraft:container"):
        for _ in range(r.varint()):
            parse_slot(r, reg, depth + 1)
    elif cname == "minecraft:potion_contents":
        if r.number("B"):
            r.varint()
        if r.number("B"):
            r.take(4)
        for _ in range(r.varint()):
            _skip_mob_effect(r)
    elif cname == "minecraft:suspicious_stew_effects":
        for _ in range(r.varint()):
            r.varint()
            r.varint()
    elif cname == "minecraft:writable_book_content":
        for _ in range(r.varint()):
            r.string()
            if r.number("B"):
                r.string()
    elif cname == "minecraft:written_book_content":
        r.string()
        if r.number("B"):
            r.string()
        r.string()
        r.varint()
        for _ in range(r.varint()):
            _skip_nbt(r)
            if r.number("B"):
                _skip_nbt(r)
        r.take(1)
    elif cname == "minecraft:trim":
        _skip_holder(r, lambda rr: (rr.string(), rr.string(), rr.take(4), _skip_nbt(rr)))
        _skip_holder(r, lambda rr: (rr.string(), rr.varint(), _skip_nbt(rr), rr.take(1)))
        r.take(1)
    elif cname == "minecraft:instrument":
        def _inline_inst(rr: p767.Reader) -> None:
            if rr.varint() == 0:
                rr.string()
                if rr.number("B"):
                    rr.take(4)
            rr.take(8)
        _skip_holder(r, _inline_inst)
    elif cname == "minecraft:jukebox_playable":
        if r.number("B"):
            _skip_holder(r, lambda rr: (rr.varint(), _skip_nbt(rr), rr.take(4), rr.varint()))
        else:
            r.string()
        r.take(1)
    elif cname == "minecraft:lodestone_tracker":
        if r.number("B"):
            r.string()
            r.take(8)
        r.take(1)
    elif cname == "minecraft:firework_explosion":
        _skip_explosion(r)
    elif cname == "minecraft:fireworks":
        r.varint()
        for _ in range(r.varint()):
            _skip_explosion(r)
    elif cname == "minecraft:profile":
        if r.number("B"):
            r.string()
        if r.number("B"):
            r.take(16)
        for _ in range(r.varint()):
            r.string()
            r.string()
            if r.number("B"):
                r.string()
    elif cname == "minecraft:banner_patterns":
        for _ in range(r.varint()):
            if r.varint() == 0:
                r.string()
                r.string()
            r.varint()
    elif cname == "minecraft:pot_decorations":
        for _ in range(r.varint()):
            r.varint()
    elif cname == "minecraft:block_state":
        for _ in range(r.varint()):
            r.string()
            r.string()
    elif cname == "minecraft:bees":
        for _ in range(r.varint()):
            _skip_nbt(r)
            r.varint()
            r.varint()
    elif cname == "minecraft:note_block_sound":
        r.string()
    else:
        raise ValueError(f"unsupported component type {type_id} ({cname})")


def parse_slot(r: p767.Reader, reg: Registries, depth: int = 0) -> dict[str, Any]:
    if depth > 8:
        raise ValueError("slot nesting exceeded")
    count = r.varint()
    if count == 0:
        return {"item": 0, "name": "minecraft:air", "count": 0, "components": []}
    item_id = r.varint()
    n_add = r.varint()
    n_rem = r.varint()
    comps: list[str] = []
    for _ in range(n_add):
        ty = r.varint()
        comps.append(reg.comp_name(ty))
        _skip_component(r, reg, ty, depth)
    for _ in range(n_rem):
        r.varint()
    return {
        "item": item_id,
        "name": reg.item_name(item_id),
        "count": count,
        "components": comps,
    }


def _parse_merchant_item_cost(r: p767.Reader, reg: Registries) -> dict[str, Any]:
    item_id = r.varint()
    count = r.varint()
    n_comp = r.varint()
    for _ in range(n_comp):
        ty = r.varint()
        _skip_component(r, reg, ty)
    return {"item": item_id, "name": reg.item_name(item_id), "count": count}


def _parse_sound_packet(data: bytes, entity_bound: bool, reg: Registries | None = None) -> dict[str, Any]:
    r = p767.Reader(data)
    holder = r.varint()
    if holder == 0:
        name = r.string()
        if r.number("B"):
            r.take(4)
    else:
        name = reg.sound_name(holder - 1) if reg is not None else f"registry:{holder - 1}"
    category = r.varint()
    eid = None
    pos = None
    if entity_bound:
        eid = r.varint()
    else:
        x, y, z = r.number(">i"), r.number(">i"), r.number(">i")
        pos = (x / 8.0, y / 8.0, z / 8.0)
    volume = r.number(">f")
    pitch = r.number(">f")
    seed = r.number(">q")
    return {
        "name": name,
        "category": category,
        "eid": eid,
        "pos": pos,
        "volume": volume,
        "pitch": pitch,
        "seed": seed,
        "entity_bound": entity_bound,
    }


# ---------------------------------------------------------------------------
# Protocol-767 Survival Client Session
# ---------------------------------------------------------------------------

class SurvivalClient:
    def __init__(
        self,
        sock: socket.socket,
        proc: subprocess.Popen,
        reg: Registries,
        username: str = "SurvivalQA",
        port: int | None = None,
    ):
        self.sock = sock
        self.proc = proc
        self.reg = reg
        self.username = username
        self.port = port
        self.player_eid: int | None = None
        self.pos: tuple[float, float, float] | None = None
        self.yaw = 0.0
        self.pitch = 0.0
        self.teleports: list[tuple[float, float, float, int]] = []
        self.current_dim = "minecraft:overworld"
        self.dim_chunks: dict[str, int] = defaultdict(int)
        self.chunks: dict[tuple[int, int], list] = {}
        self.respawns: list[dict[str, Any]] = []
        self.last_respawn_at = 0.0
        self.login_at = time.monotonic()

        self.block_updates: list[tuple[tuple[int, int, int], int, str]] = []
        self.block_entity_updates: list[dict[str, Any]] = []
        self.add_entities: list[dict[str, Any]] = []
        self.entity_pos: dict[int, tuple[float, float, float]] = {}
        self.entity_move_events: list[int] = []
        self.equipment_events: list[dict[str, Any]] = []
        self.passengers: dict[int, list[int]] = {}
        self.removed_eids: list[int] = []
        self.exp_orbs: list[dict[str, Any]] = []
        self.take_items: list[tuple[int, int, int]] = []
        self.damage_events: list[int] = []
        self.hurt_animations: list[int] = []
        self.entity_events: list[tuple[int, int]] = []
        self.entity_data_eids: list[int] = []

        self.open_screens: list[dict[str, Any]] = []
        self.container_closes: list[int] = []
        self.window_menu_type: dict[int, int] = {}
        self.window_player_offset: dict[int, int] = {}
        self.window_state: dict[int, int] = {}
        self.window_slots: dict[int, dict[int, dict[str, Any]]] = defaultdict(dict)
        self.window_content_rev: dict[int, int] = defaultdict(int)
        self.window_data: dict[int, dict[int, int]] = defaultdict(dict)
        self.window_data_events: list[tuple[int, int, int]] = []
        self.slot_events: list[dict[str, Any]] = []
        self.carried: dict[int, dict[str, Any]] = {}
        self.merchant_offers: list[dict[str, Any]] = []

        self.health_updates: list[tuple[float, int, float]] = []
        self.exp_updates: list[tuple[float, int, int]] = []
        self.mob_effects: list[dict[str, Any]] = []
        self.removed_mob_effects: list[dict[str, Any]] = []
        self.boss_events: list[dict[str, Any]] = []
        self.acks: list[int] = []

        self.sounds: list[dict[str, Any]] = []
        self.level_events: list[dict[str, Any]] = []
        self.disconnect_reason: str | None = None
        self.parse_errors: list[str] = []
        self._seq = 1

    def next_seq(self) -> int:
        s = self._seq
        self._seq += 1
        return s

    def send(self, pid: int, body: bytes = b"") -> None:
        self.sock.sendall(p767.frame_packet(p767.vint(pid) + body, -1))

    def _recv_pkt(self) -> tuple[int, bytes]:
        try:
            length = p767.recv_vint(self.sock)
            buf = p767.recv_exact(self.sock, length)
        except AssertionError as exc:
            if self.disconnect_reason:
                raise AssertionError(f"disconnected by server: {self.disconnect_reason}") from exc
            raise
        r = p767.Reader(buf)
        pid = r.varint()
        return pid, r.take(len(r.data) - r.pos)

    def _guard(self, pid: int, fn: Callable[[], None]) -> None:
        try:
            fn()
        except Exception as exc:
            self.parse_errors.append(f"s2c 0x{pid:02x}: {exc}")

    def handle(self, pid: int, data: bytes) -> None:
        if pid == 0x26:  # keep_alive
            self.send(0x18, data)
        elif pid == 0x1D:  # disconnect (Play S2C)
            def _disc() -> None:
                self.disconnect_reason = _read_nbt_text(p767.Reader(data)) or "<disconnect>"
            self._guard(pid, _disc)
        elif pid == 0x0C:  # chunk_batch_finished
            self.send(0x08, struct.pack(">f", 25.0))
        elif pid == 0x40:  # player_position
            def _tp() -> None:
                r = p767.Reader(data)
                px, py, pz = r.number(">d"), r.number(">d"), r.number(">d")
                yaw, pitch = r.number(">f"), r.number(">f")
                _flags = r.number("B")
                tid = r.varint()
                self.pos = (px, py, pz)
                self.yaw, self.pitch = yaw, pitch
                self.teleports.append((px, py, pz, tid))
                self.send(0x00, p767.vint(tid))
            self._guard(pid, _tp)
        elif pid == 0x2B:  # login (join_game)
            def _login() -> None:
                r = p767.Reader(data)
                self.player_eid = r.number(">i")
                _dim_type, dim_name = p767.parse_join_game(data)
                self.current_dim = dim_name
            self._guard(pid, _login)
        elif pid == 0x47:  # respawn
            def _respawn() -> None:
                dim_type, dim_name = p767.parse_respawn(data)
                self.respawns.append({"dim_type": dim_type, "dimension": dim_name, "t": time.monotonic()})
                self.last_respawn_at = time.monotonic()
                self.current_dim = dim_name
                self.chunks.clear()
            self._guard(pid, _respawn)
        elif pid == 0x27:  # level_chunk_with_light
            def _chunk() -> None:
                cx, cz, sections, _, _, _ = decode_chunk(data)
                self.chunks[(cx, cz)] = sections
                if any(non_air > 0 for non_air, _ in sections):
                    self.dim_chunks[self.current_dim] += 1
            self._guard(pid, _chunk)
        elif pid == 0x07:  # block_entity_data
            def _bed() -> None:
                r = p767.Reader(data)
                pos = p767.unpack_position(r.take(8))
                be_type = r.varint()
                _skip_nbt(r)
                self.block_entity_updates.append({"pos": pos, "type": be_type})
            self._guard(pid, _bed)
        elif pid == 0x09:  # block_update
            def _bu() -> None:
                pos = p767.unpack_position(data[:8])
                st = p767.Reader(data[8:]).varint()
                self.block_updates.append((pos, st, self.reg.block_name(st)))
            self._guard(pid, _bu)
        elif pid == 0x49:  # section_blocks_update
            def _sbu() -> None:
                r = p767.Reader(data)
                section = r.number(">Q")
                sx = p767.signed(section >> 42, 22)
                sz = p767.signed((section >> 20) & 0x3FFFFF, 22)
                sy = p767.signed(section & 0xFFFFF, 20)
                for _ in range(r.varint()):
                    rec = r.varlong()
                    x = sx * 16 + ((rec >> 8) & 15)
                    y = sy * 16 + (rec & 15)
                    z = sz * 16 + ((rec >> 4) & 15)
                    st = rec >> 12
                    self.block_updates.append(((x, y, z), st, self.reg.block_name(st)))
            self._guard(pid, _sbu)
        elif pid == 0x01:  # add_entity
            def _ae() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                r.take(16)
                etype = r.varint()
                x, y, z = r.number(">d"), r.number(">d"), r.number(">d")
                self.entity_pos[eid] = (x, y, z)
                self.add_entities.append({
                    "eid": eid,
                    "etype": etype,
                    "name": self.reg.entity_name(etype),
                    "x": x,
                    "y": y,
                    "z": z,
                })
            self._guard(pid, _ae)
        elif pid == 0x2E:  # move_entity_pos
            def _mep() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                dx, dy, dz = r.number(">h") / 4096.0, r.number(">h") / 4096.0, r.number(">h") / 4096.0
                _on_ground = r.number("B")
                if eid in self.entity_pos:
                    px, py, pz = self.entity_pos[eid]
                    self.entity_pos[eid] = (px + dx, py + dy, pz + dz)
                self.entity_move_events.append(eid)
            self._guard(pid, _mep)
        elif pid == 0x2F:  # move_entity_pos_rot
            def _mepr() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                dx, dy, dz = r.number(">h") / 4096.0, r.number(">h") / 4096.0, r.number(">h") / 4096.0
                r.take(2)  # yaw, pitch bytes
                _on_ground = r.number("B")
                if eid in self.entity_pos:
                    px, py, pz = self.entity_pos[eid]
                    self.entity_pos[eid] = (px + dx, py + dy, pz + dz)
                self.entity_move_events.append(eid)
            self._guard(pid, _mepr)
        elif pid == 0x70:  # teleport_entity
            def _te() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                x, y, z = r.number(">d"), r.number(">d"), r.number(">d")
                r.take(2)  # yaw, pitch bytes
                _on_ground = r.number("B")
                self.entity_pos[eid] = (x, y, z)
                self.entity_move_events.append(eid)
            self._guard(pid, _te)
        elif pid == 0x5B:  # set_equipment
            def _eq() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                slots: list[dict[str, Any]] = []
                while r.pos < len(r.data):
                    raw_slot = r.number("B")
                    slot_id = raw_slot & 0x7F
                    stack = parse_slot(r, self.reg)
                    slots.append({"slot": slot_id, "stack": stack})
                    if (raw_slot & 0x80) == 0:
                        break
                self.equipment_events.append({"eid": eid, "slots": slots})
            self._guard(pid, _eq)
        elif pid == 0x5F:  # set_passengers (verified in proto/src/data_v767.rs)
            def _sp() -> None:
                r = p767.Reader(data)
                vehicle = r.varint()
                count = r.varint()
                self.passengers[vehicle] = [r.varint() for _ in range(count)]
            self._guard(pid, _sp)
        elif pid == 0x02:  # add_experience_orb
            def _xp() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                x, y, z = r.number(">d"), r.number(">d"), r.number(">d")
                amount = r.number(">h")
                self.exp_orbs.append({"eid": eid, "x": x, "y": y, "z": z, "amount": amount})
            self._guard(pid, _xp)
        elif pid == 0x42:  # remove_entities
            def _rem() -> None:
                r = p767.Reader(data)
                for _ in range(r.varint()):
                    eid = r.varint()
                    self.removed_eids.append(eid)
                    self.entity_pos.pop(eid, None)
                    self.passengers.pop(eid, None)
            self._guard(pid, _rem)
        elif pid == 0x6F:  # take_item_entity
            def _take() -> None:
                r = p767.Reader(data)
                self.take_items.append((r.varint(), r.varint(), r.varint()))
            self._guard(pid, _take)
        elif pid == 0x1A:  # damage_event
            def _dmg() -> None:
                self.damage_events.append(p767.Reader(data).varint())
            self._guard(pid, _dmg)
        elif pid == 0x24:  # hurt_animation
            def _hurt() -> None:
                self.hurt_animations.append(p767.Reader(data).varint())
            self._guard(pid, _hurt)
        elif pid == 0x1F:  # entity_event
            if len(data) >= 5:
                eid = struct.unpack_from(">i", data, 0)[0]
                self.entity_events.append((eid, data[4]))
        elif pid == 0x58:  # set_entity_data
            def _meta() -> None:
                self.entity_data_eids.append(p767.Reader(data).varint())
            self._guard(pid, _meta)
        elif pid == 0x33:  # open_screen
            def _os() -> None:
                r = p767.Reader(data)
                win = r.varint()
                menu = r.varint()
                self.window_menu_type[win] = menu
                self.window_player_offset.pop(win, None)
                self.open_screens.append({"window": win, "menu_type": menu})
            self._guard(pid, _os)
        elif pid == 0x12:  # container_close
            win = data[0] if data else -1
            self.window_menu_type.pop(win, None)
            self.window_player_offset.pop(win, None)
            self.container_closes.append(win)
        elif pid == 0x13:  # container_set_content
            def _cc() -> None:
                r = p767.Reader(data)
                win = r.number("B")
                sid = r.varint()
                cnt = r.varint()
                slots = {}
                for idx in range(cnt):
                    slots[idx] = parse_slot(r, self.reg)
                carried = parse_slot(r, self.reg)
                self.window_state[win] = sid
                self.window_slots[win] = slots
                self.carried[win] = carried
                # Vanilla shares Inventory.items (0..35) across window 0 and open menus.
                if win != 0 and cnt >= 36 and self.window_menu_type.get(win) != self.reg.menu_id("minecraft:lectern"):
                    offset = cnt - 36
                    self.window_player_offset[win] = offset
                    for i in range(36):
                        self.window_slots[0][9 + i] = slots[offset + i]
                self.window_content_rev[win] += 1
            self._guard(pid, _cc)
        elif pid == 0x15:  # container_set_slot
            def _cs() -> None:
                r = p767.Reader(data)
                win = r.number("B")
                sid = r.varint()
                slot = r.number(">h")
                stack = parse_slot(r, self.reg)
                if win == 255:  # signed -1: carried item update
                    self.carried[0] = stack
                    self.window_content_rev[0] += 1
                elif win == 254:  # signed -2: Vanilla direct player inventory update
                    if 0 <= slot <= 8:
                        self.window_slots[0][36 + slot] = stack
                    elif 9 <= slot <= 35:
                        self.window_slots[0][slot] = stack
                    elif 36 <= slot <= 39:
                        self.window_slots[0][8 - (slot - 36)] = stack
                    elif slot == 40:
                        self.window_slots[0][45] = stack
                    self.window_content_rev[0] += 1
                else:
                    self.window_state[win] = sid
                    if slot == -1:
                        self.carried[win] = stack
                    else:
                        self.window_slots[win][slot] = stack
                        if win != 0 and self.window_menu_type.get(win) != self.reg.menu_id("minecraft:lectern"):
                            offset = self.window_player_offset.get(win)
                            if offset is not None and offset <= slot < offset + 36:
                                self.window_slots[0][9 + (slot - offset)] = stack
                    self.window_content_rev[win] += 1
                self.slot_events.append({"window": win, "slot": slot, "stack": stack, "state_id": sid})
            self._guard(pid, _cs)
        elif pid == 0x14:  # container_set_data
            def _cd() -> None:
                win, prop, val = struct.unpack_from(">Bhh", data, 0)
                self.window_data[win][prop] = val
                self.window_data_events.append((win, prop, val))
            self._guard(pid, _cd)
        elif pid == 0x2D:  # merchant_offers
            def _mo() -> None:
                r = p767.Reader(data)
                win = r.varint()
                count = r.varint()
                offers = []
                for _ in range(count):
                    cost_a = _parse_merchant_item_cost(r, self.reg)
                    result = parse_slot(r, self.reg)
                    cost_b = _parse_merchant_item_cost(r, self.reg) if r.number("B") else None
                    disabled = bool(r.number("B"))
                    uses = r.number(">i")
                    max_uses = r.number(">i")
                    xp = r.number(">i")
                    special_price = r.number(">i")
                    _pm = r.number(">f")
                    _demand = r.number(">i")
                    offers.append({
                        "cost_a": cost_a,
                        "cost_b": cost_b,
                        "result": result,
                        "disabled": disabled,
                        "uses": uses,
                        "max_uses": max_uses,
                        "xp": xp,
                        "special_price": special_price,
                    })
                self.merchant_offers.append({"window": win, "offers": offers})
            self._guard(pid, _mo)
        elif pid == 0x5D:  # set_health
            def _hp() -> None:
                r = p767.Reader(data)
                hp = r.number(">f")
                food = r.varint()
                sat = r.number(">f")
                self.health_updates.append((hp, food, sat))
            self._guard(pid, _hp)
        elif pid == 0x5C:  # set_experience
            def _exp() -> None:
                r = p767.Reader(data)
                bar = r.number(">f")
                lvl = r.varint()
                tot = r.varint()
                self.exp_updates.append((bar, lvl, tot))
            self._guard(pid, _exp)
        elif pid == 0x76:  # update_mob_effect
            def _eff() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                eff_id = r.varint()
                amp = r.varint()
                dur = r.varint()
                flags = r.number("B")
                self.mob_effects.append({
                    "eid": eid,
                    "effect_id": eff_id,
                    "amp": amp,
                    "duration": dur,
                    "flags": flags,
                })
            self._guard(pid, _eff)
        elif pid == 0x43:  # remove_mob_effect
            def _rme() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                eff_id = r.varint()
                self.removed_mob_effects.append({"eid": eid, "effect_id": eff_id})
            self._guard(pid, _rme)
        elif pid == 0x0A:  # boss_event
            def _boss() -> None:
                r = p767.Reader(data)
                uuid = r.take(16).hex()
                action = r.varint()
                title: str | None = None
                progress: float | None = None
                if action == 0:  # ADD
                    title = _read_nbt_text(r)
                    progress = r.number(">f")
                elif action == 2:  # UPDATE_PROGRESS
                    progress = r.number(">f")
                elif action == 3:  # UPDATE_NAME
                    title = _read_nbt_text(r)
                self.boss_events.append({
                    "uuid": uuid,
                    "action": action,
                    "title": title,
                    "progress": progress,
                })
            self._guard(pid, _boss)
        elif pid == 0x05:  # block_changed_ack
            def _ack() -> None:
                self.acks.append(p767.Reader(data).varint())
            self._guard(pid, _ack)
        elif pid == 0x67:  # sound_entity
            self._guard(pid, lambda: self.sounds.append(_parse_sound_packet(data, True, self.reg)))
        elif pid == 0x68:  # sound_effect
            self._guard(pid, lambda: self.sounds.append(_parse_sound_packet(data, False, self.reg)))
        elif pid == 0x28:  # level_event
            def _le() -> None:
                r = p767.Reader(data)
                ev = r.number(">i")
                pos = p767.unpack_position(r.take(8))
                ev_data = r.number(">i")
                glob = bool(r.number("B"))
                self.level_events.append({"event": ev, "pos": pos, "data": ev_data, "global": glob})
            self._guard(pid, _le)

    def pump_for(self, seconds: float) -> None:
        self.pump_until(lambda: False, seconds)

    def pump_until(self, predicate: Callable[[], bool], timeout: float) -> bool:
        deadline = time.monotonic() + max(0.05, timeout)
        while time.monotonic() < deadline:
            if predicate():
                return True
            if self.proc.poll() is not None:
                raise RuntimeError(f"server exited unexpectedly (rc={self.proc.returncode})")
            rem = deadline - time.monotonic()
            if rem <= 0:
                break
            self.sock.settimeout(min(0.1, max(0.01, rem)))
            try:
                pid, data = self._recv_pkt()
            except socket.timeout:
                continue
            except EOFError as exc:
                raise RuntimeError("server closed connection") from exc
            self.handle(pid, data)
        return bool(predicate())

    # -- C2S action helpers --

    def move(self, x: float, y: float, z: float, on_ground: bool = True) -> None:
        self.send(0x1A, struct.pack(">ddd?", x, y, z, on_ground))
        self.pos = (x, y, z)

    def move_look(self, x: float, y: float, z: float, yaw: float, pitch: float, on_ground: bool = True) -> None:
        self.send(0x1B, struct.pack(">dddff?", x, y, z, yaw, pitch, on_ground))
        self.pos = (x, y, z)
        self.yaw = yaw
        self.pitch = pitch

    def look_at(self, tx: float, ty: float, tz: float, on_ground: bool = True) -> None:
        if self.pos is None:
            return
        px, py, pz = self.pos
        dx = tx - px
        dy = ty - (py + 1.62)
        dz = tz - pz
        yaw = math.degrees(math.atan2(-dx, dz))
        pitch = -math.degrees(math.atan2(dy, math.hypot(dx, dz)))
        self.move_look(px, py, pz, yaw, pitch, on_ground)

    def player_input(self, sideways: float = 0.0, forward: float = 0.0, jump: bool = False, unmount: bool = False) -> None:
        flags = (0x01 if jump else 0) | (0x02 if unmount else 0)
        # C2S 0x26 player_input (verified in proto/src/data_v767.rs & ServerboundPlayerInputPacket)
        self.send(0x26, struct.pack(">ffB", sideways, forward, flags))

    def use_item_on(self, pos: tuple[int, int, int], face: int = 1, hand: int = 0) -> int:
        seq = self.next_seq()
        body = (
            p767.vint(hand)
            + p767.position(*pos)
            + p767.vint(face)
            + struct.pack(">fff", 0.5, 0.5, 0.5)
            + b"\x00"
            + p767.vint(seq)
        )
        self.send(0x38, body)
        return seq

    def use_item(self, hand: int = 0) -> int:
        seq = self.next_seq()
        self.send(0x39, p767.vint(hand) + p767.vint(seq) + struct.pack(">ff", self.yaw, self.pitch))
        return seq

    def player_action(self, status: int, pos: tuple[int, int, int] = (0, 0, 0), face: int = 1) -> int:
        seq = self.next_seq()
        self.send(0x24, p767.vint(status) + p767.position(*pos) + bytes([face & 0xFF]) + p767.vint(seq))
        return seq

    def set_held_hotbar(self, idx: int) -> None:
        self.send(0x2F, struct.pack(">h", idx & 7))

    def click_slot(self, window: int, slot: int, button: int = 0, mode: int = 0) -> None:
        sid = self.window_state.get(window, 0)
        body = (
            bytes([window & 0xFF])
            + p767.vint(sid)
            + struct.pack(">hB", slot, button & 0xFF)
            + p767.vint(mode)
            + p767.vint(0)  # changed slots
            + p767.vint(0)  # empty carried stack (server-authoritative)
        )
        self.send(0x0E, body)

    def close_window(self, window: int) -> None:
        self.send(0x0F, bytes([window & 0xFF]))

    def button_click(self, window: int, button: int) -> None:
        self.send(0x0D, p767.vint(window) + p767.vint(button))

    def rename_item(self, name: str) -> None:
        self.send(0x2A, p767.string(name))

    def select_trade(self, index: int) -> None:
        self.send(0x2D, p767.vint(index))

    def set_beacon(self, primary: int | None, secondary: int | None = None) -> None:
        body = b""
        for eff in (primary, secondary):
            if eff is None:
                body += b"\x00"
            else:
                body += b"\x01" + p767.vint(eff)
        # C2S 0x2E set_beacon (verified in proto/src/data_v767.rs & ServerboundSetBeaconPacket)
        self.send(0x2E, body)

    def interact_entity(self, eid: int, kind: int, hand: int = 0, sneaking: bool = False) -> None:
        body = p767.vint(eid) + p767.vint(kind)
        if kind == 0:
            body += p767.vint(hand)
        elif kind == 2:
            body += struct.pack(">fff", 0.0, 0.5, 0.0) + p767.vint(hand)
        body += b"\x01" if sneaking else b"\x00"
        self.send(0x16, body)

    def client_command(self, action: int) -> None:
        self.send(0x09, p767.vint(action))

    def player_command(self, action: int, data: int = 0) -> None:
        # C2S 0x25 player_command (entity_action): eid VarInt, action VarInt, data VarInt
        self.send(0x25, p767.vint(self.player_eid or 0) + p767.vint(action) + p767.vint(data))

    # -- High-level inventory & console helpers --

    def console(self, cmds: str | list[str]) -> None:
        send_console(self.proc, cmds)

    def find_inv_slot(self, item_name: str, min_count: int = 1) -> int | None:
        full = item_name if ":" in item_name else f"minecraft:{item_name}"
        inv = self.window_slots.get(0, {})
        for slot in range(36, 45):
            st = inv.get(slot)
            if st and st["name"] == full and st["count"] >= min_count:
                return slot
        for slot in range(9, 36):
            st = inv.get(slot)
            if st and st["name"] == full and st["count"] >= min_count:
                return slot
        return None

    def total_inv_count(self, item_name: str) -> int:
        full = item_name if ":" in item_name else f"minecraft:{item_name}"
        return sum(
            st["count"]
            for slot, st in self.window_slots.get(0, {}).items()
            if 9 <= slot <= 44 and st["name"] == full
        )

    def give_item(self, item_spec: str, match_name: str, count: int = 1, timeout: float = 2.0, target: str = "@a") -> int:
        before = self.total_inv_count(match_name)
        self.console(f"give {target} {item_spec} {count}")
        ok = self.pump_until(lambda: self.total_inv_count(match_name) >= before + 1, timeout)
        if not ok:
            raise RuntimeError(f"give {item_spec} {count} did not arrive in inventory (count={self.total_inv_count(match_name)})")
        slot = self.find_inv_slot(match_name)
        if slot is None:
            raise RuntimeError(f"no inventory slot found for {match_name}")
        return slot

    def hold_item(self, item_name: str, timeout: float = 1.5) -> int:
        slot = self.find_inv_slot(item_name)
        if slot is None:
            raise RuntimeError(f"cannot hold missing item {item_name}")
        if 36 <= slot <= 44:
            hotbar = slot - 36
            self.set_held_hotbar(hotbar)
            self.pump_for(0.05)
            return hotbar
        # Move into hotbar slot 0 (window 0 slot 36)
        self.click_slot(0, slot, 0, 0)
        self.pump_until(lambda: self.carried.get(0, {}).get("count", 0) > 0, timeout)
        self.click_slot(0, 36, 0, 0)
        self.pump_until(lambda: self.window_slots[0].get(36, {}).get("count", 0) > 0, timeout)
        if self.carried.get(0, {}).get("count", 0) > 0:
            self.click_slot(0, slot, 0, 0)
            self.pump_for(0.1)
        self.set_held_hotbar(0)
        self.pump_for(0.05)
        return 0

    def move_item_in_window(self, window: int, inv_slot: int, offset: int, dst_slot: int, timeout: float = 1.5) -> bool:
        wslot = offset + (inv_slot - 9)
        rev0 = self.window_content_rev[window]
        self.click_slot(window, wslot, 0, 0)
        self.pump_until(
            lambda: self.window_content_rev[window] > rev0
            and self.carried.get(window, {}).get("count", 0) > 0,
            timeout,
        )
        rev1 = self.window_content_rev[window]
        self.click_slot(window, dst_slot, 0, 0)
        ok = self.pump_until(
            lambda: self.window_content_rev[window] > rev1
            and self.window_slots[window].get(dst_slot, {}).get("count", 0) > 0,
            timeout,
        )
        # Drop any leftover carried stack back into source
        if self.carried.get(window, {}).get("count", 0) > 0:
            self.click_slot(window, wslot, 0, 0)
            self.pump_for(0.1)
        return ok

    def open_station(self, pos: tuple[int, int, int], menu_name: str, timeout: float = 2.0) -> int:
        want = self.reg.menu_id(menu_name)
        sm = len(self.open_screens)
        self.use_item_on(pos, face=1)
        ok = self.pump_until(
            lambda: any(s["menu_type"] == want for s in self.open_screens[sm:]),
            timeout,
        )
        if not ok:
            raise RuntimeError(f"OpenScreen for {menu_name} (id={want}) did not arrive (got={self.open_screens[sm:]})")
        win = next(s["window"] for s in self.open_screens[sm:] if s["menu_type"] == want)
        self.pump_until(lambda: win in self.window_slots, 1.0)
        return win

    def wait_blocks(self, positions: list[tuple[int, int, int]], marker: int, timeout: float = 2.0) -> bool:
        return self.pump_until(
            lambda: all(any(p == pos for p, _, _ in self.block_updates[marker:]) for pos in positions),
            timeout,
        )

    def ensure_dim(self, dim_name: str, anchor: tuple[float, float, float], timeout: float = 5.0) -> None:
        if self.current_dim == dim_name:
            return
        rm = len(self.respawns)
        tm = len(self.teleports)
        self.console(f"execute in {dim_name} run tp @a {anchor[0]} {anchor[1]} {anchor[2]}")
        self.pump_until(
            lambda: any(r["dimension"] == dim_name for r in self.respawns[rm:])
            and len(self.teleports) > tm,
            timeout,
        )
        if self.pos is not None:
            self.move(self.pos[0], self.pos[1], self.pos[2], True)

    def ensure_overworld(self, anchor: tuple[float, float, float], timeout: float = 5.0) -> None:
        self.ensure_dim("minecraft:overworld", anchor, timeout)

    def restore_vitals(self, timeout: float = 1.5) -> None:
        if self.health_updates and self.health_updates[-1][0] <= 0.0:
            rm = len(self.respawns)
            self.client_command(0)  # PERFORM_RESPAWN
            self.pump_until(lambda: len(self.respawns) > rm, 3.0)
        hm = len(self.health_updates)
        self.console(["effect clear @a", "effect give @a minecraft:instant_health 1 10"])
        self.pump_until(lambda: any(hp >= 19.9 for hp, _, _ in self.health_updates[hm:]), timeout)

    def latest_block_update(self, pos: tuple[int, int, int], marker: int = 0) -> tuple[int, str] | None:
        for p, st, name in reversed(self.block_updates[marker:]):
            if p == pos:
                return st, name
        return None

    def prepare_survival_pad(self, base: tuple[int, int, int]) -> None:
        if self.health_updates and self.health_updates[-1][0] <= 0.0:
            self.restore_vitals()
        bx, by, bz = base
        marker = len(self.block_updates)
        self.console([
            "gamemode survival @a",
            f"fill {bx - 6} {by - 1} {bz - 6} {bx + 6} {by - 1} {bz + 6} minecraft:stone",
            f"fill {bx - 6} {by} {bz - 6} {bx + 6} {by + 5} {bz + 6} minecraft:air",
        ])
        self.wait_blocks([(bx, by - 1, bz)], marker, timeout=2.0)
        tm = len(self.teleports)
        self.console(f"tp @a {bx + 0.5} {float(by)} {bz + 0.5}")
        self.pump_until(lambda: len(self.teleports) > tm, 2.0)
        self.move(bx + 0.5, float(by), bz + 0.5, True)


# ---------------------------------------------------------------------------
# Result container
# ---------------------------------------------------------------------------

def _check(name: str, ok: bool, detail: str = "") -> dict[str, Any]:
    return {"name": name, "ok": bool(ok), "detail": detail}


def _run_subcheck(name: str, fn: Callable[[], tuple[bool, str]]) -> dict[str, Any]:
    try:
        ok, detail = fn()
        return _check(name, ok, detail)
    except Exception as exc:
        return _check(name, False, str(exc))


# ---------------------------------------------------------------------------
# Act 1: Mining, Drop, Pickup, Place
# ---------------------------------------------------------------------------

def act_mining_place_pickup(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.prepare_survival_pad(anchor)
    sc.console("clear @a")
    sc.pump_for(0.15)
    target = (bx + 2, by, bz)
    bm = len(sc.block_updates)
    sc.console(f"setblock {target[0]} {target[1]} {target[2]} minecraft:dirt")
    if not sc.wait_blocks([target], bm, 2.0):
        return [_check("mine_setup", False, f"dirt setblock produced no BlockUpdate at {target}")]

    am = len(sc.add_entities)
    tm = len(sc.take_items)
    bm2 = len(sc.block_updates)
    before_dirt = sc.total_inv_count("minecraft:dirt")

    sc.player_action(0, target, face=1)  # START_DESTROY_BLOCK
    sc.pump_for(min(1.0, max(0.2, deadline - time.monotonic())))
    sc.player_action(2, target, face=1)  # STOP_DESTROY_BLOCK

    mined = sc.pump_until(
        lambda: any(p == target and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm2:]),
        min(2.5, max(0.2, deadline - time.monotonic())),
    )
    dropped = sc.pump_until(
        lambda: any(
            e["name"] == "minecraft:item" and abs(e["x"] - (target[0] + 0.5)) < 2.5 and abs(e["z"] - (target[2] + 0.5)) < 2.5
            for e in sc.add_entities[am:]
        ),
        min(2.0, max(0.2, deadline - time.monotonic())),
    )
    # Walk directly onto drop position for pickup
    sc.move(target[0] + 0.5, float(by), target[2] + 0.5, True)
    picked_up = sc.pump_until(
        lambda: len(sc.take_items) > tm or sc.total_inv_count("minecraft:dirt") > before_dirt,
        min(2.5, max(0.2, deadline - time.monotonic())),
    )

    checks = [
        _check("mine_to_air", mined, "" if mined else f"block at {target} did not update to air"),
        _check("item_drop", dropped, "" if dropped else "no minecraft:item AddEntity after mining dirt"),
        _check("pickup", picked_up, "" if picked_up else f"no TakeItemEntity or inventory dirt gain (count={sc.total_inv_count('minecraft:dirt')})"),
    ]

    # Place back on adjacent cell
    def _place() -> tuple[bool, str]:
        if sc.total_inv_count("minecraft:dirt") < 1:
            return False, "no dirt in inventory to place"
        before_place = sc.total_inv_count("minecraft:dirt")
        sc.hold_item("minecraft:dirt")
        place_on = (bx + 2, by - 1, bz + 1)
        placed_pos = (bx + 2, by, bz + 1)
        sc.move(bx + 1.5, float(by), bz + 1.5, True)
        bm3 = len(sc.block_updates)
        sc.use_item_on(place_on, face=1)
        placed_ok = sc.pump_until(
            lambda: any(p == placed_pos and name == "minecraft:dirt" for p, _, name in sc.block_updates[bm3:]),
            2.0,
        )
        dec_ok = sc.pump_until(lambda: sc.total_inv_count("minecraft:dirt") < before_place, 1.5)
        if not placed_ok:
            return False, f"no dirt BlockUpdate at {placed_pos} (saw={sc.block_updates[bm3:][-4:]})"
        if not dec_ok:
            return False, f"dirt count did not decrement ({before_place} -> {sc.total_inv_count('minecraft:dirt')})"
        return True, ""

    checks.append(_run_subcheck("place_and_decrement", _place))
    return checks


# ---------------------------------------------------------------------------
# Act 2: Real Station UI Round-Trips (5 stations)
# ---------------------------------------------------------------------------

def act_stations_ui(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.prepare_survival_pad(anchor)
    checks: list[dict[str, Any]] = []

    def _remaining(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _crafting() -> tuple[bool, str]:
        pos = (bx + 2, by, bz)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:crafting_table"])
        sc.wait_blocks([pos], bm, 2.0)
        log_slot = sc.give_item("minecraft:oak_log", "minecraft:oak_log", 4)
        win = sc.open_station(pos, "minecraft:crafting")
        try:
            if not sc.move_item_in_window(win, log_slot, 10, 1):
                return False, "failed to move oak_log into crafting slot 1"
            got_planks = sc.pump_until(
                lambda: sc.window_slots[win].get(0, {}).get("name") == "minecraft:oak_planks",
                _remaining(2.0),
            )
            if not got_planks:
                return False, f"crafting output slot 0 was {sc.window_slots[win].get(0)}"
            before = sc.total_inv_count("minecraft:oak_planks")
            # Shift-click result slot 0 into inventory
            sc.click_slot(win, 0, 0, 1)
            taken = sc.pump_until(
                lambda: sc.total_inv_count("minecraft:oak_planks") >= before + 1
                or sc.carried.get(win, {}).get("name") == "minecraft:oak_planks",
                _remaining(2.0),
            )
            if not taken:
                return False, "taking oak_planks from crafting slot 0 did not land in inventory"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _furnace() -> tuple[bool, str]:
        pos = (bx - 2, by, bz)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:furnace"])
        sc.wait_blocks([pos], bm, 2.0)
        raw_slot = sc.give_item("minecraft:raw_iron", "minecraft:raw_iron", 2)
        coal_slot = sc.give_item("minecraft:coal", "minecraft:coal", 2)
        win = sc.open_station(pos, "minecraft:furnace")
        try:
            dm = len(sc.window_data_events)
            if not sc.move_item_in_window(win, raw_slot, 3, 0):
                return False, "failed to insert raw_iron into furnace slot 0"
            if not sc.move_item_in_window(win, coal_slot, 3, 1):
                return False, "failed to insert coal into furnace slot 1"
            progress = sc.pump_until(
                lambda: any(w == win and prop == 2 and val > 0 for w, prop, val in sc.window_data_events[dm:]),
                _remaining(4.0),
            )
            smelted = sc.pump_until(
                lambda: sc.window_slots[win].get(2, {}).get("name") == "minecraft:iron_ingot",
                _remaining(12.5),
            )
            if not progress:
                return False, f"no cook progress ContainerSetData (data={sc.window_data[win]})"
            if not smelted:
                return False, f"furnace output slot 2 never produced iron_ingot (slot2={sc.window_slots[win].get(2)}, data={sc.window_data[win]})"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _enchanting() -> tuple[bool, str]:
        pos = (bx, by, bz - 2)
        # 15 bookshelves around pos with 1-block air gap
        shelf_cmds = ["clear @a", "xp set @a 30 levels", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:enchanting_table"]
        shelves = []
        for dx in (-2, -1, 0, 1, 2):
            for dz in (-2, -1, 0, 1, 2):
                if abs(dx) == 2 or abs(dz) == 2:
                    if len(shelves) < 15:
                        sx, sz = pos[0] + dx, pos[2] + dz
                        shelves.append((sx, by, sz))
                        shelf_cmds.append(f"setblock {sx} {by} {sz} minecraft:bookshelf")
        bm = len(sc.block_updates)
        sc.console(shelf_cmds)
        sc.wait_blocks([pos], bm, 2.0)
        sword_slot = sc.give_item("minecraft:diamond_sword", "minecraft:diamond_sword", 1)
        lapis_slot = sc.give_item("minecraft:lapis_lazuli", "minecraft:lapis_lazuli", 8)
        sc.move(pos[0] + 0.5, float(by), pos[2] + 1.5, True)
        em = len(sc.exp_updates)
        win = sc.open_station(pos, "minecraft:enchantment")
        try:
            dm = len(sc.window_data_events)
            if not sc.move_item_in_window(win, sword_slot, 2, 0):
                return False, "failed to put diamond_sword in enchanting slot 0"
            if not sc.move_item_in_window(win, lapis_slot, 2, 1):
                return False, "failed to put lapis_lazuli in enchanting slot 1"
            offers_ok = sc.pump_until(
                lambda: any(w == win and prop in (0, 1, 2) and val > 0 for w, prop, val in sc.window_data_events[dm:]),
                _remaining(2.5),
            )
            if not offers_ok:
                return False, f"enchanting offers never turned >0 (data={sc.window_data[win]})"
            sc.button_click(win, 0)
            enchanted = sc.pump_until(
                lambda: "minecraft:enchantments" in sc.window_slots[win].get(0, {}).get("components", []),
                _remaining(2.0),
            )
            xp_dropped = sc.pump_until(
                lambda: any(lvl < 30 for _, lvl, _ in sc.exp_updates[em:]),
                _remaining(1.5),
            )
            if not enchanted:
                return False, f"button 0 did not add minecraft:enchantments (slot0={sc.window_slots[win].get(0)})"
            if not xp_dropped:
                return False, f"XP level did not decrease after enchanting (exp={sc.exp_updates[em:]})"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _anvil() -> tuple[bool, str]:
        pos = (bx + 1, by, bz + 2)
        bm = len(sc.block_updates)
        sc.console(["clear @a", "xp set @a 10 levels", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:anvil"])
        sc.wait_blocks([pos], bm, 2.0)
        sword_slot = sc.give_item("minecraft:iron_sword", "minecraft:iron_sword", 1)
        sc.move(pos[0] + 0.5, float(by), pos[2] - 1.0, True)
        win = sc.open_station(pos, "minecraft:anvil")
        try:
            dm = len(sc.window_data_events)
            if not sc.move_item_in_window(win, sword_slot, 3, 0):
                return False, "failed to put iron_sword in anvil slot 0"
            sc.rename_item("MeguBlade")
            cost_ok = sc.pump_until(
                lambda: any(w == win and prop == 0 and val > 0 for w, prop, val in sc.window_data_events[dm:]),
                _remaining(2.0),
            )
            out_ok = sc.pump_until(
                lambda: sc.window_slots[win].get(2, {}).get("name") == "minecraft:iron_sword"
                and sc.window_slots[win].get(2, {}).get("count", 0) > 0,
                _remaining(2.0),
            )
            if not cost_ok:
                return False, f"anvil cost ContainerSetData(0) never >0 (data={sc.window_data[win]})"
            if not out_ok:
                return False, f"anvil slot 2 output missing (slot2={sc.window_slots[win].get(2)})"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _brewing() -> tuple[bool, str]:
        pos = (bx - 1, by, bz + 2)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:brewing_stand"])
        sc.wait_blocks([pos], bm, 2.0)
        blaze_slot = sc.give_item("minecraft:blaze_powder", "minecraft:blaze_powder", 2)
        wart_slot = sc.give_item("minecraft:nether_wart", "minecraft:nether_wart", 2)
        # Water bottle (plain potion defaults to water in Vanilla 1.21.1/Megu)
        try:
            potion_slot = sc.give_item('minecraft:potion[minecraft:potion_contents={potion:"minecraft:water"}]', "minecraft:potion", 1)
        except Exception:
            potion_slot = sc.give_item("minecraft:potion", "minecraft:potion", 1)
        sc.move(pos[0] + 0.5, float(by), pos[2] - 1.0, True)
        win = sc.open_station(pos, "minecraft:brewing_stand")
        try:
            dm = len(sc.window_data_events)
            if not sc.move_item_in_window(win, blaze_slot, 5, 4):
                return False, "failed to insert blaze_powder into brewing slot 4"
            if not sc.move_item_in_window(win, wart_slot, 5, 3):
                return False, "failed to insert nether_wart into brewing slot 3"
            if not sc.move_item_in_window(win, potion_slot, 5, 0):
                return False, "failed to insert water bottle into brewing slot 0"
            fuel_ok = sc.pump_until(
                lambda: any(w == win and prop == 1 and val > 0 for w, prop, val in sc.window_data_events[dm:]),
                _remaining(2.5),
            )
            brew_vals: list[int] = []
            brew_ok = sc.pump_until(
                lambda: _collect_brew_advance(sc, win, dm, brew_vals),
                _remaining(4.0),
            )
            if not fuel_ok:
                return False, f"brewing fuel property never >0 (data={sc.window_data[win]})"
            if not brew_ok:
                return False, f"brewing timer property 0 never advanced (seen={brew_vals[-6:]}, data={sc.window_data[win]})"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    checks.append(_run_subcheck("crafting_table", _crafting))
    checks.append(_run_subcheck("furnace", _furnace))
    checks.append(_run_subcheck("enchanting_table", _enchanting))
    checks.append(_run_subcheck("anvil", _anvil))
    checks.append(_run_subcheck("brewing_stand", _brewing))
    return checks


def _collect_brew_advance(sc: SurvivalClient, win: int, dm: int, out: list[int]) -> bool:
    vals = [val for w, prop, val in sc.window_data_events[dm:] if w == win and prop == 0]
    out[:] = vals
    return any(0 < v < 400 for v in vals) or (len(vals) >= 2 and vals[-1] < vals[0])


# ---------------------------------------------------------------------------
# Act 3: Villager Trading
# ---------------------------------------------------------------------------

def act_villager_trade(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.prepare_survival_pad(anchor)
    vx, vy, vz = bx + 2, by, bz
    sc.console(["clear @a", "kill @e[type=minecraft:villager]"])
    sc.pump_for(0.1)
    emerald_slot = sc.give_item("minecraft:emerald", "minecraft:emerald", 8)
    am = len(sc.add_entities)
    sc.console(
        f'summon minecraft:villager {vx + 0.5} {vy} {vz + 0.5} '
        '{VillagerData:{profession:"minecraft:farmer",level:2},'
        'Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:1},'
        'sell:{id:"minecraft:bread",count:6},maxUses:16,uses:0,xp:2}]}}'
    )
    found = sc.pump_until(
        lambda: any(e["name"] == "minecraft:villager" for e in sc.add_entities[am:]),
        min(2.5, max(0.5, deadline - time.monotonic())),
    )
    if not found:
        return [_check("villager_summon", False, "summon villager produced no AddEntity")]
    villager = next(e for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:villager")
    eid = villager["eid"]
    vpos = sc.entity_pos.get(eid, (vx + 0.5, float(vy), vz + 0.5))
    sc.move(vpos[0] - 1.2, vpos[1], vpos[2], True)
    sc.pump_for(0.1)
    vpos = sc.entity_pos.get(eid, (vx + 0.5, float(vy), vz + 0.5))
    sc.look_at(vpos[0], vpos[1] + 1.0, vpos[2])

    sm = len(sc.open_screens)
    mm = len(sc.merchant_offers)
    merchant_menu = sc.reg.menu_id("minecraft:merchant")
    opened = False
    for _attempt in range(2):
        sc.interact_entity(eid, kind=0, hand=0, sneaking=False)
        opened = sc.pump_until(
            lambda: any(s["menu_type"] == merchant_menu for s in sc.open_screens[sm:]),
            min(1.5, max(0.5, deadline - time.monotonic())),
        )
        if opened:
            break
        vpos = sc.entity_pos.get(eid, (vx + 0.5, float(vy), vz + 0.5))
        sc.move(vpos[0] - 1.2, vpos[1], vpos[2], True)
        sc.look_at(vpos[0], vpos[1] + 1.0, vpos[2])
        sc.pump_for(0.1)
    offers_ok = sc.pump_until(
        lambda: any(len(m["offers"]) > 0 for m in sc.merchant_offers[mm:]),
        min(2.0, max(0.5, deadline - time.monotonic())),
    )
    checks = [
        _check("merchant_open", opened, "" if opened else f"no OpenScreen(merchant={merchant_menu})"),
        _check("merchant_offers", offers_ok, "" if offers_ok else f"no non-empty MerchantOffers (got={sc.merchant_offers[mm:]})"),
    ]
    if opened and offers_ok:
        win = next(s["window"] for s in sc.open_screens[sm:] if s["menu_type"] == merchant_menu)
        try:
            sc.select_trade(0)
            sc.pump_for(0.25)
            if sc.window_slots[win].get(0, {}).get("count", 0) == 0:
                sc.move_item_in_window(win, emerald_slot, 3, 0)
            out_ready = sc.pump_until(
                lambda: sc.window_slots[win].get(2, {}).get("count", 0) > 0,
                min(2.0, max(0.5, deadline - time.monotonic())),
            )
            if not out_ready:
                checks.append(_check("trade_complete", False, f"output slot 2 empty after SelectTrade(0) (slots={ {k: sc.window_slots[win].get(k) for k in (0,1,2)} })"))
            else:
                before_out = sc.total_inv_count("minecraft:bread")
                slot0_em = sc.window_slots[win].get(0, {})
                before_em = sc.total_inv_count("minecraft:emerald") + (
                    slot0_em.get("count", 0) if slot0_em.get("name") == "minecraft:emerald" else 0
                )
                sc.click_slot(win, 2, 0, 1)  # shift-click trade result
                traded = sc.pump_until(
                    lambda: sc.total_inv_count("minecraft:bread") > before_out,
                    min(2.0, max(0.5, deadline - time.monotonic())),
                )
                sc.pump_for(0.25)
                after_out = sc.total_inv_count("minecraft:bread")
                slot0_em_after = sc.window_slots[win].get(0, {})
                after_em = sc.total_inv_count("minecraft:emerald") + (
                    slot0_em_after.get("count", 0) if slot0_em_after.get("name") == "minecraft:emerald" else 0
                )
                em_dec = after_em < before_em
                checks.append(_check(
                    "trade_complete",
                    traded and em_dec,
                    "" if (traded and em_dec) else f"bread {before_out}->{after_out}, em {before_em}->{after_em}",
                ))
                bread_gain = after_out - before_out
                batch_ok = bread_gain >= 48 and after_em == 0
                checks.append(_check(
                    "trade_shift_batch",
                    batch_ok,
                    "" if batch_ok else f"shift-click traded {bread_gain} bread (expected 48 from 8 emeralds, rem_em={after_em})",
                ))
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _nether_villager_trade() -> tuple[bool, str]:
        nx, ny, nz = bx, 70, bz
        try:
            sc.ensure_dim("minecraft:the_nether", (nx + 0.5, float(ny), nz + 0.5), min(6.0, max(1.0, deadline - time.monotonic())))
            if sc.current_dim != "minecraft:the_nether":
                return False, f"failed to enter nether (dim={sc.current_dim})"
            bm = len(sc.block_updates)
            sc.console([
                f"execute in minecraft:the_nether run fill {nx - 4} {ny - 1} {nz - 4} {nx + 4} {ny - 1} {nz + 4} minecraft:stone",
                f"execute in minecraft:the_nether run fill {nx - 4} {ny} {nz - 4} {nx + 4} {ny + 4} {nz + 4} minecraft:air",
                f"execute in minecraft:the_nether run tp @a {nx - 0.5} {float(ny)} {nz + 0.5}",
            ])
            sc.wait_blocks([(nx, ny - 1, nz)], bm, 2.5)
            sc.move(nx - 0.5, float(ny), nz + 0.5, True)
            am_n = len(sc.add_entities)
            sc.console(
                f'execute in minecraft:the_nether run summon minecraft:villager {nx + 1.5} {ny} {nz + 0.5} '
                '{VillagerData:{profession:"minecraft:farmer",level:2},'
                'Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:1},'
                'sell:{id:"minecraft:bread",count:6},maxUses:16,uses:0,xp:2}]}}'
            )
            found_n = sc.pump_until(
                lambda: any(e["name"] == "minecraft:villager" for e in sc.add_entities[am_n:]),
                2.5,
            )
            if not found_n:
                return False, "summon nether villager produced no AddEntity"
            vn = next(e for e in reversed(sc.add_entities[am_n:]) if e["name"] == "minecraft:villager")
            veid = vn["eid"]
            vp = sc.entity_pos.get(veid, (nx + 1.5, float(ny), nz + 0.5))
            sc.look_at(vp[0], vp[1] + 1.0, vp[2])
            sm_n = len(sc.open_screens)
            sc.interact_entity(veid, kind=0, hand=0, sneaking=False)
            opened_n = sc.pump_until(
                lambda: any(s["menu_type"] == merchant_menu for s in sc.open_screens[sm_n:]),
                2.0,
            )
            if not opened_n:
                return False, f"no OpenScreen(merchant={merchant_menu}) for villager in minecraft:the_nether"
            win_n = next(s["window"] for s in sc.open_screens[sm_n:] if s["menu_type"] == merchant_menu)
            sc.close_window(win_n)
            sc.pump_for(0.1)
            return True, ""
        finally:
            sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))

    checks.append(_run_subcheck("nether_villager_trade", _nether_villager_trade))
    return checks


# ---------------------------------------------------------------------------
# Act 4: Combat, Bow, Eating, Status Effects, Bed + Death + Respawn
# ---------------------------------------------------------------------------

def act_combat_food_effects_respawn(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.prepare_survival_pad(anchor)
    # Night time prevents zombies from burning in sunlight during melee/shield checks.
    sc.console("time set 14000")
    sc.pump_for(0.1)
    checks: list[dict[str, Any]] = []

    def _combat_kill() -> tuple[bool, str]:
        sc.console(["clear @a", "kill @e[type=minecraft:zombie]", "effect give @a minecraft:instant_health 1 10"])
        sc.give_item("minecraft:diamond_sword", "minecraft:diamond_sword", 1)
        sc.hold_item("minecraft:diamond_sword")
        am = len(sc.add_entities)
        zx, zy, zz = bx + 1.5, float(by), bz + 0.5
        sc.console(f"summon minecraft:zombie {zx} {zy} {zz}")
        if not sc.pump_until(lambda: any(e["name"] == "minecraft:zombie" for e in sc.add_entities[am:]), 2.0):
            return False, "summon zombie produced no AddEntity"
        eid = next(e["eid"] for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:zombie")
        hm = len(sc.hurt_animations)
        dm = len(sc.damage_events)
        rm = len(sc.removed_eids)
        xm = len(sc.exp_orbs)
        im = len(sc.add_entities)
        for _ in range(10):
            if eid in sc.removed_eids[rm:]:
                break
            zpos = sc.entity_pos.get(eid, (zx, zy, zz))
            if sc.pos is not None:
                dist = math.hypot(zpos[0] - sc.pos[0], zpos[2] - sc.pos[2])
                if dist > 2.2:
                    tm_z = len(sc.teleports)
                    tx_z = max(bx - 5.5, min(bx + 5.5, zpos[0] - 1.5))
                    tz_z = max(bz - 5.5, min(bz + 5.5, zpos[2]))
                    sc.console(f"tp @a {tx_z} {float(by)} {tz_z}")
                    sc.pump_until(lambda tm_z=tm_z: len(sc.teleports) > tm_z, 1.5)
                    sc.move(tx_z, float(by), tz_z, True)
            sc.look_at(zpos[0], zpos[1] + 1.0, zpos[2])
            sc.interact_entity(eid, kind=1, sneaking=False)
            sc.pump_for(0.65)
        hurt_ok = any(h == eid for h in sc.hurt_animations[hm:]) or any(d == eid for d in sc.damage_events[dm:])
        killed = eid in sc.removed_eids[rm:]
        loot_or_xp = sc.pump_until(
            lambda: len(sc.exp_orbs) > xm
            or any(e["name"] == "minecraft:item" for e in sc.add_entities[im:]),
            1.5,
        )
        # Return onto solid stone pad center so subsequent bow/eat checks never hover off-pad.
        tm_r = len(sc.teleports)
        sc.console(f"tp @a {bx + 0.5} {float(by)} {bz + 0.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm_r, 1.5)
        sc.move(bx + 0.5, float(by), bz + 0.5, True)
        if not hurt_ok:
            return False, f"no HurtAnimation/DamageEvent for zombie eid={eid}"
        if not killed:
            return False, f"zombie eid={eid} was not removed after attacks"
        if not loot_or_xp:
            return False, "no AddExperienceOrb or item drop after killing zombie"
        return True, ""

    def _bow() -> tuple[bool, str]:
        sc.console("clear @a")
        sc.pump_for(0.1)
        sc.give_item("minecraft:bow", "minecraft:bow", 1)
        sc.give_item("minecraft:arrow", "minecraft:arrow", 16)
        sc.hold_item("minecraft:bow")
        sc.pump_for(0.1)
        arrow_ok = False
        for _attempt in range(2):
            am = len(sc.add_entities)
            sc.use_item(hand=0)
            sc.pump_for(0.75)
            sc.player_action(5)  # RELEASE_USE_ITEM
            arrow_ok = sc.pump_until(
                lambda am=am: any(e["name"] in ("minecraft:arrow", "minecraft:spectral_arrow") for e in sc.add_entities[am:]),
                1.8,
            )
            if arrow_ok:
                break
        return (arrow_ok, "" if arrow_ok else "no arrow AddEntity spawned on bow release")

    def _eat() -> tuple[bool, str]:
        sc.console(["clear @a", "effect give @a minecraft:hunger 6 60"])
        sc.give_item("minecraft:cooked_beef", "minecraft:cooked_beef", 4)
        sc.hold_item("minecraft:cooked_beef")
        # Wait for hunger to drain food below 20
        sc.pump_until(
            lambda: len(sc.health_updates) > 0 and sc.health_updates[-1][1] < 20,
            4.5,
        )
        sc.console("effect clear @a minecraft:hunger")
        sc.pump_for(0.15)
        before_food = sc.health_updates[-1][1] if sc.health_updates else 20
        before_beef = sc.total_inv_count("minecraft:cooked_beef")
        hm = len(sc.health_updates)
        sc.use_item(hand=0)
        dec_ok = sc.pump_until(lambda: sc.total_inv_count("minecraft:cooked_beef") < before_beef, 3.0)
        sc.player_action(5)
        sc.pump_for(0.15)
        food_up = any(food > before_food for _, food, _ in sc.health_updates[hm:])
        if not dec_ok:
            return False, f"cooked_beef did not decrement ({before_beef} -> {sc.total_inv_count('minecraft:cooked_beef')}, food_before={before_food})"
        if not food_up:
            return False, f"food did not rise after eating (before={before_food}, updates={sc.health_updates[hm:]})"
        return True, ""

    def _effects() -> tuple[bool, str]:
        em = len(sc.mob_effects)
        hm = len(sc.health_updates)
        sc.console([
            "effect give @a minecraft:regeneration 10 1",
            "effect give @a minecraft:absorption 10 0",
        ])
        eff_ok = sc.pump_until(lambda: len(sc.mob_effects) >= em + 2, 2.0)
        if not eff_ok:
            return False, f"expected >=2 UpdateMobEffect packets, got {len(sc.mob_effects) - em}"
        sc.pump_for(0.3)
        return True, f"effects={len(sc.mob_effects) - em}, hp_events={len(sc.health_updates) - hm}"

    def _shield_block() -> tuple[bool, str]:
        sc.console(["clear @a", "kill @e[type=minecraft:zombie]", "effect clear @a", "effect give @a minecraft:instant_health 1 10"])
        sc.pump_for(0.2)
        sc.give_item("minecraft:shield", "minecraft:shield", 1)
        sc.hold_item("minecraft:shield")
        sc.move(bx + 0.5, float(by), bz + 0.5, True)
        zx, zy, zz = bx + 2.2, float(by), bz + 0.5
        sc.look_at(zx, zy + 1.0, zz)
        # Vanilla LivingEntity.isBlocking requires 5 ticks (0.25s) of shield raise before blocking.
        sc.use_item(hand=0)
        sc.pump_for(0.35)
        hp_before = sc.health_updates[-1][0] if sc.health_updates else 20.0
        sm = len(sc.sounds)
        hm = len(sc.health_updates)
        am = len(sc.add_entities)
        sc.console(f"summon minecraft:zombie {zx} {zy} {zz}")
        try:
            if not sc.pump_until(lambda: any(e["name"] == "minecraft:zombie" for e in sc.add_entities[am:]), 2.0):
                return False, "summon zombie for shield_block produced no AddEntity"
            eid = next(e["eid"] for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:zombie")
            deadline_s = time.monotonic() + 2.5
            while time.monotonic() < deadline_s:
                zpos = sc.entity_pos.get(eid, (zx, zy, zz))
                sc.look_at(zpos[0], zpos[1] + 1.0, zpos[2])
                sc.pump_for(0.25)
            shield_sound = any("item.shield.block" in s["name"] for s in sc.sounds[sm:])
            no_damage = all(hp >= hp_before - 0.01 for hp, _, _ in sc.health_updates[hm:])
            ok = shield_sound or no_damage
            return ok, f"shield_sound={shield_sound}, hp_before={hp_before}, hp_events={sc.health_updates[hm:]}"
        finally:
            sc.player_action(5)  # release shield
            sc.console("kill @e[type=minecraft:zombie]")
            sc.pump_for(0.15)

    def _bed_death_respawn() -> tuple[bool, str]:
        bed_foot = (bx + 2, by, bz + 2)
        bed_head = (bx + 2, by, bz + 1)
        bm = len(sc.block_updates)
        sc.console([
            "time set 14000",
            f"setblock {bed_foot[0]} {bed_foot[1]} {bed_foot[2]} minecraft:red_bed[facing=north,part=foot]",
            f"setblock {bed_head[0]} {bed_head[1]} {bed_head[2]} minecraft:red_bed[facing=north,part=head]",
        ])
        sc.wait_blocks([bed_head], bm, 2.0)
        sc.move(bed_head[0] + 0.5, float(by), bed_head[2] - 1.0, True)
        sc.use_item_on(bed_head, face=1)
        sc.pump_for(0.4)
        sc.console(["effect clear @a", "kill @a"])
        died = sc.pump_until(
            lambda: len(sc.health_updates) > 0 and sc.health_updates[-1][0] <= 0.0,
            2.5,
        )
        if not died:
            return False, f"kill @a did not produce SetHealth <= 0 (last={sc.health_updates[-3:]})"
        rm = len(sc.respawns)
        hm = len(sc.health_updates)
        sc.client_command(0)  # PERFORM_RESPAWN
        respawned = sc.pump_until(lambda: len(sc.respawns) > rm, 3.0)
        hp_ok = sc.pump_until(lambda: any(hp >= 19.9 for hp, _, _ in sc.health_updates[hm:]), 2.5)
        if not respawned:
            return False, "ClientCommand(0) produced no Respawn packet"
        if not hp_ok:
            return False, f"HP not restored to 20.0 after respawn (updates={sc.health_updates[hm:]})"
        if sc.pos is not None:
            dist = math.hypot(sc.pos[0] - bed_head[0], sc.pos[2] - bed_head[2])
            if dist > 8.0:
                return False, f"respawned too far from bed ({dist:.1f}m, pos={sc.pos})"
        return True, ""

    checks.append(_run_subcheck("combat_kill_xp", _combat_kill))
    checks.append(_run_subcheck("bow_shoot", _bow))
    checks.append(_run_subcheck("real_eating", _eat))
    checks.append(_run_subcheck("status_effects", _effects))
    checks.append(_run_subcheck("shield_block", _shield_block))
    checks.append(_run_subcheck("bed_death_respawn", _bed_death_respawn))
    return checks


# ---------------------------------------------------------------------------
# Act 5: Nether Portal Build, Ignite, Travel & Return
# ---------------------------------------------------------------------------

def act_nether_portal(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    px, py, pz = bx - 1, by, bz + 2
    cmds = ["clear @a"]
    for x in range(px, px + 4):
        cmds.append(f"setblock {x} {py} {pz} minecraft:obsidian")
        cmds.append(f"setblock {x} {py + 4} {pz} minecraft:obsidian")
    for y in range(py + 1, py + 4):
        cmds.append(f"setblock {px} {y} {pz} minecraft:obsidian")
        cmds.append(f"setblock {px + 3} {y} {pz} minecraft:obsidian")
        cmds.append(f"setblock {px + 1} {y} {pz} minecraft:air")
        cmds.append(f"setblock {px + 2} {y} {pz} minecraft:air")
    bm = len(sc.block_updates)
    sc.console(cmds)
    sc.wait_blocks([(px + 1, py, pz), (px + 2, py + 4, pz)], bm, 2.0)

    sc.give_item("minecraft:flint_and_steel", "minecraft:flint_and_steel", 1)
    sc.hold_item("minecraft:flint_and_steel")
    sc.move(px + 1.5, float(py + 1), pz - 1.5, True)
    bm2 = len(sc.block_updates)
    sc.use_item_on((px + 1, py, pz), face=1)
    lit = sc.pump_until(
        lambda: any(name == "minecraft:nether_portal" for _, _, name in sc.block_updates[bm2:]),
        min(2.5, max(0.5, deadline - time.monotonic())),
    )
    checks = [_check("nether_ignite", lit, "" if lit else "flint_and_steel did not ignite nether_portal block")]
    if not lit:
        return checks

    rm = len(sc.respawns)
    nether_before = sc.dim_chunks["minecraft:the_nether"]
    sc.move(px + 1.5, float(py + 1), pz + 0.5, True)
    arrived = sc.pump_until(
        lambda: any(r["dimension"] == "minecraft:the_nether" for r in sc.respawns[rm:]),
        min(8.0, max(1.0, deadline - time.monotonic())),
    )
    chunks_ok = sc.pump_until(
        lambda: sc.dim_chunks["minecraft:the_nether"] > nether_before,
        min(5.0, max(0.5, deadline - time.monotonic())),
    )
    checks.append(_check("nether_enter", arrived and chunks_ok, "" if (arrived and chunks_ok) else f"respawn={arrived}, chunks={sc.dim_chunks['minecraft:the_nether'] - nether_before}"))
    if not arrived:
        return checks

    # Return through portal: step off portal slightly, pause, step back onto portal coords
    nether_pos = sc.pos
    if nether_pos is not None:
        rm2 = len(sc.respawns)
        sc.move(nether_pos[0] + 2.0, nether_pos[1], nether_pos[2], True)
        sc.pump_for(0.5)
        sc.move(nether_pos[0], nether_pos[1], nether_pos[2], True)
        returned = sc.pump_until(
            lambda: any(r["dimension"] == "minecraft:overworld" for r in sc.respawns[rm2:]),
            min(8.0, max(1.0, deadline - time.monotonic())),
        )
        checks.append(_check("nether_return", returned, "" if returned else "did not respawn back to minecraft:overworld via Nether portal"))
    else:
        checks.append(_check("nether_return", False, "no position received in Nether"))
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    return checks


# ---------------------------------------------------------------------------
# Act 6: End Portal, Ender Dragon, End Crystals & Bossbar
# ---------------------------------------------------------------------------

def act_end_portal_dragon(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    ox, oy, oz = bx - 2, by, bz + 1
    last_frame = (ox + 1, oy, oz)
    cmds = ["clear @a", f"fill {ox} {oy} {oz} {ox + 4} {oy} {oz + 4} minecraft:air"]
    for i in range(1, 4):
        n_pos = (ox + i, oy, oz)
        s_pos = (ox + i, oy, oz + 4)
        w_pos = (ox, oy, oz + i)
        e_pos = (ox + 4, oy, oz + i)
        cmds.append(f"setblock {n_pos[0]} {n_pos[1]} {n_pos[2]} minecraft:end_portal_frame[facing=south,eye={'false' if n_pos == last_frame else 'true'}]")
        cmds.append(f"setblock {s_pos[0]} {s_pos[1]} {s_pos[2]} minecraft:end_portal_frame[facing=north,eye=true]")
        cmds.append(f"setblock {w_pos[0]} {w_pos[1]} {w_pos[2]} minecraft:end_portal_frame[facing=east,eye=true]")
        cmds.append(f"setblock {e_pos[0]} {e_pos[1]} {e_pos[2]} minecraft:end_portal_frame[facing=west,eye=true]")
    bm = len(sc.block_updates)
    sc.console(cmds)
    sc.wait_blocks([last_frame, (ox + 3, oy, oz + 4)], bm, 2.5)

    sc.give_item("minecraft:ender_eye", "minecraft:ender_eye", 1)
    sc.hold_item("minecraft:ender_eye")
    sc.move(last_frame[0] + 0.5, float(oy), last_frame[2] - 1.5, True)
    bm2 = len(sc.block_updates)
    sc.use_item_on(last_frame, face=1)
    ignited = sc.pump_until(
        lambda: any(name == "minecraft:end_portal" for _, _, name in sc.block_updates[bm2:]),
        min(2.5, max(0.5, deadline - time.monotonic())),
    )
    checks = [_check("end_ignite", ignited, "" if ignited else "ender_eye did not ignite end_portal blocks")]
    if not ignited:
        return checks

    rm = len(sc.respawns)
    am = len(sc.add_entities)
    boss_m = len(sc.boss_events)
    end_before = sc.dim_chunks["minecraft:the_end"]
    sc.move(ox + 2.5, float(oy + 0.2), oz + 2.5, True)
    entered = sc.pump_until(
        lambda: any(r["dimension"] == "minecraft:the_end" for r in sc.respawns[rm:]),
        min(6.0, max(1.0, deadline - time.monotonic())),
    )
    chunks_ok = sc.pump_until(
        lambda: sc.dim_chunks["minecraft:the_end"] > end_before,
        min(5.0, max(0.5, deadline - time.monotonic())),
    )
    checks.append(_check("end_enter", entered and chunks_ok, "" if (entered and chunks_ok) else f"respawn={entered}, chunks={sc.dim_chunks['minecraft:the_end'] - end_before}"))
    if not entered:
        return checks

    dragon_ok = sc.pump_until(
        lambda: any(e["name"] == "minecraft:ender_dragon" for e in sc.add_entities[am:]),
        min(6.0, max(0.5, deadline - time.monotonic())),
    )
    boss_ok = sc.pump_until(lambda: len(sc.boss_events) > boss_m, 2.0)
    crystal_ok = sc.pump_until(
        lambda: any(e["name"] == "minecraft:end_crystal" for e in sc.add_entities[am:]),
        2.0,
    )
    checks.append(_check("ender_dragon_spawn", dragon_ok, "" if dragon_ok else "no minecraft:ender_dragon AddEntity in End"))
    checks.append(_check("dragon_bossbar", boss_ok, "" if boss_ok else "no BossEvent packet in End"))
    checks.append(_check("end_crystals", crystal_ok, "" if crystal_ok else "no minecraft:end_crystal AddEntity in End"))

    def _attack_target() -> tuple[bool, str]:
        crystals = [e for e in sc.add_entities[am:] if e["name"] == "minecraft:end_crystal"]
        if not crystals:
            return False, "no end_crystal entity to attack"
        target = crystals[0]
        eid = target["eid"]
        cx, cy, cz = sc.entity_pos.get(eid, (target["x"], target["y"], target["z"]))
        rm_e = len(sc.removed_eids)
        tm_e = len(sc.teleports)
        sc.console(f"execute in minecraft:the_end run tp @a {cx - 1.5} {cy} {cz}")
        sc.pump_until(lambda: len(sc.teleports) > tm_e, 2.5)
        sc.look_at(cx, cy + 0.5, cz)
        sc.interact_entity(eid, kind=1, sneaking=False)
        removed = sc.pump_until(lambda: eid in sc.removed_eids[rm_e:], 2.5)
        return (removed, "" if removed else f"attacking end_crystal (eid={eid}) did not remove it")

    def _dragon_damage_bossbar() -> tuple[bool, str]:
        dragons = [e for e in sc.add_entities[am:] if e["name"] == "minecraft:ender_dragon"]
        if not dragons:
            return False, "no ender_dragon entity spawned"
        sc.give_item("minecraft:diamond_sword", "minecraft:diamond_sword", 1)
        sc.hold_item("minecraft:diamond_sword")
        dragon = dragons[-1]
        deid = dragon["eid"]
        hm = len(sc.hurt_animations)
        dm = len(sc.damage_events)
        bm_e = len(sc.boss_events)
        prev_progs = [b["progress"] for b in sc.boss_events if b.get("progress") is not None]
        p_before = prev_progs[-1] if prev_progs else None

        def _has_hurt() -> bool:
            return any(h == deid for h in sc.hurt_animations[hm:]) or any(d == deid for d in sc.damage_events[dm:])

        def _has_prog_drop() -> bool:
            progs = [b["progress"] for b in sc.boss_events[bm_e:] if b.get("progress") is not None]
            return (p_before is not None and any(p < p_before - 1e-4 for p in progs)) or (
                p_before is None and any(p < 0.999 for p in progs)
            )

        for _ in range(5):
            dx, dy, dz = sc.entity_pos.get(deid, (dragon["x"], dragon["y"], dragon["z"]))
            tm_d = len(sc.teleports)
            sc.console(f"execute in minecraft:the_end run tp @a {dx - 2.0} {dy} {dz}")
            sc.pump_until(lambda tm_d=tm_d: len(sc.teleports) > tm_d, 2.0)
            sc.move(dx - 2.0, dy, dz, True)
            cx_d, cy_d, cz_d = sc.entity_pos.get(deid, (dx, dy, dz))
            sc.look_at(cx_d, cy_d + 1.0, cz_d)
            sc.interact_entity(deid, kind=1, sneaking=False)
            if sc.pump_until(lambda: _has_hurt() and _has_prog_drop(), 0.7):
                break

        sc.pump_until(lambda: _has_hurt() and _has_prog_drop(), 1.2)
        hurt = _has_hurt()
        new_progs = [b["progress"] for b in sc.boss_events[bm_e:] if b.get("progress") is not None]
        prog_drop = _has_prog_drop()
        ok = hurt or prog_drop
        detail = f"dragon eid={deid} hurt={hurt}, prog_drop={prog_drop}, boss_before={p_before}, boss_new={new_progs[-4:]}"
        return ok, "" if (hurt and prog_drop) else detail

    def _dragon_kill_exit_portal() -> tuple[bool, str]:
        bm_p = len(sc.block_updates)
        sc.console("execute in minecraft:the_end run kill @e[type=minecraft:ender_dragon]")
        portal_ok = sc.pump_until(
            lambda: any(
                name == "minecraft:end_portal" and abs(pos[0]) <= 4 and abs(pos[2]) <= 4
                for pos, _, name in sc.block_updates[bm_p:]
            ),
            min(5.0, max(1.0, deadline - time.monotonic())),
        )
        if not portal_ok:
            near = [(p, n) for p, _, n in sc.block_updates[bm_p:] if abs(p[0]) <= 6 and abs(p[2]) <= 6]
            return False, f"no minecraft:end_portal near (0,y,0) within 5s after killing dragon (saw={near[-6:]})"
        return True, ""

    # Vanilla EndCrystal.hurt detonates at power 6.0 and the dragon deals melee hits;
    # hold Resistance V across the End combat subchecks and clear after returning safely.
    em_r = len(sc.mob_effects)
    sc.console("effect give @a minecraft:resistance 30 4")
    sc.pump_until(lambda: len(sc.mob_effects) > em_r, 1.0)
    try:
        checks.append(_run_subcheck("attack_dragon_or_crystal", _attack_target))
        checks.append(_run_subcheck("dragon_damage_bossbar", _dragon_damage_bossbar))
        checks.append(_run_subcheck("dragon_kill_exit_portal", _dragon_kill_exit_portal))
    finally:
        sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
        sc.console("effect clear @a minecraft:resistance")
        sc.pump_for(0.1)
        last_hp = sc.health_updates[-1][0] if sc.health_updates else 20.0
        alive = last_hp > 0.0
        if alive and last_hp < 20.0:
            hm_heal = len(sc.health_updates)
            sc.console("effect give @a minecraft:instant_health 1 10")
            sc.pump_until(lambda: any(hp >= 19.9 for hp, _, _ in sc.health_updates[hm_heal:]), 1.0)
        checks.append(_check("player_alive_after_end", alive, "" if alive else f"player died in End (last_hp={last_hp})"))
    return checks


# ---------------------------------------------------------------------------
# Act 8: Extended Workstations (Stonecutter, Grindstone, Smithing, Loom, Cartography, Blast Furnace)
# ---------------------------------------------------------------------------

def act_workstations_extended(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _stonecutter() -> tuple[bool, str]:
        pos = (bx + 2, by, bz)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:stonecutter"])
        sc.wait_blocks([pos], bm, 2.0)
        stone_slot = sc.give_item("minecraft:stone", "minecraft:stone", 2)
        win = sc.open_station(pos, "minecraft:stonecutter")
        try:
            if not sc.move_item_in_window(win, stone_slot, 2, 0):
                return False, "failed to move stone into stonecutter slot 0"
            sc.button_click(win, 0)
            out_ok = sc.pump_until(
                lambda: sc.window_slots[win].get(1, {}).get("count", 0) > 0,
                _rem(2.0),
            )
            if not out_ok:
                return False, f"stonecutter output slot 1 empty (slot1={sc.window_slots[win].get(1)})"
            out_name = sc.window_slots[win][1]["name"]
            if out_name in ("minecraft:air", "minecraft:stone"):
                return False, f"unexpected stonecutter output item {out_name}"
            before = sc.total_inv_count(out_name)
            sc.click_slot(win, 1, 0, 1)
            taken = sc.pump_until(
                lambda: sc.total_inv_count(out_name) > before
                or sc.carried.get(win, {}).get("name") == out_name,
                _rem(2.0),
            )
            return taken, "" if taken else f"{out_name} did not land in inventory"
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _grindstone() -> tuple[bool, str]:
        pos = (bx - 2, by, bz)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:grindstone"])
        sc.wait_blocks([pos], bm, 2.0)
        sword_slot = sc.give_item(
            'minecraft:diamond_sword[minecraft:enchantments={levels:{"minecraft:sharpness":3}}]',
            "minecraft:diamond_sword",
            1,
        )
        xm = len(sc.exp_orbs)
        win = sc.open_station(pos, "minecraft:grindstone")
        try:
            if not sc.move_item_in_window(win, sword_slot, 3, 0):
                return False, "failed to move enchanted diamond_sword into grindstone slot 0"
            out_ok = sc.pump_until(
                lambda: sc.window_slots[win].get(2, {}).get("name") == "minecraft:diamond_sword"
                and "minecraft:enchantments" not in sc.window_slots[win].get(2, {}).get("components", []),
                _rem(2.0),
            )
            if not out_ok:
                return False, f"grindstone slot 2 invalid (slot2={sc.window_slots[win].get(2)})"
            sc.click_slot(win, 2, 0, 1)
            returned = sc.pump_until(
                lambda: any(
                    9 <= s <= 44
                    and st["name"] == "minecraft:diamond_sword"
                    and st["count"] > 0
                    and "minecraft:enchantments" not in st.get("components", [])
                    for s, st in sc.window_slots[0].items()
                ),
                _rem(2.0),
            )
            xp_ok = sc.pump_until(lambda: len(sc.exp_orbs) > xm, _rem(1.5))
            if not returned:
                return False, "unenchanted diamond_sword did not return to inventory"
            if not xp_ok:
                return False, "no AddExperienceOrb spawned after grindstone disenchant"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _smithing_table() -> tuple[bool, str]:
        pos = (bx, by, bz + 2)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:smithing_table"])
        sc.wait_blocks([pos], bm, 2.0)
        tpl_slot = sc.give_item("minecraft:netherite_upgrade_smithing_template", "minecraft:netherite_upgrade_smithing_template", 1)
        base_slot = sc.give_item("minecraft:diamond_chestplate", "minecraft:diamond_chestplate", 1)
        add_slot = sc.give_item("minecraft:netherite_ingot", "minecraft:netherite_ingot", 1)
        win = sc.open_station(pos, "minecraft:smithing")
        try:
            if not sc.move_item_in_window(win, tpl_slot, 4, 0):
                return False, "failed to move smithing template into slot 0"
            if not sc.move_item_in_window(win, base_slot, 4, 1):
                return False, "failed to move diamond_chestplate into slot 1"
            if not sc.move_item_in_window(win, add_slot, 4, 2):
                return False, "failed to move netherite_ingot into slot 2"
            out_ok = sc.pump_until(
                lambda: sc.window_slots[win].get(3, {}).get("name") == "minecraft:netherite_chestplate",
                _rem(2.0),
            )
            if not out_ok:
                return False, f"smithing slot 3 was {sc.window_slots[win].get(3)}"
            sc.click_slot(win, 3, 0, 1)
            taken = sc.pump_until(
                lambda: sc.total_inv_count("minecraft:netherite_chestplate") >= 1
                or sc.carried.get(win, {}).get("name") == "minecraft:netherite_chestplate",
                _rem(2.0),
            )
            return taken, "" if taken else "netherite_chestplate did not land in inventory"
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _loom() -> tuple[bool, str]:
        pos = (bx, by, bz - 2)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:loom"])
        sc.wait_blocks([pos], bm, 2.0)
        banner_slot = sc.give_item("minecraft:white_banner", "minecraft:white_banner", 1)
        dye_slot = sc.give_item("minecraft:red_dye", "minecraft:red_dye", 1)
        win = sc.open_station(pos, "minecraft:loom")
        try:
            if not sc.move_item_in_window(win, banner_slot, 4, 0):
                return False, "failed to move white_banner into loom slot 0"
            if not sc.move_item_in_window(win, dye_slot, 4, 1):
                return False, "failed to move red_dye into loom slot 1"
            sc.button_click(win, 1)
            out_ok = sc.pump_until(
                lambda: sc.window_slots[win].get(3, {}).get("name") == "minecraft:white_banner"
                and "minecraft:banner_patterns" in sc.window_slots[win].get(3, {}).get("components", []),
                _rem(2.0),
            )
            if not out_ok:
                return False, f"loom slot 3 missing banner_patterns (slot3={sc.window_slots[win].get(3)})"
            sc.click_slot(win, 3, 0, 1)
            taken = sc.pump_until(
                lambda: any(
                    9 <= s <= 44
                    and st["name"] == "minecraft:white_banner"
                    and "minecraft:banner_patterns" in st.get("components", [])
                    for s, st in sc.window_slots[0].items()
                ),
                _rem(2.0),
            )
            return taken, "" if taken else "patterned banner did not land in inventory"
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _cartography_table() -> tuple[bool, str]:
        pos = (bx + 2, by, bz + 2)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:cartography_table"])
        sc.wait_blocks([pos], bm, 2.0)
        sc.give_item("minecraft:map", "minecraft:map", 1)
        sc.hold_item("minecraft:map")
        sc.use_item(hand=0)
        created = sc.pump_until(lambda: sc.total_inv_count("minecraft:filled_map") >= 1, _rem(2.5))
        if not created:
            return False, "using minecraft:map did not produce minecraft:filled_map"
        map_slot = sc.find_inv_slot("minecraft:filled_map")
        paper_slot = sc.give_item("minecraft:paper", "minecraft:paper", 1)
        assert map_slot is not None
        win = sc.open_station(pos, "minecraft:cartography_table")
        try:
            if not sc.move_item_in_window(win, map_slot, 3, 0):
                return False, "failed to move filled_map into cartography slot 0"
            if not sc.move_item_in_window(win, paper_slot, 3, 1):
                return False, "failed to move paper into cartography slot 1"
            out_ok = sc.pump_until(
                lambda: sc.window_slots[win].get(2, {}).get("name") == "minecraft:filled_map",
                _rem(2.0),
            )
            if not out_ok:
                return False, f"cartography slot 2 was {sc.window_slots[win].get(2)}"
            sc.click_slot(win, 2, 0, 1)
            taken = sc.pump_until(
                lambda: sc.total_inv_count("minecraft:filled_map") >= 1
                or sc.carried.get(win, {}).get("name") == "minecraft:filled_map",
                _rem(2.0),
            )
            return taken, "" if taken else "zoomed filled_map did not land in inventory"
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _blast_furnace() -> tuple[bool, str]:
        pos = (bx - 2, by, bz + 2)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:blast_furnace"])
        sc.wait_blocks([pos], bm, 2.0)
        raw_slot = sc.give_item("minecraft:raw_iron", "minecraft:raw_iron", 2)
        coal_slot = sc.give_item("minecraft:coal", "minecraft:coal", 2)
        win = sc.open_station(pos, "minecraft:blast_furnace")
        try:
            if not sc.move_item_in_window(win, raw_slot, 3, 0):
                return False, "failed to move raw_iron into blast_furnace slot 0"
            if not sc.move_item_in_window(win, coal_slot, 3, 1):
                return False, "failed to move coal into blast_furnace slot 1"
            smelted = sc.pump_until(
                lambda: sc.window_slots[win].get(2, {}).get("name") == "minecraft:iron_ingot",
                _rem(9.5),
            )
            if not smelted:
                return False, f"blast_furnace slot 2 did not smelt iron_ingot within 9.5s (slot2={sc.window_slots[win].get(2)}, data={sc.window_data[win]})"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    checks.append(_run_subcheck("stonecutter", _stonecutter))
    checks.append(_run_subcheck("grindstone", _grindstone))
    checks.append(_run_subcheck("smithing_table", _smithing_table))
    checks.append(_run_subcheck("loom", _loom))
    checks.append(_run_subcheck("cartography_table", _cartography_table))
    checks.append(_run_subcheck("blast_furnace", _blast_furnace))
    return checks


# ---------------------------------------------------------------------------
# Act 9: World Interactions (Water Bucket, Redstone, Door+Chest, Bonemeal, Campfire+Cauldron, TNT)
# ---------------------------------------------------------------------------

def act_world_interactions(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    checks: list[dict[str, Any]] = []

    def _water_bucket() -> tuple[bool, str]:
        sc.console("clear @a")
        sc.give_item("minecraft:water_bucket", "minecraft:water_bucket", 1)
        sc.hold_item("minecraft:water_bucket")
        floor_pos = (bx + 2, by - 1, bz)
        water_pos = (bx + 2, by, bz)
        sc.move(bx + 0.5, float(by), bz + 0.5, True)
        bm = len(sc.block_updates)
        sc.look_at(floor_pos[0] + 0.5, floor_pos[1] + 1.0, floor_pos[2] + 0.5)
        # Vanilla BucketItem overrides use (C2S 0x39); real clients try useItemOn (0x38) then useItem (0x39).
        sc.use_item_on(floor_pos, face=1)
        sc.use_item(hand=0)
        placed = sc.pump_until(
            lambda: any(p == water_pos and name == "minecraft:water" for p, _, name in sc.block_updates[bm:]),
            2.0,
        )
        got_empty = sc.pump_until(lambda: sc.total_inv_count("minecraft:bucket") >= 1, 1.5)
        if not placed or not got_empty:
            return False, f"place water={placed}, got_bucket={got_empty}"
        bm2 = len(sc.block_updates)
        sc.hold_item("minecraft:bucket")
        sc.look_at(water_pos[0] + 0.5, water_pos[1] + 0.5, water_pos[2] + 0.5)
        sc.use_item(hand=0)
        scooped = sc.pump_until(
            lambda: any(p == water_pos and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm2:]),
            2.0,
        )
        got_water = sc.pump_until(lambda: sc.total_inv_count("minecraft:water_bucket") >= 1, 1.5)
        if not scooped or not got_water:
            return False, f"scoop air={scooped}, got_water_bucket={got_water}"
        return True, ""

    def _redstone_lever_lamp() -> tuple[bool, str]:
        lamp = (bx + 2, by, bz)
        lever = (bx + 2, by + 1, bz)
        bm = len(sc.block_updates)
        sc.console([
            f"setblock {lamp[0]} {lamp[1]} {lamp[2]} minecraft:redstone_lamp[lit=false]",
            f"setblock {lever[0]} {lever[1]} {lever[2]} minecraft:lever[face=floor,facing=north,powered=false]",
        ])
        sc.wait_blocks([lamp, lever], bm, 2.0)
        bm2 = len(sc.block_updates)
        sc.look_at(lever[0] + 0.5, lever[1] + 0.2, lever[2] + 0.5)
        sc.use_item_on(lever, face=1)
        lever_on = sc.pump_until(
            lambda: any(
                p == lever and name == "minecraft:lever" and sc.reg.block_props(st).get("powered") == "true"
                for p, st, name in sc.block_updates[bm2:]
            ),
            2.0,
        )
        lamp_lit = sc.pump_until(
            lambda: any(
                p == lamp and name == "minecraft:redstone_lamp" and sc.reg.block_props(st).get("lit") == "true"
                for p, st, name in sc.block_updates[bm2:]
            ),
            2.0,
        )
        if not lever_on or not lamp_lit:
            return False, f"lever_powered={lever_on}, lamp_lit={lamp_lit}"
        return True, ""

    def _door_and_chest() -> tuple[bool, str]:
        door_lo = (bx + 2, by, bz + 2)
        door_hi = (bx + 2, by + 1, bz + 2)
        chest = (bx - 2, by, bz)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {door_lo[0]} {door_lo[1]} {door_lo[2]} minecraft:oak_door[half=lower,facing=north,hinge=left,open=false]",
            f"setblock {door_hi[0]} {door_hi[1]} {door_hi[2]} minecraft:oak_door[half=upper,facing=north,hinge=left,open=false]",
            f"setblock {chest[0]} {chest[1]} {chest[2]} minecraft:chest",
        ])
        sc.wait_blocks([door_lo, chest], bm, 2.0)
        bm2 = len(sc.block_updates)
        sc.look_at(door_lo[0] + 0.5, door_lo[1] + 0.5, door_lo[2] + 0.5)
        sc.use_item_on(door_lo, face=1)
        opened = sc.pump_until(
            lambda: any(
                p == door_lo and name == "minecraft:oak_door" and sc.reg.block_props(st).get("open") == "true"
                for p, st, name in sc.block_updates[bm2:]
            ),
            2.0,
        )
        if not opened:
            return False, "oak_door did not update to open=true"
        cobble_slot = sc.give_item("minecraft:cobblestone", "minecraft:cobblestone", 4)
        sc.look_at(chest[0] + 0.5, chest[1] + 0.5, chest[2] + 0.5)
        win = sc.open_station(chest, "minecraft:generic_9x3")
        try:
            if not sc.move_item_in_window(win, cobble_slot, 27, 0):
                return False, "failed to deposit cobblestone into chest slot 0"
            in_chest = sc.pump_until(
                lambda: sc.window_slots[win].get(0, {}).get("name") == "minecraft:cobblestone",
                1.5,
            )
            if not in_chest:
                return False, f"chest slot 0 did not hold cobblestone ({sc.window_slots[win].get(0)})"
            sc.click_slot(win, 0, 0, 1)  # retrieve back to player inv
            got_back = sc.pump_until(
                lambda: sc.window_slots[win].get(0, {}).get("count", 0) == 0
                and sc.total_inv_count("minecraft:cobblestone") >= 4,
                1.5,
            )
            if not got_back:
                return False, "failed to retrieve cobblestone from chest"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    def _bonemeal_crop() -> tuple[bool, str]:
        farm = (bx + 2, by, bz - 2)
        crop = (bx + 2, by + 1, bz - 2)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {farm[0]} {farm[1]} {farm[2]} minecraft:farmland[moisture=7]",
            f"setblock {crop[0]} {crop[1]} {crop[2]} minecraft:wheat[age=0]",
        ])
        sc.wait_blocks([farm, crop], bm, 2.0)
        init_crop = sc.latest_block_update(crop, bm)
        init_state = init_crop[0] if init_crop else None
        sc.give_item("minecraft:bone_meal", "minecraft:bone_meal", 4)
        sc.hold_item("minecraft:bone_meal")
        before_bm = sc.total_inv_count("minecraft:bone_meal")
        bm2 = len(sc.block_updates)
        sc.look_at(crop[0] + 0.5, crop[1] + 0.2, crop[2] + 0.5)
        sc.use_item_on(crop, face=1)
        grew = sc.pump_until(
            lambda: any(
                p == crop and name == "minecraft:wheat" and st != init_state
                for p, st, name in sc.block_updates[bm2:]
            ),
            2.0,
        )
        dec = sc.pump_until(lambda: sc.total_inv_count("minecraft:bone_meal") < before_bm, 1.5)
        if not grew or not dec:
            return False, f"wheat_grew={grew}, bone_meal_dec={dec}"
        return True, ""

    def _campfire_and_cauldron() -> tuple[bool, str]:
        camp = (bx - 2, by, bz + 2)
        caul = (bx - 2, by, bz - 2)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {camp[0]} {camp[1]} {camp[2]} minecraft:campfire[lit=true]",
            f"setblock {caul[0]} {caul[1]} {caul[2]} minecraft:cauldron",
        ])
        sc.wait_blocks([camp, caul], bm, 2.0)
        sc.give_item("minecraft:beef", "minecraft:beef", 2)
        sc.hold_item("minecraft:beef")
        before_beef = sc.total_inv_count("minecraft:beef")
        sc.look_at(camp[0] + 0.5, camp[1] + 0.4, camp[2] + 0.5)
        sc.use_item_on(camp, face=1)
        beef_dec = sc.pump_until(lambda: sc.total_inv_count("minecraft:beef") < before_beef, 1.5)
        sc.give_item("minecraft:water_bucket", "minecraft:water_bucket", 1)
        sc.hold_item("minecraft:water_bucket")
        bm2 = len(sc.block_updates)
        sc.look_at(caul[0] + 0.5, caul[1] + 0.6, caul[2] + 0.5)
        sc.use_item_on(caul, face=1)
        caul_ok = sc.pump_until(
            lambda: any(p == caul and name == "minecraft:water_cauldron" for p, _, name in sc.block_updates[bm2:]),
            2.0,
        )
        bucket_ok = sc.pump_until(lambda: sc.total_inv_count("minecraft:bucket") >= 1, 1.5)
        if not beef_dec or not caul_ok or not bucket_ok:
            return False, f"beef_dec={beef_dec}, water_cauldron={caul_ok}, bucket={bucket_ok}"
        return True, ""

    def _tnt_ignite() -> tuple[bool, str]:
        # Place away from (bx+2, by, bz) where redstone_lever_lamp leaves a powered lamp.
        tnt_pos = (bx, by, bz + 3)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {tnt_pos[0]} {tnt_pos[1]} {tnt_pos[2]} minecraft:tnt"])
        sc.wait_blocks([tnt_pos], bm, 2.0)
        sc.give_item("minecraft:flint_and_steel", "minecraft:flint_and_steel", 1)
        sc.hold_item("minecraft:flint_and_steel")
        bm2 = len(sc.block_updates)
        am = len(sc.add_entities)
        sc.look_at(tnt_pos[0] + 0.5, tnt_pos[1] + 0.5, tnt_pos[2] + 0.5)
        sc.use_item_on(tnt_pos, face=1)
        became_air = sc.pump_until(
            lambda: any(p == tnt_pos and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm2:]),
            2.0,
        )
        spawned_tnt = sc.pump_until(
            lambda: any(e["name"] == "minecraft:tnt" for e in sc.add_entities[am:]),
            2.0,
        )
        sc.console("kill @e[type=minecraft:tnt]")
        sc.pump_for(0.1)
        if not became_air or not spawned_tnt:
            return False, f"tnt_air={became_air}, tnt_entity={spawned_tnt}"

        # Verify TNT ignition safety in minecraft:the_nether as well.
        nx, ny, nz = bx, 70, bz
        n_tnt_pos = (nx + 3, ny, nz)
        try:
            sc.ensure_dim("minecraft:the_nether", (nx + 0.5, float(ny), nz + 0.5), min(6.0, max(1.0, deadline - time.monotonic())))
            if sc.current_dim != "minecraft:the_nether":
                return False, f"failed to enter nether for tnt check (dim={sc.current_dim})"
            bm_n = len(sc.block_updates)
            sc.console([
                f"execute in minecraft:the_nether run fill {nx - 4} {ny - 1} {nz - 4} {nx + 4} {ny - 1} {nz + 4} minecraft:stone",
                f"execute in minecraft:the_nether run fill {nx - 4} {ny} {nz - 4} {nx + 4} {ny + 4} {nz + 4} minecraft:air",
                f"execute in minecraft:the_nether run setblock {n_tnt_pos[0]} {n_tnt_pos[1]} {n_tnt_pos[2]} minecraft:tnt",
                f"execute in minecraft:the_nether run tp @a {nx + 0.5} {float(ny)} {nz + 0.5}",
            ])
            sc.wait_blocks([n_tnt_pos], bm_n, 2.5)
            sc.move(nx + 0.5, float(ny), nz + 0.5, True)
            sc.hold_item("minecraft:flint_and_steel")
            bm_n2 = len(sc.block_updates)
            am_n = len(sc.add_entities)
            sc.look_at(n_tnt_pos[0] + 0.5, n_tnt_pos[1] + 0.5, n_tnt_pos[2] + 0.5)
            sc.use_item_on(n_tnt_pos, face=1)
            n_air = sc.pump_until(
                lambda: any(p == n_tnt_pos and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm_n2:]),
                2.0,
            )
            n_spawned = sc.pump_until(
                lambda: any(e["name"] == "minecraft:tnt" for e in sc.add_entities[am_n:]),
                2.0,
            )
            sc.console("execute in minecraft:the_nether run kill @e[type=minecraft:tnt]")
            sc.pump_for(0.1)
            if not n_air or not n_spawned:
                return False, f"nether tnt_air={n_air}, tnt_entity={n_spawned}"
            return True, ""
        finally:
            sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))

    checks.append(_run_subcheck("water_bucket_place_scoop", _water_bucket))
    checks.append(_run_subcheck("redstone_lever_lamp", _redstone_lever_lamp))
    checks.append(_run_subcheck("door_and_chest", _door_and_chest))
    checks.append(_run_subcheck("bonemeal_crop", _bonemeal_crop))
    checks.append(_run_subcheck("campfire_and_cauldron", _campfire_and_cauldron))
    checks.append(_run_subcheck("tnt_ignite", _tnt_ignite))
    return checks


# ---------------------------------------------------------------------------
# Act 10: Pets, Vehicles, Nether Respawn Anchor & Jukebox
# ---------------------------------------------------------------------------

def act_pets_vehicles_nether_extras(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    checks: list[dict[str, Any]] = []

    def _wolf_tame_and_tp() -> tuple[bool, str]:
        sc.console(["clear @a", "kill @e[type=minecraft:wolf]"])
        sc.give_item("minecraft:bone", "minecraft:bone", 16)
        sc.hold_item("minecraft:bone")
        am = len(sc.add_entities)
        sc.console(f"summon minecraft:wolf {bx + 2.0} {by} {bz + 0.5}")
        if not sc.pump_until(lambda: any(e["name"] == "minecraft:wolf" for e in sc.add_entities[am:]), 2.0):
            return False, "summon wolf produced no AddEntity"
        wolf = next(e for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:wolf")
        weid = wolf["eid"]
        evm = len(sc.entity_events)
        tamed = False
        for _ in range(16):
            wpos = sc.entity_pos.get(weid, (wolf["x"], wolf["y"], wolf["z"]))
            sc.look_at(wpos[0], wpos[1] + 0.4, wpos[2])
            sc.interact_entity(weid, kind=0, hand=0, sneaking=False)
            if sc.pump_until(lambda: any(e == weid and st == 7 for e, st in sc.entity_events[evm:]), 0.25):
                tamed = True
                break
        if not tamed:
            return False, f"wolf eid={weid} did not emit entity_event status=7 (tamed) within 16 bones"
        # Vanilla Wolf.tryToTame calls setOrderedToSit(true); stand the wolf up
        # with an empty-hand right-click so it can follow and teleport to owner.
        sc.console("clear @a")
        sc.pump_for(0.1)
        wpos = sc.entity_pos.get(weid, (wolf["x"], wolf["y"], wolf["z"]))
        sc.look_at(wpos[0], wpos[1] + 0.4, wpos[2])
        sc.interact_entity(weid, kind=0, hand=0, sneaking=False)
        sc.pump_for(0.2)
        tx, ty, tz = bx + 18, by, bz
        bm = len(sc.block_updates)
        sc.console([
            f"fill {tx - 3} {ty - 1} {tz - 3} {tx + 3} {ty - 1} {tz + 3} minecraft:stone",
            f"fill {tx - 3} {ty} {tz - 3} {tx + 3} {ty + 4} {tz + 3} minecraft:air",
        ])
        sc.wait_blocks([(tx, ty - 1, tz)], bm, 2.0)
        tm = len(sc.teleports)
        sc.console(f"tp @a {tx + 0.5} {float(ty)} {tz + 0.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(tx + 0.5, float(ty), tz + 0.5, True)
        teleported = sc.pump_until(
            lambda: weid in sc.entity_pos
            and math.hypot(sc.entity_pos[weid][0] - (tx + 0.5), sc.entity_pos[weid][2] - (tz + 0.5)) <= 6.0,
            4.0,
        )
        sc.console("kill @e[type=minecraft:wolf]")
        if not teleported:
            return False, f"tamed wolf did not teleport within 6m (wolf_pos={sc.entity_pos.get(weid)}, target=({tx + 0.5}, {tz + 0.5}))"
        return True, ""

    def _boat_mount_dismount() -> tuple[bool, str]:
        sc.move(bx + 0.5, float(by), bz + 0.5, True)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            "kill @e[type=minecraft:boat]",
            f"fill {bx + 1} {by - 2} {bz - 1} {bx + 3} {by - 2} {bz + 1} minecraft:stone",
            f"fill {bx + 1} {by - 1} {bz - 1} {bx + 3} {by - 1} {bz + 1} minecraft:water",
        ])
        sc.wait_blocks([(bx + 2, by - 1, bz)], bm, 2.0)
        am = len(sc.add_entities)
        sc.console(f"summon minecraft:boat {bx + 2.5} {by - 0.5} {bz + 0.5}")
        if not sc.pump_until(lambda: any(e["name"] == "minecraft:boat" for e in sc.add_entities[am:]), 2.0):
            return False, "summon boat produced no AddEntity"
        boat = next(e for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:boat")
        beid = boat["eid"]
        bpos = sc.entity_pos.get(beid, (bx + 2.5, by - 0.5, bz + 0.5))
        sc.look_at(bpos[0], bpos[1] + 0.3, bpos[2])
        sc.interact_entity(beid, kind=0, hand=0, sneaking=False)
        mounted = sc.pump_until(
            lambda: sc.player_eid is not None and sc.player_eid in sc.passengers.get(beid, []),
            2.0,
        )
        if not mounted:
            return False, f"SetPassengers (0x5f) did not include player_eid={sc.player_eid} (got={sc.passengers.get(beid)})"
        sc.player_input(0.0, 0.0, False, True)  # sneak/unmount via C2S 0x26
        dismounted = sc.pump_until(
            lambda: sc.player_eid is not None and sc.player_eid not in sc.passengers.get(beid, []),
            2.0,
        )
        sc.console("kill @e[type=minecraft:boat]")
        if not dismounted:
            return False, f"PlayerInput(0x26 unmount) did not dismount player_eid={sc.player_eid}"
        return True, ""

    def _nether_respawn_anchor() -> tuple[bool, str]:
        nx, ny, nz = bx, 70, bz
        try:
            sc.ensure_dim("minecraft:the_nether", (nx + 0.5, float(ny), nz + 0.5), min(6.0, max(1.0, deadline - time.monotonic())))
            if sc.current_dim != "minecraft:the_nether":
                return False, f"failed to enter nether (dim={sc.current_dim})"
            ap = (nx + 2, ny, nz)
            bm = len(sc.block_updates)
            sc.console([
                "clear @a",
                f"execute in minecraft:the_nether run fill {nx - 4} {ny - 1} {nz - 4} {nx + 4} {ny - 1} {nz + 4} minecraft:stone",
                f"execute in minecraft:the_nether run fill {nx - 4} {ny} {nz - 4} {nx + 4} {ny + 4} {nz + 4} minecraft:air",
                f"execute in minecraft:the_nether run setblock {ap[0]} {ap[1]} {ap[2]} minecraft:respawn_anchor[charges=0]",
                f"execute in minecraft:the_nether run tp @a {nx + 0.5} {float(ny)} {nz + 0.5}",
            ])
            sc.wait_blocks([ap], bm, 2.5)
            sc.move(nx + 0.5, float(ny), nz + 0.5, True)
            sc.give_item("minecraft:glowstone", "minecraft:glowstone", 2)
            sc.hold_item("minecraft:glowstone")
            before_gs = sc.total_inv_count("minecraft:glowstone")
            bm2 = len(sc.block_updates)
            sc.look_at(ap[0] + 0.5, ap[1] + 0.5, ap[2] + 0.5)
            sc.use_item_on(ap, face=1)
            charged = sc.pump_until(
                lambda: any(
                    p == ap and name == "minecraft:respawn_anchor" and sc.reg.block_props(st).get("charges") == "1"
                    for p, st, name in sc.block_updates[bm2:]
                ),
                2.0,
            )
            dec = sc.pump_until(lambda: sc.total_inv_count("minecraft:glowstone") < before_gs, 1.5)
            if not charged or not dec:
                return False, f"charges_1={charged}, glowstone_dec={dec}"
            return True, ""
        finally:
            sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))

    def _jukebox_disc() -> tuple[bool, str]:
        sc.prepare_survival_pad(anchor)
        jp = (bx + 2, by, bz)
        bm = len(sc.block_updates)
        sc.console(["clear @a", f"setblock {jp[0]} {jp[1]} {jp[2]} minecraft:jukebox"])
        sc.wait_blocks([jp], bm, 2.0)
        sc.give_item("minecraft:music_disc_cat", "minecraft:music_disc_cat", 1)
        sc.hold_item("minecraft:music_disc_cat")
        before_disc = sc.total_inv_count("minecraft:music_disc_cat")
        bm2 = len(sc.block_updates)
        lm = len(sc.level_events)
        sc.look_at(jp[0] + 0.5, jp[1] + 0.5, jp[2] + 0.5)
        sc.use_item_on(jp, face=1)
        dec = sc.pump_until(lambda: sc.total_inv_count("minecraft:music_disc_cat") < before_disc, 1.5)
        ev_or_state = sc.pump_until(
            lambda: any(ev["event"] == 1010 for ev in sc.level_events[lm:])
            or any(
                p == jp and name == "minecraft:jukebox" and sc.reg.block_props(st).get("has_record") == "true"
                for p, st, name in sc.block_updates[bm2:]
            ),
            2.0,
        )
        if not dec or not ev_or_state:
            return False, f"disc_dec={dec}, event_1010_or_has_record={ev_or_state}"
        return True, ""

    checks.append(_run_subcheck("wolf_tame_and_teleport", _wolf_tame_and_tp))
    checks.append(_run_subcheck("boat_mount_dismount", _boat_mount_dismount))
    checks.append(_run_subcheck("nether_respawn_anchor", _nether_respawn_anchor))
    checks.append(_run_subcheck("jukebox_disc", _jukebox_disc))
    return checks


# ---------------------------------------------------------------------------
# Act 12: Raid (Ominous Bottle -> Bad Omen -> Raid Omen -> Raid -> Kill Progress)
# ---------------------------------------------------------------------------

def act_raid(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    sc.console(["clear @a", "difficulty normal", "kill @e[type=minecraft:villager]"])
    sc.restore_vitals()

    bad_omen_id = sc.reg.effect_id("minecraft:bad_omen")
    raid_omen_id = sc.reg.effect_id("minecraft:raid_omen")
    raider_types = {
        "minecraft:pillager",
        "minecraft:vindicator",
        "minecraft:evoker",
        "minecraft:witch",
        "minecraft:ravager",
    }
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _is_raid_bar(ev: dict[str, Any]) -> bool:
        title = ev.get("title") or ""
        return "raid" in title.lower()

    bed_foot = (bx + 2, by, bz + 2)
    bed_head = (bx + 2, by, bz + 1)
    bell = (bx + 2, by, bz - 1)
    bm = len(sc.block_updates)
    am_v = len(sc.add_entities)
    sc.console([
        f"setblock {bed_foot[0]} {bed_foot[1]} {bed_foot[2]} minecraft:red_bed[facing=north,part=foot]",
        f"setblock {bed_head[0]} {bed_head[1]} {bed_head[2]} minecraft:red_bed[facing=north,part=head]",
        f"setblock {bell[0]} {bell[1]} {bell[2]} minecraft:bell[attachment=floor,facing=north]",
        f"summon minecraft:villager {bx + 2.5} {by} {bz + 0.5}",
    ])
    sc.wait_blocks([bed_head, bell], bm, 2.5)
    sc.pump_until(lambda: any(e["name"] == "minecraft:villager" for e in sc.add_entities[am_v:]), 2.5)
    # Give villager AI ticks time to scan and claim the bed/bell village POI.
    sc.pump_for(1.5)

    try:
        sc.move(bx + 1.5, float(by), bz + 0.5, True)
        sc.give_item("minecraft:ominous_bottle", "minecraft:ominous_bottle", 1)
        sc.hold_item("minecraft:ominous_bottle")
        before_bottles = sc.total_inv_count("minecraft:ominous_bottle")
        em = len(sc.mob_effects)
        boss_m = len(sc.boss_events)
        am_r = len(sc.add_entities)

        # Vanilla OminousBottleItem.getUseDuration == 32 ticks (1.6s).
        sc.use_item(hand=0)
        sc.pump_for(1.9)
        sc.player_action(5)

        got_bad_omen = sc.pump_until(
            lambda: any(
                e["eid"] == sc.player_eid and e["effect_id"] == bad_omen_id
                for e in sc.mob_effects[em:]
            ),
            _rem(2.0),
        )
        bottle_dec = sc.total_inv_count("minecraft:ominous_bottle") < before_bottles
        checks.append(_check(
            "ominous_bottle_bad_omen",
            got_bad_omen and bottle_dec,
            "" if (got_bad_omen and bottle_dec) else f"bad_omen_pkt={got_bad_omen}, bottle_dec={bottle_dec}, effects={[(sc.reg.effect_name(e['effect_id']), e['duration']) for e in sc.mob_effects[em:]]}",
        ))

        got_raid_omen = sc.pump_until(
            lambda: any(
                e["eid"] == sc.player_eid and e["effect_id"] == raid_omen_id
                for e in sc.mob_effects[em:]
            ),
            _rem(4.0),
        )
        checks.append(_check(
            "bad_omen_to_raid_omen",
            got_raid_omen,
            "" if got_raid_omen else f"no raid_omen (id={raid_omen_id}) packet after bad_omen near claimed bed/bell",
        ))

        # Vanilla Raid Omen lasts 600 ticks (30s) then triggers Raid.try_start
        # with a 300-tick (15s) wave countdown (~45s total).
        raid_bar_uuid: list[str] = []

        def _raid_bar_seen() -> bool:
            for ev in sc.boss_events[boss_m:]:
                if ev["action"] == 0 and _is_raid_bar(ev):
                    raid_bar_uuid[:] = [ev["uuid"]]
                    return True
            return False

        def _raider_seen() -> bool:
            return any(e["name"] in raider_types for e in sc.add_entities[am_r:])

        got_bar = sc.pump_until(_raid_bar_seen, _rem(40.0)) if got_raid_omen else False
        got_raider = sc.pump_until(_raider_seen, _rem(25.0)) if got_bar else False
        checks.append(_check(
            "raid_start_bossbar_and_raiders",
            got_bar and got_raider,
            "" if (got_bar and got_raider) else f"raid_bossbar={got_bar}, raiders={got_raider}, boss_titles={[e.get('title') for e in sc.boss_events[boss_m:] if e['action'] == 0]}",
        ))

        def _kill_raider_progress() -> tuple[bool, str]:
            raiders = [e for e in sc.add_entities[am_r:] if e["name"] in raider_types]
            if not raiders:
                return False, "no illager raider spawned to kill"
            if not raid_bar_uuid:
                return False, "no raid bossbar UUID captured"
            bar_id = raid_bar_uuid[0]
            # Wait briefly for the post-horn wave bossbar update (progress 0.0 -> 1.0)
            # before sampling p_before so killing a raider reliably decreases progress.
            sc.pump_until(
                lambda: any(
                    ev["uuid"] == bar_id and ev.get("progress") is not None and ev["progress"] > 0.5
                    for ev in sc.boss_events[boss_m:]
                ),
                _rem(2.0),
            )
            prev_progs = [
                ev["progress"] for ev in sc.boss_events[boss_m:]
                if ev["uuid"] == bar_id and ev.get("progress") is not None
            ]
            p_before = prev_progs[-1] if prev_progs else 1.0
            if p_before <= 0.0:
                p_before = 1.0
            sc.give_item("minecraft:netherite_sword", "netherite_sword", 1)
            sc.hold_item("netherite_sword")
            sc.console(f"effect give {sc.username} minecraft:instant_health 1 10")
            target = raiders[0]
            reid = target["eid"]
            rm = len(sc.removed_eids)
            bm_p = len(sc.boss_events)
            for attempt in range(14):
                if reid in sc.removed_eids[rm:]:
                    break
                if attempt == 7:
                    # Fallback to another live raider if the first moved out of reach/loaded area.
                    alt = next((e for e in raiders if e["eid"] != reid and e["eid"] not in sc.removed_eids[rm:]), None)
                    if alt is not None:
                        target = alt
                        reid = alt["eid"]
                rpos = sc.entity_pos.get(reid, (target["x"], target["y"], target["z"]))
                tm = len(sc.teleports)
                sc.console(f"tp {sc.username} {rpos[0]} {rpos[1]} {rpos[2]}")
                sc.pump_until(lambda tm=tm: len(sc.teleports) > tm, 1.5)
                sc.move(rpos[0], rpos[1], rpos[2], True)
                sc.look_at(rpos[0], rpos[1] + 1.0, rpos[2])
                sc.interact_entity(reid, kind=1, sneaking=False)
                sc.pump_for(0.65)
            killed = reid in sc.removed_eids[rm:]
            bar_updated = sc.pump_until(
                lambda: any(
                    ev["uuid"] == bar_id
                    and (
                        (ev["action"] == 2 and ev.get("progress") is not None and ev["progress"] < p_before - 1e-4)
                        or ev["action"] == 1
                    )
                    for ev in sc.boss_events[bm_p:]
                ),
                _rem(3.0),
            )
            if not killed or not bar_updated:
                return False, f"raider_killed={killed}, bossbar_progressed={bar_updated}, p_before={p_before}"
            return True, ""

        checks.append(_run_subcheck("raid_kill_progress", _kill_raider_progress))
    finally:
        for rname in ("pillager", "vindicator", "evoker", "witch", "ravager", "villager"):
            sc.console(f"kill @e[type=minecraft:{rname}]")
        sc.restore_vitals()
    return checks


# ---------------------------------------------------------------------------
# Act 13: End Post-Dragon (End Gateway Pearl Warp, 4-Crystal Respawn, Dragon Egg)
# ---------------------------------------------------------------------------

def act_end_gateway_dragon_respawn(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    try:
        sc.ensure_dim("minecraft:the_end", (0.5, 72.0, 0.5), _rem(8.0))
        if sc.current_dim != "minecraft:the_end":
            return [_check("enter_the_end", False, f"failed to enter minecraft:the_end (dim={sc.current_dim})")]

        def _gateway_pearl() -> tuple[bool, str]:
            gx, gy, gz = 24, 73, 0
            bm = len(sc.block_updates)
            sc.console([
                "clear @a",
                "effect give @a minecraft:resistance 15 4",
                f"execute in minecraft:the_end run fill {gx - 5} {gy - 1} {gz - 2} {gx + 2} {gy - 1} {gz + 2} minecraft:end_stone",
                f"execute in minecraft:the_end run fill {gx - 5} {gy} {gz - 2} {gx + 2} {gy + 3} {gz + 2} minecraft:air",
                f"execute in minecraft:the_end run setblock {gx} {gy} {gz} minecraft:end_gateway",
            ])
            sc.wait_blocks([(gx, gy, gz)], bm, 2.5)
            tm0 = len(sc.teleports)
            sc.console(f"execute in minecraft:the_end run tp @a {gx - 3.5} {float(gy)} {gz + 0.5}")
            sc.pump_until(lambda: len(sc.teleports) > tm0, 2.0)
            sc.move(gx - 3.5, float(gy), gz + 0.5, True)
            sc.give_item("minecraft:ender_pearl", "minecraft:ender_pearl", 1)
            sc.hold_item("minecraft:ender_pearl")
            origin = sc.pos or (gx - 3.5, float(gy), gz + 0.5)
            am = len(sc.add_entities)
            tm = len(sc.teleports)
            sc.look_at(gx + 0.5, gy + 0.5, gz + 0.5)
            sc.use_item(hand=0)
            pearl_ok = sc.pump_until(
                lambda: any(e["name"] == "minecraft:ender_pearl" for e in sc.add_entities[am:]),
                _rem(2.0),
            )
            warped = sc.pump_until(
                lambda: any(
                    math.hypot(tx - origin[0], tz - origin[2]) > 100.0
                    for tx, _, tz, _ in sc.teleports[tm:]
                ),
                _rem(4.0),
            )
            if not pearl_ok or not warped:
                return False, f"pearl_spawn={pearl_ok}, gateway_tp_gt_100m={warped}, tps={sc.teleports[tm:][-3:]}"
            return True, ""

        def _dragon_respawn_crystals() -> tuple[bool, str]:
            tm0 = len(sc.teleports)
            # Stand on a solid end_stone perch clear of the exit podium so flight_kick_tick
            # never treats the survival test client as hovering airborne.
            sc.console([
                "clear @a",
                "effect give @a minecraft:resistance 15 4",
                "execute in minecraft:the_end run fill 5 71 5 7 71 7 minecraft:end_stone",
                "execute in minecraft:the_end run fill 5 72 5 7 74 7 minecraft:air",
                "execute in minecraft:the_end run tp @a 6.5 72.0 6.5",
            ])
            sc.pump_until(lambda: len(sc.teleports) > tm0, 2.5)
            sc.move(6.5, 72.0, 6.5, True)
            sc.pump_for(0.4)

            def _find_portal() -> tuple[int, int, int] | None:
                p = next(
                    (pos for pos, _, name in reversed(sc.block_updates)
                     if name == "minecraft:end_portal" and abs(pos[0]) <= 3 and abs(pos[2]) <= 3),
                    None,
                )
                if p is not None:
                    return p
                if (0, 0) in sc.chunks:
                    ep_ids = {sid for sid, nm in sc.reg.state_to_block.items() if nm == "minecraft:end_portal"}
                    for sec_i, (_na, states) in enumerate(sc.chunks[(0, 0)]):
                        for idx_s, st in enumerate(states):
                            if st in ep_ids:
                                lx, lz, ly = idx_s & 15, (idx_s >> 4) & 15, (idx_s >> 8) & 15
                                if lx <= 3 and lz <= 3:
                                    return (lx, sec_i * 16 + ly, lz)
                return None

            portal_pos = _find_portal()
            portal_found = portal_pos is not None
            if portal_pos is None:
                bm_k = len(sc.block_updates)
                sc.console("execute in minecraft:the_end run kill @e[type=minecraft:ender_dragon]")
                portal_found = sc.pump_until(
                    lambda: any(
                        name == "minecraft:end_portal" and abs(p[0]) <= 3 and abs(p[2]) <= 3
                        for p, _, name in sc.block_updates[bm_k:]
                    ),
                    _rem(4.0),
                )
                portal_pos = _find_portal()
            if portal_pos is None:
                return False, f"exit portal not observed near (0,y,0) (portal_found={portal_found})"
            py = portal_pos[1]
            # Vanilla 1.21.1 EndPodiumFeature places the bedrock rim at radius 3
            # ((+-3, portal_y, 0), (0, portal_y, +-3)), and EndCrystalItem.useOn
            # requires clicking obsidian/bedrock; EndCrystal's 2x2 AABB overlaps
            # EndDragonFight.tryRespawn's AABB(portal.above(1).relative(dir, 2)).
            rim_blocks = [
                (3, py, 0),
                (-3, py, 0),
                (0, py, 3),
                (0, py, -3),
            ]
            sc.give_item("minecraft:end_crystal", "minecraft:end_crystal", 4)
            sc.hold_item("minecraft:end_crystal")
            am = len(sc.add_entities)
            bm_r = len(sc.block_updates)
            for idx, (rx, ry, rz) in enumerate(rim_blocks):
                tm_p = len(sc.teleports)
                sx_i = rx + (2 if rx > 0 else (-2 if rx < 0 else 0))
                sz_i = rz + (2 if rz > 0 else (-2 if rz < 0 else 0))
                sc.console([
                    f"execute in minecraft:the_end run setblock {sx_i} {ry} {sz_i} minecraft:end_stone",
                    f"execute in minecraft:the_end run tp @a {sx_i + 0.5} {float(ry + 1)} {sz_i + 0.5}",
                ])
                sc.pump_until(lambda tm_p=tm_p: len(sc.teleports) > tm_p, 1.5)
                sc.move(sx_i + 0.5, float(ry + 1), sz_i + 0.5, True)
                sc.look_at(rx + 0.5, ry + 1.0, rz + 0.5)
                want = idx + 1
                sc.use_item_on((rx, ry, rz), face=1)
                if not sc.pump_until(
                    lambda want=want: len([e for e in sc.add_entities[am:] if e["name"] == "minecraft:end_crystal"]) >= want,
                    1.5,
                ):
                    sc.move(sx_i + 0.5, float(ry + 1), sz_i + 0.5, True)
                    sc.use_item_on((rx, ry, rz), face=1)
                    sc.pump_until(
                        lambda want=want: len([e for e in sc.add_entities[am:] if e["name"] == "minecraft:end_crystal"]) >= want,
                        1.5,
                    )
            crystals = [e for e in sc.add_entities[am:] if e["name"] == "minecraft:end_crystal"]
            if len(crystals) < 4:
                return False, f"placed {len(crystals)}/4 end_crystal entities on bedrock rim at y={py}"
            # Respawn sequence starts by closing exit portal to air, emitting beams,
            # or spawning a new ender_dragon after restoration.
            respawn_started = sc.pump_until(
                lambda: any(
                    st in sc.reg.air_ids and abs(p[0]) <= 2 and p[1] == py and abs(p[2]) <= 2
                    for p, st, _ in sc.block_updates[bm_r:]
                )
                or any(e["name"] == "minecraft:ender_dragon" for e in sc.add_entities[am:]),
                _rem(8.0),
            )
            if not respawn_started:
                return False, f"4 crystals placed on bedrock rim {rim_blocks} (y={py}) but exit portal did not close / dragon respawn did not trigger"
            return True, ""

        def _dragon_egg_tp() -> tuple[bool, str]:
            ex, ey, ez = 42, 72, 40
            bm = len(sc.block_updates)
            sc.console([
                "clear @a",
                f"execute in minecraft:the_end run fill {ex - 4} {ey - 1} {ez - 4} {ex + 4} {ey - 1} {ez + 4} minecraft:end_stone",
                f"execute in minecraft:the_end run fill {ex - 4} {ey} {ez - 4} {ex + 4} {ey + 4} {ez + 4} minecraft:air",
                f"execute in minecraft:the_end run setblock {ex} {ey} {ez} minecraft:dragon_egg",
            ])
            sc.wait_blocks([(ex, ey, ez)], bm, 2.5)
            tm0 = len(sc.teleports)
            sc.console(f"execute in minecraft:the_end run tp @a {ex - 1.5} {float(ey)} {ez + 0.5}")
            sc.pump_until(lambda: len(sc.teleports) > tm0, 2.0)
            sc.move(ex - 1.5, float(ey), ez + 0.5, True)
            bm2 = len(sc.block_updates)
            sc.look_at(ex + 0.5, ey + 0.5, ez + 0.5)
            sc.use_item_on((ex, ey, ez), face=1)
            origin_air = sc.pump_until(
                lambda: any(p == (ex, ey, ez) and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm2:]),
                _rem(2.0),
            )
            moved_egg = sc.pump_until(
                lambda: any(
                    name == "minecraft:dragon_egg"
                    and p != (ex, ey, ez)
                    and abs(p[0] - ex) <= 15
                    and abs(p[1] - ey) <= 7
                    and abs(p[2] - ez) <= 15
                    for p, _, name in sc.block_updates[bm2:]
                ),
                _rem(2.0),
            )
            if not origin_air or not moved_egg:
                return False, f"origin_air={origin_air}, egg_teleported_nearby={moved_egg}"
            # Also verify Vanilla DragonEggBlock.attack (survival left-click START_DESTROY_BLOCK)
            # teleports the egg rather than mining it.
            bm3 = len(sc.block_updates)
            sc.console(f"execute in minecraft:the_end run setblock {ex} {ey} {ez} minecraft:dragon_egg")
            sc.pump_until(
                lambda: any(p == (ex, ey, ez) and nm == "minecraft:dragon_egg" for p, _, nm in sc.block_updates[bm3:]),
                _rem(2.0),
            )
            sc.move(ex - 1.5, float(ey), ez + 0.5, True)
            sc.look_at(ex + 0.5, ey + 0.5, ez + 0.5)
            bm4 = len(sc.block_updates)
            sc.player_action(0, (ex, ey, ez), face=1)
            atk_air = sc.pump_until(
                lambda: any(p == (ex, ey, ez) and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm4:]),
                _rem(2.5),
            )
            if not atk_air:
                return False, "left-click (DragonEggBlock.attack) did not teleport dragon_egg"
            return True, ""

        checks.append(_run_subcheck("dragon_respawn_crystals", _dragon_respawn_crystals))
        checks.append(_run_subcheck("dragon_egg_teleport", _dragon_egg_tp))
        checks.append(_run_subcheck("end_gateway_pearl_teleport", _gateway_pearl))
    finally:
        sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
        sc.move(bx + 0.5, float(by), bz + 0.5, True)
        sc.restore_vitals()
    return checks


# ---------------------------------------------------------------------------
# Act 14: Wither Build/Bossbar/Nether Star & Beacon Pyramid/Effect
# ---------------------------------------------------------------------------

def act_wither_and_beacon(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.prepare_survival_pad(anchor)
    sc.console(["clear @a", "difficulty normal", "kill @e[type=minecraft:wither]"])
    sc.restore_vitals()
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    wither_eid: list[int] = []
    wither_pos: list[tuple[float, float, float]] = []

    def _wither_summon() -> tuple[bool, str]:
        wx, wy, wz = bx + 3, by, bz
        bm = len(sc.block_updates)
        sc.console([
            f"fill {wx - 2} {wy} {wz - 1} {wx + 2} {wy + 3} {wz + 1} minecraft:air",
            f"setblock {wx} {wy} {wz} minecraft:soul_sand",
            f"setblock {wx} {wy + 1} {wz} minecraft:soul_sand",
            f"setblock {wx - 1} {wy + 1} {wz} minecraft:soul_sand",
            f"setblock {wx + 1} {wy + 1} {wz} minecraft:soul_sand",
            f"setblock {wx - 1} {wy + 2} {wz} minecraft:wither_skeleton_skull",
            f"setblock {wx} {wy + 2} {wz} minecraft:wither_skeleton_skull",
        ])
        sc.wait_blocks([(wx, wy + 2, wz), (wx + 1, wy + 1, wz)], bm, 2.5)
        sc.give_item("minecraft:wither_skeleton_skull", "minecraft:wither_skeleton_skull", 1)
        sc.hold_item("minecraft:wither_skeleton_skull")
        sc.move(wx + 0.5, float(wy), wz - 2.0, True)
        am = len(sc.add_entities)
        boss_m = len(sc.boss_events)
        sc.look_at(wx + 1.5, wy + 2.0, wz + 0.5)
        sc.use_item_on((wx + 1, wy + 1, wz), face=1)
        spawned = sc.pump_until(
            lambda: any(e["name"] == "minecraft:wither" for e in sc.add_entities[am:]),
            _rem(3.0),
        )
        if spawned:
            w = next(e for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:wither")
            wither_eid[:] = [w["eid"]]
            wither_pos[:] = [(w["x"], w["y"], w["z"])]
        boss_ok = sc.pump_until(
            lambda: any(
                ev["action"] == 0 and "wither" in (ev.get("title") or "").lower()
                for ev in sc.boss_events[boss_m:]
            ),
            _rem(3.0),
        )
        if not spawned or not boss_ok:
            return False, f"wither_spawned={spawned}, wither_bossbar={boss_ok}, boss_titles={[e.get('title') for e in sc.boss_events[boss_m:] if e['action'] == 0]}"
        return True, ""

    def _wither_kill_star() -> tuple[bool, str]:
        if not wither_eid:
            return False, "no wither entity spawned to kill"
        weid = wither_eid[0]
        before_star = sc.total_inv_count("minecraft:nether_star")
        rm = len(sc.removed_eids)
        am = len(sc.add_entities)
        # /kill uses genericKill damage, bypassing the 220-tick invulnerable spawn buildup.
        sc.console("kill @e[type=minecraft:wither]")
        removed = sc.pump_until(lambda: weid in sc.removed_eids[rm:], _rem(3.0))
        dropped = sc.pump_until(
            lambda: any(e["name"] == "minecraft:item" for e in sc.add_entities[am:]),
            _rem(3.0),
        )
        if dropped:
            sc.pump_for(0.35)
            item_e = next(e for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:item")
            ix, iy, iz = sc.entity_pos.get(item_e["eid"], (item_e["x"], item_e["y"], item_e["z"]))
            tm = len(sc.teleports)
            sc.console(f"tp @a {ix} {iy} {iz}")
            sc.pump_until(lambda: len(sc.teleports) > tm, 1.5)
            sc.move(ix, iy, iz, True)
        elif wither_pos:
            wx, wy, wz = wither_pos[0]
            tm = len(sc.teleports)
            sc.console(f"tp @a {wx} {wy} {wz}")
            sc.pump_until(lambda: len(sc.teleports) > tm, 1.5)
            sc.move(wx, wy, wz, True)
        got_star = sc.pump_until(
            lambda: sc.total_inv_count("minecraft:nether_star") > before_star,
            _rem(3.0),
        )
        if not removed or not dropped or not got_star:
            return False, f"wither_removed={removed}, item_dropped={dropped}, nether_star_picked={got_star}"
        return True, ""

    def _beacon_pyramid() -> tuple[bool, str]:
        sc.prepare_survival_pad(anchor)
        sc.console(["clear @a", "effect clear @a"])
        bcx, bcy, bcz = bx - 3, by + 1, bz
        bm = len(sc.block_updates)
        sc.console([
            f"fill {bcx - 1} {bcy - 1} {bcz - 1} {bcx + 1} {bcy - 1} {bcz + 1} minecraft:iron_block",
            f"fill {bcx - 1} {bcy} {bcz - 1} {bcx + 1} {bcy + 2} {bcz + 1} minecraft:air",
            f"clear {sc.username}",
            f"fill {bcx} {bcy + 1} {bcz} {bcx} {bcy + 64} {bcz} minecraft:air",
            f"setblock {bcx} {bcy} {bcz} minecraft:beacon",
        ])
        sc.wait_blocks([(bcx, bcy, bcz), (bcx, bcy - 1, bcz)], bm, 2.5)
        sc.pump_for(0.15)
        ingot_slot = sc.give_item("minecraft:iron_ingot", "minecraft:iron_ingot", 1)
        sc.move(bcx + 1.5, float(by), bcz + 0.5, True)
        sc.look_at(bcx + 0.5, bcy + 0.5, bcz + 0.5)
        win = sc.open_station((bcx, bcy, bcz), "minecraft:beacon")
        haste_id = sc.reg.effect_id("minecraft:haste")
        try:
            # BeaconMenu has 1 payment slot (slot 0); player inventory starts at offset 1.
            if not sc.move_item_in_window(win, ingot_slot, 1, 0):
                return False, "failed to move iron_ingot into beacon payment slot 0"
            # Vanilla BeaconBlockEntity.tick recomputes pyramid level every 80 ticks (4.0s).
            lvl_ok = sc.pump_until(
                lambda: sc.window_data[win].get(0, 0) >= 1,
                _rem(6.0),
            )
            if not lvl_ok:
                return False, f"beacon pyramid power_level (ContainerData 0) never >= 1 (data={sc.window_data[win]})"
            em = len(sc.mob_effects)
            sc.set_beacon(haste_id, None)
            paid = sc.pump_until(
                lambda: sc.window_slots[win].get(0, {}).get("count", 0) == 0,
                _rem(2.0),
            )
            sc.close_window(win)
            sc.pump_for(0.1)
            eff_ok = sc.pump_until(
                lambda: any(
                    e["eid"] == sc.player_eid and e["effect_id"] == haste_id
                    for e in sc.mob_effects[em:]
                ),
                _rem(6.5),
            )
            if not paid or not eff_ok:
                return False, f"payment_consumed={paid}, haste_applied={eff_ok}, effects={[(sc.reg.effect_name(e['effect_id']), e['duration']) for e in sc.mob_effects[em:]]}"
            return True, ""
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)

    try:
        checks.append(_run_subcheck("wither_summon_and_bossbar", _wither_summon))
        checks.append(_run_subcheck("wither_kill_nether_star", _wither_kill_star))
        checks.append(_run_subcheck("beacon_pyramid_effect", _beacon_pyramid))
    finally:
        sc.console("kill @e[type=minecraft:wither]")
        sc.restore_vitals()
    return checks


# ---------------------------------------------------------------------------
# Act 15: Redstone Circuits (Sticky Piston, Repeater, Comparator, Observer+Dispenser, Hopper)
# ---------------------------------------------------------------------------

def act_redstone_circuits(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.console(["clear @a", "gamemode survival @a"])
    sc.restore_vitals()
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _make_pad(cz: int) -> None:
        bm = len(sc.block_updates)
        sc.console([
            f"fill {bx - 4} {by - 1} {cz - 2} {bx + 5} {by - 1} {cz + 2} minecraft:stone",
            f"fill {bx - 4} {by} {cz - 2} {bx + 5} {by + 4} {cz + 2} minecraft:air",
        ])
        sc.wait_blocks([(bx, by - 1, cz)], bm, 2.0)
        tm = len(sc.teleports)
        sc.console(f"tp @a {bx + 0.5} {float(by)} {cz - 1.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(bx + 0.5, float(by), cz - 1.5, True)

    def _sticky_piston() -> tuple[bool, str]:
        cz = bz - 16
        _make_pad(cz)
        lever = (bx - 1, by, cz)
        piston = (bx, by, cz)
        block_a = (bx + 1, by, cz)
        block_b = (bx + 2, by, cz)
        bm = len(sc.block_updates)
        sc.console([
            f"setblock {lever[0]} {lever[1]} {lever[2]} minecraft:lever[face=floor,facing=north,powered=false]",
            f"setblock {piston[0]} {piston[1]} {piston[2]} minecraft:sticky_piston[facing=east,extended=false]",
            f"setblock {block_a[0]} {block_a[1]} {block_a[2]} minecraft:stone",
            f"setblock {block_b[0]} {block_b[1]} {block_b[2]} minecraft:air",
        ])
        sc.wait_blocks([lever, piston, block_a], bm, 2.0)
        sc.pump_for(0.2)
        bm_on = len(sc.block_updates)
        sc.look_at(lever[0] + 0.5, lever[1] + 0.2, lever[2] + 0.5)
        sc.use_item_on(lever, face=1)
        ext_ok = sc.pump_until(
            lambda: any(
                p == piston and name == "minecraft:sticky_piston" and sc.reg.block_props(st).get("extended") == "true"
                for p, st, name in sc.block_updates[bm_on:]
            ),
            _rem(2.0),
        )
        pushed_ok = sc.pump_until(
            lambda: any(p == block_b and name == "minecraft:stone" for p, _, name in sc.block_updates[bm_on:]),
            _rem(2.0),
        )
        if not ext_ok or not pushed_ok:
            return False, f"extended={ext_ok}, stone_pushed={pushed_ok}"
        bm_off = len(sc.block_updates)
        sc.use_item_on(lever, face=1)
        ret_ok = sc.pump_until(
            lambda: any(
                p == piston and name == "minecraft:sticky_piston" and sc.reg.block_props(st).get("extended") == "false"
                for p, st, name in sc.block_updates[bm_off:]
            ),
            _rem(2.0),
        )
        pulled_ok = sc.pump_until(
            lambda: any(p == block_a and name == "minecraft:stone" for p, _, name in sc.block_updates[bm_off:])
            and any(p == block_b and st in sc.reg.air_ids for p, st, _ in sc.block_updates[bm_off:]),
            _rem(2.0),
        )
        if not ret_ok or not pulled_ok:
            return False, f"retracted={ret_ok}, stone_pulled_back={pulled_ok}"
        return True, ""

    def _repeater_delay() -> tuple[bool, str]:
        cz = bz - 8
        _make_pad(cz)
        lever = (bx - 2, by, cz)
        wire = (bx - 1, by, cz)
        rep = (bx, by, cz)
        lamp = (bx + 1, by, cz)
        bm = len(sc.block_updates)
        sc.console([
            f"setblock {lever[0]} {lever[1]} {lever[2]} minecraft:lever[face=floor,facing=west,powered=false]",
            f"setblock {wire[0]} {wire[1]} {wire[2]} minecraft:redstone_wire",
            # DiodeBlock facing points toward input (west), outputting east into lamp.
            f"setblock {rep[0]} {rep[1]} {rep[2]} minecraft:repeater[facing=west,delay=4,powered=false]",
            f"setblock {lamp[0]} {lamp[1]} {lamp[2]} minecraft:redstone_lamp[lit=false]",
        ])
        sc.wait_blocks([lever, wire, rep, lamp], bm, 2.0)
        sc.pump_for(0.2)
        bm_on = len(sc.block_updates)
        t_on = time.monotonic()
        sc.look_at(lever[0] + 0.5, lever[1] + 0.2, lever[2] + 0.5)
        sc.use_item_on(lever, face=1)
        lit_on = sc.pump_until(
            lambda: any(
                p == lamp and name == "minecraft:redstone_lamp" and sc.reg.block_props(st).get("lit") == "true"
                for p, st, name in sc.block_updates[bm_on:]
            ),
            _rem(2.5),
        )
        delay_s = time.monotonic() - t_on
        if not lit_on:
            return False, f"repeater delay=4 did not light lamp (elapsed={delay_s:.2f}s)"
        # Vanilla delay=4 is 8 game ticks (0.40s); guard against instant 0-tick bypass.
        if delay_s < 0.25:
            return False, f"lamp lit too quickly for delay=4 ({delay_s:.3f}s < 0.25s)"
        bm_off = len(sc.block_updates)
        sc.use_item_on(lever, face=1)
        lit_off = sc.pump_until(
            lambda: any(
                p == lamp and name == "minecraft:redstone_lamp" and sc.reg.block_props(st).get("lit") == "false"
                for p, st, name in sc.block_updates[bm_off:]
            ),
            _rem(2.5),
        )
        if not lit_off:
            return False, "lamp did not turn lit=false after repeater unpowered"
        return True, f"delay_s={delay_s:.2f}"

    def _comparator_read() -> tuple[bool, str]:
        cz = bz
        _make_pad(cz)
        chest = (bx - 1, by, cz)
        comp = (bx, by, cz)
        wire = (bx + 1, by, cz)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {chest[0]} {chest[1]} {chest[2]} minecraft:chest",
            # DiodeBlock facing points toward input chest (west), outputting east to wire.
            f"setblock {comp[0]} {comp[1]} {comp[2]} minecraft:comparator[facing=west,mode=compare,powered=false]",
            f"setblock {wire[0]} {wire[1]} {wire[2]} minecraft:redstone_wire",
        ])
        sc.wait_blocks([chest, comp, wire], bm, 2.0)
        cobble_slot = sc.give_item("minecraft:cobblestone", "minecraft:cobblestone", 64)
        bm_in = len(sc.block_updates)
        sc.look_at(chest[0] + 0.5, chest[1] + 0.5, chest[2] + 0.5)
        win = sc.open_station(chest, "minecraft:generic_9x3")
        try:
            if not sc.move_item_in_window(win, cobble_slot, 27, 0):
                return False, "failed to deposit cobblestone stack into chest"
        finally:
            sc.close_window(win)
            sc.pump_for(0.1)
        comp_on = sc.pump_until(
            lambda: any(
                p == comp and name == "minecraft:comparator" and sc.reg.block_props(st).get("powered") == "true"
                for p, st, name in sc.block_updates[bm_in:]
            ),
            _rem(2.0),
        )
        wire_power = 0

        def _wire_powered() -> bool:
            nonlocal wire_power
            for p, st, name in reversed(sc.block_updates[bm_in:]):
                if p == wire and name == "minecraft:redstone_wire":
                    wire_power = int(sc.reg.block_props(st).get("power", "0"))
                    return wire_power > 0
            return False

        wire_ok = sc.pump_until(_wire_powered, _rem(2.0))
        if not comp_on or not wire_ok:
            return False, f"comparator_powered={comp_on}, wire_power={wire_power}"
        return True, f"wire_power={wire_power}"

    def _observer_dispenser() -> tuple[bool, str]:
        cz = bz + 8
        _make_pad(cz)
        lever = (bx - 1, by, cz)
        obs = (bx, by, cz)
        disp = (bx + 1, by, cz)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {lever[0]} {lever[1]} {lever[2]} minecraft:lever[face=floor,facing=west,powered=false]",
            # Observer facing west watches lever at bx-1 and outputs pulse east into dispenser.
            f"setblock {obs[0]} {obs[1]} {obs[2]} minecraft:observer[facing=west,powered=false]",
            f"setblock {disp[0]} {disp[1]} {disp[2]} minecraft:dispenser[facing=east,triggered=false]",
            f"fill {bx + 2} {by} {cz} {bx + 5} {by} {cz} minecraft:air",
        ])
        sc.wait_blocks([lever, obs, disp], bm, 2.0)
        arrow_slot = sc.give_item("minecraft:arrow", "minecraft:arrow", 4)
        sc.look_at(disp[0] + 0.5, disp[1] + 0.5, disp[2] + 0.5)
        win = sc.open_station(disp, "minecraft:generic_3x3")
        try:
            if not sc.move_item_in_window(win, arrow_slot, 9, 0):
                return False, "failed to load arrows into dispenser slot 0"
        finally:
            sc.close_window(win)
            sc.pump_for(0.15)
        am = len(sc.add_entities)
        sc.look_at(lever[0] + 0.5, lever[1] + 0.2, lever[2] + 0.5)
        sc.use_item_on(lever, face=1)
        fired = sc.pump_until(
            lambda: any(e["name"] == "minecraft:arrow" for e in sc.add_entities[am:]),
            _rem(2.5),
        )
        if not fired:
            return False, "observer pulse did not trigger dispenser to fire minecraft:arrow"
        return True, ""

    def _hopper_transfer() -> tuple[bool, str]:
        cz = bz + 16
        _make_pad(cz)
        bot = (bx, by, cz)
        hop = (bx, by + 1, cz)
        top = (bx, by + 2, cz)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {bot[0]} {bot[1]} {bot[2]} minecraft:chest",
            f"setblock {hop[0]} {hop[1]} {hop[2]} minecraft:hopper[facing=down]",
            f"setblock {top[0]} {top[1]} {top[2]} minecraft:chest",
        ])
        sc.wait_blocks([bot, hop, top], bm, 2.0)
        ingot_slot = sc.give_item("minecraft:iron_ingot", "minecraft:iron_ingot", 4)
        sc.look_at(top[0] + 0.5, top[1] + 0.5, top[2] + 0.5)
        win_top = sc.open_station(top, "minecraft:generic_9x3")
        try:
            if not sc.move_item_in_window(win_top, ingot_slot, 27, 0):
                return False, "failed to deposit iron_ingot into top chest"
        finally:
            sc.close_window(win_top)
        # Wait >16 game ticks (0.8s) so items transfer top chest -> hopper -> bottom chest.
        sc.pump_for(2.0)
        sc.look_at(bot[0] + 0.5, bot[1] + 0.5, bot[2] + 0.5)
        win_bot = sc.open_station(bot, "minecraft:generic_9x3")
        try:
            bot_count = sum(
                st["count"] for s, st in sc.window_slots[win_bot].items()
                if 0 <= s < 27 and st["name"] == "minecraft:iron_ingot"
            )
        finally:
            sc.close_window(win_bot)
            sc.pump_for(0.1)
        if bot_count < 1:
            sc.look_at(hop[0] + 0.5, hop[1] + 0.5, hop[2] + 0.5)
            win_hop = sc.open_station(hop, "minecraft:hopper")
            try:
                hop_count = sum(
                    st["count"] for s, st in sc.window_slots[win_hop].items()
                    if 0 <= s < 5 and st["name"] == "minecraft:iron_ingot"
                )
            finally:
                sc.close_window(win_hop)
                sc.pump_for(0.1)
            return False, f"bottom_chest iron_ingot={bot_count}, hopper={hop_count} after 2.0s"
        return True, f"bottom_chest={bot_count}"

    checks.append(_run_subcheck("sticky_piston_push_pull", _sticky_piston))
    checks.append(_run_subcheck("repeater_delay_lamp", _repeater_delay))
    checks.append(_run_subcheck("comparator_container_read", _comparator_read))
    checks.append(_run_subcheck("observer_dispenser_arrow", _observer_dispenser))
    checks.append(_run_subcheck("hopper_transfer", _hopper_transfer))
    return checks


# ---------------------------------------------------------------------------
# Act 16: 2-Player Multiplayer Sync (Visibility/Move, PvP+Shield, Chest, Equip)
# ---------------------------------------------------------------------------

def _pump_both(
    c1: SurvivalClient,
    c2: SurvivalClient,
    predicate: Callable[[], bool],
    timeout: float,
) -> bool:
    deadline = time.monotonic() + max(0.05, timeout)
    while time.monotonic() < deadline:
        if predicate():
            return True
        for client in (c1, c2):
            if client.proc.poll() is not None:
                raise RuntimeError(f"server exited unexpectedly (rc={client.proc.returncode})")
            client.sock.settimeout(0.03)
            try:
                pid, data = client._recv_pkt()
            except socket.timeout:
                continue
            except EOFError as exc:
                raise RuntimeError(f"server closed connection for {client.username}") from exc
            client.handle(pid, data)
    return bool(predicate())


def act_multiplayer_2p_sync(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.console([f"clear {sc.username}", f"gamemode survival {sc.username}"])
    sc.restore_vitals()
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    if sc.port is None:
        return [_check("multiplayer_2p_sync", False, "client port not recorded on SurvivalClient")]

    sc2: SurvivalClient | None = None
    try:
        sc2 = _connect_and_login(
            sc.port,
            sc.reg,
            sc.proc,
            username="SurvivalQA2",
            uuid_bytes=b"\x00" * 15 + b"\x02",
        )
        sc.console([f"gamemode survival {sc2.username}", f"clear {sc2.username}"])

        bm = len(sc.block_updates)
        sc.console([
            f"fill {bx - 5} {by - 1} {bz - 4} {bx + 6} {by - 1} {bz + 4} minecraft:stone",
            f"fill {bx - 5} {by} {bz - 4} {bx + 6} {by + 4} {bz + 4} minecraft:air",
        ])
        sc.wait_blocks([(bx, by - 1, bz)], bm, 2.0)

        def _mutual_visibility_and_move() -> tuple[bool, str]:
            assert sc2 is not None
            ae1 = len(sc.add_entities)
            ae2 = len(sc2.add_entities)
            tm1 = len(sc.teleports)
            tm2 = len(sc2.teleports)
            sc.console([
                f"tp {sc.username} {bx + 0.5} {float(by)} {bz + 0.5}",
                f"tp {sc2.username} {bx + 2.5} {float(by)} {bz + 0.5}",
            ])
            _pump_both(sc, sc2, lambda: len(sc.teleports) > tm1 and len(sc2.teleports) > tm2, _rem(3.0))
            sc.move(bx + 0.5, float(by), bz + 0.5, True)
            sc2.move(bx + 2.5, float(by), bz + 0.5, True)

            def _sees(viewer: SurvivalClient, target_eid: int | None, marker: int) -> bool:
                if target_eid is None:
                    return False
                return any(
                    e["name"] == "minecraft:player" and e["eid"] == target_eid
                    for e in viewer.add_entities[marker:]
                ) or target_eid in viewer.entity_pos

            seen_ok = _pump_both(
                sc,
                sc2,
                lambda: _sees(sc, sc2.player_eid, ae1) and _sees(sc2, sc.player_eid, ae2),
                _rem(4.0),
            )
            sc_sees_sc2 = _sees(sc, sc2.player_eid, ae1)
            sc2_sees_sc = _sees(sc2, sc.player_eid, ae2)
            if not seen_ok:
                return False, f"sc_sees_sc2={sc_sees_sc2}, sc2_sees_sc={sc2_sees_sc}"

            mv_m = len(sc.entity_move_events)
            before_pos = sc.entity_pos.get(sc2.player_eid or -1)
            for step in range(1, 7):
                sc2.move(bx + 2.5 + step * 0.5, float(by), bz + 0.5, True)
                _pump_both(sc, sc2, lambda: False, 0.05)
            moved_ok = _pump_both(
                sc,
                sc2,
                lambda: sc2.player_eid in sc.entity_move_events[mv_m:],
                _rem(2.5),
            )
            after_pos = sc.entity_pos.get(sc2.player_eid or -1)
            dist = 0.0
            if before_pos and after_pos:
                dist = math.hypot(after_pos[0] - before_pos[0], after_pos[2] - before_pos[2])
            if not moved_ok or dist < 1.5:
                return False, f"moved_pkt={moved_ok}, dist={dist:.2f}, before={before_pos}, after={after_pos}"
            return True, f"sc2_eid={sc2.player_eid}, dist={dist:.2f}"

        def _pvp_attack_and_shield() -> tuple[bool, str]:
            assert sc2 is not None
            if sc2.player_eid is None:
                return False, "sc2 player_eid missing"
            tm1, tm2 = len(sc.teleports), len(sc2.teleports)
            sc.console([
                f"clear {sc.username}",
                f"clear {sc2.username}",
                f"effect give {sc2.username} minecraft:instant_health 1 4 true",
                f"effect give {sc.username} minecraft:instant_health 1 4 true",
                f"tp {sc.username} {bx + 0.5} {float(by)} {bz + 0.5}",
                f"tp {sc2.username} {bx + 2.5} {float(by)} {bz + 0.5}",
            ])
            _pump_both(sc, sc2, lambda: len(sc.teleports) > tm1 and len(sc2.teleports) > tm2, _rem(2.0))
            sc.move(bx + 0.5, float(by), bz + 0.5, True)
            sc2.move(bx + 2.5, float(by), bz + 0.5, True)
            _pump_both(sc, sc2, lambda: False, 0.25)

            sc.give_item("minecraft:iron_sword", "iron_sword", 1, _rem(2.0), target=sc.username)
            sc.hold_item("iron_sword")
            sc2.give_item("minecraft:shield", "shield", 1, _rem(2.0), target=sc2.username)
            sc2.hold_item("shield")
            # Vanilla ServerPlayer.spawnInvulnerableTime = 60 ticks (3.0s) after login;
            # allow 3.8s margin for server tick jitter before the first PvP hit.
            wait_invuln = max(0.0, (sc2.login_at + 3.8) - time.monotonic())
            if wait_invuln > 0.0:
                _pump_both(sc, sc2, lambda: False, wait_invuln)
            _pump_both(sc, sc2, lambda: False, 0.15)

            sc.look_at(bx + 2.5, by + 1.2, bz + 0.5)
            sc2.look_at(bx + 0.5, by + 1.2, bz + 0.5)
            hp_m = len(sc2.health_updates)
            ha_m = len(sc2.hurt_animations)
            hit_ok = False
            for _attempt in range(2):
                sc.interact_entity(sc2.player_eid, 1)
                hit_ok = _pump_both(
                    sc,
                    sc2,
                    lambda: any(hp < 20.0 for hp, _, _ in sc2.health_updates[hp_m:])
                    and (sc2.player_eid in sc2.hurt_animations[ha_m:] or sc2.player_eid in sc.hurt_animations[ha_m:]),
                    _rem(1.5),
                )
                if hit_ok:
                    break
                _pump_both(sc, sc2, lambda: False, 0.5)
            if not hit_ok:
                hp_seen = [hp for hp, _, _ in sc2.health_updates[hp_m:]]
                return False, f"pvp_hit_damaged={hit_ok}, sc2_hp={hp_seen}, ha2={sc2.hurt_animations[ha_m:]}"

            # Heal sc2 back, wait past hurt invulnerability (>0.5s), raise shield (>5 ticks = 0.35s)
            sc.console(f"effect give {sc2.username} minecraft:instant_health 1 4 true")
            _pump_both(sc, sc2, lambda: False, 0.7)
            hp_before_block = sc2.health_updates[-1][0] if sc2.health_updates else 20.0
            hp_bm = len(sc2.health_updates)
            snd1_m = len(sc.sounds)
            snd2_m = len(sc2.sounds)
            sc2.look_at(bx + 0.5, by + 1.2, bz + 0.5)
            sc2.use_item(hand=0)
            _pump_both(sc, sc2, lambda: False, 0.4)
            sc.look_at(bx + 2.5, by + 1.2, bz + 0.5)
            sc.interact_entity(sc2.player_eid, 1)
            _pump_both(sc, sc2, lambda: False, 0.35)
            sc2.player_action(5)
            shield_dmg = [hp for hp, _, _ in sc2.health_updates[hp_bm:] if hp < hp_before_block - 0.01]
            block_snd = any(
                "shield.block" in s["name"]
                for s in sc.sounds[snd1_m:] + sc2.sounds[snd2_m:]
            )
            if shield_dmg or not block_snd:
                return False, f"shield_dmg={shield_dmg}, block_snd={block_snd}"
            return True, f"pvp_damaged=True, shield_blocked=True, block_snd={block_snd}"

        def _shared_chest_sync() -> tuple[bool, str]:
            assert sc2 is not None
            chest_pos = (bx + 1, by, bz + 2)
            bm_c = len(sc.block_updates)
            sc.console([
                f"clear {sc.username}",
                f"clear {sc2.username}",
                f"setblock {chest_pos[0]} {chest_pos[1]} {chest_pos[2]} minecraft:chest",
                f"tp {sc.username} {bx + 0.5} {float(by)} {bz + 2.5}",
                f"tp {sc2.username} {bx + 2.5} {float(by)} {bz + 2.5}",
            ])
            sc.wait_blocks([chest_pos], bm_c, 2.0)
            _pump_both(sc, sc2, lambda: False, 0.25)
            sc.move(bx + 0.5, float(by), bz + 2.5, True)
            sc2.move(bx + 2.5, float(by), bz + 2.5, True)

            inv_slot = sc.give_item("minecraft:diamond", "diamond", 4, _rem(2.0), target=sc.username)
            win1 = sc.open_station(chest_pos, "minecraft:generic_9x3", _rem(2.0))
            off1 = sc.window_player_offset.get(win1, 27)
            dep_ok = sc.move_item_in_window(win1, inv_slot, off1, 0, _rem(2.0))
            sc.close_window(win1)
            _pump_both(sc, sc2, lambda: False, 0.2)
            if not dep_ok:
                return False, "sc deposit diamond x4 into chest failed"

            win2 = sc2.open_station(chest_pos, "minecraft:generic_9x3", _rem(2.0))
            slot0 = sc2.window_slots.get(win2, {}).get(0, {})
            if slot0.get("name") != "minecraft:diamond" or slot0.get("count") != 4:
                sc2.close_window(win2)
                return False, f"sc2 chest slot 0={slot0}"

            # Withdraw from chest slot 0 into sc2 player inventory (slot offset + 27 = hotbar 0)
            off2 = sc2.window_player_offset.get(win2, 27)
            rev0 = sc2.window_content_rev[win2]
            sc2.click_slot(win2, 0, 0, 0)
            _pump_both(
                sc,
                sc2,
                lambda: sc2.window_content_rev[win2] > rev0 and sc2.carried.get(win2, {}).get("count", 0) > 0,
                _rem(2.0),
            )
            rev1 = sc2.window_content_rev[win2]
            sc2.click_slot(win2, off2 + 27, 0, 0)
            _pump_both(sc, sc2, lambda: sc2.window_content_rev[win2] > rev1, _rem(2.0))
            chest_after = sc2.window_slots.get(win2, {}).get(0, {})
            sc2.close_window(win2)
            _pump_both(sc, sc2, lambda: False, 0.15)

            sc2_diamonds = sc2.total_inv_count("diamond")
            empty_after = chest_after.get("count", 0) == 0
            if sc2_diamonds != 4 or not empty_after:
                return False, f"sc2_diamonds={sc2_diamonds}, chest_slot0_after={chest_after}"
            return True, f"sc2_diamonds={sc2_diamonds}, chest_empty={empty_after}"

        def _equipment_sync() -> tuple[bool, str]:
            assert sc2 is not None
            eq_m = len(sc.equipment_events)
            sc2.give_item("minecraft:diamond_sword", "diamond_sword", 1, _rem(2.0), target=sc2.username)
            sc2.hold_item("diamond_sword")
            ok = _pump_both(
                sc,
                sc2,
                lambda: any(
                    ev["eid"] == sc2.player_eid
                    and any(s["stack"].get("name") == "minecraft:diamond_sword" for s in ev["slots"])
                    for ev in sc.equipment_events[eq_m:]
                ),
                _rem(3.0),
            )
            if not ok:
                seen = [ev for ev in sc.equipment_events[eq_m:] if ev["eid"] == sc2.player_eid]
                return False, f"no 0x5b SetEquipment diamond_sword for sc2 (seen={seen[:3]})"
            return True, f"sc2_eid={sc2.player_eid}, eq_ok=True"

        for name, fn in (
            ("mutual_visibility_and_move", _mutual_visibility_and_move),
            ("pvp_attack_and_shield", _pvp_attack_and_shield),
            ("shared_chest_sync", _shared_chest_sync),
            ("equipment_sync", _equipment_sync),
        ):
            try:
                ok, detail = fn()
            except Exception as exc:
                ok, detail = False, f"exception: {exc}"
            checks.append(_check(name, ok, detail))
    finally:
        if sc2 is not None:
            try:
                sc2.sock.close()
            except OSError:
                pass
            sc.pump_for(0.2)
    return checks


# ---------------------------------------------------------------------------
# Act 17: Trial Chambers 1.21.1 (Wind Charge, Mace Smash, Breeze Deflect)
# ---------------------------------------------------------------------------

def act_trial_chambers_1211(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.console(["clear @a", "gamemode survival @a"])
    sc.restore_vitals()
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _make_pad(cz: int) -> None:
        bm = len(sc.block_updates)
        sc.console([
            f"fill {bx - 4} {by - 1} {cz - 3} {bx + 5} {by - 1} {cz + 3} minecraft:stone",
            f"fill {bx - 4} {by} {cz - 3} {bx + 5} {by + 14} {cz + 3} minecraft:air",
        ])
        sc.wait_blocks([(bx, by - 1, cz)], bm, 2.0)
        tm = len(sc.teleports)
        sc.console(f"tp @a {bx + 0.5} {float(by)} {cz - 2.0}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(bx + 0.5, float(by), cz - 2.0, True)

    def _wind_charge_use_and_redstone() -> tuple[bool, str]:
        cz = bz - 16
        _make_pad(cz)
        lever = (bx, by + 1, cz + 2)
        wall = (bx, by + 1, cz + 3)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {wall[0]} {wall[1]} {wall[2]} minecraft:stone",
            f"setblock {wall[0]} {by} {wall[2]} minecraft:stone",
            f"setblock {lever[0]} {lever[1]} {lever[2]} minecraft:lever[face=wall,facing=north,powered=false]",
        ])
        sc.wait_blocks([wall, lever], bm, 2.0)
        sc.give_item("minecraft:wind_charge", "wind_charge", 4, _rem(2.0))
        sc.hold_item("wind_charge")
        ae_m = len(sc.add_entities)
        bm_on = len(sc.block_updates)
        sc.look_at(wall[0] + 0.5, wall[1] + 0.5, wall[2] + 0.1)
        sc.use_item(hand=0)
        spawned = sc.pump_until(
            lambda: any("wind_charge" in e["name"] for e in sc.add_entities[ae_m:]),
            _rem(2.5),
        )
        toggled = sc.pump_until(
            lambda: any(
                p == lever and name == "minecraft:lever" and sc.reg.block_props(st).get("powered") == "true"
                for p, st, name in sc.block_updates[bm_on:]
            ),
            _rem(3.0),
        )
        if not spawned or not toggled:
            return False, f"wind_charge_spawned={spawned}, lever_toggled={toggled}"
        return True, f"wind_charge_spawned={spawned}, lever_toggled={toggled}"

    def _mace_smash_attack() -> tuple[bool, str]:
        cz = bz
        _make_pad(cz)
        sc.console("clear @a")
        sc.give_item("minecraft:mace", "mace", 1, _rem(2.0))
        sc.hold_item("mace")
        ae_m = len(sc.add_entities)
        zx, zy, zz = bx + 0.5, float(by), cz + 0.5
        sc.console(f"summon minecraft:zombie {zx} {zy} {zz}")
        got = sc.pump_until(
            lambda: any(e["name"] == "minecraft:zombie" for e in sc.add_entities[ae_m:]),
            _rem(2.5),
        )
        if not got:
            return False, "zombie did not spawn"
        z_eid = next(e["eid"] for e in sc.add_entities[ae_m:] if e["name"] == "minecraft:zombie")

        tm = len(sc.teleports)
        sc.console(f"tp @a {zx} {zy + 5.0} {zz}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(zx, zy + 5.0, zz, False)
        for dy in (4.0, 3.0, 2.0, 1.2):
            sc.move(zx, zy + dy, zz, False)
            sc.pump_for(0.03)
        sc.look_at(zx, zy + 0.9, zz, on_ground=False)
        le_m = len(sc.level_events)
        snd_m = len(sc.sounds)
        dmg_m = len(sc.damage_events)
        rem_m = len(sc.removed_eids)
        sc.interact_entity(z_eid, 1)
        smash_ok = sc.pump_until(
            lambda: any(ev["event"] == 2013 for ev in sc.level_events[le_m:])
            or any("mace.smash" in s["name"] for s in sc.sounds[snd_m:])
            or z_eid in sc.removed_eids[rem_m:]
            or z_eid in sc.damage_events[dmg_m:],
            _rem(2.5),
        )
        has_2013 = any(ev["event"] == 2013 for ev in sc.level_events[le_m:])
        has_snd = any("mace.smash" in s["name"] for s in sc.sounds[snd_m:])
        killed = z_eid in sc.removed_eids[rem_m:]
        damaged = z_eid in sc.damage_events[dmg_m:]
        if not smash_ok:
            return False, f"2013={has_2013}, snd={has_snd}, killed={killed}, dmg={damaged}"
        return True, f"2013={has_2013}, snd={has_snd}, killed={killed}, dmg={damaged}"

    def _breeze_deflect_arrow() -> tuple[bool, str]:
        cz = bz + 16
        _make_pad(cz)
        sc.console("clear @a")
        sc.give_item("minecraft:bow", "bow", 1, _rem(2.0))
        sc.give_item("minecraft:arrow", "arrow", 8, _rem(2.0))
        sc.give_item("minecraft:iron_sword", "iron_sword", 1, _rem(2.0))
        ae_m = len(sc.add_entities)
        bx_t, by_t, bz_t = bx + 0.5, float(by), cz + 1.5
        sc.console(f"summon minecraft:breeze {bx_t} {by_t} {bz_t}")
        got = sc.pump_until(
            lambda: any(e["name"] == "minecraft:breeze" for e in sc.add_entities[ae_m:]),
            _rem(2.5),
        )
        if not got:
            return False, "breeze did not spawn"
        b_eid = next(e["eid"] for e in sc.add_entities[ae_m:] if e["name"] == "minecraft:breeze")

        sc.hold_item("bow")
        pos = sc.entity_pos.get(b_eid, (bx_t, by_t, bz_t))
        sc.look_at(pos[0], pos[1] + 0.9, pos[2])
        ae_a = len(sc.add_entities)
        dmg_a = len(sc.damage_events)
        rem_a = len(sc.removed_eids)
        sc.use_item(hand=0)
        sc.pump_for(0.6)
        sc.player_action(5)
        arrow_spawned = sc.pump_until(
            lambda: any(e["name"] == "minecraft:arrow" for e in sc.add_entities[ae_a:]),
            _rem(2.0),
        )
        sc.pump_for(0.6)
        breeze_hurt_by_arrow = b_eid in sc.damage_events[dmg_a:] or b_eid in sc.removed_eids[rem_a:]

        # Melee hit SHOULD hurt the breeze
        sc.hold_item("iron_sword")
        pos = sc.entity_pos.get(b_eid, (bx_t, by_t, bz_t))
        sc.move(pos[0], by, pos[2] - 1.5, True)
        sc.look_at(pos[0], pos[1] + 0.9, pos[2])
        dmg_m = len(sc.damage_events)
        ha_m = len(sc.hurt_animations)
        rem_m = len(sc.removed_eids)
        sc.interact_entity(b_eid, 1)
        melee_hurt = sc.pump_until(
            lambda: b_eid in sc.damage_events[dmg_m:]
            or b_eid in sc.hurt_animations[ha_m:]
            or b_eid in sc.removed_eids[rem_m:],
            _rem(2.0),
        )
        ok = arrow_spawned and (not breeze_hurt_by_arrow) and melee_hurt
        return ok, f"arrow_spawned={arrow_spawned}, arrow_hurt_breeze={breeze_hurt_by_arrow}, melee_hurt={melee_hurt}"

    for name, fn in (
        ("wind_charge_use_and_redstone", _wind_charge_use_and_redstone),
        ("mace_smash_attack", _mace_smash_attack),
        ("breeze_deflect_arrow", _breeze_deflect_arrow),
    ):
        try:
            ok, detail = fn()
        except Exception as exc:
            ok, detail = False, f"exception: {exc}"
        checks.append(_check(name, ok, detail))
    return checks


# ---------------------------------------------------------------------------
# Act 18: Deep Dark & Warden (Sculk Catalyst Bloom, Warden Darkness, Sensor)
# ---------------------------------------------------------------------------

def act_deep_dark_warden(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.console(["clear @a", "gamemode survival @a"])
    sc.restore_vitals()
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _make_pad(cz: int) -> None:
        if sc.health_updates and sc.health_updates[-1][0] <= 0.0:
            sc.restore_vitals()
        bm = len(sc.block_updates)
        sc.console([
            f"fill {bx - 4} {by - 1} {cz - 3} {bx + 5} {by - 1} {cz + 3} minecraft:stone",
            f"fill {bx - 4} {by} {cz - 3} {bx + 5} {by + 5} {cz + 3} minecraft:air",
        ])
        sc.wait_blocks([(bx, by - 1, cz)], bm, 2.0)
        tm = len(sc.teleports)
        sc.console(f"tp {sc.username} {bx + 0.5} {float(by)} {cz - 1.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(bx + 0.5, float(by), cz - 1.5, True)

    def _sculk_catalyst_xp_bloom() -> tuple[bool, str]:
        cz = bz - 16
        _make_pad(cz)
        cat = (bx, by - 1, cz)
        bm = len(sc.block_updates)
        sc.console([
            f"setblock {cat[0]} {cat[1]} {cat[2]} minecraft:sculk_catalyst[bloom=false]",
            # Backstop wall 1 block behind the catalyst so sword knockback keeps
            # the zombie within melee reach right over the catalyst.
            f"fill {cat[0] - 1} {by} {cat[2] + 1} {cat[0] + 1} {by + 2} {cat[2] + 1} minecraft:stone",
        ])
        sc.wait_blocks([cat], bm, 2.0)
        sc.give_item("minecraft:netherite_sword", "netherite_sword", 1, _rem(2.0))
        sc.hold_item("netherite_sword")

        ae_m = len(sc.add_entities)
        bm_k = len(sc.block_updates)
        sc.console(f"summon minecraft:zombie {cat[0] + 0.5} {by} {cat[2] + 0.5}")
        got = sc.pump_until(
            lambda: any(e["name"] == "minecraft:zombie" for e in sc.add_entities[ae_m:]),
            _rem(2.5),
        )
        if not got:
            return False, "zombie did not spawn near sculk_catalyst"
        z_eid = next(e["eid"] for e in sc.add_entities[ae_m:] if e["name"] == "minecraft:zombie")
        sc.look_at(cat[0] + 0.5, by + 0.9, cat[2] + 0.5)
        rem_m = len(sc.removed_eids)
        for _ in range(8):
            if z_eid in sc.removed_eids[rem_m:]:
                break
            sc.interact_entity(z_eid, 1)
            sc.pump_for(0.55)
        sculk_ok = sc.pump_until(
            lambda: any(
                name in ("minecraft:sculk", "minecraft:sculk_vein")
                or (p == cat and name == "minecraft:sculk_catalyst" and sc.reg.block_props(st).get("bloom") == "true")
                for p, st, name in sc.block_updates[bm_k:]
            ),
            _rem(3.5),
        )
        if not sculk_ok:
            z_dead = z_eid in sc.removed_eids[rem_m:]
            return False, f"no sculk/sculk_vein conversion or bloom=true after zombie death (z_dead={z_dead})"
        return True, "sculk_catalyst bloomed/converted stone"

    def _warden_summon_and_darkness() -> tuple[bool, str]:
        cz = bz
        _make_pad(cz)
        ae_m = len(sc.add_entities)
        eff_m = len(sc.mob_effects)
        wx, wy, wz = bx + 0.5, float(by), cz + 0.5
        # Resistance V prevents the Warden's 30-HP melee hit from one-shotting the
        # survival QA player and leaking a death screen into subsequent subchecks.
        sc.console([
            f"effect give {sc.username} minecraft:resistance 15 4 true",
            f"summon minecraft:warden {wx} {wy} {wz}",
        ])
        got = sc.pump_until(
            lambda: any(e["name"] == "minecraft:warden" for e in sc.add_entities[ae_m:]),
            _rem(3.0),
        )
        if not got:
            return False, "warden did not spawn"
        w_eid = next(e["eid"] for e in sc.add_entities[ae_m:] if e["name"] == "minecraft:warden")
        sc.look_at(wx, wy + 1.5, wz)
        dmg_m = len(sc.damage_events)
        ha_m = len(sc.hurt_animations)
        sc.interact_entity(w_eid, 1)
        hurt_ok = sc.pump_until(
            lambda: w_eid in sc.damage_events[dmg_m:] or w_eid in sc.hurt_animations[ha_m:],
            _rem(2.0),
        )
        darkness_id = sc.reg.effect_id("minecraft:darkness")
        dark_ok = sc.pump_until(
            lambda: any(e["effect_id"] == darkness_id for e in sc.mob_effects[eff_m:]),
            _rem(4.0),
        )
        # Clean up warden so it doesn't interfere with later acts
        sc.console(["kill @e[type=minecraft:warden]", f"effect clear {sc.username} minecraft:resistance"])
        sc.restore_vitals()
        sc.console("kill @e[type=minecraft:warden]")
        sc.pump_for(0.2)
        return hurt_ok or dark_ok, f"warden_hurt={hurt_ok}, darkness_effect={dark_ok}"

    def _sculk_sensor_vibration() -> tuple[bool, str]:
        cz = bz + 16
        _make_pad(cz)
        # _make_pad places player at (bx + 0.5, by, cz - 2.0). Prepare dirt in hand
        # BEFORE placing the sensor so no ambient/equip vibration can pre-activate
        # the sensor before bm_v is captured.
        sensor = (bx, by, cz)
        sc.console([f"clear {sc.username}", f"effect give {sc.username} minecraft:instant_health 1 4 true"])
        sc.pump_for(0.1)
        sc.give_item("minecraft:dirt", "dirt", 2, _rem(2.0))
        sc.hold_item("dirt")
        sc.pump_for(0.1)
        active_ok = False
        for target_cell in ((bx + 1, by - 1, cz - 1), (bx - 1, by - 1, cz - 1)):
            bm = len(sc.block_updates)
            sc.console(f"setblock {sensor[0]} {sensor[1]} {sensor[2]} minecraft:sculk_sensor[sculk_sensor_phase=inactive]")
            sc.wait_blocks([sensor], bm, 2.0)
            bm_v = len(sc.block_updates)
            sc.look_at(target_cell[0] + 0.5, float(by), target_cell[2] + 0.5)
            # Real survival block placement emits GameEvent.BLOCK_PLACE (freq 13).
            sc.use_item_on(target_cell, face=1)
            active_ok = sc.pump_until(
                lambda bm_v=bm_v: any(
                    p == sensor and name == "minecraft:sculk_sensor"
                    and sc.reg.block_props(st).get("sculk_sensor_phase") == "active"
                    for p, st, name in sc.block_updates[bm_v:]
                ),
                _rem(2.0),
            )
            if active_ok:
                break
        if not active_ok:
            recent = [(p, n, sc.reg.block_props(st)) for p, st, n in sc.block_updates[bm_v:][-8:]]
            return False, f"sculk_sensor_active=False sensor={sensor} updates={recent}"
        return True, "sculk_sensor_active=True"

    for name, fn in (
        ("sculk_catalyst_xp_bloom", _sculk_catalyst_xp_bloom),
        ("warden_summon_and_darkness", _warden_summon_and_darkness),
        ("sculk_sensor_vibration", _sculk_sensor_vibration),
    ):
        try:
            ok, detail = fn()
        except Exception as exc:
            ok, detail = False, f"exception: {exc}"
        checks.append(_check(name, ok, detail))
    return checks


# ---------------------------------------------------------------------------
# Act 19: Elytra, Trident, Shulker Box, Underwater Tank
# ---------------------------------------------------------------------------

def act_elytra_ocean_shulker(sc: SurvivalClient, anchor: tuple[int, int, int], deadline: float) -> list[dict[str, Any]]:
    bx, by, bz = anchor
    sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
    sc.console(["clear @a", "gamemode survival @a"])
    sc.restore_vitals()
    checks: list[dict[str, Any]] = []

    def _rem(cap: float) -> float:
        return min(cap, max(0.5, deadline - time.monotonic()))

    def _make_pad(cz: int) -> None:
        if sc.health_updates and sc.health_updates[-1][0] <= 0.0:
            sc.restore_vitals()
        bm = len(sc.block_updates)
        sc.console([
            f"fill {bx - 4} {by - 1} {cz - 3} {bx + 5} {by - 1} {cz + 3} minecraft:stone",
            f"fill {bx - 4} {by} {cz - 3} {bx + 5} {by + 16} {cz + 3} minecraft:air",
        ])
        sc.wait_blocks([(bx, by - 1, cz)], bm, 2.0)
        tm = len(sc.teleports)
        sc.console(f"tp @a {bx + 0.5} {float(by)} {cz - 1.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(bx + 0.5, float(by), cz - 1.5, True)

    def _elytra_firework_boost() -> tuple[bool, str]:
        cz = bz - 16
        _make_pad(cz)
        sc.console("clear @a")
        el_slot = sc.give_item("minecraft:elytra", "elytra", 1, _rem(2.0))
        # Equip elytra into chestplate slot (window 0 slot 6)
        sc.click_slot(0, el_slot, 0, 0)
        sc.pump_until(lambda: sc.carried.get(0, {}).get("count", 0) > 0, _rem(1.5))
        sc.click_slot(0, 6, 0, 0)
        equipped = sc.pump_until(
            lambda: sc.window_slots.get(0, {}).get(6, {}).get("name") == "minecraft:elytra",
            _rem(1.5),
        )
        if not equipped:
            return False, "elytra did not equip to window 0 slot 6"
        sc.give_item("minecraft:firework_rocket", "firework_rocket", 4, _rem(2.0))
        sc.hold_item("firework_rocket")
        before_cnt = sc.total_inv_count("firework_rocket")

        tm = len(sc.teleports)
        sc.console(f"tp @a {bx + 0.5} {float(by + 12)} {cz + 0.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(bx + 0.5, float(by + 12), cz + 0.5, False)
        sc.player_command(8)  # START_FALL_FLYING
        sc.pump_for(0.1)
        ae_m = len(sc.add_entities)
        sc.use_item(hand=0)
        spawned = sc.pump_until(
            lambda: any("firework_rocket" in e["name"] for e in sc.add_entities[ae_m:]),
            _rem(2.5),
        )
        decremented = sc.pump_until(
            lambda: sc.total_inv_count("firework_rocket") < before_cnt,
            _rem(2.0),
        )
        sc.move(bx + 0.5, float(by), cz + 0.5, True)
        if not spawned or not decremented:
            return False, f"rocket_spawned={spawned}, rocket_decremented={decremented}"
        return True, f"rocket_spawned={spawned}, rocket_decremented={decremented}"

    def _trident_throw() -> tuple[bool, str]:
        cz = bz
        _make_pad(cz)
        sc.console("clear @a")
        sc.give_item("minecraft:trident", "trident", 1, _rem(2.0))
        sc.hold_item("trident")
        sc.look_at(bx + 0.5, by + 1.5, cz + 5.0)
        ae_m = len(sc.add_entities)
        sc.use_item(hand=0)
        sc.pump_for(0.6)
        sc.player_action(5)
        spawned = sc.pump_until(
            lambda: any(e["name"] == "minecraft:trident" for e in sc.add_entities[ae_m:]),
            _rem(2.5),
        )
        return spawned, f"trident_spawned={spawned}"

    def _shulker_box_keep_contents() -> tuple[bool, str]:
        cz = bz + 16
        _make_pad(cz)
        sh_pos = (bx, by, cz)
        sh_pos2 = (bx + 1, by, cz)
        bm = len(sc.block_updates)
        sc.console([
            "clear @a",
            f"setblock {sh_pos[0]} {sh_pos[1]} {sh_pos[2]} minecraft:shulker_box",
        ])
        sc.wait_blocks([sh_pos], bm, 2.0)
        sc.move(sh_pos[0] + 0.5, float(by), sh_pos[2] - 1.5, True)

        gold_slot = sc.give_item("minecraft:gold_ingot", "gold_ingot", 5, _rem(2.0))
        win = sc.open_station(sh_pos, "minecraft:shulker_box", _rem(2.0))
        off = sc.window_player_offset.get(win, 27)
        dep_ok = sc.move_item_in_window(win, gold_slot, off, 0, _rem(2.0))
        sc.close_window(win)
        sc.pump_for(0.15)
        if not dep_ok:
            return False, "failed to deposit gold_ingot x5 into shulker_box"

        sc.give_item("minecraft:diamond_pickaxe", "diamond_pickaxe", 1, _rem(2.0))
        sc.hold_item("diamond_pickaxe")
        bm_b = len(sc.block_updates)
        sc.player_action(0, sh_pos, face=1)
        sc.pump_for(0.7)
        sc.player_action(2, sh_pos, face=1)
        broken = sc.pump_until(
            lambda: any(p == sh_pos and name == "minecraft:air" for p, _, name in sc.block_updates[bm_b:]),
            _rem(2.5),
        )
        if not broken:
            return False, "shulker_box did not break"
        # Walk over dropped shulker_box to pick it up
        sc.move(sh_pos[0] + 0.5, float(by), sh_pos[2] + 0.5, True)
        picked = sc.pump_until(lambda: sc.total_inv_count("shulker_box") >= 1, _rem(2.5))
        if not picked:
            return False, "dropped shulker_box was not picked up"

        sc.hold_item("shulker_box")
        sc.move(sh_pos2[0] + 0.5, float(by), sh_pos2[2] - 1.5, True)
        bm_p = len(sc.block_updates)
        sc.use_item_on((sh_pos2[0], by - 1, sh_pos2[2]), face=1)
        placed = sc.pump_until(
            lambda: any(p == sh_pos2 and "shulker_box" in name for p, _, name in sc.block_updates[bm_p:]),
            _rem(2.0),
        )
        if not placed:
            return False, "shulker_box did not re-place"
        win2 = sc.open_station(sh_pos2, "minecraft:shulker_box", _rem(2.0))
        slot0 = sc.window_slots.get(win2, {}).get(0, {})
        sc.close_window(win2)
        kept = slot0.get("name") == "minecraft:gold_ingot" and slot0.get("count") == 5
        return kept, f"slot0_after_reopen={slot0}"

    def _conduit_or_underwater_breath() -> tuple[bool, str]:
        cz = bz + 32
        bm = len(sc.block_updates)
        sc.console([
            f"fill {bx - 2} {by - 1} {cz - 2} {bx + 2} {by + 3} {cz + 2} minecraft:glass",
            f"fill {bx - 1} {by} {cz - 1} {bx + 1} {by + 2} {cz + 1} minecraft:water",
        ])
        sc.wait_blocks([(bx, by, cz), (bx, by + 1, cz)], bm, 2.5)
        tm = len(sc.teleports)
        sc.console(f"tp @a {bx + 0.5} {float(by)} {cz + 0.5}")
        sc.pump_until(lambda: len(sc.teleports) > tm, 2.0)
        sc.move(bx + 0.5, float(by), cz + 0.5, False)
        sc.pump_for(0.8)
        alive = sc.disconnect_reason is None and (not sc.health_updates or sc.health_updates[-1][0] > 0.0)
        # Restore player onto dry stone pad before next act
        sc.console([
            f"fill {bx - 1} {by - 1} {cz - 5} {bx + 1} {by - 1} {cz - 3} minecraft:stone",
            f"tp @a {bx + 0.5} {float(by)} {cz - 4.0}",
        ])
        sc.pump_for(0.2)
        return alive, f"underwater_alive={alive}"

    for name, fn in (
        ("elytra_firework_boost", _elytra_firework_boost),
        ("trident_throw", _trident_throw),
        ("shulker_box_keep_contents", _shulker_box_keep_contents),
        ("conduit_or_underwater_breath", _conduit_or_underwater_breath),
    ):
        try:
            ok, detail = fn()
        except Exception as exc:
            ok, detail = False, f"exception: {exc}"
        checks.append(_check(name, ok, detail))
    return checks


# ---------------------------------------------------------------------------
# Act 11: Wire Protocol & Audio Audit (Sound, SoundEntity, LevelEvent, state_id)
# ---------------------------------------------------------------------------

def act_wire_protocol_audio_audit(sc: SurvivalClient, _anchor: tuple[int, int, int], _deadline: float) -> list[dict[str, Any]]:
    sound_count = len(sc.sounds)
    level_count = len(sc.level_events)
    total = sound_count + level_count
    malformed = [s["name"] for s in sc.sounds if not s["name"] or not str(s["name"]).strip()]
    cats = {s["category"] for s in sc.sounds}
    bad_states = [st for _, st, _ in sc.block_updates if st not in sc.reg.state_to_block]
    return [
        _check("wire_zero_parse_errors", len(sc.parse_errors) == 0, "" if not sc.parse_errors else f"errors={len(sc.parse_errors)}: {sc.parse_errors[:3]}"),
        _check("audio_nonzero", total > 0, f"sounds={sound_count}, level_events={level_count}"),
        _check("audio_categories", len(cats) >= 2 or level_count > 0, f"distinct_categories={sorted(cats)}"),
        _check("audio_valid_ids", len(malformed) == 0, "" if not malformed else f"malformed={malformed[:5]}"),
        _check("state_id_sanity", len(bad_states) == 0, "" if not bad_states else f"invalid_state_ids={bad_states[:5]}"),
    ]


ACT_FUNCS: dict[str, Callable[[SurvivalClient, tuple[int, int, int], float], list[dict[str, Any]]]] = {
    "mining_place_pickup": act_mining_place_pickup,
    "stations_ui": act_stations_ui,
    "villager_trade": act_villager_trade,
    "combat_food_effects_respawn": act_combat_food_effects_respawn,
    "nether_portal": act_nether_portal,
    "end_portal_dragon": act_end_portal_dragon,
    "workstations_extended": act_workstations_extended,
    "world_interactions": act_world_interactions,
    "pets_vehicles_nether_extras": act_pets_vehicles_nether_extras,
    "raid": act_raid,
    "end_gateway_dragon_respawn": act_end_gateway_dragon_respawn,
    "wither_and_beacon": act_wither_and_beacon,
    "redstone_circuits": act_redstone_circuits,
    "multiplayer_2p_sync": act_multiplayer_2p_sync,
    "trial_chambers_1211": act_trial_chambers_1211,
    "deep_dark_warden": act_deep_dark_warden,
    "elytra_ocean_shulker": act_elytra_ocean_shulker,
    "wire_protocol_audio_audit": act_wire_protocol_audio_audit,
}


# ---------------------------------------------------------------------------
# Server lifecycle & main runner
# ---------------------------------------------------------------------------

def _connect_and_login(
    port: int,
    reg: Registries,
    proc: subprocess.Popen,
    username: str = "SurvivalQA",
    uuid_bytes: bytes | None = None,
) -> SurvivalClient:
    sock = socket.create_connection(("127.0.0.1", port), timeout=5.0)
    sc = SurvivalClient(sock, proc, reg, username=username, port=port)
    uuid_raw = uuid_bytes if uuid_bytes is not None else b"\x00" * 16
    # Handshake -> Login Start
    sc.send(0x00, p767.vint(767) + p767.string("127.0.0.1") + struct.pack(">H", port) + p767.vint(2))
    sc.send(0x00, p767.string(username) + uuid_raw)
    in_play = False
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline and not in_play:
        sock.settimeout(1.0)
        try:
            pid, data = sc._recv_pkt()
        except socket.timeout:
            continue
        if pid == 0x02:
            sc.send(0x03)
        elif pid == 0x0E:
            sc.send(0x07, p767.vint(0))
        elif pid == 0x03:
            sc.send(0x03)
            in_play = True
    if not in_play:
        raise RuntimeError("did not reach Play state within 15s")
    sc.login_at = time.monotonic()
    sc.pump_until(lambda: sc.pos is not None and len(sc.chunks) >= 9, 8.0)
    if sc.pos is None:
        raise RuntimeError("never received initial player_position (0x40)")
    return sc


def parse_acts(raw: str | None) -> list[str]:
    if not raw:
        return list(ALL_ACTS)
    selected: list[str] = []
    for tok in raw.split(","):
        key = tok.strip().lower()
        if not key:
            continue
        if key not in ACT_ALIASES:
            raise ValueError(f"unknown act '{tok}' (valid: {', '.join(ALL_ACTS)})")
        name = ACT_ALIASES[key]
        if name not in selected:
            selected.append(name)
    return selected


def print_table(results: list[dict[str, Any]], parse_errors: list[str]) -> None:
    print("ACT                           STATUS  PASS/TOT  FAILURE REASONS")
    for act in results:
        status = "PASS" if act["ok"] else "FAIL"
        passed = sum(1 for c in act["checks"] if c["ok"])
        total = len(act["checks"])
        reasons = [f"{c['name']}: {c['detail']}" for c in act["checks"] if not c["ok"]]
        reason_str = " | ".join(reasons)[:110] if reasons else ""
        print(f"{act['act']:<29} {status:<6}  {passed}/{total:<6}  {reason_str}")
    if parse_errors:
        print(f"wire_parse_errors: {len(parse_errors)} ({'; '.join(parse_errors[:2])})")


def run_qa(server_bin: pathlib.Path, acts: list[str], act_timeout: float, as_json: bool) -> int:
    if not server_bin.is_file():
        msg = f"server binary not found: {server_bin}"
        print(json.dumps({"ok": False, "error": msg}) if as_json else f"FAIL: {msg}", file=sys.stderr)
        return 2

    reg = Registries()
    results: list[dict[str, Any]] = []
    parse_errors: list[str] = []
    disconnect_reason: str | None = None
    proc_rc_before_stop: int | None = None
    stderr_lines: list[str] = []
    with tempfile.TemporaryDirectory(prefix="megu-survival-qa-") as td_str:
        td = pathlib.Path(td_str)
        for name in ("assets", "datapacks", "config_packets.bin"):
            src = REPO_ROOT / name
            if src.exists():
                os.symlink(src, td / name)
        port = free_port()
        env = make_server_env(td, port, seed=12345)
        proc = subprocess.Popen(
            [str(server_bin)],
            cwd=str(td),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        stderr_t = threading.Thread(
            target=lambda: stderr_lines.extend(proc.stderr or ()),
            daemon=True,
        )
        stderr_t.start()
        sc: SurvivalClient | None = None
        try:
            t0 = time.monotonic()
            while time.monotonic() - t0 < 15.0:
                if proc.poll() is not None:
                    raise RuntimeError(f"server exited early (rc={proc.returncode}): {''.join(stderr_lines)[-400:]}")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                        break
                except OSError:
                    time.sleep(0.05)
            sc = _connect_and_login(port, reg, proc)
            px, py, pz = sc.pos or (0.0, 64.0, 0.0)
            base_anchor = (math.floor(px), math.floor(py), math.floor(pz))
            for idx, act_name in enumerate(acts):
                anchor = (base_anchor[0] + idx * 16, base_anchor[1], base_anchor[2])
                t_act = time.monotonic()
                eff_timeout = max(act_timeout, ACT_MIN_TIMEOUTS.get(act_name, 0.0))
                deadline = t_act + eff_timeout
                try:
                    checks = ACT_FUNCS[act_name](sc, anchor, deadline)
                except Exception as exc:
                    checks = [_check(act_name, False, f"exception: {exc}")]
                elapsed_ms = round((time.monotonic() - t_act) * 1000.0, 1)
                act_ok = all(c["ok"] for c in checks)
                results.append({
                    "act": act_name,
                    "ok": act_ok,
                    "elapsed_ms": elapsed_ms,
                    "checks": checks,
                })
            parse_errors = list(sc.parse_errors)
            disconnect_reason = sc.disconnect_reason
            proc_rc_before_stop = proc.poll()
        finally:
            if sc is not None:
                try:
                    sc.sock.close()
                except OSError:
                    pass
            if proc.poll() is None:
                try:
                    proc.send_signal(signal.SIGTERM)
                    proc.wait(timeout=10.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5.0)
            stderr_t.join(timeout=1.0)

    overall_ok = all(r["ok"] for r in results) and len(parse_errors) == 0
    if as_json:
        out: dict[str, Any] = {"ok": overall_ok, "acts": results, "parse_errors": parse_errors}
        if not overall_ok:
            out["disconnect_reason"] = disconnect_reason
            out["server_rc"] = proc_rc_before_stop
            out["stderr_tail"] = "".join(stderr_lines)[-1200:]
        print(json.dumps(out, indent=2))
    else:
        print_table(results, parse_errors)
        if not overall_ok:
            if disconnect_reason or proc_rc_before_stop is not None:
                print(f"DIAGNOSTICS: disconnect_reason={disconnect_reason!r} server_rc={proc_rc_before_stop}")
            tail = "".join(stderr_lines)[-1200:].strip()
            if tail:
                print(f"SERVER STDERR TAIL:\n{tail}")
    return 0 if overall_ok else 1


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--server-bin",
        type=pathlib.Path,
        default=default_server_bin(),
        help="Path to compiled megu binary (default: $CARGO_TARGET_DIR/dev-fast/megu)",
    )
    ap.add_argument(
        "--acts",
        default=None,
        help="Comma-separated subset of acts (names or act1..act19; act7 aliases act11)",
    )
    ap.add_argument("--json", action="store_true", help="Emit structured JSON report")
    ap.add_argument("--timeout", type=float, default=25.0, help="Per-act timeout in seconds")
    args = ap.parse_args(argv)
    acts = parse_acts(args.acts)
    return run_qa(args.server_bin, acts, args.timeout, args.json)


if __name__ == "__main__":
    raise SystemExit(main())
