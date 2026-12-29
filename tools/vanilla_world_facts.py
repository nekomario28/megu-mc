#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Generate the pinned 1.21.1 world facts from the vanilla jar and the vanilla pack.

    vanilla_world_facts.py --write [--jar PATH] [--mappings PATH] [--pack DIR]
    vanilla_world_facts.py --verify [--allow-missing-oracle]
    vanilla_world_facts.py --dump SECTION

`--write` produces two things: the artifact
`assets/vanilla_world_facts_1211.json`, a local generator output that
`.gitignore` keeps out of the index exactly like every other `assets/**/*_1211*`
table, and `tools/vanilla_world_facts.pin.json`, the tracked digest manifest
with no content in it. The artifact is the data path for the world-dependent
visual facts, so production Rust never carries a hand-written table:

  biome_visuals        every `data/minecraft/worldgen/biome/*.json` biome with
                       the four effects colours, the optional grass/foliage
                       overrides and modifier, and the climate triple the
                       renderer's fog and precipitation path needs
  map_decorations      every `MapDecorationTypes` registration: registry id, the
                       `textures/map/decorations/` sprite it draws, and the
                       `MapDecorationType` record flags (`showOnItemFrame`,
                       `mapColor`, `trackCount`, `explorationMapElement`) in
                       `MapDecorationTypes.<clinit>` order
  entity_types         every `EntityType.<clinit>` registration: registry id,
                       `sized` width/height, `eyeHeight` where the builder sets
                       it, `MobCategory`, `fireImmune`, and `clientTrackingRange`
  mob_variants         wolf/cat/frog registry variants and the parrot, fox,
                       rabbit, axolotl, horse and boat variant enums, in the
                       order the jar registers them, with the asset each one
                       resolves to
  entity_shadow_radii  every registered renderer's `EntityRenderer.shadowRadius`
                       in `EntityType` registry order, followed up the
                       constructor chain the renderer provider instantiates, so
                       the value is the one `LivingEntityRenderer.<init>` stores
                       (or a subclass's own `*= scale`), never a guess
  entity_default_textures
                       the `ResourceLocation` each renderer's
                       `getTextureLocation` returns, or the ordered candidate
                       paths it selects between, resolved through the static
                       field or inline constant the method actually returns
  creative_tabs        every `CreativeModeTabs.bootstrap` registration: tab id,
                       constant, title key, row/column, icon item, and the
                       ordered `CreativeModeTab$Output.accept` item list its
                       display-items method emits, with each registry-driven
                       generator recorded at the position it fills
  spawn_placements     every `SpawnPlacements.register` call: the type's registry
                       id, the `SpawnPlacementTypes` and `Heightmap$Types`
                       constant, and the predicate method the registration's
                       bootstrap handle points at
  finalize_spawn       every `finalizeSpawn` override with the baby rule it
                       establishes (the `AgeableMobGroupData` subclass it builds
                       and the chance that class stores, the group-size gate it
                       tests, or its own `nextFloat` roll), the same facts
                       resolved per mob type through its class chain, and
                       `TropicalFish.COMMON_VARIANTS` as packed ids

Two derivation tiers, both reproducible from pinned inputs:

  resource  the jar's own JSON members (`worldgen/biome`, `wolf_variant`); no
            Java involved. When `datapacks/vanilla` is installed locally its
            biome files are read as a cross-check and must agree with the jar's,
            so a pack regenerated from another build cannot pass silently. The
            artifact itself never records the pack, because the pack is a
            gitignored local tree: `--verify` has to give the same answer with
            or without it.
  bytecode  `javap` over the jar's class files, resolved to official names with
            the pinned Mojang proguard mappings. The mappings are not
            redistributable, so they are a user-supplied input and only their
            sha256 is recorded. Member names are resolved the way javap prints
            them: an overloaded builder member (`EntityType.Builder.a`) is named
            by its descriptor, never by its position in the class.

The JVM disassembly and mappings machinery is `tools/vanilla_graphics_facts.py`'s,
imported rather than copied so the two artifact tiers cannot drift apart in how
they read a class file. This module owns only the world facts on top of it.

Three of the sections exist because the client renders things vanilla describes
nowhere else: `EntityRenderers.<clinit>` says which renderer serves each entity
type, that renderer's constructor chain fixes its shadow radius, and
`CreativeModeTabs.bootstrap` fixes the tab row and the order of every item in
it. They follow the same rule as the rest of the file: a value comes from the
instruction that produces it, and a shape the reader does not model fails closed
instead of being approximated. A renderer whose `getTextureLocation` picks its
texture from entity state carries no constant to read, so it reports
`texture: null` with `source: "state"` and the candidate paths it can reach,
rather than a fabricated default; the mob variant registry in `mob_variants` is
the data path for those families.

`--verify` regenerates in memory and compares against the pin, and against the
artifact when one is present, so a hand edit or a drifted jar/mappings fails the
run. Exit status: 0 match, 1 mismatch, 2 invalid input (including a missing
bytecode input, which is never reported as a pass).
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from vanilla_graphics_facts import (  # noqa: E402
    FCONST, ICONST, INSTRUCTION, LOADS, METHOD_HEADER, Bytecode, FactsError,
    Jar, Mappings, class_ref, constant, fail, field_descriptor, field_ref,
    method_name, sha256_file)

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/vanilla_world_facts_1211.json"
PIN = ROOT / "tools/vanilla_world_facts.pin.json"
PACK = ROOT / "datapacks/vanilla"
EXTRACTOR = "tools/vanilla_world_facts.py"
EXTRACTOR_VERSION = 6
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"

def _first_existing_path(env_key, candidates):
    if env_key in os.environ and os.environ[env_key]:
        return Path(os.environ[env_key])
    for cand in candidates:
        p = Path(cand).expanduser()
        if p.is_file():
            return p
    return Path(candidates[0]).expanduser()


DEFAULT_JAR = _first_existing_path(
    "MEGU_VANILLA_CLIENT_JAR",
    (
        "~/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar",
        "/data/mcaudit/1.21.1.jar",
        "~/.local/share/PrismLauncher/libraries/com/mojang/minecraft/1.21.1/minecraft-1.21.1-client.jar",
    ),
)
DEFAULT_MAPPINGS = _first_existing_path(
    "MEGU_VANILLA_MAPPINGS",
    (
        "~/.cache/megu-audit/client-1.21.1.txt",
        "~/.minecraft/megu-runtime/client-mappings-1.21.1.txt",
        "/data/mcaudit/client-mappings-1.21.1.txt",
    ),
)

ASSETS = "assets/minecraft/"
TEXTURES = ASSETS + "textures/"
BIOME_MEMBERS = "data/minecraft/worldgen/biome/"
BIOME_PACK = "data/minecraft/worldgen/biome"
WOLF_VARIANT_MEMBERS = "data/minecraft/wolf_variant/"
TRIM_PATTERN_MEMBERS = "data/minecraft/trim_pattern/"
PARTICLE_DEF_MEMBERS = "assets/minecraft/particles/"

# The classes the bytecode tier reads, by the official name the mappings resolve.
# Nothing below pins an obfuscated name: `resolve_classes` inverts the pinned
# mappings, so a mapping change either resolves or fails closed.
CLASSES = {
    "map_decoration_types": "net.minecraft.world.level.saveddata.maps.MapDecorationTypes",
    "map_decoration_type": "net.minecraft.world.level.saveddata.maps.MapDecorationType",
    "map_color": "net.minecraft.world.level.material.MapColor",
    "entity_type": "net.minecraft.world.entity.EntityType",
    "entity_type_builder": "net.minecraft.world.entity.EntityType$Builder",
    "mob_category": "net.minecraft.world.entity.MobCategory",
    "mob": "net.minecraft.world.entity.Mob",
    "monster": "net.minecraft.world.entity.monster.Monster",
    "enemy": "net.minecraft.world.entity.monster.Enemy",
    "living_entity": "net.minecraft.world.entity.LivingEntity",
    "experience_orb": "net.minecraft.world.entity.ExperienceOrb",
    "zombie": "net.minecraft.world.entity.monster.Zombie",
    "equipment_slot": "net.minecraft.world.entity.EquipmentSlot",
    "difficulty": "net.minecraft.world.Difficulty",
    "sound_events": "net.minecraft.sounds.SoundEvents",
    "sound_source": "net.minecraft.sounds.SoundSource",
    "sound_type": "net.minecraft.world.level.block.SoundType",
    "bucketable": "net.minecraft.world.entity.animal.Bucketable",
    "default_attributes": "net.minecraft.world.entity.ai.attributes.DefaultAttributes",
    "attribute_supplier_builder":
        "net.minecraft.world.entity.ai.attributes.AttributeSupplier$Builder",
    "attributes": "net.minecraft.world.entity.ai.attributes.Attributes",
    "blocks": "net.minecraft.world.level.block.Blocks",
    "registry": "net.minecraft.core.Registry",
    "bootstrap_context": "net.minecraft.data.worldgen.BootstrapContext",
    "wolf_variants": "net.minecraft.world.entity.animal.WolfVariants",
    "cat_variant": "net.minecraft.world.entity.animal.CatVariant",
    "frog_variant": "net.minecraft.world.entity.animal.FrogVariant",
    "parrot_variant": "net.minecraft.world.entity.animal.Parrot$Variant",
    "fox_type": "net.minecraft.world.entity.animal.Fox$Type",
    "rabbit_variant": "net.minecraft.world.entity.animal.Rabbit$Variant",
    "axolotl_variant": "net.minecraft.world.entity.animal.axolotl.Axolotl$Variant",
    "horse_variant": "net.minecraft.world.entity.animal.horse.Variant",
    "boat_type": "net.minecraft.world.entity.vehicle.Boat$Type",
    "entity_renderers": "net.minecraft.client.renderer.entity.EntityRenderers",
    "entity_renderer": "net.minecraft.client.renderer.entity.EntityRenderer",
    "texture_atlas": "net.minecraft.client.renderer.texture.TextureAtlas",
    "resource_location": "net.minecraft.resources.ResourceLocation",
    "resource_key": "net.minecraft.resources.ResourceKey",
    "items": "net.minecraft.world.item.Items",
    "item": "net.minecraft.world.item.Item",
    "item_stack": "net.minecraft.world.item.ItemStack",
    "block": "net.minecraft.world.level.block.Block",
    "registries": "net.minecraft.core.registries.Registries",
    "creative_mode_tabs": "net.minecraft.world.item.CreativeModeTabs",
    "creative_mode_tab": "net.minecraft.world.item.CreativeModeTab",
    "creative_mode_tab_builder": "net.minecraft.world.item.CreativeModeTab$Builder",
    "creative_mode_tab_row": "net.minecraft.world.item.CreativeModeTab$Row",
    "creative_mode_tab_output": "net.minecraft.world.item.CreativeModeTab$Output",
    "display_items_generator": "net.minecraft.world.item.CreativeModeTab$DisplayItemsGenerator",
    "item_display_parameters": "net.minecraft.world.item.CreativeModeTab$ItemDisplayParameters",
    "spawn_placements": "net.minecraft.world.entity.SpawnPlacements",
    "spawn_placement_type": "net.minecraft.world.entity.SpawnPlacementType",
    "spawn_placement_types": "net.minecraft.world.entity.SpawnPlacementTypes",
    "spawn_predicate": "net.minecraft.world.entity.SpawnPlacements$SpawnPredicate",
    "heightmap_types": "net.minecraft.world.level.levelgen.Heightmap$Types",
    "spawn_group_data": "net.minecraft.world.entity.SpawnGroupData",
    "mob_spawn_type": "net.minecraft.world.entity.MobSpawnType",
    "difficulty_instance": "net.minecraft.world.DifficultyInstance",
    "server_level_accessor": "net.minecraft.world.level.ServerLevelAccessor",
    "ageable_group_data": "net.minecraft.world.entity.AgeableMob$AgeableMobGroupData",
    "random_source": "net.minecraft.util.RandomSource",
    "tropical_fish": "net.minecraft.world.entity.animal.TropicalFish",
    "tropical_fish_variant": "net.minecraft.world.entity.animal.TropicalFish$Variant",
    "tropical_fish_pattern": "net.minecraft.world.entity.animal.TropicalFish$Pattern",
    "tropical_fish_base": "net.minecraft.world.entity.animal.TropicalFish$Base",
    "dye_color": "net.minecraft.world.item.DyeColor",
}

# The variant tables the jar registers as a registry entry instead of an enum.
VARIANT_REGISTRIES = (
    ("wolf", "wolf_variants"),
    ("cat", "cat_variant"),
    ("frog", "frog_variant"),
)

# The variant tables that are an enum, and the enum whose rows carry the plank
# block that defines a boat's wood.
VARIANT_ENUMS = (
    ("parrot", "parrot_variant"),
    ("fox", "fox_type"),
    ("rabbit", "rabbit_variant"),
    ("axolotl", "axolotl_variant"),
    ("horse", "horse_variant"),
    ("boat", "boat_type"),
)

VARIANT_FAMILIES = VARIANT_REGISTRIES + VARIANT_ENUMS

# 1.21.1 sizes. A mismatch means the pinned inputs changed under the generator,
# so the run fails instead of shipping a table nobody re-derived.
EXPECTED = {
    "biomes": 64,
    "trim_patterns": 18,
    "particle_definitions": 99,
    "map_decorations": 35,
    "entity_types": 130,
    "entity_shadow_radii": 130,
    "entity_default_textures": 130,
    "entity_blocks_atlas": 22,
    "creative_tabs": 14,
    "variants": {"wolf": 9, "cat": 11, "frog": 3, "parrot": 5, "fox": 2,
                 "rabbit": 7, "axolotl": 5, "horse": 7, "boat": 9},
    # The class-hierarchy answers of the 1.21.1 build. A mismatch means the
    # hierarchy moved under the generator, so the run fails rather than shipping
    # a moved table.
    "entity_behaviour": {
        "should_despawn_in_peaceful": 33,
        "remove_when_far_away_never": 32,
        "remove_when_far_away_conditional": 18,
        "can_pick_up_loot": 16,
        "persists_from_bucket": 6,
    },
    # `SpawnPlacements.<clinit>` registers 74 types, 46 classes declare their own
    # `finalizeSpawn`, 82 of the `DefaultAttributes` living types are `Mob`s that
    # run one, and `TropicalFish.COMMON_VARIANTS` holds 22 triples.
    "spawn_placements": 74,
    "finalize_spawn_overrides": 46,
    "finalize_spawn_mobs": 82,
    "tropical_fish_common_variants": 22,
    "experience_orb_icon_thresholds": 10,
    "mob_armor_slots": 4,
    "mob_armor_tiers": 5,
    # `entity_sounds` answers for every registered type; the row count is the
    # entity registry's own, so a moved hierarchy fails the same way
    # `entity_behaviour` does.
    "entity_sounds": 130,
}

BIOME_CLIMATE_FIELDS = ("temperature", "downfall", "has_precipitation")
BIOME_EFFECT_FIELDS = ("sky_color", "fog_color", "water_color", "water_fog_color")

# What the extractor reads off `EntityType.Builder`. Every other builder member
# (attachment, feature flags, save/summon suppression) is irrelevant here, and a
# member that does not resolve leaves the row incomplete, which fails.
BUILDER_MEMBERS = ("of", "createNothing", "sized", "eyeHeight", "fireImmune",
                   "clientTrackingRange", "updateInterval")

# The `Mob` members whose body a subclass may replace, with the exact descriptor
# each one has. `checkDespawn` dispatches every one of them virtually, so a row's
# value is whatever the nearest declaration in the entity class's superclass
# chain says — never a hand-named list of types.
MOB_PREDICATES = (
    ("remove_when_far_away", "removeWhenFarAway", "(D)Z"),
    ("should_despawn_in_peaceful", "shouldDespawnInPeaceful", "()Z"),
    ("requires_custom_persistence", "requiresCustomPersistence", "()Z"),
)

# `Mob.setCanPickUpLoot(Z)V`, the setter a mob's constructor or spawn finaliser
# calls to arm loot pickup. `Mob.readAdditionalSaveData` also calls it, but that
# restores a saved flag and cannot make a type loot-capable, so the site has to
# be one of these methods.
PICK_UP_LOOT_MEMBER = ("setCanPickUpLoot", "(Z)V")
PICK_UP_LOOT_METHODS = ("<init>", "finalizeSpawn")

REMOVAL_POLICIES = ("always", "never", "conditional")
PICK_UP_LOOT_POLICIES = ("always", "spawn_roll", "self_copy", "never")

DERIVATION = {
    "biome_visuals": "resource: the jar's own data/minecraft/worldgen/biome/*.json, "
                     "cross-checked against datapacks/vanilla when that local pack "
                     "is installed",
    "trim_patterns": "resource: the jar's own data/minecraft/trim_pattern/*.json in "
                     "datapack path order, with each asset_id's armor and leggings "
                     "model sheets checked against the jar",
    "particle_definitions": "resource: the jar's own assets/minecraft/particles/*.json "
                            "in definition name order, with each sprite checked "
                            "against textures/particle/ in the jar",
    "map_decorations": "bytecode: MapDecorationTypes.<clinit>, each registration "
                       "resolved through its own helper into the MapDecorationType "
                       "record components the mappings name, with the sprite member "
                       "checked against the jar",
    "entity_types": "bytecode: EntityType.<clinit> and each entry's "
                    "EntityType.Builder calls, member names resolved by descriptor "
                    "through the pinned mappings; the per-type behaviour facts are "
                    "the class hierarchy DefaultAttributes.<clinit> names for the "
                    "type, each class's createAttributes() chain (Attributes "
                    "MAX_HEALTH last write wins), and the Mob member the class "
                    "resolves to for removeWhenFarAway, shouldDespawnInPeaceful, "
                    "requiresCustomPersistence and setCanPickUpLoot",
    "mob_variants": "bytecode: CatVariant/FrogVariant/WolfVariants key order and "
                    "bootstrap asset strings, and every variant enum's static "
                    "initializer; resource: data/minecraft/wolf_variant/*.json",
    "entity_shadow_radii": "bytecode: EntityRenderers.<clinit> provider map, each "
                           "provider's constructor chain followed to the "
                           "EntityRenderer.shadowRadius store it performs, with "
                           "every float scaled by the arithmetic the subclass "
                           "applies to the field",
    "entity_default_textures": "bytecode: each renderer's getTextureLocation, "
                               "resolved through the ResourceLocation constant it "
                               "returns or the static table it selects from; a "
                               "renderer that picks by entity state reports state, "
                               "and blocks_atlas records when the method returns "
                               "TextureAtlas.LOCATION_BLOCKS",
    "creative_tabs": "bytecode: CreativeModeTabs.bootstrap builder chains and "
                     "each tab's display-items method, with every "
                     "CreativeModeTab$Output.accept item resolved through "
                     "Items.<clinit>, and each registry-driven generator kept at "
                     "the position it contributes",
    "spawn_placements": "bytecode: every SpawnPlacements.register call in "
                        "SpawnPlacements.<clinit>, with the EntityType field "
                        "resolved to its registry id, the placement and heightmap "
                        "constants named through the pinned mappings, and the "
                        "predicate the BootstrapMethods handle of the "
                        "registration's invokedynamic points at",
    "finalize_spawn": "bytecode: every class the mappings name as declaring "
                      "finalizeSpawn, its super call, the AgeableMobGroupData "
                      "subclass it builds (followed up that constructor chain to "
                      "the stored shouldSpawnBaby and babySpawnChance), the "
                      "group-size gate it tests, its own nextFloat() baby roll, and "
                      "the per-type resolution through DefaultAttributes' class for "
                      "that type; the tropical fish triples are "
                      "TropicalFish.<clinit>'s COMMON_VARIANTS, packed with "
                      "TropicalFish$Pattern.<init>'s base shape and index and "
                      "DyeColor.<init>'s dye id; mob_armor_equipment reads "
                      "Mob.populateDefaultEquipmentSlots and Mob.getEquipmentForSlot "
                      "through Mob$1.<clinit> and Items.<clinit>; zombie_baby_odds "
                      "reads Zombie.getSpawnAsBabyOdds",
    "experience_orb_icon_thresholds": "bytecode: descending XP-value thresholds in "
                                      "ExperienceOrb.getIcon()I",
    "entity_sounds": "bytecode: every entity type's class chain resolved for "
                     "getSoundSource, getSoundVolume, getVoicePitch, "
                     "getAmbientSoundInterval, getAmbientSound, "
                     "getHurtSound(DamageSource), getDeathSound and "
                     "playStepSound, with SoundEvent-returning bodies read by "
                     "a symbolic executor that follows branches into guarded "
                     "rules and recurses through super/virtual delegates; the "
                     "SoundEvents <clinit> names every avp field and the "
                     "SoundSource <clinit> fixes the enum ordinals",
}

# The sections that cannot be regenerated without the mappings input.
BYTECODE_SECTIONS = ("map_decorations", "entity_types", "mob_variants",
                     "entity_shadow_radii", "entity_default_textures",
                     "creative_tabs", "spawn_placements", "finalize_spawn",
                     "experience_orb_icon_thresholds", "entity_sounds")

LOAD_KINDS = ("aload", "iload", "fload", "lload", "dload")
STORE_KINDS = ("astore", "istore", "fstore", "lstore", "dstore")
ARRAY_STORES = ("aastore", "fastore", "iastore", "bastore", "castore", "sastore",
                "lastore", "dastore")
DCONST = {"dconst_0": 0.0, "dconst_1": 1.0}
JAVA_PRIMITIVES = {"void": "V", "int": "I", "boolean": "Z", "byte": "B", "char": "C",
                   "short": "S", "long": "J", "float": "F", "double": "D"}
RETURN_OPCODES = ("return", "areturn", "ireturn", "lreturn", "freturn", "dreturn")
BRANCH_OPCODES = ("ifeq", "ifne", "iflt", "ifgt", "ifle", "ifge", "if_acmpeq",
                  "if_acmpne", "if_icmpeq", "if_icmpne", "if_icmplt", "if_icmpge",
                  "if_icmpgt", "if_icmple", "ifnull", "ifnonnull", "goto",
                  "tableswitch", "lookupswitch", "iinc")


# --- pinned inputs ---------------------------------------------------------

def resolve_classes(mappings):
    """{role: obf} for every class this tier reads, from the mappings alone."""
    by_name = {named: obf for obf, named in mappings.classes.items()}
    resolved = {}
    for role, named in CLASSES.items():
        obf = by_name.get(named)
        if obf is None:
            fail(f"pinned mappings do not name {named}")
        resolved[role] = obf
    return resolved


# --- javap operand grammar -------------------------------------------------

def descriptor_arity(descriptor):
    """`(Ljava/lang/String;Z)V` -> 2: parameter types, not JVM slots."""
    end = descriptor.find(")")
    params = descriptor[1:end] if end > 0 else ""
    count = 0
    index = 0
    while index < len(params):
        char = params[index]
        if char == "L":
            index = params.find(";", index) + 1
        elif char == "[":
            index += 1
            while index < len(params) and params[index] == "[":
                index += 1
            if index < len(params) and params[index] == "L":
                index = params.find(";", index) + 1
            else:
                index += 1
        else:
            index += 1
        if index <= 0:
            fail(f"cannot read the parameter list of {descriptor}")
        count += 1
    return count


def param_count(signature):
    """javap parameter count for `... a(java.lang.String, boolean)`."""
    head = signature.split("(", 1)
    if len(head) != 2:
        return 0
    params = head[1].removesuffix(")")
    return 0 if not params.strip() else params.count(",") + 1


def erased_param(signature, index):
    """The unparameterised type of one javap parameter: `jz<cfi>` -> `jz`."""
    params = signature.split("(", 1)[1][:-1].split(",")
    return params[index].split("<")[0].strip() if index < len(params) else None


def pushed_value(instruction):
    """The constant one load pushes as ("string"|"int"|"float"|"double", value)."""
    opcode, operand = instruction
    if opcode in ICONST:
        return "int", ICONST[opcode]
    if opcode in ("bipush", "sipush"):
        digits = operand.split()[0] if operand else ""
        return ("int", int(digits)) if re.fullmatch(r"-?\d+", digits) else None
    if opcode in FCONST:
        return "float", FCONST[opcode]
    if opcode in DCONST:
        return "double", DCONST[opcode]
    if opcode == "ldc2_w":
        digits = re.search(r"// double (\S+)$", operand)
        return ("double", float(digits.group(1).rstrip("d"))) if digits else None
    if opcode in LOADS:
        kind, value = constant(operand)
        return None if kind is None else (kind, value)
    return None


def strings_in(body):
    """Every string constant a group pushes, in order."""
    values = []
    for instruction in body:
        value = pushed_value(instruction)
        if value is not None and value[0] == "string":
            values.append(value[1])
    return values


def argument_source(instruction, current):
    """The local variable or field one instruction pushes, else None.

    A derived value (an `invokestatic` that wraps the value already pushed) keeps
    the source it was built from, which is what a record constructor's argument
    list needs: `aload_1; invokestatic ResourceLocation.parse` is still the
    method's first parameter.
    """
    opcode, operand = instruction
    if opcode == "getstatic":
        return ("field", field_ref(operand, current))
    base = opcode.split("_")[0]
    if base in LOAD_KINDS:
        if "_" in opcode:
            return ("param", int(opcode.rsplit("_", 1)[1]))
        return ("param", int(operand)) if operand.isdigit() else None
    return None


def local_slot(source, where):
    """The parameter index a static helper's local slot names."""
    if source[0] != "param":
        fail(f"{where}: {source} is not a parameter slot")
    return source[1]


CALL_COMMENT = re.compile(
    r"// (?:Interface)?Method (?P<target>\S+?):(?P<descriptor>\([^)]*\S+)")


def call_ref(operand, current):
    """(owner, member, descriptor) for a javap invocation comment.

    `vanilla_graphics_facts.method_ref` only accepts an obfuscated owner, because
    the classes it reads are all printed without a namespace; an entity's builder
    chain also calls into `java/*` and `com/*`, which javap prints in full. The
    owner keeps its `/` form so a foreign class never compares equal to an obf
    name, and a quoted member name (`"<init>"`) is unquoted.
    """
    match = CALL_COMMENT.search(operand)
    if not match:
        return None
    owner, _, member = match.group("target").rpartition(".")
    if not owner:
        owner, member = current, match.group("target")
    if member.startswith('"') and member.endswith('"'):
        member = member[1:-1]
    return owner, member, match.group("descriptor")


def take(stack, count, where):
    if count == 0:
        return []
    if len(stack) < count:
        fail(f"{where}: {count} arguments from a stack of {len(stack)}")
    args = stack[-count:]
    del stack[-count:]
    return args


def simulate(body, current, where):
    """Evaluate one method body: every invocation with the values it consumes.

    Only the instruction set a registration group or registration helper actually
    contains is modelled, and anything else fails closed: a silently skipped
    instruction would hand the artifact a value the jar never pushed.
    """
    stack = []
    events = []
    for instruction in body:
        opcode, operand = instruction
        if opcode in RETURN_OPCODES:
            break
        value = pushed_value(instruction)
        if value is not None:
            stack.append(value)
            continue
        if opcode == "invokedynamic":
            stack.append(("lambda", None))
            continue
        if opcode == "new":
            stack.append(("new", class_ref(operand)))
            continue
        if opcode == "dup":
            if not stack:
                fail(f"{where}: dup on an empty stack")
            stack.append(stack[-1])
            continue
        if opcode in ("pop", "checkcast") or opcode.split("_")[0] in STORE_KINDS:
            continue
        if opcode in ("newarray", "anewarray"):
            take(stack, 1, where)
            stack.append(("array", operand))
            continue
        if opcode in ARRAY_STORES:
            take(stack, 3, where)
            continue
        if class_ref(operand) is not None:
            stack.append(("class", class_ref(operand)))
            continue
        if opcode == "getfield":
            if not stack:
                fail(f"{where}: getfield {operand} on an empty stack")
            base = stack.pop()
            stack.append(("member", base, field_ref(operand, current)))
            continue
        source = argument_source(instruction, current)
        if source is not None:
            stack.append(source)
            continue
        if opcode == "invokespecial":
            built = call_ref(operand, current)
            if built is None:
                fail(f"{where}: unmodelled invokespecial {operand}")
            args = take(stack, descriptor_arity(built[2]), where)
            stack.append(("constructed", built[0]))
            events.append((opcode, built, args))
            continue
        if opcode.startswith("invoke"):
            ref = call_ref(operand, current)
            if ref is None:
                fail(f"{where}: unmodelled {opcode} {operand}")
            args = take(stack, descriptor_arity(ref[2]), where)
            # A one-argument static call is how the jar wraps a value it was
            # handed (`ResourceLocation.parse(name)`), so it keeps that value's
            # origin. No other call shape is treated as an identity.
            if opcode == "invokestatic" and len(args) == 1:
                stack.append(args[0])
            else:
                stack.append(("call", ref))
            events.append((opcode, ref, args))
            continue
        fail(f"{where}: unmodelled instruction {opcode} {operand}".strip())
    return events


def putstatic_groups(body, current):
    """`<clinit>` split at every putstatic: (field ref, instructions since the last)."""
    groups = []
    pending = []
    for instruction in body:
        if instruction[0] == "putstatic":
            groups.append((field_ref(instruction[1], current), pending))
            pending = []
        else:
            pending.append(instruction)
    return groups


def static_body(bytecode, obf, named):
    body = bytecode.methods(obf).get("static {}")
    if body is None:
        fail(f"{named} has no static initializer")
    return body


def method_by_arity(bytecode, owner, name, arity, named):
    """The single javap method whose obf name and parameter count match."""
    bodies = [(signature, body) for signature, body in bytecode.methods(owner).items()
              if signature.split("(")[0].split()[-1] == name
              and param_count(signature) == arity]
    if len(bodies) != 1:
        fail(f"{named}.{name} is not a single {arity}-parameter method: "
             f"{[signature for signature, _ in bodies]}")
    return bodies[0][1]


# --- record shapes ---------------------------------------------------------

def record_components(bytecode, mappings, record, named):
    """{constructor parameter index: official record component name}.

    Read from the record's own constructor (`aload_0; aload_N; putfield f`), so
    the component order comes from the bytecode and the component names come from
    the mappings: neither is inferred from the other.
    """
    constructor = next((signature for signature in bytecode.methods(record)
                        if signature.endswith(")")
                        and signature.split("(")[0].split()[-1] == record), None)
    if constructor is None:
        fail(f"{named} declares no constructor")
    components = {}
    slot = None
    for instruction in bytecode.methods(record)[constructor]:
        source = argument_source(instruction, record)
        if source is not None:
            slot = source[1] if source[0] == "param" else None
            continue
        if instruction[0] != "putfield":
            continue
        ref = field_ref(instruction[1], record)
        if ref is None or slot is None or slot < 1:
            fail(f"{named} stores {instruction[1]} from something other than a "
                 "constructor parameter")
        components[slot - 1] = mappings.named_field(record, ref[1])
    if not components:
        fail(f"{named} stores no constructor parameter into a field")
    return components


def helper_binding(bytecode, mappings, owner, helper, descriptor, record, named, depth=0):
    """{record component name: argument source} for one registration helper.

    `MapDecorationTypes` registers some entries through a thin helper that
    forwards to the full one, so the binding follows the chain until it reaches
    the record constructor instead of assuming the first helper builds the record.
    """
    if depth > 4:
        fail(f"{named}.{helper} never reaches {record}.<init>")
    components = record_components(bytecode, mappings, record, named)
    body = method_by_arity(bytecode, owner, helper, descriptor_arity(descriptor), named)
    where = f"{named}.{helper}"
    events = simulate(body, owner, where)
    init = next((event for event in events
                 if event[1][0] == record and event[1][1] == "<init>"), None)
    if init is not None:
        values = init[2]
        if len(values) != len(components):
            fail(f"{where} feeds {len(values)} values into {len(components)} "
                 f"{record} components")
        return {components[index]: value for index, value in enumerate(values)}
    forward = next((event for event in events
                    if event[1][0] == owner and event[1][1] != "<init>"), None)
    if forward is None:
        fail(f"{where} neither builds {record} nor forwards to a helper")
    inner = helper_binding(bytecode, mappings, owner, forward[1][1], forward[1][2],
                           record, named, depth + 1)
    binding = {}
    for component, source in inner.items():
        if source[0] != "param":
            binding[component] = source
            continue
        index = local_slot(source, where)
        if index >= len(forward[2]):
            fail(f"{where} has no argument {index} to forward")
        binding[component] = forward[2][index]
    return binding


# --- map decorations -------------------------------------------------------

def map_color_table(bytecode, mappings, obf):
    """{MapColor field: {component name: int}} from `MapColor.<clinit>`.

    A decoration registration does not pass a literal colour: it reads
    `MapColor.<constant>.<component>` off a static field, so the value only
    exists once the colour's own constructor call is read. Which integer is
    which comes from the constructor (`putfield` per parameter) and the mappings.
    """
    owner = obf["map_color"]
    named = CLASSES["map_color"]
    components = record_components(bytecode, mappings, owner, named)
    table = {}
    current = None
    for instruction in static_body(bytecode, owner, named):
        opcode, operand = instruction
        if opcode == "new" and class_ref(operand) == owner:
            current = []
            continue
        if current is None:
            continue
        if opcode == "putstatic":
            field = field_ref(operand, owner)
            if len(current) != len(components):
                fail(f"{named} constant {field} has {len(current)} values for "
                     f"{len(components)} components")
            table[field[1]] = {components[index]: current[index]
                               for index in range(len(current))}
            current = None
            continue
        value = pushed_value(instruction)
        if value is not None and value[0] == "int":
            current.append(value[1])
    if not table:
        fail(f"{named} static initializer yielded no constants")
    return table


def map_color_value(source, mappings, obf, table, where):
    """The int a decoration registration passes as its `mapColor`."""
    if source[0] == "int":
        return source
    if source[0] != "member":
        fail(f"{where}: map color {source} is neither a constant nor a MapColor field")
    base, component = source[1], source[2]
    if base[0] != "field" or base[1][0] != obf["map_color"]:
        fail(f"{where}: map color reads {base} rather than a MapColor constant")
    if component is None or component[0] != obf["map_color"]:
        fail(f"{where}: map color reads {component}, not a MapColor member")
    name = mappings.named_field(obf["map_color"], component[1])
    values = table.get(base[1][1])
    if values is None:
        fail(f"{where}: MapColor.{base[1][1]} is not a registered colour")
    if name not in values:
        fail(f"{where}: MapColor.{base[1][1]} has no {name} "
             f"(carries {sorted(values)})")
    return ("int", values[name])


def map_decorations(bytecode, mappings, obf):
    """Every `MapDecorationTypes` registration, in declaration order."""
    owner = obf["map_decoration_types"]
    record = obf["map_decoration_type"]
    named = CLASSES["map_decoration_types"]
    colors = map_color_table(bytecode, mappings, obf)
    rows = []
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        constant_name = mappings.try_named_field(owner, field[1])
        events = simulate(pending, owner, f"{named}.{constant_name or field[1]}")
        call = next((event for event in events
                     if event[1][0] == owner and event[1][1] != "<init>"), None)
        if call is None:
            fail(f"{named} registers {field[1]} without a helper")
        helper, descriptor, args = call[1][1], call[1][2], call[2]
        binding = helper_binding(bytecode, mappings, owner, helper, descriptor,
                                 record, named)
        values = {}
        for component, source in binding.items():
            if source[0] != "param":
                values[component] = source
                continue
            index = local_slot(source, f"{named}.{helper}")
            if index >= len(args):
                fail(f"{named}.{helper} has no argument {index}")
            values[component] = args[index]
        missing = {"assetId", "showOnItemFrame", "mapColor", "trackCount"} - set(values)
        if missing:
            fail(f"{named} {constant_name} misses {sorted(missing)}")
        if not args or args[0][0] != "string":
            fail(f"{named} {constant_name} has no registry id argument")
        sprite = values["assetId"][1]
        row = {
            "constant": constant_name,
            "id": "minecraft:" + args[0][1],
            "sprite": sprite,
            "show_on_item_frame": flag(values["showOnItemFrame"], constant_name),
            "map_color": integer(map_color_value(values["mapColor"], mappings, obf,
                                                 colors, constant_name), constant_name),
            "track_count": flag(values["trackCount"], constant_name),
        }
        if "explorationMapElement" in values:
            row["exploration_map_element"] = flag(values["explorationMapElement"],
                                                  constant_name)
        if not bytecode.jar.has(TEXTURES + "map/decorations/" + sprite + ".png"):
            fail(f"{named} {constant_name} names a missing sprite: {sprite}")
        rows.append(row)
    return rows


def flag(value, where):
    if value[0] != "int" or value[1] not in (0, 1):
        fail(f"{where}: {value} is not a boolean constant")
    return bool(value[1])


def integer(value, where):
    if value[0] != "int":
        fail(f"{where}: {value} is not an int constant")
    return value[1]


def decimal(value, where):
    if value[0] != "float":
        fail(f"{where}: {value} is not a float constant")
    return value[1]


# --- entity types ----------------------------------------------------------

def builder_defaults(bytecode, mappings, owner, named):
    """The builder's own initial values, by mapped field name.

    An entry that never calls `clientTrackingRange` keeps the number the builder
    starts with, so that number is a fact of the jar too, not of the caller.
    """
    constructor = next((signature for signature in bytecode.methods(owner)
                        if signature.endswith(")")
                        and signature.split("(")[0].split()[-1] == owner), None)
    if constructor is None:
        fail(f"{named} declares no constructor")
    defaults = {}
    pending = None
    for instruction in bytecode.methods(owner)[constructor]:
        value = pushed_value(instruction)
        if value is not None:
            pending = value
            continue
        if instruction[0] != "putfield":
            continue
        field = field_ref(instruction[1], owner)
        if field is not None and pending is not None:
            defaults[mappings.try_named_field(owner, field[1]) or field[1]] = pending[1]
        pending = None
    return defaults


def bootstrap_constructors(bytecode, klass, named):
    """{bootstrap index: obf class whose constructor the handle invokes}.

    `EntityType.<clinit>` passes each registration's entity factory as a method
    reference (`Allay::new`), which javac compiles to an `invokedynamic` whose
    bootstrap entry names `REF_newInvokeSpecial <class>."<init>"`. That handle is
    the only place the jar states which class an `EntityType` registers, so the
    class is read from it rather than inferred from a constructor's name.
    """
    table = {}
    inside = False
    current = None
    for line in bytecode.verbose(klass).splitlines():
        if line.startswith("BootstrapMethods:"):
            inside = True
            continue
        if not inside:
            continue
        if line and not line.startswith(" "):
            break
        head = re.match(r"^\s+(\d+): #", line)
        if head:
            current = int(head.group(1))
            continue
        handle = re.search(r'REF_newInvokeSpecial ([\w$]+)\.', line)
        if handle and current is not None and '"<init>"' in line:
            table[current] = handle.group(1)
    if not table:
        fail(f"{named} declares no constructor method references")
    return table


def factory_handle(body):
    """The bootstrap index of the entity factory method reference in one body."""
    for opcode, operand in body:
        if opcode != "invokedynamic":
            continue
        match = re.search(r"InvokeDynamic #(\d+):create:", operand)
        if match:
            return int(match.group(1))
    return None


def entity_types(bytecode, mappings, obf):
    """Every `EntityType` registration with the builder values that define it."""
    owner = obf["entity_type"]
    builder = obf["entity_type_builder"]
    named = CLASSES["entity_type"]
    defaults = builder_defaults(bytecode, mappings, builder,
                                CLASSES["entity_type_builder"])
    if "clientTrackingRange" not in defaults:
        fail(f"{CLASSES['entity_type_builder']} starts without a tracking range")
    factories = bootstrap_constructors(bytecode, owner, named)
    rows = []
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        where = f"{named}.{field[1]}"
        events = simulate(pending, owner, where)
        calls = {}
        unresolved = []
        for _, ref, args in events:
            if ref[0] != builder:
                continue
            member = mappings.try_overload_name(builder, ref[1], ref[2])
            if member is None:
                unresolved.append(ref[1] + ref[2])
                continue
            if member in calls:
                fail(f"{where} calls Builder.{member} twice")
            calls[member] = args
        if not calls:
            # EntityType.<clinit> also stores its logger; only an entry that went
            # through the builder is a registration.
            continue
        identifiers = strings_in(pending)
        if len(identifiers) != 1:
            fail(f"{where} has {len(identifiers)} string constants, expected one id")
        missing = [member for member in ("sized",)
                   if member not in calls]
        if not ({"of", "createNothing"} & set(calls)):
            missing.append("of/createNothing")
        if missing:
            fail(f"{where} is built without {missing}; read {sorted(calls)} "
                 f"and left {unresolved} unresolved")
        factory = "of" if "of" in calls else "createNothing"
        category = calls[factory][1] if factory == "of" else calls[factory][0]
        if category is None or category[0] != "field":
            fail(f"{where} does not name its MobCategory")
        tracking = (integer(calls["clientTrackingRange"][0], where)
                    if "clientTrackingRange" in calls
                    else defaults["clientTrackingRange"])
        handle = factory_handle(pending)
        if handle is None:
            # `EntityType.Builder.of(MobCategory)` hands over the factory that
            # returns null, so `player` registers no entity class of its own; the
            # attribute supplier names it instead. Any other shape is a
            # registration the reader does not model.
            if "createNothing" not in calls:
                fail(f"{where} registers no entity factory method reference and "
                     f"is not a createNothing registration")
            klass = None
        else:
            if handle not in factories:
                fail(f"{where} has no constructor method reference at "
                     f"bootstrap #{handle}")
            klass = mappings.named_class(factories[handle])
            if klass is None:
                fail(f"{where} registers {factories[handle]}, which the "
                     "mappings do not name")
        row = {
            "id": "minecraft:" + identifiers[0],
            "entity_class": klass,
            "width": decimal(calls["sized"][0], where),
            "height": decimal(calls["sized"][1], where),
            "category": mappings.named_field(obf["mob_category"], category[1][1]),
            "fire_immune": "fireImmune" in calls,
            "client_tracking_range": tracking,
            # `EntityType.updateInterval` is the client sync period in ticks; an
            # entry that never calls `updateInterval` keeps the builder default,
            # which is a fact of the builder's own constructor.
            "update_interval": (integer(calls["updateInterval"][0], where)
                                if "updateInterval" in calls
                                else defaults["updateInterval"]),
        }
        if "eyeHeight" in calls:
            row["eye_height"] = decimal(calls["eyeHeight"][0], where)
        rows.append(row)
    return rows


# --- entity behaviour facts ------------------------------------------------

def class_header(bytecode, klass, named):
    """The javap declaration line of `klass`, with every generic block removed."""
    header = None
    for line in bytecode.text(klass).splitlines():
        pattern = r"\b(?:class|interface|enum|record) " + re.escape(klass) + r"\b"
        if re.search(pattern, line):
            header = line
            break
    if header is None:
        fail(f"javap printed no class header for {named} ({klass})")
    for _ in range(4):
        header = re.sub(r"<[^<>]*>", "", header)
    return header


def class_interfaces(bytecode, klass, named):
    """The obf interfaces `klass` itself implements, in declaration order."""
    header = class_header(bytecode, klass, named)
    match = re.search(r" implements ([\w$., ]+?)\s*\{?\s*$", header)
    if match is None:
        return []
    return [entry.strip() for entry in match.group(1).split(",") if entry.strip()]


def entity_registration_ids(bytecode, mappings, obf):
    """{`EntityType` static field: registry id} for every registration.

    `entity_types` reports the builder facts; this is the field each id was
    stored in, which is how `DefaultAttributes.<clinit>` names the same type.
    """
    owner = obf["entity_type"]
    builder = obf["entity_type_builder"]
    named = CLASSES["entity_type"]
    identifiers = {}
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        events = simulate(pending, owner, f"{named}.{field[1]}")
        if not any(ref[0] == builder for _, ref, _ in events):
            continue
        names = strings_in(pending)
        if len(names) != 1:
            fail(f"{named}.{field[1]} has {len(names)} string constants, expected one id")
        identifiers[field[1]] = names[0]
    return identifiers


def default_attributes(bytecode, mappings, obf):
    """{`EntityType` field: (entity class, its `createAttributes` obf name)}.

    `DefaultAttributes.<clinit>` builds one `ImmutableMap` entry per living type
    as `getstatic EntityType.X; invokestatic <class>.createAttributes();
    invokevirtual AttributeSupplier$Builder.build();
    invokevirtual ImmutableMap$Builder.put(System,Object)`. The `invokestatic`
    names the type's own class, so the entry is the id -> class link the
    behaviour tier follows; a type the map omits is not a `LivingEntity`.
    """
    owner = obf["default_attributes"]
    named = CLASSES["default_attributes"]
    entity_type = obf["entity_type"]
    builder = obf["attribute_supplier_builder"]
    entries = {}
    field = None
    klass = None
    member = None
    for opcode, operand in static_body(bytecode, owner, named):
        if opcode == "getstatic":
            reference = field_ref(operand, owner)
            if reference is not None and reference[0] == entity_type:
                field = reference[1]
        elif opcode == "invokestatic":
            reference = call_ref(operand, owner)
            if reference is not None and reference[2] == f"()L{builder};":
                klass, member = reference[0], reference[1]
        elif opcode == "invokevirtual" and "ImmutableMap$Builder.put" in operand:
            if field is not None and klass is not None:
                entries[field] = (klass, member)
            field = klass = member = None
    return entries


JAVAP_TYPES = {descriptor: named for named, descriptor in JAVA_PRIMITIVES.items()}


def signature_descriptor(signature):
    """The JVM descriptor a javap signature spells, or None when it is generic.

    javap prints the parameter list and the return type as separate words, so an
    overloaded member (`Mob.a(CompoundTag)` next to `Mob.a(EntityType, boolean)`)
    is only identified once both halves are turned back into a descriptor.
    """
    head = signature.partition("(")[0]
    words = head.split()
    if len(words) < 2:
        return None
    tokens = signature_tokens(signature)
    if any(token is None for token in tokens):
        return None
    returned = re.sub(r"<[^<>]*>", "", words[-2])
    if returned in JAVA_PRIMITIVES:
        tail = JAVA_PRIMITIVES[returned]
    elif returned.endswith("[]"):
        tail = "[L" + returned[:-2] + ";"
    elif len(returned) == 1 and returned.isupper():
        return None
    else:
        tail = "L" + returned + ";"
    return "(" + "".join(tokens) + ")" + tail


def signature_matches(descriptor, signature):
    """True when one javap method signature is exactly `descriptor`.

    javap prints a method's parameter list and its return type as two separate
    words, so a member that is overloaded on its parameter list (`Mob.h(double)`
    next to `Mob.h(LivingEntity)`) is only identified by checking both halves.
    """
    return_type = descriptor[descriptor.find(")") + 1:]
    named = JAVAP_TYPES.get(return_type)
    words = signature.partition("(")[0].split()
    if named is None or len(words) < 2 or words[-2] != named:
        return False
    return parameters_match(descriptor, signature)


def attribute_factory(signature, builder):
    """True for the javap signature of `static <builder> name()`."""
    head, _, params = signature.partition("(")
    words = head.split()
    return (len(words) >= 3 and "static" in words[:-1] and words[-2] == builder
            and "(" + params == "()")


def attribute_body(bytecode, klass, member, builder, named):
    """The `createAttributes` body `klass.member` links to, walking up the chain.

    javac names the owner of an inherited static call as the class the source
    expression spells (`AbstractChestedHorse.createAttributes()`), so the member
    is resolved the way the JVM links it rather than from the class alone.
    """
    owner = klass
    while owner is not None:
        for signature, body in bytecode.methods(owner).items():
            if (signature.split("(")[0].split()[-1] == member
                    and attribute_factory(signature, builder)):
                return owner, body
        owner = superclass(bytecode, owner, named)
    fail(f"{named}: {klass}.{member} resolves to no attribute factory")


def default_max_health(bytecode, mappings, obf):
    """`Attributes.MAX_HEALTH`'s own `RangedAttribute` default.

    It is the value a supplier has when no `createAttributes` in the chain adds
    the attribute, so the health resolver starts from it instead of a constant.
    """
    owner = obf["attributes"]
    named = CLASSES["attributes"]
    field = field_obf(mappings, owner, "MAX_HEALTH")
    body = static_body(bytecode, owner, named)
    for index, (opcode, operand) in enumerate(body):
        if opcode != "putstatic":
            continue
        reference = field_ref(operand, owner)
        if reference is None or reference[1] != field:
            continue
        for earlier in body[max(index - 8, 0):index]:
            if earlier[0] != "ldc2_w":
                continue
            match = re.search(r"// double (\S+)$", earlier[1])
            if match:
                return float(match.group(1).rstrip("d"))
        fail(f"{named}.{field} stores no double default")
    fail(f"{named} never stores {field}")


MAX_HEALTH_ADD = re.compile(r"\(L[^;]+;D\)L[^;]+;")


def max_health_by_class(bytecode, mappings, obf, factories):
    """{entity class: the `Attributes.MAX_HEALTH` its attribute chain leaves}.

    A `createAttributes` body either starts from a superclass factory
    (`invokestatic ...()LAttributeSupplier$Builder;`) or from the attribute's own
    default, then adds attributes in order; the last `MAX_HEALTH` write wins.
    """
    attributes = obf["attributes"]
    builder = obf["attribute_supplier_builder"]
    target = field_obf(mappings, attributes, "MAX_HEALTH")
    named = CLASSES["attributes"]
    default = default_max_health(bytecode, mappings, obf)
    cache = {}

    def value_of(klass, member, depth=0):
        key = (klass, member)
        if key in cache:
            return cache[key]
        if depth > 32:
            fail(f"{named}: the createAttributes chain is deeper than 32 classes "
                 f"at {klass}")
        owner, body = attribute_body(bytecode, klass, member, builder, named)
        value = default
        # One `add(Attributes.X, <double>)` chain: the attribute is pushed by a
        # `getstatic`, the value by the constant load right after it, and the
        # call consumes both. Only the call clears them, so an add keeps the pair
        # it pushed.
        field = None
        constant = None
        for opcode, operand in body:
            if opcode == "getstatic":
                reference = field_ref(operand, owner)
                field = (reference[1]
                         if reference is not None and reference[0] == attributes
                         else None)
                continue
            if opcode == "ldc2_w":
                match = re.search(r"// double (\S+)$", operand)
                constant = float(match.group(1).rstrip("d")) if match else None
                continue
            if opcode in DCONST:
                constant = DCONST[opcode]
                continue
            if opcode == "invokevirtual":
                reference = call_ref(operand, owner)
                if (reference is not None and MAX_HEALTH_ADD.fullmatch(reference[2])
                        and field == target):
                    if constant is None:
                        fail(f"{owner} adds MAX_HEALTH without a double constant")
                    value = constant
            elif opcode == "invokestatic":
                reference = call_ref(operand, owner)
                if reference is not None and reference[2] == f"()L{builder};":
                    value = value_of(reference[0], reference[1], depth + 1)
            field = None
            constant = None
        cache[key] = value
        return value

    return {(klass, member): value_of(klass, member) for klass, member in factories}


def entity_behaviour(bytecode, mappings, obf, rows):
    """Append the per-type `Mob` and attribute facts to the `entity_types` rows.

    Every value comes from the class the registration names, never from a list of
    type names: `should_despawn_in_peaceful` and `remove_when_far_away` are the
    bodies the class resolves to for the `Mob` members `checkDespawn` dispatches,
    `max_health` is the attribute supplier `DefaultAttributes` registers for the
    type, and `can_pick_up_loot` is a `setCanPickUpLoot` call site.
    """
    by_name = {named: klass for klass, named in mappings.classes.items()}
    identifiers = entity_registration_ids(bytecode, mappings, obf)
    field_of = {identifier: field for field, identifier in identifiers.items()}
    attributes = default_attributes(bytecode, mappings, obf)
    health = max_health_by_class(bytecode, mappings, obf,
                                sorted(set(attributes.values())))
    mob = obf["mob"]
    monster = obf["monster"]
    enemy = obf["enemy"]
    chains = {}

    def chain(klass):
        if klass not in chains:
            out = []
            current = klass
            while current is not None:
                out.append(current)
                current = superclass(bytecode, current,
                                     mappings.named_class(current) or current)
            chains[klass] = out
        return chains[klass]

    def resolved(klass, member, descriptor):
        """(declaring class, body) for the nearest declaration of one member."""
        for owner in chain(klass):
            for signature, body in bytecode.methods(owner).items():
                if (signature.partition("(")[0].split()[-1] == member
                        and signature_matches(descriptor, signature)):
                    return owner, body
        fail(f"{klass} resolves no {member}{descriptor}")

    def self_calls(owner, body):
        """The official names of every invocation one predicate body makes.

        javap omits the owner of a call that resolves against the class being
        disassembled, which includes one a superclass declares, so the name is
        looked up along the whole superclass chain before it is reported as
        unresolved.
        """
        names = []
        for opcode, operand in body:
            if not opcode.startswith("invoke"):
                continue
            reference = call_ref(operand, owner)
            if reference is None:
                continue
            name = next((found for found in (
                mappings.try_overload_name(candidate, reference[1], reference[2])
                for candidate in chain(owner)) if found is not None), None)
            if name is None:
                name = f"unresolved {reference[1]}{reference[2]}"
            if name not in names:
                names.append(name)
        return names

    def constants_in(body):
        """The double constants a predicate body compares against."""
        values = []
        for opcode, operand in body:
            if opcode == "ldc2_w":
                match = re.search(r"// double (\S+)$", operand)
                if match:
                    values.append(float(match.group(1).rstrip("d")))
            elif opcode in DCONST and DCONST[opcode] != 1.0:
                values.append(DCONST[opcode])
        return values

    members = {}
    for role, name, descriptor in MOB_PREDICATES:
        members[role] = mappings.descriptor_obf(mob, name, descriptor)
    pick_up = mappings.descriptor_obf(mob, *PICK_UP_LOOT_MEMBER)
    reads_pick_up = mappings.descriptor_obf(mob, "canPickUpLoot", "()Z")

    # `fromBucket`: the member name the working `requiresCustomPersistence`
    # override calls is only resolvable through the class that declares it, and
    # `Bucketable` is an interface that does not carry it in the mappings.
    bucket = set()
    for klass in sorted({klass for klass, _ in attributes.values()}):
        for owner in chain(klass):
            for obfs in (mappings.declared_methods(owner).get("fromBucket") or ()):
                bucket.add((owner, obfs))

    # A loot-pickup site only counts when the class arms the flag as it is
    # constructed or finalised; `readAdditionalSaveData` also calls the setter,
    # but it restores a saved flag and cannot make a type loot-capable.
    closures = set()
    for klass in sorted({klass for klass, _ in attributes.values()}):
        closures.update(chain(klass))
    sites = {}
    for klass in sorted(closures):
        for signature, body in bytecode.methods(klass).items():
            name = signature.split("(")[0].split()[-1]
            descriptor = signature_descriptor(signature)
            if name == klass:
                official = {"<init>"}
            elif descriptor is None:
                continue
            else:
                official = mappings.descriptor_names(klass, name, descriptor)
            # A constant `true` counts wherever the class writes it: `Pillager`
            # arms the flag in `readAdditionalSaveData` as well as a constructor.
            # A computed argument only counts from the constructor or the spawn
            # finaliser, because `Mob.readAdditionalSaveData` recomputes the flag
            # from the saved compound tag and cannot make a type loot-capable.
            spawn_site = bool(official & set(PICK_UP_LOOT_METHODS))
            for index, (opcode, operand) in enumerate(body):
                if opcode != "invokevirtual":
                    continue
                reference = call_ref(operand, klass)
                if reference is None or reference[2] != "(Z)V":
                    continue
                if reference[1] != pick_up or reference[0] not in (mob, klass):
                    continue
                if index == 0:
                    fail(f"{klass}.{signature} sets the loot flag with no operand")
                previous = body[index - 1]
                if previous[0] == "iconst_1":
                    arm = "always"
                elif not spawn_site:
                    continue
                elif (previous[0].startswith("invoke")
                      and (call_ref(previous[1], klass) or ("", "", ""))[1]
                      == reads_pick_up):
                    arm = "self_copy"
                else:
                    arm = "spawn_roll"
                sites.setdefault(klass, {}).setdefault(
                    arm, sorted(official)[0] if official else name)

    living = by_name["net.minecraft.world.entity.LivingEntity"]
    class_of = {}
    for row in rows:
        field = field_of.get(row["id"].removeprefix("minecraft:"))
        if field is None:
            fail(f"{row['id']} has no EntityType static field")
        supplier = attributes.get(field)
        klass = by_name.get(row["entity_class"]) if row["entity_class"] else None
        if klass is None and supplier is not None:
            # A `createNothing` registration (`player`) names no entity class, so
            # the attribute supplier is the class evidence the jar carries.
            klass = supplier[0]
            row["entity_class"] = mappings.named_class(klass)
            row["entity_class_source"] = "default_attributes"
        class_of[row["id"]] = (klass, supplier)

    def not_a_mob(row):
        """The facts of a type `Mob.checkDespawn` never examines."""
        row["should_despawn_in_peaceful"] = False
        row["remove_when_far_away"] = None
        row["requires_custom_persistence"] = []
        row["persists_from_bucket"] = False
        row["can_pick_up_loot"] = False
        row["can_pick_up_loot_site"] = "never"

    for row in rows:
        klass, supplier = class_of[row["id"]]
        if klass is None:
            fail(f"{row['id']} registers no entity class and no attribute "
                 "supplier, so nothing in the jar names its behaviour")
        hierarchy = chain(klass)
        interfaces = set()
        for owner in hierarchy:
            interfaces.update(class_interfaces(bytecode, owner,
                                               mappings.named_class(owner) or owner))
        row["is_monster_subclass"] = monster in hierarchy
        row["implements_enemy"] = enemy in interfaces
        if (supplier is not None) != (living in hierarchy):
            fail(f"{row['id']} disagrees with DefaultAttributes about whether it "
                 "is a LivingEntity")
        row["max_health"] = health[supplier] if supplier is not None else None
        if mob not in hierarchy:
            # `Mob.checkDespawn` never examines a type that is not a `Mob` (an
            # arrow, a boat, `armor_stand`, `player`), so none of its predicates
            # own anything here and reporting `always`/`never` would invent a
            # policy vanilla never asks.
            not_a_mob(row)
            continue
        owner, body = resolved(klass, members["should_despawn_in_peaceful"], "()Z")
        shapes = [opcode for opcode, _ in body]
        if shapes == ["iconst_0", "ireturn"]:
            row["should_despawn_in_peaceful"] = False
        elif shapes == ["iconst_1", "ireturn"]:
            row["should_despawn_in_peaceful"] = True
        else:
            # `Slime` answers `getSize() > 0`, so the type-level fact is a shape
            # rather than a constant: the artifact records that the answer is
            # state dependent and the evidence it depends on, never a guess.
            row["should_despawn_in_peaceful"] = None
            row["should_despawn_in_peaceful_owner"] = mappings.named_class(owner)
            row["should_despawn_in_peaceful_predicates"] = self_calls(owner, body)
        owner, body = resolved(klass, members["remove_when_far_away"], "(D)Z")
        shapes = [opcode for opcode, _ in body]
        if shapes == ["iconst_1", "ireturn"]:
            row["remove_when_far_away"] = "always"
        elif shapes == ["iconst_0", "ireturn"]:
            row["remove_when_far_away"] = "never"
        else:
            row["remove_when_far_away"] = "conditional"
            row["remove_when_far_away_owner"] = mappings.named_class(owner)
            row["remove_when_far_away_predicates"] = self_calls(owner, body)
            row["remove_when_far_away_constants"] = constants_in(body)
        owner, body = resolved(klass, members["requires_custom_persistence"], "()Z")
        calls = self_calls(owner, body)
        row["requires_custom_persistence"] = calls
        row["persists_from_bucket"] = any(
            (call_ref(operand, owner) or ("", ""))[0:2] in bucket
            for opcode, operand in body if opcode.startswith("invoke"))
        arms = {}
        for parent in hierarchy:
            for arm, method in sites.get(parent, {}).items():
                arms.setdefault(arm, (parent, method))
        site = next((arm for arm in PICK_UP_LOOT_POLICIES if arm in arms), "never")
        row["can_pick_up_loot_site"] = site
        row["can_pick_up_loot"] = site in ("always", "spawn_roll")
        if site != "never":
            source, method = arms[site]
            row["can_pick_up_loot_owner"] = mappings.named_class(source)
            row["can_pick_up_loot_method"] = method
    return rows


# --- static stores and registry ids -----------------------------------------

STORE_FIELD = re.compile(r"// Field (?:[\w$]+\.)?([\w$]+):(\S+)$")
STATIC_FIELD = re.compile(r"// Field (?:([\w$]+)\.)?([\w$]+):(\S+)$")


def static_field(operand, current):
    """`// Field akh.e:Lakq;` -> ('akh', 'e', 'Lakq;')."""
    match = STATIC_FIELD.search(operand)
    if match is None:
        return None
    return (match.group(1) or current, match.group(2), match.group(3))


def store_groups(body, current):
    """[(field, declared type, instructions since the previous store)]."""
    groups = []
    pending = []
    for instruction in body:
        if instruction[0] != "putstatic":
            pending.append(instruction)
            continue
        field = field_ref(instruction[1], current)
        match = STORE_FIELD.search(instruction[1])
        groups.append((field, match.group(2) if match else None, pending))
        pending = []
    return groups


def key_path(bytecode, mappings, reference):
    """The string a `ResourceKey` constant was built from.

    `Registries`-style classes keep their keys as `createKey("pumpkin")` stores,
    so a field reference to one resolves to the registry path the class itself
    pushes, which is exactly the id every consumer keys off.
    """
    owner, field = reference
    named = mappings.named_class(owner) or owner
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        fail(f"{named} has no static initializer to key {field}")
    for stored, _, pending in store_groups(body, owner):
        if stored is None or stored[1] != field:
            continue
        identifiers = strings_in(pending)
        if len(identifiers) > 1:
            fail(f"{named}.{field} is built from {len(identifiers)} strings: "
                 f"{identifiers}")
        if identifiers:
            return identifiers[0]
        nested = [field_ref(operand, owner) for opcode, operand in pending
                  if opcode == "getstatic"]
        nested = [item for item in nested if item is not None and item[0] != owner]
        if len(nested) == 1:
            return key_path(bytecode, mappings, nested[0])
        fail(f"{named}.{field} is neither a key literal nor an alias")
    fail(f"{named} does not store {field}")


def registry_stores(bytecode, owner, named, value_class):
    """{field: [instructions since the previous store]} for `value_class` stores."""
    body = static_body(bytecode, owner, named)
    return {field[1]: pending
            for field, declared, pending in store_groups(body, owner)
            if field is not None and declared == "L" + value_class + ";"}


def registry_resolver(bytecode, mappings, obf):
    """`(Items|Blocks, field)` -> registry id, resolved on demand and memoised.

    The item and block tables are what the creative tab list depends on, not
    sections of their own, so only the fields a tab names are resolved: an entry
    vanilla never lists would otherwise be able to fail the run for an id
    nothing reads.

    A block item carries no id of its own: vanilla names it after the block it
    wraps (`registerBlock`), so the first block the store reads supplies it. Any
    other item passes its id string to `registerItem`. A block that vanilla
    keeps as a reference-class key resolves through that class's key literal.
    """
    items = registry_stores(bytecode, obf["items"], CLASSES["items"], obf["item"])
    blocks = registry_stores(bytecode, obf["blocks"], CLASSES["blocks"], obf["block"])
    table = {}

    def block_id(field):
        pending = blocks.get(field)
        if pending is None:
            fail(f"{CLASSES['blocks']} declares no block {field}")
        identifiers = strings_in(pending)
        if len(identifiers) == 1:
            return identifiers[0]
        if len(identifiers) > 1:
            fail(f"{CLASSES['blocks']}.{field} is built from {len(identifiers)} strings")
        # A reference-class block stores its own `ResourceKey` first, then any
        # further keys the block type itself takes (a double plant names its two
        # halves), so only the key-typed reads are candidates and the first one
        # is the entry's own.
        keys = [static_field(operand, obf["blocks"]) for opcode, operand in pending
                if opcode == "getstatic"]
        keys = [key for key in keys
                if key is not None and key[2] == "L" + obf["resource_key"] + ";"]
        if not keys:
            fail(f"{CLASSES['blocks']}.{field} is neither a key literal nor a keyed "
                 "reference")
        return key_path(bytecode, mappings, (keys[0][0], keys[0][1]))

    def item_id(field):
        pending = items.get(field)
        if pending is None:
            fail(f"{CLASSES['items']} declares no item {field}")
        identifiers = strings_in(pending)
        if len(identifiers) > 1:
            fail(f"{CLASSES['items']}.{field} is built from {len(identifiers)} strings")
        if identifiers:
            return identifiers[0]
        wrapped = [field_ref(operand, obf["items"]) for opcode, operand in pending
                   if opcode == "getstatic"]
        wrapped = [item for item in wrapped
                   if item is not None and item[0] == obf["blocks"]]
        if not wrapped:
            fail(f"{CLASSES['items']}.{field} is neither an id literal nor a block item")
        return block_id(wrapped[0][1])

    def resolve(owner, field):
        key = (owner, field)
        if key not in table:
            if owner == obf["items"]:
                table[key] = item_id(field)
            elif owner == obf["blocks"]:
                table[key] = block_id(field)
            else:
                fail(f"{mappings.named_class(owner) or owner}.{field} names no item")
        return table[key]

    return resolve


# --- entity renderers: shadow radii and default textures --------------------

def bootstrap_handles(text):
    """{bootstrap index: (owner, member)} from `javap -v`'s BootstrapMethods.

    `vanilla_graphics_facts.bootstrap_lambdas` keeps only `REF_invokeStatic`
    members, which is enough for a colour lambda. An entity renderer provider is
    a *constructor* reference (`REF_newInvokeSpecial`), so its owner is the
    renderer class and the owner has to be part of the answer.
    """
    handles = {}
    inside = False
    index = None
    for line in text.splitlines():
        if line.startswith("BootstrapMethods:"):
            inside = True
            continue
        if not inside:
            continue
        if line and not line.startswith(" "):
            break
        head = re.match(r"^  (\d+): ", line)
        if head:
            index = int(head.group(1))
            continue
        handle = re.match(r'\s+#\d+ REF_\w+ ([\w$/]+)\.("?[\w$<>]+?"?):'
                          r'(\([^)]*\)\S+)?$', line)
        if handle and index is not None and index not in handles:
            handles[index] = (handle.group(1), handle.group(2).strip('"'),
                              handle.group(3) or "")
    if not handles:
        fail("javap printed no bootstrap method table")
    return handles


def parameters_of(descriptor):
    """`(Lgkj$a;Lfyi;)V` -> `(Lgkj$a;Lfyi;)`."""
    end = descriptor.find(")")
    return descriptor[:end + 1] if end > 0 else descriptor


def descriptor_tokens(descriptor):
    """`(Lgkj$a;F)V` -> `['Lgkj$a;', 'F']`."""
    body = parameters_of(descriptor)[1:-1]
    tokens = []
    index = 0
    while index < len(body):
        start = index
        while body[index] == "[":
            index += 1
        if body[index] == "L":
            index = body.find(";", index) + 1
        else:
            index += 1
        tokens.append(body[start:index])
    return tokens


def signature_tokens(signature):
    """`public glp(gkj$a, M, float)` -> `['Lgkj$a;', None, 'F']`.

    javap prints a class type parameter as the bare letter, so it stays a
    wildcard: the lambda handle's descriptor carries the erasure, and only the
    erasure can match.
    """
    _, _, params = signature.partition("(")
    params = params.rsplit(")", 1)[0]
    parts = [part.strip() for part in params.split(",")] if params.strip() else []
    tokens = []
    for part in parts:
        name = part.split("<")[0].strip()
        if len(name) == 1 and name.isupper():
            tokens.append(None)
        elif name.endswith("[]"):
            tokens.append("[L" + name[:-2] + ";")
        elif name in JAVA_PRIMITIVES:
            tokens.append(JAVA_PRIMITIVES[name])
        else:
            tokens.append("L" + name + ";")
    return tokens


def parameters_match(descriptor, signature):
    """True when one javap signature can be the constructor `descriptor` names."""
    expected = descriptor_tokens(descriptor)
    found = signature_tokens(signature)
    if len(expected) != len(found):
        return False
    return all(want is None or want == have for want, have in zip(found, expected))


def superclass(bytecode, klass, named):
    """The obf superclass the class header names, or None when there is none.

    javap prints generics inline (`class gjf extends glp<cgk, fug>`), and a type
    parameter can carry its own `extends` bound, so the generic blocks are
    removed before the header is read.
    """
    header = class_header(bytecode, klass, named)
    match = re.search(r" extends ([\w$]+)", header)
    return match.group(1) if match else None


def constructor(bytecode, klass, named, descriptor=None):
    """The constructor body of a renderer class in a provider chain.

    A renderer with several constructors (the skeleton and horse renderers take
    their textures as arguments) is narrowed to the one the provider's lambda
    handle names, so the chain starts at the constructor vanilla actually calls.
    """
    bodies = [(signature, body) for signature, body in bytecode.methods(klass).items()
              if signature.split("(")[0].split()[-1] == klass]
    if descriptor:
        narrowed = [(signature, body) for signature, body in bodies
                    if parameters_match(descriptor, signature)]
        if not narrowed:
            fail(f"{named} ({klass}) has no constructor taking "
                 f"{parameters_of(descriptor)}")
        bodies = narrowed
    if len(bodies) != 1:
        fail(f"{named} ({klass}) declares {len(bodies)} constructors: "
             f"{[signature for signature, _ in bodies]}")
    return bodies[0][1]


def field_obf(mappings, owner, named):
    """The obf field `owner` declares under one official name."""
    found = sorted(obf for obf in mappings.fields.get(owner, {})
                   if mappings.try_named_field(owner, obf) == named)
    if len(found) != 1:
        fail(f"mapping has no unique {named} on {owner}: {found}")
    return found[0]


ARITHMETIC = {"fmul": lambda a, b: a * b, "fdiv": lambda a, b: a / b,
              "fadd": lambda a, b: a + b, "fsub": lambda a, b: a - b}


def same_field(reference, owner, wanted):
    """True when a javap field operand names the field `wanted`.

    javap omits the owner when the reference resolves against the class being
    disassembled, which includes a field the superclass declares: the
    `EntityRenderer.shadowRadius` store in `LivingEntityRenderer.<init>` prints
    as `// Field e:F`, with no owner at all. So an omitted owner matches by name,
    and an explicit owner has to be the class that declares it.
    """
    if reference is None:
        return False
    if reference == wanted:
        return True
    return reference[0] == owner and reference[1] == wanted[1]


def constructor_events(body, owner, where, shadow, opacity_field=None):
    """([(kind, payload)], branches) for one constructor's super call and stores.

    The values the machine keeps are symbolic so a radius can be followed up the
    chain: a `fload_3` is the third parameter, `getfield shadowRadius` is the
    value the superclass already stored, and `fmul` is a product of the two.
    Anything outside that grammar fails closed, because a silently skipped
    instruction would hand the artifact a number the jar never computed.

    A conditional is a no-op here: a renderer constructor uses one to choose a
    model layer, and the values it leaves behind sit below the arguments the
    next call consumes. The caller still refuses a class that hides a
    `shadowRadius` or `shadowStrength` store behind one, so a branching shadow
    cannot slip through.
    """
    stack = []
    events = []
    branches = 0
    for instruction in body:
        opcode, operand = instruction
        if opcode in RETURN_OPCODES:
            break
        if opcode in BRANCH_OPCODES:
            branches += 1
            continue
        value = pushed_value(instruction)
        if value is not None:
            stack.append(("float", value[1]) if value[0] == "float" else ("other",))
            continue
        base = opcode.split("_")[0]
        if base in LOAD_KINDS:
            index = int(opcode.rsplit("_", 1)[1]) if "_" in opcode else int(operand)
            stack.append(("this",) if base == "aload" and index == 0 else ("param", index))
            continue
        if opcode in ("dup", "pop", "checkcast") or base in STORE_KINDS:
            if opcode == "dup":
                if not stack:
                    fail(f"{where}: dup on an empty stack")
                stack.append(stack[-1])
            continue
        if opcode == "new":
            stack.append(("other",))
            continue
        if opcode in ("getstatic", "invokedynamic"):
            stack.append(("other",))
            continue
        if opcode in ("anewarray", "newarray"):
            take(stack, 1, where)
            stack.append(("other",))
            continue
        if opcode in ARRAY_STORES:
            take(stack, 3, where)
            continue
        if opcode == "getfield":
            reference = field_ref(operand, owner)
            if not stack:
                fail(f"{where}: getfield {operand} on an empty stack")
            stack.pop()
            if same_field(reference, owner, shadow):
                stack.append(("shadow",))
            elif opacity_field is not None and same_field(reference, owner, opacity_field):
                stack.append(("opacity",))
            else:
                stack.append(("other",))
            continue
        if opcode in ARITHMETIC:
            if len(stack) < 2:
                fail(f"{where}: {opcode} on a stack of {len(stack)}")
            right = stack.pop()
            left = stack.pop()
            stack.append(("arith", opcode, left, right))
            continue
        if opcode == "putfield":
            reference = field_ref(operand, owner)
            if len(stack) < 2:
                fail(f"{where}: putfield {operand} on a stack of {len(stack)}")
            stored = stack.pop()
            stack.pop()
            if same_field(reference, owner, shadow):
                events.append(("store", stored))
            elif opacity_field is not None and same_field(reference, owner, opacity_field):
                events.append(("store_opacity", stored))
            continue
        if opcode.startswith("invoke"):
            ref = call_ref(operand, owner)
            if ref is None:
                fail(f"{where}: unmodelled {opcode} {operand}")
            arguments = take(stack, descriptor_arity(ref[2]), where)
            if opcode != "invokestatic":
                if not stack:
                    fail(f"{where}: {opcode} {ref[1]} without a receiver")
                stack.pop()
            if opcode == "invokespecial" and ref[1] == "<init>":
                events.append(("call", ref[0], arguments, ref[2]))
                continue
            stack.append(("other",))
            continue
        fail(f"{where}: unmodelled instruction {opcode} {operand}".strip())
    return events, branches


def float_of(expression, bound, running, running_opacity=None):
    """The float a symbolic value stands for, or None when it is not a constant.

    `bound` holds the floats each constructor's parameters are known to receive,
    keyed by JVM local slot (an instance method's first argument is slot 1).
    """
    kind = expression[0]
    if kind == "float":
        return expression[1]
    if kind == "shadow":
        return running
    if kind == "opacity":
        return running_opacity
    if kind == "param":
        return bound.get(expression[1])
    if kind == "arith":
        left = float_of(expression[2], bound, running, running_opacity)
        right = float_of(expression[3], bound, running, running_opacity)
        if left is None or right is None:
            return None
        return ARITHMETIC[expression[1]](left, right)
    return None


def resolve_value(expression, bound, running, where, running_opacity=None, label="shadowRadius"):
    """The float a shadow store's value stands for, or a fail-closed error."""
    value = float_of(expression, bound, running, running_opacity)
    if value is None:
        if expression == ("shadow",) and running is None:
            fail(f"{where} reads {label} before any constructor stores it")
        if expression == ("opacity",) and running_opacity is None:
            fail(f"{where} reads {label} before any constructor stores it")
        fail(f"{where} shadows {label} from {expression}, which the provider does not "
             "fix to a constant")
    return value


def shadow_radius(bytecode, mappings, renderer, descriptor, obf, where, seed=()):
    """(radius, origin, opacity) for one renderer, following its constructor chain.

    The radius/opacity are not always field stores on the leaf renderer: vanilla
    passes radius to `LivingEntityRenderer.<init>`, which stores it in
    `EntityRenderer`, and `EntityRenderer.<init>` initializes `shadowStrength`
    to `1.0f` (`ItemEntityRenderer`/`ExperienceOrbRenderer` override to `0.75f`).
    """
    shadow = (obf["entity_renderer"],
              field_obf(mappings, obf["entity_renderer"], "shadowRadius"))
    opacity_field = (obf["entity_renderer"],
                     field_obf(mappings, obf["entity_renderer"], "shadowStrength"))
    frames = []
    klass = renderer
    call = descriptor
    known = {}
    for position, expression in enumerate(seed):
        value = float_of(expression, {}, None)
        if value is not None:
            known[position + 1] = value
    steps = 0
    while klass is not None:
        steps += 1
        if steps > 8:
            fail(f"{where} does not reach a root constructor")
        named = mappings.named_class(klass) or klass
        parent = superclass(bytecode, klass, named)
        if parent == "java/lang/Object":
            parent = None
        body = constructor(bytecode, klass, named, call)
        events, branches = constructor_events(
            body, klass, f"{named}.<init>", shadow, opacity_field
        )
        if branches and any(event[0] in ("store", "store_opacity") for event in events):
            fail(f"{named}.<init> stores shadowRadius/shadowStrength behind {branches} branch(es)")
        # `this(...)` picks another constructor of the same class; the radius
        # lives in the one it delegates to, not in the thin one.
        delegation = next((event for event in events
                           if event[0] == "call" and event[1] == klass), None)
        if delegation is not None:
            call = delegation[3]
            known = {position + 1: value
                     for position, expression in enumerate(delegation[2])
                     for value in [float_of(expression, known, None)]
                     if value is not None}
            continue
        super_call = next((event for event in events
                           if event[0] == "call" and event[1] == parent), None)
        frames.append((klass, events, parent, super_call))
        call = super_call[3] if super_call is not None else ""
        klass = parent
    if not frames:
        fail(f"{where} has no constructor chain")
    bindings = [known]
    for index in range(len(frames) - 1):
        super_call = frames[index][3]
        if super_call is None:
            bindings.append({})
            continue
        bound = {}
        for position, expression in enumerate(super_call[2]):
            value = float_of(expression, bindings[index], None)
            if value is not None:
                bound[position + 1] = value
        bindings.append(bound)
    radius = None
    opacity = None
    origin = "default"
    for index in range(len(frames) - 1, -1, -1):
        klass, events = frames[index][0], frames[index][1]
        named = mappings.named_class(klass) or klass
        for event in events:
            bound = bindings[index] if index < len(bindings) else {}
            if event[0] == "store":
                radius = resolve_value(event[1], bound, radius, f"{named}.<init>", opacity, "shadowRadius")
                origin = named.rsplit(".", 1)[-1]
            elif event[0] == "store_opacity":
                opacity = resolve_value(event[1], bound, radius, f"{named}.<init>", opacity, "shadowStrength")
    # A scaled radius (`0.8f * 0.7f`) is a float product, so the double product
    # carries digits the JVM never had: rounded to six places it is the number
    # vanilla stores, and every unscaled radius passes through unchanged.
    return (
        round(0.0 if radius is None else radius, 6),
        origin,
        round(1.0 if opacity is None else opacity, 6),
    )


def renderer_providers(bytecode, mappings, obf):
    """{EntityType field: renderer class} from `EntityRenderers.<clinit>`.

    Every provider is a lambda whose implementation is either the renderer's
    constructor or a synthetic factory the compiler emitted for a renderer that
    needs more than the context; the factory's body is read for the class it
    returns. Vanilla keeps the player renderers in a second map keyed by skin
    model, so a type with no entry in the first map is looked up there.
    """
    owner = obf["entity_renderers"]
    named = CLASSES["entity_renderers"]
    handles = bootstrap_handles(bytecode.verbose(owner))
    entity = obf["entity_type"]
    providers = {}
    player = []
    pending = None
    for opcode, operand in static_body(bytecode, owner, named):
        if opcode == "getstatic":
            reference = field_ref(operand, owner)
            matches = reference is not None and reference[0] == entity
            pending = reference[1] if matches else None
            continue
        if opcode != "invokedynamic":
            continue
        match = re.search(r"InvokeDynamic #(\d+)", operand)
        if match is None:
            fail(f"{named} has an indy without a bootstrap index: {operand}")
        handle = handles.get(int(match.group(1)))
        if handle is None:
            fail(f"{named} bootstrap #{match.group(1)} has no method handle")
        renderer = provider_renderer(bytecode, mappings, handle, owner, named)
        if pending is None:
            player.append(renderer)
        else:
            if pending in providers:
                fail(f"{named} registers {pending} twice")
            providers[pending] = renderer
        pending = None
    if not providers:
        fail(f"{named} registers no entity renderer")
    return providers, player


def provider_renderer(bytecode, mappings, handle, owner, named):
    """(renderer class, constructor descriptor, arguments) for one provider lambda."""
    holder, member, descriptor = handle
    if member == "<init>":
        return holder, descriptor, []
    if holder != owner:
        fail(f"{named} provider points at {holder}.{member}, not at a renderer")
    bodies = [(signature, body) for signature, body in bytecode.methods(owner).items()
              if signature.split("(")[0].split()[-1] == member]
    if len(bodies) != 1:
        fail(f"{named}.{member} is not a single factory: "
             f"{[signature for signature, _ in bodies]}")
    where = f"{named}.{member}"
    built = returned_construction(bodies[0][1], owner, where)
    if built is None:
        fail(f"{where} returns no constructed renderer")
    return built


def returned_construction(body, owner, where):
    """(class, constructor descriptor, arguments) of the instance one factory returns.

    A factory that nests renderers (`new WitherRenderer(ctx, new SkullRenderer(..))`
    for the wither's two heads) pushes several `new` markers, so the answer is
    the marker left on the stack at `areturn`, not the last `new` printed; the
    descriptor comes from the `<init>` call that initialised that class, and the
    arguments are what that constructor is handed, which is where a renderer with
    a radius parameter (`GiantMobRenderer`) gets its number.
    """
    stack = []
    initialized = {}
    for instruction in body:
        opcode, operand = instruction
        if opcode == "areturn":
            top = stack[-1] if stack else None
            if top is None or top[0] != "new":
                return None
            descriptor, arguments = initialized.get(top[1], ("", []))
            return top[1], descriptor, arguments
        value = pushed_value(instruction)
        if value is not None:
            stack.append(("float", value[1]) if value[0] == "float" else ("value",))
            continue
        base = opcode.split("_")[0]
        if base in LOAD_KINDS:
            stack.append(("value",))
            continue
        if opcode == "new":
            stack.append(("new", class_ref(operand)))
            continue
        if opcode == "dup":
            if not stack:
                fail(f"{where}: dup on an empty stack")
            stack.append(stack[-1])
            continue
        if opcode in ("pop", "checkcast") or base in STORE_KINDS:
            continue
        if opcode == "getstatic":
            stack.append(("value",))
            continue
        if opcode.startswith("invoke"):
            ref = call_ref(operand, owner)
            if ref is None:
                fail(f"{where}: unmodelled {opcode} {operand}")
            arguments = take(stack, descriptor_arity(ref[2]), where)
            if opcode == "invokestatic":
                stack.append(("value",))
                continue
            if not stack:
                fail(f"{where}: {opcode} {ref[1]} without a receiver")
            receiver = stack.pop()
            # A constructor consumes the `dup` copy `new` pushed and leaves the
            # surviving copy standing for the initialised object.
            if opcode == "invokespecial" and ref[1] == "<init>":
                if receiver[0] == "new":
                    initialized[receiver[1]] = (ref[2], arguments)
                continue
            stack.append(("value",))
            continue
        fail(f"{where}: unmodelled instruction {opcode} {operand}".strip())
    return None


def entity_registry(bytecode, mappings, obf):
    """{EntityType field: registry id} in `EntityType.<clinit>` order."""
    owner = obf["entity_type"]
    named = CLASSES["entity_type"]
    builder = obf["entity_type_builder"]
    order = []
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        events = simulate(pending, owner, f"{named}.{field[1]}")
        if not any(ref[0] == builder for _, ref, _ in events):
            continue
        identifiers = strings_in(pending)
        if len(identifiers) != 1:
            fail(f"{named}.{field[1]} has {len(identifiers)} id constants")
        order.append((field[1], identifiers[0]))
    if not order:
        fail(f"{named} registers no entity type")
    return order


def texture_location(bytecode, mappings, renderer, obf):
    """(declaring class, body) for the `getTextureLocation` a renderer resolves to.

    A renderer may inherit it, so the chain is searched from the leaf up. The
    member is identified by its mapped name *and* by returning a
    `ResourceLocation` from one parameter, because `EntityRenderer` spells its
    renderer members with the same obfuscated letter. A generic override also
    emits a bridge that forwards its argument, and that bridge is not the
    renderer's own answer.
    """
    klass = renderer
    while klass is not None:
        named = mappings.named_class(klass) or klass
        names = mappings.declared_methods(klass).get("getTextureLocation", set())
        bodies = []
        for signature, body in bytecode.methods(klass).items():
            if "(" not in signature:
                continue
            head, params = signature.split("(", 1)
            words = head.split()
            if len(words) < 2 or words[-1] not in names:
                continue
            # A variant helper can share the letter and the return type
            # (`ParrotRenderer.getVariantTexture`), but the override is an
            # instance member.
            if "static" in words:
                continue
            if words[-2] != obf["resource_location"]:
                continue
            if len(params.split(",")) != 1:
                continue
            bodies.append(body)
        specific = [body for body in bodies if not texture_bridge(body)]
        if len(specific) > 1:
            fail(f"{named} declares {len(specific)} getTextureLocation methods the "
                 "reader cannot choose between")
        if specific:
            return klass, specific[0]
        # A class that only declares the bridge inherits its real answer, so the
        # search continues with the ancestor that implements it.
        klass = superclass(bytecode, klass, named)
    fail(f"{mappings.named_class(renderer) or renderer} inherits no getTextureLocation")


def texture_bridge(body):
    """True for the synthetic override bridge that only forwards its argument.

    A generic renderer emits `public akr a(Entity)` beside `public akr a(Cat)`;
    the first loads itself and its one parameter, casts and calls the second.
    """
    opcodes = [opcode for opcode, _ in body]
    if len(opcodes) < 3 or opcodes[-1] != "areturn":
        return False
    if opcodes[0] != "aload_0" or opcodes[1] != "aload_1":
        return False
    middle = opcodes[2:-1]
    forwarding = {"checkcast", "invokevirtual", "invokespecial", "invokeinterface"}
    return bool(middle) and set(middle) <= forwarding \
        and any(opcode.startswith("invoke") for opcode in middle)


def texture_strings(pending):
    """The texture paths a static store or a method body pushes, in order."""
    paths = []
    for opcode, operand in pending:
        value = string_constant(opcode, operand)
        if value is not None and value.startswith("textures/") and value.endswith(".png"):
            paths.append(value)
    return paths


def string_constant(opcode, operand):
    if opcode not in LOADS:
        return None
    kind, value = constant(operand)
    return value if kind == "string" else None


def static_texture_strings(bytecode, reference):
    """The texture paths `reference`'s own static store pushes, in order."""
    owner, field = reference
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        return []
    for stored, _, pending in store_groups(body, owner):
        if stored is None or stored[1] != field:
            continue
        return texture_strings(pending)
    return []


def texture_paths(bytecode, klass, body):
    """Ordered texture paths `getTextureLocation` can return for one entity.

    A single constant is the answer. A static table (the horse coat map, the
    arrow's tipped variant) is where the method selects from, so its entries are
    the candidates; a method that reads entity state and no constant has none.
    """
    paths = []
    for opcode, operand in body:
        value = string_constant(opcode, operand)
        if value is not None:
            if value.startswith("textures/") and value.endswith(".png"):
                paths.append(value)
            continue
        if opcode != "getstatic":
            continue
        reference = field_ref(operand, klass)
        if reference is None:
            continue
        for path in static_texture_strings(bytecode, reference):
            if path not in paths:
                paths.append(path)
    return paths


def trim_texture(path):
    """`textures/entity/cat/tabby.png` -> `entity/cat/tabby`, the atlas member."""
    return path[len("textures/"):-len(".png")]


def texture_atlas_blocks_field(mappings, obf):
    """The obfuscated field name of `TextureAtlas.LOCATION_BLOCKS`."""
    owner = obf["texture_atlas"]
    fields = [name for name, mapped in mappings.fields.get(owner, {}).items()
              if "LOCATION_BLOCKS" in mapped]
    if len(fields) != 1:
        fail(f"{CLASSES['texture_atlas']}.LOCATION_BLOCKS did not resolve uniquely: "
             f"{fields}")
    return owner, fields[0]


def returns_blocks_atlas(klass, body, blocks_field):
    """True when `getTextureLocation` loads `TextureAtlas.LOCATION_BLOCKS` and returns it."""
    if len(body) != 2 or body[0][0] != "getstatic" or body[1][0] != "areturn":
        return False
    return field_ref(body[0][1], klass) == blocks_field


def entity_renderer_facts(bytecode, mappings, obf):
    """The shadow radius and the default texture of every registered entity."""
    providers, player = renderer_providers(bytecode, mappings, obf)
    order = entity_registry(bytecode, mappings, obf)
    if len(order) != len(providers) + (1 if player else 0):
        fail(f"{CLASSES['entity_renderers']} registers {len(providers)} + "
             f"{len(player)} renderers for {len(order)} entity types")
    if len({provider[0] for provider in player}) > 1:
        fail(f"the player renderer map names "
             f"{sorted({provider[0] for provider in player})}")
    blocks_field = texture_atlas_blocks_field(mappings, obf)
    shadows = []
    textures = []
    for field, identifier in order:
        provider = providers.get(field)
        if provider is None:
            if not player:
                fail(f"entity type {identifier} has no renderer provider")
            provider = player[0]
        renderer, descriptor, seed = provider
        named = mappings.named_class(renderer) or renderer
        radius, origin, opacity = shadow_radius(bytecode, mappings, renderer, descriptor, obf,
                                                f"{CLASSES['entity_renderers']}.{identifier}", seed)
        shadows.append({"id": "minecraft:" + identifier,
                        "renderer": named,
                        "radius": radius,
                        "opacity": opacity,
                        "origin": origin})
        klass, body = texture_location(bytecode, mappings, renderer, obf)
        paths = texture_paths(bytecode, klass, body)
        source = "constant" if len(paths) == 1 else ("choice" if paths else "state")
        row = {"id": "minecraft:" + identifier,
               "renderer": named,
               "constant": mappings.named_class(klass) or klass,
               "source": source,
               "texture": trim_texture(paths[0]) if len(paths) == 1 else None,
               "blocks_atlas": returns_blocks_atlas(klass, body, blocks_field)}
        if len(paths) > 1:
            row["candidates"] = [trim_texture(path) for path in paths]
        textures.append(row)
    return shadows, textures


# --- mob variants ----------------------------------------------------------

def enum_rows(bytecode, mappings, owner, named):
    """Ordered enum constants with the strings, ints and fields each one carries.

    `vanilla_graphics_facts.enum_constants` answers the string/int shape; this
    keeps the field references too, because `Boat.Type` stores the plank `Block`
    that decides the boat's wood and no string in the row identifies it.
    """
    rows = []
    current = None
    for instruction in static_body(bytecode, owner, named):
        opcode, operand = instruction
        if opcode == "new" and class_ref(operand) == owner:
            current = {"strings": [], "ints": [], "fields": []}
            continue
        if current is None:
            continue
        value = pushed_value(instruction)
        if value is not None:
            if value[0] == "string":
                current["strings"].append(value[1])
            elif value[0] == "int":
                current["ints"].append(value[1])
            continue
        if opcode == "getstatic":
            current["fields"].append(field_ref(operand, owner))
            continue
        if opcode != "putstatic":
            continue
        if not current["strings"]:
            fail(f"{named} has an enum constant without a name")
        rows.append({"constant": current["strings"][0],
                     "name": current["strings"][1] if len(current["strings"]) > 1 else None,
                     "ints": current["ints"],
                     "fields": current["fields"]})
        current = None
    if not rows:
        fail(f"{named} static initializer yielded no constants")
    return rows


def enum_variants(bytecode, mappings, obf, role, named, with_block):
    rows = enum_rows(bytecode, mappings, obf[role], named)
    variants = []
    for ordinal, row in enumerate(rows):
        serialized = row["name"] or row["constant"].lower()
        variant = {"ordinal": row["ints"][0] if row["ints"] else ordinal,
                   "constant": row["constant"],
                   "id": "minecraft:" + serialized}
        if with_block:
            if len(row["fields"]) != 1 or row["fields"][0][0] != obf["blocks"]:
                fail(f"{named} {row['constant']} does not name exactly one block")
            block = mappings.named_field(obf["blocks"], row["fields"][0][1])
            variant["plank_block"] = "minecraft:" + block.lower()
        elif row["fields"]:
            fail(f"{named} {row['constant']} carries an unmodelled field")
        variants.append(variant)
    return variants


def variant_keys(bytecode, mappings, owner, named):
    """([(registry id, mapping constant, field)], {alias field: aliased field}).

    A key is a `createKey(String)` store, so it carries exactly one id string. A
    key stored from another key of the same class is an alias, not a variant of
    its own: `WolfVariants.DEFAULT` is `WolfVariants.PALE`, and the spawn fallback
    is that same pale wolf.
    """
    rows = []
    aliases = {}
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        constant_name = mappings.try_named_field(owner, field[1])
        if constant_name is None:
            continue
        identifiers = strings_in(pending)
        if len(identifiers) == 1:
            rows.append((identifiers[0], constant_name, field[1]))
            continue
        targets = []
        for instruction in pending:
            if instruction[0] != "getstatic":
                continue
            reference = field_ref(instruction[1], owner)
            if reference is not None and reference[0] == owner:
                targets.append(reference[1])
        if not identifiers and len(targets) == 1:
            aliases[field[1]] = targets[0]
    if not rows:
        fail(f"{named} registers no key")
    return rows, aliases


def bootstrap_assets(bytecode, mappings, obf, owner, named):
    """[(field, first string)] in bootstrap order: the asset each variant registers."""
    context = {obf["registry"], obf["bootstrap_context"]}
    candidates = [(signature, body) for signature, body in bytecode.methods(owner).items()
                  if param_count(signature) == 1
                  and erased_param(signature, 0) in context]
    if len(candidates) != 1:
        fail(f"{named} has {len(candidates)} registry bootstrap methods: "
             f"{[signature for signature, _ in candidates]}")
    rows = []
    current = None
    for instruction in candidates[0][1]:
        opcode, operand = instruction
        if opcode == "getstatic":
            ref = field_ref(operand, owner)
            if ref is not None and ref[0] == owner:
                current = {"field": ref[1], "strings": []}
                rows.append(current)
            continue
        value = pushed_value(instruction)
        if current is not None and value is not None and value[0] == "string":
            current["strings"].append(value[1])
    if not rows:
        fail(f"{named} bootstrap registers no variant")
    return rows


def registry_variants(bytecode, mappings, obf, role, named):
    """An asset-backed variant registry (cat, frog): id + texture, in order."""
    owner = obf[role]
    keys, _ = variant_keys(bytecode, mappings, owner, named)
    assets = bootstrap_assets(bytecode, mappings, obf, owner, named)
    id_by_field = {field: identifier for identifier, _, field in keys}
    textures = {}
    for row in assets:
        if row["field"] not in id_by_field:
            fail(f"{named} registers an unkeyed variant {row['field']}")
        if len(row["strings"]) != 1:
            fail(f"{named} {row['field']} has {len(row['strings'])} asset strings")
        textures[row["field"]] = row["strings"][0]
    if set(textures) != set(id_by_field):
        fail(f"{named} keyed {sorted(set(id_by_field) - set(textures))} but never "
             "registered them")
    variants = []
    for row in assets:
        texture = textures[row["field"]]
        member = texture.removesuffix(".png")
        if not bytecode.jar.has(ASSETS + member + ".png"):
            fail(f"{named} {id_by_field[row['field']]} names a missing texture: {texture}")
        variants.append({"id": "minecraft:" + id_by_field[row["field"]],
                         "constant": mappings.named_field(owner, row["field"]),
                         "texture": member[len("textures/"):]})
    return variants


def wolf_variants(bytecode, mappings, obf):
    """The data-driven wolf variants, in registration order, with their JSON."""
    owner = obf["wolf_variants"]
    named = CLASSES["wolf_variants"]
    jar = bytecode.jar
    keys, aliases = variant_keys(bytecode, mappings, owner, named)
    members = {name[len(WOLF_VARIANT_MEMBERS):-len(".json")]: name
               for name in jar.json_members(WOLF_VARIANT_MEMBERS)}
    id_by_field = {field: identifier for identifier, _, field in keys}
    fallback = []
    for target in aliases.values():
        if target not in id_by_field:
            fail(f"{named} aliases {target}, which is not a registered variant")
        fallback.append("minecraft:" + id_by_field[target])
    variants = []
    for identifier, constant_name, _ in keys:
        if identifier not in members:
            continue
        payload = jar.json(members[identifier])
        assets = {}
        for kind in ("wild", "tame", "angry"):
            raw = payload.get(kind + "_texture")
            if not isinstance(raw, str):
                fail(f"{named} {identifier} has no {kind} texture")
            path = raw.split(":", 1)[-1]
            if not jar.has(TEXTURES + path + ".png"):
                fail(f"{named} {identifier} names a missing {kind} texture: {raw}")
            assets[kind] = raw
        variants.append({"id": "minecraft:" + identifier,
                         "constant": constant_name,
                         "assets": assets,
                         "biomes": payload.get("biomes")})
    if not variants:
        fail(f"{named} resolved no data-driven variant")
    return variants, fallback


def mob_variants(bytecode, mappings, obf):
    variants = {}
    for family, role in VARIANT_REGISTRIES:
        named = CLASSES[role]
        if family == "wolf":
            rows, fallback = wolf_variants(bytecode, mappings, obf)
        else:
            rows = registry_variants(bytecode, mappings, obf, role, named)
            fallback = []
        variants[family] = {"class": named,
                            "kind": "registry",
                            "count": len(rows),
                            "spawn_fallback": fallback,
                            "entries": rows}
    for family, role in VARIANT_ENUMS:
        rows = enum_variants(bytecode, mappings, obf, role, CLASSES[role],
                             with_block=family == "boat")
        variants[family] = {"class": CLASSES[role],
                            "kind": "enum",
                            "count": len(rows),
                            "entries": rows}
    return variants


# --- spawn placements and spawn finalisation --------------------------------

BABY_RULES = ("group_data", "size_threshold", "flat_roll", "own_roll")

# The two comparisons a group-size gate compiles to, and the pack index each one
# requires. `ifle` skips the branch body when the group size is `<= 0`, so the
# first member of a pack is never a baby; `if_icmplt N` skips when it is `< N`,
# which is the Fox/Axolotl `groupSize >= 2` threshold.
GROUP_SIZE_BRANCHES = {
    "ifle": lambda constants: 1,
    "if_icmplt": lambda constants: constants[0],
}

# The `Mob`/`AgeableMobGroupData` members the baby rules read, with the exact
# descriptor each one has, so a same-named overload cannot be mistaken for them.
GET_GROUP_SIZE = ("getGroupSize", "()I")
BABY_SPAWN_CHANCE = ("getBabySpawnChance", "()F")
NEXT_FLOAT = ("nextFloat", "()F")
SET_BABY = ("setBaby", "(Z)V")


def parent_class(bytecode, mappings, klass):
    """The obf superclass of `klass` that this jar actually carries.

    `superclass` reads the javap header, which prints `extends java.lang.Object`
    for a subclass of `java/lang/Enum` and prints nothing for a direct subclass
    of `Object`. Neither is a class the jar can be asked for, so both end the
    chain here instead of failing inside javap.
    """
    parent = superclass(bytecode, klass, mappings.named_class(klass) or klass)
    if parent is None or not bytecode.jar.has(parent + ".class"):
        return None
    return parent


def enum_slug(name, where):
    """`MOTION_BLOCKING_NO_LEAVES` -> `motion_blocking_no_leaves`."""
    if not re.fullmatch(r"[A-Z][A-Z0-9_]*", name or ""):
        fail(f"{where}: {name} is not an enum constant")
    return name.lower()


def virtual_member(bytecode, mappings, owner, member, descriptor):
    """The official name of a call whose owner may be a declaring subclass.

    javap prints the *static* owner of an `invokevirtual`, which is the class the
    call is written against: `FoxGroupData.getGroupSize()` prints as `cfo$i.a`
    even though `AgeableMobGroupData` declares the member. So the name resolves
    on the owner and then up its superclass chain, and an unmapped member answers
    None: a call that is not the member the reader is looking for is ordinary
    body content, not a shape it has to reject.
    """
    klass = owner
    while klass is not None:
        name = mappings.try_overload_name(klass, member, descriptor)
        if name is not None:
            return name
        klass = parent_class(bytecode, mappings, klass)
    return None


def calls_member(bytecode, mappings, klass, body, wanted):
    """True when a body invokes the one member `wanted` names."""
    name, descriptor = wanted
    for opcode, operand in body:
        if not opcode.startswith("invoke"):
            continue
        reference = call_ref(operand, klass)
        if reference is None or reference[2] != descriptor:
            continue
        if virtual_member(bytecode, mappings, reference[0], reference[1],
                          reference[2]) == name:
            return True
    return False


def entity_id(identifiers, field, where):
    """The registry id one `EntityType` field was registered under."""
    path = identifiers.get(field)
    if path is None:
        fail(f"{where}: {CLASSES['entity_type']}.{field} is not a registered type")
    return "minecraft:" + path


def bootstrap_index(operand, where):
    match = re.search(r"InvokeDynamic #(\d+)", operand)
    if match is None:
        fail(f"{where}: invokedynamic {operand!r} carries no bootstrap index")
    return int(match.group(1))


def spawn_placements(bytecode, mappings, obf, identifiers):
    """Every `SpawnPlacements.register` call, in bytecode order.

    One registration is four pushes and one call: `getstatic EntityType.X`,
    `getstatic SpawnPlacementTypes.Y`, `getstatic Heightmap$Types.Z`, and an
    `invokedynamic` whose BootstrapMethods handle is the predicate method. The
    entity is the registry id the same `EntityType` field was registered under,
    the two constants are named through the pinned mappings, and the predicate is
    the method the handle points at, so the table carries no hand-written row.
    """
    owner = obf["spawn_placements"]
    named = CLASSES["spawn_placements"]
    entity = obf["entity_type"]
    placement = obf["spawn_placement_types"]
    heightmap = obf["heightmap_types"]
    register = (f"(L{entity};L{obf['spawn_placement_type']};L{heightmap};"
                f"L{obf['spawn_predicate']};)V")
    where = f"{named}.<clinit>"
    handles = bootstrap_handles(bytecode.verbose(owner))
    rows = []
    pending = []
    for opcode, operand in static_body(bytecode, owner, named):
        if opcode == "getstatic":
            pending.append(("field", field_ref(operand, owner)))
            continue
        if opcode == "invokedynamic":
            pending.append(("dynamic", bootstrap_index(operand, where)))
            continue
        if not opcode.startswith("invoke"):
            continue
        reference = call_ref(operand, owner)
        arguments, pending = pending, []
        if reference is None or reference[2] != register:
            continue
        kinds = [kind for kind, _ in arguments]
        if kinds != ["field", "field", "field", "dynamic"]:
            fail(f"{where}: a registration pushes {kinds}")
        (type_owner, type_field), (placement_owner, placement_field), \
            (height_owner, height_field) = [value for _, value in arguments[:3]]
        index = arguments[3][1]
        if type_owner != entity:
            fail(f"{where}: a registration names {type_owner}, not {entity}")
        if placement_owner != placement or height_owner != heightmap:
            fail(f"{where}: a registration pushes {placement_owner}, {height_owner}")
        handle = handles.get(index)
        if handle is None:
            fail(f"{where}: bootstrap #{index} carries no static predicate handle")
        predicate_owner = mappings.named_class(handle[0])
        if predicate_owner is None:
            fail(f"{where}: predicate owner {handle[0]} is not in the mappings")
        predicate_method = virtual_member(bytecode, mappings, handle[0], handle[1],
                                          handle[2])
        if predicate_method is None:
            fail(f"{where}: {handle} names no mapped predicate")
        rows.append({
            "entity": entity_id(identifiers, type_field, where),
            "placement_type": enum_slug(
                mappings.named_field(placement, placement_field), where),
            "heightmap": enum_slug(
                mappings.named_field(heightmap, height_field), where),
            "predicate_owner": predicate_owner,
            "predicate_method": predicate_method,
        })
    if len(rows) != len({row["entity"] for row in rows}):
        fail(f"{where}: registers one entity type twice")
    if len(rows) != EXPECTED["spawn_placements"]:
        fail(f"{where}: registers {len(rows)} types, "
             f"expected {EXPECTED['spawn_placements']}")
    return {"count": len(rows), "rows": rows}


def enum_by_field(bytecode, owner, named):
    """{field: (constant, [int arguments], [field references])} for one enum.

    `enum_rows` lists the constants in initialiser order and
    `vanilla_graphics_facts.enum_constants` answers the same as a list of
    name/ints rows; this is the field-keyed inverse, which is what a `getstatic`
    in another class answers, and it keeps the field references too: the integers
    after the ordinal are the ones the constructor stores, and a `getstatic`
    among the arguments is the enum member the constant points at, which is how
    `TropicalFish$Pattern.KOB` names its `Base`.
    """
    constants = {}
    for field, _declared, pending in store_groups(static_body(bytecode, owner, named),
                                                 owner):
        if field is None or not any(
                opcode == "new" and class_ref(operand) == owner
                for opcode, operand in pending):
            continue
        name = None
        integers = []
        references = []
        for opcode, operand in pending:
            value = pushed_value((opcode, operand))
            if value is None:
                if opcode == "getstatic":
                    reference = field_ref(operand, owner)
                    if reference is not None:
                        references.append(reference)
                continue
            if value[0] == "string" and name is None:
                name = value[1]
            elif value[0] == "int":
                integers.append(value[1])
        if name is None:
            fail(f"{named}.{field[1]} is built without a constant name")
        constants[field[1]] = (name, integers, references)
    if not constants:
        fail(f"{named} registers no enum constant")
    return constants


def constant_entry(table, reference, owner, where):
    """The enum constant a `getstatic` names, with the owner it must name."""
    if reference is None or reference[0] != owner or reference[1] not in table:
        fail(f"{where}: {reference} is not a constant of {owner}")
    return table[reference[1]]


def tropical_fish_variants(bytecode, obf):
    """`TropicalFish.COMMON_VARIANTS` as the packed triple a spawn resolves to.

    Each entry is `new TropicalFish$Variant(pattern, baseColor, patternColor)`.
    `TropicalFish$Pattern.<init>` stores `base.shape | index << 8` as the
    pattern's packed id and `DyeColor.<init>` stores the dye id, so the three
    integers are read off the jar's own enum initialisers instead of being
    written down here.
    """
    owner = obf["tropical_fish"]
    named = CLASSES["tropical_fish"]
    pattern_class = obf["tropical_fish_pattern"]
    base_class = obf["tropical_fish_base"]
    dye_class = obf["dye_color"]
    variant = obf["tropical_fish_variant"]
    record = f"(L{pattern_class};L{dye_class};L{dye_class};)V"
    where = f"{named}.<clinit>"
    patterns = enum_by_field(bytecode, pattern_class,
                              CLASSES["tropical_fish_pattern"])
    bases = enum_by_field(bytecode, base_class, CLASSES["tropical_fish_base"])
    dyes = enum_by_field(bytecode, dye_class, CLASSES["dye_color"])
    rows = []
    pending = []
    for opcode, operand in static_body(bytecode, owner, named):
        if opcode == "new":
            pending = []
            continue
        if opcode == "getstatic":
            pending.append(field_ref(operand, owner))
            continue
        if not opcode.startswith("invoke"):
            continue
        reference = call_ref(operand, owner)
        fields, pending = pending, []
        if reference is None or reference[0] != variant or reference[2] != record:
            continue
        if len(fields) != 3 or any(field is None for field in fields):
            fail(f"{where}: a variant is built from {fields}")
        pattern, base, colour = fields
        name, integers, references = constant_entry(patterns, pattern, pattern_class,
                                                   where)
        if len(integers) != 2 or len(references) != 1:
            fail(f"{where}: {name} carries {integers} and {references}")
        shape = constant_entry(bases, references[0], base_class, where)[1][1]
        base_name, base_integers, _ = constant_entry(dyes, base, dye_class, where)
        colour_name, colour_integers, _ = constant_entry(dyes, colour, dye_class, where)
        rows.append({
            "pattern": name,
            "pattern_packed": shape | (integers[1] << 8),
            "base": base_name,
            "base_id": base_integers[1],
            "pattern_color": colour_name,
            "pattern_color_id": colour_integers[1],
        })
    if len(rows) != EXPECTED["tropical_fish_common_variants"]:
        fail(f"{where}: {len(rows)} common variants, "
             f"expected {EXPECTED['tropical_fish_common_variants']}")
    return rows


def finalize_signature(obf):
    """The descriptor every `Mob.finalizeSpawn` override declares."""
    return (f"(L{obf['server_level_accessor']};L{obf['difficulty_instance']};"
            f"L{obf['mob_spawn_type']};L{obf['spawn_group_data']};)"
            f"L{obf['spawn_group_data']};")


def finalize_body(bytecode, mappings, obf, klass, where):
    """The one body `klass` declares under the `finalizeSpawn` descriptor."""
    member = mappings.method_obf(klass, "finalizeSpawn")
    signature = finalize_signature(obf)
    bodies = [body for printed, body in bytecode.methods(klass).items()
              if printed.split("(")[0].split()[-1] == member
              and signature_descriptor(printed) == signature]
    if len(bodies) != 1:
        fail(f"{where}: {klass} declares {len(bodies)} finalizeSpawn bodies")
    return bodies[0]


def constructor_body(bytecode, klass, descriptor, where):
    """The one constructor of `klass` declared at `descriptor`.

    The descriptor comes from the call site, because a group-data class may
    overload its constructor on the shape of the value it is handed
    (`AgeableMobGroupData(boolean)` next to `AgeableMobGroupData(float)`).
    """
    simple = klass.rsplit(".", 1)[-1]
    printed_bodies = [(printed, body) for printed, body in bytecode.methods(klass).items()
                      if printed.split("(")[0].split()[-1] == simple]
    bodies = [body for printed, body in printed_bodies
              if parameters_match(descriptor, printed)]
    if not bodies:
        # javap prints a varargs parameter as `cgq$d...`, which the descriptor
        # grammar does not spell, so the parameter count is the fallback and a
        # second candidate still fails the run.
        bodies = [body for printed, body in printed_bodies
                  if param_count(printed) == descriptor_arity(descriptor)]
    if len(bodies) != 1:
        fail(f"{where}: {klass} declares {len(bodies)} constructors at {descriptor}")
    return bodies[0]


def forwarded_arguments(instructions, arguments, where):
    """The values a constructor hands its super call.

    A literal is the value the jar pushes; a load of slot `n` is the `n`-th
    parameter of the constructor being read, substituted from `arguments`; an
    argument the reader could not resolve is None and fails where it is used.
    """
    values = []
    for instruction in instructions:
        value = pushed_value(instruction)
        if value is not None:
            values.append(value[1])
            continue
        source = argument_source(instruction, None)
        if source is None or source[0] != "param":
            continue
        slot = source[1]
        if slot == 0:
            continue
        if arguments is None or slot - 1 >= len(arguments):
            values.append(None)
            continue
        values.append(arguments[slot - 1])
    return values


def group_data_values(bytecode, mappings, klass, descriptor, arguments, where):
    """(shouldSpawnBaby, babySpawnChance) of one group-data constructor.

    The subclass constructors only forward; the values stop at
    `AgeableMobGroupData`'s own constructor, which is the one that stores its
    parameters into the fields the mappings name `shouldSpawnBaby` and
    `babySpawnChance`. A subclass that is not reachable from that class is not a
    group data this reader understands.
    """
    body = constructor_body(bytecode, klass, descriptor, where)
    # A constructor forwards either to itself (`this(boolean, float)`, which is
    # how the two public `AgeableMobGroupData` constructors reach the one that
    # stores the fields) or to its superclass.
    forwards = (klass, parent_class(bytecode, mappings, klass))
    for index, (opcode, operand) in enumerate(body):
        if opcode != "invokespecial":
            continue
        reference = call_ref(operand, klass)
        if reference is None or reference[1] != "<init>":
            continue
        if reference[0] not in forwards:
            continue
        forwarded = forwarded_arguments(body[:index], arguments, where)
        return group_data_values(bytecode, mappings, reference[0], reference[2],
                                 forwarded, where)
    stored = {}
    for index, (opcode, operand) in enumerate(body):
        if opcode != "putfield":
            continue
        reference = field_ref(operand, klass)
        name = mappings.try_named_field(klass, reference[1]) if reference else None
        if name is None or index == 0:
            continue
        source = argument_source(body[index - 1], klass)
        if source is None or source[0] != "param":
            continue
        stored[name] = source[1] - 1
    values = {}
    for key in ("shouldSpawnBaby", "babySpawnChance"):
        if key not in stored:
            fail(f"{where}: {klass} stores no {key}")
        position = stored[key]
        if arguments is None or position >= len(arguments) or arguments[position] is None:
            fail(f"{where}: {klass} takes its {key} from a value this reader cannot follow")
        values[key] = arguments[position]
    return bool(values["shouldSpawnBaby"]), float(values["babySpawnChance"])


def is_subclass(bytecode, mappings, klass, ancestor):
    """True when `klass` is `ancestor` or a subclass of it."""
    current = klass
    while current is not None:
        if current == ancestor:
            return True
        current = parent_class(bytecode, mappings, current)
    return False


def group_data_construction(bytecode, mappings, obf, body, where):
    """The ageable group data one `finalizeSpawn` body builds, or None."""
    found = []
    klass = None
    pending = []
    for opcode, operand in body:
        if opcode == "new":
            klass, pending = class_ref(operand), []
            continue
        if klass is None:
            continue
        if opcode == "invokespecial":
            reference = call_ref(operand, klass)
            if reference is not None and reference[1] == "<init>":
                if reference[0] == klass and is_subclass(
                        bytecode, mappings, klass, obf["ageable_group_data"]):
                    found.append(group_data_values(
                        bytecode, mappings, klass, reference[2],
                        forwarded_arguments(pending, None, where), where))
                klass = None
            continue
        pending.append((opcode, operand))
    if len(found) > 1:
        fail(f"{where}: builds {len(found)} ageable group data objects")
    return found[0] if found else None


def group_size_gate(bytecode, mappings, klass, body, where):
    """(minimum pack index, whether the body then draws the baby chance).

    The gate is the comparison the body applies to `getGroupSize()`; the draw
    tells the two vanilla shapes apart: `AgeableMob` gates on `> 0` and then
    rolls `nextFloat() <= babySpawnChance`, while Fox and Axolotl gate on `>= 2`
    and set the age outright, so their third member is always a baby.
    """
    gates = []
    instructions = list(body)
    for index, (opcode, operand) in enumerate(instructions):
        if not opcode.startswith("invoke"):
            continue
        reference = call_ref(operand, klass)
        if reference is None or reference[2] != GET_GROUP_SIZE[1]:
            continue
        if virtual_member(bytecode, mappings, reference[0], reference[1],
                          reference[2]) != GET_GROUP_SIZE[0]:
            continue
        constants = []
        shape = None
        for later in instructions[index + 1:]:
            value = pushed_value(later)
            if value is not None:
                if value[0] != "int":
                    fail(f"{where}: the group-size test pushes {value}")
                constants.append(value[1])
                continue
            shape = GROUP_SIZE_BRANCHES.get(later[0])
            if shape is None:
                fail(f"{where}: the group-size test branches with {later[0]}")
            break
        if shape is None:
            fail(f"{where}: the group-size test never compares its result")
        gates.append(shape(constants))
    if len(gates) > 1:
        fail(f"{where}: tests the group size {len(gates)} times")
    if not gates:
        return None, False
    return gates[0], calls_member(bytecode, mappings, klass, body, BABY_SPAWN_CHANCE)


def flat_baby_roll(bytecode, mappings, klass, obf, body, where):
    """The `nextFloat() < C` a body rolls straight into `setBaby(true)`.

    Hoglin and Piglin set the age themselves instead of going through group
    data, and the roll compiles to `nextFloat()`, the constant, a float compare,
    a branch that skips the baby branch, and `setBaby(true)` as the fall-through.
    Any other float compare in these bodies belongs to equipment, loot or a
    variant roll and is not a baby roll, so it is not counted. The draw is
    identified by the `RandomSource` role rather than by name, because the pinned
    mappings carry no line numbers for an abstract interface member.
    """
    instructions = list(body)
    rolls = []
    # The roll is seven instructions wide (draw, constant, compare, branch, the
    # `aload_0`/`iconst_1` pair and the setter), so a shorter tail cannot hold one.
    for index in range(max(0, len(instructions) - 6)):
        opcode, operand = instructions[index]
        if not opcode.startswith("invoke"):
            continue
        reference = call_ref(operand, klass)
        if (reference is None or reference[2] != NEXT_FLOAT[1]
                or reference[0] != obf["random_source"]):
            continue
        step = index + 1
        value = pushed_value(instructions[step])
        if value is None or value[0] != "float":
            continue
        constant = value[1]
        step += 1
        if instructions[step][0] not in ("fcmpg", "fcmpl"):
            continue
        step += 1
        if instructions[step][0] not in ("ifge", "ifgt"):
            continue
        if [code for code, _ in instructions[step + 1:step + 3]] != ["aload_0",
                                                                     "iconst_1"]:
            continue
        call = instructions[step + 3]
        if not call[0].startswith("invoke"):
            continue
        reference = call_ref(call[1], klass)
        if reference is None or reference[2] != SET_BABY[1]:
            continue
        if virtual_member(bytecode, mappings, reference[0], reference[1],
                          reference[2]) != SET_BABY[0]:
            continue
        rolls.append(constant)
    if len(rolls) > 1:
        fail(f"{where}: rolls {len(rolls)} baby chances directly")
    return rolls[0] if rolls else None


def baby_rule(group, gate, gate_draws, flat, sets_baby):
    """The baby facts one `finalizeSpawn` body establishes."""
    if gate is not None and not gate_draws:
        return {"baby_rule": "size_threshold", "baby_chance": 1.0,
                "min_group_index_for_baby": gate, "can_spawn_baby_naturally": True}
    if group is not None:
        should, chance = group
        return {"baby_rule": "group_data",
                "baby_chance": chance if should else 0.0,
                "min_group_index_for_baby": gate,
                "can_spawn_baby_naturally": bool(should and chance > 0)}
    if flat is not None:
        return {"baby_rule": "flat_roll", "baby_chance": flat,
                "min_group_index_for_baby": None,
                "can_spawn_baby_naturally": flat > 0}
    return {"baby_rule": "own_roll", "baby_chance": None,
            "min_group_index_for_baby": None,
            "can_spawn_baby_naturally": sets_baby}


def calls_super(klass, obf, body):
    """True when the override forwards to the superclass `finalizeSpawn`."""
    signature = finalize_signature(obf)
    for opcode, operand in body:
        if opcode != "invokespecial":
            continue
        reference = call_ref(operand, klass)
        if reference is not None and reference[2] == signature:
            return True
    return False


def own_baby_rule(bytecode, mappings, obf, klass, body, where):
    """The baby facts one `finalizeSpawn` body establishes on its own."""
    gate, gate_draws = group_size_gate(bytecode, mappings, klass, body, where)
    return baby_rule(group_data_construction(bytecode, mappings, obf, body, where),
                     gate, gate_draws,
                     flat_baby_roll(bytecode, mappings, klass, obf, body, where),
                     calls_member(bytecode, mappings, klass, body, SET_BABY))


def spawn_baby_facts(bytecode, mappings, obf, klass, where):
    """Every baby rule a spawn of `klass` runs, leaf class first.

    `finalizeSpawn` is a virtual chain, not one roll: Hoglin rolls its own 20%
    and then reaches `AgeableMob`'s pack chance, Horse builds its own group data
    while Donkey only reaches `AbstractHorse`'s, and Wolf's pack data turns the
    ageable chance off again. So the chain is kept whole and the caller picks the
    rule that governs the type.
    """
    rules = []
    current = klass
    while current is not None:
        if "finalizeSpawn" in mappings.declared_methods(current):
            body = finalize_body(bytecode, mappings, obf, current, where)
            rules.append({"class": mappings.named_class(current),
                          **own_baby_rule(bytecode, mappings, obf, current, body, where)})
        current = parent_class(bytecode, mappings, current)
    if not rules:
        fail(f"{where}: {klass} declares no finalizeSpawn in its chain")
    return rules


def experience_orb_icon_thresholds(bytecode, mappings, obf):
    """Extract the descending XP threshold ladder from `ExperienceOrb.getIcon()I`."""
    klass = obf["experience_orb"]
    member = mappings.method_obf(klass, "getIcon")
    bodies = [body for printed, body in bytecode.methods(klass).items()
              if printed.split("(")[0].split()[-1] == member
              and signature_descriptor(printed) == "()I"]
    if len(bodies) != 1:
        fail(f"ExperienceOrb.getIcon: expected 1 body, found {len(bodies)}")
    instructions = list(bodies[0])
    thresholds = []
    for index in range(1, len(instructions)):
        opcode, _ = instructions[index]
        if opcode != "if_icmplt":
            continue
        value = pushed_value(instructions[index - 1])
        if value is None or value[0] != "int":
            fail(f"ExperienceOrb.getIcon: unexpected threshold operand {instructions[index - 1]}")
        thresholds.append(value[1])
    if len(thresholds) != EXPECTED["experience_orb_icon_thresholds"]:
        fail(f"ExperienceOrb.getIcon: {len(thresholds)} thresholds, "
             f"expected {EXPECTED['experience_orb_icon_thresholds']}")
    if any(thresholds[i] <= thresholds[i + 1] for i in range(len(thresholds) - 1)):
        fail(f"ExperienceOrb.getIcon: thresholds not strictly descending: {thresholds}")
    return thresholds


def zombie_baby_odds(bytecode, mappings, obf):
    """Extract `Zombie.getSpawnAsBabyOdds(RandomSource)Z` float probability."""
    klass = obf["zombie"]
    member = mappings.method_obf(klass, "getSpawnAsBabyOdds")
    sig = f"(L{obf['random_source']};)Z"
    bodies = [body for printed, body in bytecode.methods(klass).items()
              if printed.split("(")[0].split()[-1] == member
              and signature_descriptor(printed) == sig]
    if len(bodies) != 1:
        fail(f"Zombie.getSpawnAsBabyOdds: expected 1 body, found {len(bodies)}")
    instructions = list(bodies[0])
    for index in range(len(instructions) - 2):
        value = pushed_value(instructions[index])
        if value is not None and value[0] == "float" and instructions[index + 1][0] in ("fcmpg", "fcmpl"):
            return round(float(value[1]), 6)
    fail("Zombie.getSpawnAsBabyOdds: float odds constant not found")


def mob_armor_equipment(bytecode, mappings, obf):
    """Extract `Mob.populateDefaultEquipmentSlots` probabilities and `Mob.getEquipmentForSlot` tier table."""
    mob_cls = obf["mob"]
    eq_cls = obf["equipment_slot"]
    diff_cls = obf["difficulty"]
    item_cls = obf["item"]
    items_cls = obf["items"]
    resolve_item = registry_resolver(bytecode, mappings, obf)

    # 1. Probabilities & tier roll constants from `Mob.populateDefaultEquipmentSlots`.
    pop_member = mappings.method_obf(mob_cls, "populateDefaultEquipmentSlots")
    pop_sig = f"(L{obf['random_source']};L{obf['difficulty_instance']};)V"
    pop_bodies = [body for printed, body in bytecode.methods(mob_cls).items()
                  if printed.split("(")[0].split()[-1] == pop_member
                  and signature_descriptor(printed) == pop_sig]
    if len(pop_bodies) != 1:
        fail(f"Mob.populateDefaultEquipmentSlots: expected 1 body, found {len(pop_bodies)}")
    p_ins = list(pop_bodies[0])
    base_chance = None
    initial_tier_bound = None
    stop_chance_hard = None
    stop_chance_normal = None
    upgrade_chances = []
    hard_field = next((obf_f for obf_f, names in mappings.fields.get(diff_cls, {}).items()
                       if "HARD" in names), None)
    if hard_field is None:
        fail("Difficulty.HARD field not found in mappings")
    for i, (op, operand) in enumerate(p_ins):
        if base_chance is None and op == "fmul" and i >= 3:
            for back in (3, 2, 1):
                val = pushed_value(p_ins[i - back])
                if val is not None and val[0] == "float":
                    base_chance = round(float(val[1]), 6)
                    break
        if initial_tier_bound is None and op.startswith("invoke") and i >= 1:
            ref = call_ref(operand, mob_cls)
            if ref is not None and ref[0] == obf["random_source"] and ref[2] == "(I)I":
                val = pushed_value(p_ins[i - 1])
                if val is not None and val[0] == "int":
                    initial_tier_bound = val[1]
        if stop_chance_hard is None and op == "getstatic":
            fref = field_ref(operand, mob_cls)
            if fref is not None and fref[0] == diff_cls and fref[1] == hard_field:
                floats = []
                for j in range(i + 1, min(i + 8, len(p_ins))):
                    val = pushed_value(p_ins[j])
                    if val is not None and val[0] == "float":
                        floats.append(round(float(val[1]), 6))
                if len(floats) >= 2:
                    stop_chance_hard, stop_chance_normal = floats[0], floats[1]
        if op == "iinc" and operand.strip().startswith("3,") and i >= 3:
            val = pushed_value(p_ins[i - 3])
            if val is not None and val[0] == "float":
                upgrade_chances.append(round(float(val[1]), 6))
    if (base_chance is None or initial_tier_bound is None
            or stop_chance_hard is None or stop_chance_normal is None
            or not upgrade_chances or len(set(upgrade_chances)) != 1):
        fail(f"Mob.populateDefaultEquipmentSlots: incomplete constants: "
             f"base={base_chance} bound={initial_tier_bound} hard={stop_chance_hard} "
             f"normal={stop_chance_normal} upgrades={upgrade_chances}")

    # 2. Switch-case -> EquipmentSlot mapping from `Mob$1.<clinit>`.
    switch_cls = f"{mob_cls}$1"
    s_ins = list(static_body(bytecode, switch_cls, "Mob$1"))
    eq_field_names = {obf_f: names[0].lower()
                      for obf_f, names in mappings.fields.get(eq_cls, {}).items() if names}
    case_to_slot = {}
    for i in range(len(s_ins) - 3):
        if s_ins[i][0] == "getstatic" and s_ins[i + 3][0] == "iastore":
            fref = field_ref(s_ins[i][1], switch_cls)
            cval = pushed_value(s_ins[i + 2])
            if (fref is not None and fref[0] == eq_cls and fref[1] in eq_field_names
                    and cval is not None and cval[0] == "int"):
                case_to_slot[cval[1]] = eq_field_names[fref[1]]
    if len(case_to_slot) != EXPECTED["mob_armor_slots"]:
        fail(f"Mob$1 switch map: found {len(case_to_slot)} slots ({case_to_slot}), "
             f"expected {EXPECTED['mob_armor_slots']}")

    # 3. Tier -> item table from `Mob.getEquipmentForSlot(EquipmentSlot, int)Item`.
    # Parse raw javap text directly so the multi-line `tableswitch` block is preserved.
    get_member = mappings.method_obf(mob_cls, "getEquipmentForSlot")
    raw_lines = bytecode.text(mob_cls).splitlines()
    header_pat = re.compile(rf"\b{re.escape(item_cls)}\s+{re.escape(get_member)}\s*\(\s*{re.escape(eq_cls)}\s*,\s*int\s*\)")
    start_idx = next((idx for idx, line in enumerate(raw_lines) if header_pat.search(line)), None)
    if start_idx is None:
        fail(f"Mob.getEquipmentForSlot: header not found in javap output for {mob_cls}")
    g_ins = []
    ins_pat = re.compile(r"^\s*(\d+):\s+([a-z0-9_]+)(?:\s+(.*))?$")
    for line in raw_lines[start_idx + 1:]:
        if line and not line[0].isspace():
            break
        if line.strip().startswith("}") and not g_ins:
            continue
        m = ins_pat.match(line)
        if m:
            g_ins.append((m.group(2), (m.group(3) or "").strip()))
        elif g_ins and line.strip() == "":
            break
    # Collect `(tier, item_id)` entries per switch block in case order 1..=4.
    slot_tables = []
    cur = {}
    for i, (op, operand) in enumerate(g_ins):
        if op == "getstatic" and i + 1 < len(g_ins) and g_ins[i + 1][0] == "areturn":
            fref = field_ref(operand, mob_cls)
            if fref is None or fref[0] != items_cls:
                continue
            if i >= 2 and g_ins[i - 1][0] == "ifne" and g_ins[i - 2][0] == "iload_1":
                tier = 0
                if cur:
                    slot_tables.append(cur)
                    cur = {}
            elif i >= 3 and g_ins[i - 1][0] == "if_icmpne" and g_ins[i - 3][0] == "iload_1":
                tval = pushed_value(g_ins[i - 2])
                if tval is None or tval[0] != "int":
                    fail(f"Mob.getEquipmentForSlot: unexpected tier constant {g_ins[i - 2]}")
                tier = tval[1]
            else:
                fail(f"Mob.getEquipmentForSlot: unrecognized tier test before {operand}")
            raw_id = resolve_item(items_cls, fref[1])
            cur[tier] = raw_id if ":" in raw_id else f"minecraft:{raw_id}"
    if cur:
        slot_tables.append(cur)
    if len(slot_tables) != EXPECTED["mob_armor_slots"]:
        fail(f"Mob.getEquipmentForSlot: found {len(slot_tables)} slot blocks, "
             f"expected {EXPECTED['mob_armor_slots']}")
    slots = {}
    for case_num, table in zip(sorted(case_to_slot), slot_tables):
        slot_name = case_to_slot[case_num]
        tiers = [table.get(t) for t in range(EXPECTED["mob_armor_tiers"])]
        if any(item is None for item in tiers):
            fail(f"Mob.getEquipmentForSlot: incomplete tiers for {slot_name}: {table}")
        slots[slot_name] = tiers

    return {
        "base_chance": base_chance,
        "initial_tier_bound": initial_tier_bound,
        "stop_chance_hard": stop_chance_hard,
        "stop_chance_normal": stop_chance_normal,
        "tier_upgrade_chance": upgrade_chances[0],
        "tier_upgrade_rolls": len(upgrade_chances),
        "slots": slots,
    }


def finalize_spawn(bytecode, mappings, obf, types):
    """Every `finalizeSpawn` override and the baby rule each mob resolves to.

    `types` is `entity_types`, because the class a registration's factory names
    is the class the type actually instantiates: a type that inherits its
    attribute supplier still registers its own class, and `finalizeSpawn`
    dispatches from that class.
    """
    named = CLASSES["mob"]
    obf_of = {named_class: klass for klass, named_class in mappings.classes.items()}
    by_class = {}
    for row in types:
        klass = obf_of.get(row["entity_class"])
        if klass is None:
            continue
        by_class.setdefault(klass, []).append(row["id"])
    overrides = []
    for klass in sorted(owner for owner in mappings.classes
                        if "finalizeSpawn" in mappings.declared_methods(owner)):
        where = f"{named}.{klass}"
        body = finalize_body(bytecode, mappings, obf, klass, where)
        entities = by_class.get(klass, [])
        overrides.append({
            "class": mappings.named_class(klass),
            "entity": entities[0] if len(entities) == 1 else None,
            "calls_super": calls_super(klass, obf, body),
            **own_baby_rule(bytecode, mappings, obf, klass, body, where),
        })
    mobs = {}
    for klass, entities in by_class.items():
        if not is_subclass(bytecode, mappings, klass, obf["mob"]):
            continue
        for identifier in entities:
            chain = spawn_baby_facts(bytecode, mappings, obf, klass, identifier)
            # The rule that governs the type is the leaf-most override that
            # establishes one: an override that only sets a colour and forwards
            # leaves the next class' rule in charge.
            governing_index = next((index for index, row in enumerate(chain)
                                    if row["baby_rule"] != "own_roll"), 0)
            governing = chain[governing_index]
            # A group data chance is consumed by the class that reads it, which
            # is the override at or above the one that built the data, so its pack
            # gate is looked up from there: Horse builds its own data and
            # `AgeableMob` applies it to members after the first. A roll a class
            # makes itself is not gated by the pack index at all.
            gate = governing["min_group_index_for_baby"]
            if gate is None and governing["baby_rule"] == "group_data":
                gate = next((row["min_group_index_for_baby"]
                             for row in chain[governing_index:]
                             if row["min_group_index_for_baby"] is not None), None)
            mobs[identifier] = {
                "entity_class": mappings.named_class(klass),
                "declaring_class": chain[0]["class"],
                "overrides_finalize_spawn": chain[0]["class"]
                                            == mappings.named_class(klass),
                "baby_rule": governing["baby_rule"],
                "baby_chance": governing["baby_chance"],
                "min_group_index_for_baby": gate,
                "can_spawn_baby_naturally": governing["can_spawn_baby_naturally"],
                "finalize_chain": chain,
            }
    if len(overrides) != EXPECTED["finalize_spawn_overrides"]:
        fail(f"{len(overrides)} finalizeSpawn overrides, "
             f"expected {EXPECTED['finalize_spawn_overrides']}")
    if len(mobs) != EXPECTED["finalize_spawn_mobs"]:
        fail(f"{len(mobs)} mob types, expected {EXPECTED['finalize_spawn_mobs']}")
    return {
        "override_count": len(overrides),
        "overrides": overrides,
        "mobs": mobs,
        "tropical_fish_common_variants": tropical_fish_variants(bytecode, obf),
        "zombie_baby_odds": zombie_baby_odds(bytecode, mappings, obf),
        "mob_armor_equipment": mob_armor_equipment(bytecode, mappings, obf),
    }


# --- creative tabs ---------------------------------------------------------

def key_fields(bytecode, mappings, owner, named, key_class):
    """{field: registry path} for the `ResourceKey` constants `owner` keeps."""
    table = {}
    for field, declared, pending in store_groups(static_body(bytecode, owner, named),
                                                 owner):
        if field is None or declared != "L" + key_class + ";":
            continue
        identifiers = strings_in(pending)
        if len(identifiers) != 1:
            fail(f"{named}.{field[1]} is built from {len(identifiers)} strings, "
                 "expected one key path")
        table[field[1]] = identifiers[0]
    if not table:
        fail(f"{named} declares no registry key")
    return table


def single_body(bytecode, owner, member, descriptor, where):
    """The single method `owner.member` the lambda handle's descriptor names.

    `CreativeModeTabs` spells several of its helpers with the same letter, so a
    name and a parameter count are not enough: the handle's descriptor is.
    """
    bodies = [(signature, body) for signature, body in bytecode.methods(owner).items()
              if "(" in signature
              and signature.split("(")[0].split()[-1] == member
              and parameters_match(descriptor, signature)]
    if len(bodies) != 1:
        fail(f"{where}.{member} is not a single {parameters_of(descriptor)} method: "
             f"{[signature for signature, _ in bodies]}")
    return bodies[0][1]


def tab_bootstrap_body(bytecode, mappings, obf):
    """The body of `CreativeModeTabs.bootstrap(Registry)`."""
    owner = obf["creative_mode_tabs"]
    named = CLASSES["creative_mode_tabs"]
    names = mappings.declared_methods(owner).get("bootstrap", set())
    tab = obf["creative_mode_tab"]
    bodies = [(signature, body) for signature, body in bytecode.methods(owner).items()
              if "(" in signature
              and signature.split("(")[0].split()[-1] in names
              and param_count(signature) == 1
              and signature.split("(")[0].split()[-2] == tab]
    if len(bodies) != 1:
        fail(f"{named} has {len(bodies)} bootstrap methods: "
             f"{[signature for signature, _ in bodies]}")
    return bodies[0][1]


def tab_icon_item(body, obf, where):
    """The item or block one `CreativeModeTab.Builder.icon` factory puts in a stack.

    The icon is an `ItemStack`, so the factory hands it an `ItemLike`: an `Items`
    constant, or a `Blocks` constant for the tabs whose icon is a plain block.
    """
    for opcode, operand in body:
        if opcode != "getstatic":
            continue
        reference = field_ref(operand, obf["creative_mode_tabs"])
        if reference is not None and reference[0] in (obf["items"], obf["blocks"]):
            return reference
    fail(f"{where} names no icon item")


def generator_name(bytecode, mappings, obf, reference):
    """The generator a registry-driven display section fills from.

    The registry section is a consumer lambda that forwards to a `generateX`
    helper, so the helper is what the artifact names; a lambda that does not
    forward to exactly one of the tab class's own helpers stays unnamed.
    """
    holder, member = reference
    owner = obf["creative_mode_tabs"]
    if holder != owner or member == "<init>":
        return None
    bodies = [(signature, body) for signature, body in bytecode.methods(owner).items()
              if "(" in signature and signature.split("(")[0].split()[-1] == member]
    if len(bodies) != 1:
        return None
    found = []
    for opcode, operand in bodies[0][1]:
        if opcode != "invokestatic":
            continue
        ref = call_ref(operand, owner)
        if ref is None or ref[0] != owner or ref[1] == "<init>":
            continue
        name = mappings.try_overload_name(ref[0], ref[1], ref[2])
        if name is not None:
            found.append(name)
    return found[0] if len(set(found)) == 1 else None


def tab_contents(bytecode, mappings, obf, body, item_id, where):
    """([item ids], [generator markers]) for one tab's display-items method.

    Each `CreativeModeTab$Output.accept` consumes the `Items` or `Blocks`
    constant pushed for it, so the list is the accept order. A section vanilla
    fills from a registry is recorded at its position instead of being expanded,
    because its entries only exist once the registry is read: that covers a
    helper call (`generateSuspiciousStews`) and a single stack built from a
    registry lookup (the ominous banner).
    """
    owner = obf["creative_mode_tabs"]
    output = obf["creative_mode_tab_output"]
    registries = obf["registries"]
    ordered = []
    generators = []
    item = None
    registry = None
    handle = None
    handles = None
    last_call = None
    for opcode, operand in body:
        if opcode == "getstatic":
            reference = field_ref(operand, owner)
            if reference is None:
                continue
            if reference[0] in (obf["items"], obf["blocks"]):
                item = reference
            elif reference[0] == registries:
                registry = key_path(bytecode, mappings, reference)
            continue
        if opcode == "invokedynamic":
            match = re.search(r"InvokeDynamic #(\d+)", operand)
            handle = int(match.group(1)) if match else None
            continue
        if not opcode.startswith("invoke"):
            continue
        ref = call_ref(operand, owner)
        if ref is None:
            fail(f"{where}: unmodelled {opcode} {operand}")
        name = mappings.try_overload_name(ref[0], ref[1], ref[2])
        if ref[0] == output and name == "accept":
            if item is not None:
                ordered.append("minecraft:" + item_id(*item))
                item = None
                continue
            if last_call is None and registry is None:
                fail(f"{where} accepts a stack the reader cannot name")
            marker = {"after": len(ordered), "generator": last_call or "registry"}
            if registry is not None:
                marker["registry"] = "minecraft:" + registry
            generators.append(marker)
            registry = None
            last_call = None
            continue
        if name == "ifPresent":
            marker = {"after": len(ordered)}
            if registry is not None:
                marker["registry"] = "minecraft:" + registry
            if handle is not None:
                if handles is None:
                    handles = bootstrap_handles(bytecode.verbose(owner))
                resolved = generator_name(bytecode, mappings, obf, handles.get(handle))
                if resolved is not None:
                    marker["generator"] = resolved
            if len(marker) == 1:
                fail(f"{where} fills a section from a registry it does not name")
            generators.append(marker)
            registry = None
            handle = None
            continue
        if ref[0] == owner and ref[2].startswith("(L" + output + ";"):
            marker = {"after": len(ordered), "generator": name or ref[1]}
            generators.append(marker)
            continue
        last_call = name or f"{mappings.named_class(ref[0]) or ref[0]}.{ref[1]}"
    return ordered, generators


def creative_tab_background_fields(bytecode, mappings, owner, tab_owner):
    """Map `CreativeModeTabs` static background-texture field -> texture stem."""
    create_names = mappings.declared_methods(tab_owner).get("createTextureLocation", set())
    bg_fields = {}
    pending_str = None
    pending_bg = None
    for opcode, operand in bytecode.methods(owner).get("static {}", ()):
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string" and value is not None:
                pending_str = value
            continue
        if opcode == "invokestatic":
            ref = call_ref(operand, owner)
            if ref is not None and ref[0] == tab_owner and ref[1] in create_names and descriptor_arity(ref[2]) == 1:
                if pending_str is not None:
                    pending_bg = pending_str
                    pending_str = None
            continue
        if opcode == "putstatic":
            ref = field_ref(operand, owner)
            if ref is not None and ref[0] == owner and pending_bg is not None:
                bg_fields[ref[1]] = pending_bg
                pending_bg = None
    return bg_fields


def creative_tabs(bytecode, mappings, obf):
    """Every `CreativeModeTabs.bootstrap` registration with its ordered items."""
    owner = obf["creative_mode_tabs"]
    named = CLASSES["creative_mode_tabs"]
    tab_owner = obf["creative_mode_tab"]
    builder_owner = obf["creative_mode_tab_builder"]
    keys = key_fields(bytecode, mappings, owner, named, obf["resource_key"])
    bg_fields = creative_tab_background_fields(bytecode, mappings, owner, tab_owner)
    aligned_right_names = mappings.declared_methods(builder_owner).get("alignedRight", set())
    bg_method_names = mappings.declared_methods(builder_owner).get("backgroundTexture", set())
    aligned_right_desc = f"()L{builder_owner};"
    bg_method_desc = f"(L{obf['resource_location']};)L{builder_owner};"
    handles = bootstrap_handles(bytecode.verbose(owner))
    display = "L" + obf["display_items_generator"] + ";"
    icon = "()Ljava/util/function/Supplier;"
    item_id = registry_resolver(bytecode, mappings, obf)
    tabs = []
    current = None
    column_pending = False
    pending_bg = None
    previous = None
    for opcode, operand in tab_bootstrap_body(bytecode, mappings, obf):
        was = previous
        previous = opcode
        if opcode == "getstatic":
            reference = field_ref(operand, owner)
            if reference is None:
                continue
            # A tab starts where the registry is loaded and its key is pushed;
            # a key mentioned anywhere else is an argument (`withTabsBefore`).
            if reference[1] in keys and was == "aload_0":
                current = {"id": "minecraft:" + keys[reference[1]],
                           "constant": mappings.named_field(owner, reference[1]),
                           "aligned_right": False,
                           "background_texture": "items",
                           "items": [],
                           "generators": []}
                tabs.append(current)
                column_pending = False
                pending_bg = None
                continue
            if current is None:
                continue
            if reference[0] == obf["creative_mode_tab_row"]:
                current["row"] = mappings.named_field(reference[0], reference[1])
                column_pending = True
            elif reference[0] == owner and reference[1] in bg_fields:
                pending_bg = bg_fields[reference[1]]
            continue
        if opcode == "invokevirtual" and current is not None:
            ref = call_ref(operand, owner)
            if ref is not None and ref[0] == builder_owner:
                if ref[1] in aligned_right_names and ref[2] == aligned_right_desc:
                    current["aligned_right"] = True
                elif ref[1] in bg_method_names and ref[2] == bg_method_desc:
                    if pending_bg is None:
                        fail(f"{named} {current['id']} calls backgroundTexture without a known static field")
                    current["background_texture"] = pending_bg
                    pending_bg = None
            continue
        if opcode in ICONST or opcode in ("bipush", "sipush"):
            value = pushed_value((opcode, operand))
            if column_pending and value is not None and value[0] == "int":
                current["column"] = value[1]
                column_pending = False
            continue
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string" and value is not None \
                    and value.startswith("itemGroup."):
                current["title"] = value
            continue
        if opcode != "invokedynamic":
            continue
        if current is None:
            fail(f"{named} builds a tab before naming its key")
        match = re.search(r"InvokeDynamic #(\d+):\S*:(\([^)]*\)\S+)$", operand)
        if match is None:
            fail(f"{named} has an indy without a factory type: {operand}")
        handle = handles.get(int(match.group(1)))
        if handle is None:
            fail(f"{named} bootstrap #{match.group(1)} has no method handle")
        factory = match.group(2)
        if factory == icon:
            logo = tab_icon_item(single_body(bytecode, owner, handle[1], handle[2],
                                             f"{named}.{handle[1]}"),
                                 obf, f"{named}.{handle[1]}")
            current["icon"] = "minecraft:" + item_id(*logo)
            continue
        if not factory.endswith(display):
            continue
        body = single_body(bytecode, owner, handle[1], handle[2],
                           f"{named}.{handle[1]}")
        current["items"], current["generators"] = tab_contents(
            bytecode, mappings, obf, body, item_id,
            f"{named}.{handle[1]} ({current['id']})")
    if len(tabs) != EXPECTED["creative_tabs"]:
        fail(f"{named} builds {len(tabs)} tabs, expected {EXPECTED['creative_tabs']}")
    for tab in tabs:
        tab["count"] = len(tab["items"])
        if "title" not in tab or "row" not in tab or "column" not in tab:
            fail(f"{named} {tab['id']} misses its title or place")
    return {"count": len(tabs), "tabs": tabs}


# --- biome visuals ---------------------------------------------------------

def biome_visuals(jar, pack):
    """Every biome's effects colours and climate, keyed by registry id."""
    entries = {}
    for member in jar.json_members(BIOME_MEMBERS):
        identifier = member[len(BIOME_MEMBERS):-len(".json")]
        payload = jar.json(member)
        effects = payload.get("effects")
        if not isinstance(effects, dict):
            fail(f"biome {identifier} has no effects block")
        entry = {}
        for field in BIOME_EFFECT_FIELDS:
            value = effects.get(field)
            if not isinstance(value, int):
                fail(f"biome {identifier} has no integer {field}")
            entry[field] = value
        entry["grass_color_override"] = effects.get("grass_color")
        entry["foliage_color_override"] = effects.get("foliage_color")
        entry["grass_color_modifier"] = effects.get("grass_color_modifier", "none")
        for field in BIOME_CLIMATE_FIELDS:
            if field not in payload:
                fail(f"biome {identifier} has no {field}")
            entry[field] = payload[field]
        if not isinstance(entry["has_precipitation"], bool):
            fail(f"biome {identifier} has a non-boolean has_precipitation")
        entry["temperature_modifier"] = payload.get("temperature_modifier", "none")
        entries["minecraft:" + identifier] = entry
    if not entries:
        fail(f"the jar carries no {BIOME_MEMBERS} member")
    return {"count": len(entries), "entries": entries}, pack_cross_check(entries, pack)


def pack_cross_check(entries, pack):
    """Require the installed vanilla pack to agree with the pinned jar's biomes."""
    if pack is None:
        return "skipped"
    directory = Path(pack) / BIOME_PACK
    if not directory.is_dir():
        return "absent"
    differing = []
    seen = set()
    for path in sorted(directory.glob("*.json")):
        identifier = "minecraft:" + path.stem
        seen.add(identifier)
        if entries.get(identifier) != reduce_biome(json.loads(path.read_text())):
            differing.append(identifier)
    missing = sorted(set(entries) - seen)
    if differing or missing:
        fail(f"{directory} diverges from the pinned jar: {len(differing)} biomes "
             f"differ {differing[:4]}, {len(missing)} are absent {missing[:4]}; "
             "rerun tools/vanilla_pack_from_jar.sh")
    return "matches"


def reduce_biome(payload):
    """A pack's biome JSON, reduced the way the artifact reduces the jar's."""
    effects = payload.get("effects", {})
    entry = {field: effects.get(field) for field in BIOME_EFFECT_FIELDS}
    entry["grass_color_override"] = effects.get("grass_color")
    entry["foliage_color_override"] = effects.get("foliage_color")
    entry["grass_color_modifier"] = effects.get("grass_color_modifier", "none")
    for field in BIOME_CLIMATE_FIELDS:
        entry[field] = payload.get(field)
    entry["temperature_modifier"] = payload.get("temperature_modifier", "none")
    return entry


def trim_patterns(jar):
    """Every `data/minecraft/trim_pattern/*.json` entry in datapack path order."""
    entries = []
    for member in jar.json_members(TRIM_PATTERN_MEMBERS):
        stem = member[len(TRIM_PATTERN_MEMBERS):-len(".json")]
        payload = jar.json(member)
        raw_asset = payload.get("asset_id")
        if not isinstance(raw_asset, str) or not raw_asset:
            fail(f"trim_pattern {stem} has no asset_id")
        asset_id = raw_asset.removeprefix("minecraft:")
        if not re.fullmatch(r"[a-z0-9_]+", asset_id):
            fail(f"trim_pattern {stem} has malformed asset_id {raw_asset!r}")
        for suffix in ("", "_leggings"):
            sheet = f"{TEXTURES}trims/models/armor/{asset_id}{suffix}.png"
            if not jar.has(sheet):
                fail(f"trim_pattern {stem} references missing sheet {sheet}")
        template = payload.get("template_item")
        if not isinstance(template, str) or not template.startswith("minecraft:"):
            fail(f"trim_pattern {stem} has no namespaced template_item")
        decal = payload.get("decal")
        if not isinstance(decal, bool):
            fail(f"trim_pattern {stem} has non-boolean decal")
        entries.append({
            "id": "minecraft:" + stem,
            "asset_id": asset_id,
            "template_item": template,
            "decal": decal,
        })
    if not entries:
        fail(f"the jar carries no {TRIM_PATTERN_MEMBERS} member")
    return {"count": len(entries), "entries": entries}


def particle_definitions(jar):
    """Every `assets/minecraft/particles/*.json` sprite sequence in name order."""
    entries = {}
    for member in jar.json_members(PARTICLE_DEF_MEMBERS):
        name = member[len(PARTICLE_DEF_MEMBERS):-len(".json")]
        if not re.fullmatch(r"[a-z0-9_]+", name):
            fail(f"particle definition has malformed name {name!r}")
        payload = jar.json(member)
        textures = payload.get("textures")
        if not isinstance(textures, list) or not textures:
            fail(f"particle definition {name} has no texture list")
        sprites = []
        for raw in textures:
            if not isinstance(raw, str) or not raw:
                fail(f"particle definition {name} has non-string texture {raw!r}")
            sprite = raw.removeprefix("minecraft:")
            if ":" in sprite:
                fail(f"particle definition {name} references foreign namespace {raw!r}")
            if not re.fullmatch(r"[a-z0-9_/.-]+", sprite):
                fail(f"particle definition {name} has malformed sprite {raw!r}")
            sheet = f"{TEXTURES}particle/{sprite}.png"
            if not jar.has(sheet):
                fail(f"particle definition {name} references missing sprite {sheet}")
            sprites.append(sprite)
        entries[name] = sprites
    if not entries:
        fail(f"the jar carries no {PARTICLE_DEF_MEMBERS} member")
    return {"count": len(entries), "entries": entries}


# --- entity sounds ---------------------------------------------------------

# The members a living entity's vocalisation resolves through, by official
# name and the descriptor the mappings give it. `LivingEntity.hurt` asks
# `getHurtSound(DamageSource)`, `die` asks `getDeathSound`, `Mob.baseTick`'s
# `ambientSoundTime` countdown asks `playAmbientSound` -> `getAmbientSound`,
# and every one of them is emitted by `makeSound`/`playSound` at
# `getSoundVolume()`/`getVoicePitch()` under `getSoundSource()`. The interval
# is `Mob.getAmbientSoundInterval`. `playStepSound` is the per-step override
# that replaces the stepped block's own sound.
SOUND_MEMBERS = (
    ("sound_volume", "getSoundVolume", "()F"),
    ("voice_pitch", "getVoicePitch", "()F"),
    ("ambient_interval", "getAmbientSoundInterval", "()I"),
    ("sound_source", "getSoundSource",
     "()Lnet/minecraft/sounds/SoundSource;"),
    ("ambient", "getAmbientSound",
     "()Lnet/minecraft/sounds/SoundEvent;"),
    ("hurt", "getHurtSound",
     "(Lnet/minecraft/world/damagesource/DamageSource;)"
     "Lnet/minecraft/sounds/SoundEvent;"),
    ("death", "getDeathSound",
     "()Lnet/minecraft/sounds/SoundEvent;"),
)
SOUND_STEP_MEMBER = (
    "playStepSound",
    "(Lnet/minecraft/core/BlockPos;"
    "Lnet/minecraft/world/level/block/state/BlockState;)V")

# The SoundEvents clinit writes every event as `ldc "name"; invokestatic a;
# putstatic avp.X:Lavo;`, so a string followed by a `Lavo;` putstatic names the
# field. Ambient *loops* share the class but store `Ljm$c`, which the type check
# filters out.
def sound_event_names(bytecode, obf):
    """{SoundEvents field: event name} for every `Lavo;` field of <clinit>."""
    owner = obf["sound_events"]
    named = CLASSES["sound_events"]
    names = {}
    pending = None
    for opcode, operand in static_body(bytecode, owner, named):
        if opcode in ("ldc", "ldc_w", "ldc2_w"):
            value = pushed_value((opcode, operand))
            if value is not None and value[0] == "string":
                pending = value[1]
                continue
        if opcode != "putstatic":
            continue
        reference = field_ref(operand, owner)
        if reference is not None and reference[0] == owner \
                and pending is not None and operand.rstrip().endswith("Lavo;"):
            names[reference[1]] = pending
        pending = None
    return names


def sound_source_order(bytecode, mappings, obf):
    """The SoundSource enum constants in declaration (ordinal) order."""
    owner = obf["sound_source"]
    named = CLASSES["sound_source"]
    order = []
    for opcode, operand in static_body(bytecode, owner, named):
        if opcode != "putstatic":
            continue
        reference = field_ref(operand, owner)
        if reference is None or reference[0] != owner:
            continue
        field = mappings.try_named_field(owner, reference[1])
        if field is None or not re.fullmatch(r"[A-Z][A-Z0-9_]*", field):
            continue
        order.append(field)
    return order


def named_descriptor_to_obf(descriptor, named_to_obf):
    """`(Lnet/minecraft/sounds/SoundEvent;)V` -> `(Lavo;)V`, None when unmapped.

    Mapping entries spell parameter and return types in dotted form while a JVM
    descriptor uses slashes, so each `L...;` type is looked up after the slash
    fold; primitives pass through unchanged.
    """
    out = []
    index = 0
    while index < len(descriptor):
        char = descriptor[index]
        if char == "L":
            end = descriptor.find(";", index)
            if end < 0:
                return None
            obf = named_to_obf.get(descriptor[index + 1:end].replace("/", "."))
            if obf is None:
                return None
            out.append("L" + obf + ";")
            index = end + 1
        else:
            out.append(char)
            index += 1
    return "".join(out)


def member_rows(bytecode, obf):
    """{signature: [(offset, opcode, operand)]} — `parse_methods` plus offsets.

    The sound readers need javap's byte offsets to follow branches, which
    `parse_methods` discards; the shape is otherwise identical so the two cannot
    disagree about where a method ends.
    """
    rows = {}
    lines = bytecode.text(obf).splitlines()
    index = 0
    while index < len(lines):
        header = METHOD_HEADER.match(lines[index])
        if not header or index + 1 >= len(lines) \
                or lines[index + 1].strip() != "Code:":
            index += 1
            continue
        signature = header.group("signature").strip()
        body = []
        index += 2
        while index < len(lines):
            match = INSTRUCTION.match(lines[index])
            if not match:
                if not lines[index].strip():
                    index += 1
                    continue
                break
            body.append((int(match.group("offset")), match.group("opcode"),
                         (match.group("operand") or "").strip()))
            index += 1
        rows[signature] = body
    return rows


UNKNOWN = ("unknown",)
OPAQUE = ("opaque",)
VOID = ("void",)


def dedupe_rules(rules):
    """First occurrence wins; identical (when, event, …) rules collapse."""
    seen = set()
    out = []
    for rule in rules:
        key = json.dumps(rule, sort_keys=True, default=str)
        if key not in seen:
            seen.add(key)
            out.append(rule)
    return out

# The symbolic values the sound executor pushes. A tuple's first element is its
# tag; the tags the guard and rule readers understand are `event`, `null`,
# `const`, `randint`, `randfloat`, `call`, `sound_call`, `thisfield`,
# `staticfield`, `client_side`, `random_source`, `level`, `param` and `local`.
UNARY_BRANCH = {"ifeq", "ifne", "iflt", "ifgt", "ifle", "ifge",
                "ifnull", "ifnonnull"}
BINARY_BRANCH = {"if_icmpeq", "if_icmpne", "if_icmplt", "if_icmpge",
                 "if_icmpgt", "if_icmple", "if_acmpeq", "if_acmpne"}
CONDITIONAL = UNARY_BRANCH | BINARY_BRANCH | {"tableswitch", "lookupswitch"}
UNARY_CMP = {"ifeq": "eq", "ifne": "ne", "iflt": "lt", "ifle": "le",
             "ifgt": "gt", "ifge": "ge"}
BINARY_CMP = {"if_icmpeq": "eq", "if_icmpne": "ne", "if_icmplt": "lt",
              "if_icmpge": "ge", "if_icmpgt": "gt", "if_icmple": "le"}
CMP_FLIP = {"eq": "eq", "ne": "ne", "lt": "gt", "le": "ge",
            "gt": "lt", "ge": "le"}
ARITH = {"iadd", "ladd", "fadd", "dadd", "isub", "lsub", "fsub", "dsub",
         "imul", "lmul", "fmul", "dmul", "idiv", "ldiv", "fdiv", "ddiv",
         "irem", "lrem", "frem", "drem"}
CONVERSIONS = {"i2f", "i2d", "l2f", "l2d", "f2i", "f2d", "d2f", "d2i",
               "i2l", "i2b", "i2c", "i2s", "l2i", "f2l", "d2l"}
CMP_OPS = {"fcmpg", "fcmpl", "dcmpg", "dcmpl", "lcmp"}
ARRAY_LOADS = {"iaload", "laload", "faload", "daload", "aaload",
               "baload", "caload", "saload"}
ARRAY_STORES = {"iastore", "lastore", "fastore", "dastore", "aastore",
                "bastore", "castore", "sastore"}
DUP_OPS = {"dup", "dup_x1", "dup_x2", "dup2", "dup2_x1", "dup2_x2"}
POP_OPS = {"pop", "pop2"}


def local_slot_of(opcode, operand):
    """The local slot a load/store names: `aload_0` -> 0, `aload 3` -> 3."""
    if "_" in opcode:
        return int(opcode.rsplit("_", 1)[1])
    return int(operand) if operand and operand.split()[0].isdigit() else None


class SoundFacts:
    """The bytecode reader behind the `entity_sounds` artifact section.

    A tiny symbolic executor walks each sound member's javap body once per
    entity type: pushes become symbolic values, conditional branches split the
    path into guarded rules, and a `SoundEvent`-typed call on `this` recurses
    into the member it dispatches to, so an override that delegates to
    `super.getAmbientSound()` contributes the parent's rules rather than
    failing. Anything the reader cannot model is counted `opaque` and left
    out, never approximated.
    """

    def __init__(self, bytecode, mappings, obf):
        self.bytecode = bytecode
        self.mappings = mappings
        self.obf = obf
        self.named_to_obf = {named: klass for klass, named in mappings.classes.items()}
        self.sound_event_obf = self.named_to_obf[
            "net.minecraft.sounds.SoundEvent"]
        self.rows = {}
        self.member_index = {}
        self.named_index = {}
        self.budget = [0]
        self.sound_names = sound_event_names(bytecode, obf)
        self.sound_sources = sound_source_order(bytecode, mappings, obf)
        self._iface_cache = {}

    # -- class/member resolution -------------------------------------------

    def rows_of(self, owner):
        if owner not in self.rows:
            self.rows[owner] = member_rows(self.bytecode, owner)
        return self.rows[owner]

    def member_index_of(self, owner):
        if owner not in self.member_index:
            index = {}
            for signature in self.rows_of(owner):
                head = signature.split("(")[0].split()[-1]
                descriptor = signature_descriptor(signature)
                if descriptor is not None:
                    index[(head, descriptor)] = signature
            self.member_index[owner] = index
        return self.member_index[owner]

    def named_index_of(self, owner):
        """{(official name, obf descriptor): obf name} for one class's members."""
        if owner not in self.named_index:
            index = {}
            for obf_name, entries in self.mappings.methods.get(owner, {}).items():
                for entry in entries:
                    descriptor = field_descriptor(entry, self.named_to_obf)
                    if descriptor is not None:
                        index[(method_name(entry), descriptor)] = obf_name
            self.named_index[owner] = index
        return self.named_index[owner]

    def interfaces_of(self, klass):
        """The jar classes `klass` directly declares as interfaces.

        A class header's `implements` list and an interface header's `extends`
        list are the same fact in javap's spelling; `java.*` entries are not in
        this jar and end the walk.
        """
        if klass in self._iface_cache:
            return self._iface_cache[klass]
        found = []
        if "/" not in klass and self.bytecode.jar.has(klass + ".class"):
            named = self.mappings.named_class(klass) or klass
            try:
                header = class_header(self.bytecode, klass, named)
            except FactsError:
                header = None
            if header is not None:
                is_interface = re.search(
                    r"\binterface\s+" + re.escape(klass) + r"\b",
                    header) is not None
                match = re.search(
                    r"\b(?:implements|extends)\s+([^{}]+?)\s*\{?\s*$",
                    header) if is_interface else re.search(
                    r"\bimplements\s+([^{}]+?)\s*\{?\s*$", header)
                if match is not None:
                    found = [entry.strip() for entry in
                             match.group(1).split(",") if entry.strip()]
        found = [entry for entry in found
                 if "/" not in entry
                 and self.bytecode.jar.has(entry + ".class")]
        self._iface_cache[klass] = found
        return found

    def field_name(self, owner, obf_name):
        """The mapped name of a field, walking the superclass chain.

        javap prints the *static* owner of a `getfield`, which is the class
        the access is written against — `Wolf.random` prints as `cgh.ah`
        although `Entity` declares it, exactly like `virtual_member`'s
        method case.
        """
        klass = owner
        seen = set()
        while klass is not None and klass not in seen:
            seen.add(klass)
            named = self.mappings.try_named_field(klass, obf_name)
            if named is not None:
                return named
            klass = parent_class(self.bytecode, self.mappings, klass)
        return None

    def member_name(self, owner, member, descriptor):
        """`official_name` across superclasses *and* interfaces.

        `virtual_member` walks only the superclass chain, but a call like
        `Wolf.isAngry()` resolves to `NeutralMob.isAngry`, an interface the
        chain never enters. JVM resolution checks the class chain first and
        the interfaces second, so the same order is kept here: a superclass
        declaration still wins over an interface one.
        """
        name = virtual_member(self.bytecode, self.mappings, owner, member,
                              descriptor)
        if name is not None:
            return name
        seen_classes = set()
        queue = []
        klass = owner
        while klass is not None and klass not in seen_classes:
            seen_classes.add(klass)
            queue.extend(self.interfaces_of(klass))
            klass = parent_class(self.bytecode, self.mappings, klass)
        seen_interfaces = set()
        while queue:
            interface = queue.pop(0)
            if interface in seen_interfaces:
                continue
            seen_interfaces.add(interface)
            name = self.mappings.try_overload_name(interface, member,
                                                   descriptor)
            if name is not None:
                return name
            queue.extend(self.interfaces_of(interface))
        return None

    def resolve_member(self, klass, name, descriptor_named):
        """(declaring owner, signature, rows) of `name(desc)` on klass's chain."""
        want = named_descriptor_to_obf(descriptor_named, self.named_to_obf)
        if want is None:
            return None
        current = klass
        while current is not None:
            obf_name = self.named_index_of(current).get((name, want))
            if obf_name is not None:
                signature = self.member_index_of(current).get(
                    (obf_name, want))
                if signature is not None:
                    return (current, signature,
                            self.rows_of(current)[signature])
            current = parent_class(self.bytecode, self.mappings, current)
        return None

    def resolve_obf_member(self, klass, obf_name, obf_descriptor):
        """The same resolution keyed on the obf name+descriptor a call prints."""
        current = klass
        while current is not None:
            signature = self.member_index_of(current).get(
                (obf_name, obf_descriptor))
            if signature is not None:
                return current, signature, self.rows_of(current)[signature]
            current = parent_class(self.bytecode, self.mappings, current)
        return None

    # -- symbolic execution --------------------------------------------------

    @staticmethod
    def branch_target(operand, index_of):
        match = re.match(r"\s*(\d+)", operand or "")
        if match is None:
            return None
        return index_of.get(int(match.group(1)))

    @staticmethod
    def copy_state(state):
        return {"locals": dict(state["locals"]), "stack": list(state["stack"])}

    @staticmethod
    def guard_and(a, b):
        if a is None:
            return b
        if b is None:
            return a
        parts = []
        seen = set()
        for guard in (a, b):
            items = guard["all"] if isinstance(guard, dict) \
                and set(guard) == {"all"} else [guard]
            for part in items:
                key = json.dumps(part, sort_keys=True, default=str)
                if key not in seen:
                    seen.add(key)
                    parts.append(part)
        return parts[0] if len(parts) == 1 else {"all": parts}

    @staticmethod
    def guard_preds(guard, positive, negative):
        """Collect `{"pred": n}` / `{"not": {"pred": n}}` leaves of a guard.

        Only conjunctive structure is walked: `all` recurses, `not` flips the
        polarity of a bare pred, and anything else (`any`, field compares,
        random gates) is opaque to the contradiction check rather than
        approximated.
        """
        if not isinstance(guard, dict):
            return
        if set(guard) == {"all"}:
            for part in guard["all"]:
                SoundFacts.guard_preds(part, positive, negative)
        elif set(guard) == {"not"}:
            inner = guard["not"]
            if isinstance(inner, dict) and set(inner) == {"pred"}:
                negative.add(inner["pred"])
            elif isinstance(inner, dict) and set(inner) == {"not"} \
                    and isinstance(inner["not"], dict) \
                    and set(inner["not"]) == {"pred"}:
                positive.add(inner["not"]["pred"])
        elif set(guard) == {"pred"}:
            positive.add(guard["pred"])

    @classmethod
    def guard_dead(cls, guard):
        """True when a conjunctive guard demands `pred` and `not pred`.

        Merging a child's guards with a delegated `super.` getter's rules
        can ask for `isBaby` and `not isBaby` on one path; vanilla can never
        take it, so the rule is dropped instead of shipped dead.
        """
        if not isinstance(guard, dict):
            return False
        positive, negative = set(), set()
        cls.guard_preds(guard, positive, negative)
        return bool(positive & negative)

    @staticmethod
    def guard_not(guard):
        if guard is None:
            return {"const": False}
        if not isinstance(guard, dict):
            return {"not": guard}
        if set(guard) == {"not"}:
            return guard["not"]
        if set(guard) == {"all"}:
            return {"any": [SoundFacts.guard_not(g) for g in guard["all"]]}
        if set(guard) == {"any"}:
            return {"all": [SoundFacts.guard_not(g) for g in guard["any"]]}
        if "const" in guard:
            return {"const": not guard["const"]}
        return {"not": guard}

    @staticmethod
    def sym_json(value):
        """A compact JSON-able description of a symbolic value."""
        if not isinstance(value, tuple):
            return None
        tag = value[0]
        if tag == "const":
            return value[1]
        if tag == "event":
            return value[1]
        if tag == "null":
            return None
        if tag == "randint":
            return {"random_int": value[1]}
        if tag == "randfloat":
            return {"random_float": True}
        if tag == "call":
            return {"call": value[1]}
        if tag == "thisfield":
            return {"field": value[1]}
        if tag == "staticfield":
            named = value[3] if len(value) > 3 else None
            return {"field": named if named else f"{value[1]}.{value[2]}"}
        if tag == "sound_source":
            return {"sound_source": value[1]}
        if tag == "client_side":
            return {"client_side": True}
        if tag == "level":
            return {"level": True}
        if tag == "random_source":
            return {"random": True}
        if tag == "param":
            return {"param": value[1]}
        if tag == "local":
            return {"local": value[1]}
        if tag == "sound_call":
            return {"sound_call": value[4]}
        if tag == "this":
            return {"this": True}
        return {"opaque": tag}

    def official_name(self, opcode, owner, member, descriptor):
        """The mapped name of one call, or None when it does not resolve."""
        if owner.startswith("java.") or owner.startswith("java/"):
            # JDK members are not obfuscated: the printed name is the name.
            return member
        if "/" in owner or not self.bytecode.jar.has(owner + ".class"):
            return None
        if opcode == "invokestatic":
            return self.mappings.try_overload_name(owner, member, descriptor)
        return self.member_name(owner, member, descriptor)

    @staticmethod
    def random_call(descriptor, args):
        """The `RandomSource` method a descriptor names, or UNKNOWN.

        The pinned mappings drop every member line without a line-number
        prefix, which is exactly where `nextInt`/`nextFloat` live, so the
        name cannot be resolved — but the interface's descriptor contract is
        itself the fact: `(I)I` on `RandomSource` is `nextInt(int)`.
        """
        if descriptor in ("(I)I", "()I", "(II)I"):
            bound = args[0][1] if descriptor == "(I)I" and args \
                and args[0][0] == "const" else None
            return ("randint", bound)
        if descriptor in ("()F", "()D"):
            return ("randfloat",)
        if descriptor == "()Z":
            return ("randbool",)
        return UNKNOWN

    def call_value(self, opcode, operand, state, owner, dispatch, depth,
                   guard, calls):
        """Push the symbolic result of one invoke* instruction.

        `calls`, when given, collects the `(guard, kind, args)` of every
        `Entity.playSound` overload the body makes — that is the step reader's
        whole input. SoundEvent-returning calls are tagged `sound_call` so the
        rule reader can recurse into them.
        """
        reference = call_ref(operand, owner)
        if reference is None:
            return UNKNOWN
        call_owner, member, descriptor = reference
        argc = len(descriptor_tokens(descriptor))
        if len(state["stack"]) < argc + (0 if opcode == "invokestatic" else 1):
            return UNKNOWN
        args = [state["stack"].pop() for _ in range(argc)][::-1]
        receiver = None if opcode == "invokestatic" else state["stack"].pop()
        is_void = descriptor.endswith(")V")
        if receiver == ("random_source",):
            result = self.random_call(descriptor, args)
            if result is not UNKNOWN:
                return VOID if is_void else result
        name = self.official_name(opcode, call_owner, member, descriptor)
        returns_sound = descriptor.endswith(")L" + self.sound_event_obf + ";")
        if returns_sound:
            kind = ("this" if receiver == ("this",)
                    else "super" if opcode == "invokespecial" else "other")
            return ("sound_call", opcode, call_owner, member, descriptor,
                    kind, name)
        # The two Entity.playSound overloads step bodies call:
        # `a(Lavo;FF)V` is the entity vocalisation, `a(Ldnm;)V` asks for the
        # stepped block's own SoundType (the block-sound lane's fact).
        if calls is not None and receiver == ("this",) and name == "playSound":
            if descriptor == "(L" + self.sound_event_obf + ";FF)V" \
                    and len(args) == 3:
                calls.append((guard, "entity", tuple(args)))
                return VOID
            if descriptor == f"(L{self.obf['sound_type']};)V":
                calls.append((guard, "block", tuple(args)))
                return VOID
        if is_void:
            return VOID
        return ("call", name, argc, descriptor.rsplit(")", 1)[-1],
                self.sym_json(receiver),
                [self.sym_json(arg) for arg in args])

    def apply_instruction(self, state, opcode, operand, owner, dispatch,
                          depth, guard, calls):
        """One non-branch instruction's effect on the symbolic state.

        Returns False when the instruction ends the path (return/throw) or
        cannot be modelled; the caller then records an opaque exit.
        """
        stack = state["stack"]
        locals_ = state["locals"]

        def push(value):
            stack.append(value)

        def pop():
            return stack.pop() if stack else UNKNOWN

        if opcode in ICONST:
            push(("const", ICONST[opcode]))
        elif opcode in ("bipush", "sipush"):
            digits = operand.split()[0] if operand else ""
            push(("const", int(digits)) if re.fullmatch(r"-?\d+", digits)
                 else UNKNOWN)
        elif opcode in FCONST:
            push(("const", FCONST[opcode]))
        elif opcode in DCONST:
            push(("const", DCONST[opcode]))
        elif opcode in ("ldc", "ldc_w", "ldc2_w"):
            value = pushed_value((opcode, operand))
            if value is None:
                push(UNKNOWN)
            elif value[0] == "string":
                push(("string", value[1]))
            else:
                push(("const", value[1]))
        elif opcode == "aconst_null":
            push(("null",))
        elif opcode.startswith(("aload", "iload", "fload", "lload", "dload")):
            slot = local_slot_of(opcode, operand)
            if slot is None:
                push(UNKNOWN)
            elif opcode.startswith("aload"):
                push(locals_.get(slot, ("this",) if slot == 0
                                 else ("local", slot)))
            else:
                push(locals_.get(slot, ("numlocal", slot)))
        elif opcode.startswith(("astore", "istore", "fstore", "lstore",
                                "dstore")):
            slot = local_slot_of(opcode, operand)
            if slot is not None:
                locals_[slot] = pop()
            else:
                pop()
        elif opcode in POP_OPS:
            pop()
            if opcode == "pop2":
                pop()
        elif opcode in DUP_OPS:
            if not stack:
                return False
            if opcode == "dup":
                stack.append(stack[-1])
            elif opcode == "dup_x1" and len(stack) >= 2:
                stack.insert(-2, stack[-1])
            elif opcode == "dup_x2" and len(stack) >= 3:
                stack.insert(-3, stack[-1])
            elif opcode == "dup2":
                stack.extend(stack[-2:])
            elif opcode == "dup2_x1" and len(stack) >= 3:
                stack[-3:-3] = stack[-2:]
            elif opcode == "dup2_x2" and len(stack) >= 4:
                stack[-4:-4] = stack[-2:]
            else:
                return False
        elif opcode == "iinc":
            parts = operand.split(",")
            slot = int(parts[0].strip()) if parts and \
                parts[0].strip().isdigit() else None
            delta = int(parts[1].strip()) if len(parts) > 1 and \
                parts[1].strip().lstrip("-").isdigit() else 0
            if slot is not None and locals_.get(slot, UNKNOWN)[0] == "const":
                locals_[slot] = ("const", locals_[slot][1] + delta)
            elif slot is not None:
                locals_[slot] = ("numlocal", slot)
        elif opcode in ARRAY_LOADS:
            pop()
            pop()
            push(UNKNOWN)
        elif opcode in ARRAY_STORES:
            pop()
            pop()
            pop()
        elif opcode in CMP_OPS:
            right = pop()
            left = pop()
            push(("fcmp", left, right))
        elif opcode in CONVERSIONS:
            value = pop()
            if value[0] == "const" and isinstance(value[1], (int, float)):
                push(("const", float(value[1])))
            else:
                push(("cast", opcode, value))
        elif opcode in ARITH or opcode in ("ineg", "lneg", "fneg", "dneg"):
            if opcode.endswith("neg"):
                value = pop()
                if value[0] == "const" and isinstance(value[1], (int, float)):
                    push(("const", -value[1]))
                else:
                    push(("arith", opcode, value, None))
            else:
                right = pop()
                left = pop()
                if left[0] == "const" and right[0] == "const" \
                        and isinstance(left[1], (int, float)) \
                        and isinstance(right[1], (int, float)) \
                        and opcode not in ("idiv", "irem", "ldiv", "lrem"):
                    push(("const", self.fold_arith(opcode, left[1], right[1])))
                else:
                    push(("arith", opcode, left, right))
        elif opcode == "getfield":
            receiver = pop()
            reference = field_ref(operand, owner)
            if reference is None:
                push(UNKNOWN)
            else:
                field_owner, field_name = reference
                named = self.field_name(field_owner, field_name)
                if receiver == ("this",) and named == "random":
                    push(("random_source",))
                elif receiver == ("this",) and named == "level":
                    push(("level",))
                elif receiver == ("level",) and named == "isClientSide":
                    push(("client_side",))
                elif receiver == ("this",):
                    push(("thisfield", named or field_name))
                else:
                    push(("fieldof", self.sym_json(receiver),
                          named or field_name))
        elif opcode == "putfield":
            pop()
            pop()
        elif opcode == "getstatic":
            reference = field_ref(operand, owner)
            if reference is not None and reference[0] == self.obf["sound_events"]:
                name = self.sound_names.get(reference[1])
                push(("event", name) if name is not None else UNKNOWN)
            elif reference is not None and reference[0] == self.obf["sound_source"]:
                push(("sound_source",
                      self.field_name(reference[0], reference[1])))
            elif reference is not None:
                push(("staticfield", reference[0], reference[1],
                      self.field_name(reference[0], reference[1])))
            else:
                push(UNKNOWN)
        elif opcode == "putstatic":
            pop()
        elif opcode == "new" or opcode in ("anewarray", "newarray",
                                           "multianewarray"):
            pop()
            push(("new",))
        elif opcode == "checkcast":
            pass
        elif opcode == "instanceof":
            pop()
            push(UNKNOWN)
        elif opcode == "athrow":
            return False
        elif opcode in ("nop", "nop2"):
            pass
        elif opcode in ("monitorenter", "monitorexit"):
            pass
        elif opcode.startswith("invoke"):
            result = self.call_value(opcode, operand, state, owner, dispatch,
                                     depth, guard, calls)
            if not (isinstance(result, tuple) and result == VOID):
                push(result)
        else:
            # Unmodelled instruction: push an unknown so dependent values go
            # opaque instead of the walk dying on a missing stack slot.
            if opcode in ("invokevirtual", "invokespecial", "invokeinterface",
                          "invokestatic"):
                pass
            else:
                push(UNKNOWN)
        return True

    @staticmethod
    def fold_arith(opcode, left, right):
        if opcode.endswith("add"):
            return left + right
        if opcode.endswith("sub"):
            return left - right
        if opcode.endswith("mul"):
            return left * right
        if opcode.endswith("div"):
            return left / right if right else 0.0
        if opcode.endswith("rem"):
            return left % right if right else 0.0
        return 0.0

    def compare_guard(self, left, op, right):
        """The guard-json for `left <op> right`, or OPAQUE when unmodelled."""
        if isinstance(left, tuple) and left and left[0] == "fcmp" \
                and isinstance(right, tuple) and right[0] == "const" \
                and right[1] == 0:
            # `fcmpg`/`fcmpl` pushes -1/0/1; the branch tests that against 0,
            # which is the float compare of its two operands.
            inner = {"eq": "eq", "ne": "ne", "lt": "lt", "le": "le",
                     "gt": "gt", "ge": "ge"}[op]
            return self.compare_guard(left[1], inner, left[2])
        if isinstance(left, tuple) and left[0] == "randint":
            if isinstance(right, tuple) and right[0] == "const" \
                    and isinstance(right[1], (int, float)):
                return {"random_int": left[1], "cmp": op, "value": right[1]}
            return OPAQUE
        if isinstance(left, tuple) and left[0] == "randbool":
            if isinstance(right, tuple) and right[0] == "const" \
                    and right[1] in (0, 1):
                return {"random_bool": True, "cmp": op, "value": right[1]}
            return OPAQUE
        if isinstance(right, tuple) and right[0] in ("randint", "randbool") \
                and isinstance(left, tuple) and left[0] == "const":
            flipped = self.compare_guard(right, CMP_FLIP[op], left)
            return flipped
        if isinstance(left, tuple) and left[0] == "randfloat":
            if isinstance(right, tuple) and right[0] == "const":
                return {"random_float": True, "cmp": op, "value": right[1]}
            return OPAQUE
        if isinstance(left, tuple) and left[0] == "call":
            name, argc, rettype = left[1], left[2], left[3]
            args = left[5] if len(left) > 5 else []
            on = left[4] if len(left) > 4 else None
            if on == {"this": True}:
                on = None
            if isinstance(right, tuple) and right[0] == "const":
                if argc == 0 and rettype == "Z" and right[1] == 0 \
                        and op in ("eq", "ne"):
                    pred = {"pred": name}
                    if on is not None:
                        pred["on"] = on
                    return pred if op == "ne" else {"not": pred}
                if argc == 0:
                    return {"call": name, "cmp": op, "value": right[1]}
                pred = {"pred": name, "args": args, "cmp": op,
                        "value": right[1]}
                if on is not None:
                    pred["on"] = on
                return pred
            return OPAQUE
        if isinstance(right, tuple) and right[0] == "call" \
                and isinstance(left, tuple) and left[0] == "const":
            flipped = self.compare_guard(right, CMP_FLIP[op], left)
            return flipped
        if isinstance(left, tuple) and left[0] == "const" \
                and isinstance(right, tuple) and right[0] == "const":
            return {"const": self.fold_compare(left[1], op, right[1])}
        if isinstance(left, tuple) and left[0] == "client_side" \
                and isinstance(right, tuple) and right[0] == "const" \
                and right[1] == 0:
            # `level.isClientSide == false` is the server side: always true
            # here, `== true` never fires.
            return {"side": "server" if op == "eq" else "client"}
        if isinstance(left, tuple) and left[0] in ("thisfield", "staticfield",
                                                  "fieldof"):
            return {"field_cmp": self.sym_json(left), "cmp": op,
                    "value": self.sym_json(right)}
        return OPAQUE

    @staticmethod
    def fold_compare(left, op, right):
        try:
            if op == "eq":
                return left == right
            if op == "ne":
                return left != right
            if op == "lt":
                return left < right
            if op == "le":
                return left <= right
            if op == "gt":
                return left > right
            if op == "ge":
                return left >= right
        except TypeError:
            return False
        return False

    def condition(self, opcode, args):
        """The guard-json for one conditional branch being TAKEN."""
        if opcode in ("ifnull", "ifnonnull"):
            value = args[0]
            if isinstance(value, tuple) and value[0] == "null":
                return {"const": opcode == "ifnonnull"}
            return {"null_check": self.sym_json(value)}
        if opcode in UNARY_BRANCH:
            return self.compare_guard(args[0], UNARY_CMP[opcode],
                                      ("const", 0))
        if opcode.startswith("if_acmp"):
            return OPAQUE
        return self.compare_guard(args[0], BINARY_CMP[opcode], args[1])

    # -- rule extraction ------------------------------------------------------

    def walk(self, rows, index_of, owner, dispatch, pc, state, guard,
             exits, calls, depth):
        """Depth-first symbolic execution; appends (guard, value) exits.

        `exits` collects `(guard, return-value)` for value methods and is
        unused for `void` ones; `calls` collects step `playSound` sites when
        the caller wants them.
        """
        while True:
            if self.budget[0] <= 0 or pc is None or pc < 0 or pc >= len(rows):
                exits.append((guard, OPAQUE))
                return
            self.budget[0] -= 1
            _offset, opcode, operand = rows[pc]
            following = pc + 1
            if opcode in RETURN_OPCODES:
                if opcode == "return":
                    exits.append((guard, VOID))
                else:
                    exits.append((guard, state["stack"].pop()
                                  if state["stack"] else UNKNOWN))
                return
            if opcode == "goto":
                target = self.branch_target(operand, index_of)
                if target is None:
                    exits.append((guard, OPAQUE))
                    return
                pc = target
                continue
            if opcode in CONDITIONAL:
                if opcode in ("tableswitch", "lookupswitch"):
                    exits.append((guard, OPAQUE))
                    return
                count = 2 if opcode in BINARY_BRANCH else 1
                if len(state["stack"]) < count:
                    exits.append((guard, OPAQUE))
                    return
                args = [state["stack"].pop() for _ in range(count)][::-1]
                cond = self.condition(opcode, args)
                if cond is OPAQUE:
                    exits.append((guard, OPAQUE))
                    return
                target = self.branch_target(operand, index_of)
                if target is None:
                    exits.append((guard, OPAQUE))
                    return
                # The fallthrough is the condition-false path and is explored
                # first so the deepest else lands last in the rule list.
                self.walk(rows, index_of, owner, dispatch, following,
                          self.copy_state(state),
                          self.guard_and(guard, self.guard_not(cond)),
                          exits, calls, depth)
                self.walk(rows, index_of, owner, dispatch, target, state,
                          self.guard_and(guard, cond), exits, calls, depth)
                return
            if not self.apply_instruction(state, opcode, operand, owner,
                                          dispatch, depth, guard, calls):
                exits.append((guard, OPAQUE))
                return
            pc = following

    def ret_event(self, value, dispatch, depth):
        """The SoundEvent name one return value resolves to, or None."""
        if not isinstance(value, tuple):
            return None
        if value[0] == "event":
            return value[1]
        if value[0] == "null":
            return None
        if value[0] == "sound_call":
            sub = self.resolve_sound_call(value, dispatch, depth + 1)
            if sub is not None:
                return sub.get("otherwise")
        return None

    def resolve_sound_call(self, value, dispatch, depth):
        """The rules-dict of the member a `sound_call` dispatches to."""
        if depth > 4 or not isinstance(value, tuple) \
                or value[0] != "sound_call":
            return None
        _opcode, _call_owner, obf_name, obf_descriptor, kind, _name = \
            value[1], value[2], value[3], value[4], value[5], value[6]
        if kind == "this":
            found = self.resolve_obf_member(dispatch, obf_name, obf_descriptor)
        elif kind == "super":
            found = self.resolve_obf_member(value[2], obf_name, obf_descriptor)
        else:
            return None
        if found is None:
            return None
        owner, _signature, rows = found
        return self.value_rules(rows, owner, dispatch, depth + 1)

    def value_rules(self, rows, owner, dispatch, depth=0):
        """{rules, otherwise, opaque} for one `SoundEvent`-returning body."""
        index_of = {offset: index for index, (offset, _, _)
                    in enumerate(rows)}
        state = {"locals": {0: ("this",)}, "stack": [], "operand": ""}
        exits = []
        calls = []
        self.walk(rows, index_of, owner, dispatch, 0, state, None,
                  exits, calls, depth)
        rules = []
        opaque = 0
        for guard, value in exits:
            expanded = self.rule_for_value(value, guard, dispatch, depth)
            if expanded is None:
                opaque += 1
            else:
                rules.extend(rule for rule in expanded
                             if not self.guard_dead(rule["when"]))
        otherwise = self.fallback_event(rows, index_of, owner, dispatch, depth)
        return {"rules": dedupe_rules(rules), "otherwise": otherwise,
                "opaque": opaque}

    def rule_for_value(self, value, guard, dispatch, depth):
        """The (guard, event) rules one return value contributes."""
        if not isinstance(value, tuple):
            return None
        if value[0] == "event":
            return [{"when": guard, "event": value[1]}]
        if value[0] == "null":
            return [{"when": guard, "event": None}]
        if value[0] == "sound_call":
            sub = self.resolve_sound_call(value, dispatch, depth + 1)
            if sub is None:
                return None
            out = []
            for rule in sub["rules"]:
                merged = self.guard_and(guard, rule["when"])
                if not self.guard_dead(merged):
                    out.append({"when": merged, "event": rule["event"]})
            if sub.get("otherwise") is not None or sub["rules"]:
                out.append({"when": guard, "event": sub.get("otherwise")})
            return out
        return None

    def fallback_event(self, rows, index_of, owner, dispatch, depth):
        """The event the all-branch-targets path returns — the vanilla else."""
        pc = 0
        state = {"locals": {0: ("this",)}, "stack": [], "operand": ""}
        visited = set()
        while pc is not None and 0 <= pc < len(rows) and pc not in visited:
            visited.add(pc)
            _offset, opcode, operand = rows[pc]
            if opcode in RETURN_OPCODES:
                if opcode == "return":
                    return None
                return self.ret_event(state["stack"][-1]
                                      if state["stack"] else UNKNOWN,
                                      dispatch, depth)
            if opcode == "goto" or opcode in CONDITIONAL:
                if opcode in ("tableswitch", "lookupswitch"):
                    return None
                pc = self.branch_target(operand, index_of)
                continue
            if not self.apply_instruction(state, opcode, operand, owner,
                                          dispatch, depth, None, None):
                return None
            pc += 1
        return None

    # -- per-member facts -----------------------------------------------------

    def const_facts(self, rows, owner, dispatch):
        """The single constant a `()F`/`()I`/`()Lavq;` body returns, or None."""
        index_of = {offset: index for index, (offset, _, _)
                    in enumerate(rows)}
        state = {"locals": {0: ("this",)}, "stack": [], "operand": ""}
        exits = []
        calls = []
        self.walk(rows, index_of, owner, dispatch, 0, state, None,
                  exits, calls, 0)
        values = set()
        for _guard, value in exits:
            if isinstance(value, tuple) and value[0] == "const" \
                    and isinstance(value[1], (int, float)) \
                    and not isinstance(value[1], bool):
                values.add(value[1])
            elif isinstance(value, tuple) and value[0] == "sound_source" \
                    and value[1]:
                values.add(value[1])
            else:
                return None
        if len(values) != 1:
            return None
        return next(iter(values))

    def voice_pitch_fact(self, rows, owner, dispatch):
        """`getVoicePitch`: a constant, the LivingEntity jitter, or None.

        `LivingEntity.fb()` is the one non-constant the hierarchy shares: baby
        mobs pitch `1.5 + (r1-r2)*0.2`, adults `1.0 + (r1-r2)*0.2` with two
        `nextFloat` draws. The numbers are read off the body rather than
        written down, so a jar that moves the formula moves the artifact.
        """
        index_of = {offset: index for index, (offset, _, _)
                    in enumerate(rows)}
        state = {"locals": {0: ("this",)}, "stack": [], "operand": ""}
        exits = []
        calls = []
        self.walk(rows, index_of, owner, dispatch, 0, state, None,
                  exits, calls, 0)
        values = set()
        for _guard, value in exits:
            if isinstance(value, tuple) and value[0] == "const" \
                    and isinstance(value[1], (int, float)):
                values.add(value[1])
            else:
                values = None
                break
        if values is not None and len(values) == 1:
            return next(iter(values))
        if owner == self.obf["living_entity"]:
            floats = []
            for _offset, opcode, operand in rows:
                value = pushed_value((opcode, operand))
                if value is not None and value[0] == "float":
                    floats.append(value[1])
                elif opcode in FCONST:
                    floats.append(FCONST[opcode])
            baby = next((v for v in floats if v == 1.5), None)
            jitter = next((v for v in floats if v == 0.2), None)
            if baby is not None and jitter is not None:
                return {"baby": baby, "adult": 1.0, "jitter": jitter}
        return None

    def step_facts(self, found, dispatch):
        """The `playStepSound` overrides: guarded entity-step rules."""
        owner, _signature, rows = found
        index_of = {offset: index for index, (offset, _, _)
                    in enumerate(rows)}
        state = {"locals": {0: ("this",), 1: ("param", 1),
                            2: ("param", 2)}, "stack": [], "operand": ""}
        exits = []
        calls = []
        self.walk(rows, index_of, owner, dispatch, 0, state, None,
                  exits, calls, 0)
        rules = []
        block_sounds = 0
        opaque = 0
        for guard, kind, args in calls:
            if kind == "block":
                block_sounds += 1
                continue
            if len(args) != 3:
                opaque += 1
                continue
            event = self.step_event(args[0], dispatch)
            if event is OPAQUE:
                opaque += 1
                continue
            rule = {"when": guard, "event": event,
                    "volume": self.step_number(args[1]),
                    "pitch": self.step_number(args[2])}
            if not self.guard_dead(guard):
                rules.append(rule)
        rules = dedupe_rules(rules)
        # The walk explores the fallthrough (else) side last, so the final
        # rule's event is the path vanilla reaches when no guard holds — the
        # step reader's `otherwise`.
        otherwise = rules[-1]["event"] if rules else None
        return {"rules": rules, "otherwise": otherwise,
                "block_sounds": block_sounds, "opaque": opaque}

    def step_event(self, value, dispatch):
        """The SoundEvent name a step call's first argument resolves to."""
        if not isinstance(value, tuple):
            return OPAQUE
        if value[0] == "event":
            return value[1]
        if value[0] == "sound_call":
            sub = self.resolve_sound_call(value, dispatch, 1)
            if sub is not None:
                return sub.get("otherwise")
        if value[0] == "local":
            return OPAQUE
        return OPAQUE

    def step_number(self, value):
        """A step volume/pitch argument's shape.

        A bare number, `"block"` when the body forwards the stepped
        `SoundType`'s own getter, `{"block_scale": f}` for vanilla's
        `soundType.getVolume() * 0.15` shape, `{"block_bias": f}` for an
        additive constant, or None when the body computes something else.
        """
        if not isinstance(value, tuple):
            return None
        if value[0] == "const" and isinstance(value[1], (int, float)):
            return value[1]
        if value[0] == "cast" and len(value) == 3:
            inner = self.step_number(value[2])
            return inner if not isinstance(inner, dict) else inner
        if value[0] == "call" and value[1] in ("getVolume", "getPitch"):
            return "block"
        if value[0] == "arith" and len(value) == 4:
            opcode, left, right = value[1], value[2], value[3]
            left_num = left[0] == "const" \
                and isinstance(left[1], (int, float))
            right_num = right[0] == "const" \
                and isinstance(right[1], (int, float))
            left_block = self.step_number(left) == "block"
            right_block = self.step_number(right) == "block"
            if opcode in ("fmul", "dmul"):
                if left_block and right_num:
                    return {"block_scale": right[1]}
                if right_block and left_num:
                    return {"block_scale": left[1]}
            if opcode in ("fadd", "dadd", "fsub", "dsub"):
                if left_block and right_num:
                    return {"block_bias": right[1]}
                if right_block and left_num:
                    return {"block_bias": -left[1] \
                        if opcode in ("fsub", "dsub") else left[1]}
        return None


def entity_sounds(bytecode, mappings, obf, types):
    """Every registered entity type's sound members, resolved per class chain.

    The row shape mirrors what the runtime needs: `sound_source` is the
    `SoundSource` enum name `getSoundSource` returns, `sound_volume` and
    `voice_pitch` feed `makeSound`, `ambient_interval` paces the
    `ambientSoundTime` countdown, and `ambient`/`hurt`/`death`/`step` carry the
    guarded `SoundEvent` rules the getters and `playStepSound` bodies resolve
    to. A member the class chain does not declare answers None, which is the
    honest "this entity does not vocalise that way" — `Mob.getAmbientSound`
    itself returns null.
    """
    facts = SoundFacts(bytecode, mappings, obf)
    facts.budget[0] = 40000
    rows = {}
    for row in types:
        klass = facts.named_to_obf.get(row.get("entity_class"))
        if not klass:
            continue
        entry = {}
        for key, name, descriptor in SOUND_MEMBERS:
            found = facts.resolve_member(klass, name, descriptor)
            if found is None:
                entry[key] = None
                continue
            owner, _signature, body = found
            if key in ("sound_volume", "ambient_interval", "sound_source"):
                entry[key] = facts.const_facts(body, owner, klass)
            elif key == "voice_pitch":
                entry[key] = facts.voice_pitch_fact(body, owner, klass)
            else:
                entry[key] = facts.value_rules(body, owner, klass)
        step = facts.resolve_member(klass, *SOUND_STEP_MEMBER)
        entry["step"] = (facts.step_facts(step, klass)
                         if step is not None else None)
        rows[row["id"]] = entry
    return {"sound_sources": facts.sound_sources, "types": rows}


# --- assembly --------------------------------------------------------------

def build(jar_path, mappings_path, pack=None):
    payload = Path(jar_path).read_bytes()
    jar = Jar(payload)
    facts = {
        "format": SCHEMA_FORMAT,
        "minecraft": MC_VERSION,
        "jar_sha1": CLIENT_JAR_SHA1,
        "generated_by": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "about": (
            "World facts the 1.21.1 jar itself carries: per-biome effects colours and "
            "climate, the map decoration table with its sprite and record flags, every "
            "entity type's dimensions, category, fire immunity, client tracking range, "
            "sync interval, attribute supplier health and despawn/persistence/pickup "
            "behaviour, the mob variant registries and enums in registration order, "
            "every entity renderer's shadow radius and default texture, every "
            "creative tab's ordered item list, every spawn placement registration "
            "with its predicate, and every finalizeSpawn override with the baby rule "
            "it establishes. "
            "`derivation` names the tier of every section: `resource` reads jar members "
            "only, `bytecode` disassembles the jar's classes with javap and resolves "
            "them through the pinned official mappings. Nothing here is copied from "
            "another implementation or from memory."),
        "biome_visuals": None,
        "trim_patterns": None,
        "particle_definitions": None,
        "derivation": DERIVATION,
    }
    visuals, pack_state = biome_visuals(jar, pack)
    facts["biome_visuals"] = visuals
    facts["trim_patterns"] = trim_patterns(jar)
    facts["particle_definitions"] = particle_definitions(jar)
    if mappings_path is None:
        for section in BYTECODE_SECTIONS:
            facts[section] = {"unavailable": "bytecode tier skipped (--no-mappings)"}
        return facts, pack_state
    mappings = Mappings(Path(mappings_path).read_text())
    facts["mappings_sha256"] = sha256_file(mappings_path)
    facts["obf"] = resolve_classes(mappings)
    work = Path(tempfile.mkdtemp(prefix="mc-world-facts-",
                                 dir=os.environ.get("TMPDIR") or tempfile.gettempdir()))
    try:
        bytecode = Bytecode(payload, work)
        obf = facts["obf"]
        facts["map_decorations"] = map_decorations(bytecode, mappings, obf)
        types = entity_types(bytecode, mappings, obf)
        facts["entity_types"] = entity_behaviour(bytecode, mappings, obf, types)
        facts["mob_variants"] = mob_variants(bytecode, mappings, obf)
        shadows, textures = entity_renderer_facts(bytecode, mappings, obf)
        facts["entity_shadow_radii"] = shadows
        facts["entity_default_textures"] = textures
        facts["creative_tabs"] = creative_tabs(bytecode, mappings, obf)
        identifiers = entity_registration_ids(bytecode, mappings, obf)
        facts["spawn_placements"] = spawn_placements(bytecode, mappings, obf,
                                                     identifiers)
        facts["finalize_spawn"] = finalize_spawn(bytecode, mappings, obf, types)
        facts["experience_orb_icon_thresholds"] = experience_orb_icon_thresholds(
            bytecode, mappings, obf)
        facts["entity_sounds"] = entity_sounds(bytecode, mappings, obf, types)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    return facts, pack_state


def render(facts):
    return json.dumps(facts, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def pin_body(facts, rendered):
    """The tracked digest manifest: what the generator must reproduce."""
    return {
        "artifact": ASSET.relative_to(ROOT).as_posix(),
        "artifact_bytes": len(rendered.encode()),
        "artifact_sha256": hashlib.sha256(rendered.encode()).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": SCHEMA_FORMAT,
        "jar_sha1": facts["jar_sha1"],
        "mappings_sha256": facts.get("mappings_sha256"),
        "minecraft": facts["minecraft"],
        "note": ("Digests only: the generated artifact itself is a local output that "
                 ".gitignore keeps out of the index, the same as every other "
                 "assets/**/*_1211* table. tools/vanilla_world_facts.py --verify "
                 "regenerates from the pinned jar and fails when either the artifact "
                 "or this manifest no longer matches the generator."),
    }


def verify(tracked_text, facts, skip=()):
    """Compare regenerated facts with the tracked artifact, section by section."""
    tracked = json.loads(tracked_text)
    differing = [section for section in sorted(facts)
                 if section not in skip and tracked.get(section) != facts[section]]
    for section in differing:
        print(f"section {section} differs from the tracked artifact", file=sys.stderr)
    return 0 if not differing else 1


def validate(facts):
    """Invariants that must hold whatever the inputs were, so a hand edit fails."""
    if facts["jar_sha1"] != CLIENT_JAR_SHA1:
        fail("artifact jar_sha1 is not the pinned client jar")
    biomes = facts["biome_visuals"]
    if biomes["count"] != EXPECTED["biomes"] or len(biomes["entries"]) != EXPECTED["biomes"]:
        fail(f"artifact carries {len(biomes['entries'])} biomes, expected "
             f"{EXPECTED['biomes']}")
    for identifier, entry in biomes["entries"].items():
        for field in BIOME_EFFECT_FIELDS + BIOME_CLIMATE_FIELDS:
            if field not in entry:
                fail(f"artifact biome {identifier} misses {field}")
        for field in BIOME_EFFECT_FIELDS:
            if not isinstance(entry[field], int):
                fail(f"artifact biome {identifier} has a non-integer {field}")
        if not isinstance(entry["has_precipitation"], bool):
            fail(f"artifact biome {identifier} has a non-boolean has_precipitation")
        if entry.get("temperature_modifier") not in ("none", "frozen"):
            fail(f"artifact biome {identifier} has unknown temperature_modifier "
                 f"{entry.get('temperature_modifier')!r}")
    for frozen_id in ("minecraft:frozen_ocean", "minecraft:deep_frozen_ocean"):
        if biomes["entries"].get(frozen_id, {}).get("temperature_modifier") != "frozen":
            fail(f"artifact biome {frozen_id} must have temperature_modifier 'frozen'")
    if biomes["entries"].get("minecraft:plains", {}).get("temperature_modifier") != "none":
        fail("artifact biome minecraft:plains must have temperature_modifier 'none'")
    trims = facts["trim_patterns"]
    if trims["count"] != EXPECTED["trim_patterns"] \
            or len(trims["entries"]) != EXPECTED["trim_patterns"]:
        fail(f"artifact carries {len(trims['entries'])} trim patterns, expected "
             f"{EXPECTED['trim_patterns']}")
    seen_trims = set()
    for row in trims["entries"]:
        if row["id"] in seen_trims or not row["id"].startswith("minecraft:"):
            fail(f"artifact trim_pattern has invalid or duplicate id {row['id']!r}")
        seen_trims.add(row["id"])
        if not re.fullmatch(r"[a-z0-9_]+", row["asset_id"]):
            fail(f"artifact trim_pattern {row['id']} has malformed asset_id "
                 f"{row['asset_id']!r}")
        if not isinstance(row["decal"], bool):
            fail(f"artifact trim_pattern {row['id']} has non-boolean decal")
    particles = facts["particle_definitions"]
    if particles["count"] != EXPECTED["particle_definitions"] \
            or len(particles["entries"]) != EXPECTED["particle_definitions"]:
        fail(f"artifact carries {len(particles['entries'])} particle definitions, "
             f"expected {EXPECTED['particle_definitions']}")
    for name, sprites in particles["entries"].items():
        if not re.fullmatch(r"[a-z0-9_]+", name):
            fail(f"artifact particle definition has malformed name {name!r}")
        if not isinstance(sprites, list) or not sprites:
            fail(f"artifact particle definition {name} has empty sprite list")
        for sprite in sprites:
            if not re.fullmatch(r"[a-z0-9_/.-]+", sprite):
                fail(f"artifact particle definition {name} has malformed sprite "
                     f"{sprite!r}")
    decorations = facts["map_decorations"]
    if len(decorations) != EXPECTED["map_decorations"]:
        fail(f"artifact carries {len(decorations)} map decorations, expected "
             f"{EXPECTED['map_decorations']}")
    seen = set()
    for row in decorations:
        if row["id"] in seen:
            fail(f"artifact map decoration {row['id']} is duplicated")
        seen.add(row["id"])
        if not row["sprite"] or "/" in row["sprite"]:
            fail(f"artifact map decoration {row['id']} has no bare sprite")
        for field in ("show_on_item_frame", "track_count"):
            if not isinstance(row[field], bool):
                fail(f"artifact map decoration {row['id']} has a non-boolean {field}")
        if not isinstance(row["map_color"], int):
            fail(f"artifact map decoration {row['id']} has a non-integer map_color")
        if not row["constant"]:
            fail(f"artifact map decoration {row['id']} carries no mapping constant")
    entities = facts["entity_types"]
    if len(entities) != EXPECTED["entity_types"]:
        fail(f"artifact carries {len(entities)} entity types, expected "
             f"{EXPECTED['entity_types']}")
    seen = set()
    for row in entities:
        if row["id"] in seen:
            fail(f"artifact entity type {row['id']} is duplicated")
        seen.add(row["id"])
        for field in ("width", "height"):
            # Zero is vanilla: markers, interaction boxes and the display
            # entities are deliberately sizeless.
            if not isinstance(row[field], (int, float)) or row[field] < 0:
                fail(f"artifact entity type {row['id']} has a negative or "
                     f"non-numeric {field}")
        if not row["category"]:
            fail(f"artifact entity type {row['id']} carries no category")
        if not isinstance(row["fire_immune"], bool):
            fail(f"artifact entity type {row['id']} has a non-boolean fire_immune")
        # Zero is vanilla: the marker is server-side only and never tracked.
        if not isinstance(row["client_tracking_range"], int) \
                or row["client_tracking_range"] < 0:
            fail(f"artifact entity type {row['id']} has no client tracking range")
        # Zero is vanilla here too: item frames and wind charges set it.
        if "eye_height" in row and not 0 <= row["eye_height"] <= row["height"]:
            fail(f"artifact entity type {row['id']} has an eye_height outside "
                 "its height")
        if not isinstance(row["update_interval"], int) or row["update_interval"] <= 0:
            fail(f"artifact entity type {row['id']} has no update interval")
        for field in ("is_monster_subclass", "implements_enemy",
                      "persists_from_bucket", "can_pick_up_loot"):
            if not isinstance(row[field], bool):
                fail(f"artifact entity type {row['id']} has a non-boolean {field}")
        # `null` is the honest answer for `Slime`/`MagmaCube`, whose override asks
        # the entity's live size; a state-dependent answer is never pinned to a
        # constant here, and the evidence keys say what it depends on.
        if row["should_despawn_in_peaceful"] is not None \
                and not isinstance(row["should_despawn_in_peaceful"], bool):
            fail(f"artifact entity type {row['id']} has a non-boolean "
                 "should_despawn_in_peaceful")
        if row["should_despawn_in_peaceful"] is None \
                and not row.get("should_despawn_in_peaceful_predicates"):
            fail(f"artifact entity type {row['id']} has a state-dependent "
                 "should_despawn_in_peaceful with no predicate evidence")
        if row["remove_when_far_away"] is not None \
                and row["remove_when_far_away"] not in REMOVAL_POLICIES:
            fail(f"artifact entity type {row['id']} has an unknown removal policy "
                 f"{row['remove_when_far_away']}")
        if row["can_pick_up_loot_site"] not in PICK_UP_LOOT_POLICIES:
            fail(f"artifact entity type {row['id']} has an unknown loot pickup site "
                 f"{row['can_pick_up_loot_site']}")
        if row["can_pick_up_loot"] != (row["can_pick_up_loot_site"]
                                       in ("always", "spawn_roll")):
            fail(f"artifact entity type {row['id']} disagrees with its own loot "
                 "pickup site")
        if not row["entity_class"]:
            fail(f"artifact entity type {row['id']} names no entity class")
        if row.get("entity_class_source") not in (None, "default_attributes"):
            fail(f"artifact entity type {row['id']} has an unknown entity class "
                 f"source {row['entity_class_source']}")
        # `max_health` is null exactly when the type has no attribute supplier:
        # an arrow, a boat and a display entity are not living things.
        if row["max_health"] is not None and not 0 < row["max_health"]:
            fail(f"artifact entity type {row['id']} has a non-positive max_health")
        if row["max_health"] is None and row["remove_when_far_away"] is not None:
            fail(f"artifact entity type {row['id']} has a despawn policy but no "
                 "attribute supplier")
        if row["persists_from_bucket"] and not row["requires_custom_persistence"]:
            fail(f"artifact entity type {row['id']} persists from a bucket without "
                 "a requiresCustomPersistence predicate")
    counts = {
        "should_despawn_in_peaceful": sum(1 for row in entities
                                          if row["should_despawn_in_peaceful"]),
        "remove_when_far_away_never": sum(1 for row in entities
                                          if row["remove_when_far_away"] == "never"),
        "remove_when_far_away_conditional": sum(
            1 for row in entities if row["remove_when_far_away"] == "conditional"),
        "can_pick_up_loot": sum(1 for row in entities if row["can_pick_up_loot"]),
        "persists_from_bucket": sum(1 for row in entities
                                    if row["persists_from_bucket"]),
    }
    if counts != {key: EXPECTED["entity_behaviour"][key] for key in counts}:
        fail(f"artifact entity behaviour counts {counts} are not the pinned "
             f"{EXPECTED['entity_behaviour']}; the class hierarchy moved under the "
             "generator")
    variants = facts["mob_variants"]
    for family, _ in VARIANT_FAMILIES:
        table = variants.get(family)
        if table is None:
            fail(f"artifact carries no {family} variants")
        expected = EXPECTED["variants"][family]
        if table["count"] != expected or len(table["entries"]) != expected:
            fail(f"artifact {family} variants are {table['count']}, expected {expected}")
        ids = [row["id"] for row in table["entries"]]
        if len(set(ids)) != len(ids):
            fail(f"artifact {family} variants are duplicated")
        ordinals = [row["ordinal"] for row in table["entries"] if "ordinal" in row]
        if ordinals and ordinals != list(range(len(ordinals))):
            fail(f"artifact {family} variant ordinals are not 0..n-1: {ordinals}")
        if not table["class"] or "." not in table["class"]:
            fail(f"artifact {family} variants carry no owning class")
    for row in variants["cat"]["entries"]:
        if not row["texture"].startswith("entity/cat/"):
            fail(f"artifact cat variant {row['id']} carries a foreign texture")
    for row in variants["frog"]["entries"]:
        if not row["texture"].startswith("entity/frog/"):
            fail(f"artifact frog variant {row['id']} carries a foreign texture")
    for row in variants["boat"]["entries"]:
        if not row["plank_block"].endswith("_planks"):
            fail(f"artifact boat type {row['id']} carries no plank block")
    for row in variants["wolf"]["entries"]:
        if sorted(row["assets"]) != ["angry", "tame", "wild"]:
            fail(f"artifact wolf variant {row['id']} misses an asset")
    registry = [row["id"] for row in entities]
    for section, expected in (("entity_shadow_radii", EXPECTED["entity_shadow_radii"]),
                              ("entity_default_textures",
                               EXPECTED["entity_default_textures"])):
        rows = facts[section]
        if len(rows) != expected:
            fail(f"artifact carries {len(rows)} {section} rows, expected {expected}")
        if [row["id"] for row in rows] != registry:
            fail(f"artifact {section} does not follow the entity type registry order")
        for row in rows:
            if not row["renderer"].startswith("net.minecraft."):
                fail(f"artifact {section} {row['id']} names no renderer class")
    shadow_by_id = {}
    for row in facts["entity_shadow_radii"]:
        radius = row["radius"]
        if not isinstance(radius, (int, float)) or not radius >= 0:
            fail(f"artifact shadow radius {row['id']} is not a non-negative number")
        opacity = row.get("opacity")
        if not isinstance(opacity, (int, float)) or not (0.0 < opacity <= 1.0):
            fail(f"artifact shadow opacity {row['id']} is not in (0, 1]: {opacity!r}")
        if not row["origin"]:
            fail(f"artifact shadow radius {row['id']} names no origin")
        shadow_by_id[row["id"]] = opacity
    for eid, expected_opacity in (("minecraft:item", 0.75),
                                  ("minecraft:experience_orb", 0.75),
                                  ("minecraft:zombie", 1.0)):
        if shadow_by_id.get(eid) != expected_opacity:
            fail(f"artifact shadow opacity for {eid} is {shadow_by_id.get(eid)!r}, "
                 f"expected {expected_opacity}")
    blocks_atlas_count = 0
    for row in facts["entity_default_textures"]:
        # `constant` is the one answer the method returns; `choice` is a table it
        # selects from, and `state` is a method with no constant at all.
        if row["source"] not in ("constant", "choice", "state"):
            fail(f"artifact texture {row['id']} has no known source: {row['source']}")
        if (row["texture"] is None) != (row["source"] != "constant"):
            fail(f"artifact texture {row['id']} carries a texture its source cannot "
                 f"justify ({row['source']})")
        if not isinstance(row.get("blocks_atlas"), bool):
            fail(f"artifact texture {row['id']} has non-boolean blocks_atlas")
        if row["blocks_atlas"]:
            blocks_atlas_count += 1
            if row["source"] != "state":
                fail(f"artifact texture {row['id']} returns LOCATION_BLOCKS but is "
                     f"marked {row['source']}")
        if row["source"] == "choice" and len(row.get("candidates", [])) < 2:
            fail(f"artifact texture {row['id']} chooses between fewer than two paths")
        if row["source"] == "state" and row.get("candidates"):
            fail(f"artifact texture {row['id']} is state-driven but carries candidates")
        for path in [row["texture"]] + row.get("candidates", []):
            if path is not None and not re.fullmatch(r"[a-z0-9_/]+", path):
                fail(f"artifact texture {row['id']} carries a malformed path: {path}")
    if blocks_atlas_count != EXPECTED["entity_blocks_atlas"]:
        fail(f"artifact has {blocks_atlas_count} LOCATION_BLOCKS renderers, expected "
             f"{EXPECTED['entity_blocks_atlas']}")
    tabs = facts["creative_tabs"]
    if tabs["count"] != EXPECTED["creative_tabs"] or len(tabs["tabs"]) != tabs["count"]:
        fail(f"artifact carries {len(tabs['tabs'])} creative tabs, expected "
             f"{EXPECTED['creative_tabs']}")
    seen = set()
    for tab in tabs["tabs"]:
        if tab["id"] in seen:
            fail(f"artifact creative tab {tab['id']} is duplicated")
        seen.add(tab["id"])
        if len(tab["items"]) != tab["count"]:
            fail(f"artifact creative tab {tab['id']} counts {tab['count']} items but "
                 f"carries {len(tab['items'])}")
        for item in tab["items"]:
            if not item.startswith("minecraft:"):
                fail(f"artifact creative tab {tab['id']} carries an unnamespaced item "
                     f"{item}")
        if not tab["title"].startswith("itemGroup."):
            fail(f"artifact creative tab {tab['id']} carries no translation key")
        if not isinstance(tab["column"], int) or tab["column"] < 0:
            fail(f"artifact creative tab {tab['id']} has no column")
        if not isinstance(tab.get("aligned_right"), bool):
            fail(f"artifact creative tab {tab['id']} has non-boolean aligned_right")
        if not isinstance(tab.get("background_texture"), str) or not tab["background_texture"]:
            fail(f"artifact creative tab {tab['id']} has no background_texture")
        positions = [marker["after"] for marker in tab["generators"]]
        if positions != sorted(positions) or any(position > tab["count"]
                                                 for position in positions):
            fail(f"artifact creative tab {tab['id']} places a generator outside its "
                 f"item list: {positions}")
        for marker in tab["generators"]:
            if not marker.get("generator"):
                fail(f"artifact creative tab {tab['id']} has a nameless generator")
    tabs_by_id = {tab["id"]: tab for tab in tabs["tabs"]}
    for right_id in ("minecraft:search", "minecraft:inventory",
                     "minecraft:op_blocks", "minecraft:hotbar"):
        if tabs_by_id.get(right_id, {}).get("aligned_right") is not True:
            fail(f"artifact creative tab {right_id} must have aligned_right=true")
    if tabs_by_id.get("minecraft:building_blocks", {}).get("aligned_right") is not False:
        fail("artifact creative tab minecraft:building_blocks must have aligned_right=false")
    for bg_id, expected_bg in (("minecraft:search", "item_search"),
                               ("minecraft:inventory", "inventory"),
                               ("minecraft:building_blocks", "items")):
        if tabs_by_id.get(bg_id, {}).get("background_texture") != expected_bg:
            fail(f"artifact creative tab {bg_id} has background_texture "
                 f"{tabs_by_id.get(bg_id, {}).get('background_texture')!r}, expected {expected_bg!r}")
    placements = facts["spawn_placements"]
    if (placements["count"] != EXPECTED["spawn_placements"]
            or len(placements["rows"]) != placements["count"]):
        fail(f"artifact carries {len(placements['rows'])} spawn placements, expected "
             f"{EXPECTED['spawn_placements']}")
    registered = set()
    for row in placements["rows"]:
        for field in ("entity", "placement_type", "heightmap", "predicate_owner",
                      "predicate_method"):
            if not row.get(field):
                fail(f"artifact spawn placement {row['entity']} misses {field}")
        if row["entity"] in registered:
            fail(f"artifact spawn placement {row['entity']} is registered twice")
        registered.add(row["entity"])
        for field in ("placement_type", "heightmap"):
            if not re.fullmatch(r"[a-z][a-z0-9_]*", row[field]):
                fail(f"artifact spawn placement {row['entity']} carries {field} "
                     f"{row[field]}")
        if not row["predicate_owner"].startswith("net.minecraft."):
            fail(f"artifact spawn placement {row['entity']} names no predicate owner")
    finalise = facts["finalize_spawn"]
    overrides = finalise["overrides"]
    expected = EXPECTED["finalize_spawn_overrides"]
    if len(overrides) != expected or finalise["override_count"] != expected:
        fail(f"artifact carries {len(overrides)} finalizeSpawn overrides, "
             f"expected {expected}")
    for row in finalise["overrides"]:
        if not row["class"].startswith("net.minecraft."):
            fail(f"artifact finalizeSpawn override names no class: {row['class']}")
        if not isinstance(row["calls_super"], bool):
            fail(f"artifact finalizeSpawn override {row['class']} has no super call flag")
    rules = [(f"overrides {row['class']}", row) for row in finalise["overrides"]]
    for entity, row in finalise["mobs"].items():
        rules.append((f"mobs {entity}", row))
        if not row["finalize_chain"]:
            fail(f"artifact finalizeSpawn mob {entity} carries no finalize chain")
        if row["finalize_chain"][0]["class"] != row["declaring_class"]:
            fail(f"artifact finalizeSpawn mob {entity} starts its chain at "
                 f"{row['finalize_chain'][0]['class']}")
        for index, step in enumerate(row["finalize_chain"]):
            rules.append((f"mobs {entity} chain [{index}]", step))
    for label, row in rules:
        rule = row["baby_rule"]
        if rule not in BABY_RULES:
            fail(f"artifact finalizeSpawn {label} has no known baby rule: {rule}")
        if rule == "own_roll" and row["baby_chance"] is not None:
            fail(f"artifact finalizeSpawn {label} rolls a chance it does not model")
        if rule != "own_roll" and not isinstance(row["baby_chance"], float):
            fail(f"artifact finalizeSpawn {label} carries no baby chance")
        if rule == "size_threshold" and row["min_group_index_for_baby"] != 2:
            fail(f"artifact finalizeSpawn {label} has a size threshold of "
                 f"{row['min_group_index_for_baby']}")
        if rule == "group_data" and row["min_group_index_for_baby"] not in (None, 1):
            fail(f"artifact finalizeSpawn {label} gates the ageable chance at "
                 f"{row['min_group_index_for_baby']}")
        if rule == "flat_roll" and row["min_group_index_for_baby"] is not None:
            fail(f"artifact finalizeSpawn {label} gates its own roll by pack index")
    for entity, row in finalise["mobs"].items():
        if not entity.startswith("minecraft:"):
            fail(f"artifact finalizeSpawn mob {entity} is unnamespaced")
        if row["overrides_finalize_spawn"] != (row["declaring_class"]
                                               == row["entity_class"]):
            fail(f"artifact finalizeSpawn mob {entity} disagrees with its declaring "
                 "class")
        if (row["baby_rule"] == "group_data") and not row["can_spawn_baby_naturally"]:
            if row["baby_chance"] != 0.0:
                fail(f"artifact finalizeSpawn mob {entity} cannot spawn a baby but "
                     f"carries chance {row['baby_chance']}")
    variants = finalise["tropical_fish_common_variants"]
    if len(variants) != EXPECTED["tropical_fish_common_variants"]:
        fail(f"artifact carries {len(variants)} tropical fish variants, expected "
             f"{EXPECTED['tropical_fish_common_variants']}")
    for row in variants:
        if row["pattern_packed"] >> 8 > 11 or row["base_id"] > 15 \
                or row["pattern_color_id"] > 15:
            fail(f"artifact tropical fish variant {row['pattern']} is out of range")
    zb_odds = finalise.get("zombie_baby_odds")
    if not isinstance(zb_odds, float) or not (0.0 < zb_odds < 1.0):
        fail(f"artifact zombie_baby_odds out of range: {zb_odds}")
    armor = finalise.get("mob_armor_equipment")
    if not isinstance(armor, dict):
        fail("artifact finalize_spawn misses mob_armor_equipment")
    for key in ("base_chance", "stop_chance_hard", "stop_chance_normal", "tier_upgrade_chance"):
        val = armor.get(key)
        if not isinstance(val, float) or not (0.0 < val < 1.0):
            fail(f"artifact mob_armor_equipment.{key} out of range: {val}")
    if armor.get("initial_tier_bound") != 2 or armor.get("tier_upgrade_rolls") != 3:
        fail(f"artifact mob_armor_equipment roll counts moved: {armor}")
    armor_slots = armor.get("slots", {})
    if sorted(armor_slots) != ["chest", "feet", "head", "legs"]:
        fail(f"artifact mob_armor_equipment slots moved: {sorted(armor_slots)}")
    for slot_name, tiers in armor_slots.items():
        if len(tiers) != EXPECTED["mob_armor_tiers"] or any(
                not isinstance(it, str) or not it.startswith("minecraft:") for it in tiers):
            fail(f"artifact mob_armor_equipment.slots.{slot_name} invalid: {tiers}")
    orb_thresholds = facts.get("experience_orb_icon_thresholds")
    if (not isinstance(orb_thresholds, list)
            or len(orb_thresholds) != EXPECTED["experience_orb_icon_thresholds"]
            or any(not isinstance(v, int) or v <= 0 for v in orb_thresholds)
            or any(orb_thresholds[i] <= orb_thresholds[i + 1]
                   for i in range(len(orb_thresholds) - 1))):
        fail(f"artifact experience_orb_icon_thresholds invalid: {orb_thresholds}")
    sounds = facts["entity_sounds"]
    sound_rows = sounds["types"]
    if len(sound_rows) != EXPECTED["entity_sounds"]:
        fail(f"artifact carries {len(sound_rows)} entity sound rows, expected "
             f"{EXPECTED['entity_sounds']}")
    if sorted(sound_rows) != sorted(registry):
        fail("artifact entity_sounds does not cover the entity type registry")
    sources = sounds["sound_sources"]
    if sources != ["MASTER", "MUSIC", "RECORDS", "WEATHER", "BLOCKS", "HOSTILE",
                   "NEUTRAL", "PLAYERS", "AMBIENT", "VOICE"]:
        fail(f"artifact SoundSource order moved: {sources}")
    for entity, entry in sound_rows.items():
        for key in ("sound_volume", "voice_pitch", "ambient_interval",
                    "sound_source", "ambient", "hurt", "death", "step"):
            if key not in entry:
                fail(f"artifact entity sound {entity} misses {key}")
        if entry["sound_source"] is not None \
                and entry["sound_source"] not in sources:
            fail(f"artifact entity sound {entity} names unknown source "
                 f"{entry['sound_source']}")
        if entry["ambient_interval"] is not None \
                and not isinstance(entry["ambient_interval"], int):
            fail(f"artifact entity sound {entity} has a non-integer "
                 "ambient_interval")
        for key in ("ambient", "hurt", "death"):
            rules = entry[key]
            if rules is None:
                continue
            if not isinstance(rules.get("rules"), list) \
                    or "otherwise" not in rules:
                fail(f"artifact entity sound {entity}.{key} has no rule shape")
            for rule in rules["rules"]:
                if "when" not in rule or "event" not in rule:
                    fail(f"artifact entity sound {entity}.{key} has a "
                         "malformed rule")
                event = rule["event"]
                if event is not None and not re.fullmatch(
                        r"[a-z0-9_.]+", event):
                    fail(f"artifact entity sound {entity}.{key} carries "
                         f"malformed event {event}")
        step = entry["step"]
        if step is not None:
            for rule in step["rules"]:
                if "when" not in rule or "event" not in rule:
                    fail(f"artifact entity sound {entity}.step has a "
                         "malformed rule")
    return facts


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--mappings", type=Path, default=DEFAULT_MAPPINGS)
    parser.add_argument("--pack", type=Path, default=PACK,
                        help="installed vanilla datapack, used as a biome cross-check")
    parser.add_argument("--no-mappings", action="store_true",
                        help="resource tier only; only valid with --verify/--dump")
    parser.add_argument("--write", action="store_true",
                        help="regenerate the local artifact and the tracked pin")
    parser.add_argument("--verify", action="store_true",
                        help="regenerate in memory and compare with the tracked artifact")
    parser.add_argument("--verify-pin", action="store_true",
                        help="fast (<10ms) pin manifest and local artifact sha256 verification")
    parser.add_argument("--allow-missing-oracle", action="store_true",
                        help="with --verify: pass when the bytecode tier could not run")
    parser.add_argument("--dump", metavar="SECTION", help="print one section and exit")
    args = parser.parse_args(argv)
    if not (args.write or args.verify or args.verify_pin or args.dump):
        parser.error("one of --write, --verify, --verify-pin or --dump is required")
    try:
        if args.verify_pin:
            if not PIN.is_file():
                fail(f"missing {PIN.relative_to(ROOT)}")
            pinned = json.loads(PIN.read_text())
            if pinned.get("extractor_version") != EXTRACTOR_VERSION:
                fail(f"pin extractor_version={pinned.get('extractor_version')} != {EXTRACTOR_VERSION}")
            if pinned.get("format") != SCHEMA_FORMAT or pinned.get("jar_sha1") != CLIENT_JAR_SHA1:
                fail("pin metadata mismatches generator constants")
            if ASSET.is_file():
                actual_sha = sha256_file(ASSET)
                if actual_sha != pinned.get("artifact_sha256"):
                    fail(f"{ASSET.relative_to(ROOT)} sha256 mismatch vs {PIN.relative_to(ROOT)}; rerun --write")
                validate(json.loads(ASSET.read_text()))
                print(f"world_facts_pin: PASS (v{EXTRACTOR_VERSION}, sha256={actual_sha[:12]})")
            else:
                print(f"world_facts_pin: PASS (pin-only v{EXTRACTOR_VERSION}, local artifact absent)")
            return 0
        if not args.jar.is_file():
            fail(f"missing client jar: {args.jar} (set MEGU_VANILLA_CLIENT_JAR)")
        mappings = None if args.no_mappings else args.mappings
        if mappings is not None and not Path(mappings).is_file():
            if args.write:
                fail(f"missing mappings: {mappings} (set MEGU_VANILLA_MAPPINGS)")
            mappings = None
        if args.write and mappings is None:
            fail("--write needs the bytecode tier: pass --mappings")
        facts, pack_state = build(args.jar, mappings, args.pack)
        if mappings is not None:
            validate(facts)
        rendered = render(facts)
        if args.dump:
            print(json.dumps(facts[args.dump], indent=2, sort_keys=True))
            return 0
        if args.write:
            for path, body in ((ASSET, rendered),
                               (PIN, json.dumps(pin_body(facts, rendered), indent=2,
                                                sort_keys=True) + "\n")):
                tmp = path.with_name(path.name + ".tmp")
                path.parent.mkdir(parents=True, exist_ok=True)
                tmp.write_text(body)
                os.replace(tmp, path)
            print(f"wrote {ASSET.relative_to(ROOT)} and {PIN.relative_to(ROOT)}")
            print(f"biomes: datapacks/vanilla {pack_state} the pinned jar")
            return 0
        if mappings is None:
            # The resource tier can still prove the sections it owns, but the
            # bytecode sections cannot be regenerated, so never call this a pass
            # silently. The pin covers the whole artifact, so it is not usable here.
            if ASSET.is_file() and verify(ASSET.read_text(), facts, skip=BYTECODE_SECTIONS):
                print("resource tier differs from the generated artifact", file=sys.stderr)
                return 1
            if args.allow_missing_oracle:
                print("bytecode tier unverified: no mappings input", file=sys.stderr)
                return 0
            print("bytecode tier unverified: pass --allow-missing-oracle to accept",
                  file=sys.stderr)
            return 2
        # The pin is tracked, so a full regeneration must reproduce it; otherwise
        # the generator changed without the version bump that records it.
        if not PIN.is_file():
            fail(f"missing {PIN.relative_to(ROOT)}; run --write once to pin the output")
        pinned = json.loads(PIN.read_text())
        if pinned.get("artifact_sha256") != hashlib.sha256(rendered.encode()).hexdigest():
            print(f"generator output differs from {PIN.relative_to(ROOT)}; rerun "
                  "--write and bump extractor_version if the change is intended",
                  file=sys.stderr)
            return 1
        if ASSET.is_file():
            status = verify(ASSET.read_text(), facts)
            if status:
                return status
            print(f"{ASSET.relative_to(ROOT)} and {PIN.relative_to(ROOT)} match the generator")
        else:
            print(f"{PIN.relative_to(ROOT)} matches the generator "
                  f"({ASSET.relative_to(ROOT)} is a local output and is not present)")
        return 0
    except FactsError as error:
        print(f"vanilla_world_facts: {error}", file=sys.stderr)
        return 2
    except OSError as error:
        print(f"vanilla_world_facts: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
