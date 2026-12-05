#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 entity-metadata vectors: artifact facts, provenance, fail-closed.

`evidence/wire/entity_metadata_1211.json` holds one row per
`EntityDataSerializers` id (`0..=30`): bytes the pinned server jar's own
`codec()` decodes and re-encodes identically, vanilla's rendering of the decoded
value, the `cat_variant`/`frog_variant` registry-id witnesses, the payloads the
jar refuses, and the wire-0/wire-1 shape witness that separates
`ByteBufCodecs.holder` (id + 1) from `holderRegistry` (bare id) for the two
variant registries only a datapack layer fills.

Groups are separated by what they need:

  ArtifactFacts    the generated artifact alone. Skips with a printed reason in
                   a checkout that carries no artifact.
  FailClosed       tampered artifacts and provenance. No jar, no oracle run.
  GeneratorParity  the pinned 1.21.1 server jar. Regenerates the artifact and
                   compares the bytes. Skips with a printed reason without it.

The Rust side of these vectors is `proto/tests/entity_metadata_wire_oracle_tests.rs`,
which compiles the artifact in and compares it against the production encoder.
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

import entity_metadata_oracle as oracle  # noqa: E402
import vanilla_java  # noqa: E402

FIXTURE = ROOT / "evidence/wire/entity_metadata_1211.json"
JAR = Path(os.environ.get("MEGU_VANILLA_SERVER_JAR", str(vanilla_java.DEFAULT_JAR)))


def artifact_doc():
    if not FIXTURE.is_file():
        raise unittest.SkipTest(
            f"artifact absent ({FIXTURE}); generate it with "
            "`python3 tools/entity_metadata_oracle.py --write`")
    return json.loads(FIXTURE.read_text(encoding="utf-8"))


def digests_from_doc(doc):
    return {"jar_sha1": doc["jar_sha1"], "jar_sha256": doc["jar_sha256"]}


class ArtifactFacts(unittest.TestCase):
    """The artifact must carry the jar's own bytes for all 31 serializer ids."""

    @classmethod
    def setUpClass(cls):
        cls.doc = artifact_doc()

    def test_header_pins_the_generator_jar_and_protocol(self):
        self.assertEqual(self.doc["minecraft"], "1.21.1")
        self.assertEqual(self.doc["protocol"], oracle.PROTOCOL)
        self.assertEqual(self.doc["extractor"], oracle.EXTRACTOR)
        self.assertEqual(self.doc["extractor_version"], oracle.EXTRACTOR_VERSION)
        self.assertEqual(self.doc["jar_sha1"], vanilla_java.JAR_SHA1)
        self.assertEqual(self.doc["mappings_sha1"], oracle.MAPPINGS_SHA1)
        self.assertEqual(self.doc["serializer_count"], oracle.SERIALIZER_COUNT)

    def test_every_registered_id_is_present_in_registration_order(self):
        rows = self.doc["serializers"]
        self.assertEqual(len(rows), oracle.SERIALIZER_COUNT)
        self.assertEqual([row["id"] for row in rows], list(range(oracle.SERIALIZER_COUNT)))
        # A probe that read nothing would repeat one codec for every id.
        self.assertGreater(len({row["codec"] for row in rows}), 2)
        # The constant each id is registered from, straight out of the jar's own
        # `EntityDataSerializers` fields.
        self.assertEqual([row["name"] for row in rows][:3], ["BYTE", "INT", "LONG"])
        self.assertEqual(rows[21]["name"], "POSE")
        self.assertEqual(rows[-1]["name"], "QUATERNION")

    def test_every_requested_case_has_a_canonical_row(self):
        rows = {(row["id"], row["label"]): row for row in self.doc["vectors"]}
        self.assertEqual(len(rows), len(oracle.cases()))
        for index, label, payload in oracle.cases():
            row = rows[(index, label)]
            self.assertEqual(row["payload_hex"], payload, label)
            self.assertTrue(row["canonical"], label)
            self.assertEqual(row["vanilla_hex"], payload, label)
            self.assertTrue(row["decoded"], label)

    def test_the_offsets_are_pinned_where_they_are_offsets(self):
        rows = {(row["id"], row["label"]): row for row in self.doc["vectors"]}
        # `OptionalUnsignedInt` is `VarInt(id + 1)` with 0 for absent.
        self.assertEqual(rows[(20, "optional_unsigned_int_absent")]["payload_hex"], "00")
        self.assertEqual(rows[(20, "optional_unsigned_int_5")]["payload_hex"], "06")
        self.assertIn("OptionalInt[5]", rows[(20, "optional_unsigned_int_5")]["decoded"])
        # `OptionalBlockState` writes the bare state id and keeps 0 for absent,
        # so an explicit air state reads back as absent.
        self.assertEqual(rows[(15, "optional_block_state_0")]["payload_hex"], "00")
        self.assertEqual(rows[(15, "optional_block_state_5")]["payload_hex"], "05")
        # `Long` is a VarLong: eight fixed bytes would decode as a different value.
        self.assertEqual(rows[(2, "long_2pow32")]["payload_hex"], "8080808010")
        self.assertEqual(rows[(2, "long_2pow32")]["decoded"], "4294967296")

    def test_the_builtin_variant_registries_encode_the_bare_registry_id(self):
        for registry, count in [("cat_variant", 11), ("frog_variant", 3)]:
            rows = self.doc["holders"][registry]
            self.assertEqual(len(rows), count, registry)
            self.assertEqual([row["id"] for row in rows], list(range(count)), registry)
            for row in rows:
                self.assertEqual(row["hex"], oracle.varint(row["id"]).hex(), registry)
                self.assertTrue(row["name"].startswith("minecraft:"), registry)

    def test_the_sibling_holder_shape_is_the_id_plus_one(self):
        shape = {(row["id"], row["probe"]): row["outcome"] for row in self.doc["shape"]}
        # Built-in registries resolve wire 0 straight to an entry, so they are
        # the bare-id codec.
        for index in (22, 24):
            self.assertTrue(shape[(index, "00")].startswith("accepted:Reference"), index)
        # Datapack registries read wire 0 as an inline direct payload and only
        # reach the registry at wire 1, so the reference form is the id plus one.
        for index in (23, 26):
            self.assertTrue(shape[(index, "00")].startswith("refused:"), index)
            self.assertNotIn("Missing registry", shape[(index, "00")], index)
            self.assertIn("Missing registry", shape[(index, "01")], index)

    def test_the_jar_refuses_the_recorded_payloads(self):
        refused = {(row["id"], row["label"]) for row in self.doc["refused"]}
        self.assertTrue(refused)
        for index, label, _payload in oracle.refusals():
            self.assertIn((index, label), refused, label)
        for row in self.doc["refused"]:
            self.assertTrue(row["error"], row["label"])

    def test_the_artifact_is_its_own_manifest(self):
        doc = self.doc
        self.assertEqual(doc["oracle_sha256"],
                         hashlib.sha256(oracle.ORACLE.read_bytes()).hexdigest())
        self.assertEqual(doc["jar_sha256"], hashlib.sha256(
            Path(JAR).read_bytes()).hexdigest() if JAR.is_file() else doc["jar_sha256"])
        oracle.validate(doc)

    def test_the_class_trees_carry_every_kind_index_the_client_resolves(self):
        """The index half of `set_entity_data`: no payload byte names it."""
        doc = self.doc
        inspected = {row["class"]: row["fields"] for row in doc["classes"]}
        declared = {}
        for row in doc["fields"]:
            declared.setdefault(row["class"], []).append(row)
        self.assertEqual(set(inspected), set(oracle.ENTITY_CLASSES.values()))
        root = oracle.ENTITY_CLASSES[oracle.ROOT_CLASS]
        for kind, chain in ((row["class"], row["chain"]) for row in doc["chains"]):
            if kind == root:
                self.assertEqual(chain, [], "the root has no ancestors")
            else:
                self.assertEqual(chain[0], root, kind)
                self.assertNotIn(kind, chain, f"{kind} is its own ancestor")
            # One contiguous range per class, allocated after the parent's:
            # flattening the chain must reproduce `0..n-1` exactly.
            flattened = []
            for ancestor in chain + [kind]:
                flattened.extend(row["index"] for row in declared.get(ancestor) or [])
            self.assertEqual(flattened, list(range(len(flattened))), kind)
            for row in declared.get(kind) or []:
                self.assertTrue(row["name"], f"{kind} field has no name")
                self.assertLess(row["serializer"], oracle.SERIALIZER_COUNT)
            self.assertEqual(len(declared.get(kind) or []), inspected[kind], kind)


class FailClosed(unittest.TestCase):
    """A tampered artifact must be rejected, not absorbed."""

    @classmethod
    def setUpClass(cls):
        cls.doc = artifact_doc()

    def expect_failure(self, doc, needle):
        with self.assertRaises(SystemExit) as caught:
            oracle.validate(doc)
        self.assertIn(needle, str(caught.exception))

    def test_a_dropped_vector_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["vectors"] = [row for row in doc["vectors"]
                          if not row["label"].startswith("pose_")]
        self.expect_failure(doc, "missing vectors")

    def test_a_duplicated_vector_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["vectors"].append(copy.deepcopy(doc["vectors"][0]))
        self.expect_failure(doc, "duplicated")

    def test_a_rewritten_payload_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["vectors"][0]["payload_hex"] = "8b"
        self.expect_failure(doc, "differ from the requested payload")

    def test_a_noncanonical_vector_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["vectors"][0]["canonical"] = False
        self.expect_failure(doc, "is not canonical")

    def test_an_accepted_refusal_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["refused"] = doc["refused"][1:]
        self.expect_failure(doc, "was accepted")

    def test_an_offset_holder_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["holders"]["cat_variant"][3]["hex"] = "04"
        self.expect_failure(doc, "is not the bare registry id")

    def test_a_short_serializer_table_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["serializers"] = doc["serializers"][:30]
        doc["serializer_count"] = 30
        self.expect_failure(doc, "serializers")

    def test_a_gap_in_the_serializer_table_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["serializers"][7]["id"] = 6
        self.expect_failure(doc, "0..=30")

    def test_a_shuffled_class_range_fails_closed(self):
        # Two fields of one class swapped is the defect this oracle exists for:
        # the range stays contiguous, the indices stay in bounds, and a client
        # still reads a component where the server wrote an int.
        doc = copy.deepcopy(self.doc)
        rows = [row for row in doc["fields"] if row["class"] == "TextDisplay"]
        self.assertEqual(len(rows), 5, "TextDisplay declares five fields")
        rows[0]["index"], rows[1]["index"] = rows[1]["index"], rows[0]["index"]
        self.expect_failure(doc, "contiguous range")

    def test_a_broken_chain_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        for row in doc["chains"]:
            if row["class"] == "Arrow":
                row["chain"] = row["chain"][:2]
        self.expect_failure(doc, "parent-first")

    def test_a_missing_class_tree_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["chains"] = [row for row in doc["chains"] if row["class"] != "Zombie"]
        self.expect_failure(doc, "chain")

    def test_a_foreign_jar_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        digests = {"jar_sha1": "0" * 40, "jar_sha256": "0" * 64}
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc), digests, fixture=FIXTURE)
        self.assertIn("different jar", str(caught.exception))

    def test_a_stale_probe_fails_closed(self):
        # `verify` re-reads the probe, so a changed probe invalidates the
        # artifact instead of leaving a silently older reference in place.
        doc = copy.deepcopy(self.doc)
        doc["oracle_sha256"] = "0" * 64
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc), digests_from_doc(doc),
                          fixture=FIXTURE)
        self.assertIn("different probe", str(caught.exception))

    def test_a_missing_artifact_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc), digests_from_doc(doc),
                          fixture=Path("/nonexistent/entity-metadata.json"))
        self.assertIn("missing", str(caught.exception))

    def test_a_drifted_artifact_fails_closed(self):
        doc = copy.deepcopy(self.doc)
        doc["vectors"][0]["decoded"] = "tampered"
        with self.assertRaises(SystemExit) as caught:
            oracle.verify(oracle.artifact_bytes(doc), digests_from_doc(doc),
                          fixture=FIXTURE)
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
        data, digests = oracle.generate(JAR)
        self.assertEqual(data, FIXTURE.read_bytes(),
                         "artifact differs from the pinned jar; rerun --write")
        oracle.verify(data, digests)


if __name__ == "__main__":
    unittest.main()
