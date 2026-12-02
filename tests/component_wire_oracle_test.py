#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 component wire vectors: artifact anchors, pin parity, fail-closed.

`assets/component_wire_vectors_1211.json` holds one row per
`minecraft:data_component_type` id: the bytes the pinned server jar's own
`DataComponentType.streamCodec()` writes for a live value, the same value inside
a one-entry `DataComponentPatch.STREAM_CODEC`, and the payloads the jar's decoder
refuses. `tools/component_wire_oracle.py` writes it and `--verify` re-extracts
from the jar and compares.

Groups are separated by what they need:

  ArtifactFacts    the generated artifact alone. Skips with a printed reason in a
                   checkout that carries no generated data.
  PinParity        the tracked digest manifest against the artifact. No jar.
  FailClosed       tampered artifacts and pins. No jar, no oracle run.
  GeneratorParity  the pinned 1.21.1 server jar. Regenerates the artifact and
                   compares the bytes. Skips with a printed reason without it.
"""

import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import component_wire_oracle as wire  # noqa: E402
import vanilla_java  # noqa: E402

ASSET = ROOT / "assets/component_wire_vectors_1211.json"
PIN = ROOT / "tools/component_wire_vectors.pin.json"
JAR = Path(os.environ.get("MEGU_VANILLA_SERVER_JAR", str(vanilla_java.DEFAULT_JAR)))
INTANGIBLE = 19


def artifact_doc():
    if not ASSET.is_file():
        raise unittest.SkipTest(
            f"artifact absent ({ASSET}); generate it with "
            "`python3 tools/component_wire_oracle.py --write`")
    return json.loads(ASSET.read_text(encoding="utf-8"))


def pin_doc():
    if not PIN.is_file():
        raise unittest.SkipTest(f"pin absent ({PIN})")
    return json.loads(PIN.read_text(encoding="utf-8"))


def digests_from_pin():
    pin = pin_doc()
    return {"jar_sha1": pin["jar_sha1"], "jar_sha256": pin["jar_sha256"]}


def render(doc):
    """The artifact bytes for a (possibly tampered) document."""
    return wire.artifact_bytes({key: doc[key] for key in (
        "minecraft", "protocol", "extractor", "extractor_version", "jar_sha1",
        "jar_sha256", "component_count", "components", "negative", "pinned_payloads")})


class ArtifactFacts(unittest.TestCase):
    """The artifact must carry the jar's own wire bytes for all 57 ids."""

    @classmethod
    def setUpClass(cls):
        cls.doc = artifact_doc()
        cls.components = cls.doc["components"]

    def test_header_pins_the_generator_jar_and_protocol(self):
        self.assertEqual(self.doc["minecraft"], "1.21.1")
        self.assertEqual(self.doc["protocol"], 767)
        self.assertEqual(self.doc["extractor"], wire.EXTRACTOR)
        self.assertEqual(self.doc["extractor_version"], wire.EXTRACTOR_VERSION)
        self.assertEqual(self.doc["jar_sha1"], vanilla_java.JAR_SHA1)
        self.assertEqual(self.doc["component_count"], 57)

    def test_every_registry_id_is_present_in_registry_order(self):
        self.assertEqual(len(self.components), 57)
        for index, row in enumerate(self.components):
            self.assertEqual(row["id"], index, row["name"])
            self.assertTrue(row["name"].startswith("minecraft:"), row["name"])
            self.assertTrue(row["roundtrip_verified"], row["name"])

    def test_intangible_projectile_is_the_empty_compound(self):
        # `DataComponents.INTANGIBLE_PROJECTILE` is `persistent(Unit.CODEC)` with
        # no `networkSynchronized` codec, so the derived stream codec writes
        # `Unit.CODEC`'s empty compound, never zero bytes.
        row = self.components[INTANGIBLE]
        self.assertEqual(row["name"], "minecraft:intangible_projectile")
        self.assertEqual(row["value_hex"], "0a00")
        self.assertEqual(row["patch_hex"], "0100130a00")

    def test_every_patch_frames_its_own_value(self):
        for index, row in enumerate(self.components):
            header = "0100" + _varint(index)
            self.assertTrue(row["patch_hex"].startswith(header), row["name"])
            self.assertTrue(row["patch_hex"].endswith(row["value_hex"]), row["name"])

    def test_the_jar_refuses_the_recorded_payloads(self):
        negative = self.doc["negative"]
        self.assertTrue(negative)
        ids = {row["id"] for row in negative}
        self.assertIn(INTANGIBLE, ids, "intangible_projectile must refuse zero bytes")

    def test_the_repository_table_is_accepted_and_canonical(self):
        # `proto/src/codec.rs`'s hand-written table is the single source the other
        # two owners mirror; the jar must decode every entry and re-encode it to
        # the same bytes, or the table spells a shape vanilla never writes.
        pinned = self.doc["pinned_payloads"]
        self.assertEqual(len(pinned), 57)
        for index, row in enumerate(pinned):
            self.assertEqual(row["id"], index, row["name"])
            self.assertTrue(row["accepted"], row["name"])
            self.assertTrue(row["canonical"], row["name"])


def _varint(value):
    """The patch header's VarInt spelling of a registry id."""
    out = []
    rest = value
    while True:
        bits = rest & 0x7F
        rest >>= 7
        if rest:
            bits |= 0x80
        out.append(f"{bits:02x}")
        if not rest:
            return "".join(out)


class PinParity(unittest.TestCase):
    """The tracked manifest is exactly what the generator writes."""

    def test_pin_matches_the_artifact_bytes(self):
        if not ASSET.is_file():
            raise unittest.SkipTest(f"artifact absent ({ASSET})")
        pin = pin_doc()
        expected = json.loads(wire.manifest(ASSET.read_bytes(), digests_from_pin()))
        self.assertEqual(pin, expected)

    def test_verify_accepts_the_generated_pair(self):
        if not ASSET.is_file():
            raise unittest.SkipTest(f"artifact absent ({ASSET})")
        wire.verify(ASSET.read_bytes(), digests_from_pin())


class FailClosed(unittest.TestCase):
    """A tampered artifact or pin must be rejected, not absorbed."""

    def setUp(self):
        self.doc = artifact_doc()
        self.digests = digests_from_pin()

    def verify_document(self, doc, digests=None):
        """Verify a rendered document plus its matching pin in a temp dir."""
        data = render(doc)
        with tempfile.TemporaryDirectory() as tmp:
            asset = Path(tmp) / "vectors.json"
            pin = Path(tmp) / "pin.json"
            asset.write_bytes(data)
            pin.write_text(wire.manifest(data, digests or self.digests))
            wire.verify(data, digests or self.digests, asset=asset, pin=pin)

    def test_a_missing_component_id_fails_closed(self):
        doc = json.loads(json.dumps(self.doc))
        del doc["components"][INTANGIBLE]
        doc["component_count"] = len(doc["components"])
        with self.assertRaises(SystemExit) as caught:
            self.verify_document(doc)
        self.assertIn("component rows", str(caught.exception))

    def test_a_duplicate_component_id_fails_closed(self):
        doc = json.loads(json.dumps(self.doc))
        doc["components"][INTANGIBLE]["id"] = INTANGIBLE - 1
        with self.assertRaises(SystemExit) as caught:
            self.verify_document(doc)
        self.assertIn("names id", str(caught.exception))

    def test_a_tampered_value_fails_closed(self):
        data = bytearray(ASSET.read_bytes())
        needle = b'"value_hex": "0a00"'
        index = bytes(data).index(needle)
        data[index + len(needle) - 3:index + len(needle) - 2] = b"1"
        with tempfile.TemporaryDirectory() as tmp:
            asset = Path(tmp) / "vectors.json"
            pin = Path(tmp) / "pin.json"
            asset.write_bytes(bytes(data))
            pin.write_text(wire.manifest(ASSET.read_bytes(), self.digests))
            with self.assertRaises(SystemExit) as caught:
                wire.verify(bytes(data), self.digests, asset=asset, pin=pin)
            self.assertIn("differs", str(caught.exception))

    def test_a_tampered_pin_fails_closed(self):
        data = ASSET.read_bytes()
        with tempfile.TemporaryDirectory() as tmp:
            asset = Path(tmp) / "vectors.json"
            pin = Path(tmp) / "pin.json"
            asset.write_bytes(data)
            pin.write_text(wire.manifest(data, self.digests).replace('"format": 1',
                                                                   '"format": 2'))
            with self.assertRaises(SystemExit) as caught:
                wire.verify(data, self.digests, asset=asset, pin=pin)
            self.assertIn("differs", str(caught.exception))

    def test_a_missing_artifact_fails_closed(self):
        data = ASSET.read_bytes()
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(SystemExit) as caught:
                wire.verify(data, self.digests, asset=Path(tmp) / "absent.json",
                            pin=Path(tmp) / "absent-pin.json")
            self.assertIn("missing", str(caught.exception))

    def test_a_noncanonical_pinned_payload_fails_closed(self):
        doc = json.loads(json.dumps(self.doc))
        doc["pinned_payloads"][0]["canonical"] = False
        with self.assertRaises(SystemExit) as caught:
            self.verify_document(doc)
        self.assertIn("canonical", str(caught.exception))


class GeneratorParity(unittest.TestCase):
    """The artifact cannot drift from the jar that produced it."""

    def test_regenerated_bytes_match_the_artifact(self):
        if not ASSET.is_file():
            raise unittest.SkipTest(f"artifact absent ({ASSET})")
        if not JAR.is_file():
            raise unittest.SkipTest(
                f"pinned server jar absent ({JAR}); set MEGU_VANILLA_SERVER_JAR to regenerate")
        if hashlib.sha1(JAR.read_bytes()).hexdigest() != vanilla_java.JAR_SHA1:
            raise unittest.SkipTest(f"{JAR} is not the pinned 1.21.1 server jar")
        data, digests = wire.generate(JAR)
        self.assertEqual(data, ASSET.read_bytes(),
                         "artifact differs from the pinned jar; rerun --write")
        self.assertEqual(json.loads(wire.manifest(data, digests)), pin_doc())


if __name__ == "__main__":
    unittest.main()
