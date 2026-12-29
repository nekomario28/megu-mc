#!/usr/bin/env python3
"""
lowspec_bench.py — Repeatable low-spec (Core 2 Duo 2-core / non-AVX2) live-play profiler
for Megu server (tick p50/p99, stage breakdown via MEGU_TICK_PROFILE=1, RSS/VmHWM).

Pins server to 2 CPUs (`taskset -c 0,1`), sets `MEGU_DF4=portable`, `MEGU_M3_JOBS=2`,
`MEGU_POP_JOBS=2`, connects a real player, streams chunks, spawns 60 live mobs (cows,
zombies, sheep, skeletons) around the player, runs ~120 game ticks (~6s), and reports:
  - boot time, chunk stream time, peak RSS (VmHWM) / steady RSS (VmRSS)
  - observed TPS, mean/max tick work ms, and top tickprof stages!
"""
from __future__ import annotations

import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
import live_invariants_qa as qa  # type: ignore


def read_rss_mb(pid: int) -> tuple[float, float]:
    rss = hwm = 0.0
    try:
        for line in open(f"/proc/{pid}/status"):
            if line.startswith("VmRSS:"):
                rss = int(line.split()[1]) / 1024.0
            elif line.startswith("VmHWM:"):
                hwm = int(line.split()[1]) / 1024.0
    except OSError:
        pass
    return rss, hwm


def run_bench(server_bin: str, cores: str = "0,1", ticks_wait_s: float = 6.0) -> int:
    with tempfile.TemporaryDirectory(prefix="megu-lowspec-bench-") as td:
        port = qa.free_port()
        env = qa.make_server_env(Path(td), port, 4242)
        env["MEGU_TICK_PROFILE"] = "1"
        env["MEGU_DF4"] = "portable"
        env["MEGU_M3_JOBS"] = "2"
        env["MEGU_POP_JOBS"] = "2"
        env["MEGU_VIEW_DISTANCE"] = "8"

        cmd = ["taskset", "-c", cores, server_bin]
        t_boot = time.monotonic()
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
        )
        stderr_lines: list[str] = []

        def drain():
            assert proc.stderr is not None
            for line in proc.stderr:
                stderr_lines.append(line)

        t_err = threading.Thread(target=drain, daemon=True)
        t_err.start()

        sock = None
        try:
            # Wait for port
            deadline = time.monotonic() + 15.0
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    print("Server exited early:\n" + "".join(stderr_lines[-30:]))
                    return 1
                try:
                    sock = socket.create_connection(("127.0.0.1", port), timeout=0.5)
                    break
                except OSError:
                    time.sleep(0.02)
            assert sock is not None, "failed to connect"
            boot_ms = (time.monotonic() - t_boot) * 1000.0

            # Login via exact protocol 767 sequence from live_invariants_qa
            sock.settimeout(5.0)
            name = "BenchPlayer"
            hs = qa.varint(767) + qa.varint(9) + b"127.0.0.1" + port.to_bytes(2, "big") + qa.varint(2)
            qa.send_pkt(sock, 0x00, hs)
            uuid_bytes = b"\x11" * 16
            qa.send_pkt(sock, 0x00, qa.varint(len(name)) + name.encode() + uuid_bytes)
            while True:
                pid, data = qa.recv_pkt(sock)
                if pid == 0x02:
                    qa.send_pkt(sock, 0x03, b"")
                    break
                elif pid == 0x03:
                    pass
            while True:
                pid, data = qa.recv_pkt(sock)
                if pid == 0x03:
                    qa.send_pkt(sock, 0x03, b"")
                    break
                elif pid == 0x0E:
                    qa.send_pkt(sock, 0x07, qa.varint(0))

            # Stream initial chunks
            t_stream = time.monotonic()
            chunks = 0
            spawn_pos = (0.5, 80.0, 0.5)
            sock.settimeout(0.2)
            stream_deadline = time.monotonic() + 8.0
            while time.monotonic() < stream_deadline and chunks < 49:
                try:
                    pid, data = qa.recv_pkt(sock)
                    if pid == 0x27:
                        chunks += 1
                    elif pid == 0x0C:
                        qa.send_pkt(sock, 0x08, qa.struct.pack(">f", 25.0))
                    elif pid == 0x40:
                        spawn_pos = qa.confirm_sync_teleport(sock, data)[:3]
                    elif pid == 0x26:
                        qa.send_pkt(sock, 0x18, data)
                except socket.timeout:
                    if chunks >= 25:
                        break
            stream_ms = (time.monotonic() - t_stream) * 1000.0

            # Spawn realistic low-spec stress load: 60 mobs around player
            sx, sy, sz = spawn_pos
            mobs_kinds = ["cow", "sheep", "zombie", "skeleton", "pig", "chicken"]
            for i in range(60):
                kind = mobs_kinds[i % len(mobs_kinds)]
                dx = ((i % 10) - 5) * 2
                dz = ((i // 10) - 3) * 2
                qa.send_console(proc, f"summon minecraft:{kind} {sx + dx:.1f} {sy + 1.0:.1f} {sz + dz:.1f}")

            # Pump packets and keepalive for ticks_wait_s while server ticks under 2-core pin
            t_run = time.monotonic()
            rss_samples = []
            while time.monotonic() - t_run < ticks_wait_s:
                try:
                    pid, data = qa.recv_pkt(sock)
                    if pid == 0x26:
                        qa.send_pkt(sock, 0x18, data)
                    elif pid == 0x0C:
                        qa.send_pkt(sock, 0x08, qa.struct.pack(">f", 25.0))
                    elif pid == 0x40:
                        qa.confirm_sync_teleport(sock, data)
                except socket.timeout:
                    pass
                rss_samples.append(read_rss_mb(proc.pid))

            rss_now, hwm_mb = read_rss_mb(proc.pid)
            sock.close()
            sock = None
            time.sleep(0.2)
            proc.send_signal(signal.SIGTERM)
            proc.wait(timeout=15.0)
            t_err.join(timeout=2.0)

            print(f"=== LOW-SPEC 2-CORE BENCH (cores={cores}, MEGU_DF4=portable, jobs=2, 60 mobs) ===")
            print(f"  boot={boot_ms:.1f}ms  stream({chunks} chunks)={stream_ms:.1f}ms  VmRSS={rss_now:.1f} MiB  VmHWM={hwm_mb:.1f} MiB")
            for line in stderr_lines:
                if any(k in line for k in ("[tick", "TICKPROF", "LOOPPROF", "GENLOCK", "LOCKPROF", "[spine] prepared")):
                    print("  " + line.rstrip())
            return 0
        finally:
            if sock is not None:
                try:
                    sock.close()
                except OSError:
                    pass
            if proc.poll() is None:
                proc.kill()
                proc.wait()


if __name__ == "__main__":
    bin_path = sys.argv[1] if len(sys.argv) > 1 else str(ROOT / "target/debug/megu")
    sys.exit(run_bench(bin_path))
