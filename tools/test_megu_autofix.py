#!/usr/bin/env python3
"""Unit tests for tools/megu_cli/{autofix,ratify,extract_v2}.py (no cargo invocations)."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from megu_cli.autofix import (
    apply_machine_applicable_from_json,
    check_forbidden_files,
    compute_test_map,
)
from megu_cli.extract_v2 import format_preflight_report, preflight_extract
from megu_cli.playability_xray import format_playability_report, scan_playability
from megu_cli.ratify import (
    parse_debt_ratchet_downs,
    ratify_debt_ratchet,
    ratify_file_size,
    run_ratify,
)


def _compiler_msg(
    level: str,
    message: str,
    file_name: str,
    line_start: int,
    code: str | None = None,
    children: list[dict] | None = None,
) -> str:
    obj = {
        "reason": "compiler-message",
        "message": {
            "level": level,
            "message": message,
            "code": {"code": code} if code else None,
            "spans": [
                {
                    "file_name": file_name,
                    "line_start": line_start,
                    "is_primary": True,
                }
            ],
            "children": children or [],
        },
    }
    return json.dumps(obj)


class TestAutofix(unittest.TestCase):
    def test_apply_machine_applicable_utf8_and_descending(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "sample.rs"
            # Includes multi-byte UTF-8 prefix so byte offsets != char offsets.
            original = '// café\nlet mut x = 1;\nlet mut y = 2;\n'
            target.write_text(original, encoding="utf-8")
            raw = original.encode("utf-8")
            s1 = raw.index(b"mut x")
            s2 = raw.index(b"mut y")

            json_out = "\n".join(
                [
                    json.dumps({"reason": "build-script-executed"}),
                    _compiler_msg(
                        "warning",
                        "variable does not need to be mutable",
                        "sample.rs",
                        2,
                        "unused_mut",
                        children=[
                            {
                                "spans": [
                                    {
                                        "file_name": "sample.rs",
                                        "byte_start": s1,
                                        "byte_end": s1 + 4,
                                        "suggested_replacement": "",
                                        "suggestion_applicability": "MachineApplicable",
                                    }
                                ]
                            }
                        ],
                    ),
                    _compiler_msg(
                        "warning",
                        "variable does not need to be mutable",
                        "sample.rs",
                        3,
                        "unused_mut",
                        children=[
                            {
                                "spans": [
                                    {
                                        "file_name": "sample.rs",
                                        "byte_start": s2,
                                        "byte_end": s2 + 4,
                                        "suggested_replacement": "",
                                        "suggestion_applicability": "MachineApplicable",
                                    }
                                ]
                            }
                        ],
                    ),
                    # Overlapping edit inside s1 must be skipped cleanly.
                    _compiler_msg(
                        "warning",
                        "overlap test",
                        "sample.rs",
                        2,
                        "overlap",
                        children=[
                            {
                                "spans": [
                                    {
                                        "file_name": "sample.rs",
                                        "byte_start": s1 + 1,
                                        "byte_end": s1 + 5,
                                        "suggested_replacement": "NOPE",
                                        "suggestion_applicability": "MachineApplicable",
                                    }
                                ]
                            }
                        ],
                    ),
                    # MaybeIncorrect must never be applied.
                    _compiler_msg(
                        "error",
                        "mismatched types",
                        "sample.rs",
                        2,
                        "E0308",
                        children=[
                            {
                                "spans": [
                                    {
                                        "file_name": "sample.rs",
                                        "byte_start": 0,
                                        "byte_end": 2,
                                        "suggested_replacement": "XX",
                                        "suggestion_applicability": "MaybeIncorrect",
                                    }
                                ]
                            }
                        ],
                    ),
                    # Noise summary line should be filtered out of diagnostics.
                    _compiler_msg("error", "aborting due to 1 previous error", "sample.rs", 0),
                ]
            )

            dry = apply_machine_applicable_from_json(json_out, root, apply=False)
            self.assertEqual(dry["edits_applied"], 0)
            self.assertEqual(dry["edits_candidate"], 2)
            self.assertEqual(dry["errors"], 1)
            self.assertEqual(dry["warnings"], 3)
            self.assertEqual(target.read_text(encoding="utf-8"), original)

            applied = apply_machine_applicable_from_json(json_out, root, apply=True)
            self.assertEqual(applied["edits_applied"], 2)
            self.assertEqual(
                target.read_text(encoding="utf-8"),
                '// café\nlet x = 1;\nlet y = 2;\n',
            )
            self.assertEqual(applied["diagnostics"][-1]["code"], "E0308")
            self.assertEqual(applied["diagnostics"][-1]["location"], "sample.rs:2")

    def test_check_forbidden_files(self) -> None:
        forbidden = [
            "client.jar",
            "libs/server-1.21.1.jar",
            "world/level.dat",
            "world/level.dat_old",
            "world/world_session.lock",
            "world_overlay.bin",
            "data/world_overlay_v2.bin.zst",
            "config_packets.bin",
            "assets/blocks_1211.json",
            "datapacks/vanilla/data/minecraft/tags/block.json",
            "mappings/yarn.tiny",
            "world/region/r.0.0.mca",
            "server.toml",
        ]
        allowed = [
            "src/main.rs",
            "Cargo.toml",
            "tools/megu_cli/autofix.py",
            "assets/README.md",
            "datapacks/custom/pack.mcmeta",
            "docs/server.toml.example",
        ]
        self.assertEqual(check_forbidden_files(forbidden + allowed), sorted(forbidden))

    def test_compute_test_map(self) -> None:
        idx = {
            "files": {
                "core/src/math.rs": {"crate": "core", "is_test_file": False, "defs": [], "tests": []},
                "src/foo/bar.rs": {
                    "crate": "megu",
                    "is_test_file": False,
                    "defs": [{"name": "unique_bar_fn", "is_test": False}],
                    "tests": [{"name": "bar_tests::basic", "line": 40}],
                },
                "src/tests/bar_integration_tests.rs": {
                    "crate": "megu",
                    "is_test_file": True,
                    "defs": [],
                    "tests": [],
                    "prod_idents": ["unique_bar_fn"],
                },
            }
        }
        lib_only = compute_test_map(idx, ["core/src/math.rs", "README.md"])
        self.assertEqual(lib_only, {"crates": ["core"], "megu_filters": [], "skip_megu": True})

        megu_only = compute_test_map(idx, ["src/foo/bar.rs"])
        self.assertFalse(megu_only["skip_megu"])
        self.assertEqual(megu_only["crates"], [])
        self.assertIn("bar", megu_only["megu_filters"])
        self.assertIn("bar_tests", megu_only["megu_filters"])
        self.assertIn("bar_integration_tests", megu_only["megu_filters"])

        mixed = compute_test_map(idx, ["core/src/math.rs", "src/foo/bar.rs"])
        self.assertEqual(mixed["crates"], ["core"])
        self.assertFalse(mixed["skip_megu"])


class TestRatify(unittest.TestCase):
    def test_parse_debt_ratchet_downs(self) -> None:
        sample = "\n".join(
            [
                "ok    wall-clock reads: 1",
                "DOWN  production .unwrap()/.expect() calls in src/: 12, limit 15 - lower the limit to lock the gain in.",
                "DOWN  allow(dead_code) attributes (workspace): 9, limit 10 - lower the limit.",
                "GREW  ignored tests: 2, limit 1",
            ]
        )
        downs = parse_debt_ratchet_downs(sample)
        self.assertEqual(
            downs,
            [
                ("production .unwrap()/.expect() calls in src/", 12, 15),
                ("allow(dead_code) attributes (workspace)", 9, 10),
            ],
        )

    def test_ratify_debt_ratchet_apply_and_dry_run(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tools = root / "tools"
            tools.mkdir()
            script = tools / "debt_ratchet.sh"
            orig = 'report "production .unwrap()/.expect() calls in src/" \\\n  "$(count_prod_unwraps)" 15 \\\n  "msg"\n'
            script.write_text(orig, encoding="utf-8")
            fake_out = "DOWN  production .unwrap()/.expect() calls in src/: 11, limit 15 - lower\n"

            rc, ch = ratify_debt_ratchet(root, apply=False, output=fake_out)
            self.assertEqual(rc, 0)
            self.assertEqual(ch, ["debt_ratchet: prod_unwraps 15 -> 11"])
            self.assertEqual(script.read_text(encoding="utf-8"), orig)

            # Never raise even if fake output claims a lower file limit.
            higher_out = "DOWN  production .unwrap()/.expect() calls in src/: 20, limit 25 - lower\n"
            _, ch_hi = ratify_debt_ratchet(root, apply=True, output=higher_out)
            self.assertEqual(ch_hi, [])
            self.assertIn('"$(count_prod_unwraps)" 15', script.read_text(encoding="utf-8"))

            rc, ch = ratify_debt_ratchet(root, apply=True, output=fake_out)
            self.assertEqual(rc, 0)
            self.assertIn('"$(count_prod_unwraps)" 11', script.read_text(encoding="utf-8"))

    def test_ratify_file_size_monotonic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            (root / "tools").mkdir()
            (root / "src/shrunk.rs").write_text("fn a() {}\n" * 2700, encoding="utf-8")
            (root / "src/below.rs").write_text("fn b() {}\n" * 2000, encoding="utf-8")
            bp = root / "tools" / "file_size_ratchet_baseline.json"
            payload = {
                "max_new_file_lines": 2500,
                "grandfathered": {
                    "src/shrunk.rs": 3000,
                    "src/below.rs": 2600,
                },
            }
            bp.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

            rc, ch = ratify_file_size(root, apply=False)
            self.assertEqual(rc, 0)
            self.assertEqual(len(ch), 2)
            self.assertEqual(json.loads(bp.read_text(encoding="utf-8"))["grandfathered"]["src/shrunk.rs"], 3000)

            rc, _ = ratify_file_size(root, apply=True)
            self.assertEqual(rc, 0)
            updated = json.loads(bp.read_text(encoding="utf-8"))["grandfathered"]
            self.assertEqual(updated, {"src/shrunk.rs": 2700})

    def test_run_ratify_dry_run_compact(self) -> None:
        rc, lines = run_ratify(apply=False)
        self.assertIn(rc, (0, 1))
        self.assertLessEqual(len(lines), 15)
        self.assertTrue(lines[0].startswith("ratify (DRY-RUN):"))


class TestExtractV2(unittest.TestCase):
    def test_preflight_on_real_src_file(self) -> None:
        report = preflight_extract("src/effects.rs", "core", split_tests_over=1200)
        self.assertTrue(report["exists"])
        self.assertGreater(report["lines"], 1200)
        self.assertTrue(report["needs_test_split"])
        self.assertTrue(report["test_mods"])
        self.assertIn("world_guard", report["host_test_symbols"])
        self.assertIn("client_pair", report["host_test_symbols"])
        formatted = format_preflight_report(report)
        self.assertLessEqual(len(formatted), 25)
        self.assertTrue(formatted[0].startswith("preflight: src/effects.rs -> core"))

    def test_preflight_vanilla_data_cfg_blocker(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            (root / "dst").mkdir()
            (root / "src/mod_a.rs").write_text(
                "\n".join(
                    [
                        "use crate::foo::Bar;",
                        "#[cfg(megu_vanilla_data)]",
                        "pub fn load_vanilla() {}",
                        "#[cfg(test)]",
                        "mod tests {",
                        "    fn t() { let _g = global_world_test_guard(); }",
                        "}",
                    ]
                )
                + "\n",
                encoding="utf-8",
            )
            r_blocked = preflight_extract("src/mod_a.rs", "dst", split_tests_over=2200, root=root)
            self.assertFalse(r_blocked["dst_has_megu_vanilla_data"])
            self.assertEqual(len(r_blocked["vanilla_data_blockers"]), 1)
            self.assertEqual(r_blocked["vanilla_data_blockers"][0]["line"], 2)
            self.assertIn("foo::Bar", r_blocked["crate_refs"])
            self.assertEqual(r_blocked["host_test_symbols"], {"global_world_test_guard": [6]})
            self.assertLessEqual(len(format_preflight_report(r_blocked)), 25)

            (root / "dst/build.rs").write_text(
                'fn main() { println!("cargo:rustc-cfg=megu_vanilla_data"); }\n',
                encoding="utf-8",
            )
            r_ok = preflight_extract("src/mod_a.rs", "dst", split_tests_over=2200, root=root)
            self.assertTrue(r_ok["dst_has_megu_vanilla_data"])
            self.assertEqual(r_ok["vanilla_data_blockers"], [])


class TestPlayabilityXray(unittest.TestCase):
    def test_scan_playability_synthetic(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pe_dir = root / "client-gpu/src/live_session/play_events"
            pe_dir.mkdir(parents=True)
            app_dir = root / "client-app/src"
            app_dir.mkdir(parents=True)
            (app_dir / "world.rs").write_text(
                "\n".join(
                    [
                        "fn handle(ev: PlayEvent) {",
                        "    match ev {",
                        "        PlayEvent::Handled { .. } => self.do_work(),",
                        "        PlayEvent::EmptyInWorld { .. } => {}",
                        "        _ => {}",
                        "    }",
                        "}",
                    ]
                )
                + "\n",
                encoding="utf-8",
            )
            (pe_dir / "mod.rs").write_text(
                "\n".join(
                    [
                        "// DEBT: missing overlay pass (OVL-9)",
                        "fn dispatch(ev: PlayEvent) {",
                        "    let _ = note_banner_pattern_layers(1);",
                        "    match ev {",
                        "        PlayEvent::Handled { .. } => {}",
                        "        PlayEvent::OrphanEvent { .. } => {}",
                        "        PlayEvent::EmptyInWorld { .. } => {}",
                        "    }",
                        "}",
                        "#[cfg(test)]",
                        "mod tests {",
                        "    // TODO(ignore-in-test): should not count",
                        "    fn t() { let _ = EntityMetaValue::Skipped; }",
                        "}",
                    ]
                )
                + "\n",
                encoding="utf-8",
            )
            rep = scan_playability(root)
            self.assertEqual(rep["counts"]["debt_markers"], 1)
            self.assertEqual(rep["counts"]["observable_drops"], 1)
            self.assertEqual(
                [x["variant"] for x in rep["silent_play_event_noops"]],
                ["OrphanEvent", "EmptyInWorld"],
            )
            formatted = format_playability_report(rep, limit=8)
            self.assertLessEqual(len(formatted), 35)
            self.assertTrue(formatted[0].startswith("playability-xray:"))

    def test_scan_playability_real_repo_smoke(self) -> None:
        rep = scan_playability()
        self.assertGreater(rep["files_scanned"], 100)
        self.assertLess(rep["elapsed_ms"], 10000.0)
        self.assertLessEqual(len(format_playability_report(rep)), 35)


if __name__ == "__main__":
    unittest.main()
