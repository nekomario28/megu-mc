#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned world facts: artifact invariants, generator parity, parser shapes.

Three groups, deliberately separated by what they need:

  ArtifactFacts    the generated artifact alone. Always runs.
  GeneratorParity  the pinned client jar (and, for the bytecode sections, the
                   pinned Mojang mappings). Skips with a printed reason when an
                   input is absent, because a silent pass there would be the
                   exact false green this lane exists to remove.
  BytecodeShapes   synthetic javap text, no jar. Proves that each reader rejects
                   a drifted shape instead of accepting it: a parser that quietly
                   absorbs a renamed record component would hand the artifact a
                   number nobody measured.
"""

import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_graphics_facts as graphics_module  # noqa: E402
import vanilla_world_facts as facts_module  # noqa: E402

ASSET = ROOT / "assets/vanilla_world_facts_1211.json"
PIN = ROOT / "tools/vanilla_world_facts.pin.json"
JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))

HEADER = ("format", "minecraft", "jar_sha1", "generated_by", "extractor_version",
          "mappings_sha256", "obf", "about", "derivation")

# Pinned vanilla evidence, quoted from the jar's own data in the docstrings of
# the facts they pin. Small on purpose: these are anchors, not the data path.
BIOME_COUNT = 64
DECORATION_COUNT = 35
ENTITY_COUNT = 130
FIRE_IMMUNE = ["minecraft:area_effect_cloud", "minecraft:blaze", "minecraft:end_crystal",
               "minecraft:ender_dragon", "minecraft:ghast", "minecraft:magma_cube",
               "minecraft:shulker", "minecraft:strider", "minecraft:tnt", "minecraft:vex",
               "minecraft:warden", "minecraft:wither", "minecraft:wither_skeleton",
               "minecraft:zoglin", "minecraft:zombified_piglin"]
GRASS_OVERRIDES = {"minecraft:badlands": 9470285, "minecraft:cherry_grove": 11983713,
                   "minecraft:eroded_badlands": 9470285,
                   "minecraft:wooded_badlands": 9470285}
FOLIAGE_OVERRIDES = {"minecraft:badlands": 10387789, "minecraft:cherry_grove": 11983713,
                     "minecraft:eroded_badlands": 10387789,
                     "minecraft:mangrove_swamp": 9285927, "minecraft:swamp": 6975545,
                     "minecraft:wooded_badlands": 10387789}
GRASS_MODIFIERS = {"minecraft:dark_forest": "dark_forest",
                   "minecraft:mangrove_swamp": "swamp", "minecraft:swamp": "swamp"}
DECORATION_ORDER = [
    "PLAYER", "FRAME", "RED_MARKER", "BLUE_MARKER", "TARGET_X", "TARGET_POINT",
    "PLAYER_OFF_MAP", "PLAYER_OFF_LIMITS", "WOODLAND_MANSION", "OCEAN_MONUMENT",
    "WHITE_BANNER", "ORANGE_BANNER", "MAGENTA_BANNER", "LIGHT_BLUE_BANNER",
    "YELLOW_BANNER", "LIME_BANNER", "PINK_BANNER", "GRAY_BANNER", "LIGHT_GRAY_BANNER",
    "CYAN_BANNER", "PURPLE_BANNER", "BLUE_BANNER", "BROWN_BANNER", "GREEN_BANNER",
    "RED_BANNER", "BLACK_BANNER", "RED_X", "DESERT_VILLAGE", "PLAINS_VILLAGE",
    "SAVANNA_VILLAGE", "SNOWY_VILLAGE", "TAIGA_VILLAGE", "JUNGLE_TEMPLE", "SWAMP_HUT",
    "TRIAL_CHAMBERS",
]


def load_artifact():
    return json.loads(ASSET.read_text())


def mappings_available():
    return JAR.is_file() and MAPPINGS.is_file()


class ArtifactFacts(unittest.TestCase):
    """The artifact must be self-consistent and carry the pinned facts."""

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file():
            # The artifact is a gitignored local output; whether a tree may lack
            # it is the extractor's contract, not this file's. Nothing here can
            # check facts that were never generated.
            raise unittest.SkipTest(f"artifact absent ({ASSET}); generate it with "
                                    "tools/vanilla_world_facts.py --write")
        cls.facts = load_artifact()

    def test_header_is_the_pinned_input(self):
        self.assertEqual(self.facts["format"], facts_module.SCHEMA_FORMAT)
        self.assertEqual(self.facts["minecraft"], "1.21.1")
        self.assertEqual(self.facts["jar_sha1"], facts_module.CLIENT_JAR_SHA1)
        self.assertEqual(self.facts["generated_by"], "tools/vanilla_world_facts.py")
        self.assertEqual(self.facts["extractor_version"],
                         facts_module.EXTRACTOR_VERSION)

    def test_validator_accepts_the_artifact(self):
        facts_module.validate(self.facts)

    def test_every_section_names_its_derivation(self):
        for section in self.facts["derivation"]:
            self.assertIn(section, self.facts, f"{section} has a derivation but no data")
        for section in self.facts:
            if section in HEADER:
                continue
            self.assertIn(section, self.facts["derivation"],
                          f"{section} carries data without a stated derivation")

    def test_obf_map_names_every_class_the_tier_reads(self):
        self.assertEqual(sorted(self.facts["obf"]), sorted(facts_module.CLASSES))
        for role, obf in self.facts["obf"].items():
            self.assertTrue(obf, role)
        # The record and its registration table are different classes; if a
        # refactor collapsed them the record-component reader would be reading
        # the wrong body.
        self.assertNotEqual(self.facts["obf"]["map_decoration_type"],
                            self.facts["obf"]["map_decoration_types"])

    def test_biome_visuals_cover_every_biome(self):
        biomes = self.facts["biome_visuals"]
        self.assertEqual(biomes["count"], BIOME_COUNT)
        self.assertEqual(len(biomes["entries"]), BIOME_COUNT)
        for identifier, entry in biomes["entries"].items():
            self.assertTrue(identifier.startswith("minecraft:"), identifier)
            for field in ("sky_color", "fog_color", "water_color", "water_fog_color"):
                self.assertIsInstance(entry[field], int, f"{identifier}.{field}")
                self.assertGreaterEqual(entry[field], 0, f"{identifier}.{field}")
                self.assertLessEqual(entry[field], 0xFFFFFF, f"{identifier}.{field}")
            self.assertIsInstance(entry["temperature"], (int, float), identifier)
            self.assertIsInstance(entry["downfall"], (int, float), identifier)
            self.assertIsInstance(entry["has_precipitation"], bool, identifier)

    def test_biome_colours_are_the_jar_values(self):
        biomes = self.facts["biome_visuals"]["entries"]
        plains = biomes["minecraft:plains"]
        # The 1.21.1 plains effects block, read out of worldgen/biome/plains.json.
        self.assertEqual(plains["sky_color"], 7907327)
        self.assertEqual(plains["fog_color"], 12638463)
        self.assertEqual(plains["water_color"], 4159204)
        self.assertEqual(plains["water_fog_color"], 329011)
        self.assertEqual(plains["temperature"], 0.8)
        self.assertEqual(plains["downfall"], 0.4)
        self.assertTrue(plains["has_precipitation"])
        nether = biomes["minecraft:nether_wastes"]
        self.assertEqual(nether["fog_color"], 3344392)
        self.assertEqual(nether["temperature"], 2.0)
        self.assertFalse(nether["has_precipitation"])
        void = biomes["minecraft:the_void"]
        self.assertEqual(void["sky_color"], 8103167)
        self.assertFalse(void["has_precipitation"])

    def test_biome_overrides_only_where_the_jar_sets_them(self):
        biomes = self.facts["biome_visuals"]["entries"]
        grass = {name: entry["grass_color_override"] for name, entry in biomes.items()
                 if entry["grass_color_override"] is not None}
        foliage = {name: entry["foliage_color_override"] for name, entry in biomes.items()
                   if entry["foliage_color_override"] is not None}
        modifiers = {name: entry["grass_color_modifier"] for name, entry in biomes.items()
                     if entry["grass_color_modifier"] != "none"}
        self.assertEqual(grass, GRASS_OVERRIDES)
        self.assertEqual(foliage, FOLIAGE_OVERRIDES)
        self.assertEqual(modifiers, GRASS_MODIFIERS)
        # Swamp is the one biome that carries a foliage override and asks for the
        # swamp grass modifier without a grass override of its own.
        swamp = biomes["minecraft:swamp"]
        self.assertIsNone(swamp["grass_color_override"])
        self.assertEqual(swamp["foliage_color_override"], 6975545)
        self.assertEqual(swamp["grass_color_modifier"], "swamp")

    def test_map_decorations_are_the_registration_order(self):
        rows = self.facts["map_decorations"]
        self.assertEqual(len(rows), DECORATION_COUNT)
        self.assertEqual([row["constant"] for row in rows], DECORATION_ORDER)
        ids = [row["id"] for row in rows]
        self.assertEqual(len(set(ids)), len(ids))
        for row in rows:
            self.assertTrue(row["id"].startswith("minecraft:"), row["id"])
            self.assertEqual(row["sprite"], row["sprite"].split("/")[-1])
            self.assertIsInstance(row["show_on_item_frame"], bool)
            self.assertIsInstance(row["track_count"], bool)
            self.assertIsInstance(row["exploration_map_element"], bool)

    def test_map_decoration_flags_are_the_record_components(self):
        rows = {row["constant"]: row for row in self.facts["map_decorations"]}
        # A player pin never shows on an item frame, has no map colour and is
        # counted; the frame icon itself does show in a frame.
        self.assertEqual(rows["PLAYER"]["id"], "minecraft:player")
        self.assertFalse(rows["PLAYER"]["show_on_item_frame"])
        self.assertEqual(rows["PLAYER"]["map_color"], -1)
        self.assertTrue(rows["PLAYER"]["track_count"])
        self.assertTrue(rows["FRAME"]["show_on_item_frame"])
        # target_x/target_point are the two decorations that never count.
        self.assertFalse(rows["TARGET_X"]["track_count"])
        self.assertTrue(rows["TARGET_X"]["show_on_item_frame"])
        self.assertFalse(rows["TARGET_POINT"]["track_count"])
        self.assertTrue(rows["BLUE_MARKER"]["track_count"])
        # Exploration-map structures carry their own colour and no count.
        mansion = rows["WOODLAND_MANSION"]
        self.assertEqual(mansion["id"], "minecraft:mansion")
        self.assertEqual(mansion["sprite"], "woodland_mansion")
        self.assertEqual(mansion["map_color"], 5393476)
        self.assertTrue(mansion["exploration_map_element"])
        self.assertFalse(mansion["track_count"])
        monument = rows["OCEAN_MONUMENT"]
        self.assertEqual(monument["sprite"], "ocean_monument")
        self.assertEqual(monument["map_color"], 3830373)
        # Villages pass MapColor.COLOR_LIGHT_GRAY.col, not a literal: the value
        # only exists once MapColor's own constructor call is read.
        self.assertEqual(rows["DESERT_VILLAGE"]["map_color"], 10066329)
        self.assertEqual(rows["DESERT_VILLAGE"]["id"], "minecraft:village_desert")
        self.assertEqual(rows["JUNGLE_TEMPLE"]["map_color"], 10066329)
        # The trial chambers colour is the class constant, not a MapColor.
        self.assertEqual(rows["TRIAL_CHAMBERS"]["map_color"], 12741452)
        self.assertEqual(rows["TRIAL_CHAMBERS"]["sprite"], "trial_chambers")
        # Banners are the 16 dye icons, in dye order, and they do count.
        banners = [row for row in self.facts["map_decorations"]
                   if row["constant"].endswith("_BANNER")]
        self.assertEqual(len(banners), 16)
        self.assertEqual(banners[0]["sprite"], "white_banner")
        self.assertEqual(banners[-1]["sprite"], "black_banner")
        for banner in banners:
            self.assertTrue(banner["track_count"], banner["constant"])

    def test_entity_types_cover_every_type(self):
        rows = self.facts["entity_types"]
        self.assertEqual(len(rows), ENTITY_COUNT)
        ids = [row["id"] for row in rows]
        self.assertEqual(len(set(ids)), len(ids))
        self.assertEqual(ids[0], "minecraft:allay")
        for row in rows:
            self.assertTrue(row["id"].startswith("minecraft:"), row["id"])
            self.assertGreaterEqual(row["width"], 0, row["id"])
            self.assertGreaterEqual(row["height"], 0, row["id"])
            self.assertIn(row["category"],
                          {"MONSTER", "CREATURE", "AMBIENT", "AXOLOTLS", "UNDERGROUND_WATER_CREATURE",
                           "WATER_CREATURE", "WATER_AMBIENT", "MISC"})
            self.assertIsInstance(row["fire_immune"], bool, row["id"])
            self.assertIsInstance(row["client_tracking_range"], int, row["id"])

    def test_entity_dimensions_are_the_builder_values(self):
        rows = {row["id"]: row for row in self.facts["entity_types"]}
        player = rows["minecraft:player"]
        self.assertEqual((player["width"], player["height"]), (0.6, 1.8))
        self.assertEqual(player["eye_height"], 1.62)
        self.assertEqual(player["category"], "MISC")
        self.assertEqual(player["client_tracking_range"], 32)
        creeper = rows["minecraft:creeper"]
        self.assertEqual((creeper["width"], creeper["height"]), (0.6, 1.7))
        self.assertEqual(creeper["category"], "MONSTER")
        self.assertEqual(creeper["client_tracking_range"], 8)
        dragon = rows["minecraft:ender_dragon"]
        self.assertEqual((dragon["width"], dragon["height"]), (16.0, 8.0))
        ghast = rows["minecraft:ghast"]
        self.assertEqual((ghast["width"], ghast["height"]), (4.0, 4.0))
        self.assertEqual(ghast["eye_height"], 2.6)
        stand = rows["minecraft:armor_stand"]
        self.assertEqual((stand["width"], stand["height"]), (0.5, 1.975))
        self.assertEqual(stand["eye_height"], 1.7775)
        self.assertEqual(rows["minecraft:warden"]["height"], 2.9)

    def test_eye_height_only_where_the_builder_sets_it(self):
        rows = {row["id"]: row for row in self.facts["entity_types"]}
        # The builder's `sized` does not imply an eye height: creeper only sizes.
        self.assertNotIn("eye_height", rows["minecraft:creeper"])
        self.assertNotIn("eye_height", rows["minecraft:blaze"])
        self.assertIn("eye_height", rows["minecraft:player"])
        # Zero is a real value (item frames and wind charges set it), so it must
        # be present and zero rather than absent.
        self.assertEqual(rows["minecraft:item_frame"]["eye_height"], 0.0)
        self.assertEqual(rows["minecraft:breeze_wind_charge"]["eye_height"], 0.0)
        for row in self.facts["entity_types"]:
            if "eye_height" in row:
                self.assertLessEqual(row["eye_height"], row["height"], row["id"])

    def test_fire_immune_entries_are_the_vanilla_set(self):
        immune = sorted(row["id"] for row in self.facts["entity_types"]
                        if row["fire_immune"])
        self.assertEqual(immune, FIRE_IMMUNE)
        rows = {row["id"]: row for row in self.facts["entity_types"]}
        # The blast-resistant entities that are not fire immune stay out: this is
        # the distinction a hand-written "harmless to fire" list gets wrong.
        for cold in ("minecraft:wither_skeleton", "minecraft:blaze"):
            self.assertTrue(rows[cold]["fire_immune"], cold)
        for wet in ("minecraft:zombie", "minecraft:drowned", "minecraft:creeper"):
            self.assertFalse(rows[wet]["fire_immune"], wet)

    def test_client_tracking_range_uses_the_builder_default(self):
        rows = {row["id"]: row for row in self.facts["entity_types"]}
        # An entity that never calls clientTrackingRange keeps the builder's own
        # starting value, which is a jar fact rather than an inference.
        self.assertEqual(rows["minecraft:dolphin"]["client_tracking_range"], 5)
        self.assertEqual(rows["minecraft:warden"]["client_tracking_range"], 16)
        # The marker is deliberately never tracked.
        self.assertEqual(rows["minecraft:marker"]["client_tracking_range"], 0)
        self.assertEqual(rows["minecraft:marker"]["width"], 0.0)
        self.assertEqual(rows["minecraft:marker"]["height"], 0.0)

    def test_mob_variant_counts_are_the_registries(self):
        variants = self.facts["mob_variants"]
        expected = {"wolf": 9, "cat": 11, "frog": 3, "parrot": 5, "fox": 2,
                    "rabbit": 7, "axolotl": 5, "horse": 7, "boat": 9}
        for family, count in expected.items():
            table = variants[family]
            self.assertEqual(table["count"], count, family)
            self.assertEqual(len(table["entries"]), count, family)
            self.assertTrue(table["class"].startswith("net.minecraft."), family)
            self.assertIn(table["kind"], {"registry", "enum"}, family)

    def test_cat_and_frog_variants_carry_their_assets(self):
        cat = [row["id"] for row in self.facts["mob_variants"]["cat"]["entries"]]
        self.assertEqual(cat, ["minecraft:tabby", "minecraft:black", "minecraft:red",
                               "minecraft:siamese", "minecraft:british_shorthair",
                               "minecraft:calico", "minecraft:persian",
                               "minecraft:ragdoll", "minecraft:white", "minecraft:jellie",
                               "minecraft:all_black"])
        for row in self.facts["mob_variants"]["cat"]["entries"]:
            self.assertEqual(row["texture"], f"entity/cat/{row['id'].split(':')[1]}")
        frog = {row["id"]: row["texture"]
                for row in self.facts["mob_variants"]["frog"]["entries"]}
        self.assertEqual(frog, {"minecraft:temperate": "entity/frog/temperate_frog",
                                "minecraft:warm": "entity/frog/warm_frog",
                                "minecraft:cold": "entity/frog/cold_frog"})

    def test_wolf_variants_are_the_data_driven_set(self):
        table = self.facts["mob_variants"]["wolf"]
        self.assertEqual([row["id"] for row in table["entries"]],
                         ["minecraft:pale", "minecraft:spotted", "minecraft:snowy",
                          "minecraft:black", "minecraft:ashen", "minecraft:rusty",
                          "minecraft:woods", "minecraft:chestnut", "minecraft:striped"])
        for row in table["entries"]:
            self.assertEqual(sorted(row["assets"]), ["angry", "tame", "wild"])
            for asset in row["assets"].values():
                self.assertTrue(asset.startswith("minecraft:entity/wolf/"), asset)
            self.assertRegex(row["biomes"], r"^#?minecraft:[a-z_]+$", row["id"])
        # DEFAULT is an alias of PALE, not a tenth variant: the spawn fallback is
        # the pale wolf and there is no default.json in the jar.
        self.assertEqual(table["spawn_fallback"], ["minecraft:pale"])
        pale = table["entries"][0]
        self.assertEqual(pale["assets"]["wild"], "minecraft:entity/wolf/wolf")
        self.assertEqual(pale["biomes"], "minecraft:taiga")

    def test_variant_enums_are_the_registration_order(self):
        variants = self.facts["mob_variants"]

        def rows(family):
            return [(row["ordinal"], row["constant"], row["id"])
                    for row in variants[family]["entries"]]

        self.assertEqual(rows("parrot")[:2], [(0, "RED_BLUE", "minecraft:red_blue"),
                                              (1, "BLUE", "minecraft:blue")])
        self.assertIn((4, "GRAY", "minecraft:gray"), rows("parrot"))
        self.assertEqual(rows("fox"), [(0, "RED", "minecraft:red"),
                                       (1, "SNOW", "minecraft:snow")])
        self.assertEqual([constant for _, constant, _ in rows("rabbit")],
                         ["BROWN", "WHITE", "BLACK", "WHITE_SPLOTCHED", "GOLD", "SALT",
                          "EVIL"])
        self.assertEqual([constant for _, constant, _ in rows("axolotl")],
                         ["LUCY", "WILD", "GOLD", "CYAN", "BLUE"])
        self.assertEqual([constant for _, constant, _ in rows("horse")],
                         ["WHITE", "CREAMY", "CHESTNUT", "BROWN", "BLACK", "GRAY",
                          "DARK_BROWN"])

    def test_boat_types_carry_their_plank(self):
        boats = self.facts["mob_variants"]["boat"]["entries"]
        self.assertEqual([row["constant"] for row in boats],
                         ["OAK", "SPRUCE", "BIRCH", "JUNGLE", "ACACIA", "CHERRY",
                          "DARK_OAK", "MANGROVE", "BAMBOO"])
        for row in boats:
            self.assertEqual(row["plank_block"],
                             "minecraft:" + row["id"].split(":")[1] + "_planks")
        # Cherry is the type whose enum position is not the dye/wood order.
        self.assertEqual(boats[5]["id"], "minecraft:cherry")
        self.assertEqual(boats[5]["plank_block"], "minecraft:cherry_planks")


class GeneratorParity(unittest.TestCase):
    """The committed pin must be exactly what the generator produces."""

    def test_tracked_pin_matches_the_generator(self):
        if not mappings_available():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        facts, state = facts_module.build(JAR, MAPPINGS)
        self.assertIn(state, {"matches", "absent", "skipped"})
        facts_module.validate(facts)
        rendered = facts_module.render(facts)
        pin = json.loads(PIN.read_text())
        self.assertEqual(pin["artifact_sha256"],
                         hashlib.sha256(rendered.encode()).hexdigest(),
                         "tools/vanilla_world_facts.pin.json is stale: rerun "
                         "tools/vanilla_world_facts.py --write")
        self.assertEqual(pin["artifact_bytes"], len(rendered.encode()))
        self.assertEqual(pin["artifact"], "assets/vanilla_world_facts_1211.json")
        self.assertEqual(pin["extractor"], "tools/vanilla_world_facts.py")
        self.assertEqual(pin["jar_sha1"], facts_module.CLIENT_JAR_SHA1)
        self.assertEqual(pin["mappings_sha256"], facts["mappings_sha256"])
        self.assertEqual(pin["extractor_version"], facts_module.EXTRACTOR_VERSION)
        if ASSET.is_file():
            self.assertEqual(ASSET.read_text(), rendered,
                             "the local artifact was hand edited; rerun --write")

    def test_artifact_is_a_local_output_not_an_index_entry(self):
        """provenance_check --strict-public requires the digest half to stay tracked."""
        ignored = subprocess.run(["git", "check-ignore", "-q", "--no-index",
                                  ASSET.relative_to(ROOT).as_posix()],
                                 cwd=ROOT, check=False)
        self.assertEqual(ignored.returncode, 0,
                         f"{ASSET.relative_to(ROOT)} must stay gitignored")
        tracked = subprocess.run(["git", "check-ignore", "-q", "--no-index",
                                  PIN.relative_to(ROOT).as_posix()],
                                 cwd=ROOT, check=False)
        self.assertNotEqual(tracked.returncode, 0,
                            f"{PIN.relative_to(ROOT)} is the tracked half and must "
                            "not be ignored")

    def test_resource_tier_matches_without_mappings(self):
        if not JAR.is_file():
            self.skipTest(f"pinned client jar absent ({JAR})")
        if not ASSET.is_file():
            self.skipTest(f"artifact absent ({ASSET})")
        generated, _ = facts_module.build(JAR, None)
        tracked = load_artifact()
        for section in ("biome_visuals", "derivation"):
            self.assertEqual(generated[section], tracked[section], section)
        for section in facts_module.BYTECODE_SECTIONS:
            self.assertEqual(generated[section]["unavailable"],
                             "bytecode tier skipped (--no-mappings)")

    def test_pack_cross_check_accepts_the_jars_own_biomes(self):
        if not JAR.is_file():
            self.skipTest(f"pinned client jar absent ({JAR})")
        work = tempfile.mkdtemp(dir=os.environ.get("TMPDIR") or tempfile.gettempdir())
        self.addCleanup(shutil.rmtree, work, True)
        pack = Path(work) / facts_module.BIOME_PACK
        pack.mkdir(parents=True)
        jar = facts_module.Jar(JAR.read_bytes())
        members = jar.json_members(facts_module.BIOME_MEMBERS)
        for member in members:
            (pack / member.rsplit("/", 1)[-1]).write_bytes(jar.read(member))
        visuals, state = facts_module.biome_visuals(jar, work)
        self.assertEqual(state, "matches")
        self.assertEqual(visuals["count"], BIOME_COUNT)

    def test_pack_cross_check_rejects_a_divergent_pack(self):
        if not JAR.is_file():
            self.skipTest(f"pinned client jar absent ({JAR})")
        work = tempfile.mkdtemp(dir=os.environ.get("TMPDIR") or tempfile.gettempdir())
        self.addCleanup(shutil.rmtree, work, True)
        pack = Path(work) / facts_module.BIOME_PACK
        pack.mkdir(parents=True)
        jar = facts_module.Jar(JAR.read_bytes())
        for member in jar.json_members(facts_module.BIOME_MEMBERS):
            (pack / member.rsplit("/", 1)[-1]).write_bytes(jar.read(member))
        plains = pack / "plains.json"
        payload = json.loads(plains.read_text())
        payload["effects"]["sky_color"] = 1
        plains.write_text(json.dumps(payload))
        with self.assertRaisesRegex(facts_module.FactsError, "diverges from the pinned"):
            facts_module.biome_visuals(jar, work)
        # A pack that is missing a biome is equally divergent: a partial pack
        # must not look like a clean tree.
        plains.write_bytes(jar.read(facts_module.BIOME_MEMBERS + "plains.json"))
        (pack / "plains.json").unlink()
        with self.assertRaisesRegex(facts_module.FactsError, "diverges from the pinned"):
            facts_module.biome_visuals(jar, work)

    def test_verifier_reports_a_hand_edited_section(self):
        if not mappings_available():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        facts, _ = facts_module.build(JAR, MAPPINGS)
        tampered = dict(facts)
        tampered["entity_types"] = [dict(row) for row in facts["entity_types"]]
        tampered["entity_types"][0]["width"] = 9.0
        self.assertEqual(facts_module.verify(facts_module.render(facts), facts), 0)
        # The mismatch is reported on stderr; keep it out of the test output.
        with contextlib.redirect_stderr(io.StringIO()) as report:
            self.assertEqual(facts_module.verify(facts_module.render(facts), tampered), 1)
        self.assertIn("section entity_types differs", report.getvalue())

    def test_validator_rejects_a_decoration_with_a_path_sprite(self):
        if not mappings_available():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        facts, _ = facts_module.build(JAR, MAPPINGS)
        tampered = dict(facts)
        tampered["map_decorations"] = [dict(row) for row in facts["map_decorations"]]
        tampered["map_decorations"][0]["sprite"] = "map/decorations/player"
        with self.assertRaisesRegex(facts_module.FactsError, "bare sprite"):
            facts_module.validate(tampered)

    def test_verifier_fails_closed_without_the_bytecode_input(self):
        if not JAR.is_file():
            self.skipTest(f"pinned client jar absent ({JAR})")
        result = subprocess.run(
            [sys.executable, str(ROOT / "tools/vanilla_world_facts.py"), "--verify",
             "--no-mappings"],
            capture_output=True, text=True, cwd=ROOT,
            env={**os.environ, "MEGU_VANILLA_CLIENT_JAR": str(JAR)})
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("bytecode tier unverified", result.stderr)


def javap(methods, name="obf"):
    """Assemble a javap-shaped class dump: {signature: [(opcode, operand)]}."""
    lines = ['Compiled from "SourceFile"', f"public final class {name} {{"]
    for signature, body in methods.items():
        lines.append(f"  {signature};")
        lines.append("    Code:")
        for offset, (opcode, operand) in enumerate(body):
            lines.append(f"     {offset:4d}: {opcode} {operand}".rstrip())
    lines.append("}")
    return "\n".join(lines) + "\n"


class _Shim:
    """Minimal stand-in for Bytecode: named classes and their `-c` text."""

    def __init__(self, classes):
        self._classes = {obf: graphics_module.parse_methods(text)
                         for obf, text in classes.items()}
        self.jar = None

    def methods(self, obf):
        if obf not in self._classes:
            raise facts_module.FactsError(f"shim has no class {obf}")
        return self._classes[obf]

    def text(self, obf):
        return self._classes[obf]


class _MappingsShim:
    """Mapping lookups synthetic shapes need, without a 9 MB input."""

    def __init__(self, fields):
        self._fields = fields

    def named_field(self, owner, obf):
        key = (owner, obf)
        if key not in self._fields:
            raise facts_module.FactsError(f"no mapped field {owner}.{obf}")
        return self._fields[key]

    def try_named_field(self, owner, obf):
        return self._fields.get((owner, obf))


RECORD_FIELDS = {("eqo", "d"): "assetId", ("eqo", "e"): "showOnItemFrame",
                 ("eqo", "f"): "mapColor", ("eqo", "g"): "explorationMapElement",
                 ("eqo", "h"): "trackCount"}

RECORD_TEXT = javap({"public eqo(akr, boolean, int, boolean, boolean)": [
    ("aload_0", ""), ("invokespecial", "#1 // Method java/lang/Record.\"<init>\":()V"),
    ("aload_0", ""), ("aload_1", ""), ("putfield", "#35 // Field d:Lakr;"),
    ("aload_0", ""), ("iload_2", ""), ("putfield", "#40 // Field e:Z"),
    ("aload_0", ""), ("iload_3", ""), ("putfield", "#45 // Field f:I"),
    ("aload_0", ""), ("iload", "4"), ("putfield", "#50 // Field g:Z"),
    ("aload_0", ""), ("iload", "5"), ("putfield", "#55 // Field h:Z"),
    ("return", ""),
]}, name="eqo")


class BytecodeShapes(unittest.TestCase):
    """Synthetic javap text: the readers must reject drift, not absorb it."""

    def test_descriptor_arity_counts_parameters_not_slots(self):
        self.assertEqual(facts_module.descriptor_arity(
            "(Ljava/lang/String;Ljava/lang/String;ZZ)Ljm;"), 4)
        self.assertEqual(facts_module.descriptor_arity("()V"), 0)
        self.assertEqual(facts_module.descriptor_arity("([F)Lbsx$a;"), 1)
        self.assertEqual(facts_module.descriptor_arity("([Ljava/lang/String;I)V"), 2)
        self.assertEqual(facts_module.descriptor_arity(
            "(Lakr;ZIZZ)V"), 5)

    def test_param_count_and_erased_param(self):
        signature = ("private static jm<eqo> a(java.lang.String, java.lang.String, "
                     "boolean, boolean)")
        self.assertEqual(facts_module.param_count(signature), 4)
        self.assertEqual(facts_module.param_count("public eqo()"), 0)
        self.assertEqual(facts_module.erased_param(signature, 0), "java.lang.String")
        self.assertEqual(facts_module.erased_param(signature, 2), "boolean")
        self.assertEqual(facts_module.erased_param("public static void a(qq<cgi>)", 0),
                         "qq")

    def test_call_ref_keeps_a_namespaced_owner_and_unquotes_init(self):
        self.assertEqual(
            facts_module.call_ref(
                "#962 // Method com/mojang/logging/LogUtils.getLogger:()Lorg/slf4j/Logger;",
                "bsx"),
            ("com/mojang/logging/LogUtils", "getLogger", "()Lorg/slf4j/Logger;"))
        self.assertEqual(
            facts_module.call_ref('#93 // Method eqo."<init>":(Lakr;ZIZZ)V', "eqp"),
            ("eqo", "<init>", "(Lakr;ZIZZ)V"))
        self.assertEqual(
            facts_module.call_ref("#66 // Method a:(Ljava/lang/String;ZZ)Ljm;", "eqp"),
            ("eqp", "a", "(Ljava/lang/String;ZZ)Ljm;"))
        self.assertEqual(
            facts_module.call_ref(
                "#103 // InterfaceMethod jz.b:(Ljz;Lakq;Ljava/lang/Object;)Ljm$c;", "eqp"),
            ("jz", "b", "(Ljz;Lakq;Ljava/lang/Object;)Ljm$c;"))
        self.assertIsNone(facts_module.call_ref("#1 // Field eqp.a:Ljm;", "eqp"))

    def test_pushed_value_types(self):
        self.assertEqual(facts_module.pushed_value(("iconst_m1", "")), ("int", -1))
        self.assertEqual(facts_module.pushed_value(("bipush", "8")), ("int", 8))
        self.assertEqual(facts_module.pushed_value(("sipush", "20")), ("int", 20))
        self.assertEqual(facts_module.pushed_value(("ldc_w", "#1 // int 2147483647")),
                         ("int", 2147483647))
        self.assertEqual(facts_module.pushed_value(("ldc", "#1 // float 0.35f")),
                         ("float", 0.35))
        self.assertEqual(facts_module.pushed_value(("fconst_0", "")), ("float", 0.0))
        self.assertEqual(facts_module.pushed_value(("dconst_1", "")), ("double", 1.0))
        self.assertEqual(facts_module.pushed_value(("ldc2_w", "#1 // double 0.5")),
                         ("double", 0.5))
        self.assertEqual(facts_module.pushed_value(("ldc", "#1 // String allay")),
                         ("string", "allay"))
        self.assertIsNone(facts_module.pushed_value(("getstatic", "#1 // Field btq.b:")))

    def test_constant_readers_reject_the_wrong_kind(self):
        self.assertTrue(facts_module.flag(("int", 1), "where"))
        self.assertFalse(facts_module.flag(("int", 0), "where"))
        with self.assertRaisesRegex(facts_module.FactsError, "not a boolean constant"):
            facts_module.flag(("int", 2), "where")
        with self.assertRaisesRegex(facts_module.FactsError, "not an int constant"):
            facts_module.integer(("float", 1.0), "where")
        with self.assertRaisesRegex(facts_module.FactsError, "not a float constant"):
            facts_module.decimal(("int", 1), "where")
        self.assertEqual(facts_module.integer(("int", -1), "where"), -1)
        self.assertEqual(facts_module.decimal(("float", 1.975), "where"), 1.975)

    def test_putstatic_groups_splits_at_each_store(self):
        body = [("ldc", "#1 // String allay"), ("invokestatic", "#2 // Method a:(...)"),
                ("putstatic", "#3 // Field a:Lbsx;"),
                ("ldc", "#4 // String bat"), ("putstatic", "#5 // Field b:Lbsx;")]
        groups = facts_module.putstatic_groups(body, "bsx")
        self.assertEqual([group[0][1] for group in groups], ["a", "b"])
        self.assertEqual(len(groups[0][1]), 2)
        self.assertEqual(len(groups[1][1]), 1)

    def test_simulate_fails_closed_on_an_unmodelled_instruction(self):
        with self.assertRaisesRegex(facts_module.FactsError, "unmodelled instruction"):
            facts_module.simulate([("ifne", "12")], "eqp", "eqp.a")

    def test_simulate_treats_a_one_argument_static_call_as_an_identity(self):
        body = [("aload_1", ""),
                ("invokestatic", "#1 // Method akr.b:(Ljava/lang/String;)Lakr;"),
                ("iconst_3", ""),
                ("invokestatic",
                 "#2 // Method a:(Ljava/lang/String;I)V")]
        events = facts_module.simulate(body, "eqp", "eqp.a")
        self.assertEqual(events[-1][2], [("param", 1), ("int", 3)])
        # A two-argument call is not an identity, so its result is opaque.
        body = [("ldc", "#1 // String x"), ("iconst_0", ""),
                ("invokestatic", "#2 // Method a:(Ljava/lang/String;I)Ljm;"),
                ("invokestatic", "#3 // Method b:(Ljm;)V")]
        events = facts_module.simulate(body, "eqp", "eqp.a")
        self.assertEqual(events[-1][2], [("call", ("eqp", "a",
                                                   "(Ljava/lang/String;I)Ljm;"))])

    def test_simulate_models_an_array_argument(self):
        body = [("bipush", "3"), ("newarray", "float"), ("dup", ""),
                ("iconst_0", ""), ("ldc", "#1 // float 0.4f"), ("fastore", ""),
                ("dup", ""), ("iconst_1", ""), ("ldc", "#2 // float 0.8f"),
                ("fastore", ""),
                ("invokevirtual", "#3 // Method bsx$a.a:([F)Lbsx$a;")]
        events = facts_module.simulate(body, "bsx", "bsx.a")
        self.assertEqual(events[-1][1][1], "a")
        self.assertEqual(events[-1][2], [("array", "float")])

    def test_record_components_come_from_the_constructor(self):
        components = facts_module.record_components(
            _Shim({"eqo": RECORD_TEXT}), _MappingsShim(RECORD_FIELDS), "eqo",
            "MapDecorationType")
        self.assertEqual(components,
                         {0: "assetId", 1: "showOnItemFrame", 2: "mapColor",
                          3: "explorationMapElement", 4: "trackCount"})

    def test_record_components_reject_an_unmapped_store(self):
        with self.assertRaisesRegex(facts_module.FactsError, "no mapped field"):
            facts_module.record_components(
                _Shim({"eqo": RECORD_TEXT}),
                _MappingsShim({("eqo", "d"): "assetId"}), "eqo", "MapDecorationType")

    def test_helper_binding_follows_a_forwarding_helper(self):
        # One class, two helpers: the thin one forwards to the full one.
        shim = _Shim({"eqp": javap({
            "private static jm a(java.lang.String, java.lang.String, boolean, boolean)": [
                ("aload_0", ""), ("aload_1", ""), ("iload_2", ""), ("iconst_m1", ""),
                ("iload_3", ""), ("iconst_0", ""),
                ("invokestatic", ("#8 // Method a:(Ljava/lang/String;Ljava/lang/String;"
                                  "ZIZZ)Ljm;")), ("areturn", "")],
            "private static jm a(java.lang.String, java.lang.String, boolean, int, "
            "boolean, boolean)": [
                ("getstatic", "#1 // Field lu.aD:Lakq;"),
                ("aload_0", ""),
                ("invokestatic", "#2 // Method akr.b:(Ljava/lang/String;)Lakr;"),
                ("invokestatic", "#3 // Method akq.a:(Lakq;Lakr;)Lakq;"),
                ("astore", "6"),
                ("new", "#4 // class eqo"), ("dup", ""),
                ("aload_1", ""),
                ("invokestatic", "#2 // Method akr.b:(Ljava/lang/String;)Lakr;"),
                ("iload_2", ""), ("iload_3", ""), ("iload", "5"), ("iload", "4"),
                ("invokespecial", "#5 // Method eqo.\"<init>\":(Lakr;ZIZZ)V"),
                ("astore", "7"),
                ("getstatic", "#6 // Field lt.at:Ljz;"),
                ("aload", "6"), ("aload", "7"),
                ("invokestatic", ("#7 // InterfaceMethod jz.b:(Ljz;Lakq;Ljava/lang/"
                                  "Object;)Ljm$c;")),
                ("areturn", "")]}, name="eqp"), "eqo": RECORD_TEXT})
        mappings = _MappingsShim(RECORD_FIELDS)
        binding = facts_module.helper_binding(
            shim, mappings, "eqp", "a", "(Ljava/lang/String;Ljava/lang/String;ZZ)Ljm;",
            "eqo", "MapDecorationTypes")
        # The trailing helper leaves mapColor and explorationMapElement as the
        # constants the jar forwards; the first two and trackCount are the
        # caller's own parameters.
        self.assertEqual(binding, {"assetId": ("param", 1),
                                   "showOnItemFrame": ("param", 2),
                                   "mapColor": ("int", -1),
                                   "explorationMapElement": ("int", 0),
                                   "trackCount": ("param", 3)})

    def test_helper_binding_rejects_a_helper_that_never_builds_the_record(self):
        shim = _Shim({"eqp": javap({"private static jm a(java.lang.String)": [
            ("aload_0", ""), ("areturn", "")]}, name="eqp"), "eqo": RECORD_TEXT})
        with self.assertRaisesRegex(facts_module.FactsError, "neither builds"):
            facts_module.helper_binding(shim, _MappingsShim(RECORD_FIELDS), "eqp", "a",
                                        "(Ljava/lang/String;)Ljm;", "eqo",
                                        "MapDecorationTypes")

    def test_map_color_value_reads_the_named_component(self):
        mappings = _MappingsShim({("epi", "ak"): "col", ("epi", "al"): "id"})
        table = {"w": {"id": 22, "col": 10066329}}
        self.assertEqual(
            facts_module.map_color_value(
                ("member", ("field", ("epi", "w")), ("epi", "ak")), mappings,
                {"map_color": "epi"}, table, "DESERT_VILLAGE"),
            ("int", 10066329))
        self.assertEqual(
            facts_module.map_color_value(("int", -1), mappings, {"map_color": "epi"},
                                         table, "PLAYER"),
            ("int", -1))
        shade = _MappingsShim({("epi", "ak"): "shade"})
        with self.assertRaisesRegex(facts_module.FactsError, "has no shade"):
            facts_module.map_color_value(
                ("member", ("field", ("epi", "w")), ("epi", "ak")), shade,
                {"map_color": "epi"}, {"w": {"col": 1}}, "DESERT_VILLAGE")

    def test_map_color_value_rejects_a_non_colour_base(self):
        mappings = _MappingsShim({("epi", "ak"): "col"})
        with self.assertRaisesRegex(facts_module.FactsError, "rather than a MapColor"):
            facts_module.map_color_value(
                ("member", ("field", ("dga", "w")), ("epi", "ak")), mappings,
                {"map_color": "epi"}, {"w": {"col": 1}}, "DESERT_VILLAGE")

    def test_variant_keys_detects_an_alias(self):
        text = javap({"static {}": [
            ("ldc_w", "#1 // String pale"),
            ("invokestatic", "#2 // Method a:(Ljava/lang/String;)Lakq;"),
            ("putstatic", "#3 // Field a:Lakq;"),
            ("getstatic", "#3 // Field a:Lakq;"),
            ("putstatic", "#4 // Field j:Lakq;"),
            ("return", "")]}, name="cgj")
        shim = _Shim({"cgj": text})
        mappings = _MappingsShim({("cgj", "a"): "PALE", ("cgj", "j"): "DEFAULT"})
        rows, aliases = facts_module.variant_keys(shim, mappings, "cgj", "WolfVariants")
        self.assertEqual(rows, [("pale", "PALE", "a")])
        self.assertEqual(aliases, {"j": "a"})

    def test_enum_rows_keeps_the_plank_block(self):
        text = javap({"static {}": [
            ("new", "#1 // class cov$b"), ("dup", ""),
            ("ldc", "#2 // String OAK"), ("iconst_0", ""),
            ("getstatic", "#3 // Field dga.n:Ldfy;"),
            ("ldc", "#4 // String oak"),
            ("invokespecial", ("#5 // Method \"<init>\":(Ljava/lang/String;ILdfy;"
                               "Ljava/lang/String;)V")),
            ("putstatic", "#6 // Field a:Lcov$b;"),
            ("return", "")]}, name="cov$b")
        rows = facts_module.enum_rows(_Shim({"cov$b": text}),
                                      _MappingsShim({}), "cov$b", "Boat$Type")
        self.assertEqual(rows, [{"constant": "OAK", "name": "oak", "ints": [0],
                                 "fields": [("dga", "n")]}])

    def test_enum_rows_rejects_a_constant_without_a_name(self):
        text = javap({"static {}": [
            ("new", "#1 // class cov$b"), ("dup", ""), ("iconst_0", ""),
            ("putstatic", "#6 // Field a:Lcov$b;"),
            ("return", "")]}, name="cov$b")
        with self.assertRaisesRegex(facts_module.FactsError, "without a name"):
            facts_module.enum_rows(_Shim({"cov$b": text}), _MappingsShim({}), "cov$b",
                                   "Boat$Type")


if __name__ == "__main__":
    unittest.main()
