#!/usr/bin/env python3
"""Planted-fault controls for the crate-tier guard in `tools/check_layers.py`.

`check_layers.py tiers` keeps the vanilla engine free of Megu-only extras: every
Cargo path dependency must point at an equal or lower tier, every crate must be
classified, and no engine source may name a Megu-only visual symbol. A rule that
stops failing is invisible in review, so each test below plants the fault it
names in a throwaway checkout and requires the guard to reject it.

Run: python3 tests/check_layers_test.py
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "check_layers.py"

# crate directory -> (package name, [(alias, path, optional)]) for the sandbox
# checkout. The shape is the real workspace's: a feature-gated composition root
# over a platform tier over an engine tier, with an extras tier nothing below
# platform may reach.
FIXTURE = {
    ".": ("megu-product", [
        ("megu-engine-a", "engine-a", False),
        ("megu-platform-a", "platform-a", False),
        ("megu-extras-a", "extras-a", True),
    ]),
    "engine-a": ("megu-engine-a", []),
    "engine-b": ("megu-engine-b", [("megu-engine-a", "engine-a", False)]),
    "platform-a": ("megu-platform-a", [("megu-engine-a", "engine-a", False)]),
    "platform-b": ("megu-platform-b", [
        ("megu-platform-a", "platform-a", False),
        ("megu-engine-b", "engine-b", False),
    ]),
    "extras-a": ("megu-extras-a", [
        ("megu-platform-a", "platform-a", False),
        ("megu-engine-a", "engine-a", False),
    ]),
    "extras-b": ("megu-extras-b", [("megu-extras-a", "extras-a", False)]),
}

TIERS = {
    ".": "platform",
    "engine-a": "engine",
    "engine-b": "engine",
    "platform-a": "platform",
    "platform-b": "platform",
    "extras-a": "extras",
    "extras-b": "extras",
}

# The real workspace's one upward edge: the root product reaches the extras tier
# through an optional, feature-gated dependency. The sandbox models that edge so
# the exception-vs-stale-exception controls test the mechanism, not a special case.
EXCEPTION = {"from": ".", "to": "extras-a", "reason": "feature-gated composition root"}


def manifest_text(package, dependencies):
    rows = ["[package]", f'name = "{package}"', 'version = "0.1.0"', 'edition = "2021"', "",
            "[dependencies]"]
    for alias, path, optional in dependencies:
        suffix = ", optional = true" if optional else ""
        rows.append(f'{alias} = {{ path = "{path}"{suffix} }}')
    return "\n".join(rows) + "\n"


def layers_text(tiers=None, exceptions=None, symbol_exceptions=None):
    crates = {key: {"package": name, "tier": (tiers or TIERS)[key]}
              for key, (name, _) in FIXTURE.items()}
    return json.dumps({
        "version": 1,
        "tier_order": ["engine", "platform", "extras"],
        "crates": crates,
        "exceptions": [EXCEPTION] if exceptions is None else exceptions,
        "megu_only_symbols": ["MeguNatural", "minimap"],
        "vanilla_clean": ["engine-b"],
        "megu_symbol_exceptions": symbol_exceptions or [],
    }, indent=1) + "\n"


def build(root, crates=None):
    for key, (package, dependencies) in (crates or FIXTURE).items():
        directory = root if key == "." else root / key
        (directory / "src").mkdir(parents=True, exist_ok=True)
        (directory / "Cargo.toml").write_text(manifest_text(package, dependencies))
        (directory / "src" / "lib.rs").write_text("pub fn placeholder() {}\n")
    (root / "tools").mkdir(parents=True, exist_ok=True)
    (root / "tools" / "layers.json").write_text(layers_text())
    return root


def run(root, *argv):
    environment = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    result = subprocess.run([sys.executable, str(SCRIPT), "tiers", "--root", str(root), *argv],
                            cwd=ROOT, capture_output=True, text=True, timeout=120,
                            env=environment)
    return result.returncode, result.stdout + result.stderr


class TierGuardTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="spine-tiers-")
        self.root = build(Path(self._tmp.name))
        self.addCleanup(self._tmp.cleanup)

    def guard_fails_with(self, code, target=None):
        exit_code, output = run(self.root)
        self.assertNotEqual(exit_code, 0, output)
        self.assertIn(f"[{code}]", output)
        if target is not None:
            self.assertRegex(output, rf"\[{code}\] {re.escape(target)}:")
        return output

    def rewrite(self, key, dependencies):
        package = FIXTURE[key][0]
        (self.root / key / "Cargo.toml").write_text(manifest_text(package, dependencies))

    def test_sandbox_baseline_passes(self):
        exit_code, output = run(self.root)
        self.assertEqual(exit_code, 0, output)
        self.assertIn("layers: PASS", output)
        self.assertIn("7 crates", output)

    def test_real_checkout_is_unidirectional(self):
        exit_code, output = run(ROOT)
        self.assertEqual(exit_code, 0, output)
        self.assertIn("layers: PASS", output)
        self.assertRegex(output, r"layers: \d+ crates, \d+ path edges")

    def test_planted_engine_dependency_on_extras_fails(self):
        self.rewrite("engine-a", [("megu-extras-a", "../extras-a", False)])
        self.guard_fails_with("tier-violation", "engine-a")

    def test_planted_engine_dependency_on_platform_fails(self):
        self.rewrite("engine-a", [("megu-platform-a", "../platform-a", False)])
        self.guard_fails_with("tier-violation", "engine-a")

    def test_engine_to_engine_and_platform_to_engine_stay_allowed(self):
        self.rewrite("engine-a", [("megu-engine-b", "../engine-b", False)])
        exit_code, output = run(self.root)
        self.assertEqual(exit_code, 0, output)

    def test_optional_extras_edge_without_a_named_exception_fails(self):
        (self.root / "tools" / "layers.json").write_text(layers_text(exceptions=[]))
        self.guard_fails_with("tier-violation", ".")

    def test_exception_that_matches_no_upward_edge_is_stale(self):
        # The root loses its extras dependency; the declared exception now
        # matches nothing and must be reported rather than sitting in the file
        # as blanket permission for the next real violation.
        self.rewrite(".", [("megu-engine-a", "engine-a", False),
                           ("megu-platform-a", "platform-a", False)])
        self.guard_fails_with("stale-exception", ".")

    def test_unclassified_crate_fails(self):
        (self.root / "rogue").mkdir()
        (self.root / "rogue" / "Cargo.toml").write_text(
            manifest_text("megu-rogue", [("megu-engine-a", "../engine-a", False)]))
        self.guard_fails_with("unclassified-crate", "rogue")

    def test_classified_crate_that_does_not_exist_fails(self):
        data = json.loads((self.root / "tools" / "layers.json").read_text())
        data["crates"]["ghost"] = {"package": "megu-ghost", "tier": "engine"}
        (self.root / "tools" / "layers.json").write_text(json.dumps(data, indent=1) + "\n")
        self.guard_fails_with("classified-crate-missing", "ghost")

    def test_renamed_package_fails(self):
        (self.root / "engine-a" / "Cargo.toml").write_text(
            manifest_text("megu-renamed", []))
        self.guard_fails_with("package-mismatch", "engine-a")

    def test_megu_only_symbol_in_a_vanilla_clean_crate_fails(self):
        (self.root / "engine-b" / "src" / "lib.rs").write_text(
            "pub fn preset() -> &'static str { \"MeguNatural\" }\n")
        self.guard_fails_with("megu-symbol-in-vanilla-crate", "engine-b/src/lib.rs")

    def test_megu_only_symbol_needs_a_declared_exception(self):
        source = self.root / "engine-a" / "src" / "lib.rs"
        source.write_text("/// Renders the minimap overlay.\npub fn overlay() {}\n")
        self.guard_fails_with("undeclared-megu-symbol", "engine-a/src/lib.rs")
        (self.root / "tools" / "layers.json").write_text(layers_text(
            symbol_exceptions=[{"file": "engine-a/src/lib.rs", "symbols": ["minimap"],
                                "reason": "doc comment only"}]))
        exit_code, output = run(self.root)
        self.assertEqual(exit_code, 0, output)

    def test_undeclared_symbol_in_an_excepted_file_still_fails(self):
        source = self.root / "engine-a" / "src" / "lib.rs"
        source.write_text("/// minimap and MeguNatural\n")
        (self.root / "tools" / "layers.json").write_text(layers_text(
            symbol_exceptions=[{"file": "engine-a/src/lib.rs", "symbols": ["minimap"],
                                "reason": "doc comment only"}]))
        self.guard_fails_with("undeclared-megu-symbol", "engine-a/src/lib.rs")

    def test_stale_symbol_exception_fails(self):
        (self.root / "tools" / "layers.json").write_text(layers_text(
            symbol_exceptions=[{"file": "engine-a/src/lib.rs", "symbols": ["minimap"],
                                "reason": "no longer true"}]))
        self.guard_fails_with("stale-symbol-exception", "engine-a/src/lib.rs")

    def test_symbol_exception_for_an_absent_file_fails(self):
        (self.root / "tools" / "layers.json").write_text(layers_text(
            symbol_exceptions=[{"file": "engine-a/src/gone.rs", "symbols": ["minimap"],
                                "reason": "deleted file"}]))
        self.guard_fails_with("stale-symbol-exception", "engine-a/src/gone.rs")

    def test_real_vanilla_clean_crates_name_no_megu_only_symbol(self):
        # Independent of layers.json: the brief's hard requirement, measured
        # directly on the two engine crates that own the vanilla visual path.
        for crate in ("client-port", "client-kernel"):
            for path in sorted((ROOT / crate / "src").rglob("*.rs")):
                text = path.read_text(errors="replace").lower()
                with self.subTest(source=path.relative_to(ROOT).as_posix()):
                    self.assertNotIn("megunatural", text)
                    self.assertNotIn("minimap", text)

    def test_malformed_layers_file_fails_closed(self):
        (self.root / "tools" / "layers.json").write_text('{"tier_order": [], "crates": {}}\n')
        exit_code, output = run(self.root)
        self.assertNotEqual(exit_code, 0)
        self.assertIn("layers: FAIL", output)


if __name__ == "__main__":
    unittest.main(verbosity=2)
