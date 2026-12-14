"""Waves 272-302: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios (2150 -> 2400).

Covers:
  Batch 11 (  0.. 24): Redstone doors, trapdoors, fence gates, lamps, copper bulbs, observers, diodes
  Batch 12 ( 25.. 49): Comparator math (compare/subtract) & container signal strengths
  Batch 13 ( 50.. 74): Pistons & sticky pistons (push/pull, immovables, push limit, breaking)
  Batch 14 ( 75.. 99): Fluids, lava+water, concrete powder, waterlogging, sponge & wash-away
  Batch 15 (100..124): Gravity blocks & block support-loss cascades
  Batch 16 (125..149): Hoppers, droppers, dispensers & container block-entity mechanics
  Batch 17 (150..174): World/block commands (/fill, /clone, /setblock, /worldborder, /gamerule, /time)
  Batch 18 (175..199): Mob NBT, variants, armor_stand flags & /attribute base/modifiers
  Batch 19 (200..224): Advanced selectors (@e tags, scores, dx/dy/dz, sort, limit, nbt, local ^)
  Batch 20 (225..249): Misc commands (/tag, /team modify, /return, /random, /ride, /tp facing, /tick)
"""
from __future__ import annotations

import time


def register_waves_272_302(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 272-302 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.15):
        x = 40860 + 20 * idx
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
    # BATCH 11 (0..24): Redstone Doors, Trapdoors, Lamps, Copper Bulbs, Diodes
    # =========================================================================
    _add("w272_rs_lamp_power_on", 0, [
        "setblock {x} 79 {z} minecraft:redstone_lamp[lit=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("lit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=true] run seed")])

    _add("w272_rs_lamp_power_off", 1, [
        "setblock {x} 79 {z} minecraft:redstone_lamp[lit=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.4,
    ], [("unlit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=false] run seed")])

    _add("w272_rs_iron_door_open", 2, [
        "setblock {x} 79 {z} minecraft:iron_door[half=lower,open=false]",
        "setblock {x} 80 {z} minecraft:iron_door[half=upper,open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:iron_door[open=true] run seed")])

    _add("w272_rs_iron_door_close", 3, [
        "setblock {x} 79 {z} minecraft:iron_door[half=lower,open=false]",
        "setblock {x} 80 {z} minecraft:iron_door[half=upper,open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
    ], [("closed", "execute if block {x} 79 {z} minecraft:iron_door[open=false] run seed")])

    _add("w272_rs_oak_door_power", 4, [
        "setblock {x} 79 {z} minecraft:oak_door[half=lower,open=false]",
        "setblock {x} 80 {z} minecraft:oak_door[half=upper,open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:oak_door[open=true] run seed")])

    _add("w272_rs_iron_trapdoor_open", 5, [
        "setblock {x} 79 {z} minecraft:iron_trapdoor[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:iron_trapdoor[open=true] run seed")])

    _add("w272_rs_iron_trapdoor_close", 6, [
        "setblock {x} 79 {z} minecraft:iron_trapdoor[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
    ], [("closed", "execute if block {x} 79 {z} minecraft:iron_trapdoor[open=false] run seed")])

    _add("w272_rs_fence_gate_open", 7, [
        "setblock {x} 79 {z} minecraft:oak_fence_gate[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:oak_fence_gate[open=true] run seed")])

    _add("w272_rs_fence_gate_close", 8, [
        "setblock {x} 79 {z} minecraft:oak_fence_gate[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
    ], [("closed", "execute if block {x} 79 {z} minecraft:oak_fence_gate[open=false] run seed")])

    _add("w272_rs_copper_bulb_toggle_on", 9, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("lit", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=true] run seed")])

    _add("w272_rs_copper_bulb_stays_lit", 10, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
    ], [("stays", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=false] run seed")])

    _add("w272_rs_copper_bulb_toggle_off", 11, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("off", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=false,powered=true] run seed")])

    _add("w272_rs_wire_power_15", 12, [
        "setblock {x} 79 {z} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.2,
    ], [("p14", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=14] run seed")])

    _add("w272_rs_repeater_boosts_15", 13, [
        "setblock {x} 79 {z} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        "setblock {xp2} 79 {z} minecraft:repeater[facing=west,delay=1]",
        "setblock {xp3} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p15", "execute if block {xp3} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_rs_repeater_lock", 14, [
        "setblock {x} 79 {z} minecraft:repeater[facing=west,delay=1]",
        "setblock {x} 79 {zm1} minecraft:repeater[facing=north,delay=1]",
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        0.3,
    ], [("locked", "execute if block {x} 79 {z} minecraft:repeater[locked=true] run seed")])

    _add("w272_rs_torch_invert_off", 15, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:redstone_torch[lit=true]",
        "setblock {xp1} 79 {z} minecraft:repeater[facing=east,delay=1]",
        "setblock {xp2} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("off", "execute if block {x} 80 {z} minecraft:redstone_torch[lit=false] run seed")])

    _add("w272_rs_torch_invert_on", 16, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:redstone_torch[lit=true]",
        "setblock {xp1} 79 {z} minecraft:repeater[facing=east,delay=1]",
        "setblock {xp2} 79 {z} minecraft:redstone_block",
        0.3,
        "setblock {xp2} 79 {z} minecraft:air",
        0.35,
    ], [("on", "execute if block {x} 80 {z} minecraft:redstone_torch[lit=true] run seed")])

    _add("w272_rs_wall_torch_invert", 17, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:redstone_wall_torch[facing=west,lit=true]",
        "setblock {xp1} 79 {z} minecraft:repeater[facing=east,delay=1]",
        "setblock {xp2} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("off", "execute if block {xm1} 79 {z} minecraft:redstone_wall_torch[lit=false] run seed")])

    _add("w272_rs_observer_detects_place", 18, [
        "setblock {x} 79 {z} minecraft:observer[facing=west]",
        0.25,
        "setblock {xp1} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        0.15,
        "setblock {xm1} 79 {z} minecraft:stone",
        0.35,
    ], [("toggled", "execute if block {xp1} 79 {z} minecraft:copper_bulb[lit=true] run seed")])

    _add("w272_rs_observer_detects_break", 19, [
        "setblock {xm1} 79 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:observer[facing=west]",
        0.25,
        "setblock {xp1} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        0.15,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [("toggled", "execute if block {xp1} 79 {z} minecraft:copper_bulb[lit=true] run seed")])

    _add("w272_rs_note_block_powered", 20, [
        "setblock {x} 79 {z} minecraft:note_block[powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("powered", "execute if block {x} 79 {z} minecraft:note_block[powered=true] run seed")])

    _add("w272_rs_tnt_ignites", 21, [
        "setblock {x} 79 {z} minecraft:tnt",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("ignited", "execute if block {x} 79 {z} minecraft:air if entity @e[type=minecraft:tnt,x={x},y=79,z={z},distance=..3] run seed")])

    _add("w272_rs_lever_powers_wire", 22, [
        "setblock {x} 79 {z} minecraft:lever[face=floor,powered=true]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.2,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_rs_powered_rail_on", 23, [
        "setblock {x} 79 {z} minecraft:powered_rail[powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("on", "execute if block {x} 79 {z} minecraft:powered_rail[powered=true] run seed")])

    _add("w272_rs_activator_rail_on", 24, [
        "setblock {x} 79 {z} minecraft:activator_rail[powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("on", "execute if block {x} 79 {z} minecraft:activator_rail[powered=true] run seed")])

    # =========================================================================
    # BATCH 12 (25..49): Comparator Math & Container Signal Strengths
    # =========================================================================
    _add("w272_cmp_empty_chest_0", 25, [
        "setblock {xm1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w272_cmp_chest_1_item_1", 26, [
        "setblock {xm1} 79 {z} minecraft:chest",
        "item replace block {xm1} 79 {z} container.0 with minecraft:stone 1",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w272_cmp_hopper_full_15", 27, [
        "setblock {xm1} 79 {z} minecraft:hopper[enabled=false]",
        "item replace block {xm1} 79 {z} container.0 with minecraft:stone 64",
        "item replace block {xm1} 79 {z} container.1 with minecraft:stone 64",
        "item replace block {xm1} 79 {z} container.2 with minecraft:stone 64",
        "item replace block {xm1} 79 {z} container.3 with minecraft:stone 64",
        "item replace block {xm1} 79 {z} container.4 with minecraft:stone 64",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_cmp_hopper_1_stack_3", 28, [
        "setblock {xm1} 79 {z} minecraft:hopper[enabled=false]",
        "item replace block {xm1} 79 {z} container.0 with minecraft:stone 64",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w272_cmp_barrel_1_item_1", 29, [
        "setblock {xm1} 79 {z} minecraft:barrel",
        "item replace block {xm1} 79 {z} container.0 with minecraft:diamond 1",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w272_cmp_composter_level_0", 30, [
        "setblock {xm1} 79 {z} minecraft:composter[level=0]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w272_cmp_composter_level_5", 31, [
        "setblock {xm1} 79 {z} minecraft:composter[level=5]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p5", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    _add("w272_cmp_composter_level_8", 32, [
        "setblock {xm1} 79 {z} minecraft:composter[level=8]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p8", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=8] run seed")])

    _add("w272_cmp_cauldron_water_3", 33, [
        "setblock {xm1} 79 {z} minecraft:water_cauldron[level=3]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w272_cmp_cauldron_water_1", 34, [
        "setblock {xm1} 79 {z} minecraft:water_cauldron[level=1]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w272_cmp_cauldron_lava_3", 35, [
        "setblock {xm1} 79 {z} minecraft:lava_cauldron",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p3", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w272_cmp_cauldron_empty_0", 36, [
        "setblock {xm1} 79 {z} minecraft:cauldron",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w272_cmp_cake_full_14", 37, [
        "setblock {xm1} 79 {z} minecraft:cake[bites=0]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p14", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=14] run seed")])

    _add("w272_cmp_cake_bites_3_is_8", 38, [
        "setblock {xm1} 79 {z} minecraft:cake[bites=3]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p8", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=8] run seed")])

    _add("w272_cmp_cake_bites_6_is_2", 39, [
        "setblock {xm1} 79 {z} minecraft:cake[bites=6]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p2", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w272_cmp_end_portal_frame_eye_15", 40, [
        "setblock {xm1} 79 {z} minecraft:end_portal_frame[eye=true]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_cmp_end_portal_frame_empty_0", 41, [
        "setblock {xm1} 79 {z} minecraft:end_portal_frame[eye=false]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w272_cmp_respawn_anchor_charges_2", 42, [
        "setblock {xm1} 79 {z} minecraft:respawn_anchor[charges=2]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p7", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=7] run seed")])

    _add("w272_cmp_respawn_anchor_charges_4", 43, [
        "setblock {xm1} 79 {z} minecraft:respawn_anchor[charges=4]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_cmp_copper_bulb_lit_15", 44, [
        "setblock {xm1} 79 {z} minecraft:copper_bulb[lit=true]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_cmp_copper_bulb_unlit_0", 45, [
        "setblock {xm1} 79 {z} minecraft:copper_bulb[lit=false]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w272_cmp_subtract_mode", 46, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        "setblock {x} 79 {zm2} minecraft:redstone_wire",
        "setblock {x} 79 {zm3} minecraft:redstone_wire",
        "setblock {x} 79 {zm4} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p2", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w272_cmp_compare_side_blocks", 47, [
        "setblock {xm1} 79 {z} minecraft:composter[level=5]",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w272_cmp_compare_side_passes", 48, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        "setblock {x} 79 {zm2} minecraft:redstone_wire",
        "setblock {x} 79 {zm3} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.3,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w272_cmp_furnace_1_stack_5", 49, [
        "setblock {xm1} 79 {z} minecraft:furnace",
        "item replace block {xm1} 79 {z} container.0 with minecraft:cobblestone 64",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p5", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    # =========================================================================
    # BATCH 13 (50..74): Pistons & Sticky Pistons
    # =========================================================================
    _add("w272_piston_extend_empty", 50, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("ext", "execute if block {x} 79 {z} minecraft:piston[extended=true] if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w272_piston_retract_empty", 51, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [("ret", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w272_piston_push_stone", 52, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("pushed", "execute if block {xp2} 79 {z} minecraft:gold_block if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w272_piston_leaves_stone", 53, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [("left", "execute if block {xp2} 79 {z} minecraft:gold_block if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w272_sticky_piston_pulls_stone", 54, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [("pulled", "execute if block {xp1} 79 {z} minecraft:gold_block if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w272_piston_push_3_blocks", 55, [
        "setblock {xm2} 79 {z} minecraft:piston[facing=east]",
        "setblock {xm1} 79 {z} minecraft:iron_block",
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:diamond_block",
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("pushed", "execute if block {x} 79 {z} minecraft:iron_block if block {xp1} 79 {z} minecraft:gold_block if block {xp2} 79 {z} minecraft:diamond_block run seed")])

    _add("w272_piston_blocked_obsidian", 56, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:obsidian run seed")])

    _add("w272_piston_blocked_bedrock", 57, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:bedrock",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:bedrock run seed")])

    _add("w272_piston_blocked_crying_obsidian", 58, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:crying_obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:crying_obsidian run seed")])

    _add("w272_piston_blocked_chest", 59, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:chest run seed")])

    _add("w272_piston_blocked_furnace", 60, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:furnace",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:furnace run seed")])

    _add("w272_piston_blocked_enchanting_table", 61, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:enchanting_table",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:enchanting_table run seed")])

    _add("w272_piston_blocked_end_portal_frame", 62, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:end_portal_frame",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] if block {xp1} 79 {z} minecraft:end_portal_frame run seed")])

    _add("w272_piston_breaks_torch", 63, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("broke", "execute if block {xp1} 79 {z} minecraft:piston_head if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w272_piston_breaks_flower", 64, [
        "setblock {xp1} 78 {z} minecraft:dirt",
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:poppy",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("broke", "execute if block {xp1} 79 {z} minecraft:piston_head if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w272_piston_breaks_lever", 65, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:lever[face=floor]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("broke", "execute if block {xp1} 79 {z} minecraft:piston_head if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w272_piston_breaks_melon", 66, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:melon",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("broke", "execute if block {xp1} 79 {z} minecraft:piston_head if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w272_piston_breaks_pumpkin", 67, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:pumpkin",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("broke", "execute if block {xp1} 79 {z} minecraft:piston_head if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w272_piston_glazed_terracotta_push", 68, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:red_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [("no_pull", "execute if block {xp2} 79 {z} minecraft:red_glazed_terracotta if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w272_piston_slime_drags_adjacent", 69, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("dragged", "execute if block {xp2} 79 {z} minecraft:slime_block if block {xp2} 80 {z} minecraft:gold_block run seed")])

    _add("w272_piston_honey_drags_adjacent", 70, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:honey_block",
        "setblock {xp1} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("dragged", "execute if block {xp2} 79 {z} minecraft:honey_block if block {xp2} 80 {z} minecraft:gold_block run seed")])

    _add("w272_piston_slime_honey_no_stick", 71, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:honey_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("no_stick", "execute if block {xp2} 79 {z} minecraft:slime_block if block {xp1} 80 {z} minecraft:honey_block run seed")])

    _add("w272_piston_push_up", 72, [
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "setblock {x} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.3,
    ], [("up", "execute if block {x} 81 {z} minecraft:gold_block if block {x} 80 {z} minecraft:piston_head run seed")])

    _add("w272_piston_push_north", 73, [
        "setblock {x} 79 {z} minecraft:piston[facing=north]",
        "setblock {x} 79 {zm1} minecraft:gold_block",
        "setblock {x} 79 {zp1} minecraft:redstone_block",
        0.3,
    ], [("north", "execute if block {x} 79 {zm2} minecraft:gold_block if block {x} 79 {zm1} minecraft:piston_head run seed")])

    _add("w272_piston_push_12_ok", 74, [
        "fill {xm4} 78 {zm1} {xp4} 78 {zp1} minecraft:stone",
        "fill {x} 79 {z} {x} 90 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "fill {x} 80 {z} {x} 91 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("ok12", "execute if block {x} 92 {z} minecraft:gold_block if block {x} 80 {z} minecraft:piston_head run seed")],
    cleanup_cmds=["fill {x} 79 {z} {x} 93 {z} minecraft:air"])

    # =========================================================================
    # BATCH 14 (75..99): Fluids, Lava+Water, Concrete, Waterlogging, Sponge
    # =========================================================================
    _add("w272_fluid_lava_water_obsidian", 75, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {x} 79 {z} minecraft:lava[level=0]",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("obs", "execute if block {x} 79 {z} minecraft:obsidian run seed")])

    _add("w272_fluid_lava_water_cobble", 76, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        "setblock {x} 79 {z} minecraft:air",
        1.7,
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("cobble", "execute if block {x} 79 {z} minecraft:cobblestone run seed")])

    _add("w272_fluid_water_concrete_powder", 77, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:blue_concrete_powder",
        0.3,
    ], [("hardened", "execute if block {x} 79 {z} minecraft:blue_concrete run seed")])

    _add("w272_fluid_sponge_absorbs_water", 78, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sponge",
        0.3,
    ], [("wet", "execute if block {x} 79 {z} minecraft:wet_sponge if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w272_fluid_lava_basalt_generator", 79, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {x} 78 {z} minecraft:soul_soil",
        "setblock {xp1} 79 {z} minecraft:blue_ice",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        "setblock {x} 79 {z} minecraft:air",
        1.2,
    ], [("basalt", "execute if block {x} 79 {z} minecraft:basalt run seed")])

    _add("w272_fluid_water_washes_torch", 80, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:torch",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_wire", 81, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_repeater", 82, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:repeater",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_comparator", 83, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:comparator",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_lever", 84, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:lever[face=floor]",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_button", 85, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:stone_button[face=floor]",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_carpet", 86, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:white_carpet",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_water_washes_flower", 87, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {x} 78 {z} minecraft:dirt",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:poppy",
        0.5,
    ], [("washed", "execute if block {x} 79 {z} minecraft:water run seed")])

    _add("w272_fluid_infinite_water_source", 88, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.6,
    ], [("source", "execute if block {x} 79 {z} minecraft:water[level=0] run seed")])

    _add("w272_fluid_water_drains_when_removed", 89, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:air",
        0.4,
        "setblock {xm1} 79 {z} minecraft:air",
        0.8,
    ], [("drained", "execute if block {x} 79 {z} minecraft:air run seed")])

    # Waterlogging state preservation & checks
    _wlog_blocks = [
        (90, "w272_wlog_stairs",     "minecraft:oak_stairs[waterlogged=true]"),
        (91, "w272_wlog_slab",       "minecraft:stone_slab[waterlogged=true]"),
        (92, "w272_wlog_fence",      "minecraft:oak_fence[waterlogged=true]"),
        (93, "w272_wlog_trapdoor",   "minecraft:oak_trapdoor[waterlogged=true]"),
        (94, "w272_wlog_chest",      "minecraft:chest[waterlogged=true]"),
        (95, "w272_wlog_iron_bars",  "minecraft:iron_bars[waterlogged=true]"),
        (96, "w272_wlog_glass_pane", "minecraft:glass_pane[waterlogged=true]"),
        (97, "w272_wlog_lantern",    "minecraft:lantern[waterlogged=true]"),
        (98, "w272_wlog_chain",      "minecraft:chain[waterlogged=true]"),
        (99, "w272_wlog_sign",       "minecraft:oak_sign[waterlogged=true]"),
    ]
    for i, bname, bstate in _wlog_blocks:
        _add(bname, i, [
            "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:stone",
            f"setblock {{x}} 79 {{z}} {bstate}",
            0.2,
        ], [("wlog", f"execute if block {{x}} 79 {{z}} {bstate} run seed")])

    # =========================================================================
    # BATCH 15 (100..124): Gravity Blocks & Support-Loss Cascades
    # =========================================================================
    _add("w272_grav_sand_falls", 100, [
        "setblock {x} 82 {z} minecraft:sand",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:sand if block {x} 82 {z} minecraft:air run seed")])

    _add("w272_grav_gravel_falls", 101, [
        "setblock {x} 82 {z} minecraft:gravel",
        0.85,
    ], [("landed", "execute if block {x} 79 {z} minecraft:gravel if block {x} 82 {z} minecraft:air run seed")])

    _add("w272_grav_red_sand_falls", 102, [
        "setblock {x} 82 {z} minecraft:red_sand",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:red_sand if block {x} 82 {z} minecraft:air run seed")])

    _add("w272_grav_anvil_falls", 103, [
        "setblock {x} 82 {z} minecraft:anvil",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:anvil if block {x} 82 {z} minecraft:air run seed")])

    _add("w272_grav_concrete_powder_falls", 104, [
        "setblock {x} 82 {z} minecraft:red_concrete_powder",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:red_concrete_powder if block {x} 82 {z} minecraft:air run seed")])

    _add("w272_grav_sand_breaks_on_torch", 105, [
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {x} 82 {z} minecraft:sand",
        0.7,
    ], [("broken", "execute if block {x} 79 {z} minecraft:torch if block {x} 80 {z} minecraft:air run seed")])

    _add("w272_grav_sand_breaks_on_slab", 106, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=bottom]",
        "setblock {x} 82 {z} minecraft:sand",
        0.7,
    ], [("broken", "execute if block {x} 79 {z} minecraft:stone_slab[type=bottom] if block {x} 80 {z} minecraft:air run seed")])

    _add("w272_grav_sand_lands_on_top_slab", 107, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=top]",
        "setblock {x} 82 {z} minecraft:sand",
        0.6,
    ], [("landed", "execute if block {x} 80 {z} minecraft:sand run seed")])

    _add("w272_grav_sand_into_water_concrete", 108, [
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:stone",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {x} 82 {z} minecraft:yellow_concrete_powder",
        0.7,
    ], [("solid", "execute if block {x} 79 {z} minecraft:yellow_concrete run seed")])

    _add("w272_grav_stack_2_sand", 109, [
        "setblock {x} 82 {z} minecraft:sand",
        "setblock {x} 83 {z} minecraft:sand",
        0.8,
    ], [("both", "execute if block {x} 79 {z} minecraft:sand if block {x} 80 {z} minecraft:sand run seed")])

    # Support loss when supporting block is removed
    _sup_floor = [
        (110, "w272_sup_torch_floor",          "minecraft:torch"),
        (111, "w272_sup_redstone_wire",        "minecraft:redstone_wire"),
        (112, "w272_sup_repeater",             "minecraft:repeater"),
        (113, "w272_sup_comparator",           "minecraft:comparator"),
        (114, "w272_sup_lever_floor",          "minecraft:lever[face=floor]"),
        (115, "w272_sup_button_floor",         "minecraft:stone_button[face=floor]"),
        (116, "w272_sup_rail",                 "minecraft:rail"),
        (117, "w272_sup_carpet",               "minecraft:red_carpet"),
        (118, "w272_sup_pressure_plate",       "minecraft:stone_pressure_plate"),
        (119, "w272_sup_snow",                 "minecraft:snow[layers=1]"),
        (120, "w272_sup_lantern_floor",        "minecraft:lantern[hanging=false]"),
        (121, "w272_sup_door_lower",           "minecraft:oak_door[half=lower]"),
    ]
    for i, sname, bstate in _sup_floor:
        _add(sname, i, [
            "setblock {x} 80 {z} minecraft:stone",
            f"setblock {{x}} 81 {{z}} {bstate}",
            "setblock {x} 80 {z} minecraft:air",
            0.25,
        ], [("popped", "execute if block {x} 81 {z} minecraft:air run seed")])

    _add("w272_sup_wall_torch", 122, [
        "setblock {x} 80 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:wall_torch[facing=east]",
        "setblock {x} 80 {z} minecraft:air",
        0.25,
    ], [("popped", "execute if block {xp1} 80 {z} minecraft:air run seed")])

    _add("w272_sup_hanging_lantern", 123, [
        "setblock {x} 82 {z} minecraft:stone",
        "setblock {x} 81 {z} minecraft:lantern[hanging=true]",
        "setblock {x} 82 {z} minecraft:air",
        0.25,
    ], [("popped", "execute if block {x} 81 {z} minecraft:air run seed")])

    _add("w272_sup_cactus_adjacent", 124, [
        "setblock {x} 79 {z} minecraft:sand",
        "setblock {x} 80 {z} minecraft:cactus",
        "setblock {xp1} 80 {z} minecraft:stone",
        0.3,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    # =========================================================================
    # BATCH 16 (125..149): Hoppers, Droppers, Dispensers & Containers
    # =========================================================================
    _add("w272_hop_pulls_from_chest", 125, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:chest",
        "item replace block {x} 80 {z} container.0 with minecraft:diamond 1",
        0.7,
    ], [("pulled", "execute if data block {x} 79 {z} Items[0] run seed")])

    _add("w272_hop_pushes_to_chest", 126, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 1",
        0.7,
    ], [("pushed", "execute if data block {xp1} 79 {z} Items[0] run seed")])

    _add("w272_hop_locked_no_pull", 127, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:chest",
        "item replace block {x} 80 {z} container.0 with minecraft:diamond 1",
        0.6,
    ], [("locked", "execute unless data block {x} 79 {z} Items[0] if data block {x} 80 {z} Items[0] run seed")])

    _add("w272_hop_locked_no_push", 128, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 1",
        0.6,
    ], [("locked", "execute unless data block {xp1} 79 {z} Items[0] if data block {x} 79 {z} Items[0] run seed")])

    _add("w272_hop_picks_up_dropped_item", 129, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "summon minecraft:item {xc} 80.5 {zc} {{Item:{{id:\"minecraft:gold_ingot\",count:1}}}}",
        0.7,
    ], [("picked", "execute if data block {x} 79 {z} Items[0] run seed")])

    _add("w272_hop_chain_2_hoppers", 130, [
        "setblock {xp2} 79 {z} minecraft:chest",
        "setblock {xp1} 79 {z} minecraft:hopper[facing=east]",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:iron_ingot 1",
        1.1,
    ], [("arrived", "execute if data block {xp2} 79 {z} Items[0] run seed")])

    _add("w272_hop_pushes_down_to_barrel", 131, [
        "setblock {x} 79 {z} minecraft:barrel",
        "setblock {x} 80 {z} minecraft:hopper[facing=down]",
        "item replace block {x} 80 {z} container.0 with minecraft:coal 1",
        0.7,
    ], [("in_barrel", "execute if data block {x} 79 {z} Items[0] run seed")])

    _add("w272_dropper_transfers_to_chest", 132, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:stick 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("transferred", "execute if data block {xp1} 79 {z} Items[0] unless data block {x} 79 {z} Items[0] run seed")])

    _add("w272_dropper_spawns_item_entity", 133, [
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:apple 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("dropped", "execute unless data block {x} 79 {z} Items[0] if entity @e[type=minecraft:item,x={xp1},y=79,z={z},distance=..4] run seed")])

    _add("w272_dispenser_places_water", 134, [
        "fill {x} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:water_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("water", "execute if block {xp1} 79 {z} minecraft:water[level=0] run seed")])

    _add("w272_dispenser_picks_up_water", 135, [
        "fill {x} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("picked", "execute if block {xp1} 79 {z} minecraft:air if data block {x} 79 {z} Items[{{id:\"minecraft:water_bucket\"}}] run seed")])

    _add("w272_dispenser_ignites_tnt", 136, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:tnt 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("tnt", "execute unless data block {x} 79 {z} Items[0] if entity @e[type=minecraft:tnt,x={xp1},y=79,z={z},distance=..4] run seed")])

    _add("w272_dispenser_flint_lights_fire", 137, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:flint_and_steel 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("fire", "execute if block {xp1} 79 {z} minecraft:fire run seed")])

    _add("w272_dispenser_shoots_arrow", 138, [
        "setblock {xp3} 79 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:arrow 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("arrow", "execute unless data block {x} 79 {z} Items[0] if entity @e[type=minecraft:arrow,x={xp2},y=79,z={z},distance=..4] run seed")])

    _add("w272_dispenser_places_shulker", 139, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:red_shulker_box 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("placed", "execute if block {xp1} 79 {z} minecraft:red_shulker_box run seed")])

    _add("w272_container_chest_custom_name", 140, [
        "setblock {x} 79 {z} minecraft:chest{{CustomName:'\"Vault\"'}}",
    ], [("named", "execute if data block {x} 79 {z} CustomName run seed")])

    _add("w272_container_barrel_item_count", 141, [
        "setblock {x} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.5 with minecraft:diamond 12",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{Slot:5b,id:\"minecraft:diamond\",count:12}}] run seed")])

    _add("w272_container_shulker_item", 142, [
        "setblock {x} 79 {z} minecraft:blue_shulker_box",
        "item replace block {x} 79 {z} container.0 with minecraft:emerald 7",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:emerald\",count:7}}] run seed")])

    _add("w272_container_furnace_slots", 143, [
        "setblock {x} 79 {z} minecraft:furnace",
        "item replace block {x} 79 {z} container.0 with minecraft:raw_iron 4",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 2",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{Slot:0b,id:\"minecraft:raw_iron\"}}] if data block {x} 79 {z} Items[{{Slot:1b,id:\"minecraft:coal\"}}] run seed")])

    _add("w272_container_smoker_slots", 144, [
        "setblock {x} 79 {z} minecraft:smoker",
        "item replace block {x} 79 {z} container.0 with minecraft:beef 3",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:beef\",count:3}}] run seed")])

    _add("w272_container_blast_furnace_slots", 145, [
        "setblock {x} 79 {z} minecraft:blast_furnace",
        "item replace block {x} 79 {z} container.0 with minecraft:raw_gold 5",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:raw_gold\",count:5}}] run seed")])

    _add("w272_container_brewing_stand_slots", 146, [
        "setblock {x} 79 {z} minecraft:brewing_stand",
        "item replace block {x} 79 {z} container.3 with minecraft:nether_wart 2",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{Slot:3b,id:\"minecraft:nether_wart\",count:2}}] run seed")])

    _add("w272_container_trapped_chest_item", 147, [
        "setblock {x} 79 {z} minecraft:trapped_chest",
        "item replace block {x} 79 {z} container.0 with minecraft:gold_nugget 9",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:gold_nugget\",count:9}}] run seed")])

    _add("w272_container_chiseled_bookshelf", 148, [
        "setblock {x} 79 {z} minecraft:chiseled_bookshelf",
        "item replace block {x} 79 {z} container.0 with minecraft:book 1",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:book\"}}] run seed")])

    _add("w272_container_hopper_item_replace", 149, [
        "setblock {x} 79 {z} minecraft:hopper[enabled=false]",
        "item replace block {x} 79 {z} container.2 with minecraft:redstone 16",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:redstone\",count:16}}] run seed")])

    # =========================================================================
    # BATCH 17 (150..174): World & Block Commands
    # =========================================================================
    _add("w272_cmd_fill_keep", 150, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:iron_block keep",
    ], [("ok", "execute if block {xm1} 79 {z} minecraft:iron_block if block {x} 79 {z} minecraft:gold_block if block {xp1} 79 {z} minecraft:iron_block run seed")])

    _add("w272_cmd_fill_replace_filter", 151, [
        "setblock {xm1} 79 {z} minecraft:dirt",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:dirt",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:dirt",
    ], [("ok", "execute if block {xm1} 79 {z} minecraft:gold_block if block {x} 79 {z} minecraft:stone if block {xp1} 79 {z} minecraft:gold_block run seed")])

    _add("w272_cmd_fill_hollow", 152, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone hollow",
    ], [("ok", "execute if block {x} 80 {z} minecraft:air if block {x} 79 {z} minecraft:stone if block {x} 81 {z} minecraft:stone run seed")])

    _add("w272_cmd_fill_outline", 153, [
        "setblock {x} 80 {z} minecraft:gold_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone outline",
    ], [("ok", "execute if block {x} 80 {z} minecraft:gold_block if block {x} 79 {z} minecraft:stone if block {x} 81 {z} minecraft:stone run seed")])

    _add("w272_cmd_fill_destroy", 154, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "fill {x} 79 {z} {x} 79 {z} minecraft:iron_block destroy",
    ], [("ok", "execute if block {x} 79 {z} minecraft:iron_block if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..3] run seed")])

    _add("w272_cmd_setblock_keep_air", 155, [
        "setblock {x} 79 {z} minecraft:gold_block keep",
    ], [("ok", "execute if block {x} 79 {z} minecraft:gold_block run seed")])

    _add("w272_cmd_setblock_keep_occupied_fails", 156, [
        "scoreboard objectives add w272s dummy",
        "setblock {x} 79 {z} minecraft:iron_block",
        "execute store success score sbk w272s run setblock {x} 79 {z} minecraft:gold_block keep",
    ], [("fail", "execute if score sbk w272s matches 0 if block {x} 79 {z} minecraft:iron_block run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_cmd_setblock_same_fails", 157, [
        "scoreboard objectives add w272s dummy",
        "setblock {x} 79 {z} minecraft:iron_block",
        "execute store success score sbs w272s run setblock {x} 79 {z} minecraft:iron_block",
    ], [("fail", "execute if score sbs w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_cmd_setblock_destroy", 158, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:diamond_block destroy",
    ], [("ok", "execute if block {x} 79 {z} minecraft:diamond_block if entity @e[type=minecraft:item,x={x},y=79,z={z},distance=..3] run seed")])

    _add("w272_cmd_clone_replace", 159, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z}",
    ], [("ok", "execute if block {xm1} 79 {z} minecraft:gold_block if block {xp1} 79 {z} minecraft:gold_block run seed")])

    _add("w272_cmd_clone_masked", 160, [
        "setblock {xm2} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:iron_block",
        "setblock {xp2} 79 {z} minecraft:diamond_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} masked",
    ], [("ok", "execute if block {xp1} 79 {z} minecraft:gold_block if block {xp2} 79 {z} minecraft:diamond_block run seed")])

    _add("w272_cmd_clone_filtered", 161, [
        "setblock {xm2} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:dirt",
        "setblock {xp1} 79 {z} minecraft:iron_block",
        "setblock {xp2} 79 {z} minecraft:diamond_block",
        "clone {xm2} 79 {z} {xm1} 79 {z} {xp1} 79 {z} filtered minecraft:gold_block",
    ], [("ok", "execute if block {xp1} 79 {z} minecraft:gold_block if block {xp2} 79 {z} minecraft:diamond_block run seed")])

    _add("w272_cmd_clone_move", 162, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "clone {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} replace move",
    ], [("ok", "execute if block {xm1} 79 {z} minecraft:air if block {xp1} 79 {z} minecraft:gold_block run seed")])

    _add("w272_cmd_clone_force_overlap", 163, [
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:iron_block",
        "clone {xm1} 79 {z} {x} 79 {z} {x} 79 {z} replace force",
    ], [("ok", "execute if block {x} 79 {z} minecraft:gold_block if block {xp1} 79 {z} minecraft:iron_block run seed")])

    _add("w272_cmd_clone_overlap_normal_fails", 164, [
        "scoreboard objectives add w272s dummy",
        "setblock {xm1} 79 {z} minecraft:gold_block",
        "setblock {x} 79 {z} minecraft:iron_block",
        "execute store success score co w272s run clone {xm1} 79 {z} {x} 79 {z} {x} 79 {z} replace normal",
    ], [("fail", "execute if score co w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_cmd_worldborder_set_get", 165, [
        "scoreboard objectives add w272s dummy",
        "worldborder set 50000000",
        "execute store result score wb w272s run worldborder get",
    ], [("ok", "execute if score wb w272s matches 50000000 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w272s"])

    _add("w272_cmd_worldborder_add", 166, [
        "scoreboard objectives add w272s dummy",
        "worldborder set 40000000",
        "worldborder add 1000000",
        "execute store result score wb w272s run worldborder get",
    ], [("ok", "execute if score wb w272s matches 41000000 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w272s"])

    _add("w272_cmd_worldborder_same_fails", 167, [
        "scoreboard objectives add w272s dummy",
        "worldborder set 50000000",
        "execute store success score wbs w272s run worldborder set 50000000",
    ], [("fail", "execute if score wbs w272s matches 0 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w272s"])

    _add("w272_cmd_gamerule_bool_query", 168, [
        "scoreboard objectives add w272s dummy",
        "gamerule keepInventory true",
        "execute store result score gr w272s run gamerule keepInventory",
    ], [("ok", "execute if score gr w272s matches 1 run seed")],
    cleanup_cmds=["gamerule keepInventory false", "scoreboard objectives remove w272s"])

    _add("w272_cmd_gamerule_int_query", 169, [
        "scoreboard objectives add w272s dummy",
        "gamerule randomTickSpeed 7",
        "execute store result score gr w272s run gamerule randomTickSpeed",
    ], [("ok", "execute if score gr w272s matches 7 run seed")],
    cleanup_cmds=["gamerule randomTickSpeed 3", "scoreboard objectives remove w272s"])

    _add("w272_cmd_time_set_query_daytime", 170, [
        "scoreboard objectives add w272s dummy",
        "gamerule doDaylightCycle false",
        "time set 6000",
        "execute store result score tm w272s run time query daytime",
    ], [("ok", "execute if score tm w272s matches 6000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w272s"])

    _add("w272_cmd_time_add", 171, [
        "scoreboard objectives add w272s dummy",
        "gamerule doDaylightCycle false",
        "time set 1000",
        "time add 500",
        "execute store result score tm w272s run time query daytime",
    ], [("ok", "execute if score tm w272s matches 1500 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w272s"])

    _add("w272_cmd_time_set_midnight", 172, [
        "scoreboard objectives add w272s dummy",
        "gamerule doDaylightCycle false",
        "time set midnight",
        "execute store result score tm w272s run time query daytime",
    ], [("ok", "execute if score tm w272s matches 18000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "time set day", "scoreboard objectives remove w272s"])

    _add("w272_cmd_time_set_noon", 173, [
        "scoreboard objectives add w272s dummy",
        "gamerule doDaylightCycle false",
        "time set noon",
        "execute store result score tm w272s run time query daytime",
    ], [("ok", "execute if score tm w272s matches 6000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w272s"])

    _add("w272_cmd_fill_count_result", 174, [
        "scoreboard objectives add w272s dummy",
        "execute store result score fc w272s run fill {xm1} 79 {z} {xp1} 79 {z} minecraft:gold_block",
    ], [("c3", "execute if score fc w272s matches 3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    # =========================================================================
    # BATCH 18 (175..199): Mob NBT, Variants, ArmorStand Flags & /attribute
    # =========================================================================
    _add("w272_mob_sheep_color", 175, [
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Color:14b,Tags:[\"w272m\"]}}",
    ], [("red", "execute if entity @e[tag=w272m,nbt={{Color:14b}}] run seed")])

    _add("w272_mob_sheep_sheared", 176, [
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Sheared:1b,Tags:[\"w272m\"]}}",
    ], [("sh", "execute if entity @e[tag=w272m,nbt={{Sheared:1b}}] run seed")])

    _add("w272_mob_villager_data", 177, [
        "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,VillagerData:{{profession:\"minecraft:librarian\",level:3,type:\"minecraft:taiga\"}},Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{VillagerData:{{profession:\"minecraft:librarian\",level:3,type:\"minecraft:taiga\"}}}}] run seed")])

    _add("w272_mob_slime_size", 178, [
        "summon minecraft:slime {xc} 79 {zc} {{NoAI:1b,Size:3,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{Size:3}}] run seed")])

    _add("w272_mob_creeper_powered", 179, [
        "summon minecraft:creeper {xc} 79 {zc} {{NoAI:1b,powered:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{powered:1b}}] run seed")])

    _add("w272_mob_pig_saddle", 180, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Saddle:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{Saddle:1b}}] run seed")])

    _add("w272_mob_cow_baby", 181, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:cow {xc} 79 {zc} {{NoAI:1b,Age:-24000,Tags:[\"w272m\"]}}",
        "execute store result score age w272s run data get entity @e[tag=w272m,limit=1] Age",
    ], [("ok", "execute if score age w272s matches ..-23000 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_mob_wolf_tamed_collar", 182, [
        "summon minecraft:wolf {xc} 79 {zc} {{NoAI:1b,CollarColor:11b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{CollarColor:11b}}] run seed")])

    _add("w272_mob_axolotl_variant", 183, [
        "summon minecraft:axolotl {xc} 79 {zc} {{NoAI:1b,Variant:4,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{Variant:4}}] run seed")])

    _add("w272_mob_frog_variant", 184, [
        "summon minecraft:frog {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:cold\",Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{variant:\"minecraft:cold\"}}] run seed")])

    _add("w272_mob_rabbit_type", 185, [
        "summon minecraft:rabbit {xc} 79 {zc} {{NoAI:1b,RabbitType:3,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{RabbitType:3}}] run seed")])

    _add("w272_mob_parrot_variant", 186, [
        "summon minecraft:parrot {xc} 79 {zc} {{NoAI:1b,Variant:2,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{Variant:2}}] run seed")])

    _add("w272_mob_cat_variant", 187, [
        "summon minecraft:cat {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:calico\",Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{variant:\"minecraft:calico\"}}] run seed")])

    _add("w272_mob_armor_stand_flags", 188, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Invisible:1b,Small:1b,ShowArms:1b,Marker:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{NoGravity:1b,Invisible:1b,Small:1b,ShowArms:1b,Marker:1b}}] run seed")])

    _add("w272_mob_silent_invuln_glowing", 189, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Silent:1b,Invulnerable:1b,Glowing:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{Silent:1b,Invulnerable:1b,Glowing:1b}}] run seed")])

    _add("w272_mob_custom_name", 190, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,CustomName:'\"Babe\"',CustomNameVisible:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,name=Babe,nbt={{CustomNameVisible:1b}}] run seed")])

    _add("w272_mob_zombie_baby_roof", 191, [
        "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,IsBaby:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{IsBaby:1b}}] run seed")])

    _add("w272_mob_persistence_required", 192, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,PersistenceRequired:1b,Tags:[\"w272m\"]}}",
    ], [("ok", "execute if entity @e[tag=w272m,nbt={{PersistenceRequired:1b}}] run seed")])

    _add("w272_attr_base_set_get", 193, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health base set 42",
        "execute store result score ah w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.max_health base get",
    ], [("ok", "execute if score ah w272s matches 42 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_attr_modifier_add_value", 194, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health base set 20",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:bonus 10 add_value",
        "execute store result score ah w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score ah w272s matches 30 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_attr_modifier_mult_base", 195, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health base set 20",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:mb 0.5 add_multiplied_base",
        "execute store result score ah w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score ah w272s matches 30 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_attr_modifier_mult_total", 196, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health base set 20",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:b 10 add_value",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:mt 1.0 add_multiplied_total",
        "execute store result score ah w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score ah w272s matches 60 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_attr_modifier_remove", 197, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health base set 20",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:b 10 add_value",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier remove w272:b",
        "execute store result score ah w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score ah w272s matches 20 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_attr_modifier_dup_fails", 198, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:d 5 add_value",
        "execute store success score ok w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.max_health modifier add w272:d 5 add_value",
    ], [("fail", "execute if score ok w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_attr_scale_get", 199, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272a\"]}}",
        "attribute @e[tag=w272a,limit=1] minecraft:generic.scale base set 2.5",
        "execute store result score sc w272s run attribute @e[tag=w272a,limit=1] minecraft:generic.scale get 10",
    ], [("ok", "execute if score sc w272s matches 25 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    # =========================================================================
    # BATCH 19 (200..224): Advanced Selectors & Coordinates
    # =========================================================================
    _add("w272_sel_dx_dy_dz_inside", 200, [
        "summon minecraft:armor_stand {xc} 79.5 {zc} {{NoGravity:1b,Tags:[\"w272sel\"]}}",
    ], [("in", "execute if entity @e[tag=w272sel,x={x},y=79,z={z},dx=1,dy=1,dz=1] run seed")])

    _add("w272_sel_dx_dy_dz_outside", 201, [
        "summon minecraft:armor_stand {xp3c} 79.5 {zc} {{NoGravity:1b,Tags:[\"w272sel\"]}}",
    ], [("out", "execute unless entity @e[tag=w272sel,x={x},y=79,z={z},dx=1,dy=1,dz=1] run seed")])

    _add("w272_sel_sort_nearest", 202, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\",\"near\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\",\"far\"]}}",
    ], [("near", "execute positioned {x} 79 {z} if entity @e[tag=w272s,sort=nearest,limit=1,tag=near] run seed")])

    _add("w272_sel_sort_furthest", 203, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\",\"near\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\",\"far\"]}}",
    ], [("far", "execute positioned {x} 79 {z} if entity @e[tag=w272s,sort=furthest,limit=1,tag=far] run seed")])

    _add("w272_sel_scores_range", 204, [
        "scoreboard objectives add w272sc dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\"]}}",
        "scoreboard players set @e[tag=w272s] w272sc 15",
    ], [("ok", "execute if entity @e[tag=w272s,scores={{w272sc=10..20}}] unless entity @e[tag=w272s,scores={{w272sc=21..}}] run seed")],
    cleanup_cmds=["scoreboard objectives remove w272sc"])

    _add("w272_sel_negated_tag", 205, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\",\"keep\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\",\"skip\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,tag=!skip,tag=keep] unless entity @e[tag=w272s,tag=!keep,tag=!skip] run seed")])

    _add("w272_sel_negated_type", 206, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
        "summon minecraft:cow {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=!minecraft:pig] unless entity @e[tag=w272s,type=!minecraft:pig,type=!minecraft:cow] run seed")])

    _add("w272_sel_negated_name", 207, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,CustomName:'\"Alpha\"',Tags:[\"w272s\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,CustomName:'\"Beta\"',Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,name=!Alpha] unless entity @e[tag=w272s,name=!Alpha,name=!Beta] run seed")])

    _add("w272_sel_entity_tag_skeletons", 208, [
        "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
        "summon minecraft:stray {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=#minecraft:skeletons] run seed")])

    _add("w272_sel_entity_tag_zombies", 209, [
        "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
        "summon minecraft:husk {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=#minecraft:zombies] run seed")])

    _add("w272_sel_entity_tag_undead", 210, [
        "fill {xm1} 82 {zm1} {xp1} 82 {zp1} minecraft:stone",
        "summon minecraft:drowned {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=#minecraft:undead] run seed")])

    _add("w272_sel_entity_tag_arthropod", 211, [
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=#minecraft:arthropod] run seed")])

    _add("w272_sel_entity_tag_illager", 212, [
        "summon minecraft:pillager {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=#minecraft:illager] run seed")])

    _add("w272_sel_entity_tag_raiders", 213, [
        "summon minecraft:vindicator {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=#minecraft:raiders] run seed")])

    _add("w272_sel_entity_tag_negated", 214, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,type=!#minecraft:undead] run seed")])

    _add("w272_sel_gamemode_creative", 215, [
        "gamemode creative {bot}",
    ], [("ok", "execute if entity @a[name={bot},gamemode=creative] unless entity @a[name={bot},gamemode=survival] run seed")])

    _add("w272_sel_gamemode_negated", 216, [
        "gamemode creative {bot}",
    ], [("ok", "execute if entity @a[name={bot},gamemode=!survival] run seed")])

    _add("w272_sel_level_range", 217, [
        "xp set {bot} 12 levels",
    ], [("ok", "execute if entity @a[name={bot},level=10..15] unless entity @a[name={bot},level=20..] run seed")],
    cleanup_cmds=["xp set {bot} 0 levels"])

    _add("w272_sel_team_filter", 218, [
        "team add w272t",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\"]}}",
        "team join w272t @e[tag=w272s]",
    ], [("ok", "execute if entity @e[tag=w272s,team=w272t] unless entity @e[tag=w272s,team=] run seed")],
    cleanup_cmds=["team remove w272t"])

    _add("w272_sel_team_empty_filter", 219, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,team=] run seed")])

    _add("w272_sel_local_caret_forward", 220, [
        "execute positioned {x} 79 {z} rotated 0 0 run setblock ^ ^ ^2 minecraft:gold_block",
    ], [("ok", "execute if block {x} 79 {zp2} minecraft:gold_block run seed")])

    _add("w272_sel_local_caret_left", 221, [
        "execute positioned {x} 79 {z} rotated 0 0 run setblock ^2 ^ ^ minecraft:gold_block",
    ], [("ok", "execute if block {xp2} 79 {z} minecraft:gold_block run seed")])

    _add("w272_sel_local_caret_up", 222, [
        "execute positioned {x} 79 {z} rotated 0 0 run setblock ^ ^2 ^ minecraft:gold_block",
    ], [("ok", "execute if block {x} 81 {z} minecraft:gold_block run seed")])

    _add("w272_sel_y_rotation_range", 223, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[90.0f,0.0f],Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,y_rotation=80..100] unless entity @e[tag=w272s,y_rotation=-10..10] run seed")])

    _add("w272_sel_x_rotation_range", 224, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[0.0f,45.0f],Tags:[\"w272s\"]}}",
    ], [("ok", "execute if entity @e[tag=w272s,x_rotation=40..50] unless entity @e[tag=w272s,x_rotation=-10..10] run seed")])

    # =========================================================================
    # BATCH 20 (225..249): Misc Commands (/tag, /team, /return, /random, /ride, /tp, /tick)
    # =========================================================================
    _add("w272_tag_add_dup_fails", 225, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272t\"]}}",
        "tag @e[tag=w272t] add alpha",
        "execute store success score ok w272s run tag @e[tag=w272t] add alpha",
    ], [("fail", "execute if score ok w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_tag_remove_missing_fails", 226, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272t\"]}}",
        "execute store success score ok w272s run tag @e[tag=w272t] remove nope",
    ], [("fail", "execute if score ok w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_tag_list_count", 227, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272t\",\"t1\",\"t2\"]}}",
        "execute store result score cnt w272s run tag @e[tag=w272t] list",
    ], [("c3", "execute if score cnt w272s matches 3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_team_dup_add_fails", 228, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "execute store success score ok w272s run team add w272tm",
    ], [("fail", "execute if score ok w272s matches 0 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_team_remove_missing_fails", 229, [
        "scoreboard objectives add w272s dummy",
        "execute store success score ok w272s run team remove w272_no_such_team",
    ], [("fail", "execute if score ok w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_team_modify_color", 230, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "execute store success score ok w272s run team modify w272tm color gold",
    ], [("ok", "execute if score ok w272s matches 1 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_team_modify_friendly_fire", 231, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "execute store success score ok w272s run team modify w272tm friendlyFire false",
    ], [("ok", "execute if score ok w272s matches 1 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_team_modify_collision", 232, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "execute store success score ok w272s run team modify w272tm collisionRule never",
    ], [("ok", "execute if score ok w272s matches 1 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_team_modify_nametag", 233, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "execute store success score ok w272s run team modify w272tm nametagVisibility hideForOtherTeams",
    ], [("ok", "execute if score ok w272s matches 1 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_team_modify_prefix_suffix", 234, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "execute store success score p w272s run team modify w272tm prefix \"[P] \"",
        "execute store success score s w272s run team modify w272tm suffix \" [S]\"",
    ], [("ok", "execute if score p w272s matches 1 if score s w272s matches 1 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_team_leave_count", 235, [
        "scoreboard objectives add w272s dummy",
        "team add w272tm",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272tm\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w272tm\"]}}",
        "team join w272tm @e[tag=w272tm]",
        "execute store result score lv w272s run team leave @e[tag=w272tm]",
    ], [("c2", "execute if score lv w272s matches 2 run seed")],
    cleanup_cmds=["team remove w272tm", "scoreboard objectives remove w272s"])

    _add("w272_return_value", 236, [
        "scoreboard objectives add w272s dummy",
        "execute store result score r w272s run return 123",
    ], [("ok", "execute if score r w272s matches 123 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_return_negative", 237, [
        "scoreboard objectives add w272s dummy",
        "execute store result score r w272s run return -45",
    ], [("ok", "execute if score r w272s matches -45 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_return_fail", 238, [
        "scoreboard objectives add w272s dummy",
        "execute store success score s w272s run return fail",
    ], [("ok", "execute if score s w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_return_run_forwards", 239, [
        "scoreboard objectives add w272s dummy",
        "scoreboard players set a w272s 88",
        "execute store result score r w272s run return run scoreboard players get a w272s",
    ], [("ok", "execute if score r w272s matches 88 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_random_value_range", 240, [
        "scoreboard objectives add w272s dummy",
        "execute store result score rv w272s run random value 10..20",
    ], [("ok", "execute if score rv w272s matches 10..20 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_random_roll_range", 241, [
        "scoreboard objectives add w272s dummy",
        "execute store result score rv w272s run random roll 1..6",
    ], [("ok", "execute if score rv w272s matches 1..6 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_random_single_value", 242, [
        "scoreboard objectives add w272s dummy",
        "execute store success score rv w272s run random value 7..7",
    ], [("fail", "execute if score rv w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_ride_mount", 243, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272mount\"]}}",
        "summon minecraft:armor_stand {xp2c} 79 {zc} {{NoGravity:1b,Tags:[\"w272rider\"]}}",
        "ride @e[tag=w272rider,limit=1] mount @e[tag=w272mount,limit=1]",
    ], [("ok", "execute if data entity @e[tag=w272mount,limit=1] Passengers[0] run seed")])

    _add("w272_ride_dismount", 244, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w272mount\"]}}",
        "summon minecraft:armor_stand {xp2c} 79 {zc} {{NoGravity:1b,Tags:[\"w272rider\"]}}",
        "ride @e[tag=w272rider,limit=1] mount @e[tag=w272mount,limit=1]",
        "ride @e[tag=w272rider,limit=1] dismount",
    ], [("ok", "execute unless data entity @e[tag=w272mount,limit=1] Passengers[0] run seed")])

    _add("w272_ride_dismount_not_riding_fails", 245, [
        "scoreboard objectives add w272s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272rider\"]}}",
        "execute store success score ok w272s run ride @e[tag=w272rider,limit=1] dismount",
    ], [("fail", "execute if score ok w272s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])

    _add("w272_tp_to_entity", 246, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272a\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w272b\"]}}",
        "tp @e[tag=w272a,limit=1] @e[tag=w272b,limit=1]",
    ], [("ok", "execute positioned {xp3c} 79 {zc} if entity @e[tag=w272a,distance=..0.5] run seed")])

    _add("w272_tp_facing_coords", 247, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272a\"]}}",
        "tp @e[tag=w272a,limit=1] {xc} 79 {zc} facing {xc} 79 {zp4}",
    ], [("ok", "execute if entity @e[tag=w272a,y_rotation=-5..5] run seed")])

    _add("w272_tp_facing_east", 248, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w272a\"]}}",
        "tp @e[tag=w272a,limit=1] {xc} 79 {zc} facing {xp4} 79 {zc}",
    ], [("ok", "execute if entity @e[tag=w272a,y_rotation=-95..-85] run seed")])

    _add("w272_tick_query_ok", 249, [
        "scoreboard objectives add w272s dummy",
        "execute store success score ok w272s run tick query",
    ], [("ok", "execute if score ok w272s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w272s"])
