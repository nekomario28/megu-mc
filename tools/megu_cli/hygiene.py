"""Megu Hygiene (Read-Only Inventory & Safety Audit): tools/ manifest + /data/tmp/megu-* age/content audit.

Strictly read-only by design:
- Classifies all scripts in tools/ into tools/tool_manifest.json without deleting anything.
- Inspects /data/tmp/megu-* age, size, prefix, sample contents, and active/protected status
  (e.g. active CARGO_TARGET_DIR or fresh <24h artifacts) without deleting anything.
- Compact stdout strictly <= 25 lines, ANSI-free, with delta vs previous run and top findings.
"""
from __future__ import annotations

import json
import os
import re
import time
from collections import Counter, defaultdict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .cargo_ops import cargo_env
from .index import ROOT
from .ledger import BASELINES_DIR, RUNS_DIR

MANIFEST_PATH = ROOT / "tools" / "tool_manifest.json"
HYGIENE_LATEST_PATH = BASELINES_DIR / "hygiene_latest.json"
TMP_ROOT = Path("/data/tmp")

PROTECTED_EXACT_NAMES = {
    "megu-gui-parity-report.json",
    "megu-render-parity-report.json",
    "megu-mod-parity-report.json",
    "megu-patch-stash.json",
}


def classify_tool_script(rel: str) -> str:
    low = rel.lower()
    if rel == "tools/megu" or low.startswith("tools/megu_cli/"):
        return "core_cli"
    if low.startswith("tools/gui_parity/") or low.startswith("tools/render_parity/"):
        return "parity_engine"
    if low.startswith("tools/archive/"):
        return "archive_legacy"
    if any(k in low for k in ("oracle", "facts", "vanilla_ref", "vanilla_data", "extract", "manifest")):
        return "extractor_oracle"
    if any(k in low for k in ("audit", "xray", "ratchet", "guard", "layers", "preflight", "gate", "check", "verify")):
        return "audit_gate"
    if any(k in low for k in ("bench", "perf", "compare", "profile", "soak")):
        return "bench_perf"
    if any(k in low for k in ("release", "export", "install", "docker", "build_", "package", "bundle")):
        return "release_ops"
    return "utility_other"


def _collect_reference_corpus() -> str:
    """Collect text of key callers (CI, tests, tools/megu_cli, docs, Cargo) to spot unreferenced scripts."""
    chunks: list[str] = []
    scan_roots = [
        ROOT / ".github",
        ROOT / "tools" / "megu_cli",
        ROOT / "tools" / "gui_parity",
        ROOT / "tools" / "render_parity",
        ROOT / "tests",
        ROOT / "specs",
        ROOT / "docs",
    ]
    for sr in scan_roots:
        if not sr.exists():
            continue
        for p in sr.rglob("*"):
            if p.is_file() and p.suffix in (".py", ".sh", ".yml", ".yaml", ".md", ".json", ".toml"):
                try:
                    if p.stat().st_size <= 512_000:
                        chunks.append(p.read_text(encoding="utf-8", errors="replace"))
                except OSError:
                    continue
    for top in ("tools/run_fast_gates.py", "tools/dev_check.py", "AGENTS.md", "README.md"):
        tp = ROOT / top
        if tp.is_file():
            try:
                chunks.append(tp.read_text(encoding="utf-8", errors="replace"))
            except OSError:
                continue
    return "\n".join(chunks)


def build_tools_inventory() -> dict[str, Any]:
    tools_dir = ROOT / "tools"
    corpus = _collect_reference_corpus()
    entries: list[dict[str, Any]] = []
    cat_counts: Counter[str] = Counter()
    unreferenced: list[dict[str, Any]] = []

    for p in sorted(tools_dir.rglob("*")):
        if not p.is_file():
            continue
        if "__pycache__" in p.parts or "target" in p.parts:
            continue
        if p.suffix not in (".py", ".sh") and p.name != "megu":
            continue
        rel = str(p.relative_to(ROOT))
        cat = classify_tool_script(rel)
        cat_counts[cat] += 1
        try:
            st = p.stat()
            size_b = st.st_size
            lines_n = len(p.read_text(encoding="utf-8", errors="replace").splitlines())
        except OSError:
            size_b, lines_n = 0, 0
        # Reference check (core_cli / parity_engine are always active)
        referenced = cat in ("core_cli", "parity_engine") or (p.name in corpus)
        item = {
            "path": rel,
            "category": cat,
            "lines": lines_n,
            "bytes": size_b,
            "referenced": referenced,
        }
        entries.append(item)
        if not referenced and cat != "archive_legacy":
            unreferenced.append(item)

    unreferenced.sort(key=lambda x: -x["lines"])
    return {
        "schema": "megu-tool-manifest/1",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "total_scripts": len(entries),
        "by_category": dict(sorted(cat_counts.items())),
        "unreferenced_count": len(unreferenced),
        "top_unreferenced": unreferenced[:15],
        "entries": entries,
    }


def _bounded_dir_stats(path: Path, max_files: int = 400) -> tuple[int, int, list[str]]:
    """Bounded read-only size + sample file scan so giant cargo target dirs stay <50ms."""
    if path.is_file():
        try:
            return path.stat().st_size, 1, [path.name]
        except OSError:
            return 0, 1, [path.name]
    total_b = 0
    count = 0
    samples: list[str] = []
    try:
        for root, dirs, files in os.walk(path):
            if count >= max_files:
                break
            for fn in files:
                count += 1
                fp = Path(root) / fn
                if len(samples) < 3:
                    samples.append(str(fp.relative_to(path)))
                try:
                    total_b += fp.lstat().st_size
                except OSError:
                    pass
                if count >= max_files:
                    break
            if not samples and dirs:
                samples.extend(f"{d}/" for d in dirs[:3])
    except OSError:
        pass
    return total_b, count, samples


def _prefix_group(name: str) -> str:
    # Normalize random temp suffixes e.g. megu-test-abc123 -> megu-test-*
    m = re.match(r"^(megu-[a-zA-Z0-9]+(?:-[a-zA-Z]+)?)[-_0-9a-fA-F.]*$", name)
    if m:
        return m.group(1)
    return name[:20]


def audit_data_tmp_readonly(tmp_root: Path = TMP_ROOT) -> dict[str, Any]:
    """Strictly read-only audit of /data/tmp/megu-* age, size, protection, and contents."""
    now = time.time()
    env = cargo_env()
    active_target = Path(env.get("CARGO_TARGET_DIR", "")).resolve() if env.get("CARGO_TARGET_DIR") else None

    if not tmp_root.exists():
        return {
            "exists": False,
            "total": 0,
            "protected": 0,
            "age_buckets": {"lt_24h": 0, "d1_to_7": 0, "gt_7d": 0},
            "groups": [],
            "protected_paths": [],
            "stale_samples": [],
        }

    age_buckets = {"lt_24h": 0, "d1_to_7": 0, "gt_7d": 0}
    group_map: dict[str, dict[str, Any]] = defaultdict(
        lambda: {"count": 0, "protected": 0, "bytes_sampled": 0, "oldest_age_h": 0.0, "newest_age_h": 1e9, "samples": []}
    )
    protected_paths: list[dict[str, Any]] = []
    stale_samples: list[dict[str, Any]] = []
    total = 0
    protected_cnt = 0

    for entry in sorted(tmp_root.glob("megu-*")):
        total += 1
        try:
            st = entry.lstat()
            age_h = max(0.0, (now - st.st_mtime) / 3600.0)
        except OSError:
            age_h = 0.0

        if age_h < 24.0:
            age_buckets["lt_24h"] += 1
        elif age_h <= 168.0:
            age_buckets["d1_to_7"] += 1
        else:
            age_buckets["gt_7d"] += 1

        is_target = False
        try:
            resolved = entry.resolve()
            if active_target and (resolved == active_target or active_target.is_relative_to(resolved)):
                is_target = True
        except OSError:
            pass

        reasons: list[str] = []
        if is_target:
            reasons.append("active_CARGO_TARGET_DIR")
        if entry.name in PROTECTED_EXACT_NAMES:
            reasons.append("active_megu_state_file")
        if age_h < 24.0:
            reasons.append("recent_<24h")
        if "target" in entry.name.lower():
            reasons.append("cargo_target_cache_name")

        is_protected = len(reasons) > 0
        if is_protected:
            protected_cnt += 1

        grp = _prefix_group(entry.name)
        g = group_map[grp]
        g["count"] += 1
        if is_protected:
            g["protected"] += 1
        g["oldest_age_h"] = max(g["oldest_age_h"], round(age_h, 1))
        g["newest_age_h"] = min(g["newest_age_h"], round(age_h, 1))

        # Bounded content sampling for protected items and first 2 items per group
        if is_protected or len(g["samples"]) < 2:
            sz, fcnt, fnames = _bounded_dir_stats(entry, max_files=120)
            g["bytes_sampled"] += sz
            if len(g["samples"]) < 3:
                g["samples"].append({"name": entry.name, "age_h": round(age_h, 1), "files": fcnt, "contents": fnames})
            if is_protected and len(protected_paths) < 12:
                protected_paths.append({"path": str(entry), "age_h": round(age_h, 1), "reasons": reasons, "contents": fnames})
            elif not is_protected and len(stale_samples) < 12:
                stale_samples.append({"path": str(entry), "age_h": round(age_h, 1), "group": grp, "files": fcnt, "contents": fnames})

    groups_sorted = [
        {"group": k, **v} for k, v in sorted(group_map.items(), key=lambda kv: (-kv[1]["count"], kv[0]))
    ]
    stale_samples.sort(key=lambda x: -x["age_h"])
    return {
        "exists": True,
        "tmp_root": str(tmp_root),
        "total": total,
        "protected": protected_cnt,
        "unprotected_candidates": total - protected_cnt,
        "age_buckets": age_buckets,
        "groups": groups_sorted,
        "protected_paths": protected_paths,
        "stale_samples": stale_samples,
    }


def format_hygiene_compact(
    inv: dict[str, Any],
    tmp_audit: dict[str, Any],
    prev: dict[str, Any] | None,
    *,
    artifact_rel: str | None = None,
    manifest_written: bool = False,
) -> list[str]:
    """Strictly <=25 lines, ANSI-free, read-only audit + delta + top findings with file:line."""
    if prev and isinstance(prev.get("tools"), dict) and isinstance(prev.get("tmp"), dict):
        dt = int(inv["total_scripts"]) - int(prev["tools"].get("total_scripts", 0))
        du = int(inv["unreferenced_count"]) - int(prev["tools"].get("unreferenced_count", 0))
        dk = int(tmp_audit["total"]) - int(prev["tmp"].get("total", 0))
        d_str = f"Δtools={dt:+d} Δunref={du:+d} Δtmp={dk:+d}"
    else:
        d_str = "Δ=baseline(first)"

    ab = tmp_audit["age_buckets"]
    lines = [
        f"MEGU HYGIENE [READ-ONLY, 0 DELETED] | tools={inv['total_scripts']} (unref={inv['unreferenced_count']}) | tmp={tmp_audit['total']} (prot={tmp_audit['protected']} cand={tmp_audit.get('unprotected_candidates', 0)}) | {d_str}",
        f"artifact: {artifact_rel or 'n/a'} | manifest={'WRITTEN tools/tool_manifest.json' if manifest_written else 'dry-run (pass --write-manifest)'}",
        "TOOLS CATEGORIES: " + " ".join(f"{k}={v}" for k, v in inv["by_category"].items()),
        f"/data/tmp/megu-* AGE: <24h={ab['lt_24h']}  1-7d={ab['d1_to_7']}  >7d={ab['gt_7d']}  (NO FILES DELETED)",
        "TMP GROUPS (top 6):",
    ]
    for g in tmp_audit.get("groups", [])[:6]:
        samp = g["samples"][0]["contents"][:2] if g.get("samples") else []
        lines.append(
            f"  {g['group']:<22s} n={g['count']:<4d} prot={g['protected']:<3d} age={g['newest_age_h']:.0f}h..{g['oldest_age_h']:.0f}h sample={samp}"
        )

    lines.append("PROTECTED / TOP FINDINGS (file:line):")
    for pp in tmp_audit.get("protected_paths", [])[:3]:
        lines.append(f"  [KEEP]  {pp['path']}:1 ({','.join(pp['reasons'])})")
    budget = max(0, 25 - len(lines))
    for it in inv.get("top_unreferenced", [])[:budget]:
        lines.append(f"  [UNREF] {it['path']}:1 ({it['category']}, {it['lines']}L)")
    return lines[:25]


def run_hygiene_cli(args: Any) -> int:
    write_manifest = bool(getattr(args, "write_manifest", False))
    as_json = bool(getattr(args, "json", False))

    prev: dict[str, Any] | None = None
    if HYGIENE_LATEST_PATH.exists():
        try:
            prev = json.loads(HYGIENE_LATEST_PATH.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            prev = None

    inv = build_tools_inventory()
    tmp_audit = audit_data_tmp_readonly()

    if write_manifest:
        MANIFEST_PATH.write_text(json.dumps(inv, indent=2), encoding="utf-8")

    RUNS_DIR.mkdir(parents=True, exist_ok=True)
    BASELINES_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_file = RUNS_DIR / f"hygiene-{stamp}.json"
    record = {
        "schema": "megu-hygiene/1",
        "generated_at": inv["generated_at"],
        "read_only": True,
        "tools": {k: v for k, v in inv.items() if k != "entries"},
        "tmp": tmp_audit,
    }
    run_file.write_text(json.dumps(record, indent=2), encoding="utf-8")
    HYGIENE_LATEST_PATH.write_text(json.dumps(record, indent=2), encoding="utf-8")

    if as_json:
        print(json.dumps(record, indent=2))
    else:
        rel_art = str(run_file.relative_to(ROOT))
        for line in format_hygiene_compact(inv, tmp_audit, prev, artifact_rel=rel_art, manifest_written=write_manifest):
            print(line)
    return 0
