"""Waves 241-271: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios (1900 -> 2150).

Covers:
  Batch  1 (  0.. 24): Deep Block Tags (#minecraft:*) via execute if block & fill replace
  Batch  2 ( 25.. 49): Deep /execute stacking (align, rotated, positioned, store result/success)
  Batch  3 ( 50.. 74): Deep /data advanced operations (storage/entity/block modify/remove/get)
  Batch  4 ( 75.. 99): Deep /item all slots & copy directions (entity <-> block <-> entity)
  Batch  5 (100..124): Deep /enchant all 1.21.1 enchantments, max levels & conflict errors
  Batch  6 (125..149): Deep /clear predicates, dry-run 0, partial count, item tags & errors
  Batch  7 (150..174): Deep /xp & /experience points, levels, rollover, clamping & errors
  Batch  8 (175..199): Deep /bossbar full lifecycle, all colors/styles & no-op/missing errors
  Batch  9 (200..224): Deep /scoreboard objectives, operations, unset get, trigger & display errors
  Batch 10 (225..249): Deep /damage & /effect interactions (undead invert, immunities, knockback)
"""
from __future__ import annotations

import time


def register_waves_241_271(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 241-271 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 35860 + 20 * idx
        z = -52
        expected = {k: True for k, _ in checks}

        def _scenario(ctx,
                      _x=x, _z=z, _setup=tuple(setup_cmds),
                      _checks=tuple(checks), _cleanup=tuple(cleanup_cmds),
                      _floor=floor, _settle=settle_after):
            live = ctx.settle >= 0.1
            wait = 0.25 if live else 0.0
            with with_bot_fn(ctx) as client:
                client.settled_baseline(ctx.settle)
                client.command("difficulty normal")
                client.command(f"gamemode creative {ctx.name}")
                client.command(f"tp {ctx.name} {_x} 85.0 {_z + 7}.0")
                if wait > 0:
                    time.sleep(wait)
                if _floor:
                    client.command(f"fill {_x-4} 78 {_z-4} {_x+4} 88 {_z+4} minecraft:air")
                    client.command(f"fill {_x-4} 78 {_z-4} {_x+4} 78 {_z+4} minecraft:stone")
                client.command(f"kill @e[type=!minecraft:player,x={_x},y=80,z={_z},distance=..14]")
                fmt = {
                    "x": _x, "z": _z, "bot": ctx.name,
                    "xm1": _x - 1, "xm2": _x - 2, "xm3": _x - 3, "xm4": _x - 4,
                    "xp1": _x + 1, "xp2": _x + 2, "xp3": _x + 3, "xp4": _x + 4,
                    "zm1": _z - 1, "zm2": _z - 2, "zm3": _z - 3, "zm4": _z - 4,
                    "zp1": _z + 1, "zp2": _z + 2, "zp3": _z + 3, "zp4": _z + 4,
                    "zc": _z + 0.5, "zm1c": _z - 0.5, "zp1c": _z + 1.5,
                    "xc": _x + 0.5, "xp1c": _x + 1.5, "xm1c": _x - 0.5,
                    "xp2c": _x + 2.5, "xp3c": _x + 3.5,
                }
                for item in _setup:
                    if isinstance(item, (int, float)):
                        if live:
                            time.sleep(float(item))
                    else:
                        cmd = item.format(**fmt)
                        assert len(cmd) < 256, f"cmd too long ({len(cmd)}): {cmd}"
                        client.command(cmd)
                if _settle > 0 and live:
                    time.sleep(_settle)
                out = {}
                for field, check_cmd in _checks:
                    cmd = check_cmd.format(**fmt)
                    assert len(cmd) < 256, f"check too long ({len(cmd)}): {cmd}"
                    res = edge_run_for_key_fn(client, ctx, cmd, expect="commands.seed.success")
                    out[field] = (res == "commands.seed.success")
                for item in _cleanup:
                    cmd = item.format(**fmt)
                    client.command(cmd)
                client.command(f"kill @e[type=!minecraft:player,x={_x},y=80,z={_z},distance=..14]")
                if _floor:
                    client.command(f"fill {_x-4} 79 {_z-4} {_x+4} 88 {_z+4} minecraft:air")
            return out

        _scenario.__name__ = f"sc_{name}"
        scenarios.append((name, _scenario, expected))

    # =========================================================================
    # BATCH 1 (0..24): Deep Block Tags (#minecraft:*)
    # =========================================================================
    _btag_tests = [
        (0,  "w241_btag_planks",           "minecraft:birch_planks",               "#minecraft:planks"),
        (1,  "w241_btag_logs",             "minecraft:spruce_log[axis=x]",         "#minecraft:logs"),
        (2,  "w241_btag_leaves",           "minecraft:oak_leaves[persistent=true]","#minecraft:leaves"),
        (3,  "w241_btag_wool",             "minecraft:cyan_wool",                  "#minecraft:wool"),
        (4,  "w241_btag_wool_carpets",     "minecraft:magenta_carpet",             "#minecraft:wool_carpets"),
        (5,  "w241_btag_doors",            "minecraft:iron_door[half=lower]",      "#minecraft:doors"),
        (6,  "w241_btag_wooden_doors",     "minecraft:spruce_door[half=lower]",    "#minecraft:wooden_doors"),
        (7,  "w241_btag_trapdoors",        "minecraft:iron_trapdoor[open=true]",   "#minecraft:trapdoors"),
        (8,  "w241_btag_stairs",           "minecraft:stone_brick_stairs[half=top]","#minecraft:stairs"),
        (9,  "w241_btag_slabs",            "minecraft:oak_slab[type=top]",         "#minecraft:slabs"),
        (10, "w241_btag_fences",           "minecraft:birch_fence",                "#minecraft:fences"),
        (11, "w241_btag_walls",            "minecraft:deepslate_brick_wall",       "#minecraft:walls"),
        (12, "w241_btag_beds",             "minecraft:red_bed[part=foot]",         "#minecraft:beds"),
        (13, "w241_btag_candles",          "minecraft:blue_candle[candles=3]",     "#minecraft:candles"),
        (14, "w241_btag_flowers",          "minecraft:dandelion",                  "#minecraft:flowers"),
        (15, "w241_btag_saplings",         "minecraft:oak_sapling",                "#minecraft:saplings"),
        (16, "w241_btag_banners",          "minecraft:white_banner",               "#minecraft:banners"),
        (17, "w241_btag_signs",            "minecraft:oak_sign",                   "#minecraft:signs"),
        (18, "w241_btag_rails",            "minecraft:detector_rail",              "#minecraft:rails"),
        (19, "w241_btag_pressure_plates",  "minecraft:stone_pressure_plate",       "#minecraft:pressure_plates"),
        (20, "w241_btag_shulker_boxes",    "minecraft:lime_shulker_box",           "#minecraft:shulker_boxes"),
        (21, "w241_btag_terracotta",       "minecraft:orange_terracotta",          "#minecraft:terracotta"),
        (22, "w241_btag_impermeable",      "minecraft:red_stained_glass",          "#minecraft:impermeable"),
        (23, "w241_btag_mineable_pickaxe", "minecraft:iron_block",                 "#minecraft:mineable/pickaxe"),
        (24, "w241_btag_mineable_axe",     "minecraft:crafting_table",             "#minecraft:mineable/axe"),
    ]
    _btag_floor = {
        "w241_btag_flowers": "setblock {x} 78 {z} minecraft:grass_block",
        "w241_btag_saplings": "setblock {x} 78 {z} minecraft:grass_block",
    }
    for _idx, _name, _blk, _tag in _btag_tests:
        _pre = [_btag_floor[_name]] if _name in _btag_floor else []
        _add(_name, _idx, [
            *_pre,
            f"setblock {{x}} 79 {{z}} {_blk}",
        ], [
            ("in_tag", f"execute if block {{x}} 79 {{z}} {_tag} run seed"),
        ])

    # =========================================================================
    # BATCH 2 (25..49): Deep /execute Stacking & Store Targets
    # =========================================================================
    _add("w241_exec_align_xyz", 25, [
        "execute positioned {x}.7 79.9 {z}.8 align xyz run setblock ~ ~ ~ minecraft:gold_block",
    ], [
        ("ok", "execute if block {x} 79 {zm1} minecraft:gold_block run seed"),
    ])
    _add("w241_exec_align_xz_keeps_y", 26, [
        "execute positioned {x}.9 80.5 {z}.9 align xz run setblock ~ ~ ~ minecraft:emerald_block",
    ], [
        ("ok", "execute if block {x} 80 {zm1} minecraft:emerald_block run seed"),
    ])
    _add("w241_exec_rotated_90_west", 27, [
        "execute positioned {xc} 79 {zc} rotated 90 0 run setblock ^ ^ ^1 minecraft:iron_block",
    ], [
        ("ok", "execute if block {xm1} 79 {z} minecraft:iron_block run seed"),
    ])
    _add("w241_exec_rotated_180_north", 28, [
        "execute positioned {xc} 79 {zc} rotated 180 0 run setblock ^ ^ ^1 minecraft:diamond_block",
    ], [
        ("ok", "execute if block {x} 79 {zm1} minecraft:diamond_block run seed"),
    ])
    _add("w241_exec_rotated_m90_east", 29, [
        "execute positioned {xc} 79 {zc} rotated -90 0 run setblock ^ ^ ^1 minecraft:lapis_block",
    ], [
        ("ok", "execute if block {xp1} 79 {z} minecraft:lapis_block run seed"),
    ])
    _add("w241_exec_rotated_as_entity", 30, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[-90.0f,0.0f],Tags:[w241_ra]}}",
        "execute positioned {xc} 79 {zc} rotated as @e[tag=w241_ra,limit=1] run setblock ^ ^ ^2 minecraft:gold_block",
    ], [
        ("ok", "execute if block {xp2} 79 {z} minecraft:gold_block run seed"),
    ])
    _add("w241_exec_positioned_as_entity", 31, [
        "summon minecraft:armor_stand {xp2c} 80 {zc} {{NoGravity:1b,Tags:[w241_pa]}}",
        "execute positioned as @e[tag=w241_pa,limit=1] run setblock ~ ~ ~ minecraft:emerald_block",
    ], [
        ("ok", "execute if block {xp2} 80 {z} minecraft:emerald_block run seed"),
    ])
    _add("w241_exec_positioned_over_motion_blocking", 32, [
        "setblock {x} 81 {z} minecraft:stone",
        "execute positioned {x} 79 {z} positioned over motion_blocking run setblock ~ ~ ~ minecraft:gold_block",
    ], [
        ("ok", "execute if block {x} 82 {z} minecraft:gold_block run seed"),
    ])
    _add("w241_exec_store_storage_byte", 33, [
        "data remove storage w241:s33 v",
        "execute store result storage w241:s33 v byte 1 run return 7",
    ], [
        ("ok", "execute if data storage w241:s33 {{v:7b}} run seed"),
    ], cleanup_cmds=["data remove storage w241:s33 v"])
    _add("w241_exec_store_storage_short", 34, [
        "data remove storage w241:s34 v",
        "execute store result storage w241:s34 v short 2 run return 10",
    ], [
        ("ok", "execute if data storage w241:s34 {{v:20s}} run seed"),
    ], cleanup_cmds=["data remove storage w241:s34 v"])
    _add("w241_exec_store_storage_int", 35, [
        "data remove storage w241:s35 v",
        "execute store result storage w241:s35 v int 1 run return 1234",
    ], [
        ("ok", "execute if data storage w241:s35 {{v:1234}} run seed"),
    ], cleanup_cmds=["data remove storage w241:s35 v"])
    _add("w241_exec_store_storage_long", 36, [
        "data remove storage w241:s36 v",
        "execute store result storage w241:s36 v long 1 run return 99",
    ], [
        ("ok", "execute if data storage w241:s36 {{v:99L}} run seed"),
    ], cleanup_cmds=["data remove storage w241:s36 v"])
    _add("w241_exec_store_storage_float_scale", 37, [
        "data remove storage w241:s37 v",
        "execute store result storage w241:s37 v float 0.5 run return 5",
    ], [
        ("ok", "execute if data storage w241:s37 {{v:2.5f}} run seed"),
    ], cleanup_cmds=["data remove storage w241:s37 v"])
    _add("w241_exec_store_storage_double_scale", 38, [
        "data remove storage w241:s38 v",
        "execute store result storage w241:s38 v double 0.25 run return 6",
    ], [
        ("ok", "execute if data storage w241:s38 {{v:1.5d}} run seed"),
    ], cleanup_cmds=["data remove storage w241:s38 v"])
    _add("w241_exec_store_block_furnace_burn", 39, [
        "scoreboard objectives add w241_s39 dummy",
        "setblock {x} 79 {z} minecraft:furnace",
        "execute store result block {x} 79 {z} BurnTime short 1 run return 200",
        "execute store result score #bt w241_s39 run data get block {x} 79 {z} BurnTime",
    ], [
        ("ok", "execute if score #bt w241_s39 matches 170..200 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s39"])
    _add("w241_exec_store_entity_health", 40, [
        "scoreboard objectives add w241_s40 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_e40]}}",
        "execute store result entity @e[tag=w241_e40,limit=1] Health float 1 run return 4",
        "execute store result score #hp w241_s40 run data get entity @e[tag=w241_e40,limit=1] Health 10",
    ], [
        ("eq40", "execute if score #hp w241_s40 matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s40"])
    _add("w241_exec_store_entity_invuln", 41, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w241_e41]}}",
        "execute store result entity @e[tag=w241_e41,limit=1] Invulnerable byte 1 run return 1",
    ], [
        ("ok", "execute if data entity @e[tag=w241_e41,limit=1] {{Invulnerable:1b}} run seed"),
    ])
    _add("w241_exec_store_bossbar_max", 42, [
        "bossbar add w241:b42 \"B42\"",
        "scoreboard objectives add w241_s42 dummy",
        "execute store result bossbar w241:b42 max run return 250",
        "execute store result score #m w241_s42 run bossbar get w241:b42 max",
    ], [
        ("eq250", "execute if score #m w241_s42 matches 250 run seed"),
    ], cleanup_cmds=["bossbar remove w241:b42", "scoreboard objectives remove w241_s42"])
    _add("w241_exec_if_score_lt_neg", 43, [
        "scoreboard objectives add w241_s43 dummy",
        "scoreboard players set #a w241_s43 -10",
        "scoreboard players set #b w241_s43 -3",
    ], [
        ("lt", "execute if score #a w241_s43 < #b w241_s43 run seed"),
        ("gt", "execute if score #b w241_s43 > #a w241_s43 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s43"])
    _add("w241_exec_if_score_le_ge_eq", 44, [
        "scoreboard objectives add w241_s44 dummy",
        "scoreboard players set #a w241_s44 0",
        "scoreboard players set #b w241_s44 0",
    ], [
        ("eq", "execute if score #a w241_s44 = #b w241_s44 run seed"),
        ("le", "execute if score #a w241_s44 <= #b w241_s44 run seed"),
        ("ge", "execute if score #a w241_s44 >= #b w241_s44 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s44"])
    _add("w241_exec_unless_score_matches", 45, [
        "scoreboard objectives add w241_s45 dummy",
        "scoreboard players set #a w241_s45 5",
    ], [
        ("ok", "execute unless score #a w241_s45 matches 6..10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s45"])
    _add("w241_exec_if_score_unset_is_false", 46, [
        "scoreboard objectives add w241_s46 dummy",
    ], [
        ("unset", "execute unless score #unset w241_s46 matches -2147483648..2147483647 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s46"])
    _add("w241_exec_if_loaded_here", 47, [
    ], [
        ("loaded", "execute if loaded {x} 79 {z} run seed"),
    ])
    _add("w241_exec_if_data_storage_nested", 48, [
        "data merge storage w241:s48 {{a:{{b:{{c:42}}}}}}",
    ], [
        ("ok", "execute if data storage w241:s48 a.b.c run seed"),
        ("miss", "execute unless data storage w241:s48 a.b.d run seed"),
    ], cleanup_cmds=["data remove storage w241:s48 a"])
    _add("w241_exec_store_success_chained_if", 49, [
        "scoreboard objectives add w241_s49 dummy",
        "setblock {x} 79 {z} minecraft:gold_block",
        "execute store success score #ok w241_s49 if block {x} 79 {z} minecraft:gold_block if block {x} 78 {z} minecraft:stone",
    ], [
        ("ok1", "execute if score #ok w241_s49 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s49"])

    # =========================================================================
    # BATCH 3 (50..74): Deep /data Advanced Operations
    # =========================================================================
    _add("w241_data_append_list", 50, [
        "data modify storage w241:d50 arr set value [1,2]",
        "data modify storage w241:d50 arr append value 3",
    ], [
        ("ok", "execute if data storage w241:d50 {{arr:[1,2,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d50 arr"])
    _add("w241_data_prepend_list", 51, [
        "data modify storage w241:d51 arr set value [2,3]",
        "data modify storage w241:d51 arr prepend value 1",
    ], [
        ("ok", "execute if data storage w241:d51 {{arr:[1,2,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d51 arr"])
    _add("w241_data_insert_middle", 52, [
        "data modify storage w241:d52 arr set value [1,3]",
        "data modify storage w241:d52 arr insert 1 value 2",
    ], [
        ("ok", "execute if data storage w241:d52 {{arr:[1,2,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d52 arr"])
    _add("w241_data_insert_neg_index", 53, [
        "data modify storage w241:d53 arr set value [1,3]",
        "data modify storage w241:d53 arr insert -1 value 2",
    ], [
        ("ok", "execute if data storage w241:d53 {{arr:[1,2,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d53 arr"])
    _add("w241_data_remove_list_index", 54, [
        "data modify storage w241:d54 arr set value [10,20,30]",
        "data remove storage w241:d54 arr[1]",
    ], [
        ("ok", "execute if data storage w241:d54 {{arr:[10,30]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d54 arr"])
    _add("w241_data_remove_list_neg_index", 55, [
        "data modify storage w241:d55 arr set value [10,20,30]",
        "data remove storage w241:d55 arr[-1]",
    ], [
        ("ok", "execute if data storage w241:d55 {{arr:[10,20]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d55 arr"])
    _add("w241_data_merge_compound_preserves_other", 56, [
        "data modify storage w241:d56 obj set value {{a:1,b:2}}",
        "data modify storage w241:d56 obj merge value {{b:9,c:3}}",
    ], [
        ("ok", "execute if data storage w241:d56 {{obj:{{a:1,b:9,c:3}}}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d56 obj"])
    _add("w241_data_set_from_storage", 57, [
        "data modify storage w241:d57 src set value {{x:77}}",
        "data modify storage w241:d57 dst set from storage w241:d57 src.x",
    ], [
        ("ok", "execute if data storage w241:d57 {{dst:77}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d57 src", "data remove storage w241:d57 dst"])
    _add("w241_data_set_from_block", 58, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{Lock:\"key58\"}}",
        "data modify storage w241:d58 lock set from block {x} 79 {z} Lock",
    ], [
        ("ok", "execute if data storage w241:d58 {{lock:\"key58\"}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d58 lock"])
    _add("w241_data_set_from_entity", 59, [
        "summon minecraft:creeper {xc} 79 {zc} {{NoAI:1b,Fuse:45s,Tags:[w241_d59]}}",
        "data modify storage w241:d59 f set from entity @e[tag=w241_d59,limit=1] Fuse",
    ], [
        ("ok", "execute if data storage w241:d59 {{f:45s}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d59 f"])
    _add("w241_data_string_slice_basic", 60, [
        "data modify storage w241:d60 s set value \"abcdef\"",
        "data modify storage w241:d60 out set string storage w241:d60 s 1 4",
    ], [
        ("ok", "execute if data storage w241:d60 {{out:\"bcd\"}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d60 s", "data remove storage w241:d60 out"])
    _add("w241_data_string_slice_neg_end", 61, [
        "data modify storage w241:d61 s set value \"abcdef\"",
        "data modify storage w241:d61 out set string storage w241:d61 s 1 -1",
    ], [
        ("ok", "execute if data storage w241:d61 {{out:\"bcde\"}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d61 s", "data remove storage w241:d61 out"])
    _add("w241_data_string_slice_from_start", 62, [
        "data modify storage w241:d62 s set value \"hello_world\"",
        "data modify storage w241:d62 out set string storage w241:d62 s 6",
    ], [
        ("ok", "execute if data storage w241:d62 {{out:\"world\"}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d62 s", "data remove storage w241:d62 out"])
    _add("w241_data_get_list_length", 63, [
        "scoreboard objectives add w241_d63 dummy",
        "data modify storage w241:d63 arr set value [1,2,3,4,5]",
        "execute store result score #n w241_d63 run data get storage w241:d63 arr",
    ], [
        ("eq5", "execute if score #n w241_d63 matches 5 run seed"),
    ], cleanup_cmds=["data remove storage w241:d63 arr", "scoreboard objectives remove w241_d63"])
    _add("w241_data_get_string_length", 64, [
        "scoreboard objectives add w241_d64 dummy",
        "data modify storage w241:d64 s set value \"megu121\"",
        "execute store result score #n w241_d64 run data get storage w241:d64 s",
    ], [
        ("eq7", "execute if score #n w241_d64 matches 7 run seed"),
    ], cleanup_cmds=["data remove storage w241:d64 s", "scoreboard objectives remove w241_d64"])
    _add("w241_data_get_compound_size", 65, [
        "scoreboard objectives add w241_d65 dummy",
        "data modify storage w241:d65 obj set value {{a:1,b:2,c:3}}",
        "execute store result score #n w241_d65 run data get storage w241:d65 obj",
    ], [
        ("eq3", "execute if score #n w241_d65 matches 3 run seed"),
    ], cleanup_cmds=["data remove storage w241:d65 obj", "scoreboard objectives remove w241_d65"])
    _add("w241_data_get_scale_negative", 66, [
        "scoreboard objectives add w241_d66 dummy",
        "data modify storage w241:d66 v set value 12",
        "execute store result score #n w241_d66 run data get storage w241:d66 v -2",
    ], [
        ("eq_m24", "execute if score #n w241_d66 matches -24 run seed"),
    ], cleanup_cmds=["data remove storage w241:d66 v", "scoreboard objectives remove w241_d66"])
    _add("w241_data_modify_noop_fails", 67, [
        "scoreboard objectives add w241_d67 dummy",
        "data modify storage w241:d67 v set value 5",
        "execute store success score #ok w241_d67 run data modify storage w241:d67 v set value 5",
    ], [
        ("fail0", "execute if score #ok w241_d67 matches 0 run seed"),
    ], cleanup_cmds=["data remove storage w241:d67 v", "scoreboard objectives remove w241_d67"])
    _add("w241_data_remove_missing_fails", 68, [
        "scoreboard objectives add w241_d68 dummy",
        "data remove storage w241:d68 nope",
        "execute store success score #ok w241_d68 run data remove storage w241:d68 nope",
    ], [
        ("fail0", "execute if score #ok w241_d68 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_d68"])
    _add("w241_data_modify_entity_silent", 69, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w241_d69]}}",
        "data modify entity @e[tag=w241_d69,limit=1] Silent set value 1b",
    ], [
        ("ok", "execute if data entity @e[tag=w241_d69,limit=1] {{Silent:1b}} run seed"),
    ])
    _add("w241_data_modify_entity_glowing", 70, [
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_d70]}}",
        "data modify entity @e[tag=w241_d70,limit=1] Glowing set value 1b",
    ], [
        ("ok", "execute if data entity @e[tag=w241_d70,limit=1] {{Glowing:1b}} run seed"),
    ])
    _add("w241_data_modify_entity_nogravity", 71, [
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Tags:[w241_d71]}}",
        "data modify entity @e[tag=w241_d71,limit=1] NoGravity set value 1b",
    ], [
        ("ok", "execute if data entity @e[tag=w241_d71,limit=1] {{NoGravity:1b}} run seed"),
    ])
    _add("w241_data_modify_block_sign_waxed", 72, [
        "setblock {x} 79 {z} minecraft:oak_sign",
        "data modify block {x} 79 {z} is_waxed set value 1b",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{is_waxed:1b}} run seed"),
    ])
    _add("w241_data_modify_block_chest_lock", 73, [
        "setblock {x} 79 {z} minecraft:chest",
        "data modify block {x} 79 {z} Lock set value \"pass73\"",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{Lock:\"pass73\"}} run seed"),
    ])
    _add("w241_data_append_from_list_all", 74, [
        "data modify storage w241:d74 a set value [1,2]",
        "data modify storage w241:d74 b set value [3,4]",
        "data modify storage w241:d74 a append from storage w241:d74 b[]",
    ], [
        ("ok", "execute if data storage w241:d74 {{a:[1,2,3,4]}} run seed"),
    ], cleanup_cmds=["data remove storage w241:d74 a", "data remove storage w241:d74 b"])

    # =========================================================================
    # BATCH 4 (75..99): Deep /item All Slots & Copy Directions
    # =========================================================================
    _item_player_slots = [
        (75, "w241_item_weapon_mainhand", "weapon.mainhand", "minecraft:diamond_sword", "SelectedItem"),
        (76, "w241_item_weapon_offhand",  "weapon.offhand",  "minecraft:shield",        "Inventory[{Slot:-106b,id:\"minecraft:shield\"}]"),
        (77, "w241_item_armor_head",      "armor.head",      "minecraft:diamond_helmet","Inventory[{Slot:103b,id:\"minecraft:diamond_helmet\"}]"),
        (78, "w241_item_armor_chest",     "armor.chest",     "minecraft:diamond_chestplate","Inventory[{Slot:102b,id:\"minecraft:diamond_chestplate\"}]"),
        (79, "w241_item_armor_legs",      "armor.legs",      "minecraft:diamond_leggings","Inventory[{Slot:101b,id:\"minecraft:diamond_leggings\"}]"),
        (80, "w241_item_armor_feet",      "armor.feet",      "minecraft:diamond_boots", "Inventory[{Slot:100b,id:\"minecraft:diamond_boots\"}]"),
        (81, "w241_item_hotbar_8",        "hotbar.8",        "minecraft:golden_apple",  "Inventory[{Slot:8b,id:\"minecraft:golden_apple\"}]"),
        (82, "w241_item_inventory_0",     "inventory.0",     "minecraft:emerald",       "Inventory[{Slot:9b,id:\"minecraft:emerald\"}]"),
        (83, "w241_item_inventory_26",    "inventory.26",    "minecraft:lapis_lazuli",  "Inventory[{Slot:35b,id:\"minecraft:lapis_lazuli\"}]"),
        (84, "w241_item_enderchest_0",    "enderchest.0",    "minecraft:nether_star",   "EnderItems[{Slot:0b,id:\"minecraft:nether_star\"}]"),
        (85, "w241_item_enderchest_26",   "enderchest.26",   "minecraft:beacon",        "EnderItems[{Slot:26b,id:\"minecraft:beacon\"}]"),
    ]
    for _idx, _name, _slot, _item, _path in _item_player_slots:
        _esc = _path.replace("{", "{{").replace("}", "}}")
        _add(_name, _idx, [
            "clear {bot}",
            f"item replace entity {{bot}} {_slot} with {_item} 1",
        ], [
            ("ok", f"execute if data entity {{bot}} {_esc} run seed"),
        ], cleanup_cmds=["clear {bot}", "item replace entity {bot} enderchest.0 with minecraft:air", "item replace entity {bot} enderchest.26 with minecraft:air"])

    _add("w241_item_block_chest_slot26", 86, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.26 with minecraft:diamond 5",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:26b,id:\"minecraft:diamond\",count:5}}] run seed"),
    ])
    _add("w241_item_block_barrel_slot13", 87, [
        "setblock {x} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.13 with minecraft:gold_ingot 7",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:13b,id:\"minecraft:gold_ingot\",count:7}}] run seed"),
    ])
    _add("w241_item_block_hopper_slot4", 88, [
        "setblock {x} 79 {z} minecraft:hopper",
        "item replace block {x} 79 {z} container.4 with minecraft:iron_ingot 3",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:4b,id:\"minecraft:iron_ingot\",count:3}}] run seed"),
    ])
    _add("w241_item_block_furnace_fuel", 89, [
        "setblock {x} 79 {z} minecraft:furnace",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 16",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:1b,id:\"minecraft:coal\",count:16}}] run seed"),
    ])
    _add("w241_item_block_dispenser_slot8", 90, [
        "setblock {x} 79 {z} minecraft:dispenser",
        "item replace block {x} 79 {z} container.8 with minecraft:arrow 12",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:8b,id:\"minecraft:arrow\",count:12}}] run seed"),
    ])
    _add("w241_item_copy_block_to_entity", 91, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 9",
        "item replace entity {bot} hotbar.2 from block {x} 79 {z} container.0",
    ], [
        ("ok", "execute if data entity {bot} Inventory[{{Slot:2b,id:\"minecraft:emerald\",count:9}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w241_item_copy_entity_to_block", 92, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace entity {bot} hotbar.3 with minecraft:diamond 4",
        "item replace block {x} 79 {z} container.5 from entity {bot} hotbar.3",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:5b,id:\"minecraft:diamond\",count:4}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w241_item_copy_entity_to_entity", 93, [
        "clear {bot}",
        "item replace entity {bot} hotbar.0 with minecraft:apple 11",
        "item replace entity {bot} hotbar.4 from entity {bot} hotbar.0",
    ], [
        ("ok", "execute if data entity {bot} Inventory[{{Slot:4b,id:\"minecraft:apple\",count:11}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w241_item_copy_block_to_block", 94, [
        "setblock {x} 79 {z} minecraft:chest",
        "setblock {xp1} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.0 with minecraft:bread 6",
        "item replace block {xp1} 79 {z} container.1 from block {x} 79 {z} container.0",
    ], [
        ("ok", "execute if data block {xp1} 79 {z} Items[{{Slot:1b,id:\"minecraft:bread\",count:6}}] run seed"),
    ])
    _add("w241_item_armor_stand_mainhand", 95, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w241_as95]}}",
        "item replace entity @e[tag=w241_as95,limit=1] weapon.mainhand with minecraft:trident 1",
    ], [
        ("ok", "execute if data entity @e[tag=w241_as95,limit=1] HandItems[{{id:\"minecraft:trident\"}}] run seed"),
    ])
    _add("w241_item_armor_stand_offhand", 96, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w241_as96]}}",
        "item replace entity @e[tag=w241_as96,limit=1] weapon.offhand with minecraft:totem_of_undying 1",
    ], [
        ("ok", "execute if data entity @e[tag=w241_as96,limit=1] HandItems[{{id:\"minecraft:totem_of_undying\"}}] run seed"),
    ])
    _add("w241_item_armor_stand_head", 97, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w241_as97]}}",
        "item replace entity @e[tag=w241_as97,limit=1] armor.head with minecraft:carved_pumpkin 1",
    ], [
        ("ok", "execute if data entity @e[tag=w241_as97,limit=1] ArmorItems[{{id:\"minecraft:carved_pumpkin\"}}] run seed"),
    ])
    _add("w241_item_replace_with_air_clears", 98, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:stone 5",
        "item replace block {x} 79 {z} container.0 with minecraft:air",
    ], [
        ("empty", "execute unless data block {x} 79 {z} Items[{{Slot:0b}}] run seed"),
    ])
    _add("w241_item_replace_non_container_fails", 99, [
        "scoreboard objectives add w241_i99 dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score #ok w241_i99 run item replace block {x} 79 {z} container.0 with minecraft:dirt 1",
    ], [
        ("fail0", "execute if score #ok w241_i99 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_i99"])

    # =========================================================================
    # BATCH 5 (100..124): Deep /enchant All 1.21.1 Enchantments & Conflicts
    # =========================================================================
    _ench_ok = [
        (100, "w241_ench_sharpness_5",       "minecraft:diamond_sword",   "minecraft:sharpness",            5),
        (101, "w241_ench_smite_5",           "minecraft:diamond_sword",   "minecraft:smite",                5),
        (102, "w241_ench_bane_5",            "minecraft:diamond_sword",   "minecraft:bane_of_arthropods",   5),
        (103, "w241_ench_knockback_2",       "minecraft:diamond_sword",   "minecraft:knockback",            2),
        (104, "w241_ench_fire_aspect_2",     "minecraft:diamond_sword",   "minecraft:fire_aspect",          2),
        (105, "w241_ench_looting_3",         "minecraft:diamond_sword",   "minecraft:looting",              3),
        (106, "w241_ench_sweeping_edge_3",   "minecraft:diamond_sword",   "minecraft:sweeping_edge",        3),
        (107, "w241_ench_efficiency_5",      "minecraft:diamond_pickaxe", "minecraft:efficiency",           5),
        (108, "w241_ench_silk_touch_1",      "minecraft:diamond_pickaxe", "minecraft:silk_touch",           1),
        (109, "w241_ench_fortune_3",         "minecraft:diamond_pickaxe", "minecraft:fortune",              3),
        (110, "w241_ench_unbreaking_3",      "minecraft:diamond_pickaxe", "minecraft:unbreaking",           3),
        (111, "w241_ench_mending_1",         "minecraft:diamond_pickaxe", "minecraft:mending",              1),
        (112, "w241_ench_protection_4",      "minecraft:diamond_chestplate","minecraft:protection",         4),
        (113, "w241_ench_fire_prot_4",       "minecraft:diamond_chestplate","minecraft:fire_protection",    4),
        (114, "w241_ench_blast_prot_4",      "minecraft:diamond_chestplate","minecraft:blast_protection",   4),
        (115, "w241_ench_proj_prot_4",       "minecraft:diamond_chestplate","minecraft:projectile_protection",4),
        (116, "w241_ench_feather_falling_4", "minecraft:diamond_boots",   "minecraft:feather_falling",      4),
        (117, "w241_ench_respiration_3",     "minecraft:diamond_helmet",  "minecraft:respiration",          3),
        (118, "w241_ench_depth_strider_3",   "minecraft:diamond_boots",   "minecraft:depth_strider",        3),
        (119, "w241_ench_breach_4",          "minecraft:mace",            "minecraft:breach",               4),
    ]
    for _idx, _name, _item, _ench, _lvl in _ench_ok:
        _sc = f"w241_e{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            "clear {bot}",
            f"item replace entity {{bot}} weapon.mainhand with {_item} 1",
            f"execute store success score #ok {_sc} run enchant {{bot}} {_ench} {_lvl}",
        ], [
            ("ok1", f"execute if score #ok {_sc} matches 1 run seed"),
        ], cleanup_cmds=["clear {bot}", f"scoreboard objectives remove {_sc}"])

    _ench_conflicts = [
        (120, "w241_ench_conflict_silk_fortune",     "minecraft:diamond_pickaxe", "minecraft:silk_touch 1",    "minecraft:fortune 1"),
        (121, "w241_ench_conflict_mending_infinity", "minecraft:bow",             "minecraft:mending 1",       "minecraft:infinity 1"),
        (122, "w241_ench_conflict_depth_frost",      "minecraft:diamond_boots",   "minecraft:depth_strider 1", "minecraft:frost_walker 1"),
        (123, "w241_ench_conflict_sharp_smite",      "minecraft:diamond_sword",   "minecraft:sharpness 1",     "minecraft:smite 1"),
        (124, "w241_ench_over_max_level_fails",      "minecraft:diamond_sword",   "minecraft:sharpness 1",     "minecraft:sharpness 6"),
    ]
    for _idx, _name, _item, _e1, _e2 in _ench_conflicts:
        _sc = f"w241_ec{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            "clear {bot}",
            f"item replace entity {{bot}} weapon.mainhand with {_item} 1",
            f"enchant {{bot}} {_e1}",
            f"execute store success score #ok {_sc} run enchant {{bot}} {_e2}",
        ], [
            ("fail0", f"execute if score #ok {_sc} matches 0 run seed"),
        ], cleanup_cmds=["clear {bot}", f"scoreboard objectives remove {_sc}"])

    # =========================================================================
    # BATCH 6 (125..149): Deep /clear Predicates, Dry-Run, Tags & Counts
    # =========================================================================
    _add("w241_clear_dry_run_preserves", 125, [
        "scoreboard objectives add w241_c125 dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 17",
        "execute store result score #n w241_c125 run clear {bot} minecraft:apple 0",
        "execute store result score #after w241_c125 run clear {bot} minecraft:apple 0",
    ], [
        ("n17", "execute if score #n w241_c125 matches 17 run seed"),
        ("kept17", "execute if score #after w241_c125 matches 17 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c125"])
    _add("w241_clear_partial_leaves_remainder", 126, [
        "scoreboard objectives add w241_c126 dummy",
        "clear {bot}",
        "give {bot} minecraft:emerald 12",
        "execute store result score #rm w241_c126 run clear {bot} minecraft:emerald 5",
        "execute store result score #rem w241_c126 run clear {bot} minecraft:emerald 0",
    ], [
        ("rm5", "execute if score #rm w241_c126 matches 5 run seed"),
        ("rem7", "execute if score #rem w241_c126 matches 7 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c126"])
    _add("w241_clear_empty_inv_fails", 127, [
        "scoreboard objectives add w241_c127 dummy",
        "clear {bot}",
        "execute store success score #ok w241_c127 run clear {bot}",
    ], [
        ("fail0", "execute if score #ok w241_c127 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_c127"])
    _add("w241_clear_missing_item_fails", 128, [
        "scoreboard objectives add w241_c128 dummy",
        "clear {bot}",
        "give {bot} minecraft:dirt 3",
        "execute store success score #ok w241_c128 run clear {bot} minecraft:diamond",
    ], [
        ("fail0", "execute if score #ok w241_c128 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c128"])
    _add("w241_clear_multi_stack_total", 129, [
        "scoreboard objectives add w241_c129 dummy",
        "clear {bot}",
        "item replace entity {bot} hotbar.0 with minecraft:stone 40",
        "item replace entity {bot} hotbar.1 with minecraft:stone 35",
        "execute store result score #n w241_c129 run clear {bot} minecraft:stone",
    ], [
        ("n75", "execute if score #n w241_c129 matches 75 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c129"])
    _add("w241_clear_all_multiple_types", 130, [
        "scoreboard objectives add w241_c130 dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 4",
        "give {bot} minecraft:bread 6",
        "execute store result score #n w241_c130 run clear {bot}",
    ], [
        ("n10", "execute if score #n w241_c130 matches 10 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c130"])

    _clear_tag_tests = [
        (131, "w241_clear_tag_planks",     "minecraft:oak_planks",   "minecraft:spruce_planks",  "#minecraft:planks"),
        (132, "w241_clear_tag_wool",       "minecraft:red_wool",     "minecraft:blue_wool",      "#minecraft:wool"),
        (133, "w241_clear_tag_logs",       "minecraft:oak_log",      "minecraft:birch_log",      "#minecraft:logs"),
        (134, "w241_clear_tag_swords",     "minecraft:iron_sword",   "minecraft:diamond_sword",  "#minecraft:swords"),
        (135, "w241_clear_tag_pickaxes",   "minecraft:iron_pickaxe", "minecraft:stone_pickaxe",  "#minecraft:pickaxes"),
        (136, "w241_clear_tag_axes",       "minecraft:iron_axe",     "minecraft:golden_axe",     "#minecraft:axes"),
        (137, "w241_clear_tag_shovels",    "minecraft:iron_shovel",  "minecraft:stone_shovel",   "#minecraft:shovels"),
        (138, "w241_clear_tag_hoes",       "minecraft:iron_hoe",     "minecraft:wooden_hoe",     "#minecraft:hoes"),
        (139, "w241_clear_tag_arrows",     "minecraft:arrow",        "minecraft:spectral_arrow", "#minecraft:arrows"),
        (140, "w241_clear_tag_boats",      "minecraft:oak_boat",     "minecraft:birch_boat",     "#minecraft:boats"),
        (141, "w241_clear_tag_beds",       "minecraft:red_bed",      "minecraft:white_bed",      "#minecraft:beds"),
        (142, "w241_clear_tag_candles",    "minecraft:red_candle",   "minecraft:blue_candle",    "#minecraft:candles"),
        (143, "w241_clear_tag_terracotta", "minecraft:red_terracotta","minecraft:cyan_terracotta","#minecraft:terracotta"),
        (144, "w241_clear_tag_coals",      "minecraft:coal",         "minecraft:charcoal",       "#minecraft:coals"),
        (145, "w241_clear_tag_fishes",     "minecraft:cod",          "minecraft:salmon",         "#minecraft:fishes"),
    ]
    for _idx, _name, _i1, _i2, _tag in _clear_tag_tests:
        _sc = f"w241_ct{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            "clear {bot}",
            f"give {{bot}} {_i1} 1",
            f"give {{bot}} {_i2} 1",
            f"execute store result score #n {_sc} run clear {{bot}} {_tag}",
        ], [
            ("n2", f"execute if score #n {_sc} matches 2 run seed"),
        ], cleanup_cmds=["clear {bot}", f"scoreboard objectives remove {_sc}"])

    _add("w241_clear_includes_offhand", 146, [
        "scoreboard objectives add w241_c146 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.offhand with minecraft:torch 8",
        "execute store result score #n w241_c146 run clear {bot} minecraft:torch",
    ], [
        ("n8", "execute if score #n w241_c146 matches 8 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c146"])
    _add("w241_clear_includes_armor_slot", 147, [
        "scoreboard objectives add w241_c147 dummy",
        "clear {bot}",
        "item replace entity {bot} armor.head with minecraft:iron_helmet 1",
        "execute store result score #n w241_c147 run clear {bot} minecraft:iron_helmet",
    ], [
        ("n1", "execute if score #n w241_c147 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c147"])
    _add("w241_clear_cap_across_two_stacks", 148, [
        "scoreboard objectives add w241_c148 dummy",
        "clear {bot}",
        "item replace entity {bot} hotbar.0 with minecraft:stick 5",
        "item replace entity {bot} hotbar.1 with minecraft:stick 5",
        "execute store result score #rm w241_c148 run clear {bot} minecraft:stick 7",
        "execute store result score #rem w241_c148 run clear {bot} minecraft:stick 0",
    ], [
        ("rm7", "execute if score #rm w241_c148 matches 7 run seed"),
        ("rem3", "execute if score #rem w241_c148 matches 3 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c148"])
    _add("w241_clear_comp_damage_match", 149, [
        "scoreboard objectives add w241_c149 dummy",
        "clear {bot}",
        "item replace entity {bot} hotbar.0 with minecraft:iron_sword[minecraft:damage=10] 1",
        "item replace entity {bot} hotbar.1 with minecraft:iron_sword[minecraft:damage=20] 1",
        "execute store result score #rm w241_c149 run clear {bot} minecraft:iron_sword[minecraft:damage=10]",
    ], [
        ("rm1", "execute if score #rm w241_c149 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w241_c149"])

    # =========================================================================
    # BATCH 7 (150..174): Deep /xp & /experience Points, Levels & Rollover
    # =========================================================================
    _add("w241_xp_set_0_levels_0_points", 150, [
        "scoreboard objectives add w241_x150 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "execute store result score #l w241_x150 run xp query {bot} levels",
        "execute store result score #p w241_x150 run xp query {bot} points",
    ], [
        ("l0", "execute if score #l w241_x150 matches 0 run seed"),
        ("p0", "execute if score #p w241_x150 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_x150"])
    _add("w241_xp_add_7_points_is_lvl1", 151, [
        "scoreboard objectives add w241_x151 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "xp add {bot} 7 points",
        "execute store result score #l w241_x151 run xp query {bot} levels",
        "execute store result score #p w241_x151 run xp query {bot} points",
    ], [
        ("l1", "execute if score #l w241_x151 matches 1 run seed"),
        ("p0", "execute if score #p w241_x151 matches 0 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w241_x151"])
    _add("w241_xp_add_16_points_is_lvl2", 152, [
        "scoreboard objectives add w241_x152 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "xp add {bot} 16 points",
        "execute store result score #l w241_x152 run xp query {bot} levels",
    ], [
        ("l2", "execute if score #l w241_x152 matches 2 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w241_x152"])
    _add("w241_xp_add_10_points_lvl1_rem3", 153, [
        "scoreboard objectives add w241_x153 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "xp add {bot} 10 points",
        "execute store result score #l w241_x153 run xp query {bot} levels",
        "execute store result score #p w241_x153 run xp query {bot} points",
    ], [
        ("l1", "execute if score #l w241_x153 matches 1 run seed"),
        ("p3", "execute if score #p w241_x153 matches 3 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w241_x153"])
    _add("w241_xp_add_5_levels", 154, [
        "scoreboard objectives add w241_x154 dummy",
        "xp set {bot} 0 levels",
        "xp add {bot} 5 levels",
        "execute store result score #l w241_x154 run xp query {bot} levels",
    ], [
        ("l5", "execute if score #l w241_x154 matches 5 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x154"])
    _add("w241_xp_add_negative_levels", 155, [
        "scoreboard objectives add w241_x155 dummy",
        "xp set {bot} 8 levels",
        "xp add {bot} -3 levels",
        "execute store result score #l w241_x155 run xp query {bot} levels",
    ], [
        ("l5", "execute if score #l w241_x155 matches 5 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x155"])
    _add("w241_xp_negative_clamps_to_zero", 156, [
        "scoreboard objectives add w241_x156 dummy",
        "xp set {bot} 3 levels",
        "xp add {bot} -50 levels",
        "execute store result score #l w241_x156 run xp query {bot} levels",
    ], [
        ("l0", "execute if score #l w241_x156 matches 0 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x156"])
    _add("w241_xp_set_points_within_level", 157, [
        "scoreboard objectives add w241_x157 dummy",
        "xp set {bot} 5 levels",
        "xp set {bot} 4 points",
        "execute store result score #p w241_x157 run xp query {bot} points",
    ], [
        ("p4", "execute if score #p w241_x157 matches 4 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w241_x157"])
    _add("w241_xp_set_points_over_max_fails", 158, [
        "scoreboard objectives add w241_x158 dummy",
        "xp set {bot} 0 levels",
        "execute store success score #ok w241_x158 run xp set {bot} 50 points",
    ], [
        ("fail0", "execute if score #ok w241_x158 matches 0 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x158"])
    _add("w241_xp_alias_experience_cmd", 159, [
        "scoreboard objectives add w241_x159 dummy",
        "experience set {bot} 12 levels",
        "execute store result score #l w241_x159 run experience query {bot} levels",
    ], [
        ("l12", "execute if score #l w241_x159 matches 12 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x159"])

    _xp_level_checks = [
        (160, "w241_xp_lvl_15_points_315", 315, 15),
        (161, "w241_xp_lvl_16_points_352", 352, 16),
        (162, "w241_xp_lvl_20_points_551", 551, 20),
        (163, "w241_xp_lvl_30_points_1395", 1395, 30),
        (164, "w241_xp_lvl_31_points_1507", 1507, 31),
        (165, "w241_xp_lvl_10_points_160", 160, 10),
        (166, "w241_xp_lvl_5_points_55", 55, 5),
        (167, "w241_xp_lvl_3_points_27", 27, 3),
        (168, "w241_xp_lvl_4_points_40", 40, 4),
        (169, "w241_xp_lvl_7_points_91", 91, 7),
    ]
    for _idx, _name, _pts, _lvl in _xp_level_checks:
        _sc = f"w241_xl{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            "xp set {bot} 0 levels",
            "xp set {bot} 0 points",
            f"xp add {{bot}} {_pts} points",
            f"execute store result score #l {_sc} run xp query {{bot}} levels",
        ], [
            ("ok", f"execute if score #l {_sc} matches {_lvl} run seed"),
        ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", f"scoreboard objectives remove {_sc}"])

    _add("w241_xp_subtract_points_drops_level", 170, [
        "scoreboard objectives add w241_x170 dummy",
        "xp set {bot} 2 levels",
        "xp set {bot} 0 points",
        "xp add {bot} -1 points",
        "execute store result score #l w241_x170 run xp query {bot} levels",
    ], [
        ("l1", "execute if score #l w241_x170 matches 1 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w241_x170"])
    _add("w241_xp_add_zero_points_ok", 171, [
        "scoreboard objectives add w241_x171 dummy",
        "xp set {bot} 4 levels",
        "xp add {bot} 0 points",
        "execute store result score #l w241_x171 run xp query {bot} levels",
    ], [
        ("l4", "execute if score #l w241_x171 matches 4 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x171"])
    _add("w241_xp_add_returns_target_count", 172, [
        "scoreboard objectives add w241_x172 dummy",
        "execute store result score #n w241_x172 run xp add {bot} 1 levels",
    ], [
        ("n1", "execute if score #n w241_x172 matches 1 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x172"])
    _add("w241_xp_set_returns_target_count", 173, [
        "scoreboard objectives add w241_x173 dummy",
        "execute store result score #n w241_x173 run xp set {bot} 2 levels",
    ], [
        ("n1", "execute if score #n w241_x173 matches 1 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w241_x173"])
    _add("w241_xp_selector_level_matches_after_set", 174, [
        "xp set {bot} 17 levels",
    ], [
        ("hit", "execute if entity @a[name={bot},level=17] run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels"])

    # =========================================================================
    # BATCH 8 (175..199): Deep /bossbar Full Lifecycle & Errors
    # =========================================================================
    _add("w241_bb_add_and_remove", 175, [
        "scoreboard objectives add w241_b175 dummy",
        "execute store success score #a w241_b175 run bossbar add w241:bb175 \"Bar\"",
        "execute store success score #r w241_b175 run bossbar remove w241:bb175",
    ], [
        ("a1", "execute if score #a w241_b175 matches 1 run seed"),
        ("r1", "execute if score #r w241_b175 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_b175"])
    _add("w241_bb_duplicate_add_fails", 176, [
        "scoreboard objectives add w241_b176 dummy",
        "bossbar add w241:bb176 \"Bar\"",
        "execute store success score #ok w241_b176 run bossbar add w241:bb176 \"Bar2\"",
    ], [
        ("fail0", "execute if score #ok w241_b176 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb176", "scoreboard objectives remove w241_b176"])
    _add("w241_bb_remove_missing_fails", 177, [
        "scoreboard objectives add w241_b177 dummy",
        "execute store success score #ok w241_b177 run bossbar remove w241:no_such_bar_177",
    ], [
        ("fail0", "execute if score #ok w241_b177 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_b177"])
    _add("w241_bb_set_value_same_fails", 178, [
        "scoreboard objectives add w241_b178 dummy",
        "bossbar add w241:bb178 \"Bar\"",
        "bossbar set w241:bb178 value 40",
        "execute store success score #ok w241_b178 run bossbar set w241:bb178 value 40",
    ], [
        ("fail0", "execute if score #ok w241_b178 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb178", "scoreboard objectives remove w241_b178"])
    _add("w241_bb_set_max_same_fails", 179, [
        "scoreboard objectives add w241_b179 dummy",
        "bossbar add w241:bb179 \"Bar\"",
        "execute store success score #ok w241_b179 run bossbar set w241:bb179 max 100",
    ], [
        ("fail0", "execute if score #ok w241_b179 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb179", "scoreboard objectives remove w241_b179"])
    _add("w241_bb_set_visible_false_and_get", 180, [
        "scoreboard objectives add w241_b180 dummy",
        "bossbar add w241:bb180 \"Bar\"",
        "bossbar set w241:bb180 visible false",
        "execute store result score #v w241_b180 run bossbar get w241:bb180 visible",
    ], [
        ("v0", "execute if score #v w241_b180 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb180", "scoreboard objectives remove w241_b180"])
    _add("w241_bb_set_visible_same_fails", 181, [
        "scoreboard objectives add w241_b181 dummy",
        "bossbar add w241:bb181 \"Bar\"",
        "execute store success score #ok w241_b181 run bossbar set w241:bb181 visible true",
    ], [
        ("fail0", "execute if score #ok w241_b181 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb181", "scoreboard objectives remove w241_b181"])
    _add("w241_bb_set_players_and_get_count", 182, [
        "scoreboard objectives add w241_b182 dummy",
        "bossbar add w241:bb182 \"Bar\"",
        "bossbar set w241:bb182 players {bot}",
        "execute store result score #n w241_b182 run bossbar get w241:bb182 players",
    ], [
        ("n1", "execute if score #n w241_b182 matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb182", "scoreboard objectives remove w241_b182"])
    _add("w241_bb_set_players_clear", 183, [
        "scoreboard objectives add w241_b183 dummy",
        "bossbar add w241:bb183 \"Bar\"",
        "bossbar set w241:bb183 players {bot}",
        "bossbar set w241:bb183 players",
        "execute store result score #n w241_b183 run bossbar get w241:bb183 players",
    ], [
        ("n0", "execute if score #n w241_b183 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb183", "scoreboard objectives remove w241_b183"])

    _bb_colors = [
        (184, "w241_bb_color_pink",   "pink"),
        (185, "w241_bb_color_blue",   "blue"),
        (186, "w241_bb_color_red",    "red"),
        (187, "w241_bb_color_green",  "green"),
        (188, "w241_bb_color_yellow", "yellow"),
        (189, "w241_bb_color_purple", "purple"),
    ]
    for _idx, _name, _col in _bb_colors:
        _sc = f"w241_bc{_idx}"
        _bid = f"w241:bc{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"bossbar add {_bid} \"Bar\"",
            f"execute store success score #ok {_sc} run bossbar set {_bid} color {_col}",
        ], [
            ("ok1", f"execute if score #ok {_sc} matches 1 run seed"),
        ], cleanup_cmds=[f"bossbar remove {_bid}", f"scoreboard objectives remove {_sc}"])

    _add("w241_bb_color_same_white_fails", 190, [
        "scoreboard objectives add w241_b190 dummy",
        "bossbar add w241:bb190 \"Bar\"",
        "execute store success score #ok w241_b190 run bossbar set w241:bb190 color white",
    ], [
        ("fail0", "execute if score #ok w241_b190 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb190", "scoreboard objectives remove w241_b190"])

    _bb_styles = [
        (191, "w241_bb_style_notched_6",  "notched_6"),
        (192, "w241_bb_style_notched_10", "notched_10"),
        (193, "w241_bb_style_notched_12", "notched_12"),
        (194, "w241_bb_style_notched_20", "notched_20"),
    ]
    for _idx, _name, _st in _bb_styles:
        _sc = f"w241_bs{_idx}"
        _bid = f"w241:bs{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"bossbar add {_bid} \"Bar\"",
            f"execute store success score #ok {_sc} run bossbar set {_bid} style {_st}",
        ], [
            ("ok1", f"execute if score #ok {_sc} matches 1 run seed"),
        ], cleanup_cmds=[f"bossbar remove {_bid}", f"scoreboard objectives remove {_sc}"])

    _add("w241_bb_style_same_progress_fails", 195, [
        "scoreboard objectives add w241_b195 dummy",
        "bossbar add w241:bb195 \"Bar\"",
        "execute store success score #ok w241_b195 run bossbar set w241:bb195 style progress",
    ], [
        ("fail0", "execute if score #ok w241_b195 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb195", "scoreboard objectives remove w241_b195"])
    _add("w241_bb_set_name_succeeds", 196, [
        "scoreboard objectives add w241_b196 dummy",
        "bossbar add w241:bb196 \"Old\"",
        "execute store success score #ok w241_b196 run bossbar set w241:bb196 name \"New\"",
    ], [
        ("ok1", "execute if score #ok w241_b196 matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb196", "scoreboard objectives remove w241_b196"])
    _add("w241_bb_default_value_0_max_100", 197, [
        "scoreboard objectives add w241_b197 dummy",
        "bossbar add w241:bb197 \"Def\"",
        "execute store result score #v w241_b197 run bossbar get w241:bb197 value",
        "execute store result score #m w241_b197 run bossbar get w241:bb197 max",
    ], [
        ("v0", "execute if score #v w241_b197 matches 0 run seed"),
        ("m100", "execute if score #m w241_b197 matches 100 run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb197", "scoreboard objectives remove w241_b197"])
    _add("w241_bb_list_returns_count", 198, [
        "scoreboard objectives add w241_b198 dummy",
        "bossbar add w241:bb198a \"A\"",
        "bossbar add w241:bb198b \"B\"",
        "execute store result score #n w241_b198 run bossbar list",
    ], [
        ("ge2", "execute if score #n w241_b198 matches 2.. run seed"),
    ], cleanup_cmds=["bossbar remove w241:bb198a", "bossbar remove w241:bb198b", "scoreboard objectives remove w241_b198"])
    _add("w241_bb_get_missing_fails", 199, [
        "scoreboard objectives add w241_b199 dummy",
        "execute store success score #ok w241_b199 run bossbar get w241:missing_199 value",
    ], [
        ("fail0", "execute if score #ok w241_b199 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_b199"])

    # =========================================================================
    # BATCH 9 (200..224): Deep /scoreboard Edge Cases
    # =========================================================================
    _add("w241_sb_op_add_assign", 200, [
        "scoreboard objectives add w241_s200 dummy",
        "scoreboard players set #a w241_s200 10",
        "scoreboard players set #b w241_s200 7",
        "scoreboard players operation #a w241_s200 += #b w241_s200",
    ], [
        ("eq17", "execute if score #a w241_s200 matches 17 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s200"])
    _add("w241_sb_op_sub_assign", 201, [
        "scoreboard objectives add w241_s201 dummy",
        "scoreboard players set #a w241_s201 10",
        "scoreboard players set #b w241_s201 15",
        "scoreboard players operation #a w241_s201 -= #b w241_s201",
    ], [
        ("eq_m5", "execute if score #a w241_s201 matches -5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s201"])
    _add("w241_sb_op_mul_assign", 202, [
        "scoreboard objectives add w241_s202 dummy",
        "scoreboard players set #a w241_s202 -6",
        "scoreboard players set #b w241_s202 7",
        "scoreboard players operation #a w241_s202 *= #b w241_s202",
    ], [
        ("eq_m42", "execute if score #a w241_s202 matches -42 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s202"])
    _add("w241_sb_op_assign_eq", 203, [
        "scoreboard objectives add w241_s203 dummy",
        "scoreboard players set #a w241_s203 1",
        "scoreboard players set #b w241_s203 99",
        "scoreboard players operation #a w241_s203 = #b w241_s203",
    ], [
        ("eq99", "execute if score #a w241_s203 matches 99 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s203"])
    _add("w241_sb_op_mod_by_zero_fails", 204, [
        "scoreboard objectives add w241_s204 dummy",
        "scoreboard players set #a w241_s204 10",
        "scoreboard players set #b w241_s204 0",
        "execute store success score #ok w241_s204 run scoreboard players operation #a w241_s204 %= #b w241_s204",
    ], [
        ("fail0", "execute if score #ok w241_s204 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s204"])
    _add("w241_sb_op_div_neg_by_neg", 205, [
        "scoreboard objectives add w241_s205 dummy",
        "scoreboard players set #a w241_s205 -7",
        "scoreboard players set #b w241_s205 -2",
        "scoreboard players operation #a w241_s205 /= #b w241_s205",
    ], [
        ("eq3", "execute if score #a w241_s205 matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s205"])
    _add("w241_sb_op_div_pos_by_neg", 206, [
        "scoreboard objectives add w241_s206 dummy",
        "scoreboard players set #a w241_s206 7",
        "scoreboard players set #b w241_s206 -2",
        "scoreboard players operation #a w241_s206 /= #b w241_s206",
    ], [
        ("eq_m4", "execute if score #a w241_s206 matches -4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s206"])
    _add("w241_sb_op_mod_pos_by_neg", 207, [
        "scoreboard objectives add w241_s207 dummy",
        "scoreboard players set #a w241_s207 7",
        "scoreboard players set #b w241_s207 -2",
        "scoreboard players operation #a w241_s207 %= #b w241_s207",
    ], [
        ("eq_m1", "execute if score #a w241_s207 matches -1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s207"])
    _add("w241_sb_players_get_unset_fails", 208, [
        "scoreboard objectives add w241_s208 dummy",
        "execute store success score #ok w241_s208 run scoreboard players get #never_set w241_s208",
    ], [
        ("fail0", "execute if score #ok w241_s208 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s208"])
    _add("w241_sb_obj_remove_missing_fails", 209, [
        "scoreboard objectives add w241_s209 dummy",
        "execute store success score #ok w241_s209 run scoreboard objectives remove w241_no_such_obj",
    ], [
        ("fail0", "execute if score #ok w241_s209 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s209"])
    _add("w241_sb_enable_non_trigger_fails", 210, [
        "scoreboard objectives add w241_s210 dummy",
        "execute store success score #ok w241_s210 run scoreboard players enable {bot} w241_s210",
    ], [
        ("fail0", "execute if score #ok w241_s210 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s210"])
    _add("w241_sb_trigger_without_enable_fails", 211, [
        "scoreboard objectives add w241_s211 trigger",
        "scoreboard objectives add w241_s211r dummy",
        "execute store success score #ok w241_s211r run trigger w241_s211",
    ], [
        ("fail0", "execute if score #ok w241_s211r matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s211", "scoreboard objectives remove w241_s211r"])
    _add("w241_sb_trigger_bare_adds_one", 212, [
        "scoreboard objectives add w241_s212 trigger",
        "scoreboard players enable {bot} w241_s212",
        "trigger w241_s212",
    ], [
        ("eq1", "execute if score {bot} w241_s212 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s212"])
    _add("w241_sb_setdisplay_same_obj_fails", 213, [
        "scoreboard objectives add w241_s213 dummy",
        "scoreboard objectives setdisplay sidebar w241_s213",
        "execute store success score #ok w241_s213 run scoreboard objectives setdisplay sidebar w241_s213",
    ], [
        ("fail0", "execute if score #ok w241_s213 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives setdisplay sidebar", "scoreboard objectives remove w241_s213"])
    _add("w241_sb_setdisplay_clear_already_empty_fails", 214, [
        "scoreboard objectives add w241_s214 dummy",
        "scoreboard objectives setdisplay sidebar",
        "execute store success score #ok w241_s214 run scoreboard objectives setdisplay sidebar",
    ], [
        ("fail0", "execute if score #ok w241_s214 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s214"])
    _add("w241_sb_players_add_multi_entities", 215, [
        "scoreboard objectives add w241_s215 dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w241_sm215]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[w241_sm215]}}",
        "scoreboard players add @e[tag=w241_sm215] w241_s215 10",
        "execute store result score #n w241_s215 if entity @e[tag=w241_sm215,scores={{w241_s215=10}}]",
    ], [
        ("n2", "execute if score #n w241_s215 matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s215"])
    _add("w241_sb_players_remove_goes_negative", 216, [
        "scoreboard objectives add w241_s216 dummy",
        "scoreboard players set #x w241_s216 3",
        "scoreboard players remove #x w241_s216 10",
    ], [
        ("eq_m7", "execute if score #x w241_s216 matches -7 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s216"])
    _add("w241_sb_players_add_creates_from_zero", 217, [
        "scoreboard objectives add w241_s217 dummy",
        "scoreboard players add #fresh w241_s217 4",
    ], [
        ("eq4", "execute if score #fresh w241_s217 matches 4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s217"])
    _add("w241_sb_objectives_list_ge1", 218, [
        "scoreboard objectives add w241_s218 dummy",
        "execute store result score #n w241_s218 run scoreboard objectives list",
    ], [
        ("ge1", "execute if score #n w241_s218 matches 1.. run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s218"])
    _add("w241_sb_players_list_holder_count", 219, [
        "scoreboard objectives add w241_s219a dummy",
        "scoreboard objectives add w241_s219b dummy",
        "scoreboard players set #h219 w241_s219a 1",
        "scoreboard players set #h219 w241_s219b 2",
        "execute store result score #n w241_s219a run scoreboard players list #h219",
    ], [
        ("n2", "execute if score #n w241_s219a matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s219a", "scoreboard objectives remove w241_s219b"])
    _add("w241_sb_op_min_keeps_smaller", 220, [
        "scoreboard objectives add w241_s220 dummy",
        "scoreboard players set #a w241_s220 -5",
        "scoreboard players set #b w241_s220 3",
        "scoreboard players operation #a w241_s220 < #b w241_s220",
    ], [
        ("eq_m5", "execute if score #a w241_s220 matches -5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s220"])
    _add("w241_sb_op_max_takes_larger", 221, [
        "scoreboard objectives add w241_s221 dummy",
        "scoreboard players set #a w241_s221 -5",
        "scoreboard players set #b w241_s221 3",
        "scoreboard players operation #a w241_s221 > #b w241_s221",
    ], [
        ("eq3", "execute if score #a w241_s221 matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s221"])
    _add("w241_sb_modify_rendertype_integer", 222, [
        "scoreboard objectives add w241_s222 dummy",
        "scoreboard objectives modify w241_s222 rendertype hearts",
        "execute store success score #ok w241_s222 run scoreboard objectives modify w241_s222 rendertype integer",
    ], [
        ("ok1", "execute if score #ok w241_s222 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s222"])
    _add("w241_sb_crit_air_readonly_fails_set", 223, [
        "scoreboard objectives add w241_s223 air",
        "scoreboard objectives add w241_s223r dummy",
        "execute store success score #ok w241_s223r run scoreboard players set {bot} w241_s223 5",
    ], [
        ("fail0", "execute if score #ok w241_s223r matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s223", "scoreboard objectives remove w241_s223r"])
    _add("w241_sb_players_reset_unset_ok", 224, [
        "scoreboard objectives add w241_s224 dummy",
        "scoreboard players set #a w241_s224 9",
        "scoreboard players reset #a w241_s224",
    ], [
        ("gone", "execute unless score #a w241_s224 matches -2147483648..2147483647 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_s224"])

    # =========================================================================
    # BATCH 10 (225..249): Deep /damage & /effect Interactions
    # =========================================================================
    _add("w241_eff_instant_health_heals_cow", 225, [
        "scoreboard objectives add w241_de225 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Health:4.0f,Tags:[w241_m225]}}",
        "effect give @e[tag=w241_m225,limit=1] minecraft:instant_health 1 0 true",
        "execute store result score #hp w241_de225 run data get entity @e[tag=w241_m225,limit=1] Health 10",
    ], [
        ("eq80", "execute if score #hp w241_de225 matches 80 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de225"])
    _add("w241_eff_instant_health_damages_zombie", 226, [
        "scoreboard objectives add w241_de226 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m226]}}",
        "effect give @e[tag=w241_m226,limit=1] minecraft:instant_health 1 0 true",
        "execute store result score #hp w241_de226 run data get entity @e[tag=w241_m226,limit=1] Health 10",
    ], [
        ("lt200", "execute if score #hp w241_de226 matches 1..199 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de226"])
    _add("w241_eff_instant_damage_hurts_cow", 227, [
        "scoreboard objectives add w241_de227 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m227]}}",
        "effect give @e[tag=w241_m227,limit=1] minecraft:instant_damage 1 0 true",
        "execute store result score #hp w241_de227 run data get entity @e[tag=w241_m227,limit=1] Health 10",
    ], [
        ("eq40", "execute if score #hp w241_de227 matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de227"])
    _add("w241_eff_instant_damage_heals_zombie", 228, [
        "scoreboard objectives add w241_de228 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Health:10.0f,Tags:[w241_m228]}}",
        "effect give @e[tag=w241_m228,limit=1] minecraft:instant_damage 1 0 true",
        "execute store result score #hp w241_de228 run data get entity @e[tag=w241_m228,limit=1] Health 10",
    ], [
        ("gt100", "execute if score #hp w241_de228 matches 110..200 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de228"])
    _add("w241_eff_poison_immune_zombie", 229, [
        "scoreboard objectives add w241_de229 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m229]}}",
        "execute store success score #ok w241_de229 run effect give @e[tag=w241_m229,limit=1] minecraft:poison 30 0 true",
    ], [
        ("fail0", "execute if score #ok w241_de229 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de229"])
    _add("w241_eff_poison_immune_spider", 230, [
        "scoreboard objectives add w241_de230 dummy",
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m230]}}",
        "execute store success score #ok w241_de230 run effect give @e[tag=w241_m230,limit=1] minecraft:poison 30 0 true",
    ], [
        ("fail0", "execute if score #ok w241_de230 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de230"])
    _add("w241_eff_poison_immune_cave_spider", 231, [
        "scoreboard objectives add w241_de231 dummy",
        "summon minecraft:cave_spider {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m231]}}",
        "execute store success score #ok w241_de231 run effect give @e[tag=w241_m231,limit=1] minecraft:poison 30 0 true",
    ], [
        ("fail0", "execute if score #ok w241_de231 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de231"])
    _add("w241_eff_regen_immune_skeleton", 232, [
        "scoreboard objectives add w241_de232 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m232]}}",
        "execute store success score #ok w241_de232 run effect give @e[tag=w241_m232,limit=1] minecraft:regeneration 30 0 true",
    ], [
        ("fail0", "execute if score #ok w241_de232 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de232"])
    _add("w241_eff_wither_immune_wither_skeleton", 233, [
        "scoreboard objectives add w241_de233 dummy",
        "summon minecraft:wither_skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m233]}}",
        "execute store success score #ok w241_de233 run effect give @e[tag=w241_m233,limit=1] minecraft:wither 30 0 true",
    ], [
        ("fail0", "execute if score #ok w241_de233 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de233"])
    _add("w241_eff_absorption_adds_hearts", 234, [
        "scoreboard objectives add w241_de234 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m234]}}",
        "effect give @e[tag=w241_m234,limit=1] minecraft:absorption 30 1 true",
        "execute store result score #ab w241_de234 run data get entity @e[tag=w241_m234,limit=1] AbsorptionAmount 10",
    ], [
        ("eq80", "execute if score #ab w241_de234 matches 80 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de234"])
    _add("w241_eff_health_boost_clear_clamps_hp", 235, [
        "scoreboard objectives add w241_de235 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m235]}}",
        "effect give @e[tag=w241_m235,limit=1] minecraft:health_boost 30 1 true",
        "data merge entity @e[tag=w241_m235,limit=1] {{Health:16.0f}}",
        "effect clear @e[tag=w241_m235,limit=1] minecraft:health_boost",
        "execute store result score #hp w241_de235 run data get entity @e[tag=w241_m235,limit=1] Health 10",
    ], [
        ("eq100", "execute if score #hp w241_de235 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de235"])
    _add("w241_eff_clear_empty_fails", 236, [
        "scoreboard objectives add w241_de236 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m236]}}",
        "execute store success score #ok w241_de236 run effect clear @e[tag=w241_m236,limit=1]",
    ], [
        ("fail0", "execute if score #ok w241_de236 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de236"])
    _add("w241_eff_clear_specific_keeps_other", 237, [
        "scoreboard objectives add w241_de237 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m237]}}",
        "effect give @e[tag=w241_m237,limit=1] minecraft:speed 60 0 true",
        "effect give @e[tag=w241_m237,limit=1] minecraft:strength 60 0 true",
        "effect clear @e[tag=w241_m237,limit=1] minecraft:speed",
        "execute store success score #has_str w241_de237 run effect clear @e[tag=w241_m237,limit=1] minecraft:strength",
    ], [
        ("ok1", "execute if score #has_str w241_de237 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de237"])
    _add("w241_eff_give_0_targets_fails", 238, [
        "scoreboard objectives add w241_de238 dummy",
        "execute store success score #ok w241_de238 run effect give @e[tag=w241_no_such_mob_238] minecraft:speed 10 0",
    ], [
        ("fail0", "execute if score #ok w241_de238 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de238"])
    _add("w241_dmg_invuln_mob_generic_fails", 239, [
        "scoreboard objectives add w241_de239 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[w241_m239]}}",
        "execute store success score #ok w241_de239 run damage @e[tag=w241_m239,limit=1] 5 minecraft:generic",
    ], [
        ("fail0", "execute if score #ok w241_de239 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de239"])
    _add("w241_dmg_by_attacker_hurts", 240, [
        "scoreboard objectives add w241_de240 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m240]}}",
        "damage @e[tag=w241_m240,limit=1] 4 minecraft:player_attack by {bot}",
        "execute store result score #hp w241_de240 run data get entity @e[tag=w241_m240,limit=1] Health 10",
    ], [
        ("eq60", "execute if score #hp w241_de240 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de240"])
    _add("w241_dmg_lethal_kills_mob", 241, [
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m241]}}",
        "damage @e[tag=w241_m241,limit=1] 50 minecraft:generic",
        0.5,
    ], [
        ("dead", "execute unless entity @e[tag=w241_m241] run seed"),
    ])
    _add("w241_dmg_resistance_2_reduces_40pct", 242, [
        "scoreboard objectives add w241_de242 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m242]}}",
        "effect give @e[tag=w241_m242,limit=1] minecraft:resistance 60 1 true",
        "damage @e[tag=w241_m242,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w241_de242 run data get entity @e[tag=w241_m242,limit=1] Health 10",
    ], [
        # 5 * 0.6 = 3 dmg -> 7.0 hp -> 70
        ("eq70", "execute if score #hp w241_de242 matches 70 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de242"])
    _add("w241_dmg_resistance_3_reduces_60pct", 243, [
        "scoreboard objectives add w241_de243 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m243]}}",
        "effect give @e[tag=w241_m243,limit=1] minecraft:resistance 60 2 true",
        "damage @e[tag=w241_m243,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w241_de243 run data get entity @e[tag=w241_m243,limit=1] Health 10",
    ], [
        # 5 * 0.4 = 2 dmg -> 8.0 hp -> 80
        ("eq80", "execute if score #hp w241_de243 matches 80 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de243"])
    _add("w241_dmg_resistance_4_reduces_80pct", 244, [
        "scoreboard objectives add w241_de244 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m244]}}",
        "effect give @e[tag=w241_m244,limit=1] minecraft:resistance 60 3 true",
        "damage @e[tag=w241_m244,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w241_de244 run data get entity @e[tag=w241_m244,limit=1] Health 10",
    ], [
        # 5 * 0.2 = 1 dmg -> 9.0 hp -> 90
        ("eq90", "execute if score #hp w241_de244 matches 90 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de244"])
    _add("w241_dmg_fire_res_blocks_in_fire", 245, [
        "scoreboard objectives add w241_de245 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m245]}}",
        "effect give @e[tag=w241_m245,limit=1] minecraft:fire_resistance 60 0 true",
        "damage @e[tag=w241_m245,limit=1] 4 minecraft:in_fire",
        "execute store result score #hp w241_de245 run data get entity @e[tag=w241_m245,limit=1] Health 10",
    ], [
        ("eq100", "execute if score #hp w241_de245 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de245"])
    _add("w241_dmg_fire_res_blocks_on_fire", 246, [
        "scoreboard objectives add w241_de246 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m246]}}",
        "effect give @e[tag=w241_m246,limit=1] minecraft:fire_resistance 60 0 true",
        "damage @e[tag=w241_m246,limit=1] 4 minecraft:on_fire",
        "execute store result score #hp w241_de246 run data get entity @e[tag=w241_m246,limit=1] Health 10",
    ], [
        ("eq100", "execute if score #hp w241_de246 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de246"])
    _add("w241_dmg_fire_res_blocks_hot_floor", 247, [
        "scoreboard objectives add w241_de247 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m247]}}",
        "effect give @e[tag=w241_m247,limit=1] minecraft:fire_resistance 60 0 true",
        "damage @e[tag=w241_m247,limit=1] 4 minecraft:hot_floor",
        "execute store result score #hp w241_de247 run data get entity @e[tag=w241_m247,limit=1] Health 10",
    ], [
        ("eq100", "execute if score #hp w241_de247 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de247"])
    _add("w241_dmg_out_of_world_bypasses_resist5", 248, [
        "scoreboard objectives add w241_de248 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m248]}}",
        "effect give @e[tag=w241_m248,limit=1] minecraft:resistance 60 4 true",
        "damage @e[tag=w241_m248,limit=1] 4 minecraft:out_of_world",
        "execute store result score #hp w241_de248 run data get entity @e[tag=w241_m248,limit=1] Health 10",
    ], [
        ("eq60", "execute if score #hp w241_de248 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de248"])
    _add("w241_dmg_magic_bypasses_armor", 249, [
        "scoreboard objectives add w241_de249 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w241_m249]}}",
        "attribute @e[tag=w241_m249,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w241_m249,limit=1] 4 minecraft:magic",
        "execute store result score #hp w241_de249 run data get entity @e[tag=w241_m249,limit=1] Health 10",
    ], [
        ("eq60", "execute if score #hp w241_de249 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w241_de249"])
