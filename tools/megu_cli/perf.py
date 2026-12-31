"""2-core low-spec performance regression ratchet (client + server + worldgen)."""
from __future__ import annotations

import json
import re
import subprocess
from pathlib import Path
from typing import Any

from .cargo_ops import cargo_env
from .gate import verify_parity
from .index import ROOT

BASELINES_PATH = ROOT / "tools" / "perf_baselines.json"


def _load_baselines() -> dict[str, Any]:
    return json.loads(BASELINES_PATH.read_text(encoding="utf-8"))


def run_client_perf(check: bool, profile: str) -> tuple[bool, list[str]]:
    base = _load_baselines()["client_2core_dev_fast"]
    env = cargo_env()
    p = subprocess.run(
        ["python3", "tools/client_lowspec_bench.py", profile],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if p.returncode != 0:
        return False, ["FAIL client_lowspec_bench:"] + p.stdout.splitlines()[-15:]

    patterns = {
        "section_vis_scan_us": r"SectionVis::scan sealed section \(mask only\):\s+([0-9.]+)\s+us",
        "lod_4x4_us": r"lod 4x4:\s+([0-9.]+)\s+us/column",
        "lod_16x16_us": r"lod 16x16:\s+([0-9.]+)\s+us/column",
        "s4_upload_evict_us": r"s4 upload\+evict:\s+([0-9.]+)\s+us/iter",
    }
    ok = True
    lines = [f"=== PERF CLIENT 2-CORE ({profile}) ==="]
    for key, pat in patterns.items():
        m = re.search(pat, p.stdout)
        if not m:
            lines.append(f"  MISS {key}")
            if check:
                ok = False
            continue
        val = float(m.group(1))
        ceil = float(base[key]["max"])
        ref = float(base[key]["ref"])
        status = "OK" if val <= ceil else "REGR"
        if status == "REGR" and check:
            ok = False
        lines.append(f"  {status:4s} {key:22s}: {val:8.2f} us  (ref={ref:.2f}, max={ceil:.2f})")
    return ok, lines


def run_server_perf(check: bool, bin_path: str | None) -> tuple[bool, list[str]]:
    base = _load_baselines()["server_2core_dev_fast"]
    env = cargo_env()
    target_bin = bin_path or str(Path(env["CARGO_TARGET_DIR"]) / "dev-fast" / "megu")
    if not Path(target_bin).exists():
        rc = subprocess.run(["cargo", "build", "--profile", "dev-fast", "--bin", "megu"], cwd=ROOT, env=env).returncode
        if rc != 0:
            return False, ["FAIL cargo build megu for server perf"]

    p = subprocess.run(
        ["timeout", "-k", "3", "60", "python3", "tools/lowspec_bench.py", target_bin],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if p.returncode != 0:
        return False, ["FAIL lowspec_bench:"] + p.stdout.splitlines()[-15:]

    m = re.search(r"observed_tps=([0-9.]+)\s+avg_work_ms=([0-9.]+)\s+max_work_ms=([0-9.]+)\s+over_budget=(\d+)/(\d+)", p.stdout)
    if not m:
        return False, ["FAIL parse lowspec_bench output"] + p.stdout.splitlines()[-10:]
    tps, avg_ms, max_ms, over = float(m.group(1)), float(m.group(2)), float(m.group(3)), int(m.group(4))
    ok = True
    lines = ["=== PERF SERVER 2-CORE (dev-fast, MEGU_DF4=portable, 60 mobs) ==="]
    checks = [
        ("observed_tps", tps, base["min_tps"], ">="),
        ("avg_work_ms", avg_ms, base["max_avg_work_ms"], "<="),
        ("over_budget", float(over), float(base["max_over_budget"]), "<="),
    ]
    for name, val, lim, op in checks:
        passed = (val >= lim) if op == ">=" else (val <= lim)
        if not passed and check:
            ok = False
        lines.append(f"  {'OK' if passed else 'REGR':4s} {name:16s}: {val:6.2f}  ({op} {lim})")
    lines.append(f"  INFO {'max_work_ms':16s}: {max_ms:6.2f}")
    return ok, lines


def _pct(xs: list[float], p: float) -> float:
    if not xs:
        return 0.0
    s = sorted(xs)
    idx = min(len(s) - 1, max(0, int(len(s) * p / 100.0)))
    return s[idx]


def _proc_rss_mib(pid: int) -> int:
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) // 1024
    except OSError:
        pass
    return 0


def _pick_free_port() -> int:
    import socket

    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _wait_tcp(port: int, proc: subprocess.Popen[Any], timeout_s: float = 15.0) -> bool:
    import socket
    import time

    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            return False
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return True
        except OSError:
            time.sleep(0.2)
    return False


def _summarize_live_csv(csv_path: Path, steady_after_ms: float) -> dict[str, Any]:
    import csv

    rows: list[dict[str, float]] = []
    with csv_path.open(newline="", encoding="utf-8") as f:
        for r in csv.DictReader(f):
            rows.append({k: float(v) for k, v in r.items()})
    if not rows:
        return {"frames": 0}
    steady = [r for r in rows if r["elapsed_ms"] >= steady_after_ms] or rows
    phases = ("adv_us", "sync_us", "stage_us", "ui_us", "draw_us")
    work = [r["work_ms"] for r in steady]
    acq = [r["acquire_ms"] for r in steady]
    phase_stats = {
        ph: {
            "p50_ms": round(_pct([r[ph] / 1000.0 for r in steady], 50), 3),
            "p95_ms": round(_pct([r[ph] / 1000.0 for r in steady], 95), 3),
            "p99_ms": round(_pct([r[ph] / 1000.0 for r in steady], 99), 3),
            "max_ms": round(max(r[ph] / 1000.0 for r in steady), 3),
        }
        for ph in phases
        if ph in steady[0]
    }
    last = rows[-1]
    return {
        "frames": len(rows),
        "steady_frames": len(steady),
        "duration_ms": round(last["elapsed_ms"], 1),
        "work_ms": {
            "p50": round(_pct(work, 50), 3),
            "p95": round(_pct(work, 95), 3),
            "p99": round(_pct(work, 99), 3),
            "max": round(max(work), 3),
        },
        "acquire_ms": {
            "p50": round(_pct(acq, 50), 3),
            "p95": round(_pct(acq, 95), 3),
            "max": round(max(acq), 3),
        },
        "phases": phase_stats,
        "end": {
            "rss_mib": int(last["rss_mib"]),
            "loaded_chunks": int(last["loaded_chunks"]),
            "rendered_sec": int(last["rendered_sec"]),
            "total_sec": int(last["total_sec"]),
            "culled_sec": int(last["culled_sec"]),
            "hiz_culled": int(last["hiz_culled"]),
            "staging_up": int(last["staging_up"]),
            "staging_fb": int(last["staging_fb"]),
            "staging_poll_waits": int(last["staging_poll_waits"]),
            "staging_poll_ms": round(last["staging_poll_us"] / 1000.0, 2),
            "light_cols": int(last["light_cols"]),
            "light_mib": round(last["light_kib"] / 1024.0, 2),
            "lod_req": int(last["lod_req"]),
            "lod_srv": int(last["lod_srv"]),
            "lod_stored": int(last["lod_stored"]),
            "lod_fine": int(last["lod_fine"]),
            "lod_coarse": int(last["lod_coarse"]),
            "lod_skip_full": int(last["lod_skip_full"]),
        },
    }


def run_live_perf(args: Any) -> tuple[bool, list[str]]:
    import os
    import shutil
    import tempfile
    import time

    env = cargo_env()
    use_perf = bool(getattr(args, "perf", False))
    use_heaptrack = bool(getattr(args, "heaptrack", False))
    profile = args.profile
    if profile == "dev-fast":
        profile = "profiling" if (use_perf or use_heaptrack) else "fast"

    target_dir = Path(env["CARGO_TARGET_DIR"]) / profile
    srv_bin = target_dir / "megu"
    cli_bin = target_dir / "megu-client-gpu"
    if getattr(args, "build", False) or not srv_bin.exists() or not cli_bin.exists():
        print(f"[live-perf] building megu + megu-client-gpu (--profile {profile})...")
        rc = subprocess.run(
            [
                "bash",
                "tools/cargo_memsafe.sh",
                "build",
                "--locked",
                "--profile",
                profile,
                "-p",
                "megu",
                "-p",
                "megu-client-gpu",
                "--bin",
                "megu",
                "--bin",
                "megu-client-gpu",
            ],
            cwd=ROOT,
            env=env,
        ).returncode
        if rc != 0:
            return False, [f"FAIL cargo build --profile {profile}"]

    run_dir = Path(tempfile.mkdtemp(prefix="megu-live-perf-"))
    csv_path = run_dir / "perf.csv"
    srv_log = run_dir / "server.log"
    cli_log = run_dir / "client.log"
    perf_data = run_dir / "perf.data"
    heap_prefix = run_dir / "heaptrack"
    port = _pick_free_port()
    duration_s = max(8, int(getattr(args, "duration", 22)))

    srv_proc: subprocess.Popen[Any] | None = None
    cli_proc: subprocess.Popen[Any] | None = None
    perf_proc: subprocess.Popen[Any] | None = None
    server_rss_peak = 0
    client_rss_peak = 0
    srv_env = os.environ.copy()
    srv_env.setdefault("MEGU_SEED", "424242")
    try:
        with srv_log.open("wb") as sf:
            srv_proc = subprocess.Popen(
                [str(srv_bin), "--dir", str(run_dir), "--port", str(port), "--bind", "127.0.0.1", "--plain", "--no-banner"],
                cwd=ROOT,
                env=srv_env,
                stdout=sf,
                stderr=subprocess.STDOUT,
            )
        if not _wait_tcp(port, srv_proc, timeout_s=15.0):
            tail = srv_log.read_text(encoding="utf-8", errors="replace").splitlines()[-20:]
            return False, ["FAIL server did not become ready:"] + tail

        cli_cmd = [
            str(cli_bin),
            "--connect",
            f"127.0.0.1:{port}",
            "--username",
            "MeguPerf",
            "--vsync",
            "off",
        ]
        mc_jar = Path.home() / ".minecraft" / "versions" / "1.21.1" / "1.21.1.jar"
        if mc_jar.exists():
            cli_cmd += ["--gameDir", str(Path.home() / ".minecraft"), "--version", "1.21.1"]

        if use_heaptrack:
            if not shutil.which("heaptrack"):
                return False, ["FAIL heaptrack not found in PATH"]
            cli_cmd = ["heaptrack", "-o", str(heap_prefix)] + cli_cmd

        cli_env = os.environ.copy()
        cli_env["MEGU_PERF_CSV"] = str(csv_path)
        cli_env["MEGU_F3_DIAGNOSTICS"] = "1"
        with cli_log.open("wb") as cf:
            cli_proc = subprocess.Popen(
                cli_cmd,
                cwd=ROOT,
                env=cli_env,
                stdout=cf,
                stderr=subprocess.STDOUT,
            )

        steady_start_s = min(max(6, duration_s // 2), duration_s - 4)
        t0 = time.monotonic()
        while True:
            elapsed = time.monotonic() - t0
            if elapsed >= duration_s or cli_proc.poll() is not None:
                break
            if use_perf and perf_proc is None and elapsed >= steady_start_s:
                if shutil.which("perf"):
                    perf_proc = subprocess.Popen(
                        [
                            "perf",
                            "record",
                            "-F",
                            "999",
                            "-g",
                            "--call-graph",
                            "dwarf,16384",
                            "-p",
                            str(cli_proc.pid),
                            "-o",
                            str(perf_data),
                            "--",
                            "sleep",
                            str(max(3, int(duration_s - elapsed))),
                        ],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
            server_rss_peak = max(server_rss_peak, _proc_rss_mib(srv_proc.pid))
            client_rss_peak = max(client_rss_peak, _proc_rss_mib(cli_proc.pid))
            time.sleep(0.5)

        if perf_proc is not None:
            try:
                perf_proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                perf_proc.terminate()
    finally:
        for p in (perf_proc, cli_proc, srv_proc):
            if p is not None and p.poll() is None:
                p.terminate()
        for p in (perf_proc, cli_proc, srv_proc):
            if p is not None and p.poll() is None:
                try:
                    p.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    p.kill()

    if not csv_path.exists():
        tail = cli_log.read_text(encoding="utf-8", errors="replace").splitlines()[-25:]
        return False, ["FAIL MEGU_PERF_CSV not created:"] + tail

    steady_after_ms = float(min(max(6, duration_s // 2), duration_s - 4) * 1000)
    summary = _summarize_live_csv(csv_path, steady_after_ms=steady_after_ms)
    summary["profile"] = profile
    summary["server_rss_peak_mib"] = server_rss_peak
    summary["client_rss_peak_mib"] = client_rss_peak
    summary["artifacts_dir"] = str(run_dir)

    lines = [
        f"=== LIVE PERF ({profile}, {summary['frames']} frames / {summary['duration_ms']:.0f}ms, steady={summary['steady_frames']}f) ===",
        f"  work_ms   : p50={summary['work_ms']['p50']:.2f}  p95={summary['work_ms']['p95']:.2f}  p99={summary['work_ms']['p99']:.2f}  max={summary['work_ms']['max']:.2f}",
        f"  acquire_ms: p50={summary['acquire_ms']['p50']:.2f}  p95={summary['acquire_ms']['p95']:.2f}  max={summary['acquire_ms']['max']:.2f}",
    ]
    for ph, st in summary["phases"].items():
        lines.append(
            f"  {ph:10s}: p50={st['p50_ms']:5.2f}  p95={st['p95_ms']:5.2f}  p99={st['p99_ms']:5.2f}  max={st['max_ms']:5.2f} ms"
        )
    e = summary["end"]
    lines += [
        f"  RAM peak  : client={client_rss_peak} MiB (end {e['rss_mib']} MiB), server={server_rss_peak} MiB",
        f"  LightEng  : {e['light_cols']} cols / {e['light_mib']:.2f} MiB  (loaded_chunks={e['loaded_chunks']})",
        f"  Sections  : rendered={e['rendered_sec']}/{e['total_sec']} (culled={e['culled_sec']}, hiz={e['hiz_culled']})",
        f"  Staging   : up={e['staging_up']} fb={e['staging_fb']} poll_waits={e['staging_poll_waits']} ({e['staging_poll_ms']:.2f} ms)",
        f"  LoD       : req={e['lod_req']} srv={e['lod_srv']} stored={e['lod_stored']} (fine={e['lod_fine']} coarse={e['lod_coarse']} skip_full={e['lod_skip_full']})",
        f"  Artifacts : {run_dir}",
    ]

    if use_perf and perf_data.exists():
        rep = subprocess.run(
            [
                "perf",
                "report",
                "-i",
                str(perf_data),
                "--stdio",
                "--no-children",
                "--percent-limit",
                "0.8",
                "-g",
                "none",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        lines.append("=== PERF TOP SELF HOTSPOTS (steady-state) ===")
        hot_lines = [l for l in rep.stdout.splitlines() if l.strip() and not l.startswith("#")]
        lines.extend("  " + l for l in hot_lines[:25])

    if use_heaptrack:
        ht_files = sorted(run_dir.glob("heaptrack*.zst")) + sorted(run_dir.glob("heaptrack*.gz"))
        if ht_files and shutil.which("heaptrack_print"):
            hp = subprocess.run(
                ["heaptrack_print", "-p", str(ht_files[-1])],
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            lines.append("=== HEAPTRACK PEAK SUMMARY ===")
            lines.extend("  " + l for l in hp.stdout.splitlines()[-30:])

    if getattr(args, "save_baseline", None):
        out = Path(args.save_baseline)
        out.write_text(json.dumps(summary, indent=2), encoding="utf-8")
        lines.append(f"  Saved baseline -> {out}")

    if getattr(args, "compare", None):
        base = json.loads(Path(args.compare).read_text(encoding="utf-8"))
        lines.append(f"=== DIFF vs {args.compare} ===")
        for label, cur_v, old_v in [
            ("work_p95_ms", summary["work_ms"]["p95"], base["work_ms"]["p95"]),
            ("work_p99_ms", summary["work_ms"]["p99"], base["work_ms"]["p99"]),
            ("client_rss_mib", summary["end"]["rss_mib"], base["end"]["rss_mib"]),
            ("light_mib", summary["end"]["light_mib"], base["end"]["light_mib"]),
            ("lod_srv", summary["end"]["lod_srv"], base["end"]["lod_srv"]),
        ]:
            delta = cur_v - old_v
            lines.append(f"  {label:16s}: {old_v} -> {cur_v} ({delta:+.2f})")

    return True, lines


def run_perf(args: Any) -> int:
    all_ok = True
    if getattr(args, "live", False):
        ok, lines = run_live_perf(args)
        for l in lines:
            print(l)
        all_ok &= ok
    if args.client or args.all:
        ok, lines = run_client_perf(args.check, args.profile)
        for l in lines:
            print(l)
        all_ok &= ok
    if args.server or args.all:
        ok, lines = run_server_perf(args.check, args.bin)
        for l in lines:
            print(l)
        all_ok &= ok
    if args.worldgen or args.all:
        env = cargo_env()
        target_bin = args.bin or str(Path(env["CARGO_TARGET_DIR"]) / "dev-fast" / "megu")
        ok, lines = verify_parity(target_bin, env, [8, 16])
        for l in lines:
            print(l)
        all_ok &= ok
    return 0 if all_ok else 1
