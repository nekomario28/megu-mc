"""Waves 117-147 (+250 rare Vanilla 1.21.1 edge-case scenarios, 900 -> 1150).

Organized into 10 deep core subsystems (25 scenarios each, x=15860..20840):
  Batch 1  (0..24):   All 1.21.1 Rare Mob Types & Metadata / Spawn Parity
  Batch 2  (25..49):  Rare Non-Living & Technical Entities (Displays, Projectiles, Frames)
  Batch 3  (50..74):  Deep /execute Chaining, store, on, summon, align, facing, rotated
  Batch 4  (75..99):  Deep /data NBT Operations (Storage, Entity, Block, Substring, Scale)
  Batch 5  (100..124): Deep /scoreboard Arithmetic, Wildcards, Display & Boundaries
  Batch 6  (125..149): Deep /item, /give, /clear & 1.21.1 Item Data Components
  Batch 7  (150..174): Deep /attribute Modifiers, Base Values, Clamping & Stacking
  Batch 8  (175..199): Deep /damage Types, Resistance, Protection & Absorption Math
  Batch 9  (200..224): Deep /effect Status Effects, 1.21 Effects & Mob Immunities
  Batch 10 (225..249): Deep Teams, Bossbars, XP, Tags, Ride, Advancements & Recipes
"""

import time


def build_scenarios_117_147(play_fn, edge_run_for_key_fn):
    """Build and return the 250 (name, func, expected_dict) scenario tuples."""
    scenarios = []

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(),
             difficulty="normal",
             settle_after=0.18,
             arena_floor=True,
             tp_pos=None):
        x = 15860 + 20 * idx
        z = -52
        expected = {k: True for k, _ in checks}

        def _scenario(ctx, _x=x, _z=z, _setup=tuple(setup_cmds),
                      _checks=tuple(checks), _cleanup=tuple(cleanup_cmds),
                      _diff=difficulty, _settle=settle_after,
                      _floor=arena_floor, _tp=tp_pos):
            live = ctx.settle >= 0.1
            wait = 0.18 if live else 0.0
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
    # BATCH 1 (0..24): All 1.21.1 Rare Mob Types & Metadata / Spawn Parity
    # =========================================================================
    _rare_mobs = [
        (0,  "breeze",           "NoAI:1b,Tags:[w117_m0]",   "Health:30.0f"),
        (1,  "bogged",           "NoAI:1b,Tags:[w117_m1]",   "Health:16.0f"),
        (2,  "camel",            "NoAI:1b,Tags:[w117_m2]",   "Health:32.0f"),
        (3,  "sniffer",          "NoAI:1b,Tags:[w117_m3]",   "Health:14.0f"),
        (4,  "allay",            "NoAI:1b,Tags:[w117_m4]",   "Health:20.0f"),
        (5,  "tadpole",          "NoAI:1b,Tags:[w117_m5]",   "Health:6.0f"),
        (6,  "frog",             "NoAI:1b,Tags:[w117_m6],variant:\"minecraft:warm\"", "Health:10.0f"),
        (7,  "warden",           "NoAI:1b,Tags:[w117_m7]",   "Health:500.0f"),
        (8,  "goat",             "NoAI:1b,Tags:[w117_m8],IsScreamingGoat:1b", "Health:10.0f"),
        (9,  "glow_squid",       "NoAI:1b,Tags:[w117_m9]",   "Health:10.0f"),
        (10, "strider",          "NoAI:1b,Tags:[w117_m10]",  "Health:20.0f"),
        (11, "zoglin",           "NoAI:1b,Tags:[w117_m11]",  "Health:40.0f"),
        (12, "piglin_brute",     "NoAI:1b,Tags:[w117_m12],IsImmuneToZombification:1b", "Health:50.0f"),
        (13, "hoglin",           "NoAI:1b,Tags:[w117_m13],IsImmuneToZombification:1b", "Health:40.0f"),
        (14, "trader_llama",     "NoAI:1b,Tags:[w117_m14]",  None),
        (15, "wandering_trader", "NoAI:1b,Tags:[w117_m15]",  "Health:20.0f"),
        (16, "ravager",          "NoAI:1b,Tags:[w117_m16]",  "Health:100.0f"),
        (17, "pillager",         "NoAI:1b,Tags:[w117_m17]",  "Health:24.0f"),
        (18, "vindicator",       "NoAI:1b,Tags:[w117_m18]",  "Health:24.0f"),
        (19, "evoker",           "NoAI:1b,Tags:[w117_m19]",  "Health:24.0f"),
        (20, "vex",              "NoAI:1b,Tags:[w117_m20]",  "Health:14.0f"),
        (21, "phantom",          "NoAI:1b,Tags:[w117_m21]",  "Health:20.0f"),
        (22, "dolphin",          "NoAI:1b,Tags:[w117_m22]",  "Health:10.0f"),
        (23, "pufferfish",       "NoAI:1b,Tags:[w117_m23]",  "Health:3.0f"),
        (24, "tropical_fish",    "NoAI:1b,Tags:[w117_m24]",  "Health:3.0f"),
    ]
    for _i, _mob, _nbt, _hp_check in _rare_mobs:
        _tag = f"w117_m{_i}"
        _setup = [
            "setblock {x} 80 {z} minecraft:stone" if _mob == "phantom" else "setblock {x} 82 {z} minecraft:stone",
            f"summon minecraft:{_mob} {{xc}} 79 {{zc}} {{{{{_nbt}}}}}",
            0.15,
        ]
        if _mob in ("tadpole", "glow_squid", "dolphin", "pufferfish", "tropical_fish"):
            _setup = [
                "setblock {x} 79 {z} minecraft:water",
                f"summon minecraft:{_mob} {{xc}} 79 {{zc}} {{{{{_nbt}}}}}",
            ]
        _checks = [
            ("spawned", f"execute if entity @e[type=minecraft:{_mob},tag={_tag}] run seed"),
        ]
        if _hp_check:
            _checks.append(("hp_ok", f"execute if entity @e[tag={_tag},nbt={{{{{_hp_check}}}}}] run seed"))
        _add(f"w117_mob_spawn_{_mob}", _i, _setup, _checks, settle_after=0.22)

    # =========================================================================
    # BATCH 2 (25..49): Rare Non-Living & Technical Entities
    # =========================================================================
    _add("w117_entity_block_display", 25, [
        "summon minecraft:block_display {xc} 80 {zc} {{Tags:[w117_bd],block_state:{{Name:\"minecraft:diamond_block\"}}}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:block_display,tag=w117_bd] run seed"),
        ("state", "execute if data entity @e[tag=w117_bd,limit=1] block_state.Name run seed"),
    ])
    _add("w117_entity_item_display", 26, [
        "summon minecraft:item_display {xc} 80 {zc} {{Tags:[w117_id],item:{{id:\"minecraft:emerald\",count:1}}}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:item_display,tag=w117_id] run seed"),
        ("item", "execute if data entity @e[tag=w117_id,limit=1] item.id run seed"),
    ])
    _add("w117_entity_text_display", 27, [
        "summon minecraft:text_display {xc} 80 {zc} {{Tags:[w117_td],text:'\"hello\"'}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:text_display,tag=w117_td] run seed"),
        ("text", "execute if data entity @e[tag=w117_td,limit=1] text run seed"),
    ])
    _add("w117_entity_interaction", 28, [
        "summon minecraft:interaction {xc} 79 {zc} {{Tags:[w117_int],width:2.0f,height:2.0f}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:interaction,tag=w117_int] run seed"),
        ("dims", "execute if entity @e[tag=w117_int,nbt={{width:2.0f,height:2.0f}}] run seed"),
    ])
    _add("w117_entity_marker", 29, [
        "summon minecraft:marker {xc} 80 {zc} {{Tags:[w117_mk],data:{{k:42}}}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:marker,tag=w117_mk] run seed"),
        ("data", "execute if entity @e[tag=w117_mk,nbt={{data:{{k:42}}}}] run seed"),
    ])
    _add("w117_entity_area_effect_cloud", 30, [
        "summon minecraft:area_effect_cloud {xc} 79 {zc} {{Tags:[w117_aec],Duration:200,Radius:3.0f}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:area_effect_cloud,tag=w117_aec] run seed"),
    ])
    _add("w117_entity_armor_stand_flags", 31, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{Tags:[w117_as],Small:1b,ShowArms:1b,NoBasePlate:1b,Invisible:1b}}",
    ], [
        ("flags", "execute if entity @e[tag=w117_as,nbt={{Small:1b,ShowArms:1b,NoBasePlate:1b,Invisible:1b}}] run seed"),
    ])
    _add("w117_entity_armor_stand_marker", 32, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{Tags:[w117_asm],Marker:1b,NoGravity:1b}}",
    ], [
        ("marker", "execute if entity @e[tag=w117_asm,nbt={{Marker:1b,NoGravity:1b}}] run seed"),
    ])
    _add("w117_entity_item_frame", 33, [
        "setblock {x} 80 {zm1} minecraft:stone",
        "summon minecraft:item_frame {x} 80 {z} {{Tags:[w117_if],Facing:3b,Fixed:1b}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:item_frame,tag=w117_if] run seed"),
    ])
    _add("w117_entity_glow_item_frame", 34, [
        "setblock {x} 80 {zm1} minecraft:stone",
        "summon minecraft:glow_item_frame {x} 80 {z} {{Tags:[w117_gif],Facing:3b,Fixed:1b}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:glow_item_frame,tag=w117_gif] run seed"),
    ])
    _add("w117_entity_end_crystal", 35, [
        "summon minecraft:end_crystal {xc} 79 {zc} {{Tags:[w117_ec],ShowBottom:0b}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:end_crystal,tag=w117_ec,nbt={{ShowBottom:0b}}] run seed"),
    ])
    _add("w117_entity_tnt_fuse", 36, [
        "summon minecraft:tnt {xc} 79 {zc} {{Tags:[w117_tnt],fuse:200s}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:tnt,tag=w117_tnt] run seed"),
    ])
    _add("w117_entity_falling_block_nbt", 37, [
        "summon minecraft:falling_block {xc} 82 {zc} {{Tags:[w117_fb],BlockState:{{Name:\"minecraft:sand\"}},Time:1}}",
        0.75,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:sand run seed"),
    ], settle_after=0.2)
    _add("w117_entity_minecart_chest", 38, [
        "setblock {x} 79 {z} minecraft:rail",
        "summon minecraft:chest_minecart {xc} 79 {zc} {{Tags:[w117_cm]}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:chest_minecart,tag=w117_cm] run seed"),
    ])
    _add("w117_entity_minecart_hopper", 39, [
        "setblock {x} 79 {z} minecraft:rail",
        "summon minecraft:hopper_minecart {xc} 79 {zc} {{Tags:[w117_hm]}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:hopper_minecart,tag=w117_hm] run seed"),
    ])
    _add("w117_entity_minecart_furnace", 40, [
        "setblock {x} 79 {z} minecraft:rail",
        "summon minecraft:furnace_minecart {xc} 79 {zc} {{Tags:[w117_fm]}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:furnace_minecart,tag=w117_fm] run seed"),
    ])
    _add("w117_entity_minecart_tnt", 41, [
        "setblock {x} 79 {z} minecraft:rail",
        "summon minecraft:tnt_minecart {xc} 79 {zc} {{Tags:[w117_tm]}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:tnt_minecart,tag=w117_tm] run seed"),
    ])
    _add("w117_entity_boat_variant", 42, [
        "summon minecraft:boat {xc} 79 {zc} {{Tags:[w117_bt],Type:\"cherry\"}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:boat,tag=w117_bt,nbt={{Type:\"cherry\"}}] run seed"),
    ])
    _add("w117_entity_chest_boat", 43, [
        "summon minecraft:chest_boat {xc} 79 {zc} {{Tags:[w117_cb],Type:\"bamboo\"}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:chest_boat,tag=w117_cb,nbt={{Type:\"bamboo\"}}] run seed"),
    ])
    _add("w117_entity_item_pickup_delay", 44, [
        "summon minecraft:item {xc} 79 {zc} {{Tags:[w117_it],PickupDelay:32767s,Item:{{id:\"minecraft:diamond\",count:5}}}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:item,tag=w117_it,nbt={{Item:{{id:\"minecraft:diamond\",count:5}}}}] run seed"),
    ])
    _add("w117_entity_arrow_nbt", 45, [
        "summon minecraft:arrow {xc} 80 {zc} {{Tags:[w117_ar],NoGravity:1b,crit:1b}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:arrow,tag=w117_ar,nbt={{crit:1b}}] run seed"),
    ])
    _add("w117_entity_spectral_arrow", 46, [
        "summon minecraft:spectral_arrow {xc} 80 {zc} {{Tags:[w117_sa],NoGravity:1b,Duration:400}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:spectral_arrow,tag=w117_sa] run seed"),
    ])
    _add("w117_entity_trident", 47, [
        "summon minecraft:trident {xc} 80 {zc} {{Tags:[w117_tr],NoGravity:1b}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:trident,tag=w117_tr] run seed"),
    ])
    _add("w117_entity_xp_orb", 48, [
        "summon minecraft:experience_orb {xc} 80 {zc} {{Tags:[w117_xo],Value:17s}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:experience_orb,tag=w117_xo,nbt={{Value:17s}}] run seed"),
    ])
    _add("w117_entity_ominous_item_spawner", 49, [
        "summon minecraft:ominous_item_spawner {xc} 80 {zc} {{Tags:[w117_ois],spawn_item_after_ticks:200L,item:{{id:\"minecraft:diamond\",count:1}}}}",
    ], [
        ("exists", "execute if entity @e[type=minecraft:ominous_item_spawner,tag=w117_ois] run seed"),
    ])

    # =========================================================================
    # BATCH 3 (50..74): Deep /execute Chaining, store, on, summon, align, facing
    # =========================================================================
    _add("w117_exec_summon_and_tag", 50, [
        "execute positioned {xc} 79 {zc} summon minecraft:pig run tag @s add w117_esum",
    ], [
        ("tagged", "execute if entity @e[type=minecraft:pig,tag=w117_esum] run seed"),
    ])
    _add("w117_exec_on_vehicle", 51, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_veh]}}",
        "summon minecraft:chicken {xc} 79 {zc} {{NoAI:1b,Tags:[w117_pas]}}",
        "ride @e[tag=w117_pas,limit=1] mount @e[tag=w117_veh,limit=1]",
        "execute as @e[tag=w117_pas] on vehicle run tag @s add w117_got_veh",
    ], [
        ("got_veh", "execute if entity @e[tag=w117_veh,tag=w117_got_veh] run seed"),
    ])
    _add("w117_exec_on_passengers", 52, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_v2]}}",
        "summon minecraft:chicken {xc} 79 {zc} {{NoAI:1b,Tags:[w117_p2]}}",
        "ride @e[tag=w117_p2,limit=1] mount @e[tag=w117_v2,limit=1]",
        "execute as @e[tag=w117_v2] on passengers run tag @s add w117_got_pas",
    ], [
        ("got_pas", "execute if entity @e[tag=w117_p2,tag=w117_got_pas] run seed"),
    ])
    _add("w117_exec_on_attacker", 53, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_vic]}}",
        "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w117_atk]}}",
        "damage @e[tag=w117_vic,limit=1] 1 minecraft:mob_attack by @e[tag=w117_atk,limit=1]",
        "execute as @e[tag=w117_vic] on attacker run tag @s add w117_got_atk",
    ], [
        ("got_atk", "execute if entity @e[tag=w117_atk,tag=w117_got_atk] run seed"),
    ])
    _add("w117_exec_align_xyz", 54, [
        "execute positioned {xc} 79.8 {zc} align xyz run setblock ~ ~ ~ minecraft:gold_block",
    ], [
        ("aligned", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
    ])
    _add("w117_exec_positioned_as", 55, [
        "summon minecraft:armor_stand {xp2} 80 {zp1} {{NoGravity:1b,Tags:[w117_pa]}}",
        "execute positioned as @e[tag=w117_pa,limit=1] run setblock ~ ~ ~ minecraft:iron_block",
    ], [
        ("placed", "execute if block {xp2} 80 {zp1} minecraft:iron_block run seed"),
    ])
    _add("w117_exec_rotated_caret", 56, [
        "execute positioned {xc} 80 {zc} rotated 0 0 run setblock ^ ^ ^2 minecraft:emerald_block",
    ], [
        ("south2", "execute if block {x} 80 {zp2} minecraft:emerald_block run seed"),
    ])
    _add("w117_exec_rotated_90_caret", 57, [
        "execute positioned {xc} 80 {zc} rotated 90 0 run setblock ^ ^ ^2 minecraft:lapis_block",
    ], [
        ("west2", "execute if block {xm2} 80 {z} minecraft:lapis_block run seed"),
    ])
    _add("w117_exec_facing_pos", 58, [
        "execute positioned {xc} 80 {zc} facing {xp3} 80 {zc} run setblock ^ ^ ^2 minecraft:diamond_block",
    ], [
        ("east2", "execute if block {xp2} 80 {z} minecraft:diamond_block run seed"),
    ])
    _add("w117_exec_store_result_storage", 59, [
        "scoreboard objectives add w117_sr dummy",
        "scoreboard players set #a w117_sr 42",
        "execute store result storage w117:s59 val int 1 run scoreboard players get #a w117_sr",
    ], [
        ("stored", "execute if data storage w117:s59 {{val:42}} run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_sr", "data remove storage w117:s59 val"])
    _add("w117_exec_store_result_storage_scale", 60, [
        "scoreboard objectives add w117_srs dummy",
        "scoreboard players set #a w117_srs 10",
        "execute store result storage w117:s60 val double 0.5 run scoreboard players get #a w117_srs",
    ], [
        ("scaled", "execute if data storage w117:s60 {{val:5.0d}} run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_srs", "data remove storage w117:s60 val"])
    _add("w117_exec_store_result_bossbar_value", 61, [
        "bossbar add w117:bb61 \"bb61\"",
        "scoreboard objectives add w117_bb dummy",
        "scoreboard players set #a w117_bb 37",
        "execute store result bossbar w117:bb61 value run scoreboard players get #a w117_bb",
        "execute store result score #out w117_bb run bossbar get w117:bb61 value",
    ], [
        ("eq37", "execute if score #out w117_bb matches 37 run seed"),
    ], cleanup_cmds=["bossbar remove w117:bb61", "scoreboard objectives remove w117_bb"])
    _add("w117_exec_store_result_bossbar_max", 62, [
        "bossbar add w117:bb62 \"bb62\"",
        "scoreboard objectives add w117_bbm dummy",
        "scoreboard players set #a w117_bbm 250",
        "execute store result bossbar w117:bb62 max run scoreboard players get #a w117_bbm",
        "execute store result score #out w117_bbm run bossbar get w117:bb62 max",
    ], [
        ("eq250", "execute if score #out w117_bbm matches 250 run seed"),
    ], cleanup_cmds=["bossbar remove w117:bb62", "scoreboard objectives remove w117_bbm"])
    _add("w117_exec_store_result_entity_nbt", 63, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_sen]}}",
        "scoreboard objectives add w117_sen dummy",
        "scoreboard players set #v w117_sen 1",
        "execute store result entity @e[tag=w117_sen,limit=1] Invulnerable byte 1 run scoreboard players get #v w117_sen",
    ], [
        ("set1b", "execute if entity @e[tag=w117_sen,nbt={{Invulnerable:1b}}] run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_sen"])
    _add("w117_exec_store_result_block_nbt", 64, [
        "setblock {x} 79 {z} minecraft:furnace",
        "scoreboard objectives add w117_sbn dummy",
        "scoreboard players set #v w117_sbn 120",
        "execute store result block {x} 79 {z} BurnTime short 1 run scoreboard players get #v w117_sbn",
    ], [
        ("has_bt", "execute if data block {x} 79 {z} BurnTime run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_sbn"])
    _add("w117_exec_if_loaded", 65, [
        "scoreboard objectives add w117_ld dummy",
        "execute store success score #ok w117_ld if loaded {x} 79 {z}",
    ], [
        ("loaded", "execute if score #ok w117_ld matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_ld"])
    _add("w117_exec_if_dimension_overworld", 66, [
        "scoreboard objectives add w117_dim dummy",
        "execute in minecraft:overworld store success score #ow w117_dim if dimension minecraft:overworld",
        "execute in minecraft:overworld store success score #ne w117_dim if dimension minecraft:the_nether",
    ], [
        ("ow1", "execute if score #ow w117_dim matches 1 run seed"),
        ("ne0", "execute if score #ne w117_dim matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_dim"])
    _add("w117_exec_if_score_comparisons", 67, [
        "scoreboard objectives add w117_sc dummy",
        "scoreboard players set #a w117_sc 5",
        "scoreboard players set #b w117_sc 10",
        "scoreboard players set #c w117_sc 5",
    ], [
        ("lt", "execute if score #a w117_sc < #b w117_sc run seed"),
        ("le", "execute if score #a w117_sc <= #c w117_sc run seed"),
        ("eq", "execute if score #a w117_sc = #c w117_sc run seed"),
        ("ge", "execute if score #b w117_sc >= #a w117_sc run seed"),
        ("gt", "execute if score #b w117_sc > #a w117_sc run seed"),
        ("un_lt", "execute unless score #b w117_sc < #a w117_sc run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_sc"])
    _add("w117_exec_if_score_ranges", 68, [
        "scoreboard objectives add w117_rg dummy",
        "scoreboard players set #n w117_rg -3",
        "scoreboard players set #z w117_rg 0",
        "scoreboard players set #p w117_rg 7",
    ], [
        ("neg", "execute if score #n w117_rg matches ..-1 run seed"),
        ("zero", "execute if score #z w117_rg matches 0..0 run seed"),
        ("pos", "execute if score #p w117_rg matches 5.. run seed"),
        ("not_hi", "execute unless score #p w117_rg matches 8.. run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rg"])
    _add("w117_exec_if_blocks_all_and_masked", 69, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:air",
        "setblock {xp2} 79 {z} minecraft:stone",
        "setblock {xp2} 80 {z} minecraft:gold_block",
    ], [
        ("masked_ok", "execute if blocks {x} 79 {z} {x} 80 {z} {xp2} 79 {z} masked run seed"),
        ("all_fail", "execute unless blocks {x} 79 {z} {x} 80 {z} {xp2} 79 {z} all run seed"),
    ])
    _add("w117_exec_store_count_entities", 70, [
        "scoreboard objectives add w117_cnt dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_c70]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w117_c70]}}",
        "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[w117_c70]}}",
        "execute store result score #n w117_cnt if entity @e[tag=w117_c70]",
    ], [
        ("three", "execute if score #n w117_cnt matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_cnt"])
    _add("w117_exec_as_multiple_fanout", 71, [
        "scoreboard objectives add w117_fan dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_f71]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w117_f71]}}",
        "execute as @e[tag=w117_f71] run scoreboard players add #sum w117_fan 10",
    ], [
        ("sum20", "execute if score #sum w117_fan matches 20 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_fan"])
    _add("w117_exec_if_unset_score_false", 72, [
        "scoreboard objectives add w117_us dummy",
        "scoreboard players set #a w117_us 0",
    ], [
        ("unset_no_match", "execute unless score #missing w117_us matches 0 run seed"),
        ("unset_no_eq", "execute unless score #missing w117_us = #a w117_us run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_us"])
    _add("w117_exec_chained_at_positioned", 73, [
        "summon minecraft:armor_stand {x} 79 {z} {{NoGravity:1b,Tags:[w117_ch]}}",
        "execute at @e[tag=w117_ch,limit=1] positioned ~1 ~2 ~-1 run setblock ~ ~ ~ minecraft:obsidian",
    ], [
        ("placed", "execute if block {xp1} 81 {zm1} minecraft:obsidian run seed"),
    ])
    _add("w117_exec_if_unless_data_storage", 74, [
        "data modify storage w117:s74 a.b set value 9",
    ], [
        ("has_ab", "execute if data storage w117:s74 a.b run seed"),
        ("no_ac", "execute unless data storage w117:s74 a.c run seed"),
    ], cleanup_cmds=["data remove storage w117:s74 a"])

    # =========================================================================
    # BATCH 4 (75..99): Deep /data NBT Operations (Storage, Entity, Block)
    # =========================================================================
    _add("w117_data_storage_append_prepend", 75, [
        "data modify storage w117:d75 arr set value [2,3]",
        "data modify storage w117:d75 arr append value 4",
        "data modify storage w117:d75 arr prepend value 1",
    ], [
        ("arr_ok", "execute if data storage w117:d75 {{arr:[1,2,3,4]}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d75 arr"])
    _add("w117_data_storage_insert_index", 76, [
        "data modify storage w117:d76 arr set value [10,30]",
        "data modify storage w117:d76 arr insert 1 value 20",
    ], [
        ("ins_ok", "execute if data storage w117:d76 {{arr:[10,20,30]}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d76 arr"])
    _add("w117_data_storage_insert_negative", 77, [
        "data modify storage w117:d77 arr set value [1,2,4]",
        "data modify storage w117:d77 arr insert -1 value 3",
    ], [
        ("neg_ins", "execute if data storage w117:d77 {{arr:[1,2,3,4]}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d77 arr"])
    _add("w117_data_storage_remove_list_elem", 78, [
        "data modify storage w117:d78 arr set value [10,20,30]",
        "data remove storage w117:d78 arr[1]",
    ], [
        ("rem_ok", "execute if data storage w117:d78 {{arr:[10,30]}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d78 arr"])
    _add("w117_data_storage_remove_neg_index", 79, [
        "data modify storage w117:d79 arr set value [10,20,30]",
        "data remove storage w117:d79 arr[-1]",
    ], [
        ("rem_last", "execute if data storage w117:d79 {{arr:[10,20]}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d79 arr"])
    _add("w117_data_storage_merge_nested", 80, [
        "data merge storage w117:d80 {{cfg:{{a:1,b:2}}}}",
        "data merge storage w117:d80 {{cfg:{{b:9,c:3}}}}",
    ], [
        ("merged", "execute if data storage w117:d80 {{cfg:{{a:1,b:9,c:3}}}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d80 cfg"])
    _add("w117_data_storage_copy_from_storage", 81, [
        "data merge storage w117:d81a {{src:{{x:77}}}}",
        "data modify storage w117:d81b dst set from storage w117:d81a src.x",
    ], [
        ("copied", "execute if data storage w117:d81b {{dst:77}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d81a src", "data remove storage w117:d81b dst"])
    _add("w117_data_string_substring_full", 82, [
        "data modify storage w117:d82 s set value \"abcdef\"",
        "data modify storage w117:d82 out set string storage w117:d82 s 1 4",
    ], [
        ("sub_ok", "execute if data storage w117:d82 {{out:\"bcd\"}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d82 s", "data remove storage w117:d82 out"])
    _add("w117_data_string_substring_start_only", 83, [
        "data modify storage w117:d83 s set value \"abcdef\"",
        "data modify storage w117:d83 out set string storage w117:d83 s 3",
    ], [
        ("sub_tail", "execute if data storage w117:d83 {{out:\"def\"}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d83 s", "data remove storage w117:d83 out"])
    _add("w117_data_string_substring_negative", 84, [
        "data modify storage w117:d84 s set value \"abcdef\"",
        "data modify storage w117:d84 out set string storage w117:d84 s -3 -1",
    ], [
        ("sub_neg", "execute if data storage w117:d84 {{out:\"de\"}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d84 s", "data remove storage w117:d84 out"])
    _add("w117_data_get_scale_positive", 85, [
        "scoreboard objectives add w117_gs dummy",
        "data modify storage w117:d85 v set value 1.5d",
        "execute store result score #r w117_gs run data get storage w117:d85 v 10",
    ], [
        ("eq15", "execute if score #r w117_gs matches 15 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_gs", "data remove storage w117:d85 v"])
    _add("w117_data_get_scale_negative", 86, [
        "scoreboard objectives add w117_gn dummy",
        "data modify storage w117:d86 v set value 4",
        "execute store result score #r w117_gn run data get storage w117:d86 v -3",
    ], [
        ("eqm12", "execute if score #r w117_gn matches -12 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_gn", "data remove storage w117:d86 v"])
    _add("w117_data_get_list_length", 87, [
        "scoreboard objectives add w117_ll dummy",
        "data modify storage w117:d87 a set value [1,2,3,4,5]",
        "execute store result score #len w117_ll run data get storage w117:d87 a",
    ], [
        ("len5", "execute if score #len w117_ll matches 5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_ll", "data remove storage w117:d87 a"])
    _add("w117_data_get_string_length", 88, [
        "scoreboard objectives add w117_sl dummy",
        "data modify storage w117:d88 s set value \"hello\"",
        "execute store result score #len w117_sl run data get storage w117:d88 s",
    ], [
        ("len5", "execute if score #len w117_sl matches 5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_sl", "data remove storage w117:d88 s"])
    _add("w117_data_get_compound_size", 89, [
        "scoreboard objectives add w117_cs dummy",
        "data merge storage w117:d89 {{obj:{{a:1,b:2,c:3}}}}",
        "execute store result score #sz w117_cs run data get storage w117:d89 obj",
    ], [
        ("sz3", "execute if score #sz w117_cs matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_cs", "data remove storage w117:d89 obj"])
    _add("w117_data_modify_from_entity", 90, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_fe],Health:7.0f}}",
        "data modify storage w117:d90 hp set from entity @e[tag=w117_fe,limit=1] Health",
    ], [
        ("hp7", "execute if data storage w117:d90 {{hp:7.0f}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d90 hp"])
    _add("w117_data_modify_from_block", 91, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{CustomName:'\"Vault\"'}}",
        "data modify storage w117:d91 cn set from block {x} 79 {z} CustomName",
    ], [
        ("has_cn", "execute if data storage w117:d91 cn run seed"),
    ], cleanup_cmds=["data remove storage w117:d91 cn"])
    _add("w117_data_modify_noop_returns_fail", 92, [
        "scoreboard objectives add w117_no dummy",
        "data modify storage w117:d92 k set value 5",
        "execute store success score #ok w117_no run data modify storage w117:d92 k set value 5",
    ], [
        ("noop0", "execute if score #ok w117_no matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_no", "data remove storage w117:d92 k"])
    _add("w117_data_remove_missing_returns_fail", 93, [
        "scoreboard objectives add w117_rm dummy",
        "execute store success score #ok w117_rm run data remove storage w117:d93 nope",
    ], [
        ("miss0", "execute if score #ok w117_rm matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rm"])
    _add("w117_data_entity_list_filter_match", 94, [
        "data modify storage w117:d94 items set value [{{id:\"a\",n:1}},{{id:\"b\",n:2}}]",
        "data modify storage w117:d94 found set from storage w117:d94 items[{{id:\"b\"}}].n",
    ], [
        ("found2", "execute if data storage w117:d94 {{found:2}} run seed"),
    ], cleanup_cmds=["data remove storage w117:d94 items", "data remove storage w117:d94 found"])
    _add("w117_data_block_barrel_lock", 95, [
        "setblock {x} 79 {z} minecraft:barrel",
        "data merge block {x} 79 {z} {{Lock:\"secret\"}}",
    ], [
        ("locked", "execute if data block {x} 79 {z} {{Lock:\"secret\"}} run seed"),
    ])
    _add("w117_data_block_hopper_transfer_cooldown", 96, [
        "setblock {x} 79 {z} minecraft:hopper",
        "data merge block {x} 79 {z} {{TransferCooldown:20}}",
    ], [
        ("has_cd", "execute if data block {x} 79 {z} TransferCooldown run seed"),
    ])
    _add("w117_data_entity_custom_name_visible", 97, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_cnv]}}",
        "data merge entity @e[tag=w117_cnv,limit=1] {{CustomName:'\"Porky\"',CustomNameVisible:1b}}",
    ], [
        ("visible", "execute if entity @e[tag=w117_cnv,nbt={{CustomNameVisible:1b}}] run seed"),
    ])
    _add("w117_data_entity_persistence_canpickup", 98, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_pc]}}",
        "setblock {x} 82 {z} minecraft:stone",
        "data merge entity @e[tag=w117_pc,limit=1] {{PersistenceRequired:1b,CanPickUpLoot:1b,LeftHanded:1b}}",
    ], [
        ("flags", "execute if entity @e[tag=w117_pc,nbt={{PersistenceRequired:1b,CanPickUpLoot:1b,LeftHanded:1b}}] run seed"),
    ])
    _add("w117_data_entity_glowing_nogravity", 99, [
        "summon minecraft:cow {xc} 80 {zc} {{NoAI:1b,Tags:[w117_gn]}}",
        "data merge entity @e[tag=w117_gn,limit=1] {{Glowing:1b,NoGravity:1b}}",
    ], [
        ("flags", "execute if entity @e[tag=w117_gn,nbt={{Glowing:1b,NoGravity:1b}}] run seed"),
    ])

    # =========================================================================
    # BATCH 5 (100..124): Deep /scoreboard Arithmetic, Wildcards, Display
    # =========================================================================
    _add("w117_sb_op_add_sub_mul", 100, [
        "scoreboard objectives add w117_op dummy",
        "scoreboard players set #a w117_op 12",
        "scoreboard players set #b w117_op 5",
        "scoreboard players operation #a w117_op += #b w117_op",
        "scoreboard players operation #a w117_op -= #b w117_op",
        "scoreboard players operation #a w117_op *= #b w117_op",
    ], [
        ("eq60", "execute if score #a w117_op matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_op"])
    _add("w117_sb_op_floor_div_neg", 101, [
        "scoreboard objectives add w117_fd dummy",
        "scoreboard players set #a w117_fd -7",
        "scoreboard players set #b w117_fd 2",
        "scoreboard players operation #a w117_fd /= #b w117_fd",
    ], [
        ("eqm4", "execute if score #a w117_fd matches -4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_fd"])
    _add("w117_sb_op_floor_mod_neg", 102, [
        "scoreboard objectives add w117_fm dummy",
        "scoreboard players set #a w117_fm -7",
        "scoreboard players set #b w117_fm 3",
        "scoreboard players operation #a w117_fm %= #b w117_fm",
    ], [
        ("eq2", "execute if score #a w117_fm matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_fm"])
    _add("w117_sb_op_div_zero_fails", 103, [
        "scoreboard objectives add w117_dz dummy",
        "scoreboard players set #a w117_dz 10",
        "scoreboard players set #z w117_dz 0",
        "execute store success score #ok w117_dz run scoreboard players operation #a w117_dz /= #z w117_dz",
    ], [
        ("ok0", "execute if score #ok w117_dz matches 0 run seed"),
        ("unchanged", "execute if score #a w117_dz matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_dz"])
    _add("w117_sb_op_mod_zero_fails", 104, [
        "scoreboard objectives add w117_mz dummy",
        "scoreboard players set #a w117_mz 10",
        "scoreboard players set #z w117_mz 0",
        "execute store success score #ok w117_mz run scoreboard players operation #a w117_mz %= #z w117_mz",
    ], [
        ("ok0", "execute if score #ok w117_mz matches 0 run seed"),
        ("unchanged", "execute if score #a w117_mz matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_mz"])
    _add("w117_sb_op_min_max_swap", 105, [
        "scoreboard objectives add w117_mm dummy",
        "scoreboard players set #a w117_mm 8",
        "scoreboard players set #b w117_mm 3",
        "scoreboard players set #c w117_mm 8",
        "scoreboard players set #d w117_mm 3",
        "scoreboard players operation #a w117_mm < #b w117_mm",
        "scoreboard players operation #c w117_mm > #d w117_mm",
        "scoreboard players operation #a w117_mm >< #c w117_mm",
    ], [
        ("a8", "execute if score #a w117_mm matches 8 run seed"),
        ("c3", "execute if score #c w117_mm matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_mm"])
    _add("w117_sb_op_assign", 106, [
        "scoreboard objectives add w117_as dummy",
        "scoreboard players set #src w117_as 99",
        "scoreboard players operation #dst w117_as = #src w117_as",
    ], [
        ("dst99", "execute if score #dst w117_as matches 99 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_as"])
    _add("w117_sb_add_remove_negative", 107, [
        "scoreboard objectives add w117_ar dummy",
        "scoreboard players set #a w117_ar 10",
        "scoreboard players remove #a w117_ar 25",
        "scoreboard players add #a w117_ar 5",
    ], [
        ("eqm10", "execute if score #a w117_ar matches -10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_ar"])
    _add("w117_sb_int32_boundaries", 108, [
        "scoreboard objectives add w117_i32 dummy",
        "scoreboard players set #hi w117_i32 2147483647",
        "scoreboard players set #lo w117_i32 -2147483648",
    ], [
        ("hi", "execute if score #hi w117_i32 matches 2147483647 run seed"),
        ("lo", "execute if score #lo w117_i32 matches -2147483648 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_i32"])
    _add("w117_sb_reset_single_holder_all_objs", 109, [
        "scoreboard objectives add w117_r1 dummy",
        "scoreboard objectives add w117_r2 dummy",
        "scoreboard players set #x w117_r1 5",
        "scoreboard players set #x w117_r2 6",
        "scoreboard players set #y w117_r1 7",
        "scoreboard players reset #x",
    ], [
        ("x1_gone", "execute unless score #x w117_r1 matches ..2147483647 run seed"),
        ("x2_gone", "execute unless score #x w117_r2 matches ..2147483647 run seed"),
        ("y1_kept", "execute if score #y w117_r1 matches 7 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_r1", "scoreboard objectives remove w117_r2"])
    _add("w117_sb_reset_single_obj", 110, [
        "scoreboard objectives add w117_ro1 dummy",
        "scoreboard objectives add w117_ro2 dummy",
        "scoreboard players set #x w117_ro1 5",
        "scoreboard players set #x w117_ro2 6",
        "scoreboard players reset #x w117_ro1",
    ], [
        ("x1_gone", "execute unless score #x w117_ro1 matches ..2147483647 run seed"),
        ("x2_kept", "execute if score #x w117_ro2 matches 6 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_ro1", "scoreboard objectives remove w117_ro2"])
    _add("w117_sb_duplicate_obj_fails", 111, [
        "scoreboard objectives add w117_dup dummy",
        "execute store success score #ok w117_dup run scoreboard objectives add w117_dup dummy",
    ], [
        ("fail0", "execute if score #ok w117_dup matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_dup"])
    _add("w117_sb_remove_missing_obj_fails", 112, [
        "scoreboard objectives add w117_rmo dummy",
        "execute store success score #ok w117_rmo run scoreboard objectives remove w117_nonexistent_999",
    ], [
        ("fail0", "execute if score #ok w117_rmo matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rmo"])
    _add("w117_sb_modify_rendertype_hearts", 113, [
        "scoreboard objectives add w117_rt dummy",
        "execute store success score #ok w117_rt run scoreboard objectives modify w117_rt rendertype hearts",
    ], [
        ("ok1", "execute if score #ok w117_rt matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rt"])
    _add("w117_sb_modify_displayname", 114, [
        "scoreboard objectives add w117_dn dummy",
        "execute store success score #ok w117_dn run scoreboard objectives modify w117_dn displayname \"MyBoard\"",
    ], [
        ("ok1", "execute if score #ok w117_dn matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_dn"])
    _add("w117_sb_setdisplay_clear", 115, [
        "scoreboard objectives add w117_sd dummy",
        "execute store success score #s1 w117_sd run scoreboard objectives setdisplay sidebar w117_sd",
        "execute store success score #s2 w117_sd run scoreboard objectives setdisplay sidebar",
    ], [
        ("s1", "execute if score #s1 w117_sd matches 1 run seed"),
        ("s2", "execute if score #s2 w117_sd matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_sd"])
    _add("w117_sb_setdisplay_same_fails", 116, [
        "scoreboard objectives add w117_sds dummy",
        "scoreboard objectives setdisplay sidebar w117_sds",
        "execute store success score #s2 w117_sds run scoreboard objectives setdisplay sidebar w117_sds",
    ], [
        ("noop0", "execute if score #s2 w117_sds matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives setdisplay sidebar", "scoreboard objectives remove w117_sds"])
    _add("w117_sb_trigger_enable_add_set", 117, [
        "scoreboard objectives add w117_tr trigger",
        "scoreboard players enable {bot} w117_tr",
        "trigger w117_tr add 5",
        "scoreboard players enable {bot} w117_tr",
        "trigger w117_tr set 42",
    ], [
        ("eq42", "execute if score {bot} w117_tr matches 42 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_tr"])
    _add("w117_sb_trigger_bare_adds_one", 118, [
        "scoreboard objectives add w117_tb trigger",
        "scoreboard players set {bot} w117_tb 10",
        "scoreboard players enable {bot} w117_tb",
        "trigger w117_tb",
    ], [
        ("eq11", "execute if score {bot} w117_tb matches 11 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_tb"])
    _add("w117_sb_enable_non_trigger_fails", 119, [
        "scoreboard objectives add w117_nt dummy",
        "execute store success score #ok w117_nt run scoreboard players enable {bot} w117_nt",
    ], [
        ("fail0", "execute if score #ok w117_nt matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_nt"])
    _add("w117_sb_get_missing_score_fails", 120, [
        "scoreboard objectives add w117_gm dummy",
        "execute store success score #ok w117_gm run scoreboard players get #never_set w117_gm",
    ], [
        ("fail0", "execute if score #ok w117_gm matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_gm"])
    _add("w117_sb_add_initializes_from_zero", 121, [
        "scoreboard objectives add w117_iz dummy",
        "scoreboard players add #fresh w117_iz 7",
    ], [
        ("eq7", "execute if score #fresh w117_iz matches 7 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_iz"])
    _add("w117_sb_remove_initializes_from_zero", 122, [
        "scoreboard objectives add w117_rz dummy",
        "scoreboard players remove #fresh w117_rz 4",
    ], [
        ("eqm4", "execute if score #fresh w117_rz matches -4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rz"])
    _add("w117_sb_fake_holder_prefixes", 123, [
        "scoreboard objectives add w117_fp dummy",
        "scoreboard players set $var w117_fp 11",
        "scoreboard players set .dot w117_fp 22",
        "scoreboard players set #hash w117_fp 33",
    ], [
        ("v11", "execute if score $var w117_fp matches 11 run seed"),
        ("v22", "execute if score .dot w117_fp matches 22 run seed"),
        ("v33", "execute if score #hash w117_fp matches 33 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_fp"])
    _add("w117_sb_display_name_override", 124, [
        "scoreboard objectives add w117_dn2 dummy",
        "scoreboard players set #h w117_dn2 5",
        "execute store success score #ok w117_dn2 run scoreboard players display name #h w117_dn2 \"Hero\"",
    ], [
        ("ok1", "execute if score #ok w117_dn2 matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_dn2"])

    # =========================================================================
    # BATCH 6 (125..149): Deep /item, /give, /clear & 1.21.1 Item Components
    # =========================================================================
    _add("w117_item_comp_custom_name", 125, [
        "clear {bot}",
        "give {bot} minecraft:diamond_sword[minecraft:custom_name='\"Excalibur\"'] 1",
    ], [
        ("has_cn", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:custom_name\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_item_name", 126, [
        "clear {bot}",
        "give {bot} minecraft:iron_sword[minecraft:item_name='\"Blade\"'] 1",
    ], [
        ("has_in", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:item_name\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_lore", 127, [
        "clear {bot}",
        "give {bot} minecraft:stick[minecraft:lore=['\"Line1\"','\"Line2\"']] 1",
    ], [
        ("has_lore", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:lore\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_rarity_epic", 128, [
        "clear {bot}",
        "give {bot} minecraft:stone[minecraft:rarity=\"epic\"] 1",
    ], [
        ("epic", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:rarity\":\"epic\"}}}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_unbreakable", 129, [
        "clear {bot}",
        "give {bot} minecraft:diamond_pickaxe[minecraft:unbreakable={{}}] 1",
    ], [
        ("unb", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:unbreakable\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_damage_max_damage", 130, [
        "clear {bot}",
        "give {bot} minecraft:iron_pickaxe[minecraft:damage=12,minecraft:max_damage=50] 1",
    ], [
        ("dmg", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:damage\":12,\"minecraft:max_damage\":50}}}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_custom_model_data", 131, [
        "clear {bot}",
        "give {bot} minecraft:paper[minecraft:custom_model_data=777] 1",
    ], [
        ("cmd", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:custom_model_data\":777}}}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_glint_override", 132, [
        "clear {bot}",
        "give {bot} minecraft:apple[minecraft:enchantment_glint_override=true] 1",
    ], [
        ("glint", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:enchantment_glint_override\":1b}}}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_fire_resistant", 133, [
        "clear {bot}",
        "give {bot} minecraft:oak_planks[minecraft:fire_resistant={{}}] 1",
    ], [
        ("fr", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:fire_resistant\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_repair_cost", 134, [
        "clear {bot}",
        "give {bot} minecraft:diamond_sword[minecraft:repair_cost=7] 1",
    ], [
        ("rc", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:repair_cost\":7}}}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_dyed_color", 135, [
        "clear {bot}",
        "give {bot} minecraft:leather_chestplate[minecraft:dyed_color={{rgb:16711680}}] 1",
    ], [
        ("dyed", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:dyed_color\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_enchantments", 136, [
        "clear {bot}",
        "give {bot} minecraft:diamond_sword[minecraft:enchantments={{levels:{{\"minecraft:sharpness\":5}}}}] 1",
    ], [
        ("ench", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:enchantments\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_stored_enchantments", 137, [
        "clear {bot}",
        "give {bot} minecraft:enchanted_book[minecraft:stored_enchantments={{levels:{{\"minecraft:mending\":1}}}}] 1",
    ], [
        ("se", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:stored_enchantments\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_potion_contents", 138, [
        "clear {bot}",
        "give {bot} minecraft:potion[minecraft:potion_contents={{potion:\"minecraft:swiftness\"}}] 1",
    ], [
        ("pot", "execute if data entity {bot} Inventory[{{Slot:0b}}].components.\"minecraft:potion_contents\" run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_comp_custom_data_nested", 139, [
        "clear {bot}",
        "give {bot} minecraft:emerald[minecraft:custom_data={{tier:3,tag:\"vip\"}}] 1",
    ], [
        ("cd", "execute if data entity {bot} Inventory[{{Slot:0b,components:{{\"minecraft:custom_data\":{{tier:3,tag:\"vip\"}}}}}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_clear_max_count_zero_query", 140, [
        "scoreboard objectives add w117_cq dummy",
        "clear {bot}",
        "give {bot} minecraft:gold_ingot 13",
        "execute store result score #n w117_cq run clear {bot} minecraft:gold_ingot 0",
    ], [
        ("eq13", "execute if score #n w117_cq matches 13 run seed"),
        ("still_has", "execute if data entity {bot} Inventory[{{id:\"minecraft:gold_ingot\",count:13}}] run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w117_cq"])
    _add("w117_clear_partial_count", 141, [
        "scoreboard objectives add w117_cp dummy",
        "clear {bot}",
        "give {bot} minecraft:iron_ingot 20",
        "execute store result score #rem w117_cp run clear {bot} minecraft:iron_ingot 7",
    ], [
        ("rem7", "execute if score #rem w117_cp matches 7 run seed"),
        ("left13", "execute if data entity {bot} Inventory[{{id:\"minecraft:iron_ingot\",count:13}}] run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w117_cp"])
    _add("w117_clear_missing_item_fails", 142, [
        "scoreboard objectives add w117_cm dummy",
        "clear {bot}",
        "execute store success score #ok w117_cm run clear {bot} minecraft:nether_star",
    ], [
        ("ok0", "execute if score #ok w117_cm matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_cm"])
    _add("w117_clear_tag_predicate_planks", 143, [
        "scoreboard objectives add w117_ct dummy",
        "clear {bot}",
        "give {bot} minecraft:oak_planks 4",
        "give {bot} minecraft:birch_planks 3",
        "give {bot} minecraft:stone 5",
        "execute store result score #n w117_ct run clear {bot} #minecraft:planks",
    ], [
        ("eq7", "execute if score #n w117_ct matches 7 run seed"),
        ("stone_kept", "execute if data entity {bot} Inventory[{{id:\"minecraft:stone\",count:5}}] run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w117_ct"])
    _add("w117_item_replace_hotbar_and_inv", 144, [
        "clear {bot}",
        "item replace entity {bot} hotbar.3 with minecraft:diamond 4",
        "item replace entity {bot} inventory.0 with minecraft:emerald 6",
    ], [
        ("hb3", "execute if data entity {bot} Inventory[{{Slot:3b,id:\"minecraft:diamond\",count:4}}] run seed"),
        ("inv0", "execute if data entity {bot} Inventory[{{Slot:9b,id:\"minecraft:emerald\",count:6}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_replace_enderchest", 145, [
        "item replace entity {bot} enderchest.0 with minecraft:netherite_ingot 2",
    ], [
        ("ec0", "execute if data entity {bot} EnderItems[{{Slot:0b,id:\"minecraft:netherite_ingot\",count:2}}] run seed"),
    ], cleanup_cmds=["item replace entity {bot} enderchest.0 with minecraft:air"])
    _add("w117_item_replace_block_to_block", 146, [
        "setblock {x} 79 {z} minecraft:chest",
        "setblock {xp1} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.0 with minecraft:amethyst_shard 9",
        "item replace block {xp1} 79 {z} container.2 from block {x} 79 {z} container.0",
    ], [
        ("copied", "execute if data block {xp1} 79 {z} Items[{{Slot:2b,id:\"minecraft:amethyst_shard\",count:9}}] run seed"),
    ])
    _add("w117_item_replace_entity_from_block", 147, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.5 with minecraft:blaze_rod 3",
        "item replace entity {bot} hotbar.1 from block {x} 79 {z} container.5",
    ], [
        ("got", "execute if data entity {bot} Inventory[{{Slot:1b,id:\"minecraft:blaze_rod\",count:3}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_replace_armor_all_four", 148, [
        "clear {bot}",
        "item replace entity {bot} armor.head with minecraft:iron_helmet 1",
        "item replace entity {bot} armor.chest with minecraft:iron_chestplate 1",
        "item replace entity {bot} armor.legs with minecraft:iron_leggings 1",
        "item replace entity {bot} armor.feet with minecraft:iron_boots 1",
    ], [
        ("head", "execute if data entity {bot} Inventory[{{Slot:103b,id:\"minecraft:iron_helmet\"}}] run seed"),
        ("chest", "execute if data entity {bot} Inventory[{{Slot:102b,id:\"minecraft:iron_chestplate\"}}] run seed"),
        ("legs", "execute if data entity {bot} Inventory[{{Slot:101b,id:\"minecraft:iron_leggings\"}}] run seed"),
        ("feet", "execute if data entity {bot} Inventory[{{Slot:100b,id:\"minecraft:iron_boots\"}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w117_item_replace_mob_weapon_offhand", 149, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_mw]}}",
        "setblock {x} 82 {z} minecraft:stone",
        "item replace entity @e[tag=w117_mw,limit=1] weapon.mainhand with minecraft:golden_sword 1",
        "item replace entity @e[tag=w117_mw,limit=1] weapon.offhand with minecraft:shield 1",
    ], [
        ("main", "execute if data entity @e[tag=w117_mw,limit=1] HandItems[0].id run seed"),
        ("off", "execute if data entity @e[tag=w117_mw,limit=1] HandItems[1].id run seed"),
    ])

    # =========================================================================
    # BATCH 7 (150..174): Deep /attribute Modifiers, Base Values & Stacking
    # =========================================================================
    _add("w117_attr_base_set_get_max_health", 150, [
        "scoreboard objectives add w117_a1 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a1]}}",
        "attribute @e[tag=w117_a1,limit=1] minecraft:generic.max_health base set 50",
        "execute store result score #v w117_a1 run attribute @e[tag=w117_a1,limit=1] minecraft:generic.max_health base get",
    ], [
        ("eq50", "execute if score #v w117_a1 matches 50 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a1"])
    _add("w117_attr_mod_add_value", 151, [
        "scoreboard objectives add w117_a2 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a2]}}",
        "attribute @e[tag=w117_a2,limit=1] minecraft:generic.max_health modifier add w117:m1 15 add_value",
        "execute store result score #v w117_a2 run attribute @e[tag=w117_a2,limit=1] minecraft:generic.max_health get",
    ], [
        ("eq25", "execute if score #v w117_a2 matches 25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a2"])
    _add("w117_attr_mod_add_multiplied_base", 152, [
        "scoreboard objectives add w117_a3 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a3]}}",
        "attribute @e[tag=w117_a3,limit=1] minecraft:generic.max_health modifier add w117:m1 0.5 add_multiplied_base",
        "execute store result score #v w117_a3 run attribute @e[tag=w117_a3,limit=1] minecraft:generic.max_health get",
    ], [
        ("eq15", "execute if score #v w117_a3 matches 15 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a3"])
    _add("w117_attr_mod_add_multiplied_total", 153, [
        "scoreboard objectives add w117_a4 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a4]}}",
        "attribute @e[tag=w117_a4,limit=1] minecraft:generic.max_health modifier add w117:m1 10 add_value",
        "attribute @e[tag=w117_a4,limit=1] minecraft:generic.max_health modifier add w117:m2 0.5 add_multiplied_total",
        "execute store result score #v w117_a4 run attribute @e[tag=w117_a4,limit=1] minecraft:generic.max_health get",
    ], [
        ("eq30", "execute if score #v w117_a4 matches 30 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a4"])
    _add("w117_attr_mod_stacking_order", 154, [
        "scoreboard objectives add w117_a5 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a5]}}",
        "attribute @e[tag=w117_a5,limit=1] minecraft:generic.max_health modifier add w117:m1 10 add_value",
        "attribute @e[tag=w117_a5,limit=1] minecraft:generic.max_health modifier add w117:m2 0.5 add_multiplied_base",
        "attribute @e[tag=w117_a5,limit=1] minecraft:generic.max_health modifier add w117:m3 1.0 add_multiplied_total",
        "execute store result score #v w117_a5 run attribute @e[tag=w117_a5,limit=1] minecraft:generic.max_health get",
    ], [
        # base=10, +10 -> 20, +20*0.5 -> 30, *2.0 -> 60
        ("eq60", "execute if score #v w117_a5 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a5"])
    _add("w117_attr_mod_duplicate_id_fails", 155, [
        "scoreboard objectives add w117_a6 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a6]}}",
        "attribute @e[tag=w117_a6,limit=1] minecraft:generic.max_health modifier add w117:dup 5 add_value",
        "execute store success score #ok w117_a6 run attribute @e[tag=w117_a6,limit=1] minecraft:generic.max_health modifier add w117:dup 5 add_value",
    ], [
        ("fail0", "execute if score #ok w117_a6 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a6"])
    _add("w117_attr_mod_remove_restores", 156, [
        "scoreboard objectives add w117_a7 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a7]}}",
        "attribute @e[tag=w117_a7,limit=1] minecraft:generic.max_health modifier add w117:tmp 20 add_value",
        "attribute @e[tag=w117_a7,limit=1] minecraft:generic.max_health modifier remove w117:tmp",
        "execute store result score #v w117_a7 run attribute @e[tag=w117_a7,limit=1] minecraft:generic.max_health get",
    ], [
        ("eq10", "execute if score #v w117_a7 matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a7"])
    _add("w117_attr_mod_remove_missing_fails", 157, [
        "scoreboard objectives add w117_a8 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a8]}}",
        "execute store success score #ok w117_a8 run attribute @e[tag=w117_a8,limit=1] minecraft:generic.max_health modifier remove w117:nope",
    ], [
        ("fail0", "execute if score #ok w117_a8 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a8"])
    _add("w117_attr_mod_value_get", 158, [
        "scoreboard objectives add w117_a9 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a9]}}",
        "attribute @e[tag=w117_a9,limit=1] minecraft:generic.max_health modifier add w117:vg 12.5 add_value",
        "execute store result score #v w117_a9 run attribute @e[tag=w117_a9,limit=1] minecraft:generic.max_health modifier value get w117:vg 10",
    ], [
        ("eq125", "execute if score #v w117_a9 matches 125 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a9"])
    _add("w117_attr_get_with_scale", 159, [
        "scoreboard objectives add w117_a10 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a10]}}",
        "attribute @e[tag=w117_a10,limit=1] minecraft:generic.movement_speed base set 0.25",
        "execute store result score #v w117_a10 run attribute @e[tag=w117_a10,limit=1] minecraft:generic.movement_speed get 100",
    ], [
        ("eq25", "execute if score #v w117_a10 matches 25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a10"])
    _add("w117_attr_scale_121", 160, [
        "scoreboard objectives add w117_a11 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a11]}}",
        "attribute @e[tag=w117_a11,limit=1] minecraft:generic.scale base set 2.5",
        "execute store result score #v w117_a11 run attribute @e[tag=w117_a11,limit=1] minecraft:generic.scale get 10",
    ], [
        ("eq25", "execute if score #v w117_a11 matches 25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a11"])
    _add("w117_attr_step_height_121", 161, [
        "scoreboard objectives add w117_a12 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a12]}}",
        "attribute @e[tag=w117_a12,limit=1] minecraft:generic.step_height base set 1.5",
        "execute store result score #v w117_a12 run attribute @e[tag=w117_a12,limit=1] minecraft:generic.step_height get 10",
    ], [
        ("eq15", "execute if score #v w117_a12 matches 15 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a12"])
    _add("w117_attr_gravity_121", 162, [
        "scoreboard objectives add w117_a13 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a13]}}",
        "attribute @e[tag=w117_a13,limit=1] minecraft:generic.gravity base set 0.04",
        "execute store result score #v w117_a13 run attribute @e[tag=w117_a13,limit=1] minecraft:generic.gravity get 100",
    ], [
        ("eq4", "execute if score #v w117_a13 matches 4 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a13"])
    _add("w117_attr_safe_fall_distance_121", 163, [
        "scoreboard objectives add w117_a14 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a14]}}",
        "attribute @e[tag=w117_a14,limit=1] minecraft:generic.safe_fall_distance base set 10",
        "execute store result score #v w117_a14 run attribute @e[tag=w117_a14,limit=1] minecraft:generic.safe_fall_distance get",
    ], [
        ("eq10", "execute if score #v w117_a14 matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a14"])
    _add("w117_attr_fall_damage_multiplier_121", 164, [
        "scoreboard objectives add w117_a15 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a15]}}",
        "attribute @e[tag=w117_a15,limit=1] minecraft:generic.fall_damage_multiplier base set 2.0",
        "execute store result score #v w117_a15 run attribute @e[tag=w117_a15,limit=1] minecraft:generic.fall_damage_multiplier get 10",
    ], [
        ("eq20", "execute if score #v w117_a15 matches 20 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a15"])
    _add("w117_attr_jump_strength_121", 165, [
        "scoreboard objectives add w117_a16 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a16]}}",
        "attribute @e[tag=w117_a16,limit=1] minecraft:generic.jump_strength base set 0.8",
        "execute store result score #v w117_a16 run attribute @e[tag=w117_a16,limit=1] minecraft:generic.jump_strength get 10",
    ], [
        ("eq8", "execute if score #v w117_a16 matches 8 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a16"])
    _add("w117_attr_knockback_resistance", 166, [
        "scoreboard objectives add w117_a17 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a17]}}",
        "attribute @e[tag=w117_a17,limit=1] minecraft:generic.knockback_resistance base set 0.75",
        "execute store result score #v w117_a17 run attribute @e[tag=w117_a17,limit=1] minecraft:generic.knockback_resistance get 100",
    ], [
        ("eq75", "execute if score #v w117_a17 matches 75 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a17"])
    _add("w117_attr_burning_time_121", 167, [
        "scoreboard objectives add w117_a18 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a18]}}",
        "attribute @e[tag=w117_a18,limit=1] minecraft:generic.burning_time base set 0.5",
        "execute store result score #v w117_a18 run attribute @e[tag=w117_a18,limit=1] minecraft:generic.burning_time get 10",
    ], [
        ("eq5", "execute if score #v w117_a18 matches 5 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a18"])
    _add("w117_attr_oxygen_bonus_121", 168, [
        "scoreboard objectives add w117_a19 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a19]}}",
        "attribute @e[tag=w117_a19,limit=1] minecraft:generic.oxygen_bonus base set 3",
        "execute store result score #v w117_a19 run attribute @e[tag=w117_a19,limit=1] minecraft:generic.oxygen_bonus get",
    ], [
        ("eq3", "execute if score #v w117_a19 matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a19"])
    _add("w117_attr_player_block_reach_121", 169, [
        "scoreboard objectives add w117_a20 dummy",
        "attribute {bot} minecraft:player.block_interaction_range base set 6.5",
        "execute store result score #v w117_a20 run attribute {bot} minecraft:player.block_interaction_range base get 10",
    ], [
        ("eq65", "execute if score #v w117_a20 matches 65 run seed"),
    ], cleanup_cmds=["attribute {bot} minecraft:player.block_interaction_range base set 4.5", "scoreboard objectives remove w117_a20"])
    _add("w117_attr_player_entity_reach_121", 170, [
        "scoreboard objectives add w117_a21 dummy",
        "attribute {bot} minecraft:player.entity_interaction_range base set 5.0",
        "execute store result score #v w117_a21 run attribute {bot} minecraft:player.entity_interaction_range base get 10",
    ], [
        ("eq50", "execute if score #v w117_a21 matches 50 run seed"),
    ], cleanup_cmds=["attribute {bot} minecraft:player.entity_interaction_range base set 3.0", "scoreboard objectives remove w117_a21"])
    _add("w117_attr_player_block_break_speed_121", 171, [
        "scoreboard objectives add w117_a22 dummy",
        "attribute {bot} minecraft:player.block_break_speed base set 2.0",
        "execute store result score #v w117_a22 run attribute {bot} minecraft:player.block_break_speed get 10",
    ], [
        ("eq20", "execute if score #v w117_a22 matches 20 run seed"),
    ], cleanup_cmds=["attribute {bot} minecraft:player.block_break_speed base set 1.0", "scoreboard objectives remove w117_a22"])
    _add("w117_attr_player_sneaking_speed_121", 172, [
        "scoreboard objectives add w117_a23 dummy",
        "attribute {bot} minecraft:player.sneaking_speed base set 0.75",
        "execute store result score #v w117_a23 run attribute {bot} minecraft:player.sneaking_speed get 100",
    ], [
        ("eq75", "execute if score #v w117_a23 matches 75 run seed"),
    ], cleanup_cmds=["attribute {bot} minecraft:player.sneaking_speed base set 0.3", "scoreboard objectives remove w117_a23"])
    _add("w117_attr_armor_clamp_max_30", 173, [
        "scoreboard objectives add w117_a24 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a24]}}",
        "attribute @e[tag=w117_a24,limit=1] minecraft:generic.armor base set 50",
        "execute store result score #v w117_a24 run attribute @e[tag=w117_a24,limit=1] minecraft:generic.armor get",
    ], [
        ("clamped30", "execute if score #v w117_a24 matches 30 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a24"])
    _add("w117_attr_unsupported_entity_fails", 174, [
        "scoreboard objectives add w117_a25 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_a25]}}",
        "execute store success score #ok w117_a25 run attribute @e[tag=w117_a25,limit=1] minecraft:player.block_interaction_range get",
    ], [
        ("fail0", "execute if score #ok w117_a25 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_a25"])

    # =========================================================================
    # BATCH 8 (175..199): Deep /damage Types, Resistance, Protection & Absorption
    # =========================================================================
    _add("w117_dmg_resistance_level_1", 175, [
        "scoreboard objectives add w117_d1 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d1]}}",
        "effect give @e[tag=w117_d1,limit=1] minecraft:resistance 60 0 true",
        "damage @e[tag=w117_d1,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w117_d1 run data get entity @e[tag=w117_d1,limit=1] Health 10",
    ], [
        # 10 - 5*0.8 = 6.0 -> 60
        ("hp60", "execute if score #hp w117_d1 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d1"])
    _add("w117_dmg_resistance_level_3", 176, [
        "scoreboard objectives add w117_d2 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d2]}}",
        "effect give @e[tag=w117_d2,limit=1] minecraft:resistance 60 2 true",
        "damage @e[tag=w117_d2,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w117_d2 run data get entity @e[tag=w117_d2,limit=1] Health 10",
    ], [
        # 10 - 5*0.4 = 8.0 -> 80
        ("hp80", "execute if score #hp w117_d2 matches 80 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d2"])
    _add("w117_dmg_resistance_level_5_immune", 177, [
        "scoreboard objectives add w117_d3 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d3]}}",
        "effect give @e[tag=w117_d3,limit=1] minecraft:resistance 60 4 true",
        "damage @e[tag=w117_d3,limit=1] 8 minecraft:mob_attack",
        "execute store result score #hp w117_d3 run data get entity @e[tag=w117_d3,limit=1] Health 10",
    ], [
        ("hp100", "execute if score #hp w117_d3 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d3"])
    _add("w117_dmg_resistance_bypassed_by_starve", 178, [
        "scoreboard objectives add w117_d4 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d4]}}",
        "effect give @e[tag=w117_d4,limit=1] minecraft:resistance 60 4 true",
        "damage @e[tag=w117_d4,limit=1] 4 minecraft:starve",
        "execute store result score #hp w117_d4 run data get entity @e[tag=w117_d4,limit=1] Health 10",
    ], [
        ("hp60", "execute if score #hp w117_d4 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d4"])
    _add("w117_dmg_resistance_bypassed_by_out_of_world", 179, [
        "scoreboard objectives add w117_d5 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d5]}}",
        "effect give @e[tag=w117_d5,limit=1] minecraft:resistance 60 4 true",
        "damage @e[tag=w117_d5,limit=1] 4 minecraft:out_of_world",
        "execute store result score #hp w117_d5 run data get entity @e[tag=w117_d5,limit=1] Health 10",
    ], [
        ("hp60", "execute if score #hp w117_d5 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d5"])
    _add("w117_dmg_invulnerable_blocks_mob_attack", 180, [
        "scoreboard objectives add w117_d6 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[w117_d6]}}",
        "execute store success score #ok w117_d6 run damage @e[tag=w117_d6,limit=1] 5 minecraft:mob_attack",
        "execute store result score #hp w117_d6 run data get entity @e[tag=w117_d6,limit=1] Health 10",
    ], [
        ("ok0", "execute if score #ok w117_d6 matches 0 run seed"),
        ("hp100", "execute if score #hp w117_d6 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d6"])
    _add("w117_dmg_invulnerable_killed_by_generic_kill", 181, [
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[w117_d7]}}",
        "damage @e[tag=w117_d7,limit=1] 100 minecraft:generic_kill",
    ], [
        ("dead", "execute unless entity @e[tag=w117_d7] run seed"),
    ])
    _add("w117_dmg_fire_resistance_blocks_lava", 182, [
        "scoreboard objectives add w117_d8 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d8]}}",
        "effect give @e[tag=w117_d8,limit=1] minecraft:fire_resistance 60 0 true",
        "damage @e[tag=w117_d8,limit=1] 6 minecraft:lava",
        "execute store result score #hp w117_d8 run data get entity @e[tag=w117_d8,limit=1] Health 10",
    ], [
        ("hp100", "execute if score #hp w117_d8 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d8"])
    _add("w117_dmg_fire_resistance_blocks_hot_floor", 183, [
        "scoreboard objectives add w117_d9 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d9]}}",
        "effect give @e[tag=w117_d9,limit=1] minecraft:fire_resistance 60 0 true",
        "damage @e[tag=w117_d9,limit=1] 4 minecraft:hot_floor",
        "execute store result score #hp w117_d9 run data get entity @e[tag=w117_d9,limit=1] Health 10",
    ], [
        ("hp100", "execute if score #hp w117_d9 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d9"])
    _add("w117_dmg_blaze_immune_to_on_fire", 184, [
        "scoreboard objectives add w117_d10 dummy",
        "summon minecraft:blaze {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d10]}}",
        "damage @e[tag=w117_d10,limit=1] 5 minecraft:on_fire",
        "execute store result score #hp w117_d10 run data get entity @e[tag=w117_d10,limit=1] Health 10",
    ], [
        ("hp200", "execute if score #hp w117_d10 matches 200 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d10"])
    _add("w117_dmg_zombified_piglin_immune_to_lava", 185, [
        "scoreboard objectives add w117_d11 dummy",
        "summon minecraft:zombified_piglin {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d11]}}",
        "damage @e[tag=w117_d11,limit=1] 5 minecraft:lava",
        "execute store result score #hp w117_d11 run data get entity @e[tag=w117_d11,limit=1] Health 10",
    ], [
        ("hp200", "execute if score #hp w117_d11 matches 200 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d11"])
    _add("w117_dmg_magma_cube_immune_to_fire", 186, [
        "scoreboard objectives add w117_d12 dummy",
        "summon minecraft:magma_cube {xc} 79 {zc} {{NoAI:1b,Size:1,Tags:[w117_d12]}}",
        "damage @e[tag=w117_d12,limit=1] 3 minecraft:in_fire",
        "execute store result score #hp w117_d12 run data get entity @e[tag=w117_d12,limit=1] Health 10",
    ], [
        ("hp40", "execute if score #hp w117_d12 matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d12"])
    _add("w117_dmg_absorption_absorbs_first", 187, [
        "scoreboard objectives add w117_d13 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d13]}}",
        "effect give @e[tag=w117_d13,limit=1] minecraft:absorption 60 0 true",
        "damage @e[tag=w117_d13,limit=1] 3 minecraft:mob_attack",
        "execute store result score #hp w117_d13 run data get entity @e[tag=w117_d13,limit=1] Health 10",
        "execute store result score #ab w117_d13 run data get entity @e[tag=w117_d13,limit=1] AbsorptionAmount 10",
    ], [
        ("hp100", "execute if score #hp w117_d13 matches 100 run seed"),
        ("ab10", "execute if score #ab w117_d13 matches 10 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d13"])
    _add("w117_dmg_absorption_spillover_to_hp", 188, [
        "scoreboard objectives add w117_d14 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d14]}}",
        "effect give @e[tag=w117_d14,limit=1] minecraft:absorption 60 0 true",
        "damage @e[tag=w117_d14,limit=1] 6 minecraft:mob_attack",
        "execute store result score #hp w117_d14 run data get entity @e[tag=w117_d14,limit=1] Health 10",
        "execute store result score #ab w117_d14 run data get entity @e[tag=w117_d14,limit=1] AbsorptionAmount 10",
    ], [
        ("hp80", "execute if score #hp w117_d14 matches 80 run seed"),
        ("ab0", "execute if score #ab w117_d14 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d14"])
    _add("w117_dmg_sonic_boom_bypasses_armor", 189, [
        "scoreboard objectives add w117_d15 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d15]}}",
        "attribute @e[tag=w117_d15,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d15,limit=1] 10 minecraft:sonic_boom",
        "execute store result score #hp w117_d15 run data get entity @e[tag=w117_d15,limit=1] Health 10",
    ], [
        ("hp100", "execute if score #hp w117_d15 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d15"])
    _add("w117_dmg_magic_bypasses_armor", 190, [
        "scoreboard objectives add w117_d16 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d16]}}",
        "attribute @e[tag=w117_d16,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d16,limit=1] 6 minecraft:magic",
        "execute store result score #hp w117_d16 run data get entity @e[tag=w117_d16,limit=1] Health 10",
    ], [
        ("hp140", "execute if score #hp w117_d16 matches 140 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d16"])
    _add("w117_dmg_wither_bypasses_armor", 191, [
        "scoreboard objectives add w117_d17 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d17]}}",
        "attribute @e[tag=w117_d17,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d17,limit=1] 4 minecraft:wither",
        "execute store result score #hp w117_d17 run data get entity @e[tag=w117_d17,limit=1] Health 10",
    ], [
        ("hp60", "execute if score #hp w117_d17 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d17"])
    _add("w117_dmg_drown_bypasses_armor", 192, [
        "scoreboard objectives add w117_d18 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d18]}}",
        "attribute @e[tag=w117_d18,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d18,limit=1] 3 minecraft:drown",
        "execute store result score #hp w117_d18 run data get entity @e[tag=w117_d18,limit=1] Health 10",
    ], [
        ("hp70", "execute if score #hp w117_d18 matches 70 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d18"])
    _add("w117_dmg_freeze_bypasses_armor", 193, [
        "scoreboard objectives add w117_d19 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d19]}}",
        "attribute @e[tag=w117_d19,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d19,limit=1] 3 minecraft:freeze",
        "execute store result score #hp w117_d19 run data get entity @e[tag=w117_d19,limit=1] Health 10",
    ], [
        ("hp70", "execute if score #hp w117_d19 matches 70 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d19"])
    _add("w117_dmg_fall_bypasses_armor", 194, [
        "scoreboard objectives add w117_d20 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d20]}}",
        "attribute @e[tag=w117_d20,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d20,limit=1] 4 minecraft:fall",
        "execute store result score #hp w117_d20 run data get entity @e[tag=w117_d20,limit=1] Health 10",
    ], [
        ("hp60", "execute if score #hp w117_d20 matches 60 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d20"])
    _add("w117_dmg_cactus_mitigated_by_armor", 195, [
        "scoreboard objectives add w117_d21 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d21]}}",
        "attribute @e[tag=w117_d21,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d21,limit=1] 4 minecraft:cactus",
        "execute store result score #hp w117_d21 run data get entity @e[tag=w117_d21,limit=1] Health 10",
    ], [
        # With armor=20, toughness=0, dmg=4: eff=max(4, 20-2)=18 -> 4*(1-18/25)=1.12 -> hp=8.88 -> 88
        ("mitigated", "execute if score #hp w117_d21 matches 80..95 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d21"])
    _add("w117_dmg_arrow_mitigated_by_armor", 196, [
        "scoreboard objectives add w117_d22 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d22]}}",
        "attribute @e[tag=w117_d22,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d22,limit=1] 4 minecraft:arrow",
        "execute store result score #hp w117_d22 run data get entity @e[tag=w117_d22,limit=1] Health 10",
    ], [
        ("mitigated", "execute if score #hp w117_d22 matches 80..95 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d22"])
    _add("w117_dmg_explosion_mitigated_by_armor", 197, [
        "scoreboard objectives add w117_d23 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d23]}}",
        "attribute @e[tag=w117_d23,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w117_d23,limit=1] 4 minecraft:explosion",
        "execute store result score #hp w117_d23 run data get entity @e[tag=w117_d23,limit=1] Health 10",
    ], [
        ("mitigated", "execute if score #hp w117_d23 matches 80..95 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d23"])
    _add("w117_dmg_protection_reduces_magic", 198, [
        "scoreboard objectives add w117_d24 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d24]}}",
        "item replace entity @e[tag=w117_d24,limit=1] armor.chest with minecraft:leather_chestplate[minecraft:enchantments={{levels:{{\"minecraft:protection\":4}}}}] 1",
        "damage @e[tag=w117_d24,limit=1] 10 minecraft:magic",
        "execute store result score #hp w117_d24 run data get entity @e[tag=w117_d24,limit=1] Health 10",
    ], [
        # Prot IV = 16% reduction -> 10 * 0.84 = 8.4 dmg -> 11.6 hp -> 116
        ("prot_worked", "execute if score #hp w117_d24 matches 110..125 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d24"])
    _add("w117_dmg_iron_golem_immune_to_fall", 199, [
        "scoreboard objectives add w117_d25 dummy",
        "summon minecraft:iron_golem {xc} 79 {zc} {{NoAI:1b,Tags:[w117_d25]}}",
        "damage @e[tag=w117_d25,limit=1] 10 minecraft:fall",
        "execute store result score #hp w117_d25 run data get entity @e[tag=w117_d25,limit=1] Health 10",
    ], [
        ("hp1000", "execute if score #hp w117_d25 matches 1000 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_d25"])

    # =========================================================================
    # BATCH 9 (200..224): Deep /effect Status Effects, 1.21 Effects & Immunities
    # =========================================================================
    _add("w117_eff_give_infinite_duration", 200, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e1]}}",
        "effect give @e[tag=w117_e1,limit=1] minecraft:speed infinite 1 true",
    ], [
        ("inf", "execute if data entity @e[tag=w117_e1,limit=1] active_effects[{{id:\"minecraft:speed\",duration:-1}}] run seed"),
    ])
    _add("w117_eff_clear_specific_keeps_other", 201, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e2]}}",
        "effect give @e[tag=w117_e2,limit=1] minecraft:speed 60 0 true",
        "effect give @e[tag=w117_e2,limit=1] minecraft:strength 60 0 true",
        "effect clear @e[tag=w117_e2,limit=1] minecraft:speed",
    ], [
        ("no_spd", "execute unless data entity @e[tag=w117_e2,limit=1] active_effects[{{id:\"minecraft:speed\"}}] run seed"),
        ("has_str", "execute if data entity @e[tag=w117_e2,limit=1] active_effects[{{id:\"minecraft:strength\"}}] run seed"),
    ])
    _add("w117_eff_clear_all", 202, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e3]}}",
        "effect give @e[tag=w117_e3,limit=1] minecraft:speed 60 0 true",
        "effect give @e[tag=w117_e3,limit=1] minecraft:jump_boost 60 0 true",
        "effect clear @e[tag=w117_e3,limit=1]",
    ], [
        ("none", "execute unless data entity @e[tag=w117_e3,limit=1] active_effects run seed"),
    ])
    _add("w117_eff_clear_empty_fails", 203, [
        "scoreboard objectives add w117_e4 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e4]}}",
        "execute store success score #ok w117_e4 run effect clear @e[tag=w117_e4,limit=1]",
    ], [
        ("fail0", "execute if score #ok w117_e4 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e4"])
    _add("w117_eff_instant_health_heals_living", 204, [
        "scoreboard objectives add w117_e5 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Health:4.0f,Tags:[w117_e5]}}",
        "effect give @e[tag=w117_e5,limit=1] minecraft:instant_health 1 0 true",
        "execute store result score #hp w117_e5 run data get entity @e[tag=w117_e5,limit=1] Health 10",
    ], [
        ("hp80", "execute if score #hp w117_e5 matches 80 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e5"])
    _add("w117_eff_instant_health_hurts_undead", 205, [
        "scoreboard objectives add w117_e6 dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e6]}}",
        "setblock {x} 82 {z} minecraft:stone",
        "effect give @e[tag=w117_e6,limit=1] minecraft:instant_health 1 0 true",
        "execute store result score #hp w117_e6 run data get entity @e[tag=w117_e6,limit=1] Health 10",
    ], [
        ("hurt", "execute if score #hp w117_e6 matches ..190 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e6"])
    _add("w117_eff_instant_damage_heals_undead", 206, [
        "scoreboard objectives add w117_e7 dummy",
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Health:10.0f,Tags:[w117_e7]}}",
        "effect give @e[tag=w117_e7,limit=1] minecraft:instant_damage 1 0 true",
        "execute store result score #hp w117_e7 run data get entity @e[tag=w117_e7,limit=1] Health 10",
    ], [
        ("healed", "execute if score #hp w117_e7 matches 140..200 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e7"])
    _add("w117_eff_instant_damage_hurts_living", 207, [
        "scoreboard objectives add w117_e8 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e8]}}",
        "effect give @e[tag=w117_e8,limit=1] minecraft:instant_damage 1 0 true",
        "execute store result score #hp w117_e8 run data get entity @e[tag=w117_e8,limit=1] Health 10",
    ], [
        ("hp40", "execute if score #hp w117_e8 matches 40 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e8"])
    _add("w117_eff_spider_immune_poison", 208, [
        "scoreboard objectives add w117_e9 dummy",
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e9]}}",
        "execute store success score #ok w117_e9 run effect give @e[tag=w117_e9,limit=1] minecraft:poison 30 0 true",
    ], [
        ("fail0", "execute if score #ok w117_e9 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e9"])
    _add("w117_eff_cave_spider_immune_poison", 209, [
        "scoreboard objectives add w117_e10 dummy",
        "summon minecraft:cave_spider {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e10]}}",
        "execute store success score #ok w117_e10 run effect give @e[tag=w117_e10,limit=1] minecraft:poison 30 0 true",
    ], [
        ("fail0", "execute if score #ok w117_e10 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e10"])
    _add("w117_eff_wither_skeleton_immune_wither", 210, [
        "scoreboard objectives add w117_e11 dummy",
        "summon minecraft:wither_skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e11]}}",
        "execute store success score #ok w117_e11 run effect give @e[tag=w117_e11,limit=1] minecraft:wither 30 0 true",
    ], [
        ("fail0", "execute if score #ok w117_e11 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e11"])
    _add("w117_eff_undead_immune_poison", 211, [
        "scoreboard objectives add w117_e12 dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e12]}}",
        "setblock {x} 82 {z} minecraft:stone",
        "execute store success score #ok w117_e12 run effect give @e[tag=w117_e12,limit=1] minecraft:poison 30 0 true",
    ], [
        ("fail0", "execute if score #ok w117_e12 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e12"])
    _add("w117_eff_undead_immune_regeneration", 212, [
        "scoreboard objectives add w117_e13 dummy",
        "summon minecraft:skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e13]}}",
        "setblock {x} 82 {z} minecraft:stone",
        "execute store success score #ok w117_e13 run effect give @e[tag=w117_e13,limit=1] minecraft:regeneration 30 0 true",
    ], [
        ("fail0", "execute if score #ok w117_e13 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e13"])
    _add("w117_eff_121_infested", 213, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e14]}}",
        "effect give @e[tag=w117_e14,limit=1] minecraft:infested 60 0 true",
    ], [
        ("has", "execute if data entity @e[tag=w117_e14,limit=1] active_effects[{{id:\"minecraft:infested\"}}] run seed"),
    ])
    _add("w117_eff_121_oozing", 214, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e15]}}",
        "effect give @e[tag=w117_e15,limit=1] minecraft:oozing 60 0 true",
    ], [
        ("has", "execute if data entity @e[tag=w117_e15,limit=1] active_effects[{{id:\"minecraft:oozing\"}}] run seed"),
    ])
    _add("w117_eff_121_weaving", 215, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e16]}}",
        "effect give @e[tag=w117_e16,limit=1] minecraft:weaving 60 0 true",
    ], [
        ("has", "execute if data entity @e[tag=w117_e16,limit=1] active_effects[{{id:\"minecraft:weaving\"}}] run seed"),
    ])
    _add("w117_eff_121_wind_charged", 216, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e17]}}",
        "effect give @e[tag=w117_e17,limit=1] minecraft:wind_charged 60 0 true",
    ], [
        ("has", "execute if data entity @e[tag=w117_e17,limit=1] active_effects[{{id:\"minecraft:wind_charged\"}}] run seed"),
    ])
    _add("w117_eff_121_raid_omen_trial_omen", 217, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e18]}}",
        "effect give @e[tag=w117_e18,limit=1] minecraft:raid_omen 60 0 true",
        "effect give @e[tag=w117_e18,limit=1] minecraft:trial_omen 60 0 true",
    ], [
        ("ro", "execute if data entity @e[tag=w117_e18,limit=1] active_effects[{{id:\"minecraft:raid_omen\"}}] run seed"),
        ("to", "execute if data entity @e[tag=w117_e18,limit=1] active_effects[{{id:\"minecraft:trial_omen\"}}] run seed"),
    ])
    _add("w117_eff_health_boost_increases_max_hp", 218, [
        "scoreboard objectives add w117_e19 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e19]}}",
        "effect give @e[tag=w117_e19,limit=1] minecraft:health_boost 60 1 true",
        "execute store result score #max w117_e19 run attribute @e[tag=w117_e19,limit=1] minecraft:generic.max_health get",
    ], [
        # 10 + 4*(1+1) = 18
        ("eq18", "execute if score #max w117_e19 matches 18 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e19"])
    _add("w117_eff_health_boost_clear_clamps_hp", 219, [
        "scoreboard objectives add w117_e20 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e20]}}",
        "effect give @e[tag=w117_e20,limit=1] minecraft:health_boost 60 2 true",
        "data merge entity @e[tag=w117_e20,limit=1] {{Health:20.0f}}",
        "effect clear @e[tag=w117_e20,limit=1] minecraft:health_boost",
        "execute store result score #hp w117_e20 run data get entity @e[tag=w117_e20,limit=1] Health 10",
    ], [
        ("clamped100", "execute if score #hp w117_e20 matches 100 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e20"])
    _add("w117_eff_absorption_clear_zeroes_amount", 220, [
        "scoreboard objectives add w117_e21 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e21]}}",
        "effect give @e[tag=w117_e21,limit=1] minecraft:absorption 60 1 true",
        "effect clear @e[tag=w117_e21,limit=1] minecraft:absorption",
        "execute store result score #ab w117_e21 run data get entity @e[tag=w117_e21,limit=1] AbsorptionAmount 10",
    ], [
        ("ab0", "execute if score #ab w117_e21 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e21"])
    _add("w117_eff_poison_stops_at_1hp", 221, [
        "scoreboard objectives add w117_e22 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Health:2.0f,Tags:[w117_e22]}}",
        "effect give @e[tag=w117_e22,limit=1] minecraft:poison 5 4 true",
        0.9,
        "execute store result score #hp w117_e22 run data get entity @e[tag=w117_e22,limit=1] Health 10",
    ], [
        ("alive_1hp", "execute if score #hp w117_e22 matches 10 run seed"),
    ], settle_after=0.15, cleanup_cmds=["scoreboard objectives remove w117_e22"])
    _add("w117_eff_wither_kills_mob", 222, [
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Health:2.0f,Tags:[w117_e23]}}",
        "effect give @e[tag=w117_e23,limit=1] minecraft:wither 5 4 true",
        1.1,
    ], [
        ("dead", "execute unless entity @e[tag=w117_e23] run seed"),
    ], settle_after=0.15)
    _add("w117_eff_regeneration_heals_mob", 223, [
        "scoreboard objectives add w117_e24 dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Health:2.0f,Tags:[w117_e24]}}",
        "effect give @e[tag=w117_e24,limit=1] minecraft:regeneration 5 4 true",
        0.7,
        "execute store result score #hp w117_e24 run data get entity @e[tag=w117_e24,limit=1] Health 10",
    ], [
        ("healed", "execute if score #hp w117_e24 matches 30..100 run seed"),
    ], settle_after=0.15, cleanup_cmds=["scoreboard objectives remove w117_e24"])
    _add("w117_eff_speed_modifies_movement_speed", 224, [
        "scoreboard objectives add w117_e25 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_e25]}}",
        "execute store result score #b w117_e25 run attribute @e[tag=w117_e25,limit=1] minecraft:generic.movement_speed get 1000",
        "effect give @e[tag=w117_e25,limit=1] minecraft:speed 60 0 true",
        "execute store result score #a w117_e25 run attribute @e[tag=w117_e25,limit=1] minecraft:generic.movement_speed get 1000",
    ], [
        ("faster", "execute if score #a w117_e25 > #b w117_e25 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_e25"])

    # =========================================================================
    # BATCH 10 (225..249): Deep Teams, Bossbars, XP, Tags, Ride, Adv & Recipes
    # =========================================================================
    _add("w117_team_add_join_empty_remove", 225, [
        "scoreboard objectives add w117_t1 dummy",
        "team add w117_red",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_t1]}}",
        "team join w117_red @e[tag=w117_t1]",
        "execute store success score #in w117_t1 if entity @e[tag=w117_t1,team=w117_red]",
        "team empty w117_red",
        "execute store success score #out w117_t1 if entity @e[tag=w117_t1,team=]",
    ], [
        ("in1", "execute if score #in w117_t1 matches 1 run seed"),
        ("out1", "execute if score #out w117_t1 matches 1 run seed"),
    ], cleanup_cmds=["team remove w117_red", "scoreboard objectives remove w117_t1"])
    _add("w117_team_duplicate_add_fails", 226, [
        "scoreboard objectives add w117_t2 dummy",
        "team add w117_dup",
        "execute store success score #ok w117_t2 run team add w117_dup",
    ], [
        ("fail0", "execute if score #ok w117_t2 matches 0 run seed"),
    ], cleanup_cmds=["team remove w117_dup", "scoreboard objectives remove w117_t2"])
    _add("w117_team_modify_all_options", 227, [
        "scoreboard objectives add w117_t3 dummy",
        "team add w117_opt",
        "execute store success score #c w117_t3 run team modify w117_opt color aqua",
        "execute store success score #f w117_t3 run team modify w117_opt friendlyFire false",
        "execute store success score #n w117_t3 run team modify w117_opt nametagVisibility hideForOtherTeams",
        "execute store success score #k w117_t3 run team modify w117_opt collisionRule never",
    ], [
        ("c1", "execute if score #c w117_t3 matches 1 run seed"),
        ("f1", "execute if score #f w117_t3 matches 1 run seed"),
        ("n1", "execute if score #n w117_t3 matches 1 run seed"),
        ("k1", "execute if score #k w117_t3 matches 1 run seed"),
    ], cleanup_cmds=["team remove w117_opt", "scoreboard objectives remove w117_t3"])
    _add("w117_team_modify_prefix_suffix", 228, [
        "scoreboard objectives add w117_t4 dummy",
        "team add w117_ps",
        "execute store success score #p w117_t4 run team modify w117_ps prefix \"[A] \"",
        "execute store success score #s w117_t4 run team modify w117_ps suffix \" [Z]\"",
    ], [
        ("p1", "execute if score #p w117_t4 matches 1 run seed"),
        ("s1", "execute if score #s w117_t4 matches 1 run seed"),
    ], cleanup_cmds=["team remove w117_ps", "scoreboard objectives remove w117_t4"])
    _add("w117_team_leave_when_not_in_team", 229, [
        "scoreboard objectives add w117_t5 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_t5]}}",
        "team add w117_lv",
        "team join w117_lv @e[tag=w117_t5]",
        "team leave @e[tag=w117_t5]",
    ], [
        ("left", "execute if entity @e[tag=w117_t5,team=] run seed"),
    ], cleanup_cmds=["team remove w117_lv", "scoreboard objectives remove w117_t5"])
    _add("w117_bossbar_add_duplicate_fails", 230, [
        "scoreboard objectives add w117_b1 dummy",
        "bossbar add w117:b1 \"Bar1\"",
        "execute store success score #ok w117_b1 run bossbar add w117:b1 \"Bar1\"",
    ], [
        ("fail0", "execute if score #ok w117_b1 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w117:b1", "scoreboard objectives remove w117_b1"])
    _add("w117_bossbar_set_color_style_visible", 231, [
        "scoreboard objectives add w117_b2 dummy",
        "bossbar add w117:b2 \"Bar2\"",
        "bossbar set w117:b2 color green",
        "bossbar set w117:b2 style notched_10",
        "bossbar set w117:b2 visible false",
        "execute store result score #vis w117_b2 run bossbar get w117:b2 visible",
    ], [
        ("vis0", "execute if score #vis w117_b2 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w117:b2", "scoreboard objectives remove w117_b2"])
    _add("w117_bossbar_set_same_value_fails", 232, [
        "scoreboard objectives add w117_b3 dummy",
        "bossbar add w117:b3 \"Bar3\"",
        "bossbar set w117:b3 value 50",
        "execute store success score #ok w117_b3 run bossbar set w117:b3 value 50",
    ], [
        ("noop0", "execute if score #ok w117_b3 matches 0 run seed"),
    ], cleanup_cmds=["bossbar remove w117:b3", "scoreboard objectives remove w117_b3"])
    _add("w117_bossbar_players_count", 233, [
        "scoreboard objectives add w117_b4 dummy",
        "bossbar add w117:b4 \"Bar4\"",
        "bossbar set w117:b4 players {bot}",
        "execute store result score #n w117_b4 run bossbar get w117:b4 players",
    ], [
        ("n1", "execute if score #n w117_b4 matches 1 run seed"),
    ], cleanup_cmds=["bossbar remove w117:b4", "scoreboard objectives remove w117_b4"])
    _add("w117_xp_set_and_query_levels", 234, [
        "scoreboard objectives add w117_x1 dummy",
        "xp set {bot} 12 levels",
        "execute store result score #lv w117_x1 run xp query {bot} levels",
    ], [
        ("lv12", "execute if score #lv w117_x1 matches 12 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w117_x1"])
    _add("w117_xp_add_negative_levels", 235, [
        "scoreboard objectives add w117_x2 dummy",
        "xp set {bot} 10 levels",
        "xp add {bot} -4 levels",
        "execute store result score #lv w117_x2 run xp query {bot} levels",
    ], [
        ("lv6", "execute if score #lv w117_x2 matches 6 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w117_x2"])
    _add("w117_xp_add_points_levels_up", 236, [
        "scoreboard objectives add w117_x3 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "xp add {bot} 7 points",
        "execute store result score #lv w117_x3 run xp query {bot} levels",
        "execute store result score #pt w117_x3 run xp query {bot} points",
    ], [
        # Level 0->1 requires 7 XP points
        ("lv1", "execute if score #lv w117_x3 matches 1 run seed"),
        ("pt0", "execute if score #pt w117_x3 matches 0 run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points", "scoreboard objectives remove w117_x3"])
    _add("w117_xp_set_points_above_bar_fails", 237, [
        "scoreboard objectives add w117_x4 dummy",
        "xp set {bot} 0 levels",
        "xp set {bot} 0 points",
        "execute store success score #ok w117_x4 run xp set {bot} 100 points",
    ], [
        ("fail0", "execute if score #ok w117_x4 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_x4"])
    _add("w117_tag_duplicate_add_fails", 238, [
        "scoreboard objectives add w117_tg1 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_tg1]}}",
        "tag @e[tag=w117_tg1,limit=1] add alpha",
        "execute store success score #ok w117_tg1 run tag @e[tag=w117_tg1,limit=1] add alpha",
    ], [
        ("fail0", "execute if score #ok w117_tg1 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_tg1"])
    _add("w117_tag_missing_remove_fails", 239, [
        "scoreboard objectives add w117_tg2 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_tg2]}}",
        "execute store success score #ok w117_tg2 run tag @e[tag=w117_tg2,limit=1] remove nonexistent",
    ], [
        ("fail0", "execute if score #ok w117_tg2 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_tg2"])
    _add("w117_tag_list_count", 240, [
        "scoreboard objectives add w117_tg3 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_tg3,t_a,t_b]}}",
        "execute store result score #n w117_tg3 run tag @e[tag=w117_tg3,limit=1] list",
    ], [
        ("n3", "execute if score #n w117_tg3 matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_tg3"])
    _add("w117_ride_self_fails", 241, [
        "scoreboard objectives add w117_rd1 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_rd1]}}",
        "execute store success score #ok w117_rd1 run ride @e[tag=w117_rd1,limit=1] mount @e[tag=w117_rd1,limit=1]",
    ], [
        ("fail0", "execute if score #ok w117_rd1 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rd1"])
    _add("w117_ride_circular_fails", 242, [
        "scoreboard objectives add w117_rd2 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_r2a]}}",
        "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w117_r2b]}}",
        "ride @e[tag=w117_r2a,limit=1] mount @e[tag=w117_r2b,limit=1]",
        "execute store success score #ok w117_rd2 run ride @e[tag=w117_r2b,limit=1] mount @e[tag=w117_r2a,limit=1]",
    ], [
        ("fail0", "execute if score #ok w117_rd2 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rd2"])
    _add("w117_ride_mount_and_dismount_success", 243, [
        "scoreboard objectives add w117_rd3 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_r3a]}}",
        "summon minecraft:chicken {xc} 79 {zc} {{NoAI:1b,Tags:[w117_r3b]}}",
        "execute store success score #m w117_rd3 run ride @e[tag=w117_r3b,limit=1] mount @e[tag=w117_r3a,limit=1]",
        "execute store success score #d w117_rd3 run ride @e[tag=w117_r3b,limit=1] dismount",
        "execute store success score #d2 w117_rd3 run ride @e[tag=w117_r3b,limit=1] dismount",
    ], [
        ("m1", "execute if score #m w117_rd3 matches 1 run seed"),
        ("d1", "execute if score #d w117_rd3 matches 1 run seed"),
        ("d20", "execute if score #d2 w117_rd3 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rd3"])
    _add("w117_ride_stack_three_high", 244, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w117_st1]}}",
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Tags:[w117_st2]}}",
        "summon minecraft:chicken {xc} 79 {zc} {{NoAI:1b,Tags:[w117_st3]}}",
        "ride @e[tag=w117_st2,limit=1] mount @e[tag=w117_st1,limit=1]",
        "ride @e[tag=w117_st3,limit=1] mount @e[tag=w117_st2,limit=1]",
        "execute as @e[tag=w117_st3] on vehicle on vehicle run tag @s add w117_root",
    ], [
        ("root", "execute if entity @e[tag=w117_st1,tag=w117_root] run seed"),
    ])
    _add("w117_advancement_grant_revoke_cycle", 245, [
        "scoreboard objectives add w117_adv dummy",
        "advancement revoke {bot} only minecraft:story/mine_stone",
        "execute store success score #g1 w117_adv run advancement grant {bot} only minecraft:story/mine_stone",
        "execute store success score #g2 w117_adv run advancement grant {bot} only minecraft:story/mine_stone",
        "execute store success score #r1 w117_adv run advancement revoke {bot} only minecraft:story/mine_stone",
        "execute store success score #r2 w117_adv run advancement revoke {bot} only minecraft:story/mine_stone",
    ], [
        ("g1", "execute if score #g1 w117_adv matches 1 run seed"),
        ("g20", "execute if score #g2 w117_adv matches 0 run seed"),
        ("r1", "execute if score #r1 w117_adv matches 1 run seed"),
        ("r20", "execute if score #r2 w117_adv matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_adv"])
    _add("w117_recipe_give_take_cycle", 246, [
        "scoreboard objectives add w117_rec dummy",
        "recipe take {bot} minecraft:crafting_table",
        "execute store success score #g1 w117_rec run recipe give {bot} minecraft:crafting_table",
        "execute store success score #g2 w117_rec run recipe give {bot} minecraft:crafting_table",
        "execute store success score #t1 w117_rec run recipe take {bot} minecraft:crafting_table",
        "execute store success score #t2 w117_rec run recipe take {bot} minecraft:crafting_table",
    ], [
        ("g1", "execute if score #g1 w117_rec matches 1 run seed"),
        ("g20", "execute if score #g2 w117_rec matches 0 run seed"),
        ("t1", "execute if score #t1 w117_rec matches 1 run seed"),
        ("t20", "execute if score #t2 w117_rec matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rec"])
    _add("w117_gamemode_cycle_and_selector", 247, [
        "scoreboard objectives add w117_gm dummy",
        "gamemode survival {bot}",
        "execute store success score #s w117_gm if entity @a[name={bot},gamemode=survival]",
        "gamemode adventure {bot}",
        "execute store success score #a w117_gm if entity @a[name={bot},gamemode=adventure]",
        "gamemode spectator {bot}",
        "execute store success score #sp w117_gm if entity @a[name={bot},gamemode=spectator]",
        "gamemode creative {bot}",
    ], [
        ("s1", "execute if score #s w117_gm matches 1 run seed"),
        ("a1", "execute if score #a w117_gm matches 1 run seed"),
        ("sp1", "execute if score #sp w117_gm matches 1 run seed"),
    ], cleanup_cmds=["gamemode creative {bot}", "scoreboard objectives remove w117_gm"])
    _add("w117_return_value_and_fail", 248, [
        "scoreboard objectives add w117_ret dummy",
        "execute store result score #v w117_ret run return 77",
        "execute store success score #f w117_ret run return fail",
    ], [
        ("v77", "execute if score #v w117_ret matches 77 run seed"),
        ("f0", "execute if score #f w117_ret matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_ret"])
    _add("w117_random_value_range", 249, [
        "scoreboard objectives add w117_rnd dummy",
        "execute store result score #r w117_rnd run random value 10..20",
    ], [
        ("in_range", "execute if score #r w117_rnd matches 10..20 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w117_rnd"])

    return scenarios
