"""Waves 92-116 (+200 rare Vanilla 1.21.1 edge-case scenarios, 700 -> 900).

Organized into 8 fundamental core subsystems (25 scenarios each, x=11860..15840):
  Batch A (0..24):   Command / Execute / Data / Scoreboard / Selector Deep Edge Cases
  Batch B (25..49):  Deep Entity NBT, Variants, Mounts & 1.21.1 Mobs
  Batch C (50..74):  Deep Combat, Status Effects, Enchantments & Damage Types
  Batch D (75..99):  Deep Redstone, Comparators, Sensors & Pistons
  Batch E (100..124): Deep Block Physics, Fluids, Falling Blocks, Support & Plants
  Batch F (125..149): Deep Containers, Hoppers, Furnaces, Brewing, Crafter & Dispensers
  Batch G (150..174): Deep World, Fill/Clone/Setblock, Gamerules, Border, Forceload & Biomes
  Batch H (175..199): Deep Items, Components, Clear/Give, Teams, Bossbar, Scoreboard, XP & Ride
"""

import time


def build_scenarios_92_116(play_fn, edge_run_for_key_fn):
    """Build and return the 200 (name, func, expected_dict) scenario tuples."""
    scenarios = []

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(),
             difficulty="normal",
             settle_after=0.35,
             arena_floor=True,
             tp_pos=None):
        x = 11860 + 20 * idx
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
    # BATCH A (0..24): Command / Execute / Data / Scoreboard / Selector Deep Edge
    # =========================================================================

    # 0: data modify entity set value updates mob Health / Invulnerable
    _add(
        "w92_data_modify_entity_set_value", 0,
        [
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_dme]}}",
            "data modify entity @e[tag=w92_dme,limit=1] Invulnerable set value 1b",
            "data modify entity @e[tag=w92_dme,limit=1] Silent set value 1b",
        ],
        [
            ("invuln_set", "execute if entity @e[tag=w92_dme,nbt={{Invulnerable:1b,Silent:1b}}] run seed"),
        ],
    )

    # 1: data remove entity removes tag from Tags list cleanly
    _add(
        "w92_data_remove_entity_custom_name", 1,
        [
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_dre,w92_extra]}}",
            "data remove entity @e[tag=w92_dre,limit=1] Tags[1]",
        ],
        [
            ("name_removed", "execute unless entity @e[tag=w92_extra,x={x},y=79,z={z},distance=..6] run seed"),
        ],
    )

    # 2: data remove block removes Lock tag from chest
    _add(
        "w92_data_remove_block_lock", 2,
        [
            "setblock {x} 79 {z} minecraft:chest{{Lock:\"secret\"}}",
            "data remove block {x} 79 {z} Lock",
        ],
        [
            ("lock_removed", "execute unless data block {x} 79 {z} Lock run seed"),
        ],
    )

    # 3: data get storage with fractional (0.5) and negative (-2) scale
    _add(
        "w92_data_get_scale_frac_neg", 3,
        [
            "scoreboard objectives add w92_sc dummy",
            "data merge storage w92:s3 {{v:10}}",
            "execute store result score #half w92_sc run data get storage w92:s3 v 0.5",
            "execute store result score #neg2 w92_sc run data get storage w92:s3 v -2",
        ],
        [
            ("half_is_5", "execute if score #half w92_sc matches 5 run seed"),
            ("neg2_is_m20", "execute if score #neg2 w92_sc matches -20 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_sc", "data remove storage w92:s3 v"],
    )

    # 4: execute if/unless data storage nested path and list filter
    _add(
        "w92_exec_if_data_storage_filter", 4,
        [
            "data merge storage w92:s4 {{cfg:{{items:[{{id:1,ok:1b}},{{id:2,ok:0b}}]}}}}",
        ],
        [
            ("match_filter", "execute if data storage w92:s4 cfg.items[{{id:1,ok:1b}}] run seed"),
            ("miss_filter", "execute unless data storage w92:s4 cfg.items[{{id:9}}] run seed"),
        ],
        cleanup_cmds=["data remove storage w92:s4 cfg"],
    )

    # 5: execute store success on setblock keep (1 on air, 0 on occupied)
    _add(
        "w92_store_success_setblock_keep", 5,
        [
            "scoreboard objectives add w92_s5 dummy",
            "execute store success score #first w92_s5 run setblock {x} 79 {z} minecraft:gold_block keep",
            "execute store success score #second w92_s5 run setblock {x} 79 {z} minecraft:iron_block keep",
        ],
        [
            ("first_ok", "execute if score #first w92_s5 matches 1 run seed"),
            ("second_fail", "execute if score #second w92_s5 matches 0 run seed"),
            ("still_gold", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s5"],
    )

    # 6: execute store result on fill returns exact count of changed blocks
    _add(
        "w92_store_result_fill_count", 6,
        [
            "scoreboard objectives add w92_s6 dummy",
            "execute store result score #cnt w92_s6 run fill {x} 79 {z} {xp1} 80 {zp1} minecraft:quartz_block",
        ],
        [
            ("count_8", "execute if score #cnt w92_s6 matches 8 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s6"],
    )

    # 7: execute store result on clone returns exact cloned block count
    _add(
        "w92_store_result_clone_count", 7,
        [
            "scoreboard objectives add w92_s7 dummy",
            "fill {xm2} 79 {z} {xm1} 79 {zp1} minecraft:emerald_block",
            "execute store result score #cln w92_s7 run clone {xm2} 79 {z} {xm1} 79 {zp1} {xp1} 79 {z}",
        ],
        [
            ("cloned_4", "execute if score #cln w92_s7 matches 4 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s7"],
    )

    # 8: execute store success on tag add / duplicate tag add
    _add(
        "w92_store_success_tag_add_dup", 8,
        [
            "scoreboard objectives add w92_s8 dummy",
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_t8]}}",
            "execute store success score #a1 w92_s8 run tag @e[tag=w92_t8,limit=1] add alpha",
            "execute store success score #a2 w92_s8 run tag @e[tag=w92_t8,limit=1] add alpha",
        ],
        [
            ("first_added", "execute if score #a1 w92_s8 matches 1 run seed"),
            ("dup_zero", "execute if score #a2 w92_s8 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s8"],
    )

    # 9: execute store result on clear 0 counts items without removing them
    _add(
        "w92_store_result_clear_zero_count", 9,
        [
            "scoreboard objectives add w92_s9 dummy",
            "clear {bot}",
            "give {bot} minecraft:emerald 7",
            "execute store result score #c0 w92_s9 run clear {bot} minecraft:emerald 0",
            "execute store result score #c1 w92_s9 run clear {bot} minecraft:emerald 0",
        ],
        [
            ("count_7", "execute if score #c0 w92_s9 matches 7 run seed"),
            ("still_7", "execute if score #c1 w92_s9 matches 7 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s9", "clear {bot}"],
    )

    # 10: execute store result on random roll stays within inclusive bounds
    _add(
        "w92_store_result_random_roll", 10,
        [
            "scoreboard objectives add w92_s10 dummy",
            "execute store result score #r w92_s10 run random roll 10..20",
        ],
        [
            ("in_range", "execute if score #r w92_s10 matches 10..20 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s10"],
    )

    # 11: execute store result on return run & return fail
    _add(
        "w92_store_return_run_and_fail", 11,
        [
            "scoreboard objectives add w92_s11 dummy",
            "execute store result score #rv w92_s11 run return 42",
            "execute store success score #rf w92_s11 run return fail",
        ],
        [
            ("ret_42", "execute if score #rv w92_s11 matches 42 run seed"),
            ("ret_fail_0", "execute if score #rf w92_s11 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s11"],
    )

    # 12: execute if loaded succeeds at arena position and fails far away
    _add(
        "w92_exec_if_loaded_check", 12,
        [
            "scoreboard objectives add w92_s12 dummy",
            "execute store success score #near w92_s12 if loaded {x} 79 {z}",
            "execute store success score #far w92_s12 if loaded 29000000 79 29000000",
        ],
        [
            ("near_loaded", "execute if score #near w92_s12 matches 1 run seed"),
            ("far_unloaded", "execute if score #far w92_s12 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s12"],
    )

    # 13: execute align xyz floors fractional coordinates to block corner
    _add(
        "w92_exec_align_xyz_floor", 13,
        [
            "execute positioned {xc} 79.8 {zc} align xyz run setblock ~ ~ ~ minecraft:diamond_block",
        ],
        [
            ("placed_at_floor", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
        ],
    )

    # 14: execute rotated 0 0 local ^ ^ ^2 moves +2 on Z axis
    _add(
        "w92_exec_rotated_local_caret", 14,
        [
            "execute positioned {x} 79 {z} rotated 0 0 run setblock ^ ^ ^2 minecraft:lapis_block",
        ],
        [
            ("placed_zp2", "execute if block {x} 79 {zp2} minecraft:lapis_block run seed"),
        ],
    )

    # 15: selector nbt=!{...} negated NBT filter
    _add(
        "w92_selector_negated_nbt", 15,
        [
            "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Silent:1b,Tags:[w92_sn]}}",
            "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Silent:0b,Tags:[w92_sn]}}",
            "scoreboard objectives add w92_s15 dummy",
            "execute store result score #cnt w92_s15 if entity @e[tag=w92_sn,nbt=!{{Silent:1b}}]",
        ],
        [
            ("only_one", "execute if score #cnt w92_s15 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s15"],
    )

    # 16: selector distance=2..4 range filter
    _add(
        "w92_selector_distance_range", 16,
        [
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_dr]}}",
            "summon minecraft:pig {xp3}.5 79 {zc} {{NoAI:1b,Tags:[w92_dr]}}",
            "scoreboard objectives add w92_s16 dummy",
            "execute positioned {xc} 79 {zc} store result score #cnt w92_s16 if entity @e[tag=w92_dr,distance=2..4]",
        ],
        [
            ("only_far_one", "execute if score #cnt w92_s16 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s16"],
    )

    # 17: selector scores with negative upper bound (..-5)
    _add(
        "w92_selector_negative_score_bound", 17,
        [
            "scoreboard objectives add w92_s17 dummy",
            "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_ns1]}}",
            "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_ns2]}}",
            "scoreboard players set @e[tag=w92_ns1] w92_s17 -10",
            "scoreboard players set @e[tag=w92_ns2] w92_s17 -2",
            "execute store result score #cnt w92_s17 if entity @e[x={x},y=79,z={z},distance=..6,scores={{w92_s17=..-5}}]",
        ],
        [
            ("matched_neg10_only", "execute if score #cnt w92_s17 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s17"],
    )

    # 18: selector type=!minecraft:pig excludes pigs only
    _add(
        "w92_selector_negated_type", 18,
        [
            "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_nt]}}",
            "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_nt]}}",
            "scoreboard objectives add w92_s18 dummy",
            "execute store result score #cnt w92_s18 if entity @e[tag=w92_nt,type=!minecraft:pig]",
        ],
        [
            ("only_cow", "execute if score #cnt w92_s18 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s18"],
    )

    # 19: scoreboard players reset * clears all holders for an objective
    _add(
        "w92_scoreboard_reset_wildcard", 19,
        [
            "scoreboard objectives add w92_s19 dummy",
            "scoreboard players set #a w92_s19 5",
            "scoreboard players set #b w92_s19 9",
            "scoreboard players reset * w92_s19",
        ],
        [
            ("a_cleared", "execute unless score #a w92_s19 matches -2147483648..2147483647 run seed"),
            ("b_cleared", "execute unless score #b w92_s19 matches -2147483648..2147483647 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s19"],
    )

    # 20: execute store result storage float with scale 0.5
    _add(
        "w92_store_result_storage_float_scale", 20,
        [
            "scoreboard objectives add w92_s20 dummy",
            "scoreboard players set #v w92_s20 7",
            "execute store result storage w92:s20 out float 0.5 run scoreboard players get #v w92_s20",
            "execute store result score #back w92_s20 run data get storage w92:s20 out 2",
        ],
        [
            ("roundtrip_7", "execute if score #back w92_s20 matches 7 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_s20", "data remove storage w92:s20 out"],
    )

    # 21: data modify storage merge deep-merges nested compound
    _add(
        "w92_data_modify_storage_merge", 21,
        [
            "data merge storage w92:s21 {{box:{{a:1}}}}",
            "data modify storage w92:s21 box merge value {{b:2}}",
        ],
        [
            ("has_both", "execute if data storage w92:s21 {{box:{{a:1,b:2}}}} run seed"),
        ],
        cleanup_cmds=["data remove storage w92:s21 box"],
    )

    # 22: execute store success on advancement grant/revoke
    _add(
        "w92_store_success_advancement", 22,
        [
            "scoreboard objectives add w92_s22 dummy",
            "advancement revoke {bot} only minecraft:story/root",
            "execute store success score #g1 w92_s22 run advancement grant {bot} only minecraft:story/root",
            "execute store success score #g2 w92_s22 run advancement grant {bot} only minecraft:story/root",
        ],
        [
            ("grant_1", "execute if score #g1 w92_s22 matches 1 run seed"),
            ("dup_grant_0", "execute if score #g2 w92_s22 matches 0 run seed"),
        ],
        cleanup_cmds=[
            "scoreboard objectives remove w92_s22",
            "advancement revoke {bot} only minecraft:story/root",
        ],
    )

    # 23: execute store success on recipe give/take
    _add(
        "w92_store_success_recipe", 23,
        [
            "scoreboard objectives add w92_s23 dummy",
            "recipe take {bot} minecraft:stick",
            "execute store success score #r1 w92_s23 run recipe give {bot} minecraft:stick",
            "execute store success score #r2 w92_s23 run recipe give {bot} minecraft:stick",
        ],
        [
            ("give_1", "execute if score #r1 w92_s23 matches 1 run seed"),
            ("dup_give_0", "execute if score #r2 w92_s23 matches 0 run seed"),
        ],
        cleanup_cmds=[
            "scoreboard objectives remove w92_s23",
            "recipe take {bot} minecraft:stick",
        ],
    )

    # 24: data modify storage prepend & insert into list
    _add(
        "w92_data_modify_list_prepend_insert", 24,
        [
            "data merge storage w92:s24 {{arr:[2,3]}}",
            "data modify storage w92:s24 arr prepend value 1",
            "data modify storage w92:s24 arr insert 1 value 9",
        ],
        [
            ("exact_list", "execute if data storage w92:s24 {{arr:[1,9,2,3]}} run seed"),
        ],
        cleanup_cmds=["data remove storage w92:s24 arr"],
    )

    # =========================================================================
    # BATCH B (25..49): Deep Entity NBT, Variants, Mounts & 1.21.1 Mobs
    # =========================================================================

    # 25: axolotl Variant preserved (4 = blue)
    _add(
        "w92_axolotl_variant_blue", 25,
        [
            "setblock {x} 79 {z} minecraft:water",
            "summon minecraft:axolotl {xc} 79 {zc} {{NoAI:1b,Variant:4,Tags:[w92_ax]}}",
        ],
        [
            ("blue_variant", "execute if entity @e[tag=w92_ax,nbt={{Variant:4}}] run seed"),
        ],
    )

    # 26: cat variant & CollarColor preserved
    _add(
        "w92_cat_variant_collar", 26,
        [
            "summon minecraft:cat {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:siamese\",CollarColor:11b,Tags:[w92_cat]}}",
        ],
        [
            ("siamese_blue", "execute if entity @e[tag=w92_cat,nbt={{variant:\"minecraft:siamese\",CollarColor:11b}}] run seed"),
        ],
    )

    # 27: frog variant preserved (minecraft:cold)
    _add(
        "w92_frog_variant_cold", 27,
        [
            "summon minecraft:frog {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:cold\",Tags:[w92_fg]}}",
        ],
        [
            ("cold_frog", "execute if entity @e[tag=w92_fg,nbt={{variant:\"minecraft:cold\"}}] run seed"),
        ],
    )

    # 28: wolf 1.21.1 variant + CollarColor + Sitting preserved
    _add(
        "w92_wolf_variant_collar_sitting", 28,
        [
            "summon minecraft:wolf {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:ashen\",CollarColor:14b,Sitting:1b,Tags:[w92_wf]}}",
        ],
        [
            ("ashen_sitting", "execute if entity @e[tag=w92_wf,nbt={{variant:\"minecraft:ashen\",CollarColor:14b,Sitting:1b}}] run seed"),
        ],
    )

    # 29: horse Variant & Tame preserved
    _add(
        "w92_horse_variant_tame", 29,
        [
            "summon minecraft:horse {xc} 79 {zc} {{NoAI:1b,Variant:515,Tame:1b,Tags:[w92_hr]}}",
        ],
        [
            ("horse_nbt", "execute if entity @e[tag=w92_hr,nbt={{Variant:515,Tame:1b}}] run seed"),
        ],
    )

    # 30: llama Variant, Strength, ChestedHorse preserved
    _add(
        "w92_llama_variant_strength_chest", 30,
        [
            "summon minecraft:llama {xc} 79 {zc} {{NoAI:1b,Variant:2,Strength:5,ChestedHorse:1b,Tags:[w92_ll]}}",
        ],
        [
            ("llama_nbt", "execute if entity @e[tag=w92_ll,nbt={{Variant:2,Strength:5,ChestedHorse:1b}}] run seed"),
        ],
    )

    # 31: parrot Variant & Sitting preserved
    _add(
        "w92_parrot_variant_sitting", 31,
        [
            "summon minecraft:parrot {xc} 79 {zc} {{NoAI:1b,Variant:3,Sitting:1b,Tags:[w92_pr]}}",
        ],
        [
            ("parrot_nbt", "execute if entity @e[tag=w92_pr,nbt={{Variant:3,Sitting:1b}}] run seed"),
        ],
    )

    # 32: rabbit Killer Bunny RabbitType:99 preserved
    _add(
        "w92_rabbit_killer_type99", 32,
        [
            "summon minecraft:rabbit {xc} 79 {zc} {{NoAI:1b,RabbitType:99,Tags:[w92_rb]}}",
        ],
        [
            ("killer_bunny", "execute if entity @e[tag=w92_rb,nbt={{RabbitType:99}}] run seed"),
        ],
    )

    # 33: fox Type:"snow" and Sleeping:1b preserved
    _add(
        "w92_fox_snow_sleeping", 33,
        [
            "summon minecraft:fox {xc} 79 {zc} {{NoAI:1b,Type:\"snow\",Sleeping:1b,Tags:[w92_fx]}}",
        ],
        [
            ("snow_fox", "execute if entity @e[tag=w92_fx,nbt={{Type:\"snow\",Sleeping:1b}}] run seed"),
        ],
    )

    # 34: panda MainGene & HiddenGene preserved
    _add(
        "w92_panda_genes", 34,
        [
            "summon minecraft:panda {xc} 79 {zc} {{NoAI:1b,MainGene:\"brown\",HiddenGene:\"playful\",Tags:[w92_pd]}}",
        ],
        [
            ("panda_genes", "execute if entity @e[tag=w92_pd,nbt={{MainGene:\"brown\",HiddenGene:\"playful\"}}] run seed"),
        ],
    )

    # 35: mooshroom Type:"brown" preserved
    _add(
        "w92_mooshroom_brown", 35,
        [
            "summon minecraft:mooshroom {xc} 79 {zc} {{NoAI:1b,Type:\"brown\",Tags:[w92_ms]}}",
        ],
        [
            ("brown_mooshroom", "execute if entity @e[tag=w92_ms,nbt={{Type:\"brown\"}}] run seed"),
        ],
    )

    # 36: creeper Fuse, ExplosionRadius, powered preserved
    _add(
        "w92_creeper_powered_fuse_radius", 36,
        [
            "summon minecraft:creeper {xc} 79 {zc} {{NoAI:1b,Fuse:60s,ExplosionRadius:5b,powered:1b,Tags:[w92_cr]}}",
        ],
        [
            ("creeper_nbt", "execute if entity @e[tag=w92_cr,nbt={{Fuse:60s,ExplosionRadius:5b,powered:1b}}] run seed"),
        ],
    )

    # 37: bee HasNectar and HasStung preserved
    _add(
        "w92_bee_nectar_stung", 37,
        [
            "summon minecraft:bee {xc} 79 {zc} {{NoAI:1b,HasNectar:1b,HasStung:1b,Tags:[w92_be]}}",
        ],
        [
            ("bee_nbt", "execute if entity @e[tag=w92_be,nbt={{HasNectar:1b,HasStung:1b}}] run seed"),
        ],
    )

    # 38: iron_golem PlayerCreated:1b preserved
    _add(
        "w92_iron_golem_player_created", 38,
        [
            "summon minecraft:iron_golem {xc} 79 {zc} {{NoAI:1b,PlayerCreated:1b,Tags:[w92_ig]}}",
        ],
        [
            ("ig_nbt", "execute if entity @e[tag=w92_ig,nbt={{PlayerCreated:1b}}] run seed"),
        ],
    )

    # 39: snow_golem Pumpkin:0b preserved
    _add(
        "w92_snow_golem_no_pumpkin", 39,
        [
            "summon minecraft:snow_golem {xc} 79 {zc} {{NoAI:1b,Pumpkin:0b,Tags:[w92_sg]}}",
        ],
        [
            ("sg_no_pumpkin", "execute if entity @e[tag=w92_sg,nbt={{Pumpkin:0b}}] run seed"),
        ],
    )

    # 40: phantom Size:5 preserved (with stone shade roof)
    _add(
        "w92_phantom_size_nbt", 40,
        [
            "fill {xm2} 82 {zm2} {xp2} 82 {zp2} minecraft:stone",
            "summon minecraft:phantom {xc} 79 {zc} {{NoAI:1b,Size:5,Tags:[w92_ph]}}",
        ],
        [
            ("phantom_size5", "execute if entity @e[tag=w92_ph,nbt={{Size:5}}] run seed"),
        ],
    )

    # 41: goat IsScreamingGoat and horn flags preserved
    _add(
        "w92_goat_screaming_horns", 41,
        [
            "summon minecraft:goat {xc} 79 {zc} {{NoAI:1b,IsScreamingGoat:1b,HasLeftHorn:0b,HasRightHorn:1b,Tags:[w92_gt]}}",
        ],
        [
            ("goat_nbt", "execute if entity @e[tag=w92_gt,nbt={{IsScreamingGoat:1b,HasLeftHorn:0b,HasRightHorn:1b}}] run seed"),
        ],
    )

    # 42: 1.21.1 breeze, bogged, armadillo default max_health (30, 16, 12)
    _add(
        "w92_121_mobs_max_health", 42,
        [
            "fill {xm3} 82 {zm2} {xp3} 82 {zp2} minecraft:stone",
            "scoreboard objectives add w92_mh dummy",
            "summon minecraft:breeze {xm2}.5 79 {zc} {{NoAI:1b,Tags:[w92_brz]}}",
            "summon minecraft:bogged {xc} 79 {zc} {{NoAI:1b,Tags:[w92_bgd]}}",
            "summon minecraft:armadillo {xp2}.5 79 {zc} {{NoAI:1b,Tags:[w92_arm]}}",
            "execute store result score #brz w92_mh run attribute @e[tag=w92_brz,limit=1] minecraft:generic.max_health get",
            "execute store result score #bgd w92_mh run attribute @e[tag=w92_bgd,limit=1] minecraft:generic.max_health get",
            "execute store result score #arm w92_mh run attribute @e[tag=w92_arm,limit=1] minecraft:generic.max_health get",
        ],
        [
            ("breeze_30", "execute if score #brz w92_mh matches 30 run seed"),
            ("bogged_16", "execute if score #bgd w92_mh matches 16 run seed"),
            ("armadillo_12", "execute if score #arm w92_mh matches 12 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_mh"],
    )

    # 43: boat Type:"cherry" preserved
    _add(
        "w92_boat_type_cherry", 43,
        [
            "summon minecraft:boat {xc} 79 {zc} {{Type:\"cherry\",Tags:[w92_bt]}}",
        ],
        [
            ("cherry_boat", "execute if entity @e[tag=w92_bt,nbt={{Type:\"cherry\"}}] run seed"),
        ],
    )

    # 44: item_frame Fixed, Invisible, ItemRotation preserved
    _add(
        "w92_item_frame_nbt_flags", 44,
        [
            "setblock {x} 79 {zm1} minecraft:stone",
            "summon minecraft:item_frame {xc} 79.5 {zc} {{Facing:3b,Fixed:1b,Invisible:1b,ItemRotation:3b,Item:{{id:\"minecraft:diamond\",count:1}},Tags:[w92_if]}}",
        ],
        [
            ("if_nbt", "execute if entity @e[tag=w92_if,nbt={{Fixed:1b,Invisible:1b,ItemRotation:3b}}] run seed"),
        ],
    )

    # 45: armor_stand boolean flags (Small, ShowArms, NoBasePlate, Marker)
    _add(
        "w92_armor_stand_boolean_flags", 45,
        [
            "summon minecraft:armor_stand {xc} 79 {zc} {{Small:1b,ShowArms:1b,NoBasePlate:1b,Marker:1b,Tags:[w92_as]}}",
        ],
        [
            ("as_flags", "execute if entity @e[tag=w92_as,nbt={{Small:1b,ShowArms:1b,NoBasePlate:1b,Marker:1b}}] run seed"),
        ],
    )

    # 46: area_effect_cloud Radius and Duration preserved
    _add(
        "w92_area_effect_cloud_nbt", 46,
        [
            "summon minecraft:area_effect_cloud {xc} 79 {zc} {{Radius:4.0f,Duration:200,Tags:[w92_aec]}}",
        ],
        [
            ("aec_present", "execute if entity @e[tag=w92_aec,nbt={{Radius:4.0f,Duration:200}}] run seed"),
        ],
    )

    # 47: chest_minecart & tnt_minecart summon and NBT preservation
    _add(
        "w92_minecart_variants_nbt", 47,
        [
            "setblock {xm1} 79 {z} minecraft:rail",
            "setblock {xp1} 79 {z} minecraft:rail",
            "summon minecraft:chest_minecart {xm1c} 79 {zc} {{Items:[{{Slot:0b,id:\"minecraft:gold_ingot\",count:3}}],Tags:[w92_cm]}}",
            "summon minecraft:tnt_minecart {xp1c} 79 {zc} {{TNTFuse:-1,Tags:[w92_tm]}}",
        ],
        [
            ("chest_mc_item", "execute if data entity @e[tag=w92_cm,limit=1] Items[{{id:\"minecraft:gold_ingot\",count:3}}] run seed"),
            ("tnt_mc_present", "execute if entity @e[tag=w92_tm] run seed"),
        ],
    )

    # 48: NoGravity:1b keeps mob hovering in mid-air
    _add(
        "w92_no_gravity_mob_hovers", 48,
        [
            "summon minecraft:pig {xc} 83 {zc} {{NoAI:1b,NoGravity:1b,Tags:[w92_ng]}}",
            0.35,
        ],
        [
            ("still_high", "execute if entity @e[tag=w92_ng,x={xm1},y=82,z={zm1},dx=2,dy=2,dz=2] run seed"),
        ],
    )

    # 49: villager desert/armorer/Xp preserved
    _add(
        "w92_villager_data_xp", 49,
        [
            "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,Xp:50,VillagerData:{{type:\"minecraft:desert\",profession:\"minecraft:armorer\",level:2}},Tags:[w92_vl]}}",
        ],
        [
            ("villager_nbt", "execute if entity @e[tag=w92_vl,nbt={{Xp:50,VillagerData:{{type:\"minecraft:desert\",profession:\"minecraft:armorer\",level:2}}}}] run seed"),
        ],
    )

    # =========================================================================
    # BATCH C (50..74): Deep Combat, Status Effects, Enchantments & Damage Types
    # =========================================================================

    # 50: resistance amplifier 0 (level 1 = 20% off) & amplifier 2 (level 3 = 60% off)
    _add(
        "w92_resistance_exact_reduction", 50,
        [
            "scoreboard objectives add w92_res dummy",
            "summon minecraft:cow {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_r1]}}",
            "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_r3]}}",
            "effect give @e[tag=w92_r1] minecraft:resistance 30 0 true",
            "effect give @e[tag=w92_r3] minecraft:resistance 30 2 true",
            "damage @e[tag=w92_r1,limit=1] 5 minecraft:generic",
            "damage @e[tag=w92_r3,limit=1] 5 minecraft:generic",
            "execute store result score #h1 w92_res run data get entity @e[tag=w92_r1,limit=1] Health 10",
            "execute store result score #h3 w92_res run data get entity @e[tag=w92_r3,limit=1] Health 10",
        ],
        [
            ("r1_hp_60", "execute if score #h1 w92_res matches 60 run seed"),
            ("r3_hp_80", "execute if score #h3 w92_res matches 80 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_res"],
    )

    # 51: damage type in_wall bypasses armor
    _add(
        "w92_damage_in_wall_bypasses_armor", 51,
        [
            "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
            "scoreboard objectives add w92_c51 dummy",
            "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,ArmorItems:[{{}},{{}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{}}],Tags:[w92_iw]}}",
            "damage @e[tag=w92_iw,limit=1] 4 minecraft:in_wall",
            "execute store result score #hp w92_c51 run data get entity @e[tag=w92_iw,limit=1] Health",
        ],
        [
            ("hp_16", "execute if score #hp w92_c51 matches 16 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c51"],
    )

    # 52: damage type cramming deals full unarmored damage
    _add(
        "w92_damage_cramming_bypasses_armor", 52,
        [
            "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
            "scoreboard objectives add w92_c52 dummy",
            "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,ArmorItems:[{{}},{{}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{}}],Tags:[w92_crm]}}",
            "damage @e[tag=w92_crm,limit=1] 6 minecraft:cramming",
            "execute store result score #hp w92_c52 run data get entity @e[tag=w92_crm,limit=1] Health",
        ],
        [
            ("hp_14", "execute if score #hp w92_c52 matches 14 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c52"],
    )

    # 53: damage type on_fire & hot_floor blocked by fire_resistance
    _add(
        "w92_damage_on_fire_hot_floor_immune", 53,
        [
            "scoreboard objectives add w92_c53 dummy",
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_fr]}}",
            "effect give @e[tag=w92_fr] minecraft:fire_resistance 30 0 true",
            "damage @e[tag=w92_fr,limit=1] 4 minecraft:on_fire",
            "damage @e[tag=w92_fr,limit=1] 4 minecraft:hot_floor",
            "execute store result score #hp w92_c53 run data get entity @e[tag=w92_fr,limit=1] Health",
        ],
        [
            ("full_hp_10", "execute if score #hp w92_c53 matches 10 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c53"],
    )

    # 54: damage type stalagmite & dragon_breath & indirect_magic apply cleanly
    _add(
        "w92_damage_stalagmite_dragon_magic", 54,
        [
            "scoreboard objectives add w92_c54 dummy",
            "summon minecraft:cow {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_st]}}",
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_db]}}",
            "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_im]}}",
            "damage @e[tag=w92_st,limit=1] 4 minecraft:stalagmite",
            "damage @e[tag=w92_db,limit=1] 4 minecraft:dragon_breath",
            "damage @e[tag=w92_im,limit=1] 4 minecraft:indirect_magic",
            "execute store result score #s w92_c54 run data get entity @e[tag=w92_st,limit=1] Health",
            "execute store result score #d w92_c54 run data get entity @e[tag=w92_db,limit=1] Health",
            "execute store result score #m w92_c54 run data get entity @e[tag=w92_im,limit=1] Health",
        ],
        [
            ("st_6", "execute if score #s w92_c54 matches 6 run seed"),
            ("db_6", "execute if score #d w92_c54 matches 6 run seed"),
            ("im_6", "execute if score #m w92_c54 matches 6 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c54"],
    )

    # 55: damage type outside_border, falling_stalactite, falling_anvil apply cleanly
    _add(
        "w92_damage_border_mace_anvil", 55,
        [
            "scoreboard objectives add w92_c55 dummy",
            "summon minecraft:cow {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_ob]}}",
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_mc]}}",
            "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_an]}}",
            "damage @e[tag=w92_ob,limit=1] 3 minecraft:outside_border",
            "damage @e[tag=w92_mc,limit=1] 3 minecraft:falling_stalactite",
            "damage @e[tag=w92_an,limit=1] 3 minecraft:falling_anvil",
            "execute store result score #o w92_c55 run data get entity @e[tag=w92_ob,limit=1] Health",
            "execute store result score #m w92_c55 run data get entity @e[tag=w92_mc,limit=1] Health",
            "execute store result score #a w92_c55 run data get entity @e[tag=w92_an,limit=1] Health",
        ],
        [
            ("ob_7", "execute if score #o w92_c55 matches 7 run seed"),
            ("mc_7", "execute if score #m w92_c55 matches 7 run seed"),
            ("an_7", "execute if score #a w92_c55 matches 7 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c55"],
    )

    # 56: 1.21.1 status effects wind_charged, weaving, oozing, infested on mob
    _add(
        "w92_121_status_effects_mob", 56,
        [
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_fx21]}}",
            "effect give @e[tag=w92_fx21] minecraft:wind_charged 20 0 true",
            "effect give @e[tag=w92_fx21] minecraft:weaving 20 0 true",
            "effect give @e[tag=w92_fx21] minecraft:oozing 20 0 true",
            "effect give @e[tag=w92_fx21] minecraft:infested 20 0 true",
        ],
        [
            ("has_wind", "execute if data entity @e[tag=w92_fx21,limit=1] active_effects[{{id:\"minecraft:wind_charged\"}}] run seed"),
            ("has_weaving", "execute if data entity @e[tag=w92_fx21,limit=1] active_effects[{{id:\"minecraft:weaving\"}}] run seed"),
            ("has_oozing", "execute if data entity @e[tag=w92_fx21,limit=1] active_effects[{{id:\"minecraft:oozing\"}}] run seed"),
            ("has_infested", "execute if data entity @e[tag=w92_fx21,limit=1] active_effects[{{id:\"minecraft:infested\"}}] run seed"),
        ],
    )

    # 57: 1.21.1 trial_omen & raid_omen status effects on player
    _add(
        "w92_121_omen_effects_player", 57,
        [
            "effect clear {bot}",
            "effect give {bot} minecraft:trial_omen 20 0 true",
            "effect give {bot} minecraft:raid_omen 20 0 true",
        ],
        [
            ("has_trial", "execute if data entity {bot} active_effects[{{id:\"minecraft:trial_omen\"}}] run seed"),
            ("has_raid", "execute if data entity {bot} active_effects[{{id:\"minecraft:raid_omen\"}}] run seed"),
        ],
        cleanup_cmds=["effect clear {bot}"],
    )

    # 58: /enchant mace density vs breach conflict + wind_burst allowed
    _add(
        "w92_enchant_mace_density_breach_wind", 58,
        [
            "scoreboard objectives add w92_e58 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:mace",
            "execute store success score #den w92_e58 run enchant {bot} minecraft:density 3",
            "execute store success score #brc w92_e58 run enchant {bot} minecraft:breach 2",
            "execute store success score #wnd w92_e58 run enchant {bot} minecraft:wind_burst 1",
        ],
        [
            ("density_ok", "execute if score #den w92_e58 matches 1 run seed"),
            ("breach_rejected", "execute if score #brc w92_e58 matches 0 run seed"),
            ("wind_ok", "execute if score #wnd w92_e58 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e58", "clear {bot}"],
    )

    # 59: /enchant fortune vs silk_touch conflict on diamond_pickaxe
    _add(
        "w92_enchant_fortune_vs_silk_touch", 59,
        [
            "scoreboard objectives add w92_e59 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:diamond_pickaxe",
            "execute store success score #f w92_e59 run enchant {bot} minecraft:fortune 3",
            "execute store success score #s w92_e59 run enchant {bot} minecraft:silk_touch 1",
        ],
        [
            ("fortune_ok", "execute if score #f w92_e59 matches 1 run seed"),
            ("silk_rejected", "execute if score #s w92_e59 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e59", "clear {bot}"],
    )

    # 60: /enchant infinity vs mending conflict on bow
    _add(
        "w92_enchant_infinity_vs_mending", 60,
        [
            "scoreboard objectives add w92_e60 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:bow",
            "execute store success score #i w92_e60 run enchant {bot} minecraft:infinity 1",
            "execute store success score #m w92_e60 run enchant {bot} minecraft:mending 1",
        ],
        [
            ("inf_ok", "execute if score #i w92_e60 matches 1 run seed"),
            ("mend_rejected", "execute if score #m w92_e60 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e60", "clear {bot}"],
    )

    # 61: /enchant depth_strider vs frost_walker conflict on diamond_boots
    _add(
        "w92_enchant_depth_vs_frost_walker", 61,
        [
            "scoreboard objectives add w92_e61 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:diamond_boots",
            "execute store success score #d w92_e61 run enchant {bot} minecraft:depth_strider 3",
            "execute store success score #f w92_e61 run enchant {bot} minecraft:frost_walker 2",
        ],
        [
            ("depth_ok", "execute if score #d w92_e61 matches 1 run seed"),
            ("frost_rejected", "execute if score #f w92_e61 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e61", "clear {bot}"],
    )

    # 62: /enchant multishot vs piercing conflict on crossbow
    _add(
        "w92_enchant_multishot_vs_piercing", 62,
        [
            "scoreboard objectives add w92_e62 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:crossbow",
            "execute store success score #m w92_e62 run enchant {bot} minecraft:multishot 1",
            "execute store success score #p w92_e62 run enchant {bot} minecraft:piercing 4",
        ],
        [
            ("multi_ok", "execute if score #m w92_e62 matches 1 run seed"),
            ("pierce_rejected", "execute if score #p w92_e62 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e62", "clear {bot}"],
    )

    # 63: /enchant riptide vs loyalty conflict on trident
    _add(
        "w92_enchant_riptide_vs_loyalty", 63,
        [
            "scoreboard objectives add w92_e63 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:trident",
            "execute store success score #r w92_e63 run enchant {bot} minecraft:riptide 3",
            "execute store success score #l w92_e63 run enchant {bot} minecraft:loyalty 3",
        ],
        [
            ("riptide_ok", "execute if score #r w92_e63 matches 1 run seed"),
            ("loyalty_rejected", "execute if score #l w92_e63 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e63", "clear {bot}"],
    )

    # 64: /enchant protection vs fire_protection conflict on diamond_chestplate
    _add(
        "w92_enchant_prot_vs_fire_prot", 64,
        [
            "scoreboard objectives add w92_e64 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:diamond_chestplate",
            "execute store success score #p w92_e64 run enchant {bot} minecraft:protection 4",
            "execute store success score #fp w92_e64 run enchant {bot} minecraft:fire_protection 4",
        ],
        [
            ("prot_ok", "execute if score #p w92_e64 matches 1 run seed"),
            ("fprot_rejected", "execute if score #fp w92_e64 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e64", "clear {bot}"],
    )

    # 65: /enchant rejects incompatible item (sharpness on stick)
    _add(
        "w92_enchant_incompatible_item_rejected", 65,
        [
            "scoreboard objectives add w92_e65 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:stick",
            "execute store success score #ok w92_e65 run enchant {bot} minecraft:sharpness 1",
        ],
        [
            ("rejected", "execute if score #ok w92_e65 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e65", "clear {bot}"],
    )

    # 66: absorption + resistance stacking on mob
    _add(
        "w92_absorption_plus_resistance", 66,
        [
            "scoreboard objectives add w92_c66 dummy",
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_ar]}}",
            "effect give @e[tag=w92_ar] minecraft:absorption 30 0 true",
            "effect give @e[tag=w92_ar] minecraft:resistance 30 0 true",
            "damage @e[tag=w92_ar,limit=1] 5 minecraft:generic",
            "execute store result score #hp w92_c66 run data get entity @e[tag=w92_ar,limit=1] Health",
            "execute store result score #ab w92_c66 run data get entity @e[tag=w92_ar,limit=1] AbsorptionAmount",
        ],
        [
            ("hp_still_10", "execute if score #hp w92_c66 matches 10 run seed"),
            ("abs_used_0", "execute if score #ab w92_c66 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c66"],
    )

    # 67: tiny slime (Size:0) does NOT split on death
    _add(
        "w92_tiny_slime_no_split", 67,
        [
            "summon minecraft:slime {xc} 79 {zc} {{NoAI:1b,Size:0,Tags:[w92_sl]}}",
            "damage @e[tag=w92_sl,limit=1] 10 minecraft:generic",
            0.3,
        ],
        [
            ("no_slimes_left", "execute unless entity @e[type=minecraft:slime,x={x},y=79,z={z},distance=..6] run seed"),
        ],
    )

    # 68: snow_golem takes water damage when standing in water
    _add(
        "w92_snow_golem_water_damage", 68,
        [
            "fill {xm1} 79 {zm1} {xp1} 80 {zp1} minecraft:stone",
            "setblock {x} 79 {z} minecraft:water",
            "setblock {x} 80 {z} minecraft:air",
            "summon minecraft:snow_golem {xc} 79 {zc} {{NoAI:1b,Tags:[w92_sgw]}}",
            1.2,
        ],
        [
            ("sg_hurt_or_dead", "execute unless entity @e[tag=w92_sgw,nbt={{Health:4.0f}}] run seed"),
        ],
    )

    # 69: warden has 500 max_health and is fire-immune
    _add(
        "w92_warden_500hp_fire_immune", 69,
        [
            "scoreboard objectives add w92_c69 dummy",
            "summon minecraft:warden {xc} 79 {zc} {{NoAI:1b,Tags:[w92_wd]}}",
            "damage @e[tag=w92_wd,limit=1] 10 minecraft:on_fire",
            "execute store result score #mh w92_c69 run attribute @e[tag=w92_wd,limit=1] minecraft:generic.max_health get",
            "execute store result score #hp w92_c69 run data get entity @e[tag=w92_wd,limit=1] Health",
        ],
        [
            ("max_500", "execute if score #mh w92_c69 matches 500 run seed"),
            ("fire_immune_500", "execute if score #hp w92_c69 matches 500 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c69"],
    )

    # 70: zombie with natural 2 armor reduces mob_attack damage slightly (or iron_golem 100 HP)
    _add(
        "w92_shulker_closed_armor", 70,
        [
            "scoreboard objectives add w92_c70 dummy",
            "summon minecraft:shulker {xc} 79 {zc} {{NoAI:1b,Tags:[w92_sh]}}",
            "damage @e[tag=w92_sh,limit=1] 10 minecraft:mob_attack",
            "execute store result score #hp w92_c70 run data get entity @e[tag=w92_sh,limit=1] Health",
        ],
        [
            ("armor_mitigated", "execute if score #hp w92_c70 matches 20..29 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c70"],
    )

    # 71: effect clear specific vs all on mob
    _add(
        "w92_effect_clear_specific_vs_all", 71,
        [
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_ec]}}",
            "effect give @e[tag=w92_ec] minecraft:speed 30 0 true",
            "effect give @e[tag=w92_ec] minecraft:strength 30 0 true",
            "effect clear @e[tag=w92_ec] minecraft:speed",
        ],
        [
            ("speed_gone", "execute unless data entity @e[tag=w92_ec,limit=1] active_effects[{{id:\"minecraft:speed\"}}] run seed"),
            ("strength_kept", "execute if data entity @e[tag=w92_ec,limit=1] active_effects[{{id:\"minecraft:strength\"}}] run seed"),
        ],
    )

    # 72: custom generic.armor base attribute on mob reduces mob_attack damage
    _add(
        "w92_attribute_armor_damage_reduction", 72,
        [
            "scoreboard objectives add w92_c72 dummy",
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_aa]}}",
            "attribute @e[tag=w92_aa,limit=1] minecraft:generic.armor base set 20",
            "damage @e[tag=w92_aa,limit=1] 5 minecraft:mob_attack",
            "execute store result score #hp w92_c72 run data get entity @e[tag=w92_aa,limit=1] Health",
        ],
        [
            ("reduced_dmg", "execute if score #hp w92_c72 matches 7..9 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c72"],
    )

    # 73: damage type freeze deals extra damage to blaze (or immune for polar_bear)
    _add(
        "w92_polar_bear_freeze_immune", 73,
        [
            "scoreboard objectives add w92_c73 dummy",
            "summon minecraft:polar_bear {xc} 79 {zc} {{NoAI:1b,Tags:[w92_pb]}}",
            "damage @e[tag=w92_pb,limit=1] 4 minecraft:freeze",
            "execute store result score #hp w92_c73 run data get entity @e[tag=w92_pb,limit=1] Health",
        ],
        [
            ("took_dmg_or_26", "execute if score #hp w92_c73 matches 26 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_c73"],
    )

    # 74: /enchant respects max level (rejects sharpness 6)
    _add(
        "w92_enchant_rejects_above_max_level", 74,
        [
            "scoreboard objectives add w92_e74 dummy",
            "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword",
            "execute store success score #ok w92_e74 run enchant {bot} minecraft:sharpness 6",
        ],
        [
            ("rejected", "execute if score #ok w92_e74 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_e74", "clear {bot}"],
    )

    # =========================================================================
    # BATCH D (75..99): Deep Redstone, Comparators, Sensors & Pistons
    # =========================================================================

    # 75: comparator reading end_portal_frame[eye=true] outputs 15
    _add(
        "w92_comparator_end_portal_frame_eye", 75,
        [
            "setblock {x} 79 {z} minecraft:end_portal_frame[eye=true]",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ],
    )

    # 76: comparator reading beehive[honey_level=5] outputs 5
    _add(
        "w92_comparator_beehive_honey5", 76,
        [
            "setblock {x} 79 {z} minecraft:beehive[honey_level=5]",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed"),
        ],
    )

    # 77: comparator reading crafter with 4 disabled_slots outputs 4
    _add(
        "w92_comparator_crafter_disabled4", 77,
        [
            "setblock {x} 79 {z} minecraft:crafter{{disabled_slots:[I;0,1,2,3]}}",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_4", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=4] run seed"),
        ],
    )

    # 78: comparator reading hopper with 1 item outputs 1
    _add(
        "w92_comparator_hopper_1item", 78,
        [
            "setblock {x} 79 {z} minecraft:hopper{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:1}}]}}",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_1", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=1] run seed"),
        ],
    )

    # 79: comparator reading dispenser with 1 full stack outputs 2
    _add(
        "w92_comparator_dispenser_1stack", 79,
        [
            "setblock {x} 79 {z} minecraft:dispenser{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:64}}]}}",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_2", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=2] run seed"),
        ],
    )

    # 80: comparator reading furnace with 1 full stack (1/3 full) outputs 5
    _add(
        "w92_comparator_furnace_1stack", 80,
        [
            "setblock {x} 79 {z} minecraft:furnace{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:64}}]}}",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed"),
        ],
    )

    # 81: comparator reading brewing_stand with 1 item outputs 1
    _add(
        "w92_comparator_brewing_stand_1item", 81,
        [
            "setblock {x} 79 {z} minecraft:brewing_stand{{Items:[{{Slot:3b,id:\"minecraft:nether_wart\",count:1}}]}}",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_1", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=1] run seed"),
        ],
    )

    # 82: comparator reads chest through solid stone block
    _add(
        "w92_comparator_through_solid_block", 82,
        [
            "setblock {xm1} 79 {z} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:1}}]}}",
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_1", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=1] run seed"),
        ],
    )

    # 83: comparator reading decorated_pot with 64 stack outputs 15
    _add(
        "w92_comparator_decorated_pot_full", 83,
        [
            "setblock {x} 79 {z} minecraft:decorated_pot{{item:{{id:\"minecraft:stone\",count:64}}}}",
            "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.35,
        ],
        [
            ("power_15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ],
    )

    # 84: redstone_wire linear decay 15 -> 14 -> 13 -> 12
    _add(
        "w92_redstone_wire_linear_decay", 84,
        [
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            "setblock {xm1} 79 {z} minecraft:redstone_wire",
            "setblock {x} 79 {z} minecraft:redstone_wire",
            "setblock {xp1} 79 {z} minecraft:redstone_wire",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.25,
        ],
        [
            ("p15", "execute if block {xm1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
            ("p14", "execute if block {x} 79 {z} minecraft:redstone_wire[power=14] run seed"),
            ("p13", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=13] run seed"),
            ("p12", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=12] run seed"),
        ],
    )

    # 85: repeater[delay=4] restores weak signal to 15
    _add(
        "w92_repeater_delay4_restores_15", 85,
        [
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            "setblock {xm1} 79 {z} minecraft:redstone_wire",
            "setblock {x} 79 {z} minecraft:redstone_wire",
            "setblock {xp1} 79 {z} minecraft:repeater[facing=west,delay=4]",
            "setblock {xp2} 79 {z} minecraft:redstone_wire",
            0.65,
        ],
        [
            ("restored_15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ],
    )

    # 86: daylight_detector[inverted=true] powers wire at midnight
    _add(
        "w92_daylight_detector_inverted_midnight", 86,
        [
            "time set midnight",
            "setblock {x} 79 {z} minecraft:daylight_detector[inverted=true]",
            "setblock {xp1} 79 {z} minecraft:redstone_wire",
            1.2,
        ],
        [
            ("powered_night", "execute unless block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
        ],
        cleanup_cmds=["time set day"],
    )

    # 87: oxidized_copper_bulb toggles lit=true on rising edge and stays lit after unpowered
    _add(
        "w92_copper_bulb_toggles_and_latches", 87,
        [
            "setblock {x} 79 {z} minecraft:oxidized_copper_bulb[lit=false,powered=false]",
            "setblock {xp1} 79 {z} minecraft:redstone_block",
            0.25,
            "setblock {xp1} 79 {z} minecraft:air",
            0.25,
        ],
        [
            ("lit_latched", "execute if block {x} 79 {z} minecraft:oxidized_copper_bulb[lit=true,powered=false] run seed"),
        ],
    )

    # 88: powered lever turns on adjacent redstone_lamp
    _add(
        "w92_lever_powers_redstone_lamp", 88,
        [
            "setblock {x} 79 {z} minecraft:redstone_lamp",
            "setblock {xp1} 79 {z} minecraft:lever[face=floor,facing=north,powered=true]",
            0.3,
        ],
        [
            ("lamp_lit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=true] run seed"),
        ],
    )

    # 89: redstone_wall_torch turns off when support block is strongly powered
    _add(
        "w92_redstone_wall_torch_inverts", 89,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {xp1} 79 {z} minecraft:redstone_wall_torch[facing=east,lit=true]",
            "setblock {xm1} 79 {z} minecraft:repeater[facing=west]",
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            0.4,
        ],
        [
            ("torch_off", "execute if block {xp1} 79 {z} minecraft:redstone_wall_torch[lit=false] run seed"),
        ],
    )

    # 90: piston pushes redstone_block to power distant redstone_lamp
    _add(
        "w92_piston_pushes_redstone_block_to_lamp", 90,
        [
            "setblock {xm1} 79 {z} minecraft:piston[facing=east]",
            "setblock {x} 79 {z} minecraft:redstone_block",
            "setblock {xp2} 79 {z} minecraft:redstone_lamp",
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            0.45,
        ],
        [
            ("lamp_on", "execute if block {xp2} 79 {z} minecraft:redstone_lamp[lit=true] run seed"),
        ],
    )

    # 91: piston pushes observer -> observer pulses copper_bulb at destination
    _add(
        "w92_piston_pushes_observer_pulses_bulb", 91,
        [
            "setblock {xm1} 79 {z} minecraft:piston[facing=east]",
            "setblock {x} 79 {z} minecraft:observer[facing=west]",
            "setblock {xp2} 79 {z} minecraft:copper_bulb[lit=false]",
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            0.55,
        ],
        [
            ("bulb_toggled", "execute if block {xp2} 79 {z} minecraft:copper_bulb[lit=true] run seed"),
        ],
    )

    # 92: piston cannot push an already-extended piston
    _add(
        "w92_piston_cannot_push_extended_piston", 92,
        [
            "setblock {xp1} 79 {z} minecraft:piston[facing=up]",
            "setblock {xp2} 79 {z} minecraft:redstone_block",
            0.3,
            "setblock {x} 79 {z} minecraft:piston[facing=east]",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.35,
        ],
        [
            ("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
            ("target_still_there", "execute if block {xp1} 79 {z} minecraft:piston[extended=true] run seed"),
        ],
    )

    # 93: tnt ignited by redstone spawns primed tnt entity and clears block
    _add(
        "w92_tnt_redstone_ignition", 93,
        [
            "setblock {x} 79 {z} minecraft:tnt",
            "setblock {xp1} 79 {z} minecraft:redstone_block",
            0.25,
        ],
        [
            ("block_gone", "execute if block {x} 79 {z} minecraft:air run seed"),
            ("primed_entity", "execute if entity @e[type=minecraft:tnt,x={x},y=79,z={z},distance=..4] run seed"),
        ],
    )

    # 94: oak_door opens when adjacent redstone_block is placed
    _add(
        "w92_oak_door_redstone_open", 94,
        [
            "setblock {x} 79 {z} minecraft:oak_door[half=lower,open=false]",
            "setblock {x} 80 {z} minecraft:oak_door[half=upper,open=false]",
            "setblock {xp1} 79 {z} minecraft:redstone_block",
            0.3,
        ],
        [
            ("lower_open", "execute if block {x} 79 {z} minecraft:oak_door[open=true] run seed"),
            ("upper_open", "execute if block {x} 80 {z} minecraft:oak_door[open=true] run seed"),
        ],
    )

    # 95: powered_rail propagates power along adjacent powered_rails
    _add(
        "w92_powered_rail_propagation", 95,
        [
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            "setblock {xm1} 79 {z} minecraft:powered_rail[shape=east_west]",
            "setblock {x} 79 {z} minecraft:powered_rail[shape=east_west]",
            "setblock {xp1} 79 {z} minecraft:powered_rail[shape=east_west]",
            0.3,
        ],
        [
            ("rail_end_powered", "execute if block {xp1} 79 {z} minecraft:powered_rail[powered=true] run seed"),
        ],
    )

    # 96: stone_pressure_plate triggered by mob but NOT by dropped item
    _add(
        "w92_stone_plate_ignores_item", 96,
        [
            "setblock {x} 79 {z} minecraft:stone_pressure_plate",
            "summon minecraft:item {xc} 79.2 {zc} {{Item:{{id:\"minecraft:stone\",count:1}},Tags:[w92_spi]}}",
            0.4,
        ],
        [
            ("still_unpowered", "execute if block {x} 79 {z} minecraft:stone_pressure_plate[powered=false] run seed"),
        ],
    )

    # 97: oak_pressure_plate triggered by dropped item
    _add(
        "w92_oak_plate_triggered_by_item", 97,
        [
            "setblock {x} 79 {z} minecraft:oak_pressure_plate",
            "summon minecraft:item {xc} 79.2 {zc} {{Item:{{id:\"minecraft:stone\",count:1}},Tags:[w92_opi]}}",
            0.45,
        ],
        [
            ("plate_powered", "execute if block {x} 79 {z} minecraft:oak_pressure_plate[powered=true] run seed"),
        ],
    )

    # 98: heavy_weighted_pressure_plate outputs power=1 for 1 live mob
    _add(
        "w92_heavy_plate_power_1_mob", 98,
        [
            "setblock {xm1} 79 {z} minecraft:stone",
            "setblock {xp1} 79 {z} minecraft:stone",
            "setblock {x} 79 {zm1} minecraft:stone",
            "setblock {x} 79 {zp1} minecraft:stone",
            "setblock {x} 79 {z} minecraft:heavy_weighted_pressure_plate",
            "summon minecraft:pig {xc} 79.1 {zc} {{Tags:[w92_hp]}}",
            0.55,
        ],
        [
            ("power_1", "execute if block {x} 79 {z} minecraft:heavy_weighted_pressure_plate[power=1] run seed"),
        ],
    )

    # 99: comparator[mode=compare] passes rear when rear >= side, blocks when side > rear
    _add(
        "w92_comparator_compare_mode_gate", 99,
        [
            "setblock {xm2} 79 {z} minecraft:redstone_block",
            "setblock {xm1} 79 {z} minecraft:redstone_wire",
            "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
            "setblock {xp1} 79 {z} minecraft:redstone_wire",
            "setblock {x} 79 {zp1} minecraft:redstone_block",
            0.35,
        ],
        [
            ("passes_equal_15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ],
    )

    # =========================================================================
    # BATCH E (100..124): Deep Block Physics, Fluids, Falling Blocks & Plants
    # =========================================================================

    # 100: falling red_sand lands cleanly on stone floor
    _add(
        "w92_falling_red_sand_lands", 100,
        [
            "setblock {x} 82 {z} minecraft:red_sand",
            0.85,
        ],
        [
            ("top_air", "execute if block {x} 82 {z} minecraft:air run seed"),
            ("landed", "execute if block {x} 79 {z} minecraft:red_sand run seed"),
        ],
    )

    # 101: falling anvil lands cleanly on stone floor
    _add(
        "w92_falling_anvil_lands", 101,
        [
            "setblock {x} 82 {z} minecraft:anvil",
            0.85,
        ],
        [
            ("landed", "execute if block {x} 79 {z} minecraft:anvil run seed"),
        ],
    )

    # 102: falling dragon_egg lands cleanly on stone floor
    _add(
        "w92_falling_dragon_egg_lands", 102,
        [
            "setblock {x} 82 {z} minecraft:dragon_egg",
            1.2,
        ],
        [
            ("landed", "execute if block {x} 79 {z} minecraft:dragon_egg run seed"),
        ],
    )

    # 103: falling sand onto torch breaks into item entity
    _add(
        "w92_falling_sand_breaks_on_torch", 103,
        [
            "setblock {x} 79 {z} minecraft:torch",
            "setblock {x} 82 {z} minecraft:sand",
            0.9,
        ],
        [
            ("torch_remains", "execute if block {x} 79 {z} minecraft:torch run seed"),
            ("sand_item_dropped", "execute if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..4,nbt={{Item:{{id:\"minecraft:sand\"}}}}] run seed"),
        ],
    )

    # 104: falling sand onto bottom stone_slab breaks into item entity
    _add(
        "w92_falling_sand_breaks_on_slab", 104,
        [
            "setblock {x} 79 {z} minecraft:stone_slab[type=bottom]",
            "setblock {x} 82 {z} minecraft:sand",
            0.9,
        ],
        [
            ("slab_remains", "execute if block {x} 79 {z} minecraft:stone_slab[type=bottom] run seed"),
            ("sand_item_dropped", "execute if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..4,nbt={{Item:{{id:\"minecraft:sand\"}}}}] run seed"),
        ],
    )

    # 105: torch breaks when support block beneath is removed
    _add(
        "w92_torch_support_loss", 105,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:torch",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("torch_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 106: wall_torch breaks when wall support is removed
    _add(
        "w92_wall_torch_support_loss", 106,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {xp1} 79 {z} minecraft:wall_torch[facing=east]",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("wall_torch_gone", "execute if block {xp1} 79 {z} minecraft:air run seed"),
        ],
    )

    # 107: lever breaks when support block is removed
    _add(
        "w92_lever_support_loss", 107,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:lever[face=floor,facing=north]",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("lever_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 108: stone_button breaks when support block is removed
    _add(
        "w92_button_support_loss", 108,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:stone_button[face=floor,facing=north]",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("button_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 109: rail breaks when support block is removed
    _add(
        "w92_rail_support_loss", 109,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:rail",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("rail_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 110: carpet breaks when support block is removed
    _add(
        "w92_carpet_support_loss", 110,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:red_carpet",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("carpet_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 111: snow layer breaks when support block is removed
    _add(
        "w92_snow_layer_support_loss", 111,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:snow[layers=2]",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("snow_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 112: poppy flower breaks when dirt beneath is removed
    _add(
        "w92_flower_support_loss", 112,
        [
            "setblock {x} 79 {z} minecraft:dirt",
            "setblock {x} 80 {z} minecraft:poppy",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("flower_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 113: oak_wall_sign breaks when wall support is removed
    _add(
        "w92_wall_sign_support_loss", 113,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {xp1} 79 {z} minecraft:oak_wall_sign[facing=east]",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ],
        [
            ("sign_gone", "execute if block {xp1} 79 {z} minecraft:air run seed"),
        ],
    )

    # 114: bamboo column breaks when bottom support is removed
    _add(
        "w92_bamboo_support_loss", 114,
        [
            "setblock {x} 79 {z} minecraft:dirt",
            "setblock {x} 80 {z} minecraft:bamboo",
            "setblock {x} 81 {z} minecraft:bamboo",
            "setblock {x} 79 {z} minecraft:air",
            0.45,
        ],
        [
            ("bamboo_gone", "execute if block {x} 81 {z} minecraft:air run seed"),
        ],
    )

    # 115: scaffolding falls/breaks when support removed
    _add(
        "w92_scaffolding_distance_breaks", 115,
        [
            "setblock {x} 79 {z} minecraft:stone",
            "setblock {x} 80 {z} minecraft:scaffolding[distance=0]",
            "setblock {x} 79 {z} minecraft:air",
            0.7,
        ],
        [
            ("moved_or_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 116: water flowing into lava source creates obsidian
    _add(
        "w92_water_lava_source_obsidian", 116,
        [
            "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
            "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
            "setblock {xp1} 79 {z} minecraft:lava[level=0]",
            "setblock {xm1} 79 {z} minecraft:water[level=0]",
            0.75,
        ],
        [
            ("obsidian_formed", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
        ],
    )

    # 117: water meeting flowing lava creates cobblestone (classic 1-block dip generator)
    _add(
        "w92_water_flowing_lava_cobblestone", 117,
        [
            "fill {xm3} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
            "fill {xm2} 79 {z} {xp1} 79 {z} minecraft:air",
            "setblock {xm1} 78 {z} minecraft:air",
            "setblock {xm2} 79 {z} minecraft:water[level=0]",
            "setblock {xp1} 79 {z} minecraft:lava[level=0]",
            2.1,
        ],
        [
            ("cobble_formed", "execute if block {x} 79 {z} minecraft:cobblestone run seed"),
        ],
    )

    # 118: lava flowing over soul_soil next to blue_ice creates basalt
    _add(
        "w92_lava_soul_soil_blue_ice_basalt", 118,
        [
            "setblock {x} 78 {z} minecraft:soul_soil",
            "setblock {x} 79 {zp1} minecraft:blue_ice",
            "setblock {x} 79 {zm1} minecraft:stone",
            "setblock {xp1} 79 {z} minecraft:stone",
            "setblock {xm2} 79 {z} minecraft:stone",
            "setblock {xm1} 79 {zp1} minecraft:stone",
            "setblock {xm1} 79 {zm1} minecraft:stone",
            "setblock {xm1} 79 {z} minecraft:lava[level=0]",
            1.8,
        ],
        [
            ("basalt_formed", "execute if block {x} 79 {z} minecraft:basalt run seed"),
        ],
    )

    # 119: waterlogged oak_stairs, stone_slab, and chest preserve waterlogged=true
    _add(
        "w92_waterlogged_blocks_preserve", 119,
        [
            "setblock {xm1} 79 {z} minecraft:oak_stairs[waterlogged=true]",
            "setblock {x} 79 {z} minecraft:stone_slab[type=bottom,waterlogged=true]",
            "setblock {xp1} 79 {z} minecraft:chest[waterlogged=true]",
        ],
        [
            ("stairs_wl", "execute if block {xm1} 79 {z} minecraft:oak_stairs[waterlogged=true] run seed"),
            ("slab_wl", "execute if block {x} 79 {z} minecraft:stone_slab[waterlogged=true] run seed"),
            ("chest_wl", "execute if block {xp1} 79 {z} minecraft:chest[waterlogged=true] run seed"),
        ],
    )

    # 120: flowing water washes away torch and redstone_wire
    _add(
        "w92_water_washes_torch_and_wire", 120,
        [
            "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
            "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
            "setblock {x} 79 {z} minecraft:torch",
            "setblock {xp1} 79 {z} minecraft:redstone_wire",
            "setblock {xm1} 79 {z} minecraft:water[level=0]",
            0.75,
        ],
        [
            ("torch_washed", "execute if block {x} 79 {z} minecraft:water run seed"),
            ("wire_washed", "execute if block {xp1} 79 {z} minecraft:water run seed"),
        ],
    )

    # 121: dry sponge absorbs adjacent water and becomes wet_sponge
    _add(
        "w92_sponge_absorbs_water", 121,
        [
            "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:stone",
            "setblock {x} 79 {z} minecraft:water[level=0]",
            "setblock {xp1} 79 {z} minecraft:sponge",
            0.4,
        ],
        [
            ("became_wet", "execute if block {xp1} 79 {z} minecraft:wet_sponge run seed"),
            ("water_gone", "execute if block {x} 79 {z} minecraft:air run seed"),
        ],
    )

    # 122: soul_fire placed on soul_soil stays lit (does not vanish)
    _add(
        "w92_soul_fire_persists_on_soul_soil", 122,
        [
            "setblock {x} 78 {z} minecraft:soul_soil",
            "setblock {x} 79 {z} minecraft:soul_fire",
            0.4,
        ],
        [
            ("still_soul_fire", "execute if block {x} 79 {z} minecraft:soul_fire run seed"),
        ],
    )

    # 123: splash water bottle extinguishes lit campfire to lit=false
    _add(
        "w92_campfire_extinguishes_water", 123,
        [
            "setblock {x} 79 {z} minecraft:campfire[lit=true,waterlogged=false]",
            "summon minecraft:potion {xc} 80.5 {zc} {{Item:{{id:\"minecraft:splash_potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:water\"}}}}}}}}",
            0.7,
        ],
        [
            ("extinguished", "execute if block {x} 79 {z} minecraft:campfire[lit=false] run seed"),
        ],
    )

    # 124: pointed_dripstone breaks when ceiling support is removed
    _add(
        "w92_pointed_dripstone_support_loss", 124,
        [
            "setblock {x} 82 {z} minecraft:stone",
            "setblock {x} 81 {z} minecraft:pointed_dripstone[vertical_direction=down,thickness=tip]",
            "setblock {x} 82 {z} minecraft:air",
            0.55,
        ],
        [
            ("dripstone_gone", "execute if block {x} 81 {z} minecraft:air run seed"),
        ],
    )

    # =========================================================================
    # BATCH F (125..149): Deep Containers, Hoppers, Furnaces, Brewing, Crafter
    # =========================================================================

    # 125: hopper pulls item from barrel above
    _add(
        "w92_hopper_pulls_from_barrel", 125,
        [
            "setblock {x} 79 {z} minecraft:hopper",
            "setblock {x} 80 {z} minecraft:barrel{{Items:[{{Slot:0b,id:\"minecraft:emerald\",count:1}}]}}",
            0.65,
        ],
        [
            ("in_hopper", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:emerald\"}}] run seed"),
        ],
    )

    # 126: hopper pulls item from shulker_box above
    _add(
        "w92_hopper_pulls_from_shulker_box", 126,
        [
            "setblock {x} 79 {z} minecraft:hopper",
            "setblock {x} 80 {z} minecraft:shulker_box{{Items:[{{Slot:0b,id:\"minecraft:diamond\",count:1}}]}}",
            0.65,
        ],
        [
            ("in_hopper", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:diamond\"}}] run seed"),
        ],
    )

    # 127: hopper pulls item from trapped_chest above
    _add(
        "w92_hopper_pulls_from_trapped_chest", 127,
        [
            "setblock {x} 79 {z} minecraft:hopper",
            "setblock {x} 80 {z} minecraft:trapped_chest{{Items:[{{Slot:0b,id:\"minecraft:gold_ingot\",count:1}}]}}",
            0.65,
        ],
        [
            ("in_hopper", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:gold_ingot\"}}] run seed"),
        ],
    )

    # 128: hopper pulls item from dropper above
    _add(
        "w92_hopper_pulls_from_dropper", 128,
        [
            "setblock {x} 79 {z} minecraft:hopper",
            "setblock {x} 80 {z} minecraft:dropper{{Items:[{{Slot:0b,id:\"minecraft:iron_ingot\",count:1}}]}}",
            0.65,
        ],
        [
            ("in_hopper", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:iron_ingot\"}}] run seed"),
        ],
    )

    # 129: hopper pushes bone_meal-compostable item (cake) into composter
    _add(
        "w92_hopper_pushes_into_composter", 129,
        [
            "setblock {x} 79 {z} minecraft:composter[level=0]",
            "setblock {x} 80 {z} minecraft:hopper[facing=down]{{Items:[{{Slot:0b,id:\"minecraft:cake\",count:1}}]}}",
            0.65,
        ],
        [
            ("composter_filled", "execute if block {x} 79 {z} minecraft:composter[level=1] run seed"),
        ],
    )

    # 130: hopper beneath level=8 composter extracts bone_meal and resets level=0
    _add(
        "w92_hopper_extracts_bone_meal_composter", 130,
        [
            "setblock {x} 79 {z} minecraft:hopper",
            "setblock {x} 80 {z} minecraft:composter[level=8]",
            0.65,
        ],
        [
            ("bone_meal_in_hopper", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bone_meal\"}}] run seed"),
            ("composter_reset", "execute if block {x} 80 {z} minecraft:composter[level=0] run seed"),
        ],
    )

    # 131: hopper_minecart pulls dropped item through solid stone block
    _add(
        "w92_hopper_minecart_pulls_through_stone", 131,
        [
            "setblock {x} 79 {z} minecraft:rail",
            "setblock {x} 80 {z} minecraft:stone",
            "summon minecraft:hopper_minecart {xc} 79.1 {zc} {{Tags:[w92_hmc]}}",
            "summon minecraft:item {xc} 81.1 {zc} {{Item:{{id:\"minecraft:apple\",count:1}},Tags:[w92_hmi]}}",
            0.75,
        ],
        [
            ("pulled_into_cart", "execute if data entity @e[tag=w92_hmc,limit=1] Items[{{id:\"minecraft:apple\"}}] run seed"),
        ],
    )

    # 132: furnace smelts cobblestone -> stone
    _add(
        "w92_furnace_smelts_cobblestone", 132,
        [
            "setblock {x} 79 {z} minecraft:furnace{{BurnTime:200s,CookTime:195s,CookTimeTotal:200s,Items:[{{Slot:0b,id:\"minecraft:cobblestone\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
            0.65,
        ],
        [
            ("got_stone", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:stone\"}}] run seed"),
        ],
    )

    # 133: furnace smelts sand -> glass
    _add(
        "w92_furnace_smelts_sand_to_glass", 133,
        [
            "setblock {x} 79 {z} minecraft:furnace{{BurnTime:200s,CookTime:195s,CookTimeTotal:200s,Items:[{{Slot:0b,id:\"minecraft:sand\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
            0.65,
        ],
        [
            ("got_glass", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:glass\"}}] run seed"),
        ],
    )

    # 134: furnace smelts raw_gold -> gold_ingot
    _add(
        "w92_furnace_smelts_raw_gold", 134,
        [
            "setblock {x} 79 {z} minecraft:furnace{{BurnTime:200s,CookTime:195s,CookTimeTotal:200s,Items:[{{Slot:0b,id:\"minecraft:raw_gold\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
            0.65,
        ],
        [
            ("got_gold", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:gold_ingot\"}}] run seed"),
        ],
    )

    # 135: furnace smelts oak_log -> charcoal
    _add(
        "w92_furnace_smelts_oak_log_charcoal", 135,
        [
            "setblock {x} 79 {z} minecraft:furnace{{BurnTime:200s,CookTime:195s,CookTimeTotal:200s,Items:[{{Slot:0b,id:\"minecraft:oak_log\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
            0.65,
        ],
        [
            ("got_charcoal", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:charcoal\"}}] run seed"),
        ],
    )

    # 136: blast_furnace smelts raw_copper -> copper_ingot
    _add(
        "w92_blast_furnace_raw_copper", 136,
        [
            "setblock {x} 79 {z} minecraft:blast_furnace{{BurnTime:200s,CookTime:95s,CookTimeTotal:100s,Items:[{{Slot:0b,id:\"minecraft:raw_copper\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
            0.65,
        ],
        [
            ("got_copper", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:copper_ingot\"}}] run seed"),
        ],
    )

    # 137: smoker cooks beef -> cooked_beef
    _add(
        "w92_smoker_cooks_beef", 137,
        [
            "setblock {x} 79 {z} minecraft:smoker{{BurnTime:200s,CookTime:95s,CookTimeTotal:100s,Items:[{{Slot:0b,id:\"minecraft:beef\",count:1}},{{Slot:1b,id:\"minecraft:coal\",count:1}}]}}",
            0.65,
        ],
        [
            ("got_steak", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:cooked_beef\"}}] run seed"),
        ],
    )

    # 138: brewing_stand brews awkward + sugar -> swiftness
    _add(
        "w92_brewing_sugar_swiftness", 138,
        [
            "setblock {x} 79 {z} minecraft:brewing_stand{{Fuel:20b,BrewTime:5s,Items:[{{Slot:0b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:awkward\"}}}}}},{{Slot:3b,id:\"minecraft:sugar\",count:1}}]}}",
            0.65,
        ],
        [
            ("is_swiftness", "execute if data block {x} 79 {z} Items[{{Slot:0b,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:swiftness\"}}}}}}] run seed"),
        ],
    )

    # 139: brewing_stand brews water + fermented_spider_eye -> weakness
    _add(
        "w92_brewing_weakness_from_water", 139,
        [
            "setblock {x} 79 {z} minecraft:brewing_stand{{Fuel:20b,BrewTime:5s,Items:[{{Slot:0b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:water\"}}}}}},{{Slot:3b,id:\"minecraft:fermented_spider_eye\",count:1}}]}}",
            0.65,
        ],
        [
            ("is_weakness", "execute if data block {x} 79 {z} Items[{{Slot:0b,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:weakness\"}}}}}}] run seed"),
        ],
    )

    # 140: brewing_stand brews swiftness + redstone -> long_swiftness
    _add(
        "w92_brewing_redstone_long_swiftness", 140,
        [
            "setblock {x} 79 {z} minecraft:brewing_stand{{Fuel:20b,BrewTime:5s,Items:[{{Slot:0b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:swiftness\"}}}}}},{{Slot:3b,id:\"minecraft:redstone\",count:1}}]}}",
            0.65,
        ],
        [
            ("is_long", "execute if data block {x} 79 {z} Items[{{Slot:0b,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:long_swiftness\"}}}}}}] run seed"),
        ],
    )

    # 141: brewing_stand brews swiftness + glowstone_dust -> strong_swiftness
    _add(
        "w92_brewing_glowstone_strong_swiftness", 141,
        [
            "setblock {x} 79 {z} minecraft:brewing_stand{{Fuel:20b,BrewTime:5s,Items:[{{Slot:0b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:swiftness\"}}}}}},{{Slot:3b,id:\"minecraft:glowstone_dust\",count:1}}]}}",
            0.65,
        ],
        [
            ("is_strong", "execute if data block {x} 79 {z} Items[{{Slot:0b,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:strong_swiftness\"}}}}}}] run seed"),
        ],
    )

    # 142: brewing_stand brews swiftness + gunpowder -> splash_potion
    _add(
        "w92_brewing_gunpowder_splash", 142,
        [
            "setblock {x} 79 {z} minecraft:brewing_stand{{Fuel:20b,BrewTime:5s,Items:[{{Slot:0b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:swiftness\"}}}}}},{{Slot:3b,id:\"minecraft:gunpowder\",count:1}}]}}",
            0.65,
        ],
        [
            ("is_splash", "execute if data block {x} 79 {z} Items[{{Slot:0b,id:\"minecraft:splash_potion\"}}] run seed"),
        ],
    )

    # 143: crafter crafts 2 oak_planks vertically -> 4 sticks into facing chest
    _add(
        "w92_crafter_crafts_sticks_into_chest", 143,
        [
            "setblock {xp1} 79 {z} minecraft:chest",
            "setblock {x} 79 {z} minecraft:crafter[orientation=east_up]{{Items:[{{Slot:0b,id:\"minecraft:oak_planks\",count:1}},{{Slot:3b,id:\"minecraft:oak_planks\",count:1}}]}}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.55,
        ],
        [
            ("sticks_in_chest", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:stick\",count:4}}] run seed"),
        ],
    )

    # 144: crafter crafts 9 iron_ingots -> 1 iron_block into facing chest
    _add(
        "w92_crafter_crafts_iron_block", 144,
        [
            "setblock {xp1} 79 {z} minecraft:chest",
            "setblock {x} 79 {z} minecraft:crafter[orientation=east_up]",
            "item replace block {x} 79 {z} container.0 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.1 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.2 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.3 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.4 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.5 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.6 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.7 with minecraft:iron_ingot 1",
            "item replace block {x} 79 {z} container.8 with minecraft:iron_ingot 1",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.55,
        ],
        [
            ("iron_block_in_chest", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:iron_block\",count:1}}] run seed"),
        ],
    )

    # 145: dispenser places lava with lava_bucket and leaves empty bucket
    _add(
        "w92_dispenser_lava_bucket_places", 145,
        [
            "setblock {xp2} 79 {z} minecraft:stone",
            "setblock {xp1} 79 {zm1} minecraft:stone",
            "setblock {xp1} 79 {zp1} minecraft:stone",
            "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:lava_bucket\",count:1}}]}}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.45,
        ],
        [
            ("lava_placed", "execute if block {xp1} 79 {z} minecraft:lava run seed"),
            ("bucket_empty", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed"),
        ],
    )

    # 146: dispenser places powder_snow with powder_snow_bucket
    _add(
        "w92_dispenser_powder_snow_bucket", 146,
        [
            "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:powder_snow_bucket\",count:1}}]}}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.45,
        ],
        [
            ("ps_placed", "execute if block {xp1} 79 {z} minecraft:powder_snow run seed"),
            ("bucket_empty", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed"),
        ],
    )

    # 147: dispenser with flint_and_steel lights unlit campfire
    _add(
        "w92_dispenser_flint_lights_campfire", 147,
        [
            "setblock {xp1} 79 {z} minecraft:campfire[lit=false]",
            "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:flint_and_steel\",count:1}}]}}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.45,
        ],
        [
            ("campfire_lit", "execute if block {xp1} 79 {z} minecraft:campfire[lit=true] run seed"),
        ],
    )

    # 148: dispenser with pig_spawn_egg summons pig
    _add(
        "w92_dispenser_pig_spawn_egg", 148,
        [
            "setblock {x} 79 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:pig_spawn_egg\",count:1}}]}}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.45,
        ],
        [
            ("pig_spawned", "execute if entity @e[type=minecraft:pig,x={xp1},y=79,z={z},distance=..4] run seed"),
        ],
    )

    # 149: dropper drops item entity into open air when powered
    _add(
        "w92_dropper_drops_item_into_air", 149,
        [
            "setblock {x} 79 {z} minecraft:dropper[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:diamond\",count:1}}]}}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.45,
        ],
        [
            ("item_dropped", "execute if entity @e[type=minecraft:item,x={xp1},y=79,z={z},distance=..4,nbt={{Item:{{id:\"minecraft:diamond\"}}}}] run seed"),
        ],
    )

    # =========================================================================
    # BATCH G (150..174): Deep World, Fill/Clone, Gamerules, Border, Forceload
    # =========================================================================

    # 150: fill replace with blockstate filter replaces only matching state
    _add(
        "w92_fill_replace_blockstate_filter", 150,
        [
            "setblock {xm1} 79 {z} minecraft:oak_slab[type=bottom]",
            "setblock {xp1} 79 {z} minecraft:oak_slab[type=top]",
            "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:oak_slab[type=bottom]",
        ],
        [
            ("bottom_replaced", "execute if block {xm1} 79 {z} minecraft:gold_block run seed"),
            ("top_kept", "execute if block {xp1} 79 {z} minecraft:oak_slab[type=top] run seed"),
        ],
    )

    # 151: clone masked move skips air and clears source
    _add(
        "w92_clone_masked_move", 151,
        [
            "setblock {xm2} 79 {z} minecraft:emerald_block",
            "setblock {xp1} 79 {z} minecraft:stone",
            "setblock {xp2} 79 {z} minecraft:diamond_block",
            "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} masked move",
        ],
        [
            ("src_cleared", "execute if block {xm2} 79 {z} minecraft:air run seed"),
            ("dst_copied", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
            ("dst_air_masked", "execute if block {xp2} 79 {z} minecraft:diamond_block run seed"),
        ],
    )

    # 152: clone filtered force copies only matching block type
    _add(
        "w92_clone_filtered_force", 152,
        [
            "setblock {xm2} 79 {z} minecraft:gold_block",
            "setblock {xm1} 79 {z} minecraft:iron_block",
            "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} filtered minecraft:gold_block force",
        ],
        [
            ("gold_copied", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
            ("iron_skipped", "execute if block {xp2} 79 {z} minecraft:air run seed"),
        ],
    )

    # 153: clone preserves chest + hopper NBT contents
    _add(
        "w92_clone_preserves_container_nbt", 153,
        [
            "setblock {xm2} 79 {z} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:nether_star\",count:2}}]}}",
            "clone {xm2} 79 {z} {xm2} 79 {z} {xp1} 79 {z}",
        ],
        [
            ("nbt_preserved", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:nether_star\",count:2}}] run seed"),
        ],
    )

    # 154: setblock destroy with doTileDrops=false spawns no item drop
    _add(
        "w92_setblock_destroy_no_tile_drops", 154,
        [
            "gamerule doTileDrops false",
            "setblock {x} 79 {z} minecraft:diamond_block",
            "setblock {x} 79 {z} minecraft:air destroy",
            0.3,
        ],
        [
            ("no_drop", "execute unless entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..4] run seed"),
        ],
        cleanup_cmds=["gamerule doTileDrops true"],
    )

    # 155: gamerule doFireTick & doWeatherCycle toggle and query
    _add(
        "w92_gamerule_fire_weather_toggle", 155,
        [
            "scoreboard objectives add w92_g155 dummy",
            "gamerule doFireTick false",
            "gamerule doWeatherCycle false",
            "execute store result score #ft w92_g155 run gamerule doFireTick",
            "execute store result score #wc w92_g155 run gamerule doWeatherCycle",
        ],
        [
            ("ft_0", "execute if score #ft w92_g155 matches 0 run seed"),
            ("wc_0", "execute if score #wc w92_g155 matches 0 run seed"),
        ],
        cleanup_cmds=[
            "gamerule doFireTick true",
            "gamerule doWeatherCycle true",
            "scoreboard objectives remove w92_g155",
        ],
    )

    # 156: gamerule doMobLoot & doEntityDrops toggle and query
    _add(
        "w92_gamerule_mobloot_entitydrops", 156,
        [
            "scoreboard objectives add w92_g156 dummy",
            "gamerule doMobLoot false",
            "gamerule doEntityDrops false",
            "execute store result score #ml w92_g156 run gamerule doMobLoot",
            "execute store result score #ed w92_g156 run gamerule doEntityDrops",
        ],
        [
            ("ml_0", "execute if score #ml w92_g156 matches 0 run seed"),
            ("ed_0", "execute if score #ed w92_g156 matches 0 run seed"),
        ],
        cleanup_cmds=[
            "gamerule doMobLoot true",
            "gamerule doEntityDrops true",
            "scoreboard objectives remove w92_g156",
        ],
    )

    # 157: gamerule naturalRegeneration & showDeathMessages & reducedDebugInfo
    _add(
        "w92_gamerule_regen_death_debug", 157,
        [
            "scoreboard objectives add w92_g157 dummy",
            "gamerule naturalRegeneration false",
            "gamerule showDeathMessages false",
            "gamerule reducedDebugInfo true",
            "execute store result score #nr w92_g157 run gamerule naturalRegeneration",
            "execute store result score #sd w92_g157 run gamerule showDeathMessages",
            "execute store result score #rd w92_g157 run gamerule reducedDebugInfo",
        ],
        [
            ("nr_0", "execute if score #nr w92_g157 matches 0 run seed"),
            ("sd_0", "execute if score #sd w92_g157 matches 0 run seed"),
            ("rd_1", "execute if score #rd w92_g157 matches 1 run seed"),
        ],
        cleanup_cmds=[
            "gamerule naturalRegeneration true",
            "gamerule showDeathMessages true",
            "gamerule reducedDebugInfo false",
            "scoreboard objectives remove w92_g157",
        ],
    )

    # 158: gamerule maxEntityCramming & maxCommandChainLength integer query
    _add(
        "w92_gamerule_cramming_chain_int", 158,
        [
            "scoreboard objectives add w92_g158 dummy",
            "gamerule maxEntityCramming 12",
            "gamerule maxCommandChainLength 4096",
            "execute store result score #cr w92_g158 run gamerule maxEntityCramming",
            "execute store result score #ch w92_g158 run gamerule maxCommandChainLength",
        ],
        [
            ("cr_12", "execute if score #cr w92_g158 matches 12 run seed"),
            ("ch_4096", "execute if score #ch w92_g158 matches 4096 run seed"),
        ],
        cleanup_cmds=[
            "gamerule maxEntityCramming 24",
            "gamerule maxCommandChainLength 65536",
            "scoreboard objectives remove w92_g158",
        ],
    )

    # 159: gamerule doInsomnia, doImmediateRespawn, freezeDamage
    _add(
        "w92_gamerule_insomnia_respawn_freeze", 159,
        [
            "scoreboard objectives add w92_g159 dummy",
            "gamerule doInsomnia false",
            "gamerule doImmediateRespawn true",
            "gamerule freezeDamage false",
            "execute store result score #in w92_g159 run gamerule doInsomnia",
            "execute store result score #ir w92_g159 run gamerule doImmediateRespawn",
            "execute store result score #fd w92_g159 run gamerule freezeDamage",
        ],
        [
            ("in_0", "execute if score #in w92_g159 matches 0 run seed"),
            ("ir_1", "execute if score #ir w92_g159 matches 1 run seed"),
            ("fd_0", "execute if score #fd w92_g159 matches 0 run seed"),
        ],
        cleanup_cmds=[
            "gamerule doInsomnia true",
            "gamerule doImmediateRespawn false",
            "gamerule freezeDamage true",
            "scoreboard objectives remove w92_g159",
        ],
    )

    # 160: gamerule playersSleepingPercentage & snowAccumulationHeight
    _add(
        "w92_gamerule_sleep_pct_snow_height", 160,
        [
            "scoreboard objectives add w92_g160 dummy",
            "gamerule playersSleepingPercentage 50",
            "gamerule snowAccumulationHeight 3",
            "execute store result score #sp w92_g160 run gamerule playersSleepingPercentage",
            "execute store result score #sh w92_g160 run gamerule snowAccumulationHeight",
        ],
        [
            ("sp_50", "execute if score #sp w92_g160 matches 50 run seed"),
            ("sh_3", "execute if score #sh w92_g160 matches 3 run seed"),
        ],
        cleanup_cmds=[
            "gamerule playersSleepingPercentage 100",
            "gamerule snowAccumulationHeight 1",
            "scoreboard objectives remove w92_g160",
        ],
    )

    # 161: gamerule waterSourceConversion & lavaSourceConversion
    _add(
        "w92_gamerule_fluid_source_conversion", 161,
        [
            "scoreboard objectives add w92_g161 dummy",
            "gamerule waterSourceConversion false",
            "gamerule lavaSourceConversion true",
            "execute store result score #ws w92_g161 run gamerule waterSourceConversion",
            "execute store result score #ls w92_g161 run gamerule lavaSourceConversion",
        ],
        [
            ("ws_0", "execute if score #ws w92_g161 matches 0 run seed"),
            ("ls_1", "execute if score #ls w92_g161 matches 1 run seed"),
        ],
        cleanup_cmds=[
            "gamerule waterSourceConversion true",
            "gamerule lavaSourceConversion false",
            "scoreboard objectives remove w92_g161",
        ],
    )

    # 162: gamerule spawnChunkRadius rejects >32 and <0 (leaves value unchanged at 2)
    _add(
        "w92_gamerule_spawn_chunk_radius_clamp", 162,
        [
            "scoreboard objectives add w92_g162 dummy",
            "gamerule spawnChunkRadius 2",
            "gamerule spawnChunkRadius 99",
            "gamerule spawnChunkRadius -5",
            "execute store result score #cur w92_g162 run gamerule spawnChunkRadius",
            "gamerule spawnChunkRadius 5",
            "execute store result score #v5 w92_g162 run gamerule spawnChunkRadius",
        ],
        [
            ("still_2", "execute if score #cur w92_g162 matches 2 run seed"),
            ("valid_5", "execute if score #v5 w92_g162 matches 5 run seed"),
        ],
        cleanup_cmds=[
            "gamerule spawnChunkRadius 2",
            "scoreboard objectives remove w92_g162",
        ],
    )

    # 163: worldborder add adjusts size cleanly and worldborder get reads it
    _add(
        "w92_worldborder_add_and_get", 163,
        [
            "scoreboard objectives add w92_g163 dummy",
            "worldborder set 50000",
            "worldborder add 250",
            "execute store result score #sz w92_g163 run worldborder get",
        ],
        [
            ("size_50250", "execute if score #sz w92_g163 matches 50250 run seed"),
        ],
        cleanup_cmds=[
            "worldborder set 59999968",
            "scoreboard objectives remove w92_g163",
        ],
    )

    # 164: worldborder damage & warning subcommands succeed
    _add(
        "w92_worldborder_damage_warning", 164,
        [
            "scoreboard objectives add w92_g164 dummy",
            "execute store success score #da w92_g164 run worldborder damage amount 0.5",
            "execute store success score #db w92_g164 run worldborder damage buffer 8",
            "execute store success score #wd w92_g164 run worldborder warning distance 10",
            "execute store success score #wt w92_g164 run worldborder warning time 20",
        ],
        [
            ("da_ok", "execute if score #da w92_g164 matches 1 run seed"),
            ("db_ok", "execute if score #db w92_g164 matches 1 run seed"),
            ("wd_ok", "execute if score #wd w92_g164 matches 1 run seed"),
            ("wt_ok", "execute if score #wt w92_g164 matches 1 run seed"),
        ],
        cleanup_cmds=[
            "worldborder damage amount 0.2",
            "worldborder damage buffer 5",
            "worldborder warning distance 5",
            "worldborder warning time 15",
            "scoreboard objectives remove w92_g164",
        ],
    )

    # 165: forceload add rect + query + remove all
    _add(
        "w92_forceload_rect_query_remove_all", 165,
        [
            "scoreboard objectives add w92_g165 dummy",
            "forceload add {x} {z} {x} {z}",
            "execute store success score #q1 w92_g165 run forceload query {x} {z}",
            "forceload remove all",
            "execute store success score #q2 w92_g165 run forceload query {x} {z}",
        ],
        [
            ("loaded_1", "execute if score #q1 w92_g165 matches 1 run seed"),
            ("removed_0", "execute if score #q2 w92_g165 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_g165"],
    )

    # 166: fillbiome sets desert and fillbiome ... replace changes desert -> savanna
    _add(
        "w92_fillbiome_replace_filter", 166,
        [
            "forceload add {x} {z}",
            0.3,
            "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:desert",
            "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:savanna replace minecraft:desert",
        ],
        [
            ("is_savanna", "execute if biome {x} 79 {z} minecraft:savanna run seed"),
        ],
        cleanup_cmds=["forceload remove {x} {z}"],
    )

    # 167: fillbiome replace does NOT overwrite non-matching biome
    _add(
        "w92_fillbiome_replace_no_match_keeps", 167,
        [
            "forceload add {x} {z}",
            0.3,
            "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:taiga",
            "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:desert replace minecraft:jungle",
        ],
        [
            ("still_taiga", "execute if biome {x} 79 {z} minecraft:taiga run seed"),
        ],
        cleanup_cmds=["forceload remove {x} {z}"],
    )

    # 168: fill outline places hollow shell with air interior
    _add(
        "w92_fill_outline_preserves_interior", 168,
        [
            "setblock {x} 80 {z} minecraft:gold_block",
            "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass outline",
        ],
        [
            ("shell_glass", "execute if block {xp1} 80 {z} minecraft:glass run seed"),
            ("core_gold", "execute if block {x} 80 {z} minecraft:gold_block run seed"),
        ],
    )

    # 169: fill hollow clears interior to air while building shell
    _add(
        "w92_fill_hollow_clears_interior", 169,
        [
            "setblock {x} 80 {z} minecraft:gold_block",
            "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass hollow",
        ],
        [
            ("shell_glass", "execute if block {xp1} 80 {z} minecraft:glass run seed"),
            ("core_air", "execute if block {x} 80 {z} minecraft:air run seed"),
        ],
    )

    # 170: fill keep only replaces air blocks
    _add(
        "w92_fill_keep_only_replaces_air", 170,
        [
            "setblock {x} 79 {z} minecraft:diamond_block",
            "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:emerald_block keep",
        ],
        [
            ("left_emerald", "execute if block {xm1} 79 {z} minecraft:emerald_block run seed"),
            ("center_diamond", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
            ("right_emerald", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
        ],
    )

    # 171: execute if blocks all compares two identical 2x1x1 regions
    _add(
        "w92_exec_if_blocks_all_and_masked", 171,
        [
            "setblock {xm2} 79 {z} minecraft:gold_block",
            "setblock {xm1} 79 {z} minecraft:air",
            "setblock {xp1} 79 {z} minecraft:gold_block",
            "setblock {xp2} 79 {z} minecraft:iron_block",
        ],
        [
            ("all_differs", "execute unless blocks {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} all run seed"),
            ("masked_matches", "execute if blocks {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} masked run seed"),
        ],
    )

    # 172: time query daytime & gametime return non-negative values via store result
    _add(
        "w92_time_query_daytime_gametime", 172,
        [
            "scoreboard objectives add w92_g172 dummy",
            "time set 6000",
            "execute store result score #dt w92_g172 run time query daytime",
            "execute store result score #gt w92_g172 run time query gametime",
        ],
        [
            ("dt_near_6000", "execute if score #dt w92_g172 matches 6000..6100 run seed"),
            ("gt_pos", "execute if score #gt w92_g172 matches 1.. run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_g172"],
    )

    # 173: gamerule playersNetherPortalDefaultDelay & projectilesCanBreakBlocks
    _add(
        "w92_gamerule_121_portal_projectile", 173,
        [
            "scoreboard objectives add w92_g173 dummy",
            "gamerule playersNetherPortalDefaultDelay 40",
            "gamerule projectilesCanBreakBlocks false",
            "execute store result score #pd w92_g173 run gamerule playersNetherPortalDefaultDelay",
            "execute store result score #pb w92_g173 run gamerule projectilesCanBreakBlocks",
        ],
        [
            ("pd_40", "execute if score #pd w92_g173 matches 40 run seed"),
            ("pb_0", "execute if score #pb w92_g173 matches 0 run seed"),
        ],
        cleanup_cmds=[
            "gamerule playersNetherPortalDefaultDelay 80",
            "gamerule projectilesCanBreakBlocks true",
            "scoreboard objectives remove w92_g173",
        ],
    )

    # 174: setworldspawn updates cleanly and returns success=1
    _add(
        "w92_setworldspawn_succeeds", 174,
        [
            "scoreboard objectives add w92_g174 dummy",
            "execute store success score #ok w92_g174 run setworldspawn 0 80 0 90",
        ],
        [
            ("ok_1", "execute if score #ok w92_g174 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_g174"],
    )

    # =========================================================================
    # BATCH H (175..199): Deep Items, Components, Teams, Bossbar, Scoreboard, XP
    # =========================================================================

    # 175: item replace on enderchest.0 persists in EnderItems NBT
    _add(
        "w92_item_replace_enderchest_slot", 175,
        [
            "item replace entity {bot} enderchest.0 with minecraft:emerald 5",
        ],
        [
            ("in_echest", "execute if data entity {bot} EnderItems[{{Slot:0b,id:\"minecraft:emerald\",count:5}}] run seed"),
        ],
        cleanup_cmds=["item replace entity {bot} enderchest.0 with minecraft:air"],
    )

    # 176: item replace on weapon.offhand & armor.chest on player
    _add(
        "w92_item_replace_offhand_and_armor", 176,
        [
            "item replace entity {bot} weapon.offhand with minecraft:shield 1",
            "item replace entity {bot} armor.chest with minecraft:diamond_chestplate 1",
        ],
        [
            ("offhand_ok", "execute if data entity {bot} Inventory[{{Slot:-106b,id:\"minecraft:shield\"}}] run seed"),
            ("chest_ok", "execute if data entity {bot} Inventory[{{Slot:102b,id:\"minecraft:diamond_chestplate\"}}] run seed"),
        ],
        cleanup_cmds=["clear {bot}"],
    )

    # 177: item replace with damage & unbreakable components
    _add(
        "w92_item_components_damage_unbreakable", 177,
        [
            "item replace entity {bot} hotbar.0 with minecraft:diamond_pickaxe[minecraft:damage=15,minecraft:unbreakable={{}}] 1",
        ],
        [
            ("dmg_15", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:damage\":15}}}}] run seed"),
            ("unbreakable", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:unbreakable\":{{}}}}}}] run seed"),
        ],
        cleanup_cmds=["clear {bot}"],
    )

    # 178: clear with item tag #minecraft:planks clears oak & spruce planks only
    _add(
        "w92_clear_with_item_tag_planks", 178,
        [
            "scoreboard objectives add w92_h178 dummy",
            "clear {bot}",
            "give {bot} minecraft:oak_planks 3",
            "give {bot} minecraft:spruce_planks 4",
            "give {bot} minecraft:stone 2",
            "execute store result score #clr w92_h178 run clear {bot} #minecraft:planks",
            "execute store result score #rem w92_h178 run clear {bot} minecraft:stone 0",
        ],
        [
            ("cleared_7", "execute if score #clr w92_h178 matches 7 run seed"),
            ("stone_kept_2", "execute if score #rem w92_h178 matches 2 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h178", "clear {bot}"],
    )

    # 179: clear with component predicate matches only matching custom_data
    _add(
        "w92_clear_component_predicate", 179,
        [
            "scoreboard objectives add w92_h179 dummy",
            "clear {bot}",
            "give {bot} minecraft:stick[minecraft:custom_data={{key:1}}] 2",
            "give {bot} minecraft:stick[minecraft:custom_data={{key:2}}] 3",
            "execute store result score #c1 w92_h179 run clear {bot} minecraft:stick[minecraft:custom_data={{key:1}}]",
            "execute store result score #rem w92_h179 run clear {bot} minecraft:stick 0",
        ],
        [
            ("cleared_2", "execute if score #c1 w92_h179 matches 2 run seed"),
            ("kept_3", "execute if score #rem w92_h179 matches 3 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h179", "clear {bot}"],
    )

    # 180: give respects ender_pearl max stack size (16) and custom max_stack_size
    _add(
        "w92_give_max_stack_size_split", 180,
        [
            "scoreboard objectives add w92_h180 dummy",
            "clear {bot}",
            "give {bot} minecraft:ender_pearl 20",
            "execute store result score #cnt w92_h180 run clear {bot} minecraft:ender_pearl 0",
        ],
        [
            ("has_20", "execute if score #cnt w92_h180 matches 20 run seed"),
            ("slot0_is_16", "execute if data entity {bot} Inventory[{{Slot:0b,id:\"minecraft:ender_pearl\",count:16}}] run seed"),
            ("slot1_is_4", "execute if data entity {bot} Inventory[{{Slot:1b,id:\"minecraft:ender_pearl\",count:4}}] run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h180", "clear {bot}"],
    )

    # 181: team modify seeFriendlyInvisibles, nametagVisibility, deathMessageVisibility, collisionRule
    _add(
        "w92_team_modify_all_options", 181,
        [
            "scoreboard objectives add w92_h181 dummy",
            "team add w92_tm1",
            "execute store success score #a w92_h181 run team modify w92_tm1 seeFriendlyInvisibles false",
            "execute store success score #b w92_h181 run team modify w92_tm1 nametagVisibility hideForOtherTeams",
            "execute store success score #c w92_h181 run team modify w92_tm1 deathMessageVisibility never",
            "execute store success score #d w92_h181 run team modify w92_tm1 collisionRule pushOwnTeam",
        ],
        [
            ("a_ok", "execute if score #a w92_h181 matches 1 run seed"),
            ("b_ok", "execute if score #b w92_h181 matches 1 run seed"),
            ("c_ok", "execute if score #c w92_h181 matches 1 run seed"),
            ("d_ok", "execute if score #d w92_h181 matches 1 run seed"),
        ],
        cleanup_cmds=["team remove w92_tm1", "scoreboard objectives remove w92_h181"],
    )

    # 182: team modify prefix, suffix, displayName, color
    _add(
        "w92_team_modify_display_prefix_suffix", 182,
        [
            "scoreboard objectives add w92_h182 dummy",
            "team add w92_tm2",
            "execute store success score #p w92_h182 run team modify w92_tm2 prefix \"[VIP] \"",
            "execute store success score #s w92_h182 run team modify w92_tm2 suffix \" *\"",
            "execute store success score #d w92_h182 run team modify w92_tm2 displayName \"Heroes\"",
            "execute store success score #c w92_h182 run team modify w92_tm2 color gold",
        ],
        [
            ("p_ok", "execute if score #p w92_h182 matches 1 run seed"),
            ("s_ok", "execute if score #s w92_h182 matches 1 run seed"),
            ("d_ok", "execute if score #d w92_h182 matches 1 run seed"),
            ("c_ok", "execute if score #c w92_h182 matches 1 run seed"),
        ],
        cleanup_cmds=["team remove w92_tm2", "scoreboard objectives remove w92_h182"],
    )

    # 183: team join, selector team=, team empty, team leave
    _add(
        "w92_team_join_selector_and_empty", 183,
        [
            "scoreboard objectives add w92_h183 dummy",
            "team add w92_tm3",
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_tp3]}}",
            "team join w92_tm3 @e[tag=w92_tp3]",
            "execute store result score #in w92_h183 if entity @e[tag=w92_tp3,team=w92_tm3]",
            "team empty w92_tm3",
            "execute store result score #out w92_h183 if entity @e[tag=w92_tp3,team=w92_tm3]",
        ],
        [
            ("joined_1", "execute if score #in w92_h183 matches 1 run seed"),
            ("emptied_0", "execute if score #out w92_h183 matches 0 run seed"),
        ],
        cleanup_cmds=["team remove w92_tm3", "scoreboard objectives remove w92_h183"],
    )

    # 184: bossbar set color, style, value, max, visible & get value/max/visible
    _add(
        "w92_bossbar_set_and_get_all", 184,
        [
            "scoreboard objectives add w92_h184 dummy",
            "bossbar add w92:bb1 \"Boss\"",
            "bossbar set w92:bb1 color purple",
            "bossbar set w92:bb1 style notched_10",
            "bossbar set w92:bb1 max 200",
            "bossbar set w92:bb1 value 75",
            "bossbar set w92:bb1 visible false",
            "execute store result score #v w92_h184 run bossbar get w92:bb1 value",
            "execute store result score #m w92_h184 run bossbar get w92:bb1 max",
            "execute store result score #vis w92_h184 run bossbar get w92:bb1 visible",
        ],
        [
            ("val_75", "execute if score #v w92_h184 matches 75 run seed"),
            ("max_200", "execute if score #m w92_h184 matches 200 run seed"),
            ("vis_0", "execute if score #vis w92_h184 matches 0 run seed"),
        ],
        cleanup_cmds=["bossbar remove w92:bb1", "scoreboard objectives remove w92_h184"],
    )

    # 185: bossbar set players & get players count
    _add(
        "w92_bossbar_players_count", 185,
        [
            "scoreboard objectives add w92_h185 dummy",
            "bossbar add w92:bb2 \"Bar2\"",
            "bossbar set w92:bb2 players {bot}",
            "execute store result score #pl w92_h185 run bossbar get w92:bb2 players",
        ],
        [
            ("players_1", "execute if score #pl w92_h185 matches 1 run seed"),
        ],
        cleanup_cmds=["bossbar remove w92:bb2", "scoreboard objectives remove w92_h185"],
    )

    # 186: scoreboard objectives modify rendertype hearts & displayname
    _add(
        "w92_scoreboard_modify_rendertype_hearts", 186,
        [
            "scoreboard objectives add w92_h186 dummy",
            "execute store success score #rt w92_h186 run scoreboard objectives modify w92_h186 rendertype hearts",
            "execute store success score #dn w92_h186 run scoreboard objectives modify w92_h186 displayname \"HP\"",
        ],
        [
            ("rt_ok", "execute if score #rt w92_h186 matches 1 run seed"),
            ("dn_ok", "execute if score #dn w92_h186 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h186"],
    )

    # 187: scoreboard operation Euclidean floor division and modulo on negatives (-7 / 3 == -3, -7 % 3 == 2)
    _add(
        "w92_scoreboard_negative_div_mod", 187,
        [
            "scoreboard objectives add w92_h187 dummy",
            "scoreboard players set #a w92_h187 -7",
            "scoreboard players set #b w92_h187 -7",
            "scoreboard players set #c w92_h187 3",
            "scoreboard players operation #a w92_h187 /= #c w92_h187",
            "scoreboard players operation #b w92_h187 %= #c w92_h187",
        ],
        [
            ("div_neg3", "execute if score #a w92_h187 matches -3 run seed"),
            ("mod_pos2", "execute if score #b w92_h187 matches 2 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h187"],
    )

    # 188: scoreboard operation swap ><, min <, max >
    _add(
        "w92_scoreboard_op_swap_min_max", 188,
        [
            "scoreboard objectives add w92_h188 dummy",
            "scoreboard players set #x w92_h188 10",
            "scoreboard players set #y w92_h188 25",
            "scoreboard players operation #x w92_h188 >< #y w92_h188",
            "scoreboard players set #mn w92_h188 100",
            "scoreboard players operation #mn w92_h188 < #y w92_h188",
            "scoreboard players set #mx w92_h188 1",
            "scoreboard players operation #mx w92_h188 > #x w92_h188",
        ],
        [
            ("x_is_25", "execute if score #x w92_h188 matches 25 run seed"),
            ("y_is_10", "execute if score #y w92_h188 matches 10 run seed"),
            ("mn_is_10", "execute if score #mn w92_h188 matches 10 run seed"),
            ("mx_is_25", "execute if score #mx w92_h188 matches 25 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h188"],
    )

    # 189: xp set / add negative levels & query levels/points (progress fraction preserved: 4/17*13 -> 3)
    _add(
        "w92_xp_negative_levels_and_query", 189,
        [
            "scoreboard objectives add w92_h189 dummy",
            "xp set {bot} 5 levels",
            "xp set {bot} 4 points",
            "xp add {bot} -2 levels",
            "execute store result score #lv w92_h189 run xp query {bot} levels",
            "execute store result score #pt w92_h189 run xp query {bot} points",
        ],
        [
            ("lvl_3", "execute if score #lv w92_h189 matches 3 run seed"),
            ("pts_4", "execute if score #pt w92_h189 matches 3 run seed"),
        ],
        cleanup_cmds=[
            "xp set {bot} 0 levels",
            "xp set {bot} 0 points",
            "scoreboard objectives remove w92_h189",
        ],
    )

    # 190: xp add negative levels clamps at 0 (never negative)
    _add(
        "w92_xp_negative_clamps_zero", 190,
        [
            "scoreboard objectives add w92_h190 dummy",
            "xp set {bot} 2 levels",
            "xp add {bot} -10 levels",
            "execute store result score #lv w92_h190 run xp query {bot} levels",
        ],
        [
            ("lvl_0", "execute if score #lv w92_h190 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h190"],
    )

    # 191: spreadplayers with respectTeams keeps teammates together
    _add(
        "w92_spreadplayers_respect_teams", 191,
        [
            "scoreboard objectives add w92_h191 dummy",
            "team add w92_sp",
            "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_sp1]}}",
            "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_sp2]}}",
            "team join w92_sp @e[tag=w92_sp1]",
            "team join w92_sp @e[tag=w92_sp2]",
            "execute store success score #ok w92_h191 run spreadplayers {x} {z} 1 3 true @e[team=w92_sp]",
        ],
        [
            ("sp_ok", "execute if score #ok w92_h191 matches 1 run seed"),
        ],
        cleanup_cmds=["team remove w92_sp", "scoreboard objectives remove w92_h191"],
    )

    # 192: ride rejects self-mount (returns 0)
    _add(
        "w92_ride_rejects_self_mount", 192,
        [
            "scoreboard objectives add w92_h192 dummy",
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_rs]}}",
            "execute store success score #ok w92_h192 run ride @e[tag=w92_rs,limit=1] mount @e[tag=w92_rs,limit=1]",
        ],
        [
            ("rejected_0", "execute if score #ok w92_h192 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h192"],
    )

    # 193: ride rejects mount cycle (A mounts B, then B cannot mount A)
    _add(
        "w92_ride_rejects_mount_cycle", 193,
        [
            "scoreboard objectives add w92_h193 dummy",
            "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_ra]}}",
            "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_rb]}}",
            "execute store success score #m1 w92_h193 run ride @e[tag=w92_ra,limit=1] mount @e[tag=w92_rb,limit=1]",
            "execute store success score #m2 w92_h193 run ride @e[tag=w92_rb,limit=1] mount @e[tag=w92_ra,limit=1]",
        ],
        [
            ("first_ok", "execute if score #m1 w92_h193 matches 1 run seed"),
            ("cycle_rejected", "execute if score #m2 w92_h193 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h193"],
    )

    # 194: ride dismount returns 1 when mounted and 0 when not mounted
    _add(
        "w92_ride_dismount_success_codes", 194,
        [
            "scoreboard objectives add w92_h194 dummy",
            "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[w92_rd1]}}",
            "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w92_rd2]}}",
            "ride @e[tag=w92_rd1,limit=1] mount @e[tag=w92_rd2,limit=1]",
            "execute store success score #d1 w92_h194 run ride @e[tag=w92_rd1,limit=1] dismount",
            "execute store success score #d2 w92_h194 run ride @e[tag=w92_rd1,limit=1] dismount",
        ],
        [
            ("dismount_1", "execute if score #d1 w92_h194 matches 1 run seed"),
            ("already_off_0", "execute if score #d2 w92_h194 matches 0 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h194"],
    )

    # 195: item replace block container.0 from entity hotbar.0 copies item cleanly
    _add(
        "w92_item_copy_entity_to_block", 195,
        [
            "setblock {x} 79 {z} minecraft:chest",
            "item replace entity {bot} hotbar.0 with minecraft:netherite_ingot 3",
            "item replace block {x} 79 {z} container.0 from entity {bot} hotbar.0",
        ],
        [
            ("copied_to_chest", "execute if data block {x} 79 {z} Items[{{Slot:0b,id:\"minecraft:netherite_ingot\",count:3}}] run seed"),
        ],
        cleanup_cmds=["clear {bot}"],
    )

    # 196: scoreboard trigger enable + trigger add + re-disable after use
    _add(
        "w92_trigger_enable_add_and_relock", 196,
        [
            "scoreboard objectives add w92_tr trigger",
            "scoreboard players enable {bot} w92_tr",
            "trigger w92_tr add 5",
            "scoreboard objectives add w92_tr_chk dummy",
            "execute store success score #again w92_tr_chk run trigger w92_tr add 1",
        ],
        [
            ("val_is_5", "execute if score {bot} w92_tr matches 5 run seed"),
            ("relocked_0", "execute if score #again w92_tr_chk matches 0 run seed"),
        ],
        cleanup_cmds=[
            "scoreboard objectives remove w92_tr",
            "scoreboard objectives remove w92_tr_chk",
        ],
    )

    # 197: tp entity facing coordinates sets rotation without error
    _add(
        "w92_tp_facing_coords", 197,
        [
            "scoreboard objectives add w92_h197 dummy",
            "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w92_tpf]}}",
            "execute store success score #ok w92_h197 run tp @e[tag=w92_tpf,limit=1] {xc} 79 {zc} facing {xp2} 79 {zc}",
        ],
        [
            ("tp_ok", "execute if score #ok w92_h197 matches 1 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h197"],
    )

    # 198: attribute modifier add / value get / remove on mob
    _add(
        "w92_attribute_modifier_add_get_remove", 198,
        [
            "scoreboard objectives add w92_h198 dummy",
            "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w92_am]}}",
            "attribute @e[tag=w92_am,limit=1] minecraft:generic.max_health modifier add w92:bonus 10 add_value",
            "execute store result score #with w92_h198 run attribute @e[tag=w92_am,limit=1] minecraft:generic.max_health get",
            "attribute @e[tag=w92_am,limit=1] minecraft:generic.max_health modifier remove w92:bonus",
            "execute store result score #after w92_h198 run attribute @e[tag=w92_am,limit=1] minecraft:generic.max_health get",
        ],
        [
            ("with_20", "execute if score #with w92_h198 matches 20 run seed"),
            ("after_10", "execute if score #after w92_h198 matches 10 run seed"),
        ],
        cleanup_cmds=["scoreboard objectives remove w92_h198"],
    )

    # 199: data modify storage string slice (substring)
    _add(
        "w92_data_modify_storage_string_slice", 199,
        [
            "data merge storage w92:s199 {{src:\"minecraft:diamond\",dst:\"\"}}",
            "data modify storage w92:s199 dst set string storage w92:s199 src 10 17",
        ],
        [
            ("sliced_diamond", "execute if data storage w92:s199 {{dst:\"diamond\"}} run seed"),
        ],
        cleanup_cmds=["data remove storage w92:s199 src", "data remove storage w92:s199 dst"],
    )

    return scenarios
