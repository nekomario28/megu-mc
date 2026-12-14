#!/usr/bin/env python3
"""Tests for tools/vanilla_live_diff.py (megu-live-diff/1).

Two layers, both fully offline and fast (<10s total):

  * Codec layer: VarInt/VarLong, compression framing roundtrips, position
    packing, anonymous-NBT component rendering, and every S2C field parser
    the scenarios rely on.
  * Differential layer: an in-process mock protocol-767 server pair. Two
    identical "vanilla-faithful" mocks must produce 18/18 MATCH (exit 0
    with --strict); a deliberately broken mock (wrong block state id, wrong
    difficulty, wrong health, missing pong) must produce the exact expected
    DIFF fields (exit 1 with --strict). Flaw flags pin the negative
    controls for the six bedrock scenarios: a missing custom-name 0x58, a
    persistent mob lost on far teleport, a hostile surviving peaceful, and
    a wrong block-update state id each force DIFF.
"""

import importlib.util
import json
import socket
import struct
import sys
import threading
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
TOOL = REPO / "tools" / "vanilla_live_diff.py"

spec = importlib.util.spec_from_file_location("vanilla_live_diff", TOOL)
vld = importlib.util.module_from_spec(spec)
sys.modules["vanilla_live_diff"] = vld
spec.loader.exec_module(vld)


# ---------------------------------------------------------------------------
# Mock protocol-767 server (drives the tool's client end-to-end on loopback)
# ---------------------------------------------------------------------------

POS_4_80_4 = vld.pack_position(4, 80, 4)


def _frame(pid, body=b"", threshold=-1):
    return vld.frame_packet(vld.vint(pid) + body, threshold)


def _pos_body(x, y, z):
    return struct.pack(">Q", vld.pack_position(x, y, z))


def _login_play_body():
    """Minimal 0x2b login the client treats as arrived (fields are not parsed)."""
    return (struct.pack(">i", 1) + b"\x00" + vld.vint(1)
            + vld.mc_string("minecraft:overworld"))


def _position_body(x=8.0, y=80.0, z=8.0, teleport_id=41):
    return (struct.pack(">ddd", x, y, z) + struct.pack(">ff", 0.0, 0.0)
            + b"\x00" + vld.vint(teleport_id) + b"\x00")


def _slot_body(item, count):
    if item is None:
        return vld.vint(0)
    return vld.vint(count) + vld.vint(item) + vld.vint(0) + vld.vint(0)


def _add_entity_body(eid, etype, x=8.0, y=80.0, z=8.0):
    return (vld.vint(eid) + bytes(16) + vld.vint(etype)
            + struct.pack(">ddd", x, y, z) + b"\x00\x00\x00"
            + vld.vint(0) + struct.pack(">hhh", 0, 0, 0))


def _remove_body(eids):
    return vld.vint(len(eids)) + b"".join(vld.vint(e) for e in eids)


def _name_meta_body(eid, name, with_visible=False, no_ai=False):
    """0x58 for a named mob: index 2 OptionalComponent (bare TAG_String, the
    compact form vanilla picks for a literal component) + index 9 health
    float. `with_visible` appends index 3 CustomNameVisible; `no_ai` appends
    index 15 Mob.DATA_MOB_FLAGS_ID bit 0."""
    body = (vld.vint(eid) + b"\x02\x06\x01" + b"\x08"
            + struct.pack(">H", len(name)) + name.encode()
            + b"\x09\x03" + struct.pack(">f", 20.0))
    if with_visible:
        body += b"\x03\x08\x01"
    if no_ai:
        body += b"\x0f\x00\x01"
    return body + b"\xff"


def _nbt_text_component(text):
    return (b"\x0a" + b"\x08" + struct.pack(">H", 4) + b"text"
            + struct.pack(">H", len(text)) + text.encode() + b"\x00")


def _nbt_translate_component(key, args):
    """Anonymous NBT `{with:[args...], translate:key}` — the wire form vanilla
    emits for /gamerule feedback and container titles."""
    body = bytearray(b"\x0a")
    body += b"\x09" + struct.pack(">H", 4) + b"with"
    body += b"\x08" + struct.pack(">i", len(args))
    for arg in args:
        body += struct.pack(">H", len(arg)) + arg.encode()
    body += (b"\x08" + struct.pack(">H", 9) + b"translate"
             + struct.pack(">H", len(key)) + key.encode())
    body += b"\x00"
    return bytes(body)


def _system_chat(text):
    return _nbt_text_component(text) + b"\x00"


def _translate_chat(key, args):
    return _nbt_translate_component(key, args) + b"\x00"


class _Session:
    """Per-connection scripted entity/menu state for the mock servers."""

    def __init__(self, broken=False, flaws=()):
        self.broken = broken
        self.flaws = set(flaws)
        self.next_eid = 100
        self.alive = {}       # eid -> {"type","persistent","name"}
        self.window = None    # open chest window id


def _summon(text, session):
    """add_entity + optional name/flag metadata for `summon minecraft:<t> .. {nbt}`."""
    if ":zombie" in text:
        etype = 124
    elif ":sheep" in text:
        etype = 87
    elif ":armor_stand" in text:
        etype = 3
    elif ":arrow" in text:
        etype = 4
    elif ":villager" in text:
        etype = 113
    elif ":minecart" in text:
        etype = 69
    elif ":boat" in text:
        etype = 10
    elif ":item_frame" in text:
        etype = 60
    elif ":pig" in text:
        etype = 77
    elif ":breeze" in text:
        etype = 12
    elif ":bogged" in text:
        etype = 11
    elif ":warden" in text:
        etype = 116
    elif ":wither" in text:
        etype = 119
    elif ":armadillo" in text:
        etype = 2
    elif ":sniffer" in text:
        etype = 95
    elif ":camel" in text:
        etype = 14
    elif ":allay" in text:
        etype = 0
    elif ":item_display" in text:
        etype = 59
    elif ":block_display" in text:
        etype = 9
    elif ":text_display" in text:
        etype = 105
    elif ":interaction" in text:
        etype = 56
    elif ":slime" in text:
        etype = 93
    elif ":cat" in text:
        etype = 15
    elif ":creeper" in text:
        etype = 23
    elif ":skeleton" in text:
        etype = 91
    elif ":wolf" in text:
        etype = 122
    elif ":chicken" in text:
        etype = 19
    elif ":fox" in text:
        etype = 42
    elif ":lightning_bolt" in text:
        etype = 64
    else:
        return []
    name = None
    if 'CustomName:"' in text:
        name = text.split('CustomName:"', 1)[1].split('"', 1)[0]
    with_visible = "CustomNameVisible:1b" in text
    no_ai = "NoAI:1b" in text
    persistent = "PersistenceRequired:1b" in text or name is not None
    eid = session.next_eid
    session.next_eid += 1
    session.alive[eid] = {"type": etype, "persistent": persistent,
                          "name": name}
    # `~N` summons offset from the bot's 8,80,8 position
    rel = text.split(" ", 2)[2].split(" ", 1)[0]
    x = 8.0 + (float(rel[1:]) if rel.startswith("~") and len(rel) > 1 else 0.0)
    out = [(0x01, _add_entity_body(eid, etype, x=x))]
    if etype == 119:
        out.append((0x0A, b"\x00" * 16 + vld.vint(0)
                    + b"\x08\x00\x06Wither" + struct.pack(">f", 1.0)
                    + vld.vint(5) + vld.vint(0) + b"\x00"))
    if etype == 60:
        out.append((0x58, vld.vint(eid) + b"\xff"))
    if name is not None and not (name == "jeb_" and "no_jeb" in session.flaws):
        out.append((0x58, _name_meta_body(eid, name, with_visible=with_visible,
                                          no_ai=no_ai)))
    out.append((0x6C, _translate_chat("commands.summon.success", ["entity"])))
    return out


def command_responses(text, session):
    """S2C (pid, body) answers a vanilla-faithful server sends for `text`.

    `session.broken` models the original defect classes; `session.flaws`
    pin the bedrock negative controls."""
    broken = session.broken
    flaws = session.flaws
    if text.startswith("time set"):
        out = [(0x64, struct.pack(">q", 0) + struct.pack(">q", 6000)),
               (0x6C, _translate_chat("commands.time.set", ["6000"]))]
        if getattr(session, "has_daylight_detector", False):
            if "18000" in text:
                out.append((0x09, _pos_body(-10, 80, 10) + vld.vint(9207)))
            elif "6000" in text:
                out.append((0x09, _pos_body(-10, 80, 10) + vld.vint(9222)))
        return out
    if text == "weather rain":
        # Live 1.21.1: game_event 1 (START_RAINING); the rain-level event-7
        # ramp is noise the scenario filters out.
        return [(0x22, b"\x01" + struct.pack(">f", 0.0)),
                (0x6C, _translate_chat("commands.weather.set.rain", []))]
    if text == "weather thunder":
        return [(0x22, b"\x01" + struct.pack(">f", 0.0)),
                (0x6C, _translate_chat("commands.weather.set.thunder", []))]
    if text == "weather clear":
        return [(0x22, b"\x02" + struct.pack(">f", 0.0)),
                (0x6C, _translate_chat("commands.weather.set.clear", []))]
    if text == "difficulty normal":
        return [(0x0B, b"\x01\x00")]
    if text == "difficulty peaceful":
        out = [(0x0B, b"\x00\x00")]
        if "peaceful_survives" not in flaws:
            # Vanilla discards every non-persistent hostile (Monster
            # category) on the switch; passives stay tracked.
            gone = [eid for eid, mob in session.alive.items()
                    if mob["type"] == 124 and not mob["persistent"]]
            for eid in gone:
                del session.alive[eid]
            if gone:
                out.append((0x42, _remove_body(gone)))
        return out
    if text == "difficulty hard":
        return [(0x0B, bytes([2 if broken else 3]) + b"\x00"),
                (0x6C, _translate_chat("commands.difficulty.success", ["Hard"]))]
    if text.startswith("gamemode creative"):
        session.gamemode = "creative"
        return [(0x22, b"\x03" + struct.pack(">f", 1.0)),
                (0x38, b"\x0d" + struct.pack(">ff", 0.05, 0.1)),
                (0x6C, _translate_chat("commands.gamemode.success.self", ["creative"]))]
    if text.startswith("gamemode survival"):
        session.gamemode = "survival"
        return [(0x22, b"\x03" + struct.pack(">f", 0.0)),
                (0x38, b"\x00" + struct.pack(">ff", 0.05, 0.1))]
    if text.startswith("gamemode adventure"):
        return [(0x22, b"\x03" + struct.pack(">f", 2.0)),
                (0x38, b"\x00" + struct.pack(">ff", 0.05, 0.1))]
    if text.startswith("gamemode spectator"):
        return [(0x22, b"\x03" + struct.pack(">f", 3.0)),
                (0x38, b"\x07" + struct.pack(">ff", 0.05, 0.1))]
    if text.startswith("gamerule "):
        _, rule, *rest = text.split()
        key = "commands.gamerule.query" if not rest else "commands.gamerule.set"
        value = rest[0] if rest else "true"
        return [(0x6C, _translate_chat(key, [rule, value]))]
    if text.startswith("setworldspawn"):
        return [(0x6C, _translate_chat("commands.setworldspawn.success",
                                       ["0", "80", "0", "0.0"]))]
    if text == f"tp {vld.BOT_NAME} 831.5 81.0 -51.5":
        return [(0x47, b"\x00")]
    if text.startswith("tp "):
        # Live 1.21.1 centres integer x/z coordinates on block centres.
        parts = text.split()
        if len(parts) < 4:
            return []
        try:
            if len(parts) == 7:
                x, y, z, yaw, pitch = (float(t) for t in parts[2:7])
            else:
                x, y, z = (float(t) for t in parts[-3:])
                yaw, pitch = 0.0, 0.0
        except ValueError:
            return []
        out = [(0x40, struct.pack(
            ">dddff",
            x + 0.5 if x.is_integer() else x, y,
            z + 0.5 if z.is_integer() else z, yaw, pitch)
            + b"\x00" + vld.vint(42) + b"\x00"),
            (0x6C, _translate_chat("commands.teleport.success.location.single",
                                   [vld.BOT_NAME, str(x), str(y), str(z)]))]
        if abs(x) > 128 or abs(z) > 128:
            # Tracking loss removes everything; non-persistent hostiles in
            # a still-ticking chunk are then despawned for real.
            gone = list(session.alive)
            for eid in gone:
                mob = session.alive[eid]
                if not mob["persistent"] or "despawn_persistent" in flaws:
                    del session.alive[eid]
            if gone:
                out.append((0x42, _remove_body(gone)))
        else:
            # Back in range: still-alive entities are re-sent (with their
            # name metadata), despawned ones never return.
            for eid, mob in session.alive.items():
                out.append((0x01, _add_entity_body(eid, mob["type"])))
                if mob["name"] is not None:
                    out.append((0x58, _name_meta_body(eid, mob["name"])))
        return out
    if text == "setblock 4 80 4 minecraft:stone":
        return [(0x09, _pos_body(4, 80, 4)
                 + vld.vint(99 if broken else 1))]
    if text == "setblock 4 80 4 minecraft:oak_planks":
        return [(0x09, _pos_body(4, 80, 4) + vld.vint(15))]
    if text == "setblock 6 80 4 minecraft:chest":
        return [(0x09, _pos_body(6, 80, 4) + vld.vint(2955))]
    if text == "setblock 8 80 8 minecraft:oak_stairs[facing=east,half=top]":
        return [(0x09, _pos_body(8, 80, 8)
                 + vld.vint(2885 if "bad_state" in flaws else 2935))]
    if text == "setblock 9 80 8 minecraft:redstone_lamp[lit=true]":
        return [(0x09, _pos_body(9, 80, 8) + vld.vint(7417))]
    if text == "setblock 10 80 8 minecraft:furnace[facing=south,lit=true]":
        return [(0x09, _pos_body(10, 80, 8) + vld.vint(4296))]
    if text == "setblock 5 80 5 minecraft:redstone_lamp":
        return [(0x09, _pos_body(5, 80, 5) + vld.vint(7418))]
    if text == "setblock 6 80 5 minecraft:redstone_block":
        return [(0x09, _pos_body(6, 80, 5) + vld.vint(9327)),
                (0x09, _pos_body(5, 80, 5) + vld.vint(7417))]
    if text == "setblock 6 80 5 minecraft:air":
        return [(0x09, _pos_body(6, 80, 5) + vld.vint(0)),
                (0x09, _pos_body(5, 80, 5) + vld.vint(7418))]
    if text == "setblock 12 80 12 minecraft:water":
        if getattr(session, "drop_hole", False):
            return [(0x09, _pos_body(12, 80, 12) + vld.vint(80)),
                    (0x09, _pos_body(11, 80, 12) + vld.vint(81))]
        return [(0x09, _pos_body(12, 80, 12) + vld.vint(80)),
                (0x09, _pos_body(13, 80, 12) + vld.vint(81))]
    if text == "setblock 11 79 12 minecraft:air":
        session.drop_hole = True
        return [(0x09, _pos_body(11, 79, 12) + vld.vint(0))]
    if text == "setblock 22 80 22 minecraft:lava":
        return [(0x09, _pos_body(22, 80, 22) + vld.vint(96)),
                (0x09, _pos_body(23, 80, 22) + vld.vint(98))]
    if text == "setblock -5 80 -5 minecraft:redstone_block":
        return [(0x09, _pos_body(-4, 80, -5) + vld.vint(5907)),
                (0x09, _pos_body(-3, 80, -5) + vld.vint(7417))]
    if text == "setblock -5 80 5 minecraft:redstone_block":
        return [(0x09, _pos_body(-4, 80, 5) + vld.vint(9185)),
                (0x09, _pos_body(-3, 80, 5) + vld.vint(3714))]
    if text == "setblock 3 80 -5 minecraft:redstone_block":
        return [(0x09, _pos_body(4, 80, -5) + vld.vint(1993)),
                (0x09, _pos_body(5, 80, -5) + vld.vint(2030)),
                (0x09, _pos_body(6, 80, -5) + vld.vint(1))]
    if text == "setblock 3 80 -5 minecraft:air":
        return [(0x09, _pos_body(4, 80, -5) + vld.vint(1999)),
                (0x09, _pos_body(5, 80, -5) + vld.vint(1)),
                (0x09, _pos_body(6, 80, -5) + vld.vint(0))]
    if text.startswith("summon minecraft:tnt 18 81 -7"):
        return [(0x09, _pos_body(18, 80, -7) + vld.vint(0))]
    if text.startswith("summon minecraft:tnt 756.5 80.0 -52.5"):
        return [
            (0x01, _add_entity_body(9981, 106, 756.5, 80.0, -52.5)),
            (0x01, _add_entity_body(9982, 106, 757.5, 80.0, -52.5)),
        ]
    if text.startswith("bossbar set megu:diff players "):
        return [(0x0A, bytes(16) + vld.vint(0) + b"\x08\x00\x07DiffBar"
                 + struct.pack(">f", 0.0) + vld.vint(6) + vld.vint(0) + b"\x00")]
    if text == "bossbar set megu:diff value 50":
        return [(0x0A, bytes(16) + vld.vint(2) + struct.pack(">f", 0.5))]
    if text == "bossbar set megu:diff color green":
        return [(0x0A, bytes(16) + vld.vint(4) + vld.vint(3) + vld.vint(0))]
    if text == "bossbar remove megu:diff":
        return [(0x0A, bytes(16) + vld.vint(1))]
    if text == "worldborder center 10.5 -19.5":
        return [(0x4D, struct.pack(">dd", 10.5, -19.5))]
    if text == "worldborder set 200":
        return [(0x4F, struct.pack(">d", 200.0))]
    if text == "worldborder warning distance 12":
        return [(0x51, vld.vint(12))]
    if text.startswith("title ") and " times " in text:
        return [(0x66, struct.pack(">iii", 5, 40, 10))]
    if text.startswith("title ") and ' title "Hello"' in text:
        return [(0x65, b"\x08\x00\x05Hello")]
    if text.startswith("title ") and ' subtitle "World"' in text:
        return [(0x63, b"\x08\x00\x05World")]
    if text.startswith("title ") and ' actionbar "Status"' in text:
        return [(0x4C, b"\x08\x00\x06Status")]
    if text == "team add diff_t":
        return [(0x60, vld.mc_string("diff_t") + b"\x00")]
    if text == "team modify diff_t color gold":
        return [(0x60, vld.mc_string("diff_t") + b"\x02")]
    if text.startswith("team join diff_t "):
        return [(0x60, vld.mc_string("diff_t") + b"\x03")]
    if text == "team remove diff_t":
        return [(0x60, vld.mc_string("diff_t") + b"\x01")]
    if text.startswith("attribute ") and "generic.max_health base set 30" in text:
        return [(0x75, vld.vint(1) + vld.vint(1) + vld.vint(18)
                 + struct.pack(">d", 30.0) + vld.vint(0))]
    if text.startswith("attribute ") and "generic.movement_speed base set 0.2" in text:
        return [(0x75, vld.vint(1) + vld.vint(1) + vld.vint(21)
                 + struct.pack(">d", 0.2) + vld.vint(0))]
    if text.startswith("enchant ") and "sharpness 5" in text:
        return [(0x15, b"\x00" + vld.vint(2) + struct.pack(">h", 36)
                 + bytes.fromhex("01c60601000901200501"))]
    if text.startswith("particle minecraft:flame 0 80 0"):
        return [(0x29, b"\x00" + struct.pack(">ddd", 0.5, 80.0, 0.5)
                 + struct.pack(">ffffi", 0.0, 0.0, 0.0, 0.0, 1) + vld.vint(31))]
    if text.startswith("playsound minecraft:entity.experience_orb.pickup "):
        return [(0x68, vld.vint(0)
                 + vld.mc_string("minecraft:entity.experience_orb.pickup")
                 + b"\x00" + vld.vint(0) + struct.pack(">iiiffq", 4, 640, 4,
                                                       1.0, 1.0, 0))]
    if text.startswith("give "):
        if "ender_pearl" in text:
            session.held_ender_pearl = True
        if "splash_potion" in text:
            session.held_splash_potion = True
        if "golden_apple" in text:
            session.held_golden_apple = True
        if "wind_charge" in text:
            session.held_wind_charge = True
        if "trident" in text:
            session.held_trident = True
        if "crossbow" in text:
            session.held_crossbow = True
            session.crossbow_charged = False
        if "fishing_rod" in text:
            session.held_fishing_rod = True
            session.bobber_eid = None
        give_item_id = 838
        for item_tok, item_pid in (
            ("mace", 1093),
            ("breeze_rod", 1332),
            ("wolf_armor", 797),
            ("armadillo_scute", 796),
            ("ominous_trial_key", 1329),
            ("trial_key", 1328),
            ("emerald", 806),
        ):
            if item_tok in text:
                give_item_id = item_pid
                break
        return [(0x15, b"\x00" + vld.vint(1) + struct.pack(">h", 36)
                 + _slot_body(give_item_id, 1)),
                (0x6C, _translate_chat("commands.give.success.single",
                                       ["1", "apple", vld.BOT_NAME]))]
    if text.startswith("clear "):
        session.armor_mode = "none"
        session.held_ender_pearl = False
        session.held_splash_potion = False
        session.held_golden_apple = False
        session.held_wind_charge = False
        session.held_trident = False
        session.held_crossbow = False
        session.crossbow_charged = False
        session.held_fishing_rod = False
        session.bobber_eid = None
        session.has_totem = False
        return [(0x6C, _translate_chat("commands.clear.success.single",
                                       ["1", vld.BOT_NAME]))]
    if text.startswith("item replace ") and "totem_of_undying" in text:
        session.has_totem = True
        return []
    if text.startswith("item replace ") and "diamond_chestplate" in text:
        session.armor_mode = "prot4" if "protection" in text else "diamond"
        return []
    if text.startswith("effect clear"):
        session.effect_mode = None
        return [(0x6C, _translate_chat(
            "commands.effect.clear.everything.success.single",
            [vld.BOT_NAME]))]
    if text.startswith("effect give"):
        for eff_name, eff_id in (
            ("bad_omen", 30),
            ("trial_omen", 33),
            ("wind_charged", 35),
            ("weaving", 36),
            ("oozing", 37),
            ("infested", 38),
        ):
            if eff_name in text:
                return [(0x76, vld.vint(1) + vld.vint(eff_id) + b"\x00"
                         + vld.vint(600) + b"\x0e" + b"\x00")]
        if "instant_health" in text:
            return [(0x5D, struct.pack(">f", 20.0) + vld.vint(20)
                     + struct.pack(">f", 5.0))]
        if "resistance" in text:
            session.effect_mode = "resist2"
            return []
        if "absorption" in text:
            session.effect_mode = "abs1"
            return []
        if "poison" in text:
            return [(0x5D, struct.pack(">f", 19.0) + vld.vint(20)
                     + struct.pack(">f", 5.0))]
        if "regeneration" in text:
            return [(0x5D, struct.pack(">f", 20.0) + vld.vint(20)
                     + struct.pack(">f", 5.0))]
        # Live 1.21.1 wires minecraft:speed as mob_effect id 0.
        return [(0x76, vld.vint(1) + vld.vint(0) + b"\x01" + vld.vint(600)
                 + b"\x0e" + b"\x00"),
                (0x6C, _translate_chat("commands.effect.give.success.single",
                                       ["minecraft:speed", vld.BOT_NAME]))]
    if text.startswith("damage "):
        if "@e[type=minecraft:slime,limit=1]" in text:
            return [
                (0x01, _add_entity_body(701, 93)),
                (0x01, _add_entity_body(702, 93)),
            ]
        if "100 minecraft:generic" in text and getattr(session, "has_totem", False):
            session.has_totem = False
            return [
                (0x1F, struct.pack(">ib", 1, 35)),
                (0x76, vld.vint(1) + vld.vint(9) + b"\x01" + vld.vint(900) + b"\x0e" + b"\x00"),
                (0x76, vld.vint(1) + vld.vint(21) + b"\x01" + vld.vint(100) + b"\x0e" + b"\x00"),
                (0x76, vld.vint(1) + vld.vint(11) + b"\x00" + vld.vint(800) + b"\x0e" + b"\x00"),
                (0x5D, struct.pack(">f", 2.0) + vld.vint(20) + struct.pack(">f", 5.0)),
            ]
        if "minecraft:out_of_world" in text:
            session.w8_hp = 18.0
            return [(0x5D, struct.pack(">f", 18.0) + vld.vint(20)
                     + struct.pack(">f", 5.0))]
        if "minecraft:magic" in text and " 5 " in text:
            if getattr(session, "gamemode", None) == "creative":
                return [(0x6C, _translate_chat("commands.damage.invulnerable", []))]
            if not getattr(session, "w8_magic_rejected", False):
                session.w8_magic_rejected = True
                return [(0x6C, _translate_chat("commands.damage.invulnerable", []))]
            health = getattr(session, "w8_hp", 20.0) - 5.0
            return [(0x5D, struct.pack(">f", health) + vld.vint(20)
                     + struct.pack(">f", 5.0))]
        if "minecraft:magic" in text:
            health = 10.0
        elif "minecraft:mob_attack" in text:
            mode = getattr(session, "armor_mode", "none")
            eff = getattr(session, "effect_mode", None)
            if eff == "abs1":
                health = 18.0
            elif eff == "resist2":
                health = 14.0
            elif mode == "prot4":
                health = 12.944
            elif mode == "diamond":
                health = 11.6
            else:
                health = 10.0
        else:
            health = 18.0 if broken else 16.0
        return [(0x5D, struct.pack(">f", health) + vld.vint(20)
                 + struct.pack(">f", 5.0))]
    if text == "setblock -12 80 -10 minecraft:redstone_block":
        return [(0x09, _pos_body(-9, 80, -10) + vld.vint(5747))]
    if text == "setblock -12 80 -10 minecraft:air":
        return [(0x09, _pos_body(-9, 80, -10) + vld.vint(5746))]
    if text == "setblock -11 80 -5 minecraft:stone":
        return [
            (0x09, _pos_body(-10, 80, -5) + vld.vint(12556)),
            (0x09, _pos_body(-9, 80, -5) + vld.vint(7417)),
            (0x09, _pos_body(-10, 80, -5) + vld.vint(12557)),
            (0x09, _pos_body(-9, 80, -5) + vld.vint(7418)),
        ]
    if text == "setblock 12 80 12 minecraft:sand":
        return [
            (0x09, _pos_body(12, 80, 12) + vld.vint(112)),
            (0x09, _pos_body(12, 80, 12) + vld.vint(0)),
            (0x09, _pos_body(12, 77, 12) + vld.vint(112)),
        ]
    if text == "setblock 21 80 10 minecraft:fire":
        return [
            (0x09, _pos_body(21, 80, 10) + vld.vint(5864)),
            (0x09, _pos_body(22, 82, 10) + vld.vint(5864)),
        ]
    if text == "fill 2 80 12 3 80 13 minecraft:stone":
        return [
            (0x09, _pos_body(2, 80, 12) + vld.vint(1)),
            (0x09, _pos_body(3, 80, 13) + vld.vint(1)),
        ]
    if text == "clone 2 80 12 3 80 13 5 80 12":
        return [
            (0x09, _pos_body(5, 80, 12) + vld.vint(1)),
            (0x09, _pos_body(6, 80, 13) + vld.vint(1)),
        ]
    if text == "setblock 9 80 -4 minecraft:redstone_block":
        return [(0x09, _pos_body(11, 80, -4) + vld.vint(80))]
    if text == "setblock -6 80 10 minecraft:composter[level=5]":
        return [
            (0x09, _pos_body(-5, 80, 10) + vld.vint(9183)),
            (0x09, _pos_body(-4, 80, 10) + vld.vint(3750)),
        ]
    if text.startswith("execute in minecraft:the_nether run tp "):
        return [(0x47, b"\x00")]
    if text.startswith("execute in minecraft:overworld run tp "):
        return [(0x47, b"\x00")]
    if text.startswith("setblock 10 80 10 minecraft:"):
        session.last_ws_block = text.split()[-1]
        return []
    if text.startswith("setblock 2 80 -6 minecraft:"):
        session.last_2_80_m6 = text.split()[-1]
        return []
    if text.startswith("setblock 4 80 -6 minecraft:"):
        session.last_4_80_m6 = text.split()[-1]
        return []
    if text == "setblock -4 80 -6 minecraft:redstone_block":
        return [
            (0x09, _pos_body(-5, 80, -6) + vld.vint(5660)),
            (0x09, _pos_body(-5, 81, -6) + vld.vint(5652)),
        ]
    if text == "setblock 12 80 -12 minecraft:anvil":
        return [
            (0x09, _pos_body(12, 80, -12) + vld.vint(9107)),
            (0x09, _pos_body(12, 80, -12) + vld.vint(0)),
            (0x09, _pos_body(12, 77, -12) + vld.vint(9107)),
        ]
    if text.startswith("scoreboard objectives add w5obj"):
        return [(0x5E, vld.mc_string("w5obj") + b"\x00")]
    if text.startswith("scoreboard players set ") and " w5obj 42" in text:
        return [(0x61, vld.mc_string(vld.BOT_NAME) + vld.mc_string("w5obj")
                 + vld.vint(42))]
    if text.startswith("setblock 24 80 10 minecraft:"):
        session.last_24_80_10 = text.split()[-1]
        return []
    if text == "setblock -10 80 10 minecraft:daylight_detector":
        session.has_daylight_detector = True
        return []
    if text == f"kill {vld.BOT_NAME}":
        return [(0x5D, struct.pack(">f", 0.0) + vld.vint(20)
                 + struct.pack(">f", 5.0))]
    if text.startswith("item replace entity @e[type=minecraft:zombie") or text.startswith("item replace entity @e[type=minecraft:armor_stand"):
        return [(0x5B, vld.vint(1) + b"\x00" + _slot_body(811, 1))]
    if text == "fill 25 80 -12 27 80 -12 minecraft:gold_block replace minecraft:stone":
        return [
            (0x09, _pos_body(25, 80, -12) + vld.vint(2091)),
            (0x09, _pos_body(27, 80, -12) + vld.vint(2091)),
        ]
    if text == "clone 25 80 -12 27 80 -12 25 80 -10 filtered minecraft:gold_block":
        return [
            (0x09, _pos_body(25, 80, -10) + vld.vint(2091)),
            (0x09, _pos_body(27, 80, -10) + vld.vint(2091)),
        ]
    if text.startswith("execute in minecraft:the_end run tp "):
        return [(0x47, b"\x00")]
    if text == f"ride {vld.BOT_NAME} dismount":
        mounted = getattr(session, "mounted_vehicle", None)
        out = []
        if mounted is not None:
            session.mounted_vehicle = None
            out.append((0x5F, vld.vint(mounted) + vld.vint(0)))
        out.append((0x6C, _translate_chat("commands.ride.dismount.success", [vld.BOT_NAME, "Boat"])))
        return out
    if text.startswith(f"ride {vld.BOT_NAME} mount "):
        return [(0x6C, _translate_chat("commands.ride.mount.success", [vld.BOT_NAME, "Boat"]))]
    if text == "setblock 98 80 4 minecraft:copper_bulb":
        session.bulb_lit = False
        return []
    if text == "setblock 97 80 4 minecraft:redstone_block":
        lit = not getattr(session, "bulb_lit", False)
        session.bulb_lit = lit
        st = 24692 if lit else 24694
        return [(0x09, _pos_body(98, 80, 4) + vld.vint(st))]
    if text == "setblock 97 80 4 minecraft:air":
        st = 24693 if getattr(session, "bulb_lit", False) else 24695
        return [(0x09, _pos_body(98, 80, 4) + vld.vint(st))]
    if text == "setblock 96 80 4 minecraft:trial_spawner[trial_spawner_state=active,ominous=false]":
        return [(0x09, _pos_body(96, 80, 4) + vld.vint(26646))]
    if text == "setblock 97 80 4 minecraft:vault[vault_state=active,ominous=true]":
        return [(0x09, _pos_body(97, 80, 4) + vld.vint(26651))]
    if text == "setblock 98 80 4 minecraft:heavy_core":
        return [(0x09, _pos_body(98, 80, 4) + vld.vint(26683))]
    if text == "setblock 103 80 4 minecraft:decorated_pot":
        return [(0x09, _pos_body(103, 80, 4) + vld.vint(26583))]
    if text == "setblock 104 80 4 minecraft:chiseled_bookshelf[facing=north,slot_0_occupied=true]":
        return [(0x09, _pos_body(104, 80, 4) + vld.vint(2128))]
    if text == "setblock 105 80 4 minecraft:suspicious_sand[dusted=2]":
        return [(0x09, _pos_body(105, 80, 4) + vld.vint(115))]
    if text == "setblock 106 80 4 minecraft:calibrated_sculk_sensor[facing=north,sculk_sensor_phase=active]":
        return [(0x09, _pos_body(106, 80, 4) + vld.vint(22418))]
    if text.startswith("execute ") and text.endswith(" run seed"):
        return [(0x6C, _translate_chat("commands.seed.success", ["0"]))]
    if text.startswith("attribute ") and " modifier add " in text:
        return [(0x6C, _translate_chat("commands.attribute.modifier.add.success", ["megu:w12mod", "Max Health", vld.BOT_NAME]))]
    if text.startswith("attribute ") and " modifier remove " in text:
        return [(0x6C, _translate_chat("commands.attribute.modifier.remove.success", ["megu:w12mod", "Max Health", vld.BOT_NAME]))]
    if text.startswith("xp set "):
        return [(0x5C, struct.pack(">f", 0.0) + vld.vint(0) + vld.vint(0)),
                (0x6C, _translate_chat("commands.experience.set.levels.success.single",
                                       ["10", vld.BOT_NAME]))]
    if text.startswith("xp add ") and text.endswith(" 7 points"):
        return [(0x5C, struct.pack(">f", 0.0) + vld.vint(1) + vld.vint(7))]
    if text.startswith("xp add ") and text.endswith(" 5 levels"):
        return [(0x5C, struct.pack(">f", 0.0) + vld.vint(6) + vld.vint(7))]
    if text.startswith("xp add ") and text.endswith(" 5 points"):
        return [(0x6C, _translate_chat("commands.experience.add.points.success.single",
                                       ["5", vld.BOT_NAME]))]
    if text.startswith("xp query "):
        return [(0x6C, _translate_chat("commands.experience.query.levels",
                                       [vld.BOT_NAME, "10"]))]
    # Live 1.21.1 sends no scoreboard packets to a client with no display
    # slot, so the scoreboard commands intentionally fall through to [].
    if text.startswith("setblock 34 80 -21 minecraft:"):
        session.last_34_80_m21 = text.split()[-1]
        return []
    if text.startswith("setblock 36 80 -21 minecraft:"):
        session.last_36_80_m21 = text.split()[-1]
        return []
    if text.startswith("loot give "):
        return [(0x15, bytes([0]) + vld.vint(1) + struct.pack(">h", 36)
                 + _slot_body(91, 1))]
    if text.startswith("data modify storage "):
        return [(0x6C, _translate_chat("commands.data.storage.modified", ["megu:w8test"]))]
    if text.startswith("data get storage "):
        return [(0x6C, _translate_chat("commands.data.storage.query", ["megu:w8test", "42"]))]
    if text.startswith("data get block "):
        return [(0x6C, _translate_chat("commands.data.block.query", ["34", "80", "-21", "[]"]))]
    if text.startswith("tag ") and " add " in text:
        return [(0x6C, _translate_chat("commands.tag.add.success.single", ["w8tag", vld.BOT_NAME]))]
    if text.startswith("tag ") and text.endswith(" list"):
        return [(0x6C, _translate_chat("commands.tag.list.single.success", [vld.BOT_NAME, "1", "w8tag"]))]
    if text.startswith("tag ") and " remove " in text:
        return [(0x6C, _translate_chat("commands.tag.remove.success.single", ["w8tag", vld.BOT_NAME]))]
    if text.startswith("spreadplayers "):
        return [
            (0x40, _position_body(1.5, 80.0, 1.5, teleport_id=44)),
            (0x6C, _translate_chat("commands.spreadplayers.success.entities", ["1", "0", "0", "0.00"])),
        ]
    if text.startswith("scoreboard players set ") and " w9obj " in text:
        return [(0x6C, _translate_chat("commands.scoreboard.players.set.success.single", ["w9obj", vld.BOT_NAME, "10"]))]
    if text.startswith("scoreboard players add ") and " w9obj " in text:
        return [(0x6C, _translate_chat("commands.scoreboard.players.add.success.single", ["5", "w9obj", vld.BOT_NAME, "15"]))]
    if text.startswith("scoreboard players get ") and " w9obj" in text:
        return [(0x6C, _translate_chat("commands.scoreboard.players.get.success", [vld.BOT_NAME, "15", "w9obj"]))]
    if text.startswith("scoreboard players reset ") and " w9obj" in text:
        return [(0x6C, _translate_chat("commands.scoreboard.players.reset.specific.single", ["w9obj", vld.BOT_NAME]))]
    if text == "setblock 40 80 0 minecraft:diamond_block":
        return [(0x6C, _translate_chat("commands.setblock.success", ["40", "80", "0"]))]
    if text == "fill 40 80 1 41 80 1 minecraft:gold_block":
        return [(0x6C, _translate_chat("commands.fill.success", ["2"]))]
    if text == "fill 5438 79 -54 5442 81 -50 minecraft:air replace minecraft:cobweb":
        return [(0x6C, _translate_chat("commands.fill.success", ["2"]))]
    if text == "clone 40 80 1 41 80 1 40 80 3":
        return [(0x6C, _translate_chat("commands.clone.success", ["2"]))]
    if text == "kill @e[type=minecraft:pig]":
        return [(0x6C, _translate_chat("commands.kill.success.single", ["Pig"]))]
    if text.startswith("enchant ") and "unbreaking 1" in text:
        return [(0x6C, _translate_chat("commands.enchant.success.single", ["Unbreaking I", vld.BOT_NAME]))]
    if text.startswith("attribute ") and "generic.max_health base set 20" in text:
        return [(0x6C, _translate_chat("commands.attribute.base_value.set.success", ["Max Health", vld.BOT_NAME, "20"]))]
    if text.startswith("attribute ") and "generic.max_health base get" in text:
        return [(0x6C, _translate_chat("commands.attribute.base_value.get.success", ["Max Health", vld.BOT_NAME, "20"]))]
    if text == "team add w10t":
        return [(0x6C, _translate_chat("commands.team.add.success", ["w10t"]))]
    if text.startswith("team join w10t "):
        return [(0x6C, _translate_chat("commands.team.join.success.single", [vld.BOT_NAME, "w10t"]))]
    if text.startswith("team leave "):
        return [(0x6C, _translate_chat("commands.team.leave.success.single", [vld.BOT_NAME]))]
    if text == "team remove w10t":
        return [(0x6C, _translate_chat("commands.team.remove.success", ["w10t"]))]
    if text.startswith("bossbar add megu:w10 "):
        return [(0x6C, _translate_chat("commands.bossbar.create.success", ["W10"]))]
    if text == "bossbar remove megu:w10":
        return [(0x6C, _translate_chat("commands.bossbar.remove.success", ["W10"]))]
    if text == "worldborder set 1000":
        return [(0x6C, _translate_chat("commands.worldborder.set.immediate", ["1000.0"]))]
    if text == "worldborder center 0 0":
        return [(0x6C, _translate_chat("commands.worldborder.center.success", ["0.00", "0.00"]))]
    if text.startswith("spawnpoint "):
        return [(0x6C, _translate_chat("commands.spawnpoint.success.single", ["0", "80", "0", "0.0", "overworld", vld.BOT_NAME]))]
    if text.startswith("title ") and ' title "Hi"' in text:
        return [(0x6C, _translate_chat("commands.title.show.title.single", [vld.BOT_NAME]))]
    if text.startswith("title ") and text.endswith(" clear"):
        return [(0x6C, _translate_chat("commands.title.cleared.single", [vld.BOT_NAME]))]
    if text == "scoreboard objectives add w10o dummy":
        return [(0x6C, _translate_chat("commands.scoreboard.objectives.add.success", ["w10o"]))]
    if text == "scoreboard objectives remove w10o":
        return [(0x6C, _translate_chat("commands.scoreboard.objectives.remove.success", ["w10o"]))]
    if text == "forceload add 0 0":
        return [(0x6C, _translate_chat("commands.forceload.added.single", ["[0, 0]", "minecraft:overworld"]))]
    if text == "forceload query 0 0":
        return [(0x6C, _translate_chat("commands.forceload.query.success", ["[0, 0]", "minecraft:overworld"]))]
    if text == "forceload remove 0 0":
        return [(0x6C, _translate_chat("commands.forceload.removed.single", ["[0, 0]", "minecraft:overworld"]))]
    if text == "tick query":
        return [(0x6C, _translate_chat("commands.tick.query.percentiles", ["1.0", "1.0", "1.0", "1"]))]
    if text == "tick rate 20":
        return [(0x6C, _translate_chat("commands.tick.rate.success", ["20.0"]))]
    if text == "tick freeze":
        return [(0x6C, _translate_chat("commands.tick.status.frozen", []))]
    if text == "tick unfreeze":
        return [(0x6C, _translate_chat("commands.tick.status.running", []))]
    if text.startswith("recipe give "):
        return [(0x6C, _translate_chat("commands.recipe.give.success.single", ["1", vld.BOT_NAME]))]
    if text.startswith("recipe take "):
        return [(0x6C, _translate_chat("commands.recipe.take.success.single", ["1", vld.BOT_NAME]))]
    if text.startswith("advancement grant "):
        return [(0x6C, _translate_chat("commands.advancement.grant.one.to.one.success", ["minecraft:story/mine_stone", vld.BOT_NAME]))]
    if text.startswith("advancement revoke "):
        return [(0x6C, _translate_chat("commands.advancement.revoke.one.to.one.success", ["minecraft:story/mine_stone", vld.BOT_NAME]))]
    if text.startswith("random value "):
        return [(0x6C, _translate_chat("commands.random.sample.success", ["5"]))]
    if text == "seed":
        return [(0x6C, _translate_chat("commands.seed.success", ["0"]))]
    if text == "list":
        return [(0x6C, _translate_chat("commands.list.players", ["1", "20", vld.BOT_NAME]))]
    if text == "time add 100":
        return [(0x6C, _translate_chat("commands.time.set", ["100"]))]
    if text == "time query daytime":
        return [(0x6C, _translate_chat("commands.time.query", ["100"]))]
    if text == "difficulty":
        return [(0x6C, _translate_chat("commands.difficulty.query", ["Normal"]))]
    if text.startswith("stopsound "):
        return [(0x6C, _translate_chat("commands.stopsound.success.sourceless.any", []))]
    if text == "setblock 30 80 -29 minecraft:stone":
        return [(0x09, _pos_body(32, 80, -30) + vld.vint(1))]
    if text == "setblock 29 80 -24 minecraft:redstone_block":
        return [(0x09, _pos_body(43, 80, -24) + vld.vint(1))]
    if text == "setblock 14 80 -40 minecraft:redstone_block":
        return [(0x09, _pos_body(17, 80, -40) + vld.vint(7417))]
    if text == "setblock 15 80 -36 minecraft:water":
        return [
            (0x09, _pos_body(16, 80, -36) + vld.vint(81)),
            (0x09, _pos_body(17, 80, -36) + vld.vint(82)),
        ]
    if text in (
        "setblock 20 -64 -50 minecraft:bedrock",
        "setblock 20 -64 -50 minecraft:stone",
        "setblock 20 319 -50 minecraft:stone",
        "execute in minecraft:the_nether run setblock 20 0 -50 minecraft:stone",
        "execute in minecraft:the_nether run setblock 20 255 -50 minecraft:stone",
    ):
        return [(0x6C, _translate_chat("commands.setblock.success", ["20", "0", "-50"]))]
    if text in (
        "setblock 20 -65 -50 minecraft:stone",
        "setblock 20 320 -50 minecraft:stone",
        "execute in minecraft:the_nether run setblock 20 -1 -50 minecraft:stone",
        "execute in minecraft:the_nether run setblock 20 256 -50 minecraft:stone",
    ):
        return [(0x6C, _translate_chat("argument.pos.outofworld", []))]
    if text.startswith("summon minecraft:iron_golem 52.5 80.0 -31.5"):
        zids = [eid for eid, info in session.alive.items() if info.get("type") == 124]
        return [(0x42, _remove_body(zids))] if zids else []
    if text.startswith("summon minecraft:wolf 108.5 80.0 -51.5"):
        sids = [eid for eid, info in session.alive.items() if info.get("type") == 91]
        return [(0x42, _remove_body(sids))] if sids else []
    if text.startswith("summon minecraft:fox 264.0 80.0 -51.5"):
        cids = [eid for eid, info in session.alive.items() if info.get("type") == 19]
        return [(0x42, _remove_body(cids))] if cids else []
    if text == "setblock 189 80 -50 minecraft:observer[facing=west]":
        return [
            (0x09, _pos_body(188, 80, -50) + vld.vint(12556)),
            (0x09, _pos_body(188, 80, -50) + vld.vint(12557)),
        ]
    if text.startswith("summon minecraft:zombie 201.5 80.0 -52.5"):
        return [(0x01, _add_entity_body(710, 126))]
    if text.startswith("summon minecraft:lightning_bolt 208.5 80.0 -52.5"):
        return [(0x01, _add_entity_body(711, 127))]
    if text == "setblock 218 80 -48 minecraft:redstone_block":
        return [(0x01, _add_entity_body(712, 106))]
    if text == "setblock 275 80 -52 minecraft:redstone_block":
        return [
            (0x09, _pos_body(276, 80, -52) + vld.vint(0)),
            (0x01, _add_entity_body(713, 106)),
        ]
    if text.startswith("summon minecraft:lightning_bolt 410.5 80.5 -53.5"):
        return [(0x09, _pos_body(410, 80, -54) + vld.vint(20660))]
    if text.startswith("execute positioned ") and text.endswith(" run seed"):
        return [(0x6C, _translate_chat("commands.seed.success", ["0"]))]
    if text.startswith("execute ") and text.endswith(" run seed"):
        return [(0x6C, _translate_chat("commands.seed.success", ["0"]))]
    if text.startswith("summon "):
        return _summon(text, session)
    return []


def _open_screen_body(window=1, menu=2, title_key="container.chest"):
    return (vld.vint(window) + vld.vint(menu)
            + _nbt_translate_component(title_key, []))


def _container_content_body(window=1, slots=63, slot0=None):
    first = _slot_body(slot0[0], slot0[1]) if slot0 else b"\x00"
    return (bytes([window]) + vld.vint(1) + vld.vint(slots)
            + first + bytes(slots - 1) + b"\x00")


class MockServer:
    """A scripted protocol-767 server: handshake/status/login/config/play."""

    def __init__(self, broken=False, flaws=()):
        self.broken = broken
        self.flaws = tuple(flaws)
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(8)
        self.listener.settimeout(0.2)
        self.port = self.listener.getsockname()[1]
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._accept_loop, daemon=True)
        self._thread.start()

    def endpoint(self):
        return ("127.0.0.1", self.port)

    def close(self):
        self._stop.set()
        self._thread.join(timeout=2)
        self.listener.close()

    def _accept_loop(self):
        while not self._stop.is_set():
            try:
                conn, _ = self.listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            threading.Thread(target=self._serve, args=(conn,),
                             daemon=True).start()

    # -- connection phases ----------------------------------------------------

    def _serve(self, conn):
        try:
            conn.settimeout(15)
            reader = _SockReader(conn)
            pid, body = reader.packet()
            assert pid == 0x00, "expected handshake"
            hs = vld.Reader(body)
            hs.varint()
            hs.string()
            hs.number(">H")
            next_state = hs.varint()
            if next_state == 1:
                self._status(conn, reader)
            else:
                self._play(conn, reader)
        except (OSError, AssertionError, vld.WireError):
            pass
        finally:
            try:
                conn.close()
            except OSError:
                pass

    def _status(self, conn, reader):
        pid, _body = reader.packet()  # status_request
        info = {"version": {"name": "1.21.1", "protocol": 767},
                "players": {"max": 20, "online": 0},
                "description": {"text": "mock"}}
        conn.sendall(_frame(0x00, vld.mc_string(json.dumps(info))))
        pid, body = reader.packet()  # ping_request (i64)
        conn.sendall(_frame(0x01, body))

    def _play(self, conn, reader):
        pid, _body = reader.packet()  # login_start
        uuid = vld.offline_uuid(vld.BOT_NAME)
        conn.sendall(_frame(0x02, uuid + vld.mc_string(vld.BOT_NAME)
                            + vld.vint(0)))
        pid, _body = reader.packet()  # login_acknowledged
        assert pid == 0x03
        pid, _body = reader.packet()  # client_information
        assert pid == 0x00
        # select_known_packs then wait for the client's answer before finish
        conn.sendall(_frame(0x0E, vld.vint(0)))
        pid, _body = reader.packet()
        assert pid == 0x07
        conn.sendall(_frame(0x03))
        pid, _body = reader.packet()  # finish_configuration
        assert pid == 0x03
        # play: login + initial position + one keepalive to exercise the
        # client's automatic 0x18 answer.
        conn.sendall(_frame(0x2B, _login_play_body()))
        conn.sendall(_frame(0x40, _position_body()))
        conn.sendall(_frame(0x26, struct.pack(">q", 0xFEED)))
        session = _Session(self.broken, self.flaws)
        while True:
            pid, body = reader.packet()
            if pid == 0x21 and not self.broken:      # ping_request -> pong
                conn.sendall(_frame(0x36, body))
            elif pid in (0x04, 0x05):                # chat_command
                command = _command_text(body)
                for out_pid, out_body in command_responses(command, session):
                    conn.sendall(_frame(out_pid, out_body))
            elif pid == 0x38:                        # use_item_on
                rd = vld.Reader(body)
                rd.varint()  # hand
                pos = vld.unpack_position(rd.number(">Q"))
                if pos == (3, 81, -12):
                    conn.sendall(_frame(0x09, _pos_body(3, 81, -12) + vld.vint(5626)))
                    conn.sendall(_frame(0x09, _pos_body(4, 80, -12) + vld.vint(7417)))
                elif pos == (4, 80, -6):
                    if "fence_gate" in getattr(session, "last_4_80_m6", ""):
                        conn.sendall(_frame(0x09, _pos_body(4, 80, -6) + vld.vint(7010)))
                    else:
                        conn.sendall(_frame(0x09, _pos_body(4, 80, -6) + vld.vint(541)))
                elif pos == (2, 80, -6):
                    if "trapdoor" in getattr(session, "last_2_80_m6", ""):
                        conn.sendall(_frame(0x09, _pos_body(2, 80, -6) + vld.vint(5972)))
                    else:
                        conn.sendall(_frame(0x09, _pos_body(2, 80, -6) + vld.vint(4599)))
                        conn.sendall(_frame(0x09, _pos_body(2, 81, -6) + vld.vint(4591)))
                elif pos == (6, 80, -6) and getattr(session, "last_ws_block", None) != "ender_chest_override":
                    # Used by both ender_chest_open_wire and stone_button.
                    conn.sendall(_frame(0x09, _pos_body(6, 80, -6) + vld.vint(5748)))
                    conn.sendall(_frame(0x09, _pos_body(6, 80, -6) + vld.vint(5749)))
                    session.window = 1
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=1, menu=2, title_key="container.enderchest")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=1, slots=63)))
                elif pos == (-5, 80, -6):
                    conn.sendall(_frame(0x09, _pos_body(-5, 80, -6) + vld.vint(5663)))
                elif pos == (10, 80, 10):
                    ws_map = {
                        "minecraft:crafting_table": (3, 12, "container.crafting", 46),
                        "minecraft:anvil": (4, 8, "container.repair", 39),
                        "minecraft:enchanting_table": (5, 13, "container.enchant", 38),
                        "minecraft:brewing_stand": (6, 11, "container.brewing", 41),
                        "minecraft:beacon": (7, 9, "container.beacon", 37),
                        "minecraft:dropper": (8, 6, "container.dropper", 45),
                        "minecraft:hopper": (9, 16, "container.hopper", 41),
                        "minecraft:smithing_table": (10, 21, "container.upgrade", 40),
                    }
                    blk = getattr(session, "last_ws_block", "minecraft:furnace[facing=north]")
                    win, menu, tkey, nslots = ws_map.get(
                        blk, (2, 14, "container.furnace", 39)
                    )
                    session.window = win
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=win, menu=menu, title_key=tkey)))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=win, slots=nslots)))
                elif pos == (993, 80, -52):
                    pass
                elif pos == (995, 80, -52):
                    session.window = 17
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=17, menu=2, title_key="container.chest")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=17, slots=63)))
                elif pos == (24, 80, 10):
                    blk = getattr(session, "last_24_80_10", "minecraft:chest")
                    c_map = {
                        "minecraft:chest": (11, 2, "container.chest"),
                        "minecraft:barrel": (12, 2, "container.barrel"),
                        "minecraft:shulker_box": (13, 20, "container.shulkerBox"),
                    }
                    win, menu, tkey = c_map.get(blk, (11, 2, "container.chest"))
                    session.window = win
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=win, menu=menu, title_key=tkey)))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=win, slots=63, slot0=(805, 5))))
                elif pos in ((26, 80, 10), (28, 80, 10), (30, 80, 10)):
                    f_map = {
                        (26, 80, 10): (14, 14, "container.furnace", 1600, 200),
                        (28, 80, 10): (15, 10, "container.blast_furnace", 800, 100),
                        (30, 80, 10): (16, 22, "container.smoker", 800, 100),
                    }
                    win, menu, tkey, burn_dur, cook_total = f_map[pos]
                    session.window = win
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=win, menu=menu, title_key=tkey)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 0, burn_dur - 5)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 1, burn_dur)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 3, cook_total)))
                elif pos == (-17, 80, -10):
                    conn.sendall(_frame(0x09, _pos_body(-17, 80, -10) + vld.vint(7398)))
                elif pos == (-15, 80, -10):
                    conn.sendall(_frame(0x09, _pos_body(-15, 80, -10) + vld.vint(5815)))
                elif pos == (-18, 80, -18):
                    conn.sendall(_frame(0x09, _pos_body(-18, 80, -18) + vld.vint(19451)))
                elif pos == (-12, 80, -18):
                    conn.sendall(_frame(0x09, _pos_body(-12, 80, -18) + vld.vint(18518)))
                elif pos == (-6, 80, -18):
                    conn.sendall(_frame(0x09, _pos_body(-6, 80, -18) + vld.vint(181)))
                elif pos == (-4, 79, -18):
                    conn.sendall(_frame(0x09, _pos_body(-4, 79, -18) + vld.vint(4286)))
                elif pos == (12, 80, -18):
                    conn.sendall(_frame(0x09, _pos_body(12, 80, -18) + vld.vint(1913)))
                elif pos == (18, 80, -20):
                    session.window = 17
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=17, menu=2, title_key="container.chest")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=17, slots=63, slot0=(805, 1))))
                elif pos == (23, 80, -20):
                    session.window = 18
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=18, menu=2, title_key="container.chest")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=18, slots=63, slot0=(1, 1))))
                elif pos == (18, 80, -12):
                    session.window = 19
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=19, menu=11, title_key="container.brewing")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=19, slots=41)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", 19, 0, 395)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", 19, 1, 19)))
                elif pos == (-12, 80, -23):
                    conn.sendall(_frame(0x09, _pos_body(-12, 80, -23) + vld.vint(8579)))
                elif pos == (-8, 80, -23):
                    conn.sendall(_frame(0x09, _pos_body(-8, 80, -23) + vld.vint(18455)))
                elif pos == (-10, 80, -23):
                    conn.sendall(_frame(0x09, _pos_body(-10, 80, -23) + vld.vint(0)))
                elif pos == (34, 80, -21):
                    blk = getattr(session, "last_34_80_m21", "minecraft:anvil")
                    if blk == "minecraft:stonecutter":
                        session.window = 21
                        session.w8_menu = "stonecutter"
                        conn.sendall(_frame(0x33, _open_screen_body(
                            window=21, menu=24, title_key="container.stonecutter")))
                        conn.sendall(_frame(0x13, _container_content_body(window=21, slots=38)))
                    else:
                        session.window = 22
                        session.w8_menu = "anvil"
                        conn.sendall(_frame(0x33, _open_screen_body(
                            window=22, menu=8, title_key="container.repair")))
                        conn.sendall(_frame(0x13, _container_content_body(window=22, slots=39)))
                elif pos == (36, 80, -21):
                    blk = getattr(session, "last_36_80_m21", "minecraft:grindstone")
                    if blk == "minecraft:loom":
                        session.window = 23
                        session.w8_menu = "loom"
                        conn.sendall(_frame(0x33, _open_screen_body(
                            window=23, menu=18, title_key="container.loom")))
                        conn.sendall(_frame(0x13, _container_content_body(window=23, slots=40)))
                    else:
                        session.window = 24
                        session.w8_menu = "grindstone"
                        conn.sendall(_frame(0x33, _open_screen_body(
                            window=24, menu=15, title_key="container.grindstone_title")))
                        conn.sendall(_frame(0x13, _container_content_body(window=24, slots=39)))
                elif pos == (35, 80, -11):
                    session.window = 25
                    session.w8_menu = "enchant"
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=25, menu=13, title_key="container.enchant")))
                    conn.sendall(_frame(0x13, _container_content_body(window=25, slots=38)))
                elif pos == (35, 80, -3):
                    session.window = 26
                    session.w8_menu = "beacon"
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=26, menu=9, title_key="container.beacon")))
                    conn.sendall(_frame(0x13, _container_content_body(window=26, slots=37)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", 26, 0, 1)))
                elif pos == (42, 80, -7):
                    session.window = 27
                    session.w8_menu = "smithing"
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=27, menu=21, title_key="container.upgrade")))
                    conn.sendall(_frame(0x13, _container_content_body(window=27, slots=40)))
                elif pos == (44, 80, -7):
                    session.window = 28
                    session.w8_menu = "cartography"
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=28, menu=23, title_key="container.cartography_table")))
                    conn.sendall(_frame(0x13, _container_content_body(window=28, slots=39)))
                elif pos == (50, 80, 2):
                    session.window = 29
                    session.w8_menu = "ender_chest_1"
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=29, menu=2, title_key="container.enderchest")))
                    conn.sendall(_frame(0x13, _container_content_body(window=29, slots=63)))
                elif pos == (52, 80, 2):
                    session.window = 30
                    session.w8_menu = "ender_chest_2"
                    slot0 = (805, 3) if getattr(session, "ec_stored", False) else None
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=30, menu=2, title_key="container.enderchest")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=30, slots=63, slot0=slot0)))
                elif pos == (96, 80, 4):
                    session.window = 31
                    session.w8_menu = "crafter"
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=31, menu=7, title_key="container.crafter")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=31, slots=46)))
                elif pos == (102, 80, 4):
                    session.window = 32
                    session.w8_menu = "shulker_box"
                    slot0 = (806, 4) if getattr(session, "shulker_stored", False) else None
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=32, menu=20, title_key="container.shulkerBox")))
                    conn.sendall(_frame(0x13, _container_content_body(
                        window=32, slots=63, slot0=slot0)))
                else:
                    slot0 = None
                    if pos == (10, 80, -10):
                        slot0 = (805, 3)
                    elif pos == (11, 80, 0):
                        slot0 = (806, 1)
                    session.window = 1
                    conn.sendall(_frame(0x33, _open_screen_body()))
                    conn.sendall(_frame(0x13, _container_content_body(slot0=slot0)))
            elif pid == 0x16:                        # interact entity
                rd = vld.Reader(body)
                target = rd.varint()
                info = session.alive.get(target, {})
                if info.get("type") == 113:
                    session.window = 20
                    conn.sendall(_frame(0x33, _open_screen_body(
                        window=20, menu=19,
                        title_key="entity.minecraft.villager.librarian")))
                    conn.sendall(_frame(0x2D, vld.vint(20) + b"\x00"))
                elif info.get("type") in (69, 10):
                    prev = getattr(session, "mounted_vehicle", None)
                    session.mounted_vehicle = target
                    conn.sendall(_frame(0x5F, vld.vint(target) + vld.vint(1) + vld.vint(1)))
                    if prev is not None and prev != target:
                        conn.sendall(_frame(0x5F, vld.vint(prev) + vld.vint(0)))
                elif info.get("type") == 77:
                    conn.sendall(_frame(0x1A, vld.vint(target) + vld.vint(0)
                                        + vld.vint(0) + vld.vint(0) + b"\x00"))
                    conn.sendall(_frame(0x42, _remove_body([target])))
            elif pid == 0x09:                        # client_command perform_respawn
                conn.sendall(_frame(0x47, b"\x00"))
                conn.sendall(_frame(0x40, _position_body(20.5, 80.1, -9.5, teleport_id=43)))
                conn.sendall(_frame(0x5D, struct.pack(">f", 20.0) + vld.vint(20)
                                    + struct.pack(">f", 5.0)))
            elif pid == 0x24:                        # player_action creative break / release bow/trident/crossbow
                rd = vld.Reader(body)
                status = rd.varint()
                if status == 5:
                    if getattr(session, "held_trident", False):
                        session.held_trident = False
                        conn.sendall(_frame(0x01, _add_entity_body(996, 109)))
                    elif getattr(session, "held_crossbow", False):
                        session.crossbow_charged = True
                    else:
                        conn.sendall(_frame(0x01, _add_entity_body(998, 4)))
                else:
                    conn.sendall(_frame(0x09, _pos_body(6, 80, 6) + vld.vint(0)))
                    conn.sendall(_frame(0x05, vld.vint(1)))
            elif pid == 0x10:                        # container_slot_state_changed (crafter)
                rd = vld.Reader(body)
                slot_id = rd.varint()
                win_id = rd.varint()
                new_state = rd.take(1)[0]
                disabled = 0 if new_state else 1
                conn.sendall(_frame(0x14, bytes([win_id & 0xFF])
                                    + struct.pack(">hh", slot_id, disabled)))
            elif pid == 0x39:                        # use_item snowball / ender pearl / splash potion / golden apple
                if getattr(session, "held_ender_pearl", False):
                    session.held_ender_pearl = False
                    conn.sendall(_frame(0x40, _position_body(43.5, 80.0, 12.5, teleport_id=45)))
                elif getattr(session, "held_splash_potion", False):
                    session.held_splash_potion = False
                    conn.sendall(_frame(0x76, vld.vint(1) + vld.vint(0) + b"\x00"
                                        + vld.vint(1800) + b"\x0e" + b"\x00"))
                elif getattr(session, "held_golden_apple", False):
                    session.held_golden_apple = False
                    conn.sendall(_frame(0x76, vld.vint(1) + vld.vint(9) + b"\x01"
                                        + vld.vint(100) + b"\x0e" + b"\x00"))
                    conn.sendall(_frame(0x76, vld.vint(1) + vld.vint(21) + b"\x00"
                                        + vld.vint(3400) + b"\x0e" + b"\x00"))
                elif getattr(session, "held_wind_charge", False):
                    session.held_wind_charge = False
                    conn.sendall(_frame(0x01, _add_entity_body(997, 117)))
                elif getattr(session, "held_crossbow", False):
                    if getattr(session, "crossbow_charged", False):
                        session.crossbow_charged = False
                        session.held_crossbow = False
                        conn.sendall(_frame(0x01, _add_entity_body(995, 4)))
                elif getattr(session, "held_trident", False):
                    pass
                elif getattr(session, "held_fishing_rod", False):
                    if getattr(session, "bobber_eid", None) is None:
                        session.bobber_eid = 994
                        conn.sendall(_frame(0x01, _add_entity_body(994, 129)))
                    else:
                        eid = session.bobber_eid
                        session.bobber_eid = None
                        conn.sendall(_frame(0x42, vld.vint(1) + vld.vint(eid)))
                else:
                    conn.sendall(_frame(0x01, _add_entity_body(999, 97)))
            elif pid == 0x2D:                        # select_trade
                win = session.window or 20
                conn.sendall(_frame(0x15, bytes([win]) + vld.vint(2)
                                    + struct.pack(">h", 2) + _slot_body(805, 1)))
            elif pid == 0x0E:                        # container_click (quick_move)
                menu = getattr(session, "w8_menu", None)
                win = session.window or 0
                if menu == "grindstone":
                    conn.sendall(_frame(0x15, bytes([win]) + vld.vint(2) + struct.pack(">h", 2) + _slot_body(833, 1)))
                elif menu == "smithing":
                    conn.sendall(_frame(0x15, bytes([win]) + vld.vint(2) + struct.pack(">h", 3) + _slot_body(877, 1)))
                elif menu == "ender_chest_1":
                    session.ec_stored = True
                elif menu == "shulker_box":
                    session.shulker_stored = True
                elif menu == "enchant":
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 0, 7)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 1, 15)))
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 2, 30)))
            elif pid == 0x2A:                        # rename_item
                win = session.window or 0
                conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 0, 1)))
                conn.sendall(_frame(0x15, bytes([win]) + vld.vint(2) + struct.pack(">h", 2) + _slot_body(833, 1)))
            elif pid == 0x0D:                        # container_button_click
                menu = getattr(session, "w8_menu", None)
                win = session.window or 0
                if menu == "stonecutter":
                    conn.sendall(_frame(0x14, struct.pack(">Bhh", win, 0, 0)))
                    conn.sendall(_frame(0x15, bytes([win]) + vld.vint(2) + struct.pack(">h", 1) + _slot_body(343, 1)))
                elif menu == "loom":
                    conn.sendall(_frame(0x15, bytes([win]) + vld.vint(2) + struct.pack(">h", 3) + _slot_body(1133, 1)))
            elif pid == 0x0F:                        # container_close -> echo
                if session.window is not None:
                    conn.sendall(_frame(0x12, bytes([session.window])))
                    session.window = None
            # teleport confirms, keepalives, pongs and batch acks need no reply


def _command_text(body):
    reader = vld.Reader(body)
    return reader.string()


class _SockReader:
    """Blocking packet reader for the mock (uncompressed frames)."""

    def __init__(self, conn):
        self.conn = conn

    def _exact(self, n):
        out = bytearray()
        while len(out) < n:
            chunk = self.conn.recv(n - len(out))
            if not chunk:
                raise vld.WireError("EOF")
            out.extend(chunk)
        return bytes(out)

    def packet(self):
        length = 0
        for i in range(5):
            byte = self._exact(1)[0]
            length |= (byte & 127) << (7 * i)
            if not byte & 128:
                break
        frame = vld.Reader(self._exact(length))
        return frame.varint(), frame.take(frame.remaining())


# ---------------------------------------------------------------------------
# Codec tests
# ---------------------------------------------------------------------------


class CodecTest(unittest.TestCase):
    def test_varint_roundtrip(self):
        cases = [0, 1, 127, 128, 255, 300, 2147483647,
                 -1 & 0xFFFFFFFF, 0x80000000]
        for value in cases:
            encoded = vld.vint(value)
            self.assertEqual(vld.Reader(encoded).varint(), value & 0xFFFFFFFF)
        self.assertEqual(vld.vint(0), b"\x00")
        self.assertEqual(vld.vint(300), b"\xac\x02")
        self.assertEqual(len(vld.vint(-1)), 5)

    def test_varlong_roundtrip(self):
        for value in (0, 1, 300, 1 << 40, -1 & 0xFFFFFFFFFFFFFFFF):
            self.assertEqual(vld.Reader(vld.varlong(value)).varlong(), value)
        self.assertEqual(len(vld.varlong(-1)), 10)

    def test_compression_framing(self):
        raw = vld.vint(0x27) + bytes(4096)  # compressible, above threshold
        for threshold in (-1, 256):
            framed = vld.frame_packet(raw, threshold)
            reader = vld.Reader(framed)
            length = reader.varint()
            body = reader.take(length)
            self.assertEqual(vld.unframe_packet(body, threshold), raw)
        # small packets stay uncompressed even with a threshold
        small = vld.vint(0x01) + b"\x02"
        framed = vld.frame_packet(small, 256)
        reader = vld.Reader(framed)
        body = reader.take(reader.varint())
        self.assertEqual(vld.unframe_packet(body, 256), small)
        # a corrupt compressed stream fails closed
        inner = vld.vint(64) + b"\x00\x01\x02"
        bad = vld.vint(len(inner)) + inner
        reader = vld.Reader(bad)
        with self.assertRaises(vld.WireError):
            vld.unframe_packet(reader.take(reader.varint()), 256)

    def test_position_packing(self):
        for x, y, z in ((4, 80, 4), (-8, -64, -20), (33554432 - 1, 2047, -1)):
            packed = vld.pack_position(x, y, z)
            self.assertEqual(vld.unpack_position(packed), (x, y, z))
            buf = struct.pack(">Q", packed)
            self.assertEqual(vld.parse_block_update(buf + vld.vint(7))["state"],
                             7)

    def test_s2c_parsers(self):
        pos = vld.pack_position(4, 80, 4)
        upd = vld.parse_block_update(struct.pack(">Q", pos) + vld.vint(15))
        self.assertEqual((upd["x"], upd["y"], upd["z"], upd["state"]),
                         (4, 80, 4, 15))
        self.assertEqual(vld.parse_change_difficulty(b"\x03\x00")["difficulty"],
                         3)
        event = vld.parse_game_event(b"\x03" + struct.pack(">f", 1.0))
        self.assertEqual((event["event"], event["value"]), (3, 1.0))
        abilities = vld.parse_player_abilities(
            b"\x0d" + struct.pack(">ff", 0.05, 0.1))
        self.assertTrue(abilities["allow_flying"])
        self.assertTrue(abilities["invulnerable"])
        self.assertFalse(abilities["flying"])
        body = (struct.pack(">ddd", 12.0, 100.0, -8.0)
                + struct.pack(">ff", 90.0, 0.0) + b"\x00" + vld.vint(7)
                + b"\x01")
        pos_parsed = vld.parse_player_position(body)
        self.assertEqual((pos_parsed["x"], pos_parsed["teleport_id"]),
                         (12.0, 7))
        health = vld.parse_set_health(struct.pack(">f", 16.0) + vld.vint(20)
                                      + struct.pack(">f", 5.0))
        self.assertEqual(health["health"], 16.0)
        times = vld.parse_set_time(struct.pack(">q", 12345)
                                   + struct.pack(">q", 6000))
        self.assertEqual(times["day_time"] % 34000, 6000)
        effect = vld.parse_update_mob_effect(
            vld.vint(9) + vld.vint(1) + b"\x01" + vld.vint(600) + b"\x06"
            + b"\x00")
        self.assertEqual((effect["effect_id"], effect["amplifier"]), (1, 1))
        score = vld.parse_set_score(vld.mc_string("DiffBot")
                                    + vld.mc_string("diffobj") + vld.vint(42))
        self.assertEqual(score["value"], 42)
        entity = vld.parse_add_entity(
            vld.vint(2) + bytes(16) + vld.vint(124)
            + struct.pack(">ddd", 6.0, 80.0, 6.0) + b"\x00\x00\x00"
            + vld.vint(0) + struct.pack(">hhh", 0, 0, 0))
        self.assertEqual(entity["entity_type"], 124)
        slot = vld.parse_container_set_slot(
            b"\x00" + vld.vint(1) + struct.pack(">h", 36) + _slot_body(838, 1))
        self.assertEqual((slot["item"], slot["count"]), (838, 1))
        content = vld.parse_container_set_content(
            b"\x00" + vld.vint(1) + vld.vint(2) + _slot_body(None, 0)
            + _slot_body(838, 1) + _slot_body(None, 0))
        self.assertEqual(content["slots"][1]["item"], 838)
        self.assertEqual(vld.parse_pong_response(
            struct.pack(">q", 0x1122334455667788)), 0x1122334455667788)

    def test_s2c_bedrock_parsers(self):
        self.assertEqual(vld.parse_remove_entities(
            vld.vint(2) + vld.vint(5) + vld.vint(9)), [5, 9])
        # system_chat: literal text component and a translate component
        literal = _system_chat("Gamerule keepInventory is now set to: true")
        self.assertEqual(vld.parse_system_chat(literal)["text"],
                         "Gamerule keepInventory is now set to: true")
        trans = _translate_chat("commands.gamerule.query",
                                ["keepInventory", "true"])
        self.assertEqual(vld.parse_system_chat(trans)["text"],
                         "Gamerule keepInventory is currently set to: true")
        trans_set = _translate_chat("commands.gamerule.set",
                                    ["doDaylightCycle", "false"])
        self.assertEqual(vld.parse_system_chat(trans_set)["text"],
                         "Gamerule doDaylightCycle is now set to: false")
        # open_screen: window/menu + translate title resolves to text
        screen = vld.parse_open_screen(
            vld.vint(1) + vld.vint(2)
            + _nbt_translate_component("container.chest", []))
        self.assertEqual(screen, {"window": 1, "menu": 2, "title": "Chest"})
        # set_entity_data: index 2 optional component + index 3 bool +
        # an index 9 float that must be skipped by serializer size
        parsed = vld.parse_set_entity_data(_name_meta_body(77, "jeb_"))
        self.assertEqual(parsed["entity_id"], 77)
        self.assertEqual(parsed["meta"][2], "jeb_")
        self.assertNotIn(3, parsed["meta"])  # vanilla omits the default
        parsed = vld.parse_set_entity_data(
            _name_meta_body(78, "Dinnerbone", with_visible=True))
        self.assertEqual(parsed["meta"][2], "Dinnerbone")
        self.assertIs(parsed["meta"][3], True)


# ---------------------------------------------------------------------------
# Dual-mock differential engine tests
# ---------------------------------------------------------------------------


class DifferentialTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.good_a = MockServer()
        cls.good_b = MockServer()
        cls.broken = MockServer(broken=True)

    @classmethod
    def tearDownClass(cls):
        for server in (cls.good_a, cls.good_b, cls.broken):
            server.close()

    def _run(self, megu, vanilla):
        return vld.run_differential(
            megu.endpoint(), vanilla.endpoint() if vanilla else None,
            timeout=1200, per_wait=0.5, command_delay=0.005, settle=0.02,
            tail=0.02)

    def test_all_21_scenarios_registered(self):
        self.assertEqual(vld.SCHEMA, "megu-live-diff/1")
        names = [name for name, _, _ in vld.SCENARIOS]
        self.assertEqual(names, [
            "status_ping", "login_config_play", "ping_request_pong",
            "time_command", "weather_command", "difficulty_command",
            "gamemode_abilities", "teleport_sync", "setblock_state_id",
            "give_item_slot", "effect_and_health", "scoreboard_and_entity",
            "peaceful_hostile_vs_passive", "easter_egg_custom_name_wire",
            "persistent_mob_survives_far_teleport",
            "gamerule_query_and_toggle", "container_chest_open_close",
            "block_state_properties_parity",
            "custom_name_visible_flag_wire",
            "mob_noai_flag_meta_wire",
            "experience_set_and_add_wire",
            "axolotl_vs_dolphin_air_supply_meta_wire",
            "redstone_lamp_and_block_wire",
            "fluid_water_spread_wire",
            "bossbar_lifecycle_wire",
            "worldborder_wire",
            "title_subtitle_actionbar_wire",
            "team_lifecycle_wire",
            "attribute_base_set_wire",
            "enchant_structured_component_wire",
            "particle_and_playsound_wire",
            "fluid_slope_and_lava_dropoff_wire",
            "redstone_repeater_and_comparator_wire",
            "sticky_piston_push_and_retract_wire",
            "tnt_explosion_block_destruction_wire",
            "armor_enchant_resistance_and_clear_wire",
            "absorption_damage_wire",
            "redstone_torch_not_gate_wire",
            "observer_pulse_and_lamp_wire",
            "falling_sand_gravity_wire",
            "nether_portal_ignition_wire",
            "fill_and_clone_wire",
            "hopper_dropper_and_lever_wire",
            "furnace_open_translate_wire",
            "dispenser_water_bucket_wire",
            "composter_comparator_wire",
            "ender_chest_open_wire",
            "noteblock_and_door_toggle_wire",
            "poison_and_regen_wire",
            "cross_dimension_nether_tp_wire",
            "workstation_screens_translate_wire",
            "trapdoor_fence_gate_and_button_wire",
            "iron_door_redstone_and_hand_wire",
            "anvil_gravity_fall_wire",
            "scoreboard_sidebar_wire",
            "tp_rotation_and_summon_types_wire",
            "containers_item_replace_and_setblock_clear_wire",
            "furnace_blast_smoker_smelt_wire",
            "daylight_detector_noon_midnight_wire",
            "gamemode_adventure_and_spectator_wire",
            "spawnpoint_kill_and_respawn_wire",
            "cauldron_jukebox_anchor_campfire_tools_wire",
            "mob_equipment_creative_break_snowball_bed_wire",
            "hopper_and_dropper_transfer_wire",
            "brewing_stand_and_screens_wire",
            "villager_merchant_screen_and_offers_wire",
            "vehicle_minecart_boat_switch_and_ride_wire",
            "armor_stand_equipment_and_item_frame_wire",
            "flower_pot_lectern_and_dragon_egg_wire",
            "clone_filtered_fill_replace_and_end_dim_wire",
            "spawn_invulnerability_60_ticks_wire",
            "anvil_rename_and_grindstone_disenchant_wire",
            "stonecutter_and_loom_button_click_wire",
            "enchanting_table_15_bookshelves_wire",
            "beacon_pyramid_level_and_loot_give_wire",
            "data_tag_spreadplayers_translate_wire",
            "core_command_translate_keys_wire",
            "smithing_netherite_and_cartography_wire",
            "ender_pearl_throw_and_teleport_wire",
            "extended_command_translate_keys_wire",
            "ender_chest_cross_block_persistence_wire",
            "melee_attack_mob_damage_and_kill_wire",
            "splash_potion_swiftness_throw_wire",
            "admin_and_tick_command_translates_wire",
            "bow_draw_and_arrow_shoot_wire",
            "golden_apple_eating_effects_wire",
            "villager_select_trade_output_wire",
            "wind_charge_and_breeze_1211_wire",
            "copper_bulb_and_crafter_1211_wire",
            "totem_of_undying_resurrection_wire",
            "execute_ride_and_attribute_modifier_wire",
            "trident_throw_and_bogged_1211_wire",
            "crossbow_charge_and_shoot_wire",
            "trial_spawner_vault_heavy_core_1211_wire",
            "wither_and_warden_boss_summon_wire",
            "crafter_slot_toggle_1211_wire",
            "ominous_and_trial_effects_1211_wire",
            "fishing_bobber_cast_and_reel_wire",
            "trial_keys_and_wolf_armor_items_1211_wire",
            "shulker_box_open_and_persist_wire",
            "archaeology_and_sculk_blocks_wire",
            "armadillo_sniffer_camel_allay_wire",
            "display_and_interaction_entities_wire",
            "piston_quasi_connectivity_bud_wire",
            "piston_push_limit_12_and_immovable_wire",
            "repeater_lock_and_observer_chain_wire",
            "slime_split_and_armor_stand_fall_wire",
            "iron_golem_zombie_aggro_and_creeper_cat_flee_wire",
            "chunk_boundary_redstone_and_fluid_wire",
            "world_height_bounds_and_nether_bounds_wire",
            "slime_honey_glazed_piston_wire",
            "redstone_diode_and_weak_strong_power_wire",
            "wolf_skeleton_ai_and_enderman_water_wire",
            "fluid_collision_and_bubble_column_wire",
            "block_support_cactus_torch_sand_wire",
            "respawn_anchor_overworld_explosion_wire",
            "observer_clock_and_comparator_cake_chest_wire",
            "villager_zombify_and_lightning_convert_wire",
            "dispenser_tnt_and_flint_wire",
            "concrete_powder_sponge_and_nether_dry_wire",
            "golem_ignores_creeper_and_fox_hunts_chicken_wire",
            "redstone_tnt_block_ignition_wire",
            "comparator_subtract_and_solid_read_wire",
            "sticky_piston_1tick_spit_and_cut_wire",
            "water_infinite_source_and_lava_stone_wire",
            "bed_nether_explosion_and_portal_break_wire",
            "golem_block_summon_wire",
            "hopper_redstone_lock_and_copper_wax_wire",
            "lightning_rod_and_cauldron_comparator_wire",
            "rail_detector_and_powered_rail_wire",
            "sculk_sensor_and_wool_occlusion_wire",
            "waterlogging_and_redstone_torch_burnout_wire",
            "sheep_shearing_and_cow_milking_wire",
            "analog_comparator_and_target_redirect_wire",
            "farmland_bonemeal_and_path_wire",
            "noteblock_instruments_and_tune_wire",
            "campfire_hay_and_dispenser_shear_wire",
            "tripwire_and_weighted_plate_wire",
            "dripstone_fall_and_powder_snow_wire",
            "chiseled_bookshelf_and_lectern_comparator_wire",
            "wither_block_summon_and_end_portal_wire",
            "piston_fragile_and_immovable_be_wire",
            "nether_lava_fast_and_water_evap_wire",
            "creeper_flint_pig_saddle_snowgolem_shear_wire",
            "hopper_minecart_solid_pull_and_activator_wire",
            "tnt_chain_and_water_blast_shield_wire",
            "item_frame_and_beehive_comparator_wire",
            "anvil_slab_break_and_scaffolding_limit_wire",
            "undead_sunlight_burn_and_shade_wire",
            "nether_portal_creative_teleport_wire",
            "slab_diode_and_slime_conductor_wire",
            "daylight_detector_inverted_and_toggle_wire",
            "observer_piston_move_and_rail_slope_wire",
            "sign_glow_wax_and_candle_stack_wire",
            "iron_golem_repair_and_zombie_villager_cure_wire",
            "fall_damage_hay_slime_cobweb_wire",
            "glowstone_diode_and_dust_step_cut_wire",
            "chest_double_merge_and_lid_obstruction_wire",
            "dispenser_bonemeal_and_dropper_container_wire",
            "lava_source_obsidian_vs_flowing_cobble_wire",
            "composter_harvest_and_bell_redstone_wire",
            "jukebox_disc_signal_and_eject_wire",
            "respawn_anchor_nether_charge_and_glow_wire",
            "brewing_stand_and_furnace_comparator_wire",
            "piston_retract_glued_slime_and_honey_detach_wire",
            "redstone_repeater_side_ignore_and_nonlock_wire",
            "fire_charge_dispenser_and_campfire_shovel_wire",
            "cauldron_bucket_and_bottle_transitions_wire",
            "flower_pot_insert_and_extract_wire",
            "cake_candle_and_comparator_bites_wire",
            "iron_trapdoor_hand_refusal_and_redstone_wire",
            "end_portal_frame_eye_and_comparator_wire",
            "hopper_side_push_and_furnace_output_pull_wire",
            "lava_immunity_blaze_vs_zombie_wire",
            "lectern_single_vs_multipage_comparator_wire",
            "weighted_pressure_plate_multi_entity_wire",
            "piston_slime_lshape_12_vs_13_wire",
            "redstone_torch_tower_inversion_wire",
            "observer_crop_growth_and_door_toggle_wire",
            "comparator_compare_equal_vs_greater_side_wire",
            "basalt_generator_soul_soil_blue_ice_wire",
            "copper_axe_scrape_and_wax_strip_order_wire",
            "log_strip_axis_and_pumpkin_carve_wire",
            "dispenser_lava_place_and_bucket_scoop_wire",
            "hopper_unlock_resumes_transfer_wire",
            "sweet_berry_and_cave_vines_harvest_wire",
            "beehive_shears_and_bottle_harvest_wire",
            "snow_golem_nether_heat_vs_overworld_wire",
            "redstone_dust_solid_cut_vs_glass_up_wire",
            "piston_push_sand_over_pit_falls_wire",
            "jukebox_disc_comparator_and_eject_wire",
            "composter_fill_levels_and_bonemeal_wire",
            "decorated_pot_insert_item_comparator_wire",
            "crafter_redstone_craft_and_comparator_wire",
            "copper_bulb_toggle_and_comparator_wire",
            "dispenser_bone_meal_and_water_bucket_wire",
            "dropper_into_chest_vs_dispenser_arrow_wire",
            "shulker_box_piston_breaks_and_comparator_wire",
            "piston_retract_glazed_terracotta_nonpull_wire",
            "nether_portal_flint_and_steel_ignite_wire",
            "minecart_powered_rail_launch_and_stop_wire",
            "tnt_minecart_activator_rail_explode_wire",
            "ender_chest_piston_immovable_wire",
            "iron_door_vs_oak_door_both_halves_wire",
            "fence_gate_hand_and_redstone_toggle_wire",
            "tnt_flint_and_steel_player_and_dispenser_wire",
            "blaze_water_damage_vs_dry_wire",
            "iron_golem_no_fall_damage_vs_zombie_wire",
            "slime_and_hay_block_fall_damage_wire",
            "observer_water_flow_and_redstone_wire_detect_wire",
            "anvil_falling_damages_mob_wire",
            "campfire_and_magma_block_damage_wire",
            "trapped_chest_open_redstone_and_close_wire",
            "hopper_sucks_dropped_item_entity_wire",
            "hopper_locked_ignores_item_entity_wire",
            "cactus_destroys_item_vs_stone_survives_wire",
            "lava_destroys_diamond_vs_netherite_survives_wire",
            "blast_furnace_smelts_raw_iron_to_chest_wire",
            "redstone_lamp_on_off_and_observer_wire",
            "target_block_arrow_hit_redstone_wire",
            "wooden_button_arrow_hold_vs_stone_button_ignore_wire",
            "waterlogged_stairs_bucket_toggle_wire",
            "sponge_absorbs_water_pool_wire",
            "splash_potion_healing_undead_vs_living_wire",
            "honey_block_reduces_fall_damage_wire",
            "redstone_dust_max_distance_15_vs_16_wire",
            "repeater_boosts_power_1_to_15_wire",
            "dispenser_equips_armor_on_armor_stand_wire",
            "dispenser_pumpkin_summons_snow_golem_wire",
            "dispenser_shears_beehive_wire",
            "dispenser_glass_bottle_fills_water_wire",
            "lava_cauldron_damages_mob_vs_water_cauldron_wire",
            "wither_rose_damages_villager_vs_wither_skeleton_wire",
            "cactus_damages_mob_wire",
            "jukebox_hopper_insert_disc_wire",
            "composter_hopper_insert_and_extract_wire",
            "brewing_stand_hopper_directional_feed_wire",
            "furnace_hopper_directional_slots_wire",
            "furnace_wet_sponge_fills_empty_bucket_wire",
            "dispenser_flint_lights_campfire_and_candle_wire",
            "dispenser_splash_water_extinguishes_campfire_wire",
            "lava_cauldron_destroys_diamond_item_vs_netherite_wire",
            "bubble_column_item_rise_vs_sink_wire",
            "piston_breaks_amethyst_cluster_and_cobweb_wire",
            "budding_amethyst_piston_breaks_not_pushed_wire",
            "hopper_pulls_through_soul_sand_vs_stone_wire",
            "hopper_minecart_pulls_through_stone_vs_hopper_wire",
            "dropper_pushes_into_hopper_and_barrel_wire",
            "dispenser_powder_snow_bucket_place_and_scoop_wire",
            "dispenser_fire_charge_lights_campfire_and_tnt_wire",
            "water_washes_redstone_wire_vs_waterlogs_rail_wire",
            "scaffolding_horizontal_chain_collapse_wire",
            "piston_pushes_armor_stand_entity_wire",
            "sweet_berry_bush_damages_moving_villager_vs_fox_wire",
            "powder_snow_freezes_villager_vs_leather_boots_wire",
            "dispenser_shears_mooshroom_to_cow_wire",
            "redstone_torch_wall_inversion_wire",
            "observer_detects_noteblock_and_trapdoor_wire",
            "comparator_hopper_full_vs_one_item_wire",
            "soul_fire_on_soul_soil_vs_fire_on_netherrack_wire",
            "dispenser_places_boat_and_minecart_wire",
            "dispenser_places_armor_stand_entity_wire",
            "dispenser_places_shulker_box_block_wire",
            "dispenser_carved_pumpkin_summons_iron_golem_wire",
            "dispenser_wither_skull_summons_wither_wire",
            "dispenser_shears_snow_golem_drops_pumpkin_wire",
            "dispenser_glowstone_charges_respawn_anchor_wire",
            "dispenser_water_bottle_turns_dirt_to_mud_wire",
            "piston_breaks_button_plate_and_lever_wire",
            "piston_immovable_obsidian_bedrock_spawner_wire",
            "piston_pushes_composter_and_cauldron_vs_chest_wire",
            "hopper_pulls_bottle_from_brewing_stand_wire",
            "smoker_smelts_food_and_hopper_extracts_wire",
            "comparator_reads_barrel_dropper_and_dispenser_wire",
            "redstone_comparator_reads_through_solid_block_behind_barrel_wire",
            "redstone_repeater_powers_solid_block_strongly_vs_glass_wire",
            "dispenser_quasi_connectivity_bud_wire",
            "observer_ignores_unchanged_setblock_and_detects_state_change_wire",
            "falling_block_replaces_snow_layer_1_vs_stops_on_slab_wire",
            "lightning_bolt_deoxidizes_copper_block_wire",
            "piglin_zombifies_in_overworld_vs_immune_wire",
            "hoglin_zombifies_into_zoglin_in_overworld_wire",
            "snow_golem_snowball_damages_blaze_vs_zombie_wire",
            "strider_and_zombified_piglin_fire_lava_immunity_wire",
            "dispenser_honeycomb_waxes_copper_wire",
            "dispenser_equips_saddle_on_pig_wire",
            "dispenser_shears_sheep_drops_wool_wire",
            "dispenser_honey_bottle_from_full_beehive_wire",
            "dispenser_shears_full_beehive_drops_honeycomb_wire",
            "dispenser_lava_bucket_place_and_scoop_wire",
            "hopper_fills_and_pulls_blast_furnace_wire",
            "crafter_crafts_oak_planks_on_redstone_pulse_wire",
            "crafter_comparator_signal_counts_occupied_and_disabled_slots_wire",
            "copper_bulb_comparator_reads_lit_state_wire",
            "redstone_comparator_reads_jukebox_disc_id_wire",
            "piston_pushes_and_breaks_torch_and_flower_wire",
            "zombie_converts_to_drowned_underwater_wire",
            "husk_converts_to_zombie_underwater_wire",
            "skeleton_converts_to_stray_in_powder_snow_wire",
            "water_cauldron_extinguishes_burning_mob_and_lowers_level_wire",
            "cat_and_magma_cube_fall_damage_immunity_wire",
            "chicken_slow_fall_no_fall_damage_wire",
            "undead_mob_water_breathing_vs_villager_drowning_wire",
            "iron_golem_does_not_drown_underwater_wire",
            "snow_golem_leaves_snow_layer_trail_wire",
            "creeper_struck_by_lightning_becomes_charged_wire",
            "pig_struck_by_lightning_becomes_zombified_piglin_wire",
            "villager_struck_by_lightning_becomes_witch_wire",
            "dispenser_shears_bogged_drops_mushrooms_wire",
            "dispenser_equips_chest_on_tamed_donkey_wire",
            "dispenser_equips_horse_armor_on_tamed_horse_wire",
            "dispenser_equips_wolf_armor_on_tamed_wolf_wire",
            "lava_and_water_make_obsidian_cobblestone_and_stone_wire",
            "hopper_inserts_into_and_pulls_from_decorated_pot_wire",
            "comparator_reads_end_portal_frame_and_respawn_anchor_wire",
            "dispenser_equips_carpet_on_tamed_llama_wire",
            "piston_pushes_rail_and_breaks_redstone_wire",
            "hopper_pulls_only_fuel_empty_bucket_from_furnace_wire",
            "crafter_disabled_slots_skipped_by_hopper_and_comparator_wire",
            "dropper_pushes_into_crafter_and_decorated_pot_wire",
            "mooshroom_struck_by_lightning_toggles_red_and_brown_wire",
            "turtle_struck_by_lightning_dies_and_drops_bowl_wire",
            "husk_does_not_burn_in_sunlight_vs_zombie_wire",
            "undead_mob_healed_by_instant_damage_and_hurt_by_instant_health_wire",
            "undead_and_spider_immune_to_poison_vs_villager_wire",
            "wither_skeleton_immune_to_wither_effect_vs_villager_wire",
            "polar_bear_and_stray_immune_to_powder_snow_freeze_wire",
            "witch_85_percent_magic_damage_resistance_wire",
            "cod_suffocates_out_of_water_vs_survives_in_water_wire",
            "strider_takes_damage_in_water_wire",
            "bee_and_parrot_fall_damage_immunity_wire",
            "skeleton_wearing_helmet_protected_from_sunlight_wire",
            "dispenser_firework_rocket_launches_entity_wire",
            "dispenser_spawn_egg_spawns_mob_wire",
            "dispenser_water_bucket_waterlogs_and_drains_slab_wire",
            "dispenser_equips_saddle_on_tamed_horse_wire",
            "dispenser_equips_saddle_on_strider_wire",
            "hopper_cannot_insert_shulker_box_into_shulker_box_wire",
            "dispenser_flint_and_steel_lights_nether_portal_wire",
            "dispenser_launches_egg_and_arrow_wire",
            "dispenser_splash_potion_and_xp_bottle_launch_projectiles_wire",
            "dispenser_launches_wind_charge_and_snowball_wire",
            "hopper_inserts_book_and_rejects_diamond_in_chiseled_bookshelf_wire",
            "comparator_reads_command_block_success_count_wire",
            "mob_with_fire_resistance_immune_to_lava_wire",
            "mob_with_slow_falling_takes_zero_fall_damage_wire",
            "mob_with_water_breathing_does_not_drown_wire",
            "snow_golem_takes_damage_in_water_wire",
            "wither_skeleton_and_warden_fire_lava_immunity_wire",
            "magma_cube_and_ghast_fire_lava_immunity_wire",
            "magma_cube_splits_on_death_when_size_gt_0_wire",
            "squid_suffocates_out_of_water_vs_survives_in_water_wire",
            "allay_and_blaze_fall_damage_immunity_wire",
            "phantom_and_drowned_burn_in_sunlight_vs_cave_spider_wire",
            "wither_immune_to_poison_and_wither_effects_wire",
            "snow_golem_immune_and_blaze_extra_freeze_damage_in_powder_snow_wire",
            "smoker_rejects_ore_and_blast_furnace_rejects_food_wire",
            "hopper_locked_stops_chest_to_chest_transfer_wire",
            "dropper_pushes_into_furnace_top_and_side_fuel_slot_wire",
            "crafter_crafts_iron_nuggets_directly_into_chest_wire",
            "comparator_reads_double_chest_vs_single_chest_fill_wire",
            "dispenser_equips_carved_pumpkin_on_armor_stand_wire",
            "instant_health_heals_and_instant_damage_hurts_living_mob_wire",
            "absorption_effect_absorbs_damage_on_mob_wire",
            "resistance_effect_reduces_mob_damage_by_20pct_per_level_wire",
            "turtle_guardian_and_frog_do_not_drown_underwater_wire",
            "salmon_pufferfish_and_tadpole_suffocate_out_of_water_wire",
            "glow_squid_and_tropical_fish_suffocate_out_of_water_wire",
            "strider_and_magma_cube_extra_freeze_damage_in_powder_snow_wire",
            "enderman_immune_to_projectile_damage_wire",
            "ghast_phantom_and_vex_fall_damage_immunity_wire",
            "ocelot_snow_golem_and_breeze_fall_damage_immunity_wire",
            "goat_and_frog_reduced_fall_damage_wire",
            "wither_lava_immune_vs_ravager_burns_in_lava_wire",
            "honey_block_and_bed_reduce_mob_fall_damage_wire",
            "water_and_powder_snow_negate_mob_fall_damage_wire",
            "mob_jump_boost_raises_safe_fall_distance_wire",
            "mob_with_levitation_rises_upward_wire",
            "mob_with_oozing_spawns_slimes_on_death_wire",
            "mob_with_weaving_places_cobweb_on_death_wire",
            "gamerule_fall_damage_false_negates_mob_fall_damage_wire",
            "gamerule_fire_damage_false_negates_mob_lava_damage_wire",
            "gamerule_drowning_damage_false_negates_mob_drowning_wire",
            "gamerule_freeze_damage_false_negates_mob_freeze_damage_wire",
            "gamerule_mob_griefing_false_blocks_weaving_cobweb_wire",
            "gamerule_do_mob_loot_false_suppresses_mob_drops_wire",
            "dispenser_equips_armor_chestplate_on_armor_stand_wire",
            "hopper_pulls_only_result_slot_from_furnace_bottom_wire",
            "hopper_pulls_empty_bucket_from_furnace_fuel_slot_wire",
            "hopper_pushes_into_brewing_stand_top_and_side_wire",
            "dispenser_equips_zombie_head_on_armor_stand_wire",
            "dropper_drops_item_into_air_when_no_container_wire",
            "mob_with_wind_charged_bursts_on_death_wire",
            "zombie_and_skeleton_do_not_burn_in_rain_wire",
            "cave_spider_immune_to_poison_effect_wire",
            "mob_in_cobweb_negates_fall_damage_wire",
            "mob_landing_on_slime_block_negates_fall_damage_wire",
            "mob_landing_on_pointed_dripstone_takes_double_fall_damage_wire",
            "attribute_max_health_caps_and_heals_mob_wire",
            "attribute_scale_base_set_and_store_score_wire",
            "damage_command_in_fire_vs_out_of_world_on_blaze_wire",
            "invulnerable_mob_immune_to_generic_but_hurt_by_out_of_world_wire",
            "scoreboard_players_operation_arithmetic_and_swap_wire",
            "execute_store_result_score_captures_entity_count_wire",
            "mob_silent_and_no_gravity_nbt_preserved_wire",
            "mob_glowing_effect_give_and_clear_wire",
            "mob_regeneration_heals_over_time_wire",
            "mob_wither_effect_damages_and_kills_mob_wire",
            "mob_poison_effect_stops_at_1hp_never_kills_wire",
            "mob_tags_add_select_and_remove_wire",
            "worldborder_set_and_get_store_score_wire",
            "time_query_daytime_and_day_store_score_wire",
            "difficulty_peaceful_despawns_hostile_keeps_passive_wire",
            "gamerule_do_daylight_cycle_false_freezes_daytime_wire",
            "clone_masked_preserves_dest_under_air_wire",
            "fill_replace_only_swaps_target_block_wire",
            "sticky_piston_extends_and_retracts_stone_wire",
            "piston_cannot_push_obsidian_wire",
            "slime_block_pushed_by_piston_carries_adjacent_block_wire",
            "observer_detects_block_placement_triggers_dropper_wire",
            "comparator_subtract_mode_computes_difference_wire",
            "tnt_ignited_by_redstone_explodes_dirt_wire",
            "data_modify_storage_append_and_get_wire",
            "data_remove_storage_key_clears_entry_wire",
            "execute_if_score_comparisons_lt_gt_eq_wire",
            "execute_as_at_checks_block_under_entity_wire",
            "item_replace_block_container_sets_slot_wire",
            "item_replace_entity_armor_stand_head_wire",
            "water_onto_lava_source_forms_obsidian_wire",
            "water_meets_flowing_lava_forms_cobblestone_wire",
            "lava_flowing_down_onto_water_forms_stone_wire",
            "concrete_powder_adjacent_to_water_hardens_wire",
            "sponge_absorbs_water_and_becomes_wet_sponge_wire",
            "lava_over_soul_soil_next_to_blue_ice_forms_basalt_wire",
            "sand_falls_through_air_and_lands_wire",
            "sand_falling_onto_torch_drops_item_wire",
            "falling_anvil_damages_mob_below_wire",
            "dragon_egg_falls_onto_stone_floor_wire",
            "concrete_powder_falls_into_water_and_hardens_wire",
            "gravel_over_solid_block_stays_put_wire",
            "redstone_lamp_powers_on_and_off_wire",
            "iron_door_opens_and_closes_with_redstone_wire",
            "repeater_locked_by_side_repeater_holds_state_wire",
            "redstone_torch_inverts_block_signal_wire",
            "hopper_minecart_pulls_item_from_chest_above_wire",
            "daylight_detector_noon_vs_midnight_power_wire",
            "team_join_leave_and_selector_filter_wire",
            "bossbar_value_set_and_get_store_score_wire",
            "execute_in_dimension_and_if_dimension_wire",
            "ride_mount_and_dismount_mob_wire",
            "spreadplayers_places_mob_within_range_wire",
            "data_merge_entity_custom_name_and_silent_wire",
            "iron_trapdoor_opens_and_closes_with_redstone_wire",
            "oak_fence_gate_opens_and_closes_with_redstone_wire",
            "copper_bulb_toggles_lit_on_rising_redstone_edge_wire",
            "comparator_reads_cauldron_water_level_wire",
            "comparator_reads_composter_level_wire",
            "comparator_reads_cake_bites_signal_wire",
            "comparator_reads_barrel_fill_level_wire",
            "comparator_reads_item_frame_rotation_wire",
            "comparator_reads_respawn_anchor_charges_wire",
            "hopper_locked_by_redstone_stops_transfer_wire",
            "redstone_repeater_delays_and_restores_signal_15_wire",
            "piston_pushes_12_blocks_but_stops_at_13_wire",
            "coral_block_dies_out_of_water_wire",
            "coral_block_stays_alive_next_to_water_wire",
            "sugar_cane_breaks_when_adjacent_water_removed_wire",
            "cactus_breaks_when_adjacent_solid_block_placed_wire",
            "soul_sand_under_water_creates_upward_bubble_column_wire",
            "magma_block_under_water_creates_downward_bubble_column_wire",
            "end_crystal_explodes_when_damaged_wire",
            "lightning_bolt_charges_creeper_wire",
            "lightning_bolt_converts_pig_to_zombified_piglin_wire",
            "lightning_bolt_converts_villager_to_witch_wire",
            "wither_skeleton_immune_to_wither_effect_wire",
            "blaze_takes_damage_in_water_wire",
            "iron_golem_immune_to_fall_and_drowning_wire",
            "shulker_closed_has_extra_armor_vs_generic_damage_wire",
            "slime_splits_into_smaller_slimes_on_death_wire",
            "magma_cube_splits_and_is_fire_immune_wire",
            "absorption_effect_absorbs_mob_damage_before_health_wire",
            "resistance_5_makes_mob_immune_to_generic_damage_wire",
            "random_value_within_bounds_stored_to_score_wire",
            "forceload_add_query_and_remove_wire",
            "fillbiome_changes_biome_detected_by_execute_if_biome_wire",
            "clear_command_counts_and_removes_matching_items_wire",
            "enchant_command_applies_sharpness_to_held_sword_wire",
            "experience_query_levels_and_points_store_score_wire",
            "execute_if_blocks_all_and_masked_comparison_wire",
            "execute_positioned_and_align_xyz_wire",
            "execute_store_success_score_captures_1_and_0_wire",
            "selector_sort_nearest_and_furthest_limit_1_wire",
            "execute_on_vehicle_and_passengers_roundtrip_wire",
            "scoreboard_players_reset_clears_score_wire",
            "blast_furnace_accepts_raw_iron_rejects_beef_wire",
            "smoker_accepts_beef_rejects_raw_iron_wire",
            "shulker_box_dispenser_places_shulker_box_block_wire",
            "jukebox_comparator_signal_for_music_disc_wire",
            "loot_insert_populates_chest_from_loot_table_wire",
            "item_replace_block_from_block_copies_slot_wire",
            "execute_as_at_self_position_and_rotation_wire",
            "execute_anchored_eyes_vs_feet_offset_wire",
            "execute_facing_entity_and_block_wire",
            "execute_rotated_as_entity_wire",
            "execute_positioned_as_entity_wire",
            "execute_if_score_lt_le_eq_ge_gt_operators_wire",
            "execute_store_result_storage_byte_short_int_double_wire",
            "execute_store_result_entity_nbt_scale_wire",
            "execute_store_result_bossbar_value_and_max_wire",
            "data_modify_storage_set_append_prepend_insert_merge_wire",
            "data_remove_storage_key_and_list_index_wire",
            "data_modify_from_entity_to_storage_wire",
            "data_modify_string_substring_wire",
            "scoreboard_operation_add_sub_mul_div_mod_min_max_swap_wire",
            "scoreboard_negative_modulo_and_div_by_zero_wire",
            "selector_scores_range_and_negated_tag_wire",
            "selector_dx_dy_dz_bounding_box_wire",
            "selector_gamemode_and_negated_gamemode_wire",
            "selector_level_range_after_xp_set_wire",
            "selector_x_rotation_and_y_rotation_filter_wire",
            "selector_sort_arbitrary_and_random_limit_wire",
            "execute_on_attacker_and_target_and_owner_wire",
            "execute_summon_binds_self_to_new_entity_wire",
            "return_command_inside_execute_store_result_wire",
            "tag_list_add_remove_and_selector_multiple_tags_wire",
            "damage_type_bypasses_armor_magic_vs_mob_attack_wire",
            "damage_type_bypasses_armor_starve_and_drown_wire",
            "damage_type_bypasses_armor_sonic_boom_wire",
            "damage_type_bypasses_armor_freeze_and_wither_wire",
            "damage_type_bypasses_armor_fall_and_fly_into_wall_wire",
            "damage_type_out_of_world_bypasses_resistance_5_wire",
            "damage_type_generic_kill_bypasses_creative_and_invuln_wire",
            "damage_type_cactus_and_sweet_berry_bush_mitigated_by_armor_wire",
            "damage_type_thorns_and_lightning_bolt_mitigated_by_armor_wire",
            "damage_type_explosion_reduced_by_blast_protection_wire",
            "damage_type_in_fire_reduced_by_fire_protection_wire",
            "damage_type_arrow_reduced_by_projectile_protection_wire",
            "damage_type_fall_reduced_by_feather_falling_wire",
            "damage_type_all_reduced_by_generic_protection_wire",
            "armor_toughness_reduces_high_damage_more_than_diamond_vs_iron_wire",
            "witch_85_percent_resistant_to_magic_damage_wire",
            "mob_invulnerable_tag_blocks_normal_damage_allows_out_of_world_wire",
            "instant_health_heals_living_damages_undead_wire",
            "instant_damage_hurts_living_heals_undead_wire",
            "poison_effect_cannot_kill_leaves_1hp_wire",
            "wither_effect_can_kill_mob_wire",
            "regeneration_effect_heals_damaged_mob_wire",
            "health_boost_effect_increases_max_health_wire",
            "fire_resistance_negates_lava_and_in_fire_damage_wire",
            "turtle_helmet_or_water_breathing_prevents_drowning_wire",
            "undead_zombie_skeleton_immune_to_poison_and_regen_wire",
            "spider_and_cave_spider_immune_to_poison_wire",
            "snow_golem_immune_to_freeze_damage_wire",
            "enderman_takes_damage_in_water_wire",
            "strider_fire_immune_to_lava_damage_wire",
            "nether_mobs_zombified_piglin_ghast_magma_cube_fire_immune_wire",
            "chicken_cat_blaze_ghast_phantom_bee_fall_immune_wire",
            "drowned_guardian_axolotl_squid_water_breathing_wire",
            "skeleton_in_powder_snow_converts_to_stray_wire",
            "piglin_in_overworld_zombifies_to_zombified_piglin_wire",
            "hoglin_in_overworld_zombifies_to_zoglin_wire",
            "zombie_underwater_converts_to_drowned_wire",
            "husk_underwater_converts_to_zombie_wire",
            "attribute_base_set_and_get_max_health_wire",
            "attribute_modifier_add_and_remove_add_value_wire",
            "attribute_modifier_add_multiplied_base_and_total_wire",
            "entity_scale_attribute_persists_wire",
            "mob_persistence_required_and_silent_and_glowing_nbt_wire",
            "baby_mob_isbaby_and_age_negative_nbt_wire",
            "sheep_color_and_sheared_nbt_roundtrip_wire",
            "villager_profession_and_level_nbt_roundtrip_wire",
            "armor_stand_immune_to_mob_attack_killed_by_arrow_and_out_of_world_wire",
            "iron_golem_and_warden_high_knockback_resistance_wire",
            "slime_size_sets_max_health_squared_wire",
            "wither_boss_immune_to_wither_and_undead_healed_by_harming_wire",
            "observer_emits_pulse_on_block_place_and_break_wire",
            "observer_chain_propagates_pulse_wire",
            "sticky_piston_extends_and_retracts_stone_block_wire",
            "regular_piston_extends_and_leaves_stone_block_behind_wire",
            "piston_cannot_push_obsidian_or_bedrock_wire",
            "piston_cannot_push_block_entity_chest_or_furnace_wire",
            "piston_breaks_torch_and_flower_when_pushing_wire",
            "slime_block_pulls_adjacent_block_with_sticky_piston_wire",
            "honey_block_does_not_stick_to_slime_block_wire",
            "glazed_terracotta_pushed_but_not_pulled_by_sticky_piston_wire",
            "comparator_subtract_mode_computes_rear_minus_side_wire",
            "comparator_compare_mode_blocks_when_side_exceeds_rear_wire",
            "comparator_reads_furnace_and_hopper_and_dispenser_fill_wire",
            "comparator_reads_lectern_page_signal_wire",
            "comparator_reads_chiseled_bookshelf_last_slot_wire",
            "comparator_reads_end_portal_frame_eye_signal_15_wire",
            "comparator_reads_bee_nest_honey_level_wire",
            "comparator_reads_decorated_pot_fill_signal_wire",
            "redstone_wire_signal_decays_by_1_per_block_to_0_wire",
            "redstone_repeater_delay_1_vs_4_and_diode_direction_wire",
            "powered_rail_propagates_power_up_to_8_blocks_wire",
            "activator_rail_and_detector_rail_redstone_state_wire",
            "note_block_powered_state_and_instrument_below_wire",
            "dispenser_places_water_bucket_and_picks_up_water_wire",
            "dropper_transfers_item_into_facing_chest_wire",
            "sand_and_red_sand_fall_onto_solid_floor_wire",
            "concrete_powder_falls_into_water_and_solidifies_wire",
            "anvil_falls_and_lands_on_floor_wire",
            "falling_sand_breaks_into_item_on_torch_wire",
            "scaffolding_distance_0_to_6_survives_and_7_breaks_wire",
            "water_flows_7_blocks_horizontally_on_flat_floor_wire",
            "infinite_water_source_2x2_and_1x3_reforms_source_wire",
            "water_washes_away_torch_and_redstone_wire_not_sign_wire",
            "lava_flowing_into_water_creates_stone_or_cobblestone_wire",
            "water_flowing_into_lava_source_creates_obsidian_wire",
            "lava_over_soul_soil_next_to_blue_ice_creates_basalt_wire",
            "wet_sponge_does_not_absorb_water_in_overworld_wire",
            "wet_sponge_dries_instantly_in_nether_wire",
            "concrete_powder_adjacent_to_water_solidifies_all_colors_wire",
            "campfire_extinguished_by_water_bucket_or_splash_wire",
            "farmland_hydrates_within_4_blocks_of_water_wire",
            "torch_breaks_when_supporting_block_removed_wire",
            "ladder_and_wall_sign_break_when_wall_removed_wire",
            "rail_breaks_when_block_below_removed_wire",
            "carpet_and_pressure_plate_break_when_floor_removed_wire",
            "door_upper_half_breaks_when_lower_removed_wire",
            "bed_foot_breaks_when_head_removed_wire",
            "double_plant_upper_breaks_when_lower_removed_wire",
            "pointed_dripstone_breaks_when_anchor_removed_wire",
            "snow_layer_breaks_when_floor_removed_wire",
            "hopper_pulls_from_chest_above_and_pushes_to_side_chest_wire",
            "hopper_respects_stack_limit_and_merges_partial_stacks_wire",
            "hopper_feeds_furnace_top_input_and_side_fuel_wire",
            "hopper_extracts_only_furnace_output_slot_2_wire",
            "furnace_smelts_iron_ore_with_coal_into_iron_ingot_wire",
            "furnace_keeps_empty_bucket_when_fueled_by_lava_bucket_wire",
            "brewing_stand_brews_nether_wart_into_awkward_potion_wire",
            "composter_fills_levels_0_to_7_and_matures_to_8_wire",
            "item_replace_entity_armor_and_hand_slots_wire",
            "item_replace_block_chest_slot_with_count_wire",
            "item_replace_entity_from_block_and_block_from_entity_wire",
            "item_replace_with_custom_components_and_enchantments_wire",
            "clear_command_max_count_0_counts_without_removing_wire",
            "clear_command_removes_exact_max_count_partial_wire",
            "give_command_stacks_items_and_reports_count_wire",
            "loot_give_populates_player_inventory_from_table_wire",
            "loot_replace_block_populates_chest_slots_wire",
            "loot_spawn_drops_item_entities_in_world_wire",
            "chest_nbt_merge_and_read_slot_id_and_count_wire",
            "barrel_and_shulker_box_nbt_items_persistence_wire",
            "crafter_redstone_pulse_crafts_planks_from_oak_log_wire",
            "dispenser_fires_arrow_entity_when_powered_wire",
            "dispenser_ignites_tnt_entity_when_powered_wire",
            "dispenser_bonemeals_crop_or_grass_in_front_wire",
            "dispenser_shears_sheep_in_front_when_powered_wire",
            "fill_replace_filter_only_replaces_matching_blocks_wire",
            "fill_keep_only_fills_air_blocks_wire",
            "fill_hollow_creates_air_interior_and_solid_shell_wire",
            "fill_outline_leaves_interior_untouched_wire",
            "fill_destroy_drops_items_and_replaces_blocks_wire",
            "clone_replace_copies_blocks_and_block_entities_wire",
            "clone_masked_skips_air_blocks_wire",
            "clone_filtered_copies_only_matching_block_wire",
            "clone_move_clears_source_region_after_copy_wire",
            "setblock_keep_refuses_non_air_and_succeeds_on_air_wire",
            "setblock_destroy_replaces_and_drops_item_wire",
            "setblock_preserves_exact_block_state_properties_wire",
            "gamerule_do_daylight_cycle_false_freezes_time_wire",
            "gamerule_do_mob_spawning_toggle_and_query_wire",
            "gamerule_do_tile_drops_false_suppresses_block_drops_wire",
            "gamerule_keep_inventory_true_vs_false_query_wire",
            "gamerule_fall_damage_false_negates_player_fall_wire",
            "gamerule_fire_damage_and_drowning_damage_false_wire",
            "gamerule_random_tick_speed_set_and_query_wire",
            "worldborder_center_damage_warning_and_size_get_wire",
            "time_set_add_and_query_daytime_gametime_day_wire",
            "weather_clear_rain_thunder_transitions_wire",
            "difficulty_peaceful_removes_hostile_mobs_keeps_passive_wire",
            "setworldspawn_and_spawnpoint_command_success_wire",
            "fillbiome_overwrites_multiple_biomes_and_queries_accurately_wire",
            "team_add_remove_empty_list_and_member_count_wire",
            "team_modify_friendly_fire_and_color_and_prefix_wire",
            "team_friendly_fire_false_blocks_teammate_pvp_or_policy_wire",
            "bossbar_add_set_color_style_visible_max_value_remove_wire",
            "bossbar_players_and_list_count_wire",
            "trigger_objective_enable_add_set_and_auto_relock_wire",
            "effect_give_infinite_duration_and_clear_specific_vs_all_wire",
            "effect_amplifier_override_stronger_vs_weaker_wire",
            "xp_add_points_levels_up_and_set_points_levels_wire",
            "enchant_rejects_incompatible_enchantments_on_item_wire",
            "enchant_rejects_level_above_max_level_wire",
            "tp_relative_and_local_caret_coordinates_wire",
            "tp_with_facing_coordinates_and_facing_entity_wire",
            "tp_entity_to_entity_preserves_target_position_wire",
            "ride_mount_chain_and_dismount_updates_passengers_nbt_wire",
            "execute_in_nether_and_end_and_overworld_block_ops_wire",
            "kill_selector_count_stored_to_score_wire",
            "summon_with_passengers_spawns_stacked_rider_wire",
            "summon_with_custom_name_and_hand_items_and_armor_items_wire",
            "damage_by_entity_sets_last_attacker_for_execute_on_attacker_wire",
            "damage_at_position_applies_knockback_away_from_origin_wire",
            "spreadplayers_under_respects_ceiling_height_wire",
            "scoreboard_objectives_modify_displayname_and_setdisplay_wire",
            "scoreboard_players_add_remove_set_and_reset_all_wire",
            "data_merge_block_updates_sign_or_chest_nbt_wire",
            "w92_data_modify_entity_set_value",
            "w92_data_remove_entity_custom_name",
            "w92_data_remove_block_lock",
            "w92_data_get_scale_frac_neg",
            "w92_exec_if_data_storage_filter",
            "w92_store_success_setblock_keep",
            "w92_store_result_fill_count",
            "w92_store_result_clone_count",
            "w92_store_success_tag_add_dup",
            "w92_store_result_clear_zero_count",
            "w92_store_result_random_roll",
            "w92_store_return_run_and_fail",
            "w92_exec_if_loaded_check",
            "w92_exec_align_xyz_floor",
            "w92_exec_rotated_local_caret",
            "w92_selector_negated_nbt",
            "w92_selector_distance_range",
            "w92_selector_negative_score_bound",
            "w92_selector_negated_type",
            "w92_scoreboard_reset_wildcard",
            "w92_store_result_storage_float_scale",
            "w92_data_modify_storage_merge",
            "w92_store_success_advancement",
            "w92_store_success_recipe",
            "w92_data_modify_list_prepend_insert",
            "w92_axolotl_variant_blue",
            "w92_cat_variant_collar",
            "w92_frog_variant_cold",
            "w92_wolf_variant_collar_sitting",
            "w92_horse_variant_tame",
            "w92_llama_variant_strength_chest",
            "w92_parrot_variant_sitting",
            "w92_rabbit_killer_type99",
            "w92_fox_snow_sleeping",
            "w92_panda_genes",
            "w92_mooshroom_brown",
            "w92_creeper_powered_fuse_radius",
            "w92_bee_nectar_stung",
            "w92_iron_golem_player_created",
            "w92_snow_golem_no_pumpkin",
            "w92_phantom_size_nbt",
            "w92_goat_screaming_horns",
            "w92_121_mobs_max_health",
            "w92_boat_type_cherry",
            "w92_item_frame_nbt_flags",
            "w92_armor_stand_boolean_flags",
            "w92_area_effect_cloud_nbt",
            "w92_minecart_variants_nbt",
            "w92_no_gravity_mob_hovers",
            "w92_villager_data_xp",
            "w92_resistance_exact_reduction",
            "w92_damage_in_wall_bypasses_armor",
            "w92_damage_cramming_bypasses_armor",
            "w92_damage_on_fire_hot_floor_immune",
            "w92_damage_stalagmite_dragon_magic",
            "w92_damage_border_mace_anvil",
            "w92_121_status_effects_mob",
            "w92_121_omen_effects_player",
            "w92_enchant_mace_density_breach_wind",
            "w92_enchant_fortune_vs_silk_touch",
            "w92_enchant_infinity_vs_mending",
            "w92_enchant_depth_vs_frost_walker",
            "w92_enchant_multishot_vs_piercing",
            "w92_enchant_riptide_vs_loyalty",
            "w92_enchant_prot_vs_fire_prot",
            "w92_enchant_incompatible_item_rejected",
            "w92_absorption_plus_resistance",
            "w92_tiny_slime_no_split",
            "w92_snow_golem_water_damage",
            "w92_warden_500hp_fire_immune",
            "w92_shulker_closed_armor",
            "w92_effect_clear_specific_vs_all",
            "w92_attribute_armor_damage_reduction",
            "w92_polar_bear_freeze_immune",
            "w92_enchant_rejects_above_max_level",
            "w92_comparator_end_portal_frame_eye",
            "w92_comparator_beehive_honey5",
            "w92_comparator_crafter_disabled4",
            "w92_comparator_hopper_1item",
            "w92_comparator_dispenser_1stack",
            "w92_comparator_furnace_1stack",
            "w92_comparator_brewing_stand_1item",
            "w92_comparator_through_solid_block",
            "w92_comparator_decorated_pot_full",
            "w92_redstone_wire_linear_decay",
            "w92_repeater_delay4_restores_15",
            "w92_daylight_detector_inverted_midnight",
            "w92_copper_bulb_toggles_and_latches",
            "w92_lever_powers_redstone_lamp",
            "w92_redstone_wall_torch_inverts",
            "w92_piston_pushes_redstone_block_to_lamp",
            "w92_piston_pushes_observer_pulses_bulb",
            "w92_piston_cannot_push_extended_piston",
            "w92_tnt_redstone_ignition",
            "w92_oak_door_redstone_open",
            "w92_powered_rail_propagation",
            "w92_stone_plate_ignores_item",
            "w92_oak_plate_triggered_by_item",
            "w92_heavy_plate_power_1_mob",
            "w92_comparator_compare_mode_gate",
            "w92_falling_red_sand_lands",
            "w92_falling_anvil_lands",
            "w92_falling_dragon_egg_lands",
            "w92_falling_sand_breaks_on_torch",
            "w92_falling_sand_breaks_on_slab",
            "w92_torch_support_loss",
            "w92_wall_torch_support_loss",
            "w92_lever_support_loss",
            "w92_button_support_loss",
            "w92_rail_support_loss",
            "w92_carpet_support_loss",
            "w92_snow_layer_support_loss",
            "w92_flower_support_loss",
            "w92_wall_sign_support_loss",
            "w92_bamboo_support_loss",
            "w92_scaffolding_distance_breaks",
            "w92_water_lava_source_obsidian",
            "w92_water_flowing_lava_cobblestone",
            "w92_lava_soul_soil_blue_ice_basalt",
            "w92_waterlogged_blocks_preserve",
            "w92_water_washes_torch_and_wire",
            "w92_sponge_absorbs_water",
            "w92_soul_fire_persists_on_soul_soil",
            "w92_campfire_extinguishes_water",
            "w92_pointed_dripstone_support_loss",
            "w92_hopper_pulls_from_barrel",
            "w92_hopper_pulls_from_shulker_box",
            "w92_hopper_pulls_from_trapped_chest",
            "w92_hopper_pulls_from_dropper",
            "w92_hopper_pushes_into_composter",
            "w92_hopper_extracts_bone_meal_composter",
            "w92_hopper_minecart_pulls_through_stone",
            "w92_furnace_smelts_cobblestone",
            "w92_furnace_smelts_sand_to_glass",
            "w92_furnace_smelts_raw_gold",
            "w92_furnace_smelts_oak_log_charcoal",
            "w92_blast_furnace_raw_copper",
            "w92_smoker_cooks_beef",
            "w92_brewing_sugar_swiftness",
            "w92_brewing_weakness_from_water",
            "w92_brewing_redstone_long_swiftness",
            "w92_brewing_glowstone_strong_swiftness",
            "w92_brewing_gunpowder_splash",
            "w92_crafter_crafts_sticks_into_chest",
            "w92_crafter_crafts_iron_block",
            "w92_dispenser_lava_bucket_places",
            "w92_dispenser_powder_snow_bucket",
            "w92_dispenser_flint_lights_campfire",
            "w92_dispenser_pig_spawn_egg",
            "w92_dropper_drops_item_into_air",
            "w92_fill_replace_blockstate_filter",
            "w92_clone_masked_move",
            "w92_clone_filtered_force",
            "w92_clone_preserves_container_nbt",
            "w92_setblock_destroy_no_tile_drops",
            "w92_gamerule_fire_weather_toggle",
            "w92_gamerule_mobloot_entitydrops",
            "w92_gamerule_regen_death_debug",
            "w92_gamerule_cramming_chain_int",
            "w92_gamerule_insomnia_respawn_freeze",
            "w92_gamerule_sleep_pct_snow_height",
            "w92_gamerule_fluid_source_conversion",
            "w92_gamerule_spawn_chunk_radius_clamp",
            "w92_worldborder_add_and_get",
            "w92_worldborder_damage_warning",
            "w92_forceload_rect_query_remove_all",
            "w92_fillbiome_replace_filter",
            "w92_fillbiome_replace_no_match_keeps",
            "w92_fill_outline_preserves_interior",
            "w92_fill_hollow_clears_interior",
            "w92_fill_keep_only_replaces_air",
            "w92_exec_if_blocks_all_and_masked",
            "w92_time_query_daytime_gametime",
            "w92_gamerule_121_portal_projectile",
            "w92_setworldspawn_succeeds",
            "w92_item_replace_enderchest_slot",
            "w92_item_replace_offhand_and_armor",
            "w92_item_components_damage_unbreakable",
            "w92_clear_with_item_tag_planks",
            "w92_clear_component_predicate",
            "w92_give_max_stack_size_split",
            "w92_team_modify_all_options",
            "w92_team_modify_display_prefix_suffix",
            "w92_team_join_selector_and_empty",
            "w92_bossbar_set_and_get_all",
            "w92_bossbar_players_count",
            "w92_scoreboard_modify_rendertype_hearts",
            "w92_scoreboard_negative_div_mod",
            "w92_scoreboard_op_swap_min_max",
            "w92_xp_negative_levels_and_query",
            "w92_xp_negative_clamps_zero",
            "w92_spreadplayers_respect_teams",
            "w92_ride_rejects_self_mount",
            "w92_ride_rejects_mount_cycle",
            "w92_ride_dismount_success_codes",
            "w92_item_copy_entity_to_block",
            "w92_trigger_enable_add_and_relock",
            "w92_tp_facing_coords",
            "w92_attribute_modifier_add_get_remove",
            "w92_data_modify_storage_string_slice",
            "w117_mob_spawn_breeze",
            "w117_mob_spawn_bogged",
            "w117_mob_spawn_camel",
            "w117_mob_spawn_sniffer",
            "w117_mob_spawn_allay",
            "w117_mob_spawn_tadpole",
            "w117_mob_spawn_frog",
            "w117_mob_spawn_warden",
            "w117_mob_spawn_goat",
            "w117_mob_spawn_glow_squid",
            "w117_mob_spawn_strider",
            "w117_mob_spawn_zoglin",
            "w117_mob_spawn_piglin_brute",
            "w117_mob_spawn_hoglin",
            "w117_mob_spawn_trader_llama",
            "w117_mob_spawn_wandering_trader",
            "w117_mob_spawn_ravager",
            "w117_mob_spawn_pillager",
            "w117_mob_spawn_vindicator",
            "w117_mob_spawn_evoker",
            "w117_mob_spawn_vex",
            "w117_mob_spawn_phantom",
            "w117_mob_spawn_dolphin",
            "w117_mob_spawn_pufferfish",
            "w117_mob_spawn_tropical_fish",
            "w117_entity_block_display",
            "w117_entity_item_display",
            "w117_entity_text_display",
            "w117_entity_interaction",
            "w117_entity_marker",
            "w117_entity_area_effect_cloud",
            "w117_entity_armor_stand_flags",
            "w117_entity_armor_stand_marker",
            "w117_entity_item_frame",
            "w117_entity_glow_item_frame",
            "w117_entity_end_crystal",
            "w117_entity_tnt_fuse",
            "w117_entity_falling_block_nbt",
            "w117_entity_minecart_chest",
            "w117_entity_minecart_hopper",
            "w117_entity_minecart_furnace",
            "w117_entity_minecart_tnt",
            "w117_entity_boat_variant",
            "w117_entity_chest_boat",
            "w117_entity_item_pickup_delay",
            "w117_entity_arrow_nbt",
            "w117_entity_spectral_arrow",
            "w117_entity_trident",
            "w117_entity_xp_orb",
            "w117_entity_ominous_item_spawner",
            "w117_exec_summon_and_tag",
            "w117_exec_on_vehicle",
            "w117_exec_on_passengers",
            "w117_exec_on_attacker",
            "w117_exec_align_xyz",
            "w117_exec_positioned_as",
            "w117_exec_rotated_caret",
            "w117_exec_rotated_90_caret",
            "w117_exec_facing_pos",
            "w117_exec_store_result_storage",
            "w117_exec_store_result_storage_scale",
            "w117_exec_store_result_bossbar_value",
            "w117_exec_store_result_bossbar_max",
            "w117_exec_store_result_entity_nbt",
            "w117_exec_store_result_block_nbt",
            "w117_exec_if_loaded",
            "w117_exec_if_dimension_overworld",
            "w117_exec_if_score_comparisons",
            "w117_exec_if_score_ranges",
            "w117_exec_if_blocks_all_and_masked",
            "w117_exec_store_count_entities",
            "w117_exec_as_multiple_fanout",
            "w117_exec_if_unset_score_false",
            "w117_exec_chained_at_positioned",
            "w117_exec_if_unless_data_storage",
            "w117_data_storage_append_prepend",
            "w117_data_storage_insert_index",
            "w117_data_storage_insert_negative",
            "w117_data_storage_remove_list_elem",
            "w117_data_storage_remove_neg_index",
            "w117_data_storage_merge_nested",
            "w117_data_storage_copy_from_storage",
            "w117_data_string_substring_full",
            "w117_data_string_substring_start_only",
            "w117_data_string_substring_negative",
            "w117_data_get_scale_positive",
            "w117_data_get_scale_negative",
            "w117_data_get_list_length",
            "w117_data_get_string_length",
            "w117_data_get_compound_size",
            "w117_data_modify_from_entity",
            "w117_data_modify_from_block",
            "w117_data_modify_noop_returns_fail",
            "w117_data_remove_missing_returns_fail",
            "w117_data_entity_list_filter_match",
            "w117_data_block_barrel_lock",
            "w117_data_block_hopper_transfer_cooldown",
            "w117_data_entity_custom_name_visible",
            "w117_data_entity_persistence_canpickup",
            "w117_data_entity_glowing_nogravity",
            "w117_sb_op_add_sub_mul",
            "w117_sb_op_floor_div_neg",
            "w117_sb_op_floor_mod_neg",
            "w117_sb_op_div_zero_fails",
            "w117_sb_op_mod_zero_fails",
            "w117_sb_op_min_max_swap",
            "w117_sb_op_assign",
            "w117_sb_add_remove_negative",
            "w117_sb_int32_boundaries",
            "w117_sb_reset_single_holder_all_objs",
            "w117_sb_reset_single_obj",
            "w117_sb_duplicate_obj_fails",
            "w117_sb_remove_missing_obj_fails",
            "w117_sb_modify_rendertype_hearts",
            "w117_sb_modify_displayname",
            "w117_sb_setdisplay_clear",
            "w117_sb_setdisplay_same_fails",
            "w117_sb_trigger_enable_add_set",
            "w117_sb_trigger_bare_adds_one",
            "w117_sb_enable_non_trigger_fails",
            "w117_sb_get_missing_score_fails",
            "w117_sb_add_initializes_from_zero",
            "w117_sb_remove_initializes_from_zero",
            "w117_sb_fake_holder_prefixes",
            "w117_sb_display_name_override",
            "w117_item_comp_custom_name",
            "w117_item_comp_item_name",
            "w117_item_comp_lore",
            "w117_item_comp_rarity_epic",
            "w117_item_comp_unbreakable",
            "w117_item_comp_damage_max_damage",
            "w117_item_comp_custom_model_data",
            "w117_item_comp_glint_override",
            "w117_item_comp_fire_resistant",
            "w117_item_comp_repair_cost",
            "w117_item_comp_dyed_color",
            "w117_item_comp_enchantments",
            "w117_item_comp_stored_enchantments",
            "w117_item_comp_potion_contents",
            "w117_item_comp_custom_data_nested",
            "w117_clear_max_count_zero_query",
            "w117_clear_partial_count",
            "w117_clear_missing_item_fails",
            "w117_clear_tag_predicate_planks",
            "w117_item_replace_hotbar_and_inv",
            "w117_item_replace_enderchest",
            "w117_item_replace_block_to_block",
            "w117_item_replace_entity_from_block",
            "w117_item_replace_armor_all_four",
            "w117_item_replace_mob_weapon_offhand",
            "w117_attr_base_set_get_max_health",
            "w117_attr_mod_add_value",
            "w117_attr_mod_add_multiplied_base",
            "w117_attr_mod_add_multiplied_total",
            "w117_attr_mod_stacking_order",
            "w117_attr_mod_duplicate_id_fails",
            "w117_attr_mod_remove_restores",
            "w117_attr_mod_remove_missing_fails",
            "w117_attr_mod_value_get",
            "w117_attr_get_with_scale",
            "w117_attr_scale_121",
            "w117_attr_step_height_121",
            "w117_attr_gravity_121",
            "w117_attr_safe_fall_distance_121",
            "w117_attr_fall_damage_multiplier_121",
            "w117_attr_jump_strength_121",
            "w117_attr_knockback_resistance",
            "w117_attr_burning_time_121",
            "w117_attr_oxygen_bonus_121",
            "w117_attr_player_block_reach_121",
            "w117_attr_player_entity_reach_121",
            "w117_attr_player_block_break_speed_121",
            "w117_attr_player_sneaking_speed_121",
            "w117_attr_armor_clamp_max_30",
            "w117_attr_unsupported_entity_fails",
            "w117_dmg_resistance_level_1",
            "w117_dmg_resistance_level_3",
            "w117_dmg_resistance_level_5_immune",
            "w117_dmg_resistance_bypassed_by_starve",
            "w117_dmg_resistance_bypassed_by_out_of_world",
            "w117_dmg_invulnerable_blocks_mob_attack",
            "w117_dmg_invulnerable_killed_by_generic_kill",
            "w117_dmg_fire_resistance_blocks_lava",
            "w117_dmg_fire_resistance_blocks_hot_floor",
            "w117_dmg_blaze_immune_to_on_fire",
            "w117_dmg_zombified_piglin_immune_to_lava",
            "w117_dmg_magma_cube_immune_to_fire",
            "w117_dmg_absorption_absorbs_first",
            "w117_dmg_absorption_spillover_to_hp",
            "w117_dmg_sonic_boom_bypasses_armor",
            "w117_dmg_magic_bypasses_armor",
            "w117_dmg_wither_bypasses_armor",
            "w117_dmg_drown_bypasses_armor",
            "w117_dmg_freeze_bypasses_armor",
            "w117_dmg_fall_bypasses_armor",
            "w117_dmg_cactus_mitigated_by_armor",
            "w117_dmg_arrow_mitigated_by_armor",
            "w117_dmg_explosion_mitigated_by_armor",
            "w117_dmg_protection_reduces_magic",
            "w117_dmg_iron_golem_immune_to_fall",
            "w117_eff_give_infinite_duration",
            "w117_eff_clear_specific_keeps_other",
            "w117_eff_clear_all",
            "w117_eff_clear_empty_fails",
            "w117_eff_instant_health_heals_living",
            "w117_eff_instant_health_hurts_undead",
            "w117_eff_instant_damage_heals_undead",
            "w117_eff_instant_damage_hurts_living",
            "w117_eff_spider_immune_poison",
            "w117_eff_cave_spider_immune_poison",
            "w117_eff_wither_skeleton_immune_wither",
            "w117_eff_undead_immune_poison",
            "w117_eff_undead_immune_regeneration",
            "w117_eff_121_infested",
            "w117_eff_121_oozing",
            "w117_eff_121_weaving",
            "w117_eff_121_wind_charged",
            "w117_eff_121_raid_omen_trial_omen",
            "w117_eff_health_boost_increases_max_hp",
            "w117_eff_health_boost_clear_clamps_hp",
            "w117_eff_absorption_clear_zeroes_amount",
            "w117_eff_poison_stops_at_1hp",
            "w117_eff_wither_kills_mob",
            "w117_eff_regeneration_heals_mob",
            "w117_eff_speed_modifies_movement_speed",
            "w117_team_add_join_empty_remove",
            "w117_team_duplicate_add_fails",
            "w117_team_modify_all_options",
            "w117_team_modify_prefix_suffix",
            "w117_team_leave_when_not_in_team",
            "w117_bossbar_add_duplicate_fails",
            "w117_bossbar_set_color_style_visible",
            "w117_bossbar_set_same_value_fails",
            "w117_bossbar_players_count",
            "w117_xp_set_and_query_levels",
            "w117_xp_add_negative_levels",
            "w117_xp_add_points_levels_up",
            "w117_xp_set_points_above_bar_fails",
            "w117_tag_duplicate_add_fails",
            "w117_tag_missing_remove_fails",
            "w117_tag_list_count",
            "w117_ride_self_fails",
            "w117_ride_circular_fails",
            "w117_ride_mount_and_dismount_success",
            "w117_ride_stack_three_high",
            "w117_advancement_grant_revoke_cycle",
            "w117_recipe_give_take_cycle",
            "w117_gamemode_cycle_and_selector",
            "w117_return_value_and_fail",
            "w117_random_value_range",
            "w148_rs_wire_decay_4_steps",
            "w148_rs_repeater_boosts_to_15",
            "w148_rs_repeater_locked_holds_on",
            "w148_rs_torch_inverter_off",
            "w148_rs_torch_inverter_relights",
            "w148_rs_comp_compare_side_greater_zero",
            "w148_rs_comp_compare_side_gt_rear_blocks",
            "w148_rs_comp_subtract_15_minus_14",
            "w148_rs_comp_cauldron_water_levels",
            "w148_rs_comp_cauldron_lava_1",
            "w148_rs_comp_composter_level_6",
            "w148_rs_comp_cake_bites_2",
            "w148_rs_comp_beehive_honey_5",
            "w148_rs_comp_end_portal_frame_eye",
            "w148_rs_comp_respawn_anchor_charges_3",
            "w148_rs_comp_chest_empty_vs_1_item",
            "w148_rs_comp_chest_full_stack_unstackable",
            "w148_rs_comp_hopper_full_5_slots",
            "w148_rs_comp_chiseled_bookshelf_slot_3",
            "w148_rs_comp_crafter_disabled_4_slots",
            "w148_rs_lamp_on_and_off",
            "w148_rs_lamp_turns_off_after_delay",
            "w148_rs_observer_detects_block_place",
            "w148_rs_lever_powers_wire_15",
            "w148_rs_comp_reads_through_solid_block",
            "w148_piston_push_single_block",
            "w148_piston_push_up",
            "w148_piston_push_down",
            "w148_piston_push_north",
            "w148_piston_push_south",
            "w148_piston_push_west",
            "w148_piston_blocked_by_obsidian",
            "w148_piston_blocked_by_bedrock",
            "w148_piston_blocked_by_crying_obsidian",
            "w148_piston_blocked_by_reinforced_deepslate",
            "w148_piston_blocked_by_chest",
            "w148_piston_blocked_by_furnace",
            "w148_piston_blocked_by_anvil",
            "w148_piston_blocked_by_enchanting_table",
            "w148_piston_blocked_by_respawn_anchor",
            "w148_sticky_piston_pulls_block",
            "w148_sticky_piston_does_not_pull_glazed_terracotta",
            "w148_piston_slime_pushes_adjacent",
            "w148_piston_honey_pushes_adjacent",
            "w148_piston_slime_ignores_honey",
            "w148_piston_breaks_torch",
            "w148_piston_breaks_pumpkin",
            "w148_piston_breaks_cobweb",
            "w148_piston_push_limit_12_succeeds",
            "w148_piston_push_limit_13_blocked",
            "w148_copper_bulb_toggle_on_off",
            "w148_copper_bulb_second_pulse_turns_off",
            "w148_copper_bulb_comparator_15_when_lit",
            "w148_copper_bulb_waxed_oxidized_toggle",
            "w148_iron_door_opens_on_redstone",
            "w148_iron_trapdoor_opens_on_redstone",
            "w148_oak_trapdoor_opens_and_closes",
            "w148_fence_gate_opens_on_redstone",
            "w148_powered_rail_propagates_5_blocks",
            "w148_activator_rail_powers",
            "w148_dispenser_places_water_bucket",
            "w148_dispenser_picks_up_water_source",
            "w148_dispenser_places_lava_bucket",
            "w148_dispenser_lights_fire_with_flint",
            "w148_dispenser_ignites_tnt",
            "w148_dispenser_shoots_arrow",
            "w148_dropper_pushes_into_chest",
            "w148_dropper_drops_item_into_air",
            "w148_crafter_crafts_oak_planks",
            "w148_hopper_locked_by_redstone",
            "w148_note_block_powered_state",
            "w148_copper_door_opens_on_redstone",
            "w148_copper_trapdoor_opens_on_redstone",
            "w148_tnt_block_ignites_on_redstone",
            "w148_trapped_chest_comparator_empty",
            "w148_fluid_water_spreads_horizontally",
            "w148_fluid_infinite_water_source",
            "w148_fluid_water_hits_lava_source_obsidian",
            "w148_fluid_lava_falls_on_water_source_stone",
            "w148_fluid_lava_blue_ice_soul_soil_basalt",
            "w148_fluid_sponge_absorbs_water",
            "w148_fluid_bubble_column_soul_sand",
            "w148_fluid_bubble_column_magma",
            "w148_fluid_concrete_powder_solidifies_red",
            "w148_fluid_concrete_powder_falling_into_water",
            "w148_fluid_waterlogged_stairs_state",
            "w148_fluid_waterlogged_slab_state",
            "w148_fluid_waterlogged_chest_state",
            "w148_fluid_waterlogged_fence_state",
            "w148_fluid_waterlogged_lantern_state",
            "w148_fluid_waterlogged_leaves_state",
            "w148_fluid_water_breaks_torch",
            "w148_fluid_water_breaks_redstone_wire",
            "w148_fluid_water_breaks_carpet",
            "w148_fluid_water_breaks_flower",
            "w148_fluid_water_drains_when_source_removed",
            "w148_fluid_lava_spreads_in_overworld",
            "w148_fluid_water_downward_waterfall_level_8",
            "w148_fluid_waterlogged_iron_bars",
            "w148_fluid_waterlogged_chain",
            "w148_fall_sand_lands_on_floor",
            "w148_fall_red_sand_lands",
            "w148_fall_gravel_lands",
            "w148_fall_anvil_lands",
            "w148_fall_dragon_egg_lands",
            "w148_fall_sand_breaks_on_torch",
            "w148_fall_sand_breaks_on_bottom_slab",
            "w148_support_torch_breaks_when_base_removed",
            "w148_support_wall_torch_breaks_when_wall_removed",
            "w148_support_soul_torch_breaks",
            "w148_support_lantern_standing_breaks",
            "w148_support_lantern_hanging_breaks",
            "w148_support_lever_floor_breaks",
            "w148_support_button_wall_breaks",
            "w148_support_pressure_plate_breaks",
            "w148_support_rail_breaks",
            "w148_support_carpet_breaks",
            "w148_support_snow_layer_breaks",
            "w148_support_redstone_wire_breaks",
            "w148_support_repeater_breaks",
            "w148_support_comparator_breaks",
            "w148_support_cactus_breaks_next_to_solid",
            "w148_support_sugar_cane_breaks_without_water",
            "w148_support_door_upper_breaks_with_lower",
            "w148_support_flower_breaks_when_dirt_removed",
            "w148_cont_hopper_pull_from_chest",
            "w148_cont_hopper_push_into_barrel",
            "w148_cont_hopper_chain_3_blocks",
            "w148_cont_hopper_push_furnace_top_input",
            "w148_cont_hopper_push_furnace_side_fuel",
            "w148_cont_hopper_side_rejects_non_fuel_into_furnace",
            "w148_cont_hopper_extracts_furnace_output_only",
            "w148_cont_furnace_lights_up_when_smelting",
            "w148_cont_blast_furnace_rejects_food",
            "w148_cont_blast_furnace_smelts_raw_iron",
            "w148_cont_smoker_rejects_ore",
            "w148_cont_smoker_cooks_beef",
            "w148_cont_shulker_box_cannot_accept_shulker_via_hopper",
            "w148_cont_hopper_picks_up_dropped_item",
            "w148_cont_hopper_picks_up_through_soul_sand",
            "w148_cont_hopper_does_not_pick_through_full_stone",
            "w148_cont_brewing_stand_fuel_blaze_powder",
            "w148_cont_jukebox_has_record_nbt",
            "w148_cont_lectern_book_and_page",
            "w148_cont_decorated_pot_item_nbt",
            "w148_cont_spawner_delay_nbt",
            "w148_cont_command_block_command_nbt",
            "w148_cont_sign_front_text_nbt",
            "w148_cont_barrel_27_slots_replace",
            "w148_cont_dispenser_9_slots_replace",
            "w148_world_setblock_keep_preserves_existing",
            "w148_world_setblock_same_block_fails",
            "w148_world_setblock_destroy_replaces",
            "w148_world_fill_hollow",
            "w148_world_fill_outline_keeps_interior",
            "w148_world_fill_keep_only_fills_air",
            "w148_world_fill_replace_filter_block",
            "w148_world_fill_replace_tag_filter",
            "w148_world_fill_returns_changed_count",
            "w148_world_fill_zero_changed_fails",
            "w148_world_clone_replace_preserves_state",
            "w148_world_clone_masked_skips_air",
            "w148_world_clone_filtered_block",
            "w148_world_clone_move_clears_source",
            "w148_world_clone_force_overlapping",
            "w148_world_clone_normal_overlapping_fails",
            "w148_world_clone_preserves_chest_nbt",
            "w148_world_fillbiome_desert",
            "w148_world_fillbiome_replace_filter",
            "w148_state_slab_double",
            "w148_state_log_axis_x_z",
            "w148_state_candles_4_lit",
            "w148_state_sea_pickle_4",
            "w148_state_pink_petals_4",
            "w148_state_farmland_moisture_7",
            "w148_gr_bool_keepInventory",
            "w148_gr_bool_mobGriefing",
            "w148_gr_bool_doDaylightCycle",
            "w148_gr_bool_doWeatherCycle",
            "w148_gr_bool_doMobSpawning",
            "w148_gr_bool_doFireTick",
            "w148_gr_bool_fallDamage",
            "w148_gr_bool_fireDamage",
            "w148_gr_bool_drowningDamage",
            "w148_gr_bool_freezeDamage",
            "w148_gr_bool_naturalRegeneration",
            "w148_gr_bool_waterSourceConversion",
            "w148_gr_bool_lavaSourceConversion",
            "w148_gr_bool_doImmediateRespawn",
            "w148_gr_bool_projectilesCanBreakBlocks",
            "w148_gr_int_randomTickSpeed",
            "w148_gr_int_maxEntityCramming",
            "w148_gr_int_playersSleepingPercentage",
            "w148_gr_int_spawnChunkRadius_valid",
            "w148_gr_int_snowAccumulationHeight",
            "w148_worldborder_set_add_get",
            "w148_worldborder_damage_warning",
            "w148_time_set_add_query_daytime",
            "w148_weather_clear_rain_thunder",
            "w148_forceload_add_query_remove",
            "w148_mob_peaceful_despawns_hostiles",
            "w148_mob_sunlight_burns_zombie_day",
            "w148_mob_sunlight_helmet_protects_zombie",
            "w148_mob_husk_does_not_burn_in_sun",
            "w148_mob_slime_size_scales_health",
            "w148_mob_creeper_powered_nbt",
            "w148_mob_sheep_color_and_sheared",
            "w148_mob_wolf_collar_and_variant",
            "w148_mob_cat_variant_and_collar",
            "w148_mob_villager_profession_level",
            "w148_mob_axolotl_variant_blue",
            "w148_mob_fox_snow_type",
            "w148_mob_rabbit_killer_type_99",
            "w148_mob_panda_genes",
            "w148_mob_parrot_variant",
            "w148_mob_mooshroom_brown_type",
            "w148_mob_bee_has_nectar",
            "w148_mob_iron_golem_player_created",
            "w148_mob_snow_golem_no_pumpkin",
            "w148_mob_pig_saddle",
            "w148_mob_shulker_color",
            "w148_mob_horse_tame_variant",
            "w148_mob_baby_age_negative",
            "w148_mob_zombie_is_baby",
            "w148_mob_enderman_carried_block",
            "w148_sel_sort_nearest_vs_furthest",
            "w148_sel_distance_range_min_max",
            "w148_sel_box_dx_dy_dz",
            "w148_sel_multi_tag_and_negation",
            "w148_sel_negated_type_multiple",
            "w148_sel_scores_range",
            "w148_sel_nbt_negation",
            "w148_sel_name_match_and_neg",
            "w148_sel_team_any_vs_none",
            "w148_enchant_conflict_sharpness_smite",
            "w148_enchant_conflict_silk_touch_fortune",
            "w148_enchant_conflict_mending_infinity",
            "w148_enchant_conflict_protection_fire_protection",
            "w148_enchant_conflict_depth_strider_frost_walker",
            "w148_enchant_conflict_riptide_loyalty",
            "w148_enchant_wrong_item_type_fails",
            "w148_enchant_121_mace_density_breach_conflict",
            "w148_enchant_121_mace_wind_burst",
            "w148_tp_relative_coords",
            "w148_tp_entity_to_entity",
            "w148_kill_removes_invulnerable_mob",
            "w148_kill_returns_count",
            "w148_loot_insert_chest_diamond_ore",
            "w148_tick_rate_and_restore",
            "w148_spreadplayers_basic",
            "w179_bs_stairs_top_waterlogged",
            "w179_bs_slab_double",
            "w179_bs_trapdoor_open_top",
            "w179_bs_door_upper_right_open",
            "w179_bs_fence_gate_in_wall",
            "w179_bs_log_axis_x",
            "w179_bs_glazed_terracotta_facing",
            "w179_bs_barrel_facing_up_open",
            "w179_bs_campfire_unlit_signal",
            "w179_bs_respawn_anchor_charges_4",
            "w179_bs_end_portal_frame_eye",
            "w179_bs_beehive_honey_level_5",
            "w179_bs_composter_level_8",
            "w179_bs_water_cauldron_level_3",
            "w179_bs_powder_snow_cauldron_2",
            "w179_bs_sculk_shrieker_summon",
            "w179_bs_trial_spawner_ominous",
            "w179_bs_vault_ominous_active",
            "w179_bs_crafter_orientation",
            "w179_bs_copper_bulb_lit",
            "w179_bs_oxidized_copper_bulb",
            "w179_bs_chorus_flower_age_5",
            "w179_bs_candle_4_lit",
            "w179_bs_snow_layers_6",
            "w179_bs_heavy_core_waterlogged",
            "w179_comp_custom_name",
            "w179_comp_item_name",
            "w179_comp_lore",
            "w179_comp_unbreakable",
            "w179_comp_damage",
            "w179_comp_max_damage",
            "w179_comp_max_stack_size",
            "w179_comp_rarity_epic",
            "w179_comp_glint_override",
            "w179_comp_fire_resistant",
            "w179_comp_hide_tooltip",
            "w179_comp_food",
            "w179_comp_custom_model_data",
            "w179_comp_dyed_color",
            "w179_comp_stored_enchants",
            "w179_comp_potion_contents",
            "w179_comp_custom_data_nested",
            "w179_comp_attribute_modifiers",
            "w179_comp_enchantments",
            "w179_comp_can_place_on",
            "w179_comp_can_break",
            "w179_comp_repair_cost",
            "w179_comp_ominous_bottle_amp",
            "w179_comp_instrument_goat",
            "w179_comp_lock_on_shulker",
            "w179_exec_in_the_nether",
            "w179_exec_in_the_end",
            "w179_exec_in_overworld_unless",
            "w179_exec_anchored_eyes_vs_feet",
            "w179_exec_facing_entity",
            "w179_exec_if_blocks_all_match",
            "w179_exec_if_blocks_all_mismatch_air",
            "w179_exec_if_blocks_masked_ignores_src_air",
            "w179_exec_store_success_pass_vs_fail",
            "w179_exec_store_result_bossbar_scale",
            "w179_exec_on_controller_rider",
            "w179_exec_on_vehicle_nested",
            "w179_exec_as_at_self_chain",
            "w179_exec_rotated_as_entity",
            "w179_exec_positioned_rel_offset",
            "w179_exec_if_score_open_bounds",
            "w179_exec_unless_score_eq",
            "w179_exec_if_data_block_list_filter",
            "w179_exec_if_data_entity_nested",
            "w179_exec_if_data_storage_list_elem",
            "w179_exec_if_entity_count_result",
            "w179_exec_if_block_tag_planks",
            "w179_exec_if_block_tag_wool",
            "w179_exec_if_block_tag_buttons",
            "w179_exec_unless_entity_absent",
            "w179_data_list_append_prepend_insert",
            "w179_data_list_insert_negative",
            "w179_data_list_remove_first_and_last",
            "w179_data_get_list_index_and_neg",
            "w179_data_get_scale_ten",
            "w179_data_modify_from_storage",
            "w179_data_modify_merge_from_storage",
            "w179_data_modify_append_from_storage",
            "w179_data_modify_prepend_from_storage",
            "w179_data_overwrite_type_chain",
            "w179_data_string_start_only",
            "w179_data_string_neg_start_only",
            "w179_data_string_pos_start_neg_end",
            "w179_data_get_string_length",
            "w179_data_get_list_length",
            "w179_data_remove_nested_key",
            "w179_data_remove_missing_fails",
            "w179_data_block_chest_custom_name",
            "w179_data_block_furnace_times",
            "w179_data_entity_custom_name_visible",
            "w179_data_entity_silent_flag",
            "w179_data_entity_persistence_required",
            "w179_data_entity_left_handed",
            "w179_data_entity_can_pickup_loot",
            "w179_data_entity_fall_distance",
            "w179_sb_floor_div_negative",
            "w179_sb_floor_mod_negative",
            "w179_sb_op_swap",
            "w179_sb_op_min_max",
            "w179_sb_div_by_zero_fails",
            "w179_sb_add_remove_basic",
            "w179_sb_reset_single_objective",
            "w179_sb_reset_all_objectives",
            "w179_sb_trigger_enable_and_add",
            "w179_sb_trigger_set_and_relocks",
            "w179_sb_modify_displayname",
            "w179_sb_modify_rendertype_hearts",
            "w179_sb_setdisplay_sidebar_and_clear",
            "w179_sb_setdisplay_below_name_and_list",
            "w179_sb_setdisplay_team_color",
            "w179_sb_int_max_min",
            "w179_sb_duplicate_obj_fails",
            "w179_sb_crit_deathCount",
            "w179_sb_crit_playerKillCount",
            "w179_sb_crit_totalKillCount",
            "w179_sb_crit_health",
            "w179_sb_crit_xp",
            "w179_sb_crit_level",
            "w179_sb_crit_food",
            "w179_sb_crit_armor",
            "w179_team_add_with_display_name",
            "w179_team_duplicate_add_fails",
            "w179_team_remove_missing_fails",
            "w179_team_join_and_empty",
            "w179_team_empty_already_empty_fails",
            "w179_team_leave_removes_membership",
            "w179_team_join_moves_between_teams",
            "w179_team_join_multiple_count",
            "w179_team_list_members_count",
            "w179_team_mod_color_red",
            "w179_team_mod_color_gold",
            "w179_team_mod_color_aqua",
            "w179_team_mod_color_dark_purple",
            "w179_team_mod_friendly_fire_false",
            "w179_team_mod_see_invis_false",
            "w179_team_mod_nametag_never",
            "w179_team_mod_nametag_hide_other",
            "w179_team_mod_nametag_hide_own",
            "w179_team_mod_deathmsg_never",
            "w179_team_mod_collision_never",
            "w179_team_mod_collision_push_other",
            "w179_team_mod_collision_push_own",
            "w179_team_mod_prefix",
            "w179_team_mod_suffix",
            "w179_team_selector_negated",
            "w179_attr_scale",
            "w179_attr_step_height",
            "w179_attr_gravity",
            "w179_attr_safe_fall_distance",
            "w179_attr_fall_damage_multiplier",
            "w179_attr_jump_strength",
            "w179_attr_burning_time",
            "w179_attr_explosion_kb_resist",
            "w179_attr_movement_efficiency",
            "w179_attr_oxygen_bonus",
            "w179_attr_water_movement_eff",
            "w179_attr_knockback_resistance",
            "w179_attr_movement_speed",
            "w179_attr_follow_range",
            "w179_attr_max_absorption",
            "w179_attr_armor_toughness",
            "w179_attr_p_submerged_mining",
            "w179_attr_p_sneaking_speed",
            "w179_attr_p_mining_efficiency",
            "w179_attr_p_sweeping_ratio",
            "w179_attr_p_attack_damage",
            "w179_attr_p_attack_speed",
            "w179_attr_p_luck",
            "w179_attr_modifier_stacking_math",
            "w179_attr_modifier_value_get",
            "w179_dmg_type_in_fire",
            "w179_dmg_type_on_fire",
            "w179_dmg_type_lava",
            "w179_dmg_type_hot_floor",
            "w179_dmg_type_cramming",
            "w179_dmg_type_drown",
            "w179_dmg_type_starve",
            "w179_dmg_type_cactus",
            "w179_dmg_type_fall",
            "w179_dmg_type_fly_into_wall",
            "w179_dmg_type_out_of_world",
            "w179_dmg_type_generic",
            "w179_dmg_type_dragon_breath",
            "w179_dmg_type_sweet_berry_bush",
            "w179_dmg_type_freeze",
            "w179_dmg_type_stalagmite",
            "w179_dmg_type_falling_anvil",
            "w179_dmg_type_sting",
            "w179_dmg_type_thorns",
            "w179_dmg_type_explosion",
            "w179_dmg_resistance_1_reduces_20pct",
            "w179_dmg_resistance_5_blocks_all",
            "w179_dmg_fire_resistance_blocks_lava",
            "w179_dmg_out_of_world_bypasses_invuln",
            "w179_dmg_generic_kill_bypasses_invuln",
            "w179_eff_wind_charged",
            "w179_eff_weaving",
            "w179_eff_oozing",
            "w179_eff_infested",
            "w179_eff_raid_omen",
            "w179_eff_trial_omen",
            "w179_eff_bad_omen",
            "w179_eff_hero_of_the_village",
            "w179_eff_conduit_power",
            "w179_eff_dolphins_grace",
            "w179_eff_slow_falling",
            "w179_eff_levitation",
            "w179_eff_glowing",
            "w179_eff_luck",
            "w179_eff_unluck",
            "w179_eff_darkness",
            "w179_eff_blindness",
            "w179_eff_nausea",
            "w179_eff_night_vision",
            "w179_eff_invisibility",
            "w179_eff_water_breathing",
            "w179_eff_haste",
            "w179_eff_mining_fatigue",
            "w179_eff_saturation",
            "w179_eff_infinite_duration",
            "w179_bb_color_and_style",
            "w179_bb_visible_toggle_and_get",
            "w179_bb_players_set_and_count",
            "w179_bb_duplicate_add_fails",
            "w179_bb_remove_missing_fails",
            "w179_xp_set_and_add_negative_levels",
            "w179_xp_add_points_levels_up",
            "w179_xp_negative_clamps_to_zero",
            "w179_tag_add_duplicate_fails",
            "w179_tag_remove_missing_fails",
            "w179_item_copy_entity_from_block",
            "w179_item_copy_block_from_entity",
            "w179_item_copy_block_from_block",
            "w179_clear_dry_run_max_count_0",
            "w179_clear_partial_max_count_4",
            "w179_clear_item_tag_planks",
            "w179_give_splits_over_64",
            "w179_enchant_over_max_level_fails",
            "w179_enchant_unenchantable_item_fails",
            "w179_enchant_empty_hand_fails",
            "w179_enchant_bow_power_punch_flame",
            "w179_enchant_crossbow_multishot_piercing_conflict",
            "w179_enchant_trident_impaling_5",
            "w179_enchant_armor_soul_speed_boots",
            "w179_enchant_leggings_swift_sneak_3",
            "w210_rs_wire_decay_step",
            "w210_rs_repeater_boosts_to_15",
            "w210_rs_repeater_locks_powered_on",
            "w210_rs_repeater_locks_unpowered_off",
            "w210_rs_comp_subtract_nonzero",
            "w210_rs_comp_subtract_clamps_zero",
            "w210_rs_comp_compare_side_wins",
            "w210_rs_comp_compare_rear_wins",
            "w210_rs_lamp_turns_on_and_off",
            "w210_rs_copper_bulb_toggles_on_pulse",
            "w210_rs_copper_bulb_second_pulse_off",
            "w210_rs_comp_copper_bulb_lit_15",
            "w210_rs_comp_cauldron_level_2",
            "w210_rs_comp_lava_cauldron_3",
            "w210_rs_comp_composter_level_6",
            "w210_rs_comp_cake_full_14",
            "w210_rs_comp_cake_3_bites_8",
            "w210_rs_comp_beehive_honey_5",
            "w210_rs_comp_respawn_anchor_4",
            "w210_rs_comp_respawn_anchor_2",
            "w210_rs_comp_end_portal_frame_eye_15",
            "w210_rs_comp_end_portal_frame_empty_0",
            "w210_rs_comp_decorated_pot_full_15",
            "w210_rs_iron_door_opens_on_power",
            "w210_rs_iron_trapdoor_opens_on_power",
            "w210_piston_push_west",
            "w210_piston_push_north",
            "w210_piston_push_south",
            "w210_piston_push_down",
            "w210_piston_push_glazed_terracotta",
            "w210_sticky_piston_does_not_pull_glazed_terracotta",
            "w210_sticky_piston_pulls_stone",
            "w210_piston_immovable_obsidian",
            "w210_piston_immovable_bedrock",
            "w210_piston_immovable_crying_obsidian",
            "w210_piston_immovable_reinforced_deepslate",
            "w210_piston_immovable_chest",
            "w210_piston_immovable_furnace",
            "w210_piston_immovable_hopper",
            "w210_piston_immovable_ender_chest",
            "w210_piston_breaks_torch",
            "w210_piston_breaks_redstone_wire",
            "w210_piston_breaks_poppy",
            "w210_piston_breaks_stone_button",
            "w210_piston_breaks_lever",
            "w210_piston_slime_pulls_adjacent_block",
            "w210_piston_honey_pulls_adjacent_block",
            "w210_piston_slime_and_honey_do_not_stick",
            "w210_piston_push_12_blocks_ok",
            "w210_piston_push_13_blocks_refused",
            "w210_disp_places_water_bucket",
            "w210_disp_picks_up_water",
            "w210_disp_places_lava_bucket",
            "w210_disp_places_powder_snow",
            "w210_disp_ignites_tnt",
            "w210_disp_places_shulker_box",
            "w210_disp_fires_arrow",
            "w210_disp_flint_and_steel_lights_fire",
            "w210_disp_bone_meal_grows_wheat",
            "w210_dropper_transfers_to_chest",
            "w210_hopper_pulls_from_chest_above",
            "w210_hopper_pushes_to_facing_chest",
            "w210_hopper_locked_does_not_push",
            "w210_hopper_chain_two_hops",
            "w210_disp_equips_armor_stand",
            "w210_disp_places_fire_charge_lights_fire",
            "w210_disp_spawns_snowball",
            "w210_disp_spawns_egg",
            "w210_disp_places_tnt_minecart_on_rail",
            "w210_disp_places_chest_minecart_on_rail",
            "w210_disp_places_hopper_minecart_on_rail",
            "w210_disp_shears_sheep",
            "w210_disp_carved_pumpkin_on_iron_golem_t",
            "w210_dropper_drops_item_into_air",
            "w210_hopper_collects_dropped_item_above",
            "w210_concrete_white",
            "w210_concrete_red",
            "w210_concrete_blue",
            "w210_concrete_lime",
            "w210_concrete_yellow",
            "w210_concrete_cyan",
            "w210_concrete_purple",
            "w210_concrete_black",
            "w210_sponge_absorbs_water_becomes_wet",
            "w210_sponge_no_water_stays_dry",
            "w210_bubble_column_up_over_soul_sand",
            "w210_bubble_column_down_over_magma",
            "w210_water_breaks_torch",
            "w210_water_breaks_redstone_wire",
            "w210_water_breaks_repeater",
            "w210_water_breaks_comparator",
            "w210_water_breaks_stone_button",
            "w210_water_breaks_lever",
            "w210_water_breaks_blue_carpet",
            "w210_water_breaks_snow_layer",
            "w210_waterlog_chest",
            "w210_waterlog_iron_bars",
            "w210_waterlog_oak_fence",
            "w210_waterlog_chain",
            "w210_waterlog_lantern",
            "w210_fall_sand",
            "w210_fall_gravel",
            "w210_fall_white_concrete_powder",
            "w210_fall_dragon_egg",
            "w210_fall_chipped_anvil",
            "w210_fall_damaged_anvil",
            "w210_fall_sand_onto_torch_breaks",
            "w210_fall_sand_onto_bottom_slab_breaks",
            "w210_sup_torch_breaks",
            "w210_sup_redstone_wire_breaks",
            "w210_sup_repeater_breaks",
            "w210_sup_comparator_breaks",
            "w210_sup_lever_breaks",
            "w210_sup_button_breaks",
            "w210_sup_rail_breaks",
            "w210_sup_powered_rail_breaks",
            "w210_sup_carpet_breaks",
            "w210_sup_pressure_plate_breaks",
            "w210_sup_oak_sign_breaks",
            "w210_sup_lantern_breaks",
            "w210_sup_snow_layer_breaks",
            "w210_sup_wall_torch_breaks",
            "w210_sup_hanging_lantern_breaks",
            "w210_sup_cactus_breaks_without_sand",
            "w210_sup_sugar_cane_breaks_without_water",
            "w210_be_chest_lock",
            "w210_be_trapped_chest_item",
            "w210_be_barrel_item",
            "w210_be_shulker_box_item",
            "w210_be_blast_furnace_nbt",
            "w210_be_smoker_nbt",
            "w210_be_beacon_primary_effect",
            "w210_be_enchanting_table_name",
            "w210_be_sign_waxed_flag",
            "w210_be_sign_front_text",
            "w210_be_hanging_sign_nbt",
            "w210_be_campfire_items",
            "w210_be_chiseled_bookshelf_nbt",
            "w210_be_decorated_pot_sherds",
            "w210_be_crafter_disabled_slots",
            "w210_be_suspicious_sand_item",
            "w210_be_spawner_range_nbt",
            "w210_be_trial_spawner_range",
            "w210_be_command_block_auto_flag",
            "w210_be_repeating_cmd_block_nbt",
            "w210_be_structure_block_mode",
            "w210_be_jigsaw_block_nbt",
            "w210_be_end_gateway_age",
            "w210_be_conduit_present",
            "w210_be_daylight_detector_inverted",
            "w210_wc_setblock_keep_on_air_ok",
            "w210_wc_setblock_keep_on_solid_fails",
            "w210_wc_setblock_destroy_replaces",
            "w210_wc_fill_keep_preserves_solid",
            "w210_wc_fill_hollow_clears_interior",
            "w210_wc_fill_outline_keeps_interior",
            "w210_wc_fill_replace_specific_block",
            "w210_wc_fill_replace_tag_wool",
            "w210_wc_clone_masked_skips_air",
            "w210_wc_clone_filtered_block",
            "w210_wc_clone_move_clears_src",
            "w210_wc_clone_force_overlapping_ok",
            "w210_wc_worldborder_center_and_set",
            "w210_wc_worldborder_add_negative",
            "w210_wc_time_query_day_and_gametime",
            "w210_wc_time_set_named_noon_midnight",
            "w210_wc_forceload_box_add_remove",
            "w210_wc_difficulty_cycle",
            "w210_wc_difficulty_same_fails",
            "w210_wc_gr_doTileDrops",
            "w210_wc_gr_doEntityDrops",
            "w210_wc_gr_doMobLoot",
            "w210_wc_gr_doInsomnia",
            "w210_wc_gr_doPatrolSpawning",
            "w210_wc_gr_doTraderSpawning",
            "w210_mob_wolf_woods",
            "w210_mob_wolf_ashen",
            "w210_mob_wolf_black",
            "w210_mob_wolf_snowy",
            "w210_mob_wolf_spotted",
            "w210_mob_frog_temperate",
            "w210_mob_frog_cold",
            "w210_mob_cat_black",
            "w210_mob_cat_calico",
            "w210_mob_villager_armorer",
            "w210_mob_villager_cleric",
            "w210_mob_villager_farmer",
            "w210_mob_creeper_fuse_50",
            "w210_mob_magma_cube_size_2",
            "w210_mob_phantom_size_4",
            "w210_mob_sheep_color_pink",
            "w210_mob_shulker_color_11",
            "w210_mob_donkey_chested",
            "w210_mob_llama_strength_5",
            "w210_mob_turtle_has_egg",
            "w210_mob_panda_playful",
            "w210_mob_axolotl_gold",
            "w210_mob_piglin_baby_immune",
            "w210_mob_bee_has_stung",
            "w210_mob_zombie_villager",
            "w210_sel_at_n_nearest_entity",
            "w210_sel_type_tag_undead",
            "w210_sel_type_tag_arthropods",
            "w210_sel_type_tag_raiders",
            "w210_sel_type_tag_skeletons",
            "w210_sel_tag_empty_vs_any",
            "w210_sel_limit_2_of_4",
            "w210_sel_sort_random_limit_1",
            "w210_sel_sort_arbitrary_limit_2",
            "w210_sel_y_rotation_range",
            "w210_sel_x_rotation_range",
            "w210_sel_gamemode_creative_and_neg",
            "w210_sel_level_range",
            "w210_sel_distance_open_upper_lower",
            "w210_sel_dx_dy_dz_negative",
            "w210_sel_multi_scores_filter",
            "w210_sel_at_p_finds_bot",
            "w210_sel_at_r_finds_player",
            "w210_sel_at_s_inside_as",
            "w210_sel_multi_negated_tags",
            "w210_sel_nbt_negation_compound",
            "w210_sel_name_quoted_with_space",
            "w210_sel_type_player_matches_bot",
            "w210_sel_negated_player_excludes_bot",
            "w210_sel_coords_explicit_xyz_distance",
            "w210_tp_with_rotation",
            "w210_tp_facing_coords",
            "w210_tp_facing_entity",
            "w210_ride_mount_and_dismount",
            "w210_ride_mount_self_fails",
            "w210_random_value_in_range",
            "w210_random_roll_in_range",
            "w210_random_seeded_sequence_deterministic",
            "w210_loot_give_stone_block",
            "w210_loot_replace_block_chest",
            "w210_loot_spawn_item_entity",
            "w210_tick_freeze_step_unfreeze",
            "w210_tick_query_ok",
            "w210_spreadplayers_under_height",
            "w210_summon_nested_3_stack_passengers",
            "w210_summon_with_rotation",
            "w210_summon_with_armor_and_hand",
            "w210_return_value_inside_execute",
            "w210_return_fail_sets_success_0",
            "w210_return_run_forwards_result",
            "w210_kill_armor_stand_returns_count",
            "w210_playsound_succeeds",
            "w210_particle_succeeds",
            "w210_title_times_and_clear",
            "w210_tellraw_json_succeeds",
            "w241_btag_planks",
            "w241_btag_logs",
            "w241_btag_leaves",
            "w241_btag_wool",
            "w241_btag_wool_carpets",
            "w241_btag_doors",
            "w241_btag_wooden_doors",
            "w241_btag_trapdoors",
            "w241_btag_stairs",
            "w241_btag_slabs",
            "w241_btag_fences",
            "w241_btag_walls",
            "w241_btag_beds",
            "w241_btag_candles",
            "w241_btag_flowers",
            "w241_btag_saplings",
            "w241_btag_banners",
            "w241_btag_signs",
            "w241_btag_rails",
            "w241_btag_pressure_plates",
            "w241_btag_shulker_boxes",
            "w241_btag_terracotta",
            "w241_btag_impermeable",
            "w241_btag_mineable_pickaxe",
            "w241_btag_mineable_axe",
            "w241_exec_align_xyz",
            "w241_exec_align_xz_keeps_y",
            "w241_exec_rotated_90_west",
            "w241_exec_rotated_180_north",
            "w241_exec_rotated_m90_east",
            "w241_exec_rotated_as_entity",
            "w241_exec_positioned_as_entity",
            "w241_exec_positioned_over_motion_blocking",
            "w241_exec_store_storage_byte",
            "w241_exec_store_storage_short",
            "w241_exec_store_storage_int",
            "w241_exec_store_storage_long",
            "w241_exec_store_storage_float_scale",
            "w241_exec_store_storage_double_scale",
            "w241_exec_store_block_furnace_burn",
            "w241_exec_store_entity_health",
            "w241_exec_store_entity_invuln",
            "w241_exec_store_bossbar_max",
            "w241_exec_if_score_lt_neg",
            "w241_exec_if_score_le_ge_eq",
            "w241_exec_unless_score_matches",
            "w241_exec_if_score_unset_is_false",
            "w241_exec_if_loaded_here",
            "w241_exec_if_data_storage_nested",
            "w241_exec_store_success_chained_if",
            "w241_data_append_list",
            "w241_data_prepend_list",
            "w241_data_insert_middle",
            "w241_data_insert_neg_index",
            "w241_data_remove_list_index",
            "w241_data_remove_list_neg_index",
            "w241_data_merge_compound_preserves_other",
            "w241_data_set_from_storage",
            "w241_data_set_from_block",
            "w241_data_set_from_entity",
            "w241_data_string_slice_basic",
            "w241_data_string_slice_neg_end",
            "w241_data_string_slice_from_start",
            "w241_data_get_list_length",
            "w241_data_get_string_length",
            "w241_data_get_compound_size",
            "w241_data_get_scale_negative",
            "w241_data_modify_noop_fails",
            "w241_data_remove_missing_fails",
            "w241_data_modify_entity_silent",
            "w241_data_modify_entity_glowing",
            "w241_data_modify_entity_nogravity",
            "w241_data_modify_block_sign_waxed",
            "w241_data_modify_block_chest_lock",
            "w241_data_append_from_list_all",
            "w241_item_weapon_mainhand",
            "w241_item_weapon_offhand",
            "w241_item_armor_head",
            "w241_item_armor_chest",
            "w241_item_armor_legs",
            "w241_item_armor_feet",
            "w241_item_hotbar_8",
            "w241_item_inventory_0",
            "w241_item_inventory_26",
            "w241_item_enderchest_0",
            "w241_item_enderchest_26",
            "w241_item_block_chest_slot26",
            "w241_item_block_barrel_slot13",
            "w241_item_block_hopper_slot4",
            "w241_item_block_furnace_fuel",
            "w241_item_block_dispenser_slot8",
            "w241_item_copy_block_to_entity",
            "w241_item_copy_entity_to_block",
            "w241_item_copy_entity_to_entity",
            "w241_item_copy_block_to_block",
            "w241_item_armor_stand_mainhand",
            "w241_item_armor_stand_offhand",
            "w241_item_armor_stand_head",
            "w241_item_replace_with_air_clears",
            "w241_item_replace_non_container_fails",
            "w241_ench_sharpness_5",
            "w241_ench_smite_5",
            "w241_ench_bane_5",
            "w241_ench_knockback_2",
            "w241_ench_fire_aspect_2",
            "w241_ench_looting_3",
            "w241_ench_sweeping_edge_3",
            "w241_ench_efficiency_5",
            "w241_ench_silk_touch_1",
            "w241_ench_fortune_3",
            "w241_ench_unbreaking_3",
            "w241_ench_mending_1",
            "w241_ench_protection_4",
            "w241_ench_fire_prot_4",
            "w241_ench_blast_prot_4",
            "w241_ench_proj_prot_4",
            "w241_ench_feather_falling_4",
            "w241_ench_respiration_3",
            "w241_ench_depth_strider_3",
            "w241_ench_breach_4",
            "w241_ench_conflict_silk_fortune",
            "w241_ench_conflict_mending_infinity",
            "w241_ench_conflict_depth_frost",
            "w241_ench_conflict_sharp_smite",
            "w241_ench_over_max_level_fails",
            "w241_clear_dry_run_preserves",
            "w241_clear_partial_leaves_remainder",
            "w241_clear_empty_inv_fails",
            "w241_clear_missing_item_fails",
            "w241_clear_multi_stack_total",
            "w241_clear_all_multiple_types",
            "w241_clear_tag_planks",
            "w241_clear_tag_wool",
            "w241_clear_tag_logs",
            "w241_clear_tag_swords",
            "w241_clear_tag_pickaxes",
            "w241_clear_tag_axes",
            "w241_clear_tag_shovels",
            "w241_clear_tag_hoes",
            "w241_clear_tag_arrows",
            "w241_clear_tag_boats",
            "w241_clear_tag_beds",
            "w241_clear_tag_candles",
            "w241_clear_tag_terracotta",
            "w241_clear_tag_coals",
            "w241_clear_tag_fishes",
            "w241_clear_includes_offhand",
            "w241_clear_includes_armor_slot",
            "w241_clear_cap_across_two_stacks",
            "w241_clear_comp_damage_match",
            "w241_xp_set_0_levels_0_points",
            "w241_xp_add_7_points_is_lvl1",
            "w241_xp_add_16_points_is_lvl2",
            "w241_xp_add_10_points_lvl1_rem3",
            "w241_xp_add_5_levels",
            "w241_xp_add_negative_levels",
            "w241_xp_negative_clamps_to_zero",
            "w241_xp_set_points_within_level",
            "w241_xp_set_points_over_max_fails",
            "w241_xp_alias_experience_cmd",
            "w241_xp_lvl_15_points_315",
            "w241_xp_lvl_16_points_352",
            "w241_xp_lvl_20_points_551",
            "w241_xp_lvl_30_points_1395",
            "w241_xp_lvl_31_points_1507",
            "w241_xp_lvl_10_points_160",
            "w241_xp_lvl_5_points_55",
            "w241_xp_lvl_3_points_27",
            "w241_xp_lvl_4_points_40",
            "w241_xp_lvl_7_points_91",
            "w241_xp_subtract_points_drops_level",
            "w241_xp_add_zero_points_ok",
            "w241_xp_add_returns_target_count",
            "w241_xp_set_returns_target_count",
            "w241_xp_selector_level_matches_after_set",
            "w241_bb_add_and_remove",
            "w241_bb_duplicate_add_fails",
            "w241_bb_remove_missing_fails",
            "w241_bb_set_value_same_fails",
            "w241_bb_set_max_same_fails",
            "w241_bb_set_visible_false_and_get",
            "w241_bb_set_visible_same_fails",
            "w241_bb_set_players_and_get_count",
            "w241_bb_set_players_clear",
            "w241_bb_color_pink",
            "w241_bb_color_blue",
            "w241_bb_color_red",
            "w241_bb_color_green",
            "w241_bb_color_yellow",
            "w241_bb_color_purple",
            "w241_bb_color_same_white_fails",
            "w241_bb_style_notched_6",
            "w241_bb_style_notched_10",
            "w241_bb_style_notched_12",
            "w241_bb_style_notched_20",
            "w241_bb_style_same_progress_fails",
            "w241_bb_set_name_succeeds",
            "w241_bb_default_value_0_max_100",
            "w241_bb_list_returns_count",
            "w241_bb_get_missing_fails",
            "w241_sb_op_add_assign",
            "w241_sb_op_sub_assign",
            "w241_sb_op_mul_assign",
            "w241_sb_op_assign_eq",
            "w241_sb_op_mod_by_zero_fails",
            "w241_sb_op_div_neg_by_neg",
            "w241_sb_op_div_pos_by_neg",
            "w241_sb_op_mod_pos_by_neg",
            "w241_sb_players_get_unset_fails",
            "w241_sb_obj_remove_missing_fails",
            "w241_sb_enable_non_trigger_fails",
            "w241_sb_trigger_without_enable_fails",
            "w241_sb_trigger_bare_adds_one",
            "w241_sb_setdisplay_same_obj_fails",
            "w241_sb_setdisplay_clear_already_empty_fails",
            "w241_sb_players_add_multi_entities",
            "w241_sb_players_remove_goes_negative",
            "w241_sb_players_add_creates_from_zero",
            "w241_sb_objectives_list_ge1",
            "w241_sb_players_list_holder_count",
            "w241_sb_op_min_keeps_smaller",
            "w241_sb_op_max_takes_larger",
            "w241_sb_modify_rendertype_integer",
            "w241_sb_crit_air_readonly_fails_set",
            "w241_sb_players_reset_unset_ok",
            "w241_eff_instant_health_heals_cow",
            "w241_eff_instant_health_damages_zombie",
            "w241_eff_instant_damage_hurts_cow",
            "w241_eff_instant_damage_heals_zombie",
            "w241_eff_poison_immune_zombie",
            "w241_eff_poison_immune_spider",
            "w241_eff_poison_immune_cave_spider",
            "w241_eff_regen_immune_skeleton",
            "w241_eff_wither_immune_wither_skeleton",
            "w241_eff_absorption_adds_hearts",
            "w241_eff_health_boost_clear_clamps_hp",
            "w241_eff_clear_empty_fails",
            "w241_eff_clear_specific_keeps_other",
            "w241_eff_give_0_targets_fails",
            "w241_dmg_invuln_mob_generic_fails",
            "w241_dmg_by_attacker_hurts",
            "w241_dmg_lethal_kills_mob",
            "w241_dmg_resistance_2_reduces_40pct",
            "w241_dmg_resistance_3_reduces_60pct",
            "w241_dmg_resistance_4_reduces_80pct",
            "w241_dmg_fire_res_blocks_in_fire",
            "w241_dmg_fire_res_blocks_on_fire",
            "w241_dmg_fire_res_blocks_hot_floor",
            "w241_dmg_out_of_world_bypasses_resist5",
            "w241_dmg_magic_bypasses_armor",
            "w272_rs_lamp_power_on",
            "w272_rs_lamp_power_off",
            "w272_rs_iron_door_open",
            "w272_rs_iron_door_close",
            "w272_rs_oak_door_power",
            "w272_rs_iron_trapdoor_open",
            "w272_rs_iron_trapdoor_close",
            "w272_rs_fence_gate_open",
            "w272_rs_fence_gate_close",
            "w272_rs_copper_bulb_toggle_on",
            "w272_rs_copper_bulb_stays_lit",
            "w272_rs_copper_bulb_toggle_off",
            "w272_rs_wire_power_15",
            "w272_rs_repeater_boosts_15",
            "w272_rs_repeater_lock",
            "w272_rs_torch_invert_off",
            "w272_rs_torch_invert_on",
            "w272_rs_wall_torch_invert",
            "w272_rs_observer_detects_place",
            "w272_rs_observer_detects_break",
            "w272_rs_note_block_powered",
            "w272_rs_tnt_ignites",
            "w272_rs_lever_powers_wire",
            "w272_rs_powered_rail_on",
            "w272_rs_activator_rail_on",
            "w272_cmp_empty_chest_0",
            "w272_cmp_chest_1_item_1",
            "w272_cmp_hopper_full_15",
            "w272_cmp_hopper_1_stack_3",
            "w272_cmp_barrel_1_item_1",
            "w272_cmp_composter_level_0",
            "w272_cmp_composter_level_5",
            "w272_cmp_composter_level_8",
            "w272_cmp_cauldron_water_3",
            "w272_cmp_cauldron_water_1",
            "w272_cmp_cauldron_lava_3",
            "w272_cmp_cauldron_empty_0",
            "w272_cmp_cake_full_14",
            "w272_cmp_cake_bites_3_is_8",
            "w272_cmp_cake_bites_6_is_2",
            "w272_cmp_end_portal_frame_eye_15",
            "w272_cmp_end_portal_frame_empty_0",
            "w272_cmp_respawn_anchor_charges_2",
            "w272_cmp_respawn_anchor_charges_4",
            "w272_cmp_copper_bulb_lit_15",
            "w272_cmp_copper_bulb_unlit_0",
            "w272_cmp_subtract_mode",
            "w272_cmp_compare_side_blocks",
            "w272_cmp_compare_side_passes",
            "w272_cmp_furnace_1_stack_5",
            "w272_piston_extend_empty",
            "w272_piston_retract_empty",
            "w272_piston_push_stone",
            "w272_piston_leaves_stone",
            "w272_sticky_piston_pulls_stone",
            "w272_piston_push_3_blocks",
            "w272_piston_blocked_obsidian",
            "w272_piston_blocked_bedrock",
            "w272_piston_blocked_crying_obsidian",
            "w272_piston_blocked_chest",
            "w272_piston_blocked_furnace",
            "w272_piston_blocked_enchanting_table",
            "w272_piston_blocked_end_portal_frame",
            "w272_piston_breaks_torch",
            "w272_piston_breaks_flower",
            "w272_piston_breaks_lever",
            "w272_piston_breaks_melon",
            "w272_piston_breaks_pumpkin",
            "w272_piston_glazed_terracotta_push",
            "w272_piston_slime_drags_adjacent",
            "w272_piston_honey_drags_adjacent",
            "w272_piston_slime_honey_no_stick",
            "w272_piston_push_up",
            "w272_piston_push_north",
            "w272_piston_push_12_ok",
            "w272_fluid_lava_water_obsidian",
            "w272_fluid_lava_water_cobble",
            "w272_fluid_water_concrete_powder",
            "w272_fluid_sponge_absorbs_water",
            "w272_fluid_lava_basalt_generator",
            "w272_fluid_water_washes_torch",
            "w272_fluid_water_washes_wire",
            "w272_fluid_water_washes_repeater",
            "w272_fluid_water_washes_comparator",
            "w272_fluid_water_washes_lever",
            "w272_fluid_water_washes_button",
            "w272_fluid_water_washes_carpet",
            "w272_fluid_water_washes_flower",
            "w272_fluid_infinite_water_source",
            "w272_fluid_water_drains_when_removed",
            "w272_wlog_stairs",
            "w272_wlog_slab",
            "w272_wlog_fence",
            "w272_wlog_trapdoor",
            "w272_wlog_chest",
            "w272_wlog_iron_bars",
            "w272_wlog_glass_pane",
            "w272_wlog_lantern",
            "w272_wlog_chain",
            "w272_wlog_sign",
            "w272_grav_sand_falls",
            "w272_grav_gravel_falls",
            "w272_grav_red_sand_falls",
            "w272_grav_anvil_falls",
            "w272_grav_concrete_powder_falls",
            "w272_grav_sand_breaks_on_torch",
            "w272_grav_sand_breaks_on_slab",
            "w272_grav_sand_lands_on_top_slab",
            "w272_grav_sand_into_water_concrete",
            "w272_grav_stack_2_sand",
            "w272_sup_torch_floor",
            "w272_sup_redstone_wire",
            "w272_sup_repeater",
            "w272_sup_comparator",
            "w272_sup_lever_floor",
            "w272_sup_button_floor",
            "w272_sup_rail",
            "w272_sup_carpet",
            "w272_sup_pressure_plate",
            "w272_sup_snow",
            "w272_sup_lantern_floor",
            "w272_sup_door_lower",
            "w272_sup_wall_torch",
            "w272_sup_hanging_lantern",
            "w272_sup_cactus_adjacent",
            "w272_hop_pulls_from_chest",
            "w272_hop_pushes_to_chest",
            "w272_hop_locked_no_pull",
            "w272_hop_locked_no_push",
            "w272_hop_picks_up_dropped_item",
            "w272_hop_chain_2_hoppers",
            "w272_hop_pushes_down_to_barrel",
            "w272_dropper_transfers_to_chest",
            "w272_dropper_spawns_item_entity",
            "w272_dispenser_places_water",
            "w272_dispenser_picks_up_water",
            "w272_dispenser_ignites_tnt",
            "w272_dispenser_flint_lights_fire",
            "w272_dispenser_shoots_arrow",
            "w272_dispenser_places_shulker",
            "w272_container_chest_custom_name",
            "w272_container_barrel_item_count",
            "w272_container_shulker_item",
            "w272_container_furnace_slots",
            "w272_container_smoker_slots",
            "w272_container_blast_furnace_slots",
            "w272_container_brewing_stand_slots",
            "w272_container_trapped_chest_item",
            "w272_container_chiseled_bookshelf",
            "w272_container_hopper_item_replace",
            "w272_cmd_fill_keep",
            "w272_cmd_fill_replace_filter",
            "w272_cmd_fill_hollow",
            "w272_cmd_fill_outline",
            "w272_cmd_fill_destroy",
            "w272_cmd_setblock_keep_air",
            "w272_cmd_setblock_keep_occupied_fails",
            "w272_cmd_setblock_same_fails",
            "w272_cmd_setblock_destroy",
            "w272_cmd_clone_replace",
            "w272_cmd_clone_masked",
            "w272_cmd_clone_filtered",
            "w272_cmd_clone_move",
            "w272_cmd_clone_force_overlap",
            "w272_cmd_clone_overlap_normal_fails",
            "w272_cmd_worldborder_set_get",
            "w272_cmd_worldborder_add",
            "w272_cmd_worldborder_same_fails",
            "w272_cmd_gamerule_bool_query",
            "w272_cmd_gamerule_int_query",
            "w272_cmd_time_set_query_daytime",
            "w272_cmd_time_add",
            "w272_cmd_time_set_midnight",
            "w272_cmd_time_set_noon",
            "w272_cmd_fill_count_result",
            "w272_mob_sheep_color",
            "w272_mob_sheep_sheared",
            "w272_mob_villager_data",
            "w272_mob_slime_size",
            "w272_mob_creeper_powered",
            "w272_mob_pig_saddle",
            "w272_mob_cow_baby",
            "w272_mob_wolf_tamed_collar",
            "w272_mob_axolotl_variant",
            "w272_mob_frog_variant",
            "w272_mob_rabbit_type",
            "w272_mob_parrot_variant",
            "w272_mob_cat_variant",
            "w272_mob_armor_stand_flags",
            "w272_mob_silent_invuln_glowing",
            "w272_mob_custom_name",
            "w272_mob_zombie_baby_roof",
            "w272_mob_persistence_required",
            "w272_attr_base_set_get",
            "w272_attr_modifier_add_value",
            "w272_attr_modifier_mult_base",
            "w272_attr_modifier_mult_total",
            "w272_attr_modifier_remove",
            "w272_attr_modifier_dup_fails",
            "w272_attr_scale_get",
            "w272_sel_dx_dy_dz_inside",
            "w272_sel_dx_dy_dz_outside",
            "w272_sel_sort_nearest",
            "w272_sel_sort_furthest",
            "w272_sel_scores_range",
            "w272_sel_negated_tag",
            "w272_sel_negated_type",
            "w272_sel_negated_name",
            "w272_sel_entity_tag_skeletons",
            "w272_sel_entity_tag_zombies",
            "w272_sel_entity_tag_undead",
            "w272_sel_entity_tag_arthropod",
            "w272_sel_entity_tag_illager",
            "w272_sel_entity_tag_raiders",
            "w272_sel_entity_tag_negated",
            "w272_sel_gamemode_creative",
            "w272_sel_gamemode_negated",
            "w272_sel_level_range",
            "w272_sel_team_filter",
            "w272_sel_team_empty_filter",
            "w272_sel_local_caret_forward",
            "w272_sel_local_caret_left",
            "w272_sel_local_caret_up",
            "w272_sel_y_rotation_range",
            "w272_sel_x_rotation_range",
            "w272_tag_add_dup_fails",
            "w272_tag_remove_missing_fails",
            "w272_tag_list_count",
            "w272_team_dup_add_fails",
            "w272_team_remove_missing_fails",
            "w272_team_modify_color",
            "w272_team_modify_friendly_fire",
            "w272_team_modify_collision",
            "w272_team_modify_nametag",
            "w272_team_modify_prefix_suffix",
            "w272_team_leave_count",
            "w272_return_value",
            "w272_return_negative",
            "w272_return_fail",
            "w272_return_run_forwards",
            "w272_random_value_range",
            "w272_random_roll_range",
            "w272_random_single_value",
            "w272_ride_mount",
            "w272_ride_dismount",
            "w272_ride_dismount_not_riding_fails",
            "w272_tp_to_entity",
            "w272_tp_facing_coords",
            "w272_tp_facing_east",
            "w272_tick_query_ok",
            "w303_sb_div_floor_neg",
            "w303_sb_mod_floor_neg",
            "w303_sb_div_by_zero_fail",
            "w303_sb_mod_by_zero_fail",
            "w303_sb_mul_neg",
            "w303_sb_swap_op",
            "w303_sb_min_op",
            "w303_sb_max_op",
            "w303_sb_assign_unset_creates_zero",
            "w303_sb_add_overflow_wrap",
            "w303_sb_sub_underflow_wrap",
            "w303_sb_reset_single_obj",
            "w303_sb_reset_all_objs",
            "w303_sb_obj_dup_add_fail",
            "w303_sb_obj_remove_missing_fail",
            "w303_sb_setdisplay_sidebar_dup_fail",
            "w303_sb_setdisplay_clear_empty_fail",
            "w303_sb_modify_rendertype_hearts",
            "w303_sb_modify_displayname",
            "w303_sb_enable_non_trigger_fail",
            "w303_sb_enable_trigger_ok",
            "w303_sb_get_unset_fails",
            "w303_sb_get_set_returns_val",
            "w303_sb_list_obj_count",
            "w303_sb_players_add_returns_new_val",
            "w303_team_dup_add_fail",
            "w303_team_remove_missing_fail",
            "w303_team_color_same_fail",
            "w303_team_color_reset_ok",
            "w303_team_ff_same_true_fail",
            "w303_team_ff_false_ok",
            "w303_team_see_invis_same_fail",
            "w303_team_see_invis_false_ok",
            "w303_team_nametag_never",
            "w303_team_nametag_same_fail",
            "w303_team_deathmsg_hide_other",
            "w303_team_collision_never",
            "w303_team_collision_same_fail",
            "w303_team_prefix_ok",
            "w303_team_suffix_ok",
            "w303_team_displayname_ok",
            "w303_team_switch_moves_member",
            "w303_team_selector_empty_team",
            "w303_team_selector_neg_empty_team",
            "w303_team_selector_not_specific",
            "w303_team_list_members_count",
            "w303_team_empty_returns_removed",
            "w303_team_leave_returns_count",
            "w303_team_join_returns_count",
            "w303_team_empty_already_empty_fail",
            "w303_data_list_neg_idx",
            "w303_data_list_neg_idx2",
            "w303_data_list_oob_fail",
            "w303_data_list_prepend",
            "w303_data_list_append",
            "w303_data_list_insert_mid",
            "w303_data_list_len_via_get",
            "w303_data_compound_size_via_get",
            "w303_data_string_len_via_get",
            "w303_data_get_scale",
            "w303_data_string_slice",
            "w303_data_string_slice_neg",
            "w303_data_remove_missing_fail",
            "w303_data_modify_noop_fail",
            "w303_data_merge_noop_fail",
            "w303_data_merge_block_non_be_fail",
            "w303_data_get_block_non_be_fail",
            "w303_data_merge_nested_deep",
            "w303_data_modify_merge_compound",
            "w303_data_list_filter_match",
            "w303_data_remove_list_elem",
            "w303_data_set_from_entity",
            "w303_data_merge_entity_player_fail",
            "w303_data_block_chest_lock",
            "w303_data_set_from_block",
            "w303_exec_if_blocks_all_match",
            "w303_exec_if_blocks_all_mismatch",
            "w303_exec_if_blocks_masked_ignores_air",
            "w303_exec_if_blocks_returns_volume",
            "w303_exec_if_data_storage",
            "w303_exec_unless_data_storage",
            "w303_exec_if_score_unset_false",
            "w303_exec_if_score_lt",
            "w303_exec_if_score_le",
            "w303_exec_if_score_ge",
            "w303_exec_if_score_eq",
            "w303_exec_if_loaded_here",
            "w303_exec_unless_loaded_far",
            "w303_exec_on_vehicle",
            "w303_exec_on_passengers",
            "w303_exec_positioned_as",
            "w303_exec_rotated_as",
            "w303_exec_facing_entity",
            "w303_exec_store_storage_int",
            "w303_exec_store_storage_scale",
            "w303_exec_store_storage_byte_clamp",
            "w303_exec_align_xyz",
            "w303_exec_anchored_eyes",
            "w303_exec_in_overworld",
            "w303_exec_if_entity_count",
            "w303_attr_base_get_scale",
            "w303_attr_base_set_and_get",
            "w303_attr_mod_add_value",
            "w303_attr_mod_add_mult_base",
            "w303_attr_mod_add_mult_total",
            "w303_attr_mod_stack_all3",
            "w303_attr_mod_dup_fail",
            "w303_attr_mod_remove_ok",
            "w303_attr_mod_remove_missing_fail",
            "w303_attr_mod_value_get",
            "w303_attr_mod_value_get_missing_fail",
            "w303_attr_scale_1_21",
            "w303_attr_step_height_1_21",
            "w303_attr_gravity_1_21",
            "w303_attr_safe_fall_1_21",
            "w303_attr_fall_dmg_mult_1_21",
            "w303_attr_armor_set",
            "w303_attr_armor_toughness_set",
            "w303_attr_kb_resist_set",
            "w303_attr_attack_dmg_set",
            "w303_attr_move_speed_set",
            "w303_attr_jump_strength_1_21",
            "w303_attr_player_block_reach",
            "w303_attr_player_entity_reach",
            "w303_attr_unsupported_entity_fail",
            "w303_tag_dup_add_fail",
            "w303_tag_remove_missing_fail",
            "w303_tag_list_count",
            "w303_tag_add_returns_count",
            "w303_tag_remove_returns_count",
            "w303_trigger_disabled_fail",
            "w303_trigger_simple_inc",
            "w303_trigger_add_val",
            "w303_trigger_set_val",
            "w303_trigger_auto_locks_after_use",
            "w303_trigger_non_trigger_fail",
            "w303_title_title_ok",
            "w303_title_subtitle_ok",
            "w303_title_actionbar_ok",
            "w303_title_times_ok",
            "w303_title_clear_ok",
            "w303_title_reset_ok",
            "w303_tellraw_ok",
            "w303_tellraw_no_target_fail",
            "w303_playsound_ok",
            "w303_stopsound_ok",
            "w303_particle_ok",
            "w303_say_ok",
            "w303_msg_ok",
            "w303_me_ok",
            "w303_give_custom_data_and_clear",
            "w303_clear_custom_data_mismatch",
            "w303_give_unbreakable_and_clear",
            "w303_clear_negated_component",
            "w303_give_damage_component_clear",
            "w303_clear_damage_mismatch",
            "w303_clear_wildcard_component",
            "w303_clear_item_tag_planks",
            "w303_clear_dry_run_preserves",
            "w303_clear_partial_leaves_rest",
            "w303_item_replace_armor_head",
            "w303_item_replace_armor_chest",
            "w303_item_replace_armor_legs",
            "w303_item_replace_armor_feet",
            "w303_item_replace_offhand",
            "w303_item_replace_enderchest",
            "w303_item_copy_block_to_block",
            "w303_item_copy_entity_to_block",
            "w303_item_copy_block_to_entity",
            "w303_item_replace_invalid_slot_chest_fail",
            "w303_item_replace_hopper_slot5_fail",
            "w303_item_replace_hopper_slot4_ok",
            "w303_item_replace_air_clears_slot",
            "w303_give_stack_over_64_splits",
            "w303_give_max_stack_size_comp",
            "w303_eff_infinite_duration",
            "w303_eff_clear_none_fail",
            "w303_eff_clear_wrong_type_fail",
            "w303_eff_clear_specific_keeps_other",
            "w303_eff_clear_all_ok",
            "w303_eff_hide_particles_true",
            "w303_eff_hide_particles_false",
            "w303_eff_poison_zombie_immune",
            "w303_eff_poison_spider_immune",
            "w303_eff_regen_zombie_immune",
            "w303_eff_wither_wskeleton_immune",
            "w303_eff_instant_health_harms_zombie",
            "w303_eff_instant_damage_heals_zombie",
            "w303_eff_instant_damage_harms_pig",
            "w303_eff_instant_health_heals_pig",
            "w303_eff_1_21_wind_charged",
            "w303_eff_1_21_weaving",
            "w303_eff_1_21_oozing",
            "w303_eff_1_21_infested",
            "w303_eff_absorption_adds_hearts",
            "w303_eff_health_boost_max_hp",
            "w303_eff_shorter_same_amp_fail",
            "w303_eff_higher_amp_replaces",
            "w303_eff_armor_stand_fail",
            "w303_eff_returns_affected_count",
            "w303_gm_same_returns_zero",
            "w303_gm_change_returns_one",
            "w303_gm_spectator_selector",
            "w303_gr_keep_inventory_toggle",
            "w303_gr_mob_griefing_false",
            "w303_gr_random_tick_speed",
            "w303_gr_max_entity_cramming",
            "w303_gr_spawn_radius",
            "w303_gr_sleeping_pct",
            "w303_gr_snow_accum_height",
            "w303_gr_cmd_mod_block_limit",
            "w303_gr_do_daylight_cycle",
            "w303_gr_do_weather_cycle",
            "w303_time_set_noon",
            "w303_time_set_midnight",
            "w303_time_set_day",
            "w303_time_set_night",
            "w303_time_add_1d",
            "w303_time_query_gametime",
            "w303_wb_set_and_get",
            "w303_wb_add_delta",
            "w303_wb_set_same_fail",
            "w303_wb_damage_amount_same_fail",
            "w303_wb_warning_distance_same_fail",
            "w303_weather_clear_ok",
            "w303_fill_replace_filter_block",
            "w303_fill_replace_filter_tag",
            "w303_fill_keep_only_air",
            "w303_fill_hollow_clears_interior",
            "w303_fill_outline_preserves_interior",
            "w303_fill_noop_fail",
            "w303_fill_returns_changed_count",
            "w303_fill_destroy_drops_item",
            "w303_setblock_keep_nonair_fail",
            "w303_setblock_keep_air_ok",
            "w303_setblock_same_replace_fail",
            "w303_setblock_destroy_drops_item",
            "w303_setblock_oob_y_fail",
            "w303_setblock_neg_oob_y_fail",
            "w303_clone_masked_skips_air",
            "w303_clone_filtered_block",
            "w303_clone_filtered_tag",
            "w303_clone_overlap_normal_fail",
            "w303_clone_overlap_force_ok",
            "w303_clone_move_clears_source",
            "w303_clone_preserves_chest_nbt",
            "w303_clone_returns_count",
            "w303_clone_oob_y_fail",
            "w303_fill_volume_limit_fail",
            "w303_clone_volume_limit_fail",
            "w334_bulb_rising_edge_toggles_lit",
            "w334_bulb_falling_edge_stays_lit",
            "w334_bulb_second_rising_turns_off",
            "w334_bulb_comparator_reads_15_when_lit",
            "w334_bulb_comparator_reads_0_when_unlit",
            "w334_crafter_powered_triggers",
            "w334_crafter_unpowered_clears_triggered",
            "w334_crafter_comparator_disabled_slots",
            "w334_crafter_comparator_occupied_slots",
            "w334_crafter_comparator_mixed_slots",
            "w334_chiseled_bookshelf_comparator_slot",
            "w334_chiseled_bookshelf_comparator_none",
            "w334_lectern_empty_comparator_0",
            "w334_lectern_single_page_book_15",
            "w334_target_redirects_wire",
            "w334_redstone_lamp_powers_on",
            "w334_redstone_lamp_turns_off_after_delay",
            "w334_iron_door_opens_on_power",
            "w334_iron_trapdoor_opens_on_power",
            "w334_fence_gate_opens_on_power",
            "w334_copper_door_opens_on_power",
            "w334_copper_trapdoor_opens_on_power",
            "w334_daylight_detector_noon_power",
            "w334_daylight_detector_inverted_midnight",
            "w334_noteblock_powers_on_redstone",
            "w334_rs_strong_power_through_opaque",
            "w334_rs_weak_power_no_dust_out",
            "w334_rs_glass_blocks_strong_power",
            "w334_rs_wire_decay_4_blocks",
            "w334_rs_wire_climbs_step_up",
            "w334_rs_opaque_cuts_step_up_wire",
            "w334_rs_glass_does_not_cut_step_up",
            "w334_rs_repeater_boosts_to_15",
            "w334_rs_repeater_ignores_side_power",
            "w334_rs_repeater_locks_from_side_repeater",
            "w334_rs_repeater_locked_holds_powered",
            "w334_rs_torch_inverts_powered_block",
            "w334_rs_torch_relits_when_unpowered",
            "w334_rs_wall_torch_inverts",
            "w334_rs_torch_powers_block_above",
            "w334_rs_lever_on_powers_dust",
            "w334_rs_lever_off_zero_dust",
            "w334_rs_comp_subtract_15_minus_13",
            "w334_rs_comp_compare_side_greater_zero",
            "w334_rs_comp_compare_side_equal_passes",
            "w334_rs_observer_detects_block_place",
            "w334_rs_observer_detects_block_break",
            "w334_rs_observer_detects_trapdoor_flip",
            "w334_rs_pressure_plate_entity_powers",
            "w334_rs_wood_plate_item_powers",
            "w334_piston_pushes_single_stone",
            "w334_sticky_piston_retracts_block",
            "w334_piston_blocked_by_obsidian",
            "w334_piston_blocked_by_bedrock",
            "w334_piston_blocked_by_crying_obsidian",
            "w334_piston_blocked_by_chest",
            "w334_piston_blocked_by_reinforced_deepslate",
            "w334_piston_breaks_torch",
            "w334_piston_breaks_pumpkin",
            "w334_piston_breaks_melon",
            "w334_piston_breaks_cobweb",
            "w334_piston_breaks_flower",
            "w334_piston_breaks_carpet",
            "w334_piston_breaks_lever",
            "w334_piston_breaks_button",
            "w334_piston_pushes_glazed_terracotta",
            "w334_sticky_piston_no_pull_glazed",
            "w334_slime_pulls_adjacent_block",
            "w334_honey_pulls_adjacent_block",
            "w334_slime_honey_do_not_stick",
            "w334_piston_up_pushes_block",
            "w334_piston_down_pushes_block",
            "w334_piston_cannot_push_extended_piston",
            "w334_piston_pushes_unextended_piston",
            "w334_piston_push_limit_12_ok",
            "w334_water_infinite_source_3x1",
            "w334_lava_source_plus_water_obsidian",
            "w334_lava_flow_plus_water_cobble",
            "w334_lava_blue_ice_soul_soil_basalt",
            "w334_sponge_absorbs_water",
            "w334_sponge_dry_stays_dry",
            "w334_water_washes_torch",
            "w334_water_washes_redstone_wire",
            "w334_water_washes_button",
            "w334_water_washes_lever",
            "w334_water_washes_carpet",
            "w334_water_washes_flower",
            "w334_water_does_not_wash_sign",
            "w334_water_does_not_wash_ladder",
            "w334_waterlog_stairs_state",
            "w334_waterlog_slab_state",
            "w334_waterlog_fence_state",
            "w334_waterlog_chest_state",
            "w334_waterlog_iron_bars_state",
            "w334_waterlog_chain_state",
            "w334_waterlog_leaves_state",
            "w334_bubble_column_soul_sand_up",
            "w334_bubble_column_magma_down",
            "w334_concrete_powder_cyan_hardens",
            "w334_concrete_powder_lime_hardens",
            "w334_grav_sand_falls",
            "w334_grav_red_sand_falls",
            "w334_grav_gravel_falls",
            "w334_grav_anvil_falls",
            "w334_grav_dragon_egg_falls",
            "w334_grav_sand_on_torch_breaks",
            "w334_grav_sand_on_slab_breaks",
            "w334_sup_cactus_breaks_adj_solid",
            "w334_sup_cactus_breaks_floor_removed",
            "w334_sup_sugarcane_breaks_floor_removed",
            "w334_sup_torch_floor_removed",
            "w334_sup_wall_torch_wall_removed",
            "w334_sup_carpet_floor_removed",
            "w334_sup_rail_floor_removed",
            "w334_sup_pressure_plate_floor_removed",
            "w334_sup_redstone_wire_floor_removed",
            "w334_sup_repeater_floor_removed",
            "w334_sup_comparator_floor_removed",
            "w334_sup_lever_wall_removed",
            "w334_sup_button_wall_removed",
            "w334_sup_lantern_floor_removed",
            "w334_sup_hanging_lantern_ceiling_removed",
            "w334_sup_snow_layer_floor_removed",
            "w334_sup_door_floor_removed_both_halves",
            "w334_sup_ladder_wall_removed",
            "w334_hopper_pulls_from_chest_above",
            "w334_hopper_pushes_into_chest_side",
            "w334_hopper_pushes_into_barrel_down",
            "w334_hopper_locked_by_redstone",
            "w334_hopper_pulls_item_entity_above",
            "w334_dropper_fires_into_chest",
            "w334_dropper_fires_item_into_air",
            "w334_dispenser_places_water_bucket",
            "w334_dispenser_places_lava_bucket",
            "w334_dispenser_ignites_fire_with_flint",
            "w334_composter_level_0_comp_0",
            "w334_composter_level_5_comp_5",
            "w334_composter_level_8_comp_8",
            "w334_cauldron_empty_comp_0",
            "w334_cauldron_water_lvl1_comp_1",
            "w334_cauldron_water_lvl3_comp_3",
            "w334_cauldron_lava_comp_3",
            "w334_cauldron_powder_snow_lvl2_comp_2",
            "w334_cake_bites_0_comp_14",
            "w334_cake_bites_6_comp_2",
            "w334_end_portal_frame_eye_comp_15",
            "w334_end_portal_frame_no_eye_comp_0",
            "w334_respawn_anchor_charges_2_comp_7",
            "w334_beehive_honey_5_comp_5",
            "w334_decorated_pot_full_stack_comp_15",
            "w334_nbt_noai_flag",
            "w334_nbt_silent_flag",
            "w334_nbt_invulnerable_flag",
            "w334_nbt_glowing_flag",
            "w334_nbt_nogravity_flag",
            "w334_nbt_custom_name_visible",
            "w334_nbt_persistence_required",
            "w334_nbt_left_handed",
            "w334_nbt_can_pickup_loot",
            "w334_nbt_zombie_is_baby",
            "w334_nbt_pig_baby_age",
            "w334_nbt_sheep_color_magenta",
            "w334_nbt_sheep_sheared",
            "w334_nbt_slime_size_3_hp",
            "w334_nbt_slime_size_0_hp",
            "w334_nbt_creeper_powered",
            "w334_nbt_villager_profession",
            "w334_nbt_horse_tame",
            "w334_nbt_armor_stand_small_arms",
            "w334_nbt_armor_stand_nobase_invis",
            "w334_nbt_armor_stand_marker",
            "w334_nbt_passengers_summon",
            "w334_nbt_hand_items_summon",
            "w334_nbt_armor_items_summon",
            "w334_nbt_frog_variant_warm",
            "w334_sel_at_n_nearest_1_21",
            "w334_sel_at_n_picks_closest_only",
            "w334_sel_entity_tag_undead",
            "w334_sel_entity_tag_arthropod",
            "w334_sel_entity_tag_skeletons",
            "w334_sel_entity_tag_zombies",
            "w334_sel_entity_tag_illager",
            "w334_sel_entity_tag_raiders",
            "w334_sel_distance_range",
            "w334_sel_dx_dy_dz_box",
            "w334_sel_y_rotation",
            "w334_sel_x_rotation",
            "w334_sel_multi_tags_and_neg",
            "w334_sel_empty_tag_matches_untagged",
            "w334_sel_neg_empty_tag_matches_tagged",
            "w334_sel_scores_multi_range",
            "w334_sel_sort_nearest_limit_1",
            "w334_sel_sort_furthest_limit_1",
            "w334_sel_nbt_positive_match",
            "w334_sel_nbt_negative_match",
            "w334_sel_name_negated",
            "w334_sel_multi_neg_types",
            "w334_sel_player_level_range",
            "w334_sel_gamemode_negated",
            "w334_sel_limit_2_of_3",
            "w334_dmg_generic_reduces_hp",
            "w334_dmg_fall_reduces_hp",
            "w334_dmg_magic_bypasses_armor",
            "w334_dmg_sonic_boom_bypasses_armor",
            "w334_dmg_invulnerable_immune_generic",
            "w334_dmg_invulnerable_hit_by_generic_kill",
            "w334_dmg_invulnerable_hit_by_out_of_world",
            "w334_dmg_blaze_immune_lava",
            "w334_dmg_blaze_immune_in_fire",
            "w334_dmg_iron_golem_immune_fall",
            "w334_dmg_by_attacker_ok",
            "w334_dmg_at_pos_ok",
            "w334_kill_invulnerable_succeeds",
            "w334_kill_returns_count",
            "w334_ride_mount_self_fail",
            "w334_ride_mount_player_fail",
            "w334_ride_already_riding_fail",
            "w334_ride_dismount_ok",
            "w334_tp_relative_offset",
            "w334_tp_local_caret_offset",
            "w334_tp_set_rotation",
            "w334_spreadplayers_basic",
            "w334_spreadplayers_under_y",
            "w334_summon_returns_success_1",
            "w334_dmg_zero_amount_no_hurt",
            "w334_blk_exposed_copper_bulb",
            "w334_blk_weathered_copper_bulb",
            "w334_blk_oxidized_copper_bulb",
            "w334_blk_waxed_copper_bulb",
            "w334_blk_copper_grate_waterlogged",
            "w334_blk_chiseled_copper",
            "w334_blk_tuff_stairs",
            "w334_blk_polished_tuff_slab",
            "w334_blk_tuff_brick_wall",
            "w334_blk_heavy_core_waterlogged",
            "w334_blk_trial_spawner_state",
            "w334_blk_vault_state",
            "w334_blk_decorated_pot_cracked",
            "w334_blk_crafter_orientation",
            "w334_blk_calibrated_sculk_sensor",
            "w334_return_value_42",
            "w334_return_value_neg5",
            "w334_return_fail_success_0",
            "w334_return_run_forwards_score",
            "w334_random_value_range_in_bounds",
            "w334_random_roll_range_in_bounds",
            "w334_random_reset_all_ok",
            "w334_tick_rate_20_ok",
            "w334_tick_freeze_unfreeze_ok",
            "w334_forceload_query_count",
            "w365_xp_set_and_query_levels",
            "w365_xp_set_and_query_points",
            "w365_xp_add_points_level_up_0_to_1",
            "w365_xp_add_points_level_up_remainder",
            "w365_xp_curve_lv16_needs_37",
            "w365_xp_curve_lv31_needs_112",
            "w365_xp_add_negative_levels",
            "w365_xp_add_negative_levels_clamps_zero",
            "w365_xp_add_negative_points_drops_level",
            "w365_xp_add_negative_points_clamps_zero",
            "w365_xp_set_points_over_cap_fails",
            "w365_xp_set_points_max_valid_lv0",
            "w365_xp_set_points_max_valid_lv1",
            "w365_xp_set_points_over_cap_lv1_fails",
            "w365_xp_alias_add_and_query",
            "w365_xp_add_zero_points_succeeds",
            "w365_xp_add_returns_target_count",
            "w365_xp_set_returns_target_count",
            "w365_xp_add_default_unit_is_points",
            "w365_xp_set_default_unit_is_points",
            "w365_xp_nbt_xplevel_matches",
            "w365_xp_selector_level_matches_exact",
            "w365_xp_selector_level_range_miss",
            "w365_xp_add_multi_level_points_jump",
            "w365_xp_add_no_player_fails",
            "w365_bb_add_and_list_count",
            "w365_bb_add_dup_fails",
            "w365_bb_remove_missing_fails",
            "w365_bb_default_max_100",
            "w365_bb_default_value_0",
            "w365_bb_default_visible_true",
            "w365_bb_default_players_0",
            "w365_bb_set_value_and_get",
            "w365_bb_set_value_same_fails",
            "w365_bb_set_max_and_get",
            "w365_bb_set_max_same_fails",
            "w365_bb_set_max_zero_fails",
            "w365_bb_set_visible_false_and_get",
            "w365_bb_set_visible_same_true_fails",
            "w365_bb_set_color_red_ok",
            "w365_bb_set_color_same_white_fails",
            "w365_bb_set_style_notched10_ok",
            "w365_bb_set_style_same_progress_fails",
            "w365_bb_set_players_and_get",
            "w365_bb_set_players_clear_ok",
            "w365_bb_set_players_same_empty_fails",
            "w365_bb_set_name_ok",
            "w365_bb_value_over_max_stored_raw",
            "w365_bb_set_value_returns_value",
            "w365_bb_get_missing_fails",
            "w365_wb_set_and_get",
            "w365_wb_set_same_fails",
            "w365_wb_add_positive",
            "w365_wb_add_negative",
            "w365_wb_add_zero_fails",
            "w365_wb_set_too_small_fails",
            "w365_wb_set_too_large_fails",
            "w365_wb_center_ok",
            "w365_wb_center_returns_1",
            "w365_wb_damage_amount_set",
            "w365_wb_damage_amount_same_fails",
            "w365_wb_damage_buffer_set",
            "w365_wb_damage_buffer_same_fails",
            "w365_wb_warning_distance_set",
            "w365_wb_warning_distance_same_fails",
            "w365_wb_warning_time_set",
            "w365_wb_warning_time_same_fails",
            "w365_wb_set_returns_new_size",
            "w365_wb_add_returns_new_size",
            "w365_wb_damage_amount_zero_ok",
            "w365_wb_damage_buffer_zero_ok",
            "w365_wb_warning_distance_zero_ok",
            "w365_wb_warning_time_zero_ok",
            "w365_wb_set_min_1_ok",
            "w365_wb_add_below_min_fails",
            "w365_ench_sharpness_5_sword",
            "w365_ench_sharpness_6_over_max_fails",
            "w365_ench_level_0_fails",
            "w365_ench_empty_hand_fails",
            "w365_ench_incompat_efficiency_on_sword_fails",
            "w365_ench_incompat_sharpness_on_pickaxe_fails",
            "w365_ench_conflict_sharpness_smite_fails",
            "w365_ench_conflict_silk_fortune_fails",
            "w365_ench_conflict_infinity_mending_fails",
            "w365_ench_conflict_prot_blast_fails",
            "w365_ench_conflict_depth_frost_fails",
            "w365_ench_conflict_riptide_loyalty_fails",
            "w365_ench_conflict_multishot_piercing_fails",
            "w365_ench_mace_density_5_ok",
            "w365_ench_mace_breach_4_ok",
            "w365_ench_mace_wind_burst_3_ok",
            "w365_ench_mace_conflict_density_breach_fails",
            "w365_ench_mace_density_plus_wind_burst_ok",
            "w365_ench_density_on_sword_fails",
            "w365_ench_mending_on_elytra_ok",
            "w365_ench_unbreaking_on_shield_ok",
            "w365_ench_dup_same_ench_fails",
            "w365_ench_default_level_is_1",
            "w365_ench_fire_aspect_on_mace_ok",
            "w365_ench_mending_2_over_max_fails",
            "w365_tag_add_and_list_count",
            "w365_tag_add_dup_fails",
            "w365_tag_remove_missing_fails",
            "w365_tag_add_multi_returns_count",
            "w365_tag_remove_multi_returns_count",
            "w365_tag_list_zero_tags",
            "w365_trig_disabled_fails",
            "w365_trig_default_adds_1",
            "w365_trig_auto_disables_after_use",
            "w365_trig_add_custom_delta",
            "w365_trig_add_negative_delta",
            "w365_trig_set_value",
            "w365_trig_set_returns_value",
            "w365_trig_add_returns_new_value",
            "w365_trig_non_trigger_obj_fails",
            "w365_trig_enable_already_enabled_fails",
            "w365_trig_re_enable_after_fire_ok",
            "w365_tag_player_add_and_remove",
            "w365_tag_multiple_on_entity_nbt",
            "w365_trig_enable_initializes_score_zero",
            "w365_trig_reset_disables_trigger",
            "w365_trig_set_negative_value",
            "w365_trig_add_zero_still_disables",
            "w365_tag_add_no_entity_fails",
            "w365_tag_remove_no_entity_fails",
            "w365_time_set_day_1000",
            "w365_time_set_noon_6000",
            "w365_time_set_night_13000",
            "w365_time_set_midnight_18000",
            "w365_time_add_advances_daytime",
            "w365_time_add_seconds_unit",
            "w365_time_add_days_unit",
            "w365_time_query_gametime_positive",
            "w365_diff_query_normal_is_2",
            "w365_diff_set_hard_is_3",
            "w365_diff_set_peaceful_is_0",
            "w365_diff_set_easy_is_1",
            "w365_diff_set_same_fails",
            "w365_gr_randomTickSpeed_set_get",
            "w365_gr_maxEntityCramming_set_get",
            "w365_gr_spawnRadius_set_get",
            "w365_gr_playersSleepingPercentage_set_get",
            "w365_gr_snowAccumulationHeight_set_get",
            "w365_gr_keepInventory_bool_1_0",
            "w365_gr_commandModBlockLimit_set_get",
            "w365_gr_fallDamage_toggle",
            "w365_gr_fireDamage_toggle",
            "w365_gr_freezeDamage_toggle",
            "w365_weather_clear_rain_thunder_ok",
            "w365_gr_doFireTick_toggle",
            "w365_fill_replace_block_tag",
            "w365_fill_keep_preserves_solid",
            "w365_fill_hollow_empties_center",
            "w365_fill_outline_keeps_center",
            "w365_fill_returns_changed_count",
            "w365_fill_noop_fails",
            "w365_fill_replace_no_match_fails",
            "w365_fill_over_limit_fails",
            "w365_setblock_keep_on_air_ok",
            "w365_setblock_keep_on_solid_fails",
            "w365_setblock_replace_same_fails",
            "w365_setblock_destroy_replaces",
            "w365_setblock_stairs_state_exact",
            "w365_setblock_slab_double",
            "w365_setblock_trapdoor_open_top",
            "w365_setblock_log_axis_x",
            "w365_setblock_glazed_terracotta_facing",
            "w365_fill_replace_with_state_filter",
            "w365_fill_destroy_returns_count",
            "w365_setblock_out_of_world_y_fails",
            "w365_fill_out_of_world_y_fails",
            "w365_setblock_barrel_open_up",
            "w365_setblock_chain_axis_z_waterlogged",
            "w365_setblock_lantern_hanging",
            "w365_fill_keep_all_solid_fails",
            "w365_clear_dry_run_count_zero_keeps_items",
            "w365_clear_partial_max_count",
            "w365_clear_empty_inventory_fails",
            "w365_clear_returns_total_across_stacks",
            "w365_give_custom_data_and_clear_match",
            "w365_give_max_stack_size_99",
            "w365_give_unbreakable_component",
            "w365_give_negated_component_clear",
            "w365_give_damage_component",
            "w365_give_custom_name_component",
            "w365_give_fire_resistant_component",
            "w365_give_rarity_epic_component",
            "w365_give_enchantments_component",
            "w365_give_returns_target_count",
            "w365_give_no_target_fails",
            "w365_clear_all_items_returns_total",
            "w365_clear_wildcard_all_items",
            "w365_clear_wildcard_negated_comp",
            "w365_give_nonstackable_splits_slots",
            "w365_clear_item_tag_planks",
            "w365_give_default_count_is_1",
            "w365_clear_zero_on_empty_fails",
            "w365_give_custom_model_data_comp",
            "w365_give_enchantment_glint_override",
            "w365_clear_mismatch_custom_data_fails",
            "w365_item_replace_armor_head",
            "w365_item_replace_armor_chest",
            "w365_item_replace_armor_legs",
            "w365_item_replace_armor_feet",
            "w365_item_replace_offhand",
            "w365_item_replace_inventory_0_is_slot9",
            "w365_item_replace_hotbar_8_is_slot8",
            "w365_item_replace_furnace_slots",
            "w365_item_replace_furnace_slot3_fails",
            "w365_item_replace_dispenser_slot9_fails",
            "w365_item_replace_barrel_slot27_fails",
            "w365_item_replace_pot_slot1_fails",
            "w365_item_replace_brewing_slot5_fails",
            "w365_item_replace_crafter_slot9_fails",
            "w365_item_replace_non_container_fails",
            "w365_item_replace_mob_mainhand",
            "w365_item_replace_mob_armor_head",
            "w365_item_replace_over_max_stack_fails",
            "w365_loot_give_mine_stone_cobble",
            "w365_loot_give_mine_stone_silk_touch",
            "w365_loot_insert_chest_mine_gold_block",
            "w365_loot_replace_block_chest",
            "w365_loot_replace_entity_hotbar",
            "w365_loot_spawn_creates_item_entity",
            "w365_loot_give_loot_table_sheep_white",
            "w365_adv_grant_only_ok",
            "w365_adv_grant_dup_fails",
            "w365_adv_revoke_ungranted_fails",
            "w365_adv_selector_matches_granted",
            "w365_adv_selector_matches_revoked",
            "w365_adv_grant_until_grants_ancestors",
            "w365_adv_grant_unknown_fails",
            "w365_recipe_give_and_dup_fail",
            "w365_recipe_take_unowned_fails",
            "w365_recipe_give_unknown_fails",
            "w365_spawnpoint_set_ok",
            "w365_spawnpoint_set_with_angle_ok",
            "w365_spawnpoint_nbt_coords_updated",
            "w365_setworldspawn_ok",
            "w365_title_title_returns_count",
            "w365_title_subtitle_returns_count",
            "w365_title_actionbar_returns_count",
            "w365_title_times_returns_count",
            "w365_title_clear_and_reset_ok",
            "w365_title_no_target_fails",
            "w365_playsound_returns_count",
            "w365_stopsound_returns_count",
            "w365_particle_basic_ok",
            "w365_particle_dust_ok",
            "w365_playsound_no_target_fails",
            "w396_exec_store_result_storage_int",
            "w396_exec_store_result_storage_scale_double",
            "w396_exec_store_result_bossbar_value",
            "w396_exec_store_result_bossbar_max",
            "w396_exec_store_result_block_nbt",
            "w396_exec_store_result_entity_nbt",
            "w396_exec_store_success_on_fail_zero",
            "w396_exec_store_success_on_pass_one",
            "w396_exec_if_dimension_overworld",
            "w396_exec_unless_dimension_nether",
            "w396_exec_in_nether_if_dimension",
            "w396_exec_if_items_entity_mainhand",
            "w396_exec_if_items_block_chest",
            "w396_exec_unless_items_empty_chest",
            "w396_exec_if_score_open_lower_range",
            "w396_exec_if_score_open_upper_range",
            "w396_exec_if_score_compare_lt_gt",
            "w396_exec_positioned_relative_chain",
            "w396_exec_align_xyz_floor",
            "w396_exec_rotated_local_caret",
            "w396_exec_facing_coords_caret",
            "w396_exec_as_at_fork_count",
            "w396_exec_if_blocks_masked_match",
            "w396_exec_if_blocks_all_mismatch",
            "w396_exec_if_data_storage_nested",
            "w396_data_string_slice_full",
            "w396_data_string_slice_negative_indices",
            "w396_data_string_slice_neg_start_and_end",
            "w396_data_string_slice_inverted_fails",
            "w396_data_string_from_int_coercion",
            "w396_data_list_append_and_length",
            "w396_data_list_prepend",
            "w396_data_list_insert_positive",
            "w396_data_list_insert_negative_index",
            "w396_data_list_insert_oob_fails",
            "w396_data_list_type_mismatch_fails",
            "w396_data_int_array_index_read",
            "w396_data_byte_array_append_and_len",
            "w396_data_long_array_read",
            "w396_data_list_negative_index_read",
            "w396_data_list_filter_predicate",
            "w396_data_merge_compound_preserves_other_keys",
            "w396_data_modify_noop_same_value_fails",
            "w396_data_remove_missing_path_fails",
            "w396_data_get_string_returns_length",
            "w396_data_get_compound_returns_key_count",
            "w396_data_get_non_numeric_with_scale_fails",
            "w396_data_block_non_be_fails",
            "w396_data_merge_entity_player_fails",
            "w396_data_modify_from_block_to_storage",
            "w396_comp_composter_level_3",
            "w396_comp_composter_level_8_ready",
            "w396_comp_water_cauldron_level_2",
            "w396_comp_lava_cauldron_power_3",
            "w396_comp_cake_full_power_14",
            "w396_comp_cake_bites_3_power_8",
            "w396_comp_beehive_honey_5",
            "w396_comp_respawn_anchor_charges_4",
            "w396_comp_respawn_anchor_charges_2",
            "w396_comp_end_portal_frame_eye_true",
            "w396_comp_end_portal_frame_eye_false",
            "w396_comp_chest_through_solid_block",
            "w396_comp_subtract_mode_math",
            "w396_comp_compare_side_higher_blocks",
            "w396_comp_compare_side_equal_passes",
            "w396_comp_item_frame_rotation_3",
            "w396_comp_jukebox_record_13_power_1",
            "w396_comp_jukebox_record_cat_power_2",
            "w396_comp_crafter_disabled_slots_power",
            "w396_comp_copper_bulb_lit_power_15",
            "w396_comp_copper_bulb_unlit_power_0",
            "w396_repeater_locks_when_side_powered",
            "w396_repeater_locked_holds_powered_state",
            "w396_observer_triggers_copper_bulb_toggle",
            "w396_redstone_torch_burnout_stays_off_or_inverts",
            "w396_state_waterlogged_slab_bottom",
            "w396_state_double_slab_not_waterlogged",
            "w396_state_lectern_has_book_facing",
            "w396_state_campfire_signal_fire_on_hay",
            "w396_state_campfire_unlit_waterlogged",
            "w396_state_candles_count_4_lit",
            "w396_state_sea_pickle_4_waterlogged",
            "w396_state_turtle_egg_4_hatch_2",
            "w396_state_bamboo_leaves_large_age_1",
            "w396_state_pointed_dripstone_up_tip",
            "w396_state_sculk_shrieker_can_summon",
            "w396_state_chiseled_bookshelf_slots",
            "w396_state_crafter_orientation_crafting",
            "w396_state_bell_attachment_double_wall",
            "w396_state_decorated_pot_cracked",
            "w396_state_farmland_moisture_7",
            "w396_state_snow_layers_5",
            "w396_state_scaffolding_distance_3_bottom",
            "w396_state_chest_type_left_right",
            "w396_state_stairs_outer_left_top",
            "w396_state_iron_door_open_hinge_right",
            "w396_state_daylight_detector_inverted",
            "w396_state_hopper_disabled_facing_east",
            "w396_state_brewing_stand_bottles",
            "w396_state_calibrated_sculk_sensor_facing",
            "w396_attr_scale_base_set_and_get",
            "w396_attr_step_height_base_set",
            "w396_attr_gravity_base_set",
            "w396_attr_safe_fall_distance_set",
            "w396_attr_fall_damage_multiplier_set",
            "w396_attr_jump_strength_set",
            "w396_attr_burning_time_set",
            "w396_attr_explosion_kb_resistance_set",
            "w396_attr_water_movement_efficiency_set",
            "w396_attr_oxygen_bonus_set",
            "w396_attr_modifier_add_value_and_remove",
            "w396_attr_modifier_duplicate_fails",
            "w396_attr_modifier_multiplied_base_and_total",
            "w396_attr_player_block_interaction_range",
            "w396_attr_player_entity_interaction_range",
            "w396_effect_absorption_sets_amount",
            "w396_effect_instant_damage_heals_undead",
            "w396_effect_instant_health_damages_undead",
            "w396_effect_instant_health_heals_living",
            "w396_effect_instant_damage_hurts_living",
            "w396_effect_spider_immune_to_poison",
            "w396_effect_zombie_immune_to_poison",
            "w396_effect_wither_skeleton_immune_wither",
            "w396_effect_clear_missing_fails",
            "w396_effect_infinite_duration_stored_neg1",
            "w396_dmg_generic_reduces_health",
            "w396_dmg_armor_reduces_physical_damage",
            "w396_dmg_magic_bypasses_armor",
            "w396_dmg_resistance_reduces_damage",
            "w396_dmg_resistance_5_blocks_generic",
            "w396_dmg_out_of_world_bypasses_resistance",
            "w396_dmg_fire_resistance_blocks_on_fire",
            "w396_dmg_fire_resistance_blocks_lava",
            "w396_dmg_invulnerable_blocks_generic",
            "w396_dmg_generic_kill_bypasses_invulnerable",
            "w396_dmg_witch_85pct_magic_resistance",
            "w396_dmg_blaze_immune_to_fire",
            "w396_dmg_iron_golem_immune_to_fall",
            "w396_dmg_chicken_immune_to_fall",
            "w396_dmg_absorption_absorbs_before_health",
            "w396_dmg_absorption_overflow_hits_health",
            "w396_dmg_snow_golem_immune_to_freeze",
            "w396_dmg_stray_immune_to_freeze",
            "w396_dmg_zombified_piglin_immune_to_fire",
            "w396_dmg_magma_cube_immune_to_fire",
            "w396_dmg_zero_amount_still_succeeds",
            "w396_dmg_starve_bypasses_armor",
            "w396_dmg_drown_bypasses_armor",
            "w396_dmg_sonic_boom_bypasses_armor",
            "w396_dmg_creative_player_blocks_generic",
            "w396_piston_pushes_single_stone",
            "w396_piston_cannot_push_obsidian",
            "w396_piston_cannot_push_bedrock",
            "w396_piston_cannot_push_chest",
            "w396_piston_cannot_push_crying_obsidian",
            "w396_piston_cannot_push_extended_piston",
            "w396_piston_pushes_12_blocks_ok",
            "w396_piston_13_blocks_exceeds_limit",
            "w396_sticky_piston_retracts_gold_block",
            "w396_sticky_piston_leaves_glazed_terracotta",
            "w396_slime_block_drags_adjacent_block",
            "w396_honey_block_drags_adjacent_block",
            "w396_slime_and_honey_do_not_stick",
            "w396_slime_does_not_stick_glazed_terracotta",
            "w396_piston_destroys_torch_on_push",
            "w396_piston_destroys_pumpkin_on_push",
            "w396_piston_destroys_melon_on_push",
            "w396_piston_facing_up_pushes_block",
            "w396_piston_facing_down_pushes_block",
            "w396_concrete_powder_hardens_next_to_water",
            "w396_concrete_powder_stays_powder_dry",
            "w396_sand_falls_onto_stone_floor",
            "w396_gravel_falls_onto_stone_floor",
            "w396_anvil_falls_onto_stone_floor",
            "w396_sand_breaks_when_falling_on_torch",
            "w396_fluid_water_flows_horizontally",
            "w396_fluid_infinite_water_source_2x2",
            "w396_fluid_water_meets_lava_source_obsidian",
            "w396_fluid_lava_meets_water_cobblestone",
            "w396_fluid_basalt_generator_soul_soil_blue_ice",
            "w396_fluid_sponge_absorbs_water",
            "w396_fluid_sponge_dry_stays_sponge",
            "w396_fluid_soul_sand_creates_upward_bubble_column",
            "w396_fluid_magma_creates_downward_bubble_column",
            "w396_fluid_water_washes_away_torch",
            "w396_fluid_water_washes_away_redstone_wire",
            "w396_fluid_water_blocked_by_sign",
            "w396_fluid_water_blocked_by_open_fence_gate",
            "w396_fluid_water_falls_straight_down",
            "w396_fluid_lava_flows_into_channel",
            "w396_fluid_lava_above_water_turns_stone",
            "w396_fluid_water_above_lava_source_turns_obsidian",
            "w396_fluid_water_extinguishes_fire",
            "w396_fluid_waterlogged_stairs_flows_out",
            "w396_fluid_water_level_decreases_by_1_per_block",
            "w396_fluid_lava_level_decreases_by_2_overworld",
            "w396_fluid_water_source_removed_drains_flow",
            "w396_fluid_bubble_column_removed_when_soul_sand_broken",
            "w396_fluid_lava_ignites_adjacent_air_over_planks",
            "w396_fluid_water_replaces_snow_layer",
            "w396_sel_entity_tag_undead_matches_zombie",
            "w396_sel_entity_tag_negated_undead",
            "w396_sel_at_n_nearest_single_entity",
            "w396_sel_at_n_selects_only_one",
            "w396_sel_scores_negative_range",
            "w396_sel_scores_open_min_max",
            "w396_sel_gamemode_negation",
            "w396_sel_tag_empty_matches_untagged",
            "w396_sel_tag_not_empty_matches_tagged",
            "w396_sel_level_range_filter",
            "w396_sel_dx_dy_dz_box_filter",
            "w396_sel_sort_furthest_limit_1",
            "w396_sel_nbt_negation_matches",
            "w396_sb_numberformat_blank_objective",
            "w396_sb_numberformat_fixed_player",
            "w396_sb_numberformat_styled_objective",
            "w396_sb_players_display_name_set_and_clear",
            "w396_sb_op_div_negative_floor_division",
            "w396_sb_op_mod_negative_floor_mod",
            "w396_sb_op_div_by_zero_fails",
            "w396_sb_op_mod_by_zero_fails",
            "w396_sb_op_swap_min_max",
            "w396_sb_players_list_holder_count",
            "w396_sb_players_reset_all_objectives",
            "w396_sb_objectives_setdisplay_and_clear",
            "w396_121_summon_breeze_max_health_30",
            "w396_121_summon_bogged_max_health_16",
            "w396_121_summon_armadillo_max_health_12",
            "w396_121_bogged_is_undead_tag",
            "w396_121_breeze_immune_to_fall_damage",
            "w396_121_heavy_core_waterlogged_state",
            "w396_121_copper_bulb_rising_edge_toggle_on",
            "w396_121_copper_bulb_second_pulse_toggles_off",
            "w396_121_trial_spawner_ominous_state",
            "w396_121_vault_ominous_state",
            "w396_121_mace_give_and_enchant_wind_burst",
            "w396_121_wolf_armor_give_and_clear",
            "w396_121_wind_charge_item_stack_64",
            "w396_121_effect_wind_charged_give",
            "w396_121_effect_weaving_give",
            "w396_121_effect_oozing_give",
            "w396_121_effect_infested_give",
            "w396_121_effect_raid_omen_give",
            "w396_121_effect_trial_omen_give",
            "w396_random_value_within_bounds",
            "w396_random_roll_within_bounds",
            "w396_random_named_sequence_reset_reproducible",
            "w396_random_single_point_range_fails",
            "w396_random_inverted_range_fails",
            "w396_random_reset_all_succeeds",
            "w427_sb_op_add_pos_pos",
            "w427_sb_op_add_pos_neg",
            "w427_sb_op_add_neg_neg",
            "w427_sb_op_add_zero",
            "w427_sb_op_add_wrap_max",
            "w427_sb_op_add_wrap_min",
            "w427_sb_op_sub_pos_pos",
            "w427_sb_op_sub_pos_neg",
            "w427_sb_op_sub_neg_pos",
            "w427_sb_op_sub_neg_neg",
            "w427_sb_op_sub_wrap_min",
            "w427_sb_op_sub_wrap_max",
            "w427_sb_op_mul_pos_pos",
            "w427_sb_op_mul_pos_neg",
            "w427_sb_op_mul_neg_neg",
            "w427_sb_op_mul_zero",
            "w427_sb_op_mul_one",
            "w427_sb_op_mul_neg_one",
            "w427_sb_op_mul_wrap",
            "w427_sb_op_mul_min_neg1",
            "w427_sb_op_div_exact_pos",
            "w427_sb_op_div_trunc_pos",
            "w427_sb_op_div_floor_neg_pos",
            "w427_sb_op_div_floor_pos_neg",
            "w427_sb_op_div_floor_neg_neg",
            "w427_sb_op_div_exact_neg_pos",
            "w427_sb_op_div_exact_pos_neg",
            "w427_sb_op_div_zero_num",
            "w427_sb_op_div_min_neg1",
            "w427_sb_op_div_neg1_pos3",
            "w427_sb_op_mod_pos_pos",
            "w427_sb_op_mod_neg_pos",
            "w427_sb_op_mod_pos_neg",
            "w427_sb_op_mod_neg_neg",
            "w427_sb_op_mod_exact",
            "w427_sb_op_mod_zero_num",
            "w427_sb_op_mod_by_1",
            "w427_sb_op_mod_by_neg1",
            "w427_sb_op_assign_pos",
            "w427_sb_op_assign_neg",
            "w427_sb_op_assign_zero",
            "w427_sb_op_min_keeps_smaller",
            "w427_sb_op_min_takes_smaller",
            "w427_sb_op_min_neg",
            "w427_sb_op_min_equal",
            "w427_sb_op_max_keeps_larger",
            "w427_sb_op_max_takes_larger",
            "w427_sb_op_max_neg",
            "w427_sb_op_max_equal",
            "w427_sb_swap_pos",
            "w427_sb_swap_neg",
            "w427_sb_swap_zero",
            "w427_sb_swap_same",
            "w427_sb_self_add",
            "w427_sb_self_sub",
            "w427_sb_self_mul",
            "w427_sb_self_div",
            "w427_sb_self_mod",
            "w427_sb_self_min",
            "w427_sb_self_max",
            "w427_sb_self_swap",
            "w427_sb_div_zero_fails",
            "w427_sb_mod_zero_fails",
            "w427_sb_unscored_src_add",
            "w427_sb_unscored_src_assign",
            "w427_sb_unscored_src_min",
            "w427_sb_unscored_src_max",
            "w427_sb_unscored_src_swap",
            "w427_sb_unscored_tgt_add",
            "w427_sb_cross_obj_0",
            "w427_sb_cross_obj_1",
            "w427_sb_cross_obj_2",
            "w427_sb_cross_obj_3",
            "w427_sb_cross_obj_4",
            "w427_sb_cross_obj_5",
            "w427_sb_cross_obj_6",
            "w427_sb_cross_obj_7",
            "w427_sb_cross_obj_8",
            "w427_sb_cross_obj_9",
            "w427_sb_setdisplay_list",
            "w427_sb_setdisplay_sidebar",
            "w427_sb_setdisplay_below_name",
            "w427_sb_setdisplay_sidebar_team_black",
            "w427_sb_setdisplay_sidebar_team_dark_blue",
            "w427_sb_setdisplay_sidebar_team_dark_green",
            "w427_sb_setdisplay_sidebar_team_dark_aqua",
            "w427_sb_setdisplay_sidebar_team_dark_red",
            "w427_sb_setdisplay_sidebar_team_dark_purple",
            "w427_sb_setdisplay_sidebar_team_gold",
            "w427_sb_setdisplay_sidebar_team_gray",
            "w427_sb_setdisplay_sidebar_team_dark_gray",
            "w427_sb_setdisplay_sidebar_team_blue",
            "w427_sb_setdisplay_sidebar_team_green",
            "w427_sb_setdisplay_sidebar_team_aqua",
            "w427_sb_setdisplay_sidebar_team_red",
            "w427_sb_setdisplay_sidebar_team_light_purple",
            "w427_sb_setdisplay_sidebar_team_yellow",
            "w427_sb_setdisplay_sidebar_team_white",
            "w427_sb_setdisplay_empty_clear_list_fails",
            "w427_sb_setdisplay_empty_clear_sidebar_fails",
            "w427_sb_setdisplay_empty_clear_below_name_fails",
            "w427_sb_readonly_0_health",
            "w427_sb_readonly_1_xp",
            "w427_sb_readonly_2_level",
            "w427_sb_readonly_3_food",
            "w427_sb_readonly_4_air",
            "w427_sb_readonly_5_armor",
            "w427_sb_readonly_6_deathCount",
            "w427_sb_readonly_7_playerKillCount",
            "w427_sb_readonly_8_totalKillCount",
            "w427_sb_readonly_9_minecraft_custom_min",
            "w427_sb_readonly_10_minecraft_mined_mine",
            "w427_sb_readonly_11_minecraft_used_minec",
            "w427_sb_readonly_12_minecraft_crafted_mi",
            "w427_sb_readonly_13_minecraft_broken_min",
            "w427_sb_readonly_14_minecraft_picked_up_",
            "w427_sb_readonly_15_minecraft_dropped_mi",
            "w427_sb_readonly_16_minecraft_killed_min",
            "w427_sb_readonly_17_minecraft_killed_by_",
            "w427_sb_readonly_18_teamkill_red",
            "w427_sb_readonly_19_killedByTeam_blue",
            "w427_sb_writable_dummy_add",
            "w427_sb_writable_dummy_remove",
            "w427_sb_writable_trigger_set",
            "w427_sb_writable_trigger_add",
            "w427_sb_mod_rendertype_hearts",
            "w427_sb_mod_rendertype_integer",
            "w427_sb_mod_displayname_plain",
            "w427_sb_mod_displayname_json",
            "w427_sb_mod_autoupdate_true",
            "w427_sb_mod_autoupdate_false",
            "w427_sb_mod_nf_blank",
            "w427_sb_mod_nf_fixed",
            "w427_sb_mod_nf_styled",
            "w427_sb_mod_nf_clear",
            "w427_sb_mod_player_dn_set",
            "w427_sb_mod_player_dn_clear",
            "w427_sb_mod_player_nf_blank",
            "w427_sb_mod_player_nf_fixed",
            "w427_sb_mod_player_nf_styled",
            "w427_sb_mod_player_nf_clear",
            "w427_sb_obj_add_dup_fails",
            "w427_sb_obj_remove_missing_fails",
            "w427_sb_obj_list_counts_added",
            "w427_sb_players_list_counts_holders",
            "w427_sb_players_list_holder_count",
            "w427_sb_players_get_missing_fails",
            "w427_sb_players_reset_single_obj",
            "w427_sb_players_reset_wildcard_all",
            "w427_sb_players_add_returns_new_val",
            "w427_sb_cmp_eq_true",
            "w427_sb_cmp_eq_false",
            "w427_sb_cmp_lt_true",
            "w427_sb_cmp_lt_eq",
            "w427_sb_cmp_lt_gt",
            "w427_sb_cmp_le_lt",
            "w427_sb_cmp_le_eq",
            "w427_sb_cmp_le_gt",
            "w427_sb_cmp_gt_true",
            "w427_sb_cmp_gt_eq",
            "w427_sb_cmp_gt_lt",
            "w427_sb_cmp_ge_gt",
            "w427_sb_cmp_ge_eq",
            "w427_sb_cmp_ge_lt",
            "w427_sb_cmp_neg_lt",
            "w427_sb_cmp_neg_gt",
            "w427_sb_cmp_neg_eq",
            "w427_sb_cmp_min_lt_max",
            "w427_sb_range_exact_0",
            "w427_sb_range_exact_neg",
            "w427_sb_range_exact_miss",
            "w427_sb_range_closed_lo",
            "w427_sb_range_closed_mid",
            "w427_sb_range_closed_hi",
            "w427_sb_range_closed_under",
            "w427_sb_range_closed_over",
            "w427_sb_range_open_hi_ok",
            "w427_sb_range_open_hi_eq",
            "w427_sb_range_open_hi_miss",
            "w427_sb_range_open_lo_ok",
            "w427_sb_range_open_lo_eq",
            "w427_sb_range_open_lo_miss",
            "w427_sb_range_neg_range_in",
            "w427_sb_range_neg_range_out",
            "w427_sb_range_span_zero_in",
            "w427_sb_range_span_zero_lo",
            "w427_sb_range_span_zero_hi",
            "w427_sb_range_int_max",
            "w427_sb_range_int_min",
            "w427_sb_chain_add_rem_0",
            "w427_sb_chain_add_rem_1",
            "w427_sb_chain_add_rem_2",
            "w427_sb_chain_add_rem_3",
            "w427_sb_chain_add_rem_4",
            "w427_sb_chain_add_rem_5",
            "w427_sb_chain_add_rem_6",
            "w427_sb_chain_add_rem_7",
            "w427_sb_chain_add_rem_8",
            "w427_sb_chain_add_rem_9",
            "w427_sb_chain_add_rem_10",
            "w427_sb_chain_add_rem_11",
            "w427_sb_chain_add_rem_12",
            "w427_sb_chain_add_rem_13",
            "w427_sb_chain_add_rem_14",
            "w427_sb_chain_add_rem_15",
            "w427_sb_chain_add_rem_16",
            "w427_sb_chain_add_rem_17",
            "w427_sb_chain_add_rem_18",
            "w427_sb_chain_add_rem_19",
            "w427_sb_chain_add_rem_20",
            "w427_sb_chain_add_rem_21",
            "w427_sb_chain_add_rem_22",
            "w427_sb_chain_add_rem_23",
            "w427_sb_chain_add_rem_24",
            "w427_sb_chain_add_rem_25",
            "w427_sb_chain_add_rem_26",
            "w427_sb_chain_add_rem_27",
            "w427_sb_chain_add_rem_28",
            "w427_sb_chain_add_rem_29",
            "w427_sb_chain_add_rem_30",
            "w427_sb_chain_add_rem_31",
            "w427_sb_chain_add_rem_32",
            "w427_sb_chain_add_rem_33",
            "w427_sb_chain_add_rem_34",
            "w427_sb_chain_add_rem_35",
            "w427_sb_chain_add_rem_36",
            "w427_sb_chain_add_rem_37",
            "w427_sb_chain_add_rem_38",
            "w427_sb_chain_add_rem_39",
            "w427_sb_chain_add_rem_40",
            "w427_sb_chain_add_rem_41",
            "w427_sb_chain_add_rem_42",
            "w427_sb_chain_add_rem_43",
            "w427_sb_chain_add_rem_44",
            "w427_sb_chain_add_rem_45",
            "w427_sb_chain_add_rem_46",
            "w427_sb_chain_add_rem_47",
            "w427_sb_chain_add_rem_48",
            "w427_sb_chain_add_rem_49",
            "w427_sb_chain_add_rem_50",
            "w427_sb_chain_add_rem_51",
            "w427_sb_chain_add_rem_52",
            "w427_sb_chain_add_rem_53",
            "w427_sb_chain_add_rem_54",
            "w427_sb_chain_add_rem_55",
            "w427_sb_chain_add_rem_56",
            "w427_sb_chain_add_rem_57",
            "w427_sb_chain_add_rem_58",
            "w427_sb_chain_add_rem_59",
            "w427_sb_chain_add_rem_60",
            "w458_team_color_black",
            "w458_team_color_dark_blue",
            "w458_team_color_dark_green",
            "w458_team_color_dark_aqua",
            "w458_team_color_dark_red",
            "w458_team_color_dark_purple",
            "w458_team_color_gold",
            "w458_team_color_gray",
            "w458_team_color_dark_gray",
            "w458_team_color_blue",
            "w458_team_color_green",
            "w458_team_color_aqua",
            "w458_team_color_red",
            "w458_team_color_light_purple",
            "w458_team_color_yellow",
            "w458_team_color_white",
            "w458_team_color_reset",
            "w458_team_opt_friendlyFire_true",
            "w458_team_opt_friendlyFire_false",
            "w458_team_opt_seeFriendlyInvisibles_true",
            "w458_team_opt_seeFriendlyInvisibles_false",
            "w458_team_opt_nametagVisibility_always",
            "w458_team_opt_nametagVisibility_never",
            "w458_team_opt_nametagVisibility_hideForOtherTeams",
            "w458_team_opt_nametagVisibility_hideForOwnTeam",
            "w458_team_opt_deathMessageVisibility_always",
            "w458_team_opt_deathMessageVisibility_never",
            "w458_team_opt_deathMessageVisibility_hideForOtherTeams",
            "w458_team_opt_deathMessageVisibility_hideForOwnTeam",
            "w458_team_opt_collisionRule_always",
            "w458_team_opt_collisionRule_never",
            "w458_team_opt_collisionRule_pushOtherTeams",
            "w458_team_opt_collisionRule_pushOwnTeam",
            "w458_team_prefix_plain",
            "w458_team_prefix_color",
            "w458_team_prefix_bold",
            "w458_team_prefix_empty",
            "w458_team_suffix_plain",
            "w458_team_suffix_color",
            "w458_team_suffix_empty",
            "w458_team_displayName_plain",
            "w458_team_displayName_color",
            "w458_team_add_dup_fail",
            "w458_team_add_with_disp",
            "w458_team_remove_missing_fail",
            "w458_team_list_count_delta",
            "w458_team_list_after_remove",
            "w458_team_list_members_zero",
            "w458_team_join_one_fake",
            "w458_team_join_two_fakes",
            "w458_team_join_idempotent_ret",
            "w458_team_reassign_moves",
            "w458_team_leave_removes",
            "w458_team_leave_teamless_ret",
            "w458_team_empty_populated",
            "w458_team_empty_already_empty_fail",
            "w458_team_join_entities_multi",
            "w458_team_sel_match_exact",
            "w458_team_sel_neg_other",
            "w458_team_sel_neg_same_excludes",
            "w458_team_sel_empty_matches_noteam",
            "w458_team_sel_empty_excludes_inteam",
            "w458_team_sel_notempty_matches_inteam",
            "w458_team_sel_notempty_excludes_noteam",
            "w458_team_remove_clears_member",
            "w458_team_sel_nonexistent_empty",
            "w458_team_sel_neg_nonexistent_matches",
            "w458_team_join_self_bot",
            "w458_team_leave_self_bot",
            "w458_team_sel_count_split",
            "w458_team_modify_missing_team_fail",
            "w458_team_join_missing_team_fail",
            "w458_team_list_missing_team_fail",
            "w458_team_empty_missing_team_fail",
            "w458_team_name_dots_hyphens",
            "w458_team_join_default_self",
            "w458_team_rejoin_after_empty",
            "w458_team_leave_multi_entities",
            "w458_team_modify_color_twice",
            "w458_team_modify_ff_toggle",
            "w458_team_modify_prefix_json_trans",
            "w458_team_modify_suffix_json_key",
            "w458_team_modify_bad_color_parse_fail",
            "w458_team_modify_bad_collision_parse_fail",
            "w458_team_modify_bad_nametag_parse_fail",
            "w458_team_modify_bad_death_parse_fail",
            "w458_team_join_empty_sel_fail",
            "w458_team_leave_empty_sel_fail",
            "w458_team_sel_double_neg_same",
            "w458_team_entity_nbt_persists",
            "w458_tag_add_new_ret1",
            "w458_tag_add_dup_fail",
            "w458_tag_remove_present_ret1",
            "w458_tag_remove_absent_fail",
            "w458_tag_list_count_zero",
            "w458_tag_list_count_one",
            "w458_tag_list_count_three",
            "w458_tag_list_after_remove",
            "w458_tag_multi_partial_add",
            "w458_tag_multi_partial_remove",
            "w458_tag_multi_all_add",
            "w458_tag_multi_all_dup_fail",
            "w458_tag_multi_list_sum",
            "w458_tag_sel_empty_matches_untagged",
            "w458_tag_sel_empty_excludes_tagged",
            "w458_tag_sel_notempty_matches_tagged",
            "w458_tag_sel_notempty_excludes_untagged",
            "w458_tag_sel_and_two",
            "w458_tag_sel_and_missing",
            "w458_tag_sel_pos_and_neg",
            "w458_tag_sel_pos_and_neg_excl",
            "w458_tag_sel_double_neg",
            "w458_tag_sel_case_sensitive",
            "w458_tag_player_add_remove",
            "w458_tag_readd_after_remove",
            "w458_tag_sel_empty_target_fail",
            "w458_tag_nbt_reflects_add",
            "w458_tag_name_dots",
            "w458_tag_name_hyphen",
            "w458_tag_name_under",
            "w458_tag_name_digits",
            "w458_tag_name_upper",
            "w458_tag_name_plus",
            "w458_tag_name_mixed",
            "w458_tag_name_long",
            "w458_bb_color_blue",
            "w458_bb_color_green",
            "w458_bb_color_pink",
            "w458_bb_color_purple",
            "w458_bb_color_red",
            "w458_bb_color_white",
            "w458_bb_color_yellow",
            "w458_bb_style_progress",
            "w458_bb_style_notched_6",
            "w458_bb_style_notched_10",
            "w458_bb_style_notched_12",
            "w458_bb_style_notched_20",
            "w458_bb_add_dup_fail",
            "w458_bb_remove_missing_fail",
            "w458_bb_list_delta",
            "w458_bb_default_val_0",
            "w458_bb_default_max_100",
            "w458_bb_default_visible_1",
            "w458_bb_default_players_0",
            "w458_bb_set_val_50",
            "w458_bb_set_val_over_max",
            "w458_bb_set_val_neg_parse_fail",
            "w458_bb_set_val_same_fail",
            "w458_bb_set_max_1",
            "w458_bb_set_max_1000",
            "w458_bb_set_max_0_parse_fail",
            "w458_bb_set_max_same_fail",
            "w458_bb_set_vis_false",
            "w458_bb_set_vis_same_true_fail",
            "w458_bb_set_vis_toggle_back",
            "w458_bb_set_players_self",
            "w458_bb_set_players_clear",
            "w458_bb_set_players_same_fail",
            "w458_bb_set_players_empty_already_fail",
            "w458_bb_set_color_same_fail",
            "w458_bb_set_style_same_fail",
            "w458_bb_set_name_json",
            "w458_bb_set_name_same_fail",
            "w458_bb_get_missing_fail",
            "w458_bb_set_missing_fail",
            "w458_bb_default_ns_minecraft",
            "w458_bb_set_val_ret_new_val",
            "w458_bb_set_max_ret_new_max",
            "w458_bb_val_kept_after_max_shrink",
            "w458_bb_add_ret_total_count",
            "w458_bb_remove_ret_remaining",
            "w458_bb_set_players_ret_count",
            "w458_bb_set_vis_ret_0",
            "w458_bb_set_vis_ret_1",
            "w458_bb_readd_after_remove",
            "w458_trig_enable_and_bare",
            "w458_trig_add_pos",
            "w458_trig_add_neg",
            "w458_trig_add_zero",
            "w458_trig_set_pos",
            "w458_trig_set_neg",
            "w458_trig_set_zero",
            "w458_trig_without_enable_fails",
            "w458_trig_second_use_locked_fails",
            "w458_trig_reenable_allows_add",
            "w458_trig_reenable_allows_set",
            "w458_trig_enable_on_dummy_fails",
            "w458_trig_on_dummy_fails",
            "w458_trig_on_missing_fails",
            "w458_trig_enable_dup_fails",
            "w458_trig_reset_clears_enable",
            "w458_trig_bare_ret_new_score",
            "w458_trig_add_ret_new_score",
            "w458_trig_set_ret_new_score",
            "w458_trig_enable_init_score_0",
            "w458_trig_enable_preserves_existing",
            "w458_trig_nonplayer_as_entity_fails",
            "w458_trig_enable_ret_1",
            "w458_trig_add_after_set_preserves",
            "w458_trig_set_neg_ret",
            "w458_ret_0_res",
            "w458_ret_0_suc",
            "w458_ret_1_res",
            "w458_ret_1_suc",
            "w458_ret_42_res",
            "w458_ret_neg7_res",
            "w458_ret_neg7_suc",
            "w458_ret_max_i32",
            "w458_ret_min_i32",
            "w458_ret_fail_res",
            "w458_ret_fail_suc",
            "w458_ret_run_get_res",
            "w458_ret_run_get_suc",
            "w458_ret_run_fail_res",
            "w458_ret_run_fail_suc",
            "w458_ret_run_nested",
            "w458_ret_run_nested_fail",
            "w458_ret_run_if_score_true",
            "w458_ret_run_if_score_false",
            "w458_ret_run_data_get",
            "w458_store_bb_res_val",
            "w458_store_bb_res_max",
            "w458_store_bb_suc_val",
            "w458_store_bb_suc_fail",
            "w458_store_bb_max_clamp1",
            "w458_store_bb_val_neg_clamp0",
            "w458_store_stor_byte",
            "w458_store_stor_short",
            "w458_store_stor_int",
            "w458_store_stor_long",
            "w458_store_stor_float_scale",
            "w458_store_stor_double_scale",
            "w458_store_stor_neg_scale",
            "w458_store_stor_suc_1",
            "w458_store_stor_suc_0",
            "w458_store_stor_nested_create",
            "w458_store_stor_byte_wrap",
            "w458_store_stor_double_both",
            "w458_store_dual_res_and_stor",
            "w458_store_dual_fail_both",
            "w458_store_entity_fire",
            "w458_store_entity_invuln_byte",
            "w458_store_entity_marker_data",
            "w458_store_block_furnace_burn",
            "w458_store_block_cmd_success",
            "w458_store_block_jukebox_tick",
            "w458_store_score_as_multi_last_wins",
            "w458_store_score_before_if_false",
            "w458_store_score_after_if_false_unchanged",
            "w458_store_suc_before_if_false",
            "w489_num_byte_pos",
            "w489_num_byte_neg",
            "w489_num_byte_max",
            "w489_num_byte_min",
            "w489_num_bool_true",
            "w489_num_bool_false",
            "w489_num_short_pos",
            "w489_num_short_neg",
            "w489_num_short_max",
            "w489_num_short_min",
            "w489_num_int_pos",
            "w489_num_int_neg",
            "w489_num_int_max",
            "w489_num_int_min",
            "w489_num_long_pos",
            "w489_num_long_neg",
            "w489_num_float_pos",
            "w489_num_float_neg",
            "w489_num_float_zero",
            "w489_num_float_sci",
            "w489_num_double_pos",
            "w489_num_double_neg",
            "w489_num_double_bare",
            "w489_num_double_sci",
            "w489_num_scale_half_pos",
            "w489_num_scale_half_neg",
            "w489_num_scale_tenth_pos",
            "w489_num_scale_tenth_neg",
            "w489_num_scale_neg1",
            "w489_num_scale_neg2",
            "w489_num_scale_zero",
            "w489_num_scale_100",
            "w489_num_scale_1000",
            "w489_num_scale_exact_int",
            "w489_num_float_floor_pos",
            "w489_num_float_floor_neg",
            "w489_num_double_floor_pos",
            "w489_num_double_floor_neg",
            "w489_num_byte_upper_B",
            "w489_num_short_upper_S",
            "w489_num_long_lower_l",
            "w489_num_float_upper_F",
            "w489_num_double_upper_D",
            "w489_num_scale_quarter",
            "w489_num_scale_neg_half",
            "w489_merge_new_key",
            "w489_merge_overwrite_key",
            "w489_merge_deep_preserve",
            "w489_merge_4level",
            "w489_merge_empty_noop",
            "w489_merge_replace_int_with_str",
            "w489_merge_replace_str_with_list",
            "w489_merge_replace_list_with_comp",
            "w489_merge_list_replaces_not_appends",
            "w489_merge_quoted_key_space",
            "w489_merge_quoted_key_dot",
            "w489_merge_quoted_key_colon",
            "w489_merge_single_quoted_str",
            "w489_merge_escaped_quote",
            "w489_merge_escaped_backslash",
            "w489_merge_compound_len_get",
            "w489_merge_empty_compound_len_0",
            "w489_merge_str_len_get",
            "w489_merge_empty_str_len_0",
            "w489_merge_list_len_get",
            "w489_merge_empty_list_len_0",
            "w489_merge_filter_root_match",
            "w489_merge_filter_root_mismatch",
            "w489_merge_remove_key_ret_1",
            "w489_merge_remove_missing_fail",
            "w489_merge_get_missing_fail",
            "w489_merge_get_scale_on_str_fail",
            "w489_merge_get_scale_on_list_fail",
            "w489_merge_get_scale_on_comp_fail",
            "w489_merge_unquoted_value_str",
            "w489_mod_set_val_new",
            "w489_mod_set_val_same_fail",
            "w489_mod_set_val_diff_ok",
            "w489_mod_set_from_storage",
            "w489_mod_set_from_deep_copy",
            "w489_mod_set_from_missing_fail",
            "w489_mod_merge_val_compound",
            "w489_mod_merge_val_same_fail",
            "w489_mod_merge_non_comp_fail",
            "w489_mod_merge_from_storage",
            "w489_mod_append_to_empty",
            "w489_mod_append_creates_list",
            "w489_mod_append_order",
            "w489_mod_prepend_order",
            "w489_mod_prepend_creates_list",
            "w489_mod_append_from_single",
            "w489_mod_append_from_list_elems",
            "w489_mod_prepend_from_list_elems",
            "w489_mod_insert_0",
            "w489_mod_insert_mid",
            "w489_mod_insert_end",
            "w489_mod_insert_neg1_appends",
            "w489_mod_insert_neg2_before_last",
            "w489_mod_insert_oob_pos_fail",
            "w489_mod_insert_oob_neg_fail",
            "w489_mod_insert_from_storage",
            "w489_mod_append_on_int_fail",
            "w489_mod_prepend_on_comp_fail",
            "w489_mod_set_nested_autocreate",
            "w489_mod_set_all_list_elems",
            "w489_mod_set_all_ret_changed",
            "w489_mod_merge_all_list_comps",
            "w489_mod_set_subkey_all_elems",
            "w489_mod_set_multi_source_fail",
            "w489_mod_set_single_from_1elem_wildcard",
            "w489_mod_append_type_mismatch_fail",
            "w489_mod_prepend_type_mismatch_fail",
            "w489_mod_insert_type_mismatch_fail",
            "w489_mod_set_elem_type_mismatch_fail",
            "w489_mod_set_1elem_list_change_type",
            "w489_mod_append_self_list",
            "w489_mod_append_nested_list",
            "w489_mod_set_storage_root_merge",
            "w489_mod_set_over_existing_list_elem",
            "w489_mod_set_neg_index_elem",
            "w489_list_get_0",
            "w489_list_get_1",
            "w489_list_get_2",
            "w489_list_get_neg1",
            "w489_list_get_neg2",
            "w489_list_get_neg3",
            "w489_list_get_oob_pos_fail",
            "w489_list_get_oob_neg_fail",
            "w489_list_get_empty_0_fail",
            "w489_list_remove_0",
            "w489_list_remove_mid",
            "w489_list_remove_neg1",
            "w489_list_remove_neg2",
            "w489_list_remove_all_wildcard",
            "w489_list_remove_empty_wildcard_fail",
            "w489_list_remove_oob_fail",
            "w489_list_if_data_wildcard_nonempty",
            "w489_list_if_data_wildcard_empty",
            "w489_list_if_data_count_wildcard",
            "w489_list_nested_2d_get",
            "w489_list_nested_2d_neg",
            "w489_list_nested_2d_set",
            "w489_list_nested_2d_remove",
            "w489_list_of_str_get_len",
            "w489_list_of_comp_get_field",
            "w489_list_of_comp_set_field",
            "w489_list_of_comp_remove_field",
            "w489_list_of_comp_remove_field_all",
            "w489_list_retype_after_empty",
            "w489_list_get_wildcard_multi_fail",
            "w489_list_get_wildcard_single_ok",
            "w489_list_insert_into_empty_0",
            "w489_list_insert_into_empty_neg1",
            "w489_list_insert_into_empty_1_fail",
            "w489_list_append_empty_wildcard_fail",
            "w489_list_nested_3d_get",
            "w489_list_nbt_match_subset_order",
            "w489_list_nbt_match_missing_elem",
            "w489_list_nbt_match_empty_subset",
            "w489_list_nbt_match_empty_on_empty",
            "w489_filt_get_single",
            "w489_filt_get_none_fail",
            "w489_filt_get_multi_fail",
            "w489_filt_if_data_exists",
            "w489_filt_if_data_absent",
            "w489_filt_multi_key",
            "w489_filt_nested_comp",
            "w489_filt_set_field",
            "w489_filt_set_multi_matches",
            "w489_filt_merge_match",
            "w489_filt_remove_elem",
            "w489_filt_remove_multi",
            "w489_filt_remove_none_fail",
            "w489_filt_remove_subkey",
            "w489_filt_append_from_filtered",
            "w489_filt_empty_brace_matches_all",
            "w489_filt_byte_vs_int_strict",
            "w489_filt_append_to_sublist",
            "w489_filt_chained_two_levels",
            "w489_filt_create_missing_comp_on_set",
            "w489_filt_string_match",
            "w489_filt_list_inside_filter",
            "w489_filt_on_non_comp_list_empty",
            "w489_filt_root_compound_match",
            "w489_filt_root_compound_mismatch",
            "w489_barr_len",
            "w489_barr_get_0",
            "w489_barr_get_neg1",
            "w489_barr_append_byte",
            "w489_barr_prepend_byte",
            "w489_barr_insert_byte",
            "w489_barr_remove_elem",
            "w489_barr_append_int_fail",
            "w489_barr_empty",
            "w489_iarr_len",
            "w489_iarr_get_1",
            "w489_iarr_get_neg1",
            "w489_iarr_append_int",
            "w489_iarr_set_elem",
            "w489_iarr_remove_all",
            "w489_iarr_append_byte_fail",
            "w489_iarr_empty",
            "w489_larr_len",
            "w489_larr_get_0",
            "w489_larr_get_neg1",
            "w489_larr_append_long",
            "w489_larr_prepend_long",
            "w489_larr_remove_elem",
            "w489_larr_append_int_fail",
            "w489_larr_empty",
            "w489_str_full",
            "w489_str_start_2",
            "w489_str_start_0_end_3",
            "w489_str_start_1_end_4",
            "w489_str_neg_start",
            "w489_str_neg_end",
            "w489_str_both_neg",
            "w489_str_equal_bounds_empty",
            "w489_str_inverted_bounds_fail",
            "w489_str_start_beyond_len_clamp",
            "w489_str_end_beyond_len_clamp",
            "w489_str_neg_before_0_clamp",
            "w489_str_from_int_stringify",
            "w489_str_from_compound_stringify",
            "w489_str_append_to_list",
            "w489_str_prepend_to_list",
            "w489_str_insert_to_list",
            "w489_str_from_entity_tag",
            "w489_str_from_block_cmd",
            "w489_str_missing_path_fail",
            "w489_be_chest_merge_lock",
            "w489_be_chest_remove_lock",
            "w489_be_barrel_custom_name",
            "w489_be_cmd_block_set_cmd",
            "w489_be_furnace_cooktime_get",
            "w489_be_non_be_get_fail",
            "w489_be_non_be_merge_fail",
            "w489_be_chest_copy_to_storage",
            "w489_be_hopper_transfer_cooldown",
            "w489_be_sign_waxed_merge",
            "w489_ent_marker_data_merge",
            "w489_ent_marker_data_remove",
            "w489_ent_as_no_gravity_toggle",
            "w489_ent_as_small_toggle",
            "w489_ent_as_pos_y_get",
            "w489_ent_player_merge_fail",
            "w489_ent_player_modify_fail",
            "w489_ent_player_remove_fail",
            "w489_ent_player_get_ok",
            "w489_ent_pig_saddle_merge",
            "w520_comp_max_stack_1",
            "w520_comp_max_stack_16",
            "w520_comp_max_stack_99",
            "w520_comp_max_damage_500",
            "w520_comp_damage_10",
            "w520_comp_damage_0",
            "w520_comp_unbreakable",
            "w520_comp_unbreakable_no_tip",
            "w520_comp_custom_name_plain",
            "w520_comp_custom_name_color",
            "w520_comp_item_name_plain",
            "w520_comp_lore_one",
            "w520_comp_lore_two",
            "w520_comp_rarity_common",
            "w520_comp_rarity_uncommon",
            "w520_comp_rarity_rare",
            "w520_comp_rarity_epic",
            "w520_comp_ench_sharp5",
            "w520_comp_ench_multi",
            "w520_comp_ench_levels_obj",
            "w520_comp_stored_ench",
            "w520_comp_custom_data_int",
            "w520_comp_custom_data_str",
            "w520_comp_custom_data_nested",
            "w520_comp_custom_model_data",
            "w520_comp_glint_true",
            "w520_comp_glint_false",
            "w520_comp_fire_resistant",
            "w520_comp_hide_tooltip",
            "w520_comp_hide_add_tooltip",
            "w520_comp_repair_cost_5",
            "w520_comp_map_id_7",
            "w520_comp_base_color_red",
            "w520_comp_base_color_cyan",
            "w520_comp_ominous_amp_0",
            "w520_comp_ominous_amp_4",
            "w520_comp_potion_water",
            "w520_comp_potion_swift",
            "w520_comp_potion_custom_col",
            "w520_comp_dyed_color_int",
            "w520_comp_dyed_color_obj",
            "w520_comp_food_comp",
            "w520_comp_note_block_sound",
            "w520_comp_intangible_proj",
            "w520_comp_rm_max_damage",
            "w520_comp_rm_damage",
            "w520_comp_rm_food",
            "w520_comp_rm_rarity",
            "w520_comp_rm_attr_mods",
            "w520_comp_multi_comp_combo",
            "w520_comp_max_stack_0_fail",
            "w520_comp_max_stack_100_fail",
            "w520_comp_damage_neg_fail",
            "w520_comp_ominous_5_fail",
            "w520_comp_pred_custom_data_sub",
            "w520_comp_pred_custom_data_sub_miss",
            "w520_comp_pred_ench_sub",
            "w520_comp_pred_ench_sub_miss",
            "w520_comp_pred_damage_range",
            "w520_comp_pred_count_exact",
            "w520_comp_pred_count_range",
            "w520_comp_pred_count_miss",
            "w520_comp_pred_wildcard_item",
            "w520_comp_pred_tag_with_comp",
            "w520_comp_pred_or_pipe",
            "w520_comp_pred_negated",
            "w520_comp_pred_presence_only",
            "w520_comp_pred_absence_only",
            "w520_comp_if_items_returns_count",
            "w520_comp_bundle_contents",
            "w520_item_chest_slot0",
            "w520_item_chest_slot26",
            "w520_item_chest_slot27_fail",
            "w520_item_barrel_slot10",
            "w520_item_hopper_slot0",
            "w520_item_hopper_slot4",
            "w520_item_hopper_slot5_fail",
            "w520_item_dropper_slot8",
            "w520_item_dispenser_slot0",
            "w520_item_shulker_slot0",
            "w520_item_furnace_slot0",
            "w520_item_furnace_slot1",
            "w520_item_furnace_slot2",
            "w520_item_furnace_slot3_fail",
            "w520_item_brewing_slot4",
            "w520_item_crafter_slot0",
            "w520_item_noncontainer_fail",
            "w520_item_ent_hotbar0",
            "w520_item_ent_hotbar8",
            "w520_item_ent_inv0",
            "w520_item_ent_inv26",
            "w520_item_ent_offhand",
            "w520_item_ent_mainhand",
            "w520_item_ent_head",
            "w520_item_ent_chest",
            "w520_item_ent_legs",
            "w520_item_ent_feet",
            "w520_item_ent_enderchest0",
            "w520_item_ent_enderchest_clear",
            "w520_item_as_mainhand",
            "w520_item_as_offhand",
            "w520_item_as_armor_head",
            "w520_item_as_inv_fail",
            "w520_item_copy_block_to_block",
            "w520_item_copy_block_to_ent",
            "w520_item_copy_ent_to_block",
            "w520_item_copy_ent_to_ent",
            "w520_item_copy_empty_clears_dst",
            "w520_item_replace_with_air_clears",
            "w520_item_replace_count_64",
            "w520_item_replace_count_exceed_max_fail",
            "w520_item_replace_count_exceed_pearl_fail",
            "w520_item_replace_count_99_custom_max",
            "w520_item_replace_multi_ent_ret",
            "w520_item_replace_block_ret_1",
            "w520_item_replace_overwrites_prev",
            "w520_item_chest_wildcard_match",
            "w520_item_chest_wildcard_count",
            "w520_item_ent_contents_star",
            "w520_item_ent_armor_star",
            "w520_item_ent_weapon_star",
            "w520_item_give_multi_stacks",
            "w520_item_give_unstackable_3",
            "w520_item_give_pearl_20",
            "w520_item_give_ret_target_count",
            "w520_item_copy_self_slot",
            "w520_item_chest_minecart_slot0",
            "w520_item_hopper_minecart_slot4",
            "w520_item_horse_saddle",
            "w520_item_horse_armor",
            "w520_clear_all_ret",
            "w520_clear_empty_fail",
            "w520_clear_dryrun_0_keeps",
            "w520_clear_dryrun_missing_fail",
            "w520_clear_partial_exact",
            "w520_clear_partial_exceeds_have",
            "w520_clear_offhand_included",
            "w520_clear_armor_included",
            "w520_clear_comp_custom_data",
            "w520_clear_comp_rarity",
            "w520_clear_comp_unbreakable",
            "w520_clear_comp_negated",
            "w520_clear_comp_wildcard_item",
            "w520_clear_comp_damage_exact",
            "w520_clear_comp_damage_range",
            "w520_clear_comp_ench_sub",
            "w520_clear_comp_custom_model",
            "w520_clear_comp_partial_across_slots",
            "w520_clear_wildcard_all_dryrun",
            "w520_clear_wildcard_partial",
            "w520_clear_other_item_untouched",
            "w520_clear_comp_fire_resistant",
            "w520_clear_comp_glint_override",
            "w520_clear_comp_repair_cost",
            "w520_clear_comp_map_id",
            "w520_clear_tag_planks",
            "w520_clear_tag_logs",
            "w520_clear_tag_wool",
            "w520_clear_tag_swords",
            "w520_clear_tag_pickaxes",
            "w520_clear_tag_axes",
            "w520_clear_tag_shovels",
            "w520_clear_tag_hoes",
            "w520_clear_tag_arrows",
            "w520_clear_tag_coals",
            "w520_clear_tag_fishes",
            "w520_clear_tag_buttons",
            "w520_clear_tag_doors",
            "w520_clear_tag_boats",
            "w520_clear_tag_rails",
            "w520_clear_tag_sand",
            "w520_clear_tag_beds",
            "w520_clear_tag_signs",
            "w520_clear_tag_leaves",
            "w520_clear_tag_banners",
            "w520_ench_ok_sword_sharp5",
            "w520_ench_ok_sword_smite5",
            "w520_ench_ok_sword_boa5",
            "w520_ench_ok_sword_fire2",
            "w520_ench_ok_sword_kb2",
            "w520_ench_ok_sword_loot3",
            "w520_ench_ok_sword_sweep3",
            "w520_ench_ok_sword_unb3",
            "w520_ench_ok_sword_mend1",
            "w520_ench_ok_sword_vanish1",
            "w520_ench_ok_pick_eff5",
            "w520_ench_ok_pick_silk1",
            "w520_ench_ok_pick_fort3",
            "w520_ench_ok_axe_sharp5",
            "w520_ench_ok_axe_eff5",
            "w520_ench_ok_shovel_silk1",
            "w520_ench_ok_hoe_fort3",
            "w520_ench_ok_bow_power5",
            "w520_ench_ok_bow_punch2",
            "w520_ench_ok_bow_flame1",
            "w520_ench_ok_bow_inf1",
            "w520_ench_ok_bow_mend1",
            "w520_ench_ok_xbow_qc3",
            "w520_ench_ok_xbow_multi1",
            "w520_ench_ok_xbow_pierce4",
            "w520_ench_ok_trident_imp5",
            "w520_ench_ok_trident_loy3",
            "w520_ench_ok_trident_rip3",
            "w520_ench_ok_trident_chan1",
            "w520_ench_ok_mace_dens5",
            "w520_ench_ok_mace_breach4",
            "w520_ench_ok_mace_wb3",
            "w520_ench_ok_mace_fire2",
            "w520_ench_ok_helm_prot4",
            "w520_ench_ok_helm_resp3",
            "w520_ench_ok_helm_aqua1",
            "w520_ench_ok_chest_thorns3",
            "w520_ench_ok_legs_swift3",
            "w520_ench_ok_boots_ff4",
            "w520_ench_ok_boots_ds3",
            "w520_ench_ok_boots_fw2",
            "w520_ench_ok_boots_ss3",
            "w520_ench_ok_elytra_unb3",
            "w520_ench_ok_elytra_mend1",
            "w520_ench_ok_elytra_bind1",
            "w520_ench_ok_rod_lots3",
            "w520_ench_ok_rod_lure3",
            "w520_ench_ok_shield_unb3",
            "w520_ench_ok_shears_eff5",
            "w520_ench_ok_sword_lvl0_ok",
            "w520_ench_fail_empty_hand",
            "w520_ench_fail_stick_sharp",
            "w520_ench_fail_sword_over_max",
            "w520_ench_fail_sword_neg_lvl",
            "w520_ench_fail_pick_sharp",
            "w520_ench_fail_bow_sharp",
            "w520_ench_fail_xbow_power",
            "w520_ench_fail_elytra_prot",
            "w520_ench_fail_helm_ff",
            "w520_ench_fail_boots_resp",
            "w520_ench_fail_boots_swift",
            "w520_ench_fail_sword_sharp_vs_smite",
            "w520_ench_fail_sword_smite_vs_boa",
            "w520_ench_fail_pick_silk_vs_fort",
            "w520_ench_fail_bow_inf_vs_mend",
            "w520_ench_fail_xbow_multi_vs_pierce",
            "w520_ench_fail_trident_loy_vs_rip",
            "w520_ench_fail_trident_chan_vs_rip",
            "w520_ench_fail_mace_dens_vs_breach",
            "w520_ench_fail_mace_dens_vs_smite",
            "w520_ench_fail_armor_prot_vs_fire",
            "w520_ench_fail_armor_blast_vs_proj",
            "w520_ench_fail_boots_ds_vs_fw",
            "w520_ench_fail_sword_dup_sharp",
            "w520_ench_fail_mace_sharp_incompat",
            "w551_etag_undead_zombie",
            "w551_etag_undead_pig",
            "w551_etag_arthropod_spider",
            "w551_etag_arthropod_cow",
            "w551_etag_aquatic_squid",
            "w551_etag_aquatic_sheep",
            "w551_etag_illager_vindicator",
            "w551_etag_illager_villager",
            "w551_etag_raiders_pillager",
            "w551_etag_raiders_iron_golem",
            "w551_etag_skeletons_bogged",
            "w551_etag_skeletons_stray",
            "w551_etag_skeletons_zombie",
            "w551_etag_zombies_husk",
            "w551_etag_zombies_drowned",
            "w551_etag_zombies_skeleton",
            "w551_etag_freeze_immune_stray",
            "w551_etag_freeze_immune_polar",
            "w551_etag_freeze_immune_pig",
            "w551_etag_powder_snow_fox",
            "w551_etag_powder_snow_rabbit",
            "w551_etag_fall_immune_chicken",
            "w551_etag_fall_immune_golem",
            "w551_etag_fall_immune_cow",
            "w551_etag_smite_wither_skel",
            "w551_etag_boa_bee",
            "w551_etag_impaling_guardian",
            "w551_etag_breathe_uw_turtle",
            "w551_etag_frog_food_slime",
            "w551_etag_deflect_breeze",
            "w551_attr_pbase_max_health",
            "w551_attr_pbase_armor",
            "w551_attr_pbase_armor_toughness",
            "w551_attr_pbase_attack_damage",
            "w551_attr_pbase_attack_speed",
            "w551_attr_pbase_knockback_res",
            "w551_attr_pbase_luck",
            "w551_attr_pbase_scale",
            "w551_attr_pbase_step_height",
            "w551_attr_pbase_gravity",
            "w551_attr_pbase_safe_fall",
            "w551_attr_pbase_fall_mult",
            "w551_attr_pbase_jump_strength",
            "w551_attr_pbase_block_break_spd",
            "w551_attr_pbase_block_reach",
            "w551_attr_pbase_entity_reach",
            "w551_attr_pbase_mining_eff",
            "w551_attr_pbase_sneak_spd",
            "w551_attr_pbase_submerged_mine",
            "w551_attr_pbase_sweeping_ratio",
            "w551_attr_pbase_burn_time",
            "w551_attr_pbase_expl_kb_res",
            "w551_attr_pbase_move_eff",
            "w551_attr_pbase_oxygen_bonus",
            "w551_attr_pbase_water_move_eff",
            "w551_attr_set_max_health_40",
            "w551_attr_set_armor_12",
            "w551_attr_set_toughness_6",
            "w551_attr_set_kb_res_half",
            "w551_attr_set_scale_2",
            "w551_attr_set_scale_half",
            "w551_attr_set_step_2",
            "w551_attr_set_gravity_0",
            "w551_attr_set_safe_fall_10",
            "w551_attr_set_fall_mult_2",
            "w551_attr_set_move_spd_half",
            "w551_attr_set_burn_time_half",
            "w551_attr_set_expl_kb_1",
            "w551_attr_set_move_eff_1",
            "w551_attr_set_oxygen_bonus_5",
            "w551_attr_set_water_eff_1",
            "w551_attr_set_jump_1",
            "w551_attr_set_follow_range_64",
            "w551_attr_set_absorption_10",
            "w551_attr_set_attack_dmg_9",
            "w551_attr_mod_add_val",
            "w551_attr_mod_add_neg_val",
            "w551_attr_mod_mult_base_50",
            "w551_attr_mod_mult_base_two_sum",
            "w551_attr_mod_mult_total_50",
            "w551_attr_mod_mult_total_two_compound",
            "w551_attr_mod_order_add_then_mb_then_mt",
            "w551_attr_mod_remove_restores",
            "w551_attr_mod_value_get",
            "w551_attr_mod_clamp_max_30",
            "w551_attr_mod_clamp_min_0",
            "w551_attr_mod_base_unchanged_by_mod",
            "w551_attr_mod_dup_id_fail",
            "w551_attr_mod_remove_missing_fail",
            "w551_attr_mod_val_get_missing_fail",
            "w551_attr_mod_readd_after_remove",
            "w551_attr_mod_unsupported_attr_fail",
            "w551_attr_mod_scale_clamp_min",
            "w551_attr_mod_scale_clamp_max",
            "w551_attr_mod_max_hp_clamp_min",
            "w551_attr_mod_max_hp_clamp_max",
            "w551_attr_mod_kb_res_clamp_1",
            "w551_attr_mod_toughness_clamp_20",
            "w551_attr_mod_step_clamp_10",
            "w551_attr_mod_gravity_clamp_neg1",
            "w551_attr_mod_gravity_clamp_pos1",
            "w551_attr_mod_burn_clamp_0",
            "w551_attr_mod_move_eff_clamp_1",
            "w551_attr_mod_water_eff_clamp_1",
            "w551_attr_mod_expl_kb_clamp_1",
            "w551_attr_mod_get_default_pig_hp",
            "w551_attr_mod_base_set_returns_1",
            "w551_attr_mod_add_two_diff_ids",
            "w551_attr_mod_mult_total_neg_half",
            "w551_attr_mod_nonliving_fail",
            "w551_eff_give_speed",
            "w551_eff_give_slowness",
            "w551_eff_give_haste",
            "w551_eff_give_mining_fatigue",
            "w551_eff_give_strength",
            "w551_eff_give_jump_boost",
            "w551_eff_give_nausea",
            "w551_eff_give_regeneration",
            "w551_eff_give_resistance",
            "w551_eff_give_fire_resistance",
            "w551_eff_give_water_breathing",
            "w551_eff_give_invisibility",
            "w551_eff_give_blindness",
            "w551_eff_give_night_vision",
            "w551_eff_give_hunger",
            "w551_eff_give_weakness",
            "w551_eff_give_poison",
            "w551_eff_give_wither",
            "w551_eff_give_health_boost",
            "w551_eff_give_absorption",
            "w551_eff_give_glowing",
            "w551_eff_give_levitation",
            "w551_eff_give_luck",
            "w551_eff_give_unluck",
            "w551_eff_give_slow_falling",
            "w551_eff_give_conduit_power",
            "w551_eff_give_dolphins_grace",
            "w551_eff_give_bad_omen",
            "w551_eff_give_hero_of_the_village",
            "w551_eff_give_darkness",
            "w551_eff_give_trial_omen",
            "w551_eff_give_raid_omen",
            "w551_eff_give_wind_charged",
            "w551_eff_give_weaving",
            "w551_eff_give_oozing",
            "w551_eff_give_infested",
            "w551_eff_infinite",
            "w551_eff_amp_255",
            "w551_eff_amp_256_parse_fail",
            "w551_eff_dur_0_parse_fail",
            "w551_eff_hide_particles_true",
            "w551_eff_hide_particles_false",
            "w551_eff_overwrite_higher_amp",
            "w551_eff_lower_amp_kept_higher",
            "w551_eff_same_amp_longer_dur",
            "w551_eff_clear_single",
            "w551_eff_clear_all",
            "w551_eff_clear_absent_fail",
            "w551_eff_clear_all_empty_fail",
            "w551_eff_clear_ret_count",
            "w551_eff_zombie_poison_immune",
            "w551_eff_zombie_regen_immune",
            "w551_eff_spider_poison_immune",
            "w551_eff_wither_skel_wither_immune",
            "w551_eff_instant_dmg_pig",
            "w551_eff_instant_heal_pig",
            "w551_eff_instant_heal_harms_undead",
            "w551_eff_instant_dmg_heals_undead",
            "w551_eff_absorption_adds_shield",
            "w551_eff_absorption_amp1_8",
            "w551_eff_health_boost_max_hp",
            "w551_eff_strength_boosts_atk",
            "w551_eff_weakness_lowers_atk",
            "w551_eff_luck_boosts_attr",
            "w551_eff_unluck_lowers_attr",
            "w551_eff_nonliving_fail",
            "w551_eff_clear_nonliving_fail",
            "w551_eff_multi_ent_give_ret",
            "w551_eff_give_default_dur_30s",
            "w551_eff_saturation_instant",
            "w551_dmg_type_generic",
            "w551_dmg_type_generic_kill",
            "w551_dmg_type_magic",
            "w551_dmg_type_indirect_magic",
            "w551_dmg_type_in_fire",
            "w551_dmg_type_on_fire",
            "w551_dmg_type_lava",
            "w551_dmg_type_hot_floor",
            "w551_dmg_type_drown",
            "w551_dmg_type_starve",
            "w551_dmg_type_cactus",
            "w551_dmg_type_fall",
            "w551_dmg_type_fly_into_wall",
            "w551_dmg_type_out_of_world",
            "w551_dmg_type_cramming",
            "w551_dmg_type_dry_out",
            "w551_dmg_type_sweet_berry_bush",
            "w551_dmg_type_freeze",
            "w551_dmg_type_stalagmite",
            "w551_dmg_type_falling_block",
            "w551_dmg_type_anvil",
            "w551_dmg_type_falling_stalactite",
            "w551_dmg_type_lightning_bolt",
            "w551_dmg_type_explosion",
            "w551_dmg_type_player_explosion",
            "w551_dmg_type_sonic_boom",
            "w551_dmg_type_wither",
            "w551_dmg_type_dragon_breath",
            "w551_dmg_type_thorns",
            "w551_dmg_type_mob_attack",
            "w551_dmg_type_player_attack",
            "w551_dmg_type_arrow",
            "w551_dmg_type_trident",
            "w551_dmg_type_fireball",
            "w551_dmg_type_wither_skull",
            "w551_dmg_type_sting",
            "w551_dmg_type_in_wall",
            "w551_dmg_type_outside_border",
            "w551_dmg_type_bad_respawn_point",
            "w551_dmg_type_wind_charge",
            "w551_dmg_lethal_kills",
            "w551_dmg_invuln_blocks_generic",
            "w551_dmg_invuln_bypasses_generic_kill",
            "w551_dmg_invuln_bypasses_void",
            "w551_dmg_fire_res_blocks_fire",
            "w551_dmg_fire_res_blocks_lava",
            "w551_dmg_blaze_fire_immune",
            "w551_dmg_zpiglin_lava_immune",
            "w551_dmg_chicken_fall_immune",
            "w551_dmg_golem_fall_immune",
            "w551_dmg_stray_freeze_immune",
            "w551_dmg_polar_freeze_immune",
            "w551_dmg_resistance_reduces",
            "w551_dmg_resistance_5_immune",
            "w551_dmg_resistance_bypasses_void",
            "w551_dmg_absorption_eats_dmg",
            "w551_dmg_absorption_spillover",
            "w551_dmg_armor_reduces_mob_atk",
            "w551_dmg_magic_bypasses_armor",
            "w551_dmg_sonic_bypasses_armor",
            "w551_dmg_by_attacker",
            "w551_dmg_at_pos",
            "w551_dmg_zero_preserves_hp",
            "w551_dmg_neg_parse_fail",
            "w551_dmg_creative_player_blocks_generic",
            "w551_dmg_default_type_generic",
            "w551_dmg_ret_1_on_hit",
            "w551_dmg_marker_immune",
            "w551_dmg_by_entity_from_cause",
            "w551_dmg_magma_cube_fire_immune",
            "w582_bs_copper_bulb_lit",
            "w582_bs_copper_bulb_ox",
            "w582_bs_copper_bulb_waxed",
            "w582_bs_crafter_north",
            "w582_bs_crafter_crafting",
            "w582_bs_trial_spawner_active",
            "w582_bs_trial_spawner_ominous",
            "w582_bs_vault_active",
            "w582_bs_vault_ominous",
            "w582_bs_heavy_core_dry",
            "w582_bs_heavy_core_wet",
            "w582_bs_chiseled_shelf_02",
            "w582_bs_chiseled_shelf_all",
            "w582_bs_decorated_pot_cracked",
            "w582_bs_cal_sculk_sensor",
            "w582_bs_sculk_shrieker_summon",
            "w582_bs_sculk_catalyst_bloom",
            "w582_bs_lectern_book",
            "w582_bs_lectern_empty",
            "w582_bs_anchor_0",
            "w582_bs_anchor_4",
            "w582_bs_composter_0",
            "w582_bs_composter_5",
            "w582_bs_composter_8",
            "w582_bs_water_cauldron_1",
            "w582_bs_water_cauldron_3",
            "w582_bs_snow_cauldron_2",
            "w582_bs_candle_1_unlit",
            "w582_bs_candle_4_lit",
            "w582_bs_turtle_egg_1",
            "w582_bs_turtle_egg_4_h2",
            "w582_bs_sea_pickle_4_dry",
            "w582_bs_pink_petals_4",
            "w582_bs_rail_ns",
            "w582_bs_rail_ne",
            "w582_bs_powered_rail_ew",
            "w582_bs_detector_rail_on",
            "w582_bs_activator_rail_on",
            "w582_bs_oak_door_lower_open",
            "w582_bs_iron_door_upper_right",
            "w582_bs_oak_trapdoor_top_open",
            "w582_bs_copper_trapdoor_wet",
            "w582_bs_oak_stairs_top_inner",
            "w582_bs_oak_stairs_bot_outer",
            "w582_bs_oak_slab_bottom",
            "w582_bs_oak_slab_top",
            "w582_bs_oak_slab_double",
            "w582_bs_wall_low_tall",
            "w582_bs_fence_ne",
            "w582_bs_iron_bars_ew",
            "w582_bs_lantern_floor",
            "w582_bs_soul_lantern_hang",
            "w582_bs_campfire_signal",
            "w582_bs_soul_campfire_unlit",
            "w582_bs_beehive_honey0",
            "w582_bs_beehive_honey5",
            "w582_bs_bell_floor",
            "w582_bs_bell_ceiling",
            "w582_bs_farmland_m0",
            "w582_bs_farmland_m7",
            "w582_bs_snow_layers_1",
            "w582_bs_snow_layers_8",
            "w582_bs_cake_bites_0",
            "w582_bs_cake_bites_6",
            "w582_bs_wire_power_0",
            "w582_bs_wire_power_15",
            "w582_bs_repeater_d4_locked",
            "w582_bs_comparator_sub",
            "w582_bs_hopper_disabled",
            "w582_bs_hopper_north",
            "w582_bs_chest_single",
            "w582_bs_chest_left",
            "w582_bs_tnt_unstable",
            "w582_bs_note_block_24",
            "w582_bs_note_block_bass",
            "w582_bs_dripstone_tip_up",
            "w582_bs_dripstone_base_down",
            "w582_bs_dripleaf_partial",
            "w582_bs_end_portal_eye_true",
            "w582_bs_end_portal_eye_false",
            "w582_bs_jukebox_record",
            "w582_bs_brewing_bottles",
            "w582_bs_daylight_inverted",
            "w582_bs_cmd_block_cond",
            "w582_bs_piston_extended",
            "w582_bs_furnace_lit",
            "w582_bs_blast_furnace_lit",
            "w582_bs_smoker_lit",
            "w582_bs_oak_log_axis_x",
            "w582_bs_oak_log_axis_z",
            "w582_bs_hay_block_axis_y",
            "w582_bs_barrel_open",
            "w582_bs_observer_powered",
            "w582_bs_dispenser_triggered",
            "w582_bs_dropper_up",
            "w582_bs_lever_floor_on",
            "w582_bs_stone_button_wall",
            "w582_bs_anvil_west",
            "w582_bs_grindstone_wall",
            "w582_bs_copper_grate_wet",
            "w582_fill_replace_all",
            "w582_fill_replace_filter",
            "w582_fill_replace_tag_filter",
            "w582_fill_keep_only_air",
            "w582_fill_destroy_replaces",
            "w582_fill_hollow_3x3x3",
            "w582_fill_outline_preserves_inner",
            "w582_fill_same_block_fail",
            "w582_fill_filter_no_match_fail",
            "w582_fill_reversed_coords_ok",
            "w582_fill_single_block",
            "w582_fill_replace_state_filter",
            "w582_fill_with_state",
            "w582_fill_with_nbt",
            "w582_fill_keep_all_solid_fail",
            "w582_fill_hollow_count_27",
            "w582_fill_outline_count_26",
            "w582_fill_air_clears_be",
            "w582_fill_too_large_fail",
            "w582_fill_replace_wool_tag",
            "w582_fill_outline_2x2x2_all8",
            "w582_fill_hollow_2x2x2_no_inner",
            "w582_fill_replace_air_with_glass",
            "w582_fill_destroy_air_no_change_fail",
            "w582_fill_keep_cave_air",
            "w582_clone_replace_basic",
            "w582_clone_replace_ret_count",
            "w582_clone_replace_overwrites_with_air",
            "w582_clone_masked_skips_air",
            "w582_clone_masked_ret_nonair",
            "w582_clone_masked_all_air_fail",
            "w582_clone_filtered_block",
            "w582_clone_filtered_tag",
            "w582_clone_filtered_none_fail",
            "w582_clone_move_clears_src",
            "w582_clone_masked_move_clears_only_copied",
            "w582_clone_filtered_move",
            "w582_clone_overlap_normal_fail",
            "w582_clone_overlap_force_ok",
            "w582_clone_overlap_move_ok",
            "w582_clone_preserves_state",
            "w582_clone_preserves_chest_nbt",
            "w582_clone_move_chest_nbt",
            "w582_clone_reversed_src_coords",
            "w582_clone_filtered_state",
            "w582_clone_3d_2x2x2",
            "w582_clone_self_force_ok",
            "w582_clone_same_dest_ok",
            "w582_clone_sign_nbt",
            "w582_clone_cmd_block_nbt",
            "w582_setblock_replace_default",
            "w582_setblock_replace_same_fail",
            "w582_setblock_replace_diff_state_ok",
            "w582_setblock_keep_on_air_ok",
            "w582_setblock_keep_on_solid_fail",
            "w582_setblock_destroy_replaces",
            "w582_setblock_destroy_same_ok",
            "w582_setblock_ret_1",
            "w582_setblock_replace_be_with_nbt",
            "w582_setblock_keep_on_cave_air",
            "w582_wb_set_1000_get",
            "w582_wb_set_same_fail",
            "w582_wb_add_pos",
            "w582_wb_add_neg",
            "w582_wb_add_0_fail",
            "w582_wb_set_ret_delta",
            "w582_wb_set_shrink_ret_abs",
            "w582_wb_add_ret_delta",
            "w582_wb_center_ret_0",
            "w582_wb_center_suc_1",
            "w582_wb_dmg_amount_set",
            "w582_wb_dmg_amount_same_fail",
            "w582_wb_dmg_buffer_set",
            "w582_wb_dmg_buffer_same_fail",
            "w582_wb_warn_dist_set",
            "w582_wb_warn_dist_same_fail",
            "w582_wb_warn_time_set",
            "w582_wb_warn_time_same_fail",
            "w582_wb_set_too_small_fail",
            "w582_wb_set_too_large_fail",
            "w582_time_set_day",
            "w582_time_set_noon",
            "w582_time_set_night",
            "w582_time_set_midnight",
            "w582_time_set_0",
            "w582_time_set_1000t",
            "w582_time_set_10s",
            "w582_time_set_2d",
            "w582_time_add_500",
            "w582_time_add_1d",
            "w582_time_query_gametime_pos",
            "w582_time_set_ret_daytime",
            "w582_time_add_ret_daytime",
            "w582_time_set_neg_parse_fail",
            "w582_time_wrap_daytime_24000",
            "w582_weather_clear",
            "w582_weather_rain",
            "w582_weather_thunder",
            "w582_weather_clear_dur",
            "w582_weather_rain_dur",
            "w582_diff_peaceful",
            "w582_diff_easy",
            "w582_diff_normal",
            "w582_diff_hard",
            "w582_diff_same_fail",
            "w582_gr_keepInventory",
            "w582_gr_doDaylightCycle",
            "w582_gr_doWeatherCycle",
            "w582_gr_doFireTick",
            "w582_gr_mobGriefing",
            "w582_gr_naturalRegeneration",
            "w582_gr_doMobSpawning",
            "w582_gr_doMobLoot",
            "w582_gr_doTileDrops",
            "w582_gr_fallDamage",
            "w582_gr_fireDamage",
            "w582_gr_drowningDamage",
            "w582_gr_freezeDamage",
            "w582_gr_doInsomnia",
            "w582_gr_randomTickSpeed",
            "w582_gr_maxEntityCramming",
            "w582_gr_spawnRadius",
            "w582_gr_playersSleepingPercentage",
            "w582_gr_snowAccumulationHeight",
            "w582_gr_maxCommandChainLength",
            "w582_fl_add_query",
            "w582_fl_remove_query_fail",
            "w582_fl_add_dup_fail",
            "w582_fl_query_all_count",
            "w582_tick_query_ok",
            "w582_tick_rate_set_restore",
            "w582_tick_rate_bad_fail",
            "w582_rand_val_range",
            "w582_rand_roll_range",
            "w582_rand_seq_deterministic",
            "w582_rand_single_val_fail",
            "w582_rand_range_two",
            "w582_xp_set_levels_10",
            "w582_xp_add_levels_5",
            "w582_xp_add_neg_levels",
            "w582_xp_add_neg_clamps_0",
            "w582_xp_set_points_5",
            "w582_xp_add_points_levelup",
            "w582_xp_set_points_over_max_fail",
            "w582_xp_alias_works",
            "w582_xp_selector_level_match",
            "w582_spawnpoint_set_ok",
            "w582_spawnpoint_set_angle",
            "w582_setworldspawn_ok",
            "w582_defaultgamemode_survival_restore",
            "w613_sel_at_n_nearest_ent",
            "w613_sel_at_n_excludes_far",
            "w613_sel_at_n_self_included",
            "w613_sel_at_e_sort_nearest_limit1",
            "w613_sel_at_e_sort_furthest_limit1",
            "w613_sel_at_e_sort_random_limit1",
            "w613_sel_at_e_sort_arbitrary_limit2",
            "w613_sel_at_a_matches_bot",
            "w613_sel_at_p_matches_bot",
            "w613_sel_at_r_matches_bot",
            "w613_sel_at_s_matches_self",
            "w613_sel_at_s_filter_mismatch",
            "w613_sel_dist_upper_bound",
            "w613_sel_dist_lower_bound",
            "w613_sel_dist_range",
            "w613_sel_dist_exact_zero",
            "w613_sel_dx_dy_dz_pos",
            "w613_sel_dx_dy_dz_zero_1x1x1",
            "w613_sel_dx_neg",
            "w613_sel_dy_excludes_above",
            "w613_sel_dz_excludes_outside",
            "w613_sel_x_rot_match",
            "w613_sel_x_rot_miss",
            "w613_sel_y_rot_match",
            "w613_sel_y_rot_neg_match",
            "w613_sel_y_rot_wrap_175",
            "w613_sel_y_rot_wrap_neg175",
            "w613_sel_y_rot_wrap_excludes_0",
            "w613_sel_gamemode_creative",
            "w613_sel_gamemode_not_survival",
            "w613_sel_gamemode_not_creative_miss",
            "w613_sel_gamemode_adventure",
            "w613_sel_gamemode_spectator",
            "w613_sel_gamemode_survival",
            "w613_sel_level_exact",
            "w613_sel_level_range",
            "w613_sel_level_min",
            "w613_sel_level_max",
            "w613_sel_level_miss",
            "w613_sel_name_exact",
            "w613_sel_name_quoted_space",
            "w613_sel_name_neg",
            "w613_sel_type_exact",
            "w613_sel_type_neg",
            "w613_sel_type_multi_neg",
            "w613_sel_type_neg_tag",
            "w613_sel_scores_exact",
            "w613_sel_scores_range",
            "w613_sel_scores_min_open",
            "w613_sel_scores_max_open",
            "w613_sel_scores_unscored_excl",
            "w613_sel_scores_multi_obj",
            "w613_sel_scores_multi_one_miss",
            "w613_sel_nbt_match",
            "w613_sel_nbt_neg",
            "w613_sel_nbt_double_pos",
            "w613_sel_nbt_pos_and_neg",
            "w613_sel_nbt_nested_marker",
            "w613_sel_nbt_list_subset",
            "w613_sel_nbt_invuln",
            "w613_sel_nbt_silent",
            "w613_sel_nbt_on_ground",
            "w613_sel_adv_true",
            "w613_sel_adv_false",
            "w613_sel_adv_miss",
            "w613_sel_x_y_z_override_dist",
            "w613_sel_limit_3_of_5",
            "w613_sel_limit_exceeds_count",
            "w613_sel_at_s_with_distance",
            "w613_sel_at_s_distance_miss",
            "w613_sel_at_s_with_dx",
            "w613_sel_at_p_sort_furthest",
            "w613_sel_at_a_limit1",
            "w613_sel_at_r_limit1",
            "w613_sel_empty_brackets_e",
            "w613_sel_dead_mob_excluded",
            "w613_sel_ent_nbt_0_cow",
            "w613_sel_ent_nbt_1_sheep",
            "w613_sel_ent_nbt_2_sheep",
            "w613_sel_ent_nbt_3_pig",
            "w613_sel_ent_nbt_4_villager",
            "w613_sel_ent_nbt_5_creeper",
            "w613_sel_ent_nbt_6_slime",
            "w613_sel_ent_nbt_7_magma_cube",
            "w613_sel_ent_nbt_8_cat",
            "w613_sel_ent_nbt_9_wolf",
            "w613_sel_ent_nbt_10_horse",
            "w613_sel_ent_nbt_11_llama",
            "w613_sel_ent_nbt_12_rabbit",
            "w613_sel_ent_nbt_13_fox",
            "w613_sel_ent_nbt_14_bee",
            "w613_sel_ent_nbt_15_goat",
            "w613_sel_ent_nbt_16_axolotl",
            "w613_sel_ent_nbt_17_frog",
            "w613_sel_ent_nbt_18_allay",
            "w613_sel_ent_nbt_19_camel",
            "w613_sel_ent_nbt_20_sniffer",
            "w613_sel_ent_nbt_21_armadillo",
            "w613_sel_ent_nbt_22_breeze",
            "w613_sel_ent_nbt_23_iron_golem",
            "w613_sel_ent_nbt_24_snow_golem",
            "w613_sel_ent_nbt_25_mooshroom",
            "w613_sel_ent_nbt_26_panda",
            "w613_sel_ent_nbt_27_parrot",
            "w613_sel_ent_nbt_28_tropical_fish",
            "w613_sel_ent_nbt_29_pufferfish",
            "w613_sel_ent_nbt_30_armor_stand",
            "w613_sel_ent_nbt_31_armor_stand",
            "w613_sel_ent_nbt_32_armor_stand",
            "w613_sel_ent_nbt_33_item_frame",
            "w613_sel_ent_nbt_34_glow_item_frame",
            "w613_sel_ent_nbt_35_boat",
            "w613_sel_ent_nbt_36_chest_boat",
            "w613_sel_ent_nbt_37_tnt",
            "w613_sel_ent_nbt_38_falling_block",
            "w613_sel_ent_nbt_39_area_effect_cloud",
            "w613_sel_ent_nbt_40_text_display",
            "w613_sel_ent_nbt_41_block_display",
            "w613_sel_ent_nbt_42_item_display",
            "w613_sel_ent_nbt_43_interaction",
            "w613_sel_ent_nbt_44_interaction",
            "w613_ex_positioned_rel",
            "w613_ex_positioned_as",
            "w613_ex_positioned_over_ws",
            "w613_ex_positioned_over_mb",
            "w613_ex_positioned_over_mb_noleaves",
            "w613_ex_positioned_over_of",
            "w613_ex_align_xyz",
            "w613_ex_align_xz_keeps_y",
            "w613_ex_align_y",
            "w613_ex_rotated_local_z_south",
            "w613_ex_rotated_local_z_west",
            "w613_ex_rotated_local_z_north",
            "w613_ex_rotated_local_z_east",
            "w613_ex_rotated_local_x_left",
            "w613_ex_rotated_local_y_up",
            "w613_ex_rotated_pitch_up",
            "w613_ex_rotated_pitch_down",
            "w613_ex_rotated_as_ent",
            "w613_ex_facing_pos",
            "w613_ex_facing_entity_feet",
            "w613_ex_facing_entity_eyes",
            "w613_ex_anchored_eyes",
            "w613_ex_anchored_feet",
            "w613_ex_in_overworld",
            "w613_ex_in_nether",
            "w613_ex_in_end",
            "w613_ex_unless_dim_nether",
            "w613_ex_if_loaded_here",
            "w613_ex_unless_loaded_far",
            "w613_ex_summon_and_tag",
            "w613_ex_summon_sets_self",
            "w613_ex_on_vehicle",
            "w613_ex_on_passengers",
            "w613_ex_on_vehicle_none",
            "w613_ex_on_passengers_none",
            "w613_ex_on_owner_wolf",
            "w613_ex_on_owner_none",
            "w613_ex_on_origin_arrow",
            "w613_ex_on_attacker_after_dmg",
            "w613_ex_if_block_exact",
            "w613_ex_unless_block_diff",
            "w613_ex_if_block_tag",
            "w613_ex_unless_block_tag",
            "w613_ex_if_block_state_partial",
            "w613_ex_if_block_nbt",
            "w613_ex_if_blocks_all_match",
            "w613_ex_if_blocks_all_mismatch",
            "w613_ex_if_blocks_masked_ignores_src_air",
            "w613_ex_if_blocks_ret_vol",
            "w613_ex_if_blocks_masked_ret_nonair",
            "w613_ex_if_blocks_checks_state",
            "w613_ex_if_blocks_checks_be_nbt",
            "w613_ex_if_score_eq",
            "w613_ex_if_score_lt",
            "w613_ex_if_score_le",
            "w613_ex_if_score_gt",
            "w613_ex_if_score_ge",
            "w613_ex_unless_score_unset",
            "w613_ex_if_data_block",
            "w613_ex_unless_data_block",
            "w613_ex_if_data_entity",
            "w613_ex_unless_data_entity",
            "w613_ex_if_data_storage",
            "w613_ex_unless_data_storage",
            "w613_ex_if_biome_any_tag",
            "w613_ex_unless_biome_nether",
            "w613_ex_if_items_block",
            "w613_ex_unless_items_block",
            "w613_ex_if_items_entity",
            "w613_ex_unless_items_entity",
            "w613_ex_as_at_chain_multi",
            "w613_ex_as_multi_fork_store",
            "w613_ex_nested_execute_run_execute",
            "w613_ex_terminal_if_entity_count",
            "w613_ex_terminal_unless_entity_0",
            "w613_ex_terminal_unless_entity_1",
            "w613_ex_terminal_if_block_1",
            "w613_ex_terminal_if_block_0",
            "w613_ex_terminal_if_score_1",
            "w613_ex_terminal_if_data_1",
            "w613_ex_chain_offset_1",
            "w613_ex_chain_offset_2",
            "w613_ex_chain_offset_3",
            "w613_ex_chain_offset_4",
            "w613_ex_chain_offset_5",
            "w613_ex_chain_offset_6",
            "w613_ex_chain_offset_7",
            "w613_ex_chain_offset_8",
            "w613_ex_chain_offset_9",
            "w613_ex_chain_offset_10",
            "w613_ex_chain_offset_11",
            "w613_ex_chain_offset_12",
            "w613_ex_chain_offset_13",
            "w613_ex_chain_offset_14",
            "w613_ex_chain_offset_15",
            "w613_ex_chain_offset_16",
            "w613_ex_chain_offset_17",
            "w613_ex_chain_offset_18",
            "w613_ex_chain_offset_19",
            "w613_ex_chain_offset_20",
            "w613_ex_chain_offset_21",
            "w613_ex_chain_offset_22",
            "w613_ex_chain_offset_23",
            "w613_ex_chain_offset_24",
            "w613_ex_chain_offset_25",
            "w613_ex_chain_offset_26",
            "w613_ex_chain_offset_27",
            "w613_ex_chain_offset_28",
            "w613_ex_chain_offset_29",
            "w613_ex_chain_offset_30",
            "w613_ex_chain_offset_31",
            "w613_ex_chain_offset_32",
            "w613_ex_chain_offset_33",
            "w613_ex_chain_offset_34",
            "w613_ex_chain_offset_35",
            "w613_ex_chain_offset_36",
            "w613_ex_chain_offset_37",
            "w613_ex_chain_offset_38",
            "w613_ex_chain_offset_39",
            "w613_ex_chain_offset_40",
            "w613_ex_chain_offset_41",
            "w613_ex_chain_offset_42",
            "w613_ex_chain_offset_43",
            "w613_ex_chain_offset_44",
            "w613_ex_chain_offset_45",
            "w613_ex_chain_offset_46",
            "w613_ex_chain_offset_47",
            "w613_ex_chain_offset_48",
            "w613_ex_chain_offset_49",
            "w644_rs_wire_atten_0",
            "w644_rs_wire_atten_1",
            "w644_rs_wire_atten_2",
            "w644_rs_wire_atten_3",
            "w644_rs_repeater_delay_1",
            "w644_rs_repeater_delay_2",
            "w644_rs_repeater_delay_3",
            "w644_rs_repeater_delay_4",
            "w644_rs_repeater_unpowered",
            "w644_rs_repeater_locked_holds_on",
            "w644_rs_repeater_locked_holds_off",
            "w644_rs_torch_inverts_off",
            "w644_rs_torch_unpowered_lit",
            "w644_rs_lamp_lit_by_block",
            "w644_rs_lamp_unlit_after_remove",
            "w644_rs_copper_bulb_toggle_on",
            "w644_rs_copper_bulb_stays_lit",
            "w644_rs_copper_bulb_toggle_off",
            "w644_rs_copper_bulb_comp_15",
            "w644_rs_copper_bulb_comp_0",
            "w644_rs_comp_composter_lvl5",
            "w644_rs_comp_composter_lvl8",
            "w644_rs_comp_cauldron_lvl3",
            "w644_rs_comp_cauldron_lvl1",
            "w644_rs_comp_cake_full_14",
            "w644_rs_comp_cake_bite6_2",
            "w644_rs_comp_anchor_ch4_15",
            "w644_rs_comp_anchor_ch1_3",
            "w644_rs_comp_beehive_h5",
            "w644_rs_comp_end_frame_eye",
            "w644_rs_comp_chest_empty_0",
            "w644_rs_comp_chest_1item_1",
            "w644_rs_comp_hopper_full_15",
            "w644_rs_comp_subtract_15_minus_14",
            "w644_rs_comp_subtract_15_minus_13",
            "w644_rs_comp_compare_blocked",
            "w644_rs_lever_powers_wire",
            "w644_rs_door_opens_powered",
            "w644_rs_trapdoor_opens_powered",
            "w644_rs_fence_gate_opens",
            "w644_rs_hopper_locked_by_rs",
            "w644_rs_piston_push_stone",
            "w644_rs_piston_push_3blocks",
            "w644_rs_piston_blocked_obsidian",
            "w644_rs_piston_blocked_bedrock",
            "w644_rs_piston_blocked_crying_obs",
            "w644_rs_piston_blocked_chest",
            "w644_rs_piston_blocked_furnace",
            "w644_rs_piston_blocked_reinf_deep",
            "w644_rs_piston_destroys_torch",
            "w644_rs_sticky_piston_pulls",
            "w644_rs_normal_piston_no_pull",
            "w644_rs_piston_slime_drags_side",
            "w644_rs_piston_honey_drags_side",
            "w644_rs_piston_slime_honey_no_stick",
            "w644_rs_piston_glazed_no_pull",
            "w644_rs_piston_up_pushes",
            "w644_rs_observer_pulse_toggles_bulb",
            "w644_rs_note_block_powered_state",
            "w644_rs_bell_powered_state",
            "w644_fluid_concrete_white",
            "w644_fluid_concrete_orange",
            "w644_fluid_concrete_magenta",
            "w644_fluid_concrete_light_blue",
            "w644_fluid_concrete_yellow",
            "w644_fluid_concrete_lime",
            "w644_fluid_concrete_pink",
            "w644_fluid_concrete_gray",
            "w644_fluid_concrete_light_gray",
            "w644_fluid_concrete_cyan",
            "w644_fluid_concrete_purple",
            "w644_fluid_concrete_blue",
            "w644_fluid_concrete_brown",
            "w644_fluid_concrete_green",
            "w644_fluid_concrete_red",
            "w644_fluid_concrete_black",
            "w644_grav_sand_falls",
            "w644_grav_gravel_falls",
            "w644_grav_red_sand_falls",
            "w644_grav_anvil_falls",
            "w644_grav_dragon_egg_falls",
            "w644_grav_powder_falls",
            "w644_grav_sand_breaks_on_torch",
            "w644_grav_sand_breaks_on_slab",
            "w644_grav_sand_supported_stays",
            "w644_fluid_water_lava_obsidian",
            "w644_fluid_water_over_lava_stone",
            "w644_fluid_lava_blue_ice_basalt",
            "w644_fluid_sponge_absorbs_water",
            "w644_fluid_sponge_dry_stays_dry",
            "w644_fluid_bubble_up_soul_sand",
            "w644_fluid_bubble_down_magma",
            "w644_fluid_water_flows_sideways",
            "w644_fluid_infinite_water_source",
            "w644_fluid_water_extinguishes_fire",
            "w644_fluid_water_breaks_torch",
            "w644_fluid_water_breaks_wire",
            "w644_fluid_water_breaks_carpet",
            "w644_fluid_water_blocked_by_sign",
            "w644_fluid_water_blocked_by_door",
            "w644_adv_grant_only",
            "w644_adv_grant_dup_fail",
            "w644_adv_revoke_only",
            "w644_adv_revoke_absent_fail",
            "w644_adv_grant_until",
            "w644_adv_grant_from",
            "w644_adv_grant_through",
            "w644_adv_revoke_from",
            "w644_adv_revoke_until",
            "w644_adv_grant_criterion",
            "w644_adv_revoke_criterion",
            "w644_adv_partial_criterion_false",
            "w644_adv_grant_everything",
            "w644_adv_revoke_everything",
            "w644_adv_grant_nether_root",
            "w644_adv_grant_end_root",
            "w644_adv_grant_husbandry_root",
            "w644_adv_grant_adventure_root",
            "w644_adv_grant_121_trial",
            "w644_adv_grant_121_crafter",
            "w644_rec_give_one",
            "w644_rec_give_dup_fail",
            "w644_rec_take_one",
            "w644_rec_take_absent_fail",
            "w644_rec_give_all",
            "w644_rec_take_all",
            "w644_rec_take_all_empty_fail",
            "w644_rec_give_all_full_fail",
            "w644_rec_give_stick",
            "w644_rec_give_crafting_table",
            "w644_rec_give_furnace",
            "w644_rec_give_chest",
            "w644_rec_give_diamond_sword",
            "w644_rec_give_iron_pickaxe",
            "w644_rec_give_bread",
            "w644_rec_give_torch",
            "w644_rec_give_crafter",
            "w644_rec_give_mace",
            "w644_rec_give_copper_bulb",
            "w644_rec_give_tuff_bricks",
            "w644_title_title",
            "w644_title_subtitle",
            "w644_title_actionbar",
            "w644_title_times",
            "w644_title_clear",
            "w644_title_reset",
            "w644_sound_src_master",
            "w644_sound_src_music",
            "w644_sound_src_record",
            "w644_sound_src_weather",
            "w644_sound_src_block",
            "w644_sound_src_hostile",
            "w644_sound_src_neutral",
            "w644_sound_src_player",
            "w644_sound_src_ambient",
            "w644_sound_src_voice",
            "w644_sound_pos_vol_pitch",
            "w644_stopsound_all",
            "w644_stopsound_source",
            "w644_stopsound_specific",
            "w644_particle_flame",
            "w644_particle_heart",
            "w644_particle_explosion",
            "w644_particle_smoke",
            "w644_particle_crit",
            "w644_particle_portal",
            "w644_particle_soul_fire",
            "w644_particle_gust",
            "w644_particle_ominous_spawning",
            "w644_particle_dust_snbt",
            "w644_particle_dust_trans_snbt",
            "w644_particle_block_snbt",
            "w644_particle_item_snbt",
            "w644_particle_entity_effect_snbt",
            "w644_particle_sculk_charge_snbt",
            "w644_tellraw_plain",
            "w644_tellraw_json",
            "w644_tellraw_array",
            "w644_tellraw_score",
            "w644_tellraw_selector",
            "w644_say_ok",
            "w644_me_ok",
            "w644_msg_self",
            "w644_ride_mount_ok",
            "w644_ride_dismount_ok",
            "w644_ride_dismount_not_riding_fail",
            "w644_ride_self_mount_fail",
            "w644_ride_already_riding_fail",
            "w644_ride_loop_mount_fail",
            "w644_ride_mount_player_fail",
            "w644_ride_3stack_chain",
            "w644_ride_boat_2passengers",
            "w644_ride_dismount_then_remount",
            "w644_tp_abs_coords",
            "w644_tp_rel_coords",
            "w644_tp_local_coords",
            "w644_tp_with_rot",
            "w644_tp_facing_pos",
            "w644_tp_facing_entity",
            "w644_tp_entity_to_entity",
            "w644_tp_ret_count_multi",
            "w644_spread_single",
            "w644_spread_multi",
            "w644_spread_under_y",
            "w644_spread_respect_teams",
            "w644_spectate_target_and_stop",
            "w644_spectate_non_spectator_fail",
            "w644_spectate_self_fail",
            "w644_kill_ret_count_3",
            "w644_kill_empty_sel_fail",
            "w644_seed_suc_1",
            "w644_list_ret_ge1",
            "w644_list_uuids_ret_ge1",
            "w644_help_suc_1",
            "w644_help_root_pos",
            "w644_fillbiome_plains",
            "w644_fillbiome_desert",
            "w644_fillbiome_replace_filter",
            "w644_fillbiome_replace_miss_fail",
            "w644_say_as_entity",
            "w644_gamemode_ret_1_on_change",
            "w644_gamemode_ret_0_same",
            "w644_enchant_default_lvl1",
            "w644_summon_default_pos",
            "w644_weather_query_clear_ok",
            "w644_item_modify_missing_fail",
            "w644_loot_give_ok",
            "w644_loot_insert_chest",
            "w644_loot_replace_chest",
            "w644_loot_replace_entity",
            "w644_loot_mine_stone_silk",
            "w644_loot_mine_stone_plain",
            "w644_loot_kill_sheep",
            "w644_loot_spawn_item",
            "w644_schedule_clear_missing_fail",
            "w644_function_missing_fail",
            "w644_datapack_list_pos",
            "w644_datapack_list_avail",
            "w644_locate_biome_plains",
            "w644_place_feature_oak",
            "w644_clone_entity_unaffected",
            "w644_setblock_keeps_entity",
            "w644_data_storage_cross_ns",
            "w644_sb_players_add_unscored_init0",
            "w644_sb_players_remove_unscored_init0",
            "w644_sb_players_reset_all_objs",
            "w644_sb_obj_list_delta",
            "w644_sb_players_list_count",
            "w644_weather_clear_resets",
            "w644_time_query_day_nonneg",
        ])
        for name, func, expected in vld.SCENARIOS:
            self.assertTrue(callable(func), name)
            self.assertIsInstance(expected, dict, name)

    def test_identical_servers_match_all(self):
        report = self._run(self.good_a, self.good_b)
        statuses = {e["scenario"]: e["status"] for e in report["results"]}
        self.assertEqual(statuses, {name: "MATCH" for name, _, _ in vld.SCENARIOS})
        self.assertEqual(report["matched"], 5400)
        self.assertEqual(report["total"], 5400)

    def test_good_mock_satisfies_reference_expectations(self):
        report = self._run(self.good_a, None)
        self.assertEqual(report["matched"], 5400, repr(report["results"]))

    def test_broken_server_produces_exact_diffs(self):
        report = self._run(self.broken, self.good_b)
        by_name = {e["scenario"]: e for e in report["results"]}
        self.assertEqual(by_name["ping_request_pong"]["status"], "DIFF")
        self.assertEqual(by_name["ping_request_pong"]["fields"]["pong"],
                         {"megu": None, "vanilla": 0x1122334455667788})
        self.assertEqual(by_name["difficulty_command"]["fields"]["difficulty"],
                         {"megu": 2, "vanilla": 3})
        self.assertEqual(by_name["setblock_state_id"]["fields"]["stone_state"],
                         {"megu": 99, "vanilla": 1})
        self.assertEqual(by_name["effect_and_health"]["fields"]["health"],
                         {"megu": 18.0, "vanilla": 16.0})
        matched = {n for n, e in by_name.items() if e["status"] == "MATCH"}
        self.assertEqual(matched, {n for n, _, _ in vld.SCENARIOS}
                         - {"ping_request_pong", "difficulty_command",
                            "setblock_state_id", "effect_and_health"})
        self.assertEqual(report["matched"], 5396)

    def _run_flaw(self, flaws):
        server = MockServer(flaws=flaws)
        self.addCleanup(server.close)
        return self._run(server, self.good_b)

    def test_missing_custom_name_meta_diffs(self):
        """A missing 0x58 jeb_/Dinnerbone custom name must DIFF."""
        report = self._run_flaw({"no_jeb"})
        entry = {e["scenario"]: e
                 for e in report["results"]}["easter_egg_custom_name_wire"]
        self.assertEqual(entry["status"], "DIFF")
        self.assertEqual(entry["fields"]["names"],
                         {"megu": ["Dinnerbone"],
                          "vanilla": ["Dinnerbone", "jeb_"]})

    def test_persistent_mob_lost_on_far_teleport_diffs(self):
        """A persistent mob disappearing on far teleport must DIFF."""
        report = self._run_flaw({"despawn_persistent"})
        entry = {e["scenario"]: e for e in report["results"]}[
            "persistent_mob_survives_far_teleport"]
        self.assertEqual(entry["status"], "DIFF")
        self.assertEqual(entry["fields"]["persistent_resent"],
                         {"megu": False, "vanilla": True})

    def test_hostile_surviving_peaceful_diffs(self):
        """A hostile mob surviving /difficulty peaceful must DIFF."""
        report = self._run_flaw({"peaceful_survives"})
        entry = {e["scenario"]: e for e in report["results"]}[
            "peaceful_hostile_vs_passive"]
        self.assertEqual(entry["status"], "DIFF")
        self.assertEqual(entry["fields"]["zombie_removed"],
                         {"megu": False, "vanilla": True})

    def test_wrong_block_update_state_diffs(self):
        """A wrong 0x09 BlockUpdate state id must DIFF."""
        report = self._run_flaw({"bad_state"})
        entry = {e["scenario"]: e for e in report["results"]}[
            "block_state_properties_parity"]
        self.assertEqual(entry["status"], "DIFF")
        self.assertEqual(entry["fields"]["stairs_state"],
                         {"megu": 2885, "vanilla": 2935})

    def test_strict_exit_codes(self):
        import contextlib, io
        good_ep = f"127.0.0.1:{self.good_b.port}"
        broken_ep = f"127.0.0.1:{self.broken.port}"
        buf = io.StringIO()
        with contextlib.redirect_stderr(buf):
            ok = vld.main(["--megu-endpoint", good_ep,
                           "--vanilla-endpoint", good_ep, "--strict",
                           "--format", "json", "--timeout", "60",
                           "--per-wait", "0.5", "--command-delay", "0.005",
                           "--settle", "0.02", "--tail", "0.02"])
        self.assertEqual(ok, 0)
        with contextlib.redirect_stderr(buf):
            bad = vld.main(["--megu-endpoint", broken_ep,
                            "--vanilla-endpoint", good_ep, "--strict",
                            "--format", "json", "--timeout", "60",
                            "--per-wait", "0.5", "--command-delay", "0.005",
                            "--settle", "0.02", "--tail", "0.02"])
        self.assertEqual(bad, 1)

    def test_strict_exit_one_on_bedrock_flaw(self):
        """A bedrock defect class also fails --strict end to end."""
        import contextlib, io
        flawed = MockServer(flaws={"bad_state"})
        self.addCleanup(flawed.close)
        good_ep = f"127.0.0.1:{self.good_b.port}"
        flaw_ep = f"127.0.0.1:{flawed.port}"
        buf = io.StringIO()
        with contextlib.redirect_stderr(buf):
            rc = vld.main(["--megu-endpoint", flaw_ep,
                           "--vanilla-endpoint", good_ep, "--strict",
                           "--format", "json", "--timeout", "60",
                           "--per-wait", "0.5", "--command-delay", "0.005",
                           "--settle", "0.02", "--tail", "0.02"])
        self.assertEqual(rc, 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
