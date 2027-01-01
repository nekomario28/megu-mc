# SPDX-License-Identifier: LGPL-3.0-or-later
"""Ultra-low-quota Tier-A engineering tools for `tools/megu`:

- `tools/megu rust-fill`  : Compiler-guided (rustc JSON) mechanical propagation for `E0004`
                            (non-exhaustive match arms) and `E0063` (missing struct fields).
- `tools/megu verify`     : One-shot sequential area verification gate (PASS = <=8 lines).
- `tools/megu checkpoint` : Persist compact session state into `.megu-index/checkpoint.json`.
- `tools/megu resume`     : Restore full session context in <=35 lines (<500 tokens).
"""
from __future__ import annotations

import json
import subprocess
import sys
import time
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .cargo_ops import cargo_env, count_json_errors, count_json_warnings, run_cargo_offline, run_cmd_timed
from .edit_ops import _syntax_check, check_crate_with_def_context, introspect_signatures
from .index import ROOT

CHECKPOINT_PATH = ROOT / ".megu-index" / "checkpoint.json"
DEFAULT_PARITY_REPORT = Path("/data/tmp/megu-gui-parity-report.json")
DEFAULT_PARITY_BASELINE = Path("/data/tmp/megu-gui-parity-baseline.json")
DEFAULT_MOD_PARITY_REPORT = Path("/data/tmp/megu-mod-parity-report.json")


# ---------------------------------------------------------------------------
# `tools/megu rust-fill`: rustc JSON driven mechanical E0004 / E0063 filler
# ---------------------------------------------------------------------------


def _find_matching_brace_block(src: str, start_byte: int) -> tuple[int, int] | None:
    """From `start_byte`, find the first `{` and its matching `}` skipping strings/comments."""
    n = len(src)
    i = max(0, min(start_byte, n))
    open_pos = -1
    depth = 0
    in_line_comment = False
    block_comment = 0
    in_str = False
    in_char = False
    escape = False

    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""

        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
            i += 1
            continue
        if block_comment > 0:
            if ch == "/" and nxt == "*":
                block_comment += 1
                i += 2
                continue
            if ch == "*" and nxt == "/":
                block_comment -= 1
                i += 2
                continue
            i += 1
            continue
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
            i += 1
            continue
        if in_char:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == "'":
                in_char = False
            i += 1
            continue

        if ch == "/" and nxt == "/":
            in_line_comment = True
            i += 2
            continue
        if ch == "/" and nxt == "*":
            block_comment = 1
            i += 2
            continue
        if ch == '"':
            in_str = True
            i += 1
            continue
        if ch == "'" and i + 2 < n and (src[i + 2] == "'" or (nxt == "\\" and i + 3 < n)):
            in_char = True
            i += 1
            continue

        if ch == "{":
            if open_pos < 0:
                open_pos = i
            depth += 1
        elif ch == "}":
            if depth > 0:
                depth -= 1
                if depth == 0 and open_pos >= 0:
                    return open_pos, i
        i += 1
    return None


def _line_indent(src: str, offset: int) -> str:
    ls = src.rfind("\n", 0, offset) + 1
    j = ls
    while j < len(src) and src[j] in (" ", "\t"):
        j += 1
    return src[ls:j]


def _ensure_trailing_comma(body: str) -> str:
    """If the non-whitespace/non-comment text before `}` lacks a comma/brace, append `,`."""
    stripped = body.rstrip()
    if not stripped:
        return body
    last = stripped[-1]
    if last in (",", "{", ";"):
        return body
    # Insert comma right after the last non-whitespace char (preserving trailing newline/spaces)
    cut = len(stripped)
    return body[:cut] + "," + body[cut:]


def _apply_rust_fill_from_json(
    raw_json: str,
    *,
    match_arm: str | None = None,
    missing_field: str | None = None,
    apply: bool = False,
    root: Path = ROOT,
) -> tuple[int, list[str]]:
    """Parse rustc JSON diagnostics and fill E0004 (match arm) or E0063 (missing field)."""
    want_code = "E0004" if match_arm else "E0063"
    insertion = (match_arm or missing_field or "").strip().rstrip(",")
    if not insertion:
        return 2, ["rust-fill: specify --match-arm '<pat> => <expr>' or --missing-field '<field>: <expr>'"]

    # Collect unique (file, byte_start) diagnostic sites
    sites_by_file: dict[Path, list[tuple[int, int, str]]] = defaultdict(list)
    seen: set[tuple[str, int]] = set()
    for line in raw_json.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") != "compiler-message":
            continue
        msg = obj.get("message", {})
        code_obj = msg.get("code") or {}
        if code_obj.get("code") != want_code:
            continue
        primary = next((s for s in msg.get("spans", []) if s.get("is_primary")), None)
        if not primary:
            continue
        fname = primary.get("file_name")
        bstart = primary.get("byte_start")
        lstart = int(primary.get("line_start", 1))
        if not fname or bstart is None:
            continue
        key = (fname, int(bstart))
        if key in seen:
            continue
        seen.add(key)
        p = Path(fname)
        full = p if p.is_absolute() else (root / p)
        if full.is_file():
            sites_by_file[full].append((int(bstart), lstart, str(msg.get("message", ""))))

    if not sites_by_file:
        return 0, [f"rust-fill ({want_code}): 0 matching sites found"]

    edited_files: dict[Path, tuple[str, list[int]]] = {}
    errors: list[str] = []
    for path, sites in sites_by_file.items():
        raw_bytes = path.read_bytes()
        src = raw_bytes.decode("utf-8")
        # Convert UTF-8 byte offsets to Python str character offsets cleanly.
        edits: list[tuple[int, int, str, int]] = []  # (close_brace_pos, line_no, inserted_text, open_pos)
        used_closes: set[int] = set()
        for bstart, lstart, _ in sites:
            char_pos = len(raw_bytes[:bstart].decode("utf-8", errors="ignore"))
            # For E0004, primary span points to scrutinee inside `match <expr> { ... }`;
            # for E0063, primary span points to `StructName` inside `StructName { ... }`.
            block = _find_matching_brace_block(src, char_pos)
            if block is None:
                errors.append(f"{path}:L{lstart}: could not locate enclosing '{{ ... }}' block")
                continue
            open_pos, close_pos = block
            if close_pos in used_closes:
                continue
            used_closes.add(close_pos)
            close_indent = _line_indent(src, close_pos)
            inner_indent = close_indent + "    "
            edits.append((close_pos, lstart, f"{inner_indent}{insertion},\n", open_pos))

        if not edits:
            continue
        # Apply from bottom to top so earlier indices remain valid
        edits.sort(key=lambda e: e[0], reverse=True)
        cur = src
        applied_lines: list[int] = []
        for close_pos, lstart, snippet, open_pos in edits:
            # Find start of the line holding the closing `}`
            line_start = cur.rfind("\n", 0, close_pos) + 1
            if line_start <= open_pos:
                # Single-line block `Foo { a: 1 }` -> insert inline before `}`
                before = _ensure_trailing_comma(cur[:close_pos])
                sep = " " if not before.endswith(("{", " ")) else ""
                cur = before + sep + insertion + " " + cur[close_pos:]
            else:
                before = _ensure_trailing_comma(cur[:line_start])
                cur = before + snippet + cur[line_start:]
            applied_lines.append(lstart)

        err = _syntax_check(path, cur)
        if err:
            errors.append(f"{path}: syntax error after fill: {err}")
            continue
        edited_files[path] = (cur, sorted(applied_lines))

    if errors:
        return 1, [f"FAIL rust-fill ({want_code}, 0 files written):"] + [f"  - {e}" for e in errors]

    total_sites = sum(len(v[1]) for v in edited_files.values())
    mode = "APPLIED" if apply else "DRY-RUN"
    out = [f"{mode} rust-fill ({want_code}): {total_sites} site(s) across {len(edited_files)} file(s) [syntax OK]"]
    for path, (new_src, lines) in sorted(edited_files.items()):
        rel = path.relative_to(root).as_posix() if path.is_relative_to(root) else str(path)
        if apply:
            path.write_text(new_src, encoding="utf-8")
        out.append(f"  {rel}: L" + ",L".join(str(x) for x in lines))
    return 0, out


def run_rust_fill_cli(args: Any) -> int:
    if args.rustc_json:
        raw = Path(args.rustc_json).read_text(encoding="utf-8")
    else:
        cmd = ["cargo", "check", "--profile", args.profile, "--offline", "--message-format=json"]
        if args.crates:
            for c in args.crates:
                cmd.extend(["-p", c])
        if args.all_targets:
            cmd.append("--all-targets")
        else:
            cmd.append("--tests")
        _, raw, _ = run_cargo_offline(cmd, timeout_s=240, env=cargo_env())

    rc, lines = _apply_rust_fill_from_json(
        raw,
        match_arm=args.match_arm,
        missing_field=args.missing_field,
        apply=args.apply,
    )
    for l in lines:
        print(l)
    if rc == 0 and args.apply and args.recheck and args.crates:
        for c in args.crates:
            crc, clines = check_crate_with_def_context(c, profile=args.profile)
            for l in clines:
                print(l)
            if crc != 0:
                return crc
    return rc


# ---------------------------------------------------------------------------
# `tools/megu verify`: 1-shot sequential area verification (PASS = <=8 lines)
# ---------------------------------------------------------------------------


def _run_step(name: str, cmd: list[str], *, env: dict[str, str] | None = None, timeout_s: int = 240) -> tuple[bool, str, float, str]:
    rc, out, dt = run_cmd_timed(cmd, timeout_s=timeout_s, env=env)
    return rc == 0, out, dt, name


def run_verify_cli(args: Any) -> int:
    area = args.area
    env = cargo_env()
    t0 = time.monotonic()
    summary_lines: list[str] = []

    def fail_report(step_name: str, out: str, dt: float) -> int:
        print(f"VERIFY [{area}] FAIL at '{step_name}' ({dt:.1f}s):")
        tail = [l for l in out.splitlines() if l.strip()]
        for l in tail[-25:]:
            print("  " + l)
        return 1

    if area in ("gui", "ui", "all"):
        ok, out, dt, name = _run_step(
            "megu-client-ui lib",
            ["cargo", "test", "--profile", args.profile, "--offline", "-p", "megu-client-ui", "--lib", "--quiet"],
            env=env,
        )
        if not ok:
            return fail_report(name, out, dt)
        res = next((l.strip() for l in out.splitlines() if "test result:" in l), "ok")
        summary_lines.append(f"  [PASS] {name:<22} {res} ({dt:.1f}s)")

        ok, out, dt, name = _run_step(
            "megu-client-ui all_tests",
            ["cargo", "test", "--profile", args.profile, "--offline", "-p", "megu-client-ui", "--test", "all_tests", "--quiet"],
            env=env,
        )
        if not ok:
            return fail_report(name, out, dt)
        res = next((l.strip() for l in out.splitlines() if "test result:" in l), "ok")
        summary_lines.append(f"  [PASS] {name:<22} {res} ({dt:.1f}s)")

    if area in ("gui", "gpu", "all"):
        crc, clines = check_crate_with_def_context("megu-client-gpu", profile=args.profile)
        if crc != 0:
            print(f"VERIFY [{area}] FAIL at 'megu-client-gpu check':")
            for l in clines:
                print("  " + l)
            return 1
        summary_lines.append(f"  [PASS] {'megu-client-gpu check':<22} {clines[0]}")

    if area == "gpu":
        ok, out, dt, name = _run_step(
            "offscreen_visual_qa",
            [
                sys.executable,
                str(ROOT / "tools" / "offscreen_visual_qa.py"),
                "--run",
                "--out-dir",
                "/data/tmp/megu-offscreen-qa",
                "--profile",
                args.profile,
            ],
            env=env,
            timeout_s=300,
        )
        if not ok:
            return fail_report(name, out, dt)
        pass_ln = next((l.strip() for l in out.splitlines() if l.startswith("PASS:")), "ok")
        summary_lines.append(f"  [PASS] {name:<22} {pass_ln} ({dt:.1f}s)")

    if area in ("playability", "all"):
        for step_name, cmd in (
            ("playability-xray", [sys.executable, str(ROOT / "tools" / "megu"), "playability-xray", "--strict-debt"]),
            ("feel-xray", [sys.executable, str(ROOT / "tools" / "feel_parity_xray.py"), "--strict"]),
            ("fx-xray", [sys.executable, str(ROOT / "tools" / "visual_fx_xray.py"), "--strict"]),
        ):
            ok, out, dt, name = _run_step(step_name, cmd)
            if not ok:
                return fail_report(name, out, dt)
            first = next((l.strip() for l in out.splitlines() if l.strip()), "ok")
            summary_lines.append(f"  [PASS] {name:<22} {first[:76]} ({dt:.1f}s)")

    if area in ("gui", "ui", "all"):
        ok, out, dt, name = _run_step(
            "gui_parity self_test",
            [sys.executable, str(ROOT / "tools" / "gui_parity" / "self_test.py")],
        )
        if not ok:
            return fail_report(name, out, dt)
        summary_lines.append(f"  [PASS] {name:<22} {out.strip().splitlines()[-1]} ({dt:.1f}s)")

        ok, out, dt, name = _run_step(
            "gui_parity_xray lint",
            [sys.executable, str(ROOT / "tools" / "gui_parity_xray.py"), "--strict"],
        )
        if not ok:
            return fail_report(name, out, dt)
        first = out.strip().splitlines()[0] if out.strip() else "ok"
        summary_lines.append(f"  [PASS] {name:<22} {first[:76]} ({dt:.1f}s)")

        suite = "required" if area == "ui" else "all"
        gp_cmd = [
            sys.executable,
            str(ROOT / "tools" / "gui_parity" / "runner.py"),
            "all",
            "--suite",
            suite,
            "--fuzz-iters",
            str(args.fuzz_iters),
            "--strict",
            "--out",
            str(DEFAULT_PARITY_REPORT),
        ]
        ok, out, dt, name = _run_step(f"gui-parity ({suite})", gp_cmd)
        if not ok:
            return fail_report(name, out, dt)
        key_lines = [
            l.strip()
            for l in out.splitlines()
            if l.startswith(("LEDGER required:", "CASES:", "MUTATION:", "FINAL GATE:"))
        ]
        summary_lines.append(f"  [PASS] {name:<22} {' | '.join(key_lines[:4])} ({dt:.1f}s)")

        if DEFAULT_PARITY_BASELINE.is_file() and area in ("gui", "all"):
            ok, out, dt, name = _run_step(
                "gui-parity compare",
                [
                    sys.executable,
                    str(ROOT / "tools" / "gui_parity" / "runner.py"),
                    "compare",
                    "--baseline",
                    str(DEFAULT_PARITY_BASELINE),
                    "--report",
                    str(DEFAULT_PARITY_REPORT),
                    "--strict",
                ],
            )
            if not ok:
                return fail_report(name, out, dt)
            first = out.strip().splitlines()[0] if out.strip() else "ok"
            summary_lines.append(f"  [PASS] {name:<22} {first} ({dt:.1f}s)")

    if area in ("mod", "all"):
        ok, out, dt, name = _run_step(
            "mod-parity",
            [
                sys.executable,
                str(ROOT / "tools" / "mod_parity" / "runner.py"),
                "--strict",
                "--out",
                str(DEFAULT_MOD_PARITY_REPORT),
            ],
            env=env,
        )
        if not ok:
            return fail_report(name, out, dt)
        key_lines = [
            l.strip()
            for l in out.splitlines()
            if l.startswith(("MOD LEDGER:", "TIERS:", "MUTATION:"))
        ]
        summary_lines.append(f"  [PASS] {name:<22} {' | '.join(key_lines[:3])} ({dt:.1f}s)")

    if area == "mod":
        for step_name, crate_args in (
            ("megu-proto mod_wire", ["-p", "megu-proto", "mod_wire"]),
            ("mod-adapter substrate", ["-p", "mod-adapter-core", "substrate_connector"]),
            ("mod-bridge hybrid", ["-p", "megu-mod-bridge", "mod_runtime_select"]),
        ):
            ok, out, dt, name = _run_step(
                step_name,
                ["cargo", "test", "--profile", args.profile, "--offline", *crate_args, "--quiet"],
                env=env,
            )
            if not ok:
                return fail_report(name, out, dt)
            res = next((l.strip() for l in out.splitlines() if "test result:" in l), "ok")
            summary_lines.append(f"  [PASS] {name:<22} {res} ({dt:.1f}s)")

    if area == "all":
        ok, out, dt, name = _run_step(
            "megu preflight",
            [sys.executable, str(ROOT / "tools" / "megu"), "preflight"],
        )
        if not ok:
            return fail_report(name, out, dt)
        last = out.strip().splitlines()[-1] if out.strip() else "ok"
        summary_lines.append(f"  [PASS] {name:<22} {last[:76]} ({dt:.1f}s)")

    total_dt = time.monotonic() - t0
    print(f"VERIFY [{area}]: ALL PASS ({len(summary_lines)} stages, {total_dt:.1f}s)")
    for l in summary_lines:
        print(l)
    return 0


# ---------------------------------------------------------------------------
# `tools/megu checkpoint` & `tools/megu resume`: compaction-proof memory
# ---------------------------------------------------------------------------


def _load_checkpoint() -> dict[str, Any]:
    if CHECKPOINT_PATH.is_file():
        try:
            return json.loads(CHECKPOINT_PATH.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            pass
    return {
        "schema": "megu-session-checkpoint/1",
        "updated_at": None,
        "branch": "",
        "goal": "",
        "notes": [],
        "next_steps": [],
        "pinned_sigs": {},
        "parity": {},
        "dirty_summary": "",
    }


def _capture_live_snapshot() -> tuple[str, str, dict[str, Any]]:
    branch = subprocess.run(
        ["git", "rev-parse", "--abbrev-ref", "HEAD"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()
    porc = subprocess.run(
        ["git", "status", "--porcelain=v1"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    ).stdout.splitlines()
    dirty_summary = f"dirty={len([l for l in porc if len(l) >= 4])}"

    parity: dict[str, Any] = {}
    if DEFAULT_PARITY_REPORT.is_file():
        try:
            rep = json.loads(DEFAULT_PARITY_REPORT.read_text(encoding="utf-8"))
            req = rep.get("ledger", {}).get("required", {})
            tot = rep.get("ledger", {}).get("total", {})
            cs = rep.get("cases", {})
            mut = rep.get("mutation_testing") or {}
            parity = {
                "gate_pass": rep.get("gate_pass"),
                "required": f"{req.get('match', 0)}/{req.get('total', 0)} (diff={req.get('diff', 0)}, unk={req.get('unknown', 0)})",
                "full": f"{tot.get('match', 0)}/{tot.get('total', 0)} (diff={tot.get('diff', 0)}, unk={tot.get('unknown', 0)})",
                "cases": f"{cs.get('match', 0)}/{cs.get('total', 0)} match, {cs.get('diff', 0)} diff",
                "mutation": f"{mut.get('killed', 0)}/{mut.get('total', 0)} killed",
                "clusters": [c.get("cluster_id") for c in rep.get("diff_clusters", [])[:8]],
            }
        except Exception:
            pass
    if DEFAULT_MOD_PARITY_REPORT.is_file():
        try:
            mrep = json.loads(DEFAULT_MOD_PARITY_REPORT.read_text(encoding="utf-8"))
            mled = mrep.get("ledger", {})
            mmut = mrep.get("mutations", {})
            parity["mod_parity"] = (
                f"{mled.get('match', 0)}/{mled.get('total', 0)} "
                f"(diff={mled.get('diff', 0)}, unk={mled.get('unknown', 0)}, "
                f"mut={mmut.get('killed', 0)}/{mmut.get('total', 0)})"
            )
        except Exception:
            pass
    return branch, dirty_summary, parity


def run_checkpoint_cli(args: Any) -> int:
    ck = _load_checkpoint() if not args.clear else _load_checkpoint()
    if args.clear:
        ck["notes"] = []
        ck["next_steps"] = []
        ck["pinned_sigs"] = {}

    branch, dirty_summary, parity = _capture_live_snapshot()
    ck["updated_at"] = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    ck["branch"] = branch
    ck["dirty_summary"] = dirty_summary
    if parity:
        ck["parity"] = parity
    if args.goal is not None:
        ck["goal"] = args.goal
    for n in args.note or []:
        if n not in ck["notes"]:
            ck["notes"].append(n)
    ck["notes"] = ck["notes"][-10:]
    if args.next_steps:
        ck["next_steps"] = list(args.next_steps)[:8]
    for pin in args.pin or []:
        rc, lines = introspect_signatures(pin, max_lines=12)
        if rc == 0:
            ck["pinned_sigs"][pin] = lines[1:9]

    CHECKPOINT_PATH.parent.mkdir(parents=True, exist_ok=True)
    CHECKPOINT_PATH.write_text(json.dumps(ck, indent=2, ensure_ascii=False), encoding="utf-8")
    print(
        f"OK checkpoint saved -> {CHECKPOINT_PATH.relative_to(ROOT)} "
        f"(branch={branch} {dirty_summary} notes={len(ck['notes'])} pins={len(ck['pinned_sigs'])})"
    )
    return 0


def run_resume_cli(args: Any) -> int:
    ck = _load_checkpoint()
    if args.json:
        print(json.dumps(ck, indent=2, ensure_ascii=False))
        return 0
    if not ck.get("updated_at"):
        print("resume: no checkpoint saved yet (run: tools/megu checkpoint --goal '...')")
        return 0
    lines = [
        f"=== MEGU SESSION RESUME ({ck['updated_at']} | branch={ck.get('branch')} | {ck.get('dirty_summary')}) ===",
    ]
    if ck.get("goal"):
        lines.append(f"GOAL: {ck['goal']}")
    p = ck.get("parity") or {}
    if p:
        lines.append(
            f"PARITY: gate={p.get('gate_pass')} req={p.get('required')} full={p.get('full')} "
            f"cases=[{p.get('cases')}] mut={p.get('mutation')}"
        )
        if p.get("mod_parity"):
            lines.append(f"  mod_parity: {p['mod_parity']}")
        if p.get("clusters"):
            lines.append("  open_clusters: " + ", ".join(p["clusters"][:6]))
    if ck.get("notes"):
        lines.append("NOTES:")
        for n in ck["notes"][-6:]:
            lines.append(f"  - {n}")
    if ck.get("next_steps"):
        lines.append("NEXT:")
        for i, s in enumerate(ck["next_steps"][:6], 1):
            lines.append(f"  {i}. {s}")
    if ck.get("pinned_sigs"):
        lines.append("PINNED SIGS:")
        for tgt, rows in list(ck["pinned_sigs"].items())[:3]:
            lines.append(f"  [{tgt}] " + " | ".join(r.strip() for r in rows[:4]))
    for l in lines[:35]:
        print(l)
    return 0


# ---------------------------------------------------------------------------
# `tools/megu commit-buckets`: safe logical-bucket local DCO committer
# ---------------------------------------------------------------------------

FORBIDDEN_COMMIT_PREFIXES = (
    "datapacks/vanilla/",
    "audit/",
    ".megu-index/",
    "target/",
)
FORBIDDEN_COMMIT_SUFFIXES = (".jar", ".bin", ".hprof", ".tmp")


def _is_forbidden_commit_path(rel: str) -> str | None:
    if any(rel.startswith(p) for p in FORBIDDEN_COMMIT_PREFIXES):
        return f"forbidden directory: {rel}"
    if any(rel.endswith(s) for s in FORBIDDEN_COMMIT_SUFFIXES):
        return f"forbidden artifact suffix: {rel}"
    if rel.startswith("assets/") and "_1211." in rel:
        return f"Mojang-derived 1.21.1 asset: {rel}"
    if rel.endswith("config_packets.bin"):
        return f"Mojang-derived fixture: {rel}"
    return None


def classify_commit_buckets(files: list[str]) -> list[tuple[str, str, list[str]]]:
    """Deterministically group dirty paths into ordered (bucket, commit_msg, files)."""
    buckets: dict[str, list[str]] = defaultdict(list)
    for p in sorted(set(files)):
        if p.startswith("tools/gui_parity/") or p in (
            "tools/megu_cli/edit_ops.py",
            "tools/megu_cli/quota_ops.py",
            "tools/megu_cli/playability_xray.py",
            "tools/megu_cli/self_test.py",
            "tools/megu_cli/main.py",
            "AGENTS.md",
            "client-ui/src/bin/megu_gui_probe.rs",
            "client-ui/src/glyph_cache.rs",
        ):
            buckets["gui_parity_and_low_quota_infra"].append(p)
        elif p.startswith("client-ui/") or p in (
            "core/src/ui_contract.rs",
            "tools/gui_parity_xray.py",
            "client-gpu/src/world_env_pass.rs",
            "client-gpu/src/world_env_pass/stellar_cpu.rs",
            "client-gpu/src/renderer/world_env.rs",
            "client-gpu/src/renderer.rs",
            "client-gpu/src/renderer/buffer_helpers.rs",
            "client-gpu/src/window/screens/mod.rs",
            "client-gpu/src/window/hud.rs",
            "client-gpu/src/window/handler.rs",
            "client-gpu/src/lib.rs",
            "client-gpu/src/live_session/play_events/mod.rs",
        ):
            buckets["gui_and_underwater_fixes"].append(p)
        elif p.startswith(("client-gpu/", "client-app/", "client-port/", "client-kernel/")):
            buckets["client_renderer_lod_session"].append(p)
        elif p.startswith(("src/", "sim/", "worldgen/", "redstone/", "state-store/", "server-net/", "server-files/", "core/", "proto/", "command/")):
            buckets["server_worldgen_gameplay"].append(p)
        else:
            buckets["tools_tests_and_other"].append(p)

    order = [
        (
            "gui_parity_and_low_quota_infra",
            "tools(gui-parity): add 3-tier Vanilla 1.21.1 differential parity engine and low-quota megu CLI",
        ),
        (
            "gui_and_underwater_fixes",
            "fix(client-ui,client-gpu): align GUI overlays, gameplay screens, and underwater pass with Vanilla 1.21.1",
        ),
        (
            "client_renderer_lod_session",
            "feat(client): update client renderer, audio module splits, and session pipeline",
        ),
        (
            "server_worldgen_gameplay",
            "feat(server): update worldgen, simulation, and gameplay subsystems",
        ),
        (
            "tools_tests_and_other",
            "chore(tools,tests): update parity audits, tests, and workspace tooling",
        ),
    ]
    return [(k, msg, buckets[k]) for k, msg in order if buckets.get(k)]


def run_commit_buckets_cli(args: Any) -> int:
    """Plan or locally commit (with DCO -s, never pushing) dirty files grouped by logical bucket."""
    porc = subprocess.run(
        ["git", "status", "--porcelain=v1", "-uall"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.splitlines()

    dirty: list[str] = []
    for line in porc:
        if len(line) < 4:
            continue
        raw_path = line[3:].strip()
        if " -> " in raw_path:
            raw_path = raw_path.split(" -> ", 1)[1].strip()
        dirty.append(raw_path.strip('"'))

    if not dirty:
        print("commit-buckets: working tree is clean (0 dirty files)")
        return 0

    forbidden = [err for p in dirty if (err := _is_forbidden_commit_path(p))]
    if forbidden:
        print(f"FAIL commit-buckets: {len(forbidden)} forbidden path(s) in working tree:")
        for e in forbidden[:12]:
            print(f"  - {e}")
        return 1

    plan = classify_commit_buckets(dirty)
    if args.only:
        allowed = set(args.only)
        plan = [item for item in plan if item[0] in allowed]

    if not args.apply:
        print(f"COMMIT-BUCKETS PLAN ({len(plan)} bucket(s), {sum(len(f) for _, _, f in plan)} files, forbidden=0):")
        for bname, msg, bfiles in plan:
            print(f"  [{bname}] ({len(bfiles)} files): {msg}")
            for sample in bfiles[:4]:
                print(f"      - {sample}")
            if len(bfiles) > 4:
                print(f"      ... (+{len(bfiles) - 4} more)")
        print("Run with --apply to create local DCO commits (never pushes).")
        return 0

    for bname, msg, bfiles in plan:
        # Reset index before each bucket to ensure strictly isolated commits
        subprocess.run(["git", "reset", "-q"], cwd=ROOT, check=True)
        # Stage in chunks to stay well under ARG_MAX
        for i in range(0, len(bfiles), 80):
            chunk = bfiles[i : i + 80]
            subprocess.run(["git", "add", "-A", "--"] + chunk, cwd=ROOT, check=True)
        # Verify something is staged
        diff_rc = subprocess.run(["git", "diff", "--cached", "--quiet"], cwd=ROOT).returncode
        if diff_rc == 0:
            print(f"  [SKIP] {bname}: nothing staged")
            continue
        res = subprocess.run(
            ["git", "commit", "-s", "-m", msg],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            print(f"FAIL commit-buckets at {bname}:\n{res.stderr}\n{res.stdout}", file=sys.stderr)
            return 1
        head_line = subprocess.run(
            ["git", "log", "-1", "--oneline"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        print(f"  [COMMITTED] {bname} ({len(bfiles)} files) -> {head_line}")
    return 0


def run_budget_cli(args) -> int:
    """Print monotonic file_size_ratchet headroom for target or git-changed Rust files (<=25 lines)."""
    import json

    baseline_path = ROOT / "tools" / "file_size_ratchet_baseline.json"
    data = json.loads(baseline_path.read_text(encoding="utf-8"))
    default_max = int(data.get("max_new_file_lines", 2500))
    grandfathered: dict[str, int] = data.get("grandfathered", {})

    targets: list[str] = list(getattr(args, "files", []) or [])
    if not targets:
        out = subprocess.run(
            ["git", "status", "--porcelain"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        ).stdout
        for line in out.splitlines():
            if len(line) > 3:
                rel = line[3:].split(" -> ")[-1].strip()
                if rel.endswith(".rs"):
                    targets.append(rel)

    if not targets:
        print("BUDGET OK | no Rust targets specified or modified")
        return 0

    over = 0
    rows: list[str] = []
    for raw in targets[:20]:
        p = Path(raw)
        if not p.is_absolute():
            p = ROOT / raw
        rel = str(p.resolve().relative_to(ROOT.resolve())) if p.exists() else raw
        if not p.exists():
            rows.append(f"  MISSING {rel}")
            continue
        lines = sum(1 for _ in p.open("rb"))
        ceiling = int(grandfathered.get(rel, default_max))
        headroom = ceiling - lines
        if headroom < 0:
            tag = "OVER"
            over += 1
        elif headroom <= 25:
            tag = "TIGHT"
        else:
            tag = "OK"
        rows.append(f"  {tag:5s} {rel}: {lines}/{ceiling} (headroom {headroom:+d})")

    status = "FAIL" if over else "PASS"
    print(f"BUDGET {status} | checked={len(rows)} over={over} default_max={default_max}")
    for r in rows:
        print(r)
    return 1 if over else 0

