#!/usr/bin/env python3
"""Reusable protocol-767 real-play parity regression probes for Megu.

Each probe drives a headless wire bot against an isolated live server using
`tests/protocol767.py` (`local_server`, `Client`, decoded chunk blockstate
assertions via `c.block()`, block-update history via `c.updates`, deadline
contracts via `c.until()`, and raw sequence-ack / container packet inspection).

Usage:
    TMPDIR=/data/tmp python3 tests/real_play_parity_wire.py \\
        --server-bin target/debug/megu --probe all
    TMPDIR=/data/tmp python3 tests/real_play_parity_wire.py \\
        --server-bin target/debug/megu --probe kelp_water_source
"""
from __future__ import annotations

import argparse
from collections import deque
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import sys
import tempfile
import time

TESTS_DIR = Path(__file__).resolve().parent
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))

import protocol767 as wp
from protocol767 import (
    Client,
    Reader,
    ROOT,
    local_server,
    parse_respawn,
    position,
    require,
    string,
    vint,
)

# Protocol-767 C2S packet IDs
C2S_CHAT_COMMAND = 0x04
C2S_CLICK_CONTAINER = 0x0E
C2S_CLOSE_CONTAINER = 0x0F
C2S_PLAYER_ACTION = 0x24
C2S_SET_HELD_SLOT = 0x2F
C2S_USE_ITEM_ON = 0x38
C2S_USE_ITEM = 0x39

# Protocol-767 S2C packet IDs
S2C_BLOCK_CHANGED_ACK = 0x05
S2C_CLOSE_CONTAINER = 0x12
S2C_SET_CONTAINER_CONTENT = 0x13
S2C_SET_CONTAINER_SLOT = 0x15
S2C_OPEN_SCREEN = 0x33
S2C_RESPAWN = 0x47

# Vanilla 1.21.1 item registry IDs
ITEM_OAK_LOG = 132
ITEM_KELP = 244
ITEM_BUCKET = 908
ITEM_WATER_BUCKET = 909

# Vanilla 1.21.1 menu type IDs
MENU_GENERIC_9X3 = 2

_STATE_TABLE = None


def _build_state_table():
    global _STATE_TABLE
    if _STATE_TABLE is not None:
        return _STATE_TABLE
    table = {}
    for block in wp.WIRE_BLOCKS:
        name = block["name"]
        min_id = block["minStateId"]
        max_id = block["maxStateId"]
        states = block.get("states") or []
        for state_id in range(min_id, max_id + 1):
            offset = state_id - min_id
            props = {}
            for prop in reversed(states):
                vals = prop.get("values") or ["true", "false"]
                n = prop["num_values"]
                props[prop["name"]] = vals[offset % n]
                offset //= n
            table[state_id] = (name, props)
    _STATE_TABLE = table
    return _STATE_TABLE


def block_state_info(state_id: int) -> tuple[str, dict[str, str]]:
    """Decode a protocol-767 blockstate ID into `(name, props)`."""
    return _build_state_table().get(state_id, (f"unknown:{state_id}", {}))


def is_water_source(state_id: int) -> bool:
    name, props = block_state_info(state_id)
    return name == "water" and props.get("level") == "0"


def is_air(state_id: int) -> bool:
    return state_id in wp.AIR_STATES


def state_has_prop(state_id: int, block_name: str, prop: str, expected: str) -> bool:
    name, props = block_state_info(state_id)
    return name == block_name and props.get(prop) == expected


def offline_uuid(name: str) -> str:
    """Offline-mode UUID string matching `Client.login()` and vanilla `UUIDUtil`."""
    uid = bytearray(hashlib.md5(("OfflinePlayer:" + name).encode("utf-8")).digest())
    uid[6] = (uid[6] & 0x0F) | 0x30
    uid[8] = (uid[8] & 0x3F) | 0x80
    h = uid.hex()
    return f"{h[0:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:32]}"


def wire_stack(item: int = 0, count: int = 0) -> bytes:
    return vint(count) + (vint(item) + vint(0) + vint(0) if count else b"")


def read_stack(reader: Reader) -> tuple[int, int]:
    count = reader.varint()
    if count == 0:
        return (0, 0)
    item = reader.varint()
    added = reader.varint()
    removed = reader.varint()
    require(added == 0 and removed == 0, f"plain-item-components:{added}:{removed}")
    return (item, count)


def dig_payload(pos: tuple[int, int, int], status: int, sequence: int, face: int = 1) -> bytes:
    return vint(status) + position(*pos) + bytes([face]) + vint(sequence)


def use_on_payload(
    pos: tuple[int, int, int],
    sequence: int,
    face: int = 1,
    hand: int = 0,
    cursor: tuple[float, float, float] = (0.5, 1.0, 0.5),
    inside: bool = False,
) -> bytes:
    return (
        vint(hand)
        + position(*pos)
        + vint(face)
        + struct.pack(">fff?", cursor[0], cursor[1], cursor[2], inside)
        + vint(sequence)
    )


def use_item_payload(sequence: int, hand: int = 0, yaw: float = 0.0, pitch: float = 0.0) -> bytes:
    return vint(hand) + vint(sequence) + struct.pack(">ff", yaw, pitch)


def click_payload(
    window: int,
    slot: int,
    button: int = 0,
    mode: int = 0,
    state_id: int = 0,
    carried: tuple[int, int] = (0, 0),
) -> bytes:
    return (
        bytes([window])
        + vint(state_id)
        + struct.pack(">hB", slot, button)
        + vint(mode)
        + vint(0)
        + wire_stack(*carried)
    )


class ProbeClient(Client):
    """Protocol-767 wire bot with ack, container, and packet-trace tracking."""

    def __init__(self, game: int, name: str = "ParityProbe"):
        super().__init__(game, name)
        self.acks: list[int] = []
        self.slot_updates: dict[tuple[int, int], tuple[int, int]] = {}
        self.window_state: dict[int, int] = {}
        self.window_contents: dict[int, list[tuple[int, int]]] = {}
        self.menus: list[tuple[int, int]] = []
        self.closed_windows: list[int] = []
        self.packet_trace: deque[tuple[int, str]] = deque(maxlen=48)
        self.send_trace: deque[tuple[int, str]] = deque(maxlen=32)
        self._seq = 0

    def __exit__(self, exc_type, exc, tb):
        try:
            return super().__exit__(exc_type, exc, tb)
        finally:
            time.sleep(0.3)

    def next_seq(self) -> int:
        self._seq += 1
        return self._seq

    def send(self, pid: int, body: bytes = b""):
        if hasattr(self, "send_trace"):
            self.send_trace.append((pid, body[:64].hex()))
        return super().send(pid, body)

    def read(self, timeout: float):
        pid, body = super().read(timeout)
        if self.phase != "play":
            return pid, body
        self.packet_trace.append((pid, body[:64].hex()))
        if pid == S2C_BLOCK_CHANGED_ACK:
            self.acks.append(Reader(body).varint())
        elif pid == S2C_SET_CONTAINER_SLOT:
            r = Reader(body)
            window, state_id, slot = r.number("B"), r.varint(), r.number(">h")
            self.window_state[window] = state_id
            if window == 255:
                self.window_state[0] = state_id
            self.slot_updates[(window, slot)] = read_stack(r)
        elif pid == S2C_SET_CONTAINER_CONTENT:
            r = Reader(body)
            window = r.number("B")
            self.window_state[window] = r.varint()
            slots = [read_stack(r) for _ in range(r.varint())]
            carried = read_stack(r)  # carried item
            self.window_contents[window] = slots
            self.slot_updates[(255, -1)] = carried
            for idx, st in enumerate(slots):
                self.slot_updates[(window, idx)] = st
        elif pid == S2C_OPEN_SCREEN:
            r = Reader(body)
            window_id = r.varint()
            menu_type = r.varint()
            self.menus.append((window_id, menu_type))
        elif pid == S2C_CLOSE_CONTAINER:
            self.closed_windows.append(Reader(body).number("B"))
        return pid, body

    def enter(self, view: int = 2) -> tuple[int, int, int]:
        self.login(view=view)
        self.until(
            lambda *_: self.pos is not None and bool(self.chunks),
            f"{self.name}:spawn-pos-and-chunks",
        )
        cx = math.floor(self.pos[0] / 16)
        cz = math.floor(self.pos[2] / 16)
        self.until_chunks(
            {(cx + dx, cz + dz) for dx in range(-view, view + 1) for dz in range(-view, view + 1)},
            f"{self.name}:spawn-window",
        )
        return tuple(math.floor(v) for v in self.pos)

    def command(self, text: str, settle: float = 0.15):
        # Pace commands within vanilla's chat-spam bucket (+20/msg, -20/s, kick >200).
        # Drain incoming packets only BEFORE sending so chunk batch acks/keepalives
        # are serviced without consuming packets triggered by this command.
        now = time.monotonic()
        last = getattr(self, "_cmd_last", now)
        score = max(0.0, getattr(self, "_cmd_score", 0.0) - (now - last) * 18.0)
        if score + 20.0 > 120.0:
            wait = (score + 20.0 - 120.0) / 18.0
            end = time.monotonic() + wait
            while True:
                rem = end - time.monotonic()
                if rem <= 0:
                    break
                try:
                    self.read(min(rem, 0.05))
                except TimeoutError:
                    continue
            now = time.monotonic()
            score = max(0.0, score - (now - last) * 18.0)
        self._cmd_score = score + 20.0
        self._cmd_last = now
        self.send(C2S_CHAT_COMMAND, string(text.lstrip("/")))
        if settle > 0:
            time.sleep(settle)

    def set_held(self, hotbar_slot: int):
        require(0 <= hotbar_slot <= 8, f"invalid-hotbar-slot:{hotbar_slot}")
        self.send(C2S_SET_HELD_SLOT, struct.pack(">h", hotbar_slot))

    def dig(self, pos: tuple[int, int, int], status: int = 0, face: int = 1) -> int:
        seq = self.next_seq()
        self.send(C2S_PLAYER_ACTION, dig_payload(pos, status, seq, face=face))
        return seq

    def use_on(
        self,
        pos: tuple[int, int, int],
        face: int = 1,
        hand: int = 0,
        cursor: tuple[float, float, float] = (0.5, 1.0, 0.5),
    ) -> int:
        seq = self.next_seq()
        self.send(C2S_USE_ITEM_ON, use_on_payload(pos, seq, face=face, hand=hand, cursor=cursor))
        return seq

    def use_item(self, hand: int = 0, yaw: float = 0.0, pitch: float = 0.0) -> int:
        seq = self.next_seq()
        self.send(C2S_USE_ITEM, use_item_payload(seq, hand=hand, yaw=yaw, pitch=pitch))
        return seq

    def click(self, window: int, slot: int, button: int = 0, mode: int = 0):
        state_id = self.window_state.get(window, 0)
        carried = self.slot_updates.get((255, -1), (0, 0))
        self.send(C2S_CLICK_CONTAINER, click_payload(window, slot, button, mode, state_id, carried))

    def close_window(self, window: int):
        self.send(C2S_CLOSE_CONTAINER, bytes([window]))

    def wait_ack(self, seq: int, label: str):
        self.until(lambda *_: seq in self.acks, f"{label}:seq={seq}:acks={self.acks[-8:]}")

    def drain(self, duration: float = 0.25):
        """Read any queued packets for `duration` seconds to catch late resyncs."""
        end = time.monotonic() + duration
        while True:
            rem = end - time.monotonic()
            if rem <= 0:
                break
            try:
                self.read(min(rem, 0.05))
            except TimeoutError:
                break

    def setblock_wait(
        self,
        pos: tuple[int, int, int],
        spec: str,
        label: str,
        predicate=None,
    ):
        before = len(self.updates)
        self.command(f"setblock {pos[0]} {pos[1]} {pos[2]} {spec}", settle=0.05)
        if predicate is not None:
            self.until(
                lambda *_: predicate(self.block(*pos)),
                f"{label}:pos={pos}:got={block_state_info(self.block(*pos))}",
            )
        else:
            self.until(
                lambda *_: any(p == pos for p, _ in self.updates[before:]),
                f"{label}:pos={pos}:updates={self.updates[-8:]}",
            )

    def give_hotbar0(
        self,
        item_name: str,
        count: int = 1,
        expected_item_id: int | None = None,
        label: str = "give-hotbar0",
    ):
        self.command("clear @s", settle=0.1)
        self.slot_updates.pop((0, 36), None)
        self.command(f"give @s minecraft:{item_name} {count}", settle=0.05)
        self.until(
            lambda *_: (
                (0, 36) in self.slot_updates
                and self.slot_updates[(0, 36)][1] == count
                and (expected_item_id is None or self.slot_updates[(0, 36)][0] == expected_item_id)
                and self.slot_updates[(0, 36)][0] != 0
            ),
            f"{label}:slot36={self.slot_updates.get((0, 36))}",
        )
        self.set_held(0)


def probe_kelp_water_source(binary: Path) -> dict:
    """Kelp placed in flowing water + broken leaves water[level=0];
    breaking a waterlogged slab also leaves water[level=0]."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ProbeClient(game, "KelpProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")
            c.command("effect give @s minecraft:haste 60 255 true")

            # Enclosed stone basin within reach of this client's own position.
            kelp_pos = (x + 2, y, z)
            feed_pos = (x + 3, y, z)
            support_pos = (x + 2, y - 1, z)
            slab_pos = (x + 2, y, z + 1)

            for dx in range(1, 5):
                for dz in range(-1, 3):
                    c.command(f"setblock {x + dx} {y - 1} {z + dz} stone", settle=0.02)
            for bx, bz in (
                (x + 1, z),
                (x + 4, z),
                (x + 2, z - 1),
                (x + 3, z - 1),
                (x + 1, z + 1),
                (x + 3, z + 1),
                (x + 2, z + 2),
            ):
                c.command(f"setblock {bx} {y} {bz} stone", settle=0.02)

            c.setblock_wait(
                support_pos,
                "stone",
                "kelp-support-stone",
                predicate=lambda st: block_state_info(st)[0] == "stone",
            )
            c.setblock_wait(
                feed_pos,
                "water[level=0]",
                "kelp-water-feed",
                predicate=is_water_source,
            )
            c.until(
                lambda *_: block_state_info(c.block(*kelp_pos))[0] == "water"
                and block_state_info(c.block(*kelp_pos))[1].get("level") not in (None, "0"),
                f"kelp-flowing-water:got={block_state_info(c.block(*kelp_pos))}",
            )

            # Place kelp into water[level=3] by clicking top of stone support.
            c.give_hotbar0("kelp", count=1, expected_item_id=ITEM_KELP, label="give-kelp")
            seq = c.use_on(support_pos, face=1)
            c.wait_ack(seq, "kelp-place-ack")
            c.until(
                lambda *_: block_state_info(c.block(*kelp_pos))[0] in ("kelp", "kelp_plant"),
                f"kelp-placed:got={block_state_info(c.block(*kelp_pos))}",
            )

            # Break kelp (hardness 0 -> instant break on dig start).
            seq = c.dig(kelp_pos, status=0)
            c.wait_ack(seq, "kelp-break-ack")
            c.until(
                lambda *_: is_water_source(c.block(*kelp_pos)),
                f"kelp-break-water-source:got={block_state_info(c.block(*kelp_pos))}",
            )

            # Part B: breaking a waterlogged slab leaves water[level=0].
            c.setblock_wait(
                slab_pos,
                "oak_slab[type=bottom,waterlogged=true]",
                "waterlogged-slab-fixture",
                predicate=lambda st: state_has_prop(st, "oak_slab", "waterlogged", "true"),
            )
            seq = c.dig(slab_pos, status=0)
            c.wait_ack(seq, "waterlogged-slab-break-start-ack")
            time.sleep(0.15)
            seq = c.dig(slab_pos, status=2)
            c.wait_ack(seq, "waterlogged-slab-break-ack")
            c.until(
                lambda *_: is_water_source(c.block(*slab_pos)),
                f"waterlogged-slab-break-water-source:got={block_state_info(c.block(*slab_pos))}",
            )

            return {
                "kelp_after_break": block_state_info(c.block(*kelp_pos)),
                "slab_after_break": block_state_info(c.block(*slab_pos)),
            }


def probe_nether_bucket_evaporate(binary: Path) -> dict:
    """Overworld water bucket places source & empty bucket scoops it back;
    Nether (ultrawarm) water bucket evaporates without placing water."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ProbeClient(game, "BucketProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")

            # Part A: Overworld place + pickup.
            ow_floor = (x + 2, y - 1, z)
            ow_water = (x + 2, y, z)
            c.setblock_wait(
                ow_floor,
                "stone",
                "ow-bucket-floor",
                predicate=lambda st: block_state_info(st)[0] == "stone",
            )
            c.setblock_wait(ow_water, "air", "ow-bucket-clear", predicate=is_air)

            c.give_hotbar0(
                "water_bucket",
                count=1,
                expected_item_id=ITEM_WATER_BUCKET,
                label="ow-give-water-bucket",
            )
            c.command(f"tp @s {x + 0.5} {y} {z + 0.5} -90 40", settle=0.1)
            seq = c.use_item(hand=0, yaw=-90.0, pitch=40.0)
            c.wait_ack(seq, "ow-water-place-ack")
            c.until(
                lambda *_: is_water_source(c.block(*ow_water)),
                f"ow-water-placed:got={block_state_info(c.block(*ow_water))}",
            )
            c.until(
                lambda *_: c.slot_updates.get((0, 36)) == (ITEM_BUCKET, 1),
                f"ow-bucket-emptied:slot36={c.slot_updates.get((0, 36))}",
            )

            # Scoop water source back with empty bucket.
            seq = c.use_item(hand=0, yaw=-90.0, pitch=40.0)
            c.wait_ack(seq, "ow-water-scoop-ack")
            c.until(
                lambda *_: is_air(c.block(*ow_water)),
                f"ow-water-scooped:got={block_state_info(c.block(*ow_water))}",
            )
            c.until(
                lambda *_: c.slot_updates.get((0, 36)) == (ITEM_WATER_BUCKET, 1),
                f"ow-bucket-refilled:slot36={c.slot_updates.get((0, 36))}",
            )

            # Part B: Transition to Nether (ultrawarm) and use water bucket.
            c.command("execute in minecraft:the_nether run tp @s 0.5 64.0 0.5", settle=0.05)
            body = c.until_id(S2C_RESPAWN, "nether-respawn")
            _, dim_name = parse_respawn(body)
            require(dim_name == "minecraft:the_nether", f"expected-nether-dim:{dim_name}")
            c.pos = None
            c.until(
                lambda *_: c.pos is not None and bool(c.chunks),
                "nether-pos-and-chunks",
            )
            nx, ny, nz = (math.floor(v) for v in c.pos)
            ncx, ncz = math.floor(nx / 16), math.floor(nz / 16)
            c.until_chunks({(ncx, ncz)}, "nether-local-chunk")

            n_floor = (nx + 2, ny - 1, nz)
            n_target = (nx + 2, ny, nz)
            c.setblock_wait(
                n_floor,
                "netherrack",
                "nether-bucket-floor",
                predicate=lambda st: block_state_info(st)[0] == "netherrack",
            )
            c.setblock_wait(n_target, "air", "nether-bucket-clear", predicate=is_air)

            c.give_hotbar0(
                "water_bucket",
                count=1,
                expected_item_id=ITEM_WATER_BUCKET,
                label="nether-give-water-bucket",
            )
            c.command(f"tp @s {nx + 0.5} {ny} {nz + 0.5} -90 40", settle=0.1)
            seq = c.use_item(hand=0, yaw=-90.0, pitch=40.0)
            c.wait_ack(seq, "nether-water-bucket-ack")
            c.drain(0.35)
            nether_after = block_state_info(c.block(*n_target))
            require(
                nether_after[0] != "water" and is_air(c.block(*n_target)),
                f"nether-water-must-evaporate:got={nether_after}",
            )

            return {
                "overworld_roundtrip": "PASS",
                "nether_target_after": nether_after,
            }


def probe_redstone_carried_power(binary: Path) -> dict:
    """Lever strongly powers a solid block, carrying power over the wire to open
    adjacent wooden/iron doors and trapdoors (`open=true`)."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ProbeClient(game, "RedstoneProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")

            conductor = (x + 2, y, z)
            lever_pos = (x + 2, y + 1, z)
            wood_door = (x + 3, y, z)
            wood_door_top = (x + 3, y + 1, z)
            iron_door = (x + 2, y, z + 1)
            iron_door_top = (x + 2, y + 1, z + 1)
            wood_trap = (x + 1, y, z)
            iron_trap = (x + 2, y, z - 1)

            # Solid floor under conductor and doors so doors stay supported.
            for fx, fz in ((x + 2, z), (x + 3, z), (x + 2, z + 1), (x + 1, z), (x + 2, z - 1)):
                c.command(f"setblock {fx} {y - 1} {fz} stone", settle=0.02)

            c.setblock_wait(
                conductor,
                "stone",
                "redstone-conductor",
                predicate=lambda st: block_state_info(st)[0] == "stone",
            )
            c.setblock_wait(
                wood_door,
                "oak_door[facing=west,half=lower,hinge=left,open=false,powered=false]",
                "wood-door-lower",
                predicate=lambda st: state_has_prop(st, "oak_door", "open", "false"),
            )
            c.setblock_wait(
                wood_door_top,
                "oak_door[facing=west,half=upper,hinge=left,open=false,powered=false]",
                "wood-door-upper",
                predicate=lambda st: state_has_prop(st, "oak_door", "half", "upper"),
            )
            c.setblock_wait(
                iron_door,
                "iron_door[facing=north,half=lower,hinge=left,open=false,powered=false]",
                "iron-door-lower",
                predicate=lambda st: state_has_prop(st, "iron_door", "open", "false"),
            )
            c.setblock_wait(
                iron_door_top,
                "iron_door[facing=north,half=upper,hinge=left,open=false,powered=false]",
                "iron-door-upper",
                predicate=lambda st: state_has_prop(st, "iron_door", "half", "upper"),
            )
            c.setblock_wait(
                wood_trap,
                "oak_trapdoor[facing=east,half=bottom,open=false,powered=false,waterlogged=false]",
                "wood-trapdoor",
                predicate=lambda st: state_has_prop(st, "oak_trapdoor", "open", "false"),
            )
            c.setblock_wait(
                iron_trap,
                "iron_trapdoor[facing=south,half=bottom,open=false,powered=false,waterlogged=false]",
                "iron-trapdoor",
                predicate=lambda st: state_has_prop(st, "iron_trapdoor", "open", "false"),
            )
            c.setblock_wait(
                lever_pos,
                "lever[face=floor,facing=north,powered=false]",
                "lever-unpowered",
                predicate=lambda st: state_has_prop(st, "lever", "powered", "false"),
            )

            # Flip lever ON: strongly powers `conductor` -> carried power opens all four.
            seq = c.use_on(lever_pos, face=1)
            c.wait_ack(seq, "lever-on-ack")
            c.until(
                lambda *_: state_has_prop(c.block(*lever_pos), "lever", "powered", "true"),
                f"lever-powered-true:got={block_state_info(c.block(*lever_pos))}",
            )
            targets = (
                ("oak_door", wood_door),
                ("iron_door", iron_door),
                ("oak_trapdoor", wood_trap),
                ("iron_trapdoor", iron_trap),
            )
            for name, pos in targets:
                c.until(
                    lambda *_, name=name, pos=pos: state_has_prop(c.block(*pos), name, "open", "true"),
                    f"carried-power-opens-{name}:got={block_state_info(c.block(*pos))}",
                )

            # Flip lever OFF: doors/trapdoors close back over the wire.
            seq = c.use_on(lever_pos, face=1)
            c.wait_ack(seq, "lever-off-ack")
            c.until(
                lambda *_: state_has_prop(c.block(*lever_pos), "lever", "powered", "false"),
                f"lever-powered-false:got={block_state_info(c.block(*lever_pos))}",
            )
            for name, pos in targets:
                c.until(
                    lambda *_, name=name, pos=pos: state_has_prop(c.block(*pos), name, "open", "false"),
                    f"carried-power-closes-{name}:got={block_state_info(c.block(*pos))}",
                )

            return {
                "lever_carried_power": "PASS",
                "targets_verified": [name for name, _ in targets],
            }


def probe_spawn_protection_resync(binary: Path) -> dict:
    """Non-OP client breaking/placing inside spawn protection gets rejected with
    authoritative resync (`c.block` unchanged), while OP-4 client succeeds."""
    op_name = "SpawnOp"
    guest_name = "SpawnGuest"

    with tempfile.TemporaryDirectory(prefix="megu-spawn-protect-") as tmp:
        root = Path(tmp)
        (root / "server.properties").write_text("spawn-protection=16\n", encoding="utf-8")
        (root / "ops.json").write_text(
            json.dumps(
                [
                    {
                        "uuid": offline_uuid(op_name),
                        "name": op_name,
                        "level": 4,
                        "bypassesPlayerLimit": False,
                    }
                ],
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
        # Explicitly unset MEGU_ALLOW_PLAYER_ADMIN_COMMANDS so only ops.json grants OP-4.
        with local_server(binary, root, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": None}) as game:
            with ProbeClient(game, guest_name) as guest, ProbeClient(game, op_name) as op:
                gx, gy, gz = guest.enter(view=2)
                op.enter(view=2)

                # Anchor fixtures relative to guest's own spawn (inside spawn protection
                # and strictly within reach of guest).
                break_target = (gx + 2, gy, gz)
                place_base = (gx + 2, gy - 1, gz + 1)
                place_target = (gx + 2, gy, gz + 1)

                op.command("megu claim spawn-radius 16")
                op.command(f"gamemode survival {guest_name}")
                op.command(f"gamemode survival {op_name}")
                op.command(f"effect give {guest_name} minecraft:haste 60 255 true")
                op.command(f"effect give {op_name} minecraft:haste 60 255 true")
                op.setblock_wait(
                    break_target,
                    "oak_log",
                    "spawn-protect-break-fixture",
                    predicate=lambda st: block_state_info(st)[0] == "oak_log",
                )
                op.setblock_wait(
                    place_base,
                    "stone",
                    "spawn-protect-place-base",
                    predicate=lambda st: block_state_info(st)[0] == "stone",
                )
                op.setblock_wait(
                    place_target,
                    "air",
                    "spawn-protect-place-air",
                    predicate=is_air,
                )

                # Ensure guest has seen the fixtures and holds a placeable stone block.
                guest.until(
                    lambda *_: block_state_info(guest.block(*break_target))[0] == "oak_log",
                    "guest-sees-break-fixture",
                )
                guest.until(
                    lambda *_: block_state_info(guest.block(*place_base))[0] == "stone"
                    and is_air(guest.block(*place_target)),
                    "guest-sees-place-fixture",
                )
                op.command(f"clear {guest_name}", settle=0.1)
                guest.slot_updates.pop((0, 36), None)
                op.command(f"give {guest_name} minecraft:stone 1", settle=0.05)
                guest.until(
                    lambda *_: (0, 36) in guest.slot_updates and guest.slot_updates[(0, 36)][1] == 1,
                    "guest-receives-stone",
                )
                guest.set_held(0)

                # Non-OP attempts to break `break_target` -> rejected, resynced unchanged.
                seq_start = guest.dig(break_target, status=0)
                seq_stop = guest.dig(break_target, status=2)
                guest.wait_ack(seq_start, "guest-break-start-ack")
                guest.wait_ack(seq_stop, "guest-break-stop-ack")
                guest.drain(0.3)
                require(
                    block_state_info(guest.block(*break_target))[0] == "oak_log",
                    f"guest-break-must-be-rejected:got={block_state_info(guest.block(*break_target))}",
                )

                # Non-OP attempts to place stone at `place_target` -> rejected, resynced unchanged.
                seq_place = guest.use_on(place_base, face=1)
                guest.wait_ack(seq_place, "guest-place-ack")
                guest.drain(0.3)
                require(
                    is_air(guest.block(*place_target)),
                    f"guest-place-must-be-rejected:got={block_state_info(guest.block(*place_target))}",
                )

                # Move OP within reach of both targets and verify OP succeeds at both.
                op.move(gx + 0.5, float(gy), gz + 0.5)
                time.sleep(0.15)
                seq_op_start = op.dig(break_target, status=0)
                op.wait_ack(seq_op_start, "op-break-start-ack")
                time.sleep(0.15)
                seq_op_break = op.dig(break_target, status=2)
                op.wait_ack(seq_op_break, "op-break-ack")
                op.until(
                    lambda *_: is_air(op.block(*break_target)),
                    f"op-break-must-succeed:got={block_state_info(op.block(*break_target))}",
                )

                op.give_hotbar0("stone", count=1, label="op-give-stone")
                seq_op_place = op.use_on(place_base, face=1)
                op.wait_ack(seq_op_place, "op-place-ack")
                op.until(
                    lambda *_: block_state_info(op.block(*place_target))[0] == "stone",
                    f"op-place-must-succeed:got={block_state_info(op.block(*place_target))}",
                )

                return {
                    "guest_break_rejected": "PASS",
                    "guest_place_rejected": "PASS",
                    "op_break_succeeded": "PASS",
                    "op_place_succeeded": "PASS",
                }


def probe_container_wire_sync(binary: Path) -> dict:
    """Place chest, open container, verify 0x33 window open + 0x13/0x15 slot sync,
    close cleanly (0x0f), and re-open to verify persisted chest slot state."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ProbeClient(game, "ContainerProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")

            chest_pos = (x + 2, y, z)
            c.command(f"setblock {chest_pos[0]} {chest_pos[1] - 1} {chest_pos[2]} stone", settle=0.03)
            c.command(f"setblock {chest_pos[0]} {chest_pos[1] + 1} {chest_pos[2]} air", settle=0.03)
            c.setblock_wait(
                chest_pos,
                "chest[facing=west,type=single,waterlogged=false]",
                "chest-fixture",
                predicate=lambda st: block_state_info(st)[0] == "chest",
            )
            c.give_hotbar0("oak_log", count=4, expected_item_id=ITEM_OAK_LOG, label="chest-give-logs")

            # Open chest via 0x38 use_item_on.
            menus_before = len(c.menus)
            c.window_contents.clear()
            seq = c.use_on(chest_pos, face=1)
            c.wait_ack(seq, "chest-open-ack")
            c.until(lambda *_: len(c.menus) > menus_before, "chest-open-screen-0x33")
            window_id, menu_type = c.menus[-1]
            require(window_id > 0, f"chest-window-id-positive:{window_id}")
            require(menu_type == MENU_GENERIC_9X3, f"chest-menu-type:{menu_type}")

            c.until(lambda *_: window_id in c.window_contents, "chest-initial-contents-0x13")
            contents = c.window_contents[window_id]
            require(len(contents) == 63, f"chest-slot-count:{len(contents)}")
            require(contents[0] == (0, 0), f"chest-slot0-initially-empty:{contents[0]}")
            require(contents[54] == (ITEM_OAK_LOG, 4), f"chest-hotbar0-synced:{contents[54]}")

            # Deposit 4 oak logs from hotbar 0 (menu slot 54) into chest slot 0.
            c.click(window_id, 54)
            c.until(
                lambda *_: c.slot_updates.get((window_id, 54)) == (0, 0),
                f"chest-lift-hotbar0:slots={c.slot_updates}",
            )
            c.until(
                lambda *_: c.slot_updates.get((255, -1)) == (ITEM_OAK_LOG, 4),
                f"chest-cursor-holds-logs:cursor={c.slot_updates.get((255, -1))}",
            )
            c.click(window_id, 0)
            c.until(
                lambda *_: c.slot_updates.get((window_id, 0)) == (ITEM_OAK_LOG, 4),
                f"chest-deposit-slot0:slot0={c.slot_updates.get((window_id, 0))}",
            )
            c.until(
                lambda *_: c.slot_updates.get((255, -1)) == (0, 0),
                f"chest-cursor-cleared:cursor={c.slot_updates.get((255, -1))}",
            )

            # Close container cleanly (0x0f), then re-open and verify slot 0 still holds logs.
            c.close_window(window_id)
            c.drain(0.2)

            menus_before = len(c.menus)
            c.window_contents.clear()
            seq = c.use_on(chest_pos, face=1)
            c.wait_ack(seq, "chest-reopen-ack")
            c.until(lambda *_: len(c.menus) > menus_before, "chest-reopen-screen-0x33")
            window2, menu_type2 = c.menus[-1]
            require(menu_type2 == MENU_GENERIC_9X3, f"chest-reopen-menu-type:{menu_type2}")
            c.until(lambda *_: window2 in c.window_contents, "chest-reopen-contents-0x13")
            require(
                c.window_contents[window2][0] == (ITEM_OAK_LOG, 4),
                f"chest-reopen-slot0-persisted:{c.window_contents[window2][0]}",
            )
            c.close_window(window2)
            c.drain(0.15)

            return {
                "window_id": window_id,
                "reopen_window_id": window2,
                "deposited_slot0": c.window_contents[window2][0],
            }


PROBES = {
    "kelp_water_source": probe_kelp_water_source,
    "nether_bucket_evaporate": probe_nether_bucket_evaporate,
    "redstone_carried_power": probe_redstone_carried_power,
    "spawn_protection_resync": probe_spawn_protection_resync,
    "container_wire_sync": probe_container_wire_sync,
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--server-bin",
        default=str(ROOT / "target/debug/megu"),
        help="Path to the compiled megu server binary",
    )
    parser.add_argument(
        "--probe",
        default="all",
        choices=("all", *PROBES.keys()),
        help="Single probe name to execute, or 'all' to run sequentially",
    )
    args = parser.parse_args()

    os.environ.setdefault("MC_PROBE_DEADLINE", "20")
    binary = Path(args.server_bin).resolve()
    selected = list(PROBES.keys()) if args.probe == "all" else [args.probe]

    summary = {
        "protocol": 767,
        "server_bin": str(binary),
        "probes": {},
        "success": False,
    }
    if not binary.is_file():
        summary["error"] = f"missing-server-binary:{binary}"
        print(json.dumps(summary, sort_keys=True))
        return 1

    all_ok = True
    for name in selected:
        t0 = time.monotonic()
        try:
            detail = PROBES[name](binary)
            summary["probes"][name] = {
                "status": "PASS",
                "elapsed_s": round(time.monotonic() - t0, 3),
                "detail": detail,
            }
        except (AssertionError, OSError, TimeoutError, ValueError) as exc:
            all_ok = False
            summary["probes"][name] = {
                "status": "FAIL",
                "elapsed_s": round(time.monotonic() - t0, 3),
                "error": f"{type(exc).__name__}: {exc}",
            }

    summary["success"] = all_ok
    print(json.dumps(summary, sort_keys=True))
    return 0 if all_ok else 1


if __name__ == "__main__":
    sys.exit(main())
