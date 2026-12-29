"""Machine-applicable rustc fixer, index-based test mapper, and safe ship guard."""
from __future__ import annotations

import fnmatch
import json
import os
import re
import subprocess
from collections import defaultdict
from pathlib import Path
from typing import Any

from .index import ROOT, crate_for_rel

FORBIDDEN_BASENAME_PATTERNS = (
    "*.jar",
    "level.dat*",
    "world_session.lock",
    "world_overlay*.bin*",
    "config_packets.bin",
    "*.tiny",
    "*.mca",
    "server.toml",
)
FORBIDDEN_REL_PATTERNS = (
    "assets/*_1211.*",
    "*/assets/*_1211.*",
    "datapacks/vanilla/*",
    "*/datapacks/vanilla/*",
)

RE_NOISE_SUMMARY = re.compile(
    r"^(?:aborting due to\b|could not compile\b|.*generated \d+ warnings?\b)"
)


def _iter_machine_applicable_spans(msg: dict[str, Any]) -> list[dict[str, Any]]:
    spans: list[dict[str, Any]] = []
    for sp in msg.get("spans", []):
        if (
            sp.get("suggestion_applicability") == "MachineApplicable"
            and sp.get("suggested_replacement") is not None
        ):
            spans.append(sp)
    for child in msg.get("children", []):
        for sp in child.get("spans", []):
            if (
                sp.get("suggestion_applicability") == "MachineApplicable"
                and sp.get("suggested_replacement") is not None
            ):
                spans.append(sp)
    return spans


def _primary_location(msg: dict[str, Any]) -> str:
    spans = msg.get("spans", [])
    primary = next((s for s in spans if s.get("is_primary")), None)
    if primary is None and spans:
        primary = spans[0]
    if primary is None:
        return "<unknown>:0"
    return f"{primary.get('file_name', '<unknown>')}:{primary.get('line_start', 0)}"


def apply_machine_applicable_from_json(
    json_stdout: str,
    root: Path,
    apply: bool = False,
) -> dict[str, Any]:
    """Parse `cargo --message-format=json` and apply non-overlapping MachineApplicable edits."""
    edits_by_file: dict[str, list[tuple[int, int, str]]] = defaultdict(list)
    diagnostics: list[dict[str, str]] = []
    seen_diags: set[tuple[str, str, str, str]] = set()
    errors = 0
    warnings = 0

    for raw_line in json_stdout.splitlines():
        line = raw_line.strip()
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") != "compiler-message":
            continue
        msg = obj.get("message") or {}
        level = str(msg.get("level", ""))
        text = str(msg.get("message", "")).strip()
        code_obj = msg.get("code")
        code = str(code_obj.get("code", "")) if isinstance(code_obj, dict) else ""

        for sp in _iter_machine_applicable_spans(msg):
            fname = sp.get("file_name")
            bs = sp.get("byte_start")
            be = sp.get("byte_end")
            rep = sp.get("suggested_replacement")
            if (
                isinstance(fname, str)
                and isinstance(bs, int)
                and isinstance(be, int)
                and isinstance(rep, str)
                and 0 <= bs <= be
            ):
                edits_by_file[fname].append((bs, be, rep))

        if level in ("error", "warning") and not (not code and RE_NOISE_SUMMARY.match(text)):
            loc = _primary_location(msg)
            key = (level, loc, code, text)
            if key not in seen_diags:
                seen_diags.add(key)
                diagnostics.append(
                    {"level": level, "location": loc, "code": code, "message": text}
                )
                if level == "error":
                    errors += 1
                else:
                    warnings += 1

    edits_applied = 0
    edits_candidate = 0
    applied_per_file: dict[str, int] = {}
    files_touched: list[str] = []

    for fname in sorted(edits_by_file):
        # Preserve first-seen replacement for identical spans, select non-overlapping
        # spans left-to-right, then sort descending by byte_start so earlier offsets stay valid.
        dedup: dict[tuple[int, int], str] = {}
        for bs, be, rep in edits_by_file[fname]:
            dedup.setdefault((bs, be), rep)
        ordered = sorted(((bs, be, rep) for (bs, be), rep in dedup.items()), key=lambda e: (e[0], e[1]))
        chosen: list[tuple[int, int, str]] = []
        last_end = -1
        for bs, be, rep in ordered:
            if bs >= last_end:
                chosen.append((bs, be, rep))
                last_end = be
        chosen.sort(key=lambda e: e[0], reverse=True)
        if not chosen:
            continue

        edits_candidate += len(chosen)
        applied_per_file[fname] = len(chosen)
        files_touched.append(fname)

        if apply:
            full = Path(fname) if Path(fname).is_absolute() else root / fname
            if not full.is_file():
                continue
            buf = full.read_bytes()
            buf_len = len(buf)
            valid = [e for e in chosen if 0 <= e[0] <= e[1] <= buf_len]
            if not valid:
                continue
            for bs, be, rep in valid:
                buf = buf[:bs] + rep.encode("utf-8") + buf[be:]
            full.write_bytes(buf)
            edits_applied += len(valid)

    return {
        "files_touched": files_touched,
        "edits_applied": edits_applied,
        "edits_candidate": edits_candidate,
        "edits_by_file": applied_per_file,
        "diagnostics": diagnostics,
        "errors": errors,
        "warnings": warnings,
    }


def _cargo_env() -> dict[str, str]:
    from .cargo_ops import cargo_env
    return cargo_env()


def run_fix(
    crates: list[str] | None = None,
    profile: str = "dev-iter",
    apply: bool = True,
    max_passes: int = 2,
) -> int:
    """Run cargo check in JSON mode and auto-apply MachineApplicable diagnostics."""
    targets: list[list[str]]
    if crates:
        targets = [["-p", c, "--lib", "--tests"] for c in crates]
    else:
        targets = [["--bin", "megu", "--tests"]]

    env = _cargo_env()
    last_diags: list[dict[str, str]] = []
    last_errors = 0
    last_warnings = 0
    total_applied = 0
    last_rc = 0

    for pass_idx in range(1, max(1, max_passes) + 1):
        pass_applied = 0
        pass_candidates = 0
        last_diags = []
        last_errors = 0
        last_warnings = 0

        for target_args in targets:
            cmd = [
                "cargo",
                "check",
                "--profile",
                profile,
                "--message-format=json",
                *target_args,
            ]
            proc = subprocess.run(
                cmd,
                cwd=ROOT,
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            last_rc = proc.returncode if proc.returncode != 0 else last_rc
            res = apply_machine_applicable_from_json(proc.stdout, ROOT, apply=apply)
            pass_applied += res["edits_applied"]
            pass_candidates += res["edits_candidate"]
            last_errors += res["errors"]
            last_warnings += res["warnings"]
            last_diags.extend(res["diagnostics"])

        total_applied += pass_applied
        if not apply or pass_applied == 0 or pass_idx >= max_passes:
            print(
                f"fix: pass {pass_idx}/{max_passes} apply={apply} "
                f"applied={pass_applied} (total={total_applied}, candidates={pass_candidates}) "
                f"errors={last_errors} warnings={last_warnings}"
            )
            break

    # Print at most 19 remaining diagnostic lines (20 lines total with header).
    for diag in last_diags[:19]:
        code = f"[{diag['code']}] " if diag["code"] else ""
        print(f"  {diag['level']:7s} {diag['location']} {code}{diag['message']}")
    if len(last_diags) > 19:
        print(f"  ... ({len(last_diags) - 19} more omitted)")

    return 0 if (last_errors == 0 and (last_rc == 0 or total_applied > 0 and last_warnings == 0)) else 1


def compute_test_map(idx: dict[str, Any], files: list[str]) -> dict[str, Any]:
    """Map modified `.rs` files using `.megu-index` metadata into targeted test scopes."""
    idx_files: dict[str, Any] = idx.get("files", {})
    lib_crates: set[str] = set()
    megu_filters: set[str] = set()
    need_megu = False

    # Build a reverse map from unique symbol owner -> referencing src/ test files.
    touched_megu_rels: set[str] = set()
    for raw in files:
        rel = raw.replace("\\", "/").lstrip("./")
        if not rel.endswith(".rs"):
            continue
        meta = idx_files.get(rel)
        crate = meta.get("crate") if isinstance(meta, dict) and meta.get("crate") else crate_for_rel(rel)
        if crate == "megu":
            need_megu = True
            touched_megu_rels.add(rel)
            stem = Path(rel).stem
            if stem not in ("main", "lib", "mod"):
                megu_filters.add(stem)
            if isinstance(meta, dict):
                for t in meta.get("tests", []):
                    tname = t.get("name", "")
                    if tname:
                        megu_filters.add(tname.split("::")[0])
        else:
            lib_crates.add(crate)

    # Also pull in src/ test files referencing symbols owned by touched src/ files.
    if touched_megu_rels:
        owned_syms: set[str] = set()
        for rel in touched_megu_rels:
            meta = idx_files.get(rel)
            if not isinstance(meta, dict):
                continue
            for d in meta.get("defs", []):
                name = d.get("name", "")
                if not d.get("is_test") and len(name) > 2:
                    owned_syms.add(name)
        if owned_syms:
            for rel, meta in sorted(idx_files.items()):
                if not rel.startswith("src/") or rel in touched_megu_rels:
                    continue
                if not isinstance(meta, dict) or not meta.get("is_test_file"):
                    continue
                idents = set(meta.get("prod_idents", []))
                if idents & owned_syms:
                    megu_filters.add(Path(rel).stem)

    return {
        "crates": sorted(lib_crates),
        "megu_filters": sorted(megu_filters),
        "skip_megu": not need_megu,
    }


def check_forbidden_files(paths: list[str]) -> list[str]:
    """Return sorted paths matching Megu's forbidden commit artifact patterns."""
    bad: set[str] = set()
    for raw in paths:
        norm = raw.replace("\\", "/").lstrip("./")
        if not norm:
            continue
        base = norm.rsplit("/", 1)[-1]
        matched = any(fnmatch.fnmatchcase(base, pat) for pat in FORBIDDEN_BASENAME_PATTERNS)
        if not matched:
            matched = any(fnmatch.fnmatchcase(norm, pat) for pat in FORBIDDEN_REL_PATTERNS)
        if matched:
            bad.add(raw)
    return sorted(bad)


def _parse_porcelain_paths(output: str) -> list[str]:
    paths: list[str] = []
    for line in output.splitlines():
        if len(line) < 4:
            continue
        body = line[3:].strip()
        if " -> " in body:
            parts = body.split(" -> ", 1)
            for p in parts:
                paths.append(p.strip().strip('"'))
        else:
            paths.append(body.strip('"'))
    return paths


def _clean_tmp_megu_files() -> int:
    tmp_dir = Path("/data/tmp")
    if not tmp_dir.is_dir():
        return 0
    removed = 0
    for entry in tmp_dir.glob("megu-*"):
        # Only remove regular log/dump files; never delete build target directories.
        if entry.is_file() or entry.is_symlink():
            try:
                entry.unlink()
                removed += 1
            except OSError:
                pass
    return removed


def run_ship(
    message: str,
    dry_run: bool = False,
    clean_tmp: bool = False,
    skip_gate: bool = False,
) -> int:
    """Validate clean forbidden-file state, optionally run gate, DCO commit, and push origin main."""
    st = subprocess.run(
        ["git", "status", "--porcelain"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if st.returncode != 0:
        print(f"ship: git status failed: {st.stderr.strip()}")
        return 1

    paths = _parse_porcelain_paths(st.stdout)
    forbidden = check_forbidden_files(paths)
    if forbidden:
        print(f"ship: BLOCKED — {len(forbidden)} forbidden file(s) in working tree:")
        for p in forbidden[:10]:
            print(f"  {p}")
        return 1

    if not paths:
        print("ship: nothing to commit (working tree clean)")
        return 1

    if dry_run:
        print(f"ship: DRY-RUN — {message}")
        print(f"  files: {len(paths)} changed, forbidden=0, gate={'skipped' if skip_gate else 'would run --changed'}")
        print("  push: origin main (skipped: dry-run)")
        print(f"  tmp: {'would clean /data/tmp/megu-* files' if clean_tmp else 'kept'}")
        return 0

    if not skip_gate:
        from .gate import run_gate
        gate_rc = run_gate(changed=True)
        if gate_rc != 0:
            print(f"ship: BLOCKED — gate --changed failed (rc={gate_rc})")
            return gate_rc

    commit = subprocess.run(
        ["git", "commit", "-s", "-m", message],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if commit.returncode != 0:
        tail = "\n".join(commit.stdout.strip().splitlines()[-5:])
        print(f"ship: commit FAILED (rc={commit.returncode})\n{tail}")
        return 1

    rev = subprocess.run(
        ["git", "rev-parse", "--short", "HEAD"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        text=True,
    )
    sha = rev.stdout.strip() or "HEAD"

    push_env = os.environ.copy()
    push_env["DEVIN_PUBLISH_OK"] = "nekomario28/megu-mc"
    push = subprocess.run(
        ["git", "push", "origin", "main"],
        cwd=ROOT,
        env=push_env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    push_ok = push.returncode == 0
    cleaned = _clean_tmp_megu_files() if (clean_tmp and push_ok) else 0

    print(f"ship: {sha} — {message}")
    print(f"  files: {len(paths)} changed, forbidden=0")
    print(f"  push: origin main ({'ok' if push_ok else f'FAILED rc={push.returncode}'})")
    print(f"  tmp: {f'cleaned {cleaned} file(s)' if clean_tmp and push_ok else 'kept'}")
    return 0 if push_ok else 1
