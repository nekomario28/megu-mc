#!/usr/bin/env python3
"""Measure Megu's cold, no-op, and incremental build times plus peak RSS.

Adapted from Horizon's build_times.py for Megu's standalone-crate layout and
host memory guardrails (`TMPDIR=/data/tmp`, `tools/cargo_memsafe.sh`).

Examples:
    python3 tools/build_times.py run --profiles dev --only cold
    python3 tools/build_times.py run --profiles dev,fast --crates megu,core
    python3 tools/build_times.py run --dry-run --json
    python3 tools/build_times.py compare before.json after.json
    python3 tools/build_times.py --self-test
"""
from __future__ import annotations

import argparse
import base64
import contextlib
import datetime
import json
import math
import os
import platform
import re
import resource
import shutil
import signal
import stat
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from pathlib import Path

DEFAULT_ROOT = Path(__file__).resolve().parents[1]
REPORT_FORMAT = "megu-build-times"
REPORT_VERSION = 1
MARKER = ".megu-build-times"
DEFAULT_TMPDIR = "/data/tmp"
DEFAULT_WORK = Path(DEFAULT_TMPDIR) / "megu-build-times"
DEFAULT_PROFILES = ("dev",)
DEFAULT_CARGO_JOBS = 4
EDIT_MODES = ("middle", "top", "append", "touch")
BUILD_PROCESSES = {
    "cargo",
    "rustc",
    "rustdoc",
    "clippy-driver",
    "rust-lld",
    "link",
    "lld-link",
    "ld",
    "ld.lld",
    "mold",
    "cc",
    "clang",
    "gcc",
}
TOP_CRATES = 15
TARGET_KINDS = {"lib", "bin", "test", "bench", "example"}
ITEM_START = re.compile(
    rb"^(pub(\([a-z]+\))? )?(async |unsafe |const )*(fn|struct|enum|impl|trait|mod|static) "
)
UNTIMED_ENVIRONMENT = {
    "CARGO_BUILD_JOBS",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "TMPDIR",
}
BUSY_WARNING_PERCENT = 15.0
QUIET_RETRIES = 6


class BuildTimesError(Exception):
    """Expected operational or usage error shown without a traceback."""


# ---------------------------------------------------------------------------
# Cargo --timings HTML parser & critical path
# ---------------------------------------------------------------------------

def parse_timings(html: str) -> list[dict] | None:
    """Extract Cargo's embedded UNIT_DATA array from a `--timings` HTML file."""
    marker = re.search(r"\bconst UNIT_DATA\s*=\s*", html)
    if not marker:
        return None
    try:
        units, _ = json.JSONDecoder().raw_decode(html, marker.end())
    except ValueError:
        return None
    if not isinstance(units, list):
        return None
    for unit in units:
        if not isinstance(unit, dict) or not isinstance(unit.get("name"), str):
            return None
        for key in ("i", "start", "duration"):
            val = unit.get(key)
            if not isinstance(val, (int, float)) or not math.isfinite(val):
                return None
    return units


def unit_label(unit: dict) -> str:
    if unit.get("mode") == "run-custom-build":
        return f"{unit['name']} (run build script)"
    target = (unit.get("target") or "").strip()
    named = re.match(r'(\S+) "([^"]+)"$', target)
    if named:
        first, second = named.groups()
        kind, name = (first, second) if first in TARGET_KINDS else (second, first)
        target = kind if name == unit["name"] else f"{kind} {name}"
    return f"{unit['name']} ({target})" if target else unit["name"]


def unit_end(unit: dict) -> float:
    return float(unit["start"]) + float(unit["duration"])


def unblocked(unit: dict, what: str) -> list[int]:
    return list(unit.get(f"unblocked_{what}") or unit.get(f"unlocked_{what}") or [])


def metadata_ready(unit: dict) -> float:
    if isinstance(unit.get("rmeta_time"), (int, float)):
        return float(unit["start"]) + float(unit["rmeta_time"])
    for name, span in unit.get("sections") or []:
        if str(name).lower() == "frontend" and isinstance(span, dict) and "end" in span:
            return float(unit["start"]) + float(span["end"])
    return unit_end(unit)


def critical_path(units: list[dict]) -> list[dict]:
    """Longest dependency chain ending at the last-finishing compilation unit."""
    if not units:
        return []
    by_index = {unit["i"]: unit for unit in units}
    ready: dict[int, list[tuple[float, int]]] = {}
    for unit in units:
        for child in unblocked(unit, "units"):
            ready.setdefault(child, []).append((unit_end(unit), unit["i"]))
        for child in unblocked(unit, "rmeta_units"):
            ready.setdefault(child, []).append((metadata_ready(unit), unit["i"]))
    current = max(units, key=lambda u: (unit_end(u), u["i"]))
    path = [current]
    seen = {current["i"]}
    while True:
        waits = [
            (t, idx)
            for t, idx in ready.get(current["i"], [])
            if idx in by_index and idx not in seen
        ]
        if not waits:
            break
        current = by_index[max(waits)[1]]
        seen.add(current["i"])
        path.append(current)
    path.reverse()
    return [
        {
            "unit": unit_label(u),
            "start_s": round(float(u["start"]), 2),
            "end_s": round(unit_end(u), 2),
            "seconds": round(float(u["duration"]), 2),
        }
        for u in path
    ]


def summarize_timings(units: list[dict] | None, top: int = TOP_CRATES) -> dict | None:
    if not units:
        return None
    crates: dict[str, dict] = {}
    for unit in units:
        entry = crates.setdefault(
            unit["name"], {"crate": unit["name"], "seconds": 0.0, "units": 0}
        )
        entry["seconds"] += float(unit["duration"])
        entry["units"] += 1
    ranked = sorted(crates.values(), key=lambda c: (-c["seconds"], c["crate"]))
    for entry in ranked:
        entry["seconds"] = round(entry["seconds"], 2)
    return {
        "units": len(units),
        "total_s": round(max(unit_end(u) for u in units), 2),
        "crates": ranked,
        "top": ranked[:top],
        "critical_path": critical_path(units),
    }


# ---------------------------------------------------------------------------
# Megu crate & manifest discovery (no hardcoded crate lists)
# ---------------------------------------------------------------------------

def _default_probe_file(crate_dir: Path, data: dict) -> Path | None:
    lib_cfg = data.get("lib")
    if isinstance(lib_cfg, dict) and isinstance(lib_cfg.get("path"), str):
        p = crate_dir / lib_cfg["path"]
        if p.is_file():
            return p
    bins = data.get("bin")
    if isinstance(bins, list):
        for b in bins:
            if isinstance(b, dict) and isinstance(b.get("path"), str):
                p = crate_dir / b["path"]
                if p.is_file():
                    return p
    for candidate in ("src/lib.rs", "src/main.rs"):
        p = crate_dir / candidate
        if p.is_file():
            return p
    src_dir = crate_dir / "src"
    if src_dir.is_dir():
        rs_files = sorted(src_dir.glob("*.rs"))
        if rs_files:
            return rs_files[0]
    return None


def discover_megu_crates(root: Path) -> dict[str, dict]:
    """Discover root `megu` and standalone/workspace crates from `Cargo.toml`.

    Returns a dict keyed by directory alias (e.g. "megu", "core", "client-gpu")
    and package name (when distinct), each holding:
      {"key", "package", "dir", "manifest", "default_file"}.
    """
    root = root.resolve()
    manifests: list[tuple[str, Path]] = []
    seen_dirs: set[Path] = set()

    def _register(rel_dir: str) -> None:
        cdir = (root / rel_dir).resolve() if rel_dir != "." else root
        manifest = cdir / "Cargo.toml"
        if cdir in seen_dirs or not manifest.is_file():
            return
        seen_dirs.add(cdir)
        manifests.append((rel_dir, manifest))

    _register(".")
    root_manifest = root / "Cargo.toml"
    if root_manifest.is_file():
        root_data = tomllib.loads(root_manifest.read_text(encoding="utf-8"))
        ws = root_data.get("workspace")
        if isinstance(ws, dict):
            for member in ws.get("members", []):
                if isinstance(member, str):
                    if "*" in member:
                        for match in sorted(root.glob(member)):
                            if match.is_dir():
                                _register(match.relative_to(root).as_posix())
                    else:
                        _register(member)
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            deps = root_data.get(section)
            if isinstance(deps, dict):
                for spec in deps.values():
                    if isinstance(spec, dict) and isinstance(spec.get("path"), str):
                        _register(spec["path"])

    for child in sorted(root.iterdir()):
        if not child.is_dir() or child.name.startswith(".") or child.name in ("target", "tools"):
            continue
        if (child / "Cargo.toml").is_file():
            _register(child.name)

    crates: dict[str, dict] = {}
    for rel_dir, manifest in manifests:
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        pkg = data.get("package")
        if not isinstance(pkg, dict) or not isinstance(pkg.get("name"), str):
            continue
        pkg_name = pkg["name"]
        key = pkg_name if rel_dir == "." else rel_dir.strip("/")
        probe_file = _default_probe_file(manifest.parent, data)
        info = {
            "key": key,
            "package": pkg_name,
            "dir": rel_dir,
            "manifest": manifest,
            "default_file": probe_file,
        }
        crates[key] = info
        if pkg_name not in crates:
            crates[pkg_name] = info
    return crates


def resolve_crate_targets(
    root: Path,
    crates_map: dict[str, dict],
    requested: list[str],
    overrides: dict[str, str],
) -> list[dict]:
    """Resolve requested crate names/dirs into manifest + probe file entries."""
    unknown = [c for c in requested if c not in crates_map]
    if unknown:
        avail = sorted({v["key"] for v in crates_map.values()})
        raise BuildTimesError(
            f"unknown crate(s): {', '.join(unknown)}; available: {', '.join(avail)}"
        )
    resolved: list[dict] = []
    seen_manifests: set[Path] = set()
    for name in requested:
        info = crates_map[name]
        if info["manifest"] in seen_manifests:
            continue
        seen_manifests.add(info["manifest"])
        override = overrides.get(name) or overrides.get(info["key"]) or overrides.get(info["package"])
        probe_path = (root / override).resolve() if override else info["default_file"]
        if probe_path is None or not probe_path.is_file():
            raise BuildTimesError(
                f"{name}: probe file {probe_path} does not exist; pass --file {name}=<path>"
            )
        if not probe_path.is_relative_to(root):
            raise BuildTimesError(
                f"{name}: probe file {probe_path} is outside repository root {root}"
            )
        resolved.append(
            {
                "crate": info["key"],
                "package": info["package"],
                "manifest": info["manifest"],
                "file": probe_path,
            }
        )
    return resolved


# ---------------------------------------------------------------------------
# Machine, git, toolchain & load inspection
# ---------------------------------------------------------------------------

def run_text(command: list[str], cwd: Path | None = None) -> str:
    try:
        done = subprocess.run(
            command,
            cwd=cwd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except OSError:
        return ""
    return done.stdout.strip() if done.returncode == 0 else ""


def _read_linux_mem_mb() -> int:
    try:
        for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("MemTotal:"):
                kb = int(line.split()[1])
                return kb // 1024
    except OSError:
        pass
    return 0


def _read_linux_cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.lower().startswith("model name"):
                _, _, val = line.partition(":")
                return val.strip()
    except OSError:
        pass
    return platform.processor() or "unknown CPU"


def machine_info() -> dict:
    return {
        "os": sys.platform,
        "os_version": platform.platform(),
        "arch": platform.machine(),
        "cpu": _read_linux_cpu_model() if sys.platform.startswith("linux") else (platform.processor() or "unknown"),
        "cpu_threads": os.cpu_count() or 1,
        "ram_mb": _read_linux_mem_mb() if sys.platform.startswith("linux") else 0,
    }


def toolchain_info(root: Path) -> dict:
    cargo_ver = run_text(["cargo", "--version"], cwd=root)
    rustc_out = run_text(["rustc", "-vV"], cwd=root)
    fields = dict(line.split(": ", 1) for line in rustc_out.splitlines() if ": " in line)
    return {
        "cargo": cargo_ver or "unknown",
        "rustc": (rustc_out.splitlines() or ["unknown"])[0],
        "host": fields.get("host", "unknown"),
        "llvm": fields.get("LLVM version", "unknown"),
    }


def commit_info(root: Path) -> dict:
    return {
        "sha": run_text(["git", "rev-parse", "HEAD"], cwd=root),
        "short": run_text(["git", "rev-parse", "--short=9", "HEAD"], cwd=root),
        "branch": run_text(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=root),
        "subject": run_text(["git", "log", "-1", "--format=%s"], cwd=root),
        "dirty": bool(run_text(["git", "status", "--porcelain"], cwd=root)),
    }


def require_clean(root: Path, allow_dirty: bool) -> None:
    done = subprocess.run(
        ["git", "status", "--porcelain"],
        cwd=root,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if done.returncode != 0:
        raise BuildTimesError(f"{root} is not a git checkout (git status failed)")
    if done.stdout.strip() and not allow_dirty:
        lines = done.stdout.strip().splitlines()
        raise BuildTimesError(
            "working tree has uncommitted changes (commit/stash or pass --allow-dirty):\n  "
            + "\n  ".join(lines[:8])
            + ("\n  ..." if len(lines) > 8 else "")
        )


def other_build_processes() -> list[str]:
    names = [Path(n).name for n in run_text(["ps", "-A", "-o", "comm="]).splitlines()]
    return sorted({n for n in names if n.lower() in BUILD_PROCESSES})


def cpu_busy_percent(seconds: float = 0.5) -> float | None:
    try:
        if Path("/proc/stat").is_file():
            def _times() -> tuple[int, int]:
                fields = [
                    int(x)
                    for x in Path("/proc/stat").read_text(encoding="utf-8").splitlines()[0].split()[1:]
                ]
                return fields[3] + fields[4], sum(fields[:8])

            idle0, total0 = _times()
            time.sleep(seconds)
            idle1, total1 = _times()
            return round(100.0 * (1.0 - (idle1 - idle0) / max(1, total1 - total0)), 1)
        return round(min(100.0, 100.0 * os.getloadavg()[0] / (os.cpu_count() or 1)), 1)
    except Exception:
        return None


def environment_info() -> dict[str, str]:
    keys = (
        "TMPDIR",
        "CARGO_BUILD_JOBS",
        "CARGO_INCREMENTAL",
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "RUSTFLAGS",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "MEGU_CARGO_SLOTS",
        "MEGU_CARGO_LOCKDIR",
    )
    return {k: os.environ[k] for k in keys if k in os.environ}


# ---------------------------------------------------------------------------
# Subprocess execution with Peak RSS measurement (os.wait4 + /proc tree sampler)
# ---------------------------------------------------------------------------

def _ru_maxrss_to_mb(ru_maxrss: int) -> float:
    # Linux reports ru_maxrss in KiB; macOS/BSD reports bytes.
    if sys.platform == "darwin":
        return ru_maxrss / (1024.0 * 1024.0)
    return ru_maxrss / 1024.0


def _sample_proc_tree_rss_kb(root_pid: int) -> int:
    """Sum VmRSS (in KiB) of root_pid and all its live descendants on Linux."""
    if not Path("/proc").is_dir():
        return 0
    children: dict[int, list[int]] = {}
    rss_kb: dict[int, int] = {}
    try:
        entries = list(os.scandir("/proc"))
    except OSError:
        return 0
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        try:
            text = Path(entry.path, "status").read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        ppid = -1
        rss = 0
        for line in text.splitlines():
            if line.startswith("PPid:"):
                try:
                    ppid = int(line.split()[1])
                except (IndexError, ValueError):
                    pass
            elif line.startswith("VmRSS:"):
                try:
                    rss = int(line.split()[1])
                except (IndexError, ValueError):
                    pass
        if ppid >= 0:
            children.setdefault(ppid, []).append(pid)
        rss_kb[pid] = rss

    total = 0
    stack = [root_pid]
    seen: set[int] = set()
    while stack:
        cur = stack.pop()
        if cur in seen:
            continue
        seen.add(cur)
        total += rss_kb.get(cur, 0)
        stack.extend(children.get(cur, ()))
    return total


def run_with_rss(
    command: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    log_path: Path,
    sample_interval_s: float = 0.05,
) -> tuple[int, float, dict]:
    """Execute a command, streaming output to log_path, measuring wall time and peak RSS."""
    log_path.parent.mkdir(parents=True, exist_ok=True)
    peak_tree_kb = 0
    stop_event = threading.Event()

    started = time.perf_counter()
    with open(log_path, "wb") as out:
        proc = subprocess.Popen(
            command,
            cwd=cwd,
            env=env,
            stdout=out,
            stderr=subprocess.STDOUT,
        )

        def _sampler() -> None:
            nonlocal peak_tree_kb
            while not stop_event.is_set():
                kb = _sample_proc_tree_rss_kb(proc.pid)
                if kb > peak_tree_kb:
                    peak_tree_kb = kb
                stop_event.wait(sample_interval_s)

        sampler_thread = threading.Thread(target=_sampler, daemon=True)
        if sys.platform.startswith("linux"):
            sampler_thread.start()

        ru_maxrss_mb = 0.0
        try:
            _, status, rusage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
            ru_maxrss_mb = _ru_maxrss_to_mb(rusage.ru_maxrss)
        except BaseException:
            with contextlib.suppress(OSError):
                proc.kill()
            with contextlib.suppress(OSError):
                proc.wait()
            raise
        finally:
            stop_event.set()
            if sampler_thread.is_alive():
                sampler_thread.join(timeout=1.0)

    elapsed = time.perf_counter() - started
    tree_mb = peak_tree_kb / 1024.0
    peak_mb = max(ru_maxrss_mb, tree_mb)
    rss = {
        "peak_rss_mb": round(peak_mb, 2),
        "ru_maxrss_mb": round(ru_maxrss_mb, 2),
        "peak_tree_rss_mb": round(tree_mb, 2),
    }
    return int(proc.returncode or 0), round(elapsed, 3), rss


# ---------------------------------------------------------------------------
# Cargo runner respecting cargo_memsafe.sh and TMPDIR=/data/tmp
# ---------------------------------------------------------------------------

def resolve_cargo_launcher(root: Path, cargo_arg: str | None, use_memsafe: bool) -> list[str]:
    if cargo_arg:
        return [cargo_arg]
    memsafe = root / "tools" / "cargo_memsafe.sh"
    if use_memsafe and memsafe.is_file():
        return ["bash", str(memsafe)]
    return ["cargo"]


class Builder:
    """Runs cargo builds in an isolated marker-guarded target dir with RSS + timings."""

    def __init__(
        self,
        root: Path,
        launcher: list[str],
        target_dir: Path,
        jobs: int,
        log_dir: Path,
        tmpdir: Path,
    ) -> None:
        self.root = root
        self.launcher = launcher
        self.target_dir = target_dir.resolve()
        self.jobs = jobs
        self.log_dir = log_dir
        self.tmpdir = tmpdir
        self.count = 0

    def command(self, profile: str, manifest_path: Path) -> list[str]:
        cmd = [
            *self.launcher,
            "build",
            "--locked",
            "--manifest-path",
            str(manifest_path),
            "--profile",
            profile,
            "--timings",
            "--target-dir",
            str(self.target_dir),
            "--jobs",
            str(self.jobs),
            "--color",
            "never",
        ]
        return cmd

    def env(self) -> dict[str, str]:
        env = dict(os.environ)
        env["TMPDIR"] = str(self.tmpdir)
        env.pop("APPIMAGE", None)
        env["CARGO_TARGET_DIR"] = str(self.target_dir)
        env.pop("CARGO_BUILD_TARGET_DIR", None)
        env["CARGO_BUILD_JOBS"] = str(self.jobs)
        env["CARGO_TERM_PROGRESS_WHEN"] = "never"
        return env

    def timing_pages(self) -> set[str]:
        folder = self.target_dir / "cargo-timings"
        return {p.name for p in folder.glob("cargo-timing-*.html")} if folder.is_dir() else set()

    def build(self, profile: str, manifest_path: Path, label: str) -> dict:
        self.count += 1
        self.tmpdir.mkdir(parents=True, exist_ok=True)
        log = self.log_dir / f"{time.strftime('%Y%m%dT%H%M%S')}-{self.count:02d}-{label}.log"
        before = self.timing_pages()
        code, seconds, rss = run_with_rss(
            self.command(profile, manifest_path),
            cwd=self.root,
            env=self.env(),
            log_path=log,
        )
        units = None
        pages = sorted(self.timing_pages() - before)
        if pages:
            html = (self.target_dir / "cargo-timings" / pages[-1]).read_text(
                encoding="utf-8", errors="replace"
            )
            units = parse_timings(html)
        return {
            "ok": code == 0,
            "code": code,
            "seconds": seconds,
            **rss,
            "log": str(log),
            "units": units,
            "timings": summarize_timings(units),
        }

    def fetch(self, manifest_path: Path) -> None:
        self.tmpdir.mkdir(parents=True, exist_ok=True)
        done = subprocess.run(
            [*self.launcher, "fetch", "--locked", "--manifest-path", str(manifest_path)],
            cwd=self.root,
            env=self.env(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        if done.returncode != 0:
            raise BuildTimesError(
                f"cargo fetch --locked failed for {manifest_path}:\n"
                + (done.stderr or done.stdout)[-2000:]
            )


def tail(path: str | Path, lines: int = 25) -> str:
    try:
        return "\n".join(
            Path(path).read_text(encoding="utf-8", errors="replace").splitlines()[-lines:]
        )
    except OSError:
        return ""


# ---------------------------------------------------------------------------
# Isolated marker-guarded target folder
# ---------------------------------------------------------------------------

def prepare_target(target_dir: Path, wipe: bool) -> Path:
    """Create or wipe target_dir ONLY if it is empty or owned by this tool (MARKER)."""
    target_dir = Path(target_dir).resolve()
    marker = target_dir / MARKER
    if target_dir.exists() and not marker.exists():
        if any(target_dir.iterdir()):
            raise BuildTimesError(
                f"{target_dir} exists and was not created by build_times.py "
                f"(missing {MARKER}); pass another --target-dir"
            )
    elif wipe and target_dir.exists():
        def _writable(func, path, _info):
            os.chmod(path, stat.S_IWRITE)
            func(path)

        shutil.rmtree(target_dir, onerror=_writable)
    target_dir.mkdir(parents=True, exist_ok=True)
    marker.write_text(
        "Cargo target folder owned by tools/build_times.py; emptied before cold builds.\n",
        encoding="utf-8",
    )
    return target_dir


# ---------------------------------------------------------------------------
# Reversible source-file probe
# ---------------------------------------------------------------------------

def line_ending(data: bytes) -> bytes:
    return b"\r\n" if b"\r\n" in data else b"\n"


def apply_edit(data: bytes, mode: str, token: str) -> bytes:
    if mode == "touch":
        return data
    end = line_ending(data)
    comment = b"// megu-build-times probe " + token.encode("ascii") + end
    if mode == "append":
        return data + (b"" if data.endswith(b"\n") or not data else end) + comment
    if mode == "top":
        return comment + data
    if mode != "middle":
        raise BuildTimesError(f"unknown edit mode {mode!r} (expected one of {', '.join(EDIT_MODES)})")
    lines = data.splitlines(keepends=True)
    middle = len(lines) // 2
    spots = [
        i
        for i in range(1, len(lines))
        if lines[i - 1].strip() == b"" and ITEM_START.match(lines[i])
    ]
    if not spots:
        return comment + data
    at = min(spots, key=lambda i: abs(i - middle))
    return b"".join(lines[:at]) + comment + b"".join(lines[at:])


def ours(current: bytes | None, *versions: bytes) -> bool:
    return current is not None and any(v.startswith(current) for v in versions)


def changed_line(original: bytes, edited: bytes) -> int | None:
    if original == edited:
        return None
    before, after = original.splitlines(), edited.splitlines()
    return next((n + 1 for n, (a, b) in enumerate(zip(before, after)) if a != b), len(before) + 1)


def pending_note(work_dir: Path) -> Path:
    return work_dir / "pending-edit.json"


class Probe:
    """Reversibly inserts a comment line and restores exact bytes + mtime."""

    def __init__(self, path: Path, work_dir: Path) -> None:
        self.path = Path(path)
        self.note = pending_note(work_dir)
        self.original: bytes | None = None
        self.edited: bytes | None = None
        self.stat_res: os.stat_result | None = None
        self.line: int | None = None

    def apply(self, mode: str, token: str) -> None:
        self.original = self.path.read_bytes()
        self.stat_res = self.path.stat()
        edited = apply_edit(self.original, mode, token)
        self.line = changed_line(self.original, edited)
        self.note.parent.mkdir(parents=True, exist_ok=True)
        self.note.write_text(
            json.dumps(
                {
                    "path": str(self.path),
                    "mtime_ns": self.stat_res.st_mtime_ns,
                    "atime_ns": self.stat_res.st_atime_ns,
                    "mode": mode,
                    "token": token,
                    "original": base64.b64encode(self.original).decode("ascii"),
                }
            ),
            encoding="utf-8",
        )
        self.edited = edited
        self.path.write_bytes(edited)

    def restore_content(self) -> None:
        if self.edited is not None and self.original is not None:
            self._still_ours(ours(self.path.read_bytes(), self.edited, self.original))
            self.path.write_bytes(self.original)
            self.edited = None

    def restore_times(self) -> None:
        if self.stat_res is not None and self.original is not None:
            self._still_ours(self.path.read_bytes() == self.original)
            os.utime(self.path, ns=(self.stat_res.st_atime_ns, self.stat_res.st_mtime_ns))

    def close(self) -> None:
        if self.stat_res is not None:
            self.restore_content()
            self.restore_times()
            self.note.unlink(missing_ok=True)
            self.stat_res = None

    def _still_ours(self, ours_now: bool) -> None:
        if not ours_now:
            self.edited = None
            self.stat_res = None
            self.note.unlink(missing_ok=True)
            raise BuildTimesError(
                f"{self.path} was modified externally during the run; leaving it untouched"
            )


def recover_pending(work_dir: Path) -> Path | None:
    note = pending_note(work_dir)
    if not note.exists():
        return None
    try:
        saved = json.loads(note.read_text(encoding="utf-8"))
        path = Path(saved["path"])
        original = base64.b64decode(saved["original"])
        edited = apply_edit(original, saved["mode"], saved["token"])
        current = path.read_bytes() if path.is_file() else None
    except (OSError, ValueError, KeyError, BuildTimesError) as exc:
        raise BuildTimesError(
            f"{note} from an interrupted run could not be read ({exc}); inspect git status and remove it"
        ) from exc
    restored = current != original
    if restored:
        if not ours(current, edited, original):
            raise BuildTimesError(
                f"{path} changed after an interrupted run; remove any probe comment and delete {note}"
            )
        path.write_bytes(original)
        os.utime(path, ns=(saved["atime_ns"], saved["mtime_ns"]))
    note.unlink(missing_ok=True)
    return path if restored else None


# ---------------------------------------------------------------------------
# Measurement workflow
# ---------------------------------------------------------------------------

def sample_load(report: dict, label: str, quiet: bool = False) -> dict:
    busy = cpu_busy_percent(0.3)
    for _ in range(QUIET_RETRIES):
        if busy is None or busy <= BUSY_WARNING_PERCENT:
            break
        time.sleep(0.5)
        busy = cpu_busy_percent(0.3)
    load = {"other_processes": other_build_processes(), "cpu_busy_before_pct": busy}
    if load["other_processes"]:
        msg = f"{label}: other build processes running ({', '.join(load['other_processes'])})"
        report["warnings"].append(msg)
        if not quiet:
            print(f"warning: {msg}", file=sys.stderr, flush=True)
    if busy is not None and busy > BUSY_WARNING_PERCENT:
        msg = f"{label}: machine was {busy}% busy before build"
        report["warnings"].append(msg)
        if not quiet:
            print(f"warning: {msg}", file=sys.stderr, flush=True)
    return load


def measurement(result: dict, load: dict) -> dict:
    entry = {
        "ok": result["ok"],
        "seconds": result["seconds"],
        "peak_rss_mb": result["peak_rss_mb"],
        "ru_maxrss_mb": result["ru_maxrss_mb"],
        "peak_tree_rss_mb": result["peak_tree_rss_mb"],
        **load,
    }
    if not result["ok"]:
        entry["error"] = tail(result["log"])
    return entry


def timings_block(result: dict) -> dict | None:
    t = result["timings"]
    return None if t is None else {k: t[k] for k in ("units", "total_s", "top", "critical_path")}


def run_measurements(args: argparse.Namespace) -> int:
    root = args.root.resolve()
    work_dir = Path(args.work_dir).resolve()
    tmpdir = Path(args.tmpdir).resolve()
    profiles = [p.strip() for p in args.profiles.split(",") if p.strip()]
    if not profiles:
        raise BuildTimesError("--profiles is empty")
    if args.repeats < 1:
        raise BuildTimesError("--repeats must be >= 1")

    crates_map = discover_megu_crates(root)
    requested_crates = [c.strip() for c in args.crates.split(",") if c.strip()]
    overrides: dict[str, str] = {}
    for item in args.file or []:
        crate, sep, rel = item.partition("=")
        if not sep or not rel:
            raise BuildTimesError(f"--file {item!r}: expected CRATE=PATH")
        overrides[crate.strip()] = rel.strip()
    targets = resolve_crate_targets(root, crates_map, requested_crates, overrides)

    jobs = args.jobs or int(os.environ.get("CARGO_BUILD_JOBS") or DEFAULT_CARGO_JOBS)
    launcher = resolve_cargo_launcher(root, args.cargo, use_memsafe=not args.no_memsafe)
    base_target = Path(args.target_dir).resolve() if args.target_dir else work_dir
    out_dir = Path(args.out_dir).resolve() if args.out_dir else work_dir / "reports"
    log_dir = work_dir / "logs"

    if args.dry_run:
        plan = {
            "mode": "dry-run",
            "format": REPORT_FORMAT,
            "version": REPORT_VERSION,
            "root": str(root),
            "tmpdir": str(tmpdir),
            "work_dir": str(work_dir),
            "out_dir": str(out_dir),
            "launcher": launcher,
            "jobs": jobs,
            "profiles": profiles,
            "only": args.only,
            "edit": args.edit,
            "repeats": args.repeats,
            "targets": [
                {
                    "crate": t["crate"],
                    "package": t["package"],
                    "manifest": str(t["manifest"].relative_to(root)),
                    "file": str(t["file"].relative_to(root)),
                }
                for t in targets
            ],
            "commands": [
                {
                    "profile": p,
                    "crate": t["crate"],
                    "target_dir": str(base_target / f"target-{p}-{t['crate']}"),
                    "command": Builder(
                        root, launcher, base_target / f"target-{p}-{t['crate']}", jobs, log_dir, tmpdir
                    ).command(p, t["manifest"]),
                }
                for p in profiles
                for t in targets
            ],
            "commit": commit_info(root),
            "machine": machine_info(),
            "toolchain": toolchain_info(root),
        }
        if args.json:
            print(json.dumps(plan, indent=2))
        else:
            print(f"[dry-run] root={root} launcher={' '.join(launcher)} jobs={jobs} tmpdir={tmpdir}")
            for item in plan["commands"]:
                print(f"  {item['profile']}/{item['crate']}: {' '.join(item['command'])}")
        return 0

    recover_pending(work_dir)
    require_clean(root, args.allow_dirty)

    report: dict = {
        "format": REPORT_FORMAT,
        "version": REPORT_VERSION,
        "created": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "label": args.label,
        "commit": commit_info(root),
        "machine": machine_info(),
        "toolchain": toolchain_info(root),
        "launcher": launcher,
        "jobs": {"jobs": jobs, "source": "--jobs" if args.jobs else "cargo_memsafe default"},
        "tmpdir": str(tmpdir),
        "environment": environment_info(),
        "options": {
            "profiles": profiles,
            "only": args.only,
            "crates": [t["crate"] for t in targets],
            "files": {t["crate"]: t["file"].relative_to(root).as_posix() for t in targets},
            "edit": args.edit,
            "repeats": args.repeats,
        },
        "warnings": [],
        "cold": {},
        "noop": {},
        "incremental": {},
    }

    failed = False
    quiet = bool(args.json)
    try:
        for profile in profiles:
            for target_info in targets:
                crate = target_info["crate"]
                manifest = target_info["manifest"]
                probe_file = target_info["file"]
                tdir = base_target / f"target-{profile}-{crate}"
                builder = Builder(root, launcher, tdir, jobs, log_dir, tmpdir)

                if args.only != "incremental" or not (tdir / MARKER).exists():
                    builder.fetch(manifest)

                ok = True
                if args.only != "incremental":
                    prepare_target(tdir, wipe=True)
                    load = sample_load(report, f"cold {profile} {crate}", quiet=quiet)
                    res = builder.build(profile, manifest, f"cold-{profile}-{crate}")
                    entry = measurement(res, load)
                    entry["timings"] = timings_block(res)
                    report["cold"].setdefault(profile, {})[crate] = entry
                    ok = res["ok"]
                    if not quiet:
                        print(
                            f"cold {profile} {crate}: {res['seconds']:.2f}s, "
                            f"peak RSS {res['peak_rss_mb']:.1f} MiB"
                            + ("" if ok else " FAILED"),
                            flush=True,
                        )

                if ok and args.only != "cold":
                    prepare_target(tdir, wipe=False)
                    warm = builder.build(profile, manifest, f"warm-{profile}-{crate}")
                    if not warm["ok"]:
                        report["incremental"].setdefault(profile, {})[crate] = {
                            "ok": False,
                            "error": tail(warm["log"]),
                        }
                        ok = False
                    else:
                        load_noop = sample_load(report, f"noop {profile} {crate}", quiet=quiet)
                        noop = builder.build(profile, manifest, f"noop-{profile}-{crate}")
                        report["noop"].setdefault(profile, {})[crate] = measurement(noop, load_noop)

                        runs = []
                        for _ in range(args.repeats):
                            probe = Probe(probe_file, work_dir)
                            try:
                                probe.apply(args.edit, f"{os.getpid()}-{time.time_ns()}")
                                load_inc = sample_load(
                                    report, f"incremental {profile} {crate}", quiet=quiet
                                )
                                res = builder.build(profile, manifest, f"edit-{profile}-{crate}")
                                probe.restore_content()
                                settle = builder.build(
                                    profile, manifest, f"settle-{profile}-{crate}"
                                )
                                probe.restore_times()
                                if not settle["ok"]:
                                    raise BuildTimesError(
                                        f"{crate}: settle build failed, see {settle['log']}"
                                    )
                            finally:
                                probe.close()
                            run_entry = measurement(res, load_inc)
                            units = res["units"]
                            run_entry["rebuilt_units"] = None if units is None else len(units)
                            run_entry["rebuilt_crates"] = (
                                None if units is None else sorted({u["name"] for u in units})
                            )
                            runs.append(run_entry)
                            if not res["ok"]:
                                break

                        good = [r for r in runs if r["ok"]]
                        inc_entry: dict = {
                            "file": probe_file.relative_to(root).as_posix(),
                            "line": probe.line,
                            "edit": args.edit,
                            "ok": len(good) == len(runs) and bool(runs),
                            "runs": runs,
                        }
                        if good:
                            inc_entry["seconds"] = round(
                                statistics.median(r["seconds"] for r in good), 3
                            )
                            inc_entry["peak_rss_mb"] = round(
                                max(r["peak_rss_mb"] for r in good), 2
                            )
                            inc_entry["rebuilt_units"] = good[-1]["rebuilt_units"]
                            inc_entry["rebuilt_crates"] = good[-1]["rebuilt_crates"]
                        report["incremental"].setdefault(profile, {})[crate] = inc_entry
                        ok = inc_entry["ok"]
                        if not quiet:
                            status = (
                                f"{inc_entry['seconds']:.2f}s, peak RSS "
                                f"{inc_entry['peak_rss_mb']:.1f} MiB, "
                                f"{inc_entry.get('rebuilt_units', '-')} units"
                                if good
                                else "FAILED"
                            )
                            print(f"incremental {profile} {crate}: {status}", flush=True)
                failed = failed or not ok
    finally:
        if not args.no_write:
            write_report(report, out_dir, args.output)

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(render_markdown(report))
    return 1 if failed else 0


# ---------------------------------------------------------------------------
# Report rendering & comparison
# ---------------------------------------------------------------------------

def _fmt_num(val: float | None, digits: int = 2) -> str:
    return "-" if val is None else f"{val:.{digits}f}"


def _table(header: list[str], rows: list[list[object]]) -> list[str]:
    out = [
        "| " + " | ".join(header) + " |",
        "|" + "|".join("---" for _ in header) + "|",
    ]
    out.extend("| " + " | ".join(str(c) for c in row) + " |" for row in rows)
    return out


def render_markdown(report: dict) -> str:
    c = report["commit"]
    m = report["machine"]
    t = report["toolchain"]
    lines = ["# Megu Build Times", ""]
    lines += _table(
        ["Field", "Value"],
        [
            ["Commit", f"`{c['short']}` {c['branch']}" + (" (dirty)" if c.get("dirty") else "")],
            ["Date", report["created"]],
            ["Machine", f"{m['cpu']} ({m['cpu_threads']} threads, {round(m['ram_mb'] / 1024)} GiB RAM)"],
            ["Rust", f"{t['rustc']} / {t['cargo']}"],
            ["Launcher", f"`{' '.join(report['launcher'])}` (jobs={report['jobs']['jobs']})"],
            ["TMPDIR", f"`{report['tmpdir']}`"],
        ],
    )
    if report["warnings"]:
        lines += ["", "Warnings:", ""] + [f"- {w}" for w in report["warnings"]]

    if report["cold"]:
        rows = []
        for prof, crates in report["cold"].items():
            for crate, v in crates.items():
                rows.append([
                    prof,
                    crate,
                    _fmt_num(v["seconds"]) if v["ok"] else "FAILED",
                    _fmt_num(v.get("peak_rss_mb"), 1),
                    (v.get("timings") or {}).get("units", "-"),
                ])
        lines += ["", "## Cold builds", ""] + _table(
            ["Profile", "Crate", "Seconds", "Peak RSS (MiB)", "Units"], rows
        )

    if report["noop"]:
        rows = []
        for prof, crates in report["noop"].items():
            for crate, v in crates.items():
                rows.append([
                    prof,
                    crate,
                    _fmt_num(v["seconds"]) if v["ok"] else "FAILED",
                    _fmt_num(v.get("peak_rss_mb"), 1),
                ])
        lines += ["", "## No-op builds", ""] + _table(
            ["Profile", "Crate", "Seconds", "Peak RSS (MiB)"], rows
        )

    if report["incremental"]:
        rows = []
        for prof, crates in report["incremental"].items():
            for crate, v in crates.items():
                where = f"{v.get('file', '-')}:{v['line']}" if v.get("line") else v.get("file", "-")
                rows.append([
                    prof,
                    crate,
                    f"`{where}`",
                    _fmt_num(v.get("seconds")) if v.get("ok") else "FAILED",
                    _fmt_num(v.get("peak_rss_mb"), 1),
                    v.get("rebuilt_units", "-"),
                ])
        lines += ["", "## Incremental builds", ""] + _table(
            ["Profile", "Crate", "File", "Seconds", "Peak RSS (MiB)", "Units rebuilt"], rows
        )
    return "\n".join(lines)


def write_report(report: dict, out_dir: Path, output: str | None) -> tuple[Path, Path]:
    if output:
        json_path = Path(output)
    else:
        stem = f"{report['created'][:10]}-{report['commit']['short'] or 'nocommit'}"
        if report.get("label"):
            stem += "-" + re.sub(r"[^A-Za-z0-9._-]+", "-", report["label"])
        json_path = out_dir / f"{stem}.json"
        n = 1
        while json_path.exists():
            n += 1
            json_path = out_dir / f"{stem}-{n}.json"
    json_path.parent.mkdir(parents=True, exist_ok=True)
    json_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    md_path = json_path.with_suffix(".md")
    md_path.write_text(render_markdown(report) + "\n", encoding="utf-8")
    return json_path, md_path


def _delta(before: float | None, after: float | None) -> tuple[str, str]:
    if before is None or after is None:
        return "-", "-"
    diff = after - before
    pct = f"{100.0 * diff / before:+.1f}%" if before else "-"
    return f"{diff:+.2f}", pct


def compare_reports(before: dict, after: dict) -> str:
    for r in (before, after):
        if r.get("format") != REPORT_FORMAT:
            raise BuildTimesError(f"not a {REPORT_FORMAT} report")
    lines = ["# Megu Build Times Compared", ""]
    lines += _table(
        ["", "Before", "After"],
        [
            ["Commit", f"`{before['commit']['short']}`", f"`{after['commit']['short']}`"],
            ["Date", before["created"], after["created"]],
            ["Rust", before["toolchain"]["rustc"], after["toolchain"]["rustc"]],
        ],
    )
    for section, title in (("cold", "Cold"), ("noop", "No-op"), ("incremental", "Incremental")):
        rows = []
        profs = list(dict.fromkeys([*before.get(section, {}), *after.get(section, {})]))
        for prof in profs:
            ba = before.get(section, {}).get(prof, {})
            aa = after.get(section, {}).get(prof, {})
            for crate in list(dict.fromkeys([*ba, *aa])):
                ea = ba.get(crate) if isinstance(ba.get(crate), dict) else {}
                eb = aa.get(crate) if isinstance(aa.get(crate), dict) else {}
                sa = ea.get("seconds") if ea.get("ok") else None
                sb = eb.get("seconds") if eb.get("ok") else None
                ra = ea.get("peak_rss_mb") if ea.get("ok") else None
                rb = eb.get("peak_rss_mb") if eb.get("ok") else None
                ds, pct = _delta(sa, sb)
                dr, _ = _delta(ra, rb)
                rows.append([
                    prof,
                    crate,
                    _fmt_num(sa),
                    _fmt_num(sb),
                    ds,
                    pct,
                    _fmt_num(ra, 1),
                    _fmt_num(rb, 1),
                    dr,
                ])
        if rows:
            lines += ["", f"## {title}", ""] + _table(
                [
                    "Profile",
                    "Crate",
                    "Before (s)",
                    "After (s)",
                    "Delta (s)",
                    "Change",
                    "Before RSS (MiB)",
                    "After RSS (MiB)",
                    "Delta RSS (MiB)",
                ],
                rows,
            )
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Self-test (100% isolated under TMPDIR; never touches the real repository)
# ---------------------------------------------------------------------------

def run_self_test(as_json: bool = False) -> int:
    checks: list[dict] = []
    tmpdir_root = Path(os.environ.get("TMPDIR") or DEFAULT_TMPDIR)
    tmpdir_root.mkdir(parents=True, exist_ok=True)

    def _record(name: str, fn) -> None:
        t0 = time.monotonic()
        try:
            detail = fn()
            checks.append(
                {"name": name, "ok": True, "elapsed_s": round(time.monotonic() - t0, 4), "detail": detail}
            )
        except Exception as exc:
            checks.append(
                {"name": name, "ok": False, "elapsed_s": round(time.monotonic() - t0, 4), "error": str(exc)}
            )

    with tempfile.TemporaryDirectory(prefix="megu-build-times-selftest-", dir=str(tmpdir_root)) as td:
        tmp = Path(td)

        def test_timings() -> str:
            sample_units = [
                {"i": 0, "name": "core", "target": "lib", "start": 0.0, "duration": 2.0, "rmeta_time": 1.0, "unlocked_rmeta_units": [1]},
                {"i": 1, "name": "proto", "target": "lib", "start": 1.0, "duration": 3.0, "unblocked_units": [2]},
                {"i": 2, "name": "megu", "target": 'bin "megu"', "start": 4.0, "duration": 5.0},
            ]
            html = f"<script>const UNIT_DATA = {json.dumps(sample_units)};</script>"
            parsed = parse_timings(html)
            assert parsed is not None and len(parsed) == 3
            summary = summarize_timings(parsed)
            assert summary is not None
            assert summary["total_s"] == 9.0
            assert [u["unit"] for u in summary["critical_path"]] == [
                "core (lib)",
                "proto (lib)",
                "megu (bin)",
            ]
            return "3 units, critical path 9.0s"

        def test_probe_and_recovery() -> str:
            src = tmp / "sample.rs"
            original = b"use std::io;\n\npub fn alpha() {}\n\npub fn beta() {}\n"
            src.write_bytes(original)
            old_ns = 1_700_000_000_000_000_000
            os.utime(src, ns=(old_ns, old_ns))
            work = tmp / "work"
            probe = Probe(src, work)
            probe.apply("middle", "tok1")
            assert b"megu-build-times probe tok1" in src.read_bytes()
            assert probe.line is not None and probe.line > 1
            probe.close()
            assert src.read_bytes() == original
            assert src.stat().st_mtime_ns == old_ns
            assert not pending_note(work).exists()

            # Simulate crash recovery (note left behind without close()).
            probe2 = Probe(src, work)
            probe2.apply("top", "tok2")
            assert src.read_bytes().startswith(b"// megu-build-times probe tok2")
            recovered = recover_pending(work)
            assert recovered == src
            assert src.read_bytes() == original
            assert src.stat().st_mtime_ns == old_ns
            return "middle+top probe, mtime restore, and crash recovery ok"

        def test_target_guard() -> str:
            foreign = tmp / "foreign_target"
            foreign.mkdir()
            (foreign / "keep.txt").write_text("user data", encoding="utf-8")
            refused = False
            try:
                prepare_target(foreign, wipe=True)
            except BuildTimesError:
                refused = True
            assert refused, "prepare_target must refuse non-marker directory"
            assert (foreign / "keep.txt").is_file()

            owned = tmp / "owned_target"
            prepare_target(owned, wipe=False)
            (owned / "stale.bin").write_bytes(b"123")
            prepare_target(owned, wipe=True)
            assert not (owned / "stale.bin").exists()
            assert (owned / MARKER).is_file()
            return "marker guard enforced"

        def test_rss_measurement() -> str:
            log = tmp / "rss.log"
            code, secs, rss = run_with_rss(
                [sys.executable, "-c", "buf = bytearray(12 * 1024 * 1024); print(len(buf))"],
                cwd=tmp,
                env=dict(os.environ),
                log_path=log,
            )
            assert code == 0
            assert secs >= 0.0
            assert rss["peak_rss_mb"] >= 8.0, f"expected >= 8 MiB RSS, got {rss}"
            return f"peak_rss_mb={rss['peak_rss_mb']} MiB in {secs}s"

        def test_crate_discovery_and_compare() -> str:
            repo = tmp / "fake_repo"
            (repo / "src").mkdir(parents=True)
            (repo / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
            (repo / "Cargo.toml").write_text(
                '[package]\nname = "megu"\nversion = "0.1.0"\n\n'
                '[dependencies]\nfoo = { path = "foo" }\n',
                encoding="utf-8",
            )
            (repo / "foo" / "src").mkdir(parents=True)
            (repo / "foo" / "src" / "lib.rs").write_text("pub fn x() {}\n", encoding="utf-8")
            (repo / "foo" / "Cargo.toml").write_text(
                '[package]\nname = "megu-foo"\nversion = "0.1.0"\n', encoding="utf-8"
            )
            discovered = discover_megu_crates(repo)
            assert "megu" in discovered and "foo" in discovered and "megu-foo" in discovered
            targets = resolve_crate_targets(repo, discovered, ["megu", "foo"], {})
            assert len(targets) == 2

            base_rep = {
                "format": REPORT_FORMAT,
                "version": REPORT_VERSION,
                "created": "2026-12-08T00:00:00Z",
                "commit": {"short": "aaa111111", "branch": "main", "dirty": False},
                "toolchain": {"rustc": "rustc 1.85.0", "cargo": "cargo 1.85.0"},
                "cold": {"dev": {"megu": {"ok": True, "seconds": 10.0, "peak_rss_mb": 1200.0}}},
                "noop": {},
                "incremental": {},
            }
            after_rep = json.loads(json.dumps(base_rep))
            after_rep["commit"]["short"] = "bbb222222"
            after_rep["cold"]["dev"]["megu"]["seconds"] = 8.5
            after_rep["cold"]["dev"]["megu"]["peak_rss_mb"] = 1100.0
            md = compare_reports(base_rep, after_rep)
            assert "-1.50" in md and "-100.00" in md
            return "discovery + report compare ok"

        _record("parse_timings_and_critical_path", test_timings)
        _record("probe_edit_restore_and_recovery", test_probe_and_recovery)
        _record("target_dir_marker_guard", test_target_guard)
        _record("subprocess_peak_rss", test_rss_measurement)
        _record("crate_discovery_and_compare", test_crate_discovery_and_compare)

    all_ok = all(c["ok"] for c in checks)
    payload = {"tool": "build_times.py", "self_test": True, "ok": all_ok, "checks": checks}
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        for c in checks:
            status = "PASS" if c["ok"] else "FAIL"
            extra = c.get("detail") or c.get("error") or ""
            print(f"[{status}] {c['name']}: {extra}")
        print(f"build_times.py --self-test: {'PASS' if all_ok else 'FAIL'} ({len(checks)} checks)")
    return 0 if all_ok else 1


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def _add_run_args(p: argparse.ArgumentParser) -> None:
    p.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="Repository root")
    p.add_argument(
        "--profiles",
        default=",".join(DEFAULT_PROFILES),
        help="Comma-separated cargo profiles (default: dev)",
    )
    p.add_argument(
        "--only",
        choices=("cold", "incremental"),
        help="Run only cold or only incremental builds",
    )
    p.add_argument(
        "--crates",
        default="megu",
        help="Comma-separated crate dirs/names to measure (default: megu)",
    )
    p.add_argument(
        "--file",
        action="append",
        metavar="CRATE=PATH",
        help="Override probe file for a crate (relative to repo root)",
    )
    p.add_argument("--edit", choices=EDIT_MODES, default="middle", help="Probe edit placement")
    p.add_argument("--repeats", type=int, default=1, help="Incremental runs per crate (median)")
    p.add_argument(
        "--jobs",
        type=int,
        help=f"Cargo --jobs (default: CARGO_BUILD_JOBS or {DEFAULT_CARGO_JOBS})",
    )
    p.add_argument("--allow-dirty", action="store_true", help="Allow uncommitted changes")
    p.add_argument("--target-dir", help="Base target dir (default: <work-dir>)")
    p.add_argument("--work-dir", default=str(DEFAULT_WORK), help="Tool scratch/state dir")
    p.add_argument("--tmpdir", default=os.environ.get("TMPDIR") or DEFAULT_TMPDIR, help="TMPDIR for cargo")
    p.add_argument("--out-dir", help="Directory for JSON + Markdown reports")
    p.add_argument("--output", help="Explicit JSON report output path")
    p.add_argument("--label", help="Optional label appended to report filename")
    p.add_argument("--cargo", help="Explicit cargo binary (bypasses cargo_memsafe.sh)")
    p.add_argument(
        "--no-memsafe",
        action="store_true",
        help="Invoke cargo directly instead of tools/cargo_memsafe.sh",
    )
    p.add_argument("--no-write", action="store_true", help="Do not write report files to disk")
    p.add_argument("--dry-run", action="store_true", help="Print plan without running cargo or touching files")
    p.add_argument("--json", action="store_true", help="Emit JSON to stdout")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--self-test", action="store_true", help="Run isolated self-tests and exit")
    parser.add_argument("--dry-run", action="store_true", help="Shorthand for `run --dry-run`")
    parser.add_argument("--json", action="store_true", help="Emit JSON output")
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="Repository root")

    sub = parser.add_subparsers(dest="command")
    r = sub.add_parser("run", help="Measure build times and peak RSS")
    _add_run_args(r)

    c = sub.add_parser("compare", help="Compare two JSON reports")
    c.add_argument("before", type=Path)
    c.add_argument("after", type=Path)
    c.add_argument("--output", type=Path)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    for sig_name in ("SIGTERM", "SIGINT"):
        if hasattr(signal, sig_name):
            with contextlib.suppress(ValueError):
                signal.signal(getattr(signal, sig_name), lambda *_: sys.exit(1))

    try:
        if args.self_test:
            return run_self_test(as_json=args.json)
        if args.command == "compare":
            before = json.loads(args.before.read_text(encoding="utf-8"))
            after = json.loads(args.after.read_text(encoding="utf-8"))
            text = compare_reports(before, after)
            print(text)
            if args.output:
                args.output.write_text(text + "\n", encoding="utf-8")
            return 0
        if args.command == "run":
            return run_measurements(args)
        if args.dry_run:
            # Re-parse as `run --dry-run` preserving top-level flags.
            forwarded = ["run", "--dry-run", "--root", str(args.root)]
            if args.json:
                forwarded.append("--json")
            return run_measurements(parser.parse_args(forwarded))
        parser.print_help()
        return 2
    except BuildTimesError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
