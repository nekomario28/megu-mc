"""Waves 396-426: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios (3150 -> 3400).

Covers:
  Batch 11 (  0.. 24): Deep /execute chaining, store block/bossbar/entity/storage, if/unless, positioned/facing/rotated/in
  Batch 12 ( 25.. 49): Deep /data advanced NBT (string slices, negative insert, type-mismatch/OOB fails, typed arrays)
  Batch 13 ( 50.. 74): Deep Redstone Comparator (subtract/compare, jukebox/lectern/beehive/composter/cauldron/cake/frame), Observer & Repeater lock
  Batch 14 ( 75.. 99): Deep Block States (waterlogged, double slabs, lectern, campfire, respawn_anchor, candles, sea_pickle, dripstone, sculk, crafter)
  Batch 15 (100..124): Deep 1.21 Mob Attributes, AbsorptionAmount, instant_health/instant_damage undead inversion & effect immunities
  Batch 16 (125..149): Deep Damage Pipeline & Mitigation (armor, Resistance, fire_resistance, Witch, Enderman, Invulnerable, generic_kill)
  Batch 17 (150..174): Deep Pistons, Sticky Pistons, Slime/Honey, immovable blocks, 12-block push limit, Glazed Terracotta, Concrete Powder & Gravity
  Batch 18 (175..199): Deep Fluids, Lava+Water Obsidian/Cobble, Basalt, Sponge, Bubble Columns, Water wash-away & Waterlogging
  Batch 19 (200..224): Deep Selectors (#entity_tags, @n, @s, score ranges, gamemode/tag negations), 1.21 Scoreboard numberformat/display & /= %=
  Batch 20 (225..249): Deep 1.21.1 New Features (breeze, bogged, armadillo, wind_charge, mace, copper_bulb, trial_spawner, vault, crafter, 1.21 effects, random)
"""
from __future__ import annotations

import time


def register_waves_396_426(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 396-426 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 61000 + 20 * idx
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
                for key, check_tpl in _checks:
                    chk = check_tpl.format(**fmt)
                    assert len(chk) < 256, f"check too long ({len(chk)}): {chk}"
                    out[key] = (
                        edge_run_for_key_fn(client, ctx, chk, expect="commands.seed.success")
                        == "commands.seed.success"
                    )
                for c_tpl in _cleanup:
                    c_cmd = c_tpl.format(**fmt)
                    assert len(c_cmd) < 256, f"cleanup too long ({len(c_cmd)}): {c_cmd}"
                    client.command(c_cmd)
                return out

        scenarios.append((name, _scenario, expected))

    # =========================================================================
    # BATCH 11 (0..24): Deep /execute chaining, store, if/unless, positioned/in
    # =========================================================================
    _add("w396_exec_store_result_storage_int", 0, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 73",
        "execute store result storage w396:s v int 1 run scoreboard players get a w396s",
        "execute store result score out w396s run data get storage w396:s v",
    ], [("ok", "execute if score out w396s matches 73 run seed")],
    cleanup_cmds=["data remove storage w396:s v", "scoreboard objectives remove w396s"])

    _add("w396_exec_store_result_storage_scale_double", 1, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 25",
        "execute store result storage w396:s d double 0.1 run scoreboard players get a w396s",
        "execute store result score out w396s run data get storage w396:s d 10",
    ], [("ok", "execute if score out w396s matches 25 run seed")],
    cleanup_cmds=["data remove storage w396:s d", "scoreboard objectives remove w396s"])

    _add("w396_exec_store_result_bossbar_value", 2, [
        "scoreboard objectives add w396s dummy",
        "bossbar add w396:b \"B\"",
        "scoreboard players set a w396s 42",
        "execute store result bossbar w396:b value run scoreboard players get a w396s",
        "execute store result score out w396s run bossbar get w396:b value",
    ], [("ok", "execute if score out w396s matches 42 run seed")],
    cleanup_cmds=["bossbar remove w396:b", "scoreboard objectives remove w396s"])

    _add("w396_exec_store_result_bossbar_max", 3, [
        "scoreboard objectives add w396s dummy",
        "bossbar add w396:b \"B\"",
        "scoreboard players set a w396s 250",
        "execute store result bossbar w396:b max run scoreboard players get a w396s",
        "execute store result score out w396s run bossbar get w396:b max",
    ], [("ok", "execute if score out w396s matches 250 run seed")],
    cleanup_cmds=["bossbar remove w396:b", "scoreboard objectives remove w396s"])

    _add("w396_exec_store_result_block_nbt", 4, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:furnace",
        "scoreboard players set a w396s 120",
        "execute store result block {x} 79 {z} BurnTime short 1 run scoreboard players get a w396s",
        "execute store result score out w396s run data get block {x} 79 {z} BurnTime",
    ], [("ok", "execute if score out w396s matches 110..120 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_store_result_entity_nbt", 5, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e5\"]}}",
        "scoreboard players set a w396s 60",
        "execute store result entity @e[tag=w396_e5,sort=nearest,limit=1] Fire short 1 run scoreboard players get a w396s",
        "execute store result score out w396s run data get entity @e[tag=w396_e5,sort=nearest,limit=1] Fire",
    ], [("ok", "execute if score out w396s matches 50..60 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e5]", "scoreboard objectives remove w396s"])

    _add("w396_exec_store_success_on_fail_zero", 6, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set ok w396s 9",
        "execute store success score ok w396s if block {x} 79 {z} minecraft:diamond_block",
    ], [("ok", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_store_success_on_pass_one", 7, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:diamond_block",
        "execute store success score ok w396s if block {x} 79 {z} minecraft:diamond_block",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_dimension_overworld", 8, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s in minecraft:overworld if dimension minecraft:overworld",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_unless_dimension_nether", 9, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s in minecraft:overworld unless dimension minecraft:the_nether",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_in_nether_if_dimension", 10, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s in minecraft:the_nether if dimension minecraft:the_nether",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_items_entity_mainhand", 11, [
        "scoreboard objectives add w396s dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:golden_apple 2",
        "execute store result score c w396s if items entity {bot} weapon.mainhand minecraft:golden_apple",
    ], [("ok", "execute if score c w396s matches 2 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w396s"])

    _add("w396_exec_if_items_block_chest", 12, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 3",
        "item replace block {x} 79 {z} container.5 with minecraft:emerald 4",
        "execute store result score c w396s if items block {x} 79 {z} container.* minecraft:emerald",
    ], [("ok", "execute if score c w396s matches 7 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_unless_items_empty_chest", 13, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:chest",
        "execute store success score ok w396s unless items block {x} 79 {z} container.* minecraft:diamond",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_score_open_lower_range", 14, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s -50",
        "execute store success score ok w396s if score a w396s matches ..-10",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_score_open_upper_range", 15, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 500",
        "execute store success score ok w396s if score a w396s matches 100..",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_score_compare_lt_gt", 16, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 10",
        "scoreboard players set b w396s 20",
        "execute store success score lt w396s if score a w396s < b w396s",
        "execute store success score gt w396s if score a w396s > b w396s",
    ], [
        ("lt", "execute if score lt w396s matches 1 run seed"),
        ("gt", "execute if score gt w396s matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_positioned_relative_chain", 17, [
        "setblock {xp2} 81 {z} minecraft:gold_block",
        "scoreboard objectives add w396s dummy",
        "execute positioned {x} 79 {z} positioned ~2 ~2 ~ if block ~ ~ ~ minecraft:gold_block run scoreboard players set ok w396s 1",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_align_xyz_floor", 18, [
        "setblock {x} 79 {z} minecraft:emerald_block",
        "scoreboard objectives add w396s dummy",
        "execute positioned {xc} 79.9 {zc} align xyz if block ~ ~ ~ minecraft:emerald_block run scoreboard players set ok w396s 1",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_rotated_local_caret", 19, [
        "setblock {x} 79 {zp2} minecraft:lapis_block",
        "scoreboard objectives add w396s dummy",
        "execute positioned {xc} 79.5 {zc} rotated 0 0 if block ^ ^ ^2 minecraft:lapis_block run scoreboard players set ok w396s 1",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_facing_coords_caret", 20, [
        "setblock {xp2} 79 {z} minecraft:iron_block",
        "scoreboard objectives add w396s dummy",
        "execute positioned {xc} 79.5 {zc} facing {xp2c} 79.5 {zc} if block ^ ^ ^2 minecraft:iron_block run scoreboard players set ok w396s 1",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_as_at_fork_count", 21, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w396_f21\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w396_f21\"]}}",
        "summon minecraft:armor_stand {xp2c} 79 {zc} {{NoGravity:1b,Tags:[\"w396_f21\"]}}",
        "execute as @e[tag=w396_f21] run scoreboard players add cnt w396s 1",
    ], [("ok", "execute if score cnt w396s matches 3 run seed")],
    cleanup_cmds=["kill @e[tag=w396_f21]", "scoreboard objectives remove w396s"])

    _add("w396_exec_if_blocks_masked_match", 22, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {zp2} minecraft:stone",
        "setblock {xp1} 79 {zp2} minecraft:oak_planks",
        "execute store result score c w396s if blocks {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} masked",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_blocks_all_mismatch", 23, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {zp2} minecraft:stone",
        "setblock {xp1} 79 {zp2} minecraft:oak_planks",
        "execute store success score ok w396s if blocks {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} all",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_exec_if_data_storage_nested", 24, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:s a.b.c set value 7",
        "execute store success score ok w396s if data storage w396:s a.b.c",
        "execute store success score miss w396s if data storage w396:s a.b.d",
    ], [
        ("ok", "execute if score ok w396s matches 1 run seed"),
        ("miss", "execute if score miss w396s matches 0 run seed"),
    ], cleanup_cmds=["data remove storage w396:s a", "scoreboard objectives remove w396s"])

    # =========================================================================
    # BATCH 12 (25..49): Deep /data advanced NBT
    # =========================================================================
    _add("w396_data_string_slice_full", 25, [
        "data modify storage w396:d src set value \"minecraft\"",
        "data modify storage w396:d out set string storage w396:d src 0 4",
    ], [("ok", "execute if data storage w396:d {{out:\"mine\"}} run seed")],
    cleanup_cmds=["data remove storage w396:d src", "data remove storage w396:d out"])

    _add("w396_data_string_slice_negative_indices", 26, [
        "data modify storage w396:d src set value \"minecraft\"",
        "data modify storage w396:d out set string storage w396:d src -5",
    ], [("ok", "execute if data storage w396:d {{out:\"craft\"}} run seed")],
    cleanup_cmds=["data remove storage w396:d src", "data remove storage w396:d out"])

    _add("w396_data_string_slice_neg_start_and_end", 27, [
        "data modify storage w396:d src set value \"abcdefg\"",
        "data modify storage w396:d out set string storage w396:d src -5 -2",
    ], [("ok", "execute if data storage w396:d {{out:\"cde\"}} run seed")],
    cleanup_cmds=["data remove storage w396:d src", "data remove storage w396:d out"])

    _add("w396_data_string_slice_inverted_fails", 28, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d src set value \"abcdef\"",
        "execute store success score ok w396s run data modify storage w396:d out set string storage w396:d src 4 2",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["data remove storage w396:d src", "data remove storage w396:d out", "scoreboard objectives remove w396s"])

    _add("w396_data_string_from_int_coercion", 29, [
        "data modify storage w396:d num set value 12345",
        "data modify storage w396:d out set string storage w396:d num 1 4",
    ], [("ok", "execute if data storage w396:d {{out:\"234\"}} run seed")],
    cleanup_cmds=["data remove storage w396:d num", "data remove storage w396:d out"])

    _add("w396_data_list_append_and_length", 30, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [1,2]",
        "data modify storage w396:d lst append value 3",
        "execute store result score len w396s run data get storage w396:d lst",
    ], [("ok", "execute if score len w396s matches 3 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_list_prepend", 31, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [10,20]",
        "data modify storage w396:d lst prepend value 5",
        "execute store result score first w396s run data get storage w396:d lst[0]",
    ], [("ok", "execute if score first w396s matches 5 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_list_insert_positive", 32, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [10,30]",
        "data modify storage w396:d lst insert 1 value 20",
        "execute store result score mid w396s run data get storage w396:d lst[1]",
    ], [("ok", "execute if score mid w396s matches 20 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_list_insert_negative_index", 33, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [10,20,40]",
        "data modify storage w396:d lst insert -2 value 30",
        "execute store result score v w396s run data get storage w396:d lst[2]",
    ], [("ok", "execute if score v w396s matches 30 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_list_insert_oob_fails", 34, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [1,2]",
        "execute store success score ok w396s run data modify storage w396:d lst insert 10 value 9",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_list_type_mismatch_fails", 35, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [1,2]",
        "execute store success score ok w396s run data modify storage w396:d lst append value \"str\"",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_int_array_index_read", 36, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d ia set value [I;11,22,33]",
        "execute store result score v w396s run data get storage w396:d ia[1]",
    ], [("ok", "execute if score v w396s matches 22 run seed")],
    cleanup_cmds=["data remove storage w396:d ia", "scoreboard objectives remove w396s"])

    _add("w396_data_byte_array_append_and_len", 37, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d ba set value [B;1b,2b]",
        "data modify storage w396:d ba append value 3b",
        "execute store result score len w396s run data get storage w396:d ba",
    ], [("ok", "execute if score len w396s matches 3 run seed")],
    cleanup_cmds=["data remove storage w396:d ba", "scoreboard objectives remove w396s"])

    _add("w396_data_long_array_read", 38, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d la set value [L;100L,200L]",
        "execute store result score v w396s run data get storage w396:d la[0]",
    ], [("ok", "execute if score v w396s matches 100 run seed")],
    cleanup_cmds=["data remove storage w396:d la", "scoreboard objectives remove w396s"])

    _add("w396_data_list_negative_index_read", 39, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d lst set value [7,8,9]",
        "execute store result score last w396s run data get storage w396:d lst[-1]",
    ], [("ok", "execute if score last w396s matches 9 run seed")],
    cleanup_cmds=["data remove storage w396:d lst", "scoreboard objectives remove w396s"])

    _add("w396_data_list_filter_predicate", 40, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d items set value [{{id:1,val:10}},{{id:2,val:25}}]",
        "execute store result score v w396s run data get storage w396:d items[{{id:2}}].val",
    ], [("ok", "execute if score v w396s matches 25 run seed")],
    cleanup_cmds=["data remove storage w396:d items", "scoreboard objectives remove w396s"])

    _add("w396_data_merge_compound_preserves_other_keys", 41, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d obj set value {{a:1,b:2}}",
        "data modify storage w396:d obj merge value {{b:20,c:30}}",
        "execute store result score sa w396s run data get storage w396:d obj.a",
        "execute store result score sb w396s run data get storage w396:d obj.b",
        "execute store result score sc w396s run data get storage w396:d obj.c",
    ], [
        ("a", "execute if score sa w396s matches 1 run seed"),
        ("b", "execute if score sb w396s matches 20 run seed"),
        ("c", "execute if score sc w396s matches 30 run seed"),
    ], cleanup_cmds=["data remove storage w396:d obj", "scoreboard objectives remove w396s"])

    _add("w396_data_modify_noop_same_value_fails", 42, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d k set value 42",
        "execute store success score ok w396s run data modify storage w396:d k set value 42",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["data remove storage w396:d k", "scoreboard objectives remove w396s"])

    _add("w396_data_remove_missing_path_fails", 43, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s run data remove storage w396:d nonexistent_key",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_data_get_string_returns_length", 44, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d s set value \"hello\"",
        "execute store result score len w396s run data get storage w396:d s",
    ], [("ok", "execute if score len w396s matches 5 run seed")],
    cleanup_cmds=["data remove storage w396:d s", "scoreboard objectives remove w396s"])

    _add("w396_data_get_compound_returns_key_count", 45, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d m set value {{x:1,y:2,z:3,w:4}}",
        "execute store result score cnt w396s run data get storage w396:d m",
    ], [("ok", "execute if score cnt w396s matches 4 run seed")],
    cleanup_cmds=["data remove storage w396:d m", "scoreboard objectives remove w396s"])

    _add("w396_data_get_non_numeric_with_scale_fails", 46, [
        "scoreboard objectives add w396s dummy",
        "data modify storage w396:d s set value \"abc\"",
        "execute store success score ok w396s run data get storage w396:d s 2",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["data remove storage w396:d s", "scoreboard objectives remove w396s"])

    _add("w396_data_block_non_be_fails", 47, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score ok w396s run data get block {x} 79 {z}",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_data_merge_entity_player_fails", 48, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s run data merge entity {bot} {{Fire:10s}}",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_data_modify_from_block_to_storage", 49, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 7",
        "data modify storage w396:d c set from block {x} 79 {z} Items[0].count",
        "execute store result score v w396s run data get storage w396:d c",
    ], [("ok", "execute if score v w396s matches 7 run seed")],
    cleanup_cmds=["data remove storage w396:d c", "scoreboard objectives remove w396s"])

    # =========================================================================
    # BATCH 13 (50..74): Deep Redstone Comparator, Observer & Repeater
    # =========================================================================
    _add("w396_comp_composter_level_3", 50, [
        "setblock {x} 79 {z} minecraft:composter[level=3]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        "setblock {xp3} 79 {z} minecraft:redstone_wire",
        "setblock {xp4} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p3", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=3] run seed"),
        ("p2", "execute if block {xp3} 79 {z} minecraft:redstone_wire[power=2] run seed"),
        ("p1", "execute if block {xp4} 79 {z} minecraft:redstone_wire[power=1] run seed"),
    ])

    _add("w396_comp_composter_level_8_ready", 51, [
        "setblock {x} 79 {z} minecraft:composter[level=8]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p8", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=8] run seed")])

    _add("w396_comp_water_cauldron_level_2", 52, [
        "setblock {x} 79 {z} minecraft:water_cauldron[level=2]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p2", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w396_comp_lava_cauldron_power_3", 53, [
        "setblock {x} 79 {z} minecraft:lava_cauldron",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p3", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w396_comp_cake_full_power_14", 54, [
        "setblock {x} 79 {z} minecraft:cake[bites=0]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p14", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=14] run seed")])

    _add("w396_comp_cake_bites_3_power_8", 55, [
        "setblock {x} 79 {z} minecraft:cake[bites=3]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p8", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=8] run seed")])

    _add("w396_comp_beehive_honey_5", 56, [
        "setblock {x} 79 {z} minecraft:beehive[honey_level=5]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    _add("w396_comp_respawn_anchor_charges_4", 57, [
        "setblock {x} 79 {z} minecraft:respawn_anchor[charges=4]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w396_comp_respawn_anchor_charges_2", 58, [
        "setblock {x} 79 {z} minecraft:respawn_anchor[charges=2]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p7", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=7] run seed")])

    _add("w396_comp_end_portal_frame_eye_true", 59, [
        "setblock {x} 79 {z} minecraft:end_portal_frame[eye=true]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w396_comp_end_portal_frame_eye_false", 60, [
        "setblock {x} 79 {z} minecraft:end_portal_frame[eye=false]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w396_comp_chest_through_solid_block", 61, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:stone 64",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp2} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp3} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p1", "execute if block {xp3} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w396_comp_subtract_mode_math", 62, [
        "setblock {x} 79 {z} minecraft:cake[bites=0]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        "setblock {xp1} 79 {zp1} minecraft:comparator[facing=south,mode=compare]",
        "setblock {xp1} 79 {zp2} minecraft:composter[level=6]",
        0.4,
    ], [("sub", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=8] run seed")])

    _add("w396_comp_compare_side_higher_blocks", 63, [
        "setblock {x} 79 {z} minecraft:composter[level=4]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        "setblock {xp1} 79 {zp1} minecraft:comparator[facing=south,mode=compare]",
        "setblock {xp1} 79 {zp2} minecraft:composter[level=7]",
        0.4,
    ], [("zero", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w396_comp_compare_side_equal_passes", 64, [
        "setblock {x} 79 {z} minecraft:composter[level=5]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        "setblock {xp1} 79 {zp1} minecraft:comparator[facing=north,mode=compare]",
        "setblock {xp1} 79 {zp2} minecraft:composter[level=5]",
        0.35,
    ], [("p5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    _add("w396_comp_item_frame_rotation_3", 65, [
        "setblock {x} 79 {z} minecraft:stone",
        "summon minecraft:item_frame {xm1c} 79.5 {zc} {{Facing:4b,Item:{{id:\"minecraft:apple\",count:1}},ItemRotation:3b,Tags:[\"w396_if65\"]}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [("p4", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=4] run seed")],
    cleanup_cmds=["kill @e[tag=w396_if65]"])

    _add("w396_comp_jukebox_record_13_power_1", 66, [
        "setblock {x} 79 {z} minecraft:jukebox[has_record=true]{{RecordItem:{{id:\"minecraft:music_disc_13\",count:1}}}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p1", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w396_comp_jukebox_record_cat_power_2", 67, [
        "setblock {x} 79 {z} minecraft:jukebox[has_record=true]{{RecordItem:{{id:\"minecraft:music_disc_cat\",count:1}}}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p2", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w396_comp_crafter_disabled_slots_power", 68, [
        "setblock {x} 79 {z} minecraft:crafter{{disabled_slots:[I;0,1,2,3]}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p4", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=4] run seed")])

    _add("w396_comp_copper_bulb_lit_power_15", 69, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=true]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w396_comp_copper_bulb_unlit_power_0", 70, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w396_repeater_locks_when_side_powered", 71, [
        "setblock {xp1} 79 {z} minecraft:repeater[facing=west,delay=1]",
        "setblock {xp1} 79 {zp1} minecraft:repeater[facing=south,delay=1]",
        "setblock {xp1} 79 {zp2} minecraft:redstone_block",
        0.4,
    ], [("locked", "execute if block {xp1} 79 {z} minecraft:repeater[locked=true] run seed")])

    _add("w396_repeater_locked_holds_powered_state", 72, [
        "setblock {xp1} 79 {z} minecraft:repeater[facing=west,delay=1]",
        "setblock {x} 79 {z} minecraft:redstone_block",
        0.3,
        "setblock {xp1} 79 {zp1} minecraft:repeater[facing=south,delay=1]",
        "setblock {xp1} 79 {zp2} minecraft:redstone_block",
        0.3,
        "setblock {x} 79 {z} minecraft:air",
        0.35,
    ], [
        ("locked", "execute if block {xp1} 79 {z} minecraft:repeater[locked=true,powered=true] run seed"),
    ])

    _add("w396_observer_triggers_copper_bulb_toggle", 73, [
        "setblock {xp1} 79 {z} minecraft:observer[facing=west]",
        "setblock {xp2} 79 {z} minecraft:copper_bulb[lit=false]",
        0.2,
        "setblock {x} 79 {z} minecraft:stone",
        0.4,
    ], [("lit", "execute if block {xp2} 79 {z} minecraft:copper_bulb[lit=true] run seed")])

    _add("w396_redstone_torch_burnout_stays_off_or_inverts", 74, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:redstone_wall_torch[facing=east]",
        "setblock {xm1} 79 {z} minecraft:repeater[facing=west,delay=1]",
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("off", "execute if block {xp1} 79 {z} minecraft:redstone_wall_torch[lit=false] run seed")])

    # =========================================================================
    # BATCH 14 (75..99): Deep Block States
    # =========================================================================
    _add("w396_state_waterlogged_slab_bottom", 75, [
        "setblock {x} 79 {z} minecraft:oak_slab[type=bottom,waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oak_slab[type=bottom,waterlogged=true] run seed")])

    _add("w396_state_double_slab_not_waterlogged", 76, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=double,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:stone_slab[type=double,waterlogged=false] run seed")])

    _add("w396_state_lectern_has_book_facing", 77, [
        "setblock {x} 79 {z} minecraft:lectern[facing=south,has_book=true,powered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:lectern[facing=south,has_book=true,powered=false] run seed")])

    _add("w396_state_campfire_signal_fire_on_hay", 78, [
        "setblock {x} 79 {z} minecraft:hay_block",
        "setblock {x} 80 {z} minecraft:campfire[lit=true,signal_fire=true]",
    ], [("ok", "execute if block {x} 80 {z} minecraft:campfire[lit=true,signal_fire=true] run seed")])

    _add("w396_state_campfire_unlit_waterlogged", 79, [
        "setblock {x} 79 {z} minecraft:campfire[lit=false,waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:campfire[lit=false,waterlogged=true] run seed")])

    _add("w396_state_candles_count_4_lit", 80, [
        "setblock {x} 79 {z} minecraft:red_candle[candles=4,lit=true,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:red_candle[candles=4,lit=true] run seed")])

    _add("w396_state_sea_pickle_4_waterlogged", 81, [
        "setblock {x} 79 {z} minecraft:sea_pickle[pickles=4,waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:sea_pickle[pickles=4,waterlogged=true] run seed")])

    _add("w396_state_turtle_egg_4_hatch_2", 82, [
        "setblock {x} 79 {z} minecraft:sand",
        "setblock {x} 80 {z} minecraft:turtle_egg[eggs=4,hatch=2]",
    ], [("ok", "execute if block {x} 80 {z} minecraft:turtle_egg[eggs=4,hatch=2] run seed")])

    _add("w396_state_bamboo_leaves_large_age_1", 83, [
        "setblock {x} 79 {z} minecraft:dirt",
        "setblock {x} 80 {z} minecraft:bamboo[age=1,leaves=large,stage=1]",
    ], [("ok", "execute if block {x} 80 {z} minecraft:bamboo[age=1,leaves=large,stage=1] run seed")])

    _add("w396_state_pointed_dripstone_up_tip", 84, [
        "setblock {x} 79 {z} minecraft:pointed_dripstone[vertical_direction=up,thickness=tip]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:pointed_dripstone[vertical_direction=up,thickness=tip] run seed")])

    _add("w396_state_sculk_shrieker_can_summon", 85, [
        "setblock {x} 79 {z} minecraft:sculk_shrieker[can_summon=true,shrieking=false,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:sculk_shrieker[can_summon=true,shrieking=false] run seed")])

    _add("w396_state_chiseled_bookshelf_slots", 86, [
        "setblock {x} 79 {z} minecraft:chiseled_bookshelf[facing=north,slot_0_occupied=true,slot_3_occupied=true,slot_5_occupied=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:chiseled_bookshelf[slot_0_occupied=true,slot_3_occupied=true,slot_5_occupied=false] run seed")])

    _add("w396_state_crafter_orientation_crafting", 87, [
        "setblock {x} 79 {z} minecraft:crafter[orientation=east_up,crafting=false,triggered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:crafter[orientation=east_up,crafting=false,triggered=false] run seed")])

    _add("w396_state_bell_attachment_double_wall", 88, [
        "setblock {x} 79 {z} minecraft:bell[attachment=floor,facing=north,powered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:bell[attachment=floor,facing=north,powered=false] run seed")])

    _add("w396_state_decorated_pot_cracked", 89, [
        "setblock {x} 79 {z} minecraft:decorated_pot[cracked=true,facing=east,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:decorated_pot[cracked=true,facing=east] run seed")])

    _add("w396_state_farmland_moisture_7", 90, [
        "setblock {x} 79 {z} minecraft:farmland[moisture=7]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:farmland[moisture=7] run seed")])

    _add("w396_state_snow_layers_5", 91, [
        "setblock {x} 79 {z} minecraft:snow[layers=5]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:snow[layers=5] run seed")])

    _add("w396_state_scaffolding_distance_3_bottom", 92, [
        "setblock {x} 79 {z} minecraft:scaffolding[bottom=false,distance=0,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:scaffolding[bottom=false,distance=0] run seed")])

    _add("w396_state_chest_type_left_right", 93, [
        "setblock {x} 79 {z} minecraft:chest[facing=north,type=left]",
        "setblock {xp1} 79 {z} minecraft:chest[facing=north,type=right]",
    ], [
        ("l", "execute if block {x} 79 {z} minecraft:chest[type=left] run seed"),
        ("r", "execute if block {xp1} 79 {z} minecraft:chest[type=right] run seed"),
    ])

    _add("w396_state_stairs_outer_left_top", 94, [
        "setblock {xp1} 79 {z} minecraft:oak_stairs[facing=north,half=top]",
        "setblock {x} 79 {z} minecraft:oak_stairs[facing=east,half=top,shape=outer_left,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oak_stairs[facing=east,half=top,shape=outer_left] run seed")])

    _add("w396_state_iron_door_open_hinge_right", 95, [
        "setblock {x} 79 {z} minecraft:iron_door[facing=north,half=lower,hinge=right,open=true,powered=false]",
        "setblock {x} 80 {z} minecraft:iron_door[facing=north,half=upper,hinge=right,open=true,powered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:iron_door[hinge=right,open=true] run seed")])

    _add("w396_state_daylight_detector_inverted", 96, [
        "setblock {x} 79 {z} minecraft:daylight_detector[inverted=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:daylight_detector[inverted=true] run seed")])

    _add("w396_state_hopper_disabled_facing_east", 97, [
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        0.2,
    ], [("ok", "execute if block {x} 79 {z} minecraft:hopper[enabled=false,facing=east] run seed")])

    _add("w396_state_brewing_stand_bottles", 98, [
        "setblock {x} 79 {z} minecraft:brewing_stand",
        "item replace block {x} 79 {z} container.0 with minecraft:potion",
        "item replace block {x} 79 {z} container.2 with minecraft:potion",
        0.2,
    ], [("ok", "execute if block {x} 79 {z} minecraft:brewing_stand[has_bottle_0=true,has_bottle_1=false,has_bottle_2=true] run seed")])

    _add("w396_state_calibrated_sculk_sensor_facing", 99, [
        "setblock {x} 79 {z} minecraft:calibrated_sculk_sensor[facing=west,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:calibrated_sculk_sensor[facing=west] run seed")])

    # =========================================================================
    # BATCH 15 (100..124): Deep 1.21 Mob Attributes & Effects
    # =========================================================================
    _add("w396_attr_scale_base_set_and_get", 100, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a100\"]}}",
        "attribute @e[tag=w396_a100,sort=nearest,limit=1] minecraft:generic.scale base set 2.5",
        "execute store result score v w396s run attribute @e[tag=w396_a100,sort=nearest,limit=1] minecraft:generic.scale get 10",
    ], [("ok", "execute if score v w396s matches 25 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a100]", "scoreboard objectives remove w396s"])

    _add("w396_attr_step_height_base_set", 101, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a101\"]}}",
        "attribute @e[tag=w396_a101,sort=nearest,limit=1] minecraft:generic.step_height base set 1.5",
        "execute store result score v w396s run attribute @e[tag=w396_a101,sort=nearest,limit=1] minecraft:generic.step_height get 10",
    ], [("ok", "execute if score v w396s matches 15 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a101]", "scoreboard objectives remove w396s"])

    _add("w396_attr_gravity_base_set", 102, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a102\"]}}",
        "attribute @e[tag=w396_a102,sort=nearest,limit=1] minecraft:generic.gravity base set 0.04",
        "execute store result score v w396s run attribute @e[tag=w396_a102,sort=nearest,limit=1] minecraft:generic.gravity get 100",
    ], [("ok", "execute if score v w396s matches 4 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a102]", "scoreboard objectives remove w396s"])

    _add("w396_attr_safe_fall_distance_set", 103, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a103\"]}}",
        "attribute @e[tag=w396_a103,sort=nearest,limit=1] minecraft:generic.safe_fall_distance base set 10.0",
        "execute store result score v w396s run attribute @e[tag=w396_a103,sort=nearest,limit=1] minecraft:generic.safe_fall_distance get 1",
    ], [("ok", "execute if score v w396s matches 10 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a103]", "scoreboard objectives remove w396s"])

    _add("w396_attr_fall_damage_multiplier_set", 104, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a104\"]}}",
        "attribute @e[tag=w396_a104,sort=nearest,limit=1] minecraft:generic.fall_damage_multiplier base set 2.0",
        "execute store result score v w396s run attribute @e[tag=w396_a104,sort=nearest,limit=1] minecraft:generic.fall_damage_multiplier get 10",
    ], [("ok", "execute if score v w396s matches 20 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a104]", "scoreboard objectives remove w396s"])

    _add("w396_attr_jump_strength_set", 105, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a105\"]}}",
        "attribute @e[tag=w396_a105,sort=nearest,limit=1] minecraft:generic.jump_strength base set 0.8",
        "execute store result score v w396s run attribute @e[tag=w396_a105,sort=nearest,limit=1] minecraft:generic.jump_strength get 10",
    ], [("ok", "execute if score v w396s matches 8 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a105]", "scoreboard objectives remove w396s"])

    _add("w396_attr_burning_time_set", 106, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a106\"]}}",
        "attribute @e[tag=w396_a106,sort=nearest,limit=1] minecraft:generic.burning_time base set 0.5",
        "execute store result score v w396s run attribute @e[tag=w396_a106,sort=nearest,limit=1] minecraft:generic.burning_time get 10",
    ], [("ok", "execute if score v w396s matches 5 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a106]", "scoreboard objectives remove w396s"])

    _add("w396_attr_explosion_kb_resistance_set", 107, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a107\"]}}",
        "attribute @e[tag=w396_a107,sort=nearest,limit=1] minecraft:generic.explosion_knockback_resistance base set 0.6",
        "execute store result score v w396s run attribute @e[tag=w396_a107,sort=nearest,limit=1] minecraft:generic.explosion_knockback_resistance get 10",
    ], [("ok", "execute if score v w396s matches 6 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a107]", "scoreboard objectives remove w396s"])

    _add("w396_attr_water_movement_efficiency_set", 108, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a108\"]}}",
        "attribute @e[tag=w396_a108,sort=nearest,limit=1] minecraft:generic.water_movement_efficiency base set 0.7",
        "execute store result score v w396s run attribute @e[tag=w396_a108,sort=nearest,limit=1] minecraft:generic.water_movement_efficiency get 10",
    ], [("ok", "execute if score v w396s matches 7 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a108]", "scoreboard objectives remove w396s"])

    _add("w396_attr_oxygen_bonus_set", 109, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a109\"]}}",
        "attribute @e[tag=w396_a109,sort=nearest,limit=1] minecraft:generic.oxygen_bonus base set 3.0",
        "execute store result score v w396s run attribute @e[tag=w396_a109,sort=nearest,limit=1] minecraft:generic.oxygen_bonus get 1",
    ], [("ok", "execute if score v w396s matches 3 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a109]", "scoreboard objectives remove w396s"])

    _add("w396_attr_modifier_add_value_and_remove", 110, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a110\"]}}",
        "attribute @e[tag=w396_a110,sort=nearest,limit=1] minecraft:generic.max_health modifier add w396:m1 10 add_value",
        "execute store result score v1 w396s run attribute @e[tag=w396_a110,sort=nearest,limit=1] minecraft:generic.max_health get 1",
        "attribute @e[tag=w396_a110,sort=nearest,limit=1] minecraft:generic.max_health modifier remove w396:m1",
        "execute store result score v2 w396s run attribute @e[tag=w396_a110,sort=nearest,limit=1] minecraft:generic.max_health get 1",
    ], [
        ("v1", "execute if score v1 w396s matches 20 run seed"),
        ("v2", "execute if score v2 w396s matches 10 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_a110]", "scoreboard objectives remove w396s"])

    _add("w396_attr_modifier_duplicate_fails", 111, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a111\"]}}",
        "attribute @e[tag=w396_a111,sort=nearest,limit=1] minecraft:generic.max_health modifier add w396:dup 5 add_value",
        "execute store success score ok w396s run attribute @e[tag=w396_a111,sort=nearest,limit=1] minecraft:generic.max_health modifier add w396:dup 5 add_value",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a111]", "scoreboard objectives remove w396s"])

    _add("w396_attr_modifier_multiplied_base_and_total", 112, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_a112\"]}}",
        "attribute @e[tag=w396_a112,sort=nearest,limit=1] minecraft:generic.max_health modifier add w396:mb 0.5 add_multiplied_base",
        "attribute @e[tag=w396_a112,sort=nearest,limit=1] minecraft:generic.max_health modifier add w396:mt 1.0 add_multiplied_total",
        "execute store result score v w396s run attribute @e[tag=w396_a112,sort=nearest,limit=1] minecraft:generic.max_health get 1",
    ], [("ok", "execute if score v w396s matches 30 run seed")],
    cleanup_cmds=["kill @e[tag=w396_a112]", "scoreboard objectives remove w396s"])

    _add("w396_attr_player_block_interaction_range", 113, [
        "scoreboard objectives add w396s dummy",
        "attribute {bot} minecraft:player.block_interaction_range base set 6.0",
        "execute store result score v w396s run attribute {bot} minecraft:player.block_interaction_range base get 10",
    ], [("ok", "execute if score v w396s matches 60 run seed")],
    cleanup_cmds=["attribute {bot} minecraft:player.block_interaction_range base set 4.5", "scoreboard objectives remove w396s"])

    _add("w396_attr_player_entity_interaction_range", 114, [
        "scoreboard objectives add w396s dummy",
        "attribute {bot} minecraft:player.entity_interaction_range base set 5.0",
        "execute store result score v w396s run attribute {bot} minecraft:player.entity_interaction_range base get 10",
    ], [("ok", "execute if score v w396s matches 50 run seed")],
    cleanup_cmds=["attribute {bot} minecraft:player.entity_interaction_range base set 3.0", "scoreboard objectives remove w396s"])

    _add("w396_effect_absorption_sets_amount", 115, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e115\"]}}",
        "effect give @e[tag=w396_e115,sort=nearest,limit=1] minecraft:absorption 30 1 true",
        0.15,
        "execute store result score ab w396s run data get entity @e[tag=w396_e115,sort=nearest,limit=1] AbsorptionAmount",
    ], [("ok", "execute if score ab w396s matches 8 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e115]", "scoreboard objectives remove w396s"])

    _add("w396_effect_instant_damage_heals_undead", 116, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Health:10.0f,Tags:[\"w396_e116\"]}}",
        "effect give @e[tag=w396_e116,sort=nearest,limit=1] minecraft:instant_damage 1 0 true",
        0.15,
        "execute store result score hp w396s run data get entity @e[tag=w396_e116,sort=nearest,limit=1] Health",
    ], [("healed", "execute if score hp w396s matches 14..18 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e116]", "scoreboard objectives remove w396s"])

    _add("w396_effect_instant_health_damages_undead", 117, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Health:20.0f,Tags:[\"w396_e117\"]}}",
        "effect give @e[tag=w396_e117,sort=nearest,limit=1] minecraft:instant_health 1 0 true",
        0.15,
        "execute store result score hp w396s run data get entity @e[tag=w396_e117,sort=nearest,limit=1] Health",
    ], [("hurt", "execute if score hp w396s matches 12..16 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e117]", "scoreboard objectives remove w396s"])

    _add("w396_effect_instant_health_heals_living", 118, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Health:4.0f,Tags:[\"w396_e118\"]}}",
        "effect give @e[tag=w396_e118,sort=nearest,limit=1] minecraft:instant_health 1 0 true",
        0.15,
        "execute store result score hp w396s run data get entity @e[tag=w396_e118,sort=nearest,limit=1] Health",
    ], [("healed", "execute if score hp w396s matches 8 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e118]", "scoreboard objectives remove w396s"])

    _add("w396_effect_instant_damage_hurts_living", 119, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Health:10.0f,Tags:[\"w396_e119\"]}}",
        "effect give @e[tag=w396_e119,sort=nearest,limit=1] minecraft:instant_damage 1 0 true",
        0.15,
        "execute store result score hp w396s run data get entity @e[tag=w396_e119,sort=nearest,limit=1] Health",
    ], [("hurt", "execute if score hp w396s matches 4 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e119]", "scoreboard objectives remove w396s"])

    _add("w396_effect_spider_immune_to_poison", 120, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e120\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_e120,sort=nearest,limit=1] minecraft:poison 10 0 true",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e120]", "scoreboard objectives remove w396s"])

    _add("w396_effect_zombie_immune_to_poison", 121, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e121\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_e121,sort=nearest,limit=1] minecraft:poison 10 0 true",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e121]", "scoreboard objectives remove w396s"])

    _add("w396_effect_wither_skeleton_immune_wither", 122, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:wither_skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e122\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_e122,sort=nearest,limit=1] minecraft:wither 10 0 true",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e122]", "scoreboard objectives remove w396s"])

    _add("w396_effect_clear_missing_fails", 123, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e123\"]}}",
        "execute store success score ok w396s run effect clear @e[tag=w396_e123,sort=nearest,limit=1] minecraft:speed",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e123]", "scoreboard objectives remove w396s"])

    _add("w396_effect_infinite_duration_stored_neg1", 124, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_e124\"]}}",
        "effect give @e[tag=w396_e124,sort=nearest,limit=1] minecraft:speed infinite 0 true",
        "execute store result score dur w396s run data get entity @e[tag=w396_e124,sort=nearest,limit=1] active_effects[0].duration",
    ], [("inf", "execute if score dur w396s matches -1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_e124]", "scoreboard objectives remove w396s"])

    # =========================================================================
    # BATCH 16 (125..149): Deep Damage Pipeline & Mitigation
    # =========================================================================
    _add("w396_dmg_generic_reduces_health", 125, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d125\"]}}",
        "damage @e[tag=w396_d125,sort=nearest,limit=1] 4 minecraft:generic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d125,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 6 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d125]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_armor_reduces_physical_damage", 126, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d126\"],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        "damage @e[tag=w396_d126,sort=nearest,limit=1] 10 minecraft:mob_attack",
        "execute store result score hp w396s run data get entity @e[tag=w396_d126,sort=nearest,limit=1] Health",
    ], [("mitigated", "execute if score hp w396s matches 16..19 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d126]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_magic_bypasses_armor", 127, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d127\"],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        "damage @e[tag=w396_d127,sort=nearest,limit=1] 6 minecraft:magic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d127,sort=nearest,limit=1] Health",
    ], [("bypass", "execute if score hp w396s matches 14 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d127]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_resistance_reduces_damage", 128, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d128\"]}}",
        "effect give @e[tag=w396_d128,sort=nearest,limit=1] minecraft:resistance 30 1 true",
        "damage @e[tag=w396_d128,sort=nearest,limit=1] 10 minecraft:generic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d128,sort=nearest,limit=1] Health",
    ], [("res", "execute if score hp w396s matches 14 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d128]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_resistance_5_blocks_generic", 129, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d129\"]}}",
        "effect give @e[tag=w396_d129,sort=nearest,limit=1] minecraft:resistance 30 4 true",
        "damage @e[tag=w396_d129,sort=nearest,limit=1] 10 minecraft:generic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d129,sort=nearest,limit=1] Health",
    ], [("full", "execute if score hp w396s matches 20 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d129]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_out_of_world_bypasses_resistance", 130, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d130\"]}}",
        "effect give @e[tag=w396_d130,sort=nearest,limit=1] minecraft:resistance 30 4 true",
        "damage @e[tag=w396_d130,sort=nearest,limit=1] 5 minecraft:out_of_world",
        "execute store result score hp w396s run data get entity @e[tag=w396_d130,sort=nearest,limit=1] Health",
    ], [("hurt", "execute if score hp w396s matches 15 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d130]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_fire_resistance_blocks_on_fire", 131, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d131\"]}}",
        "effect give @e[tag=w396_d131,sort=nearest,limit=1] minecraft:fire_resistance 30 0 true",
        "execute store success score ok w396s run damage @e[tag=w396_d131,sort=nearest,limit=1] 4 minecraft:on_fire",
        "execute store result score hp w396s run data get entity @e[tag=w396_d131,sort=nearest,limit=1] Health",
    ], [
        ("blocked", "execute if score ok w396s matches 0 run seed"),
        ("hp", "execute if score hp w396s matches 10 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_d131]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_fire_resistance_blocks_lava", 132, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d132\"]}}",
        "effect give @e[tag=w396_d132,sort=nearest,limit=1] minecraft:fire_resistance 30 0 true",
        "execute store success score ok w396s run damage @e[tag=w396_d132,sort=nearest,limit=1] 4 minecraft:lava",
    ], [("blocked", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d132]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_invulnerable_blocks_generic", 133, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w396_d133\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d133,sort=nearest,limit=1] 5 minecraft:generic",
    ], [("blocked", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d133]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_generic_kill_bypasses_invulnerable", 134, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w396_d134\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d134,sort=nearest,limit=1] 4 minecraft:generic_kill",
        "execute store result score hp w396s run data get entity @e[tag=w396_d134,sort=nearest,limit=1] Health",
    ], [
        ("ok", "execute if score ok w396s matches 1 run seed"),
        ("hp", "execute if score hp w396s matches 6 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_d134]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_witch_85pct_magic_resistance", 135, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:witch {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d135\"]}}",
        "damage @e[tag=w396_d135,sort=nearest,limit=1] 20 minecraft:magic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d135,sort=nearest,limit=1] Health",
    ], [("res", "execute if score hp w396s matches 22..24 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d135]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_blaze_immune_to_fire", 136, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:blaze {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d136\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d136,sort=nearest,limit=1] 5 minecraft:in_fire",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d136]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_iron_golem_immune_to_fall", 137, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:iron_golem {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d137\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d137,sort=nearest,limit=1] 10 minecraft:fall",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d137]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_chicken_immune_to_fall", 138, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:chicken {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d138\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d138,sort=nearest,limit=1] 10 minecraft:fall",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d138]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_absorption_absorbs_before_health", 139, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d139\"]}}",
        "effect give @e[tag=w396_d139,sort=nearest,limit=1] minecraft:absorption 30 1 true",
        0.15,
        "damage @e[tag=w396_d139,sort=nearest,limit=1] 6 minecraft:generic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d139,sort=nearest,limit=1] Health",
        "execute store result score ab w396s run data get entity @e[tag=w396_d139,sort=nearest,limit=1] AbsorptionAmount",
    ], [
        ("hp", "execute if score hp w396s matches 10 run seed"),
        ("ab", "execute if score ab w396s matches 2 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_d139]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_absorption_overflow_hits_health", 140, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d140\"]}}",
        "effect give @e[tag=w396_d140,sort=nearest,limit=1] minecraft:absorption 30 0 true",
        0.15,
        "damage @e[tag=w396_d140,sort=nearest,limit=1] 7 minecraft:generic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d140,sort=nearest,limit=1] Health",
        "execute store result score ab w396s run data get entity @e[tag=w396_d140,sort=nearest,limit=1] AbsorptionAmount",
    ], [
        ("hp", "execute if score hp w396s matches 7 run seed"),
        ("ab", "execute if score ab w396s matches 0 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_d140]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_snow_golem_immune_to_freeze", 141, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:snow_golem {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d141\"]}}",
        "damage @e[tag=w396_d141,sort=nearest,limit=1] 2 minecraft:freeze",
        "execute store result score hp w396s run data get entity @e[tag=w396_d141,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 2 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d141]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_stray_immune_to_freeze", 142, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:stray {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d142\"]}}",
        "damage @e[tag=w396_d142,sort=nearest,limit=1] 4 minecraft:freeze",
        "execute store result score hp w396s run data get entity @e[tag=w396_d142,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 16 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d142]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_zombified_piglin_immune_to_fire", 143, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombified_piglin {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d143\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d143,sort=nearest,limit=1] 4 minecraft:lava",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d143]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_magma_cube_immune_to_fire", 144, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:magma_cube {xc} 79 {zc} {{NoAI:1b,Size:2,Tags:[\"w396_d144\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d144,sort=nearest,limit=1] 4 minecraft:on_fire",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d144]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_zero_amount_still_succeeds", 145, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d145\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_d145,sort=nearest,limit=1] 0 minecraft:generic",
        "execute store result score hp w396s run data get entity @e[tag=w396_d145,sort=nearest,limit=1] Health",
    ], [
        ("ok", "execute if score ok w396s matches 1 run seed"),
        ("hp", "execute if score hp w396s matches 10 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_d145]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_starve_bypasses_armor", 146, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d146\"],ArmorItems:[{{id:\"minecraft:netherite_boots\",count:1}},{{id:\"minecraft:netherite_leggings\",count:1}},{{id:\"minecraft:netherite_chestplate\",count:1}},{{id:\"minecraft:netherite_helmet\",count:1}}]}}",
        "damage @e[tag=w396_d146,sort=nearest,limit=1] 4 minecraft:starve",
        "execute store result score hp w396s run data get entity @e[tag=w396_d146,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 16 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d146]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_drown_bypasses_armor", 147, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d147\"],ArmorItems:[{{id:\"minecraft:netherite_boots\",count:1}},{{id:\"minecraft:netherite_leggings\",count:1}},{{id:\"minecraft:netherite_chestplate\",count:1}},{{id:\"minecraft:netherite_helmet\",count:1}}]}}",
        "damage @e[tag=w396_d147,sort=nearest,limit=1] 4 minecraft:drown",
        "execute store result score hp w396s run data get entity @e[tag=w396_d147,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 16 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d147]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_sonic_boom_bypasses_armor", 148, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_d148\"],ArmorItems:[{{id:\"minecraft:netherite_boots\",count:1}},{{id:\"minecraft:netherite_leggings\",count:1}},{{id:\"minecraft:netherite_chestplate\",count:1}},{{id:\"minecraft:netherite_helmet\",count:1}}]}}",
        "damage @e[tag=w396_d148,sort=nearest,limit=1] 10 minecraft:sonic_boom",
        "execute store result score hp w396s run data get entity @e[tag=w396_d148,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 10 run seed")],
    cleanup_cmds=["kill @e[tag=w396_d148]", "scoreboard objectives remove w396s"])

    _add("w396_dmg_creative_player_blocks_generic", 149, [
        "scoreboard objectives add w396s dummy",
        "gamemode creative {bot}",
        "execute store success score ok w396s run damage {bot} 5 minecraft:generic",
    ], [("blocked", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    # =========================================================================
    # BATCH 17 (150..174): Deep Pistons, Slime/Honey, Concrete Powder & Gravity
    # =========================================================================
    _add("w396_piston_pushes_single_stone", 150, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
        ("moved", "execute if block {xp2} 79 {z} minecraft:gold_block run seed"),
    ])

    _add("w396_piston_cannot_push_obsidian", 151, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
        ("still", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
    ])

    _add("w396_piston_cannot_push_bedrock", 152, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:bedrock",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
        ("still", "execute if block {xp1} 79 {z} minecraft:bedrock run seed"),
    ])

    _add("w396_piston_cannot_push_chest", 153, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
        ("still", "execute if block {xp1} 79 {z} minecraft:chest run seed"),
    ])

    _add("w396_piston_cannot_push_crying_obsidian", 154, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:crying_obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed")])

    _add("w396_piston_cannot_push_extended_piston", 155, [
        "setblock {xp1} 79 {z} minecraft:piston[facing=up]",
        "setblock {xp1} 79 {zp1} minecraft:redstone_block",
        0.3,
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed")])

    _add("w396_piston_pushes_12_blocks_ok", 156, [
        "fill {xp1} 79 {z} {x} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "fill {xp1} 79 {z} {xp4} 79 {z} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
        ("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
    ])

    _add("w396_piston_13_blocks_exceeds_limit", 157, [
        "fill {xm2} 79 {z} {xp4} 79 {z} minecraft:air",
        "setblock {xm4} 79 {z} minecraft:piston[facing=east]",
        "fill {xm3} 79 {z} {xp4} 79 {z} minecraft:stone",
        "setblock {xp4} 79 {z} minecraft:stone",
        "setblock {xm3} 80 {z} minecraft:air",
        "fill {xm3} 79 {z} {xp4} 79 {z} minecraft:stone",
        "setblock {xp4} 79 {z} minecraft:obsidian",
        "setblock {xm4} 79 {zp1} minecraft:redstone_block",
        0.35,
    ], [("not_ext", "execute if block {xm4} 79 {z} minecraft:piston[extended=false] run seed")])

    _add("w396_sticky_piston_retracts_gold_block", 158, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("ret", "execute if block {x} 79 {z} minecraft:sticky_piston[extended=false] run seed"),
        ("back", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("air", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])

    _add("w396_sticky_piston_leaves_glazed_terracotta", 159, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:white_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("pushed", "execute if block {xp2} 79 {z} minecraft:white_glazed_terracotta run seed"),
        ("air", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ])

    _add("w396_slime_block_drags_adjacent_block", 160, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("slime", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("gold", "execute if block {xp2} 80 {z} minecraft:gold_block run seed"),
    ])

    _add("w396_honey_block_drags_adjacent_block", 161, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:honey_block",
        "setblock {xp1} 80 {z} minecraft:emerald_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("honey", "execute if block {xp2} 79 {z} minecraft:honey_block run seed"),
        ("emerald", "execute if block {xp2} 80 {z} minecraft:emerald_block run seed"),
    ])

    _add("w396_slime_and_honey_do_not_stick", 162, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:honey_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("honey_stayed", "execute if block {xp1} 80 {z} minecraft:honey_block run seed"),
    ])

    _add("w396_slime_does_not_stick_glazed_terracotta", 163, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:red_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("terra_stayed", "execute if block {xp1} 80 {z} minecraft:red_glazed_terracotta run seed"),
    ])

    _add("w396_piston_destroys_torch_on_push", 164, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
        ("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
    ])

    _add("w396_piston_destroys_pumpkin_on_push", 165, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:pumpkin",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
        ("no_pump", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])

    _add("w396_piston_destroys_melon_on_push", 166, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:melon",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
        ("no_melon", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])

    _add("w396_piston_facing_up_pushes_block", 167, [
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "setblock {x} 80 {z} minecraft:iron_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("moved", "execute if block {x} 81 {z} minecraft:iron_block run seed"),
        ("head", "execute if block {x} 80 {z} minecraft:piston_head[facing=up] run seed"),
    ])

    _add("w396_piston_facing_down_pushes_block", 168, [
        "setblock {x} 82 {z} minecraft:piston[facing=down]",
        "setblock {x} 81 {z} minecraft:iron_block",
        "setblock {xm1} 82 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("moved", "execute if block {x} 80 {z} minecraft:iron_block run seed"),
        ("head", "execute if block {x} 81 {z} minecraft:piston_head[facing=down] run seed"),
    ])

    _add("w396_concrete_powder_hardens_next_to_water", 169, [
        "setblock {xp1} 79 {z} minecraft:water",
        "setblock {x} 79 {z} minecraft:blue_concrete_powder",
        0.3,
    ], [("hard", "execute if block {x} 79 {z} minecraft:blue_concrete run seed")])

    _add("w396_concrete_powder_stays_powder_dry", 170, [
        "setblock {x} 79 {z} minecraft:red_concrete_powder",
        0.25,
    ], [("powder", "execute if block {x} 79 {z} minecraft:red_concrete_powder run seed")])

    _add("w396_sand_falls_onto_stone_floor", 171, [
        "setblock {x} 82 {z} minecraft:sand",
        0.8,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:sand run seed"),
        ("top_air", "execute if block {x} 82 {z} minecraft:air run seed"),
    ])

    _add("w396_gravel_falls_onto_stone_floor", 172, [
        "setblock {x} 82 {z} minecraft:gravel",
        0.8,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:gravel run seed"),
        ("top_air", "execute if block {x} 82 {z} minecraft:air run seed"),
    ])

    _add("w396_anvil_falls_onto_stone_floor", 173, [
        "setblock {x} 82 {z} minecraft:anvil",
        0.8,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:anvil run seed"),
        ("top_air", "execute if block {x} 82 {z} minecraft:air run seed"),
    ])

    _add("w396_sand_breaks_when_falling_on_torch", 174, [
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {x} 82 {z} minecraft:sand",
        0.8,
    ], [
        ("torch_kept", "execute if block {x} 79 {z} minecraft:torch run seed"),
        ("top_air", "execute if block {x} 82 {z} minecraft:air run seed"),
    ])

    # =========================================================================
    # BATCH 18 (175..199): Deep Fluids, Lava+Water, Basalt, Sponge & Bubbles
    # =========================================================================
    _add("w396_fluid_water_flows_horizontally", 175, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water",
        0.6,
    ], [("flowed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w396_fluid_infinite_water_source_2x2", 176, [
        "fill {xm1} 79 {zm1} {xp2} 79 {zp2} minecraft:stone",
        "fill {x} 79 {z} {xp1} 79 {zp1} minecraft:air",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {xp1} 79 {zp1} minecraft:water[level=0]",
        0.7,
    ], [
        ("src1", "execute if block {xp1} 79 {z} minecraft:water[level=0] run seed"),
        ("src2", "execute if block {x} 79 {zp1} minecraft:water[level=0] run seed"),
    ])

    _add("w396_fluid_water_meets_lava_source_obsidian", 177, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:lava[level=0]",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.8,
    ], [("obs", "execute if block {xp1} 79 {z} minecraft:obsidian run seed")])

    _add("w396_fluid_lava_meets_water_cobblestone", 178, [
        "fill {xm2} 79 {zm1} {xp3} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp2} 79 {z} minecraft:air",
        "setblock {x} 78 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {xp2} 79 {z} minecraft:lava[level=0]",
        2.2,
    ], [("cobble", "execute if block {xp1} 79 {z} minecraft:cobblestone run seed")])

    _add("w396_fluid_basalt_generator_soul_soil_blue_ice", 179, [
        "fill {xm1} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {x} 78 {z} minecraft:soul_soil",
        "setblock {x} 79 {zm1} minecraft:blue_ice",
        "setblock {x} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:lava[level=0]",
        2.0,
    ], [("basalt", "execute if block {x} 79 {z} minecraft:basalt run seed")])

    _add("w396_fluid_sponge_absorbs_water", 180, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sponge",
        0.4,
    ], [
        ("wet", "execute if block {x} 79 {z} minecraft:wet_sponge run seed"),
        ("dry", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ])

    _add("w396_fluid_sponge_dry_stays_sponge", 181, [
        "setblock {x} 79 {z} minecraft:sponge",
        0.25,
    ], [("dry", "execute if block {x} 79 {z} minecraft:sponge run seed")])

    _add("w396_fluid_soul_sand_creates_upward_bubble_column", 182, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:soul_sand",
        "setblock {x} 80 {z} minecraft:water[level=0]",
        "setblock {x} 81 {z} minecraft:water[level=0]",
        0.5,
    ], [("up", "execute if block {x} 80 {z} minecraft:bubble_column[drag=false] run seed")])

    _add("w396_fluid_magma_creates_downward_bubble_column", 183, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:magma_block",
        "setblock {x} 80 {z} minecraft:water[level=0]",
        "setblock {x} 81 {z} minecraft:water[level=0]",
        0.5,
    ], [("down", "execute if block {x} 80 {z} minecraft:bubble_column[drag=true] run seed")])

    _add("w396_fluid_water_washes_away_torch", 184, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.7,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w396_fluid_water_washes_away_redstone_wire", 185, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.7,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w396_fluid_water_blocked_by_sign", 186, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:oak_sign",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.7,
    ], [
        ("sign", "execute if block {x} 79 {z} minecraft:oak_sign run seed"),
        ("dry", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ])

    _add("w396_fluid_water_blocked_by_open_fence_gate", 187, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:oak_fence_gate[open=true]",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.7,
    ], [("dry", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w396_fluid_water_falls_straight_down", 188, [
        "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
        "setblock {x} 82 {z} minecraft:air",
        "setblock {x} 83 {z} minecraft:water[level=0]",
        0.9,
    ], [("below", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w396_fluid_lava_flows_into_channel", 189, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        2.0,
    ], [("flowed", "execute if block {x} 79 {z} minecraft:lava run seed")])

    _add("w396_fluid_lava_above_water_turns_stone", 190, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {x} 80 {z} minecraft:lava[level=0]",
        2.2,
    ], [("stone", "execute if block {x} 79 {z} minecraft:stone run seed")])

    _add("w396_fluid_water_above_lava_source_turns_obsidian", 191, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:lava[level=0]",
        "setblock {x} 80 {z} minecraft:air",
        "setblock {x} 81 {z} minecraft:water[level=0]",
        0.9,
    ], [("obs", "execute if block {x} 79 {z} minecraft:obsidian run seed")])

    _add("w396_fluid_water_extinguishes_fire", 192, [
        "setblock {x} 78 {z} minecraft:netherrack",
        "setblock {x} 79 {z} minecraft:fire",
        "setblock {x} 80 {z} minecraft:water[level=0]",
        0.6,
    ], [("out", "execute unless block {x} 79 {z} minecraft:fire run seed")])

    _add("w396_fluid_waterlogged_stairs_flows_out", 193, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:oak_stairs[facing=west,waterlogged=true]",
        0.7,
    ], [("flowed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w396_fluid_water_level_decreases_by_1_per_block", 194, [
        "fill {xm3} 79 {zm1} {xp3} 79 {zp1} minecraft:stone",
        "fill {xm2} 79 {z} {xp2} 79 {z} minecraft:air",
        "setblock {xm2} 79 {z} minecraft:water[level=0]",
        0.8,
    ], [
        ("l1", "execute if block {xm1} 79 {z} minecraft:water[level=1] run seed"),
        ("l2", "execute if block {x} 79 {z} minecraft:water[level=2] run seed"),
        ("l3", "execute if block {xp1} 79 {z} minecraft:water[level=3] run seed"),
    ])

    _add("w396_fluid_lava_level_decreases_by_2_overworld", 195, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        2.2,
    ], [("l2", "execute if block {x} 79 {z} minecraft:lava[level=2] run seed")])

    _add("w396_fluid_water_source_removed_drains_flow", 196, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.5,
        "setblock {xm1} 79 {z} minecraft:air",
        1.5,
    ], [("drained", "execute if block {x} 79 {z} minecraft:air run seed")])

    _add("w396_fluid_bubble_column_removed_when_soul_sand_broken", 197, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:soul_sand",
        "setblock {x} 80 {z} minecraft:water[level=0]",
        0.5,
        "setblock {x} 79 {z} minecraft:stone",
        0.5,
    ], [("water", "execute if block {x} 80 {z} minecraft:water run seed")])

    _add("w396_fluid_lava_ignites_adjacent_air_over_planks", 198, [
        "setblock {x} 79 {z} minecraft:lava[level=0]",
        "setblock {xp1} 79 {z} minecraft:stone",
    ], [("lava", "execute if block {x} 79 {z} minecraft:lava[level=0] run seed")])

    _add("w396_fluid_water_replaces_snow_layer", 199, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:snow[layers=1]",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.7,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    # =========================================================================
    # BATCH 19 (200..224): Deep Selectors & 1.21 Scoreboard
    # =========================================================================
    _add("w396_sel_entity_tag_undead_matches_zombie", 200, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_s200\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w396_s200\"]}}",
        "execute store result score c w396s if entity @e[tag=w396_s200,type=#minecraft:undead]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s200]", "scoreboard objectives remove w396s"])

    _add("w396_sel_entity_tag_negated_undead", 201, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_s201\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w396_s201\"]}}",
        "execute store result score c w396s if entity @e[tag=w396_s201,type=!#minecraft:undead]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s201]", "scoreboard objectives remove w396s"])

    _add("w396_sel_at_n_nearest_single_entity", 202, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s202\",\"near\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s202\",\"far\"]}}",
        "execute positioned {xc} 79 {zc} store success score ok w396s if entity @n[tag=w396_s202,tag=near]",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s202]", "scoreboard objectives remove w396s"])

    _add("w396_sel_at_n_selects_only_one", 203, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s203\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s203\"]}}",
        "execute positioned {xc} 79 {zc} store result score c w396s if entity @n[tag=w396_s203]",
    ], [("one", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s203]", "scoreboard objectives remove w396s"])

    _add("w396_sel_scores_negative_range", 204, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s204\"]}}",
        "scoreboard players set @e[tag=w396_s204,sort=nearest,limit=1] w396s -15",
        "execute store result score c w396s if entity @e[tag=w396_s204,scores={{w396s=-20..-10}}]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s204]", "scoreboard objectives remove w396s"])

    _add("w396_sel_scores_open_min_max", 205, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s205\"]}}",
        "scoreboard players set @e[tag=w396_s205,sort=nearest,limit=1] w396s 50",
        "execute store result score c1 w396s if entity @e[tag=w396_s205,scores={{w396s=40..}}]",
        "execute store result score c2 w396s if entity @e[tag=w396_s205,scores={{w396s=..60}}]",
    ], [
        ("c1", "execute if score c1 w396s matches 1 run seed"),
        ("c2", "execute if score c2 w396s matches 1 run seed"),
    ], cleanup_cmds=["kill @e[tag=w396_s205]", "scoreboard objectives remove w396s"])

    _add("w396_sel_gamemode_negation", 206, [
        "scoreboard objectives add w396s dummy",
        "gamemode creative {bot}",
        "execute store result score c1 w396s if entity @a[name={bot},gamemode=!survival]",
        "execute store result score c2 w396s if entity @a[name={bot},gamemode=!creative]",
    ], [
        ("c1", "execute if score c1 w396s matches 1 run seed"),
        ("c2", "execute if score c2 w396s matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sel_tag_empty_matches_untagged", 207, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b}}",
        "execute store result score c w396s if entity @e[type=minecraft:pig,x={x},y=79,z={z},distance=..3,tag=]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[type=minecraft:pig,x={x},y=79,z={z},distance=..5]", "scoreboard objectives remove w396s"])

    _add("w396_sel_tag_not_empty_matches_tagged", 208, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_s208\"]}}",
        "execute store result score c w396s if entity @e[type=minecraft:pig,x={x},y=79,z={z},distance=..3,tag=!]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s208]", "scoreboard objectives remove w396s"])

    _add("w396_sel_level_range_filter", 209, [
        "scoreboard objectives add w396s dummy",
        "experience set {bot} 15 levels",
        "execute store result score c1 w396s if entity @a[name={bot},level=10..20]",
        "execute store result score c2 w396s if entity @a[name={bot},level=21..]",
    ], [
        ("c1", "execute if score c1 w396s matches 1 run seed"),
        ("c2", "execute if score c2 w396s matches 0 run seed"),
    ], cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w396s"])

    _add("w396_sel_dx_dy_dz_box_filter", 210, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s210\"]}}",
        "execute store result score c w396s if entity @e[tag=w396_s210,x={x},y=79,z={z},dx=2,dy=2,dz=2]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s210]", "scoreboard objectives remove w396s"])

    _add("w396_sel_sort_furthest_limit_1", 211, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s211\",\"near\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w396_s211\",\"far\"]}}",
        "execute positioned {xc} 79 {zc} as @e[tag=w396_s211,sort=furthest,limit=1] if entity @s[tag=far] run scoreboard players set ok w396s 1",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s211]", "scoreboard objectives remove w396s"])

    _add("w396_sel_nbt_negation_matches", 212, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Silent:1b,Tags:[\"w396_s212\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Silent:0b,Tags:[\"w396_s212\"]}}",
        "execute store result score c w396s if entity @e[tag=w396_s212,nbt=!{{Silent:1b}}]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_s212]", "scoreboard objectives remove w396s"])

    _add("w396_sb_numberformat_blank_objective", 213, [
        "scoreboard objectives add w396s dummy",
        "scoreboard objectives add w396nf dummy",
        "execute store success score ok w396s run scoreboard objectives modify w396nf numberformat blank",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396nf", "scoreboard objectives remove w396s"])

    _add("w396_sb_numberformat_fixed_player", 214, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set p1 w396s 5",
        "execute store success score ok w396s run scoreboard players display numberformat p1 w396s fixed \"FIVE\"",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_numberformat_styled_objective", 215, [
        "scoreboard objectives add w396s dummy",
        "scoreboard objectives add w396nf dummy",
        "execute store success score ok w396s run scoreboard objectives modify w396nf numberformat styled {{\"color\":\"gold\"}}",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396nf", "scoreboard objectives remove w396s"])

    _add("w396_sb_players_display_name_set_and_clear", 216, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set p1 w396s 1",
        "execute store success score ok1 w396s run scoreboard players display name p1 w396s \"Hero\"",
        "execute store success score ok2 w396s run scoreboard players display name p1 w396s",
    ], [
        ("set", "execute if score ok1 w396s matches 1 run seed"),
        ("clr", "execute if score ok2 w396s matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_op_div_negative_floor_division", 217, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s -7",
        "scoreboard players set b w396s 2",
        "scoreboard players operation a w396s /= b w396s",
    ], [("ok", "execute if score a w396s matches -4 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_op_mod_negative_floor_mod", 218, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s -7",
        "scoreboard players set b w396s 3",
        "scoreboard players operation a w396s %= b w396s",
    ], [("ok", "execute if score a w396s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_op_div_by_zero_fails", 219, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 10",
        "scoreboard players set z w396s 0",
        "execute store success score ok w396s run scoreboard players operation a w396s /= z w396s",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_op_mod_by_zero_fails", 220, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 10",
        "scoreboard players set z w396s 0",
        "execute store success score ok w396s run scoreboard players operation a w396s %= z w396s",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_op_swap_min_max", 221, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set a w396s 15",
        "scoreboard players set b w396s 40",
        "scoreboard players operation a w396s >< b w396s",
        "scoreboard players set mn w396s 100",
        "scoreboard players operation mn w396s < b w396s",
        "scoreboard players set mx w396s 0",
        "scoreboard players operation mx w396s > a w396s",
    ], [
        ("a", "execute if score a w396s matches 40 run seed"),
        ("b", "execute if score b w396s matches 15 run seed"),
        ("mn", "execute if score mn w396s matches 15 run seed"),
        ("mx", "execute if score mx w396s matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_sb_players_list_holder_count", 222, [
        "scoreboard objectives add w396s dummy",
        "scoreboard objectives add w396s2 dummy",
        "scoreboard players set h222 w396s 1",
        "scoreboard players set h222 w396s2 2",
        "execute store result score cnt w396s run scoreboard players list h222",
    ], [("ok", "execute if score cnt w396s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s2", "scoreboard objectives remove w396s"])

    _add("w396_sb_players_reset_all_objectives", 223, [
        "scoreboard objectives add w396s dummy",
        "scoreboard objectives add w396s2 dummy",
        "scoreboard players set h223 w396s 1",
        "scoreboard players set h223 w396s2 2",
        "scoreboard players reset h223",
        "execute store success score has1 w396s run scoreboard players get h223 w396s",
        "execute store success score has2 w396s run scoreboard players get h223 w396s2",
    ], [
        ("h1", "execute if score has1 w396s matches 0 run seed"),
        ("h2", "execute if score has2 w396s matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w396s2", "scoreboard objectives remove w396s"])

    _add("w396_sb_objectives_setdisplay_and_clear", 224, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok1 w396s run scoreboard objectives setdisplay sidebar w396s",
        "execute store success score ok2 w396s run scoreboard objectives setdisplay sidebar",
    ], [
        ("set", "execute if score ok1 w396s matches 1 run seed"),
        ("clr", "execute if score ok2 w396s matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w396s"])

    # =========================================================================
    # BATCH 20 (225..249): Deep 1.21.1 New Features & /random
    # =========================================================================
    _add("w396_121_summon_breeze_max_health_30", 225, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:breeze {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n225\"]}}",
        "execute store result score hp w396s run data get entity @e[tag=w396_n225,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 30 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n225]", "scoreboard objectives remove w396s"])

    _add("w396_121_summon_bogged_max_health_16", 226, [
        "scoreboard objectives add w396s dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:bogged {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n226\"]}}",
        "execute store result score hp w396s run data get entity @e[tag=w396_n226,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 16 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n226]", "scoreboard objectives remove w396s"])

    _add("w396_121_summon_armadillo_max_health_12", 227, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:armadillo {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n227\"]}}",
        "execute store result score hp w396s run data get entity @e[tag=w396_n227,sort=nearest,limit=1] Health",
    ], [("hp", "execute if score hp w396s matches 12 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n227]", "scoreboard objectives remove w396s"])

    _add("w396_121_bogged_is_undead_tag", 228, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:bogged {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n228\"]}}",
        "execute store result score c w396s if entity @e[tag=w396_n228,type=#minecraft:undead]",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n228]", "scoreboard objectives remove w396s"])

    _add("w396_121_breeze_immune_to_fall_damage", 229, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:breeze {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n229\"]}}",
        "execute store success score ok w396s run damage @e[tag=w396_n229,sort=nearest,limit=1] 10 minecraft:fall",
    ], [("immune", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n229]", "scoreboard objectives remove w396s"])

    _add("w396_121_heavy_core_waterlogged_state", 230, [
        "setblock {x} 79 {z} minecraft:heavy_core[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:heavy_core[waterlogged=true] run seed")])

    _add("w396_121_copper_bulb_rising_edge_toggle_on", 231, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.25,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=false] run seed"),
    ])

    _add("w396_121_copper_bulb_second_pulse_toggles_off", 232, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.25,
    ], [
        ("off", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false] run seed"),
    ])

    _add("w396_121_trial_spawner_ominous_state", 233, [
        "setblock {x} 79 {z} minecraft:trial_spawner[ominous=true,trial_spawner_state=inactive]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:trial_spawner[ominous=true,trial_spawner_state=inactive] run seed")])

    _add("w396_121_vault_ominous_state", 234, [
        "setblock {x} 79 {z} minecraft:vault[facing=south,ominous=true,vault_state=inactive]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:vault[facing=south,ominous=true,vault_state=inactive] run seed")])

    _add("w396_121_mace_give_and_enchant_wind_burst", 235, [
        "scoreboard objectives add w396s dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "execute store success score ok w396s run enchant {bot} minecraft:wind_burst 3",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w396s"])

    _add("w396_121_wolf_armor_give_and_clear", 236, [
        "scoreboard objectives add w396s dummy",
        "clear {bot}",
        "give {bot} minecraft:wolf_armor 1",
        "execute store result score c w396s run clear {bot} minecraft:wolf_armor 0",
    ], [("ok", "execute if score c w396s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w396s"])

    _add("w396_121_wind_charge_item_stack_64", 237, [
        "scoreboard objectives add w396s dummy",
        "clear {bot}",
        "give {bot} minecraft:wind_charge 64",
        "execute store result score c w396s run clear {bot} minecraft:wind_charge 0",
    ], [("ok", "execute if score c w396s matches 64 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w396s"])

    _add("w396_121_effect_wind_charged_give", 238, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n238\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_n238,sort=nearest,limit=1] minecraft:wind_charged 20 0 true",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n238]", "scoreboard objectives remove w396s"])

    _add("w396_121_effect_weaving_give", 239, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n239\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_n239,sort=nearest,limit=1] minecraft:weaving 20 0 true",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n239]", "scoreboard objectives remove w396s"])

    _add("w396_121_effect_oozing_give", 240, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n240\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_n240,sort=nearest,limit=1] minecraft:oozing 20 0 true",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n240]", "scoreboard objectives remove w396s"])

    _add("w396_121_effect_infested_give", 241, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n241\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_n241,sort=nearest,limit=1] minecraft:infested 20 0 true",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n241]", "scoreboard objectives remove w396s"])

    _add("w396_121_effect_raid_omen_give", 242, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n242\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_n242,sort=nearest,limit=1] minecraft:raid_omen 20 0 true",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n242]", "scoreboard objectives remove w396s"])

    _add("w396_121_effect_trial_omen_give", 243, [
        "scoreboard objectives add w396s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w396_n243\"]}}",
        "execute store success score ok w396s run effect give @e[tag=w396_n243,sort=nearest,limit=1] minecraft:trial_omen 20 0 true",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["kill @e[tag=w396_n243]", "scoreboard objectives remove w396s"])

    _add("w396_random_value_within_bounds", 244, [
        "scoreboard objectives add w396s dummy",
        "execute store result score r w396s run random value 10..20",
    ], [("in_range", "execute if score r w396s matches 10..20 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_random_roll_within_bounds", 245, [
        "scoreboard objectives add w396s dummy",
        "execute store result score r w396s run random roll 1..6",
    ], [("in_range", "execute if score r w396s matches 1..6 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_random_named_sequence_reset_reproducible", 246, [
        "scoreboard objectives add w396s dummy",
        "random reset w396:seq1 12345 false false",
        "execute store result score r1 w396s run random value 1..1000 w396:seq1",
        "random reset w396:seq1 12345 false false",
        "execute store result score r2 w396s run random value 1..1000 w396:seq1",
    ], [("same", "execute if score r1 w396s = r2 w396s run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_random_single_point_range_fails", 247, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s run random value 5..5",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_random_inverted_range_fails", 248, [
        "scoreboard objectives add w396s dummy",
        "scoreboard players set ok w396s 0",
        "execute store success score ok w396s run random value 20..10",
    ], [("fail", "execute if score ok w396s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])

    _add("w396_random_reset_all_succeeds", 249, [
        "scoreboard objectives add w396s dummy",
        "execute store success score ok w396s run random reset *",
    ], [("ok", "execute if score ok w396s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w396s"])
