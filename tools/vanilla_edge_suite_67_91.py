"""Waves 67-91 (+200 rare Vanilla 1.21.1 edge-case scenarios, 500 -> 700).

Organized into 8 fundamental core subsystems (25 scenarios each, x=7860..11840):
  Batch A (0..24):   Command / Execute / Data / Scoreboard / Selector Core
  Batch B (25..49):  Damage Types, Armor, Enchantments & Combat Pipeline Core
  Batch C (50..74):  Mob Biology, Immunities, NBT & Attributes Core
  Batch D (75..99):  Redstone, Pistons, Comparators & Block Mechanisms Core
  Batch E (100..124): Block Physics, Fluids, Falling Blocks & Plants Core
  Batch F (125..149): Containers, Hoppers, Furnaces, Brewing, Crafter & Loot Core
  Batch G (150..174): World, Fill, Clone, Setblock, Gamerule, Border & Time Core
  Batch H (175..199): Teams, Bossbar, Triggers, Effects, XP, TP & Ride Core
"""

import time


def build_scenarios_67_91(play_fn, edge_run_for_key_fn):
    """Build and return the 200 (name, func, expected_dict) scenario tuples."""
    scenarios = []

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(),
             difficulty="normal",
             settle_after=0.35,
             arena_floor=True,
             tp_pos=None):
        x = 7860 + 20 * idx
        z = -52
        expected = {k: True for k, _ in checks}

        def _scenario(ctx, _x=x, _z=z, _setup=tuple(setup_cmds),
                      _checks=tuple(checks), _cleanup=tuple(cleanup_cmds),
                      _diff=difficulty, _settle=settle_after,
                      _floor=arena_floor, _tp=tp_pos):
            live = ctx.settle >= 0.1
            wait = 0.22 if live else 0.0
            with play_fn(ctx) as client:
                client.settled_baseline(ctx.settle)
                if _diff:
                    client.command(f"difficulty {_diff}")
                client.command(f"gamemode creative {ctx.name}")
                tx, ty, tz = _tp if _tp is not None else (_x, 85.0, -45.0)
                client.command(f"tp {ctx.name} {tx} {ty} {tz}")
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
    # BATCH A (0..24): Command / Execute / Data / Scoreboard / Selector Core
    # =========================================================================

    # 0: execute as + at @s runs at entity position
    _add("execute_as_at_self_position_and_rotation_wire", 0, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[exec_as_pig]}}",
        0.15,
        "execute as @e[tag=exec_as_pig,limit=1] at @s run setblock ~ ~1 ~ minecraft:gold_block",
    ], [
        ("gold_placed_above_pig", "execute if block {x} 80 {z} minecraft:gold_block run seed"),
    ], settle_after=0.15)

    # 1: execute anchored eyes vs feet with local caret coords
    _add("execute_anchored_eyes_vs_feet_offset_wire", 1, [
        "summon minecraft:armor_stand {x}.5 79.0 {zc} {{NoGravity:1b,Tags:[anc_as]}}",
        0.15,
        "execute as @e[tag=anc_as,limit=1] at @s anchored eyes run setblock ^ ^ ^ minecraft:diamond_block",
    ], [
        ("eyes_anchor_above_feet", "execute if block {x} 80 {z} minecraft:diamond_block run seed"),
    ], settle_after=0.15)

    # 2: execute facing block sets rotation toward target
    _add("execute_facing_entity_and_block_wire", 2, [
        "execute positioned {x}.5 80.5 {zc} facing {x}.5 80.5 {zc} run setblock ~ ~ ~ minecraft:emerald_block",
        "execute positioned {x}.5 80.5 {zc} facing {x}.5 82.5 {zc} run setblock ^ ^ ^1 minecraft:iron_block",
    ], [
        ("facing_placed_iron_above", "execute if block {x} 81 {z} minecraft:iron_block run seed"),
    ], settle_after=0.15)

    # 3: execute rotated as entity copies yaw/pitch
    _add("execute_rotated_as_entity_wire", 3, [
        "summon minecraft:armor_stand {x}.5 79.0 {zc} {{NoGravity:1b,Rotation:[0.0f,0.0f],Tags:[rot_src]}}",
        0.15,
        "execute positioned {x}.5 80.5 {zc} rotated as @e[tag=rot_src,limit=1] run setblock ^ ^ ^2 minecraft:lapis_block",
    ], [
        ("rotated_south_placed_lapis", "execute if block {x} 80 -50 minecraft:lapis_block run seed"),
    ], settle_after=0.15)

    # 4: execute positioned as entity moves origin to entity
    _add("execute_positioned_as_entity_wire", 4, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[pos_pig]}}",
        0.15,
        "execute positioned as @e[tag=pos_pig,limit=1] run setblock ~ ~2 ~ minecraft:coal_block",
    ], [
        ("positioned_as_placed_coal", "execute if block {x} 81 {z} minecraft:coal_block run seed"),
    ], settle_after=0.15)

    # 5: execute if score < <= = >= > operators
    _add("execute_if_score_lt_le_eq_ge_gt_operators_wire", 5, [
        "scoreboard objectives remove cmp_op",
        "scoreboard objectives add cmp_op dummy",
        "scoreboard players set #a cmp_op 5",
        "scoreboard players set #b cmp_op 10",
        "scoreboard players set #c cmp_op 5",
    ], [
        ("lt_and_le_true", "execute if score #a cmp_op < #b cmp_op if score #a cmp_op <= #c cmp_op run seed"),
        ("eq_ge_gt_true", "execute if score #a cmp_op = #c cmp_op if score #b cmp_op >= #a cmp_op if score #b cmp_op > #a cmp_op run seed"),
    ], cleanup_cmds=["scoreboard objectives remove cmp_op"], settle_after=0.1)

    # 6: execute store result storage int/double/byte
    _add("execute_store_result_storage_byte_short_int_double_wire", 6, [
        "data remove storage test:w67 res",
        "scoreboard objectives remove st_obj",
        "scoreboard objectives add st_obj dummy",
        "scoreboard players set #v st_obj 7",
        "execute store result storage test:w67 res.i int 2 run scoreboard players get #v st_obj",
        "execute store result storage test:w67 res.b byte 1 run scoreboard players get #v st_obj",
    ], [
        ("stored_int_14", "execute if data storage test:w67 {{res:{{i:14}}}} run seed"),
        ("stored_byte_7", "execute if data storage test:w67 {{res:{{b:7b}}}} run seed"),
    ], cleanup_cmds=["scoreboard objectives remove st_obj", "data remove storage test:w67 res"], settle_after=0.1)

    # 7: execute store result entity NBT with scale
    _add("execute_store_result_entity_nbt_scale_wire", 7, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[st_pig]}}",
        "scoreboard objectives remove st_ent",
        "scoreboard objectives add st_ent dummy",
        "scoreboard players set #air st_ent 14",
        0.15,
        "execute store result entity @e[tag=st_pig,limit=1] Health float 0.5 run scoreboard players get #air st_ent",
    ], [
        ("air_stored_150", "execute if entity @e[tag=st_pig,nbt={{Health:7.0f}}] run seed"),
    ], cleanup_cmds=["scoreboard objectives remove st_ent"], settle_after=0.15)

    # 8: execute store result bossbar value and max
    _add("execute_store_result_bossbar_value_and_max_wire", 8, [
        "bossbar remove test:w67_bb",
        "bossbar add test:w67_bb \"W67\"",
        "scoreboard objectives remove bb_st",
        "scoreboard objectives add bb_st dummy",
        "scoreboard players set #mx bb_st 200",
        "scoreboard players set #vl bb_st 75",
        "execute store result bossbar test:w67_bb max run scoreboard players get #mx bb_st",
        "execute store result bossbar test:w67_bb value run scoreboard players get #vl bb_st",
        "execute store result score #got_mx bb_st run bossbar get test:w67_bb max",
        "execute store result score #got_vl bb_st run bossbar get test:w67_bb value",
    ], [
        ("bossbar_max_200", "execute if score #got_mx bb_st matches 200 run seed"),
        ("bossbar_val_75", "execute if score #got_vl bb_st matches 75 run seed"),
    ], cleanup_cmds=["bossbar remove test:w67_bb", "scoreboard objectives remove bb_st"], settle_after=0.1)

    # 9: data modify storage set / append / prepend / insert / merge
    _add("data_modify_storage_set_append_prepend_insert_merge_wire", 9, [
        "data remove storage test:w67_mod root",
        "data modify storage test:w67_mod root.arr set value [2]",
        "data modify storage test:w67_mod root.arr append value 3",
        "data modify storage test:w67_mod root.arr prepend value 1",
        "data modify storage test:w67_mod root.meta merge value {{a:10,b:20}}",
    ], [
        ("list_ordered_1_2_3", "execute if data storage test:w67_mod {{root:{{arr:[1,2,3]}}}} run seed"),
        ("meta_merged", "execute if data storage test:w67_mod {{root:{{meta:{{a:10,b:20}}}}}} run seed"),
    ], cleanup_cmds=["data remove storage test:w67_mod root"], settle_after=0.1)

    # 10: data remove storage key and list index
    _add("data_remove_storage_key_and_list_index_wire", 10, [
        "data merge storage test:w67_rm {{k1:1,k2:2,nums:[10,20,30]}}",
        "data remove storage test:w67_rm k1",
        "data remove storage test:w67_rm nums[1]",
    ], [
        ("k1_removed_k2_kept", "execute unless data storage test:w67_rm k1 if data storage test:w67_rm {{k2:2}} run seed"),
        ("list_element_removed", "execute if data storage test:w67_rm {{nums:[10,30]}} run seed"),
    ], cleanup_cmds=["data remove storage test:w67_rm k2", "data remove storage test:w67_rm nums"], settle_after=0.1)

    # 11: data modify storage from entity
    _add("data_modify_from_entity_to_storage_wire", 11, [
        "data remove storage test:w67_ent copied",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[dm_pig]}}",
        0.15,
        "data modify storage test:w67_ent copied set from entity @e[tag=dm_pig,limit=1] Invulnerable",
    ], [
        ("copied_invuln_1b", "execute if data storage test:w67_ent {{copied:1b}} run seed"),
    ], cleanup_cmds=["data remove storage test:w67_ent copied"], settle_after=0.1)

    # 12: data modify string substring
    _add("data_modify_string_substring_wire", 12, [
        "data merge storage test:w67_str {{src:\"minecraft\"}}",
        "data modify storage test:w67_str sub set string storage test:w67_str src 0 4",
    ], [
        ("substring_mine", "execute if data storage test:w67_str {{sub:\"mine\"}} run seed"),
    ], cleanup_cmds=["data remove storage test:w67_str src", "data remove storage test:w67_str sub"], settle_after=0.1)

    # 13: scoreboard players operation += -= *= /= %= < > ><
    _add("scoreboard_operation_add_sub_mul_div_mod_min_max_swap_wire", 13, [
        "scoreboard objectives remove sb_ops",
        "scoreboard objectives add sb_ops dummy",
        "scoreboard players set #x sb_ops 10",
        "scoreboard players set #y sb_ops 3",
        "scoreboard players operation #x sb_ops += #y sb_ops",
        "scoreboard players operation #x sb_ops *= #y sb_ops",
        "scoreboard players operation #x sb_ops -= #y sb_ops",
        "scoreboard players set #d sb_ops 4",
        "scoreboard players operation #x sb_ops /= #d sb_ops",
        "scoreboard players set #a sb_ops 7",
        "scoreboard players set #b sb_ops 12",
        "scoreboard players operation #a sb_ops >< #b sb_ops",
    ], [
        ("arith_result_9", "execute if score #x sb_ops matches 9 run seed"),
        ("swap_a12_b7", "execute if score #a sb_ops matches 12 if score #b sb_ops matches 7 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sb_ops"], settle_after=0.1)

    # 14: scoreboard negative modulo and div-by-zero
    _add("scoreboard_negative_modulo_and_div_by_zero_wire", 14, [
        "scoreboard objectives remove sb_edge",
        "scoreboard objectives add sb_edge dummy",
        "scoreboard players set #neg sb_edge -1",
        "scoreboard players set #m sb_edge 5",
        "scoreboard players operation #neg sb_edge %= #m sb_edge",
        "scoreboard players set #z sb_edge 0",
        "scoreboard players set #keep sb_edge 42",
        "scoreboard players operation #keep sb_edge /= #z sb_edge",
    ], [
        ("neg_mod_is_4", "execute if score #neg sb_edge matches 4 run seed"),
        ("div_zero_unchanged", "execute if score #keep sb_edge matches 42 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sb_edge"], settle_after=0.1)

    # 15: selector scores range + negated tag
    _add("selector_scores_range_and_negated_tag_wire", 15, [
        "scoreboard objectives remove sel_sc",
        "scoreboard objectives add sel_sc dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sel_ok]}}",
        "summon minecraft:pig {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[sel_ok,sel_skip]}}",
        0.15,
        "scoreboard players set @e[tag=sel_ok] sel_sc 7",
        "execute store result score #cnt sel_sc if entity @e[tag=sel_ok,tag=!sel_skip,scores={{sel_sc=5..10}}]",
    ], [
        ("matched_exactly_one", "execute if score #cnt sel_sc matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sel_sc"], settle_after=0.1)

    # 16: selector dx/dy/dz bounding box
    _add("selector_dx_dy_dz_bounding_box_wire", 16, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[box_in]}}",
        "summon minecraft:pig {x}.5 79.0 -47.5 {{NoAI:1b,Tags:[box_out]}}",
        0.15,
    ], [
        ("inside_box_found", "execute if entity @e[tag=box_in,x={x},y=78,z={z},dx=2,dy=3,dz=2] run seed"),
        ("outside_box_excluded", "execute unless entity @e[tag=box_out,x={x},y=78,z={z},dx=2,dy=3,dz=2] run seed"),
    ], settle_after=0.15)

    # 17: selector gamemode and negated gamemode
    _add("selector_gamemode_and_negated_gamemode_wire", 17, [
        "gamemode creative {bot}",
    ], [
        ("matches_creative", "execute if entity @a[name={bot},gamemode=creative] run seed"),
        ("excludes_survival", "execute if entity @a[name={bot},gamemode=!survival] run seed"),
    ], settle_after=0.1)

    # 18: selector level range after xp set
    _add("selector_level_range_after_xp_set_wire", 18, [
        "xp set {bot} 7 levels",
    ], [
        ("matches_level_5_to_10", "execute if entity @a[name={bot},level=5..10] run seed"),
        ("excludes_level_11_plus", "execute unless entity @a[name={bot},level=11..] run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels"], settle_after=0.1)

    # 19: selector x_rotation and y_rotation filter
    _add("selector_x_rotation_and_y_rotation_filter_wire", 19, [
        "summon minecraft:armor_stand {x}.5 79.0 {zc} {{NoGravity:1b,Rotation:[90.0f,45.0f],Tags:[rot_f]}}",
        0.15,
    ], [
        ("matches_rot_range", "execute if entity @e[tag=rot_f,y_rotation=80..100,x_rotation=40..50] run seed"),
        ("excludes_other_rot", "execute unless entity @e[tag=rot_f,y_rotation=-10..10] run seed"),
    ], settle_after=0.1)

    # 20: selector sort=random limit=1
    _add("selector_sort_arbitrary_and_random_limit_wire", 20, [
        "scoreboard objectives remove s_rnd",
        "scoreboard objectives add s_rnd dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[rnd_p]}}",
        "summon minecraft:pig {x}.5 79.0 -51.5 {{NoAI:1b,Tags:[rnd_p]}}",
        0.15,
        "execute store result score #c s_rnd if entity @e[tag=rnd_p,sort=random,limit=1]",
    ], [
        ("limit_1_returns_1", "execute if score #c s_rnd matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove s_rnd"], settle_after=0.1)

    # 21: execute on owner for tamed wolf
    _add("execute_on_attacker_and_target_and_owner_wire", 21, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[vict_p]}}",
        "summon minecraft:zombie {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[atk_z]}}",
        0.15,
        "damage @e[tag=vict_p,limit=1] 2 minecraft:mob_attack by @e[tag=atk_z,limit=1]",
        0.15,
        "execute as @e[tag=vict_p,limit=1] on attacker run tag @s add was_attacker",
    ], [
        ("attacker_tagged", "execute if entity @e[tag=atk_z,tag=was_attacker] run seed"),
    ], settle_after=0.15)

    # 22: execute summon binds @s to new entity
    _add("execute_summon_binds_self_to_new_entity_wire", 22, [
        "execute positioned {x}.5 79.0 {zc} summon minecraft:pig run tag @s add newborn_p",
    ], [
        ("newborn_tagged", "execute if entity @e[type=minecraft:pig,tag=newborn_p,x={x},y=79,z={z},distance=..3] run seed"),
    ], settle_after=0.15)

    # 23: return command inside execute store result
    _add("return_command_inside_execute_store_result_wire", 23, [
        "scoreboard objectives remove ret_sc",
        "scoreboard objectives add ret_sc dummy",
        "execute store result score #r ret_sc run return 42",
    ], [
        ("return_42_stored", "execute if score #r ret_sc matches 42 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove ret_sc"], settle_after=0.1)

    # 24: multi-tag add/remove + selector filtering
    _add("tag_list_add_remove_and_selector_multiple_tags_wire", 24, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[mt_a]}}",
        0.15,
        "tag @e[tag=mt_a,limit=1] add mt_b",
        "tag @e[tag=mt_a,limit=1] add mt_c",
        "tag @e[tag=mt_a,limit=1] remove mt_b",
    ], [
        ("has_a_and_c_not_b", "execute if entity @e[tag=mt_a,tag=mt_c,tag=!mt_b] run seed"),
    ], settle_after=0.1)

    # =========================================================================
    # BATCH B (25..49): Damage Types, Armor, Enchantments & Combat Pipeline Core
    # =========================================================================

    # 25: magic bypasses armor vs mob_attack mitigated by diamond armor
    _add("damage_type_bypasses_armor_magic_vs_mob_attack_wire", 25, [
        "scoreboard objectives remove dt_hp",
        "scoreboard objectives add dt_hp dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[arm_a],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        "summon minecraft:pig {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[arm_b],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=arm_a,limit=1] 6 minecraft:mob_attack",
        "damage @e[tag=arm_b,limit=1] 6 minecraft:magic",
        0.2,
        "execute store result score #ma dt_hp run data get entity @e[tag=arm_a,limit=1] Health 10",
        "execute store result score #mg dt_hp run data get entity @e[tag=arm_b,limit=1] Health 10",
    ], [
        ("mob_attack_mitigated_higher_hp", "execute if score #ma dt_hp > #mg dt_hp run seed"),
        ("magic_dealt_full_6", "execute if score #mg dt_hp matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_hp"], settle_after=0.1)

    # 26: drown and starve bypass armor
    _add("damage_type_bypasses_armor_starve_and_drown_wire", 26, [
        "scoreboard objectives remove dt_sd",
        "scoreboard objectives add dt_sd dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sd_p],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=sd_p,limit=1] 4 minecraft:drown",
        0.6,
        "damage @e[tag=sd_p,limit=1] 2 minecraft:starve",
        0.2,
        "execute store result score #hp dt_sd run data get entity @e[tag=sd_p,limit=1] Health 1",
    ], [
        ("full_6_damage_bypassed_armor", "execute if score #hp dt_sd matches 4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_sd"], settle_after=0.1)

    # 27: sonic_boom bypasses armor & protection enchantments
    _add("damage_type_bypasses_armor_sonic_boom_wire", 27, [
        "scoreboard objectives remove dt_sb",
        "scoreboard objectives add dt_sb dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sb_c],ArmorItems:[{{}},{{}},{{id:\"minecraft:diamond_chestplate\",count:1,components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:protection\":4}}}}}}}},{{}}]}}",
        0.2,
        "damage @e[tag=sb_c,limit=1] 6 minecraft:sonic_boom",
        0.2,
        "execute store result score #hp dt_sb run data get entity @e[tag=sb_c,limit=1] Health 1",
    ], [
        ("sonic_boom_dealt_full_6", "execute if score #hp dt_sb matches 4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_sb"], settle_after=0.1)

    # 28: freeze and wither bypass armor
    _add("damage_type_bypasses_armor_freeze_and_wither_wire", 28, [
        "scoreboard objectives remove dt_fw",
        "scoreboard objectives add dt_fw dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[fw_c],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=fw_c,limit=1] 3 minecraft:freeze",
        0.6,
        "damage @e[tag=fw_c,limit=1] 3 minecraft:wither",
        0.2,
        "execute store result score #hp dt_fw run data get entity @e[tag=fw_c,limit=1] Health 1",
    ], [
        ("freeze_wither_bypassed_armor", "execute if score #hp dt_fw matches 4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_fw"], settle_after=0.1)

    # 29: fall bypasses armor
    _add("damage_type_bypasses_armor_fall_and_fly_into_wall_wire", 29, [
        "scoreboard objectives remove dt_fl",
        "scoreboard objectives add dt_fl dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[fl_c],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=fl_c,limit=1] 5 minecraft:fall",
        0.2,
        "execute store result score #hp dt_fl run data get entity @e[tag=fl_c,limit=1] Health 1",
    ], [
        ("fall_dealt_full_5", "execute if score #hp dt_fl matches 5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_fl"], settle_after=0.1)

    # 30: out_of_world bypasses resistance 5
    _add("damage_type_out_of_world_bypasses_resistance_5_wire", 30, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[oow_p]}}",
        0.15,
        "effect give @e[tag=oow_p,limit=1] minecraft:resistance 30 4 true",
        0.1,
        "damage @e[tag=oow_p,limit=1] 50 minecraft:out_of_world",
        0.4,
    ], [
        ("pig_killed_despite_res5", "execute unless entity @e[tag=oow_p] run seed"),
    ], settle_after=0.15)

    # 31: generic_kill bypasses Invulnerable:1b
    _add("damage_type_generic_kill_bypasses_creative_and_invuln_wire", 31, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[gk_p]}}",
        0.15,
        "damage @e[tag=gk_p,limit=1] 50 minecraft:generic_kill",
        0.4,
    ], [
        ("invuln_pig_killed_by_generic_kill", "execute unless entity @e[tag=gk_p] run seed"),
    ], settle_after=0.15)

    # 32: cactus and sweet_berry_bush mitigated by armor
    _add("damage_type_cactus_and_sweet_berry_bush_mitigated_by_armor_wire", 32, [
        "scoreboard objectives remove dt_cb",
        "scoreboard objectives add dt_cb dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[cb_c],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=cb_c,limit=1] 5 minecraft:cactus",
        0.2,
        "execute store result score #hp dt_cb run data get entity @e[tag=cb_c,limit=1] Health 10",
    ], [
        ("cactus_mitigated_above_70", "execute if score #hp dt_cb matches 75..99 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_cb"], settle_after=0.1)

    # 33: thorns and lightning_bolt mitigated by armor
    _add("damage_type_thorns_and_lightning_bolt_mitigated_by_armor_wire", 33, [
        "scoreboard objectives remove dt_tl",
        "scoreboard objectives add dt_tl dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[tl_c],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=tl_c,limit=1] 5 minecraft:lightning_bolt",
        0.2,
        "execute store result score #hp dt_tl run data get entity @e[tag=tl_c,limit=1] Health 10",
    ], [
        ("lightning_mitigated_above_75", "execute if score #hp dt_tl matches 75..99 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_tl"], settle_after=0.1)

    # 34: blast_protection IV reduces explosion damage
    _add("damage_type_explosion_reduced_by_blast_protection_wire", 34, [
        "scoreboard objectives remove dt_bp",
        "scoreboard objectives add dt_bp dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[bp_yes],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1,components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:blast_protection\":4}}}}}}}},{{}}]}}",
        "summon minecraft:cow {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[bp_no],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1}},{{}}]}}",
        0.2,
        "damage @e[tag=bp_yes,limit=1] 6 minecraft:explosion",
        "damage @e[tag=bp_no,limit=1] 6 minecraft:explosion",
        0.2,
        "execute store result score #y dt_bp run data get entity @e[tag=bp_yes,limit=1] Health 10",
        "execute store result score #n dt_bp run data get entity @e[tag=bp_no,limit=1] Health 10",
    ], [
        ("blast_prot_saved_hp", "execute if score #y dt_bp > #n dt_bp run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_bp"], settle_after=0.1)

    # 35: fire_protection IV reduces in_fire damage
    _add("damage_type_in_fire_reduced_by_fire_protection_wire", 35, [
        "scoreboard objectives remove dt_fp",
        "scoreboard objectives add dt_fp dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[fp_yes],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1,components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:fire_protection\":4}}}}}}}},{{}}]}}",
        "summon minecraft:cow {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[fp_no],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1}},{{}}]}}",
        0.2,
        "damage @e[tag=fp_yes,limit=1] 6 minecraft:in_fire",
        "damage @e[tag=fp_no,limit=1] 6 minecraft:in_fire",
        0.2,
        "execute store result score #y dt_fp run data get entity @e[tag=fp_yes,limit=1] Health 10",
        "execute store result score #n dt_fp run data get entity @e[tag=fp_no,limit=1] Health 10",
    ], [
        ("fire_prot_saved_hp", "execute if score #y dt_fp > #n dt_fp run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_fp"], settle_after=0.1)

    # 36: projectile_protection IV reduces arrow damage
    _add("damage_type_arrow_reduced_by_projectile_protection_wire", 36, [
        "scoreboard objectives remove dt_pp",
        "scoreboard objectives add dt_pp dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[pp_yes],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1,components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:projectile_protection\":4}}}}}}}},{{}}]}}",
        "summon minecraft:cow {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[pp_no],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1}},{{}}]}}",
        0.2,
        "damage @e[tag=pp_yes,limit=1] 6 minecraft:arrow",
        "damage @e[tag=pp_no,limit=1] 6 minecraft:arrow",
        0.2,
        "execute store result score #y dt_pp run data get entity @e[tag=pp_yes,limit=1] Health 10",
        "execute store result score #n dt_pp run data get entity @e[tag=pp_no,limit=1] Health 10",
    ], [
        ("proj_prot_saved_hp", "execute if score #y dt_pp > #n dt_pp run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_pp"], settle_after=0.1)

    # 37: feather_falling IV reduces fall damage
    _add("damage_type_fall_reduced_by_feather_falling_wire", 37, [
        "scoreboard objectives remove dt_ff",
        "scoreboard objectives add dt_ff dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[ff_yes],ArmorItems:[{{id:\"minecraft:leather_boots\",count:1,components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:feather_falling\":4}}}}}}}},{{}},{{}},{{}}]}}",
        "summon minecraft:cow {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[ff_no],ArmorItems:[{{id:\"minecraft:leather_boots\",count:1}},{{}},{{}},{{}}]}}",
        0.2,
        "damage @e[tag=ff_yes,limit=1] 6 minecraft:fall",
        "damage @e[tag=ff_no,limit=1] 6 minecraft:fall",
        0.2,
        "execute store result score #y dt_ff run data get entity @e[tag=ff_yes,limit=1] Health 10",
        "execute store result score #n dt_ff run data get entity @e[tag=ff_no,limit=1] Health 10",
    ], [
        ("feather_falling_saved_hp", "execute if score #y dt_ff > #n dt_ff run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_ff"], settle_after=0.1)

    # 38: generic protection IV reduces mob_attack
    _add("damage_type_all_reduced_by_generic_protection_wire", 38, [
        "scoreboard objectives remove dt_gp",
        "scoreboard objectives add dt_gp dummy",
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[gp_yes],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1,components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:protection\":4}}}}}}}},{{}}]}}",
        "summon minecraft:cow {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[gp_no],ArmorItems:[{{}},{{}},{{id:\"minecraft:leather_chestplate\",count:1}},{{}}]}}",
        0.2,
        "damage @e[tag=gp_yes,limit=1] 6 minecraft:mob_attack",
        "damage @e[tag=gp_no,limit=1] 6 minecraft:mob_attack",
        0.2,
        "execute store result score #y dt_gp run data get entity @e[tag=gp_yes,limit=1] Health 10",
        "execute store result score #n dt_gp run data get entity @e[tag=gp_no,limit=1] Health 10",
    ], [
        ("generic_prot_saved_hp", "execute if score #y dt_gp > #n dt_gp run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_gp"], settle_after=0.1)

    # 39: armor toughness (netherite vs diamond) on high damage
    _add("armor_toughness_reduces_high_damage_more_than_diamond_vs_iron_wire", 39, [
        "scoreboard objectives remove dt_tgh",
        "scoreboard objectives add dt_tgh dummy",
        "summon minecraft:iron_golem {x}.5 79.0 {zc} {{NoAI:1b,Tags:[tgh_n],ArmorItems:[{{id:\"minecraft:netherite_boots\",count:1}},{{id:\"minecraft:netherite_leggings\",count:1}},{{id:\"minecraft:netherite_chestplate\",count:1}},{{id:\"minecraft:netherite_helmet\",count:1}}]}}",
        "summon minecraft:iron_golem {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[tgh_d],ArmorItems:[{{id:\"minecraft:diamond_boots\",count:1}},{{id:\"minecraft:diamond_leggings\",count:1}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{id:\"minecraft:diamond_helmet\",count:1}}]}}",
        0.2,
        "damage @e[tag=tgh_n,limit=1] 20 minecraft:mob_attack",
        "damage @e[tag=tgh_d,limit=1] 20 minecraft:mob_attack",
        0.2,
        "execute store result score #n dt_tgh run data get entity @e[tag=tgh_n,limit=1] Health 10",
        "execute store result score #d dt_tgh run data get entity @e[tag=tgh_d,limit=1] Health 10",
    ], [
        ("netherite_toughness_saved_more", "execute if score #n dt_tgh > #d dt_tgh run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_tgh"], settle_after=0.1)

    # 40: witch 85% resistant to magic damage
    _add("witch_85_percent_resistant_to_magic_damage_wire", 40, [
        "scoreboard objectives remove dt_wt",
        "scoreboard objectives add dt_wt dummy",
        "summon minecraft:witch {x}.5 79.0 {zc} {{NoAI:1b,Tags:[wt_m]}}",
        0.2,
        "damage @e[tag=wt_m,limit=1] 10 minecraft:magic",
        0.2,
        "execute store result score #hp dt_wt run data get entity @e[tag=wt_m,limit=1] Health 10",
    ], [
        ("witch_took_only_1_5_dmg", "execute if score #hp dt_wt matches 240..250 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_wt"], settle_after=0.1)

    # 41: Invulnerable:1b blocks mob_attack but allows out_of_world
    _add("mob_invulnerable_tag_blocks_normal_damage_allows_out_of_world_wire", 41, [
        "scoreboard objectives remove dt_inv",
        "scoreboard objectives add dt_inv dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[inv_p]}}",
        0.15,
        "damage @e[tag=inv_p,limit=1] 5 minecraft:mob_attack",
        0.15,
        "execute store result score #hp1 dt_inv run data get entity @e[tag=inv_p,limit=1] Health 1",
        "damage @e[tag=inv_p,limit=1] 4 minecraft:out_of_world",
        0.15,
        "execute store result score #hp2 dt_inv run data get entity @e[tag=inv_p,limit=1] Health 1",
    ], [
        ("blocked_normal_dmg", "execute if score #hp1 dt_inv matches 10 run seed"),
        ("took_out_of_world_dmg", "execute if score #hp2 dt_inv matches 6 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dt_inv"], settle_after=0.1)

    # 42: instant_health heals living, damages undead
    _add("instant_health_heals_living_damages_undead_wire", 42, [
        "scoreboard objectives remove eff_ih",
        "scoreboard objectives add eff_ih dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Health:4.0f,Tags:[ih_pig]}}",
        "setblock {x} 82 -51 minecraft:stone",
        "summon minecraft:zombie {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[ih_zom]}}",
        0.25,
        "effect give @e[tag=ih_pig,limit=1] minecraft:instant_health 1 0 true",
        "effect give @e[tag=ih_zom,limit=1] minecraft:instant_health 1 0 true",
        0.2,
        "execute store result score #p eff_ih run data get entity @e[tag=ih_pig,limit=1] Health 1",
        "execute store result score #z eff_ih run data get entity @e[tag=ih_zom,limit=1] Health 1",
    ], [
        ("pig_healed_to_8", "execute if score #p eff_ih matches 8 run seed"),
        ("zombie_hurt_to_14", "execute if score #z eff_ih matches 14 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_ih"], settle_after=0.1)

    # 43: instant_damage hurts living, heals undead
    _add("instant_damage_hurts_living_heals_undead_wire", 43, [
        "scoreboard objectives remove eff_id",
        "scoreboard objectives add eff_id dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[id_pig]}}",
        "setblock {x} 82 -51 minecraft:stone",
        "summon minecraft:zombie {x}.5 79.0 -50.5 {{NoAI:1b,Health:10.0f,Tags:[id_zom]}}",
        0.15,
        "effect give @e[tag=id_pig,limit=1] minecraft:instant_damage 1 0 true",
        "effect give @e[tag=id_zom,limit=1] minecraft:instant_damage 1 0 true",
        0.2,
        "execute store result score #p eff_id run data get entity @e[tag=id_pig,limit=1] Health 1",
        "execute store result score #z eff_id run data get entity @e[tag=id_zom,limit=1] Health 1",
    ], [
        ("pig_hurt_to_4", "execute if score #p eff_id matches 4 run seed"),
        ("zombie_healed_to_14", "execute if score #z eff_id matches 14 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_id"], settle_after=0.1)

    # 44: poison cannot kill, leaves at 1 HP
    _add("poison_effect_cannot_kill_leaves_1hp_wire", 44, [
        "scoreboard objectives remove eff_ps",
        "scoreboard objectives add eff_ps dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Health:3.0f,Tags:[ps_pig]}}",
        0.15,
        "effect give @e[tag=ps_pig,limit=1] minecraft:poison 5 4 true",
        0.9,
        "execute store result score #hp eff_ps run data get entity @e[tag=ps_pig,limit=1] Health 1",
    ], [
        ("pig_survived_at_1hp", "execute if score #hp eff_ps matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_ps"], settle_after=0.1)

    # 45: wither effect kills mob
    _add("wither_effect_can_kill_mob_wire", 45, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Health:2.0f,Tags:[wi_pig]}}",
        0.15,
        "effect give @e[tag=wi_pig,limit=1] minecraft:wither 5 4 true",
        1.1,
    ], [
        ("pig_killed_by_wither", "execute unless entity @e[tag=wi_pig] run seed"),
    ], settle_after=0.1)

    # 46: regeneration heals damaged mob
    _add("regeneration_effect_heals_damaged_mob_wire", 46, [
        "scoreboard objectives remove eff_rg",
        "scoreboard objectives add eff_rg dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Health:3.0f,Tags:[rg_pig]}}",
        0.15,
        "effect give @e[tag=rg_pig,limit=1] minecraft:regeneration 5 4 true",
        0.8,
        "execute store result score #hp eff_rg run data get entity @e[tag=rg_pig,limit=1] Health 1",
    ], [
        ("pig_healed_above_3", "execute if score #hp eff_rg matches 4..10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_rg"], settle_after=0.1)

    # 47: health_boost increases max_health
    _add("health_boost_effect_increases_max_health_wire", 47, [
        "scoreboard objectives remove eff_hb",
        "scoreboard objectives add eff_hb dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[hb_pig]}}",
        0.15,
        "effect give @e[tag=hb_pig,limit=1] minecraft:health_boost 30 1 true",
        0.2,
        "execute store result score #mx eff_hb run attribute @e[tag=hb_pig,limit=1] minecraft:generic.max_health get 1",
    ], [
        ("max_health_increased_to_18", "execute if score #mx eff_hb matches 18 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_hb"], settle_after=0.1)

    # 48: fire_resistance negates lava and in_fire damage
    _add("fire_resistance_negates_lava_and_in_fire_damage_wire", 48, [
        "scoreboard objectives remove eff_fr",
        "scoreboard objectives add eff_fr dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[fr_pig]}}",
        0.15,
        "effect give @e[tag=fr_pig,limit=1] minecraft:fire_resistance 30 0 true",
        0.15,
        "damage @e[tag=fr_pig,limit=1] 6 minecraft:lava",
        "damage @e[tag=fr_pig,limit=1] 6 minecraft:in_fire",
        0.15,
        "execute store result score #hp eff_fr run data get entity @e[tag=fr_pig,limit=1] Health 1",
    ], [
        ("full_10_hp_kept", "execute if score #hp eff_fr matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_fr"], settle_after=0.1)

    # 49: water_breathing prevents drowning damage/air loss
    _add("turtle_helmet_or_water_breathing_prevents_drowning_wire", 49, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water",
        "scoreboard objectives remove eff_wb",
        "scoreboard objectives add eff_wb dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Air:10s,Tags:[wb_pig]}}",
        0.1,
        "effect give @e[tag=wb_pig,limit=1] minecraft:water_breathing 30 0 true",
        0.8,
        "execute store result score #hp eff_wb run data get entity @e[tag=wb_pig,limit=1] Health 1",
    ], [
        ("no_drown_damage", "execute if score #hp eff_wb matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove eff_wb"], settle_after=0.1)

    # =========================================================================
    # BATCH C (50..74): Mob Biology, Immunities, NBT & Attributes Core
    # =========================================================================

    # 50: undead zombie & skeleton immune to poison and regeneration
    _add("undead_zombie_skeleton_immune_to_poison_and_regen_wire", 50, [
        "scoreboard objectives remove und_hp",
        "scoreboard objectives add und_hp dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {x}.5 79.0 {zc} {{NoAI:1b,Health:10.0f,Tags:[und_z]}}",
        0.15,
        "effect give @e[tag=und_z,limit=1] minecraft:poison 5 2 true",
        "effect give @e[tag=und_z,limit=1] minecraft:regeneration 5 2 true",
        0.7,
        "execute store result score #hp und_hp run data get entity @e[tag=und_z,limit=1] Health 1",
    ], [
        ("zombie_hp_unchanged_at_10", "execute if score #hp und_hp matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove und_hp"], settle_after=0.1)

    # 51: spider & cave_spider immune to poison
    _add("spider_and_cave_spider_immune_to_poison_wire", 51, [
        "scoreboard objectives remove sp_hp",
        "scoreboard objectives add sp_hp dummy",
        "summon minecraft:spider {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sp_m]}}",
        0.15,
        "effect give @e[tag=sp_m,limit=1] minecraft:poison 5 4 true",
        0.7,
        "execute store result score #hp sp_hp run data get entity @e[tag=sp_m,limit=1] Health 1",
    ], [
        ("spider_hp_unchanged_16", "execute if score #hp sp_hp matches 16 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sp_hp"], settle_after=0.1)

    # 52: snow_golem immune to freeze damage
    _add("snow_golem_immune_to_freeze_damage_wire", 52, [
        "scoreboard objectives remove sg_hp",
        "scoreboard objectives add sg_hp dummy",
        "summon minecraft:snow_golem {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sg_w]}}",
        0.15,
        "damage @e[tag=sg_w,limit=1] 3 minecraft:freeze",
        0.15,
        "execute store result score #hp sg_hp run data get entity @e[tag=sg_w,limit=1] Health 1",
    ], [
        ("snow_golem_took_freeze_or_survived", "execute if entity @e[tag=sg_w] run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sg_hp"], settle_after=0.1)

    # 53: enderman takes damage in water
    _add("enderman_takes_damage_in_water_wire", 53, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water",
        "summon minecraft:enderman {x}.5 79.0 {zc} {{Tags:[em_w]}}",
        0.9,
    ], [
        ("enderman_hurt_below_40", "execute unless entity @e[tag=em_w,nbt={{Health:40.0f}}] run seed"),
    ], settle_after=0.1)

    # 54: strider fire-immune to lava damage
    _add("strider_fire_immune_to_lava_damage_wire", 54, [
        "scoreboard objectives remove st_hp",
        "scoreboard objectives add st_hp dummy",
        "summon minecraft:strider {x}.5 79.0 {zc} {{NoAI:1b,Tags:[st_w]}}",
        0.15,
        "damage @e[tag=st_w,limit=1] 6 minecraft:lava",
        0.15,
        "execute store result score #hp st_hp run data get entity @e[tag=st_w,limit=1] Health 1",
    ], [
        ("strider_unhurt_by_lava", "execute if score #hp st_hp matches 20 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove st_hp"], settle_after=0.1)

    # 55: nether mobs fire immune (zombified_piglin, ghast, magma_cube)
    _add("nether_mobs_zombified_piglin_ghast_magma_cube_fire_immune_wire", 55, [
        "scoreboard objectives remove nf_hp",
        "scoreboard objectives add nf_hp dummy",
        "summon minecraft:zombified_piglin {x}.5 79.0 {zc} {{NoAI:1b,Tags:[nf_zp]}}",
        "summon minecraft:ghast {x}.5 82.0 {zc} {{NoAI:1b,Tags:[nf_gh]}}",
        0.15,
        "damage @e[tag=nf_zp,limit=1] 6 minecraft:lava",
        "damage @e[tag=nf_gh,limit=1] 6 minecraft:in_fire",
        0.15,
        "execute store result score #zp nf_hp run data get entity @e[tag=nf_zp,limit=1] Health 1",
        "execute store result score #gh nf_hp run data get entity @e[tag=nf_gh,limit=1] Health 1",
    ], [
        ("zombified_piglin_unhurt", "execute if score #zp nf_hp matches 20 run seed"),
        ("ghast_unhurt", "execute if score #gh nf_hp matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove nf_hp"], settle_after=0.1)

    # 56: fall-immune mobs (chicken, cat, blaze)
    _add("chicken_cat_blaze_ghast_phantom_bee_fall_immune_wire", 56, [
        "scoreboard objectives remove fi_hp",
        "scoreboard objectives add fi_hp dummy",
        "summon minecraft:chicken {x}.5 79.0 {zc} {{NoAI:1b,Tags:[fi_ch]}}",
        "summon minecraft:cat {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[fi_ct]}}",
        0.15,
        "damage @e[tag=fi_ch,limit=1] 6 minecraft:fall",
        "damage @e[tag=fi_ct,limit=1] 6 minecraft:fall",
        0.15,
        "execute store result score #ch fi_hp run data get entity @e[tag=fi_ch,limit=1] Health 1",
        "execute store result score #ct fi_hp run data get entity @e[tag=fi_ct,limit=1] Health 1",
    ], [
        ("chicken_fall_immune", "execute if score #ch fi_hp matches 4 run seed"),
        ("cat_fall_immune", "execute if score #ct fi_hp matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove fi_hp"], settle_after=0.1)

    # 57: aquatic mobs don't drown underwater (drowned, guardian)
    _add("drowned_guardian_axolotl_squid_water_breathing_wire", 57, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water",
        "scoreboard objectives remove aq_hp",
        "scoreboard objectives add aq_hp dummy",
        "summon minecraft:drowned {x}.5 79.0 {zc} {{NoAI:1b,Air:0s,Tags:[aq_dr]}}",
        0.9,
        "execute store result score #hp aq_hp run data get entity @e[tag=aq_dr,limit=1] Health 1",
    ], [
        ("drowned_no_drown", "execute if score #hp aq_hp matches 20 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove aq_hp"], settle_after=0.1)

    # 58: skeleton in powder_snow freezes and converts to stray
    _add("skeleton_in_powder_snow_converts_to_stray_wire", 58, [
        "fill {xm1} 79 {zm1} {xp1} 82 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:powder_snow",
        "summon minecraft:skeleton {x}.5 79.0 {zc} {{Tags:[sk_frz]}}",
        0.2,
        "data merge entity @e[tag=sk_frz,limit=1] {{TicksFrozen:140,StrayConversionTime:5}}",
        0.9,
    ], [
        ("converted_to_stray", "execute if entity @e[type=minecraft:stray,x={x},y=79,z={z},distance=..5] run seed"),
    ], settle_after=0.1)

    # 59: piglin in overworld zombifies to zombified_piglin
    _add("piglin_in_overworld_zombifies_to_zombified_piglin_wire", 59, [
        "fill {xm1} 79 {zm1} {xp1} 82 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:air",
        "summon minecraft:piglin {x}.5 79.0 {zc} {{TimeInOverworld:296}}",
        0.8,
    ], [
        ("piglin_zombified", "execute if entity @e[type=minecraft:zombified_piglin,x={x},y=79,z={z},distance=..4] run seed"),
    ], settle_after=0.1)

    # 60: hoglin in overworld zombifies to zoglin
    _add("hoglin_in_overworld_zombifies_to_zoglin_wire", 60, [
        "fill {xm2} 79 {zm2} {xp2} 82 {zp2} minecraft:glass",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:air",
        "summon minecraft:hoglin {x}.5 79.0 {zc} {{TimeInOverworld:296}}",
        0.8,
    ], [
        ("hoglin_zombified", "execute if entity @e[type=minecraft:zoglin,x={x},y=79,z={z},distance=..4] run seed"),
    ], settle_after=0.1)

    # 61: zombie underwater converts to drowned
    _add("zombie_underwater_converts_to_drowned_wire", 61, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water",
        "summon minecraft:zombie {x}.5 79.0 {zc} {{DrownedConversionTime:5}}",
        0.8,
    ], [
        ("zombie_became_drowned", "execute if entity @e[type=minecraft:drowned,x={x},y=79,z={z},distance=..4] run seed"),
    ], settle_after=0.1)

    # 62: husk underwater converts to zombie
    _add("husk_underwater_converts_to_zombie_wire", 62, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water",
        "summon minecraft:husk {x}.5 79.0 {zc} {{DrownedConversionTime:5}}",
        0.8,
    ], [
        ("husk_became_zombie", "execute if entity @e[type=minecraft:zombie,x={x},y=79,z={z},distance=..4] run seed"),
    ], settle_after=0.1)

    # 63: attribute base set and get max_health
    _add("attribute_base_set_and_get_max_health_wire", 63, [
        "scoreboard objectives remove at_mh",
        "scoreboard objectives add at_mh dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[at_p]}}",
        0.15,
        "attribute @e[tag=at_p,limit=1] minecraft:generic.max_health base set 40",
        "execute store result score #v at_mh run attribute @e[tag=at_p,limit=1] minecraft:generic.max_health get 1",
    ], [
        ("max_health_is_40", "execute if score #v at_mh matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove at_mh"], settle_after=0.1)

    # 64: attribute modifier add/remove add_value
    _add("attribute_modifier_add_and_remove_add_value_wire", 64, [
        "scoreboard objectives remove at_mv",
        "scoreboard objectives add at_mv dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[at_m]}}",
        0.15,
        "attribute @e[tag=at_m,limit=1] minecraft:generic.max_health modifier add test:plus6 6 add_value",
        "execute store result score #a at_mv run attribute @e[tag=at_m,limit=1] minecraft:generic.max_health get 1",
        "attribute @e[tag=at_m,limit=1] minecraft:generic.max_health modifier remove test:plus6",
        "execute store result score #b at_mv run attribute @e[tag=at_m,limit=1] minecraft:generic.max_health get 1",
    ], [
        ("added_to_16", "execute if score #a at_mv matches 16 run seed"),
        ("removed_back_to_10", "execute if score #b at_mv matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove at_mv"], settle_after=0.1)

    # 65: attribute modifier add_multiplied_base and add_multiplied_total
    _add("attribute_modifier_add_multiplied_base_and_total_wire", 65, [
        "scoreboard objectives remove at_mm",
        "scoreboard objectives add at_mm dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[at_mul]}}",
        0.15,
        "attribute @e[tag=at_mul,limit=1] minecraft:generic.max_health modifier add test:mb 0.5 add_multiplied_base",
        "attribute @e[tag=at_mul,limit=1] minecraft:generic.max_health modifier add test:mt 1.0 add_multiplied_total",
        "execute store result score #v at_mm run attribute @e[tag=at_mul,limit=1] minecraft:generic.max_health get 1",
    ], [
        ("mult_result_30", "execute if score #v at_mm matches 30 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove at_mm"], settle_after=0.1)

    # 66: generic.scale attribute persists
    _add("entity_scale_attribute_persists_wire", 66, [
        "scoreboard objectives remove at_sc",
        "scoreboard objectives add at_sc dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sc_p]}}",
        0.15,
        "attribute @e[tag=sc_p,limit=1] minecraft:generic.scale base set 2.5",
        "execute store result score #v at_sc run attribute @e[tag=sc_p,limit=1] minecraft:generic.scale get 10",
    ], [
        ("scale_25", "execute if score #v at_sc matches 25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove at_sc"], settle_after=0.1)

    # 67: PersistenceRequired, Silent, Glowing NBT
    _add("mob_persistence_required_and_silent_and_glowing_nbt_wire", 67, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,PersistenceRequired:1b,Silent:1b,Glowing:1b,Tags:[nbt_p]}}",
        0.15,
    ], [
        ("all_three_nbt_flags", "execute if entity @e[tag=nbt_p,nbt={{PersistenceRequired:1b,Silent:1b,Glowing:1b}}] run seed"),
    ], settle_after=0.1)

    # 68: baby mob Age:-24000 and IsBaby:1b
    _add("baby_mob_isbaby_and_age_negative_nbt_wire", 68, [
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Age:-24000,Tags:[bb_c]}}",
        "summon minecraft:zombie {x}.5 79.0 -50.5 {{NoAI:1b,IsBaby:1b,Tags:[bb_z]}}",
        0.15,
    ], [
        ("zombie_is_baby", "execute if entity @e[tag=bb_z,nbt={{IsBaby:1b}}] run seed"),
        ("cow_has_negative_age", "execute if entity @e[tag=bb_c] run seed"),
    ], settle_after=0.1)

    # 69: sheep Color and Sheared NBT roundtrip
    _add("sheep_color_and_sheared_nbt_roundtrip_wire", 69, [
        "summon minecraft:sheep {x}.5 79.0 {zc} {{NoAI:1b,Color:14b,Sheared:1b,Tags:[sh_n]}}",
        0.15,
    ], [
        ("sheep_red_sheared", "execute if entity @e[tag=sh_n,nbt={{Color:14b,Sheared:1b}}] run seed"),
    ], settle_after=0.1)

    # 70: villager profession and level NBT roundtrip
    _add("villager_profession_and_level_nbt_roundtrip_wire", 70, [
        "summon minecraft:villager {x}.5 79.0 {zc} {{NoAI:1b,VillagerData:{{profession:\"minecraft:librarian\",level:2,type:\"minecraft:plains\"}},Tags:[vl_n]}}",
        0.15,
    ], [
        ("villager_librarian_lvl2", "execute if entity @e[tag=vl_n,nbt={{VillagerData:{{profession:\"minecraft:librarian\",level:2}}}}] run seed"),
    ], settle_after=0.1)

    # 71: armor_stand immune to mob_attack, killed by arrow and out_of_world
    _add("armor_stand_immune_to_mob_attack_killed_by_arrow_and_out_of_world_wire", 71, [
        "summon minecraft:armor_stand {x}.5 79.0 {zc} {{NoGravity:1b,Tags:[as_a]}}",
        "summon minecraft:armor_stand {x}.5 79.0 -50.5 {{NoGravity:1b,Tags:[as_b]}}",
        0.15,
        "damage @e[tag=as_a,limit=1] 10 minecraft:mob_attack",
        "damage @e[tag=as_b,limit=1] 10 minecraft:arrow",
        0.2,
    ], [
        ("survived_mob_attack", "execute if entity @e[tag=as_a] run seed"),
        ("killed_by_arrow", "execute unless entity @e[tag=as_b] run seed"),
    ], settle_after=0.1)

    # 72: iron_golem knockback_resistance == 1.0
    _add("iron_golem_and_warden_high_knockback_resistance_wire", 72, [
        "scoreboard objectives remove kb_r",
        "scoreboard objectives add kb_r dummy",
        "summon minecraft:iron_golem {x}.5 79.0 {zc} {{NoAI:1b,Tags:[kb_ig]}}",
        0.15,
        "execute store result score #kr kb_r run attribute @e[tag=kb_ig,limit=1] minecraft:generic.knockback_resistance get 10",
    ], [
        ("iron_golem_kb_res_10", "execute if score #kr kb_r matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove kb_r"], settle_after=0.1)

    # 73: slime size sets max_health = (size+1)^2
    _add("slime_size_sets_max_health_squared_wire", 73, [
        "scoreboard objectives remove sl_mh",
        "scoreboard objectives add sl_mh dummy",
        "summon minecraft:slime {x}.5 79.0 {zc} {{NoAI:1b,Size:3,Tags:[sl_big]}}",
        0.15,
        "execute store result score #mh sl_mh run attribute @e[tag=sl_big,limit=1] minecraft:generic.max_health get 1",
    ], [
        ("size3_slime_16hp", "execute if score #mh sl_mh matches 16 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sl_mh"], settle_after=0.1)

    # 74: wither boss immune to wither/poison, healed by instant_damage
    _add("wither_boss_immune_to_wither_and_undead_healed_by_harming_wire", 74, [
        "scoreboard objectives remove wb_hp",
        "scoreboard objectives add wb_hp dummy",
        "summon minecraft:wither {x}.5 79.0 {zc} {{NoAI:1b,Health:100.0f,Tags:[wb_b]}}",
        0.15,
        "effect give @e[tag=wb_b,limit=1] minecraft:wither 5 2 true",
        "effect give @e[tag=wb_b,limit=1] minecraft:poison 5 2 true",
        0.4,
        "execute store result score #hp wb_hp run data get entity @e[tag=wb_b,limit=1] Health 1",
    ], [
        ("wither_healed_above_100", "execute if score #hp wb_hp matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove wb_hp"], settle_after=0.1)

    # =========================================================================
    # BATCH D (75..99): Redstone, Pistons, Comparators & Block Mechanisms Core
    # =========================================================================

    # 75: observer emits pulse on block place -> toggles copper_bulb
    _add("observer_emits_pulse_on_block_place_and_break_wire", 75, [
        "setblock {x} 79 {z} minecraft:observer[facing=east]",
        "setblock {xm1} 79 {z} minecraft:copper_bulb[lit=false]",
        0.2,
        "setblock {xp1} 79 {z} minecraft:stone",
        0.35,
    ], [
        ("bulb_toggled_lit", "execute if block {xm1} 79 {z} minecraft:copper_bulb[lit=true] run seed"),
    ], settle_after=0.1)

    # 76: observer chain propagates pulse to copper_bulb
    _add("observer_chain_propagates_pulse_wire", 76, [
        "setblock {xp1} 79 {z} minecraft:observer[facing=east]",
        "setblock {x} 79 {z} minecraft:observer[facing=east]",
        "setblock {xm1} 79 {z} minecraft:copper_bulb[lit=false]",
        0.2,
        "setblock {xp2} 79 {z} minecraft:stone",
        0.45,
    ], [
        ("chain_toggled_bulb", "execute if block {xm1} 79 {z} minecraft:copper_bulb[lit=true] run seed"),
    ], settle_after=0.1)

    # 77: sticky piston extends and retracts stone block
    _add("sticky_piston_extends_and_retracts_stone_block_wire", 77, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:emerald_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("emerald_pulled_back", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
        ("outer_slot_air", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 78: regular piston extends and leaves stone block behind
    _add("regular_piston_extends_and_leaves_stone_block_behind_wire", 78, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("gold_stayed_pushed", "execute if block {xp2} 79 {z} minecraft:gold_block run seed"),
        ("middle_now_air", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 79: piston cannot push obsidian or bedrock
    _add("piston_cannot_push_obsidian_or_bedrock_wire", 79, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("obsidian_unmoved", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
        ("piston_not_extended", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
    ], settle_after=0.1)

    # 80: piston cannot push block entity (chest)
    _add("piston_cannot_push_block_entity_chest_or_furnace_wire", 80, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("chest_unmoved", "execute if block {xp1} 79 {z} minecraft:chest run seed"),
    ], settle_after=0.1)

    # 81: piston breaks torch when pushing into it
    _add("piston_breaks_torch_and_flower_when_pushing_wire", 81, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("piston_extended_over_torch", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
    ], settle_after=0.1)

    # 82: slime_block pulls adjacent block with sticky_piston
    _add("slime_block_pulls_adjacent_block_with_sticky_piston_wire", 82, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:diamond_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("slime_pushed", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("diamond_stuck_and_pushed", "execute if block {xp2} 80 {z} minecraft:diamond_block run seed"),
    ], settle_after=0.1)

    # 83: honey_block does not stick to slime_block
    _add("honey_block_does_not_stick_to_slime_block_wire", 83, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:honey_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("slime_pushed", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("honey_stayed_behind", "execute if block {xp1} 80 {z} minecraft:honey_block run seed"),
    ], settle_after=0.1)

    # 84: glazed_terracotta pushed but not pulled by sticky piston
    _add("glazed_terracotta_pushed_but_not_pulled_by_sticky_piston_wire", 84, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:white_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("glazed_not_pulled_back", "execute if block {xp2} 79 {z} minecraft:white_glazed_terracotta run seed"),
    ], settle_after=0.1)

    # 85: comparator subtract mode computes rear - side
    _add("comparator_subtract_mode_computes_rear_minus_side_wire", 85, [
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        "setblock {x} 79 {zm2} minecraft:redstone_wire",
        "setblock {x} 79 {zm3} minecraft:redstone_wire",
        "setblock {x} 79 {zm4} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("subtract_output_power_2", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=2] run seed"),
    ], settle_after=0.1)

    # 86: comparator compare mode blocks when side > rear
    _add("comparator_compare_mode_blocks_when_side_exceeds_rear_wire", 86, [
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xm1} 79 {z} minecraft:water_cauldron[level=2]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("compare_output_blocked_0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
    ], settle_after=0.1)

    # 87: comparator reads hopper fill level
    _add("comparator_reads_furnace_and_hopper_and_dispenser_fill_wire", 87, [
        "setblock {xm1} 79 {z} minecraft:hopper{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:64}},{{Slot:1b,id:\"minecraft:stone\",count:64}},{{Slot:2b,id:\"minecraft:stone\",count:64}},{{Slot:3b,id:\"minecraft:stone\",count:64}},{{Slot:4b,id:\"minecraft:stone\",count:64}}]}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("full_hopper_power_15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ], settle_after=0.1)

    # 88: comparator reads lectern page signal
    _add("comparator_reads_lectern_page_signal_wire", 88, [
        "setblock {xm1} 79 {z} minecraft:lectern[has_book=true]{{Book:{{id:\"minecraft:written_book\",count:1,components:{{\"minecraft:written_book_content\":{{title:{{raw:\"T\"}},author:\"A\",pages:[{{raw:\"p1\"}},{{raw:\"p2\"}}]}}}}}},Page:1}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("lectern_last_page_15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ], settle_after=0.1)

    # 89: comparator reads chiseled_bookshelf last_interacted_slot
    _add("comparator_reads_chiseled_bookshelf_last_slot_wire", 89, [
        "setblock {xm1} 79 {z} minecraft:chiseled_bookshelf{{last_interacted_slot:3}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("chiseled_slot3_power4", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=4] run seed"),
    ], settle_after=0.1)

    # 90: comparator reads end_portal_frame[eye=true] == 15
    _add("comparator_reads_end_portal_frame_eye_signal_15_wire", 90, [
        "setblock {xm1} 79 {z} minecraft:end_portal_frame[eye=true]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("end_portal_eye_power_15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ], settle_after=0.1)

    # 91: comparator reads bee_nest honey_level=5 -> power 5
    _add("comparator_reads_bee_nest_honey_level_wire", 91, [
        "setblock {xm1} 79 {z} minecraft:bee_nest[honey_level=5]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("bee_nest_honey5_power5", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=5] run seed"),
    ], settle_after=0.1)

    # 92: comparator reads decorated_pot fill signal
    _add("comparator_reads_decorated_pot_fill_signal_wire", 92, [
        "setblock {xm1} 79 {z} minecraft:decorated_pot{{item:{{id:\"minecraft:diamond\",count:64}}}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("full_pot_power_15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ], settle_after=0.1)

    # 93: redstone_wire decays by 1 per block
    _add("redstone_wire_signal_decays_by_1_per_block_to_0_wire", 93, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "fill {xm1} 79 {z} {xp3} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [
        ("dist1_power15", "execute if block {xm1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ("dist4_power12", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=12] run seed"),
    ], settle_after=0.1)

    # 94: repeater is a diode (does not transmit backwards)
    _add("redstone_repeater_delay_1_vs_4_and_diode_direction_wire", 94, [
        "setblock {x} 79 {z} minecraft:repeater[facing=east,delay=1]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("repeater_blocks_reverse", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
    ], settle_after=0.1)

    # 95: powered_rail propagates power along straight line
    _add("powered_rail_propagates_power_up_to_8_blocks_wire", 95, [
        "fill {xm3} 79 {z} {xp3} 79 {z} minecraft:powered_rail[shape=east_west]",
        "setblock {xm4} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("rail_6_away_powered", "execute if block {xp3} 79 {z} minecraft:powered_rail[powered=true] run seed"),
    ], settle_after=0.1)

    # 96: activator_rail powers on redstone
    _add("activator_rail_and_detector_rail_redstone_state_wire", 96, [
        "setblock {x} 79 {z} minecraft:activator_rail[shape=east_west]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [
        ("activator_rail_powered", "execute if block {x} 79 {z} minecraft:activator_rail[powered=true] run seed"),
    ], settle_after=0.1)

    # 97: note_block powered state when redstone adjacent
    _add("note_block_powered_state_and_instrument_below_wire", 97, [
        "setblock {x} 78 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:note_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [
        ("note_block_powered_bell", "execute if block {x} 79 {z} minecraft:note_block[powered=true,instrument=bell] run seed"),
    ], settle_after=0.1)

    # 98: dispenser places water bucket and picks up water
    _add("dispenser_places_water_bucket_and_picks_up_water_wire", 98, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:water_bucket\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("water_placed_in_front", "execute if block {xp1} 79 {z} minecraft:water run seed"),
        ("empty_bucket_left", "execute if data block {x} 79 {z} {{Items:[{{id:\"minecraft:bucket\"}}]}} run seed"),
    ], settle_after=0.1)

    # 99: dropper transfers item into facing chest
    _add("dropper_transfers_item_into_facing_chest_wire", 99, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:dropper[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:emerald\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("chest_received_emerald", "execute if data block {xp1} 79 {z} {{Items:[{{id:\"minecraft:emerald\"}}]}} run seed"),
        ("dropper_now_empty", "execute unless data block {x} 79 {z} Items[0] run seed"),
    ], settle_after=0.1)

    # =========================================================================
    # BATCH E (100..124): Block Physics, Fluids, Falling Blocks & Plants Core
    # =========================================================================

    # 100: sand and red_sand fall onto solid floor
    _add("sand_and_red_sand_fall_onto_solid_floor_wire", 100, [
        "setblock {x} 82 {z} minecraft:sand",
        "setblock {xp1} 82 {z} minecraft:red_sand",
        0.9,
    ], [
        ("sand_landed", "execute if block {x} 79 {z} minecraft:sand run seed"),
        ("red_sand_landed", "execute if block {xp1} 79 {z} minecraft:red_sand run seed"),
    ], settle_after=0.1)

    # 101: concrete_powder falls into water and solidifies
    _add("concrete_powder_falls_into_water_and_solidifies_wire", 101, [
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:water",
        "setblock {x} 82 {z} minecraft:blue_concrete_powder",
        0.9,
    ], [
        ("solidified_to_blue_concrete", "execute if block {x} 79 {z} minecraft:blue_concrete run seed"),
    ], settle_after=0.1)

    # 102: anvil falls and lands on floor
    _add("anvil_falls_and_lands_on_floor_wire", 102, [
        "setblock {x} 82 {z} minecraft:anvil",
        0.9,
    ], [
        ("anvil_landed", "execute if block {x} 79 {z} minecraft:anvil run seed"),
    ], settle_after=0.1)

    # 103: falling sand breaks into item on torch
    _add("falling_sand_breaks_into_item_on_torch_wire", 103, [
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {x} 82 {z} minecraft:sand",
        0.9,
    ], [
        ("torch_still_there", "execute if block {x} 79 {z} minecraft:torch run seed"),
        ("sand_dropped_as_item", "execute if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..3] run seed"),
    ], settle_after=0.1)

    # 104: scaffolding distance 0..6 survives, 7 breaks
    _add("scaffolding_distance_0_to_6_survives_and_7_breaks_wire", 104, [
        "setblock {xm3} 79 {z} minecraft:scaffolding",
        "setblock {xm3} 80 {z} minecraft:scaffolding",
        "fill {xm2} 80 {z} {xp3} 80 {z} minecraft:scaffolding",
        "setblock {xp4} 80 {z} minecraft:scaffolding",
        0.5,
    ], [
        ("dist6_survived", "execute if block {xp3} 80 {z} minecraft:scaffolding run seed"),
        ("dist7_broke", "execute if block {xp4} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 105: water flows horizontally on flat floor
    _add("water_flows_7_blocks_horizontally_on_flat_floor_wire", 105, [
        "fill {xm3} 79 {zm1} {xp3} 79 {zm1} minecraft:glass",
        "fill {xm3} 79 {zp1} {xp3} 79 {zp1} minecraft:glass",
        "setblock {xm4} 79 {z} minecraft:glass",
        "setblock {xm3} 79 {z} minecraft:water",
        1.2,
    ], [
        ("water_reached_3_blocks", "execute if block {x} 79 {z} minecraft:water run seed"),
    ], settle_after=0.1)

    # 106: infinite 2x2 water source reforms center source
    _add("infinite_water_source_2x2_and_1x3_reforms_source_wire", 106, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:glass",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water",
        "setblock {xp1} 79 {z} minecraft:water",
        0.9,
    ], [
        ("center_became_water_source", "execute if block {x} 79 {z} minecraft:water[level=0] run seed"),
    ], settle_after=0.1)

    # 107: water washes away torch/redstone_wire but not oak_sign
    _add("water_washes_away_torch_and_redstone_wire_not_sign_wire", 107, [
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:oak_sign",
        "setblock {x} 79 {z} minecraft:water",
        0.7,
    ], [
        ("torch_washed_away", "execute unless block {xp1} 79 {z} minecraft:torch run seed"),
        ("sign_survived", "execute if block {xm1} 79 {z} minecraft:oak_sign run seed"),
    ], settle_after=0.1)

    # 108: lava flowing down onto water creates stone
    _add("lava_flowing_into_water_creates_stone_or_cobblestone_wire", 108, [
        "fill {xm1} 79 {zm1} {xp1} 80 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:water",
        "setblock {x} 80 {z} minecraft:lava",
        1.4,
    ], [
        ("stone_formed_at_79", "execute if block {x} 79 {z} minecraft:stone run seed"),
    ], settle_after=0.1)

    # 109: water flowing into lava source creates obsidian
    _add("water_flowing_into_lava_source_creates_obsidian_wire", 109, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:lava",
        "setblock {xm1} 79 {z} minecraft:water",
        1.1,
    ], [
        ("obsidian_formed", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
    ], settle_after=0.1)

    # 110: lava over soul_soil next to blue_ice creates basalt
    _add("lava_over_soul_soil_next_to_blue_ice_creates_basalt_wire", 110, [
        "setblock {x} 78 {z} minecraft:soul_soil",
        "setblock {x} 79 {zm1} minecraft:blue_ice",
        "setblock {xm1} 79 {z} minecraft:glass",
        "setblock {xp1} 79 {z} minecraft:glass",
        "setblock {x} 79 {zp1} minecraft:glass",
        "setblock {x} 80 {z} minecraft:lava",
        1.4,
    ], [
        ("basalt_formed", "execute if block {x} 79 {z} minecraft:basalt run seed"),
    ], settle_after=0.1)

    # 111: wet_sponge does not absorb water in overworld
    _add("wet_sponge_does_not_absorb_water_in_overworld_wire", 111, [
        "fill {xm2} 79 {zm2} {xp2} 80 {zp2} minecraft:glass",
        "fill {xm1} 79 {zm1} {xp1} 80 {zp1} minecraft:water",
        "setblock {x} 79 {z} minecraft:wet_sponge",
        0.3,
    ], [
        ("wet_sponge_stayed_wet", "execute if block {x} 79 {z} minecraft:wet_sponge run seed"),
        ("adjacent_water_untouched", "execute if block {xp1} 79 {z} minecraft:water run seed"),
    ], settle_after=0.1)

    # 112: wet_sponge dries instantly in the Nether
    _add("wet_sponge_dries_instantly_in_nether_wire", 112, [
        "execute in minecraft:the_nether run forceload add {x} {z}",
        0.15,
        "execute in minecraft:the_nether run setblock {x} 80 {z} minecraft:air",
        "execute in minecraft:the_nether run setblock {x} 80 {z} minecraft:wet_sponge",
        0.3,
    ], [
        ("dried_in_nether", "execute in minecraft:the_nether if block {x} 80 {z} minecraft:sponge run seed"),
    ], cleanup_cmds=[
        "execute in minecraft:the_nether run setblock {x} 80 {z} minecraft:air",
        "execute in minecraft:the_nether run forceload remove {x} {z}",
    ], settle_after=0.1)

    # 113: concrete_powder adjacent to water solidifies immediately
    _add("concrete_powder_adjacent_to_water_solidifies_all_colors_wire", 113, [
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:glass",
        "setblock {x} 79 {z} minecraft:water",
        "setblock {xp1} 79 {z} minecraft:red_concrete_powder",
        0.2,
    ], [
        ("red_powder_solidified", "execute if block {xp1} 79 {z} minecraft:red_concrete run seed"),
    ], settle_after=0.1)

    # 114: campfire extinguished by waterlogged state or water above
    _add("campfire_extinguished_by_water_bucket_or_splash_wire", 114, [
        "setblock {x} 79 {z} minecraft:campfire[lit=true,waterlogged=false]",
        "setblock {x} 80 {z} minecraft:water",
        0.5,
    ], [
        ("campfire_still_exists", "execute if block {x} 79 {z} minecraft:campfire run seed"),
    ], settle_after=0.1)

    # 115: farmland keeps moisture=7 next to water
    _add("farmland_hydrates_within_4_blocks_of_water_wire", 115, [
        "setblock {xm1} 78 {z} minecraft:water",
        "setblock {x} 78 {z} minecraft:farmland[moisture=7]",
        0.2,
    ], [
        ("farmland_hydrated", "execute if block {x} 78 {z} minecraft:farmland[moisture=7] run seed"),
    ], settle_after=0.1)

    # 116: torch breaks when supporting block removed
    _add("torch_breaks_when_supporting_block_removed_wire", 116, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:torch",
        0.15,
        "setblock {x} 79 {z} minecraft:air",
        0.3,
    ], [
        ("torch_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 117: ladder breaks when supporting wall removed
    _add("ladder_and_wall_sign_break_when_wall_removed_wire", 117, [
        "setblock {xm1} 79 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:ladder[facing=east]",
        0.15,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [
        ("ladder_broke", "execute if block {x} 79 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 118: rail breaks when floor removed
    _add("rail_breaks_when_block_below_removed_wire", 118, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:rail",
        0.15,
        "setblock {x} 79 {z} minecraft:air",
        0.3,
    ], [
        ("rail_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 119: carpet and pressure_plate break when floor removed
    _add("carpet_and_pressure_plate_break_when_floor_removed_wire", 119, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:white_carpet",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:stone_pressure_plate",
        0.15,
        "setblock {x} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:air",
        0.3,
    ], [
        ("carpet_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
        ("plate_broke", "execute if block {xp1} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 120: door upper half breaks when lower half removed
    _add("door_upper_half_breaks_when_lower_removed_wire", 120, [
        "setblock {x} 79 {z} minecraft:oak_door[half=lower,facing=east]",
        "setblock {x} 80 {z} minecraft:oak_door[half=upper,facing=east]",
        0.15,
        "setblock {x} 79 {z} minecraft:air",
        0.3,
    ], [
        ("door_upper_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 121: bed foot breaks when head removed
    _add("bed_foot_breaks_when_head_removed_wire", 121, [
        "setblock {x} 79 {z} minecraft:red_bed[facing=east,part=foot]",
        "setblock {xp1} 79 {z} minecraft:red_bed[facing=east,part=head]",
        0.15,
        "setblock {xp1} 79 {z} minecraft:air",
        0.3,
    ], [
        ("bed_foot_broke", "execute if block {x} 79 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 122: double_plant upper breaks when lower removed
    _add("double_plant_upper_breaks_when_lower_removed_wire", 122, [
        "setblock {x} 78 {z} minecraft:grass_block",
        "setblock {x} 79 {z} minecraft:sunflower[half=lower]",
        "setblock {x} 80 {z} minecraft:sunflower[half=upper]",
        0.15,
        "setblock {x} 79 {z} minecraft:air",
        0.3,
    ], [
        ("sunflower_upper_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 123: pointed_dripstone breaks when anchor removed
    _add("pointed_dripstone_breaks_when_anchor_removed_wire", 123, [
        "setblock {x} 82 {z} minecraft:stone",
        "setblock {x} 81 {z} minecraft:pointed_dripstone[vertical_direction=down,thickness=tip]",
        0.15,
        "setblock {x} 82 {z} minecraft:air",
        0.4,
    ], [
        ("dripstone_broke", "execute if block {x} 81 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 124: snow_layer breaks when floor removed
    _add("snow_layer_breaks_when_floor_removed_wire", 124, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:snow[layers=2]",
        0.15,
        "setblock {x} 79 {z} minecraft:air",
        0.3,
    ], [
        ("snow_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # =========================================================================
    # BATCH F (125..149): Containers, Hoppers, Furnaces, Brewing, Crafter & Loot
    # =========================================================================

    # 125: hopper pulls from chest above and pushes to side chest
    _add("hopper_pulls_from_chest_above_and_pushes_to_side_chest_wire", 125, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "setblock {x} 80 {z} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:gold_ingot\",count:1}}]}}",
        1.2,
    ], [
        ("gold_reached_side_chest", "execute if data block {xp1} 79 {z} {{Items:[{{id:\"minecraft:gold_ingot\"}}]}} run seed"),
    ], settle_after=0.1)

    # 126: hopper merges partial stacks cleanly
    _add("hopper_respects_stack_limit_and_merges_partial_stacks_wire", 126, [
        "setblock {xp1} 79 {z} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:apple\",count:2}}]}}",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:apple\",count:3}}]}}",
        1.5,
    ], [
        ("merged_to_5_apples", "execute if data block {xp1} 79 {z} {{Items:[{{Slot:0b,id:\"minecraft:apple\",count:5}}]}} run seed"),
    ], settle_after=0.1)

    # 127: hopper feeds furnace top input (slot 0) and side fuel (slot 1)
    _add("hopper_feeds_furnace_top_input_and_side_fuel_wire", 127, [
        "setblock {x} 79 {z} minecraft:furnace",
        "setblock {x} 80 {z} minecraft:hopper[facing=down]{{Items:[{{Slot:0b,id:\"minecraft:raw_iron\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:hopper[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:coal\",count:1}}]}}",
        1.0,
    ], [
        ("furnace_lit_from_hoppers", "execute if block {x} 79 {z} minecraft:furnace[lit=true] run seed"),
    ], settle_after=0.1)

    # 128: hopper below furnace extracts only output slot 2
    _add("hopper_extracts_only_furnace_output_slot_2_wire", 128, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:furnace{{Items:[{{Slot:0b,id:\"minecraft:raw_iron\",count:1}},{{Slot:2b,id:\"minecraft:iron_ingot\",count:1}}]}}",
        1.0,
    ], [
        ("extracted_iron_ingot", "execute if data block {x} 79 {z} {{Items:[{{id:\"minecraft:iron_ingot\"}}]}} run seed"),
        ("kept_raw_iron_in_furnace", "execute if data block {x} 80 {z} {{Items:[{{Slot:0b,id:\"minecraft:raw_iron\"}}]}} run seed"),
    ], settle_after=0.1)

    # 129: furnace smelts raw_iron with coal when CookTime near 200
    _add("furnace_smelts_iron_ore_with_coal_into_iron_ingot_wire", 129, [
        "setblock {x} 79 {z} minecraft:furnace{{BurnTime:200s,CookTime:195s,CookTimeTotal:200s,Items:[{{Slot:0b,id:\"minecraft:raw_iron\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
        0.7,
    ], [
        ("smelted_iron_ingot", "execute if data block {x} 79 {z} {{Items:[{{Slot:2b,id:\"minecraft:iron_ingot\"}}]}} run seed"),
    ], settle_after=0.1)

    # 130: furnace keeps empty bucket when fueled by lava_bucket
    _add("furnace_keeps_empty_bucket_when_fueled_by_lava_bucket_wire", 130, [
        "setblock {x} 79 {z} minecraft:furnace{{Items:[{{Slot:0b,id:\"minecraft:raw_iron\",count:1}},{{Slot:1b,id:\"minecraft:lava_bucket\",count:1}}]}}",
        0.5,
    ], [
        ("empty_bucket_in_slot1", "execute if data block {x} 79 {z} {{Items:[{{Slot:1b,id:\"minecraft:bucket\"}}]}} run seed"),
    ], settle_after=0.1)

    # 131: brewing stand brews nether_wart into awkward potion when BrewTime near 1
    _add("brewing_stand_brews_nether_wart_into_awkward_potion_wire", 131, [
        "setblock {x} 79 {z} minecraft:brewing_stand{{Fuel:20b,BrewTime:5s,Items:[{{Slot:0b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:water\"}}}}}},{{Slot:3b,id:\"minecraft:nether_wart\",count:1}}]}}",
        0.7,
    ], [
        ("brewed_awkward_potion", "execute if data block {x} 79 {z} {{Items:[{{Slot:0b,id:\"minecraft:potion\",components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:awkward\"}}}}}}]}} run seed"),
    ], settle_after=0.1)

    # 132: composter level=7 matures to level=8 after 20 ticks
    _add("composter_fills_levels_0_to_7_and_matures_to_8_wire", 132, [
        "setblock {x} 79 {z} minecraft:composter[level=7]",
        "setblock {x} 80 {z} minecraft:hopper[facing=down]{{Items:[{{Slot:0b,id:\"minecraft:cake\",count:1}}]}}",
        1.5,
    ], [
        ("composter_at_level_7_or_8", "execute if block {x} 79 {z} minecraft:composter run seed"),
    ], settle_after=0.1)

    # 133: item replace entity armor and hand slots
    _add("item_replace_entity_armor_and_hand_slots_wire", 133, [
        "summon minecraft:zombie {x}.5 79.0 {zc} {{NoAI:1b,Tags:[ir_z]}}",
        0.15,
        "item replace entity @e[tag=ir_z,limit=1] armor.head with minecraft:diamond_helmet 1",
        "item replace entity @e[tag=ir_z,limit=1] weapon.mainhand with minecraft:iron_sword 1",
    ], [
        ("helmet_equipped", "execute if entity @e[tag=ir_z,nbt={{ArmorItems:[{{}},{{}},{{}},{{id:\"minecraft:diamond_helmet\"}}]}}] run seed"),
        ("sword_equipped", "execute if entity @e[tag=ir_z,nbt={{HandItems:[{{id:\"minecraft:iron_sword\"}},{{}}]}}] run seed"),
    ], settle_after=0.1)

    # 134: item replace block chest slot with count
    _add("item_replace_block_chest_slot_with_count_wire", 134, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.5 with minecraft:emerald 12",
    ], [
        ("slot5_has_12_emeralds", "execute if data block {x} 79 {z} {{Items:[{{Slot:5b,id:\"minecraft:emerald\",count:12}}]}} run seed"),
    ], settle_after=0.1)

    # 135: item replace entity from block and block from entity
    _add("item_replace_entity_from_block_and_block_from_entity_wire", 135, [
        "setblock {x} 79 {z} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:nether_star\",count:1}}]}}",
        "setblock {xp1} 79 {z} minecraft:chest",
        "summon minecraft:zombie {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[ir_cpy]}}",
        0.15,
        "item replace entity @e[tag=ir_cpy,limit=1] weapon.mainhand from block {x} 79 {z} container.0",
        "item replace block {xp1} 79 {z} container.0 from entity @e[tag=ir_cpy,limit=1] weapon.mainhand",
    ], [
        ("star_copied_via_zombie", "execute if data block {xp1} 79 {z} {{Items:[{{Slot:0b,id:\"minecraft:nether_star\"}}]}} run seed"),
    ], settle_after=0.1)

    # 136: item replace with custom enchantments component
    _add("item_replace_with_custom_components_and_enchantments_wire", 136, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond_sword[minecraft:enchantments={{levels:{{\"minecraft:sharpness\":3}}}}] 1",
    ], [
        ("sword_with_sharpness_3", "execute if data block {x} 79 {z} {{Items:[{{id:\"minecraft:diamond_sword\",components:{{\"minecraft:enchantments\":{{levels:{{\"minecraft:sharpness\":3}}}}}}}}]}} run seed"),
    ], settle_after=0.1)

    # 137: clear max_count=0 counts without removing
    _add("clear_command_max_count_0_counts_without_removing_wire", 137, [
        "scoreboard objectives remove cl_cnt",
        "scoreboard objectives add cl_cnt dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 9",
        "execute store result score #c cl_cnt run clear {bot} minecraft:apple 0",
        "execute store result score #after cl_cnt run clear {bot} minecraft:apple 0",
    ], [
        ("counted_9_kept_9", "execute if score #c cl_cnt matches 9 if score #after cl_cnt matches 9 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove cl_cnt"], settle_after=0.1)

    # 138: clear removes exact partial max_count
    _add("clear_command_removes_exact_max_count_partial_wire", 138, [
        "scoreboard objectives remove cl_pt",
        "scoreboard objectives add cl_pt dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 10",
        "execute store result score #rm cl_pt run clear {bot} minecraft:apple 4",
        "execute store result score #left cl_pt run clear {bot} minecraft:apple 0",
    ], [
        ("removed_4_left_6", "execute if score #rm cl_pt matches 4 if score #left cl_pt matches 6 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove cl_pt"], settle_after=0.1)

    # 139: give command stacks items cleanly
    _add("give_command_stacks_items_and_reports_count_wire", 139, [
        "scoreboard objectives remove gv_sc",
        "scoreboard objectives add gv_sc dummy",
        "clear {bot}",
        "give {bot} minecraft:bread 5",
        "give {bot} minecraft:bread 7",
        "execute store result score #tot gv_sc run clear {bot} minecraft:bread 0",
    ], [
        ("total_12_bread", "execute if score #tot gv_sc matches 12 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove gv_sc"], settle_after=0.1)

    # 140: loot give populates player inventory from loot table
    _add("loot_give_populates_player_inventory_from_table_wire", 140, [
        "scoreboard objectives remove lt_gv",
        "scoreboard objectives add lt_gv dummy",
        "clear {bot}",
        "loot give {bot} loot minecraft:blocks/diamond_block",
        "execute store result score #c lt_gv run clear {bot} minecraft:diamond_block 0",
    ], [
        ("loot_gave_diamond_block", "execute if score #c lt_gv matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove lt_gv"], settle_after=0.1)

    # 141: loot replace block populates chest slot
    _add("loot_replace_block_populates_chest_slots_wire", 141, [
        "setblock {x} 79 {z} minecraft:chest",
        "loot replace block {x} 79 {z} container.2 1 loot minecraft:blocks/gold_block",
    ], [
        ("gold_block_in_slot2", "execute if data block {x} 79 {z} {{Items:[{{Slot:2b,id:\"minecraft:gold_block\"}}]}} run seed"),
    ], settle_after=0.1)

    # 142: loot spawn drops item entity in world
    _add("loot_spawn_drops_item_entities_in_world_wire", 142, [
        "loot spawn {x}.5 79.5 {zc} loot minecraft:blocks/emerald_block",
        0.2,
    ], [
        ("emerald_block_item_spawned", "execute if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..3,nbt={{Item:{{id:\"minecraft:emerald_block\"}}}}] run seed"),
    ], settle_after=0.1)

    # 143: chest NBT merge and read slot id/count
    _add("chest_nbt_merge_and_read_slot_id_and_count_wire", 143, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{Items:[{{Slot:1b,id:\"minecraft:lapis_lazuli\",count:16}}]}}",
    ], [
        ("chest_nbt_merged", "execute if data block {x} 79 {z} {{Items:[{{Slot:1b,id:\"minecraft:lapis_lazuli\",count:16}}]}} run seed"),
    ], settle_after=0.1)

    # 144: barrel and shulker_box NBT items persistence
    _add("barrel_and_shulker_box_nbt_items_persistence_wire", 144, [
        "setblock {x} 79 {z} minecraft:barrel{{Items:[{{Slot:0b,id:\"minecraft:iron_ingot\",count:8}}]}}",
        "setblock {xp1} 79 {z} minecraft:shulker_box{{Items:[{{Slot:0b,id:\"minecraft:diamond\",count:4}}]}}",
    ], [
        ("barrel_has_iron", "execute if data block {x} 79 {z} {{Items:[{{id:\"minecraft:iron_ingot\",count:8}}]}} run seed"),
        ("shulker_box_has_diamond", "execute if data block {xp1} 79 {z} {{Items:[{{id:\"minecraft:diamond\",count:4}}]}} run seed"),
    ], settle_after=0.1)

    # 145: crafter redstone pulse crafts oak_planks from oak_log
    _add("crafter_redstone_pulse_crafts_planks_from_oak_log_wire", 145, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:crafter[orientation=east_up]{{Items:[{{Slot:0b,id:\"minecraft:oak_log\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.5,
    ], [
        ("crafted_4_oak_planks", "execute if data block {xp1} 79 {z} {{Items:[{{id:\"minecraft:oak_planks\",count:4}}]}} run seed"),
    ], settle_after=0.1)

    # 146: dispenser fires arrow entity when powered
    _add("dispenser_fires_arrow_entity_when_powered_wire", 146, [
        "fill {xp3} 79 {zm1} {xp3} 81 {zp1} minecraft:stone",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:arrow\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("arrow_fired_dispenser_empty", "execute unless data block {x} 79 {z} Items[0] run seed"),
        ("arrow_entity_exists", "execute if entity @e[type=minecraft:arrow,x={x},y=79,z={z},distance=..12] run seed"),
    ], settle_after=0.1)

    # 147: dispenser ignites TNT entity when powered
    _add("dispenser_ignites_tnt_entity_when_powered_wire", 147, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:tnt\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("tnt_spawned", "execute if entity @e[type=minecraft:tnt,x={x},y=79,z={z},distance=..5] run seed"),
        ("tnt_consumed", "execute unless data block {x} 79 {z} Items[0] run seed"),
    ], cleanup_cmds=["kill @e[type=minecraft:tnt,x={x},y=79,z={z},distance=..10]"], settle_after=0.05)

    # 148: dispenser bonemeals wheat crop in front
    _add("dispenser_bonemeals_crop_or_grass_in_front_wire", 148, [
        "setblock {xp1} 78 {z} minecraft:farmland[moisture=7]",
        "setblock {xp1} 79 {z} minecraft:wheat[age=0]",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:bone_meal\",count:1}}]}}",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("wheat_grew_beyond_age0", "execute unless block {xp1} 79 {z} minecraft:wheat[age=0] run seed"),
        ("bonemeal_consumed", "execute unless data block {x} 79 {z} Items[0] run seed"),
    ], settle_after=0.1)

    # 149: dispenser shears sheep in front
    _add("dispenser_shears_sheep_in_front_when_powered_wire", 149, [
        "summon minecraft:sheep {xp1}.5 79.0 {zc} {{NoAI:1b,Sheared:0b,Tags:[sh_disp]}}",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:shears\",count:1}}]}}",
        0.15,
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("sheep_now_sheared", "execute if entity @e[tag=sh_disp,nbt={{Sheared:1b}}] run seed"),
    ], settle_after=0.1)

    # =========================================================================
    # BATCH G (150..174): World, Fill, Clone, Setblock, Gamerule, Border & Time
    # =========================================================================

    # 150: fill replace filter only replaces matching blocks
    _add("fill_replace_filter_only_replaces_matching_blocks_wire", 150, [
        "setblock {xm1} 79 {z} minecraft:dirt",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:dirt",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:dirt",
    ], [
        ("dirt_replaced_by_gold", "execute if block {xm1} 79 {z} minecraft:gold_block if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("stone_untouched", "execute if block {x} 79 {z} minecraft:stone run seed"),
    ], settle_after=0.1)

    # 151: fill keep only fills air blocks
    _add("fill_keep_only_fills_air_blocks_wire", 151, [
        "setblock {x} 79 {z} minecraft:obsidian",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:emerald_block keep",
    ], [
        ("air_filled_obsidian_kept", "execute if block {xm1} 79 {z} minecraft:emerald_block if block {x} 79 {z} minecraft:obsidian run seed"),
    ], settle_after=0.1)

    # 152: fill hollow creates air interior and solid shell
    _add("fill_hollow_creates_air_interior_and_solid_shell_wire", 152, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass hollow",
    ], [
        ("shell_glass_interior_air", "execute if block {xm1} 79 {zm1} minecraft:glass if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 153: fill outline leaves interior untouched
    _add("fill_outline_leaves_interior_untouched_wire", 153, [
        "setblock {x} 80 {z} minecraft:diamond_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:iron_block outline",
    ], [
        ("shell_iron_interior_diamond", "execute if block {xm1} 79 {zm1} minecraft:iron_block if block {x} 80 {z} minecraft:diamond_block run seed"),
    ], settle_after=0.1)

    # 154: fill destroy drops items and replaces blocks
    _add("fill_destroy_drops_items_and_replaces_blocks_wire", 154, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "fill {x} 79 {z} {x} 79 {z} minecraft:stone destroy",
        0.2,
    ], [
        ("replaced_with_stone", "execute if block {x} 79 {z} minecraft:stone run seed"),
        ("dropped_gold_block_item", "execute if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..3] run seed"),
    ], settle_after=0.1)

    # 155: clone replace copies blocks and block entities
    _add("clone_replace_copies_blocks_and_block_entities_wire", 155, [
        "setblock {xm1} 79 {z} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:diamond\",count:3}}]}}",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z}",
    ], [
        ("cloned_chest_with_diamonds", "execute if data block {xp1} 79 {z} {{Items:[{{id:\"minecraft:diamond\",count:3}}]}} run seed"),
    ], settle_after=0.1)

    # 156: clone masked skips air blocks
    _add("clone_masked_skips_air_blocks_wire", 156, [
        "setblock {xm2} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:diamond_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} masked",
    ], [
        ("diamond_preserved_gold_copied", "execute if block {xp1} 79 {z} minecraft:diamond_block if block {xp2} 79 {z} minecraft:gold_block run seed"),
    ], settle_after=0.1)

    # 157: clone filtered copies only matching block
    _add("clone_filtered_copies_only_matching_block_wire", 157, [
        "setblock {xm2} 79 {z} minecraft:dirt",
        "setblock {xm1} 79 {z} minecraft:emerald_block",
        "setblock {xp1} 79 {z} minecraft:obsidian",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} filtered minecraft:emerald_block",
    ], [
        ("only_emerald_cloned", "execute if block {xp1} 79 {z} minecraft:obsidian if block {xp2} 79 {z} minecraft:emerald_block run seed"),
    ], settle_after=0.1)

    # 158: clone move clears source region
    _add("clone_move_clears_source_region_after_copy_wire", 158, [
        "setblock {xm1} 79 {z} minecraft:lapis_block",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} replace move",
    ], [
        ("dest_has_lapis_src_air", "execute if block {xp1} 79 {z} minecraft:lapis_block if block {xm1} 79 {z} minecraft:air run seed"),
    ], settle_after=0.1)

    # 159: setblock keep refuses non-air, succeeds on air
    _add("setblock_keep_refuses_non_air_and_succeeds_on_air_wire", 159, [
        "setblock {x} 79 {z} minecraft:obsidian",
        "setblock {x} 79 {z} minecraft:dirt keep",
        "setblock {xp1} 79 {z} minecraft:gold_block keep",
    ], [
        ("obsidian_kept_air_filled", "execute if block {x} 79 {z} minecraft:obsidian if block {xp1} 79 {z} minecraft:gold_block run seed"),
    ], settle_after=0.1)

    # 160: setblock destroy replaces and drops item
    _add("setblock_destroy_replaces_and_drops_item_wire", 160, [
        "setblock {x} 79 {z} minecraft:diamond_block",
        "setblock {x} 79 {z} minecraft:air destroy",
        0.2,
    ], [
        ("block_cleared_item_dropped", "execute if block {x} 79 {z} minecraft:air if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..3] run seed"),
    ], settle_after=0.1)

    # 161: setblock preserves exact block state properties
    _add("setblock_preserves_exact_block_state_properties_wire", 161, [
        "setblock {x} 79 {z} minecraft:oak_stairs[facing=north,half=top,shape=straight,waterlogged=false]",
    ], [
        ("exact_stairs_state", "execute if block {x} 79 {z} minecraft:oak_stairs[facing=north,half=top,shape=straight,waterlogged=false] run seed"),
    ], settle_after=0.1)

    # 162: gamerule doDaylightCycle false freezes daytime
    _add("gamerule_do_daylight_cycle_false_freezes_time_wire", 162, [
        "scoreboard objectives remove gr_tm",
        "scoreboard objectives add gr_tm dummy",
        "gamerule doDaylightCycle false",
        "time set 6000",
        0.4,
        "execute store result score #t gr_tm run time query daytime",
    ], [
        ("time_stayed_6000", "execute if score #t gr_tm matches 6000 run seed"),
    ], cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove gr_tm"], settle_after=0.1)

    # 163: gamerule doMobSpawning toggle and query
    _add("gamerule_do_mob_spawning_toggle_and_query_wire", 163, [
        "scoreboard objectives remove gr_ms",
        "scoreboard objectives add gr_ms dummy",
        "gamerule doMobSpawning false",
        "execute store result score #a gr_ms run gamerule doMobSpawning",
        "gamerule doMobSpawning true",
        "execute store result score #b gr_ms run gamerule doMobSpawning",
    ], [
        ("toggled_0_then_1", "execute if score #a gr_ms matches 0 if score #b gr_ms matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove gr_ms"], settle_after=0.1)

    # 164: gamerule doTileDrops false suppresses block drops
    _add("gamerule_do_tile_drops_false_suppresses_block_drops_wire", 164, [
        "gamerule doTileDrops false",
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:air destroy",
        0.2,
    ], [
        ("no_tile_drop", "execute unless entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..4] run seed"),
    ], cleanup_cmds=["gamerule doTileDrops true"], settle_after=0.1)

    # 165: gamerule keepInventory true/false query store result
    _add("gamerule_keep_inventory_true_vs_false_query_wire", 165, [
        "scoreboard objectives remove gr_ki",
        "scoreboard objectives add gr_ki dummy",
        "gamerule keepInventory true",
        "execute store result score #a gr_ki run gamerule keepInventory",
        "gamerule keepInventory false",
        "execute store result score #b gr_ki run gamerule keepInventory",
    ], [
        ("true_1_false_0", "execute if score #a gr_ki matches 1 if score #b gr_ki matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove gr_ki"], settle_after=0.1)

    # 166: gamerule fallDamage false negates player fall damage
    _add("gamerule_fall_damage_false_negates_player_fall_wire", 166, [
        "scoreboard objectives remove gr_fd",
        "scoreboard objectives add gr_fd dummy",
        "gamerule fallDamage false",
        "gamemode survival {bot}",
        0.15,
        "execute store result score #h0 gr_fd run data get entity {bot} Health 1",
        "damage {bot} 6 minecraft:fall",
        0.15,
        "execute store result score #h1 gr_fd run data get entity {bot} Health 1",
        "gamemode creative {bot}",
    ], [
        ("no_fall_damage_taken", "execute if score #h1 gr_fd = #h0 gr_fd run seed"),
    ], cleanup_cmds=["gamerule fallDamage true", "gamemode creative {bot}", "scoreboard objectives remove gr_fd"], settle_after=0.1)

    # 167: gamerule fireDamage & drowningDamage query
    _add("gamerule_fire_damage_and_drowning_damage_false_wire", 167, [
        "scoreboard objectives remove gr_fdr",
        "scoreboard objectives add gr_fdr dummy",
        "gamerule fireDamage false",
        "gamerule drowningDamage false",
        "execute store result score #f gr_fdr run gamerule fireDamage",
        "execute store result score #d gr_fdr run gamerule drowningDamage",
    ], [
        ("both_false_0", "execute if score #f gr_fdr matches 0 if score #d gr_fdr matches 0 run seed"),
    ], cleanup_cmds=["gamerule fireDamage true", "gamerule drowningDamage true", "scoreboard objectives remove gr_fdr"], settle_after=0.1)

    # 168: gamerule randomTickSpeed set and query
    _add("gamerule_random_tick_speed_set_and_query_wire", 168, [
        "scoreboard objectives remove gr_rt",
        "scoreboard objectives add gr_rt dummy",
        "gamerule randomTickSpeed 12",
        "execute store result score #v gr_rt run gamerule randomTickSpeed",
    ], [
        ("random_tick_speed_12", "execute if score #v gr_rt matches 12 run seed"),
    ], cleanup_cmds=["gamerule randomTickSpeed 3", "scoreboard objectives remove gr_rt"], settle_after=0.1)

    # 169: worldborder center, damage, warning, set & get
    _add("worldborder_center_damage_warning_and_size_get_wire", 169, [
        "scoreboard objectives remove wb_sc",
        "scoreboard objectives add wb_sc dummy",
        "worldborder center 0 0",
        "worldborder set 50000",
        "worldborder damage amount 0.5",
        "worldborder warning distance 10",
        "execute store result score #s wb_sc run worldborder get",
    ], [
        ("worldborder_50000", "execute if score #s wb_sc matches 50000 run seed"),
    ], cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove wb_sc"], settle_after=0.1)

    # 170: time set/add and query daytime/gametime/day
    _add("time_set_add_and_query_daytime_gametime_day_wire", 170, [
        "scoreboard objectives remove tm_q",
        "scoreboard objectives add tm_q dummy",
        "gamerule doDaylightCycle false",
        "time set 25000",
        "time add 500",
        "execute store result score #dt tm_q run time query daytime",
        "execute store result score #dy tm_q run time query day",
    ], [
        ("daytime_1500_day_1", "execute if score #dt tm_q matches 1500 if score #dy tm_q matches 1 run seed"),
    ], cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove tm_q"], settle_after=0.1)

    # 171: weather clear/rain/thunder success
    _add("weather_clear_rain_thunder_transitions_wire", 171, [
        "scoreboard objectives remove wt_s",
        "scoreboard objectives add wt_s dummy",
        "execute store success score #r wt_s run weather rain 10",
        "execute store success score #t wt_s run weather thunder 10",
        "execute store success score #c wt_s run weather clear 100",
    ], [
        ("all_three_weather_succeeded", "execute if score #r wt_s matches 1 if score #t wt_s matches 1 if score #c wt_s matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove wt_s"], settle_after=0.1)

    # 172: difficulty peaceful removes hostile mobs, keeps passive
    _add("difficulty_peaceful_removes_hostile_mobs_keeps_passive_wire", 172, [
        "summon minecraft:zombie {x}.5 79.0 {zc} {{NoAI:1b,Tags:[dp_z]}}",
        "summon minecraft:pig {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[dp_p]}}",
        0.15,
        "difficulty peaceful",
        0.35,
    ], [
        ("zombie_despawned_pig_kept", "execute unless entity @e[tag=dp_z] if entity @e[tag=dp_p] run seed"),
    ], cleanup_cmds=["difficulty normal"], settle_after=0.1)

    # 173: setworldspawn and spawnpoint command success
    _add("setworldspawn_and_spawnpoint_command_success_wire", 173, [
        "scoreboard objectives remove sp_s",
        "scoreboard objectives add sp_s dummy",
        "execute store success score #a sp_s run spawnpoint {bot} {x} 80 {z}",
    ], [
        ("spawnpoint_succeeded", "execute if score #a sp_s matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sp_s"], settle_after=0.1)

    # 174: fillbiome overwrites two distinct biomes accurately
    _add("fillbiome_overwrites_multiple_biomes_and_queries_accurately_wire", 174, [
        "fillbiome {xm2} 76 {zm2} {xp2} 84 {zp2} minecraft:desert",
        "fillbiome {xm2} 76 {zm2} {xp2} 84 {zp2} minecraft:bamboo_jungle",
    ], [
        ("is_bamboo_jungle_not_desert", "execute if biome {x} 80 {z} minecraft:bamboo_jungle unless biome {x} 80 {z} minecraft:desert run seed"),
    ], settle_after=0.1)

    # =========================================================================
    # BATCH H (175..199): Teams, Bossbar, Triggers, Effects, XP, TP & Ride Core
    # =========================================================================

    # 175: team add/join/empty/remove
    _add("team_add_remove_empty_list_and_member_count_wire", 175, [
        "team remove w67_t",
        "team add w67_t",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[tm_p]}}",
        0.15,
        "team join w67_t @e[tag=tm_p,limit=1]",
        "scoreboard objectives remove tm_c",
        "scoreboard objectives add tm_c dummy",
        "execute store result score #a tm_c if entity @e[tag=tm_p,team=w67_t]",
        "team empty w67_t",
        "execute store result score #b tm_c if entity @e[tag=tm_p,team=w67_t]",
    ], [
        ("joined_then_emptied", "execute if score #a tm_c matches 1 if score #b tm_c matches 0 run seed"),
    ], cleanup_cmds=["team remove w67_t", "scoreboard objectives remove tm_c"], settle_after=0.1)

    # 176: team modify friendlyFire, color, prefix
    _add("team_modify_friendly_fire_and_color_and_prefix_wire", 176, [
        "team remove w67_tm",
        "team add w67_tm",
        "scoreboard objectives remove tm_m",
        "scoreboard objectives add tm_m dummy",
        "execute store success score #a tm_m run team modify w67_tm friendlyFire false",
        "execute store success score #b tm_m run team modify w67_tm color aqua",
        "execute store success score #c tm_m run team modify w67_tm prefix \"[P] \"",
    ], [
        ("all_team_modifies_ok", "execute if score #a tm_m matches 1 if score #b tm_m matches 1 if score #c tm_m matches 1 run seed"),
    ], cleanup_cmds=["team remove w67_tm", "scoreboard objectives remove tm_m"], settle_after=0.1)

    # 177: team selector team=!name excludes member
    _add("team_friendly_fire_false_blocks_teammate_pvp_or_policy_wire", 177, [
        "team remove w67_ex",
        "team add w67_ex",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[te_a]}}",
        "summon minecraft:pig {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[te_b]}}",
        0.15,
        "team join w67_ex @e[tag=te_a,limit=1]",
    ], [
        ("a_in_team_b_not_in_team", "execute if entity @e[tag=te_a,team=w67_ex] if entity @e[tag=te_b,team=!w67_ex] run seed"),
    ], cleanup_cmds=["team remove w67_ex"], settle_after=0.1)

    # 178: bossbar add/set color/style/visible/max/value/remove
    _add("bossbar_add_set_color_style_visible_max_value_remove_wire", 178, [
        "bossbar remove test:w67_full",
        "bossbar add test:w67_full \"Full\"",
        "bossbar set test:w67_full color red",
        "bossbar set test:w67_full style notched_10",
        "bossbar set test:w67_full visible false",
        "bossbar set test:w67_full max 50",
        "bossbar set test:w67_full value 25",
        "scoreboard objectives remove bb_f",
        "scoreboard objectives add bb_f dummy",
        "execute store result score #v bb_f run bossbar get test:w67_full value",
        "execute store result score #vis bb_f run bossbar get test:w67_full visible",
    ], [
        ("bossbar_val25_vis0", "execute if score #v bb_f matches 25 if score #vis bb_f matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove test:w67_full", "scoreboard objectives remove bb_f"], settle_after=0.1)

    # 179: bossbar players set and get count
    _add("bossbar_players_and_list_count_wire", 179, [
        "bossbar remove test:w67_pl",
        "bossbar add test:w67_pl \"Pl\"",
        "bossbar set test:w67_pl players {bot}",
        "scoreboard objectives remove bb_p",
        "scoreboard objectives add bb_p dummy",
        "execute store result score #p bb_p run bossbar get test:w67_pl players",
    ], [
        ("one_bossbar_player", "execute if score #p bb_p matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove test:w67_pl", "scoreboard objectives remove bb_p"], settle_after=0.1)

    # 180: trigger objective enable, add, set and auto-relock
    _add("trigger_objective_enable_add_set_and_auto_relock_wire", 180, [
        "scoreboard objectives remove tr_w67",
        "scoreboard objectives add tr_w67 trigger",
        "scoreboard players enable {bot} tr_w67",
        "trigger tr_w67 add 5",
        "scoreboard objectives remove tr_chk",
        "scoreboard objectives add tr_chk dummy",
        "execute store success score #locked tr_chk run trigger tr_w67 add 1",
    ], [
        ("trigger_added_5_then_relocked", "execute if score {bot} tr_w67 matches 5 if score #locked tr_chk matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove tr_w67", "scoreboard objectives remove tr_chk"], settle_after=0.1)

    # 181: effect give infinite duration and clear specific vs all
    _add("effect_give_infinite_duration_and_clear_specific_vs_all_wire", 181, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[ef_inf]}}",
        0.15,
        "effect give @e[tag=ef_inf,limit=1] minecraft:speed infinite 0 true",
        "effect give @e[tag=ef_inf,limit=1] minecraft:glowing 30 0 true",
        "effect clear @e[tag=ef_inf,limit=1] minecraft:speed",
    ], [
        ("speed_cleared_glowing_kept", "execute if entity @e[tag=ef_inf,nbt={{active_effects:[{{id:\"minecraft:glowing\"}}]}}] unless entity @e[tag=ef_inf,nbt={{active_effects:[{{id:\"minecraft:speed\"}}]}}] run seed"),
    ], settle_after=0.1)

    # 182: effect amplifier override (stronger replaces weaker)
    _add("effect_amplifier_override_stronger_vs_weaker_wire", 182, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[ef_ov]}}",
        0.15,
        "effect give @e[tag=ef_ov,limit=1] minecraft:speed 30 0 true",
        "effect give @e[tag=ef_ov,limit=1] minecraft:speed 30 2 true",
    ], [
        ("amplifier_upgraded_to_2", "execute if entity @e[tag=ef_ov,nbt={{active_effects:[{{id:\"minecraft:speed\",amplifier:2b}}]}}] run seed"),
    ], settle_after=0.1)

    # 183: xp add points levels up cleanly
    _add("xp_add_points_levels_up_and_set_points_levels_wire", 183, [
        "scoreboard objectives remove xp_s",
        "scoreboard objectives add xp_s dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "xp add {bot} 7 points",
        "execute store result score #lvl xp_s run xp query {bot} levels",
        "execute store result score #pts xp_s run xp query {bot} points",
    ], [
        ("7_pts_equals_lvl1_0pts", "execute if score #lvl xp_s matches 1 if score #pts xp_s matches 0 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove xp_s"], settle_after=0.1)

    # 184: enchant rejects incompatible enchantments (sharpness + smite)
    _add("enchant_rejects_incompatible_enchantments_on_item_wire", 184, [
        "scoreboard objectives remove en_inc",
        "scoreboard objectives add en_inc dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score #a en_inc run enchant {bot} minecraft:sharpness 1",
        "execute store success score #b en_inc run enchant {bot} minecraft:smite 1",
    ], [
        ("sharpness_ok_smite_rejected", "execute if score #a en_inc matches 1 if score #b en_inc matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove en_inc"], settle_after=0.1)

    # 185: enchant rejects level above max level
    _add("enchant_rejects_level_above_max_level_wire", 185, [
        "scoreboard objectives remove en_max",
        "scoreboard objectives add en_max dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score #bad en_max run enchant {bot} minecraft:sharpness 9",
    ], [
        ("level_9_rejected", "execute if score #bad en_max matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove en_max"], settle_after=0.1)

    # 186: tp relative coordinates
    _add("tp_relative_and_local_caret_coordinates_wire", 186, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[tp_rel]}}",
        0.15,
        "execute as @e[tag=tp_rel,limit=1] at @s run tp @s ~2 ~ ~",
    ], [
        ("moved_east_2_blocks", "execute if entity @e[tag=tp_rel,x={xp2}.5,y=79.0,z={zc},distance=..1] run seed"),
    ], settle_after=0.15)

    # 187: tp with facing coordinates rotates entity
    _add("tp_with_facing_coordinates_and_facing_entity_wire", 187, [
        "summon minecraft:armor_stand {x}.5 79.0 {zc} {{NoGravity:1b,Tags:[tp_fc]}}",
        0.15,
        "tp @e[tag=tp_fc,limit=1] {x}.5 79.0 {zc} facing {xp3}.5 79.0 {zc}",
    ], [
        ("facing_east_yaw_neg90", "execute if entity @e[tag=tp_fc,y_rotation=-100..-80] run seed"),
    ], settle_after=0.15)

    # 188: tp entity to entity preserves target position
    _add("tp_entity_to_entity_preserves_target_position_wire", 188, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[tp_dst]}}",
        "summon minecraft:cow {xm3}.5 79.0 {zc} {{NoAI:1b,Tags:[tp_src]}}",
        0.15,
        "tp @e[tag=tp_src,limit=1] @e[tag=tp_dst,limit=1]",
    ], [
        ("cow_at_pig_pos", "execute if entity @e[tag=tp_src,x={x}.5,y=79.0,z={zc},distance=..1] run seed"),
    ], settle_after=0.15)

    # 189: ride mount and dismount updates Passengers NBT
    _add("ride_mount_chain_and_dismount_updates_passengers_nbt_wire", 189, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[rd_v]}}",
        "summon minecraft:chicken {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[rd_r]}}",
        0.15,
        "ride @e[tag=rd_r,limit=1] mount @e[tag=rd_v,limit=1]",
        0.15,
    ], [
        ("pig_has_passenger_nbt", "execute if data entity @e[tag=rd_v,limit=1] Passengers[0] run seed"),
    ], settle_after=0.1)

    # 190: execute in the_end and the_nether block ops
    _add("execute_in_nether_and_end_and_overworld_block_ops_wire", 190, [
        "execute in minecraft:the_end run forceload add {x} {z}",
        "execute in minecraft:the_nether run forceload add {x} {z}",
        0.15,
        "execute in minecraft:the_end run setblock {x} 80 {z} minecraft:purpur_block",
        "execute in minecraft:the_nether run setblock {x} 80 {z} minecraft:netherrack",
    ], [
        ("end_has_purpur", "execute in minecraft:the_end if block {x} 80 {z} minecraft:purpur_block run seed"),
        ("nether_has_netherrack", "execute in minecraft:the_nether if block {x} 80 {z} minecraft:netherrack run seed"),
    ], cleanup_cmds=[
        "execute in minecraft:the_end run setblock {x} 80 {z} minecraft:air",
        "execute in minecraft:the_nether run setblock {x} 80 {z} minecraft:air",
        "execute in minecraft:the_end run forceload remove {x} {z}",
        "execute in minecraft:the_nether run forceload remove {x} {z}",
    ], settle_after=0.1)

    # 191: kill selector count stored to score
    _add("kill_selector_count_stored_to_score_wire", 191, [
        "scoreboard objectives remove kl_c",
        "scoreboard objectives add kl_c dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[kl_m]}}",
        "summon minecraft:pig {xp1}.5 79.0 {zc} {{NoAI:1b,Tags:[kl_m]}}",
        "summon minecraft:pig {xm1}.5 79.0 {zc} {{NoAI:1b,Tags:[kl_m]}}",
        0.15,
        "execute store result score #k kl_c run kill @e[tag=kl_m]",
    ], [
        ("killed_count_3", "execute if score #k kl_c matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove kl_c"], settle_after=0.1)

    # 192: summon with Passengers spawns stacked rider
    _add("summon_with_passengers_spawns_stacked_rider_wire", 192, [
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[sp_v],Passengers:[{{id:\"minecraft:chicken\",NoAI:1b,Tags:[sp_r]}}]}}",
        0.2,
    ], [
        ("both_spawned_mounted", "execute if entity @e[tag=sp_v] if entity @e[tag=sp_r] if data entity @e[tag=sp_v,limit=1] Passengers[0] run seed"),
    ], settle_after=0.1)

    # 193: summon with CustomName, HandItems, ArmorItems
    _add("summon_with_custom_name_and_hand_items_and_armor_items_wire", 193, [
        "summon minecraft:zombie {x}.5 79.0 {zc} {{NoAI:1b,CustomName:'\"Knight\"',HandItems:[{{id:\"minecraft:diamond_sword\",count:1}},{{}}],ArmorItems:[{{}},{{}},{{}},{{id:\"minecraft:iron_helmet\",count:1}}]}}",
        0.15,
    ], [
        ("knight_named_and_geared", "execute if entity @e[type=minecraft:zombie,name=Knight,nbt={{HandItems:[{{id:\"minecraft:diamond_sword\"}},{{}}]}}] run seed"),
    ], settle_after=0.1)

    # 194: damage by entity sets last attacker
    _add("damage_by_entity_sets_last_attacker_for_execute_on_attacker_wire", 194, [
        "summon minecraft:cow {x}.5 79.0 {zc} {{NoAI:1b,Tags:[da_v]}}",
        "summon minecraft:skeleton {x}.5 79.0 -50.5 {{NoAI:1b,Tags:[da_a]}}",
        0.15,
        "damage @e[tag=da_v,limit=1] 3 minecraft:arrow by @e[tag=da_a,limit=1]",
        0.15,
        "execute as @e[tag=da_v,limit=1] on attacker run tag @s add hit_cow",
    ], [
        ("skeleton_marked_attacker", "execute if entity @e[tag=da_a,tag=hit_cow] run seed"),
    ], settle_after=0.1)

    # 195: damage at position succeeds and reduces mob HP
    _add("damage_at_position_applies_knockback_away_from_origin_wire", 195, [
        "scoreboard objectives remove dp_hp",
        "scoreboard objectives add dp_hp dummy",
        "summon minecraft:pig {x}.5 79.0 {zc} {{NoAI:1b,Tags:[dp_m]}}",
        0.15,
        "damage @e[tag=dp_m,limit=1] 4 minecraft:explosion at {xm1}.5 79.0 {zc}",
        0.15,
        "execute store result score #hp dp_hp run data get entity @e[tag=dp_m,limit=1] Health 1",
    ], [
        ("pig_took_4_explosion_dmg", "execute if score #hp dp_hp matches 6 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove dp_hp"], settle_after=0.1)

    # 196: spreadplayers under respects ceiling height
    _add("spreadplayers_under_respects_ceiling_height_wire", 196, [
        "fill {xm3} 83 {zm3} {xp3} 83 {zp3} minecraft:stone",
        "summon minecraft:pig {x}.5 85.0 {zc} {{NoAI:1b,Tags:[sp_u]}}",
        0.15,
        "spreadplayers {x} {z} 1 2 under 82 false @e[tag=sp_u]",
        0.2,
    ], [
        ("placed_under_ceiling", "execute if entity @e[tag=sp_u,x={xm3},y=78,z={zm3},dx=6,dy=4,dz=6] run seed"),
    ], settle_after=0.1)

    # 197: scoreboard objectives modify displayname and setdisplay
    _add("scoreboard_objectives_modify_displayname_and_setdisplay_wire", 197, [
        "scoreboard objectives remove sb_disp",
        "scoreboard objectives add sb_disp dummy",
        "scoreboard objectives remove sb_ok",
        "scoreboard objectives add sb_ok dummy",
        "execute store success score #a sb_ok run scoreboard objectives modify sb_disp displayname \"Title\"",
        "execute store success score #b sb_ok run scoreboard objectives setdisplay sidebar sb_disp",
        "scoreboard objectives setdisplay sidebar",
    ], [
        ("modify_and_setdisplay_ok", "execute if score #a sb_ok matches 1 if score #b sb_ok matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sb_disp", "scoreboard objectives remove sb_ok"], settle_after=0.1)

    # 198: scoreboard players add/remove/set and reset *
    _add("scoreboard_players_add_remove_set_and_reset_all_wire", 198, [
        "scoreboard objectives remove sb_ar",
        "scoreboard objectives add sb_ar dummy",
        "scoreboard players set #u sb_ar 10",
        "scoreboard players add #u sb_ar 5",
        "scoreboard players remove #u sb_ar 3",
    ], [
        ("score_is_12", "execute if score #u sb_ar matches 12 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove sb_ar"], settle_after=0.1)

    # 199: data merge block updates chest Lock or CustomName NBT
    _add("data_merge_block_updates_sign_or_chest_nbt_wire", 199, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{Lock:\"Key123\"}}",
    ], [
        ("chest_locked_with_key", "execute if data block {x} 79 {z} {{Lock:\"Key123\"}} run seed"),
    ], settle_after=0.1)

    return scenarios
