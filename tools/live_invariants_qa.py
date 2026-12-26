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
  4. Save & Quit latency, durability, and zero-duplicate-save invariant:
     pause + client disconnect + SIGTERM must exit cleanly (rc == 0) well
     within budget, persist `world_overlay.bin` and
     `world_snapshot_manifest.bin`, and execute at most one disk write pass.

Usage:
    python3 tools/live_invariants_qa.py [--server-bin PATH] [--seed N] [--min-chunks N]
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import signal
import socket
import struct
import subprocess
import sys
import tempfile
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


def run_qa(server_bin: pathlib.Path, seed: int, min_chunks: int, max_save_ms: float) -> int:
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
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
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
        t0 = time.monotonic()
        proc = subprocess.Popen(
            [str(server_bin)],
            cwd=str(td),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        sock = None
        try:
            while time.monotonic() - t0 < 15.0:
                if proc.poll() is not None:
                    _, err = proc.communicate()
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

            # Simulate singleplayer Save & Quit to Title: pause -> disconnect -> SIGTERM
            assert proc.stdin is not None
            proc.stdin.write("__megu_sp_pause 1\n")
            proc.stdin.flush()
            time.sleep(0.05)
            sock.close()
            sock = None
            time.sleep(0.05)
            t_sig = time.monotonic()
            proc.send_signal(signal.SIGTERM)
            _, err = proc.communicate(timeout=15.0)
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

        status = "PASS" if not failures else "FAIL"
        print(
            f"live_invariants_qa: {status} "
            f"(boot={boot_ms:.0f}ms, chunks={chunks}, non_empty={non_empty_chunks}, "
            f"dark_open_sky={dark_open_sky}, attrs={update_attrs_pkts}, entities={add_entity_pkts}, "
            f"save_exit={save_ms:.1f}ms, save_writes={save_writes}, durable={overlay_ok and manifest_ok})"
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
    args = ap.parse_args()
    return run_qa(args.server_bin, args.seed, args.min_chunks, args.max_save_ms)


if __name__ == "__main__":
    raise SystemExit(main())
