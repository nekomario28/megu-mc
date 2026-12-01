#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 item components and equipment slots.

`assets/item_facts_1211.json` carries, per item, the `Item.components()` facts
four hand tables in the gameplay crates used to restate: the weapon
damage/attack speed and armour defence/toughness/knockback modifiers
(`DataComponents.ATTRIBUTE_MODIFIERS`, plus the `ArmorItem` override that answers
armour from its material), each food item's effect list (`DataComponents.FOOD`)
and each tool's mining speed and block rules (`DataComponents.TOOL`); plus the
`equipment_slots` section, the slot `Equipment.fromStack(defaultStack)
.getSlotType()` answers for every wearable item.

The values below are the jar's own answers, not a restatement: what this file
pins is that the pinned extractor still reads the right component, that the
artifact keeps the row shape `src/item_registry.rs` parses, and that the
vocabulary it writes (operations, slot groups, equipment slot names) is one the
loader accepts.

Groups are separated by what they need:

  ArtifactShape    the generated artifact alone: header pins, additive sections
                   keyed by names the `items` rows carry, and each row's fields.
  VanillaValues    the jar's numbers - sword/mace damage and swing rate, every
                   armour material, the effect lists, the tool speeds, the
                   equipment slots whose answer is not the plain armour spelling.
  Coverage         which items must carry which component, and which must not.
  LoaderContract   the artifact's vocabulary against the Rust `from_snbt` /
                   field names it is read through, so a name the loader cannot
                   parse fails here instead of at load time.
  BackwardCompat   `items` and `instruments` keep the exact shape that predates
                   the component sections, which `equipment_slots` appends to.

Every group skips with a printed reason in a checkout that carries no generated
artifact (`python3 tools/vanilla_data/gen_vanilla_data.sh --jar ...`).
"""

import json
import re
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_java  # noqa: E402

ASSET = ROOT / "assets/item_facts_1211.json"
ITEM_REGISTRY = ROOT / "src/item_registry.rs"
MENUS_AND_ITEMS = ROOT / "src/menus_and_items.rs"

MINECRAFT = "1.21.1"
GENERATOR = "tools/vanilla_data/gen_vanilla_data.sh"
EXTRACTOR = "tools/vanilla_data/Extract.java"
FORMAT = 1
SECTIONS = ("attribute_modifiers", "food_effects", "tools", "block_attack", "equipment_slots")
# The section this lane appended. It must stay last so a reader that predates it
# parses every earlier section unchanged (the artifact is append-only).
NEW_SECTION = "equipment_slots"
# The header keys that predate the component sections.
LEGACY_KEYS = ("format", "minecraft", "jar_sha1", "extractor", "generated_by", "about")

ATTACK_DAMAGE = "minecraft:generic.attack_damage"
ATTACK_SPEED = "minecraft:generic.attack_speed"
ARMOR = "minecraft:generic.armor"
TOUGHNESS = "minecraft:generic.armor_toughness"
KNOCKBACK = "minecraft:generic.knockback_resistance"

MODIFIER_KEYS = {"attribute", "id", "amount", "operation", "slot"}
FOOD_EFFECT_KEYS = {
    "effect_id", "duration_ticks", "amplifier", "probability",
    "ambient", "show_particles", "show_icon",
}
TOOL_KEYS = {"default_mining_speed", "damage_per_block", "rules"}
RULE_KEYS = {"blocks", "speed", "correct_for_drops"}
# `Item.canAttackBlock` override families: `not_creative` is `!player.isCreative()`
# (SwordItem/MaceItem/TridentItem), `never` is DebugStickItem's constant false.
BLOCK_ATTACK_MODES = {"not_creative", "never"}
# `EquipmentSlot.getName()` spellings a wearable item can answer. `mainhand` is the
# answer for every item that is not equippable, so it is never a row: it means "no
# equipment slot", not "a slot of its own".
EQUIPMENT_SLOTS = {"head", "chest", "legs", "feet", "offhand", "body"}
MAINHAND = "mainhand"


def artifact():
    if not ASSET.is_file():
        raise unittest.SkipTest(
            f"artifact absent ({ASSET}); generate it with "
            f"`{GENERATOR}` for the pinned {MINECRAFT} server jar")
    return json.loads(ASSET.read_text(encoding="utf-8"))


def item_names(document):
    """Registry name -> raw id, from the `items` rows the sections are keyed by."""
    return {row[1]: row[0] for row in document["items"]}


def modifiers(document, name):
    return {m["attribute"]: m for m in document["attribute_modifiers"][f"minecraft:{name}"]}


def amount(document, name, attribute):
    return modifiers(document, name)[attribute]["amount"]


def tool_rule(document, name, selector):
    for rule in document["tools"][f"minecraft:{name}"]["rules"]:
        if selector in rule["blocks"]:
            return rule
    raise AssertionError(f"{name} has no rule for {selector}")


def rust_snbt_names(path, marker):
    """The `"name" =>` arms of the `from_snbt` match inside the `impl <marker> {` block."""
    text = path.read_text(encoding="utf-8")
    start = text.index(f"impl {marker} {{")
    body = text[start:text.index("\n}\n", start)]
    fn = body[body.index("fn from_snbt"):]
    fn = fn[:fn.index("\n    }")]
    return set(re.findall(r'"([a-z_.]+)"\s*=>', fn))


class ArtifactShape(unittest.TestCase):
    """Header pins and the row shape the loader parses."""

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
        self.assertIn("derivation", document)

    def test_every_section_is_new_and_keyed_by_a_pinned_item_name(self):
        document = self.document
        names = item_names(document)
        self.assertEqual(set(document) - set(LEGACY_KEYS) - {"items", "instruments"},
                         {"derivation", *SECTIONS})
        for section in SECTIONS:
            self.assertIsInstance(document[section], dict, section)
            unknown = set(document[section]) - set(names)
            self.assertEqual(unknown, set(), f"{section} names an item the table lacks")
        # A section key is the registry name the `items` row carries, with the namespace.
        for section in SECTIONS:
            for name in document[section]:
                self.assertTrue(name.startswith("minecraft:"), f"{section}: {name}")

    def test_modifier_rows_keep_the_shape_the_loader_reads(self):
        for name, rows in self.document["attribute_modifiers"].items():
            self.assertIsInstance(rows, list, name)
            for row in rows:
                self.assertEqual(set(row), MODIFIER_KEYS, name)
                self.assertIsInstance(row["attribute"], str, name)
                self.assertIsInstance(row["id"], str, name)
                self.assertIsInstance(row["amount"], float, name)
                self.assertTrue(row["attribute"].startswith("minecraft:"), name)
                self.assertTrue(row["id"].startswith("minecraft:"), name)
                self.assertIsInstance(row["operation"], str, name)
                self.assertIsInstance(row["slot"], str, name)

    def test_food_effect_rows_keep_the_shape_the_loader_reads(self):
        for name, rows in self.document["food_effects"].items():
            self.assertIsInstance(rows, list, name)
            for row in rows:
                self.assertEqual(set(row), FOOD_EFFECT_KEYS, name)
                self.assertTrue(row["effect_id"].startswith("minecraft:"), name)
                self.assertIsInstance(row["duration_ticks"], int, name)
                self.assertIsInstance(row["amplifier"], int, name)
                self.assertIsInstance(row["probability"], float, name)
                self.assertGreaterEqual(row["probability"], 0.0, name)
                self.assertLessEqual(row["probability"], 1.0, name)
                for flag in ("ambient", "show_particles", "show_icon"):
                    self.assertIsInstance(row[flag], bool, name)

    def test_tool_specs_keep_the_shape_the_loader_reads(self):
        for name, spec in self.document["tools"].items():
            self.assertEqual(set(spec), TOOL_KEYS, name)
            self.assertIsInstance(spec["default_mining_speed"], float, name)
            self.assertIsInstance(spec["damage_per_block"], int, name)
            self.assertGreaterEqual(spec["default_mining_speed"], 0.0, name)
            self.assertGreaterEqual(spec["damage_per_block"], 0, name)
            # A TOOL component can carry no rules at all (mace, trident): the
            # default speed then answers every block.
            self.assertIsInstance(spec["rules"], list, name)
            for rule in spec["rules"]:
                self.assertEqual(set(rule), RULE_KEYS, name)
                self.assertTrue(rule["blocks"], name)
                for selector in rule["blocks"]:
                    # A tag reference keeps its `#`; the datapack carries the membership.
                    body = selector[1:] if selector.startswith("#") else selector
                    self.assertTrue(body.startswith("minecraft:"), f"{name}: {selector}")
                    self.assertEqual(selector.count(":"), 1, f"{name}: {selector}")
                self.assertTrue(rule["speed"] is None or isinstance(rule["speed"], float), name)
                self.assertTrue(rule["correct_for_drops"] is None
                                or isinstance(rule["correct_for_drops"], bool), name)

    def test_block_attack_rows_keep_the_shape_the_loader_reads(self):
        # One predicate name per restricting item; the base `always` arm is absent.
        self.assertIsInstance(self.document["block_attack"], dict)
        for name, mode in self.document["block_attack"].items():
            self.assertIsInstance(mode, str, name)
            self.assertIn(mode, BLOCK_ATTACK_MODES, name)

    def test_equipment_slots_is_appended_last_and_maps_to_a_slot_name(self):
        # Append-only: the new section trails the ones that predate it, so a
        # reader that does not know it still sees the earlier order unchanged.
        self.assertEqual(list(self.document)[-1], NEW_SECTION)
        slots = self.document[NEW_SECTION]
        self.assertIsInstance(slots, dict)
        self.assertTrue(slots, "no equipment slots at all")
        for name, slot in slots.items():
            self.assertTrue(name.startswith("minecraft:"), name)
            self.assertIsInstance(slot, str, name)
            self.assertIn(slot, EQUIPMENT_SLOTS, name)
            self.assertNotEqual(slot, MAINHAND, f"{name} carries the no-slot answer")
        self.assertIn(NEW_SECTION, self.document["derivation"])


class VanillaValues(unittest.TestCase):
    """The numbers the 1.21.1 jar answers for the anchors the gameplay lanes read."""

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()

    def test_sword_and_mace_damage_and_swing_rate(self):
        for name, damage, speed in (
            ("wooden_sword", 3.0, -2.4),
            ("stone_sword", 4.0, -2.4),
            ("iron_sword", 5.0, -2.4),
            ("golden_sword", 3.0, -2.4),
            ("diamond_sword", 6.0, -2.4),
            ("netherite_sword", 7.0, -2.4),
            ("mace", 5.0, -3.4),
        ):
            row = modifiers(self.document, name)[ATTACK_DAMAGE]
            self.assertEqual(row["amount"], damage, f"{name} attack damage")
            self.assertEqual(row["id"], "minecraft:base_attack_damage", name)
            self.assertEqual(row["operation"], "add_value", name)
            self.assertEqual(row["slot"], "mainhand", name)
            # The value is a float vanilla widened, so it lands 1e-7 off the
            # round decimal; the round decimal is what a reader expects to see.
            self.assertAlmostEqual(
                modifiers(self.document, name)[ATTACK_SPEED]["amount"], speed, places=6, msg=name)

    def test_armour_pieces_carry_their_material(self):
        for material, helmet, chest, legs, boots, toughness in (
            ("leather", 1, 3, 2, 1, 0.0),
            ("chainmail", 2, 5, 4, 1, 0.0),
            ("iron", 2, 6, 5, 2, 0.0),
            ("golden", 2, 5, 3, 1, 0.0),
            ("diamond", 3, 8, 6, 3, 2.0),
            ("netherite", 3, 8, 6, 3, 3.0),
        ):
            for piece, armor in (("helmet", helmet), ("chestplate", chest),
                                ("leggings", legs), ("boots", boots)):
                name = f"{material}_{piece}"
                self.assertEqual(amount(self.document, name, ARMOR), float(armor), name)
                self.assertEqual(
                    amount(self.document, name, TOUGHNESS), toughness, name)

    def test_netherite_chestplate_and_turtle_helmet_rows(self):
        chestplate = self.document["attribute_modifiers"]["minecraft:netherite_chestplate"]
        self.assertEqual(
            {(row["attribute"], row["slot"]) for row in chestplate},
            {(ARMOR, "chest"), (TOUGHNESS, "chest"), (KNOCKBACK, "chest")},
        )
        self.assertEqual(amount(self.document, "netherite_chestplate", ARMOR), 8.0)
        self.assertEqual(amount(self.document, "netherite_chestplate", TOUGHNESS), 3.0)
        self.assertAlmostEqual(
            amount(self.document, "netherite_chestplate", KNOCKBACK), 0.1, places=6)
        helmet = self.document["attribute_modifiers"]["minecraft:turtle_helmet"]
        self.assertEqual(
            {(row["attribute"], row["amount"]) for row in helmet},
            {(ARMOR, 2.0), (TOUGHNESS, 0.0)},
        )
        self.assertTrue(all(row["slot"] == "head" for row in helmet))

    def test_enchanted_golden_apple_and_pufferfish_effect_lists(self):
        enchanted = self.document["food_effects"]["minecraft:enchanted_golden_apple"]
        self.assertEqual(
            [(row["effect_id"], row["duration_ticks"], row["amplifier"]) for row in enchanted],
            [
                ("minecraft:regeneration", 400, 1),
                ("minecraft:resistance", 6000, 0),
                ("minecraft:fire_resistance", 6000, 0),
                ("minecraft:absorption", 2400, 3),
            ],
        )
        pufferfish = self.document["food_effects"]["minecraft:pufferfish"]
        self.assertEqual(
            {row["effect_id"] for row in pufferfish},
            {"minecraft:hunger", "minecraft:nausea", "minecraft:poison"},
        )
        self.assertEqual(
            [(row["effect_id"], row["duration_ticks"], row["amplifier"]) for row in pufferfish],
            [
                ("minecraft:poison", 1200, 1),
                ("minecraft:hunger", 300, 2),
                ("minecraft:nausea", 300, 0),
            ],
        )
        golden = self.document["food_effects"]["minecraft:golden_apple"]
        self.assertEqual(
            [(row["effect_id"], row["duration_ticks"], row["amplifier"]) for row in golden],
            [("minecraft:regeneration", 100, 1), ("minecraft:absorption", 2400, 0)],
        )

    def test_pickaxe_and_sword_tool_speeds(self):
        pickaxe = self.document["tools"]["minecraft:netherite_pickaxe"]
        self.assertEqual(pickaxe["default_mining_speed"], 1.0)
        self.assertEqual(pickaxe["damage_per_block"], 1)
        mineable = tool_rule(self.document, "netherite_pickaxe", "#minecraft:mineable/pickaxe")
        self.assertEqual(mineable["speed"], 9.0)
        self.assertIs(mineable["correct_for_drops"], True)
        sword = self.document["tools"]["minecraft:diamond_sword"]
        self.assertEqual(sword["default_mining_speed"], 1.0)
        self.assertEqual(sword["damage_per_block"], 2)
        self.assertEqual(tool_rule(self.document, "diamond_sword", "minecraft:cobweb")["speed"], 15.0)
        self.assertEqual(
            tool_rule(self.document, "diamond_sword", "#minecraft:sword_efficient")["speed"], 1.5)

    def test_block_attack_predicates_are_the_vanilla_overrides(self):
        # `Item.canAttackBlock` base is true; the sword/mace/trident override is
        # `!player.isCreative()` and the debug stick is false unconditionally.
        block_attack = self.document["block_attack"]
        for name in (
            "wooden_sword",
            "stone_sword",
            "iron_sword",
            "golden_sword",
            "diamond_sword",
            "netherite_sword",
            "mace",
            "trident",
        ):
            self.assertEqual(block_attack[f"minecraft:{name}"], "not_creative", name)
        self.assertEqual(block_attack["minecraft:debug_stick"], "never")
        # The debug stick is the only item that refuses a non-creative break, and
        # a pickaxe/shovel/shears keeps the base `true` arm.
        self.assertEqual(
            {name for name, mode in block_attack.items() if mode == "never"},
            {"minecraft:debug_stick"},
        )
        for name in ("diamond_pickaxe", "netherite_shovel", "iron_hoe", "shears"):
            self.assertNotIn(f"minecraft:{name}", block_attack, name)

    def test_equipment_slot_anchors(self):
        # `Equipment.fromStack(defaultStack).getSlotType()` for the items whose
        # answer is not the plain armour spelling: the elytra is chest gear with
        # no defence row, the shield's own slot is `offhand`, the pumpkin and the
        # skulls are head gear, and the body slot is the wolf/horse armour and
        # the carpet (which is what makes a llama worth decorating).
        slots = self.document["equipment_slots"]
        self.assertEqual(slots["minecraft:elytra"], "chest")
        self.assertEqual(slots["minecraft:shield"], "offhand")
        self.assertEqual(slots["minecraft:carved_pumpkin"], "head")
        self.assertEqual(slots["minecraft:turtle_helmet"], "head")
        for skull in ("zombie_head", "player_head", "skeleton_skull",
                      "wither_skeleton_skull", "creeper_head", "dragon_head", "piglin_head"):
            self.assertEqual(slots[f"minecraft:{skull}"], "head", skull)
        self.assertEqual(slots["minecraft:wolf_armor"], "body")
        self.assertEqual(slots["minecraft:white_carpet"], "body")
        for armor in ("leather", "iron", "golden", "diamond"):
            self.assertEqual(slots[f"minecraft:{armor}_horse_armor"], "body", armor)


class Coverage(unittest.TestCase):
    """Which items must carry which component, and which must not."""

    TIERS = ("wooden", "stone", "iron", "golden", "diamond", "netherite")
    TOOL_KINDS = ("sword", "pickaxe", "axe", "shovel", "hoe")
    # No wooden armour: the six materials an armour piece can be made of.
    ARMOR_MATERIALS = ("leather", "chainmail", "iron", "golden", "diamond", "netherite")
    ARMOR_KINDS = ("helmet", "chestplate", "leggings", "boots")

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()

    def test_every_tier_tool_carries_a_tool_spec(self):
        for tier in self.TIERS:
            for kind in self.TOOL_KINDS:
                self.assertIn(f"minecraft:{tier}_{kind}", self.document["tools"],
                              f"{tier}_{kind}")
        for name in ("shears", "mace", "trident"):
            self.assertIn(f"minecraft:{name}", self.document["tools"], name)

    def test_the_pickaxe_rule_carries_each_tier_speed(self):
        speeds = {"wooden": 2.0, "stone": 4.0, "iron": 6.0,
                  "golden": 12.0, "diamond": 8.0, "netherite": 9.0}
        for tier, speed in speeds.items():
            rule = tool_rule(self.document, f"{tier}_pickaxe", "#minecraft:mineable/pickaxe")
            self.assertEqual(rule["speed"], speed, f"{tier}_pickaxe")

    def test_every_weapon_carries_damage_and_swing_rate(self):
        for tier in self.TIERS:
            for kind in self.TOOL_KINDS:
                attributes = modifiers(self.document, f"{tier}_{kind}")
                self.assertIn(ATTACK_DAMAGE, attributes, f"{tier}_{kind}")
                self.assertIn(ATTACK_SPEED, attributes, f"{tier}_{kind}")
        for name in ("mace", "trident"):
            attributes = modifiers(self.document, name)
            self.assertIn(ATTACK_DAMAGE, attributes, name)
            self.assertIn(ATTACK_SPEED, attributes, name)

    def test_every_armour_piece_carries_defence_and_toughness(self):
        slots = {"helmet": "head", "chestplate": "chest",
                 "leggings": "legs", "boots": "feet"}
        for material in self.ARMOR_MATERIALS:
            for kind in self.ARMOR_KINDS:
                name = f"{material}_{kind}"
                attributes = modifiers(self.document, name)
                self.assertIn(ARMOR, attributes, name)
                self.assertIn(TOUGHNESS, attributes, name)
                self.assertEqual(attributes[ARMOR]["slot"], slots[kind], name)

    def test_the_odd_armour_pieces(self):
        self.assertEqual(amount(self.document, "turtle_helmet", ARMOR), 2.0)
        # Body-slot equipment: the wolf wears the diamond tier's 11, while the
        # horse armours keep their own four materials.
        self.assertEqual(amount(self.document, "wolf_armor", ARMOR), 11.0)
        for name, armor, toughness in (
            ("leather_horse_armor", 3.0, 0.0),
            ("iron_horse_armor", 5.0, 0.0),
            ("golden_horse_armor", 7.0, 0.0),
            ("diamond_horse_armor", 11.0, 2.0),
        ):
            self.assertEqual(amount(self.document, name, ARMOR), armor, name)
            self.assertEqual(amount(self.document, name, TOUGHNESS), toughness, name)
            self.assertEqual(modifiers(self.document, name)[ARMOR]["slot"], "body", name)
        # Elytra is chest equipment without a defence modifier; it must not be
        # read as an armour row with zero points.
        self.assertNotIn("minecraft:elytra", self.document["attribute_modifiers"])

    def test_every_armour_piece_answers_the_slot_its_modifier_rows_name(self):
        # The two sections are independent answers about the same item: the
        # `Equipment` predicate and the attribute modifier's slot group. A piece
        # that disagrees with itself means one of the two standards is wrong.
        slots = self.document["equipment_slots"]
        pieces = {"helmet": "head", "chestplate": "chest",
                  "leggings": "legs", "boots": "feet"}
        for material in self.ARMOR_MATERIALS:
            for kind, slot in pieces.items():
                name = f"minecraft:{material}_{kind}"
                self.assertEqual(slots[name], slot, name)
                self.assertEqual(modifiers(self.document, f"{material}_{kind}")[ARMOR]["slot"],
                                 slot, name)

    def test_the_empty_hand_is_not_an_equipment_slot_and_plain_items_have_none(self):
        # `mainhand` is what `LivingEntity.getPreferredEquipmentSlot` falls back
        # to, i.e. the absence of an equipment slot; a row for it would make
        # every item "wearable" when the caller looks for head/chest/legs/feet.
        slots = self.document["equipment_slots"]
        self.assertNotIn(MAINHAND, set(slots.values()))
        for name in ("saddle", "diamond_sword", "diamond_pickaxe", "apple", "stone",
                     "bundle", "totem_of_undying"):
            self.assertNotIn(f"minecraft:{name}", slots, name)
        # Every row is a real wearable: no row carries the empty-hand answer.
        self.assertEqual(len(slots), 56)
        self.assertEqual(
            {slot for slot in slots.values()},
            EQUIPMENT_SLOTS,
        )

    def test_only_the_effect_bearing_foods_carry_a_list(self):
        self.assertEqual(
            set(self.document["food_effects"]),
            {
                "minecraft:chicken",
                "minecraft:enchanted_golden_apple",
                "minecraft:golden_apple",
                "minecraft:poisonous_potato",
                "minecraft:pufferfish",
                "minecraft:rotten_flesh",
                "minecraft:spider_eye",
            },
        )
        chicken = self.document["food_effects"]["minecraft:chicken"]
        self.assertEqual([(row["effect_id"], row["duration_ticks"], row["amplifier"])
                          for row in chicken],
                         [("minecraft:hunger", 600, 0)])
        self.assertAlmostEqual(chicken[0]["probability"], 0.3, places=6)
        self.assertAlmostEqual(
            self.document["food_effects"]["minecraft:rotten_flesh"][0]["probability"],
            0.8, places=6)
        self.assertAlmostEqual(
            self.document["food_effects"]["minecraft:poisonous_potato"][0]["probability"],
            0.6, places=6)
        # A food without effects, and an item that is not food, are both absent.
        self.assertNotIn("minecraft:apple", self.document["food_effects"])
        self.assertNotIn("minecraft:stone", self.document["food_effects"])


class LoaderContract(unittest.TestCase):
    """The artifact's vocabulary must be one `src/item_registry.rs` can read."""

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()
        cls.source = ITEM_REGISTRY.read_text(encoding="utf-8")

    def test_every_operation_is_one_the_loader_parses(self):
        operations = {row["operation"] for rows in self.document["attribute_modifiers"].values()
                      for row in rows}
        self.assertTrue(operations, "no modifier rows to check")
        self.assertEqual(operations - rust_snbt_names(MENUS_AND_ITEMS, "ItemAttrOp"), set())

    def test_every_slot_group_is_one_the_loader_parses(self):
        slots = {row["slot"] for rows in self.document["attribute_modifiers"].values()
                 for row in rows}
        self.assertTrue(slots, "no modifier rows to check")
        self.assertEqual(slots - rust_snbt_names(MENUS_AND_ITEMS, "ItemAttrSlotGroup"), set())

    def test_every_block_attack_mode_is_one_the_loader_parses(self):
        modes = set(self.document["block_attack"].values())
        self.assertTrue(modes, "no block_attack rows to check")
        for mode in modes:
            self.assertIn(f'"{mode}" =>', self.source, f"{mode} is not parsed")

    def test_every_equipment_slot_is_one_the_loader_parses(self):
        # `src/item_registry.rs` refuses a slot that is not in its
        # `EQUIPMENT_SLOT_NAMES` vocabulary instead of mapping it onto a
        # neighbour, so the artifact may only write names from that list.
        self.assertIn("fn parse_equipment_slots", self.source)
        self.assertIn("item_fact_section(doc, \"equipment_slots\")", self.source)
        loader = re.search(
            r"const EQUIPMENT_SLOT_NAMES: \[&str; \d+\] = \[([^\]]*)\];", self.source)
        self.assertIsNotNone(loader, "the loader's slot vocabulary is gone")
        accepted = set(re.findall(r'"([a-z_]+)"', loader.group(1)))
        self.assertEqual(accepted, EQUIPMENT_SLOTS)
        self.assertEqual(set(self.document["equipment_slots"].values()) - accepted, set())
        # And the accessor the consumers call is the one the doc names.
        self.assertIn("pub(crate) fn item_equipment_slot(item_name: &str) -> Option<&'static str>",
                      self.source)

    def test_the_loader_reads_exactly_the_keys_the_artifact_writes(self):
        # Every field name the parser looks up for a section must be a key the
        # artifact writes, so a rename cannot silently read `0`/`None` instead.
        parsed = {
            "attribute_modifiers": ("attribute", "id", "amount", "operation", "slot"),
            "food_effects": ("effect_id", "duration_ticks", "amplifier", "probability",
                             "ambient", "show_particles", "show_icon"),
            "tools": ("default_mining_speed", "damage_per_block", "rules"),
        }
        for section, keys in parsed.items():
            for key in keys:
                self.assertIn(f'"{key}"', self.source, f"{section}: {key} is not read")
        for key in ("blocks", "speed", "correct_for_drops"):
            self.assertIn(f'"{key}"', self.source, f"rule: {key} is not read")
        # And the section names themselves.
        for section in SECTIONS:
            self.assertIn(f'item_fact_section(doc, "{section}")', self.source, section)
        # A `block_attack` value is a bare predicate name, not a nested row.
        self.assertIn('"block_attack"', self.source)


class BackwardCompat(unittest.TestCase):
    """`items` and `instruments` keep the shape that predates the sections."""

    @classmethod
    def setUpClass(cls):
        cls.document = artifact()

    def test_item_rows_stay_five_columns(self):
        self.assertTrue(self.document["items"])
        for row in self.document["items"]:
            self.assertEqual(len(row), 5, row)
            self.assertIsInstance(row[0], int, row)
            self.assertIsInstance(row[1], str, row)

    def test_item_ids_are_contiguous_from_zero(self):
        self.assertEqual([row[0] for row in self.document["items"]],
                         list(range(len(self.document["items"]))))

    def test_instrument_rows_stay_two_columns(self):
        self.assertTrue(self.document["instruments"])
        for row in self.document["instruments"]:
            self.assertEqual(len(row), 2, row)


if __name__ == "__main__":
    unittest.main()
