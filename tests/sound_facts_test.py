#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 `minecraft:sound_event` registry and sculk vibration frequencies.

`assets/sound_facts_1211.json` carries the two tables three Rust call sites used
to restate by hand: the sound-event registry in raw-id order (the zero-based
ordinal `Registry.writeById` puts on the wire as `id + 1`, i.e. what a client
decodes for a holder-form sound packet) and the per-`GameEvent` frequency
`VibrationSystem.getGameEventFrequency` answers.

The extractor is `tools/vanilla_data/Extract.java` (the game's own registries,
read after `SoundEvents` / `Vibrations` have run their static initializers) and
the writer is `tools/vanilla_data/build_vanilla_data.py`, which cross-checks every
id and name against the data generator's `registries.json`. The numbers below are
quoted so a reader regression cannot pass by agreeing with itself; the data path
is the extractor, never these constants.

Groups are separated by what they need:

  ArtifactFacts   the generated artifact alone: header pins, the dense registry,
                  the bare-path spelling and the frequency range.
  RegistryOrder   the ordinals themselves - the ids a client decodes - and the
                  events the `VibrationSystem` map deliberately leaves out.
  ClientFallback  the 30-entry hand table in `client-app/src/sound_assets.rs`
                  must agree with the artifact ordinal for ordinal, and it must
                  stay a fallback rather than the answer.
  ServerLookup    `src/item_registry.rs` reads both sections and exposes them as
                  the two lookups the sculk and sound paths call.
  Pipeline        `build_vanilla_data.py --sounds-only` against a synthetic
                  extract dir: proves the artifact comes out of the checked path
                  and that each cross-check refuses a corrupted input instead of
                  writing a plausible table.

Run: python3 -m unittest tests.sound_facts_test -v
"""

import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_java  # noqa: E402

ASSET = ROOT / "assets/sound_facts_1211.json"
BUILD = ROOT / "tools/vanilla_data/build_vanilla_data.py"
EXTRACTOR_PATH = ROOT / "tools/vanilla_data/Extract.java"
ITEM_REGISTRY = ROOT / "src/item_registry.rs"
SOUND_ASSETS = ROOT / "client-app/src/sound_assets.rs"

MINECRAFT = "1.21.1"
GENERATOR = "tools/vanilla_data/gen_vanilla_data.sh"
EXTRACTOR = "tools/vanilla_data/Extract.java"
FORMAT = 1

# `sys.executable` is `/proc/self/exe`, which reports the launcher rather than the
# interpreter when this file runs under one (an AppImage exporting `APPIMAGE`), so
# fall back to the interpreter name on `PATH` instead of spawning the launcher.
PYTHON = sys.executable if Path(sys.executable).name.lower().startswith("python") else "python3"

# The pinned 1.21.1 registry: `SoundEvents.<clinit>` registers 1611 events and the
# raw ids run 0..1610 with no gap, so an artifact that lost or gained a row (or
# wrote a sparse table) fails here instead of shifting every ordinal past it.
SOUND_EVENT_COUNT = 1611
GAME_EVENT_FREQUENCIES = 55
# `VibrationSystem` frequencies run 1..15: 0 is the map's default ("no vibration")
# and 15 the loudest resonance, so neither bound can be a stored value.
MIN_FREQUENCY = 1
MAX_FREQUENCY = 15
# `minecraft:game_event` registry entries the `Vibrations.FREQUENCIES` map does
# not carry, i.e. events with no vibration of their own: `shriek` and the tendril
# click have their own sculk paths, the jukebox events travel as a sound, and an
# interaction that has not finished is not a vibration.
SILENT_GAME_EVENTS = {
    "item_interact_start",
    "jukebox_play",
    "jukebox_stop_play",
    "sculk_sensor_tendrils_clicking",
    "shriek",
}

# The ids a 1.21.1 client decodes for a holder-form sound packet. Each is the raw
# id `SoundEvents` registers the name at, which is also its `registries.json`
# protocol_id.
SOUND_ORDINAL_ANCHORS = {
    0: "entity.allay.ambient_with_item",
    7: "ambient.cave",
    8: "ambient.basalt_deltas.additions",
    992: "block.note_block.harp",
    1109: "entity.player.hurt",
    1114: "entity.player.levelup",
    1361: "block.stone.break",
    1427: "ui.button.click",
    1610: "event.mob_effect.raid_omen",
}

# `Vibrations.FREQUENCIES` values: the loudness of one game event in the sculk
# sensor's frequency table, low (1) to loudest (15).
FREQUENCY_ANCHORS = {
    "step": 1,
    "flap": 1,
    "swim": 1,
    "hit_ground": 2,
    "splash": 2,
    "projectile_land": 2,
    "instrument_play": 3,
    "projectile_shoot": 3,
    "elytra_glide": 4,
    "entity_action": 4,
    "unequip": 4,
    "equip": 5,
    "entity_dismount": 5,
    "entity_interact": 6,
    "shear": 6,
    "entity_damage": 7,
    "drink": 8,
    "eat": 8,
    "block_close": 9,
    "block_deactivate": 9,
    "block_detach": 9,
    "container_close": 9,
    "block_activate": 10,
    "block_open": 10,
    "container_open": 10,
    "note_block_play": 10,
    "prime_fuse": 10,
    "block_change": 11,
    "block_destroy": 12,
    "fluid_pickup": 12,
    "block_place": 13,
    "fluid_place": 13,
    "entity_place": 14,
    "lightning_strike": 14,
    "teleport": 14,
    "entity_die": 15,
    "explode": 15,
}


def artifact():
    if not ASSET.is_file():
        raise unittest.SkipTest(
            f"artifact absent ({ASSET}); generate it with "
            f"`{GENERATOR}` for the pinned {MINECRAFT} server jar")
    return json.loads(ASSET.read_text(encoding="utf-8"))


def rust_fallback_table():
    """The `(ordinal, name)` rows of `SOUND_ID_TO_NAME` in `sound_assets.rs`."""
    source = SOUND_ASSETS.read_text(encoding="utf-8")
    start = source.index("const SOUND_ID_TO_NAME")
    body = source[start:source.index("];", start)]
    return [(int(ordinal), name)
            for ordinal, name in re.findall(r'\((\d+),\s*"([^"]+)"\)', body)]


class ArtifactFacts(unittest.TestCase):
    """The generated artifact alone: header, dense registry, spelled facts."""

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()

    def test_header_pins_the_generator_and_the_jar(self):
        document = self.document
        self.assertEqual(document["format"], FORMAT)
        self.assertEqual(document["minecraft"], MINECRAFT)
        self.assertEqual(document["jar_sha1"], vanilla_java.JAR_SHA1)
        self.assertEqual(document["extractor"], EXTRACTOR)
        self.assertEqual(document["generated_by"], GENERATOR)
        # Both sections must carry their derivation: an unattributed table is the
        # hand-maintained shape this lane removes.
        self.assertEqual(set(document["derivation"]), {"sound_events", "game_event_frequencies"})
        self.assertIn("BuiltInRegistries.SOUND_EVENT",
                      document["derivation"]["sound_events"])
        self.assertIn("Registry.writeById", document["about"])

    def test_the_registry_is_dense_and_names_the_registry_classes(self):
        document = self.document
        events = document["sound_events"]
        self.assertEqual(len(events), SOUND_EVENT_COUNT)
        self.assertEqual(events, list(dict.fromkeys(events)), "duplicate sound event name")
        for ordinal, name in enumerate(events):
            # The table is keyed positionally, so a bare path is the contract: a
            # `minecraft:` prefix or a stray namespace never reaches a lookup.
            self.assertIsInstance(name, str, ordinal)
            self.assertTrue(name, f"sound event {ordinal} is empty")
            self.assertNotIn(":", name, f"sound event {ordinal} is not a bare path")
        self.assertIn("VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT",
                      document["derivation"]["game_event_frequencies"])

    def test_the_frequency_table_only_carries_real_frequencies(self):
        frequencies = self.document["game_event_frequencies"]
        self.assertEqual(len(frequencies), GAME_EVENT_FREQUENCIES)
        for name, frequency in frequencies.items():
            self.assertIsInstance(name, str, name)
            self.assertNotIn(":", name, f"game event {name} is not a bare path")
            self.assertIsInstance(frequency, int, name)
            # 0 is the map's default, so a stored 0 would be a row the game does
            # not distinguish from "no vibration at all".
            self.assertGreaterEqual(frequency, MIN_FREQUENCY, name)
            self.assertLessEqual(frequency, MAX_FREQUENCY, name)


class RegistryOrder(unittest.TestCase):
    """The ordinals a client decodes, and the events with no vibration."""

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()
        cls.events = cls.document["sound_events"]
        cls.frequencies = cls.document["game_event_frequencies"]

    def test_sound_ordinals_are_the_ones_vanilla_registers(self):
        for ordinal, name in SOUND_ORDINAL_ANCHORS.items():
            self.assertEqual(self.events[ordinal], name, f"ordinal {ordinal}")
        # The holder form (`ordinal + 1`) must not be what the table is keyed by:
        # the old hand table was off by one for its first half, and eight entries
        # shifted for the rest.
        for ordinal, name in SOUND_ORDINAL_ANCHORS.items():
            if ordinal + 1 < len(self.events):
                self.assertNotEqual(self.events[ordinal + 1], name,
                                    f"ordinal {ordinal} looks keyed by the holder id")

    def test_every_sound_the_townsfolk_folk_sounds_are_present(self):
        # A handful the client's sound paths name: a table that silently lost the
        # 1.21 additions fails here rather than falling back to a placeholder.
        for name in ("entity.breeze.idle_air", "block.vault.open_shutter",
                     "entity.bogged.ambient", "ui.toast.challenge_complete",
                     "music.overworld.deep_dark", "block.trial_spawner.ambient"):
            self.assertIn(name, self.events, name)

    def test_vibration_frequencies_are_the_ones_the_map_holds(self):
        for name, frequency in FREQUENCY_ANCHORS.items():
            self.assertEqual(self.frequencies[name], frequency, name)
        # The resonance ladder is `resonate_1` .. `resonate_15` at 1..15, which is
        # what makes `SCULK_SENSOR`'s comparison against a signal strength work.
        for step in range(1, 16):
            self.assertEqual(self.frequencies[f"resonate_{step}"], step, step)

    def test_the_events_vanilla_gives_no_vibration_are_absent(self):
        self.assertEqual(set(self.frequencies) & SILENT_GAME_EVENTS, set())
        # And an absent event is not a stored zero: the map simply has no row.
        self.assertNotIn("shriek", self.frequencies)
        self.assertNotIn(0, set(self.frequencies.values()))


class ClientFallback(unittest.TestCase):
    """`client-app/src/sound_assets.rs` answers from the artifact, table only as fallback."""

    @classmethod
    def setUpClass(cls):
        cls.events = artifact()["sound_events"]
        cls.source = SOUND_ASSETS.read_text(encoding="utf-8")
        cls.table = rust_fallback_table()

    def test_the_artifact_is_the_answer_and_the_table_is_the_fallback(self):
        self.assertIn('"assets/sound_facts_1211.json"', self.source)
        self.assertIn("pub fn sound_name_for_id(id: u32) -> Option<&'static str>", self.source)
        lookup = self.source[self.source.index(
            "pub fn sound_name_for_id(id: u32)"):]
        lookup = lookup[:lookup.index("\n}\n")]
        # The production path reads the registry; the hand table is only the arm
        # that runs when the artifact is not mounted.
        self.assertIn("sound_facts_names", lookup)
        self.assertIn("sound_fallback_name", lookup)
        # A fallback is a defect, so the loader reports it once per process
        # instead of silently answering from the 30-row table.
        loader = self.source[self.source.index("fn load_sound_facts()"):]
        loader = loader[:loader.index("\n}\n")]
        self.assertIn("report(", loader)
        self.assertIn("not found", loader)
        self.assertIn('eprintln!("megu-client: sound facts: {reason}")', self.source)
        # Ordinals are the array index, so the artifact must be pinned by the
        # header the extractor writes, not merely read positionally.
        for pin in ("SOUND_FACTS_FORMAT", "SOUND_FACTS_JAR_SHA1", "SOUND_FACTS_MINECRAFT",
                    "SOUND_FACTS_EXTRACTOR"):
            self.assertIn(pin, self.source, pin)
        self.assertIn('"59353fb40c36d304f2035d51e7d6e6baa98dc05c"', self.source)

    def test_every_fallback_row_is_the_artifact_row_at_that_ordinal(self):
        # The table is the only name source in a checkout with no artifact, so a
        # wrong row there is a wrong event name on the wire. 17 of the 30 rows
        # were wrong before this lane: `(750, "entity.item_frame.place")` named
        # `entity.iron_golem.death`.
        self.assertEqual(len(self.table), 30)
        for ordinal, name in self.table:
            self.assertEqual(self.events[ordinal], name,
                             f"fallback row {ordinal} disagrees with the artifact")

    def test_the_fallback_is_a_subset_of_the_registry(self):
        names = {name for _, name in self.table}
        self.assertLessEqual(names, set(self.events))
        self.assertLess(len(names), len(self.events), "the fallback became the table")
        self.assertEqual([ordinal for ordinal, _ in self.table],
                         sorted(ordinal for ordinal, _ in self.table))


class ServerLookup(unittest.TestCase):
    """`src/item_registry.rs` parses both sections and exposes the two lookups."""

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()
        cls.source = ITEM_REGISTRY.read_text(encoding="utf-8")

    def test_the_loader_reads_the_sections_the_artifact_writes(self):
        for section in ("sound_events", "game_event_frequencies"):
            self.assertIn(f'"{section}"', self.source, section)
        self.assertIn('const SOUND_FACTS_ASSET: &str = "assets/sound_facts_1211.json";',
                      self.source)
        # The header pins: another jar's table must not be read as this build's.
        for pin in ("SOUND_FACTS_FORMAT", "SOUND_FACTS_JAR_SHA1",
                    "SOUND_FACTS_MINECRAFT", "SOUND_FACTS_EXTRACTOR"):
            self.assertIn(pin, self.source, pin)

    def test_both_lookups_are_frozen_at_their_pinned_signature(self):
        self.assertIn(
            "pub(crate) fn sound_event_id_by_name(name: &str) -> Option<u32>", self.source)
        self.assertIn(
            "pub(crate) fn game_event_vibration_frequency(name: &str) -> Option<u8>",
            self.source)
        # The API pins keep the signatures compile-checked while the call sites
        # still hold their own tables.
        self.assertIn("const _: fn(&str) -> Option<u32> = sound_event_id_by_name;",
                      self.source)
        self.assertIn("const _: fn(&str) -> Option<u8> = game_event_vibration_frequency;",
                      self.source)

    def test_the_loader_bounds_the_values_it_accepts(self):
        # A frequency outside 1..=15 and a name with a namespace are refused at
        # load, so a corrupted artifact cannot answer a wrong vibration.
        self.assertIn("(1.0..=15.0).contains(&frequency)", self.source)
        self.assertIn('name.contains(\':\')', self.source)
        # And the ordinal table is reverse-indexed exactly once.
        self.assertIn("sound_event_ids", self.source)


class Pipeline(unittest.TestCase):
    """`--sounds-only` writes the artifact and refuses each corrupted input."""

    SOUND_EVENTS = [("0", "minecraft:entity.allay.ambient_with_item"),
                    ("1", "minecraft:ambient.cave"),
                    ("2", "minecraft:ui.button.click")]
    # The extractor writes the registry key, so a frequency row is namespaced;
    # the artifact strips the prefix.
    FREQUENCIES = ["minecraft:ambient.cave\t1", "minecraft:step\t2"]

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.extract = self.root / "extract"
        self.reports = self.root / "reports"
        self.out = self.root / "repo"
        self.write_fixture()

    def write_fixture(self, *, sound_events=None, frequencies=None,
                      report_sounds=None, report_game_events=None):
        self.extract.mkdir(parents=True, exist_ok=True)
        self.reports.mkdir(parents=True, exist_ok=True)
        sound_rows = self.SOUND_EVENTS if sound_events is None else sound_events
        (self.extract / "sound_events.tsv").write_text(
            "".join("\t".join(row) + "\n" for row in sound_rows))
        frequency_rows = self.FREQUENCIES if frequencies is None else frequencies
        (self.extract / "game_event_frequencies.tsv").write_text(
            "".join(row + "\n" for row in frequency_rows))
        # The report agrees with the rows this fixture wrote, so a test that
        # mutates one table fails on the check under test instead of on an
        # unrelated disagreement between the two inputs.
        sound_entries = report_sounds if report_sounds is not None else {
            name: {"protocol_id": int(raw_id)} for raw_id, name in sound_rows}
        game_event_entries = report_game_events if report_game_events is not None else {
            name: {"protocol_id": ordinal}
            for ordinal, name in enumerate(("minecraft:ambient.cave", "minecraft:step"))}
        (self.reports / "registries.json").write_text(json.dumps({
            "minecraft:sound_event": {"entries": sound_entries},
            "minecraft:game_event": {"entries": game_event_entries},
        }))

    def build(self):
        return subprocess.run(
            [PYTHON, str(BUILD), "--sounds-only", str(self.extract),
             str(self.reports), str(self.out), vanilla_java.JAR_SHA1],
            capture_output=True, text=True)

    def artifact(self):
        return self.out / "assets/sound_facts_1211.json"

    def test_intact_fixture_writes_the_artifact(self):
        run = self.build()
        self.assertEqual(run.returncode, 0, run.stderr)
        facts = json.loads(self.artifact().read_text(encoding="utf-8"))
        self.assertEqual(facts["format"], FORMAT)
        self.assertEqual(facts["minecraft"], MINECRAFT)
        self.assertEqual(facts["jar_sha1"], vanilla_java.JAR_SHA1)
        self.assertEqual(facts["sound_events"],
                         ["entity.allay.ambient_with_item", "ambient.cave",
                          "ui.button.click"])
        self.assertEqual(facts["game_event_frequencies"], {"ambient.cave": 1, "step": 2})

    def assert_refused(self, run, fragment, reason):
        # The script must fail on the check under test, not on anything else: a
        # bare non-zero exit would also pass for a typo in this fixture.
        self.assertNotEqual(run.returncode, 0, f"the table was accepted: {reason}")
        self.assertIn(fragment, run.stderr, f"failed for a different reason: {reason}")
        self.assertFalse(self.artifact().exists(), f"a rejected table was still written: {reason}")

    def test_refuses_a_non_contiguous_registry(self):
        self.write_fixture(sound_events=[("0", "minecraft:ambient.cave"),
                                         ("2", "minecraft:ui.button.click")])
        self.assert_refused(self.build(), "is out of order", "raw id 1 missing")

    def test_refuses_an_id_the_report_places_elsewhere(self):
        self.write_fixture(report_sounds={
            "minecraft:entity.allay.ambient_with_item": {"protocol_id": 0},
            "minecraft:ambient.cave": {"protocol_id": 7},
            "minecraft:ui.button.click": {"protocol_id": 2},
        })
        self.assert_refused(self.build(), "game says 1, report says 7",
                            "report places ambient.cave at 7, the game at 1")

    def test_refuses_a_count_the_report_does_not_agree_with(self):
        # The report carries an entry the game's registry does not: every row
        # agrees, so only the count check can catch the extra name.
        self.write_fixture(report_sounds={
            **{name: {"protocol_id": int(raw_id)} for raw_id, name in self.SOUND_EVENTS},
            "minecraft:entity.player.levelup": {"protocol_id": 3},
        })
        self.assert_refused(self.build(), "sound events, the data generator reports",
                            "the report gained a registry entry the game lacks")

    def test_refuses_a_name_outside_the_minecraft_namespace(self):
        self.write_fixture(sound_events=[("0", "minecraft:ambient.cave"),
                                         ("1", "megu:ambient.cave"),
                                         ("2", "minecraft:ui.button.click")])
        self.assert_refused(self.build(), "is not in the minecraft namespace",
                            "a sound event carries another namespace")

    def test_refuses_a_frequency_of_zero(self):
        self.write_fixture(frequencies=["minecraft:ambient.cave\t0"])
        self.assert_refused(self.build(), "vibration frequency 0",
                            "0 is the map's default, not a stored row")

    def test_refuses_a_frequency_above_the_loudest_resonance(self):
        self.write_fixture(frequencies=["minecraft:ambient.cave\t16"])
        self.assert_refused(self.build(), "vibration frequency 16",
                            "16 is outside 1..15")

    def test_refuses_a_frequency_for_an_unknown_game_event(self):
        self.write_fixture(frequencies=["minecraft:ambient.cave\t1",
                                        "minecraft:entity_roar\t4"])
        self.assert_refused(self.build(), "which is not a game event the data generator reports",
                            "the frequency table names a non-game-event")

    def test_refuses_a_duplicate_frequency_row(self):
        self.write_fixture(frequencies=["minecraft:ambient.cave\t1",
                                        "minecraft:ambient.cave\t2"])
        self.assert_refused(self.build(), "two vibration frequencies",
                            "the same event rowed twice")


class ExtractorSource(unittest.TestCase):
    """The extractor reads the game's own registries rather than a literal list."""

    @classmethod
    def setUpClass(cls):
        cls.source = EXTRACTOR_PATH.read_text(encoding="utf-8")

    def test_both_tables_come_from_the_bootstrapped_game(self):
        for marker in ("extractSoundFacts", "BuiltInRegistries.SOUND_EVENT",
                       "VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT", "Vibrations"):
            self.assertIn(marker, self.source, marker)
        # `SoundEvents` and `Vibrations` fill their tables from a class
        # initializer, so the extractor has to run them explicitly: reading the
        # registry without that reads it empty.
        self.assertIn("initializeClass(", self.source)
        self.assertIn('initializeClass("net/minecraft/sound/SoundEvents")', self.source)

    def test_the_equipment_slot_table_comes_from_the_equipment_predicate(self):
        self.assertIn("extractItemEquipmentSlots", self.source)
        self.assertIn('method(equipmentC, "fromStack", stackC)', self.source)
        self.assertIn('method(equipmentC, "getSlotType")', self.source)


if __name__ == "__main__":
    unittest.main()
