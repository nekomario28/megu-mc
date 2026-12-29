"""Compiler-grade audit, OnceLock/WorldTx diagnostics, and machine-applicable rustc fixer."""
from __future__ import annotations

import json
import os
import re
import shlex
import subprocess
from collections import defaultdict
from pathlib import Path
from typing import Any

from .gate import WORLD_TX_ALLOWED_FILES, audit_world_tx
from .index import ROOT, compute_extract_plan, load_or_update_index


def classify_oncelock(rel: str, item: dict[str, Any]) -> str:
    sig = item["sig"]
    if any(k in sig for k in ("StoresRoot", "WorldStore", "RuntimeStore", "SideStore", "SessionStore", "DomainStores", "BlockEntityStore", "EquineStores", "RaidStores", "VillagerStores", "DerivedChunkCaches", "AnvilImportStore", "DatapackReloadStore", "ServerAdminStore", "ServerDiagnosticsStore", "MapChunkCacheShards", "BandStore", "SectionStore", "PublishedEmittersStore", "PortalStates", "QuiescentRandomTickCache")):
        return "domain-root"
    if any(k in sig for k in ("Atomic", "Cache", "CACHE", "FALLBACK")):
        return "cache/atomic"
    return "leaf-mutex"


def audit_oncelocks(idx: dict[str, Any]) -> tuple[int, list[str]]:
    by_cat: dict[str, list[tuple[str, dict[str, Any]]]] = defaultdict(list)
    for rel, meta in sorted(idx["files"].items()):
        if not rel.startswith("src/") or meta["is_test_file"]:
            continue
        for o in meta.get("mut_oncelocks", []):
            by_cat[classify_oncelock(rel, o)].append((rel, o))

    total = sum(len(v) for v in by_cat.values())
    lines = [
        f"=== ONCELOCK AUDIT (non-test src/): total={total} "
        f"[domain-root={len(by_cat['domain-root'])}, leaf-mutex={len(by_cat['leaf-mutex'])}, cache/atomic={len(by_cat['cache/atomic'])}] ==="
    ]
    for cat in ("leaf-mutex", "cache/atomic", "domain-root"):
        lines.append(f"  -- {cat} ({len(by_cat[cat])}) --")
        for rel, o in by_cat[cat]:
            lines.append(f"    {rel}:{o['line']}  {o['name']}  | {o['sig'][:90]}")
    return 0, lines


def run_rustc_machine_fix(cargo_cmd: str, apply: bool = False) -> tuple[int, list[str]]:
    """Run a cargo check/build command with --message-format=json and apply MachineApplicable fixes."""
    parts = shlex.split(cargo_cmd)
    if "--message-format=json" not in parts:
        parts.append("--message-format=json")
    env = os.environ.copy()
    env.setdefault("TMPDIR", "/data/tmp")
    env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
    proc = subprocess.run(parts, cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

    # Collect non-overlapping byte-span replacements per file
    edits_by_file: dict[str, list[tuple[int, int, str, str]]] = defaultdict(list)
    for line in proc.stdout.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except Exception:
            continue
        if obj.get("reason") != "compiler-message":
            continue
        msg = obj["message"]
        for child in msg.get("children", []):
            for sp in child.get("spans", []):
                if sp.get("suggestion_applicability") == "MachineApplicable" and sp.get("suggested_replacement") is not None:
                    edits_by_file[sp["file_name"]].append(
                        (sp["byte_start"], sp["byte_end"], sp["suggested_replacement"], msg.get("message", ""))
                    )

    lines = [f"rustc-fix: cargo rc={proc.returncode}, candidate files={len(edits_by_file)} (apply={apply})"]
    total_applied = 0
    for fpath, raw_edits in sorted(edits_by_file.items()):
        # Deduplicate & sort descending by byte_start, skip overlaps
        uniq = sorted(set(raw_edits), key=lambda e: (e[0], e[1]), reverse=True)
        chosen: list[tuple[int, int, str, str]] = []
        last_start = 1 << 60
        for s, e, rep, reason in uniq:
            if e <= last_start:
                chosen.append((s, e, rep, reason))
                last_start = s
        lines.append(f"  {fpath}: {len(chosen)} edit(s)")
        if apply and chosen:
            full = ROOT / fpath
            raw_bytes = full.read_bytes()
            for s, e, rep, _ in chosen:
                raw_bytes = raw_bytes[:s] + rep.encode("utf-8") + raw_bytes[e:]
            full.write_bytes(raw_bytes)
            total_applied += len(chosen)
    if apply:
        lines.append(f"rustc-fix: applied {total_applied} machine-applicable edit(s)")
    return 0, lines


def run_prep_extract(src_rel: str, dst_rel: str, strip_world_guard: bool = False) -> tuple[int, list[str]]:
    """Copy a root src/ module to a library crate target, promoting pub(crate)->pub and stripping dead-code #[cfg(test)] forks."""
    src = ROOT / src_rel
    dst = ROOT / dst_rel
    if not src.exists():
        return 1, [f"prep-extract: missing source {src_rel}"]
    lines = src.read_text(encoding="utf-8").splitlines(keepends=True)

    # Identify all #[cfg(test)] mod ... { ... } spans via brace depth so mid-file test mods stay intact
    # while production items both before and after them get pub-promoted and dead-code #[cfg(test)] stripped.
    in_test_mod = [False] * len(lines)
    i = 0
    while i < len(lines):
        if lines[i].strip() == "#[cfg(test)]":
            j = i + 1
            while j < len(lines) and (lines[j].strip() == "" or lines[j].strip().startswith("#[") or lines[j].strip().startswith("///")):
                j += 1
            if j < len(lines) and re.match(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z0-9_]+\s*\{", lines[j].strip()):
                depth = 0
                k = j
                while k < len(lines):
                    # Strip line comments for brace counting
                    code = lines[k].split("//", 1)[0]
                    depth += code.count("{") - code.count("}")
                    in_test_mod[k] = True
                    if depth <= 0 and k >= j:
                        break
                    k += 1
                for m in range(i, j):
                    in_test_mod[m] = True
                i = k + 1
                continue
        i += 1

    out: list[str] = []
    pub_promoted = 0
    cfg_forks_removed = 0
    wg_removed = 0
    for idx, line in enumerate(lines):
        if not in_test_mod[idx] and line.strip() == "#[cfg(test)]":
            cfg_forks_removed += 1
            continue
        if not in_test_mod[idx] and "pub(crate)" in line:
            pub_promoted += line.count("pub(crate)")
            line = line.replace("pub(crate)", "pub")
        if strip_world_guard and in_test_mod[idx] and re.match(r"^\s*let\s+_guard\s*=\s*(?:crate::(?:test_support::)?)?(?:world_guard|global_world_test_guard)\(\);\s*$", line):
            wg_removed += 1
            continue
        out.append(line)

    text = "".join(out)
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_text(text, encoding="utf-8")
    crate_refs = sorted(set(re.findall(r"crate::([A-Za-z0-9_:]+)", text)))
    super_refs = sorted(set(re.findall(r"super::([A-Za-z0-9_*]+)", text)))
    return 0, [
        f"prep-extract: {src_rel} -> {dst_rel} ({len(out)}L, pub_promoted={pub_promoted}, cfg_forks_stripped={cfg_forks_removed}, world_guard_stripped={wg_removed})",
        f"  remaining crate:: ({len(crate_refs)}): {crate_refs[:20]}",
        f"  remaining super:: ({len(super_refs)}): {super_refs[:15]}",
    ]


def run_refactor(args: Any) -> int:
    idx, _ = load_or_update_index()
    op = args.op
    if op == "audit-world-writes":
        ok, lines, _ = audit_world_tx(idx)
        for l in lines:
            print(l)
        print(f"  allowed funnel files: {sorted(WORLD_TX_ALLOWED_FILES)}")
        return 0 if (ok or not args.strict) else 1
    if op == "audit-oncelocks":
        rc, lines = audit_oncelocks(idx)
        for l in lines:
            print(l)
        return rc
    if op == "check-extract":
        for l in compute_extract_plan(idx, target=args.path, top_n=15):
            print(l)
        return 0
    if op == "prep-extract":
        if not args.path or not args.dst:
            print("prep-extract requires --path <src> --dst <dst>")
            return 2
        rc, lines = run_prep_extract(args.path, args.dst, strip_world_guard=args.strip_world_guard)
        for l in lines:
            print(l)
        return rc
    if op == "rustc-fix":
        rc, lines = run_rustc_machine_fix(args.cargo_cmd, apply=args.apply)
        for l in lines:
            print(l)
        return rc
    print(f"unknown refactor op: {op}")
    return 1
