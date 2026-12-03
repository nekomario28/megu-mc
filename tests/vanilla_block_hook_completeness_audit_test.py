#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for the vanilla block-hook completeness gate.

Every case builds a hermetic fixture root (``src/app.rs`` + a manifest) so the
gate is judged on its own contract: provenance, the wired proof, the
``#[cfg(test)]`` blind spot, untracked entries, the per-family gap ceiling and
stale gaps. The last case runs the real repository, which is what CI runs.
"""

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "vanilla_block_hook_completeness_audit.py"
spec = importlib.util.spec_from_file_location("vanilla_block_hook_completeness_audit", SCRIPT)
block_hooks = importlib.util.module_from_spec(spec)
spec.loader.exec_module(block_hooks)

JAR_SHA1 = "a" * 40
MAPPINGS_SHA1 = "b" * 40
PASSING_SOURCE = '''
fn cactus_random_tick(reg: &BReg, dim: DimId, x: i32, y: i32, z: i32) -> bool {
    reg.name_of(0) == "minecraft:cactus"
}
'''


def wired(owner="src/app.rs", pattern=r"fn cactus_random_tick"):
    return {"status": "wired", "owner": owner, "pattern": pattern}


def gap(reason="not implemented yet"):
    return {"status": "known_gap", "reason": reason}


def manifest(entries=None, wiring=None, ceilings=None, **overrides):
    """A clean manifest: every family holds one wired entry unless overridden.

    A family the case does not mention keeps a single entry wired to the
    fixture's live proof, so a failure can only come from what the case states.
    """
    entries = entries or {}
    wiring = wiring or {}
    ceilings = ceilings or {}
    families = {}
    records = {}
    for family in block_hooks.FAMILIES:
        ids = entries.get(family, [f"{family}.Example"])
        families[family] = [{"id": name} for name in ids]
        records[family] = wiring.get(family, {name: wired() for name in ids})
    document = {
        "schema": block_hooks.SCHEMA,
        "mc_version": block_hooks.MC_VERSION,
        "server_jar_sha1": JAR_SHA1,
        "mappings_sha1": MAPPINGS_SHA1,
        "extractor": block_hooks.EXTRACTOR_REL,
        "families": families,
        "wiring": records,
        "ceilings": {family: 0 for family in block_hooks.FAMILIES},
    }
    document["ceilings"].update(ceilings)
    document.update(overrides)
    return document


class Fixture:
    """A temp root with one Rust file, so ``--root`` never reads the real src/."""

    def __init__(self, source=PASSING_SOURCE):
        self._directory = tempfile.TemporaryDirectory()
        self.root = Path(self._directory.name)
        (self.root / "src").mkdir()
        (self.root / "src" / "app.rs").write_text(source, encoding="utf-8")
        self.path = self.root / "manifest.json"

    def write(self, document):
        self.path.write_text(json.dumps(document), encoding="utf-8")
        return document

    def report(self, document, fail_on_stale=False):
        self.write(document)
        loaded = block_hooks.load_manifest(self.path)
        return block_hooks.verify(loaded, self.path, self.root, fail_on_stale)

    def close(self):
        self._directory.cleanup()


class GateTestCase(unittest.TestCase):
    def setUp(self):
        self.fixture = Fixture()

    def tearDown(self):
        self.fixture.close()

    def problems(self, document, fail_on_stale=False):
        return self.fixture.report(document, fail_on_stale).problems


class ProvenanceTest(GateTestCase):
    def test_pinned_provenance_passes(self):
        self.assertEqual(self.problems(manifest({}, {}, {})), [])

    def test_wrong_schema_fails(self):
        problems = self.problems(manifest({}, {}, {}, schema="megu-other/1"))
        self.assertTrue(any("schema is" in problem for problem in problems), problems)

    def test_missing_jar_digest_fails(self):
        problems = self.problems(manifest({}, {}, {}, server_jar_sha1="not-a-digest"))
        self.assertTrue(any("server_jar_sha1 is not a SHA-1" in problem
                            for problem in problems), problems)

    def test_wrong_extractor_fails(self):
        problems = self.problems(manifest({}, {}, {}, extractor="tools/other.py"))
        self.assertTrue(any("extractor is" in problem for problem in problems), problems)

    def test_unreadable_manifest_is_invalid_input(self):
        with self.assertRaises(block_hooks.InputError):
            block_hooks.load_manifest(self.fixture.root / "absent.json")
        (self.fixture.root / "broken.json").write_text("{not json", encoding="utf-8")
        with self.assertRaises(block_hooks.InputError):
            block_hooks.load_manifest(self.fixture.root / "broken.json")

    def test_main_exits_two_on_missing_manifest(self):
        code = block_hooks.main(["--root", str(self.fixture.root),
                                 "--manifest", str(self.fixture.root / "absent.json")])
        self.assertEqual(code, 2)


class WiredProofTest(GateTestCase):
    def document(self, **overrides):
        entry = "block_random_tick.Cactus"
        wiring = {"block_random_tick": {entry: wired(**overrides)}}
        return manifest({"block_random_tick": [entry]}, wiring, {})

    def test_live_proof_passes(self):
        self.assertEqual(self.problems(self.document()), [])

    def test_missing_owner_file_fails(self):
        problems = self.problems(self.document(owner="src/absent.rs"))
        self.assertTrue(any("is not a live src/ file" in problem for problem in problems),
                        problems)

    def test_deleted_production_code_fails(self):
        problems = self.problems(self.document(pattern=r"fn cactus_slow_tick"))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_wired_without_owner_or_pattern_fails(self):
        entry = "block_random_tick.Cactus"
        wiring = {"block_random_tick": {entry: {"status": "wired"}}}
        problems = self.problems(manifest({"block_random_tick": [entry]}, wiring, {}))
        self.assertTrue(any("claims wired with no owner+pattern" in problem
                            for problem in problems), problems)


class TestOnlyProofTest(GateTestCase):
    """The proof must not be satisfied by code that only tests can reach."""

    def document(self, source):
        self.fixture.close()
        self.fixture = Fixture(source)
        entry = "block_random_tick.Cactus"
        wiring = {"block_random_tick": {entry: wired()}}
        return manifest({"block_random_tick": [entry]}, wiring, {})

    def test_proof_inside_cfg_test_module_fails(self):
        source = '''
fn unrelated() {}

#[cfg(test)]
mod tests {
    fn cactus_random_tick() {}
}
'''
        problems = self.problems(self.document(source))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_proof_in_cfg_test_function_fails(self):
        source = '''
#[cfg(test)]
fn cactus_random_tick() {}
'''
        problems = self.problems(self.document(source))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_proof_in_test_attribute_function_fails(self):
        source = '''
#[test]
fn cactus_random_tick() {}
'''
        problems = self.problems(self.document(source))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_same_body_in_production_passes(self):
        # The positive control: the identical item without the test attribute
        # is live wiring, so the three failures above come from the masking.
        source = '''
fn cactus_random_tick() {}
'''
        self.assertEqual(self.problems(self.document(source)), [])


class WiringBookkeepingTest(GateTestCase):
    def test_untracked_vanilla_entry_fails(self):
        document = manifest({"block_random_tick": ["block_random_tick.Cactus"]},
                            {"block_random_tick": {}})
        problems = self.problems(document)
        self.assertTrue(any("has no wiring record" in problem for problem in problems),
                        problems)

    def test_wiring_record_outside_the_inventory_fails(self):
        entry = "block_random_tick.Cactus"
        wiring = {"block_random_tick": {entry: wired(), "block_random_tick.Ghost": wired()}}
        problems = self.problems(manifest({"block_random_tick": [entry]}, wiring, {}))
        self.assertTrue(any("not in the vanilla inventory" in problem
                            for problem in problems), problems)

    def test_gap_without_reason_fails(self):
        entry = "block_random_tick.Cactus"
        wiring = {"block_random_tick": {entry: {"status": "known_gap", "reason": " "}}}
        problems = self.problems(manifest({"block_random_tick": [entry]}, wiring, {}))
        self.assertTrue(any("known_gap with no reason" in problem for problem in problems),
                        problems)

    def test_unknown_status_fails(self):
        entry = "block_random_tick.Cactus"
        wiring = {"block_random_tick": {entry: {"status": "maybe"}}}
        problems = self.problems(manifest({"block_random_tick": [entry]}, wiring, {}))
        self.assertTrue(any("expected 'wired' or 'known_gap'" in problem
                            for problem in problems), problems)


class CeilingTest(GateTestCase):
    def document(self, entries, ceiling):
        wiring = {"block_random_tick": {name: gap() for name in entries}}
        return manifest({"block_random_tick": entries}, wiring,
                        {"block_random_tick": ceiling})

    def test_gaps_at_the_ceiling_pass(self):
        self.assertEqual(self.problems(self.document(["a", "b"], 2)), [])

    def test_gap_beyond_the_ceiling_fails(self):
        problems = self.problems(self.document(["a", "b", "c"], 2))
        self.assertTrue(any("exceed the ceiling of 2" in problem for problem in problems),
                        problems)

    def test_missing_integer_ceiling_fails(self):
        document = self.document(["a"], 1)
        document["ceilings"]["block_random_tick"] = "one"
        problems = self.problems(document)
        self.assertTrue(any("no integer ceiling" in problem for problem in problems),
                        problems)


class StaleGapTest(GateTestCase):
    """A gap that already has live wiring is either reported or failed."""

    def document(self):
        entry = "block_random_tick.Cactus"
        record = gap("stale: the kernel exists")
        record["owner"] = "src/app.rs"
        record["pattern"] = r"fn cactus_random_tick"
        wiring = {"block_random_tick": {entry: record}}
        return manifest({"block_random_tick": [entry]}, wiring,
                        {"block_random_tick": 1})

    def test_stale_gap_is_reported_without_the_flag(self):
        report = self.fixture.report(self.document())
        self.assertEqual(report.problems, [])
        self.assertTrue(any("is recorded as a known_gap" in message
                            for message in report.stale), report.stale)

    def test_stale_gap_fails_with_the_flag(self):
        problems = self.problems(self.document(), fail_on_stale=True)
        self.assertTrue(any("ratchet the ceiling down" in problem for problem in problems),
                        problems)

    def test_gap_with_deleted_wiring_is_not_stale(self):
        self.fixture.close()
        self.fixture = Fixture("fn unrelated() {}\n")
        report = self.fixture.report(self.document())
        self.assertEqual(report.stale, [])


MANIFEST_ABSENT = ("the pinned inventory is a generated artifact (assets/**/*_1211* "
                   "is gitignored, like every other *_1211 asset); run --extract first")


@unittest.skipUnless((ROOT / block_hooks.MANIFEST_REL).is_file(), MANIFEST_ABSENT)
class LiveRepositoryTest(unittest.TestCase):
    """The pinned inventory against the real src/ tree: the CI invocation."""

    def setUp(self):
        self.path = ROOT / block_hooks.MANIFEST_REL
        self.manifest = block_hooks.load_manifest(self.path)

    def test_manifest_provenance_and_shape(self):
        self.assertEqual(block_hooks.check_provenance(self.manifest, self.path), [])
        self.assertEqual(sorted(self.manifest["families"]), list(block_hooks.FAMILIES))
        for family in block_hooks.FAMILIES:
            self.assertTrue(self.manifest["families"][family], family)

    def test_live_wiring_passes_and_covers_every_hook(self):
        report = block_hooks.verify(self.manifest, self.path, ROOT, True)
        self.assertEqual(report.problems, [])
        self.assertEqual(report.total(),
                         sum(len(self.manifest["families"][family])
                             for family in block_hooks.FAMILIES))
        self.assertGreater(report.covered(), 0)

    def test_every_wired_record_points_at_a_live_proof(self):
        # Fails against a manifest that claims coverage it does not have: the
        # gate's own verification is what CI trusts, so pin the shape here too.
        sources = block_hooks.Sources(ROOT, block_hooks._guard_module())
        for family in block_hooks.FAMILIES:
            for name, record in self.manifest["wiring"][family].items():
                if record["status"] != block_hooks.WIRED:
                    continue
                self.assertIn(record["owner"], sources.code, name)
                self.assertIsNotNone(sources.contains(record["owner"], record["pattern"]),
                                     f"{name}: {record['owner']} /{record['pattern']}/")

    def test_gap_ceilings_match_the_recorded_gaps(self):
        for family in block_hooks.FAMILIES:
            gaps = sum(1 for record in self.manifest["wiring"][family].values()
                       if record["status"] == block_hooks.GAP)
            self.assertEqual(self.manifest["ceilings"][family], gaps, family)


if __name__ == "__main__":
    unittest.main()
