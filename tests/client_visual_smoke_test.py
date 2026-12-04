#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fail-closed tests for `tools/client_visual_smoke.py`.

The CLIENT-VISUAL-SMOKE harness is only worth gating on if a wrong receipt is
impossible to mistake for a passing one, so this file pins two things:

* the contract cannot drift — `SCENES` must name exactly the scenes the Rust
  writer reports and require metric keys the Rust writer actually emits
  (a scene renamed on one side and not the other fails here, hermetically),
* the validator's own self-test passes: every planted failure shape —
  missing scene, failed status, malformed JSON, wrong schema, missing or
  below-floor or non-numeric metric, undeclared fragment, software
  rasteriser, missing adapter identity, failed/stale capture — is rejected,
  and the `--run` wiring (cargo_memsafe wrapper, `MEGU_REQUIRE_GPU=1`,
  `MEGU_VISUAL_SMOKE_REPORT`) is proven through an injected runner without
  Cargo or a GPU.

Run: python3 tests/client_visual_smoke_test.py
"""

import contextlib
import io
import json
from pathlib import Path
import re
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import client_visual_smoke as smoke  # noqa: E402  (path set above)

RUST_SOURCE = ROOT / "client-gpu/tests/client_visual_smoke_tests.rs"


class SceneContractSyncTests(unittest.TestCase):
    """The Python `SCENES` table must mirror what the Rust writer emits."""

    @classmethod
    def setUpClass(cls):
        cls.text = RUST_SOURCE.read_text(encoding="utf-8")

    def test_rust_source_exists(self):
        self.assertTrue(RUST_SOURCE.is_file(), f"missing {RUST_SOURCE}")

    def test_scene_names_match_report_calls(self):
        names = re.findall(r'report_scene\(\s*"([a-z_]+)"', self.text)
        self.assertEqual(
            set(names),
            set(smoke.SCENE_ORDER),
            "SCENES and the Rust report_scene calls disagree — a scene "
            "renamed on one side leaves the other asserting nothing",
        )

    def test_every_scene_has_exactly_one_report_call(self):
        for scene in smoke.SCENE_ORDER:
            count = len(re.findall(rf'report_scene\(\s*"{scene}"', self.text))
            self.assertEqual(
                count, 1, f"scene {scene} has {count} report_scene calls"
            )

    def test_required_and_floor_metrics_are_emitted(self):
        for scene in smoke.SCENE_ORDER:
            match = re.search(
                rf'report_scene\(\s*"{scene}"(.*?)\n    \);',
                self.text,
                re.DOTALL,
            )
            self.assertIsNotNone(match, f"no report_scene block for {scene}")
            block = match.group(1)
            emitted = set(re.findall(r'\(\s*"([a-z_0-9]+)"\s*,', block))
            contract = smoke.SCENES[scene]
            for key in contract["required"]:
                self.assertIn(
                    key,
                    emitted,
                    f"{scene}: required metric {key!r} is not emitted by "
                    "the Rust scene",
                )
            for key in contract["minimums"]:
                self.assertIn(
                    key,
                    emitted,
                    f"{scene}: floored metric {key!r} is not emitted by "
                    "the Rust scene",
                )

    def test_gpu_scenes_emit_an_adapter(self):
        # Every adapter-required scene must hand the validator an adapter
        # string, or the software-rasteriser check has nothing to read.
        for scene in smoke.SCENE_ORDER:
            if not smoke.SCENES[scene]["adapter_required"]:
                continue
            match = re.search(
                rf'report_scene\(\s*"{scene}"(.*?)\n    \);',
                self.text,
                re.DOTALL,
            )
            self.assertIsNotNone(match)
            self.assertIn(
                "adapter",
                match.group(1),
                f"{scene}: GPU scene does not pass an adapter to "
                "report_scene",
            )


class ValidatorSelfTestTests(unittest.TestCase):
    def test_self_test_passes(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = smoke.self_test()
        self.assertEqual(code, 0, buffer.getvalue())


class ReceiptShapeTests(unittest.TestCase):
    def test_check_report_receipt_shape(self):
        with tempfile.TemporaryDirectory(prefix="megu-smoke-test-") as tmp:
            receipt = smoke.check_report(Path(tmp) / "absent")
        self.assertEqual(receipt["schema"], smoke.SCHEMA)
        self.assertEqual(receipt["mode"], "check")
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertIn("report_dir_missing", {
            f["code"] for f in receipt["findings"] if f["severity"] == "error"
        })
        self.assertEqual(receipt["scenes"], {})

    def test_write_receipt_is_stable_json(self):
        receipt = smoke.check_report("/nonexistent-smoke-dir")
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            smoke.write_receipt(receipt, "-")
        parsed = json.loads(buffer.getvalue())
        self.assertEqual(parsed["schema"], smoke.SCHEMA)
        self.assertEqual(parsed["verdict"], "FAIL")


if __name__ == "__main__":
    unittest.main()
