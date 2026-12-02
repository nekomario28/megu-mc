#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for tools/tmp_hygiene.sh.

Two failure modes this holds down, because either one makes the guard decorative:

* It must fail on the shape that filled the host's 6 GiB /tmp tmpfs - a script that
  writes its scratch to a hardcoded `/tmp/...` path - and must pass on the tree after
  the fix. A guard that only passes proves nothing about the defect.
* `--clean` must delete this repository's own stale scratch and nothing else: not a
  fresh entry, not an unrelated stale file, not a fifo or a socket that happens to
  carry an allowlisted name.

The synthetic trees are driven through `--tools` / `--root`, so the checks run against
real directories rather than a description of them.
"""
import os
import shutil
import socket
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "tmp_hygiene.sh"
STALE_SECONDS = 48 * 3600


def run(*args, **kwargs):
    return subprocess.run(["bash", str(SCRIPT), *args], capture_output=True,
                          text=True, **kwargs)


def age(path, seconds):
    """Set path's mtime to `seconds` in the past."""
    stamp = os.stat(path).st_mtime - seconds
    os.utime(path, (stamp, stamp))


class ShapeCheck(unittest.TestCase):
    def test_active_tools_tree_passes(self):
        # --max-pct 100 isolates the shape check from how full this host's /tmp happens
        # to be: the percentage is reported either way, but the pass/fail here is about
        # hardcoded scratch paths.
        result = run("--check", "--max-pct", "100")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("shape OK", result.stdout)
        self.assertIn("/tmp at", result.stdout)

    def test_hardcoded_tmp_scratch_default_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp) / "tools"
            tools.mkdir()
            (tools / "bad_fixture.sh").write_text(
                '#!/usr/bin/env bash\nset -euo pipefail\nDIR="/tmp/foo"\nmkdir -p "$DIR"\n',
                encoding="utf-8")
            result = run("--check", "--tools", str(tools), "--max-pct", "100")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("VIOLATION", result.stdout)
        self.assertIn("bad_fixture.sh", result.stdout)
        self.assertIn("TMP_ROOT=", result.stdout)

    def test_tmpdir_with_tmpfs_fallback_is_also_caught(self):
        # `${TMPDIR:-/tmp}/x` honors TMPDIR but still lands in the tmpfs on a host that
        # does not set it, which is the shape two scripts were fixed from.
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp) / "tools"
            tools.mkdir()
            (tools / "fallback.py").write_text(
                'import os\nWORK = os.path.join(os.environ.get("TMPDIR", "/tmp"), "x")\n',
                encoding="utf-8")
            result = run("--check", "--tools", str(tools), "--max-pct", "100")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("fallback.py", result.stdout)

    def test_convention_shape_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp) / "tools"
            tools.mkdir()
            (tools / "good.sh").write_text(
                '#!/usr/bin/env bash\nset -euo pipefail\n'
                'TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"\n'
                'DIR="$TMP_ROOT/carverfix-x"\n',
                encoding="utf-8")
            (tools / "good.py").write_text(
                'import os\nimport tempfile\nfrom pathlib import Path\n'
                'def tmp_root():\n'
                '    return Path(os.environ.get("TMPDIR") or ("/data/tmp" if Path("/data/tmp").is_dir()\n'
                '                                             else tempfile.gettempdir()))\n',
                encoding="utf-8")
            result = run("--check", "--tools", str(tools), "--max-pct", "100")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("shape OK", result.stdout)

    def test_comments_about_the_tmpfs_are_not_violations(self):
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp) / "tools"
            tools.mkdir()
            (tools / "documented.sh").write_text(
                '#!/usr/bin/env bash\n# /tmp is a small tmpfs on this host.\n'
                'echo "no scratch here"\n',
                encoding="utf-8")
            result = run("--check", "--tools", str(tools), "--max-pct", "100")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_archive_is_not_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp) / "tools"
            archive = tools / "archive"
            archive.mkdir(parents=True)
            (tools / "live.sh").write_text('#!/usr/bin/env bash\necho live\n',
                                           encoding="utf-8")
            (archive / "retired.sh").write_text('DIR="/tmp/retired"\n', encoding="utf-8")
            result = run("--check", "--tools", str(tools), "--max-pct", "100")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("retired.sh", result.stdout)

    def test_a_tree_with_no_scripts_cannot_pass(self):
        # A scan that finds nothing reports success while proving nothing.
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp) / "tools"
            tools.mkdir()
            result = run("--check", "--tools", str(tools), "--max-pct", "100")
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("no scripts found", result.stdout + result.stderr)

    def test_usage_ceiling_fails_the_check(self):
        # --max-pct 1 fails on any tmpfs that is not empty; the point is that the
        # percentage is enforced rather than only printed.
        result = run("--check", "--max-pct", "1")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("FAIL - /tmp is", result.stdout)


class Clean(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        # Stale scratch this repository owns: removed.
        self.stale_dir = self.root / "megu-old"
        self.stale_dir.mkdir()
        self.stale_file = self.root / "carverfix-old.json"
        self.stale_file.write_text("{}\n", encoding="utf-8")
        self.stale_fmt = self.root / "fmt_deadbeef.err"
        self.stale_fmt.write_text("error\n", encoding="utf-8")
        # Fresh scratch: kept, it may belong to a run in progress.
        self.fresh_dir = self.root / "megu-fresh"
        self.fresh_dir.mkdir()
        # A stale file that is not ours to delete.
        self.unrelated = self.root / "notes.txt"
        self.unrelated.write_text("keep me\n", encoding="utf-8")
        # A stale directory outside the allowlist.
        self.unrelated_dir = self.root / "someone-elses-cache"
        self.unrelated_dir.mkdir()
        for path in (self.stale_dir, self.stale_file, self.stale_fmt,
                     self.unrelated, self.unrelated_dir):
            age(path, STALE_SECONDS)

    def clean(self, *args):
        return run("--clean", "--root", str(self.root), *args)

    def test_dry_run_removes_nothing(self):
        result = self.clean("--dry-run")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("would remove", result.stdout)
        for path in (self.stale_dir, self.stale_file, self.stale_fmt,
                     self.fresh_dir, self.unrelated, self.unrelated_dir):
            self.assertTrue(path.exists(), f"{path} was removed by a dry run")

    def test_clean_removes_only_stale_allowlisted_entries(self):
        result = self.clean()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for path in (self.stale_dir, self.stale_file, self.stale_fmt):
            self.assertFalse(path.exists(), f"{path} should have been removed")
        for path in (self.fresh_dir, self.unrelated, self.unrelated_dir):
            self.assertTrue(path.exists(), f"{path} must not be removed")

    def test_min_age_hours_is_honored(self):
        # The stale entries are 48 h old: a 72 h window keeps them, a 1 h window takes
        # them, so the flag is not decoration.
        kept = self.clean("--dry-run", "--min-age-hours", "72")
        self.assertEqual(kept.returncode, 0, kept.stdout + kept.stderr)
        self.assertNotIn("would remove megu-old", kept.stdout)
        taken = self.clean("--dry-run", "--min-age-hours", "1")
        self.assertIn("would remove megu-old", taken.stdout)

    def test_fifo_and_socket_are_never_removed(self):
        fifo = self.root / "megu-pipe"
        os.mkfifo(fifo)
        age(fifo, STALE_SECONDS)
        sock_path = self.root / "megu-sock"
        server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(server.close)
        server.bind(str(sock_path))
        age(sock_path, STALE_SECONDS)

        result = self.clean()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(fifo.exists(), "a fifo must survive --clean")
        self.assertTrue(sock_path.exists(), "a socket must survive --clean")
        self.assertIn("not a regular file or directory", result.stdout)

    def test_refuses_a_dangerous_root(self):
        for bad in ("/", str(Path.home())):
            with self.subTest(root=bad):
                result = run("--clean", "--dry-run", "--root", bad)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("refusing", result.stdout + result.stderr)


class Arguments(unittest.TestCase):
    def test_one_mode_is_required(self):
        self.assertEqual(run().returncode, 2)

    def test_mode_specific_flags_are_rejected_across_modes(self):
        self.assertEqual(run("--check", "--root", tempfile.gettempdir()).returncode, 2)
        self.assertEqual(run("--clean", "--dry-run", "--max-pct", "50").returncode, 2)
        self.assertEqual(run("--clean", "--dry-run", "--tools", "tools").returncode, 2)

    def test_max_pct_bounds_are_validated(self):
        for bad in ("0", "101", "abc"):
            with self.subTest(max_pct=bad):
                self.assertEqual(run("--check", "--max-pct", bad).returncode, 2)


class ToolWiring(unittest.TestCase):
    def test_script_is_executable(self):
        self.assertTrue(os.access(SCRIPT, os.X_OK), "tools/tmp_hygiene.sh must be executable")
        self.assertTrue(shutil.which("bash"))


if __name__ == "__main__":
    unittest.main()
