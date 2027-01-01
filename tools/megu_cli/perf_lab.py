"""Megu Perf-Lab: low-spec-first stage-separated performance telemetry, A/B noise-floor diff, and baseline locking.

Strictly obeys the compact output contract:
- Default stdout <= 25 lines, ANSI-free
- Always prints delta vs previous run / baseline with 4% noise-floor classification
- Always attributes top bottlenecks/regressions to exact file:line
- Never fabricates metrics: uninstrumented stages stay explicitly UNMEASURED
"""
from __future__ import annotations

import json
import os
import platform
import re
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .cargo_ops import cargo_env
from .index import ROOT
from .ledger import BASELINES_DIR, PERF_BASELINE_PATH, RUNS_DIR

PERF_LATEST_PATH = BASELINES_DIR / "perf_latest.json"
NOISE_FLOOR_PCT = 4.0
CLAIM_IMPROVE_PCT = 10.0

# Metric direction: "lower" means lower is better, "higher" means higher is better
METRIC_SPECS: dict[str, tuple[str, str, str]] = {
    "tier_l.boot_ms": ("lower", "ms", "src/main.rs:1"),
    "tier_l.stream_ms": ("lower", "ms", "server-net/src/lib.rs:1"),
    "tier_l.ms_per_chunk": ("lower", "ms/chk", "worldgen/src/worldgen.rs:34"),
    "tier_l.vm_hwm_mib": ("lower", "MiB", "state-store/src/lib.rs:1"),
    "tier_l.observed_tps": ("higher", "TPS", "sim/src/lib.rs:6"),
    "tier_l.avg_work_ms": ("lower", "ms", "sim/src/lib.rs:6"),
    "tier_l.max_work_ms": ("lower", "ms", "sim/src/lib.rs:6"),
    "tier_l.over_budget_ticks": ("lower", "ticks", "sim/src/lib.rs:6"),
    "chunk.c0_h_wall_ms_per_chk": ("lower", "ms/chk", "worldgen/src/worldgen.rs:7766"),
    "chunk.c0_h_chk_per_s": ("higher", "chk/s", "worldgen/src/worldgen.rs:7766"),
    "chunk.c1_h_wall_ms_per_chk": ("lower", "ms/chk", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_h_chk_per_s": ("higher", "chk/s", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_h_cols_ms": ("lower", "ms", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_h_beard_ms": ("lower", "ms", "worldgen/src/worldgen.rs:2610"),
    "chunk.c1_h_fill_ms": ("lower", "ms", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_l_wall_ms_per_chk": ("lower", "ms/chk", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_l_chk_per_s": ("higher", "chk/s", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_l_cols_ms": ("lower", "ms", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_l_fill_ms": ("lower", "ms", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_l_carver_ms": ("lower", "ms", "worldgen/src/worldgen.rs:5572"),
    "chunk.c1_l_feature_ms": ("lower", "ms", "worldgen/src/worldgen.rs:5572"),
    "gpu.device_poll_sites": ("lower", "sites", "client-gpu/src/renderer/gpu_culling.rs:820"),
    "gpu.frame_submit_sites": ("lower", "sites", "client-gpu/src/renderer/frame.rs:273"),
    "gpu.cpu_cull_sites": ("lower", "sites", "client-gpu/src/renderer/gpu_culling.rs:321"),
    "gpu.wgsl_patch_sites": ("lower", "sites", "client-gpu/src/renderer/arena_upload.rs:831"),
    "gpu.rebuild_records_sites": ("lower", "sites", "client-gpu/src/renderer/arena_upload.rs:313"),
    "client.section_vis_scan_us": ("lower", "us", "client-port/src/lib.rs:1"),
    "client.lod_4x4_us": ("lower", "us/col", "client-port/src/lod.rs:1"),
    "client.lod_16x16_us": ("lower", "us/col", "client-port/src/lod.rs:1"),
    "client.s4_upload_evict_us": ("lower", "us", "client-gpu/src/renderer/arena_upload.rs:372"),
    "create.settled_10k_ns_per_tick": ("lower", "ns/t", "create-adapter/src/factory.rs:1258"),
    "create.active_500_chains_us": ("lower", "us/2t", "create-adapter/src/factory.rs:1258"),
    "create.edit_1node_in_1k_us": ("lower", "us", "mod-offload/src/kinetic_graph.rs:122"),
    "create.gpu_kinetic_2000_steady_ns": ("lower", "ns", "create-adapter/src/gpu_instance_arena.rs:240"),
    "create.cpu_ber_2000_us": ("lower", "us", "create-adapter/src/gpu_instance_arena.rs:240"),
    "create.contraption_32x256_pose_us": ("lower", "us", "create-adapter/src/gpu_instance_arena.rs:340"),
    "create.model_dedup_ram_saved_pct": ("higher", "%", "create-adapter/src/gpu_instance_arena.rs:95"),
    "create.asset_ram_mib": ("lower", "MiB", "create-adapter/src/gpu_instance_arena.rs:95"),
    "create.xl_client_p50_ms": ("lower", "ms", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:437"),
    "create.xl_client_p95_ms": ("lower", "ms", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:437"),
    "create.xl_client_p99_ms": ("lower", "ms", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:437"),
    "gpu.live_frame_p50_ms": ("lower", "ms", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:348"),
    "gpu.live_frame_p95_ms": ("lower", "ms", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:348"),
    "gpu.live_frame_p99_ms": ("lower", "ms", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:348"),
    "lod.seam_sky_leaks": ("lower", "px", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:348"),
    "lod.mutant_leaks": ("higher", "px", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:348"),
    "create.gpu_steady_cpu_uploads": ("lower", "ups", "client-gpu/src/live_session/kinetic.rs:970"),
    "create.gpu_rotated_px": ("higher", "px", "client-gpu/src/subworld_render.rs:4005"),
    "gui.gpu_hover_fill_pct": ("higher", "%", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:556"),
    "gui.gpu_neighbor_spill": ("lower", "px", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:556"),
    "gui.gpu_cjk_dark_px": ("higher", "px", "client-gpu/tests/live_gpu_t2_promotion_tests.rs:556"),
    "chunk.c2_c4_vanilla_ms_per_chk": ("lower", "ms/chk", "src/persistence/delta_save.rs:212"),
    "chunk.c3_mdw1_ms_per_chk": ("lower", "ms/chk", "src/persistence/delta_save.rs:54"),
    "chunk.c4_mgp2_ms_per_chk": ("lower", "ms/chk", "src/net/mgp2_protocol.rs:314"),
    "chunk.c4_mgp2_wire_saved_pct": ("higher", "%", "src/net/mgp2_protocol.rs:314"),
}


def detect_host_profile() -> dict[str, Any]:
    cpu_cores = os.cpu_count() or 1
    cpu_flags = ""
    cpu_model = platform.processor() or platform.machine()
    try:
        txt = Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="replace")
        for line in txt.splitlines():
            if line.startswith("model name") and ":" in line:
                cpu_model = line.split(":", 1)[1].strip()
            if line.startswith("flags") and ":" in line:
                cpu_flags = line.split(":", 1)[1]
                break
    except OSError:
        pass
    flag_set = set(cpu_flags.split())
    has_gpu = any(Path("/dev/dri").glob("renderD*")) if Path("/dev/dri").exists() else False
    return {
        "arch": platform.machine(),
        "cpu_model": cpu_model[:64],
        "cpu_cores": cpu_cores,
        "has_sse42": "sse4_2" in flag_set,
        "has_avx2": "avx2" in flag_set,
        "has_avx512": "avx512f" in flag_set,
        "has_gpu_render_node": has_gpu,
    }


def _scan_sites(rels: list[str], pattern: str) -> tuple[int, str]:
    rx = re.compile(pattern)
    total = 0
    first_loc = f"{rels[0]}:1" if rels else "unknown:1"
    for rel in rels:
        p = ROOT / rel
        if not p.exists():
            continue
        try:
            for idx, line in enumerate(p.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
                if line.lstrip().startswith("//"):
                    continue
                if rx.search(line):
                    if total == 0:
                        first_loc = f"{rel}:{idx}"
                    total += 1
        except OSError:
            continue
    return total, first_loc


def probe_gpu_frame_structure() -> tuple[dict[str, float | None], list[dict[str, str]]]:
    """Static structural audit of GPU-driven hot-path blockers with exact file:line."""
    polls, poll_loc = _scan_sites(
        ["client-gpu/src/renderer/gpu_culling.rs", "client-gpu/src/renderer/arena_upload.rs"],
        r"PollType::Wait",
    )
    submits, sub_loc = _scan_sites(
        ["client-gpu/src/renderer/frame.rs", "client-gpu/src/renderer/gpu_culling.rs"],
        r"queue\.submit\(",
    )
    cpu_cull, cull_loc = _scan_sites(
        ["client-gpu/src/renderer/gpu_culling.rs", "client-gpu/src/renderer/arena_upload.rs"],
        r"GraphCuller",
    )
    wgsl_patch, wgsl_loc = _scan_sites(
        ["client-gpu/src/renderer/arena_upload.rs"],
        r"pub fn (region_opaque_wgsl|translucent_batched_terrain_wgsl)",
    )
    rebuild_rec, reb_loc = _scan_sites(
        ["client-gpu/src/renderer/arena_upload.rs"],
        r"fn rebuild_records\b",
    )
    metrics: dict[str, float | None] = {
        "gpu.device_poll_sites": float(polls),
        "gpu.frame_submit_sites": float(submits),
        "gpu.cpu_cull_sites": float(cpu_cull),
        "gpu.wgsl_patch_sites": float(wgsl_patch),
        "gpu.rebuild_records_sites": float(rebuild_rec),
        "gpu.live_cpu_frame_p95_ms": None,
        "gpu.live_gpu_frame_p95_ms": None,
    }
    bottlenecks: list[dict[str, str]] = []
    if polls > 0:
        bottlenecks.append({"file_line": poll_loc, "metric": "gpu.device_poll_sites", "note": f"{polls} synchronous device.poll() call(s) on GPU path"})
    if submits > 1:
        bottlenecks.append({"file_line": sub_loc, "metric": "gpu.frame_submit_sites", "note": f"{submits} queue.submit() sites across frame.rs + gpu_culling.rs (target: 1)"})
    if cpu_cull > 0:
        bottlenecks.append({"file_line": cull_loc, "metric": "gpu.cpu_cull_sites", "note": f"{cpu_cull} CPU GraphCuller reference(s) overlapping GPU culling"})
    if wgsl_patch > 0:
        bottlenecks.append({"file_line": wgsl_loc, "metric": "gpu.wgsl_patch_sites", "note": f"{wgsl_patch} runtime WGSL string-patcher(s); pending Gate P3 + schema-gen"})
    if rebuild_rec > 0:
        bottlenecks.append({"file_line": reb_loc, "metric": "gpu.rebuild_records_sites", "note": "CPU rebuild_records() full repack on residency change"})
    return metrics, bottlenecks


def _pick_server_bin(explicit: str | None) -> Path | None:
    if explicit:
        p = Path(explicit)
        return p if p.exists() else None
    # Pick the newest optimized binary in repo target/ so stale builds never shadow fresh profiling/release builds.
    opt_cands = [ROOT / rel for rel in ("target/profiling/megu", "target/release/megu", "target/fast/megu")]
    existing = [p for p in opt_cands if p.exists()]
    if existing:
        return max(existing, key=lambda p: p.stat().st_mtime)
    env = cargo_env()
    tdir = Path(env["CARGO_TARGET_DIR"])
    for prof in ("profiling", "release", "fast", "dev-fast", "debug"):
        cand = tdir / prof / "megu"
        if cand.exists():
            return cand
    return None


def _run_wg_dump_probe(
    bin_path: Path,
    *,
    jobs: int,
    portable_2core: bool = False,
    terrain_only: bool = False,
    dump_n: int = 8,
) -> dict[str, Any]:
    """Run real MEGU_WG_DUMP + MEGU_M3_PROFILE=1 probe and compute exact block SHA-256."""
    import hashlib
    import tempfile

    env = dict(os.environ)
    env["MEGU_WG_PROFILE"] = "0"
    env["MEGU_WG_DUMP_N"] = str(dump_n)
    env["MEGU_WG_DUMP_X"] = "0"
    env["MEGU_WG_DUMP_Z"] = "0"
    env["MEGU_GEN_JOBS"] = str(jobs)
    env["MEGU_M3_PROFILE"] = "1"
    if portable_2core:
        env["MEGU_DF4"] = "portable"
    else:
        env.pop("MEGU_DF4", None)
    if terrain_only:
        env["MEGU_NOFEAT"] = "1"
        env["MEGU_NOCARVE"] = "1"
    else:
        env.pop("MEGU_NOFEAT", None)
        env.pop("MEGU_NOCARVE", None)

    with tempfile.NamedTemporaryFile(prefix="megu_pl_", suffix=".bin", delete=False) as tf:
        dump_path = Path(tf.name)
    env["MEGU_WG_DUMP"] = str(dump_path)
    cmd = (["taskset", "-c", "0,1", str(bin_path)] if portable_2core else [str(bin_path)])
    try:
        p = subprocess.run(cmd, cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60)
        sha = ""
        if dump_path.is_file() and dump_path.stat().st_size > 0:
            h = hashlib.sha256()
            with dump_path.open("rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            sha = h.hexdigest()[:16]
    finally:
        try:
            dump_path.unlink(missing_ok=True)
        except OSError:
            pass

    out = p.stdout
    m_dump = re.search(r"\[wgdump\]\s+(\d+)\s+chunks\s+->\s+\S+\s+\(\d+\s+bytes\)\s+in\s+([0-9.]+)(ms|s)", out)
    m_m5 = re.search(
        r"\[m3\]\s+M5\s+cols=([0-9.]+)ms/\d+\s+beard=([0-9.]+)ms/\d+\s+fill=([0-9.]+)ms/\d+\s+aquifer_cells=(\d+)\s+surface_cells=(\d+)\s+carver=([0-9.]+)ms/\d+\s+feature=([0-9.]+)ms/\d+",
        out,
    )
    m_m6 = re.search(r"\[m3\]\s+M6\s+df4\s+vec=(\d+)\s+bail=(\d+)", out)
    if not m_dump:
        return {"ok": False, "err": " | ".join(out.splitlines()[-3:])[:95]}
    chunks = max(1, int(m_dump.group(1)))
    wall_ms = float(m_dump.group(2)) * (1000.0 if m_dump.group(3) == "s" else 1.0)
    res: dict[str, Any] = {
        "ok": p.returncode == 0,
        "chunks": chunks,
        "wall_ms": round(wall_ms, 2),
        "ms_per_chunk": round(wall_ms / chunks, 3),
        "chk_per_s": round((chunks * 1000.0) / max(0.001, wall_ms), 1),
        "sha256": sha,
    }
    if m_m5:
        res.update({
            "cols_ms": float(m_m5.group(1)),
            "beard_ms": float(m_m5.group(2)),
            "fill_ms": float(m_m5.group(3)),
            "aquifer_cells": int(m_m5.group(4)),
            "carver_ms": float(m_m5.group(6)),
            "feature_ms": float(m_m5.group(7)),
        })
    if m_m6:
        res["df4_vec"] = int(m_m6.group(1))
    return res


def probe_chunk_stages(bin_path: str | None, *, dump_n: int = 8) -> tuple[bool, dict[str, float | None], dict[str, Any], list[dict[str, str]], str]:
    """Measure real C0/C1 N*N-chunk stages on Tier H (full CPU) & Tier L (2-core portable) with SHA-256 0-diff."""
    b = _pick_server_bin(bin_path)
    if b is None:
        return False, {}, {}, [{"file_line": "Cargo.toml:1", "metric": "chunk.bin", "note": "no release/fast megu binary found"}], "missing"
    rel_bin = str(b.relative_to(ROOT)) if b.is_relative_to(ROOT) else str(b)
    cores = max(2, os.cpu_count() or 4)
    c0_h = _run_wg_dump_probe(b, jobs=cores, portable_2core=False, terrain_only=True, dump_n=dump_n)
    c1_h = _run_wg_dump_probe(b, jobs=cores, portable_2core=False, terrain_only=False, dump_n=dump_n)
    c1_l = _run_wg_dump_probe(b, jobs=2, portable_2core=True, terrain_only=False, dump_n=dump_n)

    metrics: dict[str, float | None] = {}
    issues: list[dict[str, str]] = []
    if c0_h.get("ok"):
        metrics["chunk.c0_h_wall_ms_per_chk"] = c0_h["ms_per_chunk"]
        metrics["chunk.c0_h_chk_per_s"] = c0_h["chk_per_s"]
    if c1_h.get("ok"):
        metrics["chunk.c1_h_wall_ms_per_chk"] = c1_h["ms_per_chunk"]
        metrics["chunk.c1_h_chk_per_s"] = c1_h["chk_per_s"]
        metrics["chunk.c1_h_cols_ms"] = c1_h.get("cols_ms")
        metrics["chunk.c1_h_beard_ms"] = c1_h.get("beard_ms")
        metrics["chunk.c1_h_fill_ms"] = c1_h.get("fill_ms")
    if c1_l.get("ok"):
        metrics["chunk.c1_l_wall_ms_per_chk"] = c1_l["ms_per_chunk"]
        metrics["chunk.c1_l_chk_per_s"] = c1_l["chk_per_s"]
        metrics["chunk.c1_l_cols_ms"] = c1_l.get("cols_ms")
        metrics["chunk.c1_l_fill_ms"] = c1_l.get("fill_ms")
        metrics["chunk.c1_l_carver_ms"] = c1_l.get("carver_ms")
        metrics["chunk.c1_l_feature_ms"] = c1_l.get("feature_ms")

    sha_match = bool(c1_h.get("sha256") and c1_h.get("sha256") == c1_l.get("sha256"))
    if not sha_match:
        issues.append({"file_line": "worldgen/src/worldgen.rs:7766", "metric": "chunk.sha256", "note": f"Tier H vs Tier L SHA256 MISMATCH: {c1_h.get('sha256')} != {c1_l.get('sha256')}"})
    if c1_h.get("beard_ms", 0.0) > 20.0:
        issues.append({"file_line": "worldgen/src/worldgen.rs:2610", "metric": "chunk.c1_h_beard_ms", "note": f"SEVERE multi-thread contention: beard={c1_h['beard_ms']:.1f}ms at {cores}T vs {c1_l.get('beard_ms', 0.0):.1f}ms at 2T"})
    if c1_h.get("cols_ms", 0.0) > max(250.0, c1_l.get("cols_ms", 0.0) * 2.5):
        issues.append({"file_line": "worldgen/src/worldgen.rs:4159", "metric": "chunk.c1_h_cols_ms", "note": f"cols lock amplification: {c1_h['cols_ms']:.1f}ms at {cores}T vs {c1_l.get('cols_ms', 0.0):.1f}ms at 2T"})

    # Live C4-L: 2-core portable initial chunk stream delivery (worldgen + light + net encode/send).
    _, c4_metrics, c4_issues, _ = probe_tier_l_server(str(b))
    if c4_metrics.get("tier_l.ms_per_chunk") is not None:
        metrics["tier_l.ms_per_chunk"] = c4_metrics["tier_l.ms_per_chunk"]
    issues.extend(c4_issues)

    raw_stages = {"c0_h": c0_h, "c1_h": c1_h, "c1_l": c1_l, "sha256_h_eq_l": sha_match, "c1_sha256": c1_h.get("sha256", "")}
    ok = bool(c0_h.get("ok") and c1_h.get("ok") and c1_l.get("ok") and sha_match)
    return ok, metrics, raw_stages, issues, rel_bin


def probe_tier_l_server(bin_path: str | None) -> tuple[bool, dict[str, float | None], list[dict[str, str]], str]:
    """Run real 2-core non-AVX2 (MEGU_DF4=portable) low-spec server benchmark."""
    b = _pick_server_bin(bin_path)
    if b is None:
        return (
            False,
            {k: None for k in METRIC_SPECS if k.startswith("tier_l.")},
            [{"file_line": "Cargo.toml:1", "metric": "tier_l.bin", "note": "no built megu binary found; pass --bin or build --profile fast"}],
            "missing",
        )
    env = cargo_env()
    p = subprocess.run(
        ["timeout", "-k", "3", "60", "python3", "tools/lowspec_bench.py", str(b)],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if p.returncode != 0:
        tail = " | ".join(p.stdout.splitlines()[-3:])[:110]
        return (
            False,
            {k: None for k in METRIC_SPECS if k.startswith("tier_l.")},
            [{"file_line": "tools/lowspec_bench.py:1", "metric": "tier_l.run", "note": f"rc={p.returncode}: {tail}"}],
            str(b.relative_to(ROOT)) if b.is_relative_to(ROOT) else str(b),
        )

    out = p.stdout
    m_boot = re.search(r"boot=([0-9.]+)ms\s+stream\((\d+)\s+chunks\)=([0-9.]+)ms\s+VmRSS=([0-9.]+)\s+MiB\s+VmHWM=([0-9.]+)\s+MiB", out)
    m_tps = re.search(r"observed_tps=([0-9.]+)\s+avg_work_ms=([0-9.]+)\s+max_work_ms=([0-9.]+)\s+over_budget=(\d+)/(\d+)", out)
    metrics: dict[str, float | None] = {}
    issues: list[dict[str, str]] = []
    if m_boot:
        boot_ms = float(m_boot.group(1))
        chunks = max(1, int(m_boot.group(2)))
        stream_ms = float(m_boot.group(3))
        hwm_mib = float(m_boot.group(5))
        metrics["tier_l.boot_ms"] = round(boot_ms, 2)
        metrics["tier_l.stream_ms"] = round(stream_ms, 2)
        metrics["tier_l.ms_per_chunk"] = round(stream_ms / chunks, 3)
        metrics["tier_l.vm_hwm_mib"] = round(hwm_mib, 1)
    else:
        issues.append({"file_line": "tools/lowspec_bench.py:165", "metric": "tier_l.boot_ms", "note": "failed to parse boot/stream/RSS line"})
    if m_tps:
        tps = float(m_tps.group(1))
        avg_w = float(m_tps.group(2))
        max_w = float(m_tps.group(3))
        over = float(m_tps.group(4))
        metrics["tier_l.observed_tps"] = round(tps, 2)
        metrics["tier_l.avg_work_ms"] = round(avg_w, 3)
        metrics["tier_l.max_work_ms"] = round(max_w, 3)
        metrics["tier_l.over_budget_ticks"] = over
        if tps < 19.5:
            issues.append({"file_line": "sim/src/lib.rs:6", "metric": "tier_l.observed_tps", "note": f"2-core TPS dropped to {tps:.2f} (<19.5)"})
        if over > 0:
            issues.append({"file_line": "sim/src/lib.rs:6", "metric": "tier_l.over_budget_ticks", "note": f"{int(over)} over-budget ticks (>50ms) on 2 cores"})
    else:
        issues.append({"file_line": "tools/lowspec_bench.py:168", "metric": "tier_l.observed_tps", "note": "failed to parse TPS line"})
    rel_bin = str(b.relative_to(ROOT)) if b.is_relative_to(ROOT) else str(b)
    return (len(issues) == 0), metrics, issues, rel_bin


def build_chunk_stage_matrix(metrics: dict[str, float | None], raw_stages: dict[str, Any] | None = None) -> list[dict[str, Any]]:
    """Canonical C0-C6 chunk pipeline matrix; uninstrumented stages stay explicitly UNMEASURED."""
    c0_ms = metrics.get("chunk.c0_h_wall_ms_per_chk")
    c1_h_ms = metrics.get("chunk.c1_h_wall_ms_per_chk")
    c1_l_ms = metrics.get("chunk.c1_l_wall_ms_per_chk")
    c4_ms = metrics.get("tier_l.ms_per_chunk")
    sha = (raw_stages or {}).get("c1_sha256", "")
    c0_cps = metrics.get("chunk.c0_h_chk_per_s")
    c1_hcps = metrics.get("chunk.c1_h_chk_per_s")
    c1_lcps = metrics.get("chunk.c1_l_chk_per_s")
    wave_a2_p = RUNS_DIR / "wave-a2" / "wave_a2_stages.json"
    a2_m: dict[str, Any] = {}
    if wave_a2_p.is_file():
        try:
            a2_m = (json.loads(wave_a2_p.read_text(encoding="utf-8")).get("metrics") or {})
        except (OSError, json.JSONDecodeError):
            a2_m = {}
    c2_ms = a2_m.get("c2_c4_vanilla_ms_per_chk")
    c3_ms = a2_m.get("c3_mdw1_ms_per_chk")
    c4_mgp2_ms = a2_m.get("c4_mgp2_ms_per_chk")
    wire_saved = a2_m.get("wire_saved_pct")
    gpu_p = RUNS_DIR / "live-gpu-t2" / "live_gpu_full_lod.json"
    gpu_p99 = None
    if gpu_p.is_file():
        try:
            gpu_p99 = (json.loads(gpu_p.read_text(encoding="utf-8")).get("metrics") or {}).get("gpu_live_frame_p99_ms")
        except (OSError, json.JSONDecodeError):
            gpu_p99 = None
    return [
        {"tier": "C0-H", "stages": f"Terrain-only ({c0_cps or 0:.0f} chk/s)", "value_ms": c0_ms, "status": "MEASURED" if c0_ms is not None else "UNMEASURED", "file_line": "worldgen/src/worldgen.rs:7766"},
        {"tier": "C1-H", "stages": f"Full WG {c1_hcps or 0:.0f} chk/s sha={sha[:8]}", "value_ms": c1_h_ms, "status": "MEASURED" if c1_h_ms is not None else "UNMEASURED", "file_line": "worldgen/src/worldgen.rs:5572"},
        {"tier": "C1-L", "stages": f"2c-portable {c1_lcps or 0:.0f} chk/s (cols={metrics.get('chunk.c1_l_cols_ms') or 0:.0f}ms)", "value_ms": c1_l_ms, "status": "MEASURED" if c1_l_ms is not None else "UNMEASURED", "file_line": "worldgen/src/worldgen.rs:5572"},
        {"tier": "C2", "stages": "Light + Vanilla 767 section encode", "value_ms": c2_ms, "status": "MEASURED" if c2_ms is not None else "UNMEASURED", "file_line": "src/persistence/delta_save.rs:212"},
        {"tier": "C3", "stages": "MDW1 0B unmodified delta save", "value_ms": c3_ms, "status": "MEASURED" if c3_ms is not None else "UNMEASURED", "file_line": "src/persistence/delta_save.rs:54"},
        {"tier": "C4-L", "stages": f"2c stream / MGP2 CKH1 (-{wire_saved or 0:.1f}%B)", "value_ms": c4_ms if c4_ms is not None else c4_mgp2_ms, "status": "MEASURED" if (c4_ms is not None or c4_mgp2_ms is not None) else "UNMEASURED", "file_line": "src/net/mgp2_protocol.rs:314"},
        {"tier": "C5/6", "stages": "Live Vulkan 1280x720 Full+LoD p99", "value_ms": gpu_p99, "status": "MEASURED" if gpu_p99 is not None else "UNMEASURED", "file_line": "client-gpu/tests/live_gpu_t2_promotion_tests.rs:348"},
    ]


def classify_ab_metric(key: str, prev_val: float | None, curr_val: float | None, noise_pct: float = NOISE_FLOOR_PCT) -> dict[str, Any]:
    """Compare curr vs prev with strict 4% noise-floor discipline (specs/PLAN.md)."""
    direction, unit, loc = METRIC_SPECS.get(key, ("lower", "", "unknown:1"))
    if curr_val is None:
        return {"key": key, "prev": prev_val, "curr": None, "delta_pct": None, "verdict": "UNMEASURED", "unit": unit, "file_line": loc}
    if prev_val is None:
        return {"key": key, "prev": None, "curr": curr_val, "delta_pct": None, "verdict": "BASELINE", "unit": unit, "file_line": loc}
    if prev_val == 0:
        if curr_val == 0:
            pct = 0.0
        else:
            pct = 100.0 if curr_val > 0 else -100.0
    else:
        pct = ((curr_val - prev_val) / abs(prev_val)) * 100.0

    # Signed improvement: positive means BETTER
    signed_imp = -pct if direction == "lower" else pct
    if abs(signed_imp) < noise_pct:
        verdict = "NOISE"
    elif signed_imp >= CLAIM_IMPROVE_PCT:
        verdict = "IMPROVED"
    elif signed_imp > 0:
        verdict = "MINOR_IMP"
    else:
        verdict = "REGRESS"

    return {
        "key": key,
        "prev": prev_val,
        "curr": curr_val,
        "delta_pct": round(pct, 2),
        "verdict": verdict,
        "unit": unit,
        "file_line": loc,
    }


def compare_perf_snapshots(prev: dict[str, Any] | None, curr: dict[str, Any]) -> dict[str, Any]:
    prev_m = (prev or {}).get("metrics", {}) if isinstance(prev, dict) else {}
    curr_m = curr.get("metrics", {})
    rows: list[dict[str, Any]] = []
    counts = {"IMPROVED": 0, "MINOR_IMP": 0, "NOISE": 0, "REGRESS": 0, "BASELINE": 0, "UNMEASURED": 0}
    regressions: list[dict[str, Any]] = []
    for k in curr_m:
        r = classify_ab_metric(k, prev_m.get(k), curr_m.get(k))
        rows.append(r)
        counts[r["verdict"]] = counts.get(r["verdict"], 0) + 1
        if r["verdict"] == "REGRESS":
            regressions.append(r)
    return {
        "has_prev": prev is not None,
        "noise_floor_pct": NOISE_FLOOR_PCT,
        "counts": counts,
        "regressions": regressions,
        "rows": rows,
    }


def probe_perf_hotspots(
    bin_path: str | None,
    *,
    portable_2core: bool = True,
    dump_n: int = 16,
) -> tuple[bool, list[dict[str, Any]], str]:
    """Run Linux `perf record -F 999` + `perf report --sort=symbol` on profiling binary (<=25 lines)."""
    import shutil
    import tempfile

    if not shutil.which("perf"):
        return False, [{"pct": 0.0, "sym": "perf not installed", "file_line": "tools/megu_cli/perf_lab.py:1"}], "missing"
    b = Path(bin_path) if bin_path else None
    if b is None or not b.exists():
        env_c = cargo_env()
        cands = [
            ROOT / "target" / "profiling" / "megu",
            Path(env_c["CARGO_TARGET_DIR"]) / "profiling" / "megu",
        ]
        existing = [c for c in cands if c.exists()]
        if existing:
            b = max(existing, key=lambda p: p.stat().st_mtime)
        else:
            b = _pick_server_bin(None)
    if b is None or not b.exists():
        return False, [{"pct": 0.0, "sym": "no profiling binary", "file_line": "Cargo.toml:69"}], "missing"

    cores = 2 if portable_2core else max(2, os.cpu_count() or 4)
    env = dict(os.environ)
    env["MEGU_WG_PROFILE"] = "0"
    env["MEGU_WG_DUMP_N"] = str(dump_n)
    env["MEGU_WG_DUMP_X"] = "0"
    env["MEGU_WG_DUMP_Z"] = "0"
    env["MEGU_GEN_JOBS"] = str(cores)
    if portable_2core:
        env["MEGU_DF4"] = "portable"
    else:
        env.pop("MEGU_DF4", None)

    with tempfile.TemporaryDirectory(prefix="megu_hs_") as td:
        perf_data = Path(td) / "perf.data"
        dump_bin = Path(td) / "dump.bin"
        env["MEGU_WG_DUMP"] = str(dump_bin)
        base_cmd = ["taskset", "-c", "0,1", str(b)] if portable_2core else [str(b)]
        rec = subprocess.run(
            ["perf", "record", "-F", "999", "-o", str(perf_data), "--", *base_cmd],
            cwd=ROOT,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=90,
        )
        if rec.returncode != 0 or not perf_data.exists():
            tail = (rec.stdout.splitlines() or ["perf record failed"])[-1][:85]
            return False, [{"pct": 0.0, "sym": tail, "file_line": "tools/megu_cli/perf_lab.py:1"}], str(b)
        rep = subprocess.run(
            ["perf", "report", "-i", str(perf_data), "--stdio", "--no-children", "--sort=symbol", "--percent-limit", "0.8", "--demangle"],
            cwd=ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=30,
        )
        rows: list[dict[str, Any]] = []
        for line in rep.stdout.splitlines():
            m = re.match(r"^\s*([0-9]+\.[0-9]+)%\s+\[.\]\s+(.+)$", line)
            if m:
                rows.append({"pct": float(m.group(1)), "sym": m.group(2).strip()})
                if len(rows) >= 16:
                    break
        rel_bin = str(b.relative_to(ROOT)) if b.is_relative_to(ROOT) else str(b)
        return bool(rows), rows, rel_bin


def probe_create_xl(
    explicit_bin: str | None = None,
) -> tuple[bool, dict[str, float | None], list[dict[str, str]], str]:
    """Run deterministic Create XL Comfort Benchmark (`create_bench`) and parse all real metrics."""
    candidates: list[Path] = []
    if explicit_bin:
        candidates.append(Path(explicit_bin))
    else:
        for rel in (
            "target/profiling/create_bench",
            "target/release/create_bench",
            "target/dev-iter/create_bench",
            "target/debug/create_bench",
        ):
            candidates.append(ROOT / rel)

    bench_bin = next((p for p in candidates if p.exists() and os.access(p, os.X_OK)), None)
    if bench_bin is None:
        return (
            False,
            {
                "create.settled_10k_ns_per_tick": None,
                "create.active_500_chains_us": None,
                "create.edit_1node_in_1k_us": None,
                "create.gpu_kinetic_2000_steady_ns": None,
                "create.cpu_ber_2000_us": None,
                "create.contraption_32x256_pose_us": None,
                "create.model_dedup_ram_saved_pct": None,
                "create.asset_ram_mib": None,
                "create.xl_client_p99_ms": None,
            },
            [{
                "file_line": "create-adapter/src/bin/create_bench.rs:1",
                "metric": "create.settled_10k_ns_per_tick",
                "note": "create_bench binary missing; build via `bash tools/cargo_memsafe.sh build --profile profiling -p create-adapter --bin create_bench`",
            }],
            "missing",
        )

    proc = subprocess.run(
        [str(bench_bin)],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=60,
    )
    out = proc.stdout or ""
    rel_bin = str(bench_bin.relative_to(ROOT)) if bench_bin.is_relative_to(ROOT) else str(bench_bin)
    if proc.returncode != 0:
        tail = (out.splitlines() or ["create_bench failed"])[-1][:85]
        return (
            False,
            {"create.xl_client_p99_ms": None},
            [{"file_line": "create-adapter/src/bin/create_bench.rs:1", "metric": "create.bench", "note": tail}],
            rel_bin,
        )

    kv: dict[str, float] = {}
    for m in re.finditer(r"([a-zA-Z0-9_]+)=([0-9]+(?:\.[0-9]+)?)", out):
        try:
            kv[m.group(1)] = float(m.group(2))
        except ValueError:
            pass

    live_gpu_create_p = RUNS_DIR / "live-gpu-t2" / "live_gpu_create_xl.json"
    live_p99 = None
    if live_gpu_create_p.is_file():
        try:
            lg = json.loads(live_gpu_create_p.read_text(encoding="utf-8"))
            if lg.get("pass") is True:
                live_p99 = (lg.get("metrics") or {}).get("create_xl_client_p99_ms")
        except (OSError, json.JSONDecodeError):
            live_p99 = None

    metrics: dict[str, float | None] = {
        "create.settled_10k_ns_per_tick": kv.get("settled_10k_ns_per_tick"),
        "create.active_500_chains_us": kv.get("active_500_chains_us_per_2tick_cycle"),
        "create.edit_1node_in_1k_us": kv.get("edit_1node_in_1k_us"),
        "create.gpu_kinetic_2000_steady_ns": kv.get("gpu_kinetic_2000_steady_ns"),
        "create.cpu_ber_2000_us": kv.get("cpu_ber_2000_us"),
        "create.contraption_32x256_pose_us": kv.get("contraption_32x256_pose_us"),
        "create.model_dedup_ram_saved_pct": kv.get("model_dedup_ram_saved_pct"),
        "create.asset_ram_mib": kv.get("asset_ram_mib"),
        "create.xl_client_p99_ms": round(float(live_p99), 3) if live_p99 is not None else None,
    }
    issues: list[dict[str, str]] = []
    if metrics["create.edit_1node_in_1k_us"] is not None and metrics["create.edit_1node_in_1k_us"] > 500.0:
        issues.append({
            "file_line": "create-adapter/src/factory.rs:1258",
            "metric": "create.edit_1node_in_1k_us",
            "note": f"1-node edit in 1k crowded region took {metrics['create.edit_1node_in_1k_us']:.1f}us (>500us budget)",
        })
    if metrics["create.xl_client_p99_ms"] is None:
        issues.append({
            "file_line": "client-gpu/tests/live_gpu_t2_promotion_tests.rs:437",
            "metric": "create.xl_client_p99_ms",
            "note": "Run `./tools/megu perf-lab --live-gpu` to capture live Vulkan Create XL p99",
        })
    ok = all(
        metrics[k] is not None
        for k in (
            "create.settled_10k_ns_per_tick",
            "create.active_500_chains_us",
            "create.edit_1node_in_1k_us",
            "create.gpu_kinetic_2000_steady_ns",
            "create.contraption_32x256_pose_us",
            "create.model_dedup_ram_saved_pct",
        )
    )
    return ok, metrics, issues, rel_bin


def probe_live_gpu_t2() -> tuple[bool, dict[str, float | None], list[dict[str, str]], str]:
    """Run real hardware Vulkan live-GPU T2 test suite and collect pixel + 1280x720 p50/p95/p99 metrics."""
    rep_dir = RUNS_DIR / "live-gpu-t2"
    rep_dir.mkdir(parents=True, exist_ok=True)
    env = cargo_env()
    env["MEGU_LIVE_GPU_REPORT_DIR"] = str(rep_dir)
    proc = subprocess.run(
        [
            "bash",
            "tools/cargo_memsafe.sh",
            "test",
            "--profile",
            "profiling",
            "--offline",
            "-p",
            "megu-client-gpu",
            "--test",
            "live_gpu_t2_promotion_tests",
            "--",
            "--nocapture",
            "--test-threads=1",
        ],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=240,
    )
    if proc.returncode != 0:
        tail = " | ".join((proc.stdout or "").splitlines()[-3:])[:110]
        return (
            False,
            {"gpu.live_frame_p99_ms": None, "create.xl_client_p99_ms": None},
            [{"file_line": "client-gpu/tests/live_gpu_t2_promotion_tests.rs:1", "metric": "gpu.live_frame_p99_ms", "note": f"rc={proc.returncode}: {tail}"}],
            "live_gpu_t2_promotion_tests",
        )

    def _load(name: str) -> dict[str, Any]:
        p = rep_dir / f"{name}.json"
        if not p.is_file():
            return {}
        try:
            return json.loads(p.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return {}

    lod = _load("live_gpu_full_lod")
    cr = _load("live_gpu_create_xl")
    ui = _load("live_gpu_ui_hover_cjk")
    lm = lod.get("metrics") or {}
    cm = cr.get("metrics") or {}
    um = ui.get("metrics") or {}
    adapter = str(lod.get("adapter") or cr.get("adapter") or "vulkan")
    metrics: dict[str, float | None] = {
        "gpu.live_frame_p50_ms": lm.get("gpu_live_frame_p50_ms"),
        "gpu.live_frame_p95_ms": lm.get("gpu_live_frame_p95_ms"),
        "gpu.live_frame_p99_ms": lm.get("gpu_live_frame_p99_ms"),
        "lod.seam_sky_leaks": lm.get("seam_sky_leaks"),
        "lod.mutant_leaks": lm.get("mutant_leaks"),
        "create.xl_client_p50_ms": cm.get("create_xl_client_p50_ms"),
        "create.xl_client_p95_ms": cm.get("create_xl_client_p95_ms"),
        "create.xl_client_p99_ms": cm.get("create_xl_client_p99_ms"),
        "create.gpu_steady_cpu_uploads": cm.get("steady_cpu_uploads"),
        "create.gpu_rotated_px": cm.get("rotated_px"),
        "gui.gpu_hover_fill_pct": um.get("interior_fill_pct"),
        "gui.gpu_neighbor_spill": um.get("neighbor_spill"),
        "gui.gpu_cjk_dark_px": um.get("cjk_dark_px"),
    }
    issues: list[dict[str, str]] = []
    ok = (
        lod.get("pass") is True
        and cr.get("pass") is True
        and ui.get("pass") is True
        and metrics["gpu.live_frame_p99_ms"] is not None
        and metrics["create.xl_client_p99_ms"] is not None
    )
    if not ok:
        issues.append({
            "file_line": "client-gpu/tests/live_gpu_t2_promotion_tests.rs:1",
            "metric": "gpu.live_frame_p99_ms",
            "note": "One or more live-GPU T2 JSON reports missing or failed",
        })
    return ok, metrics, issues, adapter[:48]


def format_perf_lab_compact(
    snap: dict[str, Any],
    cmp: dict[str, Any],
    *,
    mode: str,
    artifact_rel: str | None = None,
) -> list[str]:
    """Strictly <=25 lines, ANSI-free, delta + top bottlenecks/regressions with file:line."""
    h = snap["host"]
    c = cmp["counts"]
    tag = "REGRESS" if c["REGRESS"] > 0 else ("BASELINE" if not cmp["has_prev"] else "OK")
    tier_tag = "AVX512" if h["has_avx512"] else ("AVX2" if h["has_avx2"] else "PORTABLE")
    gpu_tag = "GPU" if h["has_gpu_render_node"] else "NO-GPU"
    lines = [
        f"MEGU PERF-LAB [{mode}] {tag} | host={h['cpu_cores']}c/{tier_tag}/{gpu_tag} | imp={c['IMPROVED']} noise={c['NOISE']} regr={c['REGRESS']} unm={c['UNMEASURED']} (floor={NOISE_FLOOR_PCT:.0f}%)",
    ]
    if artifact_rel:
        lines.append(f"artifact: {artifact_rel} | bin={snap.get('server_bin', 'n/a')}")

    if mode == "hotspot":
        lines.append("CPU%   | SYMBOL (merged across all threads via perf --sort=symbol)")
        for hrow in snap.get("hotspots", [])[:18]:
            lines.append(f"{hrow['pct']:5.2f}% | {str(hrow['sym'])[:92]}")
    elif mode == "chunk-stages":
        lines.append("TIER | MS/CHK   | STATUS     | STAGE / OWNER")
        for st in snap.get("chunk_stages", []):
            v = f"{st['value_ms']:7.3f}" if st["value_ms"] is not None else "    n/a"
            lines.append(f"{st['tier']:<4s} | {v} | {st['status']:<10s} | {st['stages'][:34]} ({st['file_line']})")
    else:
        lines.append("METRIC                    | CURR     | PREV     | Δ%      | VERDICT")
        # Show measured metrics first (prioritize regressions, then Tier L, then GPU sites)
        rows = sorted(
            cmp["rows"],
            key=lambda r: (
                0 if r["verdict"] == "REGRESS" else (1 if r["curr"] is not None else 2),
                r["key"],
            ),
        )
        max_rows = 12
        for r in rows[:max_rows]:
            cv = f"{r['curr']:8.2f}" if r["curr"] is not None else "     n/a"
            pv = f"{r['prev']:8.2f}" if r["prev"] is not None else "     n/a"
            dv = f"{r['delta_pct']:+6.1f}%" if r["delta_pct"] is not None else "    n/a"
            lines.append(f"{r['key']:<25s} | {cv} | {pv} | {dv} | {r['verdict']}")

    # Top regressions or bottlenecks with exact file:line
    causes: list[str] = []
    for r in cmp.get("regressions", []):
        causes.append(f"  [REGR] {r['file_line']} ({r['key']}): {r['prev']} -> {r['curr']} ({r['delta_pct']:+.1f}%)")
    for b in snap.get("bottlenecks", []):
        causes.append(f"  [HOT]  {b['file_line']} ({b['metric']}): {b['note'][:80]}")

    budget = max(0, 25 - len(lines) - 1)
    if causes and budget > 0:
        lines.append("TOP CAUSES (file:line):")
        lines.extend(causes[:budget])

    return lines[:25]


def run_perf_lab_cli(args: Any) -> int:
    as_json = bool(getattr(args, "json", False))
    save_baseline = bool(getattr(args, "save_baseline", False))
    strict = bool(getattr(args, "strict", False))
    ab_pair = getattr(args, "ab", None)

    # Pure offline A/B comparison of two saved JSON runs
    if ab_pair and len(ab_pair) == 2:
        a_path, b_path = Path(ab_pair[0]), Path(ab_pair[1])
        a_data = json.loads(a_path.read_text(encoding="utf-8"))
        b_data = json.loads(b_path.read_text(encoding="utf-8"))
        a_snap = a_data.get("snapshot", a_data)
        b_snap = b_data.get("snapshot", b_data)
        cmp = compare_perf_snapshots(a_snap, b_snap)
        if as_json:
            print(json.dumps({"a": str(a_path), "b": str(b_path), "comparison": cmp}, indent=2))
        else:
            for line in format_perf_lab_compact(b_snap, cmp, mode="ab"):
                print(line)
        return 1 if (strict and cmp["counts"]["REGRESS"] > 0) else 0

    want_gpu = bool(getattr(args, "gpu_frame", False))
    want_live_gpu = bool(getattr(args, "live_gpu", False))
    want_chunks = bool(getattr(args, "chunk_stages", False))
    want_create = bool(getattr(args, "create", False))
    want_hotspot = getattr(args, "hotspot", None)
    want_snapshot = bool(getattr(args, "snapshot", False)) or not (want_gpu or want_live_gpu or want_chunks or want_create or want_hotspot)

    mode = "snapshot"
    if want_hotspot:
        mode = "hotspot"
    elif want_live_gpu and not want_snapshot:
        mode = "live-gpu"
    elif want_chunks and not want_snapshot:
        mode = "chunk-stages"
    elif want_gpu and not want_snapshot:
        mode = "gpu-frame"
    elif want_create and not want_snapshot:
        mode = "create"

    host = detect_host_profile()
    metrics: dict[str, float | None] = {}
    bottlenecks: list[dict[str, str]] = []
    server_bin = "n/a"
    ok = True
    hotspots: list[dict[str, Any]] = []

    if want_hotspot:
        h_ok, hotspots, server_bin = probe_perf_hotspots(
            getattr(args, "bin", None),
            portable_2core=(want_hotspot == "tier-l"),
        )
        ok &= h_ok
        for i, hr in enumerate(hotspots[:5]):
            metrics[f"hotspot.top{i + 1}_pct"] = hr["pct"]

    raw_stages: dict[str, Any] = {}
    if want_chunks:
        c_ok, c_metrics, raw_stages, c_issues, server_bin = probe_chunk_stages(
            getattr(args, "bin", None),
            dump_n=int(getattr(args, "dump_n", 8) or 8),
        )
        ok &= c_ok
        metrics.update(c_metrics)
        bottlenecks.extend(c_issues)

    if want_snapshot:
        t_ok, t_metrics, t_issues, server_bin = probe_tier_l_server(getattr(args, "bin", None))
        ok &= t_ok
        metrics.update(t_metrics)
        bottlenecks.extend(t_issues)

    if want_snapshot or want_gpu:
        g_metrics, g_issues = probe_gpu_frame_structure()
        metrics.update(g_metrics)
        bottlenecks.extend(g_issues)

    if want_live_gpu:
        lg_ok, lg_metrics, lg_issues, lg_adapter = probe_live_gpu_t2()
        ok &= lg_ok
        metrics.update(lg_metrics)
        bottlenecks.extend(lg_issues)
        if server_bin == "n/a":
            server_bin = lg_adapter

    if want_create:
        cr_ok, cr_metrics, cr_issues, cr_bin = probe_create_xl(getattr(args, "bin", None))
        ok &= cr_ok
        metrics.update(cr_metrics)
        bottlenecks.extend(cr_issues)
        if server_bin == "n/a":
            server_bin = cr_bin

    chunk_stages = build_chunk_stage_matrix(metrics, raw_stages)
    snap: dict[str, Any] = {
        "schema": "megu-perf-lab/1",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "mode": mode,
        "host": host,
        "server_bin": server_bin,
        "metrics": metrics,
        "raw_stages": raw_stages,
        "chunk_stages": chunk_stages,
        "hotspots": hotspots,
        "bottlenecks": bottlenecks,
    }

    base_arg = getattr(args, "baseline", None)
    mode_latest_path = BASELINES_DIR / f"perf_latest_{mode}.json"
    mode_base_path = BASELINES_DIR / f"perf_baseline_{mode}.json"
    prev_path = Path(base_arg) if base_arg else (
        mode_latest_path
        if mode_latest_path.exists()
        else (mode_base_path if mode_base_path.exists() else PERF_BASELINE_PATH)
    )
    prev_snap: dict[str, Any] | None = None
    if prev_path.exists():
        try:
            loaded = json.loads(prev_path.read_text(encoding="utf-8"))
            prev_snap = loaded.get("snapshot", loaded) if isinstance(loaded, dict) else None
        except (OSError, json.JSONDecodeError):
            prev_snap = None

    cmp = compare_perf_snapshots(prev_snap, snap)
    if want_chunks and prev_snap and isinstance(prev_snap.get("raw_stages"), dict):
        prev_sha = prev_snap["raw_stages"].get("c1_sha256")
        curr_sha = raw_stages.get("c1_sha256")
        prev_n = (prev_snap["raw_stages"].get("c1_h") or {}).get("chunks")
        curr_n = (raw_stages.get("c1_h") or {}).get("chunks")
        if prev_sha and curr_sha and prev_n == curr_n and prev_sha != curr_sha:
            ok = False
            bottlenecks.insert(0, {
                "file_line": "worldgen/src/worldgen.rs:12700",
                "metric": "chunk.sha256",
                "note": f"0-DIFF BROKEN vs baseline! prev={prev_sha} != curr={curr_sha}",
            })

    RUNS_DIR.mkdir(parents=True, exist_ok=True)
    BASELINES_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_file = RUNS_DIR / f"perf-{mode}-{stamp}.json"
    payload = {"snapshot": snap, "comparison": cmp}
    run_file.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    mode_latest_path.write_text(json.dumps(snap, indent=2), encoding="utf-8")
    if mode in ("snapshot", "chunk-stages"):
        PERF_LATEST_PATH.write_text(json.dumps(snap, indent=2), encoding="utf-8")
    if save_baseline:
        if mode == "snapshot":
            PERF_BASELINE_PATH.write_text(json.dumps(snap, indent=2), encoding="utf-8")
        else:
            mode_base_path.write_text(json.dumps(snap, indent=2), encoding="utf-8")
    elif mode == "snapshot" and not PERF_BASELINE_PATH.exists():
        PERF_BASELINE_PATH.write_text(json.dumps(snap, indent=2), encoding="utf-8")

    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        rel_art = str(run_file.relative_to(ROOT))
        for line in format_perf_lab_compact(snap, cmp, mode=mode, artifact_rel=rel_art):
            print(line)

    if strict and (not ok or cmp["counts"]["REGRESS"] > 0):
        return 1
    return 0
