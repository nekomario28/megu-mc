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
     door SoundEffect (0x68), and verify the marker persists after a full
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
        self.block_updates: list[tuple[tuple[int, int, int], int]] = []
        self.sounds: list[str] = []
        self.chunks: dict[tuple[int, int], list] = {}

    def handle(self, pid: int, data: bytes) -> None:
        if pid == 0x26:
            send_pkt(self.sock, 0x18, data)
        elif pid == 0x0C:
            send_pkt(self.sock, 0x08, struct.pack(">f", 25.0))
        elif pid == 0x40:
            self.teleport = confirm_sync_teleport(self.sock, data)
            self.pos = self.teleport[:3]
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


def run_gameplay_phase(
    sock: socket.socket,
    proc: subprocess.Popen,
    spawn_pos: tuple[float, float, float] | None,
):
    """Real-play survival + block mutation + door sound phase (< 3s)."""
    failures: list[str] = []
    info: dict = {
        "pos": spawn_pos,
        "marker": None,
        "door": None,
        "moved": False,
        "door_toggled": False,
        "door_sound": False,
        "sounds": [],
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
    return failures, info


def check_reboot_persistence(
    server_bin: pathlib.Path,
    td: pathlib.Path,
    seed: int,
    marker: tuple[int, int, int],
    name_of: dict[int, str],
) -> list[str]:
    """Restart the same world and assert the gold_block marker persisted."""
    failures: list[str] = []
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
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        while time.monotonic() - t0 < 15.0:
            if proc2.poll() is not None:
                _, err2 = proc2.communicate()
                failures.append(
                    f"reboot: server exited early (rc={proc2.returncode}): {err2[-500:]}"
                )
                return failures
            try:
                sock2 = socket.create_connection(("127.0.0.1", port2), timeout=1.0)
                break
            except OSError:
                time.sleep(0.05)
        if sock2 is None:
            failures.append("reboot: server did not accept TCP within 15s")
            return failures
        host = b"127.0.0.1"
        send_pkt(
            sock2,
            0x00,
            varint(767) + varint(len(host)) + host + struct.pack(">H", port2) + varint(2),
        )
        pname = b"LiveQA"
        send_pkt(sock2, 0x00, varint(len(pname)) + pname + b"\x00" * 16)
        sock2.settimeout(4.0)
        session2 = PlaySession(sock2, proc2)
        in_play2 = False
        mx, my, mz = marker
        cx, cz = mx >> 4, mz >> 4
        marker_name: str | None = None
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            if proc2.poll() is not None:
                failures.append(
                    f"reboot: server exited during play (rc={proc2.returncode})"
                )
                return failures
            try:
                pid, data = recv_pkt(sock2)
            except socket.timeout:
                continue
            except EOFError:
                failures.append("reboot: connection closed before marker chunk arrived")
                return failures
            if not in_play2:
                if pid == 0x02:
                    send_pkt(sock2, 0x03)
                elif pid == 0x03:
                    send_pkt(sock2, 0x03)
                    in_play2 = True
                elif pid == 0x0E:
                    send_pkt(sock2, 0x07, varint(0))
            else:
                session2.handle(pid, data)
                chunk = session2.chunks.get((cx, cz))
                if chunk is not None:
                    st = chunk_block_state(chunk, mx, my, mz)
                    if st is not None:
                        marker_name = name_of.get(st, str(st))
                        if marker_name == "minecraft:gold_block":
                            break
        if marker_name != "minecraft:gold_block":
            failures.append(
                f"reboot: marker gold_block did not persist at {marker} "
                f"(saw {marker_name!r})"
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
    return failures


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
            send_pkt(sock, 0x00, varint(len(pname)) + pname + b"\x00" * 16)
            sock.settimeout(4.0)

            in_play = False
            chunks = 0
            non_empty_chunks = 0
            dark_open_sky = 0
            update_attrs_pkts = 0
            add_entity_pkts = 0
            sample_bugs: list[tuple] = []
            spawn_pos: tuple[float, float, float] | None = None
            t_stream = time.monotonic()
            while time.monotonic() - t_stream < 5.0 and chunks < max(min_chunks, 25):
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
                    sock, proc, spawn_pos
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
        if not skip_gameplay and gameplay_info.get("marker") is not None:
            reboot_failures = check_reboot_persistence(
                server_bin, td, seed, gameplay_info["marker"], name_of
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
            extra = (
                f", moved={gameplay_info.get('moved', False)}, "
                f"door_toggled={gameplay_info.get('door_toggled', False)}, "
                f"door_sound={gameplay_info.get('door_sound', False)}, "
                f"persisted={persisted}"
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
