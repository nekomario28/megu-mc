#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fault-injection tests for tools/cargo_test_contract.py.

The contract's reason to exist is the run that reports green while executing
nothing, so every case plants that fault instead of trusting a passing call: a
fake `cargo` on PATH prints the exact output the real harness prints for a
filter that matched no test, and the contract must still refuse it. The fake
also carries the failure shapes cargo's own exit code cannot report (a `FAILED`
summary behind exit 0, a `#[ignore]`d selection, no libtest output at all).

The cases call the tool in-process rather than spawning an interpreter: this
tree's test environment may run under an embedded Python where `sys.executable`
is a launcher that cannot be re-executed, and the fault being injected is the
wrapped command's output, not the interpreter.

Run: python3 tests/cargo_test_contract_test.py
"""

import contextlib
import importlib.util
import io
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "cargo_test_contract.py"
SPEC = importlib.util.spec_from_file_location("cargo_test_contract", TOOL)
contract = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(contract)

ZERO = ("running 0 tests\n\n"
        "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; "
        "finished in 0.00s\n")
TWO = ("running 2 tests\n"
       "test gpu_passes_construct_and_encode ... ok\n"
       "test gpu_renderer_uploads_and_draws ... ok\n\n"
       "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; "
       "finished in 0.31s\n")
FAILED = ("running 1 test\n"
          "test gpu_indirect_draw_matches ... FAILED\n\n"
          "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 8 filtered "
          "out; finished in 0.02s\n")
IGNORED = ("running 1 test\n"
           "test gpu_title_panorama_renders_nonzero_cubemap_pixels ... ignored\n\n"
           "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 8 filtered "
           "out; finished in 0.00s\n")
NO_HARNESS = "   Compiling megu-client-gpu v0.1.0\n    Finished `test` profile\n"
FOCUSED = ["test", "--manifest-path", "client-gpu/Cargo.toml", "--", "gpu_"]


class CargoTestContract(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.marker = self.dir / "ran"
        self.payload = self.dir / "payload.txt"
        self.payload.write_text("")
        # The fake cargo is the fault injector: a POSIX shell script that
        # records its argv (so "the command never started" is provable) and
        # prints the planted harness output instead of running tests.
        self.cargo = self.dir / "cargo"
        self.fake("", 0)

    def fake(self, payload, code=0):
        self.payload.write_text(payload)
        self.cargo.write_text(
            "#!/bin/sh\n"
            f"printf '%s' \"$*\" > {self.marker}\n"
            f"cat {self.payload}\n"
            f"exit {code}\n")
        self.cargo.chmod(0o755)

    def run_contract(self, *options, argv=FOCUSED):
        out, err = io.StringIO(), io.StringIO()
        path = f"{self.dir}{os.pathsep}{os.environ.get('PATH', '')}"
        with mock.patch.dict(os.environ, {"PATH": path}):
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = contract.main([*options, "cargo", *argv])
        return code, out.getvalue(), err.getvalue()

    def test_zero_match_filter_cannot_pass(self):
        self.fake(ZERO)
        code, _, err = self.run_contract("--min-executed", "1")
        self.assertEqual(code, 1, err)
        self.assertIn("0 test(s) executed", err)
        self.assertIn("fewer tests ran than this stage claims", err)
        self.assertTrue(self.marker.exists(), "the wrapped command did not run")

    def test_a_real_selection_passes_and_reports_its_counts(self):
        self.fake(TWO)
        code, out, err = self.run_contract("--min-executed", "2", "--label", "graphics")
        self.assertEqual(code, 0, out + err)
        self.assertIn("PASS graphics: 2 executed (2 passed), 0 ignored", out)

    def test_below_the_declared_bound_is_red(self):
        self.fake(TWO)
        code, _, err = self.run_contract("--min-executed", "3")
        self.assertEqual(code, 1)
        self.assertIn("2 test(s) executed, the contract needs at least 3", err)

    def test_no_libtest_summary_is_not_a_pass(self):
        self.fake(NO_HARNESS)
        code, _, err = self.run_contract()
        self.assertEqual(code, 1)
        self.assertIn("no libtest summary", err)

    def test_failed_summary_behind_a_zero_exit_is_still_red(self):
        self.fake(FAILED)
        code, out, err = self.run_contract()
        self.assertEqual(code, 1)
        self.assertIn("1 test(s) failed", err)
        self.assertIn("test result: FAILED", out)

    def test_wrapped_command_failure_is_reported(self):
        self.fake(NO_HARNESS, code=101)
        code, _, err = self.run_contract()
        self.assertEqual(code, 1)
        self.assertIn("the wrapped command exited 101", err)

    def test_ignored_selection_is_red_when_the_bound_is_zero(self):
        self.fake(IGNORED)
        code, _, err = self.run_contract("--max-ignored", "0")
        self.assertEqual(code, 1)
        self.assertIn("parked with #[ignore]", err)

    def test_filter_must_be_the_one_claimed_and_nothing_runs(self):
        self.fake(TWO)
        code, _, err = self.run_contract("--expect-filter", "net_")
        self.assertEqual(code, 1)
        self.assertIn("--expect-filter", err)
        self.assertFalse(self.marker.exists(),
                         "a wrong filter claim must fail before the run")

    def test_a_contract_of_zero_is_refused(self):
        self.fake(TWO)
        code, _, err = self.run_contract("--min-executed", "0")
        self.assertEqual(code, 2)
        self.assertIn("--min-executed must be >= 1", err)

    def test_many_empty_targets_do_not_add_up_to_a_pass(self):
        # A manifest with 57 test binaries prints one summary per target; a
        # filter can miss every one of them and still sum to 57 green lines.
        self.fake(ZERO * 56 + TWO)
        code, out, err = self.run_contract("--min-executed", "2")
        self.assertEqual(code, 0, out + err)
        self.assertIn("57 target(s)", out)
        self.fake(ZERO * 57)
        code, _, err = self.run_contract("--min-executed", "1")
        self.assertEqual(code, 1)
        self.assertIn("0 test(s) executed", err)

    def test_saved_log_can_be_checked_without_running_cargo(self):
        log = self.dir / "contract.log"
        log.write_text(ZERO)
        code, _, err = self.run_contract("--check-output", str(log),
                                         "--min-executed", "1")
        self.assertEqual(code, 1)
        self.assertIn("0 test(s) executed", err)


if __name__ == "__main__":
    unittest.main()
