#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Level-event sound facts: artifact invariants, generator parity, parser shapes.

Three groups, deliberately separated by what they need:

  ArtifactFacts    the generated artifact alone. Always runs; skips with a
                   printed reason when the artifact has not been generated in
                   this checkout (it is a local output, `.gitignore`d like every
                   other `assets/**/*_1211*` table).
  GeneratorParity  the pinned client jar plus the pinned Mojang mappings. Skips
                   with a printed reason when an input is absent, because a
                   silent pass there would be the exact false green this lane
                   exists to remove.
  BytecodeShapes   synthetic javap text, no jar. Proves the readers reject a
                   drifted shape instead of absorbing it.
"""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import level_event_sounds as facts_module  # noqa: E402

ASSET = ROOT / "assets/level_event_sounds_1211.json"
PIN = ROOT / "tools/level_event_sounds.pin.json"
JAR = facts_module.default_jar()
MAPPINGS = facts_module.default_mappings()

HEADER = ("format", "extractor_version", "generated_by", "minecraft", "jar_sha1",
          "mappings_sha256", "derivation", "counts", "sound_sources", "events")
ROW_FIELDS = ("id", "constant", "global", "sound", "source", "source_id", "volume",
              "pitch", "volume_formula", "pitch_formula", "volume_term", "pitch_term",
              "distance_delay", "floats", "data_dependent", "resolver", "delegates")
RESOLVERS = ("block_sound_group", "jukebox_song", "sound_stop", "external", "no_sound",
             "call")

# Vanilla anchors, read off the disassembly the extractor documents: the sound
# each case passes, the source constant, the two floats, and (for the ids a
# constant cannot answer) the resolver. Small on purpose — they are anchors, not
# the data path, and `GeneratorParity` proves the artifact is regenerated.
#
# 1032 is played through `SimpleSoundInstance.forLocalAmbience(sound, pitch,
# volume)`, which swaps its two floats into the sound instance's constructor:
# the formula is the pitch and `0.25` is the volume. 1010 goes through
# `forRecord`, which fixes 4.0/1.0 itself.
ANCHORS = {
    1000: ("block.dispenser.dispense", "BLOCKS", 4, 1.0, 1.0),
    1001: ("block.dispenser.fail", "BLOCKS", 4, 1.0, 1.2),
    1002: ("block.dispenser.launch", "BLOCKS", 4, 1.0, 1.2),
    1004: ("entity.firework_rocket.shoot", "NEUTRAL", 6, 1.0, 1.2),
    1015: ("entity.ghast.warn", "HOSTILE", 5, 10.0, None),
    1023: ("entity.wither.spawn", "HOSTILE", 5, 1.0, 1.0),
    1028: ("entity.ender_dragon.death", "HOSTILE", 5, 5.0, 1.0),
    1029: ("block.anvil.destroy", "BLOCKS", 4, 1.0, None),
    1030: ("block.anvil.use", "BLOCKS", 4, 1.0, None),
    1032: ("block.portal.travel", "AMBIENT", 8, 0.25, None),
    1038: ("block.end_portal.spawn", "HOSTILE", 5, 1.0, 1.0),
    1049: ("block.crafter.craft", "BLOCKS", 4, 1.0, 1.0),
    1050: ("block.crafter.fail", "BLOCKS", 4, 1.0, 1.0),
    1051: ("entity.wind_charge.throw", "BLOCKS", 4, 0.5, None),
    1501: ("block.lava.extinguish", "BLOCKS", 4, 0.5, None),
    1503: ("block.end_portal_frame.fill", "BLOCKS", 4, 1.0, 1.0),
    1505: ("item.bone_meal.use", "BLOCKS", 4, 1.0, 1.0),
    3000: ("block.end_gateway.spawn", "BLOCKS", 4, 10.0, None),
    3001: ("entity.ender_dragon.growl", "HOSTILE", 5, 64.0, None),
    3003: ("item.honeycomb.wax_on", "BLOCKS", 4, 1.0, 1.0),
    3006: ("block.sculk.charge", "BLOCKS", 4, None, None),
    3012: ("block.trial_spawner.spawn_mob", "BLOCKS", 4, 1.0, None),
    3013: ("block.trial_spawner.detect_player", "BLOCKS", 4, 1.0, None),
    3021: ("block.trial_spawner.spawn_item", "BLOCKS", 4, 1.0, None),
}
# `globalLevelEvent` is the three ids the renderer routes through it; the wire
# flag picks the method, so a fourth id here means the artifact drifted.
GLOBAL_EVENTS = (1023, 1028, 1038)
# `LevelEvent` has no constant for these any more — the door/trapdoor/fence-gate
# sounds moved to `BlockSetType` and travel as `sound_effect` packets. A row here
# means someone reintroduced the retired ids.
RETIRED_EVENTS = (1003, 1005, 1006, 1007, 1008, 1012, 1013, 1014)


def artifact():
    return json.loads(ASSET.read_text(encoding="utf-8"))


def require_asset(case):
    if not ASSET.is_file():
        case.skipTest(f"artifact absent ({ASSET}); run "
                      "tools/level_event_sounds.py --write")


def pinned_inputs_ready():
    return JAR.is_file() and MAPPINGS.is_file()


def row_of(data, event_id):
    for row in data["events"]:
        if row["id"] == event_id:
            return row
    return None


class ArtifactFacts(unittest.TestCase):
    """The artifact's own invariants, with no jar in reach."""

    def setUp(self):
        require_asset(self)
        self.data = artifact()

    def test_header_pins_the_generator_and_its_inputs(self):
        for key in HEADER:
            self.assertIn(key, self.data)
        self.assertEqual(self.data["format"], facts_module.SCHEMA_FORMAT)
        self.assertEqual(self.data["extractor_version"], facts_module.EXTRACTOR_VERSION)
        self.assertEqual(self.data["generated_by"], "tools/level_event_sounds.py")
        self.assertEqual(self.data["minecraft"], "1.21.1")
        self.assertEqual(self.data["jar_sha1"], facts_module.CLIENT_JAR_SHA1)
        self.assertEqual(len(self.data["mappings_sha256"]), 64)
        self.assertIn("bytecode", self.data["derivation"])

    def test_counts_match_the_rows(self):
        events = self.data["events"]
        counts = self.data["counts"]
        self.assertEqual(counts["events"], len(events))
        self.assertEqual(counts["constant_sound"],
                         sum(1 for row in events if row["sound"] is not None))
        self.assertEqual(counts["data_dependent"],
                         sum(1 for row in events if row["data_dependent"]))
        self.assertEqual(counts["global"],
                         sum(1 for row in events if row["global"]))
        self.assertEqual(sorted(row["id"] for row in events),
                         [row["id"] for row in events],
                         "rows must be emitted in event-id order")
        self.assertGreaterEqual(counts["events"], 80,
                               "the jar's two handlers dispatch far more ids")

    def test_every_row_carries_the_documented_fields(self):
        sources = self.data["sound_sources"]
        for row in self.data["events"]:
            for key in ROW_FIELDS:
                self.assertIn(key, row, f"event {row.get('id')} misses {key}")
            if row["sound"] is not None:
                self.assertNotIn(":", row["sound"], row["sound"])
                self.assertNotIn("/", row["sound"], row["sound"])
                self.assertTrue(row["sound"].count(".") >= 1, row["sound"])
                self.assertFalse(row["data_dependent"], row["id"])
                self.assertIsNone(row["resolver"])
            else:
                self.assertTrue(row["data_dependent"], row["id"])
                self.assertIsNotNone(row["resolver"], row["id"])
                self.assertTrue(row["resolver"].split(":")[0] in RESOLVERS,
                                row["resolver"])
            if row["source_id"] is not None:
                self.assertIn(row["source_id"], range(len(sources)))
                self.assertEqual(sources[row["source_id"]]["name"], row["source"])
            self.assertIn(row["floats"], facts_module.FLOAT_SOURCES, row["id"])
            named = [key for key in ("volume", "pitch")
                     if row[key] is not None or row[key + "_term"] is not None]
            for key in ("volume", "pitch"):
                if row[key] is not None:
                    self.assertIsInstance(row[key], float)
                if row[key + "_term"] is not None:
                    # A term is the same fact in a shape a consumer evaluates,
                    # so it always arrives with the text a human reads.
                    self.assertIsInstance(row[key + "_formula"], str, row["id"])
                    self.assertIsNone(row[key], row["id"])
            if row["floats"] == "handler":
                # The case itself pushed both, so both are named: a literal or
                # the expression the bytecode computes.
                self.assertEqual(len(named), 2, row["id"])
            else:
                # Every other row says whose fact the floats are, so a null
                # float never reads as "the vanilla default".
                self.assertEqual(named, [], row["id"])

    def test_sound_sources_are_vanilla_ordinals(self):
        names = [row["name"] for row in self.data["sound_sources"]]
        self.assertEqual(names, ["MASTER", "MUSIC", "RECORDS", "WEATHER", "BLOCKS",
                                 "HOSTILE", "NEUTRAL", "PLAYERS", "AMBIENT", "VOICE"])
        self.assertEqual([row["id"] for row in self.data["sound_sources"]], list(range(10)))

    def test_anchors_match_the_disassembly(self):
        for event_id, (sound, source, source_id, volume, pitch) in ANCHORS.items():
            row = row_of(self.data, event_id)
            self.assertIsNotNone(row, f"event {event_id} is missing")
            self.assertEqual(row["sound"], sound, event_id)
            self.assertEqual(row["source"], source, event_id)
            self.assertEqual(row["source_id"], source_id, event_id)
            self.assertEqual(row["volume"], volume, event_id)
            self.assertEqual(row["pitch"], pitch, event_id)

    def test_dynamic_pitches_name_the_expression(self):
        row = row_of(self.data, 1015)
        self.assertEqual(row["pitch_formula"], "(((randFloat()-randFloat())*0.2)+1.0)")
        row = row_of(self.data, 1009)
        self.assertEqual(row["pitch_formula"], "(2.6+((randFloat()-randFloat())*0.8))")
        # `forLocalAmbience(sound, pitch, volume)` swaps its floats into the
        # instance, so the pushed expression is the pitch and the literal 0.25
        # is the volume.
        row = row_of(self.data, 1032)
        self.assertEqual(row["pitch_formula"], "((randFloat()*0.4)+0.8)")
        self.assertEqual(row["volume"], 0.25)
        row = row_of(self.data, 3000)
        self.assertEqual(row["pitch_formula"], "((1.0+((randFloat()-randFloat())*0.2))*0.7)")

    def test_dynamic_floats_carry_an_evaluable_term(self):
        # The same expression in the shape a consumer evaluates: `0.4 * draw +
        # 0.8`, one `RandomSource.nextFloat()` per `random` leaf.
        row = row_of(self.data, 1032)
        self.assertEqual(row["pitch_term"],
                         {"op": "+",
                          "left": {"op": "*", "left": {"random": True},
                                   "right": {"literal": 0.4}},
                          "right": {"literal": 0.8}})
        # 2001 divides the destroyed block's group scalars, so the term names the
        # group instead of a number.
        row = row_of(self.data, 2001)
        self.assertEqual(row["pitch_term"],
                         {"op": "*", "left": {"sound_group": "pitch"},
                          "right": {"literal": 0.8}})
        self.assertEqual(row["volume_term"],
                         {"op": "/",
                          "left": {"op": "+", "left": {"sound_group": "volume"},
                                   "right": {"literal": 1.0}},
                          "right": {"literal": 2.0}})
        # A literal float carries no term: the row's own number is the fact.
        self.assertIsNone(row_of(self.data, 1000)["volume_term"])
        self.assertIsNone(row_of(self.data, 1000)["volume_formula"])

    def test_scale_float_cases_keep_the_half_step(self):
        # 1000 and 1001 share a case shape, so a drifted volume/pitch order shows
        # up as an anchor swap rather than a silent 1.0.
        self.assertEqual(row_of(self.data, 1000)["pitch"], 1.0)
        self.assertEqual(row_of(self.data, 1001)["pitch"], 1.2)

    def test_floats_the_case_derives_from_data_are_named_as_such(self):
        # `PARTICLES_SCULK_CHARGE` computes both floats from the `data` byte
        # (`0.15 + 0.02*charge^2*rand`), which only a live level can evaluate.
        row = row_of(self.data, 3006)
        self.assertEqual(row["floats"], "event_data")
        self.assertEqual(row["sound"], "block.sculk.charge")
        self.assertIsNone(row["volume"])
        self.assertIsNone(row["pitch"])
        # 1011 stops the record instead of starting one, and a delegate owns the
        # floats of the cases that hand their position to another class.
        self.assertEqual(row_of(self.data, 1011)["floats"], "stop")
        self.assertEqual(row_of(self.data, 1500)["floats"], "delegate")
        self.assertEqual(row_of(self.data, 2001)["floats"], "handler")

    def test_global_events_are_the_three_the_renderer_routes(self):
        self.assertEqual(tuple(sorted(row["id"] for row in self.data["events"]
                                      if row["global"])), GLOBAL_EVENTS)
        for event_id in GLOBAL_EVENTS:
            self.assertEqual(row_of(self.data, event_id)["global"], True)

    def test_destroy_block_event_carries_the_block_group_formula(self):
        row = row_of(self.data, 2001)
        self.assertIsNone(row["sound"])
        self.assertEqual(row["resolver"], "block_sound_group:break")
        self.assertEqual(row["source"], "BLOCKS")
        self.assertEqual(row["volume_formula"], "((sound_group.volume+1.0)/2.0)")
        self.assertEqual(row["pitch_formula"], "(sound_group.pitch*0.8)")

    def test_dynamic_ids_that_are_not_constants(self):
        # 1010 plays the record the `data` field names; 1011 stops one instead of
        # starting it. Both are rows, neither is a constant sound.
        jukebox = row_of(self.data, 1010)
        self.assertEqual(jukebox["resolver"], "jukebox_song")
        self.assertEqual(jukebox["source"], "RECORDS")
        self.assertEqual(jukebox["volume"], 4.0)
        self.assertEqual(jukebox["pitch"], 1.0)
        self.assertEqual(row_of(self.data, 1011)["resolver"], "sound_stop")

    def test_retired_ids_are_absent(self):
        ids = {row["id"] for row in self.data["events"]}
        for event_id in RETIRED_EVENTS:
            self.assertNotIn(event_id, ids,
                             "1.21.1 has no LevelEvent constant for these; the client "
                             "receives door sounds as sound_effect packets")

    def test_no_delegates_row_claims_a_sound(self):
        for row in self.data["events"]:
            if row["delegates"] is not None:
                self.assertIsNone(row["sound"], row["id"])
                self.assertEqual(row["resolver"], "external", row["id"])
                self.assertIn("owner", row["delegates"])
                self.assertIn("method", row["delegates"])


class GeneratorParity(unittest.TestCase):
    """The tracked pin must be exactly what the generator produces."""

    def test_tracked_pin_matches_the_generator(self):
        if not pinned_inputs_ready():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        facts = facts_module.build(JAR, MAPPINGS)
        rendered = facts_module.render(facts)
        pin = json.loads(PIN.read_text(encoding="utf-8"))
        self.assertEqual(pin["artifact_sha256"],
                         hashlib.sha256(rendered.encode()).hexdigest(),
                         "tools/level_event_sounds.pin.json is stale: rerun "
                         "tools/level_event_sounds.py --write")
        self.assertEqual(pin["artifact_bytes"], len(rendered.encode()))
        self.assertEqual(pin["artifact"], "assets/level_event_sounds_1211.json")
        self.assertEqual(pin["extractor"], "tools/level_event_sounds.py")
        self.assertEqual(pin["extractor_version"], facts_module.EXTRACTOR_VERSION)
        self.assertEqual(pin["jar_sha1"], facts_module.CLIENT_JAR_SHA1)
        self.assertEqual(pin["mappings_sha256"], facts["mappings_sha256"])
        if ASSET.is_file():
            self.assertEqual(ASSET.read_text(encoding="utf-8"), rendered,
                             "the local artifact was hand edited; rerun --write")

    def test_artifact_is_a_local_output_not_an_index_entry(self):
        ignored = subprocess.run(["git", "check-ignore", "-q", "--no-index",
                                  ASSET.relative_to(ROOT).as_posix()],
                                 cwd=ROOT, check=False)
        self.assertEqual(ignored.returncode, 0,
                         "assets/level_event_sounds_1211.json must stay a local "
                         "generator output; only the digest manifest is tracked")

    def test_verify_passes(self):
        if not pinned_inputs_ready():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        self.assertEqual(facts_module.verify(JAR, MAPPINGS), 0)


class BytecodeShapes(unittest.TestCase):
    """Readers reject a drifted shape instead of absorbing it."""

    def test_switch_tables_are_read_as_part_of_the_method(self):
        text = "\n".join([
            "  public void b(int, jd, int);",
            "    Code:",
            "         0: iload_1",
            "         1: lookupswitch  { // 2",
            "                    1000: 20",
            "                    1001: 26",
            "                 default: 40",
            "            }",
            "        20: iconst_1",
            "        21: goto 40",
            "        26: iconst_2",
            "        27: goto 40",
            "        40: return",
            "",
        ])
        methods = facts_module.parse_instructions(text)
        body = methods["public void b(int, jd, int)"]
        switch = [entry for entry in body if entry[1] == "lookupswitch"][0]
        self.assertEqual(switch[2]["rows"], [(1000, 20), (1001, 26)])
        self.assertEqual(switch[2]["default"], 40)
        self.assertIn((40, "return", ""), body)

    def test_printed_and_descriptor_parameters_agree(self):
        self.assertEqual(facts_module.printed_params("public void a(jm<cuv>, jd)"),
                         ["jm", "jd"])
        self.assertEqual(facts_module.descriptor_params("(Ljm;Ljd;)V"), ["jm", "jd"])
        self.assertEqual(facts_module.printed_params("public void b(int, jd, int)"),
                         facts_module.descriptor_params("(ILjd;I)V"))
        self.assertEqual(facts_module.descriptor_params("(DDDLavo;Lavq;FFZ)V")[:3],
                         ["double", "double", "double"])

    def test_sound_sources_keep_declaration_order(self):
        text = "\n".join([
            "  static {};",
            "    Code:",
            "         0: new           #1                  // class avq",
            "         3: dup",
            "         4: ldc           #2                  // String MASTER",
            "         6: iconst_0",
            "         7: ldc           #3                  // String master",
            "         9: invokespecial #4                  // Method \"<init>\":(Ljava/lang/String;ILjava/lang/String;)V",
            "        12: putstatic     #5                  // Field a:Lavq;",
            "        15: new           #1                  // class avq",
            "        18: dup",
            "        19: ldc           #6                  // String BLOCKS",
            "        21: iconst_4",
            "        22: ldc           #7                  // String block",
            "        24: invokespecial #4                  // Method \"<init>\":(Ljava/lang/String;ILjava/lang/String;)V",
            "        27: putstatic     #8                  // Field e:Lavq;",
            "        30: putstatic     #9                  // Field l:[Lavq;",
            "        33: return",
            "",
        ])
        body = facts_module.parse_instructions(text)["static {}"]
        sources, by_field = facts_module.sound_sources(body, _Mappings(), "avq")
        self.assertEqual([row["id"] for row in sources], [0, 1])
        self.assertEqual(by_field["a"]["name"], "MASTER")
        self.assertEqual(by_field["e"]["name"], "BLOCKS")

    def test_sound_event_names_come_from_the_registration_strings(self):
        text = "\n".join([
            "  static {};",
            "    Code:",
            "         0: ldc_w         #1                  // String entity.allay.death",
            "         3: invokestatic  #2                  // Method a:(Ljava/lang/String;)Lavo;",
            "         6: putstatic     #3                  // Field c:Lavo;",
            "         9: ldc_w         #4                  // String ambient.cave",
            "        12: invokestatic  #5                  // Method b:(Ljava/lang/String;)Ljm$c;",
            "        15: putstatic     #6                  // Field h:Ljm$c;",
            "        18: return",
            "",
        ])
        body = facts_module.parse_instructions(text)["static {}"]
        self.assertEqual(facts_module.sound_event_names(body),
                         {"c": "entity.allay.death", "h": "ambient.cave"})

    def test_sound_event_names_reject_an_empty_initializer(self):
        body = facts_module.parse_instructions("  static {};\n    Code:\n"
                                               "         0: return\n")["static {}"]
        with self.assertRaises(facts_module.FactsError):
            facts_module.sound_event_names(body)

    def test_float_arithmetic_keeps_literals_and_names_expressions(self):
        add = facts_module.arithmetic("+", 1.0, 0.2, True)
        self.assertEqual(add, 1.2)
        draw = facts_module.Expr("randFloat()", facts_module.random_term())
        symbolic = facts_module.arithmetic("*", draw, 0.2, True)
        self.assertEqual(symbolic.text, "(randFloat()*0.2)")
        self.assertEqual(symbolic.term,
                         {"op": "*", "left": {"random": True},
                          "right": {"literal": 0.2}})
        self.assertIsNone(facts_module.arithmetic("+", facts_module.Expr("x", {}), None, True))

    def test_floating_compare_answers_the_branch(self):
        self.assertEqual(facts_module.floating_compare("dcmpg", 0.0, 6.28), -1)
        self.assertEqual(facts_module.floating_compare("dcmpl", 6.28, 6.28), 0)
        self.assertEqual(facts_module.floating_compare("dcmpg", 7.0, 6.28), 1)
        self.assertIsNone(facts_module.floating_compare("dcmpg", None, 6.28))

    def test_flatten_separates_the_literal_from_the_formula(self):
        self.assertEqual(facts_module.flatten(0.5), (0.5, None, None))
        draw = facts_module.Expr("randFloat()", facts_module.random_term())
        self.assertEqual(facts_module.flatten(draw),
                         (None, "randFloat()", {"random": True}))
        self.assertEqual(facts_module.flatten(None), (None, None, None))


class _Mappings(facts_module.Mappings):
    """A two-constant `SoundSource` mapping, enough for the clinit reader."""

    def __init__(self):
        super().__init__("\n".join([
            "net.minecraft.sounds.SoundSource -> avq:",
            "    net.minecraft.sounds.SoundSource MASTER -> a",
            "    net.minecraft.sounds.SoundSource BLOCKS -> e",
            "",
        ]))


if __name__ == "__main__":
    unittest.main()
