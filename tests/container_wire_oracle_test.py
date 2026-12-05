#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 container-update vectors: artifact facts, provenance, fail-closed.

`evidence/wire/container_1211.json` holds the bytes the pinned server jar writes
for `container_set_content` (0x13), `container_set_slot` (0x15) and
`container_set_data` (0x14), plus `ItemStack.OPTIONAL_STREAM_CODEC` on its own,
encoded through each packet's own `STREAM_CODEC`.

Groups are separated by what they need:

  ArtifactFacts    the generated artifact alone. Skips with a printed reason in
                   a checkout that carries no artifact.
  FailClosed       tampered artifacts and provenance. No jar, no oracle run.
  GeneratorParity  the pinned 1.21.1 server jar. Regenerates and byte-compares.

The Rust side is `container_wire_oracle_tests` in `src/menus_and_items.rs`, which
compiles the artifact in and compares the production bodies to it.
"""

import copy
import hashlib
import json
import os
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import container_wire_oracle as oracle  # noqa: E402
import vanilla_java  # noqa: E402

FIXTURE = ROOT / "evidence/wire/container_1211.json"
JAR = Path(os.environ.get("MEGU_VANILLA_SERVER_JAR", str(vanilla_java.DEFAULT_JAR)))


def artifact_doc():
    if not FIXTURE.is_file():
        raise unittest.SkipTest(
            f"artifact absent ({FIXTURE}); generate it with "
            "`python3 tools/container_wire_oracle.py --write`")
    return json.loads(FIXTURE.read_text(encoding="utf-8"))


class ArtifactFacts(unittest.TestCase):
    """The artifact must carry the jar's own bytes for every requested case."""

    @classmethod
    def setUpClass(cls):
        cls.doc = artifact_doc()

    def test_header_pins_the_generator_jar_and_protocol(self):
        self.assertEqual(self.doc["minecraft"], "1.21.1")
        self.assertEqual(self.doc["protocol"], 767)
        self.assertEqual(self.doc["jar_sha1"], vanilla_java.JAR_SHA1)
        self.assertEqual(self.doc["extractor"], oracle.EXTRACTOR)

    def test_every_requested_case_has_bytes(self):
        rows = self.doc["rows"]
        self.assertEqual([{key: row[key] for key in ("kind", "label", "args")} for row in rows],
                         [{"kind": kind, "label": label, "args": list(args)}
                          for kind, label, args in oracle.cases()])
        for row in rows:
            self.assertTrue(row["hex"], row["label"])
            self.assertEqual(len(row["hex"]) % 2, 0, row["label"])

    def test_the_item_ids_are_the_jars_registry_ids(self):
        items = self.doc["items"]
        self.assertEqual(sorted(items), ["diamond_sword", "stone"])
        for name, item_id in items.items():
            self.assertGreater(item_id, 0, name)
        # A registry id is a VarInt in a slot, so `stone` (1) is one byte and a
        # high id is two: the two cases have to differ in length, which they do
        # in the artifact.
        by_label = {row["label"]: row["hex"] for row in self.doc["rows"]}
        self.assertEqual(by_label["slot_stone_1"][:4], "0101")
        self.assertEqual(by_label["slot_sword_1"][:2], "01")
        self.assertGreater(len(by_label["slot_sword_1"]), len(by_label["slot_stone_1"]))

    def test_the_layouts_the_mission_names_are_pinned_by_name(self):
        by_label = {row["label"]: row["hex"] for row in self.doc["rows"]}
        # An empty slot and an absent slot are the same single zero byte.
        self.assertEqual(by_label["slot_empty"], "00")
        # A non-empty stack carries the two component lists even when both are
        # empty, so it is four bytes where an empty slot is one.
        self.assertEqual(by_label["slot_stone_1"], "0101" + "0000")
        # The state id is a VarInt: 300 is two bytes, and the maximum is five.
        self.assertTrue(by_label["content_two_byte_state"].startswith("00ac02"))
        self.assertTrue(by_label["content_max_state"].startswith("ff" + "ffffffff07"))
        # The carried stack trails the list, so a one-slot body ends with it.
        self.assertEqual(by_label["content_one_empty_slot"], "00" + "07" + "01" + "00" + "00")
        # The slot index is signed 16-bit: `-1` is outside the window, not slot 0.
        self.assertEqual(by_label["slot_outside"][:8], "0001ffff")
        # Both `set_data` fields are signed 16-bit.
        self.assertEqual(by_label["data_min_value"], "00" + "7fff" + "8000")
        self.assertEqual(by_label["data_cooking"], "01" + "0003" + "012c")

    def test_the_artifact_is_its_own_manifest(self):
        doc = self.doc
        self.assertEqual(doc["oracle_sha256"],
                         hashlib.sha256(oracle.ORACLE.read_bytes()).hexdigest())
        oracle.validate(doc)


class FailClosed(unittest.TestCase):
    """A tampered artifact must be rejected, not absorbed."""

    @classmethod
    def setUpClass(cls):
        cls.doc = artifact_doc()

    def expect_failure(self, doc, needle):
        with self.assertRaises(SystemExit) as caught:
            oracle.validate(doc)
        self.assertIn(needle, str(caught.exception))

    def test_a_dropped_row_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["rows"] = [row for row in doc["rows"] if row["label"] != "content_mixed"]
        self.expect_failure(doc, "missing")

    def test_an_unrequested_row_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        extra = copy.deepcopy(doc["rows"][0])
        extra["label"] = "content_invented"
        doc["rows"].append(extra)
        self.expect_failure(doc, "unexpected")

    def test_a_body_that_drops_the_carried_stack_fails_closed(self):
        # The carried stack has no length of its own, so a body written without
        # it is one byte short and the shortfalls are only visible against the
        # jar. Pinning the exact byte here keeps that visible in the artifact.
        doc = copy.deepcopy(self.doc)
        for row in doc["rows"]:
            if row["label"] == "content_one_empty_slot":
                row["hex"] = row["hex"][:-2]
        self.expect_failure(doc, "content_one_empty_slot")

    def test_a_fixed_width_state_id_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        for row in doc["rows"]:
            if row["label"] == "content_two_byte_state":
                row["hex"] = "00" + "2c010000"
        self.expect_failure(doc, "content_two_byte_state")

    def test_an_empty_slot_that_is_not_one_byte_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        for row in doc["rows"]:
            if row["label"] == "slot_empty":
                row["hex"] = "0101" + "0000"
        self.expect_failure(doc, "slot_empty")

    def test_a_foreign_jar_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["jar_sha1"] = "0" * 40
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc), {"jar_sha1": "0" * 40},
                          fixture=FIXTURE)
        self.assertIn("different jar", str(caught.exception))

    def test_a_stale_probe_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["oracle_sha256"] = "0" * 64
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc),
                          {"jar_sha1": doc["jar_sha1"]}, fixture=FIXTURE)
        self.assertIn("different probe", str(caught.exception))

    def test_a_drifted_artifact_fails_closed(self):
        # A row no named shape pins, so the drift is caught by the byte
        # comparison against a fresh generation rather than by `validate`.
        doc = copy.deepcopy(self.doc)
        for row in doc["rows"]:
            if row["label"] == "content_mixed":
                row["hex"] = row["hex"][:-2] + "01"
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc),
                          {"jar_sha1": doc["jar_sha1"]}, fixture=FIXTURE)
        self.assertIn("differs from the generator output", str(caught.exception))


class GeneratorParity(unittest.TestCase):
    """The artifact cannot drift from the jar that produced it."""

    def test_regenerated_bytes_match_the_artifact(self):
        if not FIXTURE.is_file():
            raise unittest.SkipTest(f"artifact absent ({FIXTURE})")
        if not JAR.is_file():
            raise unittest.SkipTest(
                f"pinned server jar absent ({JAR}); set MEGU_VANILLA_SERVER_JAR")
        if hashlib.sha1(JAR.read_bytes()).hexdigest() != vanilla_java.JAR_SHA1:
            raise unittest.SkipTest(f"{JAR} is not the pinned 1.21.1 server jar")
        if not oracle.MAPPINGS.is_file():
            raise unittest.SkipTest(
                f"official 1.21.1 mappings absent ({oracle.MAPPINGS}); "
                "set MEGU_VANILLA_MAPPINGS")
        self.assertEqual(oracle.generate(JAR), FIXTURE.read_bytes(),
                         "artifact differs from the pinned jar; rerun --write")


if __name__ == "__main__":
    unittest.main()
