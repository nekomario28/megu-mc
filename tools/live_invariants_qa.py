#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fast end-to-end live-world invariant QA for Megu 1.21.1.

Runs against the real compiled `megu` server binary (no mocks) and verifies
whole-class runtime invariants in ~5 seconds so regressions are caught before
interactive testing:

  1. Real 1.21.1 Vanilla datapack boot + spawn preparation latency.
  2. Protocol-767 Handshake -> Login -> Config -> Play handshake + live chunk
     streaming throughput.
  3. Open-sky skylight invariant across real generated chunks: zero open-sky
     `air` / `cave_air` / `void_air` voxels may arrive with `sky_light < 15`.
  4. Real-play survival & persistence phase: capture SynchronizePlayerPosition
     (0x40) + ConfirmTeleportation (C2S 0x00), step movement (C2S 0x1A),
     place an oak_door + gold_block marker via console `setblock`, toggle the
     door with UseItemOn (0x38) asserting S2C BlockUpdate (0x09/0x49) and a
     door SoundEffect (0x68). Then exercise cooked_beef give/UseItem (0x39),
     zombie summon + Interact attack (0x16) damage/hurt packets, survival fall
     damage via SetHealth (0x5D), chest slot deposit/close/reopen + crafting
     table OpenScreen (0x33)/SetContainerContent (0x13) round-trip, and
     Overworld -> Nether -> End -> Overworld respawn (0x47) + chunk streaming.
     Finally verify the gold_block marker and chest slot 0 persist after a full
     server reboot on the same world directory.
  5. Save & Quit latency, durability, and zero-duplicate-save invariant:
     pause + client disconnect + SIGTERM must exit cleanly (rc == 0) well
     within budget, persist `world_overlay.bin` and
     `world_snapshot_manifest.bin`, and execute at most one disk write pass.

Usage:
    python3 tools/live_invariants_qa.py [--server-bin PATH] [--seed N] [--min-chunks N]
        [--max-save-ms MS] [--skip-gameplay]
"""

from __future__ import annotations

import argparse
from collections import defaultdict
import json
import math
import os
import pathlib
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time


REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent


def find_default_server_bin() -> pathlib.Path:
    candidates = [
        REPO_ROOT / "target" / "fast" / "megu",
        REPO_ROOT / "target" / "release" / "megu",
        REPO_ROOT / "target" / "debug" / "megu",
        pathlib.Path.home() / ".minecraft" / "bin" / "megu",
    ]
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    return candidates[0]


def varint(n: int) -> bytes:
    out = bytearray()
    n &= 0xFFFFFFFF
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def read_varint_buf(buf: bytes | bytearray, i: int) -> tuple[int, int]:
    num = 0
    shift = 0
    while True:
        v = buf[i]
        i += 1
        num |= (v & 0x7F) << shift
        if not (v & 0x80):
            return num, i
        shift += 7


def send_pkt(sock: socket.socket, pid: int, data: bytes = b"") -> None:
    body = varint(pid) + data
    sock.sendall(varint(len(body)) + body)


def read_varint_sock(sock: socket.socket) -> int:
    num = 0
    shift = 0
    while True:
        b = sock.recv(1)
        if not b:
            raise EOFError("socket closed")
        v = b[0]
        num |= (v & 0x7F) << shift
        if not (v & 0x80):
            return num
        shift += 7


def recv_pkt(sock: socket.socket) -> tuple[int, bytes]:
    length = read_varint_sock(sock)
    buf = bytearray()
    while len(buf) < length:
        chunk = sock.recv(length - len(buf))
        if not chunk:
            raise EOFError("truncated packet")
        buf.extend(chunk)
    pid, i = read_varint_buf(buf, 0)
    return pid, bytes(buf[i:])


def skip_nbt_tag(buf: bytes, i: int, tag_type: int) -> int:
    if tag_type == 1:
        return i + 1
    if tag_type == 2:
        return i + 2
    if tag_type == 3:
        return i + 4
    if tag_type == 4:
        return i + 8
    if tag_type == 5:
        return i + 4
    if tag_type == 6:
        return i + 8
    if tag_type == 7:
        n = struct.unpack_from(">i", buf, i)[0]
        return i + 4 + n
    if tag_type == 8:
        n = struct.unpack_from(">H", buf, i)[0]
        return i + 2 + n
    if tag_type == 9:
        et = buf[i]
        n = struct.unpack_from(">i", buf, i + 1)[0]
        i += 5
        for _ in range(max(0, n)):
            i = skip_nbt_tag(buf, i, et)
        return i
    if tag_type == 10:
        while True:
            t = buf[i]
            i += 1
            if t == 0:
                return i
            nlen = struct.unpack_from(">H", buf, i)[0]
            i += 2 + nlen
            i = skip_nbt_tag(buf, i, t)
    if tag_type == 11:
        n = struct.unpack_from(">i", buf, i)[0]
        return i + 4 + 4 * n
    if tag_type == 12:
        n = struct.unpack_from(">i", buf, i)[0]
        return i + 4 + 8 * n
    raise ValueError(f"invalid NBT tag type {tag_type}")


def decode_chunk(data: bytes):
    cx, cz = struct.unpack_from(">ii", data, 0)
    i = 8
    if data[i] != 10:
        raise ValueError(f"expected compound heightmaps NBT, got {data[i]}")
    i = skip_nbt_tag(data, i + 1, 10)
    sec_len, i = read_varint_buf(data, i)
    sec_end = i + sec_len
    sections = []
    while i < sec_end:
        non_air = struct.unpack_from(">h", data, i)[0]
        i += 2
        bpe = data[i]
        i += 1
        if bpe == 0:
            val, i = read_varint_buf(data, i)
            arr_len, i = read_varint_buf(data, i)
            i += arr_len * 8
            states = [val] * 4096
        elif bpe <= 8:
            plen, i = read_varint_buf(data, i)
            pal = []
            for _ in range(plen):
                v, i = read_varint_buf(data, i)
                pal.append(v)
            arr_len, i = read_varint_buf(data, i)
            words = struct.unpack_from(f">{arr_len}Q", data, i)
            i += arr_len * 8
            epw = 64 // bpe
            mask = (1 << bpe) - 1
            states = [pal[(words[k // epw] >> ((k % epw) * bpe)) & mask] for k in range(4096)]
        else:
            arr_len, i = read_varint_buf(data, i)
            words = struct.unpack_from(f">{arr_len}Q", data, i)
            i += arr_len * 8
            epw = 64 // bpe
            mask = (1 << bpe) - 1
            states = [(words[k // epw] >> ((k % epw) * bpe)) & mask for k in range(4096)]
        bbpe = data[i]
        i += 1
        if bbpe == 0:
            _, i = read_varint_buf(data, i)
            al, i = read_varint_buf(data, i)
            i += al * 8
        elif bbpe <= 3:
            plen, i = read_varint_buf(data, i)
            for _ in range(plen):
                _, i = read_varint_buf(data, i)
            al, i = read_varint_buf(data, i)
            i += al * 8
        else:
            al, i = read_varint_buf(data, i)
            i += al * 8
        sections.append((non_air, states))
    nbe, i = read_varint_buf(data, i)
    for _ in range(nbe):
        i += 3
        _, i = read_varint_buf(data, i)
        t = data[i]
        i += 1
        if t != 0:
            i = skip_nbt_tag(data, i, t)

    def read_bitset(pos: int) -> tuple[tuple[int, ...], int]:
        n, pos = read_varint_buf(data, pos)
        words = struct.unpack_from(f">{n}Q", data, pos)
        return words, pos + n * 8

    sky_mask, i = read_bitset(i)
    _blk_mask, i = read_bitset(i)
    esky_mask, i = read_bitset(i)
    _eblk_mask, i = read_bitset(i)
    nsky, i = read_varint_buf(data, i)
    sky_arrs = []
    for _ in range(nsky):
        al, i = read_varint_buf(data, i)
        sky_arrs.append(data[i : i + al])
        i += al
    return cx, cz, sections, sky_mask, esky_mask, sky_arrs


def bs_get(words: tuple[int, ...], bit: int) -> bool:
    wi = bit // 64
    return wi < len(words) and ((words[wi] >> (bit % 64)) & 1) != 0


def load_air_ids() -> tuple[set[int], dict[int, str]]:
    path = REPO_ROOT / "assets" / "block_states_1211.json"
    if not path.is_file():
        return {0}, {0: "minecraft:air"}
    data = json.loads(path.read_text(encoding="utf-8"))
    air_ids: set[int] = set()
    name_of: dict[int, str] = {}
    for row in data["blocks"]:
        name, start, count = row[0], row[1], row[2]
        for s in range(start, start + count):
            name_of[s] = name
            if name in ("minecraft:air", "minecraft:cave_air", "minecraft:void_air"):
                air_ids.add(s)
    return air_ids, name_of


def pack_position(x: int, y: int, z: int) -> bytes:
    packed = ((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF)
    return struct.pack(">Q", packed)


def unpack_position(data: bytes) -> tuple[int, int, int]:
    packed = struct.unpack_from(">Q", data, 0)[0]

    def signed(value: int, bits: int) -> int:
        return value - (1 << bits) if value & (1 << (bits - 1)) else value

    return (
        signed(packed >> 38, 26),
        signed(packed & 0xFFF, 12),
        signed((packed >> 12) & 0x3FFFFFF, 26),
    )


def parse_sound_name(data: bytes) -> str:
    holder, i = read_varint_buf(data, 0)
    if holder == 0:
        n, i = read_varint_buf(data, i)
        return data[i : i + n].decode("utf-8", "replace")
    return f"id:{holder}"


def read_string_buf(buf: bytes | bytearray, i: int) -> tuple[str, int]:
    n, i = read_varint_buf(buf, i)
    return bytes(buf[i : i + n]).decode("utf-8", "replace"), i + n


def parse_stack_plain(buf: bytes | bytearray, i: int) -> tuple[dict, int]:
    """One `ItemStack` wire body for the component-free stacks this QA moves."""
    count, i = read_varint_buf(buf, i)
    if count == 0:
        return {"item": 0, "count": 0, "components": False}, i
    item, i = read_varint_buf(buf, i)
    added, i = read_varint_buf(buf, i)
    removed, i = read_varint_buf(buf, i)
    if added or removed:
        raise ValueError("item stack carries components unsupported by live QA decoder")
    return {"item": item, "count": count, "components": False}, i


def parse_container_content(data: bytes) -> dict:
    window = data[0]
    i = 1
    state_id, i = read_varint_buf(data, i)
    count, i = read_varint_buf(data, i)
    slots = []
    for _ in range(count):
        stack, i = parse_stack_plain(data, i)
        slots.append(stack)
    carried, i = parse_stack_plain(data, i)
    return {
        "window": window,
        "state_id": state_id,
        "slots": slots,
        "carried": carried,
    }


def parse_container_slot(data: bytes) -> dict:
    window = data[0]
    state_id, i = read_varint_buf(data, 1)
    slot = struct.unpack_from(">h", data, i)[0]
    i += 2
    stack, i = parse_stack_plain(data, i)
    return {"window": window, "state_id": state_id, "slot": slot, "stack": stack}


def parse_open_screen(data: bytes) -> dict:
    window, i = read_varint_buf(data, 0)
    menu_type, i = read_varint_buf(data, i)
    return {"window": window, "menu_type": menu_type}


def parse_respawn_dimension(data: bytes) -> tuple[int, str]:
    dim_type, i = read_varint_buf(data, 0)
    name, i = read_string_buf(data, i)
    return dim_type, name


def parse_add_entity(data: bytes) -> dict:
    eid, i = read_varint_buf(data, 0)
    i += 16  # UUID
    etype, i = read_varint_buf(data, i)
    x, y, z = struct.unpack_from(">ddd", data, i)
    return {"eid": eid, "etype": etype, "x": x, "y": y, "z": z}


def parse_set_health(data: bytes) -> tuple[float, int, float]:
    hp = struct.unpack_from(">f", data, 0)[0]
    food, i = read_varint_buf(data, 4)
    saturation = struct.unpack_from(">f", data, i)[0]
    return hp, food, saturation


def confirm_sync_teleport(sock: socket.socket, data: bytes):
    px, py, pz = struct.unpack_from(">ddd", data, 0)
    yaw, pitch = struct.unpack_from(">ff", data, 24)
    flags = data[32]
    teleport_id, _ = read_varint_buf(data, 33)
    send_pkt(sock, 0x00, varint(teleport_id))
    return (px, py, pz, yaw, pitch, flags, teleport_id)


class PlaySession:
    """Minimal packet pump for the post-stream gameplay/reboot phases."""

    def __init__(self, sock: socket.socket, proc: subprocess.Popen):
        self.sock = sock
        self.proc = proc
        self.pos: tuple[float, float, float] | None = None
        self.teleport = None
        self.teleports: list[tuple] = []
        self.block_updates: list[tuple[tuple[int, int, int], int]] = []
        self.sounds: list[str] = []
        self.chunks: dict[tuple[int, int], list] = {}
        self.current_dim = "minecraft:overworld"
        self.dim_chunks: dict[str, int] = defaultdict(int)
        self.respawns: list[dict] = []
        self.last_respawn_at: float = 0.0
        self.open_screens: list[dict] = []
        self.container_events: list[dict] = []
        self.slot_events: list[dict] = []
        self.window_state: dict[int, int] = {}
        self.container_closes: list[int] = []
        self.health_updates: list[tuple[float, int, float]] = []
        self.damage_events = 0
        self.hurt_animations: list[int] = []
        self.entity_events: list[tuple[int, int]] = []
        self.entity_data_eids: list[int] = []
        self.add_entities: list[dict] = []
        self.acks: list[int] = []
        self.game_events: list[tuple[int, float]] = []
        self.parse_errors: list[str] = []

    def _parse_guard(self, pid: int, parse):
        try:
            parse()
        except Exception as exc:  # keep the wire pump alive and surface the defect
            self.parse_errors.append(f"pid=0x{pid:02x}: {exc}")

    def handle(self, pid: int, data: bytes) -> None:
        if pid == 0x26:
            send_pkt(self.sock, 0x18, data)
        elif pid == 0x0C:
            send_pkt(self.sock, 0x08, struct.pack(">f", 25.0))
        elif pid == 0x40:
            self.teleport = confirm_sync_teleport(self.sock, data)
            self.pos = self.teleport[:3]
            self.teleports.append(self.teleport)
        elif pid == 0x09:
            x, y, z = unpack_position(data[:8])
            st, _ = read_varint_buf(data, 8)
            self.block_updates.append(((x, y, z), st))
        elif pid == 0x49:
            # ClientboundSectionBlocksUpdatePacket: section position + count +
            # varlong records `(state << 12) | local_idx`.
            section = struct.unpack_from(">Q", data, 0)[0]

            def signed(value: int, bits: int) -> int:
                return value - (1 << bits) if value & (1 << (bits - 1)) else value

            sx = signed(section >> 42, 22)
            sz = signed((section >> 20) & 0x3FFFFF, 22)
            sy = signed(section & 0xFFFFF, 20)
            count, i = read_varint_buf(data, 8)
            for _ in range(count):
                record, i = read_varint_buf(data, i)
                x = sx * 16 + ((record >> 8) & 15)
                y = sy * 16 + (record & 15)
                z = sz * 16 + ((record >> 4) & 15)
                self.block_updates.append(((x, y, z), record >> 12))
        elif pid == 0x68:
            self.sounds.append(parse_sound_name(data))
        elif pid == 0x27:
            cx, cz, sections, _, _, _ = decode_chunk(data)
            self.chunks[(cx, cz)] = sections
            if any(non_air > 0 for non_air, _ in sections):
                self.dim_chunks[self.current_dim] += 1
        elif pid == 0x01:

            def _add():
                self.add_entities.append(parse_add_entity(data))

            self._parse_guard(pid, _add)
        elif pid == 0x13:

            def _content():
                ev = parse_container_content(data)
                self.container_events.append(ev)
                self.window_state[ev["window"]] = ev["state_id"]

            self._parse_guard(pid, _content)
        elif pid == 0x15:

            def _slot():
                ev = parse_container_slot(data)
                self.slot_events.append(ev)
                self.window_state[ev["window"]] = ev["state_id"]

            self._parse_guard(pid, _slot)
        elif pid == 0x33:

            def _screen():
                self.open_screens.append(parse_open_screen(data))

            self._parse_guard(pid, _screen)
        elif pid == 0x47:

            def _respawn():
                dim_type, name = parse_respawn_dimension(data)
                self.respawns.append({"dim_type": dim_type, "dimension": name})
                self.last_respawn_at = time.monotonic()
                self.current_dim = name
                self.chunks.clear()

            self._parse_guard(pid, _respawn)
        elif pid == 0x12:
            self.container_closes.append(data[0] if data else -1)
        elif pid == 0x1A:
            self.damage_events += 1
        elif pid == 0x1F:

            def _entity_event():
                if len(data) >= 5:
                    eid = struct.unpack_from(">i", data, 0)[0]
                    self.entity_events.append((eid, data[4]))

            self._parse_guard(pid, _entity_event)
        elif pid == 0x24:

            def _hurt():
                eid, _ = read_varint_buf(data, 0)
                self.hurt_animations.append(eid)

            self._parse_guard(pid, _hurt)
        elif pid == 0x58:

            def _meta():
                eid, _ = read_varint_buf(data, 0)
                self.entity_data_eids.append(eid)

            self._parse_guard(pid, _meta)
        elif pid == 0x5D:

            def _health():
                self.health_updates.append(parse_set_health(data))

            self._parse_guard(pid, _health)
        elif pid == 0x05:

            def _ack():
                seq, _ = read_varint_buf(data, 0)
                self.acks.append(seq)

            self._parse_guard(pid, _ack)
        elif pid == 0x22:

            def _game_event():
                if len(data) >= 5:
                    event = data[0]
                    value = struct.unpack_from(">f", data, 1)[0]
                    self.game_events.append((event, value))

            self._parse_guard(pid, _game_event)


def pump_packets(session: PlaySession, deadline: float) -> None:
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return
        if session.proc.poll() is not None:
            raise RuntimeError(
                f"server exited during gameplay (rc={session.proc.returncode})"
            )
        session.sock.settimeout(min(0.2, max(0.01, remaining)))
        try:
            pid, data = recv_pkt(session.sock)
        except socket.timeout:
            continue
        except EOFError:
            raise RuntimeError("connection closed by server during gameplay")
        session.handle(pid, data)


def pump_until(
    session: PlaySession,
    predicate,
    timeout: float,
    quiet_tail: float = 0.0,
) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            if quiet_tail > 0.0:
                pump_packets(session, time.monotonic() + quiet_tail)
            return True
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        if session.proc.poll() is not None:
            raise RuntimeError(
                f"server exited during gameplay (rc={session.proc.returncode})"
            )
        session.sock.settimeout(min(0.1, max(0.01, remaining)))
        try:
            pid, data = recv_pkt(session.sock)
        except socket.timeout:
            continue
        except EOFError:
            raise RuntimeError("connection closed by server during gameplay")
        session.handle(pid, data)
    return bool(predicate())


def chunk_block_state(sections: list, x: int, y: int, z: int) -> int | None:
    # Overworld dimension height starts at min_y = -64 (section index 0).
    sy = (y + 64) // 16
    if sy < 0 or sy >= len(sections):
        return None
    _, states = sections[sy]
    idx = ((y & 15) << 8) | ((z & 15) << 4) | (x & 15)
    return states[idx]


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def make_server_env(td: pathlib.Path, port: int, seed: int) -> dict[str, str]:
    env = os.environ.copy()
    env.update(
        {
            "MEGU_BIND_ADDR": "127.0.0.1",
            "MEGU_PORT": str(port),
            "MEGU_WORLD_DIR": str(td),
            "MEGU_SINGLEPLAYER_INTEGRATED": "1",
            "MEGU_TRACE_SAVE": "1",
            "MEGU_SEED": str(seed),
            "MEGU_VIEW_DISTANCE": "8",
            "MEGU_COMPRESSION_THRESHOLD": "-1",
        }
    )
    return env


def send_console(proc: subprocess.Popen, lines: str | list[str]) -> None:
    if proc.stdin is None:
        raise RuntimeError("server stdin unavailable")
    if isinstance(lines, str):
        lines = [lines]
    proc.stdin.write("\n".join(lines) + "\n")
    proc.stdin.flush()


def send_use_item_on(sock: socket.socket, pos: tuple[int, int, int], seq: int, face: int = 1) -> None:
    body = (
        varint(0)
        + pack_position(*pos)
        + varint(face)
        + struct.pack(">fff", 0.5, 0.5, 0.5)
        + b"\x00"
        + varint(seq)
    )
    send_pkt(sock, 0x38, body)


def send_container_click(
    sock: socket.socket,
    window: int,
    state_id: int,
    slot: int,
    button: int = 0,
    mode: int = 0,
) -> None:
    body = (
        bytes([window & 0xFF])
        + varint(state_id)
        + struct.pack(">hB", slot, button)
        + varint(mode)
        + varint(0)  # changed slots
        + varint(0)  # carried stack empty
    )
    send_pkt(sock, 0x0E, body)


def send_dig_status(sock: socket.socket, status: int, seq: int) -> None:
    body = varint(status) + pack_position(0, 0, 0) + b"\x01" + varint(seq)
    send_pkt(sock, 0x24, body)


def run_extended_gameplay_phase(
    session: PlaySession,
    proc: subprocess.Popen,
    failures: list[str],
    info: dict,
    spawn_pos: tuple[float, float, float],
    login_at: float,
) -> None:
    """Combat, food, fall damage, containers and dimension travel (< 6s)."""
    sock = session.sock
    px, py, pz = spawn_pos
    x0 = math.floor(px + 0.25)
    y0 = math.floor(py)
    z0 = math.floor(pz)
    chest_pos = (x0, y0, z0 - 1)
    table_pos = (x0, y0, z0 - 2)
    fall_x, fall_y, fall_z = x0 - 3, y0, z0 - 3
    info["chest"] = chest_pos
    info["crafting_table"] = table_pos
    info["chest_expected"] = None
    info["combat"] = False
    info["fall"] = False
    info["chest_persist"] = False
    info["nether_chunks"] = 0
    info["end_chunks"] = 0

    # Survival mode + real chest/crafting_table + controlled fall platform.
    update_marker = len(session.block_updates)
    try:
        send_console(
            proc,
            [
                "gamemode survival @a",
                f"setblock {chest_pos[0]} {chest_pos[1] + 1} {chest_pos[2]} minecraft:air",
                f"setblock {table_pos[0]} {table_pos[1] + 1} {table_pos[2]} minecraft:air",
                f"setblock {chest_pos[0]} {chest_pos[1]} {chest_pos[2]} minecraft:chest",
                f"setblock {table_pos[0]} {table_pos[1]} {table_pos[2]} minecraft:crafting_table",
                f"fill {fall_x} {fall_y} {fall_z} {fall_x} {fall_y + 12} {fall_z} minecraft:air",
                f"setblock {fall_x} {fall_y - 1} {fall_z} minecraft:diamond_block",
            ],
        )
        needed = (chest_pos, table_pos, (fall_x, fall_y - 1, fall_z))

        def setup_placed() -> bool:
            updates = session.block_updates[update_marker:]
            return all(any(pos == wanted for pos, _ in updates) for wanted in needed)

        if not pump_until(session, setup_placed, 1.5):
            failures.append(
                "gameplay: survival setblocks for chest/crafting_table/fall platform "
                f"produced no BlockUpdate (updates={session.block_updates[update_marker:][-8:]})"
            )
            return
    except Exception as exc:
        failures.append(f"gameplay: setup console commands failed: {exc}")
        return

    # 1. Food & Eating: give cooked_beef, verify inventory sync, UseItem flow.
    try:
        slot_marker = len(session.slot_events)
        content_marker = len(session.container_events)
        acks_marker = len(session.acks)
        send_console(proc, "give @a minecraft:cooked_beef 4")

        def got_food() -> bool:
            return any(
                ev["window"] == 0 and ev["slot"] >= 0 and ev["stack"]["count"] > 0
                for ev in session.slot_events[slot_marker:]
            ) or any(
                ev["window"] == 0
                and any(s["count"] > 0 for s in ev["slots"])
                for ev in session.container_events[content_marker:]
            )

        if not pump_until(session, got_food, 1.0):
            failures.append(
                "gameplay: give cooked_beef produced no SetContainerSlot (0x15) "
                "or SetContainerContent (0x13) update"
            )
        else:
            food_slot = None
            food_item = None
            food_count = None
            for ev in session.slot_events[slot_marker:]:
                if ev["window"] == 0 and ev["slot"] >= 0 and ev["stack"]["count"] > 0:
                    food_slot = ev["slot"]
                    food_item = ev["stack"]["item"]
                    food_count = ev["stack"]["count"]
            if food_slot is None:
                for ev in session.container_events[content_marker:]:
                    if ev["window"] == 0:
                        for index, stack in enumerate(ev["slots"]):
                            if stack["count"] > 0:
                                food_slot, food_item, food_count = (
                                    index,
                                    stack["item"],
                                    stack["count"],
                                )
                                break
            if food_slot is None or food_item is None or food_count is None:
                failures.append("gameplay: cooked_beef inventory update lacked an item stack")
            else:
                info["food_slot"] = food_slot
                info["food_item"] = food_item
                info["food_count"] = food_count
                hotbar_idx = food_slot - 36 if 36 <= food_slot <= 44 else 0
                send_pkt(sock, 0x2F, struct.pack(">h", hotbar_idx))
                use_seq = 77
                send_pkt(sock, 0x39, varint(0) + varint(use_seq) + struct.pack(">ff", 0.0, 0.0))
                acked = pump_until(
                    session,
                    lambda: use_seq in session.acks[acks_marker:],
                    0.8,
                )
                send_dig_status(sock, 5, 0)  # release/cancel active item use
                pump_packets(session, time.monotonic() + 0.03)
                alive = proc.poll() is None
                info["food_eat"] = bool(acked and alive)
                if not acked:
                    failures.append(
                        "gameplay: UseItem (0x39) cooked_beef produced no BlockChangedAck (0x05)"
                    )
                if not alive:
                    failures.append("gameplay: server died during cooked_beef UseItem flow")
    except Exception as exc:
        failures.append(f"gameplay: food/eating check failed: {exc}")

    # 2. Chest round-trip (move cooked_beef into chest slot 0, close, reopen).
    try:
        screen_marker = len(session.open_screens)
        content_marker = len(session.container_events)
        send_use_item_on(sock, chest_pos, 201)

        def chest_open() -> bool:
            return any(
                o["window"] == 1 and o["menu_type"] == 2
                for o in session.open_screens[screen_marker:]
            ) and any(
                c["window"] == 1 for c in session.container_events[content_marker:]
            )

        if not pump_until(session, chest_open, 1.0):
            failures.append(
                "gameplay: UseItemOn chest produced no OpenScreen (0x33) + "
                "SetContainerContent (0x13)"
            )
        else:
            chest_window = 1
            food_slot = info.get("food_slot")
            if food_slot is None:
                failures.append("gameplay: no cooked_beef slot for chest deposit")
            else:
                player_wslot = 27 + (food_slot - 9)
                slot_marker = len(session.slot_events)
                state_id = session.window_state.get(chest_window, 0)
                send_container_click(sock, chest_window, state_id, player_wslot, 0, 0)

                def picked_up() -> bool:
                    return any(
                        ev["window"] == chest_window
                        and ev["slot"] == player_wslot
                        and ev["stack"]["count"] == 0
                        for ev in session.slot_events[slot_marker:]
                    )

                if not pump_until(session, picked_up, 1.0):
                    failures.append(
                        "gameplay: ClickContainer (0x0E) pickup from chest player slot "
                        "produced no SetContainerSlot (0x15)"
                    )
                else:
                    slot_marker = len(session.slot_events)
                    state_id = session.window_state.get(chest_window, 0)
                    send_container_click(sock, chest_window, state_id, 0, 0, 0)

                    def deposited() -> bool:
                        return any(
                            ev["window"] == chest_window
                            and ev["slot"] == 0
                            and ev["stack"]["count"] > 0
                            for ev in session.slot_events[slot_marker:]
                        )

                    if not pump_until(session, deposited, 1.0):
                        failures.append(
                            "gameplay: ClickContainer (0x0E) deposit into chest slot 0 "
                            "produced no SetContainerSlot (0x15)"
                        )
                    else:
                        ev = next(
                            ev
                            for ev in session.slot_events[slot_marker:]
                            if ev["window"] == chest_window
                            and ev["slot"] == 0
                            and ev["stack"]["count"] > 0
                        )
                        expected = (ev["stack"]["item"], ev["stack"]["count"])
                        info["chest_expected"] = expected
                        send_pkt(sock, 0x0F, bytes([chest_window]))
                        screen_marker2 = len(session.open_screens)
                        content_marker2 = len(session.container_events)
                        send_use_item_on(sock, chest_pos, 202)

                        def chest_reopened() -> bool:
                            return any(
                                o["window"] == chest_window
                                for o in session.open_screens[screen_marker2:]
                            ) and any(
                                c["window"] == chest_window
                                and len(c["slots"]) > 0
                                and c["slots"][0]["item"] == expected[0]
                                and c["slots"][0]["count"] == expected[1]
                                for c in session.container_events[content_marker2:]
                            )

                        reopened = pump_until(session, chest_reopened, 1.0)
                        if not reopened:
                            failures.append(
                                "gameplay: chest slot 0 item did not round-trip across "
                                "CloseContainer (0x0F) and reopen"
                            )
                        else:
                            info["chest_roundtrip"] = True
                        send_pkt(sock, 0x0F, bytes([chest_window]))
    except Exception as exc:
        failures.append(f"gameplay: chest round-trip failed: {exc}")

    # 3. Crafting table open/close round-trip.
    try:
        screen_marker = len(session.open_screens)
        content_marker = len(session.container_events)
        send_use_item_on(sock, table_pos, 203)

        def table_open() -> bool:
            return any(
                o["window"] == 3 and o["menu_type"] == 12
                for o in session.open_screens[screen_marker:]
            ) and any(
                c["window"] == 3 for c in session.container_events[content_marker:]
            )

        if not pump_until(session, table_open, 1.0):
            failures.append(
                "gameplay: UseItemOn crafting_table produced no OpenScreen (0x33) "
                "menu_type=12 + SetContainerContent (0x13)"
            )
        else:
            info["crafting_table_open"] = True
        send_pkt(sock, 0x0F, bytes([3]))
    except Exception as exc:
        failures.append(f"gameplay: crafting_table round-trip failed: {exc}")

    # 4. Nether -> End -> Overworld dimension travel with real chunk streaming.
    try:
        respawn_marker = len(session.respawns)
        send_console(proc, "execute in minecraft:the_nether run tp @a 0 70 0")
        nether_ok = pump_until(
            session,
            lambda: any(
                r["dimension"] == "minecraft:the_nether"
                for r in session.respawns[respawn_marker:]
            )
            and session.dim_chunks["minecraft:the_nether"] > 0,
            3.0,
        )
        info["nether_respawn"] = any(
            r["dimension"] == "minecraft:the_nether"
            for r in session.respawns[respawn_marker:]
        )
        if not nether_ok:
            failures.append(
                "gameplay: Nether transfer failed "
                f"(respawns={session.respawns[respawn_marker:]}, "
                f"chunks={session.dim_chunks['minecraft:the_nether']})"
            )

        respawn_marker = len(session.respawns)
        send_console(proc, "execute in minecraft:the_end run tp @a 0 70 0")
        end_ok = pump_until(
            session,
            lambda: any(
                r["dimension"] == "minecraft:the_end"
                for r in session.respawns[respawn_marker:]
            )
            and session.dim_chunks["minecraft:the_end"] > 0,
            3.0,
        )
        info["end_respawn"] = any(
            r["dimension"] == "minecraft:the_end"
            for r in session.respawns[respawn_marker:]
        )
        if not end_ok:
            failures.append(
                "gameplay: End transfer failed "
                f"(respawns={session.respawns[respawn_marker:]}, "
                f"chunks={session.dim_chunks['minecraft:the_end']})"
            )

        respawn_marker = len(session.respawns)
        return_tp_marker = len(session.teleports)
        send_console(proc, f"execute in minecraft:overworld run tp @a {px} {py} {pz}")
        back_ok = pump_until(
            session,
            lambda: any(
                r["dimension"] == "minecraft:overworld"
                for r in session.respawns[respawn_marker:]
            )
            and session.current_dim == "minecraft:overworld"
            and len(session.teleports) > return_tp_marker
            and session.pos is not None
            and abs(session.pos[0] - px) < 0.05
            and abs(session.pos[1] - py) < 0.05
            and abs(session.pos[2] - pz) < 0.05,
            3.0,
        )
        info["overworld_return"] = back_ok
        if not back_ok:
            failures.append(
                "gameplay: return to Overworld failed "
                f"(respawns={session.respawns[respawn_marker:]})"
            )
    except Exception as exc:
        failures.append(f"gameplay: dimension travel failed: {exc}")
    info["nether_chunks"] = int(session.dim_chunks["minecraft:the_nether"])
    info["end_chunks"] = int(session.dim_chunks["minecraft:the_end"])

    # 5. Combat & entity attack: summon zombie, capture AddEntity, hit via Interact.
    try:
        cur_pos = session.pos or (px, py, pz)
        zx, zy, zz = cur_pos
        add_marker = len(session.add_entities)
        damage_marker = session.damage_events
        hurt_marker = len(session.hurt_animations)
        event_marker = len(session.entity_events)
        meta_marker = len(session.entity_data_eids)
        send_console(proc, f"summon minecraft:zombie {zx} {zy} {zz}")

        def zombie_added() -> bool:
            return any(
                abs(e["x"] - zx) <= 2.0
                and abs(e["y"] - zy) <= 3.0
                and abs(e["z"] - zz) <= 2.0
                for e in session.add_entities[add_marker:]
            )

        if not pump_until(session, zombie_added, 1.0):
            failures.append(
                "gameplay: summon zombie produced no AddEntity (0x01) near player "
                f"(entities={session.add_entities[add_marker:]})"
            )
        else:
            candidates = [
                e
                for e in session.add_entities[add_marker:]
                if abs(e["x"] - zx) <= 2.0
                and abs(e["y"] - zy) <= 3.0
                and abs(e["z"] - zz) <= 2.0
            ]
            target = min(
                candidates,
                key=lambda e: (e["x"] - zx) ** 2
                + (e["y"] - zy) ** 2
                + (e["z"] - zz) ** 2,
            )
            eid = target["eid"]
            info["zombie_eid"] = eid
            send_pkt(sock, 0x16, varint(eid) + varint(1) + b"\x00")

            def combat_response() -> bool:
                if session.damage_events > damage_marker:
                    return True
                if any(h == eid for h in session.hurt_animations[hurt_marker:]):
                    return True
                if any(
                    event == 2 for _, event in session.entity_events[event_marker:]
                ):
                    return True
                if any(x == eid for x in session.entity_data_eids[meta_marker:]):
                    return True
                return False

            fought = pump_until(session, combat_response, 1.0)
            info["combat"] = fought
            if not fought:
                failures.append(
                    "gameplay: Interact (0x16 attack=1) on zombie produced no "
                    "DamageEvent (0x1A)/EntityEvent (0x1F)/HurtAnimation (0x24)/"
                    "SetEntityData (0x58)"
                )
            send_console(proc, "kill @e[type=minecraft:zombie]")
    except Exception as exc:
        failures.append(f"gameplay: combat check failed: {exc}")

    # 6. Fall damage: wait out login/respawn spawn invulnerability, drop >3 blocks, heal.
    try:
        spawn_invuln_ready = max(login_at, session.last_respawn_at) + 3.25
        if time.monotonic() < spawn_invuln_ready:
            pump_packets(session, spawn_invuln_ready)

        health_marker = len(session.health_updates)
        send_console(proc, "effect give @a minecraft:instant_health 1 10")
        healed = pump_until(
            session, lambda: len(session.health_updates) > health_marker, 1.0
        )
        baseline = (
            session.health_updates[-1][0]
            if healed
            else (session.health_updates[-1][0] if session.health_updates else 20.0)
        )
        info["health_baseline"] = baseline
        if not healed:
            failures.append("gameplay: instant_health produced no SetHealth (0x5D)")

        tx, ty, tz = fall_x + 0.5, float(fall_y + 8), fall_z + 0.5
        tp_marker = len(session.teleports)
        send_console(proc, f"tp @a {tx} {ty} {tz}")
        teleported = pump_until(
            session,
            lambda: len(session.teleports) > tp_marker
            and session.pos is not None
            and abs(session.pos[0] - tx) < 0.05
            and abs(session.pos[1] - ty) < 0.05
            and abs(session.pos[2] - tz) < 0.05,
            1.0,
        )
        if not teleported:
            failures.append(
                f"gameplay: fall teleport to ({tx}, {ty}, {tz}) produced no 0x40"
            )
        else:
            health_marker = len(session.health_updates)
            hurt_marker = len(session.hurt_animations)
            fall_tp_marker = len(session.teleports)
            for y_off in range(8, 0, -1):
                send_pkt(
                    sock,
                    0x1A,
                    struct.pack(">ddd?", tx, float(fall_y + y_off), tz, False),
                )
            send_pkt(
                sock,
                0x1A,
                struct.pack(">ddd?", tx, float(fall_y), tz, True),
            )

            def fell() -> bool:
                return any(
                    hp < baseline - 0.05
                    for hp, _, _ in session.health_updates[health_marker:]
                )

            fell_ok = pump_until(session, fell, 1.2)
            info["fall"] = fell_ok
            if not fell_ok:
                failures.append(
                    f"gameplay: fall damage did not decrease SetHealth (0x5D) from "
                    f"{baseline} (updates={session.health_updates[health_marker:]}, "
                    f"pos={session.pos}, extra_teleports="
                    f"{[t[:3] for t in session.teleports[fall_tp_marker:]]}, "
                    f"hurt={session.hurt_animations[hurt_marker:]}, "
                    f"damage_events={session.damage_events}, "
                    f"block_below={session.block_updates[-4:]})"
                )

            heal_marker = len(session.health_updates)
            send_console(proc, "effect give @a minecraft:instant_health 1 10")
            rest_ok = pump_until(
                session,
                lambda: len(session.health_updates) > heal_marker
                and session.health_updates[-1][0] > baseline - 0.05,
                1.0,
            )
            info["fall_heal"] = rest_ok
            if not rest_ok:
                failures.append(
                    "gameplay: post-fall instant_health did not restore SetHealth "
                    f"(updates={session.health_updates[heal_marker:]})"
                )

        # Restore the original position near the chest for the saved player state.
        tp_marker = len(session.teleports)
        send_console(proc, f"tp @a {px} {py} {pz}")
        pump_until(
            session,
            lambda: len(session.teleports) > tp_marker
            and session.pos is not None
            and abs(session.pos[0] - px) < 0.05
            and abs(session.pos[1] - py) < 0.05
            and abs(session.pos[2] - pz) < 0.05,
            1.0,
        )
    except Exception as exc:
        failures.append(f"gameplay: fall damage check failed: {exc}")

    if session.parse_errors:
        failures.append(f"gameplay: protocol parse errors: {session.parse_errors[:4]}")


def run_gameplay_phase(
    sock: socket.socket,
    proc: subprocess.Popen,
    spawn_pos: tuple[float, float, float] | None,
    login_at: float,
):
    """Real-play survival, combat, food, fall, containers and dimension phase."""
    failures: list[str] = []
    info: dict = {
        "pos": spawn_pos,
        "marker": None,
        "door": None,
        "moved": False,
        "door_toggled": False,
        "door_sound": False,
        "sounds": [],
        "combat": False,
        "fall": False,
        "chest_persist": False,
        "nether_chunks": 0,
        "end_chunks": 0,
    }
    session = PlaySession(sock, proc)
    session.pos = spawn_pos
    if session.pos is None:
        try:
            pump_until(session, lambda: session.pos is not None, 1.0)
        except Exception as exc:
            failures.append(f"gameplay: waiting for spawn teleport failed: {exc}")
            return failures, info
    if session.pos is None:
        failures.append("gameplay: never received SynchronizePlayerPosition (0x40)")
        return failures, info
    px, py, pz = session.pos
    info["pos"] = session.pos

    # 1. Movement: step +0.25 on X, confirm the connection survives.
    try:
        send_pkt(sock, 0x1A, struct.pack(">ddd?", px + 0.25, py, pz, True))
        pump_packets(session, time.monotonic() + 0.1)
        if proc.poll() is not None:
            failures.append("gameplay: server exited after SetPlayerPosition (0x1A)")
            return failures, info
        info["moved"] = True
    except Exception as exc:
        failures.append(f"gameplay: movement check failed: {exc}")
        return failures, info

    # 2. Place a real oak_door + gold_block marker near the moved player.
    mx = px + 0.25
    bx = math.floor(mx) + 1
    by = math.floor(py)
    bz = math.floor(pz)
    marker = (bx + 1, by, bz)
    info["door"] = (bx, by, bz)
    info["marker"] = marker
    try:
        if proc.stdin is None:
            raise RuntimeError("server stdin unavailable")
        lines = [
            f"setblock {bx} {by} {bz} "
            "minecraft:oak_door[facing=north,half=lower,hinge=left,open=false]",
            f"setblock {bx} {by + 1} {bz} "
            "minecraft:oak_door[facing=north,half=upper,hinge=left,open=false]",
            f"setblock {bx + 1} {by} {bz} minecraft:gold_block",
        ]
        proc.stdin.write("\n".join(lines) + "\n")
        proc.stdin.flush()
    except Exception as exc:
        failures.append(f"gameplay: failed to issue console setblock: {exc}")
        return failures, info

    def placed() -> bool:
        seen_door = any(pos == (bx, by, bz) for pos, _ in session.block_updates)
        seen_marker = any(pos == marker for pos, _ in session.block_updates)
        return seen_door and seen_marker

    try:
        if not pump_until(session, placed, 1.5, quiet_tail=0.05):
            failures.append(
                "gameplay: no BlockUpdate (0x09) for placed oak_door/gold_block "
                f"(updates={session.block_updates[-8:]})"
            )
            return failures, info
    except Exception as exc:
        failures.append(f"gameplay: setblock wait failed: {exc}")
        return failures, info
    door_states = [st for pos, st in session.block_updates if pos == (bx, by, bz)]
    door_closed_state = door_states[-1]
    session.block_updates.clear()
    session.sounds.clear()

    # 3. UseItemOn (0x38) clicking the oak_door: flip state + play sound.
    body = (
        varint(0)
        + pack_position(bx, by, bz)
        + varint(1)
        + struct.pack(">fff", 0.5, 0.5, 0.5)
        + b"\x00"
        + varint(0)
    )
    try:
        send_pkt(sock, 0x38, body)

        def door_flipped() -> bool:
            return any(
                pos == (bx, by, bz) and st != door_closed_state
                for pos, st in session.block_updates
            )

        def door_sound() -> bool:
            return any("door" in name for name in session.sounds)

        pump_until(session, lambda: door_flipped() and door_sound(), 1.5)
        info["door_toggled"] = door_flipped()
        info["door_sound"] = door_sound()
        info["sounds"] = list(session.sounds)
        if not info["door_toggled"]:
            failures.append(
                "gameplay: UseItemOn oak_door produced no state-changing BlockUpdate (0x09)"
            )
        if not info["door_sound"]:
            failures.append(
                "gameplay: UseItemOn oak_door produced no SoundEffect (0x68) door sound "
                f"(sounds={session.sounds})"
            )
    except Exception as exc:
        failures.append(f"gameplay: UseItemOn door check failed: {exc}")

    run_extended_gameplay_phase(session, proc, failures, info, (px, py, pz), login_at)
    return failures, info


def check_reboot_persistence(
    server_bin: pathlib.Path,
    td: pathlib.Path,
    seed: int,
    marker: tuple[int, int, int],
    name_of: dict[int, str],
    chest_pos: tuple[int, int, int] | None = None,
    chest_expected: tuple[int, int] | None = None,
) -> tuple[list[str], bool]:
    """Restart the same world and assert the block marker + chest slot persisted."""
    failures: list[str] = []
    chest_persisted = chest_expected is None
    proc2: subprocess.Popen | None = None
    sock2: socket.socket | None = None
    try:
        port2 = free_port()
        env2 = make_server_env(td, port2, seed)
        t0 = time.monotonic()
        proc2 = subprocess.Popen(
            [str(server_bin)],
            cwd=str(td),
            env=env2,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        while time.monotonic() - t0 < 15.0:
            if proc2.poll() is not None:
                _, err2 = proc2.communicate()
                failures.append(
                    f"reboot: server exited early (rc={proc2.returncode}): {err2[-500:]}"
                )
                return failures, chest_persisted
            try:
                sock2 = socket.create_connection(("127.0.0.1", port2), timeout=1.0)
                break
            except OSError:
                time.sleep(0.05)
        if sock2 is None:
            failures.append("reboot: server did not accept TCP within 15s")
            return failures, chest_persisted
        host = b"127.0.0.1"
        send_pkt(
            sock2,
            0x00,
            varint(767) + varint(len(host)) + host + struct.pack(">H", port2) + varint(2),
        )
        pname = b"LiveQA"
        send_pkt(sock2, 0x00, varint(len(pname)) + pname + b"\x00" * 16)
        sock2.settimeout(0.25)
        session2 = PlaySession(sock2, proc2)
        in_play2 = False
        mx, my, mz = marker
        cx, cz = mx >> 4, mz >> 4
        marker_name: str | None = None
        marker_seen = False
        use_on_sent = False
        chest_checked = False
        screen_marker = 0
        content_marker = 0
        chest_chunk = (
            (chest_pos[0] >> 4, chest_pos[2] >> 4) if chest_pos is not None else None
        )
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            if proc2.poll() is not None:
                failures.append(
                    f"reboot: server exited during play (rc={proc2.returncode})"
                )
                return failures, chest_persisted
            try:
                pid, data = recv_pkt(sock2)
            except socket.timeout:
                continue
            except EOFError:
                failures.append("reboot: connection closed before marker chunk arrived")
                return failures, chest_persisted
            if not in_play2:
                if pid == 0x02:
                    send_pkt(sock2, 0x03)
                elif pid == 0x03:
                    send_pkt(sock2, 0x03)
                    in_play2 = True
                    deadline = time.monotonic() + 6.0
                elif pid == 0x0E:
                    send_pkt(sock2, 0x07, varint(0))
                continue
            session2.handle(pid, data)
            if not marker_seen:
                chunk = session2.chunks.get((cx, cz))
                if chunk is not None:
                    st = chunk_block_state(chunk, mx, my, mz)
                    if st is not None:
                        marker_name = name_of.get(st, str(st))
                        if marker_name == "minecraft:gold_block":
                            marker_seen = True
            if (
                marker_seen
                and chest_pos is not None
                and chest_expected is not None
                and not use_on_sent
                and session2.pos is not None
                and chest_chunk in session2.chunks
            ):
                screen_marker = len(session2.open_screens)
                content_marker = len(session2.container_events)
                send_use_item_on(sock2, chest_pos, 301)
                use_on_sent = True
            if use_on_sent and not chest_checked:
                opened = any(
                    o["window"] == 1 and o["menu_type"] == 2
                    for o in session2.open_screens[screen_marker:]
                )
                item, count = chest_expected
                has_item = any(
                    c["window"] == 1
                    and len(c["slots"]) > 0
                    and c["slots"][0]["item"] == item
                    and c["slots"][0]["count"] == count
                    for c in session2.container_events[content_marker:]
                )
                if opened and has_item:
                    chest_checked = True
                    chest_persisted = True
            if marker_seen and (chest_expected is None or chest_checked):
                break
        if marker_name != "minecraft:gold_block":
            failures.append(
                f"reboot: marker gold_block did not persist at {marker} "
                f"(saw {marker_name!r})"
            )
        if (
            marker_seen
            and chest_pos is not None
            and chest_expected is not None
            and not chest_checked
        ):
            failures.append(
                f"reboot: chest item {chest_expected} did not persist in slot 0 at "
                f"{chest_pos} (events={session2.container_events[-2:]})"
            )
    except Exception as exc:
        failures.append(f"reboot: persistence check error: {exc}")
    finally:
        if sock2 is not None:
            try:
                sock2.close()
            except OSError:
                pass
        if proc2 is not None:
            if proc2.poll() is None:
                try:
                    proc2.send_signal(signal.SIGTERM)
                    proc2.communicate(timeout=15.0)
                except subprocess.TimeoutExpired:
                    proc2.kill()
                    proc2.communicate()
            if proc2.returncode != 0:
                failures.append(f"reboot: non-zero SIGTERM exit code {proc2.returncode}")
    return failures, chest_persisted


def run_qa(
    server_bin: pathlib.Path,
    seed: int,
    min_chunks: int,
    max_save_ms: float,
    skip_gameplay: bool = False,
) -> int:
    if not server_bin.is_file():
        print(f"FAIL: server binary not found: {server_bin}", file=sys.stderr)
        return 2
    air_ids, name_of = load_air_ids()
    with tempfile.TemporaryDirectory(prefix="megu-live-qa-") as td_str:
        td = pathlib.Path(td_str)
        for name in ("assets", "datapacks", "config_packets.bin"):
            src = REPO_ROOT / name
            if src.exists():
                os.symlink(src, td / name)
        port = free_port()
        env = make_server_env(td, port, seed)
        t0 = time.monotonic()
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

        def _collect_stderr(pipe) -> None:
            assert pipe is not None
            for line in pipe:
                stderr_lines.append(line)

        stderr_thread = threading.Thread(
            target=_collect_stderr, args=(proc.stderr,), daemon=True
        )
        stderr_thread.start()
        sock = None
        try:
            while time.monotonic() - t0 < 15.0:
                if proc.poll() is not None:
                    proc.wait()
                    stderr_thread.join(timeout=2.0)
                    err = "".join(stderr_lines)
                    print(f"FAIL: server exited early (rc={proc.returncode}):\n{err}", file=sys.stderr)
                    return 1
                try:
                    sock = socket.create_connection(("127.0.0.1", port), timeout=1.0)
                    break
                except OSError:
                    time.sleep(0.05)
            if sock is None:
                print("FAIL: server did not accept TCP within 15s", file=sys.stderr)
                return 1
            boot_ms = (time.monotonic() - t0) * 1000.0

            host = b"127.0.0.1"
            send_pkt(sock, 0x00, varint(767) + varint(len(host)) + host + struct.pack(">H", port) + varint(2))
            pname = b"LiveQA"
            login_at = time.monotonic()
            send_pkt(sock, 0x00, varint(len(pname)) + pname + b"\x00" * 16)
            sock.settimeout(12.0)

            in_play = False
            chunks = 0
            non_empty_chunks = 0
            dark_open_sky = 0
            update_attrs_pkts = 0
            add_entity_pkts = 0
            sample_bugs: list[tuple] = []
            spawn_pos: tuple[float, float, float] | None = None
            t_stream = time.monotonic()
            while (time.monotonic() - t_stream < (15.0 if not in_play else 6.0)) and chunks < max(min_chunks, 25):
                try:
                    pid, data = recv_pkt(sock)
                except (socket.timeout, EOFError):
                    break
                if not in_play:
                    if pid == 0x02:
                        send_pkt(sock, 0x03)
                    elif pid == 0x03:
                        send_pkt(sock, 0x03)
                        in_play = True
                        sock.settimeout(4.0)
                        t_stream = time.monotonic()
                        # Vanilla spawnInvulnerableTime is 60 ticks from play join;
                        # re-anchor the fall-damage wait to the play transition.
                        login_at = time.monotonic()
                    elif pid == 0x0E:
                        send_pkt(sock, 0x07, varint(0))
                else:
                    if pid == 0x26:
                        send_pkt(sock, 0x18, data)
                    elif pid == 0x0C:
                        # Acknowledge ChunkBatchFinished so streaming keeps flowing.
                        send_pkt(sock, 0x08, struct.pack(">f", 25.0))
                    elif pid == 0x75:
                        update_attrs_pkts += 1
                    elif pid == 0x01:
                        add_entity_pkts += 1
                    elif pid == 0x40:
                        teleport = confirm_sync_teleport(sock, data)
                        spawn_pos = teleport[:3]
                    elif pid == 0x27:
                        cx, cz, sections, sm, esm, sarrs = decode_chunk(data)
                        sky_cur = 1 if bs_get(sm, 0) else 0
                        sec_sky = []
                        has_blocks = False
                        for idx, (non_air, _) in enumerate(sections):
                            if non_air > 0:
                                has_blocks = True
                            ls = idx + 1
                            if bs_get(sm, ls):
                                sec_sky.append(sarrs[sky_cur])
                                sky_cur += 1
                            elif bs_get(esm, ls):
                                sec_sky.append(bytes(2048))
                            else:
                                sec_sky.append(bytes([0xFF] * 2048))
                        if has_blocks:
                            non_empty_chunks += 1
                        for lz in range(16):
                            for lx in range(16):
                                for sy in range(len(sections) - 1, -1, -1):
                                    _, states = sections[sy]
                                    sky_arr = sec_sky[sy]
                                    hit = False
                                    for ly in range(15, -1, -1):
                                        cidx = (ly << 8) | (lz << 4) | lx
                                        st = states[cidx]
                                        if st not in air_ids:
                                            hit = True
                                            break
                                        b = sky_arr[cidx >> 1]
                                        sl = (b & 0xF) if (cidx & 1) == 0 else (b >> 4)
                                        if sl < 15:
                                            dark_open_sky += 1
                                            if len(sample_bugs) < 5:
                                                sample_bugs.append(
                                                    (cx, cz, lx, (sy - 4) * 16 + ly, lz, name_of.get(st, str(st)), sl)
                                                )
                                    if hit:
                                        break
                        chunks += 1

            gameplay_failures: list[str] = []
            gameplay_info: dict = {
                "marker": None,
                "moved": False,
                "door_toggled": False,
                "door_sound": False,
            }
            if not skip_gameplay:
                gameplay_failures, gameplay_info = run_gameplay_phase(
                    sock, proc, spawn_pos, login_at
                )

            # Simulate singleplayer Save & Quit to Title: pause -> disconnect -> SIGTERM
            assert proc.stdin is not None
            proc.stdin.write("__megu_sp_pause 1\n")
            proc.stdin.flush()
            time.sleep(0.05)
            stderr_mark = len(stderr_lines)
            sock.close()
            sock = None
            # The leaving client triggers one disconnect autosave when the world
            # is dirty (always true after streaming real chunks / block edits).
            # Let it land before SIGTERM so shutdown skips a duplicate write.
            save_deadline = time.monotonic() + 1.5
            while time.monotonic() < save_deadline:
                if any(
                    "[save-trace] write total" in line
                    for line in stderr_lines[stderr_mark:]
                ):
                    time.sleep(0.02)
                    break
                if proc.poll() is not None:
                    break
                time.sleep(0.01)
            time.sleep(0.05)
            t_sig = time.monotonic()
            proc.send_signal(signal.SIGTERM)
            proc.wait(timeout=15.0)
            stderr_thread.join(timeout=2.0)
            err = "".join(stderr_lines)
            save_ms = (time.monotonic() - t_sig) * 1000.0
        finally:
            if sock is not None:
                sock.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait()

        save_writes = sum(1 for line in err.splitlines() if "[save-trace] write total" in line)
        map_colors_missing = any("map_colors_1211.json is missing" in line for line in err.splitlines())
        overlay_ok = (td / "world_overlay.bin").is_file()
        manifest_ok = (td / "world_snapshot_manifest.bin").is_file()

        reboot_failures: list[str] = []
        persisted = False
        chest_persisted = False
        if not skip_gameplay and gameplay_info.get("marker") is not None:
            reboot_failures, chest_persisted = check_reboot_persistence(
                server_bin,
                td,
                seed,
                gameplay_info["marker"],
                name_of,
                gameplay_info.get("chest"),
                gameplay_info.get("chest_expected"),
            )
            persisted = not reboot_failures

        failures: list[str] = []
        if not in_play:
            failures.append("never entered Play state")
        if chunks < min_chunks:
            failures.append(f"received only {chunks} chunks (< {min_chunks})")
        if non_empty_chunks == 0:
            failures.append("all received chunks were empty")
        if dark_open_sky > 0:
            failures.append(f"open-sky skylight defect: {dark_open_sky} dark cells (samples: {sample_bugs})")
        if update_attrs_pkts == 0:
            failures.append("server never sent UpdateAttributes (0x75) on join")
        if add_entity_pkts > 220:
            failures.append(f"mob spawn explosion on join: {add_entity_pkts} AddEntity packets (> 220)")
        if map_colors_missing:
            failures.append("server failed to locate assets/map_colors_1211.json outside repo CWD")
        if proc.returncode != 0:
            failures.append(f"non-zero SIGTERM exit code {proc.returncode}")
        if save_ms > max_save_ms:
            failures.append(f"SIGTERM save/exit took {save_ms:.1f}ms (> {max_save_ms:.1f}ms)")
        if not (overlay_ok and manifest_ok):
            failures.append(f"missing save durability files (overlay={overlay_ok}, manifest={manifest_ok})")
        if save_writes > 1:
            failures.append(f"duplicate save detected on disconnect+SIGTERM ({save_writes} disk writes)")
        failures.extend(gameplay_failures)
        failures.extend(reboot_failures)

        status = "PASS" if not failures else "FAIL"
        extra = ""
        if not skip_gameplay:
            chest_persist = bool(
                gameplay_info.get("chest_expected")
                and gameplay_info.get("chest_roundtrip")
                and chest_persisted
            )
            gameplay_info["chest_persist"] = chest_persist
            extra = (
                f", moved={gameplay_info.get('moved', False)}, "
                f"door_toggled={gameplay_info.get('door_toggled', False)}, "
                f"door_sound={gameplay_info.get('door_sound', False)}, "
                f"persisted={persisted}, "
                f"combat={gameplay_info.get('combat', False)}, "
                f"fall={gameplay_info.get('fall', False)}, "
                f"chest_persist={chest_persist}, "
                f"nether_chunks={gameplay_info.get('nether_chunks', 0)}, "
                f"end_chunks={gameplay_info.get('end_chunks', 0)}"
            )
        else:
            extra = (
                ", combat=skip, fall=skip, chest_persist=skip, "
                "nether_chunks=0, end_chunks=0"
            )
        print(
            f"live_invariants_qa: {status} "
            f"(boot={boot_ms:.0f}ms, chunks={chunks}, non_empty={non_empty_chunks}, "
            f"dark_open_sky={dark_open_sky}, attrs={update_attrs_pkts}, entities={add_entity_pkts}, "
            f"save_exit={save_ms:.1f}ms, save_writes={save_writes}, "
            f"durable={overlay_ok and manifest_ok}{extra})"
        )
        for f in failures:
            print(f"  FAIL: {f}", file=sys.stderr)
        return 0 if not failures else 1


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--server-bin", type=pathlib.Path, default=find_default_server_bin())
    ap.add_argument("--seed", type=int, default=12345)
    ap.add_argument("--min-chunks", type=int, default=9)
    ap.add_argument("--max-save-ms", type=float, default=1000.0)
    ap.add_argument(
        "--skip-gameplay",
        action="store_true",
        help="Stream-only mode: skip movement/mutation/sound/reboot persistence phase",
    )
    args = ap.parse_args()
    return run_qa(
        args.server_bin,
        args.seed,
        args.min_chunks,
        args.max_save_ms,
        args.skip_gameplay,
    )


if __name__ == "__main__":
    raise SystemExit(main())
