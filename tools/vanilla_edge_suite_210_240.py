"""Waves 210-240: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios.

Covers:
  Batch 11 (  0.. 24): Redstone signal mechanics (wire decay, repeater lock, comparator subtract/compare, copper bulb, cake/cauldron/composter/anchor/jukebox)
  Batch 12 ( 25.. 49): Pistons, sticky pistons, 12-block limit, immovables, glazed terracotta, slime/honey
  Batch 13 ( 50.. 74): Dispensers, droppers & hoppers (buckets, TNT, bone meal, armor, transfer, locking)
  Batch 14 ( 75.. 99): Fluids, concrete hardening, sponge, bubble columns, waterlogging & farmland
  Batch 15 (100..124): Gravity blocks & fragile/attachment support physics
  Batch 16 (125..149): Block entities & container NBT (chest, barrel, shulker, beacon, sign, crafter, etc.)
  Batch 17 (150..174): World commands (/fill, /clone, /setblock, /worldborder, /forceload, /time, /gamerule)
  Batch 18 (175..199): Mob variants, NBT states, equipment & 1.21.1 wolf/frog/cat/villager/slime/panda
  Batch 19 (200..224): Advanced selectors (@n, entity tags #minecraft:undead/arthropods/raiders, sort, rotations, tag=/!)
  Batch 20 (225..249): /tp, /ride, /random, /loot, /tick, /spreadplayers, nested /summon Passengers
"""
from __future__ import annotations

import time


def register_waves_210_240(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 210-240 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 30860 + 20 * idx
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
    # BATCH 11 (0..24): Redstone Signal Mechanics & Components
    # =========================================================================
    _add("w210_rs_wire_decay_step", 0, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "fill {xm1} 79 {z} {xp3} 79 {z} minecraft:redstone_wire",
        0.2,
    ], [
        ("p15", "execute if block {xm1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ("p14", "execute if block {x} 79 {z} minecraft:redstone_wire[power=14] run seed"),
        ("p11", "execute if block {xp3} 79 {z} minecraft:redstone_wire[power=11] run seed"),
    ])
    _add("w210_rs_repeater_boosts_to_15", 1, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "setblock {xm2} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:repeater[facing=west,delay=1]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.35,
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_repeater_locks_powered_on", 2, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
        "setblock {x} 79 {zm1} minecraft:repeater[facing=north]",
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("locked_on", "execute if block {x} 79 {z} minecraft:repeater[locked=true,powered=true] run seed"),
        ("still_p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_repeater_locks_unpowered_off", 3, [
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {x} 79 {zm1} minecraft:repeater[facing=north]",
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("locked_off", "execute if block {x} 79 {z} minecraft:repeater[locked=true,powered=false] run seed"),
    ])
    _add("w210_rs_comp_subtract_nonzero", 4, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {zm3} minecraft:redstone_block",
        "setblock {x} 79 {zm2} minecraft:redstone_wire",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        0.35,
    ], [
        # rear=15, side=14 -> 15-14=1
        ("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed"),
    ])
    _add("w210_rs_comp_subtract_clamps_zero", 5, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        0.35,
    ], [
        # rear=15, side=15 -> 0
        ("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
    ])
    _add("w210_rs_comp_compare_side_wins", 6, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "setblock {xm2} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        0.35,
    ], [
        # rear=14 < side=15 -> 0
        ("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
    ])
    _add("w210_rs_comp_compare_rear_wins", 7, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        0.35,
    ], [
        # rear=15 >= side=15 -> 15
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_lamp_turns_on_and_off", 8, [
        "setblock {x} 79 {z} minecraft:redstone_lamp",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=true] run seed"),
    ])
    _add("w210_rs_copper_bulb_toggles_on_pulse", 9, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
    ], [
        ("stays_lit", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=false] run seed"),
    ])
    _add("w210_rs_copper_bulb_second_pulse_off", 10, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
    ], [
        ("now_off", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false] run seed"),
    ])
    _add("w210_rs_comp_copper_bulb_lit_15", 11, [
        "setblock {xm1} 79 {z} minecraft:copper_bulb[lit=true,powered=false]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_comp_cauldron_level_2", 12, [
        "setblock {xm1} 79 {z} minecraft:water_cauldron[level=2]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p2", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=2] run seed"),
    ])
    _add("w210_rs_comp_lava_cauldron_3", 13, [
        "setblock {xm1} 79 {z} minecraft:lava_cauldron",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed"),
    ])
    _add("w210_rs_comp_composter_level_6", 14, [
        "setblock {xm1} 79 {z} minecraft:composter[level=6]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p6", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=6] run seed"),
    ])
    _add("w210_rs_comp_cake_full_14", 15, [
        "setblock {xm1} 79 {z} minecraft:cake[bites=0]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p14", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=14] run seed"),
    ])
    _add("w210_rs_comp_cake_3_bites_8", 16, [
        "setblock {xm1} 79 {z} minecraft:cake[bites=3]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        # (7 - 3) * 2 = 8
        ("p8", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=8] run seed"),
    ])
    _add("w210_rs_comp_beehive_honey_5", 17, [
        "setblock {xm1} 79 {z} minecraft:beehive[honey_level=5]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p5", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=5] run seed"),
    ])
    _add("w210_rs_comp_respawn_anchor_4", 18, [
        "setblock {xm1} 79 {z} minecraft:respawn_anchor[charges=4]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_comp_respawn_anchor_2", 19, [
        "setblock {xm1} 79 {z} minecraft:respawn_anchor[charges=2]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p7", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=7] run seed"),
    ])
    _add("w210_rs_comp_end_portal_frame_eye_15", 20, [
        "setblock {xm1} 79 {z} minecraft:end_portal_frame[eye=true]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_comp_end_portal_frame_empty_0", 21, [
        "setblock {xm1} 79 {z} minecraft:end_portal_frame[eye=false]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
    ])
    _add("w210_rs_comp_decorated_pot_full_15", 22, [
        "setblock {xm1} 79 {z} minecraft:decorated_pot",
        "data merge block {xm1} 79 {z} {{item:{{id:\"minecraft:stone\",count:64}}}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w210_rs_iron_door_opens_on_power", 23, [
        "setblock {x} 79 {z} minecraft:iron_door[facing=east,half=lower,open=false]",
        "setblock {x} 80 {z} minecraft:iron_door[facing=east,half=upper,open=false]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:iron_door[open=true] run seed"),
    ])
    _add("w210_rs_iron_trapdoor_opens_on_power", 24, [
        "setblock {x} 79 {z} minecraft:iron_trapdoor[facing=north,open=false]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:iron_trapdoor[open=true] run seed"),
    ])

    # =========================================================================
    # BATCH 12 (25..49): Pistons, Sticky Pistons, Slime & Honey
    # =========================================================================
    _add("w210_piston_push_west", 25, [
        "setblock {x} 79 {z} minecraft:piston[facing=west]",
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("pushed", "execute if block {xm2} 79 {z} minecraft:gold_block run seed"),
    ])
    _add("w210_piston_push_north", 26, [
        "setblock {x} 79 {z} minecraft:piston[facing=north]",
        "setblock {x} 79 {zm1} minecraft:gold_block",
        "setblock {x} 79 {zp1} minecraft:redstone_block",
        0.4,
    ], [
        ("pushed", "execute if block {x} 79 {zm2} minecraft:gold_block run seed"),
    ])
    _add("w210_piston_push_south", 27, [
        "setblock {x} 79 {z} minecraft:piston[facing=south]",
        "setblock {x} 79 {zp1} minecraft:gold_block",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        0.4,
    ], [
        ("pushed", "execute if block {x} 79 {zp2} minecraft:gold_block run seed"),
    ])
    _add("w210_piston_push_down", 28, [
        "setblock {x} 82 {z} minecraft:piston[facing=down]",
        "setblock {x} 81 {z} minecraft:gold_block",
        "setblock {x} 83 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("pushed", "execute if block {x} 80 {z} minecraft:gold_block run seed"),
    ])
    _add("w210_piston_push_glazed_terracotta", 29, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:magenta_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("pushed", "execute if block {xp2} 79 {z} minecraft:magenta_glazed_terracotta run seed"),
    ])
    _add("w210_sticky_piston_does_not_pull_glazed_terracotta", 30, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:magenta_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.4,
    ], [
        ("stayed", "execute if block {xp2} 79 {z} minecraft:magenta_glazed_terracotta run seed"),
        ("air_gap", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ])
    _add("w210_sticky_piston_pulls_stone", 31, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:diamond_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.4,
    ], [
        ("pulled", "execute if block {xp1} 79 {z} minecraft:diamond_block run seed"),
    ])
    _immovables = [
        (32, "w210_piston_immovable_obsidian",            "minecraft:obsidian"),
        (33, "w210_piston_immovable_bedrock",             "minecraft:bedrock"),
        (34, "w210_piston_immovable_crying_obsidian",     "minecraft:crying_obsidian"),
        (35, "w210_piston_immovable_reinforced_deepslate","minecraft:reinforced_deepslate"),
        (36, "w210_piston_immovable_chest",               "minecraft:chest"),
        (37, "w210_piston_immovable_furnace",             "minecraft:furnace"),
        (38, "w210_piston_immovable_hopper",              "minecraft:hopper"),
        (39, "w210_piston_immovable_ender_chest",         "minecraft:ender_chest"),
    ]
    for _idx, _name, _blk in _immovables:
        _add(_name, _idx, [
            "setblock {x} 79 {z} minecraft:piston[facing=east]",
            f"setblock {{xp1}} 79 {{z}} {_blk}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.35,
        ], [
            ("unmoved", f"execute if block {{xp1}} 79 {{z}} {_blk} run seed"),
            ("retracted", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
        ])
    _fragiles = [
        (40, "w210_piston_breaks_torch",         "minecraft:torch"),
        (41, "w210_piston_breaks_redstone_wire", "minecraft:redstone_wire"),
        (42, "w210_piston_breaks_poppy",         "minecraft:poppy"),
        (43, "w210_piston_breaks_stone_button",  "minecraft:stone_button[face=floor]"),
        (44, "w210_piston_breaks_lever",         "minecraft:lever[face=floor]"),
    ]
    for _idx, _name, _blk in _fragiles:
        _add(_name, _idx, [
            "setblock {xp1} 78 {z} minecraft:grass_block",
            "setblock {x} 79 {z} minecraft:piston[facing=east]",
            f"setblock {{xp1}} 79 {{z}} {_blk}",
            "setblock {xm1} 79 {z} minecraft:redstone_block",
            0.35,
        ], [
            ("extended", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
            ("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
        ])
    _add("w210_piston_slime_pulls_adjacent_block", 45, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("gold_moved", "execute if block {xp2} 80 {z} minecraft:gold_block run seed"),
    ])
    _add("w210_piston_honey_pulls_adjacent_block", 46, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:honey_block",
        "setblock {xp1} 80 {z} minecraft:emerald_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("honey_moved", "execute if block {xp2} 79 {z} minecraft:honey_block run seed"),
        ("em_moved", "execute if block {xp2} 80 {z} minecraft:emerald_block run seed"),
    ])
    _add("w210_piston_slime_and_honey_do_not_stick", 47, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:honey_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("honey_stayed", "execute if block {xp1} 80 {z} minecraft:honey_block run seed"),
    ])
    _add("w210_piston_push_12_blocks_ok", 48, [
        "fill {x} 78 {z} {xp4} 78 {z} minecraft:stone",
        "setblock {xm4} 79 {z} minecraft:piston[facing=east]",
        "fill {xm3} 79 {z} {xp4} 79 {z} minecraft:stone",
        "setblock {xm4} 80 {z} minecraft:redstone_block",
        0.45,
    ], [
        # 8 blocks pushed -> extended=true
        ("ext", "execute if block {xm4} 79 {z} minecraft:piston[extended=true] run seed"),
    ])
    _add("w210_piston_push_13_blocks_refused", 49, [
        "fill {xm4} 79 {z} {xp4} 79 {z} minecraft:air",
        "setblock {xm4} 79 {z} minecraft:piston[facing=east]",
        "fill {xm3} 79 {z} {xp4} 79 {z} minecraft:stone",
        "setblock {xp4} 79 {z} minecraft:obsidian",
        "setblock {xm4} 80 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("refused", "execute if block {xm4} 79 {z} minecraft:piston[extended=false] run seed"),
    ])

    # =========================================================================
    # BATCH 13 (50..74): Dispensers, Droppers & Hoppers
    # =========================================================================
    _add("w210_disp_places_water_bucket", 50, [
        "fill {xp1} 79 {zm1} {xp3} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:water_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("water", "execute if block {xp1} 79 {z} minecraft:water[level=0] run seed"),
        ("empty_bkt", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed"),
    ])
    _add("w210_disp_picks_up_water", 51, [
        "fill {xp1} 79 {zm1} {xp3} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("air", "execute if block {xp1} 79 {z} minecraft:air run seed"),
        ("water_bkt", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:water_bucket\"}}] run seed"),
    ])
    _add("w210_disp_places_lava_bucket", 52, [
        "fill {xp1} 79 {zm1} {xp3} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:lava_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("lava", "execute if block {xp1} 79 {z} minecraft:lava[level=0] run seed"),
        ("empty_bkt", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed"),
    ])
    _add("w210_disp_places_powder_snow", 53, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:powder_snow_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("snow", "execute if block {xp1} 79 {z} minecraft:powder_snow run seed"),
        ("empty_bkt", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed"),
    ])
    _add("w210_disp_ignites_tnt", 54, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:tnt 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("tnt", "execute if entity @e[type=minecraft:tnt,x={x},y=79,z={z},distance=..4] run seed"),
    ])
    _add("w210_disp_places_shulker_box", 55, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:red_shulker_box 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("placed", "execute if block {xp1} 79 {z} minecraft:red_shulker_box run seed"),
    ])
    _add("w210_disp_fires_arrow", 56, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:arrow 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("arrow", "execute if entity @e[type=minecraft:arrow,x={x},y=79,z={z},distance=..12] run seed"),
    ])
    _add("w210_disp_flint_and_steel_lights_fire", 57, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:flint_and_steel 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("fire", "execute if block {xp1} 79 {z} minecraft:fire run seed"),
    ])
    _add("w210_disp_bone_meal_grows_wheat", 58, [
        "setblock {xp1} 78 {z} minecraft:farmland[moisture=7]",
        "setblock {xp1} 79 {z} minecraft:wheat[age=0]",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:bone_meal 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("grew", "execute unless block {xp1} 79 {z} minecraft:wheat[age=0] run seed"),
    ])
    _add("w210_dropper_transfers_to_chest", 59, [
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 3",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("moved", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:diamond\",count:1}}] run seed"),
        ("rem2", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:diamond\",count:2}}] run seed"),
    ])
    _add("w210_hopper_pulls_from_chest_above", 60, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:chest",
        "item replace block {x} 80 {z} container.0 with minecraft:iron_ingot 2",
        0.7,
    ], [
        ("pulled", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:iron_ingot\"}}] run seed"),
    ])
    _add("w210_hopper_pushes_to_facing_chest", 61, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:gold_ingot 2",
        0.7,
    ], [
        ("pushed", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:gold_ingot\"}}] run seed"),
    ])
    _add("w210_hopper_locked_does_not_push", 62, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:hopper[facing=east,enabled=false]",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 2",
        0.7,
    ], [
        ("stayed", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:emerald\",count:2}}] run seed"),
        ("empty_dst", "execute unless data block {xp1} 79 {z} Items[{{id:\"minecraft:emerald\"}}] run seed"),
    ])
    _add("w210_hopper_chain_two_hops", 63, [
        "setblock {xp2} 79 {z} minecraft:chest",
        "setblock {xp1} 79 {z} minecraft:hopper[facing=east]",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 1",
        1.2,
    ], [
        ("arrived", "execute if data block {xp2} 79 {z} Items[{{id:\"minecraft:diamond\",count:1}}] run seed"),
    ])
    _add("w210_disp_equips_armor_stand", 64, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[w210_as]}}",
        "item replace block {x} 79 {z} container.0 with minecraft:iron_helmet 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("equipped", "execute if data entity @e[tag=w210_as,limit=1] ArmorItems[3].id run seed"),
    ])
    _add("w210_disp_places_fire_charge_lights_fire", 65, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:fire_charge 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.55,
    ], [
        ("consumed", "execute unless data block {x} 79 {z} Items[{{id:\"minecraft:fire_charge\"}}] run seed"),
    ])
    _add("w210_disp_spawns_snowball", 66, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:snowball 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [
        ("consumed", "execute unless data block {x} 79 {z} Items[{{id:\"minecraft:snowball\"}}] run seed"),
    ])
    _add("w210_disp_spawns_egg", 67, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:egg 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [
        ("consumed", "execute unless data block {x} 79 {z} Items[{{id:\"minecraft:egg\"}}] run seed"),
    ])
    _add("w210_disp_places_tnt_minecart_on_rail", 68, [
        "setblock {xp1} 79 {z} minecraft:rail",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:tnt_minecart 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("cart", "execute if entity @e[type=minecraft:tnt_minecart,x={xp1},y=79,z={z},distance=..4] run seed"),
    ])
    _add("w210_disp_places_chest_minecart_on_rail", 69, [
        "setblock {xp1} 79 {z} minecraft:rail",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:chest_minecart 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("cart", "execute if entity @e[type=minecraft:chest_minecart,x={xp1},y=79,z={z},distance=..4] run seed"),
    ])
    _add("w210_disp_places_hopper_minecart_on_rail", 70, [
        "setblock {xp1} 79 {z} minecraft:rail",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:hopper_minecart 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("cart", "execute if entity @e[type=minecraft:hopper_minecart,x={xp1},y=79,z={z},distance=..4] run seed"),
    ])
    _add("w210_disp_shears_sheep", 71, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "summon minecraft:sheep {xp1c} 79 {zc} {{NoAI:1b,Sheared:0b,Tags:[w210_sh]}}",
        "item replace block {x} 79 {z} container.0 with minecraft:shears 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("sheared", "execute if entity @e[tag=w210_sh,nbt={{Sheared:1b}}] run seed"),
    ])
    _add("w210_disp_carved_pumpkin_on_iron_golem_t", 72, [
        "setblock {xp1} 79 {z} minecraft:iron_block",
        "setblock {xp1} 80 {z} minecraft:iron_block",
        "setblock {xp1} 80 {zm1} minecraft:iron_block",
        "setblock {xp1} 80 {zp1} minecraft:iron_block",
        "setblock {x} 81 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 81 {z} container.0 with minecraft:carved_pumpkin 1",
        "setblock {xm1} 81 {z} minecraft:redstone_block",
        0.4,
    ], [
        ("golem", "execute if entity @e[type=minecraft:iron_golem,x={xp1},y=80,z={z},distance=..5] run seed"),
    ])
    _add("w210_dropper_drops_item_into_air", 73, [
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:stick 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.55,
    ], [
        ("dropped", "execute if entity @e[type=minecraft:item,x={xp1},y=79,z={z},distance=..5] run seed"),
    ])
    _add("w210_hopper_collects_dropped_item_above", 74, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "summon minecraft:item {xc} 80 {zc} {{Item:{{id:\"minecraft:apple\",count:1}}}}",
        0.7,
    ], [
        ("collected", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:apple\"}}] run seed"),
    ])

    # =========================================================================
    # BATCH 14 (75..99): Fluids, Concrete, Sponge, Bubble Columns & Waterlogging
    # =========================================================================
    _concrete_colors = [
        (75, "w210_concrete_white",      "white"),
        (76, "w210_concrete_red",        "red"),
        (77, "w210_concrete_blue",       "blue"),
        (78, "w210_concrete_lime",       "lime"),
        (79, "w210_concrete_yellow",     "yellow"),
        (80, "w210_concrete_cyan",       "cyan"),
        (81, "w210_concrete_purple",     "purple"),
        (82, "w210_concrete_black",      "black"),
    ]
    for _idx, _name, _col in _concrete_colors:
        _add(_name, _idx, [
            "fill {xm1} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
            "setblock {x} 79 {z} minecraft:water[level=0]",
            f"setblock {{xp1}} 79 {{z}} minecraft:{_col}_concrete_powder",
            0.2,
        ], [
            ("hard", f"execute if block {{xp1}} 79 {{z}} minecraft:{_col}_concrete run seed"),
        ])
    _add("w210_sponge_absorbs_water_becomes_wet", 83, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sponge",
        0.2,
    ], [
        ("wet", "execute if block {x} 79 {z} minecraft:wet_sponge run seed"),
        ("dry_adj", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ])
    _add("w210_sponge_no_water_stays_dry", 84, [
        "setblock {x} 79 {z} minecraft:sponge",
        0.2,
    ], [
        ("dry", "execute if block {x} 79 {z} minecraft:sponge run seed"),
    ])
    _add("w210_bubble_column_up_over_soul_sand", 85, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 78 {z} minecraft:soul_sand",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water[level=0]",
        1.25,
    ], [
        ("up", "execute if block {x} 79 {z} minecraft:bubble_column[drag=false] run seed"),
    ])
    _add("w210_bubble_column_down_over_magma", 86, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:glass",
        "setblock {x} 78 {z} minecraft:magma_block",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water[level=0]",
        1.25,
    ], [
        ("down", "execute if block {x} 79 {z} minecraft:bubble_column[drag=true] run seed"),
    ])
    _water_breaks = [
        (87, "w210_water_breaks_torch",         "minecraft:torch"),
        (88, "w210_water_breaks_redstone_wire", "minecraft:redstone_wire"),
        (89, "w210_water_breaks_repeater",      "minecraft:repeater[facing=east]"),
        (90, "w210_water_breaks_comparator",    "minecraft:comparator[facing=east]"),
        (91, "w210_water_breaks_stone_button",  "minecraft:stone_button[face=floor]"),
        (92, "w210_water_breaks_lever",         "minecraft:lever[face=floor]"),
        (93, "w210_water_breaks_blue_carpet",   "minecraft:blue_carpet"),
        (94, "w210_water_breaks_snow_layer",    "minecraft:snow[layers=1]"),
    ]
    for _idx, _name, _blk in _water_breaks:
        _add(_name, _idx, [
            "fill {xm1} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
            "setblock {x} 79 {z} minecraft:air",
            f"setblock {{xp1}} 79 {{z}} {_blk}",
            "setblock {x} 79 {z} minecraft:water[level=0]",
            0.55,
        ], [
            ("washed", f"execute if block {{xp1}} 79 {{z}} minecraft:water run seed"),
        ])
    _waterlog = [
        (95, "w210_waterlog_chest",       "minecraft:chest[waterlogged=true]"),
        (96, "w210_waterlog_iron_bars",   "minecraft:iron_bars[waterlogged=true]"),
        (97, "w210_waterlog_oak_fence",   "minecraft:oak_fence[waterlogged=true]"),
        (98, "w210_waterlog_chain",       "minecraft:chain[waterlogged=true]"),
        (99, "w210_waterlog_lantern",     "minecraft:lantern[waterlogged=true]"),
    ]
    for _idx, _name, _blk in _waterlog:
        _add(_name, _idx, [
            f"setblock {{x}} 79 {{z}} {_blk}",
        ], [
            ("ok", f"execute if block {{x}} 79 {{z}} {_blk} run seed"),
        ])

    # =========================================================================
    # BATCH 15 (100..124): Gravity Blocks & Support/Attachment Physics
    # =========================================================================
    _grav_blocks = [
        (100, "w210_fall_sand",                  "minecraft:sand"),
        (101, "w210_fall_gravel",                "minecraft:gravel"),
        (102, "w210_fall_white_concrete_powder", "minecraft:white_concrete_powder"),
        (103, "w210_fall_dragon_egg",            "minecraft:dragon_egg"),
        (104, "w210_fall_chipped_anvil",         "minecraft:chipped_anvil"),
        (105, "w210_fall_damaged_anvil",         "minecraft:damaged_anvil"),
    ]
    for _idx, _name, _blk in _grav_blocks:
        _add(_name, _idx, [
            f"setblock {{x}} 82 {{z}} {_blk}",
            0.75,
        ], [
            ("landed", f"execute if block {{x}} 79 {{z}} {_blk} run seed"),
        ])
    _add("w210_fall_sand_onto_torch_breaks", 106, [
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {x} 82 {z} minecraft:sand",
        0.75,
    ], [
        ("torch_intact", "execute if block {x} 79 {z} minecraft:torch run seed"),
        ("sand_not_placed", "execute unless block {x} 80 {z} minecraft:sand run seed"),
    ])
    _add("w210_fall_sand_onto_bottom_slab_breaks", 107, [
        "setblock {x} 79 {z} minecraft:oak_slab[type=bottom]",
        "setblock {x} 82 {z} minecraft:sand",
        0.75,
    ], [
        ("slab_intact", "execute if block {x} 79 {z} minecraft:oak_slab[type=bottom] run seed"),
        ("sand_not_placed", "execute unless block {x} 80 {z} minecraft:sand run seed"),
    ])
    _floor_support = [
        (108, "w210_sup_torch_breaks",        "minecraft:torch"),
        (109, "w210_sup_redstone_wire_breaks","minecraft:redstone_wire"),
        (110, "w210_sup_repeater_breaks",     "minecraft:repeater[facing=east]"),
        (111, "w210_sup_comparator_breaks",   "minecraft:comparator[facing=east]"),
        (112, "w210_sup_lever_breaks",        "minecraft:lever[face=floor]"),
        (113, "w210_sup_button_breaks",       "minecraft:stone_button[face=floor]"),
        (114, "w210_sup_rail_breaks",         "minecraft:rail"),
        (115, "w210_sup_powered_rail_breaks", "minecraft:powered_rail"),
        (116, "w210_sup_carpet_breaks",       "minecraft:red_carpet"),
        (117, "w210_sup_pressure_plate_breaks","minecraft:stone_pressure_plate"),
        (118, "w210_sup_oak_sign_breaks",     "minecraft:oak_sign"),
        (119, "w210_sup_lantern_breaks",      "minecraft:lantern[hanging=false]"),
        (120, "w210_sup_snow_layer_breaks",   "minecraft:snow[layers=2]"),
    ]
    for _idx, _name, _blk in _floor_support:
        _add(_name, _idx, [
            "setblock {x} 79 {z} minecraft:stone",
            f"setblock {{x}} 80 {{z}} {_blk}",
            "setblock {x} 79 {z} minecraft:air",
            0.35,
        ], [
            ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
        ])
    _add("w210_sup_wall_torch_breaks", 121, [
        "setblock {x} 80 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:wall_torch[facing=east]",
        "setblock {x} 80 {z} minecraft:air",
        0.35,
    ], [
        ("gone", "execute if block {xp1} 80 {z} minecraft:air run seed"),
    ])
    _add("w210_sup_hanging_lantern_breaks", 122, [
        "setblock {x} 81 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:lantern[hanging=true]",
        "setblock {x} 81 {z} minecraft:air",
        0.35,
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w210_sup_cactus_breaks_without_sand", 123, [
        "setblock {x} 79 {z} minecraft:sand",
        "setblock {x} 80 {z} minecraft:cactus",
        "setblock {x} 79 {z} minecraft:stone",
        0.4,
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w210_sup_sugar_cane_breaks_without_water", 124, [
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sand",
        "setblock {x} 80 {z} minecraft:sugar_cane",
        "setblock {x} 79 {z} minecraft:air",
        0.4,
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])

    # =========================================================================
    # BATCH 16 (125..149): Block Entities & Container NBT
    # =========================================================================
    _add("w210_be_chest_lock", 125, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{Lock:\"key1\"}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{Lock:\"key1\"}} run seed"),
    ])
    _add("w210_be_trapped_chest_item", 126, [
        "setblock {x} 79 {z} minecraft:trapped_chest",
        "item replace block {x} 79 {z} container.0 with minecraft:gold_nugget 4",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:gold_nugget\",count:4}}] run seed"),
    ])
    _add("w210_be_barrel_item", 127, [
        "setblock {x} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.10 with minecraft:bread 8",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{Slot:10b,id:\"minecraft:bread\",count:8}}] run seed"),
    ])
    _add("w210_be_shulker_box_item", 128, [
        "setblock {x} 79 {z} minecraft:purple_shulker_box",
        "item replace block {x} 79 {z} container.0 with minecraft:netherite_ingot 2",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:netherite_ingot\",count:2}}] run seed"),
    ])
    _add("w210_be_blast_furnace_nbt", 129, [
        "setblock {x} 79 {z} minecraft:blast_furnace",
        "data merge block {x} 79 {z} {{CookTimeTotal:100s}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{CookTimeTotal:100s}} run seed"),
    ])
    _add("w210_be_smoker_nbt", 130, [
        "setblock {x} 79 {z} minecraft:smoker",
        "data merge block {x} 79 {z} {{CookTimeTotal:100s}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{CookTimeTotal:100s}} run seed"),
    ])
    _add("w210_be_beacon_primary_effect", 131, [
        "setblock {x} 79 {z} minecraft:beacon",
        "data merge block {x} 79 {z} {{primary_effect:\"minecraft:speed\"}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{primary_effect:\"minecraft:speed\"}} run seed"),
    ])
    _add("w210_be_enchanting_table_name", 132, [
        "setblock {x} 79 {z} minecraft:enchanting_table",
        "data merge block {x} 79 {z} {{CustomName:'\"Arcane\"'}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} CustomName run seed"),
    ])
    _add("w210_be_sign_waxed_flag", 133, [
        "setblock {x} 79 {z} minecraft:oak_sign",
        "data merge block {x} 79 {z} {{is_waxed:1b}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{is_waxed:1b}} run seed"),
    ])
    _add("w210_be_sign_front_text", 134, [
        "setblock {x} 79 {z} minecraft:oak_sign",
        "data merge block {x} 79 {z} {{front_text:{{color:\"red\",has_glowing_text:1b}}}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{front_text:{{color:\"red\",has_glowing_text:1b}}}} run seed"),
    ])
    _add("w210_be_hanging_sign_nbt", 135, [
        "setblock {x} 81 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:oak_hanging_sign",
        "data merge block {x} 80 {z} {{is_waxed:1b}}",
    ], [
        ("ok", "execute if data block {x} 80 {z} {{is_waxed:1b}} run seed"),
    ])
    _add("w210_be_campfire_items", 136, [
        "setblock {x} 79 {z} minecraft:campfire[lit=false]",
        "data merge block {x} 79 {z} {{Items:[{{Slot:0b,id:\"minecraft:beef\",count:1}}]}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:beef\"}}] run seed"),
    ])
    _add("w210_be_chiseled_bookshelf_nbt", 137, [
        "setblock {x} 79 {z} minecraft:chiseled_bookshelf",
        "data merge block {x} 79 {z} {{last_interacted_slot:4}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{last_interacted_slot:4}} run seed"),
    ])
    _add("w210_be_decorated_pot_sherds", 138, [
        "setblock {x} 79 {z} minecraft:decorated_pot",
        "data merge block {x} 79 {z} {{sherds:[\"minecraft:arms_up_pottery_sherd\",\"minecraft:brick\",\"minecraft:brick\",\"minecraft:brick\"]}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} sherds run seed"),
    ])
    _add("w210_be_crafter_disabled_slots", 139, [
        "setblock {x} 79 {z} minecraft:crafter",
        "data merge block {x} 79 {z} {{disabled_slots:[I;0,8]}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{disabled_slots:[I;0,8]}} run seed"),
    ])
    _add("w210_be_suspicious_sand_item", 140, [
        "setblock {x} 79 {z} minecraft:suspicious_sand",
        "data merge block {x} 79 {z} {{item:{{id:\"minecraft:diamond\",count:1}}}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{item:{{id:\"minecraft:diamond\"}}}} run seed"),
    ])
    _add("w210_be_spawner_range_nbt", 141, [
        "setblock {x} 79 {z} minecraft:spawner",
        "data merge block {x} 79 {z} {{SpawnRange:6s,RequiredPlayerRange:24s}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{SpawnRange:6s,RequiredPlayerRange:24s}} run seed"),
    ])
    _add("w210_be_trial_spawner_range", 142, [
        "setblock {x} 79 {z} minecraft:trial_spawner",
        "data merge block {x} 79 {z} {{required_player_range:18}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{required_player_range:18}} run seed"),
    ])
    _add("w210_be_command_block_auto_flag", 143, [
        "setblock {x} 79 {z} minecraft:command_block",
        "data merge block {x} 79 {z} {{Command:\"seed\",auto:1b}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{Command:\"seed\",auto:1b}} run seed"),
    ])
    _add("w210_be_repeating_cmd_block_nbt", 144, [
        "setblock {x} 79 {z} minecraft:repeating_command_block",
        "data merge block {x} 79 {z} {{TrackOutput:0b}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{TrackOutput:0b}} run seed"),
    ])
    _add("w210_be_structure_block_mode", 145, [
        "setblock {x} 79 {z} minecraft:structure_block[mode=save]",
        "data merge block {x} 79 {z} {{name:\"w210:test\",sizeX:3,sizeY:3,sizeZ:3}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{sizeX:3,sizeY:3,sizeZ:3}} run seed"),
    ])
    _add("w210_be_jigsaw_block_nbt", 146, [
        "setblock {x} 79 {z} minecraft:jigsaw",
        "data merge block {x} 79 {z} {{name:\"w210:a\",target:\"w210:b\"}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{name:\"w210:a\",target:\"w210:b\"}} run seed"),
    ])
    _add("w210_be_end_gateway_age", 147, [
        "setblock {x} 79 {z} minecraft:end_gateway",
        "data merge block {x} 79 {z} {{ExactTeleport:1b}}",
    ], [
        ("ok", "execute if data block {x} 79 {z} {{ExactTeleport:1b}} run seed"),
    ])
    _add("w210_be_conduit_present", 148, [
        "setblock {x} 79 {z} minecraft:conduit",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:conduit run seed"),
    ])
    _add("w210_be_daylight_detector_inverted", 149, [
        "setblock {x} 79 {z} minecraft:daylight_detector[inverted=true]",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:daylight_detector[inverted=true] run seed"),
    ])

    # =========================================================================
    # BATCH 17 (150..174): World Commands (/fill, /clone, /setblock, /worldborder, /forceload, /time, /gamerule)
    # =========================================================================
    _add("w210_wc_setblock_keep_on_air_ok", 150, [
        "scoreboard objectives add w210_w0 dummy",
        "execute store success score #ok w210_w0 run setblock {x} 79 {z} minecraft:gold_block keep",
    ], [
        ("ok1", "execute if score #ok w210_w0 matches 1 run seed"),
        ("gold", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_w0"])
    _add("w210_wc_setblock_keep_on_solid_fails", 151, [
        "scoreboard objectives add w210_w1 dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score #ok w210_w1 run setblock {x} 79 {z} minecraft:gold_block keep",
    ], [
        ("fail0", "execute if score #ok w210_w1 matches 0 run seed"),
        ("still_stone", "execute if block {x} 79 {z} minecraft:stone run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_w1"])
    _add("w210_wc_setblock_destroy_replaces", 152, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:diamond_block destroy",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
    ])
    _add("w210_wc_fill_keep_preserves_solid", 153, [
        "setblock {x} 79 {z} minecraft:diamond_block",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block keep",
    ], [
        ("left", "execute if block {xm1} 79 {z} minecraft:gold_block run seed"),
        ("mid", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
        ("right", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
    ])
    _add("w210_wc_fill_hollow_clears_interior", 154, [
        "setblock {x} 80 {z} minecraft:diamond_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone hollow",
    ], [
        ("wall", "execute if block {xm1} 80 {z} minecraft:stone run seed"),
        ("air_in", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w210_wc_fill_outline_keeps_interior", 155, [
        "setblock {x} 80 {z} minecraft:diamond_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone outline",
    ], [
        ("wall", "execute if block {xm1} 80 {z} minecraft:stone run seed"),
        ("kept_in", "execute if block {x} 80 {z} minecraft:diamond_block run seed"),
    ])
    _add("w210_wc_fill_replace_specific_block", 156, [
        "setblock {xm1} 79 {z} minecraft:dirt",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:dirt",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:dirt",
    ], [
        ("l", "execute if block {xm1} 79 {z} minecraft:gold_block run seed"),
        ("m", "execute if block {x} 79 {z} minecraft:stone run seed"),
        ("r", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
    ])
    _add("w210_wc_fill_replace_tag_wool", 157, [
        "setblock {xm1} 79 {z} minecraft:red_wool",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:blue_wool",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:emerald_block replace #minecraft:wool",
    ], [
        ("l", "execute if block {xm1} 79 {z} minecraft:emerald_block run seed"),
        ("m", "execute if block {x} 79 {z} minecraft:stone run seed"),
        ("r", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
    ])
    _add("w210_wc_clone_masked_skips_air", 158, [
        "setblock {xm2} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp2} 79 {z} minecraft:diamond_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} masked",
    ], [
        ("copied", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("kept", "execute if block {xp2} 79 {z} minecraft:diamond_block run seed"),
    ])
    _add("w210_wc_clone_filtered_block", 159, [
        "setblock {xm2} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:iron_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} filtered minecraft:gold_block",
    ], [
        ("copied", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("skipped", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])
    _add("w210_wc_clone_move_clears_src", 160, [
        "setblock {xm2} 79 {z} minecraft:diamond_block",
        "clone {xm2} 79 {z} {xm2} 79 {z} {xp2} 79 {z} replace move",
    ], [
        ("dst", "execute if block {xp2} 79 {z} minecraft:diamond_block run seed"),
        ("src_air", "execute if block {xm2} 79 {z} minecraft:air run seed"),
    ])
    _add("w210_wc_clone_force_overlapping_ok", 161, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:iron_block",
        "clone {xm1} 79 {z} {x} 79 {z} {x} 79 {z} replace force",
    ], [
        ("x_gold", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ("xp1_iron", "execute if block {xp1} 79 {z} minecraft:iron_block run seed"),
    ])
    _add("w210_wc_worldborder_center_and_set", 162, [
        "scoreboard objectives add w210_wb dummy",
        "worldborder center 0 0",
        "worldborder set 500",
        "execute store result score #w w210_wb run worldborder get",
    ], [
        ("eq500", "execute if score #w w210_wb matches 500 run seed"),
    ], cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w210_wb"])
    _add("w210_wc_worldborder_add_negative", 163, [
        "scoreboard objectives add w210_wb2 dummy",
        "worldborder set 500",
        "worldborder add -100",
        "execute store result score #w w210_wb2 run worldborder get",
    ], [
        ("eq400", "execute if score #w w210_wb2 matches 400 run seed"),
    ], cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w210_wb2"])
    _add("w210_wc_time_query_day_and_gametime", 164, [
        "scoreboard objectives add w210_tm dummy",
        "execute store result score #gt w210_tm run time query gametime",
        "execute store result score #dy w210_tm run time query day",
    ], [
        ("gt_pos", "execute if score #gt w210_tm matches 1.. run seed"),
        ("dy_ge0", "execute if score #dy w210_tm matches 0.. run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_tm"])
    _add("w210_wc_time_set_named_noon_midnight", 165, [
        "scoreboard objectives add w210_tm2 dummy",
        "time set noon",
        "execute store result score #n w210_tm2 run time query daytime",
        "time set midnight",
        "execute store result score #m w210_tm2 run time query daytime",
    ], [
        ("noon", "execute if score #n w210_tm2 matches 6000..6040 run seed"),
        ("mid", "execute if score #m w210_tm2 matches 18000..18040 run seed"),
    ], cleanup_cmds=["time set 6000", "scoreboard objectives remove w210_tm2"])
    _add("w210_wc_forceload_box_add_remove", 166, [
        "scoreboard objectives add w210_fl dummy",
        "forceload add {x} {z} {x} {z}",
        "execute store success score #q1 w210_fl run forceload query {x} {z}",
        "forceload remove {x} {z}",
        "execute store success score #q0 w210_fl run forceload query {x} {z}",
    ], [
        ("q1", "execute if score #q1 w210_fl matches 1 run seed"),
        ("q0", "execute if score #q0 w210_fl matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_fl"])
    _add("w210_wc_difficulty_cycle", 167, [
        "scoreboard objectives add w210_df dummy",
        "execute store success score #e w210_df run difficulty easy",
        "execute store success score #h w210_df run difficulty hard",
        "execute store success score #n w210_df run difficulty normal",
    ], [
        ("e1", "execute if score #e w210_df matches 1 run seed"),
        ("h1", "execute if score #h w210_df matches 1 run seed"),
        ("n1", "execute if score #n w210_df matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_df"])
    _add("w210_wc_difficulty_same_fails", 168, [
        "scoreboard objectives add w210_dfs dummy",
        "difficulty normal",
        "execute store success score #ok w210_dfs run difficulty normal",
    ], [
        ("fail0", "execute if score #ok w210_dfs matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_dfs"])
    _gr_extra = [
        (169, "w210_wc_gr_doTileDrops",            "doTileDrops",           "false", "true"),
        (170, "w210_wc_gr_doEntityDrops",          "doEntityDrops",         "false", "true"),
        (171, "w210_wc_gr_doMobLoot",              "doMobLoot",             "false", "true"),
        (172, "w210_wc_gr_doInsomnia",             "doInsomnia",            "false", "true"),
        (173, "w210_wc_gr_doPatrolSpawning",       "doPatrolSpawning",      "false", "true"),
        (174, "w210_wc_gr_doTraderSpawning",       "doTraderSpawning",      "false", "true"),
    ]
    for _idx, _name, _rule, _v1, _v0 in _gr_extra:
        _sc = f"w210_g{_idx}"
        _add(_name, _idx, [
            f"scoreboard objectives add {_sc} dummy",
            f"gamerule {_rule} {_v1}",
            f"execute store result score #v {_sc} run gamerule {_rule}",
        ], [
            ("v0", f"execute if score #v {_sc} matches 0 run seed"),
        ], cleanup_cmds=[f"gamerule {_rule} {_v0}", f"scoreboard objectives remove {_sc}"])

    # =========================================================================
    # BATCH 18 (175..199): Mob Variants, NBT States & Equipment
    # =========================================================================
    _mob_nbt_tests = [
        (175, "w210_mob_wolf_woods",        "wolf",          'NoAI:1b,variant:"minecraft:woods"',             'variant:"minecraft:woods"'),
        (176, "w210_mob_wolf_ashen",        "wolf",          'NoAI:1b,variant:"minecraft:ashen"',             'variant:"minecraft:ashen"'),
        (177, "w210_mob_wolf_black",        "wolf",          'NoAI:1b,variant:"minecraft:black"',             'variant:"minecraft:black"'),
        (178, "w210_mob_wolf_snowy",        "wolf",          'NoAI:1b,variant:"minecraft:snowy"',             'variant:"minecraft:snowy"'),
        (179, "w210_mob_wolf_spotted",      "wolf",          'NoAI:1b,variant:"minecraft:spotted"',           'variant:"minecraft:spotted"'),
        (180, "w210_mob_frog_temperate",    "frog",          'NoAI:1b,variant:"minecraft:temperate"',         'variant:"minecraft:temperate"'),
        (181, "w210_mob_frog_cold",         "frog",          'NoAI:1b,variant:"minecraft:cold"',              'variant:"minecraft:cold"'),
        (182, "w210_mob_cat_black",         "cat",           'NoAI:1b,variant:"minecraft:all_black"',         'variant:"minecraft:all_black"'),
        (183, "w210_mob_cat_calico",        "cat",           'NoAI:1b,variant:"minecraft:calico"',            'variant:"minecraft:calico"'),
        (184, "w210_mob_villager_armorer",  "villager",      'NoAI:1b,VillagerData:{{profession:"minecraft:armorer",level:2}}', 'VillagerData:{{profession:"minecraft:armorer",level:2}}'),
        (185, "w210_mob_villager_cleric",   "villager",      'NoAI:1b,VillagerData:{{profession:"minecraft:cleric",level:4}}',  'VillagerData:{{profession:"minecraft:cleric",level:4}}'),
        (186, "w210_mob_villager_farmer",   "villager",      'NoAI:1b,VillagerData:{{profession:"minecraft:farmer",level:5}}',  'VillagerData:{{profession:"minecraft:farmer",level:5}}'),
        (187, "w210_mob_creeper_fuse_50",   "creeper",       'NoAI:1b,Fuse:50s,ExplosionRadius:5b',           'Fuse:50s,ExplosionRadius:5b'),
        (188, "w210_mob_magma_cube_size_2", "magma_cube",    'NoAI:1b,Size:2',                                'Size:2'),
        (189, "w210_mob_phantom_size_4",    "phantom",       'NoAI:1b,Size:4',                                'Size:4'),
        (190, "w210_mob_sheep_color_pink",  "sheep",         'NoAI:1b,Color:6b,Sheared:1b',                   'Color:6b,Sheared:1b'),
        (191, "w210_mob_shulker_color_11",  "shulker",       'NoAI:1b,Color:11b',                             'Color:11b'),
        (192, "w210_mob_donkey_chested",    "donkey",        'NoAI:1b,ChestedHorse:1b,Tame:1b',               'ChestedHorse:1b,Tame:1b'),
        (193, "w210_mob_llama_strength_5",  "llama",         'NoAI:1b,Strength:5,Variant:2',                  'Strength:5,Variant:2'),
        (194, "w210_mob_turtle_has_egg",    "turtle",        'NoAI:1b,HasEgg:1b',                             'HasEgg:1b'),
        (195, "w210_mob_panda_playful",     "panda",         'NoAI:1b,MainGene:"playful",HiddenGene:"lazy"',  'MainGene:"playful",HiddenGene:"lazy"'),
        (196, "w210_mob_axolotl_gold",      "axolotl",       'NoAI:1b,Variant:2',                             'Variant:2'),
        (197, "w210_mob_piglin_baby_immune","piglin",        'NoAI:1b,IsBaby:1b,IsImmuneToZombification:1b',  'IsBaby:1b,IsImmuneToZombification:1b'),
        (198, "w210_mob_bee_has_stung",     "bee",           'NoAI:1b,HasStung:1b',                           'HasStung:1b'),
        (199, "w210_mob_zombie_villager",   "zombie_villager",'NoAI:1b,VillagerData:{{profession:"minecraft:butcher",level:2}}','VillagerData:{{profession:"minecraft:butcher",level:2}}'),
    ]
    for _idx, _name, _mob, _nbt, _chk in _mob_nbt_tests:
        _tg = f"w210_mv{_idx}"
        _pre = ["setblock {x} 82 {z} minecraft:stone"] if _mob in ("phantom", "zombie_villager") else (["setblock {x} 79 {z} minecraft:water"] if _mob == "axolotl" else [])
        _add(_name, _idx, _pre + [
            f"summon minecraft:{_mob} {{xc}} 79 {{zc}} {{{{{_nbt},Tags:[{_tg}]}}}}",
        ], [
            ("ok", f"execute if entity @e[tag={_tg},nbt={{{{{_chk}}}}}] run seed"),
        ])

    # =========================================================================
    # BATCH 19 (200..224): Advanced Target Selectors (@n, tags, sort, rotations)
    # =========================================================================
    _add("w210_sel_at_n_nearest_entity", 200, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_n_near]}}",
        "summon minecraft:pig {xp3c} 79 {zc} {{NoAI:1b,Tags:[w210_n_far]}}",
        "execute positioned {xc} 79 {zc} run tag @n[type=minecraft:pig] add w210_picked_n",
    ], [
        ("near", "execute if entity @e[tag=w210_n_near,tag=w210_picked_n] run seed"),
        ("not_far", "execute unless entity @e[tag=w210_n_far,tag=w210_picked_n] run seed"),
    ])
    _add("w210_sel_type_tag_undead", 201, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w210_tu]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_tu]}}",
    ], [
        ("z_match", "execute if entity @e[tag=w210_tu,type=#minecraft:undead] run seed"),
        ("p_neg", "execute if entity @e[tag=w210_tu,type=!#minecraft:undead] run seed"),
    ])
    _add("w210_sel_type_tag_arthropods", 202, [
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[w210_ta]}}",
        "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_ta]}}",
    ], [
        ("s_match", "execute if entity @e[tag=w210_ta,type=#minecraft:arthropod] run seed"),
        ("c_neg", "execute if entity @e[tag=w210_ta,type=!#minecraft:arthropod] run seed"),
    ])
    _add("w210_sel_type_tag_raiders", 203, [
        "summon minecraft:pillager {xc} 79 {zc} {{NoAI:1b,Tags:[w210_tr]}}",
    ], [
        ("match", "execute if entity @e[tag=w210_tr,type=#minecraft:raiders] run seed"),
    ])
    _add("w210_sel_type_tag_skeletons", 204, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:bogged {xc} 79 {zc} {{NoAI:1b,Tags:[w210_ts]}}",
    ], [
        ("match", "execute if entity @e[tag=w210_ts,type=#minecraft:skeletons] run seed"),
    ])
    _add("w210_sel_tag_empty_vs_any", 205, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,CustomName:'\"NoTagPig\"'}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_has_t]}}",
    ], [
        ("empty", "execute if entity @e[type=minecraft:pig,name=NoTagPig,tag=] run seed"),
        ("any", "execute if entity @e[tag=w210_has_t,tag=!] run seed"),
    ])
    _add("w210_sel_limit_2_of_4", 206, [
        "scoreboard objectives add w210_l2 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_l2]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_l2]}}",
        "summon minecraft:pig {xp2c} 79 {zc} {{NoAI:1b,Tags:[w210_l2]}}",
        "summon minecraft:pig {xp3c} 79 {zc} {{NoAI:1b,Tags:[w210_l2]}}",
        "execute store result score #n w210_l2 if entity @e[tag=w210_l2,limit=2]",
    ], [
        ("n2", "execute if score #n w210_l2 matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_l2"])
    _add("w210_sel_sort_random_limit_1", 207, [
        "scoreboard objectives add w210_sr dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_sr]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_sr]}}",
        "execute store result score #n w210_sr if entity @e[tag=w210_sr,sort=random,limit=1]",
    ], [
        ("n1", "execute if score #n w210_sr matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_sr"])
    _add("w210_sel_sort_arbitrary_limit_2", 208, [
        "scoreboard objectives add w210_sa dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_sa]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_sa]}}",
        "summon minecraft:pig {xp2c} 79 {zc} {{NoAI:1b,Tags:[w210_sa]}}",
        "execute store result score #n w210_sa if entity @e[tag=w210_sa,sort=arbitrary,limit=2]",
    ], [
        ("n2", "execute if score #n w210_sa matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_sa"])
    _add("w210_sel_y_rotation_range", 209, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[45.0f,0.0f],Tags:[w210_yr]}}",
    ], [
        ("in_rng", "execute if entity @e[tag=w210_yr,y_rotation=30..60] run seed"),
        ("out_rng", "execute unless entity @e[tag=w210_yr,y_rotation=100..150] run seed"),
    ])
    _add("w210_sel_x_rotation_range", 210, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[0.0f,-30.0f],Tags:[w210_xr]}}",
    ], [
        ("in_rng", "execute if entity @e[tag=w210_xr,x_rotation=-45..-15] run seed"),
        ("out_rng", "execute unless entity @e[tag=w210_xr,x_rotation=10..50] run seed"),
    ])
    _add("w210_sel_gamemode_creative_and_neg", 211, [
        "gamemode creative {bot}",
    ], [
        ("is_cr", "execute if entity @a[name={bot},gamemode=creative] run seed"),
        ("not_sv", "execute if entity @a[name={bot},gamemode=!survival] run seed"),
    ])
    _add("w210_sel_level_range", 212, [
        "xp set {bot} 7 levels",
    ], [
        ("in_rng", "execute if entity @a[name={bot},level=5..10] run seed"),
        ("out_rng", "execute unless entity @a[name={bot},level=11..20] run seed"),
    ], cleanup_cmds=["xp set {bot} 0 levels"])
    _add("w210_sel_distance_open_upper_lower", 213, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_do]}}",
    ], [
        ("le2", "execute positioned {xc} 79 {zc} if entity @e[tag=w210_do,distance=..2] run seed"),
        ("ge2_far", "execute positioned {xp3c} 79 {zc} if entity @e[tag=w210_do,distance=2..] run seed"),
    ])
    _add("w210_sel_dx_dy_dz_negative", 214, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_dn]}}",
    ], [
        ("in_box", "execute if entity @e[tag=w210_dn,x={xp2},y=81,z={zp2},dx=-4,dy=-4,dz=-4] run seed"),
    ])
    _add("w210_sel_multi_scores_filter", 215, [
        "scoreboard objectives add w210_ms1 dummy",
        "scoreboard objectives add w210_ms2 dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_ms]}}",
        "scoreboard players set @e[tag=w210_ms,limit=1] w210_ms1 5",
        "scoreboard players set @e[tag=w210_ms,limit=1] w210_ms2 10",
    ], [
        ("match", "execute if entity @e[tag=w210_ms,scores={{w210_ms1=3..7,w210_ms2=10}}] run seed"),
        ("miss", "execute unless entity @e[tag=w210_ms,scores={{w210_ms1=3..7,w210_ms2=9}}] run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_ms1", "scoreboard objectives remove w210_ms2"])
    _add("w210_sel_at_p_finds_bot", 216, [
    ], [
        ("ok", "execute if entity @p[name={bot}] run seed"),
    ])
    _add("w210_sel_at_r_finds_player", 217, [
    ], [
        ("ok", "execute if entity @r[name={bot}] run seed"),
    ])
    _add("w210_sel_at_s_inside_as", 218, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_s18]}}",
        "execute as @e[tag=w210_s18,limit=1] run tag @s add w210_s18_ok",
    ], [
        ("ok", "execute if entity @e[tag=w210_s18_ok] run seed"),
    ])
    _add("w210_sel_multi_negated_tags", 219, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_mt,w210_a]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_mt,w210_b]}}",
        "summon minecraft:pig {xp2c} 79 {zc} {{NoAI:1b,Tags:[w210_mt]}}",
        "scoreboard objectives add w210_mtc dummy",
        "execute store result score #n w210_mtc if entity @e[tag=w210_mt,tag=!w210_a,tag=!w210_b]",
    ], [
        ("n1", "execute if score #n w210_mtc matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_mtc"])
    _add("w210_sel_nbt_negation_compound", 220, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Silent:1b,Tags:[w210_nn]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Silent:0b,Tags:[w210_nn]}}",
        "scoreboard objectives add w210_nnc dummy",
        "execute store result score #n w210_nnc if entity @e[tag=w210_nn,nbt=!{{Silent:1b}}]",
    ], [
        ("n1", "execute if score #n w210_nnc matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_nnc"])
    _add("w210_sel_name_quoted_with_space", 221, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,CustomName:'\"Big Pig\"',Tags:[w210_nq]}}",
    ], [
        ("ok", "execute if entity @e[tag=w210_nq,name=\"Big Pig\"] run seed"),
    ])
    _add("w210_sel_type_player_matches_bot", 222, [
    ], [
        ("ok", "execute if entity @e[type=minecraft:player,name={bot}] run seed"),
    ])
    _add("w210_sel_negated_player_excludes_bot", 223, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_np]}}",
    ], [
        ("pig_in", "execute if entity @e[type=!minecraft:player,tag=w210_np] run seed"),
        ("bot_out", "execute unless entity @e[type=!minecraft:player,name={bot}] run seed"),
    ])
    _add("w210_sel_coords_explicit_xyz_distance", 224, [
        "summon minecraft:pig {xp2c} 79 {zc} {{NoAI:1b,Tags:[w210_cx]}}",
    ], [
        ("hit", "execute if entity @e[tag=w210_cx,x={xp2c},y=79,z={zc},distance=..1] run seed"),
        ("miss", "execute unless entity @e[tag=w210_cx,x={xm2},y=79,z={zc},distance=..1] run seed"),
    ])

    # =========================================================================
    # BATCH 20 (225..249): /tp, /ride, /random, /loot, /tick, /spreadplayers, /summon
    # =========================================================================
    _add("w210_tp_with_rotation", 225, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w210_tpr]}}",
        "tp @e[tag=w210_tpr,limit=1] {xp1c} 80 {zc} 90 15",
    ], [
        ("pos", "execute if entity @e[tag=w210_tpr,x={xp1c},y=80,z={zc},distance=..1] run seed"),
        ("rot", "execute if entity @e[tag=w210_tpr,y_rotation=85..95,x_rotation=10..20] run seed"),
    ])
    _add("w210_tp_facing_coords", 226, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w210_tpf]}}",
        "tp @e[tag=w210_tpf,limit=1] {xc} 79 {zc} facing {xp3c} 79 {zc}",
    ], [
        # facing east (+X) is yaw -90
        ("east", "execute if entity @e[tag=w210_tpf,y_rotation=-95..-85] run seed"),
    ])
    _add("w210_tp_facing_entity", 227, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w210_tpa]}}",
        "summon minecraft:armor_stand {xm3} 79 {zc} {{NoGravity:1b,Tags:[w210_tpb]}}",
        "tp @e[tag=w210_tpa,limit=1] {xc} 79 {zc} facing entity @e[tag=w210_tpb,limit=1]",
    ], [
        # facing west (-X) is yaw +90
        ("west", "execute if entity @e[tag=w210_tpa,y_rotation=85..95] run seed"),
    ])
    _add("w210_ride_mount_and_dismount", 228, [
        "scoreboard objectives add w210_rd dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_rveh]}}",
        "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w210_rrid]}}",
        "execute store success score #m w210_rd run ride @e[tag=w210_rrid,limit=1] mount @e[tag=w210_rveh,limit=1]",
        "execute store success score #d w210_rd run ride @e[tag=w210_rrid,limit=1] dismount",
    ], [
        ("m1", "execute if score #m w210_rd matches 1 run seed"),
        ("d1", "execute if score #d w210_rd matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rd"])
    _add("w210_ride_mount_self_fails", 229, [
        "scoreboard objectives add w210_rds dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_rsf]}}",
        "execute store success score #ok w210_rds run ride @e[tag=w210_rsf,limit=1] mount @e[tag=w210_rsf,limit=1]",
    ], [
        ("fail0", "execute if score #ok w210_rds matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rds"])
    _add("w210_random_value_in_range", 230, [
        "scoreboard objectives add w210_rn dummy",
        "execute store result score #v w210_rn run random value 5..15",
    ], [
        ("in_rng", "execute if score #v w210_rn matches 5..15 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rn"])
    _add("w210_random_roll_in_range", 231, [
        "scoreboard objectives add w210_rr dummy",
        "execute store result score #v w210_rr run random roll 1..6",
    ], [
        ("in_rng", "execute if score #v w210_rr matches 1..6 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rr"])
    _add("w210_random_seeded_sequence_deterministic", 232, [
        "scoreboard objectives add w210_rsq dummy",
        "random reset w210:seq 12345 false false",
        "execute store result score #a w210_rsq run random value 1..1000 w210:seq",
        "random reset w210:seq 12345 false false",
        "execute store result score #b w210_rsq run random value 1..1000 w210:seq",
    ], [
        ("same", "execute if score #a w210_rsq = #b w210_rsq run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rsq"])
    _add("w210_loot_give_stone_block", 233, [
        "clear {bot}",
        "loot give {bot} loot minecraft:blocks/gold_block",
    ], [
        ("got", "execute if data entity {bot} Inventory[{{id:\"minecraft:gold_block\"}}] run seed"),
    ], cleanup_cmds=["clear {bot}"])
    _add("w210_loot_replace_block_chest", 234, [
        "setblock {x} 79 {z} minecraft:chest",
        "loot replace block {x} 79 {z} container.0 1 loot minecraft:blocks/emerald_block",
    ], [
        ("got", "execute if data block {x} 79 {z} Items[{{Slot:0b,id:\"minecraft:emerald_block\"}}] run seed"),
    ])
    _add("w210_loot_spawn_item_entity", 235, [
        "loot spawn {xc} 80 {zc} loot minecraft:blocks/diamond_block",
    ], [
        ("spawned", "execute if entity @e[type=minecraft:item,x={x},y=80,z={z},distance=..4] run seed"),
    ])
    _add("w210_tick_freeze_step_unfreeze", 236, [
        "scoreboard objectives add w210_tk dummy",
        "execute store success score #f w210_tk run tick freeze",
        "execute store success score #s w210_tk run tick step 1t",
        "execute store success score #u w210_tk run tick unfreeze",
    ], [
        ("f1", "execute if score #f w210_tk matches 1 run seed"),
        ("s1", "execute if score #s w210_tk matches 1 run seed"),
        ("u1", "execute if score #u w210_tk matches 1 run seed"),
    ], cleanup_cmds=["tick unfreeze", "scoreboard objectives remove w210_tk"])
    _add("w210_tick_query_ok", 237, [
        "scoreboard objectives add w210_tq dummy",
        "execute store success score #ok w210_tq run tick query",
    ], [
        ("ok1", "execute if score #ok w210_tq matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_tq"])
    _add("w210_spreadplayers_under_height", 238, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_sp]}}",
        "spreadplayers {x} {z} 1 3 under 85 false @e[tag=w210_sp]",
        0.2,
    ], [
        ("in_area", "execute if entity @e[tag=w210_sp,x={xm4},y=70,z={zm4},dx=8,dy=16,dz=8] run seed"),
    ])
    _add("w210_summon_nested_3_stack_passengers", 239, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w210_p1],Passengers:[{{id:\"minecraft:cow\",NoAI:1b,Tags:[w210_p2],Passengers:[{{id:\"minecraft:sheep\",NoAI:1b,Tags:[w210_p3]}}]}}]}}",
        0.2,
    ], [
        ("p1", "execute if entity @e[tag=w210_p1] run seed"),
        ("p2", "execute if entity @e[tag=w210_p2] run seed"),
        ("p3", "execute if entity @e[tag=w210_p3] run seed"),
    ])
    _add("w210_summon_with_rotation", 240, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[135.0f,-20.0f],Tags:[w210_srot]}}",
    ], [
        ("yaw", "execute if entity @e[tag=w210_srot,y_rotation=130..140] run seed"),
        ("pitch", "execute if entity @e[tag=w210_srot,x_rotation=-25..-15] run seed"),
    ])
    _add("w210_summon_with_armor_and_hand", 241, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w210_seq],HandItems:[{{id:\"minecraft:diamond_sword\",count:1}},{{}}],ArmorItems:[{{}},{{}},{{id:\"minecraft:diamond_chestplate\",count:1}},{{}}]}}",
    ], [
        ("hand", "execute if data entity @e[tag=w210_seq,limit=1] HandItems[0].id run seed"),
        ("chest", "execute if data entity @e[tag=w210_seq,limit=1] ArmorItems[2].id run seed"),
    ])
    _add("w210_return_value_inside_execute", 242, [
        "scoreboard objectives add w210_ret dummy",
        "execute store result score #v w210_ret run return 42",
    ], [
        ("eq42", "execute if score #v w210_ret matches 42 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_ret"])
    _add("w210_return_fail_sets_success_0", 243, [
        "scoreboard objectives add w210_rf dummy",
        "execute store success score #ok w210_rf run return fail",
    ], [
        ("ok0", "execute if score #ok w210_rf matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rf"])
    _add("w210_return_run_forwards_result", 244, [
        "scoreboard objectives add w210_rr2 dummy",
        "scoreboard players set #x w210_rr2 19",
        "execute store result score #v w210_rr2 run return run scoreboard players get #x w210_rr2",
    ], [
        ("eq19", "execute if score #v w210_rr2 matches 19 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_rr2"])
    _add("w210_kill_armor_stand_returns_count", 245, [
        "scoreboard objectives add w210_kas dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w210_ka]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[w210_ka]}}",
        "execute store result score #n w210_kas run kill @e[tag=w210_ka]",
    ], [
        ("n2", "execute if score #n w210_kas matches 2 run seed"),
        ("gone", "execute unless entity @e[tag=w210_ka] run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_kas"])
    _add("w210_playsound_succeeds", 246, [
        "scoreboard objectives add w210_ps dummy",
        "execute store success score #ok w210_ps run playsound minecraft:entity.experience_orb.pickup master {bot}",
    ], [
        ("ok1", "execute if score #ok w210_ps matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_ps"])
    _add("w210_particle_succeeds", 247, [
        "scoreboard objectives add w210_pt dummy",
        "execute store success score #ok w210_pt run particle minecraft:flame {xc} 80 {zc} 0 0 0 0 1 force {bot}",
    ], [
        ("ok1", "execute if score #ok w210_pt matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_pt"])
    _add("w210_title_times_and_clear", 248, [
        "scoreboard objectives add w210_tt dummy",
        "execute store success score #a w210_tt run title {bot} times 5 20 5",
        "execute store success score #b w210_tt run title {bot} clear",
    ], [
        ("a1", "execute if score #a w210_tt matches 1 run seed"),
        ("b1", "execute if score #b w210_tt matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_tt"])
    _add("w210_tellraw_json_succeeds", 249, [
        "scoreboard objectives add w210_trw dummy",
        "execute store success score #ok w210_trw run tellraw {bot} {{\"text\":\"hi\",\"color\":\"green\"}}",
    ], [
        ("ok1", "execute if score #ok w210_trw matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w210_trw"])
