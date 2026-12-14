"""Waves 179-209: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios.

Covers:
  Batch  1 (  0.. 24): Block state properties & 1.21.1 blocks (crafter, copper bulb, vault, trial spawner, etc.)
  Batch  2 ( 25.. 49): 1.21.1 item data components (give / item replace / clear / data get)
  Batch  3 ( 50.. 74): Deep /execute modifiers (dimensions, anchored, facing entity, blocks all/masked, on *)
  Batch  4 ( 75.. 99): Deep /data list/string/compound/block/entity edge cases
  Batch  5 (100..124): /scoreboard arithmetic (floor div, mod, swap, min/max, trigger, criteria, display)
  Batch  6 (125..149): /team options, colors, visibility, collision, errors & selectors
  Batch  7 (150..174): /attribute all 1.21.1 generic & player attributes + modifier stacking
  Batch  8 (175..199): /damage all Vanilla 1.21.1 damage types & resistance/enchantment mitigations
  Batch  9 (200..224): /effect all 1.21.1 effects (wind_charged, weaving, oozing, infested, infinite, etc.)
  Batch 10 (225..249): /bossbar, /xp, /tag, /item, /clear dry-run/partial, /enchant edge cases
"""
from __future__ import annotations

import time


def register_waves_179_209(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 179-209 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 25860 + 20 * idx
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
    # BATCH 1 (0..24): Block State Properties & 1.21.1 Blocks
    # =========================================================================
    _bs_tests = [
        (0,  "w179_bs_stairs_top_waterlogged",   "minecraft:oak_stairs[facing=north,half=top,shape=straight,waterlogged=true]"),
        (1,  "w179_bs_slab_double",              "minecraft:stone_slab[type=double,waterlogged=false]"),
        (2,  "w179_bs_trapdoor_open_top",        "minecraft:oak_trapdoor[facing=east,half=top,open=true]"),
        (3,  "w179_bs_door_upper_right_open",    "minecraft:iron_door[facing=south,half=upper,hinge=right,open=true]"),
        (4,  "w179_bs_fence_gate_in_wall",       "minecraft:oak_fence_gate[facing=west,in_wall=true,open=true]"),
        (5,  "w179_bs_log_axis_x",               "minecraft:oak_log[axis=x]"),
        (6,  "w179_bs_glazed_terracotta_facing", "minecraft:magenta_glazed_terracotta[facing=east]"),
        (7,  "w179_bs_barrel_facing_up_open",    "minecraft:barrel[facing=up,open=true]"),
        (8,  "w179_bs_campfire_unlit_signal",    "minecraft:campfire[lit=false,signal_fire=true]"),
        (9,  "w179_bs_respawn_anchor_charges_4", "minecraft:respawn_anchor[charges=4]"),
        (10, "w179_bs_end_portal_frame_eye",     "minecraft:end_portal_frame[eye=true,facing=north]"),
        (11, "w179_bs_beehive_honey_level_5",    "minecraft:beehive[facing=south,honey_level=5]"),
        (12, "w179_bs_composter_level_8",        "minecraft:composter[level=8]"),
        (13, "w179_bs_water_cauldron_level_3",   "minecraft:water_cauldron[level=3]"),
        (14, "w179_bs_powder_snow_cauldron_2",   "minecraft:powder_snow_cauldron[level=2]"),
        (15, "w179_bs_sculk_shrieker_summon",    "minecraft:sculk_shrieker[can_summon=true,shrieking=false]"),
        (16, "w179_bs_trial_spawner_ominous",    "minecraft:trial_spawner[ominous=true,trial_spawner_state=inactive]"),
        (17, "w179_bs_vault_ominous_active",     "minecraft:vault[facing=north,ominous=true,vault_state=inactive]"),
        (18, "w179_bs_crafter_orientation",      "minecraft:crafter[crafting=false,orientation=up_north,triggered=false]"),
        (19, "w179_bs_copper_bulb_lit",          "minecraft:copper_bulb[lit=true,powered=false]"),
        (20, "w179_bs_oxidized_copper_bulb",     "minecraft:oxidized_copper_bulb[lit=true,powered=false]"),
        (21, "w179_bs_chorus_flower_age_5",      "minecraft:chorus_flower[age=5]"),
        (22, "w179_bs_candle_4_lit",             "minecraft:red_candle[candles=4,lit=true]"),
        (23, "w179_bs_snow_layers_6",            "minecraft:snow[layers=6]"),
        (24, "w179_bs_heavy_core_waterlogged",   "minecraft:heavy_core[waterlogged=true]"),
    ]
    _bs_prereq = {
        "w179_bs_fence_gate_in_wall": ["setblock {x} 79 {zm1} minecraft:cobblestone_wall"],
        "w179_bs_campfire_unlit_signal": ["setblock {x} 78 {z} minecraft:hay_block"],
        "w179_bs_chorus_flower_age_5": ["setblock {x} 78 {z} minecraft:end_stone"],
    }
    for _idx, _name, _state in _bs_tests:
        _add(_name, _idx, [
            *_bs_prereq.get(_name, ()),
            f"setblock {{x}} 79 {{z}} {_state}",
        ], [
            ("ok", f"execute if block {{x}} 79 {{z}} {_state} run seed"),
        ])

    # =========================================================================
    # BATCH 2 (25..49): 1.21.1 Item Data Components
    # =========================================================================
    _comp_tests = [
        (25, "w179_comp_custom_name",        'minecraft:diamond_sword[minecraft:custom_name=\'"Excalibur"\']', "minecraft:diamond_sword"),
        (26, "w179_comp_item_name",          'minecraft:stick[minecraft:item_name=\'"Wand"\']', "minecraft:stick"),
        (27, "w179_comp_lore",               'minecraft:paper[minecraft:lore=[\'"Line 1"\',\'"Line 2"\']]', "minecraft:paper"),
        (28, "w179_comp_unbreakable",        'minecraft:iron_pickaxe[minecraft:unbreakable={{}}]', "minecraft:iron_pickaxe"),
        (29, "w179_comp_damage",             'minecraft:iron_sword[minecraft:damage=42]', "minecraft:iron_sword"),
        (30, "w179_comp_max_damage",         'minecraft:golden_sword[minecraft:max_damage=500]', "minecraft:golden_sword"),
        (31, "w179_comp_max_stack_size",     'minecraft:ender_pearl[minecraft:max_stack_size=64]', "minecraft:ender_pearl"),
        (32, "w179_comp_rarity_epic",        'minecraft:stone[minecraft:rarity="epic"]', "minecraft:stone"),
        (33, "w179_comp_glint_override",     'minecraft:apple[minecraft:enchantment_glint_override=true]', "minecraft:apple"),
        (34, "w179_comp_fire_resistant",     'minecraft:oak_planks[minecraft:fire_resistant={{}}]', "minecraft:oak_planks"),
        (35, "w179_comp_hide_tooltip",       'minecraft:dirt[minecraft:hide_tooltip={{}}]', "minecraft:dirt"),
        (36, "w179_comp_food",               'minecraft:stick[minecraft:food={{nutrition:6,saturation:4.0f}}]', "minecraft:stick"),
        (37, "w179_comp_custom_model_data",  'minecraft:carrot_on_a_stick[minecraft:custom_model_data=12345]', "minecraft:carrot_on_a_stick"),
        (38, "w179_comp_dyed_color",         'minecraft:leather_helmet[minecraft:dyed_color={{rgb:16711680}}]', "minecraft:leather_helmet"),
        (39, "w179_comp_stored_enchants",    'minecraft:enchanted_book[minecraft:stored_enchantments={{levels:{{"minecraft:mending":1}}}}]', "minecraft:enchanted_book"),
        (40, "w179_comp_potion_contents",    'minecraft:potion[minecraft:potion_contents={{potion:"minecraft:swiftness"}}]', "minecraft:potion"),
        (41, "w179_comp_custom_data_nested", 'minecraft:emerald[minecraft:custom_data={{tier:3,tag:"vip"}}]', "minecraft:emerald"),
        (42, "w179_comp_attribute_modifiers",'minecraft:iron_helmet[minecraft:attribute_modifiers=[{{type:"minecraft:generic.armor",id:"w179:helm",amount:5.0,operation:"add_value",slot:"head"}}]]', "minecraft:iron_helmet"),
        (43, "w179_comp_enchantments",       'minecraft:mace[minecraft:enchantments={{levels:{{"minecraft:density":5}}}}]', "minecraft:mace"),
        (44, "w179_comp_can_place_on",       'minecraft:stone[minecraft:can_place_on={{blocks:"minecraft:dirt"}}]', "minecraft:stone"),
        (45, "w179_comp_can_break",          'minecraft:diamond_pickaxe[minecraft:can_break={{blocks:"minecraft:obsidian"}}]', "minecraft:diamond_pickaxe"),
        (46, "w179_comp_repair_cost",        'minecraft:diamond_sword[minecraft:repair_cost=7]', "minecraft:diamond_sword"),
        (47, "w179_comp_ominous_bottle_amp", 'minecraft:ominous_bottle[minecraft:ominous_bottle_amplifier=4]', "minecraft:ominous_bottle"),
        (48, "w179_comp_instrument_goat",    'minecraft:goat_horn[minecraft:instrument="minecraft:ponder_goat_horn"]', "minecraft:goat_horn"),
        (49, "w179_comp_lock_on_shulker",    'minecraft:shulker_box[minecraft:lock="secret"]', "minecraft:shulker_box"),
    ]
    for _idx, _name, _item_spec, _base_id in _comp_tests:
        _add(_name, _idx, [
            "clear {bot}",
            f"item replace entity {{bot}} hotbar.0 with {_item_spec} 1",
        ], [
            ("has", f"execute if data entity {{bot}} Inventory[{{{{Slot:0b,id:\"{_base_id}\"}}}}] run seed"),
        ], cleanup_cmds=["clear {bot}"])

    # =========================================================================
    # BATCH 3 (50..74): Deep /execute Modifiers & Edge Cases
    # =========================================================================
    _add("w179_exec_in_the_nether", 50, [
        "scoreboard objectives add w179_d0 dummy",
        "execute in minecraft:the_nether if dimension minecraft:the_nether run scoreboard players set #ok w179_d0 1",
    ], [
        ("ok", "execute if score #ok w179_d0 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d0"])
    _add("w179_exec_in_the_end", 51, [
        "scoreboard objectives add w179_d1 dummy",
        "execute in minecraft:the_end if dimension minecraft:the_end run scoreboard players set #ok w179_d1 1",
    ], [
        ("ok", "execute if score #ok w179_d1 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d1"])
    _add("w179_exec_in_overworld_unless", 52, [
        "scoreboard objectives add w179_d2 dummy",
        "execute in minecraft:overworld unless dimension minecraft:the_nether run scoreboard players set #ok w179_d2 1",
    ], [
        ("ok", "execute if score #ok w179_d2 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d2"])
    _add("w179_exec_anchored_eyes_vs_feet", 53, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w179_ae]}}",
        "execute as @e[tag=w179_ae,limit=1] at @s anchored eyes run setblock ^ ^ ^1 minecraft:gold_block",
    ], [
        ("eye_y80", "execute if block {x} 80 {zp1} minecraft:gold_block run seed"),
    ])
    _add("w179_exec_facing_entity", 54, [
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[w179_fe]}}",
        "execute positioned {xc} 79 {zc} facing entity @e[tag=w179_fe,limit=1] feet run setblock ^ ^ ^1 minecraft:emerald_block",
    ], [
        ("east", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
    ])
    _add("w179_exec_if_blocks_all_match", 55, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 80 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xp1} 80 {z} minecraft:air",
    ], [
        ("match", "execute if blocks {xm1} 79 {z} {xm1} 80 {z} {xp1} 79 {z} all run seed"),
    ])
    _add("w179_exec_if_blocks_all_mismatch_air", 56, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 80 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xp1} 80 {z} minecraft:stone",
    ], [
        ("mismatch", "execute unless blocks {xm1} 79 {z} {xm1} 80 {z} {xp1} 79 {z} all run seed"),
    ])
    _add("w179_exec_if_blocks_masked_ignores_src_air", 57, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 80 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xp1} 80 {z} minecraft:stone",
    ], [
        ("masked_ok", "execute if blocks {xm1} 79 {z} {xm1} 80 {z} {xp1} 79 {z} masked run seed"),
    ])
    _add("w179_exec_store_success_pass_vs_fail", 58, [
        "scoreboard objectives add w179_sf dummy",
        "execute store success score #p w179_sf run setblock {x} 79 {z} minecraft:diamond_block",
        "execute store success score #f w179_sf run setblock {x} 79 {z} minecraft:diamond_block",
    ], [
        ("pass1", "execute if score #p w179_sf matches 1 run seed"),
        ("fail0", "execute if score #f w179_sf matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_sf"])
    _add("w179_exec_store_result_bossbar_scale", 59, [
        "bossbar add w179:b59 \"B59\"",
        "bossbar set w179:b59 max 100",
        "scoreboard objectives add w179_b59 dummy",
        "scoreboard players set #x w179_b59 37",
        "execute store result bossbar w179:b59 value run scoreboard players get #x w179_b59",
        "execute store result score #got w179_b59 run bossbar get w179:b59 value",
    ], [
        ("eq37", "execute if score #got w179_b59 matches 37 run seed"),
    ], cleanup_cmds=["bossbar remove w179:b59", "scoreboard objectives remove w179_b59"])
    _add("w179_exec_on_controller_rider", 60, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_veh],Passengers:[{{id:\"minecraft:skeleton\",NoAI:1b,Tags:[w179_rid]}}]}}",
        "setblock {x} 82 {z} minecraft:stone",
        "execute as @e[tag=w179_veh,limit=1] on passengers run tag @s add w179_got_p",
    ], [
        ("ok", "execute if entity @e[tag=w179_rid,tag=w179_got_p] run seed"),
    ])
    _add("w179_exec_on_vehicle_nested", 61, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_v1],Passengers:[{{id:\"minecraft:cow\",NoAI:1b,Tags:[w179_v2]}}]}}",
        "execute as @e[tag=w179_v2,limit=1] on vehicle run tag @s add w179_got_v",
    ], [
        ("ok", "execute if entity @e[tag=w179_v1,tag=w179_got_v] run seed"),
    ])
    _add("w179_exec_as_at_self_chain", 62, [
        "summon minecraft:pig {xp2c} 79 {zc} {{NoAI:1b,Tags:[w179_sa]}}",
        "execute as @e[tag=w179_sa,limit=1] at @s run setblock ~ ~1 ~ minecraft:iron_block",
    ], [
        ("placed", "execute if block {xp2} 80 {z} minecraft:iron_block run seed"),
    ])
    _add("w179_exec_rotated_as_entity", 63, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[90.0f,0.0f],Tags:[w179_ra]}}",
        "execute positioned {xc} 79 {zc} rotated as @e[tag=w179_ra,limit=1] run setblock ^ ^ ^1 minecraft:lapis_block",
    ], [
        ("west", "execute if block {xm1} 79 {z} minecraft:lapis_block run seed"),
    ])
    _add("w179_exec_positioned_rel_offset", 64, [
        "execute positioned {x} 79 {z} positioned ~2 ~1 ~-1 run setblock ~ ~ ~ minecraft:redstone_block",
    ], [
        ("ok", "execute if block {xp2} 80 {zm1} minecraft:redstone_block run seed"),
    ])
    _add("w179_exec_if_score_open_bounds", 65, [
        "scoreboard objectives add w179_ob dummy",
        "scoreboard players set #a w179_ob -10",
        "scoreboard players set #b w179_ob 50",
    ], [
        ("le0", "execute if score #a w179_ob matches ..0 run seed"),
        ("ge50", "execute if score #b w179_ob matches 50.. run seed"),
        ("not_ge0", "execute unless score #a w179_ob matches 0.. run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_ob"])
    _add("w179_exec_unless_score_eq", 66, [
        "scoreboard objectives add w179_ne dummy",
        "scoreboard players set #a w179_ne 3",
        "scoreboard players set #b w179_ne 7",
    ], [
        ("neq", "execute unless score #a w179_ne = #b w179_ne run seed"),
        ("lt", "execute if score #a w179_ne < #b w179_ne run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_ne"])
    _add("w179_exec_if_data_block_list_filter", 67, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.3 with minecraft:diamond 5",
    ], [
        ("found", "execute if data block {x} 79 {z} Items[{{Slot:3b,id:\"minecraft:diamond\"}}] run seed"),
        ("miss", "execute unless data block {x} 79 {z} Items[{{Slot:4b}}] run seed"),
    ])
    _add("w179_exec_if_data_entity_nested", 68, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w179_dn],ArmorItems:[{{}},{{}},{{}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        "setblock {x} 82 {z} minecraft:stone",
    ], [
        ("has_helm", "execute if data entity @e[tag=w179_dn,limit=1] ArmorItems[3].id run seed"),
    ])
    _add("w179_exec_if_data_storage_list_elem", 69, [
        "data merge storage w179:s69 {{arr:[{{k:\"a\",v:1}},{{k:\"b\",v:2}}]}}",
    ], [
        ("has_b", "execute if data storage w179:s69 arr[{{k:\"b\",v:2}}] run seed"),
        ("no_c", "execute unless data storage w179:s69 arr[{{k:\"c\"}}] run seed"),
    ], cleanup_cmds=["data remove storage w179:s69 arr"])
    _add("w179_exec_if_entity_count_result", 70, [
        "scoreboard objectives add w179_ec dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_cnt]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w179_cnt]}}",
        "summon minecraft:pig {xp2c} 79 {zc} {{NoAI:1b,Tags:[w179_cnt]}}",
        "execute store result score #n w179_ec if entity @e[tag=w179_cnt]",
    ], [
        ("n3", "execute if score #n w179_ec matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_ec"])
    _add("w179_exec_if_block_tag_planks", 71, [
        "setblock {x} 79 {z} minecraft:spruce_planks",
    ], [
        ("is_planks", "execute if block {x} 79 {z} #minecraft:planks run seed"),
        ("not_logs", "execute unless block {x} 79 {z} #minecraft:logs run seed"),
    ])
    _add("w179_exec_if_block_tag_wool", 72, [
        "setblock {x} 79 {z} minecraft:cyan_wool",
    ], [
        ("is_wool", "execute if block {x} 79 {z} #minecraft:wool run seed"),
    ])
    _add("w179_exec_if_block_tag_buttons", 73, [
        "setblock {x} 79 {z} minecraft:stone_button[face=floor]",
    ], [
        ("is_btn", "execute if block {x} 79 {z} #minecraft:buttons run seed"),
    ])
    _add("w179_exec_unless_entity_absent", 74, [
        "scoreboard objectives add w179_ua dummy",
        "execute unless entity @e[tag=w179_nonexistent_xyz] run scoreboard players set #ok w179_ua 1",
    ], [
        ("ok", "execute if score #ok w179_ua matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_ua"])

    # =========================================================================
    # BATCH 4 (75..99): Deep /data List/String/Compound/Block/Entity Edge Cases
    # =========================================================================
    _add("w179_data_list_append_prepend_insert", 75, [
        "data merge storage w179:d75 {{xs:[10,20]}}",
        "data modify storage w179:d75 xs append value 30",
        "data modify storage w179:d75 xs prepend value 5",
        "data modify storage w179:d75 xs insert 2 value 15",
    ], [
        ("ok", "execute if data storage w179:d75 {{xs:[5,10,15,20,30]}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d75 xs"])
    _add("w179_data_list_insert_negative", 76, [
        "data merge storage w179:d76 {{xs:[1,2,3]}}",
        "data modify storage w179:d76 xs insert -1 value 99",
    ], [
        ("ok", "execute if data storage w179:d76 {{xs:[1,2,99,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d76 xs"])
    _add("w179_data_list_remove_first_and_last", 77, [
        "data merge storage w179:d77 {{xs:[10,20,30,40]}}",
        "data remove storage w179:d77 xs[0]",
        "data remove storage w179:d77 xs[-1]",
    ], [
        ("ok", "execute if data storage w179:d77 {{xs:[20,30]}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d77 xs"])
    _add("w179_data_get_list_index_and_neg", 78, [
        "scoreboard objectives add w179_d78 dummy",
        "data merge storage w179:d78 {{xs:[7,14,21]}}",
        "execute store result score #first w179_d78 run data get storage w179:d78 xs[0]",
        "execute store result score #last w179_d78 run data get storage w179:d78 xs[-1]",
    ], [
        ("f7", "execute if score #first w179_d78 matches 7 run seed"),
        ("l21", "execute if score #last w179_d78 matches 21 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d78", "data remove storage w179:d78 xs"])
    _add("w179_data_get_scale_ten", 79, [
        "scoreboard objectives add w179_d79 dummy",
        "data merge storage w179:d79 {{f:2.5d}}",
        "execute store result score #v w179_d79 run data get storage w179:d79 f 10",
    ], [
        ("eq25", "execute if score #v w179_d79 matches 25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d79", "data remove storage w179:d79 f"])
    _add("w179_data_modify_from_storage", 80, [
        "data merge storage w179:d80a {{src:{{x:42,y:99}}}}",
        "data modify storage w179:d80b dst set from storage w179:d80a src",
    ], [
        ("ok", "execute if data storage w179:d80b {{dst:{{x:42,y:99}}}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d80a src", "data remove storage w179:d80b dst"])
    _add("w179_data_modify_merge_from_storage", 81, [
        "data merge storage w179:d81 {{a:{{x:1,y:2}},b:{{y:20,z:30}}}}",
        "data modify storage w179:d81 a merge from storage w179:d81 b",
    ], [
        ("ok", "execute if data storage w179:d81 {{a:{{x:1,y:20,z:30}}}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d81 a", "data remove storage w179:d81 b"])
    _add("w179_data_modify_append_from_storage", 82, [
        "data merge storage w179:d82 {{xs:[1,2],v:3}}",
        "data modify storage w179:d82 xs append from storage w179:d82 v",
    ], [
        ("ok", "execute if data storage w179:d82 {{xs:[1,2,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d82 xs", "data remove storage w179:d82 v"])
    _add("w179_data_modify_prepend_from_storage", 83, [
        "data merge storage w179:d83 {{xs:[2,3],v:1}}",
        "data modify storage w179:d83 xs prepend from storage w179:d83 v",
    ], [
        ("ok", "execute if data storage w179:d83 {{xs:[1,2,3]}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d83 xs", "data remove storage w179:d83 v"])
    _add("w179_data_overwrite_type_chain", 84, [
        "data merge storage w179:d84 {{v:1}}",
        "data modify storage w179:d84 v set value \"hello\"",
        "data modify storage w179:d84 v set value {{k:7}}",
    ], [
        ("ok", "execute if data storage w179:d84 {{v:{{k:7}}}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d84 v"])
    _add("w179_data_string_start_only", 85, [
        "data merge storage w179:d85 {{s:\"abcdef\"}}",
        "data modify storage w179:d85 out set string storage w179:d85 s 2",
    ], [
        ("ok", "execute if data storage w179:d85 {{out:\"cdef\"}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d85 s", "data remove storage w179:d85 out"])
    _add("w179_data_string_neg_start_only", 86, [
        "data merge storage w179:d86 {{s:\"abcdef\"}}",
        "data modify storage w179:d86 out set string storage w179:d86 s -2",
    ], [
        ("ok", "execute if data storage w179:d86 {{out:\"ef\"}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d86 s", "data remove storage w179:d86 out"])
    _add("w179_data_string_pos_start_neg_end", 87, [
        "data merge storage w179:d87 {{s:\"abcdef\"}}",
        "data modify storage w179:d87 out set string storage w179:d87 s 1 -1",
    ], [
        ("ok", "execute if data storage w179:d87 {{out:\"bcde\"}} run seed"),
    ], cleanup_cmds=["data remove storage w179:d87 s", "data remove storage w179:d87 out"])
    _add("w179_data_get_string_length", 88, [
        "scoreboard objectives add w179_d88 dummy",
        "data merge storage w179:d88 {{s:\"minecraft\"}}",
        "execute store result score #n w179_d88 run data get storage w179:d88 s",
    ], [
        ("n9", "execute if score #n w179_d88 matches 9 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d88", "data remove storage w179:d88 s"])
    _add("w179_data_get_list_length", 89, [
        "scoreboard objectives add w179_d89 dummy",
        "data merge storage w179:d89 {{xs:[1,2,3,4,5]}}",
        "execute store result score #n w179_d89 run data get storage w179:d89 xs",
    ], [
        ("n5", "execute if score #n w179_d89 matches 5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d89", "data remove storage w179:d89 xs"])
    _add("w179_data_remove_nested_key", 90, [
        "data merge storage w179:d90 {{a:{{b:1,c:2}}}}",
        "data remove storage w179:d90 a.b",
    ], [
        ("has_c", "execute if data storage w179:d90 {{a:{{c:2}}}} run seed"),
        ("no_b", "execute unless data storage w179:d90 a.b run seed"),
    ], cleanup_cmds=["data remove storage w179:d90 a"])
    _add("w179_data_remove_missing_fails", 91, [
        "scoreboard objectives add w179_d91 dummy",
        "execute store success score #ok w179_d91 run data remove storage w179:d91 nonexistent",
    ], [
        ("fail0", "execute if score #ok w179_d91 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_d91"])
    _add("w179_data_block_chest_custom_name", 92, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{CustomName:'\"Vault\"'}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} CustomName run seed"),
    ])
    _add("w179_data_block_furnace_times", 93, [
        "setblock {x} 79 {z} minecraft:furnace",
        "data merge block {x} 79 {z} {{BurnTime:200s,CookTime:50s,CookTimeTotal:200s}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{CookTimeTotal:200s}} run seed"),
    ])
    _add("w179_data_entity_custom_name_visible", 94, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_cnv],CustomName:'\"Porky\"',CustomNameVisible:1b}}",
    ], [
        ("ok", "execute if entity @e[tag=w179_cnv,nbt={{CustomNameVisible:1b}}] run seed"),
    ])
    _add("w179_data_entity_silent_flag", 95, [
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w179_sil]}}",
        "data merge entity @e[tag=w179_sil,limit=1] {{Silent:1b}}",
    ], [
        ("ok", "execute if entity @e[tag=w179_sil,nbt={{Silent:1b}}] run seed"),
    ])
    _add("w179_data_entity_persistence_required", 96, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w179_pr],PersistenceRequired:1b}}",
    ], [
        ("ok", "execute if entity @e[tag=w179_pr,nbt={{PersistenceRequired:1b}}] run seed"),
    ])
    _add("w179_data_entity_left_handed", 97, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[w179_lh],LeftHanded:1b}}",
    ], [
        ("ok", "execute if entity @e[tag=w179_lh,nbt={{LeftHanded:1b}}] run seed"),
    ])
    _add("w179_data_entity_can_pickup_loot", 98, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w179_pl],CanPickUpLoot:1b}}",
    ], [
        ("ok", "execute if entity @e[tag=w179_pl,nbt={{CanPickUpLoot:1b}}] run seed"),
    ])
    _add("w179_data_entity_fall_distance", 99, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_fd]}}",
        "scoreboard objectives add w179_fd dummy",
        "execute store result score #fd w179_fd run data get entity @e[tag=w179_fd,limit=1] FallDistance",
    ], [
        ("zero", "execute if score #fd w179_fd matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_fd"])

    # =========================================================================
    # BATCH 5 (100..124): /scoreboard Arithmetic, Trigger, Criteria & Display
    # =========================================================================
    _add("w179_sb_floor_div_negative", 100, [
        "scoreboard objectives add w179_s0 dummy",
        "scoreboard players set #a w179_s0 -7",
        "scoreboard players set #b w179_s0 2",
        "scoreboard players operation #a w179_s0 /= #b w179_s0",
    ], [
        # Java Math.floorDiv(-7, 2) == -4
        ("eq_m4", "execute if score #a w179_s0 matches -4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s0"])
    _add("w179_sb_floor_mod_negative", 101, [
        "scoreboard objectives add w179_s1 dummy",
        "scoreboard players set #a w179_s1 -7",
        "scoreboard players set #b w179_s1 3",
        "scoreboard players operation #a w179_s1 %= #b w179_s1",
    ], [
        # Java Math.floorMod(-7, 3) == 2
        ("eq_2", "execute if score #a w179_s1 matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s1"])
    _add("w179_sb_op_swap", 102, [
        "scoreboard objectives add w179_s2 dummy",
        "scoreboard players set #a w179_s2 11",
        "scoreboard players set #b w179_s2 22",
        "scoreboard players operation #a w179_s2 >< #b w179_s2",
    ], [
        ("a22", "execute if score #a w179_s2 matches 22 run seed"),
        ("b11", "execute if score #b w179_s2 matches 11 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s2"])
    _add("w179_sb_op_min_max", 103, [
        "scoreboard objectives add w179_s3 dummy",
        "scoreboard players set #a w179_s3 10",
        "scoreboard players set #b w179_s3 4",
        "scoreboard players set #c w179_s3 25",
        "scoreboard players operation #a w179_s3 < #b w179_s3",
        "scoreboard players operation #b w179_s3 > #c w179_s3",
    ], [
        ("a4", "execute if score #a w179_s3 matches 4 run seed"),
        ("b25", "execute if score #b w179_s3 matches 25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s3"])
    _add("w179_sb_div_by_zero_fails", 104, [
        "scoreboard objectives add w179_s4 dummy",
        "scoreboard players set #a w179_s4 10",
        "scoreboard players set #z w179_s4 0",
        "execute store success score #ok w179_s4 run scoreboard players operation #a w179_s4 /= #z w179_s4",
    ], [
        ("fail0", "execute if score #ok w179_s4 matches 0 run seed"),
        ("unchanged", "execute if score #a w179_s4 matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s4"])
    _add("w179_sb_add_remove_basic", 105, [
        "scoreboard objectives add w179_s5 dummy",
        "scoreboard players set #a w179_s5 10",
        "scoreboard players add #a w179_s5 5",
        "scoreboard players remove #a w179_s5 8",
    ], [
        ("eq7", "execute if score #a w179_s5 matches 7 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s5"])
    _add("w179_sb_reset_single_objective", 106, [
        "scoreboard objectives add w179_s6a dummy",
        "scoreboard objectives add w179_s6b dummy",
        "scoreboard players set #p w179_s6a 5",
        "scoreboard players set #p w179_s6b 9",
        "scoreboard players reset #p w179_s6a",
    ], [
        ("gone_a", "execute unless score #p w179_s6a matches ..999 run seed"),
        ("keep_b", "execute if score #p w179_s6b matches 9 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s6a", "scoreboard objectives remove w179_s6b"])
    _add("w179_sb_reset_all_objectives", 107, [
        "scoreboard objectives add w179_s7a dummy",
        "scoreboard objectives add w179_s7b dummy",
        "scoreboard players set #p w179_s7a 5",
        "scoreboard players set #p w179_s7b 9",
        "scoreboard players reset #p",
    ], [
        ("gone_a", "execute unless score #p w179_s7a matches ..999 run seed"),
        ("gone_b", "execute unless score #p w179_s7b matches ..999 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_s7a", "scoreboard objectives remove w179_s7b"])
    _add("w179_sb_trigger_enable_and_add", 108, [
        "scoreboard objectives add w179_tr trigger",
        "scoreboard players enable {bot} w179_tr",
        "trigger w179_tr add 5",
    ], [
        ("eq5", "execute if score {bot} w179_tr matches 5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_tr"])
    _add("w179_sb_trigger_set_and_relocks", 109, [
        "scoreboard objectives add w179_tr2 trigger",
        "scoreboard objectives add w179_tr2r dummy",
        "scoreboard players enable {bot} w179_tr2",
        "trigger w179_tr2 set 12",
        "execute store success score #ok w179_tr2r run trigger w179_tr2 add 1",
    ], [
        ("eq12", "execute if score {bot} w179_tr2 matches 12 run seed"),
        ("relocked", "execute if score #ok w179_tr2r matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_tr2", "scoreboard objectives remove w179_tr2r"])
    _add("w179_sb_modify_displayname", 110, [
        "scoreboard objectives add w179_dn dummy",
        "scoreboard objectives add w179_dnr dummy",
        "execute store success score #ok w179_dnr run scoreboard objectives modify w179_dn displayname \"My Score\"",
    ], [
        ("ok1", "execute if score #ok w179_dnr matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dn", "scoreboard objectives remove w179_dnr"])
    _add("w179_sb_modify_rendertype_hearts", 111, [
        "scoreboard objectives add w179_rt dummy",
        "scoreboard objectives add w179_rtr dummy",
        "execute store success score #ok w179_rtr run scoreboard objectives modify w179_rt rendertype hearts",
    ], [
        ("ok1", "execute if score #ok w179_rtr matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_rt", "scoreboard objectives remove w179_rtr"])
    _add("w179_sb_setdisplay_sidebar_and_clear", 112, [
        "scoreboard objectives add w179_sd dummy",
        "scoreboard objectives add w179_sdr dummy",
        "execute store success score #s1 w179_sdr run scoreboard objectives setdisplay sidebar w179_sd",
        "execute store success score #s2 w179_sdr run scoreboard objectives setdisplay sidebar",
    ], [
        ("s1", "execute if score #s1 w179_sdr matches 1 run seed"),
        ("s2", "execute if score #s2 w179_sdr matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_sd", "scoreboard objectives remove w179_sdr"])
    _add("w179_sb_setdisplay_below_name_and_list", 113, [
        "scoreboard objectives add w179_bl dummy",
        "scoreboard objectives add w179_blr dummy",
        "execute store success score #a w179_blr run scoreboard objectives setdisplay below_name w179_bl",
        "execute store success score #b w179_blr run scoreboard objectives setdisplay list w179_bl",
    ], [
        ("a1", "execute if score #a w179_blr matches 1 run seed"),
        ("b1", "execute if score #b w179_blr matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives setdisplay below_name", "scoreboard objectives setdisplay list", "scoreboard objectives remove w179_bl", "scoreboard objectives remove w179_blr"])
    _add("w179_sb_setdisplay_team_color", 114, [
        "scoreboard objectives add w179_tc dummy",
        "scoreboard objectives add w179_tcr dummy",
        "execute store success score #ok w179_tcr run scoreboard objectives setdisplay sidebar.team.red w179_tc",
    ], [
        ("ok1", "execute if score #ok w179_tcr matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives setdisplay sidebar.team.red", "scoreboard objectives remove w179_tc", "scoreboard objectives remove w179_tcr"])
    _add("w179_sb_int_max_min", 115, [
        "scoreboard objectives add w179_mm dummy",
        "scoreboard players set #hi w179_mm 2147483647",
        "scoreboard players set #lo w179_mm -2147483648",
    ], [
        ("hi", "execute if score #hi w179_mm matches 2147483647 run seed"),
        ("lo", "execute if score #lo w179_mm matches -2147483648 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_mm"])
    _add("w179_sb_duplicate_obj_fails", 116, [
        "scoreboard objectives add w179_dup dummy",
        "scoreboard objectives add w179_dupr dummy",
        "execute store success score #ok w179_dupr run scoreboard objectives add w179_dup dummy",
    ], [
        ("fail0", "execute if score #ok w179_dupr matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dup", "scoreboard objectives remove w179_dupr"])
    _crit_tests = [
        (117, "w179_sb_crit_deathCount",      "deathCount"),
        (118, "w179_sb_crit_playerKillCount", "playerKillCount"),
        (119, "w179_sb_crit_totalKillCount",  "totalKillCount"),
        (120, "w179_sb_crit_health",          "health"),
        (121, "w179_sb_crit_xp",              "xp"),
        (122, "w179_sb_crit_level",           "level"),
        (123, "w179_sb_crit_food",            "food"),
        (124, "w179_sb_crit_armor",           "armor"),
    ]
    for _idx, _name, _crit in _crit_tests:
        _obj = f"w179_c{_idx}"
        _res = f"w179_r{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_res} dummy",
            f"execute store success score #ok {_res} run scoreboard objectives add {_obj} {_crit}",
        ], [
            ("ok1", f"execute if score #ok {_res} matches 1 run seed"),
        ], cleanup_cmds=[f"scoreboard objectives remove {_obj}", f"scoreboard objectives remove {_res}"])

    # =========================================================================
    # BATCH 6 (125..149): /team Options, Colors, Visibility, Collision & Errors
    # =========================================================================
    _add("w179_team_add_with_display_name", 125, [
        "scoreboard objectives add w179_t0 dummy",
        "execute store success score #ok w179_t0 run team add w179_tm0 \"Alpha\"",
    ], [
        ("ok1", "execute if score #ok w179_t0 matches 1 run seed"),
    ], cleanup_cmds=["team remove w179_tm0", "scoreboard objectives remove w179_t0"])
    _add("w179_team_duplicate_add_fails", 126, [
        "scoreboard objectives add w179_t1 dummy",
        "team add w179_tm1",
        "execute store success score #ok w179_t1 run team add w179_tm1",
    ], [
        ("fail0", "execute if score #ok w179_t1 matches 0 run seed"),
    ], cleanup_cmds=["team remove w179_tm1", "scoreboard objectives remove w179_t1"])
    _add("w179_team_remove_missing_fails", 127, [
        "scoreboard objectives add w179_t2 dummy",
        "execute store success score #ok w179_t2 run team remove w179_no_such_team",
    ], [
        ("fail0", "execute if score #ok w179_t2 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_t2"])
    _add("w179_team_join_and_empty", 128, [
        "scoreboard objectives add w179_t3 dummy",
        "team add w179_tm3",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_tp3]}}",
        "team join w179_tm3 @e[tag=w179_tp3]",
        "execute store result score #n w179_t3 run team empty w179_tm3",
    ], [
        ("n1", "execute if score #n w179_t3 matches 1 run seed"),
        ("left", "execute if entity @e[tag=w179_tp3,team=] run seed"),
    ], cleanup_cmds=["team remove w179_tm3", "scoreboard objectives remove w179_t3"])
    _add("w179_team_empty_already_empty_fails", 129, [
        "scoreboard objectives add w179_t4 dummy",
        "team add w179_tm4",
        "execute store success score #ok w179_t4 run team empty w179_tm4",
    ], [
        ("fail0", "execute if score #ok w179_t4 matches 0 run seed"),
    ], cleanup_cmds=["team remove w179_tm4", "scoreboard objectives remove w179_t4"])
    _add("w179_team_leave_removes_membership", 130, [
        "team add w179_tm5",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_tp5]}}",
        "team join w179_tm5 @e[tag=w179_tp5]",
        "team leave @e[tag=w179_tp5]",
    ], [
        ("left", "execute if entity @e[tag=w179_tp5,team=] run seed"),
    ], cleanup_cmds=["team remove w179_tm5"])
    _add("w179_team_join_moves_between_teams", 131, [
        "team add w179_t6a",
        "team add w179_t6b",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_tp6]}}",
        "team join w179_t6a @e[tag=w179_tp6]",
        "team join w179_t6b @e[tag=w179_tp6]",
    ], [
        ("in_b", "execute if entity @e[tag=w179_tp6,team=w179_t6b] run seed"),
        ("not_a", "execute unless entity @e[tag=w179_tp6,team=w179_t6a] run seed"),
    ], cleanup_cmds=["team remove w179_t6a", "team remove w179_t6b"])
    _add("w179_team_join_multiple_count", 132, [
        "scoreboard objectives add w179_t7 dummy",
        "team add w179_tm7",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_tp7]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w179_tp7]}}",
        "execute store result score #n w179_t7 run team join w179_tm7 @e[tag=w179_tp7]",
    ], [
        ("n2", "execute if score #n w179_t7 matches 2 run seed"),
    ], cleanup_cmds=["team remove w179_tm7", "scoreboard objectives remove w179_t7"])
    _add("w179_team_list_members_count", 133, [
        "scoreboard objectives add w179_t8 dummy",
        "team add w179_tm8",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_tp8]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w179_tp8]}}",
        "team join w179_tm8 @e[tag=w179_tp8]",
        "execute store result score #n w179_t8 run team list w179_tm8",
    ], [
        ("n2", "execute if score #n w179_t8 matches 2 run seed"),
    ], cleanup_cmds=["team remove w179_tm8", "scoreboard objectives remove w179_t8"])
    _team_mods = [
        (134, "w179_team_mod_color_red",            "color red"),
        (135, "w179_team_mod_color_gold",           "color gold"),
        (136, "w179_team_mod_color_aqua",           "color aqua"),
        (137, "w179_team_mod_color_dark_purple",    "color dark_purple"),
        (138, "w179_team_mod_friendly_fire_false",  "friendlyFire false"),
        (139, "w179_team_mod_see_invis_false",      "seeFriendlyInvisibles false"),
        (140, "w179_team_mod_nametag_never",        "nametagVisibility never"),
        (141, "w179_team_mod_nametag_hide_other",   "nametagVisibility hideForOtherTeams"),
        (142, "w179_team_mod_nametag_hide_own",     "nametagVisibility hideForOwnTeam"),
        (143, "w179_team_mod_deathmsg_never",       "deathMessageVisibility never"),
        (144, "w179_team_mod_collision_never",      "collisionRule never"),
        (145, "w179_team_mod_collision_push_other", "collisionRule pushOtherTeams"),
        (146, "w179_team_mod_collision_push_own",   "collisionRule pushOwnTeam"),
        (147, "w179_team_mod_prefix",               'prefix "[VIP] "'),
        (148, "w179_team_mod_suffix",               'suffix " *"'),
    ]
    for _idx, _name, _mod in _team_mods:
        _tm = f"w179_tm{_idx}"
        _sc = f"w179_ts{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"team add {_tm}",
            f"execute store success score #ok {_sc} run team modify {_tm} {_mod}",
        ], [
            ("ok1", f"execute if score #ok {_sc} matches 1 run seed"),
        ], cleanup_cmds=[f"team remove {_tm}", f"scoreboard objectives remove {_sc}"])
    _add("w179_team_selector_negated", 149, [
        "team add w179_t149",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_p149a]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w179_p149b]}}",
        "team join w179_t149 @e[tag=w179_p149a]",
    ], [
        ("in_t", "execute if entity @e[tag=w179_p149a,team=w179_t149] run seed"),
        ("not_t", "execute if entity @e[tag=w179_p149b,team=!w179_t149] run seed"),
    ], cleanup_cmds=["team remove w179_t149"])

    # =========================================================================
    # BATCH 7 (150..174): /attribute All 1.21.1 Generic & Player Attributes
    # =========================================================================
    _attr_mob_tests = [
        (150, "w179_attr_scale",                   "minecraft:generic.scale",                        "2.0",  20, "10"),
        (151, "w179_attr_step_height",             "minecraft:generic.step_height",                  "1.5",  15, "10"),
        (152, "w179_attr_gravity",                 "minecraft:generic.gravity",                      "0.04", 4,  "100"),
        (153, "w179_attr_safe_fall_distance",      "minecraft:generic.safe_fall_distance",           "10.0", 10, "1"),
        (154, "w179_attr_fall_damage_multiplier",  "minecraft:generic.fall_damage_multiplier",       "0.5",  5,  "10"),
        (155, "w179_attr_jump_strength",           "minecraft:generic.jump_strength",                "0.8",  8,  "10"),
        (156, "w179_attr_burning_time",            "minecraft:generic.burning_time",                 "0.5",  5,  "10"),
        (157, "w179_attr_explosion_kb_resist",     "minecraft:generic.explosion_knockback_resistance","0.75",75, "100"),
        (158, "w179_attr_movement_efficiency",     "minecraft:generic.movement_efficiency",          "0.5",  5,  "10"),
        (159, "w179_attr_oxygen_bonus",            "minecraft:generic.oxygen_bonus",                 "3.0",  3,  "1"),
        (160, "w179_attr_water_movement_eff",      "minecraft:generic.water_movement_efficiency",    "0.5",  5,  "10"),
        (161, "w179_attr_knockback_resistance",    "minecraft:generic.knockback_resistance",         "0.5",  5,  "10"),
        (162, "w179_attr_movement_speed",          "minecraft:generic.movement_speed",               "0.4",  40, "100"),
        (163, "w179_attr_follow_range",            "minecraft:generic.follow_range",                 "48.0", 48, "1"),
        (164, "w179_attr_max_absorption",          "minecraft:generic.max_absorption",               "20.0", 20, "1"),
        (165, "w179_attr_armor_toughness",         "minecraft:generic.armor_toughness",              "8.0",  8,  "1"),
    ]
    for _idx, _name, _attr, _val, _want, _scale in _attr_mob_tests:
        _sc = f"w179_a{_idx}"
        _tg = f"w179_am{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"summon minecraft:pig {{xc}} 79 {{zc}} {{{{NoAI:1b,Tags:[{_tg}]}}}}",
            f"attribute @e[tag={_tg},limit=1] {_attr} base set {_val}",
            f"execute store result score #v {_sc} run attribute @e[tag={_tg},limit=1] {_attr} base get {_scale}",
        ], [
            ("ok", f"execute if score #v {_sc} matches {_want} run seed"),
        ], cleanup_cmds=[f"scoreboard objectives remove {_sc}"])

    _attr_player_tests = [
        (166, "w179_attr_p_submerged_mining",  "minecraft:player.submerged_mining_speed", "1.0", "0.2", 10, "10"),
        (167, "w179_attr_p_sneaking_speed",    "minecraft:player.sneaking_speed",         "0.8", "0.3", 8,  "10"),
        (168, "w179_attr_p_mining_efficiency", "minecraft:player.mining_efficiency",      "2.0", "0.0", 20, "10"),
        (169, "w179_attr_p_sweeping_ratio",    "minecraft:player.sweeping_damage_ratio",  "0.5", "0.0", 5,  "10"),
        (170, "w179_attr_p_attack_damage",     "minecraft:generic.attack_damage",         "9.0", "1.0", 9,  "1"),
        (171, "w179_attr_p_attack_speed",      "minecraft:generic.attack_speed",          "8.0", "4.0", 8,  "1"),
        (172, "w179_attr_p_luck",              "minecraft:generic.luck",                  "5.0", "0.0", 5,  "1"),
    ]
    for _idx, _name, _attr, _val, _rst, _want, _scale in _attr_player_tests:
        _sc = f"w179_a{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"attribute {{bot}} {_attr} base set {_val}",
            f"execute store result score #v {_sc} run attribute {{bot}} {_attr} base get {_scale}",
        ], [
            ("ok", f"execute if score #v {_sc} matches {_want} run seed"),
        ], cleanup_cmds=[f"attribute {{bot}} {_attr} base set {_rst}", f"scoreboard objectives remove {_sc}"])

    _add("w179_attr_modifier_stacking_math", 173, [
        "scoreboard objectives add w179_a173 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_am173]}}",
        "attribute @e[tag=w179_am173,limit=1] minecraft:generic.max_health base set 20",
        "attribute @e[tag=w179_am173,limit=1] minecraft:generic.max_health modifier add w179:m1 4 add_value",
        "attribute @e[tag=w179_am173,limit=1] minecraft:generic.max_health modifier add w179:m2 0.5 add_multiplied_base",
        "attribute @e[tag=w179_am173,limit=1] minecraft:generic.max_health modifier add w179:m3 1.0 add_multiplied_total",
        "execute store result score #v w179_a173 run attribute @e[tag=w179_am173,limit=1] minecraft:generic.max_health get",
    ], [
        # (20 + 4) * (1 + 0.5) * (1 + 1.0) = 24 * 1.5 * 2 = 72
        ("eq72", "execute if score #v w179_a173 matches 72 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_a173"])
    _add("w179_attr_modifier_value_get", 174, [
        "scoreboard objectives add w179_a174 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_am174]}}",
        "attribute @e[tag=w179_am174,limit=1] minecraft:generic.max_health modifier add w179:mv 6.5 add_value",
        "execute store result score #v w179_a174 run attribute @e[tag=w179_am174,limit=1] minecraft:generic.max_health modifier value get w179:mv 10",
    ], [
        ("eq65", "execute if score #v w179_a174 matches 65 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_a174"])

    # =========================================================================
    # BATCH 8 (175..199): /damage Types & Mitigations
    # =========================================================================
    _dmg_types = [
        (175, "w179_dmg_type_in_fire",          "minecraft:in_fire"),
        (176, "w179_dmg_type_on_fire",          "minecraft:on_fire"),
        (177, "w179_dmg_type_lava",             "minecraft:lava"),
        (178, "w179_dmg_type_hot_floor",        "minecraft:hot_floor"),
        (179, "w179_dmg_type_cramming",         "minecraft:cramming"),
        (180, "w179_dmg_type_drown",            "minecraft:drown"),
        (181, "w179_dmg_type_starve",           "minecraft:starve"),
        (182, "w179_dmg_type_cactus",           "minecraft:cactus"),
        (183, "w179_dmg_type_fall",             "minecraft:fall"),
        (184, "w179_dmg_type_fly_into_wall",    "minecraft:fly_into_wall"),
        (185, "w179_dmg_type_out_of_world",     "minecraft:out_of_world"),
        (186, "w179_dmg_type_generic",          "minecraft:generic"),
        (187, "w179_dmg_type_dragon_breath",    "minecraft:dragon_breath"),
        (188, "w179_dmg_type_sweet_berry_bush", "minecraft:sweet_berry_bush"),
        (189, "w179_dmg_type_freeze",           "minecraft:freeze"),
        (190, "w179_dmg_type_stalagmite",       "minecraft:stalagmite"),
        (191, "w179_dmg_type_falling_anvil",    "minecraft:falling_anvil"),
        (192, "w179_dmg_type_sting",            "minecraft:sting"),
        (193, "w179_dmg_type_thorns",           "minecraft:thorns"),
        (194, "w179_dmg_type_explosion",        "minecraft:explosion"),
    ]
    for _idx, _name, _dt in _dmg_types:
        _sc = f"w179_dt{_idx}"
        _tg = f"w179_dm{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"summon minecraft:cow {{xc}} 79 {{zc}} {{{{NoAI:1b,Tags:[{_tg}]}}}}",
            f"damage @e[tag={_tg},limit=1] 3 {_dt}",
            f"execute store result score #hp {_sc} run data get entity @e[tag={_tg},limit=1] Health 10",
        ], [
            ("hp70", f"execute if score #hp {_sc} matches 70 run seed"),
        ], cleanup_cmds=[f"scoreboard objectives remove {_sc}"])

    _add("w179_dmg_resistance_1_reduces_20pct", 195, [
        "scoreboard objectives add w179_dr1 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w179_dr1]}}",
        "effect give @e[tag=w179_dr1,limit=1] minecraft:resistance 60 0 true",
        "damage @e[tag=w179_dr1,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w179_dr1 run data get entity @e[tag=w179_dr1,limit=1] Health 10",
    ], [
        # 5 * 0.8 = 4 dmg -> 6.0 hp -> 60
        ("hp60", "execute if score #hp w179_dr1 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dr1"])
    _add("w179_dmg_resistance_5_blocks_all", 196, [
        "scoreboard objectives add w179_dr5 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w179_dr5]}}",
        "effect give @e[tag=w179_dr5,limit=1] minecraft:resistance 60 4 true",
        "damage @e[tag=w179_dr5,limit=1] 8 minecraft:mob_attack",
        "execute store result score #hp w179_dr5 run data get entity @e[tag=w179_dr5,limit=1] Health 10",
    ], [
        ("hp100", "execute if score #hp w179_dr5 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dr5"])
    _add("w179_dmg_fire_resistance_blocks_lava", 197, [
        "scoreboard objectives add w179_dfr dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w179_dfr]}}",
        "effect give @e[tag=w179_dfr,limit=1] minecraft:fire_resistance 60 0 true",
        "damage @e[tag=w179_dfr,limit=1] 5 minecraft:lava",
        "execute store result score #hp w179_dfr run data get entity @e[tag=w179_dfr,limit=1] Health 10",
    ], [
        ("hp100", "execute if score #hp w179_dfr matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dfr"])
    _add("w179_dmg_out_of_world_bypasses_invuln", 198, [
        "scoreboard objectives add w179_dow dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[w179_dow]}}",
        "damage @e[tag=w179_dow,limit=1] 4 minecraft:out_of_world",
        "execute store result score #hp w179_dow run data get entity @e[tag=w179_dow,limit=1] Health 10",
    ], [
        ("hp60", "execute if score #hp w179_dow matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dow"])
    _add("w179_dmg_generic_kill_bypasses_invuln", 199, [
        "scoreboard objectives add w179_dgk dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[w179_dgk]}}",
        "damage @e[tag=w179_dgk,limit=1] 4 minecraft:generic_kill",
        "execute store result score #hp w179_dgk run data get entity @e[tag=w179_dgk,limit=1] Health 10",
    ], [
        ("hp60", "execute if score #hp w179_dgk matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_dgk"])

    # =========================================================================
    # BATCH 9 (200..224): /effect All 1.21.1 Effects & Infinite Duration
    # =========================================================================
    _eff_tests = [
        (200, "w179_eff_wind_charged",        "minecraft:wind_charged"),
        (201, "w179_eff_weaving",             "minecraft:weaving"),
        (202, "w179_eff_oozing",              "minecraft:oozing"),
        (203, "w179_eff_infested",            "minecraft:infested"),
        (204, "w179_eff_raid_omen",           "minecraft:raid_omen"),
        (205, "w179_eff_trial_omen",          "minecraft:trial_omen"),
        (206, "w179_eff_bad_omen",            "minecraft:bad_omen"),
        (207, "w179_eff_hero_of_the_village", "minecraft:hero_of_the_village"),
        (208, "w179_eff_conduit_power",       "minecraft:conduit_power"),
        (209, "w179_eff_dolphins_grace",      "minecraft:dolphins_grace"),
        (210, "w179_eff_slow_falling",        "minecraft:slow_falling"),
        (211, "w179_eff_levitation",          "minecraft:levitation"),
        (212, "w179_eff_glowing",             "minecraft:glowing"),
        (213, "w179_eff_luck",                "minecraft:luck"),
        (214, "w179_eff_unluck",              "minecraft:unluck"),
        (215, "w179_eff_darkness",            "minecraft:darkness"),
        (216, "w179_eff_blindness",           "minecraft:blindness"),
        (217, "w179_eff_nausea",              "minecraft:nausea"),
        (218, "w179_eff_night_vision",        "minecraft:night_vision"),
        (219, "w179_eff_invisibility",        "minecraft:invisibility"),
        (220, "w179_eff_water_breathing",     "minecraft:water_breathing"),
        (221, "w179_eff_haste",               "minecraft:haste"),
        (222, "w179_eff_mining_fatigue",      "minecraft:mining_fatigue"),
        (223, "w179_eff_saturation",          "minecraft:saturation"),
    ]
    for _idx, _name, _eff in _eff_tests:
        _sc = f"w179_ef{_idx}"
        _tg = f"w179_em{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"summon minecraft:pig {{xc}} 79 {{zc}} {{{{NoAI:1b,Tags:[{_tg}]}}}}",
            f"execute store success score #ok {_sc} run effect give @e[tag={_tg},limit=1] {_eff} 30 0 true",
        ], [
            ("ok1", f"execute if score #ok {_sc} matches 1 run seed"),
        ], cleanup_cmds=[f"scoreboard objectives remove {_sc}"])
    _add("w179_eff_infinite_duration", 224, [
        "scoreboard objectives add w179_efi dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_emi]}}",
        "execute store success score #ok w179_efi run effect give @e[tag=w179_emi,limit=1] minecraft:speed infinite 1 true",
    ], [
        ("ok1", "execute if score #ok w179_efi matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_efi"])

    # =========================================================================
    # BATCH 10 (225..249): /bossbar, /xp, /tag, /item, /clear, /enchant Edge Cases
    # =========================================================================
    _add("w179_bb_color_and_style", 225, [
        "scoreboard objectives add w179_bb0 dummy",
        "bossbar add w179:bb0 \"Bar\"",
        "execute store success score #c w179_bb0 run bossbar set w179:bb0 color purple",
        "execute store success score #s w179_bb0 run bossbar set w179:bb0 style notched_12",
    ], [
        ("c1", "execute if score #c w179_bb0 matches 1 run seed"),
        ("s1", "execute if score #s w179_bb0 matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove w179:bb0", "scoreboard objectives remove w179_bb0"])
    _add("w179_bb_visible_toggle_and_get", 226, [
        "scoreboard objectives add w179_bb1 dummy",
        "bossbar add w179:bb1 \"Bar\"",
        "bossbar set w179:bb1 visible false",
        "execute store result score #v0 w179_bb1 run bossbar get w179:bb1 visible",
        "bossbar set w179:bb1 visible true",
        "execute store result score #v1 w179_bb1 run bossbar get w179:bb1 visible",
    ], [
        ("v0", "execute if score #v0 w179_bb1 matches 0 run seed"),
        ("v1", "execute if score #v1 w179_bb1 matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove w179:bb1", "scoreboard objectives remove w179_bb1"])
    _add("w179_bb_players_set_and_count", 227, [
        "scoreboard objectives add w179_bb2 dummy",
        "bossbar add w179:bb2 \"Bar\"",
        "bossbar set w179:bb2 players {bot}",
        "execute store result score #n w179_bb2 run bossbar get w179:bb2 players",
    ], [
        ("n1", "execute if score #n w179_bb2 matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove w179:bb2", "scoreboard objectives remove w179_bb2"])
    _add("w179_bb_duplicate_add_fails", 228, [
        "scoreboard objectives add w179_bb3 dummy",
        "bossbar add w179:bb3 \"Bar\"",
        "execute store success score #ok w179_bb3 run bossbar add w179:bb3 \"Bar2\"",
    ], [
        ("fail0", "execute if score #ok w179_bb3 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w179:bb3", "scoreboard objectives remove w179_bb3"])
    _add("w179_bb_remove_missing_fails", 229, [
        "scoreboard objectives add w179_bb4 dummy",
        "execute store success score #ok w179_bb4 run bossbar remove w179:no_such_bar",
    ], [
        ("fail0", "execute if score #ok w179_bb4 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_bb4"])
    _add("w179_xp_set_and_add_negative_levels", 230, [
        "scoreboard objectives add w179_xp0 dummy",
        "xp set {bot} 10 levels",
        "xp add {bot} -3 levels",
        "execute store result score #lv w179_xp0 run xp query {bot} levels",
    ], [
        ("lv7", "execute if score #lv w179_xp0 matches 7 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w179_xp0"])
    _add("w179_xp_add_points_levels_up", 231, [
        "scoreboard objectives add w179_xp1 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "xp add {bot} 20 points",
        "execute store result score #lv w179_xp1 run xp query {bot} levels",
    ], [
        # Level 0->1 needs 7, 1->2 needs 9 (total 16), 20 pts -> level 2 with 4 pts
        ("lv2", "execute if score #lv w179_xp1 matches 2 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w179_xp1"])
    _add("w179_xp_negative_clamps_to_zero", 232, [
        "scoreboard objectives add w179_xp2 dummy",
        "xp set {bot} 2 levels",
        "xp add {bot} -10 levels",
        "execute store result score #lv w179_xp2 run xp query {bot} levels",
    ], [
        ("lv0", "execute if score #lv w179_xp2 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_xp2"])
    _add("w179_tag_add_duplicate_fails", 233, [
        "scoreboard objectives add w179_tg0 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_td]}}",
        "execute store success score #ok w179_tg0 run tag @e[tag=w179_td,limit=1] add w179_td",
    ], [
        ("fail0", "execute if score #ok w179_tg0 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_tg0"])
    _add("w179_tag_remove_missing_fails", 234, [
        "scoreboard objectives add w179_tg1 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w179_trm]}}",
        "execute store success score #ok w179_tg1 run tag @e[tag=w179_trm,limit=1] remove w179_not_present",
    ], [
        ("fail0", "execute if score #ok w179_tg1 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_tg1"])
    _add("w179_item_copy_entity_from_block", 235, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 7",
        "item replace entity {bot} hotbar.0 from block {x} 79 {z} container.0",
    ], [
        ("ok", "execute if data entity {bot} Inventory[{{Slot:0b,id:\"minecraft:emerald\",count:7}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w179_item_copy_block_from_entity", 236, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace entity {bot} hotbar.0 with minecraft:gold_ingot 9",
        "item replace block {x} 79 {z} container.2 from entity {bot} hotbar.0",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:gold_ingot\",count:9}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w179_item_copy_block_from_block", 237, [
        "setblock {xm1} 79 {z} minecraft:chest",
        "setblock {xp1} 79 {z} minecraft:barrel",
        "item replace block {xm1} 79 {z} container.0 with minecraft:diamond 12",
        "item replace block {xp1} 79 {z} container.5 from block {xm1} 79 {z} container.0",
    ], [
        ("ok", "execute if data block {xp1} 79 {z} Items[{{Slot:5b,id:\"minecraft:diamond\",count:12}}] run seed"),
    ])
    _add("w179_clear_dry_run_max_count_0", 238, [
        "scoreboard objectives add w179_cl0 dummy",
        "clear {bot}",
        "give {bot} minecraft:diamond 10",
        "execute store result score #n w179_cl0 run clear {bot} minecraft:diamond 0",
    ], [
        ("n10", "execute if score #n w179_cl0 matches 10 run seed"),
        ("kept", "execute if data entity {bot} Inventory[{{id:\"minecraft:diamond\",count:10}}] run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_cl0"])
    _add("w179_clear_partial_max_count_4", 239, [
        "scoreboard objectives add w179_cl1 dummy",
        "clear {bot}",
        "give {bot} minecraft:diamond 10",
        "execute store result score #n w179_cl1 run clear {bot} minecraft:diamond 4",
    ], [
        ("n4", "execute if score #n w179_cl1 matches 4 run seed"),
        ("rem6", "execute if data entity {bot} Inventory[{{id:\"minecraft:diamond\",count:6}}] run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_cl1"])
    _add("w179_clear_item_tag_planks", 240, [
        "scoreboard objectives add w179_cl2 dummy",
        "clear {bot}",
        "give {bot} minecraft:oak_planks 3",
        "give {bot} minecraft:spruce_planks 4",
        "execute store result score #n w179_cl2 run clear {bot} #minecraft:planks",
    ], [
        ("n7", "execute if score #n w179_cl2 matches 7 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_cl2"])
    _add("w179_give_splits_over_64", 241, [
        "scoreboard objectives add w179_gv dummy",
        "clear {bot}",
        "give {bot} minecraft:cobblestone 100",
        "execute store result score #n w179_gv run clear {bot} minecraft:cobblestone 0",
    ], [
        ("n100", "execute if score #n w179_gv matches 100 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_gv"])
    _add("w179_enchant_over_max_level_fails", 242, [
        "scoreboard objectives add w179_ec0 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score #ok w179_ec0 run enchant {bot} minecraft:sharpness 6",
    ], [
        ("fail0", "execute if score #ok w179_ec0 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec0"])
    _add("w179_enchant_unenchantable_item_fails", 243, [
        "scoreboard objectives add w179_ec1 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:apple 1",
        "execute store success score #ok w179_ec1 run enchant {bot} minecraft:unbreaking 1",
    ], [
        ("fail0", "execute if score #ok w179_ec1 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec1"])
    _add("w179_enchant_empty_hand_fails", 244, [
        "scoreboard objectives add w179_ec2 dummy",
        "clear {bot}",
        "execute store success score #ok w179_ec2 run enchant {bot} minecraft:unbreaking 1",
    ], [
        ("fail0", "execute if score #ok w179_ec2 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w179_ec2"])
    _add("w179_enchant_bow_power_punch_flame", 245, [
        "scoreboard objectives add w179_ec3 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:bow 1",
        "execute store success score #a w179_ec3 run enchant {bot} minecraft:power 5",
        "execute store success score #b w179_ec3 run enchant {bot} minecraft:punch 2",
        "execute store success score #c w179_ec3 run enchant {bot} minecraft:flame 1",
    ], [
        ("a1", "execute if score #a w179_ec3 matches 1 run seed"),
        ("b1", "execute if score #b w179_ec3 matches 1 run seed"),
        ("c1", "execute if score #c w179_ec3 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec3"])
    _add("w179_enchant_crossbow_multishot_piercing_conflict", 246, [
        "scoreboard objectives add w179_ec4 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:crossbow 1",
        "enchant {bot} minecraft:multishot 1",
        "execute store success score #ok w179_ec4 run enchant {bot} minecraft:piercing 4",
    ], [
        ("fail0", "execute if score #ok w179_ec4 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec4"])
    _add("w179_enchant_trident_impaling_5", 247, [
        "scoreboard objectives add w179_ec5 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:trident 1",
        "execute store success score #ok w179_ec5 run enchant {bot} minecraft:impaling 5",
    ], [
        ("ok1", "execute if score #ok w179_ec5 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec5"])
    _add("w179_enchant_armor_soul_speed_boots", 248, [
        "scoreboard objectives add w179_ec6 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_boots 1",
        "execute store success score #ok w179_ec6 run enchant {bot} minecraft:soul_speed 3",
    ], [
        ("ok1", "execute if score #ok w179_ec6 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec6"])
    _add("w179_enchant_leggings_swift_sneak_3", 249, [
        "scoreboard objectives add w179_ec7 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_leggings 1",
        "execute store success score #ok w179_ec7 run enchant {bot} minecraft:swift_sneak 3",
    ], [
        ("ok1", "execute if score #ok w179_ec7 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w179_ec7"])
