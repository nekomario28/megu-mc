# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned 1.21.1 counts and anchors the corpora assert against.

Every number here is quoted vanilla evidence from the pinned JAR: a count the
archive itself yields, or a value the game's own code computes. They are
anchors, not the data path — a corpus always derives the live value from the
JAR and compares, so a drifted artifact cannot pass by matching this file.

Pinning the counts is what makes a resolved-but-empty source fail: an atlas
walker that silently finds no textures would still report "0 missing sprites",
and only the count says the walk saw 1631 of them.
"""

MC_VERSION = "1.21.1"
PROTOCOL_VERSION = 767
DATA_VERSION = 3955

#: `data/minecraft/worldgen/biome/*.json` — the biome registry is 64 entries.
BIOME_COUNT = 64
#: `data/minecraft/dimension_type/*.json`: overworld, overworld_caves, nether, end.
DIMENSION_TYPE_COUNT = 4
#: `data/minecraft/recipe/*.json`.
RECIPE_COUNT = 1290
#: Distinct `type` strings across those recipes.
RECIPE_SERIALIZER_COUNT = 23
#: `crafting_special_*` serializer ids registered by the recipe-serializer registry.
SPECIAL_SERIALIZER_COUNT = 13
#: `data/minecraft/loot_table/blocks/*.json`.
BLOCK_LOOT_TABLE_COUNT = 982
#: `assets/minecraft/atlases/*.json`.
ATLAS_COUNT = 14
#: `EntityType.<clinit>` registrations that went through `Builder.sized`.
ENTITY_TYPE_COUNT = 130
#: `MapDecorationTypes.<clinit>` registrations.
MAP_DECORATION_COUNT = 35
#: `MapColor` holds 64 material slots; ids 62 and 63 carry no colour.
MAP_COLOR_SLOTS = 64
MAP_COLOR_ENTRIES = 62
#: `DisplaySlot`'s enum constants, in declaration order = protocol display slot id.
DISPLAY_SLOT_COUNT = 19
#: Bare `ObjectiveCriteria` names (`dummy` .. `level`).
CRITERIA_CORE_COUNT = 11
#: `Stats` stat-type registry ids that back a namespaced criterion.
STAT_PREFIX_COUNT = 9

#: `LevelLightEngine` light-window length for a chunk whose highest block is
#: `top`, in a dimension with `min_y = -64` so the first light section starts at
#: `min_y - 16 = -80`: `light_sections = 0 .. ((top + 80) / 16) + 1`.
#: The three anchors are the documented vanilla values for a sea-level chunk
#: (63 -> 9), a chunk whose surface fills its top section (64 -> 10), and a
#: deep-amplified surface (191 -> 17).
LIGHT_WINDOW_ANCHORS = {63: 9, 64: 10, 191: 17}
#: `min_y - 16` for the overworld, the first light section's floor.
LIGHT_MIN_Y = -80

#: `minecraft:plains` effects, the four colours every plains variant shares.
PLAINS_COLORS = {"sky_color": 7907327, "fog_color": 12638463,
                 "water_color": 4159204, "water_fog_color": 329011}
#: `GrassColorModifier`'s three values; nothing else is a legal `grass_color_modifier`.
GRASS_COLOR_MODIFIERS = frozenset({"none", "dark_forest", "swamp"})

#: The five `AtlasSource` kinds 1.21.1 can name in an atlas `sources` array.
ATLAS_SOURCE_KINDS = frozenset({"single", "directory", "filter", "unstitch",
                                "paletted_permutations"})
#: Sprites per atlas. `map_decorations` equals `MAP_DECORATION_COUNT`: the atlas
#: is the texture half of the same 35 registrations.
ATLAS_SPRITES = {
    "armor_trims": 36,
    "banner_patterns": 44,
    "beds": 16,
    "blocks": 1631,
    "chests": 10,
    "decorated_pot": 25,
    "gui": 400,
    "map_decorations": 35,
    "mob_effects": 39,
    "paintings": 51,
    "particles": 228,
    "shield_patterns": 45,
    "shulker_boxes": 18,
    "signs": 22,
}
ATLAS_SPRITE_TOTAL = 2600

#: The block loot tables the harness pins item-by-item, because a registry check
#: would pass on a table that resolves to the wrong drop.
PINNED_LOOT_TABLES = {
    "diamond_ore": {
        "items": ["minecraft:diamond", "minecraft:diamond_ore"],
        "conditions": ["match_tool"],
        "functions": ["apply_bonus", "explosion_decay"],
    },
    "stone": {
        "items": ["minecraft:cobblestone", "minecraft:stone"],
        "conditions": ["match_tool", "survives_explosion"],
        "functions": [],
    },
    "oak_slab": {
        "items": ["minecraft:oak_slab"],
        "conditions": ["block_state_property"],
        "functions": ["explosion_decay", "set_count"],
    },
    "wheat": {
        "items": ["minecraft:wheat", "minecraft:wheat_seeds"],
        "conditions": ["block_state_property"],
        "functions": ["apply_bonus", "explosion_decay"],
    },
    "chest": {
        "items": ["minecraft:chest"],
        "conditions": ["survives_explosion"],
        "functions": ["copy_components"],
    },
    "gravel": {
        "items": ["minecraft:flint", "minecraft:gravel"],
        "conditions": ["match_tool", "survives_explosion", "table_bonus"],
        "functions": [],
    },
    "grass_block": {
        "items": ["minecraft:dirt", "minecraft:grass_block"],
        "conditions": ["match_tool", "survives_explosion"],
        "functions": [],
    },
}

#: `apply_bonus` formulas the jar's block loot tables name.
APPLY_BONUS_FORMULAS = frozenset({"ore_drops", "binomial_with_bonus_count",
                                  "uniform_bonus_count"})

#: Loot entry types the pinned jar's block tables use that Megu's dispatch does
#: not answer. Recorded, not waived: the corpus fails when the set changes in
#: either direction, so the debt is visible and cannot silently grow.
#:
#: `dynamic` yields a computed item (`minecraft:sherds` for a cracked decorated
#: pot). `expand_entry`'s `_ => true` arm drops nothing for it, so the pot loses
#: its sherds instead of handing them over. Owned by `src/chest_loot.rs`.
UNSUPPORTED_LOOT_ENTRY_TYPES = {
    "dynamic": "a cracked decorated pot's sherds (blocks/decorated_pot.json)",
}

#: The scoreboard document keys Megu writes are a subset of vanilla's; these two
#: are the fields Megu documents as omitted on write (an absent key reads back as
#: "no override", so omitting them is lossless).
SCOREBOARD_KEYS_OMITTED = frozenset({"display", "format"})
