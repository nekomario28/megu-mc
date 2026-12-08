#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for the vanilla hook completeness gate.

The gate is only worth having if it cannot be satisfied by code that is not
there, so every test here builds a hermetic fixture and then makes the *bad*
state happen: the wired owner deleted, the symbol alive only inside a test, a
hook added without a wiring record, one more gap than the ceiling allows, or a
gap that production code already implemented.
"""

import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "vanilla_mechanics_completeness_audit.py"
MANIFEST = ROOT / "assets" / "vanilla_hook_inventory_1211.json"

spec = importlib.util.spec_from_file_location("vanilla_hook_completeness", SCRIPT)
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)

# `assets/*_1211*` is untracked (derived from Mojang's jar), so a clean-room
# checkout has no inventory. The tests that judge the pinned inventory skip
# there with this reason instead of failing; the contract tests below build
# their own manifests and always run.
NO_INVENTORY = (
    "assets/vanilla_hook_inventory_1211.json is a local artifact; run "
    f"`python3 {audit.EXTRACTOR_REL} --extract` on a machine with the pinned jar")
HAS_INVENTORY = MANIFEST.is_file()

FAMILIES = audit.FAMILIES

# The pinned artifact is identified by `server_jar_sha1`, so these counts are
# that one jar's enumeration rather than a moving target: a change means the
# extractor stopped (or started) seeing a hook, which is exactly what this
# suite exists to notice.
PINNED_COUNTS = {
    "breed_offspring": 31,
    "bucketable": 8,
    "custom_spawners": 5,
    "finalize_spawn": 38,
    "shearable": 4,
    "spawn_placements": 74,
    "thunder_hit": 6,
}


def run_script(*arguments):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *arguments],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )


_LIVE = {}


def live():
    """The real repository's manifest and report, computed once per process.

    Every cat/edit/rm of an unrelated file would otherwise re-mask all of
    ``src/``; the report itself is read-only, so one run is the same answer.
    """
    if not HAS_INVENTORY:
        raise unittest.SkipTest(NO_INVENTORY)
    if not _LIVE:
        manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
        _LIVE["manifest"] = manifest
        _LIVE["report"] = audit.verify(manifest, MANIFEST, ROOT, True)
    return _LIVE["manifest"], _LIVE["report"]


def entry_for(family):
    return {"id": f"{family}:hook", "class": f"vanilla.{family}.Hook"}


def synthetic(**overrides):
    """A minimal well-formed manifest: one entry per family, all wired."""
    families = {family: [entry_for(family)] for family in FAMILIES}
    wiring = {
        family: {
            families[family][0]["id"]: {
                "status": "wired",
                "owner": "src/hooks.rs",
                "pattern": r"fn hook_owner\(",
            }
        }
        for family in FAMILIES
    }
    ceilings = {family: 0 for family in FAMILIES}
    manifest = {
        "schema": audit.SCHEMA,
        "mc_version": audit.MC_VERSION,
        "server_jar_sha1": "a" * 40,
        "mappings_sha1": "b" * 40,
        "extractor": audit.EXTRACTOR_REL,
        "families": families,
        "wiring": wiring,
        "ceilings": ceilings,
    }
    manifest.update(overrides)
    return manifest


class Fixture:
    """A temporary repo root plus its manifest."""

    def __init__(self, manifest, source="fn hook_owner() {\n    work();\n}\n"):
        self.manifest = manifest
        self.source = source

    def __enter__(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        (self.root / "src").mkdir()
        (self.root / "src" / "hooks.rs").write_text(self.source, encoding="utf-8")
        self.path = self.root / audit.MANIFEST_REL
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(self.manifest, indent=2), encoding="utf-8")
        return self

    def __exit__(self, *exception):
        self.directory.cleanup()

    def verify(self, fail_on_stale=False):
        return audit.verify(self.manifest, self.path, self.root, fail_on_stale)


@unittest.skipUnless(HAS_INVENTORY, NO_INVENTORY)
class PinnedInventoryTest(unittest.TestCase):
    def setUp(self):
        self.manifest, _ = live()

    def test_provenance_pins_the_jar_and_the_mappings(self):
        self.assertEqual(self.manifest["schema"], audit.SCHEMA)
        self.assertEqual(self.manifest["mc_version"], audit.MC_VERSION)
        self.assertEqual(self.manifest["extractor"], audit.EXTRACTOR_REL)
        for key in ("server_jar_sha1", "mappings_sha1"):
            self.assertRegex(self.manifest[key], r"^[0-9a-f]{40}$")
        self.assertEqual(audit.check_provenance(self.manifest, MANIFEST), [])

    def test_all_seven_families_are_populated_and_unique(self):
        families = self.manifest["families"]
        self.assertEqual(sorted(families), sorted(FAMILIES))
        for family, entries in families.items():
            with self.subTest(family=family):
                self.assertEqual(len(entries), PINNED_COUNTS[family])
                identifiers = [entry["id"] for entry in entries]
                self.assertEqual(len(identifiers), len(set(identifiers)))
                for entry in entries:
                    self.assertIsInstance(entry["id"], str)
                    self.assertTrue(entry["id"])
                    self.assertTrue(entry["class"])

    def test_spawn_placements_carry_the_full_registration_facts(self):
        for entry in self.manifest["families"]["spawn_placements"]:
            with self.subTest(entity=entry["id"]):
                self.assertIn(entry["placement"],
                              {"ON_GROUND", "IN_WATER", "IN_LAVA", "NO_RESTRICTIONS"})
                self.assertTrue(entry["heightmap"].startswith("MOTION_BLOCKING"))
                self.assertTrue(entry["predicate"].startswith("net.minecraft."))

    def test_every_entry_is_classified_and_ceilings_cover_every_family(self):
        wiring = self.manifest["wiring"]
        ceilings = self.manifest["ceilings"]
        self.assertEqual(sorted(ceilings), sorted(FAMILIES))
        for family, entries in self.manifest["families"].items():
            with self.subTest(family=family):
                records = wiring[family]
                self.assertEqual(sorted(records), sorted(e["id"] for e in entries))
                gaps = [record for record in records.values()
                        if record["status"] == "known_gap"]
                self.assertEqual(len(gaps), ceilings[family])
                for record in records.values():
                    self.assertIn(record["status"], {"wired", "known_gap"})
                    if record["status"] == "known_gap":
                        self.assertTrue(record["reason"].strip())
                    else:
                        self.assertTrue(record["owner"].startswith("src/"))

    def test_live_repository_passes(self):
        result = run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("TOTAL", result.stdout)


class FailClosedTest(unittest.TestCase):
    def test_a_missing_manifest_without_the_pinned_jar_is_a_notice(self):
        with tempfile.TemporaryDirectory() as directory:
            result = run_script("--root", directory,
                               "--jar", "/nonexistent/server.jar",
                               "--mappings", "/nonexistent/server.txt")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("NOTICE", result.stdout)
        self.assertIn("--extract", result.stdout)

    def test_a_missing_manifest_with_the_pinned_jar_present_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            jar = root / "server-1.21.1.jar"
            mappings = root / "server.txt"
            jar.write_bytes(b"")
            mappings.write_text("", encoding="utf-8")
            result = run_script("--root", directory,
                               "--jar", str(jar), "--mappings", str(mappings))
        self.assertEqual(result.returncode, 1)
        self.assertIn("FAIL", result.stderr)
        self.assertIn("--extract", result.stderr)

    def test_corrupt_manifest_exits_two(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / audit.MANIFEST_REL
            path.parent.mkdir(parents=True)
            path.write_text("{not json", encoding="utf-8")
            result = run_script("--root", directory)
        self.assertEqual(result.returncode, 2)

    def test_extract_without_the_pinned_jar_exits_two(self):
        with tempfile.TemporaryDirectory() as directory:
            result = run_script("--extract", "--manifest",
                               str(Path(directory) / "inventory.json"),
                               "--jar", "/nonexistent/server.jar",
                               "--mappings", "/nonexistent/server.txt")
        self.assertEqual(result.returncode, 2)
        self.assertIn("jar", result.stderr)

    def test_bad_provenance_fails_verification(self):
        with Fixture(synthetic(server_jar_sha1="not-a-digest",
                               mc_version="1.20.1")) as fixture:
            report = fixture.verify()
        self.assertTrue(report.problems)
        joined = "\n".join(report.problems)
        self.assertIn("server_jar_sha1", joined)
        self.assertIn("mc_version", joined)


class WiredProofTest(unittest.TestCase):
    def test_deleting_the_wired_function_fails(self):
        with Fixture(synthetic(), source="fn unrelated() {}\n") as fixture:
            report = fixture.verify()
        self.assertTrue(report.problems)
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in report.problems))

    def test_a_renamed_owner_file_fails(self):
        with Fixture(synthetic()) as fixture:
            (fixture.root / "src" / "hooks.rs").unlink()
            report = fixture.verify()
        self.assertTrue(any("is not a live src/ file" in problem
                            for problem in report.problems))

    def test_a_cfg_test_only_helper_does_not_satisfy_a_proof(self):
        source = (
            "fn unrelated() {}\n"
            "#[cfg(test)]\n"
            "fn hook_owner() {\n"
            "    helper();\n"
            "}\n"
        )
        with Fixture(synthetic(), source=source) as fixture:
            report = fixture.verify()
        self.assertTrue(report.problems)
        self.assertTrue(all("no longer matches production code" in problem
                            for problem in report.problems))

    def test_a_test_function_in_a_test_module_does_not_satisfy_a_proof(self):
        source = (
            "fn unrelated() {}\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    fn hook_owner() {}\n"
            "}\n"
        )
        with Fixture(synthetic(), source=source) as fixture:
            report = fixture.verify()
        self.assertTrue(report.problems)

    def test_a_commented_out_call_does_not_satisfy_a_proof(self):
        source = "fn unrelated() {\n    // fn hook_owner( is the old name\n}\n"
        with Fixture(synthetic(), source=source) as fixture:
            report = fixture.verify()
        self.assertTrue(report.problems)

    def test_within_scoping_refuses_an_arm_of_another_function(self):
        manifest = synthetic()
        for family in FAMILIES:
            manifest["wiring"][family][f"{family}:hook"]["within"] = "hook_owner"
        source = (
            "fn hook_owner() {\n    other();\n}\n"
            "fn another_match() {\n    match name {\n        \"hook\" => 1,\n        _ => 0,\n    };\n}\n"
        )
        manifest["wiring"]["bucketable"]["bucketable:hook"]["pattern"] = r'"hook\" =>'
        with Fixture(manifest, source=source) as fixture:
            report = fixture.verify()
        self.assertTrue(any("in fn hook_owner" in problem for problem in report.problems))

    def test_within_scoping_accepts_the_arm_inside_the_named_function(self):
        manifest = synthetic()
        record = manifest["wiring"]["bucketable"]["bucketable:hook"]
        record["pattern"] = r'"hook" =>'
        record["within"] = "hook_owner"
        source = (
            "fn hook_owner() {\n    match name {\n        \"hook\" => 1,\n        _ => 0,\n    };\n}\n"
        )
        with Fixture(manifest, source=source) as fixture:
            report = fixture.verify()
        self.assertEqual([problem for problem in report.problems if "bucketable" in problem], [])

    def test_a_missing_within_function_fails_instead_of_passing(self):
        manifest = synthetic()
        manifest["wiring"]["bucketable"]["bucketable:hook"]["within"] = "gone"
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertTrue(report.problems)


class RatchetTest(unittest.TestCase):
    def test_an_untracked_entry_fails(self):
        manifest = synthetic()
        manifest["families"]["finalize_spawn"].append(
            {"id": "minecraft:new_mob", "class": "vanilla.NewMob"})
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertTrue(any("untracked hook" in problem for problem in report.problems))

    def test_a_gap_above_the_ceiling_fails(self):
        manifest = synthetic()
        record = manifest["wiring"]["thunder_hit"]["thunder_hit:hook"]
        record.clear()
        record.update({"status": "known_gap", "reason": "not implemented yet"})
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertTrue(any("exceed the ceiling" in problem for problem in report.problems))

    def test_a_gap_within_the_ceiling_passes(self):
        manifest = synthetic()
        manifest["ceilings"]["thunder_hit"] = 1
        record = manifest["wiring"]["thunder_hit"]["thunder_hit:hook"]
        record.clear()
        record.update({"status": "known_gap", "reason": "no thunderHit arm exists"})
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertEqual([problem for problem in report.problems if "thunder_hit" in problem], [])

    def test_a_missing_ceiling_fails(self):
        manifest = synthetic()
        del manifest["ceilings"]["shearable"]
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertTrue(any("no integer ceiling" in problem for problem in report.problems))

    def test_an_unknown_status_fails(self):
        manifest = synthetic()
        manifest["wiring"]["bucketable"]["bucketable:hook"]["status"] = "probably_fine"
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertTrue(any("expected 'wired'" in problem for problem in report.problems))

    def test_a_stale_gap_is_reported_and_only_fatal_when_strict(self):
        manifest = synthetic()
        manifest["ceilings"]["shearable"] = 1
        manifest["wiring"]["shearable"]["shearable:hook"] = {
            "status": "known_gap",
            "reason": "believed unimplemented",
            "owner": "src/hooks.rs",
            "pattern": r"fn hook_owner\(",
        }
        with Fixture(manifest) as fixture:
            lenient = fixture.verify()
            strict = fixture.verify(fail_on_stale=True)
        self.assertTrue(lenient.stale)
        self.assertEqual(lenient.problems, [])
        self.assertTrue(any("known_gap" in problem and "is live" in problem
                            for problem in strict.problems))

    def test_the_live_inventory_has_no_stale_gaps(self):
        _, report = live()
        self.assertEqual(report.problems, [])
        self.assertEqual(report.stale, [])

    def test_a_wiring_record_for_an_absent_entry_fails(self):
        manifest = synthetic()
        manifest["wiring"]["bucketable"]["bucketable:ghost"] = {
            "status": "known_gap", "reason": "leftover"}
        with Fixture(manifest) as fixture:
            report = fixture.verify()
        self.assertTrue(any("not in the vanilla inventory" in problem
                            for problem in report.problems))


@unittest.skipUnless(HAS_INVENTORY, NO_INVENTORY)
class ReportingTest(unittest.TestCase):
    def test_the_table_reports_every_family_and_the_totals(self):
        manifest, report = live()
        table = audit.format_table(report, manifest)
        for family in FAMILIES:
            self.assertIn(family, table)
        self.assertIn("TOTAL", table)
        self.assertIn(f"{report.covered()}/", table)

    def test_the_census_names_every_gap_with_its_reason(self):
        _, report = live()
        census = audit.format_census(report)
        for family, _, _, gaps in report.rows:
            self.assertIn(family, census)
            for identifier in gaps:
                self.assertIn(identifier, census)

    def test_json_summary_is_machine_readable(self):
        result = run_script("--json")
        self.assertEqual(result.returncode, 0, result.stderr)
        summary = json.loads(result.stdout)
        self.assertEqual(sorted(summary["families"]), sorted(FAMILIES))
        self.assertEqual(summary["stale"], [])
        self.assertEqual(summary["problems"], [])
        self.assertGreater(summary["coverage"]["wired"], 0)
        self.assertEqual(summary["coverage"]["total"], sum(PINNED_COUNTS.values()))

    def test_report_mode_prints_the_gap_census(self):
        result = run_script("--report")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("gap", result.stdout)
        for family in FAMILIES:
            self.assertIn(f"\n{family} (", result.stdout)
        if "0 gaps" in result.stdout:
            self.assertIn("(none)", result.stdout)
        else:
            self.assertIn("minecraft:", result.stdout)


if __name__ == "__main__":
    unittest.main()
