#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for tools/native_launcher_qa.py.

The harness is the only place the release pipeline proves that the shipped
`megu-installer` can install *and* atomically upgrade a launcher profile on a
real host, so its own validators need a guard: `--self-test` must pass against a
contract-faithful installer and must fail for every defect class it exists for.

The negative controls below are asserted by name, not by exit status alone, so a
regression that stops detecting one class (a tampered `-Dmegu.clientSha256` pin,
a dropped foreign `"vanilla"` profile, surviving `megu-runtime/` clutter, or a
leftover `.megu-tmp-*` file) is pinpointed instead of hiding behind the others.
"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "native_launcher_qa.py"
WORKFLOW = ROOT / ".github" / "workflows" / "release.yml"
MAX_BOOTSTRAP_JAR_BYTES = 32 * 1024

# Every sabotage class the fake installer can inject, and the scenario that has
# to catch it.
SABOTAGE_CONTROLS = (
    ("tamper-sha-pin", "client-install-and-upgrade"),
    ("drop-vanilla-profile", "client-install-and-upgrade"),
    ("keep-legacy", "client-install-and-upgrade"),
    ("leftover-tmp", "client-install-and-upgrade"),
    ("tamper-sha-pin", "prism-install-and-upgrade"),
)


def load_tool():
    """Import the harness so its contracts can be driven directly."""
    import importlib.util

    spec = importlib.util.spec_from_file_location("native_launcher_qa", TOOL)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def run_tool(*args, cwd=None):
    return subprocess.run(
        [sys.executable, str(TOOL), *args],
        capture_output=True,
        text=True,
        timeout=600,
        check=False,
        cwd=None if cwd is None else str(cwd),
    )


class SelfTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.result = run_tool("--self-test")
        cls.output = cls.result.stdout + cls.result.stderr

    def test_self_test_passes(self):
        self.assertEqual(self.result.returncode, 0, self.output)
        self.assertIn("native launcher QA self-test: PASS", self.output)

    def test_faithful_installer_passes_every_scenario(self):
        # A harness that only knows how to fail proves nothing: the good run has
        # to exercise all three scenarios against the stand-in installer.
        for scenario in ("client-install-and-upgrade", "prism-install-and-upgrade",
                         "staged-payload-executable-sanity"):
            with self.subTest(scenario=scenario):
                self.assertIn(f"self-test: ok - scenario {scenario}: PASS", self.output)

    def test_every_sabotage_class_is_caught(self):
        for sabotage, scenario in SABOTAGE_CONTROLS:
            with self.subTest(sabotage=sabotage, scenario=scenario):
                self.assertIn(
                    f"self-test: ok - sabotage {sabotage} caught by {scenario}",
                    self.output,
                )

    def test_a_run_without_network_or_user_state(self):
        source = TOOL.read_text(encoding="utf-8")
        # The install lane must be hermetic: no auto-fetch, no real home, no
        # inherited vanilla-jar override, and the multiplayer-only switch that
        # keeps runtime data (and therefore singleplayer capture) out of the way.
        for token in ("MEGU_NO_AUTO_FETCH", "MEGU_HEADLESS", "USERPROFILE",
                      "APPDATA", "TMPDIR", "--no-runtime-data"):
            with self.subTest(token=token):
                self.assertIn(token, source)
        # The harness consumes prebuilt artifacts only: no build tool may be
        # invoked from it (the lane rules forbid compiling in a delegated lane,
        # and CI already built these binaries in the step above).
        offenders = [token for token in ("cargo build", "cargo test", "rustc ")
                     if token in source]
        self.assertEqual([], offenders)


class SyntheticJar(unittest.TestCase):
    def test_written_jar_is_a_valid_bootstrapper_shape(self):
        with tempfile.TemporaryDirectory() as tmp:
            jar = Path(tmp) / "megu-bootstrapper.jar"
            result = run_tool("--write-synthetic-jar", str(jar))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue(jar.is_file())
            self.assertLess(jar.stat().st_size, MAX_BOOTSTRAP_JAR_BYTES)
            self.assertTrue(zipfile.is_zipfile(jar))
            with zipfile.ZipFile(jar) as archive:
                self.assertIn("META-INF/MANIFEST.MF", archive.namelist())
                manifest = archive.read("META-INF/MANIFEST.MF").decode()
            self.assertIn("Main-Class: net.megu.launcher.Main", manifest)


class InputValidation(unittest.TestCase):
    def test_missing_arguments_are_a_usage_error(self):
        result = run_tool("--installer", str(TOOL))
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("--client-bin", result.stderr)

    def test_nonexistent_artifacts_fail_before_any_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "absent"
            result = run_tool(
                "--installer", str(missing),
                "--client-bin", str(missing),
                "--server-bin", str(missing),
                "--bootstrap-jar", str(missing),
                "--sandbox", str(Path(tmp) / "sandbox"),
            )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("--installer does not exist", result.stderr)

    def test_bootstrap_jar_must_be_a_real_jar(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            installer = base / "megu-installer"
            installer.write_bytes(b"#!/bin/sh\nexit 0\n")
            installer.chmod(0o755)
            payload = base / "megu-client-gpu"
            payload.write_bytes(b"client")
            payload.chmod(0o755)
            server = base / "megu"
            server.write_bytes(b"server")
            server.chmod(0o755)
            not_a_jar = base / "megu-bootstrapper.jar"
            not_a_jar.write_bytes(b"definitely not a zip archive")
            result = run_tool(
                "--installer", str(installer),
                "--client-bin", str(payload),
                "--server-bin", str(server),
                "--bootstrap-jar", str(not_a_jar),
                "--sandbox", str(base / "sandbox"),
            )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("not a readable jar", result.stderr)


class ScratchRoot(unittest.TestCase):
    def test_tmpdir_wins_over_the_disk_backed_fallback(self):
        module = load_tool()
        previous = os.environ.get("TMPDIR")
        os.environ["TMPDIR"] = str(Path(tempfile.gettempdir()) / "megu-qa-scratch-probe")
        try:
            self.assertEqual(str(module.scratch_root()),
                             os.environ["TMPDIR"])
        finally:
            if previous is None:
                os.environ.pop("TMPDIR", None)
            else:
                os.environ["TMPDIR"] = previous

    def test_fallback_prefers_the_disk_backed_root(self):
        # tools/tmp_hygiene.sh fails a bare tmpfs scratch path; the convention
        # line is what keeps this tool inside the shape it enforces.
        source = TOOL.read_text(encoding="utf-8")
        self.assertIn('os.environ.get("TMPDIR")', source)
        self.assertIn('"/data/tmp"', source)
        self.assertIn("tempfile.gettempdir()", source)


@unittest.skipIf(os.name == "nt", "the fake installer stand-in runs via a POSIX shebang")
class LiveRunAgainstStandIn(unittest.TestCase):
    """End-to-end exercise of the CLI, report, and JSON contract.

    Windows has no way to exec a bare `.py` installer path the way a real
    `megu-installer.exe` runs, so there the tool's `--self-test` (which routes
    the stand-in through `sys.executable`) covers the same matrix.
    """

    def test_good_install_reports_pass_and_emits_json(self):
        module = load_tool()
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            fake = module.write_fake_installer(base / "bin" / "megu-installer")
            build = base / "build"
            build.mkdir()
            client = build / "megu-client-gpu"
            client.write_bytes(b"MZ built client payload\n")
            client.chmod(0o755)
            server = build / "megu"
            server.write_bytes(b"MZ built server payload\n")
            server.chmod(0o755)
            jar = module.write_synthetic_jar(base / "megu-bootstrapper.jar")
            result = run_tool(
                "--installer", str(fake),
                "--client-bin", str(client),
                "--server-bin", str(server),
                "--bootstrap-jar", str(jar),
                "--sandbox", str(base / "sandbox"),
                "--json",
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            report = json.loads(result.stdout)
            self.assertTrue(report["ok"])
            self.assertEqual(
                {entry["name"] for entry in report["scenarios"]},
                {"client-install-and-upgrade", "prism-install-and-upgrade",
                 "staged-payload-executable-sanity"},
            )

    def test_relative_input_paths_are_resolved_against_the_caller_cwd(self):
        # release.yml calls the harness from the repository root with relative
        # paths, while every install runs with `cwd=<sandbox>`. An unresolved
        # relative `--client-bin` therefore points *inside* the sandbox and the
        # installer dies with ENOENT on staged payloads. All five path inputs
        # must be absolutized on the way in, so the exact CI command line passes
        # from any working directory.
        module = load_tool()
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            module.write_fake_installer(base / "bin" / "megu-installer")
            build = base / "build"
            build.mkdir()
            client = build / "megu-client-gpu"
            client.write_bytes(b"MZ built client payload\n")
            client.chmod(0o755)
            server = build / "megu"
            server.write_bytes(b"MZ built server payload\n")
            server.chmod(0o755)
            module.write_synthetic_jar(base / "megu-bootstrapper.jar")
            result = run_tool(
                "--installer", "bin/megu-installer",
                "--client-bin", "build/megu-client-gpu",
                "--server-bin", "build/megu",
                "--bootstrap-jar", "megu-bootstrapper.jar",
                "--sandbox", "sandbox",
                "--json",
                cwd=base,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            report = json.loads(result.stdout)
            self.assertTrue(report["ok"], result.stdout)
            self.assertEqual(
                {entry["name"]: entry["status"] for entry in report["scenarios"]},
                {"client-install-and-upgrade": "PASS",
                 "prism-install-and-upgrade": "PASS",
                 "staged-payload-executable-sanity": "PASS"},
                result.stdout,
            )
            # The report's own sandbox path is absolute, which is the property
            # the installer's `cwd` depends on.
            self.assertTrue(Path(report["sandbox"]).is_absolute(), report["sandbox"])

    def test_relative_payload_and_sandbox_paths_reach_the_installer_absolute(self):
        # The live CI failure this guards, quoted from the beta.16 release run:
        # on the runner `tempfile.mkdtemp(dir='launcher-qa/sandbox')` handed back
        # the joined *relative* directory (`native launcher QA: sandbox
        # launcher-qa/sandbox/megu-native-qa-<id>`), so the sandbox and every
        # payload derived from it stayed relative to the checkout root.
        # `megu-installer` then ran with `cwd=<sandbox>` and re-resolved its own
        # relative `--minecraft-dir` / `--client-bin` from inside it, dying on a
        # doubled sandbox prefix: "cannot stage launcher-qa/sandbox/<id>/client/
        # .minecraft/bin/megu-client-gpu: No such file or directory (os error
        # 2)". Emulate exactly that: relative arguments from the "checkout",
        # child cwd inside the sandbox, all three scenarios must still pass.
        module = load_tool()
        results = []
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            fake = module.write_fake_installer(base / "bin" / "megu-installer")
            source = base / "build"
            source.mkdir()
            client = source / "megu-client-gpu"
            client.write_bytes(b"MZ built client payload\n")
            client.chmod(0o755)
            server = source / "megu"
            server.write_bytes(b"MZ built server payload\n")
            server.chmod(0o755)
            module.write_synthetic_jar(base / "megu-bootstrapper.jar")

            checkout = os.getcwd()
            os.chdir(base)
            try:
                previous = module.stage_previous_release("payloads/previous")
                build = module.stage_build(
                    "payloads/build", "build/megu-client-gpu", "build/megu",
                    "megu-bootstrapper.jar")
                ctx = module.Ctx([sys.executable, str(fake)], "sandbox",
                                 previous, build)
                self.assertTrue(ctx.sandbox.is_absolute(), ctx.sandbox)
                for path in (previous.client, previous.server, previous.jar,
                             build.client, build.server, build.jar):
                    with self.subTest(path=str(path)):
                        self.assertTrue(Path(path).is_absolute(), path)
                results = module.run_matrix(ctx)
            finally:
                os.chdir(checkout)
        self.assertEqual(
            {name: status for name, status, _problems in results},
            {"client-install-and-upgrade": "PASS",
             "prism-install-and-upgrade": "PASS",
             "staged-payload-executable-sanity": "PASS"},
        )


class WorkflowWiring(unittest.TestCase):
    def test_release_workflow_runs_the_qa_on_native_desktop_lanes(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("tools/native_launcher_qa.py", workflow)
        self.assertIn(
            "if: matrix.kind == 'desktop' && matrix.rust_target == ''", workflow)


if __name__ == "__main__":
    unittest.main(verbosity=2)
