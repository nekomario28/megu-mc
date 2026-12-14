"""Waves 148-178 (+250 rare Vanilla 1.21.1 edge-case scenarios, 1150 -> 1400).

Organized into 10 deep world/physics/redstone/mob/command subsystems (25 each, x=20860..25840):
  Batch 11 (0..24):   Deep Redstone Power, Repeaters, Comparators & Torches
  Batch 12 (25..49):  Deep Pistons, Sticky Pistons, Slime/Honey & Movability
  Batch 13 (50..74):  Deep Copper Bulbs, Crafters, Doors, Rails, Dispensers & Lamps
  Batch 14 (75..99):  Deep Fluids (Water, Lava, Waterlogging, Bubble Columns & Mixing)
  Batch 15 (100..124): Deep Falling Blocks, Support Loss & Block Placement Rules
  Batch 16 (125..149): Deep Containers, Hoppers, Furnaces, Brewing & Block Entities
  Batch 17 (150..174): Deep /fill, /clone, /setblock, /fillbiome & Block States
  Batch 18 (175..199): Deep Gamerules, Worldborder, Time, Weather, Difficulty & Forceload
  Batch 19 (200..224): Deep Mob AI, Conversions, Sunlight Burning & Mob NBT Variants
  Batch 20 (225..249): Deep Selectors, Coordinates, Enchant Conflicts, TP, Kill & Tick
"""

import time


def build_scenarios_148_178(play_fn, edge_run_for_key_fn):
    """Build and return the 250 (name, func, expected_dict) scenario tuples."""
    scenarios = []

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(),
             difficulty="normal",
             settle_after=0.25,
             arena_floor=True,
             tp_pos=None):
        x = 20860 + 20 * idx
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
    # BATCH 11 (0..24): Deep Redstone Power, Repeaters, Comparators & Torches
    # =========================================================================
    _add("w148_rs_wire_decay_4_steps", 0, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
    ], [
        ("p15", "execute if block {xm1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
        ("p14", "execute if block {x} 79 {z} minecraft:redstone_wire[power=14] run seed"),
        ("p13", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=13] run seed"),
        ("p12", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=12] run seed"),
    ])
    _add("w148_rs_repeater_boosts_to_15", 1, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "setblock {xm2} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("rep_on", "execute if block {x} 79 {z} minecraft:repeater[powered=true] run seed"),
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w148_rs_repeater_locked_holds_on", 2, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {x} 79 {zm1} minecraft:repeater[facing=north]",
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
    ], [
        ("locked_on", "execute if block {x} 79 {z} minecraft:repeater[locked=true,powered=true] run seed"),
    ], settle_after=0.35)
    _add("w148_rs_torch_inverter_off", 3, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wall_torch[facing=east]",
        0.35,
    ], [
        ("unlit", "execute if block {xp1} 79 {z} minecraft:redstone_wall_torch[lit=false] run seed"),
    ])
    _add("w148_rs_torch_inverter_relights", 4, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wall_torch[facing=east]",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
    ], [
        ("lit", "execute if block {xp1} 79 {z} minecraft:redstone_wall_torch[lit=true] run seed"),
    ], settle_after=0.35)
    _add("w148_rs_comp_compare_side_greater_zero", 5, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        # rear=15 (Wait: xm1 is power 15, side=15 -> 15 >= 15 passes! Let's make rear=14!)
        ("passes_eq", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w148_rs_comp_compare_side_gt_rear_blocks", 6, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "setblock {xm2} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("blocked0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed"),
    ])
    _add("w148_rs_comp_subtract_15_minus_14", 7, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {x} 79 {zm3} minecraft:redstone_block",
        "setblock {x} 79 {zm2} minecraft:redstone_wire",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        # rear=15, side=14 -> output=1
        ("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed"),
    ])
    _add("w148_rs_comp_cauldron_water_levels", 8, [
        "setblock {xm1} 79 {z} minecraft:water_cauldron[level=3]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed"),
    ])
    _add("w148_rs_comp_cauldron_lava_1", 9, [
        "setblock {xm1} 79 {z} minecraft:lava_cauldron",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed"),
    ])
    _add("w148_rs_comp_composter_level_6", 10, [
        "setblock {xm1} 79 {z} minecraft:composter[level=6]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p6", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=6] run seed"),
    ])
    _add("w148_rs_comp_cake_bites_2", 11, [
        "setblock {xm1} 79 {z} minecraft:cake[bites=2]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        # (7 - 2) * 2 = 10
        ("p10", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=10] run seed"),
    ])
    _add("w148_rs_comp_beehive_honey_5", 12, [
        "setblock {xm1} 79 {z} minecraft:beehive[honey_level=5]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p5", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=5] run seed"),
    ])
    _add("w148_rs_comp_end_portal_frame_eye", 13, [
        "setblock {xm1} 79 {z} minecraft:end_portal_frame[eye=true]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w148_rs_comp_respawn_anchor_charges_3", 14, [
        "setblock {xm1} 79 {z} minecraft:respawn_anchor[charges=3]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        # 3 -> 11
        ("p11", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=11] run seed"),
    ])
    _add("w148_rs_comp_chest_empty_vs_1_item", 15, [
        "setblock {xm1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "item replace block {xm1} 79 {z} container.0 with minecraft:stone 1",
    ], [
        ("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed"),
    ])
    _add("w148_rs_comp_chest_full_stack_unstackable", 16, [
        "setblock {xm1} 79 {z} minecraft:barrel",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "item replace block {xm1} 79 {z} container.0 with minecraft:diamond_sword 1",
        "item replace block {xm1} 79 {z} container.1 with minecraft:diamond_sword 1",
    ], [
        # 2/27 * 14 + 1 = floor(1.037) + 1 = 2
        ("p2", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=2] run seed"),
    ])
    _add("w148_rs_comp_hopper_full_5_slots", 17, [
        "setblock {x} 79 {z} minecraft:hopper[facing=north]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        "item replace block {x} 79 {z} container.0 with minecraft:stone 64",
        "item replace block {x} 79 {z} container.1 with minecraft:stone 64",
        "item replace block {x} 79 {z} container.2 with minecraft:stone 64",
        "item replace block {x} 79 {z} container.3 with minecraft:stone 64",
        "item replace block {x} 79 {z} container.4 with minecraft:stone 64",
        "setblock {xp1} 80 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:air",
        0.35,
    ], [
        ("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w148_rs_comp_chiseled_bookshelf_slot_3", 18, [
        "setblock {xm1} 79 {z} minecraft:chiseled_bookshelf[slot_2_occupied=true]",
        "data merge block {xm1} 79 {z} {{last_interacted_slot:2}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed"),
    ])
    _add("w148_rs_comp_crafter_disabled_4_slots", 19, [
        "setblock {xm1} 79 {z} minecraft:crafter",
        "data merge block {xm1} 79 {z} {{disabled_slots:[I;0,1,2,3]}}",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p4", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=4] run seed"),
    ])
    _add("w148_rs_lamp_on_and_off", 20, [
        "setblock {x} 79 {z} minecraft:redstone_lamp",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=true] run seed"),
    ])
    _add("w148_rs_lamp_turns_off_after_delay", 21, [
        "setblock {x} 79 {z} minecraft:redstone_lamp",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [
        ("unlit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=false] run seed"),
    ], settle_after=0.15)
    _add("w148_rs_observer_detects_block_place", 22, [
        "setblock {x} 79 {z} minecraft:observer[facing=west]",
        "setblock {xp1} 79 {z} minecraft:copper_bulb",
        0.2,
        "setblock {xm1} 79 {z} minecraft:stone",
        0.3,
    ], [
        ("toggled", "execute if block {xp1} 79 {z} minecraft:copper_bulb[lit=true] run seed"),
    ], settle_after=0.15)
    _add("w148_rs_lever_powers_wire_15", 23, [
        "setblock {xm1} 79 {z} minecraft:lever[face=floor,powered=true]",
        "setblock {x} 79 {z} minecraft:redstone_wire",
    ], [
        ("p15", "execute if block {x} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w148_rs_comp_reads_through_solid_block", 24, [
        "setblock {xm2} 79 {z} minecraft:composter[level=4]",
        "setblock {xm1} 79 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p4", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=4] run seed"),
    ])

    # =========================================================================
    # BATCH 12 (25..49): Deep Pistons, Sticky Pistons, Slime/Honey & Movability
    # =========================================================================
    _add("w148_piston_push_single_block", 25, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.5,
    ], [
        ("pushed", "execute if block {xp2} 79 {z} minecraft:gold_block run seed"),
        ("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] run seed"),
    ])
    _add("w148_piston_push_up", 26, [
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "setblock {x} 80 {z} minecraft:iron_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("up", "execute if block {x} 81 {z} minecraft:iron_block run seed"),
    ])
    _add("w148_piston_push_down", 27, [
        "setblock {x} 83 {z} minecraft:piston[facing=down]",
        "setblock {x} 82 {z} minecraft:emerald_block",
        "setblock {xm1} 83 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("down", "execute if block {x} 81 {z} minecraft:emerald_block run seed"),
    ])
    _add("w148_piston_push_north", 28, [
        "setblock {x} 79 {z} minecraft:piston[facing=north]",
        "setblock {x} 79 {zm1} minecraft:diamond_block",
        "setblock {x} 79 {zp1} minecraft:redstone_block",
        0.3,
    ], [
        ("north", "execute if block {x} 79 {zm2} minecraft:diamond_block run seed"),
    ])
    _add("w148_piston_push_south", 29, [
        "setblock {x} 79 {z} minecraft:piston[facing=south]",
        "setblock {x} 79 {zp1} minecraft:lapis_block",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        0.3,
    ], [
        ("south", "execute if block {x} 79 {zp2} minecraft:lapis_block run seed"),
    ])
    _add("w148_piston_push_west", 30, [
        "setblock {x} 79 {z} minecraft:piston[facing=west]",
        "setblock {xm1} 79 {z} minecraft:copper_block",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("west", "execute if block {xm2} 79 {z} minecraft:copper_block run seed"),
    ])
    _add("w148_piston_blocked_by_obsidian", 31, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
        ("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
    ])
    _add("w148_piston_blocked_by_bedrock", 32, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:bedrock",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:bedrock run seed"),
    ])
    _add("w148_piston_blocked_by_crying_obsidian", 33, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:crying_obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:crying_obsidian run seed"),
    ])
    _add("w148_piston_blocked_by_reinforced_deepslate", 34, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:reinforced_deepslate",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:reinforced_deepslate run seed"),
    ])
    _add("w148_piston_blocked_by_chest", 35, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:chest run seed"),
    ])
    _add("w148_piston_blocked_by_furnace", 36, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:furnace",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:furnace run seed"),
    ])
    _add("w148_piston_blocked_by_anvil", 37, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:anvil",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:anvil run seed"),
    ])
    _add("w148_piston_blocked_by_enchanting_table", 38, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:enchanting_table",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:enchanting_table run seed"),
    ])
    _add("w148_piston_blocked_by_respawn_anchor", 39, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:respawn_anchor",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("unmoved", "execute if block {xp1} 79 {z} minecraft:respawn_anchor run seed"),
    ])
    _add("w148_sticky_piston_pulls_block", 40, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [
        ("pulled", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("air2", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_sticky_piston_does_not_pull_glazed_terracotta", 41, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:white_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [
        ("stayed", "execute if block {xp2} 79 {z} minecraft:white_glazed_terracotta run seed"),
        ("gap_air", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_piston_slime_pushes_adjacent", 42, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("gold_moved", "execute if block {xp2} 80 {z} minecraft:gold_block run seed"),
    ])
    _add("w148_piston_honey_pushes_adjacent", 43, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:honey_block",
        "setblock {xp1} 80 {z} minecraft:iron_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("honey_moved", "execute if block {xp2} 79 {z} minecraft:honey_block run seed"),
        ("iron_moved", "execute if block {xp2} 80 {z} minecraft:iron_block run seed"),
    ])
    _add("w148_piston_slime_ignores_honey", 44, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:honey_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("honey_stayed", "execute if block {xp1} 80 {z} minecraft:honey_block run seed"),
    ])
    _add("w148_piston_breaks_torch", 45, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
    ])
    _add("w148_piston_breaks_pumpkin", 46, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:melon",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("broken", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
        ("not_pushed", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])
    _add("w148_piston_breaks_cobweb", 47, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:cobweb",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("broken", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
        ("not_pushed", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])
    _add("w148_piston_push_limit_12_succeeds", 48, [
        "fill {xm4} 81 {z} {xp4} 81 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "fill {x} 80 {z} {x} 91 {z} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("pushed12", "execute if block {x} 92 {z} minecraft:stone run seed"),
    ], cleanup_cmds=["fill {x} 79 {z} {x} 93 {z} minecraft:air"])
    _add("w148_piston_push_limit_13_blocked", 49, [
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "fill {x} 80 {z} {x} 92 {z} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("blocked13", "execute if block {x} 93 {z} minecraft:air run seed"),
        ("not_ext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed"),
    ], cleanup_cmds=["fill {x} 79 {z} {x} 93 {z} minecraft:air"])

    # =========================================================================
    # BATCH 13 (50..74): Deep Copper Bulbs, Crafters, Doors, Rails & Dispensers
    # =========================================================================
    _add("w148_copper_bulb_toggle_on_off", 50, [
        "setblock {x} 79 {z} minecraft:copper_bulb",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
    ], [
        ("lit_stays", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=false] run seed"),
    ], settle_after=0.15)
    _add("w148_copper_bulb_second_pulse_turns_off", 51, [
        "setblock {x} 79 {z} minecraft:copper_bulb",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("off", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=false,powered=true] run seed"),
    ], settle_after=0.15)
    _add("w148_copper_bulb_comparator_15_when_lit", 52, [
        "setblock {xm1} 79 {z} minecraft:copper_bulb[lit=true]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
    ], [
        ("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed"),
    ])
    _add("w148_copper_bulb_waxed_oxidized_toggle", 53, [
        "setblock {x} 79 {z} minecraft:waxed_oxidized_copper_bulb",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:waxed_oxidized_copper_bulb[lit=true] run seed"),
    ], settle_after=0.15)
    _add("w148_iron_door_opens_on_redstone", 54, [
        "setblock {x} 79 {z} minecraft:iron_door[half=lower,facing=north]",
        "setblock {x} 80 {z} minecraft:iron_door[half=upper,facing=north]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:iron_door[open=true] run seed"),
    ])
    _add("w148_iron_trapdoor_opens_on_redstone", 55, [
        "setblock {x} 79 {z} minecraft:iron_trapdoor[facing=north]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:iron_trapdoor[open=true] run seed"),
    ])
    _add("w148_oak_trapdoor_opens_and_closes", 56, [
        "setblock {x} 79 {z} minecraft:oak_trapdoor[facing=north]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
    ], [
        ("closed", "execute if block {x} 79 {z} minecraft:oak_trapdoor[open=false] run seed"),
    ], settle_after=0.15)
    _add("w148_fence_gate_opens_on_redstone", 57, [
        "setblock {x} 79 {z} minecraft:oak_fence_gate[facing=north]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:oak_fence_gate[open=true] run seed"),
    ])
    _add("w148_powered_rail_propagates_5_blocks", 58, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "fill {xm2} 79 {z} {xp2} 79 {z} minecraft:powered_rail[shape=east_west]",
    ], [
        ("on", "execute if block {xp2} 79 {z} minecraft:powered_rail[powered=true] run seed"),
    ])
    _add("w148_activator_rail_powers", 59, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:activator_rail[shape=east_west]",
    ], [
        ("on", "execute if block {x} 79 {z} minecraft:activator_rail[powered=true] run seed"),
    ])
    _add("w148_dispenser_places_water_bucket", 60, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:water_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("water", "execute if block {xp1} 79 {z} minecraft:water[level=0] run seed"),
        ("empty_bucket", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed"),
    ])
    _add("w148_dispenser_picks_up_water_source", 61, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "item replace block {x} 79 {z} container.0 with minecraft:bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("air", "execute if block {xp1} 79 {z} minecraft:air run seed"),
        ("water_bucket", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:water_bucket\"}}] run seed"),
    ])
    _add("w148_dispenser_places_lava_bucket", 62, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:lava_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("lava", "execute if block {xp1} 79 {z} minecraft:lava[level=0] run seed"),
    ])
    _add("w148_dispenser_lights_fire_with_flint", 63, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:flint_and_steel 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("fire", "execute if block {xp1} 79 {z} minecraft:fire run seed"),
    ])
    _add("w148_dispenser_ignites_tnt", 64, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:tnt 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [
        ("tnt_ent", "execute if entity @e[type=minecraft:tnt,x={xp1},y=79,z={z},distance=..3] run seed"),
    ], settle_after=0.1)
    _add("w148_dispenser_shoots_arrow", 65, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "setblock {xp3} 79 {z} minecraft:stone",
        "item replace block {x} 79 {z} container.0 with minecraft:arrow 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [
        ("arrow_ent", "execute if entity @e[type=minecraft:arrow,x={xp1},y=79,z={z},distance=..5] run seed"),
    ])
    _add("w148_dropper_pushes_into_chest", 66, [
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("in_chest", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:emerald\"}}] run seed"),
    ])
    _add("w148_dropper_drops_item_into_air", 67, [
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [
        ("dropped", "execute if entity @e[type=minecraft:item,x={xp1},y=79,z={z},distance=..3] run seed"),
    ])
    _add("w148_crafter_crafts_oak_planks", 68, [
        "setblock {x} 79 {z} minecraft:crafter[orientation=east_up]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:oak_log 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [
        ("planks4", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:oak_planks\",count:4}}] run seed"),
    ])
    _add("w148_hopper_locked_by_redstone", 69, [
        "setblock {x} 80 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "item replace block {x} 80 {z} container.0 with minecraft:diamond 1",
        0.5,
    ], [
        ("still_in_chest", "execute if data block {x} 80 {z} Items[{{id:\"minecraft:diamond\"}}] run seed"),
        ("hopper_disabled", "execute if block {x} 79 {z} minecraft:hopper[enabled=false] run seed"),
    ], settle_after=0.15)
    _add("w148_note_block_powered_state", 70, [
        "setblock {x} 79 {z} minecraft:note_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
    ], [
        ("powered", "execute if block {x} 79 {z} minecraft:note_block[powered=true] run seed"),
    ])
    _add("w148_copper_door_opens_on_redstone", 71, [
        "setblock {x} 79 {z} minecraft:copper_door[half=lower,facing=north]",
        "setblock {x} 80 {z} minecraft:copper_door[half=upper,facing=north]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:copper_door[open=true] run seed"),
    ])
    _add("w148_copper_trapdoor_opens_on_redstone", 72, [
        "setblock {x} 79 {z} minecraft:copper_trapdoor[facing=north]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
    ], [
        ("open", "execute if block {x} 79 {z} minecraft:copper_trapdoor[open=true] run seed"),
    ])
    _add("w148_tnt_block_ignites_on_redstone", 73, [
        "setblock {x} 79 {z} minecraft:tnt",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [
        ("air_now", "execute if block {x} 79 {z} minecraft:air run seed"),
        ("tnt_ent", "execute if entity @e[type=minecraft:tnt,x={x},y=79,z={z},distance=..3] run seed"),
    ], settle_after=0.1)
    _add("w148_trapped_chest_comparator_empty", 74, [
        "setblock {xm1} 79 {z} minecraft:trapped_chest",
        "setblock {x} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "item replace block {xm1} 79 {z} container.0 with minecraft:gold_ingot 64",
    ], [
        ("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed"),
    ])

    # =========================================================================
    # BATCH 14 (75..99): Deep Fluids (Water, Lava, Waterlogging, Mixing)
    # =========================================================================
    _add("w148_fluid_water_spreads_horizontally", 75, [
        "setblock {x} 79 {z} minecraft:water[level=0]",
        0.5,
    ], [
        ("spread1", "execute if block {xp1} 79 {z} minecraft:water[level=1] run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_infinite_water_source", 76, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.9,
    ], [
        ("src0", "execute if block {x} 79 {z} minecraft:water[level=0] run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_water_hits_lava_source_obsidian", 77, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:lava[level=0]",
        "setblock {x} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.7,
    ], [
        ("obs", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_lava_falls_on_water_source_stone", 78, [
        "fill {xm1} 79 {zm1} {xp1} 80 {zp1} minecraft:stone",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {x} 80 {z} minecraft:lava[level=0]",
        2.2,
    ], [
        ("stone", "execute if block {x} 79 {z} minecraft:stone run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_lava_blue_ice_soul_soil_basalt", 79, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {x} 78 {z} minecraft:soul_soil",
        "setblock {xp1} 79 {z} minecraft:blue_ice",
        "setblock {x} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        2.0,
    ], [
        ("basalt", "execute if block {x} 79 {z} minecraft:basalt run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_sponge_absorbs_water", 80, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sponge",
        0.3,
    ], [
        ("wet", "execute if block {x} 79 {z} minecraft:wet_sponge run seed"),
        ("dry_adj", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_bubble_column_soul_sand", 81, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone",
        "setblock {x} 78 {z} minecraft:soul_sand",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water[level=0]",
        0.4,
    ], [
        ("up", "execute if block {x} 79 {z} minecraft:bubble_column[drag=false] run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_bubble_column_magma", 82, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone",
        "setblock {x} 78 {z} minecraft:magma_block",
        "fill {x} 79 {z} {x} 81 {z} minecraft:water[level=0]",
        0.4,
    ], [
        ("down", "execute if block {x} 79 {z} minecraft:bubble_column[drag=true] run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_concrete_powder_solidifies_red", 83, [
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:red_concrete_powder",
        0.35,
    ], [
        ("solid", "execute if block {x} 79 {z} minecraft:red_concrete run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_concrete_powder_falling_into_water", 84, [
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:stone",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {x} 83 {z} minecraft:blue_concrete_powder",
        0.7,
    ], [
        ("solid", "execute if block {x} 79 {z} minecraft:blue_concrete run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_waterlogged_stairs_state", 85, [
        "setblock {x} 79 {z} minecraft:oak_stairs[waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:oak_stairs[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_waterlogged_slab_state", 86, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=bottom,waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:stone_slab[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_waterlogged_chest_state", 87, [
        "setblock {x} 79 {z} minecraft:chest[waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:chest[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_waterlogged_fence_state", 88, [
        "setblock {x} 79 {z} minecraft:oak_fence[waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:oak_fence[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_waterlogged_lantern_state", 89, [
        "setblock {x} 79 {z} minecraft:lantern[waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:lantern[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_waterlogged_leaves_state", 90, [
        "setblock {x} 79 {z} minecraft:oak_leaves[persistent=true,waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:oak_leaves[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_water_breaks_torch", 91, [
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        0.5,
    ], [
        ("washed", "execute if block {xp1} 79 {z} minecraft:water run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_water_breaks_redstone_wire", 92, [
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        0.5,
    ], [
        ("washed", "execute if block {xp1} 79 {z} minecraft:water run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_water_breaks_carpet", 93, [
        "setblock {xp1} 79 {z} minecraft:white_carpet",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        0.5,
    ], [
        ("washed", "execute if block {xp1} 79 {z} minecraft:water run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_water_breaks_flower", 94, [
        "setblock {xp1} 78 {z} minecraft:grass_block",
        "setblock {xp1} 79 {z} minecraft:poppy",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        0.5,
    ], [
        ("washed", "execute if block {xp1} 79 {z} minecraft:water run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_water_drains_when_source_removed", 95, [
        "setblock {x} 79 {z} minecraft:water[level=0]",
        0.4,
        "setblock {x} 79 {z} minecraft:air",
        1.2,
    ], [
        ("drained", "execute if block {xp1} 79 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_lava_spreads_in_overworld", 96, [
        "setblock {x} 79 {z} minecraft:lava[level=0]",
        2.0,
    ], [
        ("spread", "execute if block {xp1} 79 {z} minecraft:lava run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_water_downward_waterfall_level_8", 97, [
        "setblock {x} 82 {z} minecraft:water[level=0]",
        0.6,
    ], [
        ("falling8", "execute if block {x} 80 {z} minecraft:water[level=8] run seed"),
    ], settle_after=0.15)
    _add("w148_fluid_waterlogged_iron_bars", 98, [
        "setblock {x} 79 {z} minecraft:iron_bars[waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:iron_bars[waterlogged=true] run seed"),
    ])
    _add("w148_fluid_waterlogged_chain", 99, [
        "setblock {x} 79 {z} minecraft:chain[waterlogged=true]",
    ], [
        ("wl", "execute if block {x} 79 {z} minecraft:chain[waterlogged=true] run seed"),
    ])

    # =========================================================================
    # BATCH 15 (100..124): Deep Falling Blocks, Support Loss & Placement Rules
    # =========================================================================
    _add("w148_fall_sand_lands_on_floor", 100, [
        "setblock {x} 83 {z} minecraft:sand",
        0.65,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:sand run seed"),
        ("top_air", "execute if block {x} 83 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_fall_red_sand_lands", 101, [
        "setblock {x} 82 {z} minecraft:red_sand",
        0.75,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:red_sand run seed"),
    ], settle_after=0.15)
    _add("w148_fall_gravel_lands", 102, [
        "setblock {x} 83 {z} minecraft:gravel",
        0.65,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:gravel run seed"),
    ], settle_after=0.15)
    _add("w148_fall_anvil_lands", 103, [
        "setblock {x} 82 {z} minecraft:anvil",
        0.6,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:anvil run seed"),
    ], settle_after=0.15)
    _add("w148_fall_dragon_egg_lands", 104, [
        "setblock {x} 82 {z} minecraft:dragon_egg",
        0.6,
    ], [
        ("landed", "execute if block {x} 79 {z} minecraft:dragon_egg run seed"),
    ], settle_after=0.15)
    _add("w148_fall_sand_breaks_on_torch", 105, [
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {x} 83 {z} minecraft:sand",
        0.7,
    ], [
        ("torch_intact", "execute if block {x} 79 {z} minecraft:torch run seed"),
        ("sand_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_fall_sand_breaks_on_bottom_slab", 106, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=bottom]",
        "setblock {x} 83 {z} minecraft:sand",
        0.7,
    ], [
        ("slab_intact", "execute if block {x} 79 {z} minecraft:stone_slab[type=bottom] run seed"),
        ("sand_broke", "execute if block {x} 80 {z} minecraft:air run seed"),
    ], settle_after=0.15)
    _add("w148_support_torch_breaks_when_base_removed", 107, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:torch",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_wall_torch_breaks_when_wall_removed", 108, [
        "setblock {xm1} 80 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:wall_torch[facing=east]",
        "setblock {xm1} 80 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_soul_torch_breaks", 109, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:soul_torch",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_lantern_standing_breaks", 110, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:lantern[hanging=false]",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_lantern_hanging_breaks", 111, [
        "setblock {x} 81 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:lantern[hanging=true]",
        "setblock {x} 81 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_lever_floor_breaks", 112, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:lever[face=floor]",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_button_wall_breaks", 113, [
        "setblock {xm1} 80 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:stone_button[face=wall,facing=east]",
        "setblock {xm1} 80 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_pressure_plate_breaks", 114, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:stone_pressure_plate",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_rail_breaks", 115, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:rail",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_carpet_breaks", 116, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:red_carpet",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_snow_layer_breaks", 117, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:snow[layers=2]",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_redstone_wire_breaks", 118, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_repeater_breaks", 119, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:repeater",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_comparator_breaks", 120, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:comparator",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_cactus_breaks_next_to_solid", 121, [
        "setblock {x} 78 {z} minecraft:sand",
        "setblock {x} 79 {z} minecraft:cactus",
        "setblock {xp1} 79 {z} minecraft:stone",
        0.5,
    ], [
        ("gone", "execute if block {x} 79 {z} minecraft:air run seed"),
    ])
    _add("w148_support_sugar_cane_breaks_without_water", 122, [
        "setblock {x} 78 {z} minecraft:sand",
        "setblock {xp1} 78 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sugar_cane",
        "setblock {xp1} 78 {z} minecraft:stone",
        0.25,
    ], [
        ("gone", "execute if block {x} 79 {z} minecraft:air run seed"),
    ])
    _add("w148_support_door_upper_breaks_with_lower", 123, [
        "setblock {x} 79 {z} minecraft:oak_door[half=lower]",
        "setblock {x} 80 {z} minecraft:oak_door[half=upper]",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("upper_gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_support_flower_breaks_when_dirt_removed", 124, [
        "setblock {x} 79 {z} minecraft:grass_block",
        "setblock {x} 80 {z} minecraft:dandelion",
        "setblock {x} 79 {z} minecraft:air",
    ], [
        ("gone", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])

    # =========================================================================
    # BATCH 16 (125..149): Deep Containers, Hoppers, Furnaces, Brewing & BEs
    # =========================================================================
    _add("w148_cont_hopper_pull_from_chest", 125, [
        "setblock {x} 80 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "item replace block {x} 80 {z} container.0 with minecraft:iron_ingot 4",
        0.7,
    ], [
        ("pulled", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:iron_ingot\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_push_into_barrel", 126, [
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "setblock {xp1} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.0 with minecraft:gold_ingot 2",
        0.7,
    ], [
        ("pushed", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:gold_ingot\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_chain_3_blocks", 127, [
        "setblock {xm1} 79 {z} minecraft:hopper[facing=east]",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "setblock {xp1} 79 {z} minecraft:hopper[facing=east]",
        "setblock {xp2} 79 {z} minecraft:chest",
        "item replace block {xm1} 79 {z} container.0 with minecraft:diamond 1",
        1.5,
    ], [
        ("arrived", "execute if data block {xp2} 79 {z} Items[{{id:\"minecraft:diamond\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_push_furnace_top_input", 128, [
        "setblock {x} 79 {z} minecraft:furnace",
        "setblock {x} 80 {z} minecraft:hopper[facing=down]",
        "item replace block {x} 80 {z} container.0 with minecraft:raw_iron 2",
        0.7,
    ], [
        ("in_slot0", "execute if data block {x} 79 {z} Items[{{Slot:0b,id:\"minecraft:raw_iron\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_push_furnace_side_fuel", 129, [
        "setblock {x} 79 {z} minecraft:furnace",
        "setblock {xm1} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {xm1} 79 {z} container.0 with minecraft:coal 2",
        0.7,
    ], [
        ("in_slot1", "execute if data block {x} 79 {z} Items[{{Slot:1b,id:\"minecraft:coal\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_side_rejects_non_fuel_into_furnace", 130, [
        "setblock {x} 79 {z} minecraft:furnace",
        "setblock {xm1} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {xm1} 79 {z} container.0 with minecraft:stone 2",
        0.6,
    ], [
        ("still_in_hopper", "execute if data block {xm1} 79 {z} Items[{{id:\"minecraft:stone\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_extracts_furnace_output_only", 131, [
        "setblock {x} 80 {z} minecraft:furnace",
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "item replace block {x} 80 {z} container.0 with minecraft:raw_iron 2",
        "item replace block {x} 80 {z} container.2 with minecraft:iron_ingot 2",
        0.7,
    ], [
        ("got_ingot", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:iron_ingot\"}}] run seed"),
        ("kept_raw", "execute if data block {x} 80 {z} Items[{{Slot:0b,id:\"minecraft:raw_iron\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_furnace_lights_up_when_smelting", 132, [
        "setblock {x} 79 {z} minecraft:furnace",
        "item replace block {x} 79 {z} container.0 with minecraft:cobblestone 1",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 1",
        0.4,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:furnace[lit=true] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_blast_furnace_rejects_food", 133, [
        "setblock {x} 79 {z} minecraft:blast_furnace",
        "item replace block {x} 79 {z} container.0 with minecraft:beef 1",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 1",
        0.4,
    ], [
        ("unlit", "execute if block {x} 79 {z} minecraft:blast_furnace[lit=false] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_blast_furnace_smelts_raw_iron", 134, [
        "setblock {x} 79 {z} minecraft:blast_furnace",
        "item replace block {x} 79 {z} container.0 with minecraft:raw_iron 1",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 1",
        0.4,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:blast_furnace[lit=true] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_smoker_rejects_ore", 135, [
        "setblock {x} 79 {z} minecraft:smoker",
        "item replace block {x} 79 {z} container.0 with minecraft:raw_iron 1",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 1",
        0.4,
    ], [
        ("unlit", "execute if block {x} 79 {z} minecraft:smoker[lit=false] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_smoker_cooks_beef", 136, [
        "setblock {x} 79 {z} minecraft:smoker",
        "item replace block {x} 79 {z} container.0 with minecraft:beef 1",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 1",
        0.4,
    ], [
        ("lit", "execute if block {x} 79 {z} minecraft:smoker[lit=true] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_shulker_box_cannot_accept_shulker_via_hopper", 137, [
        "setblock {x} 79 {z} minecraft:shulker_box",
        "setblock {x} 80 {z} minecraft:hopper[facing=down]",
        "item replace block {x} 80 {z} container.0 with minecraft:shulker_box 1",
        0.6,
    ], [
        ("blocked", "execute if data block {x} 80 {z} Items[{{id:\"minecraft:shulker_box\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_picks_up_dropped_item", 138, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "summon minecraft:item {xc} 80 {zc} {{Item:{{id:\"minecraft:emerald\",count:3}}}}",
        0.7,
    ], [
        ("picked", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:emerald\",count:3}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_picks_up_through_soul_sand", 139, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:soul_sand",
        "summon minecraft:item {xc} 81 {zc} {{Item:{{id:\"minecraft:lapis_lazuli\",count:2}}}}",
        0.8,
    ], [
        ("picked", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:lapis_lazuli\",count:2}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_hopper_does_not_pick_through_full_stone", 140, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:stone",
        "summon minecraft:item {xc} 81 {zc} {{Item:{{id:\"minecraft:quartz\",count:2}}}}",
        0.6,
    ], [
        ("not_picked", "execute unless data block {x} 79 {z} Items[{{id:\"minecraft:quartz\"}}] run seed"),
    ], settle_after=0.15)
    _add("w148_cont_brewing_stand_fuel_blaze_powder", 141, [
        "setblock {x} 79 {z} minecraft:brewing_stand",
        "item replace block {x} 79 {z} container.4 with minecraft:blaze_powder 1",
        0.65,
    ], [
        ("fueled", "execute if data block {x} 79 {z} {{Fuel:20b}} run seed"),
    ], settle_after=0.15)
    _add("w148_cont_jukebox_has_record_nbt", 142, [
        "setblock {x} 79 {z} minecraft:jukebox",
        "data merge block {x} 79 {z} {{RecordItem:{{id:\"minecraft:music_disc_cat\",count:1}}}}",
    ], [
        ("has_rec", "execute if data block {x} 79 {z} RecordItem.id run seed"),
    ])
    _add("w148_cont_lectern_book_and_page", 143, [
        "setblock {x} 79 {z} minecraft:lectern[has_book=true]",
        "data merge block {x} 79 {z} {{Book:{{id:\"minecraft:writable_book\",count:1,components:{{\"minecraft:writable_book_content\":{{pages:[{{raw:\"a\"}},{{raw:\"b\"}},{{raw:\"c\"}}]}}}}}},Page:2}}",
    ], [
        ("page2", "execute if data block {x} 79 {z} {{Page:2}} run seed"),
    ])
    _add("w148_cont_decorated_pot_item_nbt", 144, [
        "setblock {x} 79 {z} minecraft:decorated_pot",
        "data merge block {x} 79 {z} {{item:{{id:\"minecraft:emerald\",count:5}}}}",
    ], [
        ("has_it", "execute if data block {x} 79 {z} {{item:{{id:\"minecraft:emerald\",count:5}}}} run seed"),
    ])
    _add("w148_cont_spawner_delay_nbt", 145, [
        "setblock {x} 79 {z} minecraft:spawner",
        "data merge block {x} 79 {z} {{Delay:500s,MaxNearbyEntities:6s}}",
    ], [
        ("has_max", "execute if data block {x} 79 {z} {{MaxNearbyEntities:6s}} run seed"),
    ])
    _add("w148_cont_command_block_command_nbt", 146, [
        "setblock {x} 79 {z} minecraft:command_block",
        "data merge block {x} 79 {z} {{Command:\"say hi\"}}",
    ], [
        ("has_cmd", "execute if data block {x} 79 {z} {{Command:\"say hi\"}} run seed"),
    ])
    _add("w148_cont_sign_front_text_nbt", 147, [
        "setblock {x} 79 {z} minecraft:oak_sign",
        "data merge block {x} 79 {z} {{front_text:{{color:\"red\",has_glowing_text:1b}}}}",
    ], [
        ("red_glow", "execute if data block {x} 79 {z} {{front_text:{{color:\"red\",has_glowing_text:1b}}}} run seed"),
    ])
    _add("w148_cont_barrel_27_slots_replace", 148, [
        "setblock {x} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.26 with minecraft:nether_star 1",
    ], [
        ("slot26", "execute if data block {x} 79 {z} Items[{{Slot:26b,id:\"minecraft:nether_star\"}}] run seed"),
    ])
    _add("w148_cont_dispenser_9_slots_replace", 149, [
        "setblock {x} 79 {z} minecraft:dispenser",
        "item replace block {x} 79 {z} container.8 with minecraft:arrow 16",
    ], [
        ("slot8", "execute if data block {x} 79 {z} Items[{{Slot:8b,id:\"minecraft:arrow\",count:16}}] run seed"),
    ])

    # =========================================================================
    # BATCH 17 (150..174): Deep /fill, /clone, /setblock, /fillbiome & States
    # =========================================================================
    _add("w148_world_setblock_keep_preserves_existing", 150, [
        "scoreboard objectives add w148_sb1 dummy",
        "setblock {x} 79 {z} minecraft:gold_block",
        "execute store success score #ok w148_sb1 run setblock {x} 79 {z} minecraft:iron_block keep",
    ], [
        ("fail0", "execute if score #ok w148_sb1 matches 0 run seed"),
        ("still_gold", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_sb1"])
    _add("w148_world_setblock_same_block_fails", 151, [
        "scoreboard objectives add w148_sb2 dummy",
        "setblock {x} 79 {z} minecraft:gold_block",
        "execute store success score #ok w148_sb2 run setblock {x} 79 {z} minecraft:gold_block replace",
    ], [
        ("noop0", "execute if score #ok w148_sb2 matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_sb2"])
    _add("w148_world_setblock_destroy_replaces", 152, [
        "setblock {x} 79 {z} minecraft:glass",
        "setblock {x} 79 {z} minecraft:diamond_block destroy",
    ], [
        ("replaced", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
    ])
    _add("w148_world_fill_hollow", 153, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone hollow",
    ], [
        ("shell", "execute if block {xm1} 80 {zm1} minecraft:stone run seed"),
        ("center_air", "execute if block {x} 80 {z} minecraft:air run seed"),
    ])
    _add("w148_world_fill_outline_keeps_interior", 154, [
        "setblock {x} 80 {z} minecraft:diamond_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone outline",
    ], [
        ("shell", "execute if block {xm1} 80 {zm1} minecraft:stone run seed"),
        ("center_kept", "execute if block {x} 80 {z} minecraft:diamond_block run seed"),
    ])
    _add("w148_world_fill_keep_only_fills_air", 155, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:iron_block keep",
    ], [
        ("left_iron", "execute if block {xm1} 79 {z} minecraft:iron_block run seed"),
        ("mid_gold", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ("right_iron", "execute if block {xp1} 79 {z} minecraft:iron_block run seed"),
    ])
    _add("w148_world_fill_replace_filter_block", 156, [
        "setblock {xm1} 79 {z} minecraft:dirt",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:dirt",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:dirt",
    ], [
        ("left_gold", "execute if block {xm1} 79 {z} minecraft:gold_block run seed"),
        ("mid_stone", "execute if block {x} 79 {z} minecraft:stone run seed"),
        ("right_gold", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
    ])
    _add("w148_world_fill_replace_tag_filter", 157, [
        "setblock {xm1} 79 {z} minecraft:oak_planks",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:birch_planks",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:emerald_block replace #minecraft:planks",
    ], [
        ("left_em", "execute if block {xm1} 79 {z} minecraft:emerald_block run seed"),
        ("mid_stone", "execute if block {x} 79 {z} minecraft:stone run seed"),
        ("right_em", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
    ])
    _add("w148_world_fill_returns_changed_count", 158, [
        "scoreboard objectives add w148_fc dummy",
        "execute store result score #n w148_fc run fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block",
    ], [
        ("n3", "execute if score #n w148_fc matches 3 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_fc"])
    _add("w148_world_fill_zero_changed_fails", 159, [
        "scoreboard objectives add w148_fz dummy",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block",
        "execute store success score #ok w148_fz run fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block",
    ], [
        ("noop0", "execute if score #ok w148_fz matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_fz"])
    _add("w148_world_clone_replace_preserves_state", 160, [
        "setblock {xm1} 79 {z} minecraft:oak_stairs[facing=east,half=top]",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} replace",
    ], [
        ("cloned", "execute if block {xp1} 79 {z} minecraft:oak_stairs[facing=east,half=top] run seed"),
    ])
    _add("w148_world_clone_masked_skips_air", 161, [
        "setblock {xm2} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp2} 79 {z} minecraft:diamond_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} masked",
    ], [
        ("gold_copied", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("diamond_kept", "execute if block {xp2} 79 {z} minecraft:diamond_block run seed"),
    ])
    _add("w148_world_clone_filtered_block", 162, [
        "setblock {xm2} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:iron_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} filtered minecraft:gold_block",
    ], [
        ("gold_copied", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("iron_skipped", "execute if block {xp2} 79 {z} minecraft:air run seed"),
    ])
    _add("w148_world_clone_move_clears_source", 163, [
        "setblock {xm1} 79 {z} minecraft:emerald_block",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} replace move",
    ], [
        ("dst", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed"),
        ("src_air", "execute if block {xm1} 79 {z} minecraft:air run seed"),
    ])
    _add("w148_world_clone_force_overlapping", 164, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:iron_block",
        "clone {xm1} 79 {z} {x} 79 {z} {x} 79 {z} replace force",
    ], [
        ("shifted_0", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ("shifted_1", "execute if block {xp1} 79 {z} minecraft:iron_block run seed"),
    ])
    _add("w148_world_clone_normal_overlapping_fails", 165, [
        "scoreboard objectives add w148_co dummy",
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:iron_block",
        "execute store success score #ok w148_co run clone {xm1} 79 {z} {x} 79 {z} {x} 79 {z} replace normal",
    ], [
        ("fail0", "execute if score #ok w148_co matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_co"])
    _add("w148_world_clone_preserves_chest_nbt", 166, [
        "setblock {xm1} 79 {z} minecraft:chest",
        "item replace block {xm1} 79 {z} container.0 with minecraft:diamond 7",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} replace",
    ], [
        ("nbt_ok", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:diamond\",count:7}}] run seed"),
    ])
    _add("w148_world_fillbiome_desert", 167, [
        "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:desert",
    ], [
        ("desert", "execute if biome {x} 79 {z} minecraft:desert run seed"),
    ])
    _add("w148_world_fillbiome_replace_filter", 168, [
        "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:plains",
        "fillbiome {xm4} 72 {zm4} {xp4} 88 {zp4} minecraft:badlands replace minecraft:plains",
    ], [
        ("badlands", "execute if biome {x} 79 {z} minecraft:badlands run seed"),
    ])
    _add("w148_state_slab_double", 169, [
        "setblock {x} 79 {z} minecraft:oak_slab[type=double]",
    ], [
        ("dbl", "execute if block {x} 79 {z} minecraft:oak_slab[type=double] run seed"),
    ])
    _add("w148_state_log_axis_x_z", 170, [
        "setblock {x} 79 {z} minecraft:oak_log[axis=x]",
        "setblock {xp1} 79 {z} minecraft:oak_log[axis=z]",
    ], [
        ("ax", "execute if block {x} 79 {z} minecraft:oak_log[axis=x] run seed"),
        ("az", "execute if block {xp1} 79 {z} minecraft:oak_log[axis=z] run seed"),
    ])
    _add("w148_state_candles_4_lit", 171, [
        "setblock {x} 79 {z} minecraft:red_candle[candles=4,lit=true]",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:red_candle[candles=4,lit=true] run seed"),
    ])
    _add("w148_state_sea_pickle_4", 172, [
        "setblock {x} 79 {z} minecraft:sea_pickle[pickles=4,waterlogged=false]",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:sea_pickle[pickles=4,waterlogged=false] run seed"),
    ])
    _add("w148_state_pink_petals_4", 173, [
        "setblock {x} 78 {z} minecraft:grass_block",
        "setblock {x} 79 {z} minecraft:pink_petals[flower_amount=4,facing=south]",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:pink_petals[flower_amount=4,facing=south] run seed"),
    ])
    _add("w148_state_farmland_moisture_7", 174, [
        "setblock {x} 79 {z} minecraft:farmland[moisture=7]",
    ], [
        ("ok", "execute if block {x} 79 {z} minecraft:farmland[moisture=7] run seed"),
    ])

    # =========================================================================
    # BATCH 18 (175..199): Deep Gamerules, Worldborder, Time, Weather, Forceload
    # =========================================================================
    _bool_grs = [
        (175, "keepInventory"),
        (176, "mobGriefing"),
        (177, "doDaylightCycle"),
        (178, "doWeatherCycle"),
        (179, "doMobSpawning"),
        (180, "doFireTick"),
        (181, "fallDamage"),
        (182, "fireDamage"),
        (183, "drowningDamage"),
        (184, "freezeDamage"),
        (185, "naturalRegeneration"),
        (186, "waterSourceConversion"),
        (187, "lavaSourceConversion"),
        (188, "doImmediateRespawn"),
        (189, "projectilesCanBreakBlocks"),
    ]
    for _gi, _gr in _bool_grs:
        _obj = f"w148_g{_gi}"
        _add(f"w148_gr_bool_{_gr}", _gi, [
            f"scoreboard objectives add {_obj} dummy",
            f"execute store result score #orig {_obj} run gamerule {_gr}",
            f"gamerule {_gr} false",
            f"execute store result score #f {_obj} run gamerule {_gr}",
            f"gamerule {_gr} true",
            f"execute store result score #t {_obj} run gamerule {_gr}",
        ], [
            ("f0", f"execute if score #f {_obj} matches 0 run seed"),
            ("t1", f"execute if score #t {_obj} matches 1 run seed"),
        ], cleanup_cmds=[
            f"execute if score #orig {_obj} matches 0 run gamerule {_gr} false",
            f"execute if score #orig {_obj} matches 1 run gamerule {_gr} true",
            f"scoreboard objectives remove {_obj}",
        ], settle_after=0.12)

    _add("w148_gr_int_randomTickSpeed", 190, [
        "scoreboard objectives add w148_g190 dummy",
        "gamerule randomTickSpeed 7",
        "execute store result score #v w148_g190 run gamerule randomTickSpeed",
    ], [
        ("eq7", "execute if score #v w148_g190 matches 7 run seed"),
    ], cleanup_cmds=["gamerule randomTickSpeed 3", "scoreboard objectives remove w148_g190"], settle_after=0.12)
    _add("w148_gr_int_maxEntityCramming", 191, [
        "scoreboard objectives add w148_g191 dummy",
        "gamerule maxEntityCramming 12",
        "execute store result score #v w148_g191 run gamerule maxEntityCramming",
    ], [
        ("eq12", "execute if score #v w148_g191 matches 12 run seed"),
    ], cleanup_cmds=["gamerule maxEntityCramming 24", "scoreboard objectives remove w148_g191"], settle_after=0.12)
    _add("w148_gr_int_playersSleepingPercentage", 192, [
        "scoreboard objectives add w148_g192 dummy",
        "gamerule playersSleepingPercentage 50",
        "execute store result score #v w148_g192 run gamerule playersSleepingPercentage",
    ], [
        ("eq50", "execute if score #v w148_g192 matches 50 run seed"),
    ], cleanup_cmds=["gamerule playersSleepingPercentage 100", "scoreboard objectives remove w148_g192"], settle_after=0.12)
    _add("w148_gr_int_spawnChunkRadius_valid", 193, [
        "scoreboard objectives add w148_g193 dummy",
        "gamerule spawnChunkRadius 5",
        "execute store result score #v w148_g193 run gamerule spawnChunkRadius",
    ], [
        ("eq5", "execute if score #v w148_g193 matches 5 run seed"),
    ], cleanup_cmds=["gamerule spawnChunkRadius 2", "scoreboard objectives remove w148_g193"], settle_after=0.12)
    _add("w148_gr_int_snowAccumulationHeight", 194, [
        "scoreboard objectives add w148_g194 dummy",
        "gamerule snowAccumulationHeight 4",
        "execute store result score #v w148_g194 run gamerule snowAccumulationHeight",
    ], [
        ("eq4", "execute if score #v w148_g194 matches 4 run seed"),
    ], cleanup_cmds=["gamerule snowAccumulationHeight 1", "scoreboard objectives remove w148_g194"], settle_after=0.12)
    _add("w148_worldborder_set_add_get", 195, [
        "scoreboard objectives add w148_wb dummy",
        "worldborder set 50000",
        "worldborder add 1000",
        "execute store result score #v w148_wb run worldborder get",
    ], [
        ("eq51000", "execute if score #v w148_wb matches 51000 run seed"),
    ], cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w148_wb"], settle_after=0.12)
    _add("w148_worldborder_damage_warning", 196, [
        "scoreboard objectives add w148_wb2 dummy",
        "execute store success score #da w148_wb2 run worldborder damage amount 0.5",
        "execute store success score #db w148_wb2 run worldborder damage buffer 10",
        "execute store success score #wd w148_wb2 run worldborder warning distance 12",
        "execute store success score #wt w148_wb2 run worldborder warning time 20",
    ], [
        ("da1", "execute if score #da w148_wb2 matches 1 run seed"),
        ("db1", "execute if score #db w148_wb2 matches 1 run seed"),
        ("wd1", "execute if score #wd w148_wb2 matches 1 run seed"),
        ("wt1", "execute if score #wt w148_wb2 matches 1 run seed"),
    ], cleanup_cmds=["worldborder damage amount 0.2", "worldborder damage buffer 5", "worldborder warning distance 5", "worldborder warning time 15", "scoreboard objectives remove w148_wb2"], settle_after=0.12)
    _add("w148_time_set_add_query_daytime", 197, [
        "scoreboard objectives add w148_tm dummy",
        "gamerule doDaylightCycle false",
        "time set 6000",
        "time add 500",
        "execute store result score #dt w148_tm run time query daytime",
    ], [
        ("eq6500", "execute if score #dt w148_tm matches 6500 run seed"),
    ], cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w148_tm"], settle_after=0.12)
    _add("w148_weather_clear_rain_thunder", 198, [
        "scoreboard objectives add w148_wt dummy",
        "execute store success score #r w148_wt run weather rain 200",
        "execute store success score #t w148_wt run weather thunder 200",
        "execute store success score #c w148_wt run weather clear 6000",
    ], [
        ("r1", "execute if score #r w148_wt matches 1 run seed"),
        ("t1", "execute if score #t w148_wt matches 1 run seed"),
        ("c1", "execute if score #c w148_wt matches 1 run seed"),
    ], cleanup_cmds=["weather clear", "scoreboard objectives remove w148_wt"], settle_after=0.12)
    _add("w148_forceload_add_query_remove", 199, [
        "scoreboard objectives add w148_fl dummy",
        "forceload add {x} {z}",
        "execute store success score #q1 w148_fl run forceload query {x} {z}",
        "forceload remove {x} {z}",
        "execute store success score #q2 w148_fl run forceload query {x} {z}",
    ], [
        ("q1", "execute if score #q1 w148_fl matches 1 run seed"),
        ("q20", "execute if score #q2 w148_fl matches 0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_fl"], settle_after=0.12)

    # =========================================================================
    # BATCH 19 (200..224): Deep Mob AI, Sunlight Burning & Mob NBT Variants
    # =========================================================================
    _add("w148_mob_peaceful_despawns_hostiles", 200, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w148_ph]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w148_pp]}}",
        "difficulty peaceful",
        0.25,
    ], [
        ("zombie_gone", "execute unless entity @e[tag=w148_ph] run seed"),
        ("pig_kept", "execute if entity @e[tag=w148_pp] run seed"),
    ], cleanup_cmds=["difficulty normal"])
    _add("w148_mob_sunlight_burns_zombie_day", 201, [
        "weather clear",
        "time set 6000",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w148_sz]}}",
        0.45,
    ], [
        ("burning", "execute unless entity @e[tag=w148_sz,nbt={{Fire:-1s}}] run seed"),
    ])
    _add("w148_mob_sunlight_helmet_protects_zombie", 202, [
        "scoreboard objectives add w148_shf dummy",
        "weather clear",
        "time set 6000",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[w148_sh],ArmorItems:[{{}},{{}},{{}},{{id:\"minecraft:iron_helmet\",count:1}}]}}",
        0.45,
        "execute store result score #f w148_shf run data get entity @e[tag=w148_sh,limit=1] Fire",
    ], [
        ("safe", "execute if score #f w148_shf matches ..0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_shf"])
    _add("w148_mob_husk_does_not_burn_in_sun", 203, [
        "scoreboard objectives add w148_hkf dummy",
        "weather clear",
        "time set 6000",
        "summon minecraft:husk {xc} 79 {zc} {{NoAI:1b,Tags:[w148_hk]}}",
        0.45,
        "execute store result score #f w148_hkf run data get entity @e[tag=w148_hk,limit=1] Fire",
    ], [
        ("safe", "execute if score #f w148_hkf matches ..0 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_hkf"])
    _add("w148_mob_slime_size_scales_health", 204, [
        "scoreboard objectives add w148_sl dummy",
        "summon minecraft:slime {xc} 79 {zc} {{NoAI:1b,Size:3,Tags:[w148_sl]}}",
        "execute store result score #hp w148_sl run data get entity @e[tag=w148_sl,limit=1] Health",
    ], [
        # Size 3 -> (3+1)^2 = 16 HP
        ("hp16", "execute if score #hp w148_sl matches 16 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_sl"])
    _add("w148_mob_creeper_powered_nbt", 205, [
        "summon minecraft:creeper {xc} 79 {zc} {{NoAI:1b,powered:1b,Tags:[w148_cr]}}",
    ], [
        ("powered", "execute if entity @e[tag=w148_cr,nbt={{powered:1b}}] run seed"),
    ])
    _add("w148_mob_sheep_color_and_sheared", 206, [
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Color:14b,Sheared:1b,Tags:[w148_sh2]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_sh2,nbt={{Color:14b,Sheared:1b}}] run seed"),
    ])
    _add("w148_mob_wolf_collar_and_variant", 207, [
        "summon minecraft:wolf {xc} 79 {zc} {{NoAI:1b,CollarColor:11b,variant:\"minecraft:snowy\",Tags:[w148_wf]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_wf,nbt={{CollarColor:11b,variant:\"minecraft:snowy\"}}] run seed"),
    ])
    _add("w148_mob_cat_variant_and_collar", 208, [
        "summon minecraft:cat {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:calico\",CollarColor:4b,Tags:[w148_ct]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_ct,nbt={{variant:\"minecraft:calico\",CollarColor:4b}}] run seed"),
    ])
    _add("w148_mob_villager_profession_level", 209, [
        "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,VillagerData:{{profession:\"minecraft:librarian\",type:\"minecraft:taiga\",level:3}},Tags:[w148_vl]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_vl,nbt={{VillagerData:{{profession:\"minecraft:librarian\",level:3}}}}] run seed"),
    ])
    _add("w148_mob_axolotl_variant_blue", 210, [
        "setblock {x} 79 {z} minecraft:water",
        "summon minecraft:axolotl {xc} 79 {zc} {{NoAI:1b,Variant:4,Tags:[w148_ax]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_ax,nbt={{Variant:4}}] run seed"),
    ])
    _add("w148_mob_fox_snow_type", 211, [
        "summon minecraft:fox {xc} 79 {zc} {{NoAI:1b,Type:\"snow\",Tags:[w148_fx]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_fx,nbt={{Type:\"snow\"}}] run seed"),
    ])
    _add("w148_mob_rabbit_killer_type_99", 212, [
        "summon minecraft:rabbit {xc} 79 {zc} {{NoAI:1b,RabbitType:99,Tags:[w148_rb]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_rb,nbt={{RabbitType:99}}] run seed"),
    ])
    _add("w148_mob_panda_genes", 213, [
        "summon minecraft:panda {xc} 79 {zc} {{NoAI:1b,MainGene:\"brown\",HiddenGene:\"lazy\",Tags:[w148_pd]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_pd,nbt={{MainGene:\"brown\",HiddenGene:\"lazy\"}}] run seed"),
    ])
    _add("w148_mob_parrot_variant", 214, [
        "summon minecraft:parrot {xc} 79 {zc} {{NoAI:1b,Variant:2,Tags:[w148_pr]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_pr,nbt={{Variant:2}}] run seed"),
    ])
    _add("w148_mob_mooshroom_brown_type", 215, [
        "summon minecraft:mooshroom {xc} 79 {zc} {{NoAI:1b,Type:\"brown\",Tags:[w148_ms]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_ms,nbt={{Type:\"brown\"}}] run seed"),
    ])
    _add("w148_mob_bee_has_nectar", 216, [
        "summon minecraft:bee {xc} 79 {zc} {{NoAI:1b,HasNectar:1b,Tags:[w148_be]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_be,nbt={{HasNectar:1b}}] run seed"),
    ])
    _add("w148_mob_iron_golem_player_created", 217, [
        "summon minecraft:iron_golem {xc} 79 {zc} {{NoAI:1b,PlayerCreated:1b,Tags:[w148_ig]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_ig,nbt={{PlayerCreated:1b}}] run seed"),
    ])
    _add("w148_mob_snow_golem_no_pumpkin", 218, [
        "summon minecraft:snow_golem {xc} 79 {zc} {{NoAI:1b,Pumpkin:0b,Tags:[w148_sg]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_sg,nbt={{Pumpkin:0b}}] run seed"),
    ])
    _add("w148_mob_pig_saddle", 219, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Saddle:1b,Tags:[w148_ps]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_ps,nbt={{Saddle:1b}}] run seed"),
    ])
    _add("w148_mob_shulker_color", 220, [
        "summon minecraft:shulker {xc} 79 {zc} {{NoAI:1b,Color:10b,Tags:[w148_sk]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_sk,nbt={{Color:10b}}] run seed"),
    ])
    _add("w148_mob_horse_tame_variant", 221, [
        "summon minecraft:horse {xc} 79 {zc} {{NoAI:1b,Tame:1b,Variant:258,Tags:[w148_hr]}}",
    ], [
        ("ok", "execute if entity @e[tag=w148_hr,nbt={{Tame:1b,Variant:258}}] run seed"),
    ])
    _add("w148_mob_baby_age_negative", 222, [
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Age:-24000,Tags:[w148_bb]}}",
    ], [
        ("baby", "execute if entity @e[tag=w148_bb] run seed"),
        ("neg_age", "execute if data entity @e[tag=w148_bb,limit=1] Age run seed"),
    ])
    _add("w148_mob_zombie_is_baby", 223, [
        "setblock {x} 82 {z} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,IsBaby:1b,Tags:[w148_zb]}}",
    ], [
        ("baby", "execute if entity @e[tag=w148_zb,nbt={{IsBaby:1b}}] run seed"),
    ])
    _add("w148_mob_enderman_carried_block", 224, [
        "summon minecraft:enderman {xc} 79 {zc} {{NoAI:1b,carriedBlockState:{{Name:\"minecraft:grass_block\"}},Tags:[w148_em]}}",
    ], [
        ("carried", "execute if entity @e[tag=w148_em,nbt={{carriedBlockState:{{Name:\"minecraft:grass_block\"}}}}] run seed"),
    ])

    # =========================================================================
    # BATCH 20 (225..249): Deep Selectors, Enchant Conflicts, TP, Kill & Tick
    # =========================================================================
    _add("w148_sel_sort_nearest_vs_furthest", 225, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_sn,w148_near]}}",
        "summon minecraft:pig {xp3} 79 {zc} {{NoAI:1b,Tags:[w148_sn,w148_far]}}",
        "execute positioned {xc} 79 {zc} run tag @e[tag=w148_sn,sort=nearest,limit=1] add w148_pick_n",
        "execute positioned {xc} 79 {zc} run tag @e[tag=w148_sn,sort=furthest,limit=1] add w148_pick_f",
    ], [
        ("near", "execute if entity @e[tag=w148_near,tag=w148_pick_n] run seed"),
        ("far", "execute if entity @e[tag=w148_far,tag=w148_pick_f] run seed"),
    ])
    _add("w148_sel_distance_range_min_max", 226, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_dr,w148_d0]}}",
        "summon minecraft:pig {xp3} 79 {zc} {{NoAI:1b,Tags:[w148_dr,w148_d3]}}",
        "execute positioned {xc} 79 {zc} run tag @e[tag=w148_dr,distance=2..4] add w148_mid",
    ], [
        ("d3_yes", "execute if entity @e[tag=w148_d3,tag=w148_mid] run seed"),
        ("d0_no", "execute unless entity @e[tag=w148_d0,tag=w148_mid] run seed"),
    ])
    _add("w148_sel_box_dx_dy_dz", 227, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_bx,w148_in]}}",
        "summon minecraft:pig {xp3} 79 {zc} {{NoAI:1b,Tags:[w148_bx,w148_out]}}",
        "tag @e[tag=w148_bx,x={x},y=78,z={z},dx=1,dy=2,dz=1] add w148_hit",
    ], [
        ("in_hit", "execute if entity @e[tag=w148_in,tag=w148_hit] run seed"),
        ("out_miss", "execute unless entity @e[tag=w148_out,tag=w148_hit] run seed"),
    ])
    _add("w148_sel_multi_tag_and_negation", 228, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_mt,a,b]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w148_mt,a,b,c]}}",
        "scoreboard objectives add w148_mt dummy",
        "execute store result score #n w148_mt if entity @e[tag=w148_mt,tag=a,tag=b,tag=!c]",
    ], [
        ("n1", "execute if score #n w148_mt matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_mt"])
    _add("w148_sel_negated_type_multiple", 229, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_nt]}}",
        "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[w148_nt]}}",
        "summon minecraft:sheep {xm1c} 79 {zc} {{NoAI:1b,Tags:[w148_nt]}}",
        "scoreboard objectives add w148_nt dummy",
        "execute store result score #n w148_nt if entity @e[tag=w148_nt,type=!minecraft:pig,type=!minecraft:cow]",
    ], [
        ("n1", "execute if score #n w148_nt matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_nt"])
    _add("w148_sel_scores_range", 230, [
        "scoreboard objectives add w148_ss dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_ss1]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w148_ss2]}}",
        "scoreboard players set @e[tag=w148_ss1] w148_ss 5",
        "scoreboard players set @e[tag=w148_ss2] w148_ss 15",
    ], [
        ("s1_in", "execute if entity @e[tag=w148_ss1,scores={{w148_ss=1..10}}] run seed"),
        ("s2_out", "execute unless entity @e[tag=w148_ss2,scores={{w148_ss=1..10}}] run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_ss"])
    _add("w148_sel_nbt_negation", 231, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Silent:1b,Tags:[w148_nn]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Silent:0b,Tags:[w148_nn]}}",
        "scoreboard objectives add w148_nn dummy",
        "execute store result score #n w148_nn if entity @e[tag=w148_nn,nbt=!{{Silent:1b}}]",
    ], [
        ("n1", "execute if score #n w148_nn matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_nn"])
    _add("w148_sel_name_match_and_neg", 232, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,CustomName:'\"Bob\"',Tags:[w148_nm]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,CustomName:'\"Alice\"',Tags:[w148_nm]}}",
        "scoreboard objectives add w148_nm dummy",
        "execute store result score #b w148_nm if entity @e[tag=w148_nm,name=Bob]",
        "execute store result score #nb w148_nm if entity @e[tag=w148_nm,name=!Bob]",
    ], [
        ("b1", "execute if score #b w148_nm matches 1 run seed"),
        ("nb1", "execute if score #nb w148_nm matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_nm"])
    _add("w148_sel_team_any_vs_none", 233, [
        "team add w148_ta",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_tm1]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w148_tm2]}}",
        "team join w148_ta @e[tag=w148_tm1]",
    ], [
        ("has_any", "execute if entity @e[tag=w148_tm1,team=!] run seed"),
        ("no_team", "execute if entity @e[tag=w148_tm2,team=] run seed"),
    ], cleanup_cmds=["team remove w148_ta"])
    _add("w148_enchant_conflict_sharpness_smite", 234, [
        "scoreboard objectives add w148_ec1 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "enchant {bot} minecraft:sharpness 5",
        "execute store success score #ok w148_ec1 run enchant {bot} minecraft:smite 5",
    ], [
        ("fail0", "execute if score #ok w148_ec1 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec1"])
    _add("w148_enchant_conflict_silk_touch_fortune", 235, [
        "scoreboard objectives add w148_ec2 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_pickaxe 1",
        "enchant {bot} minecraft:silk_touch 1",
        "execute store success score #ok w148_ec2 run enchant {bot} minecraft:fortune 3",
    ], [
        ("fail0", "execute if score #ok w148_ec2 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec2"])
    _add("w148_enchant_conflict_mending_infinity", 236, [
        "scoreboard objectives add w148_ec3 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:bow 1",
        "enchant {bot} minecraft:mending 1",
        "execute store success score #ok w148_ec3 run enchant {bot} minecraft:infinity 1",
    ], [
        ("fail0", "execute if score #ok w148_ec3 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec3"])
    _add("w148_enchant_conflict_protection_fire_protection", 237, [
        "scoreboard objectives add w148_ec4 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_chestplate 1",
        "enchant {bot} minecraft:protection 4",
        "execute store success score #ok w148_ec4 run enchant {bot} minecraft:fire_protection 4",
    ], [
        ("fail0", "execute if score #ok w148_ec4 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec4"])
    _add("w148_enchant_conflict_depth_strider_frost_walker", 238, [
        "scoreboard objectives add w148_ec5 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_boots 1",
        "enchant {bot} minecraft:depth_strider 3",
        "execute store success score #ok w148_ec5 run enchant {bot} minecraft:frost_walker 2",
    ], [
        ("fail0", "execute if score #ok w148_ec5 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec5"])
    _add("w148_enchant_conflict_riptide_loyalty", 239, [
        "scoreboard objectives add w148_ec6 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:trident 1",
        "enchant {bot} minecraft:riptide 3",
        "execute store success score #ok w148_ec6 run enchant {bot} minecraft:loyalty 3",
    ], [
        ("fail0", "execute if score #ok w148_ec6 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec6"])
    _add("w148_enchant_wrong_item_type_fails", 240, [
        "scoreboard objectives add w148_ec7 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:apple 1",
        "execute store success score #ok w148_ec7 run enchant {bot} minecraft:sharpness 1",
    ], [
        ("fail0", "execute if score #ok w148_ec7 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec7"])
    _add("w148_enchant_121_mace_density_breach_conflict", 241, [
        "scoreboard objectives add w148_ec8 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "enchant {bot} minecraft:density 5",
        "execute store success score #ok w148_ec8 run enchant {bot} minecraft:breach 4",
    ], [
        ("fail0", "execute if score #ok w148_ec8 matches 0 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec8"])
    _add("w148_enchant_121_mace_wind_burst", 242, [
        "scoreboard objectives add w148_ec9 dummy",
        "clear {bot}",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "execute store success score #ok w148_ec9 run enchant {bot} minecraft:wind_burst 3",
    ], [
        ("ok1", "execute if score #ok w148_ec9 matches 1 run seed"),
    ], cleanup_cmds=["clear {bot}", "scoreboard objectives remove w148_ec9"])
    _add("w148_tp_relative_coords", 243, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w148_tp1]}}",
        "execute as @e[tag=w148_tp1] at @s run tp @s ~2 ~1 ~-1",
    ], [
        ("moved", "execute positioned {xp2} 80 {zm1} if entity @e[tag=w148_tp1,distance=..1.5] run seed"),
    ])
    _add("w148_tp_entity_to_entity", 244, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[w148_tp2a]}}",
        "summon minecraft:armor_stand {xp3} 80 {zp2} {{NoGravity:1b,Tags:[w148_tp2b]}}",
        "tp @e[tag=w148_tp2a,limit=1] @e[tag=w148_tp2b,limit=1]",
    ], [
        ("arrived", "execute positioned {xp3} 80 {zp2} if entity @e[tag=w148_tp2a,distance=..1] run seed"),
    ])
    _add("w148_kill_removes_invulnerable_mob", 245, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[w148_ki]}}",
        "kill @e[tag=w148_ki]",
    ], [
        ("dead", "execute unless entity @e[tag=w148_ki] run seed"),
    ])
    _add("w148_kill_returns_count", 246, [
        "scoreboard objectives add w148_kc dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_kc]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[w148_kc]}}",
        "execute store result score #n w148_kc run kill @e[tag=w148_kc]",
    ], [
        ("n2", "execute if score #n w148_kc matches 2 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_kc"])
    _add("w148_loot_insert_chest_diamond_ore", 247, [
        "setblock {x} 79 {z} minecraft:chest",
        "loot insert {x} 79 {z} mine {x} 78 {z}",
    ], [
        ("has_cobble", "execute if data block {x} 79 {z} Items[0].id run seed"),
    ])
    _add("w148_tick_rate_and_restore", 248, [
        "scoreboard objectives add w148_tk dummy",
        "execute store success score #r1 w148_tk run tick rate 25",
        "execute store success score #r2 w148_tk run tick rate 20",
    ], [
        ("r1", "execute if score #r1 w148_tk matches 1 run seed"),
        ("r2", "execute if score #r2 w148_tk matches 1 run seed"),
    ], cleanup_cmds=["tick rate 20", "scoreboard objectives remove w148_tk"], settle_after=0.12)
    _add("w148_spreadplayers_basic", 249, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[w148_sp]}}",
        "scoreboard objectives add w148_sp dummy",
        "execute store success score #ok w148_sp run spreadplayers {x} {z} 1 3 false @e[tag=w148_sp]",
    ], [
        ("ok1", "execute if score #ok w148_sp matches 1 run seed"),
    ], cleanup_cmds=["scoreboard objectives remove w148_sp"])

    return scenarios
