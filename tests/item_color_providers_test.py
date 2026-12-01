#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 `ItemColors.createDefault()` registrations in the facts artifact.

Three groups, separated by what they need:

  ArtifactRows         the generated artifact alone. Always runs.
  GeneratorParity      the pinned client jar and mappings: regenerates the
                       section and proves the artifact rows *are* the jar's
                       registration list, not a table someone typed.
  ConsumerWiring       the Rust side reads these rows through the one artifact
                       reader and carries no item-to-colour table of its own.

Every expected value below is quoted from the bytecode it was read off, named in
the test that pins it: `fhu.a(fhq)` for the registrations, `cxk.a(stack, int)`
for the leather default, `cwu` for the potion fallback, `cxs.<clinit>` for the
map default, `dcu`/`dcq` for the grass/foliage constants and colormaps. They are
anchors that fail when the artifact stops being the jar's data; they are not a
production lookup table (production reads the artifact).
"""

import json
import os
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_graphics_facts as facts_module  # noqa: E402

ASSET = ROOT / "assets/vanilla_graphics_facts_1211.json"
JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))

# `fhu.a(fhq)` offsets 8-321: the nine `invokedynamic` registrations, in order.
# Leather armour is the first (`0xFFA06540` is `ldc -6265536`), wolf armour the
# second (`iconst_0`), the potions the fourth, the firework star the fifth, the
# filled map the ninth, and the block items are the 11-element array the sixth
# registration takes.
LEATHER_ITEMS = [
    "minecraft:leather_boots",
    "minecraft:leather_chestplate",
    "minecraft:leather_helmet",
    "minecraft:leather_horse_armor",
    "minecraft:leather_leggings",
]
POTION_ITEMS = [
    "minecraft:lingering_potion",
    "minecraft:potion",
    "minecraft:splash_potion",
    "minecraft:tipped_arrow",
]
# The block items the sixth registration covers, with the colour their own
# `BlockColors` provider answers for a null world (the exact call the item lambda
# makes): grass/fern through `GrassColor.getDefaultColor()` = `get(0.5, 1.0)`,
# the leaves through `FoliageColor`'s constants, `lily_pad` through its own
# constant, and `vine` through the foliage default.
BLOCK_TINT_ITEMS = {
    "#FF7CBD6B": ["minecraft:fern", "minecraft:grass_block", "minecraft:short_grass"],
    "#FF48B518": ["minecraft:acacia_leaves", "minecraft:dark_oak_leaves",
                  "minecraft:jungle_leaves", "minecraft:oak_leaves", "minecraft:vine"],
    "#FF619961": ["minecraft:spruce_leaves"],
    "#FF80A755": ["minecraft:birch_leaves"],
    "#FF71C35C": ["minecraft:lily_pad"],
}
# `SpawnEggItem.getColor(tintIndex)`'s pair per egg, straight from the
# `new SpawnEggItem(EntityType.X, <background>, <highlight>, ...)` arguments in
# `Items.<clinit>`. `SpawnEggItem` stores them as plain RGB, and the provider
# lambda passes its answer through `ARGB32.opaque`.
SPAWN_EGG_PAIRS = {
    "minecraft:creeper_spawn_egg": ("#FF0DA70B", "#FF000000"),
    "minecraft:zombie_spawn_egg": ("#FF00AFAF", "#FF799C65"),
    "minecraft:blaze_spawn_egg": ("#FFF6B201", "#FFFFF87E"),
    "minecraft:axolotl_spawn_egg": ("#FFFBC1E3", "#FFA62D74"),
    "minecraft:enderman_spawn_egg": ("#FF161616", "#FF000000"),
}
SPAWN_EGG_ROWS = 80


def load_artifact():
    return json.loads(ASSET.read_text())


def mappings_available():
    return JAR.is_file() and MAPPINGS.is_file()


class ArtifactRows(unittest.TestCase):
    """The artifact's `item_color_providers` section, row by row."""

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file():
            raise unittest.SkipTest(
                f"artifact absent ({ASSET}); generate it with "
                "tools/vanilla_graphics_facts.py --write")
        cls.facts = load_artifact()
        cls.rows = cls.facts["item_color_providers"]
        cls.by_item = {}
        for row in cls.rows:
            for item in row["items"]:
                cls.by_item[item] = row

    def row(self, item):
        self.assertIn(item, self.by_item, f"{item} has no item colour registration")
        return self.by_item[item]

    def test_section_names_its_derivation(self):
        derivation = self.facts["derivation"]["item_color_providers"]
        self.assertIn("ItemColors.createDefault", derivation)
        self.assertIn("bytecode", derivation)
        # The colormap default is a texture sample, so the derivation has to say
        # so: a hand-written 0xFF7CBD6B would not be reproducible otherwise.
        self.assertIn("colormap", derivation)

    def test_rows_are_rows_the_reader_can_parse(self):
        kinds = {}
        for row in self.rows:
            kinds[row["kind"]] = kinds.get(row["kind"], 0) + 1
        # One row per registration except the block items, which split by the
        # colour their own provider answers, and the spawn eggs, one per item.
        self.assertEqual(kinds, {"dyed": 1, "wolf_armor": 1, "potion": 1,
                                 "firework": 1, "map": 1, "grass": 1, "foliage": 1,
                                 "block_tint": len(BLOCK_TINT_ITEMS),
                                 "spawn_egg": SPAWN_EGG_ROWS})
        seen = []
        for row in self.rows:
            self.assertTrue(row["items"], row)
            self.assertIn(row["kind"], facts_module.ITEM_COLOR_MARKER_NOTES)
            self.assertIn(row["gate"], (None, 0, 1), row)
            self.assertRegex(row["default"], r"^#[0-9A-F]{8}$")
            self.assertTrue(row["source"], row)
            if "highlight" in row:
                self.assertRegex(row["highlight"], r"^#[0-9A-F]{8}$")
                # Only the spawn egg provider answers two colours.
                self.assertEqual(row["kind"], "spawn_egg", row)
            seen.extend(row["items"])
        self.assertEqual(len(seen), len(set(seen)), "an item is registered twice")

    def test_leather_armour_tints_index_zero_with_the_leather_default(self):
        for item in LEATHER_ITEMS:
            row = self.row(item)
            self.assertEqual(row["kind"], "dyed", item)
            self.assertEqual(row["gate"], 0, item)
            # `cxk.a(stack, -6265536)`: `DyedItemColor.LEATHER_COLOR`.
            self.assertEqual(row["default"], "#FFA06540", item)
            self.assertNotIn("highlight", row)

    def test_wolf_armour_tints_index_one_with_a_zero_default(self):
        row = self.row("minecraft:wolf_armor")
        self.assertEqual(row["kind"], "wolf_armor")
        self.assertEqual(row["gate"], 1)
        # `cxk.a(stack, 0)`: no dyed layer, i.e. the armour's own texture.
        self.assertEqual(row["default"], "#00000000")

    def test_potions_and_tipped_arrows_tint_index_zero_with_the_water_fallback(self):
        for item in POTION_ITEMS:
            row = self.row(item)
            self.assertEqual(row["kind"], "potion", item)
            self.assertEqual(row["gate"], 0, item)
            # `PotionContents` empty-contents colour, `ldc -13083194`.
            self.assertEqual(row["default"], "#FF385DC6", item)

    def test_firework_stars_tint_index_one_with_the_grey_fallback(self):
        row = self.row("minecraft:firework_star")
        self.assertEqual(row["kind"], "firework")
        self.assertEqual(row["gate"], 1)
        # `ldc -7697782` behind `if (colors.size() == 0)`.
        self.assertEqual(row["default"], "#FF8A8A8A")

    def test_filled_maps_tint_index_zero_with_the_map_default(self):
        row = self.row("minecraft:filled_map")
        self.assertEqual(row["kind"], "map")
        self.assertEqual(row["gate"], 0)
        # `MapItemColor.DEFAULT` = `new MapItemColor(4603950)`, painted opaque.
        self.assertEqual(row["default"], "#FF46402E")

    def test_grass_and_tall_grass_use_the_grass_colormap_default(self):
        for item in ("minecraft:tall_grass", "minecraft:large_fern"):
            row = self.row(item)
            self.assertEqual(row["kind"], "grass", item)
            self.assertIsNone(row["gate"], item)
            self.assertEqual(row["default"], "#FF7CBD6B", item)

    def test_mangrove_leaves_use_the_mangrove_foliage_constant(self):
        row = self.row("minecraft:mangrove_leaves")
        self.assertEqual(row["kind"], "foliage")
        self.assertIsNone(row["gate"])
        # `dcq.d()` = `FoliageColor.getMangroveColor()`.
        self.assertEqual(row["default"], "#FF92C648")

    def test_block_items_delegate_to_their_own_block_provider(self):
        for colour, items in BLOCK_TINT_ITEMS.items():
            for item in items:
                row = self.row(item)
                self.assertEqual(row["kind"], "block_tint", item)
                self.assertIsNone(row["gate"], item)
                self.assertEqual(row["default"], colour, item)
        registered = {item for items in BLOCK_TINT_ITEMS.values() for item in items}
        block_rows = {item for item in self.by_item
                      if self.by_item[item]["kind"] == "block_tint"}
        self.assertEqual(block_rows, registered,
                         "the block tint rows are not the registration list")

    def test_every_spawn_egg_carries_its_own_pair(self):
        eggs = [row for row in self.rows if row["kind"] == "spawn_egg"]
        self.assertEqual(len(eggs), SPAWN_EGG_ROWS)
        for row in eggs:
            self.assertEqual(len(row["items"]), 1, row)
            self.assertIsNone(row["gate"], row)
            self.assertIn("highlight", row, row)
        for item, (background, highlight) in SPAWN_EGG_PAIRS.items():
            row = self.row(item)
            self.assertEqual(row["kind"], "spawn_egg", item)
            self.assertEqual(row["default"], background, item)
            self.assertEqual(row["highlight"], highlight, item)

    def test_rows_cover_exactly_the_vanilla_registrations(self):
        self.assertEqual(len(self.by_item), 106)
        for item in (LEATHER_ITEMS + POTION_ITEMS
                     + ["minecraft:wolf_armor", "minecraft:firework_star",
                        "minecraft:filled_map", "minecraft:tall_grass",
                        "minecraft:large_fern", "minecraft:mangrove_leaves"]):
            self.assertIn(item, self.by_item, item)
        for item in BLOCK_TINT_ITEMS.values():
            for name in item:
                self.assertIn(name, self.by_item, name)
        # Vanilla registers no provider for these: a tint there would be invented.
        for item in ("minecraft:grass_block_slab", "minecraft:diamond_sword",
                     "minecraft:iron_helmet", "minecraft:bucket"):
            self.assertNotIn(item, self.by_item, item)


class GeneratorParity(unittest.TestCase):
    """The rows are the jar's `createDefault()`, regenerated from the pin."""

    def setUp(self):
        if not mappings_available():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")

    def test_the_section_is_reproduced_by_the_generator(self):
        facts = facts_module.build(JAR, MAPPINGS)
        facts_module.validate(facts)
        regenerated = facts["item_color_providers"]
        if not ASSET.is_file():
            self.skipTest(f"artifact absent ({ASSET})")
        self.assertEqual(load_artifact()["item_color_providers"], regenerated)

    def test_a_hand_edited_row_fails_the_verifier(self):
        facts = facts_module.build(JAR, MAPPINGS)
        tampered = dict(facts)
        tampered["item_color_providers"] = [dict(row) for row in
                                           facts["item_color_providers"]]
        leather = next(row for row in tampered["item_color_providers"]
                       if "minecraft:leather_helmet" in row["items"])
        leather["default"] = "#FFFF00FF"
        self.assertEqual(facts_module.verify(facts_module.render(facts), facts), 0)
        self.assertEqual(facts_module.verify(facts_module.render(facts), tampered), 1)

    def test_the_grass_colormap_sample_is_the_colormap_pixel(self):
        """`GrassColor.getDefaultColor()` is `get(0.5, 1.0)` over grass.png.

        The plains sample `get(0.8, 0.4)` is the other orientation's tell: it is
        `0x91BD59` only when the row is `(1 - downfall*temperature)*255` and the
        column `(1 - temperature)*255`, so a transposed lookup cannot pass.
        """
        jar = facts_module.Jar(JAR.read_bytes())
        work = Path(os.environ.get("TMPDIR") or "/tmp") / "item-colour-colormap"
        work.mkdir(parents=True, exist_ok=True)
        bytecode = facts_module.Bytecode(JAR.read_bytes(), work)
        path = facts_module.colormap_texture(bytecode, facts_module.OBF["GrassColor"])
        self.assertEqual(path, "textures/colormap/grass.png")
        width, height, pixels = facts_module.png_rgb(
            jar.read(facts_module.ASSETS + path))
        self.assertEqual((width, height), (256, 256))
        self.assertEqual(hex(facts_module.colormap_color(pixels, width, 0.5, 1.0)),
                         "0xff7cbd6b")
        self.assertEqual(hex(facts_module.colormap_color(pixels, width, 0.8, 0.4)),
                         "0xff91bd59")


class ConsumerWiring(unittest.TestCase):
    """The Rust side reads these rows through the loader, and carries no table."""

    READER = ROOT / "client-app/src/visual_facts.rs"
    ICONS = ROOT / "client-gpu/src/recipe_ingest.rs"
    ITEM = ROOT / "client-gpu/src/item_visuals_3d.rs"

    def production_text(self, path):
        """The file up to its test module: pinned test ids may name items."""
        text = path.read_text()
        marker = text.find("#[cfg(test)]")
        return text if marker < 0 else text[:marker]

    def test_the_loader_parses_the_section_with_provenance(self):
        text = self.READER.read_text()
        self.assertIn('"item_color_providers"', text)
        # An absent section is a reported gap, not a silent empty registry.
        self.assertIn("item_color_providers_present", text)
        self.assertIn("item_color_provider", text)

    def test_the_icon_path_takes_the_registry_from_the_live_facts(self):
        text = self.ICONS.read_text()
        self.assertIn("ItemColors::from_live_facts", text,
                      "the icon atlas must take the tint registry from the facts")
        self.assertIn("tint_rules", text,
                      "an empty registry has to be observable in the report")

    def test_no_item_to_colour_table_in_the_gpu_crate(self):
        names = LEATHER_ITEMS + POTION_ITEMS + [
            "minecraft:firework_star", "minecraft:filled_map"]
        names += [item for row in BLOCK_TINT_ITEMS.values() for item in row]
        for path in (self.ITEM, self.ICONS):
            text = self.production_text(path)
            found = [name for name in names if f'"{name}"' in text]
            self.assertTrue(not found,
                            f"{path.name} carries a hand-written tint table: {found}")


if __name__ == "__main__":
    unittest.main()
