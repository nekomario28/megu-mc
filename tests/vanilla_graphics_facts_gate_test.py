#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fault-injection tests for tools/vanilla_graphics_facts_gate.py.

The gate exists because the hardcode guard's `vanilla_identifier_table` rule
reads its vocabulary from a gitignored local artifact: without the artifact the
rule is off, and before this gate "off" was indistinguishable from "nothing to
report". Each case plants one of those states and requires the gate to name it,
including the two that must stay green (the public clean-room checkout, and a
fresh artifact that matches its pin).

The one case that needs Mojang data (a pinned jar with no artifact) skips with
a printed reason when the jar is absent, exactly like the generator parity tests.

Run: python3 tests/vanilla_graphics_facts_gate_test.py
"""

import contextlib
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "vanilla_graphics_facts_gate.py"
sys.path.insert(0, str(ROOT / "tools"))
import vanilla_graphics_facts as generator  # noqa: E402

SPEC = importlib.util.spec_from_file_location("facts_gate", TOOL)
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)

ARTIFACT = "assets/vanilla_graphics_facts_1211.json"
PIN = "tools/vanilla_graphics_facts.pin.json"
MINIMAL = {"jar_sha1": generator.CLIENT_JAR_SHA1,
           "mob_effects": {"entries": [{"id": "speed"}]},
           "dyes": {"order": ["white"]}}


class FactsGate(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def write_artifact(self, facts, pin_digest=None):
        rendered = json.dumps(facts, indent=2) + "\n"
        artifact = self.root / ARTIFACT
        artifact.parent.mkdir(parents=True, exist_ok=True)
        artifact.write_text(rendered)
        digest = pin_digest or hashlib.sha256(rendered.encode()).hexdigest()
        pin = self.root / PIN
        pin.parent.mkdir(parents=True, exist_ok=True)
        pin.write_text(json.dumps({"artifact_sha256": digest,
                                   "artifact_bytes": len(rendered.encode()),
                                   "jar_sha1": generator.CLIENT_JAR_SHA1}))

    def run_gate(self, *options):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = gate.main(["--root", str(self.root), *options])
        return code, out.getvalue(), err.getvalue()

    def test_absent_artifact_without_the_pinned_jar_is_a_loud_pass(self):
        code, out, err = self.run_gate("--jar", str(self.root / "no-jar.jar"))
        self.assertEqual(code, 0, out + err)
        self.assertIn("PASS", out)
        self.assertIn("vanilla_identifier_table", out)
        self.assertIn("NOTICE", out)
        self.assertIn("clean-room", out)

    def test_absent_artifact_with_the_pinned_jar_fails(self):
        jar = generator.DEFAULT_JAR
        if not gate.pinned_jar_available(jar):
            self.skipTest(f"pinned client jar absent ({jar}): the state this case "
                          "plants needs the real input")
        code, out, _ = self.run_gate()
        self.assertEqual(code, 1, out)
        self.assertIn("vanilla_identifier_table", out)
        self.assertIn("--fix", out)

    def test_a_fresh_artifact_matching_its_pin_passes(self):
        self.write_artifact(MINIMAL)
        code, out, err = self.run_gate()
        self.assertEqual(code, 0, out + err)
        self.assertIn("vocabulary 2", out)

    def test_a_stale_artifact_fails(self):
        self.write_artifact(MINIMAL, pin_digest="0" * 64)
        code, out, _ = self.run_gate()
        self.assertEqual(code, 1)
        self.assertIn("stale or hand", out)

    def test_an_artifact_from_another_jar_fails(self):
        self.write_artifact({**MINIMAL, "jar_sha1": "0" * 40})
        code, out, _ = self.run_gate()
        self.assertEqual(code, 1)
        self.assertIn("not the pinned", out)

    def test_an_artifact_without_a_vocabulary_fails(self):
        self.write_artifact({"jar_sha1": generator.CLIENT_JAR_SHA1})
        code, out, _ = self.run_gate()
        self.assertEqual(code, 1)
        self.assertIn("no usable vocabulary", out)

    def test_unreadable_artifact_is_a_fail_closed_error(self):
        artifact = self.root / ARTIFACT
        artifact.parent.mkdir(parents=True)
        artifact.write_text("{not json")
        code, _, err = self.run_gate()
        self.assertEqual(code, 2)
        self.assertIn("unreadable", err)

    def test_an_absent_pin_is_not_a_pass(self):
        artifact = self.root / ARTIFACT
        artifact.parent.mkdir(parents=True)
        artifact.write_text(json.dumps(MINIMAL))
        code, out, _ = self.run_gate()
        self.assertEqual(code, 1)
        self.assertIn("unpinned", out)

    def test_live_repository_passes(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = gate.main([])
        self.assertEqual(code, 0, out.getvalue() + err.getvalue())


if __name__ == "__main__":
    unittest.main()
