#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""End-to-end self-test for Tier S + Tier A low-quota `tools/megu` tooling."""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tools.megu_cli.edit_ops import PATCH_STASH_PATH, apply_patch_ops, build_context_bundle, introspect_signatures
from tools.megu_cli.quota_ops import (
    _apply_rust_fill_from_json,
    _is_forbidden_commit_path,
    classify_commit_buckets,
)


def test_patch_v2_aliases_scoping_hints_and_stash() -> None:
    tmp = ROOT / ".megu-index" / "_self_test_patch.rs"
    tmp.parent.mkdir(parents=True, exist_ok=True)
    try:
        tmp.write_text(
            "fn alpha() -> i32 {\n    let x = 1;\n    x\n}\n\nfn beta() -> i32 {\n    let x = 1;\n    x\n}\n",
            encoding="utf-8",
        )
        rel = tmp.relative_to(ROOT).as_posix()

        # 1. Ambiguous match returns exact line numbers
        rc, lines = apply_patch_ops([{"file": rel, "target": "let x = 1;", "replacement": "let x = 2;"}], dry_run=True)
        assert rc == 1 and "L2" in "\n".join(lines) and "L7" in "\n".join(lines), lines

        # 2. Aliases (`path`/`target`/`replacement`) + `in_symbol` disambiguates cleanly
        rc, lines = apply_patch_ops(
            [{"path": rel, "target": "let x = 1;", "replacement": "let x = 9;", "in_symbol": "beta"}],
            dry_run=False,
        )
        assert rc == 0, lines
        txt = tmp.read_text(encoding="utf-8")
        assert "fn alpha() -> i32 {\n    let x = 1;" in txt
        assert "fn beta() -> i32 {\n    let x = 9;" in txt

        # 3. Failed multi-op returns closest-match hint AND stashes batch for --fix-op
        rc, lines = apply_patch_ops(
            [
                {"file": rel, "old": "let x = 1;", "new": "let x = 10;"},
                {"file": rel, "old": "let x = 999;", "new": "let x = 20;"},
            ],
            dry_run=False,
        )
        joined = "\n".join(lines)
        assert rc == 1, joined
        assert "closest match" in joined and "stashed 2 ops" in joined, joined
        assert PATCH_STASH_PATH.is_file()
    finally:
        tmp.unlink(missing_ok=True)
        PATCH_STASH_PATH.unlink(missing_ok=True)


def test_sig_and_bundle() -> None:
    rc, py_lines = introspect_signatures("tools.gui_parity.megu_daemon", max_lines=30)
    assert rc == 0 and any("WarmMeguDaemon" in l for l in py_lines) and any("def query" in l for l in py_lines), py_lines

    rc, rs_lines = introspect_signatures("client-ui/src/state/ui_state.rs", grep="UiSideEffects|UiCursorShape", max_lines=30)
    assert rc == 0 and any("UiSideEffects" in l for l in rs_lines), rs_lines

    rep = Path("/data/tmp/megu-gui-parity-report.json")
    if rep.is_file():
        rc, j_lines = introspect_signatures(str(rep), max_lines=30)
        assert rc == 0 and any(".ledger:" in l for l in j_lines), j_lines

    b = build_context_bundle(
        [
            "sig:tools.gui_parity.megu_daemon",
            "client-ui/src/state/ui_state.rs:22-55",
            "grep:UiSideEffects@client-ui/src/state",
        ],
        max_lines=60,
    )
    assert len(b) <= 60 and any("WarmMeguDaemon" in l for l in b) and any("UiSideEffects" in l for l in b), b


def test_rust_fill_real_rustc_e0004_and_e0063() -> None:
    with tempfile.TemporaryDirectory(prefix="megu-rust-fill-test-") as td:
        tdp = Path(td)
        rs = tdp / "sample.rs"
        rs.write_text(
            """
#[allow(dead_code)]
enum Cmd {
    Fill,
    Border,
    Gradient { top: u8 },
}

#[allow(dead_code)]
struct Info {
    id: u32,
    layer: u8,
}

fn handle(c: Cmd) -> u8 {
    match c {
        Cmd::Fill => 1,
        Cmd::Border => 2,
    }
}

fn mk() -> Info {
    Info {
        id: 7,
    }
}

fn main() {
    let _ = (handle(Cmd::Fill), mk().id);
}
""".lstrip(),
            encoding="utf-8",
        )
        # Run REAL rustc with JSON output to get authentic E0004 + E0063 diagnostics
        def run_rustc() -> subprocess.CompletedProcess[str]:
            return subprocess.run(
                ["rustc", "--edition", "2021", "--error-format=json", "--emit=metadata", "-o", str(tdp / "out.rmeta"), str(rs)],
                capture_output=True,
                text=True,
                check=False,
            )

        p1 = run_rustc()
        assert p1.returncode != 0
        # Wrap rustc lines as cargo compiler-message envelopes
        cargo_json = "\n".join(
            json.dumps({"reason": "compiler-message", "message": json.loads(l)})
            for l in p1.stderr.splitlines()
            if l.startswith("{")
        )

        # Fill E0004
        rc, out = _apply_rust_fill_from_json(
            cargo_json,
            match_arm="Cmd::Gradient { .. } => 3",
            apply=True,
            root=tdp,
        )
        assert rc == 0 and "1 site(s)" in out[0], out

        # Re-run rustc for E0063
        p2 = run_rustc()
        assert p2.returncode != 0
        cargo_json2 = "\n".join(
            json.dumps({"reason": "compiler-message", "message": json.loads(l)})
            for l in p2.stderr.splitlines()
            if l.startswith("{")
        )
        rc, out2 = _apply_rust_fill_from_json(
            cargo_json2,
            missing_field="layer: 0",
            apply=True,
            root=tdp,
        )
        assert rc == 0 and "1 site(s)" in out2[0], out2

        # Final rustc must compile with 0 errors!
        p3 = run_rustc()
        assert p3.returncode == 0, p3.stderr


def test_commit_buckets_and_forbidden_guard() -> None:
    assert _is_forbidden_commit_path("assets/blocks_1211.json") is not None
    assert _is_forbidden_commit_path("datapacks/vanilla/data/foo.json") is not None
    assert _is_forbidden_commit_path("1.21.1.jar") is not None
    assert _is_forbidden_commit_path("audit/notes.md") is not None
    assert _is_forbidden_commit_path("client-ui/src/draw.rs") is None

    plan = classify_commit_buckets(
        [
            "tools/gui_parity/runner.py",
            "client-ui/src/draw.rs",
            "client-gpu/src/world_env_pass.rs",
            "src/main.rs",
        ]
    )
    names = [b for b, _, _ in plan]
    assert names == [
        "gui_parity_and_low_quota_infra",
        "gui_and_underwater_fixes",
        "server_worldgen_gameplay",
    ], names


def main() -> int:
    tests = [
        ("patch_v2_aliases_scoping_hints_and_stash", test_patch_v2_aliases_scoping_hints_and_stash),
        ("sig_and_bundle", test_sig_and_bundle),
        ("rust_fill_real_rustc_e0004_and_e0063", test_rust_fill_real_rustc_e0004_and_e0063),
        ("commit_buckets_and_forbidden_guard", test_commit_buckets_and_forbidden_guard),
    ]
    for name, fn in tests:
        fn()
        print(f"  [PASS] {name}")
    print(f"MEGU LOW-QUOTA CLI SELF-TEST: {len(tests)}/{len(tests)} PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
