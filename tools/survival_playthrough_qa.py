#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""End-to-End Survival Playthrough Detector for Megu (MC 1.21.1, protocol 767).

Boots the real compiled `megu` binary in an isolated temp world with stdin
console access, connects a real Survival protocol-767 client, and executes 10
independent Survival Acts (Acts 1-6 and 8-11, with Act 7 aliased to Act 11).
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
    "wire_protocol_audio_audit",
)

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
    def __init__(self, sock: socket.socket, proc: subprocess.Popen, reg: Registries):
        self.sock = sock
        self.proc = proc
        self.reg = reg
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
        self.add_entities: list[dict[str, Any]] = []
        self.entity_pos: dict[int, tuple[float, float, float]] = {}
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
        self.boss_events: list[dict[str, Any]] = []
        self.acks: list[int] = []

        self.sounds: list[dict[str, Any]] = []
        self.level_events: list[dict[str, Any]] = []
        self.parse_errors: list[str] = []
        self._seq = 1

    def next_seq(self) -> int:
        s = self._seq
        self._seq += 1
        return s

    def send(self, pid: int, body: bytes = b"") -> None:
        self.sock.sendall(p767.frame_packet(p767.vint(pid) + body, -1))

    def _recv_pkt(self) -> tuple[int, bytes]:
        length = p767.recv_vint(self.sock)
        buf = p767.recv_exact(self.sock, length)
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
            self._guard(pid, _mepr)
        elif pid == 0x70:  # teleport_entity
            def _te() -> None:
                r = p767.Reader(data)
                eid = r.varint()
                x, y, z = r.number(">d"), r.number(">d"), r.number(">d")
                r.take(2)  # yaw, pitch bytes
                _on_ground = r.number("B")
                self.entity_pos[eid] = (x, y, z)
            self._guard(pid, _te)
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
        elif pid == 0x0A:  # boss_event
            def _boss() -> None:
                r = p767.Reader(data)
                uuid = r.take(16).hex()
                action = r.varint()
                progress: float | None = None
                if action == 0:  # ADD
                    _skip_nbt(r)
                    progress = r.number(">f")
                elif action == 2:  # UPDATE_PROGRESS
                    progress = r.number(">f")
                self.boss_events.append({"uuid": uuid, "action": action, "progress": progress})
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

    def give_item(self, item_spec: str, match_name: str, count: int = 1, timeout: float = 2.0) -> int:
        before = self.total_inv_count(match_name)
        self.console(f"give @a {item_spec} {count}")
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

    def ensure_overworld(self, anchor: tuple[float, float, float], timeout: float = 5.0) -> None:
        self.ensure_dim("minecraft:overworld", anchor, timeout)

    def latest_block_update(self, pos: tuple[int, int, int], marker: int = 0) -> tuple[int, str] | None:
        for p, st, name in reversed(self.block_updates[marker:]):
            if p == pos:
                return st, name
        return None

    def prepare_survival_pad(self, base: tuple[int, int, int]) -> None:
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
    sc.move(vx - 0.5, float(vy), vz + 0.5, True)
    vpos = sc.entity_pos.get(eid, (vx + 0.5, float(vy), vz + 0.5))
    sc.look_at(vpos[0], vpos[1] + 1.0, vpos[2])

    sm = len(sc.open_screens)
    mm = len(sc.merchant_offers)
    merchant_menu = sc.reg.menu_id("minecraft:merchant")
    sc.interact_entity(eid, kind=0, hand=0, sneaking=False)
    opened = sc.pump_until(
        lambda: any(s["menu_type"] == merchant_menu for s in sc.open_screens[sm:]),
        min(2.0, max(0.5, deadline - time.monotonic())),
    )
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
        for _ in range(8):
            if eid in sc.removed_eids[rm:]:
                break
            zpos = sc.entity_pos.get(eid, (zx, zy, zz))
            if sc.pos is not None:
                dist = math.hypot(zpos[0] - sc.pos[0], zpos[2] - sc.pos[2])
                if dist > 2.5:
                    # Step to within ~1.6m of the zombie after knockback
                    scale = 1.6 / max(dist, 0.001)
                    sc.move(zpos[0] - (zpos[0] - sc.pos[0]) * scale, float(by), zpos[2] - (zpos[2] - sc.pos[2]) * scale, True)
            sc.look_at(zpos[0], zpos[1] + 1.0, zpos[2])
            sc.interact_entity(eid, kind=1, sneaking=False)
            sc.pump_for(0.6)
        hurt_ok = any(h == eid for h in sc.hurt_animations[hm:]) or any(d == eid for d in sc.damage_events[dm:])
        killed = eid in sc.removed_eids[rm:]
        loot_or_xp = len(sc.exp_orbs) > xm or any(e["name"] == "minecraft:item" for e in sc.add_entities[im:])
        if not hurt_ok:
            return False, f"no HurtAnimation/DamageEvent for zombie eid={eid}"
        if not killed:
            return False, f"zombie eid={eid} was not removed after attacks"
        if not loot_or_xp:
            return False, "no AddExperienceOrb or item drop after killing zombie"
        return True, ""

    def _bow() -> tuple[bool, str]:
        sc.console("clear @a")
        sc.give_item("minecraft:bow", "minecraft:bow", 1)
        sc.give_item("minecraft:arrow", "minecraft:arrow", 16)
        sc.hold_item("minecraft:bow")
        am = len(sc.add_entities)
        sc.use_item(hand=0)
        sc.pump_for(0.6)
        sc.player_action(5)  # RELEASE_USE_ITEM
        arrow_ok = sc.pump_until(
            lambda: any(e["name"] in ("minecraft:arrow", "minecraft:spectral_arrow") for e in sc.add_entities[am:]),
            2.0,
        )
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
        sc.pump_for(0.15)
        sc.give_item("minecraft:shield", "minecraft:shield", 1)
        sc.hold_item("minecraft:shield")
        sc.move(bx + 0.5, float(by), bz + 0.5, True)
        am = len(sc.add_entities)
        zx, zy, zz = bx + 2.0, float(by), bz + 0.5
        sc.console(f"summon minecraft:zombie {zx} {zy} {zz}")
        if not sc.pump_until(lambda: any(e["name"] == "minecraft:zombie" for e in sc.add_entities[am:]), 2.0):
            return False, "summon zombie for shield_block produced no AddEntity"
        eid = next(e["eid"] for e in reversed(sc.add_entities[am:]) if e["name"] == "minecraft:zombie")
        hp_before = sc.health_updates[-1][0] if sc.health_updates else 20.0
        sm = len(sc.sounds)
        hm = len(sc.health_updates)
        try:
            zpos = sc.entity_pos.get(eid, (zx, zy, zz))
            sc.look_at(zpos[0], zpos[1] + 1.0, zpos[2])
            sc.use_item(hand=0)  # raise shield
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
        # Vanilla EndCrystal.hurt detonates a power-6.0 explosion; Resistance V absorbs blast damage.
        em_r = len(sc.mob_effects)
        sc.console("effect give @a minecraft:resistance 5 4")
        sc.pump_until(lambda: len(sc.mob_effects) > em_r, 1.0)
        try:
            sc.console(f"execute in minecraft:the_end run tp @a {cx - 1.5} {cy} {cz}")
            sc.pump_until(lambda: len(sc.teleports) > tm_e, 2.5)
            sc.look_at(cx, cy + 0.5, cz)
            sc.interact_entity(eid, kind=1, sneaking=False)
            removed = sc.pump_until(lambda: eid in sc.removed_eids[rm_e:], 2.5)
        finally:
            sc.console("effect clear @a minecraft:resistance")
            sc.pump_for(0.1)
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
        for _ in range(3):
            dx, dy, dz = sc.entity_pos.get(deid, (dragon["x"], dragon["y"], dragon["z"]))
            tm_d = len(sc.teleports)
            sc.console(f"execute in minecraft:the_end run tp @a {dx - 2.0} {dy} {dz}")
            sc.pump_until(lambda: len(sc.teleports) > tm_d, 2.0)
            sc.look_at(dx, dy + 1.0, dz)
            sc.interact_entity(deid, kind=1, sneaking=False)
            sc.pump_for(0.6)

        def _has_hurt() -> bool:
            return any(h == deid for h in sc.hurt_animations[hm:]) or any(d == deid for d in sc.damage_events[dm:])

        def _has_prog_drop() -> bool:
            progs = [b["progress"] for b in sc.boss_events[bm_e:] if b.get("progress") is not None]
            return (p_before is not None and any(p < p_before - 1e-4 for p in progs)) or (
                p_before is None and any(p < 0.999 for p in progs)
            )

        # Bossbar progress syncs on tick; wait up to 1.5s for both hurt and bossbar drop.
        sc.pump_until(lambda: _has_hurt() and _has_prog_drop(), 1.5)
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

    try:
        checks.append(_run_subcheck("attack_dragon_or_crystal", _attack_target))
        checks.append(_run_subcheck("dragon_damage_bossbar", _dragon_damage_bossbar))
        checks.append(_run_subcheck("dragon_kill_exit_portal", _dragon_kill_exit_portal))
    finally:
        sc.ensure_overworld((bx + 0.5, float(by), bz + 0.5))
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
                _rem(6.5),
            )
            if not smelted:
                return False, f"blast_furnace slot 2 did not smelt iron_ingot within 6.5s (slot2={sc.window_slots[win].get(2)}, data={sc.window_data[win]})"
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
    "wire_protocol_audio_audit": act_wire_protocol_audio_audit,
}


# ---------------------------------------------------------------------------
# Server lifecycle & main runner
# ---------------------------------------------------------------------------

def _connect_and_login(port: int, reg: Registries, proc: subprocess.Popen) -> SurvivalClient:
    sock = socket.create_connection(("127.0.0.1", port), timeout=5.0)
    sc = SurvivalClient(sock, proc, reg)
    # Handshake -> Login Start
    sc.send(0x00, p767.vint(767) + p767.string("127.0.0.1") + struct.pack(">H", port) + p767.vint(2))
    sc.send(0x00, p767.string("SurvivalQA") + b"\x00" * 16)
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
        stderr_lines: list[str] = []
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
                deadline = t_act + act_timeout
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
        print(json.dumps({"ok": overall_ok, "acts": results, "parse_errors": parse_errors}, indent=2))
    else:
        print_table(results, parse_errors)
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
        help="Comma-separated subset of acts (names or act1..act11; act7 aliases act11)",
    )
    ap.add_argument("--json", action="store_true", help="Emit structured JSON report")
    ap.add_argument("--timeout", type=float, default=25.0, help="Per-act timeout in seconds")
    args = ap.parse_args(argv)
    acts = parse_acts(args.acts)
    return run_qa(args.server_bin, acts, args.timeout, args.json)


if __name__ == "__main__":
    raise SystemExit(main())
