"""Diff-aware intelligent verification gate + Audit #9 (world_tx_audit)."""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor, as_completed
import hashlib
import json
import os
import subprocess
import time
from pathlib import Path
from typing import Any

from .autofix import check_forbidden_files, compute_test_map
from .cargo_ops import (
    cargo_env,
    count_json_warnings as _count_json_warnings,
    extract_json_diagnostics as _extract_json_errors,
    run_cargo_offline as _run_cargo_offline,
    run_cmd_timed as run_cmd,
)
from .index import ROOT, load_or_update_index

LOG_PATH = Path("/data/tmp/megu-gate.log")
SHA256_PARITY = {
    8: ("428cfa4f5da7cfe029855552c81643f7a541d788aca4231beb4632bceb79ba0d", 25_165_824),
    16: ("ebec0e925b84bcd243dd8294a9a370d886ad53d9fe46ba8b574ba55453354633", 100_663_296),
    32: ("f4339a5d4fdc9009a7f2ffd8a5b09a849c859d6724e6376df3bc8dc6ae11cba4", 402_653_184),
}

# Sealed production world().write*/insert/remove/clear owners.
WORLD_TX_ALLOWED_FILES = {
    "src/world/world_write_funnel.rs",
    "src/persistence/save_service.rs",
    "sim/src/world_overlay.rs",
}

# Temporary grandfathered prod sites (to be retired to 0 in Wave E2).
WORLD_TX_GRANDFATHERED: dict[str, int] = {}

AUDIT_SELF_HEALTH_MARKERS = (
    "No such file or directory",
    "missing src/",
    "missing worldgen module",
    "INTEGRITY:",
    "scanned only 0",
)


def check_audit_self_health(output: str) -> list[str]:
    """Return silent-corruption / missing-file markers found in audit output."""
    return [m for m in AUDIT_SELF_HEALTH_MARKERS if m in output]


def _extract_failing_lines(output: str, health_hits: list[str], limit: int = 6) -> list[str]:
    """Pick compact, high-signal failing lines for preflight output."""
    non_empty = [l.rstrip() for l in output.splitlines() if l.strip()]
    needles = ("FAIL", "ERROR", "UNRESOLVED", "BYPASS", "Traceback") + tuple(health_hits)
    flagged = [l for l in non_empty if any(n in l for n in needles)]
    if flagged:
        return flagged[:limit]
    return non_empty[-min(limit, 5) :]


def run_preflight(*, strict_fx: bool = False, as_json: bool = False) -> int:
    """Run all fast (<3s, zero-cargo) workspace checks in parallel with self-health guard."""
    fx_cmd = ["python3", "tools/visual_fx_xray.py"]
    if strict_fx:
        fx_cmd.append("--strict")
    checks = [
        ("file_size", ["python3", "tools/file_size_ratchet.py"]),
        ("cfg_fork", ["python3", "tools/cfg_fork_audit.py"]),
        ("debt", ["bash", "tools/debt_ratchet.sh"]),
        ("lock_nest", ["python3", "tools/lock_nest_audit.py"]),
        ("security", ["python3", "tools/security_invariants_audit.py"]),
        ("docs_link", ["python3", "tools/docs_link_audit.py"]),
        ("gui_xray", ["python3", "tools/gui_parity_xray.py", "--strict"]),
        ("feel_xray", ["python3", "tools/feel_parity_xray.py", "--strict"]),
        ("fx_xray", fx_cmd),
        ("play_debt", ["python3", "tools/megu", "playability-xray", "--strict-debt"]),
        ("world_pin", ["python3", "tools/vanilla_world_facts.py", "--verify-pin"]),
    ]
    t0 = time.monotonic()
    raw_results: dict[str, dict[str, Any]] = {}
    with ThreadPoolExecutor(max_workers=len(checks)) as ex:
        futs = {ex.submit(run_cmd, cmd, 60): name for name, cmd in checks}
        for fut in as_completed(futs):
            name = futs[fut]
            rc, out, dt = fut.result()
            health_hits = check_audit_self_health(out)
            ok = rc == 0 and not health_hits
            raw_results[name] = {
                "name": name,
                "ok": ok,
                "rc": rc,
                "elapsed_ms": round(dt * 1000.0, 1),
                "self_health_hits": health_hits,
                "failing_lines": [] if ok else _extract_failing_lines(out, health_hits),
            }
    elapsed_ms = round((time.monotonic() - t0) * 1000.0, 1)
    ordered = [raw_results[name] for name, _ in checks]
    passed = sum(1 for r in ordered if r["ok"])
    all_ok = passed == len(ordered)

    if as_json:
        print(
            json.dumps(
                {
                    "ok": all_ok,
                    "passed": passed,
                    "total": len(ordered),
                    "elapsed_ms": elapsed_ms,
                    "checks": ordered,
                },
                indent=2,
            )
        )
        return 0 if all_ok else 1

    for r in ordered:
        status = "PASS" if r["ok"] else "FAIL"
        extra = ""
        if r["self_health_hits"]:
            extra = f"  [self-health: {', '.join(r['self_health_hits'])}]"
        elif not r["ok"]:
            extra = f"  [rc={r['rc']}]"
        print(f"{status:<4}  {r['name']:<10}  {r['elapsed_ms']:>6.0f}ms{extra}")
        for line in r["failing_lines"]:
            print(f"      {line}")
    print(f"PREFLIGHT: {passed}/{len(ordered)} PASS ({elapsed_ms:.0f}ms parallel)")
    return 0 if all_ok else 1


def audit_world_tx(idx: dict[str, Any]) -> tuple[bool, list[str], list[dict[str, Any]]]:
    """Audit #9: verify zero production bypasses of the sealed world write funnel."""
    bypasses: list[dict[str, Any]] = []
    funnel_count = 0
    test_count = 0
    for rel, meta in sorted(idx["files"].items()):
        if not rel.startswith("src/"):
            continue
        for w in meta.get("world_writes", []):
            if w["is_test"] or meta["is_test_file"]:
                test_count += 1
                continue
            if rel in WORLD_TX_ALLOWED_FILES:
                funnel_count += 1
            else:
                bypasses.append({"file": rel, **w})

    lines = [
        f"world_tx_audit: funnel={funnel_count}, prod_bypasses={len(bypasses)}, test_only={test_count}"
    ]
    for b in bypasses[:20]:
        lines.append(f"  BYPASS {b['file']}:{b['line']} ({b['method']}): {b['text']}")
    return len(bypasses) == 0, lines, bypasses


def run_parallel_audits(idx: dict[str, Any]) -> tuple[bool, list[str]]:
    audits = [
        ("file_size", ["python3", "tools/file_size_ratchet.py"]),
        ("debt", ["bash", "tools/debt_ratchet.sh"]),
        ("defect", ["python3", "tools/general_defect_audit.py", "--strict"]),
        ("hardcode", ["python3", "tools/hardcode_guard_audit.py"]),
        ("payload", ["python3", "tools/payload_wiring_audit.py", "--strict"]),
        ("cfg_fork", ["python3", "tools/cfg_fork_audit.py"]),
        ("layers", ["python3", "tools/check_layers.py", "tiers"]),
        ("lock_nest", ["python3", "tools/lock_nest_audit.py"]),
        ("security", ["python3", "tools/security_invariants_audit.py"]),
        ("docs_link", ["python3", "tools/docs_link_audit.py"]),
        ("play_debt", ["python3", "tools/megu", "playability-xray", "--strict-debt"]),
        ("world_pin", ["python3", "tools/vanilla_world_facts.py", "--verify-pin"]),
    ]
    total = len(audits) + 2
    t0 = time.monotonic()
    ok = True
    failed: list[str] = []

    wtx_ok, wtx_lines, _ = audit_world_tx(idx)
    if not wtx_ok:
        ok = False
        failed.append("FAIL [world_tx]:\n" + "\n".join(wtx_lines[:10]))

    forbidden = check_forbidden_files(detect_changed_files())
    if forbidden:
        ok = False
        failed.append("FAIL [forbidden_files]:\n  " + "\n  ".join(forbidden[:10]))

    with ThreadPoolExecutor(max_workers=len(audits)) as ex:
        futs = {ex.submit(run_cmd, cmd, 60): name for name, cmd in audits}
        for fut in as_completed(futs):
            name = futs[fut]
            rc, out, _ = fut.result()
            health_hits = check_audit_self_health(out)
            if rc != 0 or health_hits:
                ok = False
                tail = "\n".join(out.strip().splitlines()[-8:])
                reason = f" [self-health: {', '.join(health_hits)}]" if health_hits else ""
                failed.append(f"FAIL [{name}]{reason}:\n{tail}")
    dt = time.monotonic() - t0
    if ok:
        return True, [f"AUDITS {total}/{total} PASS ({dt:.1f}s parallel, world_tx=0 bypasses, forbidden=0)"]
    return False, failed


def detect_changed_files() -> list[str]:
    changed: set[str] = set()
    for cmd in (
        ["git", "diff", "--name-only", "HEAD"],
        ["git", "diff", "--name-only", "--cached"],
        ["git", "ls-files", "--others", "--exclude-standard"],
    ):
        p = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
        if p.returncode == 0:
            for l in p.stdout.splitlines():
                if l.strip():
                    changed.add(l.strip())
    return sorted(changed)


def crate_map_from_cargo() -> tuple[dict[str, str], dict[str, set[str]]]:
    """Return (dir_prefix -> crate_name, crate_name -> direct+transitive workspace dependents)."""
    raw = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT, text=True
    )
    meta = json.loads(raw)
    dir_to_crate: dict[str, str] = {}
    ws_names = {p["name"] for p in meta["packages"]}
    rev_deps: dict[str, set[str]] = {n: set() for n in ws_names}
    for p in meta["packages"]:
        manifest_dir = Path(p["manifest_path"]).parent.relative_to(ROOT).as_posix()
        prefix = "src" if manifest_dir == "." else manifest_dir
        dir_to_crate[prefix] = p["name"]
        for dep in p["dependencies"]:
            if dep["name"] in ws_names:
                rev_deps[dep["name"]].add(p["name"])
    # Transitive closure
    trans: dict[str, set[str]] = {}
    for n in ws_names:
        seen = set()
        stack = list(rev_deps[n])
        while stack:
            cur = stack.pop()
            if cur not in seen:
                seen.add(cur)
                stack.extend(rev_deps.get(cur, ()))
        trans[n] = seen
    return dir_to_crate, trans


def plan_changed_scope(idx: dict[str, Any], changed: list[str]) -> tuple[list[str], bool, list[str]]:
    """Map changed files -> (lib_crates_to_test, need_megu_bin, server_test_filters)."""
    dir_to_crate, trans = crate_map_from_cargo()
    touched_crates: set[str] = set()
    server_filters: set[str] = set()
    for rel in changed:
        if not rel.endswith(".rs") and not rel.endswith("Cargo.toml"):
            continue
        matched = None
        for prefix, cname in sorted(dir_to_crate.items(), key=lambda kv: -len(kv[0])):
            if rel == prefix or rel.startswith(prefix + "/") or (prefix == "src" and rel == "Cargo.toml"):
                matched = cname
                break
        if matched:
            touched_crates.add(matched)
            if matched == "megu" and rel in idx["files"]:
                stem = Path(rel).stem
                if stem not in ("main", "lib", "mod"):
                    server_filters.add(stem)
                for t in idx["files"][rel].get("tests", []):
                    first_mod = t["name"].split("::")[0]
                    if first_mod:
                        server_filters.add(first_mod)

    need_megu = "megu" in touched_crates or any("megu" in trans.get(c, ()) for c in touched_crates)
    lib_crates = sorted(c for c in touched_crates if c != "megu")
    if need_megu and not server_filters:
        server_filters = {"persistence_tests", "main_rs_ops_tests"}
    elif need_megu:
        server_filters.add("persistence_tests")
    return lib_crates, need_megu, sorted(server_filters)[:12]


def build_megu_and_tests(
    env: dict[str, str],
    check_mod_suite: bool,
    profile: str = "dev-fast",
    skip_tests_build: bool = False,
    need_bin: bool = True,
    check_only: bool = False,
) -> tuple[bool, str, str, list[str]]:
    """True 2-phase fail-fast build: cargo check (bin+tests+mod-suite) before LLVM codegen/link."""
    logs: list[str] = []

    # Phase 1a: fast type/borrow/warning check for both bin and tests before linking.
    rc_chk, out_chk, dt_chk = _run_cargo_offline(
        ["cargo", "check", "--profile", profile, "--offline", "--bin", "megu", "--tests", "--message-format=json"],
        240,
        env,
    )
    w_chk = _count_json_warnings(out_chk)
    if rc_chk != 0 or w_chk > 0:
        LOG_PATH.write_text(out_chk, encoding="utf-8")
        return False, "", "", [f"FAIL check bin+tests ({profile}) rc={rc_chk} warns={w_chk} (see {LOG_PATH})"] + _extract_json_errors(out_chk)
    logs.append(f"CHECK bin+tests ({profile}): OK 0 warn ({dt_chk:.1f}s)")

    # Phase 1b: mod-suite feature check before paying for LLVM codegen/link.
    if check_mod_suite:
        rc2, out2, dt2 = _run_cargo_offline(
            ["cargo", "check", "--profile", profile, "--offline", "--bin", "megu", "--features", "mod-suite", "--message-format=json"],
            240,
            env,
        )
        w2 = _count_json_warnings(out2)
        if rc2 != 0 or w2 > 0:
            LOG_PATH.write_text(out2, encoding="utf-8")
            return False, "", "", [f"FAIL mod-suite ({profile}) rc={rc2} warns={w2} (see {LOG_PATH})"] + _extract_json_errors(out2)
        logs.append(f"CHECK mod-suite ({profile}): OK 0 warn ({dt2:.1f}s)")

    if check_only:
        return True, "", "", logs

    # Phase 2a: build server binary (skipped if neither parity nor QA needs it).
    bin_exe = ""
    if need_bin:
        rc, out, dt = _run_cargo_offline(
            ["cargo", "build", "--profile", profile, "--offline", "--bin", "megu", "--message-format=json"],
            300,
            env,
        )
        for l in out.splitlines():
            if l.startswith("{"):
                o = json.loads(l)
                if o.get("reason") == "compiler-artifact" and o.get("target", {}).get("name") == "megu" and not o.get("profile", {}).get("test"):
                    bin_exe = o.get("executable") or bin_exe
        warns = _count_json_warnings(out)
        if rc != 0 or warns > 0 or not bin_exe:
            LOG_PATH.write_text(out, encoding="utf-8")
            return False, "", "", [f"FAIL build bin ({profile}) rc={rc} warns={warns} (see {LOG_PATH})"] + _extract_json_errors(out)
        logs.append(f"BUILD bin ({profile}): OK 0 warn ({dt:.1f}s)")
    else:
        logs.append(f"BUILD bin ({profile}): SKIPPED (--skip-parity --skip-qa)")

    # Phase 2b: build test harness binary unless skipped.
    test_exe = ""
    if not skip_tests_build:
        rc3, out3, dt3 = _run_cargo_offline(
            ["cargo", "test", "--profile", profile, "--offline", "--bin", "megu", "--no-run", "--message-format=json"],
            300,
            env,
        )
        for l in out3.splitlines():
            if l.startswith("{"):
                o = json.loads(l)
                if o.get("reason") == "compiler-artifact" and o.get("target", {}).get("name") == "megu" and o.get("profile", {}).get("test"):
                    test_exe = o.get("executable") or test_exe
        w3 = _count_json_warnings(out3)
        if rc3 != 0 or w3 > 0 or not test_exe:
            LOG_PATH.write_text(out3, encoding="utf-8")
            return False, "", "", [f"FAIL build tests ({profile}) rc={rc3} warns={w3} (see {LOG_PATH})"] + _extract_json_errors(out3)
        logs.append(f"BUILD tests ({profile}): OK 0 warn ({dt3:.1f}s)")
    else:
        logs.append(f"BUILD tests ({profile}): SKIPPED (--skip-tests-build)")

    return True, bin_exe, test_exe, logs


def verify_parity(bin_exe: str, env: dict[str, str], sizes: list[int]) -> tuple[bool, list[str]]:
    logs: list[str] = []
    for n in sizes:
        exp_sha, exp_bytes = SHA256_PARITY[n]
        dump_path = Path(f"/data/tmp/megu-gate-{n}x{n}.bin")
        dump_path.unlink(missing_ok=True)
        p_env = env.copy()
        p_env.update({
            "MEGU_SEED": "4242",
            "MEGU_M3_JOBS": "14",
            "MEGU_POP_JOBS": "14",
            "MEGU_WG_PROFILE": "0",
            "MEGU_WG_DUMP_N": str(n),
            "MEGU_WG_DUMP": str(dump_path),
        })
        rc, _, dt = run_cmd([bin_exe], 180, p_env)
        if rc != 0 or not dump_path.exists():
            return False, logs + [f"FAIL parity {n}x{n}: rc={rc}"]
        sz = dump_path.stat().st_size
        h = hashlib.sha256(dump_path.read_bytes()).hexdigest()
        dump_path.unlink(missing_ok=True)
        if h != exp_sha or sz != exp_bytes:
            return False, logs + [f"FAIL parity {n}x{n}: sha={h} size={sz} (exp {exp_sha} / {exp_bytes})"]
        logs.append(f"PARITY {n}x{n}: EXACT ({sz} B, {dt:.1f}s)")
    return True, logs


def cleanup_test_junk() -> None:
    for junk in ("level.dat", "level.dat_old", "level.dat_new", "world_session.lock"):
        p = ROOT / junk
        if p.exists():
            p.unlink()


def run_gate(
    *,
    changed: bool = False,
    fast: bool = False,
    full: bool = False,
    audits_only: bool = False,
    filters: list[str] | None = None,
    crates: list[str] | None = None,
    profile: str | None = None,
    skip_tests_build: bool = False,
    skip_mod_suite: bool = False,
    skip_parity: bool = False,
    skip_qa: bool = False,
) -> int:
    if fast:
        changed = True
        if profile is None:
            profile = "dev-iter"
        skip_parity = True
        skip_qa = True

    idx, _ = load_or_update_index()
    ok, msgs = run_parallel_audits(idx)
    for m in msgs:
        print(m)
    if not ok or audits_only:
        return 0 if ok else 1

    eff_profile = profile or ("dev-iter" if changed and not full else "dev-fast")
    env = cargo_env()

    need_megu = True
    target_crates = list(crates or [])
    target_filters = list(filters or [])

    if full:
        dir_to_crate, _ = crate_map_from_cargo()
        target_crates = sorted(c for c in dir_to_crate.values() if c != "megu")
        if not target_filters:
            target_filters = ["persistence_tests", "main_rs_ops_tests", "mineshaft_runtime_tests"]
    elif changed:
        diff_files = detect_changed_files()
        auto_crates, need_megu, auto_filters = plan_changed_scope(idx, diff_files)
        tmap = compute_test_map(idx, diff_files)
        target_crates = sorted(set(target_crates) | set(auto_crates))
        if not target_filters:
            target_filters = sorted(set(auto_filters) | set(tmap["megu_filters"]))[:12]
        print(f"SCOPE (--changed): {len(diff_files)} files -> crates={target_crates}, megu={need_megu}, filters={target_filters}")
        if not target_crates and not need_megu:
            print("MEGU_GATE: ALL PASS (no Rust crates modified)")
            return 0
    elif not target_filters:
        target_filters = ["persistence_tests", "main_rs_ops_tests"]

    if target_crates or need_megu:
        print(f"PROFILE: {eff_profile}")

    # 1. Workspace library crates first (fast fail!)
    for crate in target_crates:
        rc, out, dt = _run_cargo_offline(
            ["cargo", "test", "--profile", eff_profile, "--offline", "-p", crate, "--lib", "--", "--test-threads=4"],
            180,
            env,
        )
        summary = next((l for l in reversed(out.splitlines()) if "test result:" in l), f"rc={rc}")
        warns = sum(1 for l in out.splitlines() if l.startswith("warning:"))
        print(f"CRATE [{crate}]: {summary} warn={warns} ({dt:.1f}s)")
        if rc != 0 or warns > 0:
            LOG_PATH.write_text(out, encoding="utf-8")
            print("\n".join(out.splitlines()[-20:]))
            return 1

    # 2. Root megu binary + tests + parity + live QA
    if need_megu:
        ok, bin_exe, test_exe, msgs = build_megu_and_tests(
            env,
            not skip_mod_suite,
            profile=eff_profile,
            skip_tests_build=skip_tests_build,
            need_bin=not (skip_parity and skip_qa),
            check_only=fast,
        )
        for m in msgs:
            print(m)
        if not ok:
            return 1

        if test_exe:
            for pat in target_filters:
                rc, out, dt = run_cmd([test_exe, pat, "--test-threads=1"], 120, env)
                summary = next((l for l in reversed(out.splitlines()) if "test result:" in l), f"rc={rc}")
                print(f"TEST [{pat}]: {summary} ({dt:.1f}s)")
                if rc != 0:
                    LOG_PATH.write_text(out, encoding="utf-8")
                    print("\n".join(out.splitlines()[-20:]))
                    cleanup_test_junk()
                    return 1
            cleanup_test_junk()

        if not skip_parity:
            sizes = [8, 16, 32] if full else [8]
            pok, plogs = verify_parity(bin_exe, env, sizes)
            for l in plogs:
                print(l)
            if not pok:
                return 1

        if not skip_qa:
            qa_cmd = ["python3", "tools/live_invariants_qa.py", "--server-bin", bin_exe]
            if eff_profile == "dev-iter":
                # opt-level=0 Anvil chunk compression takes ~1.9s vs ~31ms in dev-fast;
                # dev-fast / --full keep the strict 1000ms SLA.
                qa_cmd.extend(["--max-save-ms", "5000"])
            rc, out, dt = run_cmd(qa_cmd, 60, env)
            last = next((l for l in reversed(out.splitlines()) if "live_invariants_qa:" in l), f"rc={rc}")
            print(f"QA: {last} ({dt:.1f}s)")
            if rc != 0:
                print("\n".join(out.splitlines()[-15:]))
                return 1

    print("MEGU_GATE: ALL PASS")
    return 0
