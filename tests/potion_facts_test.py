#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 potion and mob-effect registry facts (`assets/potion_facts_1211.json`).

Three groups, separated by what they need:

  ArtifactFacts   the gitignored generated artifact alone. Skips with a printed
                  reason when it was never generated in this checkout, because a
                  silent pass there would be the false green this lane removes.
  Pipeline        `tools/vanilla_data/build_vanilla_data.py --potions-only` run
                  against a synthetic extract dir and report: proves the artifact
                  comes out of the checked path, and that each cross-check refuses
                  a corrupted input instead of writing a plausible table.
  GraphicsCross   the same 39 effects and colours as the client-jar graphics
                  artifact, a second extractor over a different jar. Skips when
                  that artifact is absent.

Why the anchors below are allowed to be literals: each one is a vanilla fact this
artifact is supposed to carry, quoted so a reader regression cannot pass by
agreeing with itself (`minecraft:water` is registry id 0, exactly three effects are
instantaneous, `turtle_master` is the only two-effect potion family). The data path
is `Extract.java` -> `build_vanilla_data.py`, never these constants.

Run: python3 -m unittest tests.potion_facts_test -v
"""

import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
ASSET = ROOT / "assets/potion_facts_1211.json"
BUILD = ROOT / "tools/vanilla_data/build_vanilla_data.py"
ITEMS_ASSET = ROOT / "assets/item_facts_1211.json"
GRAPHICS_ASSET = ROOT / "assets/vanilla_graphics_facts_1211.json"
RUNTIME = ROOT / "src/menus_and_items.rs"

# `sys.executable` is `/proc/self/exe`, which reports the launcher rather than the
# interpreter when this file runs under one (an AppImage exporting `APPIMAGE`), so
# fall back to the interpreter name on `PATH` instead of spawning the launcher.
PYTHON = sys.executable if Path(sys.executable).name.lower().startswith("python") else "python3"

SCHEMA = "megu.potion_facts.v1"
MINECRAFT_VERSION = "1.21.1"
PROTOCOL_VERSION = 767
PINNED_JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
POTION_COUNT = 46
MOB_EFFECT_COUNT = 39
CATEGORIES = {"beneficial", "harmful", "neutral"}
INSTANT_EFFECTS = {
    "minecraft:instant_damage",
    "minecraft:instant_health",
    "minecraft:saturation",
}
EFFECTLESS_POTIONS = {
    "minecraft:water",
    "minecraft:mundane",
    "minecraft:thick",
    "minecraft:awkward",
}
# The potions the 1.21.1 registry gained on top of the pre-1.21 set, plus the four
# effect-less ones: a table that silently lost a registry entry fails here.
REQUIRED_POTIONS = EFFECTLESS_POTIONS | {
    "minecraft:turtle_master",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
}


def load(path):
    return json.loads(path.read_text())


class ArtifactFacts(unittest.TestCase):
    """The generated artifact is self-consistent and carries the pinned 1.21.1 facts."""

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file():
            raise unittest.SkipTest(
                f"artifact absent ({ASSET.relative_to(ROOT)}); generate it with "
                "tools/vanilla_data/gen_vanilla_data.sh --jar <pinned 1.21.1 server.jar>"
            )
        cls.facts = load(ASSET)

    def test_header_names_the_pinned_input(self):
        self.assertEqual(self.facts["schema"], SCHEMA)
        self.assertEqual(self.facts["format"], 1)
        self.assertEqual(self.facts["minecraft_version"], MINECRAFT_VERSION)
        self.assertEqual(self.facts["protocol_version"], PROTOCOL_VERSION)
        provenance = self.facts["provenance"]
        self.assertEqual(provenance["jar_sha1"], PINNED_JAR_SHA1)
        self.assertEqual(provenance["minecraft"], MINECRAFT_VERSION)
        self.assertEqual(provenance["extractor"], "tools/vanilla_data/Extract.java")
        self.assertIn("gen_vanilla_data.sh", provenance["generated_by"])

    def test_jar_is_the_one_the_item_facts_pin(self):
        # Two artifacts of the same jar must not disagree about which build it was.
        if not ITEMS_ASSET.is_file():
            self.skipTest(f"{ITEMS_ASSET.relative_to(ROOT)} absent; no second pin to compare")
        self.assertEqual(load(ITEMS_ASSET)["jar_sha1"], self.facts["provenance"]["jar_sha1"])

    def test_registry_ids_are_dense_and_namespaced(self):
        for section, expected in (("mob_effects", MOB_EFFECT_COUNT),
                                  ("potions", POTION_COUNT)):
            entries = self.facts[section]
            self.assertEqual(len(entries), expected, section)
            self.assertEqual([entry["registry_id"] for entry in entries],
                             list(range(expected)), f"{section}: ids are not 0..n-1 in order")
            ids = [entry["id"] for entry in entries]
            self.assertEqual(len(set(ids)), len(ids), f"{section}: duplicate registry name")
            for name in ids:
                self.assertTrue(name.startswith("minecraft:"), f"{section}: {name!r} is unqualified")

    def test_mob_effect_records_shape(self):
        for effect in self.facts["mob_effects"]:
            self.assertIn(effect["category"], CATEGORIES, effect["id"])
            self.assertIsInstance(effect["is_instantenous"], bool, effect["id"])
            self.assertIsInstance(effect["color"], int, effect["id"])
            self.assertTrue(0 <= effect["color"] <= 0xFFFFFF, effect["id"])
        instant = {effect["id"] for effect in self.facts["mob_effects"] if effect["is_instantenous"]}
        # Only the three instantaneous effect classes the jar registers are flagged.
        self.assertEqual(instant, INSTANT_EFFECTS)
        categories = {effect["category"] for effect in self.facts["mob_effects"]}
        self.assertEqual(categories, CATEGORIES)

    def test_required_potions_are_present(self):
        ids = {potion["id"] for potion in self.facts["potions"]}
        self.assertLessEqual(REQUIRED_POTIONS, ids)
        self.assertEqual(self.facts["potions"][0]["id"], "minecraft:water")
        self.assertEqual(self.facts["potions"][-1]["id"], "minecraft:infested")

    def test_effectless_potions_carry_no_effects(self):
        for potion in self.facts["potions"]:
            if potion["id"] in EFFECTLESS_POTIONS:
                self.assertEqual(potion["effects"], [], potion["id"])
            else:
                self.assertTrue(potion["effects"], potion["id"])

    def test_effects_resolve_against_the_mob_effect_registry(self):
        by_id = {effect["id"]: effect for effect in self.facts["mob_effects"]}
        for potion in self.facts["potions"]:
            for effect in potion["effects"]:
                self.assertIn(effect["effect_id"], by_id, potion["id"])
                self.assertEqual(effect["effect_registry_id"],
                                 by_id[effect["effect_id"]]["registry_id"],
                                 f"{potion['id']}: {effect['effect_id']} registry id")
                self.assertIsInstance(effect["duration_ticks"], int)
                self.assertGreaterEqual(effect["duration_ticks"], 0, potion["id"])
                self.assertGreaterEqual(effect["amplifier"], 0, potion["id"])
                for flag in ("ambient", "visible", "show_icon"):
                    self.assertIsInstance(effect[flag], bool, f"{potion['id']}: {flag}")

    def test_turtle_master_is_the_two_effect_family(self):
        two_effect = [potion["id"] for potion in self.facts["potions"]
                      if len(potion["effects"]) > 1]
        self.assertEqual(two_effect, ["minecraft:turtle_master", "minecraft:long_turtle_master",
                                      "minecraft:strong_turtle_master"])
        turtle = self.facts["potions"][19]
        self.assertEqual(turtle["id"], "minecraft:turtle_master")
        self.assertEqual([(effect["effect_id"], effect["amplifier"], effect["duration_ticks"])
                          for effect in turtle["effects"]],
                         [("minecraft:slowness", 3, 400), ("minecraft:resistance", 2, 400)])

    def test_instant_potions_are_single_tick(self):
        by_id = {potion["id"]: potion for potion in self.facts["potions"]}
        for name, amplifier in (("minecraft:healing", 0), ("minecraft:strong_healing", 1),
                                ("minecraft:harming", 0), ("minecraft:strong_harming", 1)):
            effects = by_id[name]["effects"]
            self.assertEqual(len(effects), 1, name)
            self.assertIn(effects[0]["effect_id"], {"minecraft:instant_health",
                                                    "minecraft:instant_damage"}, name)
            self.assertEqual(effects[0]["amplifier"], amplifier, name)
            self.assertEqual(effects[0]["duration_ticks"], 1, name)

    def test_base_names_are_potion_names(self):
        ids = {potion["id"] for potion in self.facts["potions"]}
        by_id = {potion["id"]: potion for potion in self.facts["potions"]}
        for potion in self.facts["potions"]:
            if "base_name" not in potion:
                continue
            # `Potion.baseName` names the potion a duration/amplifier variant shares its
            # display name with, so it must resolve in the same registry.
            self.assertIn("minecraft:" + potion["base_name"], ids, potion["id"])
        self.assertEqual(by_id["minecraft:long_night_vision"]["base_name"], "night_vision")
        self.assertEqual(by_id["minecraft:strong_healing"]["base_name"], "healing")
        # The base potions themselves hold a null base name, so the artifact omits the key.
        for name in EFFECTLESS_POTIONS | {"minecraft:night_vision", "minecraft:swiftness"}:
            self.assertNotIn("base_name", by_id[name], name)


class Pipeline(unittest.TestCase):
    """The checked path writes the artifact and refuses each corrupted input.

    The fixture is synthetic on purpose: it exercises the production script with small
    numbers, so a failure names the check that broke instead of a wall of 46 potions.
    """

    MOB_EFFECTS = [("0", "minecraft:speed", "3402751", "0", "beneficial"),
                   ("1", "minecraft:instant_health", "16262179", "1", "beneficial")]
    POTIONS = [("0", "minecraft:water", "", "0"),
               ("1", "minecraft:healing", "", "1")]
    POTION_EFFECTS = ["1\t1\t1\t0\t0\t1\t1"]

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.extract = self.root / "extract"
        self.reports = self.root / "reports"
        self.out = self.root / "repo"
        self.write_fixture()

    def write_fixture(self, *, mob_effects=None, potions=None, potion_effects=None,
                      version=None, report_effects=None, report_potions=None):
        self.extract.mkdir(parents=True, exist_ok=True)
        self.reports.mkdir(parents=True, exist_ok=True)
        (self.extract / "game_version.tsv").write_text(
            version if version is not None else
            f"minecraft_version\t{MINECRAFT_VERSION}\n"
            f"game_version_name\t{MINECRAFT_VERSION}\n"
            f"protocol_version\t{PROTOCOL_VERSION}\n")
        rows = self.MOB_EFFECTS if mob_effects is None else mob_effects
        (self.extract / "mob_effect_facts.tsv").write_text(
            "".join("\t".join(row) + "\n" for row in rows))
        rows = self.POTIONS if potions is None else potions
        (self.extract / "potion_registry.tsv").write_text(
            "".join("\t".join(row) + "\n" for row in rows))
        rows = self.POTION_EFFECTS if potion_effects is None else potion_effects
        (self.extract / "potion_effects.tsv").write_text("".join(row + "\n" for row in rows))
        effect_entries = report_effects if report_effects is not None else {
            name: {"protocol_id": int(raw_id)} for raw_id, name, *_ in self.MOB_EFFECTS}
        potion_entries = report_potions if report_potions is not None else {
            name: {"protocol_id": int(raw_id)} for raw_id, name, *_ in self.POTIONS}
        (self.reports / "registries.json").write_text(json.dumps({
            "minecraft:mob_effect": {"entries": effect_entries},
            "minecraft:potion": {"entries": potion_entries},
        }))

    def build(self):
        return subprocess.run(
            [PYTHON, str(BUILD), "--potions-only", str(self.extract),
             str(self.reports), str(self.out), PINNED_JAR_SHA1],
            capture_output=True, text=True)

    def artifact(self):
        return self.out / "assets/potion_facts_1211.json"

    def test_intact_fixture_writes_the_artifact(self):
        run = self.build()
        self.assertEqual(run.returncode, 0, run.stderr)
        facts = load(self.artifact())
        self.assertEqual(facts["schema"], SCHEMA)
        self.assertEqual(facts["minecraft_version"], MINECRAFT_VERSION)
        self.assertEqual(facts["protocol_version"], PROTOCOL_VERSION)
        self.assertEqual(facts["provenance"]["jar_sha1"], PINNED_JAR_SHA1)
        self.assertEqual([effect["id"] for effect in facts["mob_effects"]],
                         ["minecraft:speed", "minecraft:instant_health"])
        self.assertEqual([potion["id"] for potion in facts["potions"]],
                         ["minecraft:water", "minecraft:healing"])
        healing = facts["potions"][1]
        self.assertEqual(healing["effects"], [{
            "effect_id": "minecraft:instant_health",
            "effect_registry_id": 1,
            "duration_ticks": 1,
            "amplifier": 0,
            "ambient": False,
            "visible": True,
            "show_icon": True,
        }])

    def assert_refused(self, run, fragment, reason):
        # The script must fail on the check under test, not on anything else: a bare
        # non-zero exit would also pass for a typo in this fixture.
        self.assertNotEqual(run.returncode, 0, f"the table was accepted: {reason}")
        self.assertIn(fragment, run.stderr, f"failed for a different reason: {reason}")
        self.assertFalse(self.artifact().exists(), f"a rejected table was still written: {reason}")

    def test_refuses_a_non_contiguous_effect_registry(self):
        self.write_fixture(mob_effects=[("0", "minecraft:speed", "3402751", "0", "beneficial"),
                                        ("2", "minecraft:instant_health", "16262179", "1",
                                         "beneficial")])
        self.assert_refused(self.build(), "is out of order", "effect registry id 1 missing")

    def test_refuses_an_effect_id_the_report_does_not_place(self):
        self.write_fixture(report_effects={"minecraft:speed": {"protocol_id": 0},
                                           "minecraft:instant_health": {"protocol_id": 7}})
        self.assert_refused(self.build(), "game says 1, report says 7",
                           "report places instant_health at 7, game at 1")

    def test_refuses_a_potion_effect_outside_the_effect_registry(self):
        self.write_fixture(potion_effects=["1\t9\t1\t0\t0\t1\t1"])
        self.assert_refused(self.build(), "effect id 9 is not a mob effect",
                           "potion names an effect id the game does not report")

    def test_refuses_an_effect_count_that_disagrees_with_the_rows(self):
        self.write_fixture(potions=[("0", "minecraft:water", "", "0"),
                                    ("1", "minecraft:healing", "", "2")])
        self.assert_refused(self.build(), "effect rows for a declared count of 2",
                           "declared two effects, one row")

    def test_refuses_a_base_name_outside_the_potion_registry(self):
        self.write_fixture(potions=[("0", "minecraft:water", "", "0"),
                                    ("1", "minecraft:healing", "long_healing", "1")])
        self.assert_refused(self.build(), "is not a potion registry name",
                           "base name is not a potion name")

    def test_refuses_a_bad_category(self):
        self.write_fixture(mob_effects=[("0", "minecraft:speed", "3402751", "0", "speedish")])
        self.assert_refused(self.build(), "category speedish",
                           "category outside the three the game defines")

    def test_refuses_a_version_the_game_does_not_agree_with_itself_on(self):
        self.write_fixture(version=f"minecraft_version\t{MINECRAFT_VERSION}\n"
                                   f"game_version_name\t1.20.6\n"
                                   f"protocol_version\t{PROTOCOL_VERSION}\n")
        self.assert_refused(self.build(), "two different version ids",
                           "version id and name disagree")


class GraphicsCross(unittest.TestCase):
    """A second extractor over the client jar must agree about every effect."""

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file() or not GRAPHICS_ASSET.is_file():
            raise unittest.SkipTest("potion facts or client graphics facts absent")
        cls.potions = load(ASSET)
        cls.graphics = load(GRAPHICS_ASSET)

    def test_colours_match_the_client_jar(self):
        client = {entry["id"]: entry for entry in self.graphics["mob_effects"]["entries"]}
        server = [effect["id"].split(":", 1)[1] for effect in self.potions["mob_effects"]]
        self.assertEqual(sorted(server), sorted(client))
        for effect in self.potions["mob_effects"]:
            bare = effect["id"].split(":", 1)[1]
            self.assertEqual(effect["color"], int(client[bare]["rgb"].lstrip("#"), 16), bare)


class RuntimeTable(unittest.TestCase):
    """The artifact's potion order matches the runtime's `potion_contents` table."""

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file():
            raise unittest.SkipTest("potion facts absent")
        source = RUNTIME.read_text()
        block = re.search(r"const LIVE_POTIONS: &\[\(&str, PotionKind\)\] = &\[(.*?)\n\];",
                          source, re.S)
        if block is None:
            raise unittest.SkipTest(
                "src/menus_and_items.rs no longer carries the LIVE_POTIONS table; the "
                "consumer-side contract is checked by that lane's own test")
        cls.names = re.findall(r'\("([a-z_]+)", PotionKind::\w+\)', block.group(1))
        cls.potions = load(ASSET)["potions"]

    def test_live_potions_is_the_registry_id_order(self):
        # `live_potion_contents` reads the potion id as an index into LIVE_POTIONS, so the table
        # has to be the registry order this artifact carries, one entry per registry id.
        self.assertEqual([potion["id"] for potion in self.potions],
                         ["minecraft:" + name for name in self.names])


if __name__ == "__main__":
    unittest.main()
