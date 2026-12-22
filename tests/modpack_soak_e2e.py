#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Large multi-modpack compatibility + live multi-client Protocol 767 soak E2E.

Roadmap item 2's automated half: a realistic kitchen-sink pack of twelve mixed
NeoForge/Fabric mods is classified by the *shipped* `megu-mod-check`, mounted
into the *shipped* `megu` server, and soaked by several concurrent Protocol 767
clients while the harness samples tick rate and resident memory.

Vanilla 1.21.1 owners of the behaviour under judgement:

* `MinecraftServer.tickServer` / `stopServer` -- the 20 TPS cadence, the SIGTERM
  save-and-exit path, and the reload a second boot proves.
* `ServerListPing` -- the status JSON (`players.online` plus the name sample)
  that is the harness's independent view of how many clients are connected.
* `ServerGamePacketListenerImpl` -- keep-alive round trips, `/list` feedback
  (`ListPlayersCommand`), `/gamemode`, `ContainerClick` on the player menu, and
  `handleSetCreativeModeSlot`.
* Loader ecosystem facts, which are data rather than code: NeoForge
  `META-INF/neoforge.mods.toml`, Fabric `fabric.mod.json`, Sponge Mixin
  `*.mixins.json` plus `@Mixin`/`@Inject` annotation descriptors, and the 1.21.1
  `data/<ns>/recipe|tags|loot_table|advancement|worldgen|dimension*` and
  `assets/<ns>/blockstates|models|textures|lang` trees.

Megu owners of the same facts:

* `mod-adapter-core/src/auto_adapter.rs` -- per-JAR tier synthesis
  (`auto_skipped` / `native_bundle` / `tier2_lifted_shim` /
  `tier3_fallback_required`) and the `megu-mods-dir-adaptation/1` report;
* `mod-adapter-core/src/culinary_adapter.rs` -- the cooking/cutting/loot-modifier
  surface that gives a bytecode mod a declarative native path;
* `mod-adapter-core/src/ecosystem_compat.rs` -- manifest parsing and
  `RUNTIME_PROVIDED_MOD_IDS` (loader ids are never "missing dependencies");
* `src/live_mod_bridge.rs` -- `MEGU_MODS_DIR` admission, load order, and the
  `[live-mods] dependency admission:` census this harness reads back;
* `src/play_protocol*.rs` -- the play session, keep-alive, chat, container and
  creative-slot seams the bots drive;
* `src/tick_stats.rs` (`[tick] observed_tps=... over_budget=n/100`) and
  `src/main.rs` (`tick_environment_daylight`, `TIME_NOTIFY_MS = 1000`, which
  makes `set_time`'s world age an independent 1 Hz tick-rate witness);
* `src/operator_ux.rs` (`build_status_json_rich`) and `src/server_ops.rs`
  (`/list`, `/gamemode` permission levels).

Vocabulary: the tier *bracket* the shipped checker reports is coarser than the
four-tier plan -- Tier 0 (flagship native) and Tier 1 (universal native) both
report `native_bundle`, because both adapt to a zero-JVM bundle. This harness
therefore asserts the bracket totals from the checker and derives the 0-vs-1
split from the fixture itself: a roster entry whose JAR carries `.class`
bytecode is Tier 1, one that carries only declarative data is Tier 0. The split
is re-derived from the archive bytes in `pack_structure_problems`, never a
hand-written expectation.

The pack is twelve JARs, all generated in-process (stdlib `zipfile` plus a
minimal but valid JVMS 4 `.class` writer): four Tier 0 NeoForge content mods,
four Tier 0 Fabric content mods (two shipping `worldgen`/dimension data), two
Tier 1 loader-event mods with real bytecode, one Tier 2 Mixin mod whose
`@Inject` site lifts onto a standard hook, and one Tier 0 cross-namespace tag
mod whose tag values resolve to entries the other JARs declare.

Modes:

    python3 tests/modpack_soak_e2e.py --self-test
    python3 tests/modpack_soak_e2e.py --megu-bin <megu> \\
        --mod-check-bin <megu-mod-check> [--clients 4] [--duration-sec 8] \\
        [--report soak.json] [--sandbox DIR] [--keep]

`--self-test` is hermetic: it builds the pack, verifies every archive (ZIP
members, JSON, TOML, `.class` magic and Mixin annotation targets, cross-namespace
tag resolution), round-trips the Protocol 767 codec, proves the soak-metrics
analyzer fails closed on a memory-leak slope and on a tick stall, and pins the
report/receipt schema. No binary, no network, no JVM, nothing downloaded.

Live mode consumes prebuilt binaries and never builds anything. A missing
`--megu-bin`/`--mod-check-bin` skips observably; a provided-but-invalid input is
a failure, never a skip.

Exit status: 0 every executed check passed or the run skipped with a printed
reason; 1 on any FAIL; 2 on usage errors.
"""

import argparse
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import zipfile
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))

# Reused seams, never copies: the mod-JAR builders and the JVMS-4 reader are the
# compatibility harness's own; the Protocol 767 codec, play session, server
# process and report are the Survival/Creative harness's own. Importing them
# keeps one owner per fact, so a protocol renumbering moves both harnesses.
from mod_compat_live_e2e import (  # noqa: E402
    AT_DESC,
    INJECT_DESC,
    LIFTABLE_METHOD,
    LIFTABLE_TARGET,
    MIXIN_DESC,
    HarnessError,
    block_model_json,
    blockstate_json,
    cooking_recipe,
    cutting_recipe,
    fabric_manifest,
    jar_members,
    lang_json,
    loot_modifier,
    loot_table,
    mixin_class,
    neoforge_manifest,
    parse_class_file,
    parse_json_stdout,
    plain_class,
    recipe_json,
    require_binary,
    run_command,
    scratch_dir,
    shapeless_recipe,
    tag_json,
    texture_png,
    verify_jar_structure,
    zip_bytes,
)
from survival_creative_100_e2e import (  # noqa: E402
    BUTTON_LEFT,
    CLICK_MODE_PICKUP,
    GAMEMODE_CREATIVE,
    MENU_HOTBAR_FIRST,
    MENU_WINDOW_PLAYER,
    PROTOCOL_VERSION,
    PlaySession,
    ProtocolError,
    Report,
    ServerProcess,
    SessionError,
    TableError,
    chat_command_body,
    datapack_root,
    decode_position,
    encode_string,
    frame,
    free_port,
    make_sandbox,
    protocol,
    read_varint,
    stderr_fatal_lines,
    synthetic_position_body,
    unframe,
    varint,
)

TARGET_MC = "1.21.1"
DEFAULT_CLIENTS = 4
DEFAULT_DURATION_SEC = 8.0

VIEW_DISTANCE = 3
# A view distance of 3 already streams whole chunk columns (the Survival
# harness pins the same floor for the same reason).
MIN_PLAY_CHUNKS = 9

READY_TIMEOUT = 240.0
BOOT_TIMEOUT = 240.0
SHUTDOWN_TIMEOUT = 90.0
STATUS_TIMEOUT = 10.0
CHECK_TIMEOUT = 300

# Walk speed: 0.1 blocks every ~50 ms is 2 blocks/s, under sprint speed, and the
# ±24 block reach crosses a view-distance-3 column boundary so new columns stream.
MOVE_STEP = 0.1
MOVE_REACH = 24.0
MOVE_YAW = 90.0

# The heartbeat alternates actions, so no bot issues more than one command per
# second (vanilla's chat-throttle window).
BEAT_SEC = 1.0

# One `[tick]` report per 100 ticks (src/tick_stats.rs::SAMPLE_TICKS).
TICK_LINE = re.compile(
    r"\[tick\] observed_tps=(?P<tps>[0-9.]+) avg_work_ms=(?P<avg>[0-9.]+) "
    r"max_work_ms=(?P<max>[0-9.]+) over_budget=(?P<over>\d+)/(?P<window>\d+)"
)

# `[live-mods] dependency admission: N admitted, ... 0 missing deps`
ADMISSION_LINE = re.compile(
    r"\[live-mods\] dependency admission: (?P<admitted>\d+) admitted, "
    r"(?P<client_only>\d+) client-only, (?P<superseded>\d+) superseded, "
    r"(?P<rejected>\d+) rejected, (?P<duplicate>\d+) duplicate ids, "
    r"(?P<missing>\d+) missing deps"
)

SERVER_PANIC = re.compile(r"(?i)panicked at|thread '[^']*' panicked")

# Soak bounds. These are leak/stall detectors, not performance targets: a healthy
# server may grow while four clients stream chunks, it may not grow without bound.
DEFAULT_LIMITS = {
    "min_samples": 3,
    "min_tps": 18.0,
    "max_overrun_ratio": 0.05,
    "max_rss_slope_bytes_per_sec": 6 * 1024 * 1024,
    "max_rss_growth_fraction": 0.75,
    "max_rss_absolute": 4 * 1024 * 1024 * 1024,
}

RECEIPT_SCHEMA = "megu-modpack-soak-receipt/1"

MIB = 1024 * 1024


class SoakError(RuntimeError):
    """A fixture or environment problem the harness reports as FAIL."""


# ---------------------------------------------------------------------------
# The 12-mod kitchen-sink roster
# ---------------------------------------------------------------------------
#
# Each builder is data, not behaviour: block, item, recipe and texture
# identities are the fixture's own synthetic namespace, never a vanilla table.


def shaped_recipe(namespace, name, pattern, key, result_item, count=1):
    """A vanilla `minecraft:crafting_shaped` recipe."""
    return recipe_json(namespace, name, "recipe", {
        "type": "minecraft:crafting_shaped",
        "category": "misc",
        "group": f"{namespace}_machines",
        "pattern": list(pattern),
        "key": {symbol: {"item": item} for symbol, item in key.items()},
        "result": {"id": result_item, "count": count},
    })


def furnace_recipe(namespace, name, kind, ingredient, result_item, count=1,
                   experience=0.35, cookingtime=200):
    """A vanilla `minecraft:smelting` / `blasting` / `smoking` recipe."""
    return recipe_json(namespace, name, "recipe", {
        "type": f"minecraft:{kind}",
        "category": "misc",
        "ingredient": {"item": ingredient},
        "result": {"id": result_item, "count": count},
        "experience": experience,
        "cookingtime": cookingtime,
    })


def stonecutting_recipe(namespace, name, ingredient, result_item, count=1):
    """A vanilla `minecraft:stonecutting` recipe."""
    return recipe_json(namespace, name, "recipe", {
        "type": "minecraft:stonecutting",
        "ingredient": {"item": ingredient},
        "result": {"id": result_item, "count": count},
    })


def advancement_json(namespace, name, icon_item, title, description,
                     trigger_item=None):
    """A root `minecraft:inventory_changed` advancement (1.21.1 `advancement/`)."""
    criterion = "has_" + name
    return {f"data/{namespace}/advancement/{name}.json": json.dumps({
        "display": {
            "icon": {"id": icon_item},
            "title": {"translate": f"advancement.{namespace}.{name}.title",
                      "fallback": title},
            "description": {
                "translate": f"advancement.{namespace}.{name}.description",
                "fallback": description,
            },
            "frame": "task",
            "show_toast": True,
            "announce_to_chat": False,
            "hidden": False,
        },
        "criteria": {
            criterion: {
                "trigger": "minecraft:inventory_changed",
                "conditions": {"items": [{"items": trigger_item or icon_item}]},
            },
        },
        "requirements": [[criterion]],
    }, indent=2)}


def biome_json(namespace, name):
    """A realistic 1.21.1 `worldgen/biome` document."""
    return {f"data/{namespace}/worldgen/biome/{name}.json": json.dumps({
        "has_precipitation": True,
        "temperature": 0.7,
        "downfall": 0.8,
        "effects": {
            "fog_color": 13882323,
            "sky_color": 7842047,
            "water_color": 4159204,
            "water_fog_color": 329011,
        },
        "spawners": {},
        "spawn_costs": {},
        "carvers": {},
        "features": [],
    }, indent=2)}


def noise_settings_json(namespace, name, height=256):
    """A realistic 1.21.1 `worldgen/noise_settings` document."""
    return {f"data/{namespace}/worldgen/noise_settings/{name}.json": json.dumps({
        "sea_level": 63,
        "disable_mob_generation": False,
        "aquifers_enabled": True,
        "ore_veins_enabled": True,
        "default_block": {"Name": "minecraft:stone"},
        "default_fluid": {"Name": "minecraft:water",
                          "Properties": {"level": "0"}},
        "noise": {"min_y": 0, "height": height, "size_horizontal": 1,
                  "size_vertical": 2},
    }, indent=2)}


def dimension_type_json(namespace, name, height=256):
    """A realistic 1.21.1 `dimension_type` document."""
    return {f"data/{namespace}/dimension_type/{name}.json": json.dumps({
        "ultrawarm": False,
        "natural": True,
        "coordinate_scale": 1.0,
        "has_skylight": True,
        "has_ceiling": False,
        "ambient_light": 0.0,
        "monster_spawn_light_level": 0,
        "monster_spawn_block_light_limit": 0,
        "piglin_safe": False,
        "bed_works": True,
        "respawn_anchor_works": False,
        "has_raids": True,
        "logical_height": height,
        "min_y": 0,
        "height": height,
        "infiniburn": "#minecraft:infiniburn_overworld",
        "effects": "minecraft:overworld",
    }, indent=2)}


def dimension_json(namespace, name, biome, noise):
    """A 1.21.1 `dimension` document wired to a shipped biome and noise setting."""
    return {f"data/{namespace}/dimension/{name}.json": json.dumps({
        "type": f"{namespace}:{name}",
        "generator": {
            "type": "minecraft:noise",
            "settings": f"{namespace}:{noise}",
            "biome_source": {"type": "minecraft:multi_noise",
                             "biomes": [f"{namespace}:{biome}"]},
        },
    }, indent=2)}


def machine_mod_jar():
    """Tier 0 NeoForge: shaped/shapeless/smelting/blasting/stonecutting data."""
    namespace = "industrial_machines"
    entries = {"META-INF/neoforge.mods.toml": neoforge_manifest(
        namespace, version="2.3.0", display_name="Industrial Machines")}
    entries.update(shaped_recipe(
        namespace, "machine_frame", ["III", "ICI", "III"],
        {"I": "minecraft:iron_ingot", "C": "minecraft:copper_ingot"},
        "industrial_machines:machine_frame"))
    entries.update(shapeless_recipe(namespace, "gear", "minecraft:iron_ingot",
                                    "industrial_machines:gear", 2))
    entries.update(furnace_recipe(namespace, "steel_ingot", "smelting",
                                  "minecraft:iron_ingot",
                                  "industrial_machines:steel_ingot"))
    entries.update(furnace_recipe(namespace, "steel_ingot_blast", "blasting",
                                  "minecraft:iron_ingot",
                                  "industrial_machines:steel_ingot",
                                  cookingtime=100))
    entries.update(stonecutting_recipe(namespace, "frame_from_stone",
                                       "minecraft:stone",
                                       "industrial_machines:machine_frame"))
    entries.update(tag_json(namespace, "item", "machine_parts",
                            ["industrial_machines:gear",
                             "industrial_machines:machine_frame"]))
    entries.update(tag_json(namespace, "block", "machine_blocks",
                            ["industrial_machines:machine_frame"]))
    entries.update(loot_table(namespace, "machine_frame",
                              "industrial_machines:machine_frame"))
    entries.update(advancement_json(namespace, "root",
                                    "industrial_machines:machine_frame",
                                    "Machines", "Build a machine frame",
                                    trigger_item="industrial_machines:gear"))
    entries.update(blockstate_json(namespace, "machine_frame"))
    entries.update(block_model_json(namespace, "machine_frame"))
    entries.update(texture_png(namespace, "machine_frame"))
    entries.update(lang_json(namespace, "en_us", {
        "block.industrial_machines.machine_frame": "Machine Frame",
        "item.industrial_machines.gear": "Iron Gear",
        "item.industrial_machines.steel_ingot": "Steel Ingot",
    }))
    entries.update(lang_json(namespace, "ja_jp", {
        "block.industrial_machines.machine_frame": "機械フレーム",
        "item.industrial_machines.gear": "鉄の歯車",
        "item.industrial_machines.steel_ingot": "鋼鉄インゴット",
    }))
    return entries


def farming_mod_jar():
    """Tier 0 NeoForge: farm-to-table recipes, tags, loot, advancement."""
    namespace = "foods_and_farming"
    entries = {"META-INF/neoforge.mods.toml": neoforge_manifest(
        namespace, version="1.8.2", display_name="Foods and Farming")}
    entries.update(shapeless_recipe(namespace, "baked_root",
                                    "minecraft:beetroot",
                                    "foods_and_farming:baked_root", 2))
    entries.update(furnace_recipe(namespace, "kelp_brick", "smoking",
                                  "minecraft:kelp",
                                  "foods_and_farming:kelp_brick"))
    entries.update(shapeless_recipe(namespace, "seed_mix", "minecraft:wheat_seeds",
                                    "foods_and_farming:seed_mix"))
    entries.update(tag_json(namespace, "item", "crops",
                            ["foods_and_farming:baked_root",
                             "foods_and_farming:seed_mix"]))
    entries.update(loot_table(namespace, "baked_root",
                              "foods_and_farming:baked_root"))
    entries.update(advancement_json(namespace, "root",
                                    "foods_and_farming:baked_root",
                                    "Harvest", "Bake your first root"))
    entries.update(lang_json(namespace, "en_us", {
        "item.foods_and_farming.baked_root": "Baked Root",
        "item.foods_and_farming.seed_mix": "Seed Mix",
    }))
    entries.update(lang_json(namespace, "ja_jp", {
        "item.foods_and_farming.baked_root": "焼き根菜",
        "item.foods_and_farming.seed_mix": "種ミックス",
    }))
    return entries


def storage_mod_jar():
    """Tier 0 NeoForge: stonecutting variants, block tags, loot, lang."""
    namespace = "storage_tech"
    entries = {"META-INF/neoforge.mods.toml": neoforge_manifest(
        namespace, version="4.0.1", display_name="Storage Tech")}
    entries.update(stonecutting_recipe(namespace, "crate_from_planks",
                                       "minecraft:oak_planks",
                                       "storage_tech:crate"))
    entries.update(stonecutting_recipe(namespace, "crate_slab",
                                       "minecraft:oak_planks",
                                       "storage_tech:crate_slab", 2))
    entries.update(shaped_recipe(namespace, "crate_wall", ["CCC", "CCC", "CCC"],
                                 {"C": "storage_tech:crate"},
                                 "storage_tech:crate_wall", 3))
    entries.update(tag_json(namespace, "block", "storage_blocks",
                            ["storage_tech:crate", "storage_tech:crate_wall"]))
    entries.update(tag_json(namespace, "item", "storage_items",
                            ["storage_tech:crate"]))
    entries.update(loot_table(namespace, "crate", "storage_tech:crate"))
    entries.update(blockstate_json(namespace, "crate"))
    entries.update(block_model_json(namespace, "crate"))
    entries.update(texture_png(namespace, "crate"))
    entries.update(lang_json(namespace, "en_us", {
        "block.storage_tech.crate": "Crate",
        "block.storage_tech.crate_wall": "Crate Wall",
        "block.storage_tech.crate_slab": "Crate Slab",
    }))
    return entries


def decor_mod_jar():
    """Tier 0 NeoForge: decorative blockstates, models, textures, loot, lang."""
    namespace = "decor_blocks"
    entries = {"META-INF/neoforge.mods.toml": neoforge_manifest(
        namespace, version="1.2.7", display_name="Decor Blocks")}
    for block in ("chiseled_lamp", "tiled_floor", "reed_panel"):
        entries.update(blockstate_json(namespace, block))
        entries.update(block_model_json(namespace, block))
        entries.update(texture_png(namespace, block))
        entries.update(loot_table(namespace, block, f"{namespace}:{block}"))
        entries.update(lang_json(namespace, "en_us", {
            f"block.{namespace}.{block}": block.replace("_", " ").title(),
        }))
    entries.update(tag_json(namespace, "block", "decorative",
                            [f"{namespace}:chiseled_lamp",
                             f"{namespace}:tiled_floor",
                             f"{namespace}:reed_panel"]))
    return entries


def biome_mod_jar():
    """Tier 0 Fabric: a custom biome, its noise settings, and an item tag."""
    namespace = "biome_expansion"
    entries = {"fabric.mod.json": fabric_manifest(namespace, version="3.1.4")}
    entries.update(biome_json(namespace, "cloud_forest"))
    entries.update(noise_settings_json(namespace, "cloud_forest_noise"))
    entries.update(tag_json(namespace, "item", "biome_growth",
                            ["minecraft:fern", "minecraft:vine"]))
    entries.update(lang_json(namespace, "en_us", {
        "biome.biome_expansion.cloud_forest": "Cloud Forest",
    }))
    return entries


def recipes_mod_jar():
    """Tier 0 Fabric: recipe set, item tag and loot table."""
    namespace = "recipes_plus"
    entries = {"fabric.mod.json": fabric_manifest(namespace, version="2.0.0")}
    entries.update(shaped_recipe(namespace, "bundle_ring", [" S ", "S S", " S "],
                                 {"S": "minecraft:string"},
                                 "recipes_plus:bundle_ring"))
    entries.update(shapeless_recipe(namespace, "glow_paste",
                                    "minecraft:glowstone_dust",
                                    "recipes_plus:glow_paste", 2))
    entries.update(furnace_recipe(namespace, "brick_bundle", "smelting",
                                  "minecraft:clay_ball",
                                  "recipes_plus:brick_bundle"))
    entries.update(tag_json(namespace, "item", "crafted_parts",
                            ["recipes_plus:bundle_ring",
                             "recipes_plus:glow_paste",
                             "recipes_plus:brick_bundle"]))
    entries.update(loot_table(namespace, "glow_paste",
                              "recipes_plus:glow_paste"))
    entries.update(lang_json(namespace, "en_us", {
        "item.recipes_plus.bundle_ring": "Bundle Ring",
        "item.recipes_plus.glow_paste": "Glow Paste",
        "item.recipes_plus.brick_bundle": "Brick Bundle",
    }))
    return entries


def worldgen_mod_jar():
    """Tier 0 Fabric: a declarative dimension (type, dimension, noise, biome)."""
    namespace = "worldgen_tweaks"
    entries = {"fabric.mod.json": fabric_manifest(namespace, version="1.5.2")}
    entries.update(dimension_type_json(namespace, "sky_isles"))
    entries.update(noise_settings_json(namespace, "sky_isles_noise"))
    entries.update(biome_json(namespace, "sky_isles_plains"))
    entries.update(dimension_json(namespace, "sky_isles", "sky_isles_plains",
                                  "sky_isles_noise"))
    entries.update(tag_json(namespace, "block", "sky_isles_ground",
                            ["minecraft:grass_block", "minecraft:dirt"]))
    return entries


def building_mod_jar():
    """Tier 0 Fabric: building blockstates, models, textures, loot and lang."""
    namespace = "building_blocks"
    entries = {"fabric.mod.json": fabric_manifest(namespace, version="6.2.1")}
    for block in ("ashlar", "ashlar_slab"):
        entries.update(blockstate_json(namespace, block))
        entries.update(block_model_json(namespace, block))
        entries.update(texture_png(namespace, block))
        entries.update(loot_table(namespace, block, f"{namespace}:{block}"))
        entries.update(lang_json(namespace, "en_us", {
            f"block.{namespace}.{block}": block.replace("_", " ").title(),
        }))
    entries.update(shaped_recipe(namespace, "ashlar_bricks", ["AA", "AA"],
                                 {"A": f"{namespace}:ashlar"},
                                 f"{namespace}:ashlar_slab", 2))
    return entries


def crafting_events_jar():
    """Tier 1 NeoForge: real event-bus bytecode plus custom crafting/loot data."""
    namespace = "crafting_events"
    entries = {
        "META-INF/neoforge.mods.toml": neoforge_manifest(
            namespace, version="1.0.9", display_name="Crafting Events"),
        "com/industrial/crafting_events/CraftingEvents.class": plain_class(
            "com/industrial/crafting_events/CraftingEvents",
            "net/neoforged/neoforge/event/EventBusSubscriber"),
    }
    entries.update(shaped_recipe(namespace, "alloy_plate", ["AA", "AA"],
                                 {"A": "minecraft:copper_ingot"},
                                 "crafting_events:alloy_plate"))
    entries.update(cooking_recipe(namespace, "alloy_steep",
                                  "minecraft:copper_ingot",
                                  "crafting_events:alloy_plate"))
    entries.update(loot_modifier(namespace, "add_alloy_plate",
                                 "crafting_events:alloy_plate"))
    entries.update(tag_json(namespace, "item", "plates",
                            ["crafting_events:alloy_plate"]))
    entries.update(lang_json(namespace, "en_us", {
        "item.crafting_events.alloy_plate": "Alloy Plate",
    }))
    return entries


def loot_events_jar():
    """Tier 1 Fabric: entrypoint bytecode plus cutting data and loot modifiers."""
    namespace = "loot_events"
    entries = {
        "fabric.mod.json": fabric_manifest(
            namespace, version="1.1.3",
            entrypoints={"main": ["com.fabric.loot_events.LootEvents"]}),
        "com/fabric/loot_events/LootEvents.class": plain_class(
            "com/fabric/loot_events/LootEvents",
            "net/fabricmc/fabric/api/event/lifecycle/v1/ServerLifecycleEvents"),
    }
    entries.update(cutting_recipe(namespace, "sliced_pumpkin",
                                  "minecraft:pumpkin",
                                  [("loot_events:sliced_pumpkin", 4)]))
    entries.update(loot_modifier(namespace, "add_slice",
                                 "loot_events:sliced_pumpkin"))
    entries.update(loot_table(namespace, "sliced_pumpkin",
                              "loot_events:sliced_pumpkin"))
    entries.update(lang_json(namespace, "en_us", {
        "item.loot_events.sliced_pumpkin": "Sliced Pumpkin",
    }))
    return entries


def mixin_bridge_jar():
    """Tier 2: one liftable `@Inject` at HEAD on a verified 1.21.1 target."""
    namespace = "mixed_mixin_bridge"
    return {
        "fabric.mod.json": fabric_manifest(
            namespace, version="0.9.0", mixins=[f"{namespace}.mixins.json"]),
        f"{namespace}.mixins.json": json.dumps({
            "required": True,
            "minVersion": "0.8",
            "package": "com.mixed.mixin",
            "compatibilityLevel": "JAVA_21",
            "mixins": ["LivingEntityHurtMixin"],
            "injectors": {"defaultRequire": 1},
        }, indent=2),
        "com/mixed/mixin/LivingEntityHurtMixin.class": mixin_class(
            "com/mixed/mixin/LivingEntityHurtMixin", LIFTABLE_TARGET,
            "onHurt", INJECT_DESC, "HEAD", target_method=LIFTABLE_METHOD),
        "assets/mixed_mixin_bridge/lang/en_us.json": json.dumps(
            {"item.mixed_mixin_bridge.bridge_token": "Bridge Token"}, indent=2),
    }


def cross_tag_jar():
    """Tier 0 cross-namespace tag mod: merges tags the other JARs own.

    Its values are resolved against the rest of the pack by
    `cross_namespace_problems`, which is what makes "tag merge" a checked fact
    rather than a claim.
    """
    namespace = "cross_tag_common"
    entries = {"fabric.mod.json": fabric_manifest(namespace, version="1.4.0")}
    entries.update(tag_json(namespace, "item", "all_plates", [
        "crafting_events:alloy_plate",
        "industrial_machines:machine_frame",
        "recipes_plus:bundle_ring",
        "storage_tech:crate",
    ]))
    entries.update(tag_json(namespace, "item", "alloy_inputs", [
        "#industrial_machines:machine_parts",
        "#crafting_events:plates",
    ]))
    entries.update(tag_json(namespace, "block", "all_machines", [
        "#storage_tech:storage_blocks",
        "#industrial_machines:machine_blocks",
    ]))
    entries.update(lang_json(namespace, "en_us", {
        "tag.cross_tag_common.all_plates": "All Plates",
    }))
    return entries


# (jar file name, mod id, loader, tier, builder). The tier is the fixture's
# declared intent; `pack_structure_problems` re-derives it from the archive.
MODPACK_ROSTER = (
    ("neoforge-industrial-machines-2.3.0.jar", "industrial_machines", "neoforge",
     0, machine_mod_jar),
    ("neoforge-foods-and-farming-1.8.2.jar", "foods_and_farming", "neoforge",
     0, farming_mod_jar),
    ("neoforge-storage-tech-4.0.1.jar", "storage_tech", "neoforge", 0,
     storage_mod_jar),
    ("neoforge-decor-blocks-1.2.7.jar", "decor_blocks", "neoforge", 0,
     decor_mod_jar),
    ("fabric-biome-expansion-3.1.4.jar", "biome_expansion", "fabric", 0,
     biome_mod_jar),
    ("fabric-recipes-plus-2.0.0.jar", "recipes_plus", "fabric", 0,
     recipes_mod_jar),
    ("fabric-worldgen-tweaks-1.5.2.jar", "worldgen_tweaks", "fabric", 0,
     worldgen_mod_jar),
    ("fabric-building-blocks-6.2.1.jar", "building_blocks", "fabric", 0,
     building_mod_jar),
    ("neoforge-crafting-events-1.0.9.jar", "crafting_events", "neoforge", 1,
     crafting_events_jar),
    ("fabric-loot-events-1.1.3.jar", "loot_events", "fabric", 1,
     loot_events_jar),
    ("mixed-mixin-bridge-0.9.0.jar", "mixed_mixin_bridge", "fabric", 2,
     mixin_bridge_jar),
    ("cross-tag-common-1.4.0.jar", "cross_tag_common", "fabric", 0,
     cross_tag_jar),
)

# The checker's own vocabulary (`AdaptationTier::as_str`). Tier 0 and Tier 1 land
# in the same bracket because both adapt to a zero-JVM bundle.
TIER_BRACKET = {
    0: "native_bundle",
    1: "native_bundle",
    2: "tier2_lifted_shim",
    3: "tier3_fallback_required",
}
BRACKETS = ("auto_skipped", "native_bundle", "tier2_lifted_shim",
            "tier3_fallback_required")

MIXIN_JAR = "mixed-mixin-bridge-0.9.0.jar"
CROSS_TAG_MOD_ID = "cross_tag_common"


def roster_entry(jar_name):
    for entry in MODPACK_ROSTER:
        if entry[0] == jar_name:
            return entry
    raise SoakError(f"{jar_name!r} is not in the roster")


def expected_brackets():
    """`{bracket: count}` derived from the roster's declared tiers."""
    totals = dict.fromkeys(BRACKETS, 0)
    for entry in MODPACK_ROSTER:
        totals[TIER_BRACKET[entry[3]]] += 1
    return totals


def expected_tier_counts():
    """`{tier: count}` derived from the roster's declared tiers."""
    totals = {}
    for entry in MODPACK_ROSTER:
        totals[entry[3]] = totals.get(entry[3], 0) + 1
    return totals


def write_modpack(target):
    """Materialise the whole roster into `target`; returns `{jar name: path}`."""
    target = Path(target)
    target.mkdir(parents=True, exist_ok=True)
    written = {}
    for jar_name, _mod_id, _loader, _tier, builder in MODPACK_ROSTER:
        path = target / jar_name
        path.write_bytes(zip_bytes(builder()))
        written[jar_name] = path
    return written


# ---------------------------------------------------------------------------
# Fixture structure: the pack's own fail-closed proof
# ---------------------------------------------------------------------------


DATA_MEMBER = re.compile(r"^data/(?P<ns>[^/]+)/(?P<kind>[^/]+)/(?P<rest>.+)\.json$")
ASSET_BLOCKSTATE = re.compile(r"^assets/(?P<ns>[^/]+)/blockstates/(?P<name>[^/]+)\.json$")
ASSET_LANG_ITEM = re.compile(r"^item\.(?P<ns>[^.\"]+)\.(?P<name>[^.]+)$")


def json_members(members):
    """`{member: decoded JSON}` for every `.json` member of one JAR."""
    decoded = {}
    for name, payload in members.items():
        if not name.endswith(".json"):
            continue
        try:
            decoded[name] = json.loads(payload.decode("utf-8"))
        except (UnicodeDecodeError, ValueError) as error:
            raise SoakError(f"{name}: not valid JSON ({error})") from error
    return decoded


def declared_content(members):
    """`(items, tags)` an archive declares, read out of its own members."""
    items = set()
    tags = set()
    for name, document in json_members(members).items():
        match = DATA_MEMBER.match(name)
        if match is not None:
            namespace = match.group("ns")
            kind = match.group("kind")
            rest = match.group("rest")
            if kind in ("tags", "tag"):
                tags.add(f"{namespace}:{rest.split('/')[-1]}")
                continue
            if kind in ("recipe", "recipes") and isinstance(document, dict):
                result = document.get("result")
                if isinstance(result, dict):
                    result = [result]
                for entry in result or []:
                    if isinstance(entry, dict) and isinstance(entry.get("id"), str):
                        items.add(entry["id"])
            elif kind in ("loot_table", "loot_tables"):
                parts = rest.split("/")
                if parts[0] in ("blocks", "entities") and len(parts) > 1:
                    items.add(f"{namespace}:{parts[1]}")
        blockstate = ASSET_BLOCKSTATE.match(name)
        if blockstate is not None:
            items.add(f"{blockstate.group('ns')}:{blockstate.group('name')}")
        if name.startswith("assets/") and isinstance(document, dict):
            for key in document:
                lang = ASSET_LANG_ITEM.match(key)
                if lang is not None:
                    items.add(f"{lang.group('ns')}:{lang.group('name')}")
    return items, tags


def cross_namespace_problems(members_by_jar):
    """Every cross-tag value must resolve to an entry another JAR declares."""
    problems = []
    declared = {jar_name: declared_content(members)
                for jar_name, members in members_by_jar.items()}

    for jar_name, members in sorted(members_by_jar.items()):
        if roster_entry(jar_name)[1] != CROSS_TAG_MOD_ID:
            continue
        other_items = set()
        other_tags = set()
        for sibling, (items, tags) in declared.items():
            if sibling == jar_name:
                continue
            other_items |= items
            other_tags |= tags
        for name, document in sorted(json_members(members).items()):
            if not name.startswith(f"data/{CROSS_TAG_MOD_ID}/tags/"):
                continue
            values = document.get("values") if isinstance(document, dict) else None
            if not values:
                problems.append(f"{jar_name}: {name} declares no values")
                continue
            for value in values:
                is_tag = value.startswith("#")
                target = value[1:] if is_tag else value
                pool = other_tags if is_tag else other_items
                if target not in pool:
                    problems.append(
                        f"{jar_name}: {name} references {value!r}, which no other "
                        "JAR in the pack declares")
    return problems


def pack_structure_problems(pack):
    """Fail-closed structural audit of every JAR in the built pack."""
    pack = Path(pack)
    problems = []
    members_by_jar = {}
    for jar_name, mod_id, loader, tier, _builder in MODPACK_ROSTER:
        path = pack / jar_name
        if not path.is_file():
            problems.append(f"{jar_name}: missing from the pack directory")
            continue
        try:
            members = jar_members(path)
        except (zipfile.BadZipFile, OSError) as error:
            problems.append(f"{jar_name}: not a readable ZIP ({error})")
            continue
        try:
            verify_jar_structure(jar_name, members)
        except HarnessError as error:
            problems.append(f"{jar_name}: {error}")
            continue
        members_by_jar[jar_name] = members

        if loader == "fabric":
            manifest = json.loads(members["fabric.mod.json"].decode("utf-8"))
            if manifest.get("id") != mod_id:
                problems.append(
                    f"{jar_name}: fabric.mod.json id is {manifest.get('id')!r}, "
                    f"expected {mod_id!r}")
            if (manifest.get("depends") or {}).get("minecraft") != TARGET_MC:
                problems.append(
                    f"{jar_name}: declares no 1.21.1 Minecraft dependency")
        else:
            toml = members["META-INF/neoforge.mods.toml"].decode("utf-8")
            if f'modId="{mod_id}"' not in toml:
                problems.append(f"{jar_name}: neoforge.mods.toml lost modId")
            if 'modLoader="javafml"' not in toml:
                problems.append(f"{jar_name}: neoforge.mods.toml lost the loader")

        # The declared tier must be derivable from the archive: a Tier 1 entry is
        # one that ships bytecode on top of its data, a Tier 0 entry ships none,
        # and the Tier 2 entry ships a Mixin config plus a @Mixin class.
        classes = [name for name in members if name.endswith(".class")]
        mixin_configs = [name for name in members if name.endswith(".mixins.json")]
        if tier == 0 and (classes or mixin_configs):
            problems.append(f"{jar_name}: Tier 0 entry ships bytecode {classes}")
        if tier == 1 and not classes:
            problems.append(f"{jar_name}: Tier 1 entry ships no bytecode")
        if tier == 2:
            if not mixin_configs:
                problems.append(f"{jar_name}: Tier 2 entry ships no mixin config")
            for name in classes:
                parsed = parse_class_file(members[name])
                types = [entry["type"] for entry in parsed["annotations"]]
                if MIXIN_DESC not in types:
                    problems.append(
                        f"{jar_name}: {name} carries no @Mixin annotation")

    problems += cross_namespace_problems(members_by_jar)
    return problems


# ---------------------------------------------------------------------------
# Serverbound bodies the bots send
# ---------------------------------------------------------------------------


def move_body(x, y, z, yaw=MOVE_YAW, pitch=0.0, on_ground=True):
    """`move_player_pos_rot` (0x1b): three doubles, two floats, one flag byte."""
    return struct.pack(">dddffB", x, y, z, yaw, pitch, 1 if on_ground else 0)


# ---------------------------------------------------------------------------
# Status ping: the harness's independent player-count witness
# ---------------------------------------------------------------------------


def read_varint_stream(sock, deadline):
    """One VarInt from a blocking stream, bounded by `deadline`."""
    value = 0
    for shift in range(0, 35, 7):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("status ping: no VarInt before the deadline")
        sock.settimeout(remaining)
        byte = sock.recv(1)
        if not byte:
            raise SoakError("status ping: unexpected EOF")
        value |= (byte[0] & 0x7F) << shift
        if not byte[0] & 0x80:
            return value
    raise SoakError("status ping: oversized VarInt")


def read_exact_stream(sock, count, deadline):
    """Exactly `count` bytes from a blocking stream, bounded by `deadline`."""
    out = bytearray()
    while len(out) < count:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("status ping: no payload before the deadline")
        sock.settimeout(remaining)
        chunk = sock.recv(count - len(out))
        if not chunk:
            raise SoakError("status ping: unexpected EOF")
        out.extend(chunk)
    return bytes(out)


def split_varint(data, pos=0):
    """`(value, end position)` for the VarInt at `pos`, or `SoakError`."""
    value = 0
    for shift in range(0, 35, 7):
        if pos >= len(data):
            raise SoakError("truncated VarInt")
        byte = data[pos]
        value |= (byte & 0x7F) << shift
        pos += 1
        if not byte & 0x80:
            return value, pos
    raise SoakError("oversized VarInt")


def status_request_bytes(port):
    """The handshake + status-request pair a 1.21.1 client sends first."""
    handshake = (varint(PROTOCOL_VERSION) + encode_string("localhost")
                 + struct.pack(">H", port) + varint(1))
    return frame(0, handshake) + frame(0)


def parse_status_payload(payload):
    """The status JSON object out of one status response frame body."""
    packet_id, pos = split_varint(payload)
    if packet_id != 0:
        raise SoakError(f"status response carries packet {packet_id}, expected 0")
    length, start = split_varint(payload, pos)
    text = payload[start:start + length]
    if len(text) != length:
        raise SoakError("status response string is truncated")
    try:
        document = json.loads(text.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as error:
        raise SoakError(f"status response is not JSON ({error})") from error
    if not isinstance(document, dict):
        raise SoakError("status response is not a JSON object")
    return document


def status_sample(port, timeout=STATUS_TIMEOUT):
    """One status ping against a loopback server; returns the parsed document."""
    deadline = time.monotonic() + timeout
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
        sock.sendall(status_request_bytes(port))
        length = read_varint_stream(sock, deadline)
        if length <= 0 or length > 1 << 20:
            raise SoakError(f"status ping: frame length {length}")
        return parse_status_payload(read_exact_stream(sock, length, deadline))


def online_players(document):
    """`players.online` from a status document, or `None` when unreadable."""
    players = document.get("players") if isinstance(document, dict) else None
    if not isinstance(players, dict):
        return None
    online = players.get("online")
    return online if isinstance(online, int) else None


# ---------------------------------------------------------------------------
# Soak metrics: sampling and the fail-closed analyzer
# ---------------------------------------------------------------------------


def _status_kb(pid, key):
    try:
        text = Path(f"/proc/{pid}/status").read_text(encoding="utf-8",
                                                    errors="replace")
    except OSError:
        return None
    match = re.search(rf"(?m)^{key}:\s+(\d+)\s+kB", text)
    return int(match.group(1)) * 1024 if match else None


def rss_bytes(pid):
    """Resident set size of `pid` from `/proc/<pid>/status`, or `None`."""
    return _status_kb(pid, "VmRSS")


def peak_rss_bytes(pid):
    """Peak resident set size (VmHWM) of `pid`, or `None`."""
    return _status_kb(pid, "VmHWM")


def tick_reports(lines):
    """`[tick]` rows decoded from a server log's lines."""
    reports = []
    for line in lines:
        match = TICK_LINE.search(line)
        if match is None:
            continue
        window = int(match.group("window")) or 100
        overruns = int(match.group("over"))
        reports.append({
            "observed_tps": float(match.group("tps")),
            "mean_work_ms": float(match.group("avg")),
            "max_work_ms": float(match.group("max")),
            "overruns": overruns,
            "overrun_ratio": overruns / window,
        })
    return reports


def admission_reports(lines):
    """`[live-mods] dependency admission:` rows decoded from a server log."""
    keys = ("admitted", "client_only", "superseded", "rejected", "duplicate",
            "missing")
    rows = []
    for line in lines:
        match = ADMISSION_LINE.search(line)
        if match is not None:
            rows.append({key: int(match.group(key)) for key in keys})
    return rows


def tps_from_clock(clock):
    """Tick rate implied by `set_time`'s world-age advance between observations.

    `clock` is `[(monotonic seconds, world age)]`. The world age advances once per
    server tick (`src/main.rs::tick_environment_daylight`), so an age delta over a
    wall-clock delta is the TPS a client observes. A paused or stalled server
    advances the age slower than the wall clock, which is exactly the stall this
    witness reports.
    """
    samples = []
    for (t0, age0), (t1, age1) in zip(clock, clock[1:]):
        elapsed = t1 - t0
        advanced = age1 - age0
        if elapsed <= 0 or advanced <= 0:
            continue
        samples.append((t1, advanced / elapsed))
    return samples


def least_squares_slope(points):
    """Slope of `points` (`[(x, y)]`) in y per x, or `None` below two points."""
    if len(points) < 2:
        return None
    count = len(points)
    mean_x = sum(x for x, _ in points) / count
    mean_y = sum(y for _, y in points) / count
    numerator = sum((x - mean_x) * (y - mean_y) for x, y in points)
    denominator = sum((x - mean_x) ** 2 for x, _ in points)
    if denominator == 0:
        return None
    return numerator / denominator


def analyze_soak(samples, duration_sec, limits=None):
    """Verdict for one soak window; fails closed on leaks, stalls and thin data.

    `samples` are dicts carrying any of `t`, `rss`, `tps`, `overrun_ratio` and
    `players`. Missing fields are skipped (a non-Linux host has no `/proc` RSS),
    but a window with no tick-rate observation at all is a failure: an unmeasured
    soak proves nothing.
    """
    limits = dict(DEFAULT_LIMITS if limits is None else limits)
    problems = []
    notes = []
    tick = {}
    rss = {}

    if len(samples) < limits["min_samples"]:
        problems.append(
            f"only {len(samples)} sample(s); at least {limits['min_samples']} "
            "are needed to judge a soak window")

    tps_values = [(sample["t"], sample["tps"]) for sample in samples
                  if sample.get("tps") is not None]
    if not tps_values:
        problems.append("no tick-rate observation: no [tick] line and no set_time "
                        "world-age delta was recorded")
    else:
        worst = min(tps_values, key=lambda pair: pair[1])
        tick["observations"] = len(tps_values)
        tick["min_tps"] = worst[1]
        tick["min_tps_at"] = worst[0]
        tick["mean_tps"] = sum(value for _, value in tps_values) / len(tps_values)
        if worst[1] < limits["min_tps"]:
            problems.append(
                f"tick stall: observed {worst[1]:.2f} TPS at t={worst[0]:.2f}s, "
                f"below the {limits['min_tps']:.2f} TPS floor")

    overruns = [(sample["t"], sample["overrun_ratio"]) for sample in samples
                if sample.get("overrun_ratio") is not None]
    if overruns:
        worst_overrun = max(overruns, key=lambda pair: pair[1])
        tick["max_overrun_ratio"] = worst_overrun[1]
        if worst_overrun[1] > limits["max_overrun_ratio"]:
            problems.append(
                "tick stall: {:.1%} of ticks overran the tick budget in one "
                "window (limit {:.1%})".format(worst_overrun[1],
                                               limits["max_overrun_ratio"]))

    rss_points = [(sample["t"], sample["rss"]) for sample in samples
                  if sample.get("rss") is not None]
    if len(rss_points) < 2:
        notes.append("no resident-memory series: /proc/<pid>/status was "
                     "unreadable, so RSS growth is unjudged")
    else:
        slope = least_squares_slope(rss_points)
        first = rss_points[0][1]
        last = rss_points[-1][1]
        growth = last - first
        growth_fraction = growth / first if first else 0.0
        rss.update({
            "samples": len(rss_points),
            "first_bytes": first,
            "last_bytes": last,
            "peak_bytes": max(value for _, value in rss_points),
            "growth_bytes": growth,
            "growth_fraction": growth_fraction,
            "slope_bytes_per_sec": slope,
        })
        if slope is not None and slope > limits["max_rss_slope_bytes_per_sec"]:
            problems.append(
                "memory leak slope: {:.1f} MiB/s over {:.1f}s exceeds the "
                "{:.1f} MiB/s bound".format(
                    slope / MIB, duration_sec,
                    limits["max_rss_slope_bytes_per_sec"] / MIB))
        if (duration_sec >= 2.0
                and growth_fraction > limits["max_rss_growth_fraction"]):
            problems.append(
                "memory growth: RSS rose {:.1%} inside the window (bound "
                "{:.1%})".format(growth_fraction,
                                 limits["max_rss_growth_fraction"]))
        if last > limits["max_rss_absolute"]:
            problems.append("memory ceiling: RSS reached {:.1f} MiB".format(
                last / MIB))

    return {
        "verdict": "pass" if not problems else "fail",
        "duration_sec": duration_sec,
        "samples": len(samples),
        "problems": problems,
        "notes": notes,
        "tick": tick,
        "rss": rss,
        "limits": limits,
    }


# ---------------------------------------------------------------------------
# Soak clients
# ---------------------------------------------------------------------------


def client_plan(count):
    """`[{"name", "creative"}]`: an alternating Survival/Creative roster."""
    plan = []
    for index in range(count):
        creative = index % 2 == 1
        plan.append({
            "name": "Soak{}{:02d}".format("C" if creative else "S", index + 1),
            "creative": creative,
        })
    return plan


class SoakClient:
    """One concurrent Protocol 767 bot: join, then walk/chat/craft until the end.

    Every packet is sent from this client's own thread on its own socket, so the
    four sessions genuinely overlap; the shared `start` event is what makes the
    measured window common to all of them.
    """

    def __init__(self, port, name, creative, duration, view_distance=VIEW_DISTANCE):
        self.port = port
        self.name = name
        self.creative = creative
        self.duration = duration
        self.view_distance = view_distance
        self.session = None
        self.error = None
        self.ready = False
        self.window_end = None
        self.moves = 0
        self.commands = 0
        self.creative_slots = 0
        self.clicks = 0
        self.stats_requests = 0
        self.clock = []
        self.replies = []
        self.game_mode = None
        self.creative_slot_seeded = False
        self.stats_awarded = False
        self._pos = None
        self._remote = None
        self._leg = 0.0
        self._direction = 1
        self._clock_len = 0
        self._chat_len = 0

    # -- connection --------------------------------------------------------

    def _connect(self):
        self.session = PlaySession(self.port, name=self.name,
                                   view_distance=self.view_distance)
        self.session.open()
        self.session.login()
        self.session.configure()
        self.session.join()
        if self.session.position is not None:
            self._pos = [self.session.position["x"], self.session.position["y"],
                         self.session.position["z"]]

    # -- driving -----------------------------------------------------------

    def _note_clock(self):
        times = self.session.set_times
        if len(times) <= self._clock_len:
            return
        self._clock_len = len(times)
        self.clock.append((time.monotonic(), times[-1]["age"]))

    def _note_chats(self):
        chats = self.session.system_chats
        if len(chats) <= self._chat_len:
            return
        for body in chats[self._chat_len:]:
            self.replies.append(body)
        self._chat_len = len(chats)

    def _step_move(self):
        """Walk toward a chunk boundary, re-basing on every server correction."""
        remote = self.session.position
        if remote is not None:
            key = (round(remote["x"], 3), round(remote["y"], 3),
                   round(remote["z"], 3), remote["teleport_id"])
            if key != self._remote:
                self._remote = key
                self._pos = [remote["x"], remote["y"], remote["z"]]
        if self._pos is None:
            return
        self._leg += MOVE_STEP
        if self._leg >= MOVE_REACH:
            self._direction = -1
        elif self._leg <= -MOVE_REACH:
            self._direction = 1
        self._pos[0] += MOVE_STEP * self._direction
        self.session.send(protocol().c2s("move_player_pos_rot"),
                          move_body(*self._pos))
        self.moves += 1

    def _survival_beat(self):
        """Chat roster query, an inventory click, and a statistics request."""
        self.session.command("list")
        self.commands += 1
        self.session.click(MENU_HOTBAR_FIRST, BUTTON_LEFT, CLICK_MODE_PICKUP,
                           MENU_WINDOW_PLAYER)
        self.clicks += 1
        self.session.request_stats()
        self.stats_requests += 1

    def _creative_beat(self, stone_id):
        """Seed the hotbar from the creative inventory and swing at a block."""
        self.session.creative_slot(MENU_HOTBAR_FIRST, stone_id, 64)
        self.creative_slots += 1
        self.session.start_destroy((0, 0, 0), self.creative_slots)
        self.session.command("list")
        self.commands += 1

    def _drive(self):
        deadline = time.monotonic() + self.duration
        stone_id = protocol().item_id("minecraft:stone")
        if self.creative:
            self.session.command("gamemode creative")
            self.commands += 1
            self.session.pump(
                20.0, until=lambda: self.session.last_game_mode() == GAMEMODE_CREATIVE)
        last_beat = 0.0
        while time.monotonic() < deadline:
            self._step_move()
            self.session.pump(0.05)
            self._note_clock()
            self._note_chats()
            now = time.monotonic()
            if now - last_beat >= BEAT_SEC:
                last_beat = now
                if self.creative:
                    self._creative_beat(stone_id)
                else:
                    self._survival_beat()
        self._note_clock()
        self._note_chats()
        self.window_end = time.monotonic()
        self.game_mode = self.session.last_game_mode()
        slot = self.session.slots.get(MENU_HOTBAR_FIRST) or {}
        self.creative_slot_seeded = slot.get("item") == stone_id
        self.stats_awarded = bool(self.session.award_stats)

    def run(self, start):
        """Thread body: join, wait for the shared window start, then drive."""
        failures = (SessionError, ProtocolError, OSError, TimeoutError,
                    TableError, HarnessError)
        try:
            self._connect()
        except failures as error:
            self.error = f"connect: {type(error).__name__}: {error}"
            return
        self.ready = True
        if not start.wait(timeout=READY_TIMEOUT):
            self.error = "the soak window never started"
            return
        try:
            self._drive()
        except failures as error:
            self.error = f"{type(error).__name__}: {error}"
        finally:
            if self.session is not None:
                self.session.close()

    def summary(self, names):
        """The facts the report rows are built from, after the thread is done."""
        session = self.session
        roster_reply = None
        for body in self.replies:
            if all(name.encode("utf-8") in body for name in names):
                roster_reply = body
                break
        return {
            "name": self.name,
            "creative": self.creative,
            "error": self.error,
            "connected": self.error is None,
            "ready": self.ready,
            "moves": self.moves,
            "commands": self.commands,
            "clicks": self.clicks,
            "creative_slots": self.creative_slots,
            "stats_requests": self.stats_requests,
            "chunks": len(session.chunks) if session else 0,
            "chunk_batches": session.chunk_batches if session else 0,
            "keep_alives": session.keep_alives if session else 0,
            "teleports": session.teleports if session else 0,
            "pongs": len(session.pongs) if session else 0,
            "disconnects": list(session.disconnects) if session else [],
            "unknown_packets": dict(session.unknown) if session else {},
            "position_synced": session.position is not None if session else False,
            "roster_reply_seen": roster_reply is not None,
            "game_mode": self.game_mode,
            "creative_slot_seeded": self.creative_slot_seeded,
            "stats_awarded": self.stats_awarded,
            "clock": list(self.clock),
            "window_end": self.window_end,
        }


# ---------------------------------------------------------------------------
# Live legs
# ---------------------------------------------------------------------------


def live_input_problems(megu, mod_check):
    """Named problems with the two binary inputs, empty when both are usable."""
    problems = []
    for label, value in (("--megu-bin", megu), ("--mod-check-bin", mod_check)):
        if not value:
            problems.append(f"{label} was not given")
            continue
        path = Path(value)
        if not path.is_file():
            problems.append(f"{label} does not name a file: {value}")
        elif path.stat().st_size == 0:
            problems.append(f"{label} names an empty file: {value}")
    return problems


def server_environment(port, world, mods_dir, assets_dir=None):
    """Child environment for one boot: every inherited `MEGU_*` is dropped."""
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("MEGU_")}
    env.update({
        "MEGU_BIND_ADDR": "127.0.0.1",
        "MEGU_PORT": str(port),
        "MEGU_ONLINE_MODE": "0",
        "MEGU_RESOURCE_PACK_URL": "",
        "MEGU_ANTICHEAT": "off",
        "MEGU_ENABLE_QUERY": "0",
        "MEGU_SEED": "12026",
        "MEGU_WORLD_DIR": str(world),
        "MEGU_MODS_DIR": str(mods_dir),
        # The sandbox's operator path: this is what lets a connected client run
        # `/gamemode` and `/list` at level 4.
        "MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1",
    })
    if assets_dir:
        env["MEGU_ASSETS_DIR"] = str(assets_dir)
        env["MEGU_VERSION_DIR"] = str(assets_dir)
    return env


def check_leg(report, mod_check, pack, root):
    """Classify the pack with the shipped checker and audit its report."""
    out = root / "adapt_out"
    result = run_command([mod_check, "--adapt-mods-dir", pack, "--out", out,
                          "--json"], timeout=CHECK_TIMEOUT)
    if result.stderr and SERVER_PANIC.search(result.stderr):
        report.fail("check/no-panic",
                    f"megu-mod-check panicked\n{result.stderr[-2000:]}")
        return None
    document = None
    if result.stdout.strip():
        try:
            document = parse_json_stdout(result, "megu-mod-check --adapt-mods-dir")
        except HarnessError as error:
            report.fail("check/valid-json", str(error))
            return None
    report.require(
        "check/valid-json", isinstance(document, dict),
        f"megu-mod-check emitted no JSON report\n"
        f"stdout: {result.stdout[-2000:]}\nstderr: {result.stderr[-2000:]}")
    if not isinstance(document, dict):
        return None
    report.require("check/exit-0", result.returncode == 0,
                   f"exit {result.returncode}: {result.stderr[-2000:]}")

    problems = []
    if document.get("schema") != "megu-mods-dir-adaptation/1":
        problems.append(f"schema is {document.get('schema')!r}")
    if document.get("jars_found") != len(MODPACK_ROSTER):
        problems.append(f"jars_found is {document.get('jars_found')!r}, "
                        f"expected {len(MODPACK_ROSTER)}")
    report.require("check/schema", not problems, problems or "schema OK")

    problems = []
    if document.get("verdict") != "adapted":
        problems.append(f"verdict is {document.get('verdict')!r}, expected "
                        "'adapted' (no JAR may need a Tier 3 fallback)")
    expected = expected_brackets()
    if document.get("totals") != expected:
        problems.append("totals {!r} != {!r}".format(document.get("totals"),
                                                     expected))
    report.require("check/tier-totals", not problems, problems or "totals OK")

    by_jar = {}
    for entry in document.get("jars") or []:
        if isinstance(entry, dict) and isinstance(entry.get("jar"), str):
            by_jar[entry["jar"]] = entry
    missing = [entry[0] for entry in MODPACK_ROSTER if entry[0] not in by_jar]
    report.require("check/per-jar-present", not missing,
                   f"the report omits {missing}" if missing
                   else f"{len(MODPACK_ROSTER)} JARs reported")

    problems = []
    for jar_name, mod_id, _loader, tier, _builder in MODPACK_ROSTER:
        entry = by_jar.get(jar_name)
        if entry is None:
            problems.append(f"{jar_name}: absent from the report")
            continue
        if entry.get("tier") != TIER_BRACKET[tier]:
            problems.append(
                f"{jar_name}: tier {entry.get('tier')!r}, expected "
                f"{TIER_BRACKET[tier]!r} (roster tier {tier})")
        if entry.get("blockers"):
            problems.append(f"{jar_name}: blockers {entry['blockers']}")
        if entry.get("security_threats"):
            problems.append(f"{jar_name}: security threats "
                            f"{entry['security_threats']}")
        reported_id = entry.get("mod_id") or entry.get("inferred_mod_id")
        if reported_id != mod_id:
            problems.append(f"{jar_name}: mod id {reported_id!r}, expected "
                            f"{mod_id!r}")
    report.require("check/per-jar-tier", not problems,
                   problems or "every JAR classified as the roster declares")

    # The 0-vs-1 split the bracket collapses, read off the report's own data
    # summary rather than a hand-written expectation.
    problems = []
    for jar_name, _mod_id, _loader, tier, _builder in MODPACK_ROSTER:
        if tier == 2:
            continue
        data = (by_jar.get(jar_name) or {}).get("data") or {}
        classes = data.get("java_class_members")
        if classes is None:
            problems.append(f"{jar_name}: the report carries no data summary")
        elif tier == 1 and classes == 0:
            problems.append(f"{jar_name}: Tier 1 entry reports no bytecode")
        elif tier == 0 and classes:
            problems.append(f"{jar_name}: Tier 0 entry reports {classes} class "
                            "member(s)")
    report.require("check/tier0-vs-tier1-derived", not problems,
                   problems or "9 Tier 0 entries carry no bytecode, 2 Tier 1 do")

    problems = []
    for jar_name, _mod_id, _loader, tier, _builder in MODPACK_ROSTER:
        if tier != 1:
            continue
        culinary = (by_jar.get(jar_name) or {}).get("culinary") or {}
        if not culinary.get("loot_modifiers"):
            problems.append(f"{jar_name}: no loot modifier discovered")
        if not (culinary.get("cooking_recipes")
                or culinary.get("cutting_recipes")):
            problems.append(f"{jar_name}: no cooking/cutting recipe discovered")
    report.require("check/tier1-declarative-surface", not problems,
                   problems or "both Tier 1 mods expose a culinary data surface")

    problems = []
    scan = (by_jar.get(MIXIN_JAR) or {}).get("mixin_scan") or {}
    if not scan:
        problems.append("the Tier 2 JAR carries no mixin scan")
    else:
        sites_found = scan.get("sites_found")
        lifted_hooks = scan.get("lifted_hooks")
        has_sites = (
            (isinstance(sites_found, int) and sites_found > 0)
            or bool(lifted_hooks)
            or bool(scan.get("sites"))
        )
        if not has_sites:
            problems.append("the mixin scan found no injection site")
        verdict = scan.get("verdict")
        if isinstance(verdict, str) and verdict != "fully_liftable":
            problems.append(f"mixin verdict is {verdict!r}")
    report.require("check/tier2-mixin-lifted", not problems,
                   problems or "the Mixin site lifts onto a standard hook")
    return document


def boot_server(report, label, megu, pack, world, assets_dir=None):
    """Boot one server on the mounted pack; returns `(server, port)`."""
    port = free_port()
    server = ServerProcess(
        megu, server_environment(port, world, pack, assets_dir), world)
    try:
        server.start()
        server.wait_listening(timeout=BOOT_TIMEOUT)
    except (SessionError, OSError) as error:
        report.fail(f"{label}/listens", str(error))
        server.terminate()
        return None, None
    report.pass_(f"{label}/listens")
    return server, port


def admission_row(server):
    """The last `[live-mods] dependency admission:` census, or `None`."""
    rows = admission_reports(list(server.lines))
    return rows[-1] if rows else None


def admission_problems(row, expected):
    """Problems with one admission census against the expected JAR count."""
    if row is None:
        return ["no [live-mods] dependency admission row: the pack was never "
                "mounted"]
    problems = []
    if row["admitted"] != expected:
        problems.append(f"admitted {row['admitted']}, expected {expected}")
    if row["rejected"]:
        problems.append(f"{row['rejected']} JAR(s) rejected")
    if row["missing"]:
        problems.append(f"{row['missing']} missing dependency/ies")
    return problems


def run_soak(report, server, port, plan, duration):
    """Drive the concurrent bots and sample the server across the window."""
    clients = [SoakClient(port, entry["name"], entry["creative"], duration)
               for entry in plan]
    start = threading.Event()
    threads = [threading.Thread(target=client.run, args=(start,), daemon=True,
                                name=client.name)
               for client in clients]
    samples = []
    window_start = None
    pid = server.proc.pid if server.proc is not None else None
    status_reads = 0
    players_seen = []
    try:
        for thread in threads:
            thread.start()
        deadline = time.monotonic() + READY_TIMEOUT
        while time.monotonic() < deadline:
            if all(client.ready or client.error for client in clients):
                break
            time.sleep(0.05)
        not_ready = {client.name: client.error for client in clients
                     if not client.ready}
        report.require("soak/all-clients-joined", not not_ready,
                       not_ready or f"{len(clients)} clients joined")
        window_start = time.monotonic()
        start.set()
        window_deadline = window_start + duration
        next_status = window_start
        cursor = 0
        while time.monotonic() < window_deadline + 5.0:
            if all(not thread.is_alive() for thread in threads):
                break
            now = time.monotonic()
            index = now - window_start
            lines = list(server.lines)
            new_lines = lines[cursor:]
            cursor = len(lines)
            sample = {"t": index, "rss": None, "tps": None, "overrun_ratio": None,
                      "players": None}
            if pid is not None:
                sample["rss"] = rss_bytes(pid)
            for row in tick_reports(new_lines):
                samples.append({"t": index, "source": "tick",
                                "tps": row["observed_tps"],
                                "overrun_ratio": row["overrun_ratio"]})
            if now >= next_status:
                next_status = now + 1.0
                try:
                    # A short bound keeps one wedged status reply from stretching
                    # the sampling loop past the window it is measuring.
                    document = status_sample(port, timeout=2.0)
                except (OSError, SoakError, TimeoutError):
                    document = None
                if document is not None:
                    status_reads += 1
                    online = online_players(document)
                    sample["players"] = online
                    if online is not None:
                        players_seen.append(online)
            samples.append(sample)
            time.sleep(0.25)
    finally:
        start.set()
        for thread in threads:
            thread.join(timeout=SHUTDOWN_TIMEOUT)

    names = [client.name for client in clients]
    summaries = [client.summary(names) for client in clients]
    window_end = max([entry["window_end"] or (window_start or 0.0)
                      for entry in summaries] or [window_start or 0.0])
    window = max(1e-6, window_end - (window_start or window_end))

    for entry in summaries:
        name = entry["name"]
        report.require(f"soak/{name}/connected", entry["connected"],
                       entry["error"] or "connected for the whole window")
        report.require(f"soak/{name}/chunks", entry["chunks"] >= MIN_PLAY_CHUNKS,
                       f"{entry['chunks']} chunk column(s), expected at least "
                       f"{MIN_PLAY_CHUNKS}")
        min_keep_alives = 1 if window >= 16.0 else 0
        report.require(f"soak/{name}/keep-alive", entry["keep_alives"] >= min_keep_alives,
                       f"{entry['keep_alives']} keep-alive(s) answered "
                       f"(window {window:.1f}s)")
        report.require(f"soak/{name}/movement", entry["moves"] >= 10,
                       f"{entry['moves']} movement packet(s)")
        report.require(f"soak/{name}/roster-reply", entry["roster_reply_seen"],
                       "no /list reply carried every connected name")
        if entry["creative"]:
            report.require(
                f"soak/{name}/creative",
                entry["game_mode"] == GAMEMODE_CREATIVE
                and entry["creative_slot_seeded"],
                f"game mode {entry['game_mode']!r}, hotbar seeded "
                f"{entry['creative_slot_seeded']}")
        else:
            report.require(
                f"soak/{name}/survival",
                entry["game_mode"] != GAMEMODE_CREATIVE and entry["stats_awarded"],
                f"game mode {entry['game_mode']!r}, statistics awarded "
                f"{entry['stats_awarded']}")
        report.require(f"soak/{name}/no-protocol-error",
                       not entry["disconnects"] and not entry["error"],
                       entry["disconnects"] or entry["error"] or "clean")

    problems = []
    if not status_reads:
        problems.append("no status ping answered during the window")
    elif players_seen and max(players_seen) != len(clients):
        problems.append(f"status reports online={max(players_seen)}, expected "
                        f"{len(clients)}")
    report.require("soak/status-online", not problems,
                   problems or f"{len(clients)} player(s) per the status ping")

    for entry in summaries:
        for at, tps in tps_from_clock(entry["clock"]):
            samples.append({"t": at - (window_start or at), "source": "world_clock",
                            "tps": tps})
    samples.sort(key=lambda sample: sample.get("t") or 0.0)
    analysis = analyze_soak(samples, window)
    for note in analysis["notes"]:
        report.skip("metrics/note", note)
    report.require("metrics/verdict", analysis["verdict"] == "pass",
                   analysis["problems"] or "bounded RSS and no tick stall")
    return {
        "samples": samples,
        "analysis": analysis,
        "clients": summaries,
        "window_sec": window,
        "status_reads": status_reads,
    }


def shutdown_leg(report, label, server):
    """SIGTERM the server and judge the shutdown: clean exit, no panic."""
    code = server.terminate(timeout=SHUTDOWN_TIMEOUT)
    report.require(f"{label}/clean-exit", code == 0,
                   f"exit code {code!r} after SIGTERM")
    text = server.stderr_text()
    fatal = stderr_fatal_lines(text)
    panics = SERVER_PANIC.findall(text)
    report.require(f"{label}/no-panic", not fatal and not panics,
                   (fatal + panics) or "no panic in the server stderr")


def restart_leg(report, megu, pack, world, assets_dir=None):
    """Boot the same world again and prove it reloads and re-admits the pack."""
    server, port = boot_server(report, "restart", megu, pack, world, assets_dir)
    if server is None:
        return
    try:
        problems = admission_problems(admission_row(server), len(MODPACK_ROSTER))
        report.require("restart/mod-admission", not problems,
                       problems or f"{len(MODPACK_ROSTER)} mods admitted")
        try:
            session = PlaySession(port, name="ReloadProbe")
            session.open()
            session.login()
            session.configure()
            session.join()
            try:
                report.require(
                    "restart/world-reloads",
                    len(session.chunks) >= MIN_PLAY_CHUNKS
                    and session.position is not None,
                    f"{len(session.chunks)} chunk column(s), position synced "
                    f"{session.position is not None}")
            finally:
                session.close()
        except (SessionError, ProtocolError, OSError, TimeoutError,
                TableError) as error:
            report.fail("restart/world-reloads",
                        f"{type(error).__name__}: {error}")
    finally:
        shutdown_leg(report, "restart", server)


def write_receipt(path, payload):
    """Write one JSON receipt; returns the path it wrote."""
    target = Path(path)
    if target.parent and not target.parent.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n",
                      encoding="utf-8")
    return target


def receipt_for(report, label, extra):
    """The `megu-modpack-soak-receipt/1` document for one run."""
    body = report.to_json(label)
    body["schema"] = RECEIPT_SCHEMA
    body.update(extra)
    return body


def emit(report, receipt, label, report_path, root, sandbox, keep):
    """Write the receipt when asked, print the summary, clean the sandbox."""
    if report_path:
        path = write_receipt(report_path, receipt_for(report, label, receipt))
        print(f"receipt: {path}")
    status = report.emit(label)
    if keep:
        print(f"sandbox: {root}")
    elif not sandbox:
        shutil.rmtree(root, ignore_errors=True)
    return status


def run_live(megu, mod_check, clients=DEFAULT_CLIENTS,
             duration=DEFAULT_DURATION_SEC, report_path=None, sandbox=None,
             keep=False, datapacks=None, assets_dir=None):
    """Classify the pack, soak it with concurrent clients, then restart it."""
    report = Report()
    problems = live_input_problems(megu, mod_check)
    if problems:
        for problem in problems:
            print(f"FAIL: {problem}")
        return 1
    try:
        require_binary(mod_check, "--mod-check-bin")
        require_binary(megu, "--megu-bin")
        protocol()
    except (HarnessError, TableError) as error:
        print(f"FAIL: {error}")
        return 1

    root = Path(sandbox) if sandbox else scratch_dir("megu-modpack-soak-")
    receipt = {
        "mode": "live",
        "clients": clients,
        "duration_sec": duration,
        "tiers": {str(tier): count
                  for tier, count in sorted(expected_tier_counts().items())},
        "brackets": expected_brackets(),
        "jars": [entry[0] for entry in MODPACK_ROSTER],
    }
    pack = root / "mods"
    try:
        write_modpack(pack)
        structural = pack_structure_problems(pack)
    except (SoakError, HarnessError, OSError) as error:
        report.fail("pack/structure", f"{type(error).__name__}: {error}")
        return emit(report, receipt, "modpack soak e2e", report_path, root,
                    sandbox, keep)
    report.require("pack/structure", not structural,
                   structural or f"{len(MODPACK_ROSTER)} JARs verified")

    try:
        check_leg(report, mod_check, pack, root)
    except (SoakError, HarnessError, OSError, subprocess.TimeoutExpired) as error:
        report.fail("check/aborted", f"{type(error).__name__}: {error}")

    packs = datapacks
    if packs is None:
        candidate = TESTS_DIR.parent / "datapacks"
        packs = candidate if datapack_root(candidate) else None
    tree = make_sandbox(root / "tree", packs, assets_dir)
    world = tree["world"]
    server, port = boot_server(report, "boot", megu, pack, world, assets_dir)
    if server is None:
        return emit(report, receipt, "modpack soak e2e", report_path, root,
                    sandbox, keep)
    soak = None
    try:
        admission = admission_problems(admission_row(server),
                                      len(MODPACK_ROSTER))
        report.require("boot/mod-admission", not admission,
                       admission or f"{len(MODPACK_ROSTER)} mods admitted")
        soak = run_soak(report, server, port, client_plan(clients), duration)
    finally:
        shutdown_leg(report, "boot1", server)
    if soak is not None:
        receipt["soak"] = {
            "window_sec": soak["window_sec"],
            "status_reads": soak["status_reads"],
            "analysis": soak["analysis"],
            "clients": soak["clients"],
        }
    restart_leg(report, megu, pack, world, assets_dir)
    return emit(report, receipt, "modpack soak e2e", report_path, root, sandbox,
                keep)


# ---------------------------------------------------------------------------
# Hermetic self-test
# ---------------------------------------------------------------------------


def expect(condition, message):
    if not condition:
        raise AssertionError(message)


def status_listener(document, state):
    """A one-shot loopback status server that validates the request it gets.

    It answers `document` and records `state["bad_packet"]` when the request's
    first packet id is not `0x00`, so the round-trip covers both directions of the
    codec instead of only the reply parser.
    """
    payload = json.dumps(document).encode("utf-8")
    body = varint(0) + varint(len(payload)) + payload
    response = varint(len(body)) + body
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    state["port"] = listener.getsockname()[1]

    def serve():
        try:
            conn, _ = listener.accept()
        except OSError:
            listener.close()
            return
        with conn:
            conn.settimeout(STATUS_TIMEOUT)
            try:
                for _ in range(2):
                    length = read_varint_stream(conn, time.monotonic() + 5)
                    request = read_exact_stream(conn, length,
                                                time.monotonic() + 5)
                    packet_id, _ = split_varint(request)
                    if packet_id != 0:
                        state["bad_packet"] = packet_id
                conn.sendall(response)
            except (OSError, SoakError, TimeoutError) as error:
                state["error"] = str(error)
        listener.close()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return thread


def self_test(report_path=None):
    """Hermetic suite: pack builder, codec, analyzer, report schema, entry."""
    report = Report()
    root = scratch_dir("megu-modpack-soak-self-")
    try:
        status = _self_test_checks(report, root)
    finally:
        shutil.rmtree(root, ignore_errors=True)
    if report_path:
        receipt = receipt_for(report, "self-test", {"mode": "self-test",
                                                    "checks_performed": True})
        print(f"receipt: {write_receipt(report_path, receipt)}")
    return status


def _self_test_checks(report, root):
    def check(name):
        def register(function):
            try:
                function()
            except AssertionError as error:
                report.fail(name, str(error) or "assertion failed")
            except Exception as error:  # noqa: BLE001 - report, never abort
                report.fail(name, f"{type(error).__name__}: {error}")
            else:
                report.pass_(name)
            return function
        return register

    pack = root / "mods"
    write_modpack(pack)

    @check("pack/members-and-manifests")
    def _pack_members():
        expect(len(list(pack.iterdir())) == len(MODPACK_ROSTER),
               f"{len(list(pack.iterdir()))} files for {len(MODPACK_ROSTER)} "
               "roster entries")
        for jar_name, mod_id, loader, _tier, _builder in MODPACK_ROSTER:
            members = jar_members(pack / jar_name)
            verify_jar_structure(jar_name, members)
            expect(json_members(members), f"{jar_name}: ships no JSON data")
            if loader == "fabric":
                manifest = json.loads(members["fabric.mod.json"].decode("utf-8"))
                expect(manifest["id"] == mod_id, f"{jar_name}: wrong mod id")
                expect(manifest["depends"]["minecraft"] == TARGET_MC,
                       f"{jar_name}: wrong Minecraft range")
                expect(manifest["schemaVersion"] == 1,
                       f"{jar_name}: not schemaVersion 1")
            else:
                toml = members["META-INF/neoforge.mods.toml"].decode("utf-8")
                expect(f'modId="{mod_id}"' in toml,
                       f"{jar_name}: modId missing from the TOML")
                expect('loaderVersion="[4,)"' in toml,
                       f"{jar_name}: loader version missing from the TOML")
                expect(f'versionRange="{TARGET_MC}"' in toml
                       or "[1.21.1,1.22)" in toml,
                       f"{jar_name}: the TOML does not declare 1.21.1")

    @check("pack/bytecode-are-jvms-classes")
    def _pack_classes():
        for jar_name, _mod_id, _loader, tier, _builder in MODPACK_ROSTER:
            members = jar_members(pack / jar_name)
            classes = [name for name in members if name.endswith(".class")]
            expect(bool(classes) == (tier >= 1),
                   f"{jar_name}: bytecode presence does not match tier {tier}")
            for name in classes:
                expect(members[name][:4] == b"\xca\xfe\xba\xbe",
                       f"{jar_name}: {name} does not start with 0xCAFEBABE")
                parsed = parse_class_file(members[name])
                expect(parsed["this"] == name[:-len(".class")],
                       f"{jar_name}: {name} declares this_class "
                       f"{parsed['this']!r}")
                expect(parsed["methods"], f"{jar_name}: {name} has no methods")
            for name in members:
                if name.endswith(".json"):
                    expect(members[name].strip()[:1] in (b"{", b"["),
                           f"{jar_name}: {name} is not a JSON document")

    @check("pack/mixin-annotation-targets")
    def _pack_mixin():
        members = jar_members(pack / MIXIN_JAR)
        config = json.loads(
            members["mixed_mixin_bridge.mixins.json"].decode("utf-8"))
        expect(config["mixins"] == ["LivingEntityHurtMixin"],
               f"the mixin config registers {config['mixins']!r}")
        expect(config["package"] == "com.mixed.mixin",
               f"the mixin package is {config['package']!r}")
        parsed = parse_class_file(
            members["com/mixed/mixin/LivingEntityHurtMixin.class"])
        annotations = {entry["type"] for entry in parsed["annotations"]}
        expect(MIXIN_DESC in annotations, "the mixin class lost its @Mixin")
        mixes = [entry for entry in parsed["annotations"]
                 if entry["type"] == MIXIN_DESC][0]
        targets = mixes["elements"].get("value")
        expect(isinstance(targets, list) and targets,
               f"the @Mixin target list is {targets!r}")
        site = parsed["methods"][0]["annotations"][0]
        expect(site["type"] == INJECT_DESC,
               f"the injection site is {site['type']!r}")
        expect(site["elements"].get("method") == LIFTABLE_METHOD,
               f"the target method is {site['elements'].get('method')!r}")
        at = site["elements"].get("at") or {}
        expect(at.get("type") == AT_DESC, f"the @At annotation is {at!r}")
        expect(at["elements"].get("value") == "HEAD",
               f"the injection point is {at['elements'].get('value')!r}")

    @check("pack/cross-namespace-tags-resolve")
    def _pack_cross_tags():
        members_by_jar = {jar_name: jar_members(pack / jar_name)
                          for jar_name, *_ in MODPACK_ROSTER}
        problems = cross_namespace_problems(members_by_jar)
        expect(not problems, f"unresolved cross-namespace values: {problems}")
        cross = members_by_jar["cross-tag-common-1.4.0.jar"]
        tags = [name for name in cross if "/tags/" in name]
        expect(len(tags) == 3, f"the cross-tag mod ships {len(tags)} tag files")

    @check("pack/broken-cross-tag-fails-closed")
    def _pack_cross_tag_negative():
        members_by_jar = {jar_name: jar_members(pack / jar_name)
                          for jar_name, *_ in MODPACK_ROSTER}
        cross = dict(members_by_jar["cross-tag-common-1.4.0.jar"])
        name = "data/cross_tag_common/tags/item/all_plates.json"
        document = json.loads(cross[name].decode("utf-8"))
        document["values"] = ["nowhere_mod:missing_plate"]
        cross[name] = json.dumps(document).encode("utf-8")
        members_by_jar["cross-tag-common-1.4.0.jar"] = cross
        problems = cross_namespace_problems(members_by_jar)
        expect(problems, "an unresolvable cross-namespace value audited clean")
        expect(any("nowhere_mod:missing_plate" in problem for problem in problems),
               f"the dangling value was not named: {problems}")

    @check("pack/structure-audit-is-green")
    def _pack_structure():
        problems = pack_structure_problems(pack)
        expect(not problems, f"the pack failed its own audit: {problems}")

    @check("pack/missing-jar-fails-closed")
    def _pack_missing():
        broken = root / "broken_pack"
        broken.mkdir(exist_ok=True)
        for jar_name in [entry[0] for entry in MODPACK_ROSTER][:3]:
            shutil.copyfile(pack / jar_name, broken / jar_name)
        problems = pack_structure_problems(broken)
        expect(problems, "a pack missing nine JARs audited clean")
        expect(any("missing from the pack" in problem for problem in problems),
               f"the missing JARs were not named: {problems[:2]}")

    @check("pack/tier-distribution")
    def _pack_tiers():
        counts = expected_tier_counts()
        expect(counts.get(0) == 9,
               f"Tier 0 count is {counts.get(0)}, expected 9 (8 content mods plus "
               "the cross-tag mod)")
        expect(counts.get(1) == 2, f"Tier 1 count is {counts.get(1)}")
        expect(counts.get(2) == 1, f"Tier 2 count is {counts.get(2)}")
        expect(sum(counts.values()) == 12, f"{sum(counts.values())} entries")
        brackets = expected_brackets()
        expect(brackets["native_bundle"] == 11,
               f"native_bundle bracket is {brackets['native_bundle']}")
        expect(brackets["tier2_lifted_shim"] == 1,
               f"tier2 bracket is {brackets['tier2_lifted_shim']}")
        expect(brackets["tier3_fallback_required"] == 0
               and brackets["auto_skipped"] == 0,
               f"unexpected brackets {brackets}")

    @check("codec/varint-round-trip")
    def _codec_varint():
        for value in (0, 1, 2, 127, 128, 255, 25565, 767, 2 ** 31 - 1):
            encoded = varint(value)
            decoded, end = read_varint(encoded, 0)
            expect(decoded == value, f"{value} round-tripped as {decoded}")
            expect(end == len(encoded),
                   f"{value} ended at {end} of {len(encoded)}")

    @check("codec/frame-unframe-with-compression")
    def _codec_frames():
        body = move_body(1.5, 64.0, -2.5)
        packet = varint(0x1B) + body

        def read_frame(wire, threshold=-1):
            """Strip the outer length prefix, then unframe (a session's read path)."""
            length, start = read_varint(wire, 0)
            expect(length == len(wire) - start,
                   f"the frame declares {length} bytes, "
                   f"{len(wire) - start} followed")
            return unframe(wire[start:], threshold)

        expect(read_frame(frame(0x1B, body)) == packet,
               "an uncompressed frame did not round-trip")
        expect(read_frame(frame(0x1B, body, threshold=256), 256) == packet,
               "an uncompressed frame below the threshold did not round-trip")
        expect(len(body) >= 16, "the probe body is too short to compress")
        expect(read_frame(frame(0x1B, body, threshold=8), 8) == packet,
               "a zlib-compressed frame did not round-trip")

    @check("codec/move-body-shape")
    def _codec_move():
        body = move_body(1.5, 64.0, -2.5, yaw=90.0, pitch=-45.0)
        expect(len(body) == 33, f"the body is {len(body)} bytes, expected 33")
        x, y, z, yaw, pitch, flags = struct.unpack(">dddffB", body)
        expect((x, y, z) == (1.5, 64.0, -2.5),
               f"position decoded as {x},{y},{z}")
        expect((yaw, pitch) == (90.0, -45.0),
               f"rotation decoded as {yaw},{pitch}")
        expect(flags == 1, f"the on-ground flag is {flags}")
        expect(move_body(0.0, 0.0, 0.0, on_ground=False)[-1] == 0,
               "on_ground=False did not clear the flag")

    @check("codec/position-decoder")
    def _codec_position():
        body = synthetic_position_body(teleport_id=11, x=4.5, y=70.0, z=-8.5)
        position = decode_position(body)
        expect(position["teleport_id"] == 11,
               f"the teleport id decoded as {position['teleport_id']}")
        expect((position["x"], position["y"], position["z"]) == (4.5, 70.0, -8.5),
               f"the position decoded as {position}")

    @check("codec/chat-command-envelope")
    def _codec_chat():
        body = chat_command_body("list")
        expect(body.startswith(encode_string("list")),
               "the command text is not the leading string")
        expect(len(body) == len(encode_string("list")) + 8 + 8 + 1 + 1 + 3,
               f"the signed envelope is {len(body)} bytes")

    @check("status/round-trip")
    def _status_roundtrip():
        document = {
            "version": {"name": TARGET_MC, "protocol": PROTOCOL_VERSION},
            "players": {"max": 20, "online": 3,
                        "sample": [{"name": "SoakS01", "id": "0" * 32}]},
            "description": {"text": "megu"},
        }
        state = {}
        thread = status_listener(document, state)
        expect("port" in state, "the listener bound no port")
        sample = status_sample(state["port"])
        thread.join(timeout=STATUS_TIMEOUT)
        expect("error" not in state, f"the listener reported {state.get('error')}")
        expect("bad_packet" not in state,
               f"the listener rejected packet id {state.get('bad_packet')!r}")
        expect(online_players(sample) == 3,
               f"online decoded as {online_players(sample)}")
        expect(sample["players"]["sample"][0]["name"] == "SoakS01",
               "the player sample was lost")
        expect(online_players({"players": {}}) is None,
               "a players object without 'online' resolved a count")
        expect(online_players({"players": {"online": "3"}}) is None,
               "a string player count resolved a count")

    @check("status/request-shape")
    def _status_request():
        request = status_request_bytes(25565)
        head = varint(PROTOCOL_VERSION) + encode_string("localhost")
        expect(request.endswith(frame(0)), "the status request frame is missing")
        expect(head in request, "the handshake body lost its protocol or host")
        expect(varint(0) + head in request,
               "the handshake body does not start with packet id 0")

    @check("metrics/analyzer-detects-a-leak")
    def _metrics_leak():
        samples = [{"t": index * 0.5,
                    "rss": 200 * MIB + index * 5 * MIB,
                    "tps": 20.0} for index in range(21)]
        analysis = analyze_soak(samples, 10.0)
        expect(analysis["verdict"] == "fail",
               "a 10 MiB/s resident-memory slope passed")
        expect(any("leak" in problem for problem in analysis["problems"]),
               f"the leak was not named: {analysis['problems']}")

    @check("metrics/analyzer-detects-a-tick-stall")
    def _metrics_stall():
        samples = [{"t": index * 0.5, "rss": 200 * MIB,
                    "tps": 20.0 if index < 4 else 3.0} for index in range(10)]
        analysis = analyze_soak(samples, 5.0)
        expect(analysis["verdict"] == "fail", "a 3 TPS stall passed")
        expect(any("tick stall" in problem for problem in analysis["problems"]),
               f"the stall was not named: {analysis['problems']}")
        expect(analysis["tick"]["min_tps"] == 3.0,
               f"min TPS read as {analysis['tick']['min_tps']}")

    @check("metrics/analyzer-detects-overruns")
    def _metrics_overruns():
        samples = [{"t": index * 0.5, "rss": 200 * MIB, "tps": 20.0,
                    "overrun_ratio": 0.25} for index in range(6)]
        analysis = analyze_soak(samples, 3.0)
        expect(analysis["verdict"] == "fail", "25% overruns passed")
        expect(any("overran" in problem for problem in analysis["problems"]),
               f"the overrun was not named: {analysis['problems']}")

    @check("metrics/analyzer-passes-a-healthy-window")
    def _metrics_healthy():
        base = 180 * MIB
        samples = [{"t": index * 0.25, "rss": base + (index % 4) * 65536,
                    "tps": 19.8 + (index % 3) * 0.05, "overrun_ratio": 0.0,
                    "players": 4} for index in range(40)]
        analysis = analyze_soak(samples, 10.0)
        expect(analysis["verdict"] == "pass",
               f"a healthy window failed: {analysis['problems']}")
        expect(analysis["tick"]["min_tps"] > 19.0,
               f"min TPS read as {analysis['tick']['min_tps']}")

    @check("metrics/analyzer-tolerates-shrinking-rss")
    def _metrics_shrink():
        samples = [{"t": index * 0.5, "rss": 300 * MIB - index * 4 * MIB,
                    "tps": 20.0} for index in range(8)]
        analysis = analyze_soak(samples, 4.0)
        expect(analysis["verdict"] == "pass",
               f"a shrinking RSS failed: {analysis['problems']}")

    @check("metrics/analyzer-fails-closed-on-thin-data")
    def _metrics_thin():
        for samples in ([], [{"t": 0.0, "rss": 1024, "tps": None}]):
            analysis = analyze_soak(samples, 1.0)
            expect(analysis["verdict"] == "fail",
                   f"{len(samples)} sample(s) passed")
            expect(analysis["problems"], "a failing analysis carried no problem")
        unmeasured = [{"t": index * 0.5, "rss": 1024} for index in range(6)]
        analysis = analyze_soak(unmeasured, 3.0)
        expect(analysis["verdict"] == "fail",
               "a window with no tick-rate observation passed")
        expect(any("tick-rate" in problem for problem in analysis["problems"]),
               f"the missing witness was not named: {analysis['problems']}")

    @check("metrics/world-clock-tick-rate")
    def _metrics_clock():
        clock = [(0.0, 100), (1.0, 120), (2.0, 140), (3.5, 160)]
        samples = tps_from_clock(clock)
        expect(len(samples) == 3, f"{len(samples)} deltas")
        expect(abs(samples[0][1] - 20.0) < 1e-9,
               f"the first delta is {samples[0][1]} TPS")
        expect(abs(samples[2][1] - (20 / 1.5)) < 1e-9,
               f"the lagging delta is {samples[2][1]} TPS")
        expect(tps_from_clock([(0.0, 100)]) == [],
               "a single observation produced a rate")
        expect(tps_from_clock([(0.0, 100), (1.0, 100)]) == [],
               "a frozen world clock produced a rate")

    @check("metrics/tick-and-admission-line-parsing")
    def _metrics_lines():
        lines = [
            "[tick] observed_tps=19.87 avg_work_ms=1.20 max_work_ms=8.40 "
            "over_budget=1/100",
            "[live-mods] dependency admission: 12 admitted, 0 client-only, "
            "0 superseded, 0 rejected, 0 duplicate ids, 0 missing deps",
            "unrelated line",
        ]
        ticks = tick_reports(lines)
        expect(len(ticks) == 1, f"{len(ticks)} tick rows")
        expect(abs(ticks[0]["observed_tps"] - 19.87) < 1e-9,
               f"tps parsed as {ticks[0]['observed_tps']}")
        expect(ticks[0]["overrun_ratio"] == 0.01,
               f"overrun ratio parsed as {ticks[0]['overrun_ratio']}")
        rows = admission_reports(lines)
        expect(len(rows) == 1 and rows[0]["admitted"] == 12,
               f"admission parsed as {rows}")
        expect(rows[0]["missing"] == 0 and rows[0]["rejected"] == 0,
               f"admission counts parsed as {rows[0]}")

    @check("metrics/admission-problems-fail-closed")
    def _metrics_admission():
        expect(admission_problems(None, 12),
               "a missing admission census audited clean")
        expect(not admission_problems(
            {"admitted": 12, "client_only": 0, "superseded": 0, "rejected": 0,
             "duplicate": 0, "missing": 0}, 12),
            "a healthy census reported problems")
        expect(admission_problems(
            {"admitted": 11, "client_only": 0, "superseded": 0, "rejected": 1,
             "duplicate": 0, "missing": 0}, 12),
            "a rejected JAR audited clean")

    @check("metrics/rss-reader-is-bounded")
    def _metrics_rss():
        own = rss_bytes(os.getpid())
        expect(own is None or own > 0, f"RSS read as {own!r}")
        expect(rss_bytes(2 ** 22 + 7) is None,
               "a nonexistent pid produced an RSS value")
        peak = peak_rss_bytes(os.getpid())
        expect(peak is None or peak >= 0, f"peak RSS read as {peak!r}")

    @check("clients/plan-is-an-alternating-mix")
    def _plan():
        plan = client_plan(4)
        expect([entry["creative"] for entry in plan]
               == [False, True, False, True],
               f"the plan is {[entry['creative'] for entry in plan]}")
        expect(len({entry["name"] for entry in plan}) == 4,
               "the client names collide")
        expect(all(len(entry["name"]) <= 16 for entry in plan),
               "a client name exceeds the 16 character limit")
        expect(client_plan(1)[0]["creative"] is False,
               "a single client is not Survival")
        expect(all(entry["name"].isalnum() for entry in client_plan(6)),
               "a client name carries a character the server would reject")

    @check("report/rows-and-receipt")
    def _report():
        local = Report()
        local.pass_("a")
        local.skip("b", "reason")
        local.fail("c", "detail")
        expect(local.passed() == 1 and local.skipped() == 1
               and local.failures() == 1, "the counters are wrong")
        body = receipt_for(local, "label", {"mode": "self-test"})
        expect(body["failed"] == 1 and len(body["checks"]) == 3,
               "the receipt lost rows")
        expect(body["schema"] == RECEIPT_SCHEMA,
               f"the receipt schema is {body['schema']!r}")
        path = write_receipt(root / "nested" / "receipt.json", body)
        reread = json.loads(path.read_text(encoding="utf-8"))
        expect(reread["mode"] == "self-test", "the receipt lost its mode")
        expect([check["status"] for check in reread["checks"]]
               == ["PASS", "SKIP", "FAIL"], "the receipt reordered the rows")

    @check("entry/skips-live-mode-without-binaries")
    def _skip_live():
        result = run_command([sys.executable, str(Path(__file__).resolve())],
                             timeout=CHECK_TIMEOUT)
        expect(result.returncode == 0,
               f"a bare run exited {result.returncode}: {result.stdout[:400]}")
        expect("SKIP: --megu-bin" in result.stdout,
               f"no observable SKIP reason: {result.stdout[:400]!r}")

    @check("entry/fails-on-an-invalid-binary")
    def _invalid_binary():
        result = run_command(
            [sys.executable, str(Path(__file__).resolve()), "--megu-bin",
             os.devnull, "--mod-check-bin", os.devnull], timeout=CHECK_TIMEOUT)
        expect(result.returncode == 1,
               f"an empty binary exited {result.returncode}, not 1")
        expect("FAIL:" in result.stdout and "SKIP" not in result.stdout,
               f"an invalid binary was skipped: {result.stdout[:400]!r}")

    @check("entry/rejects-out-of-range-arguments")
    def _bad_arguments():
        for extra in (["--clients", "0"], ["--duration-sec", "0"],
                      ["--clients", "99"]):
            result = run_command(
                [sys.executable, str(Path(__file__).resolve()), *extra],
                timeout=CHECK_TIMEOUT)
            expect(result.returncode == 2,
                   f"{extra} exited {result.returncode}, expected 2")

    return report.emit("self-test")


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--self-test", action="store_true",
                        help="run the hermetic builder/codec/metrics suite")
    parser.add_argument("--megu-bin", dest="megu", default=os.environ.get(
        "MEGU_SERVER_BIN"), help="the megu server binary to soak (live mode)")
    parser.add_argument("--mod-check-bin", dest="mod_check", default=os.environ.get(
        "MEGU_MOD_CHECK_BIN"), help="the megu-mod-check binary (live mode)")
    parser.add_argument("--clients", type=int, default=DEFAULT_CLIENTS,
                        help="concurrent Protocol 767 clients (default 4)")
    parser.add_argument("--duration-sec", type=float,
                        default=DEFAULT_DURATION_SEC,
                        help="length of the soak window in seconds (default 8)")
    parser.add_argument("--report", type=Path, default=None,
                        help="write the JSON receipt to this path")
    parser.add_argument("--sandbox", type=Path, default=None,
                        help="use this directory as the sandbox root")
    parser.add_argument("--datapacks", type=Path, default=None,
                        help="the datapacks/ root to link into the sandbox "
                             "(default: this checkout's, when present)")
    parser.add_argument("--assets-dir", type=Path, default=None,
                        help="assets/ to pass as MEGU_ASSETS_DIR/MEGU_VERSION_DIR")
    parser.add_argument("--keep", action="store_true",
                        help="keep the sandbox directory for inspection")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test(args.report)
    if not 1 <= args.clients <= 16:
        parser.error("--clients must be between 1 and 16")
    if not 2.0 <= args.duration_sec <= 3600.0:
        parser.error("--duration-sec must be between 2 and 3600")
    if not args.megu or not args.mod_check:
        print("SKIP: --megu-bin (or MEGU_SERVER_BIN) and --mod-check-bin (or "
              "MEGU_MOD_CHECK_BIN) were not both given; live mode needs the "
              "compiled megu server and checker binaries. --self-test needs "
              "neither.")
        return 0
    return run_live(
        args.megu,
        args.mod_check,
        clients=args.clients,
        duration=args.duration_sec,
        report_path=args.report,
        sandbox=args.sandbox,
        keep=args.keep,
        datapacks=args.datapacks,
        assets_dir=args.assets_dir,
    )


if __name__ == "__main__":
    sys.exit(main())
