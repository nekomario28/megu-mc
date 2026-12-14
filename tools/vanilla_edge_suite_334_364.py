"""Waves 334-364: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios (2650 -> 2900).

Covers:
  Batch 11 (  0.. 24): Deep Redstone 1.21.1 circuits (Crafter, Copper Bulb, Lectern, Chiseled Bookshelf)
  Batch 12 ( 25.. 49): Deep Redstone propagation, strong vs weak power, wire climb/cut, repeaters, torches
  Batch 13 ( 50.. 74): Deep Pistons, Slime/Honey blocks, Glazed Terracotta, push-limit & push-reactions
  Batch 14 ( 75.. 99): Deep Fluids, Lava+Water, Basalt, Waterlogging, Sponge, Wash-away & Bubble Columns
  Batch 15 (100..124): Deep Gravity, Support-Loss, Cactus, Sugar Cane, Dripstone, Scaffolding & Vines
  Batch 16 (125..149): Deep Hoppers, Droppers, Dispensers, Composter, Cauldrons & Container Comparators
  Batch 17 (150..174): Deep Mob & Entity NBT, Variants, Age, Slime Size, VillagerData & ArmorStand flags
  Batch 18 (175..199): Deep Selectors (@n, #entity_tags, dx/dy/dz, scores, nbt, sort, limit, rotations)
  Batch 19 (200..224): Deep /damage types, /kill, /ride, /tp relative/local & /spreadplayers edge cases
  Batch 20 (225..249): Deep 1.21.1 new blocks (Copper/Tuff/Vault/Trial Spawner/Heavy Core) & /return /random /tick
"""
from __future__ import annotations

import time


def register_waves_334_364(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 334-364 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 50860 + 20 * idx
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
    # BATCH 11 (0..24): Deep Redstone 1.21.1 circuits
    # =========================================================================
    _add("w334_bulb_rising_edge_toggles_lit", 0, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("lit", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=true] run seed")])

    _add("w334_bulb_falling_edge_stays_lit", 1, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
    ], [("lit", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=true,powered=false] run seed")])

    _add("w334_bulb_second_rising_turns_off", 2, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("off", "execute if block {x} 79 {z} minecraft:copper_bulb[lit=false,powered=true] run seed")])

    _add("w334_bulb_comparator_reads_15_when_lit", 3, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=true,powered=false]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_bulb_comparator_reads_0_when_unlit", 4, [
        "setblock {x} 79 {z} minecraft:copper_bulb[lit=false,powered=true]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_crafter_powered_triggers", 5, [
        "setblock {x} 79 {z} minecraft:crafter[orientation=north_up,triggered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("trig", "execute if block {x} 79 {z} minecraft:crafter[triggered=true] run seed")])

    _add("w334_crafter_unpowered_clears_triggered", 6, [
        "setblock {x} 79 {z} minecraft:crafter[orientation=north_up,triggered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xp1} 79 {z} minecraft:air",
        0.2,
    ], [("off", "execute if block {x} 79 {z} minecraft:crafter[triggered=false] run seed")])

    _add("w334_crafter_comparator_disabled_slots", 7, [
        "setblock {x} 79 {z} minecraft:crafter{{disabled_slots:[I;0,1,2]}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p3", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w334_crafter_comparator_occupied_slots", 8, [
        "setblock {x} 79 {z} minecraft:crafter",
        "item replace block {x} 79 {z} container.0 with minecraft:stick 1",
        "item replace block {x} 79 {z} container.1 with minecraft:stick 1",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p2", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w334_crafter_comparator_mixed_slots", 9, [
        "setblock {x} 79 {z} minecraft:crafter{{disabled_slots:[I;4,5,6,7]}}",
        "item replace block {x} 79 {z} container.0 with minecraft:iron_ingot 1",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    _add("w334_chiseled_bookshelf_comparator_slot", 10, [
        "setblock {x} 79 {z} minecraft:chiseled_bookshelf{{last_interacted_slot:3}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p4", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=4] run seed")])

    _add("w334_chiseled_bookshelf_comparator_none", 11, [
        "setblock {x} 79 {z} minecraft:chiseled_bookshelf{{last_interacted_slot:-1}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_lectern_empty_comparator_0", 12, [
        "setblock {x} 79 {z} minecraft:lectern[has_book=false]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_lectern_single_page_book_15", 13, [
        "setblock {x} 79 {z} minecraft:lectern[has_book=true]{{Book:{{id:\"minecraft:writable_book\",count:1,components:{{\"minecraft:writable_book_content\":{{pages:[{{raw:\"p1\"}}]}}}}}},Page:0}}",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_target_redirects_wire", 14, [
        "setblock {x} 79 {z} minecraft:target",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.15,
    ], [("west_side", "execute if block {xp1} 79 {z} minecraft:redstone_wire[west=side] run seed")])

    _add("w334_redstone_lamp_powers_on", 15, [
        "setblock {x} 79 {z} minecraft:redstone_lamp[lit=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("lit", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=true] run seed")])

    _add("w334_redstone_lamp_turns_off_after_delay", 16, [
        "setblock {x} 79 {z} minecraft:redstone_lamp[lit=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.15,
        "setblock {xp1} 79 {z} minecraft:air",
        0.35,
    ], [("off", "execute if block {x} 79 {z} minecraft:redstone_lamp[lit=false] run seed")])

    _add("w334_iron_door_opens_on_power", 17, [
        "setblock {x} 79 {z} minecraft:iron_door[half=lower,open=false]",
        "setblock {x} 80 {z} minecraft:iron_door[half=upper,open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:iron_door[open=true] run seed")])

    _add("w334_iron_trapdoor_opens_on_power", 18, [
        "setblock {x} 79 {z} minecraft:iron_trapdoor[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:iron_trapdoor[open=true] run seed")])

    _add("w334_fence_gate_opens_on_power", 19, [
        "setblock {x} 79 {z} minecraft:oak_fence_gate[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:oak_fence_gate[open=true] run seed")])

    _add("w334_copper_door_opens_on_power", 20, [
        "setblock {x} 79 {z} minecraft:copper_door[half=lower,open=false]",
        "setblock {x} 80 {z} minecraft:copper_door[half=upper,open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:copper_door[open=true] run seed")])

    _add("w334_copper_trapdoor_opens_on_power", 21, [
        "setblock {x} 79 {z} minecraft:copper_trapdoor[open=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("open", "execute if block {x} 79 {z} minecraft:copper_trapdoor[open=true] run seed")])

    _add("w334_daylight_detector_noon_power", 22, [
        "gamerule doDaylightCycle false",
        "time set noon",
        "setblock {x} 79 {z} minecraft:daylight_detector[inverted=false]",
        0.25,
    ], [("gt0", "execute unless block {x} 79 {z} minecraft:daylight_detector[power=0] run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true"])

    _add("w334_daylight_detector_inverted_midnight", 23, [
        "gamerule doDaylightCycle false",
        "time set midnight",
        "setblock {x} 79 {z} minecraft:daylight_detector[inverted=true]",
        1.2,
    ], [("gt0", "execute unless block {x} 79 {z} minecraft:daylight_detector[power=0] run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true"])

    _add("w334_noteblock_powers_on_redstone", 24, [
        "setblock {x} 79 {z} minecraft:note_block[powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_block",
        0.2,
    ], [("pow", "execute if block {x} 79 {z} minecraft:note_block[powered=true] run seed")])

    # =========================================================================
    # BATCH 12 (25..49): Deep Redstone propagation, strong/weak, repeaters
    # =========================================================================
    _add("w334_rs_strong_power_through_opaque", 25, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xm1} 79 {z} minecraft:repeater[facing=west]",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_rs_weak_power_no_dust_out", 26, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_rs_glass_blocks_strong_power", 27, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "setblock {xm1} 79 {z} minecraft:repeater[facing=west]",
        "setblock {x} 79 {z} minecraft:glass",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_rs_wire_decay_4_blocks", 28, [
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        "fill {xm1} 79 {z} {xp2} 79 {z} minecraft:redstone_wire",
        0.2,
    ], [("p12", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=12] run seed")])

    _add("w334_rs_wire_climbs_step_up", 29, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:redstone_wire",
        0.2,
    ], [("p14", "execute if block {xp1} 80 {z} minecraft:redstone_wire[power=14] run seed")])

    _add("w334_rs_opaque_cuts_step_up_wire", 30, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        "setblock {x} 80 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:redstone_wire",
        0.2,
    ], [("p0", "execute if block {xp1} 80 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_rs_glass_does_not_cut_step_up", 31, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        "setblock {x} 80 {z} minecraft:glass",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:redstone_wire",
        0.2,
    ], [("p14", "execute if block {xp1} 80 {z} minecraft:redstone_wire[power=14] run seed")])

    _add("w334_rs_repeater_boosts_to_15", 32, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "setblock {xm2} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_rs_repeater_ignores_side_power", 33, [
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        0.2,
    ], [("off", "execute if block {x} 79 {z} minecraft:repeater[powered=false] run seed")])

    _add("w334_rs_repeater_locks_from_side_repeater", 34, [
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        "setblock {x} 79 {zm1} minecraft:repeater[facing=north]",
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        0.25,
    ], [("locked", "execute if block {x} 79 {z} minecraft:repeater[locked=true] run seed")])

    _add("w334_rs_repeater_locked_holds_powered", 35, [
        "setblock {x} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
        "setblock {x} 79 {zm1} minecraft:repeater[facing=north]",
        "setblock {x} 79 {zm2} minecraft:redstone_block",
        0.35,
        "setblock {xm1} 79 {z} minecraft:air",
        0.35,
    ], [("held", "execute if block {x} 79 {z} minecraft:repeater[locked=true,powered=true] run seed")])

    _add("w334_rs_torch_inverts_powered_block", 36, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:redstone_torch",
        "setblock {xm1} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("off", "execute if block {x} 80 {z} minecraft:redstone_torch[lit=false] run seed")])

    _add("w334_rs_torch_relits_when_unpowered", 37, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:redstone_torch",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {xm1} 79 {z} minecraft:air",
        0.2,
    ], [("on", "execute if block {x} 80 {z} minecraft:redstone_torch[lit=true] run seed")])

    _add("w334_rs_wall_torch_inverts", 38, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:redstone_wall_torch[facing=east]",
        "setblock {xm1} 79 {z} minecraft:repeater[facing=west]",
        "setblock {xm2} 79 {z} minecraft:redstone_block",
        0.4,
    ], [("off", "execute if block {xp1} 79 {z} minecraft:redstone_wall_torch[lit=false] run seed")])

    _add("w334_rs_torch_powers_block_above", 39, [
        "setblock {x} 79 {z} minecraft:redstone_torch",
        "setblock {x} 80 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:stone",
        "setblock {xp1} 80 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 80 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_rs_lever_on_powers_dust", 40, [
        "setblock {x} 79 {z} minecraft:lever[face=floor,powered=true]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.2,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_rs_lever_off_zero_dust", 41, [
        "setblock {x} 79 {z} minecraft:lever[face=floor,powered=false]",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.2,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_rs_comp_subtract_15_minus_13", 42, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=subtract]",
        "setblock {x} 79 {zm3} minecraft:redstone_block",
        "setblock {x} 79 {zm2} minecraft:redstone_wire",
        "setblock {x} 79 {zm1} minecraft:redstone_wire",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p1", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w334_rs_comp_compare_side_greater_zero", 43, [
        "setblock {xm3} 79 {z} minecraft:redstone_block",
        "setblock {xm2} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_rs_comp_compare_side_equal_passes", 44, [
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "setblock {x} 79 {z} minecraft:comparator[facing=west,mode=compare]",
        "setblock {x} 79 {zm1} minecraft:redstone_block",
        "setblock {xp1} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp1} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_rs_observer_detects_block_place", 45, [
        "setblock {x} 79 {z} minecraft:observer[facing=west]",
        0.25,
        "setblock {xp1} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        0.15,
        "setblock {xm1} 79 {z} minecraft:stone",
        0.3,
    ], [("lit", "execute if block {xp1} 79 {z} minecraft:copper_bulb[lit=true] run seed")])

    _add("w334_rs_observer_detects_block_break", 46, [
        "setblock {xm1} 79 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:observer[facing=west]",
        0.25,
        "setblock {xp1} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        0.15,
        "setblock {xm1} 79 {z} minecraft:air",
        0.3,
    ], [("lit", "execute if block {xp1} 79 {z} minecraft:copper_bulb[lit=true] run seed")])

    _add("w334_rs_observer_detects_trapdoor_flip", 47, [
        "setblock {xm1} 79 {z} minecraft:oak_trapdoor[open=false]",
        "setblock {x} 79 {z} minecraft:observer[facing=west]",
        0.25,
        "setblock {xp1} 79 {z} minecraft:copper_bulb[lit=false,powered=false]",
        0.15,
        "setblock {xm1} 79 {z} minecraft:oak_trapdoor[open=true]",
        0.3,
    ], [("lit", "execute if block {xp1} 79 {z} minecraft:copper_bulb[lit=true] run seed")])

    _add("w334_rs_pressure_plate_entity_powers", 48, [
        "setblock {x} 79 {z} minecraft:stone_pressure_plate",
        "summon minecraft:pig {xc} 79.5 {zc}",
        0.4,
    ], [("pow", "execute if block {x} 79 {z} minecraft:stone_pressure_plate[powered=true] run seed")])

    _add("w334_rs_wood_plate_item_powers", 49, [
        "setblock {x} 79 {z} minecraft:oak_pressure_plate",
        "summon minecraft:item {xc} 79.2 {zc} {{Item:{{id:\"minecraft:stone\",count:1}}}}",
        0.25,
    ], [("pow", "execute if block {x} 79 {z} minecraft:oak_pressure_plate[powered=true] run seed")])

    # =========================================================================
    # BATCH 13 (50..74): Deep Pistons, Slime/Honey, Terracotta & Push-Reactions
    # =========================================================================
    _add("w334_piston_pushes_single_stone", 50, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("moved", "execute if block {xp2} 79 {z} minecraft:gold_block run seed"),
        ("head", "execute if block {xp1} 79 {z} minecraft:piston_head[facing=east] run seed")])

    _add("w334_sticky_piston_retracts_block", 51, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.25,
    ], [("pulled", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("air", "execute if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w334_piston_blocked_by_obsidian", 52, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("still", "execute if block {xp1} 79 {z} minecraft:obsidian run seed"),
        ("unext", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed")])

    _add("w334_piston_blocked_by_bedrock", 53, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:bedrock",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("still", "execute if block {xp1} 79 {z} minecraft:bedrock run seed")])

    _add("w334_piston_blocked_by_crying_obsidian", 54, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:crying_obsidian",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("still", "execute if block {xp1} 79 {z} minecraft:crying_obsidian run seed")])

    _add("w334_piston_blocked_by_chest", 55, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("still", "execute if block {xp1} 79 {z} minecraft:chest run seed")])

    _add("w334_piston_blocked_by_reinforced_deepslate", 56, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:reinforced_deepslate",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("still", "execute if block {xp1} 79 {z} minecraft:reinforced_deepslate run seed")])

    _add("w334_piston_breaks_torch", 57, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w334_piston_breaks_pumpkin", 58, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:pumpkin",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
        ("no_move", "execute if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w334_piston_breaks_melon", 59, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:melon",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
        ("no_move", "execute if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w334_piston_breaks_cobweb", 60, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:cobweb",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed"),
        ("no_move", "execute if block {xp2} 79 {z} minecraft:air run seed")])

    _add("w334_piston_breaks_flower", 61, [
        "setblock {xp1} 78 {z} minecraft:grass_block",
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:poppy",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w334_piston_breaks_carpet", 62, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:red_carpet",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w334_piston_breaks_lever", 63, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:lever[face=floor]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w334_piston_breaks_button", 64, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:stone_button[face=floor]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("head", "execute if block {xp1} 79 {z} minecraft:piston_head run seed")])

    _add("w334_piston_pushes_glazed_terracotta", 65, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:cyan_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("pushed", "execute if block {xp2} 79 {z} minecraft:cyan_glazed_terracotta run seed")])

    _add("w334_sticky_piston_no_pull_glazed", 66, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:cyan_glazed_terracotta",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
        "setblock {xm1} 79 {z} minecraft:air",
        0.25,
    ], [("stayed", "execute if block {xp2} 79 {z} minecraft:cyan_glazed_terracotta run seed"),
        ("air", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w334_slime_pulls_adjacent_block", 67, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:gold_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("slime", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("gold", "execute if block {xp2} 80 {z} minecraft:gold_block run seed")])

    _add("w334_honey_pulls_adjacent_block", 68, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:honey_block",
        "setblock {xp1} 80 {z} minecraft:emerald_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("honey", "execute if block {xp2} 79 {z} minecraft:honey_block run seed"),
        ("em", "execute if block {xp2} 80 {z} minecraft:emerald_block run seed")])

    _add("w334_slime_honey_do_not_stick", 69, [
        "setblock {x} 79 {z} minecraft:sticky_piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:slime_block",
        "setblock {xp1} 80 {z} minecraft:honey_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("slime_moved", "execute if block {xp2} 79 {z} minecraft:slime_block run seed"),
        ("honey_stayed", "execute if block {xp1} 80 {z} minecraft:honey_block run seed")])

    _add("w334_piston_up_pushes_block", 70, [
        "setblock {x} 79 {z} minecraft:piston[facing=up]",
        "setblock {x} 80 {z} minecraft:iron_block",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("moved", "execute if block {x} 81 {z} minecraft:iron_block run seed")])

    _add("w334_piston_down_pushes_block", 71, [
        "setblock {x} 82 {z} minecraft:piston[facing=down]",
        "setblock {x} 81 {z} minecraft:iron_block",
        "setblock {xm1} 82 {z} minecraft:redstone_block",
        0.25,
    ], [("moved", "execute if block {x} 80 {z} minecraft:iron_block run seed")])

    _add("w334_piston_cannot_push_extended_piston", 72, [
        "setblock {xp1} 79 {z} minecraft:piston[facing=up]",
        "setblock {xp2} 79 {z} minecraft:redstone_block",
        0.2,
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("blocked", "execute if block {x} 79 {z} minecraft:piston[extended=false] run seed")])

    _add("w334_piston_pushes_unextended_piston", 73, [
        "setblock {x} 79 {z} minecraft:piston[facing=east]",
        "setblock {xp1} 79 {z} minecraft:piston[facing=up]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.25,
    ], [("moved", "execute if block {xp2} 79 {z} minecraft:piston[facing=up] run seed")])

    _add("w334_piston_push_limit_12_ok", 74, [
        "setblock {xm4} 79 {z} minecraft:piston[facing=east]",
        "fill {xm3} 79 {z} {xp2} 79 {z} minecraft:stone",
        "setblock {xm4} 80 {z} minecraft:redstone_block",
        0.25,
    ], [("ext", "execute if block {xm4} 79 {z} minecraft:piston[extended=true] run seed"),
        ("moved", "execute if block {xp3} 79 {z} minecraft:stone run seed")])

    # =========================================================================
    # BATCH 14 (75..99): Deep Fluids, Lava+Water, Basalt, Waterlogging, Sponge
    # =========================================================================
    _add("w334_water_infinite_source_3x1", 75, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("src", "execute if block {x} 79 {z} minecraft:water[level=0] run seed")])

    _add("w334_lava_source_plus_water_obsidian", 76, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:lava[level=0]",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("obs", "execute if block {x} 79 {z} minecraft:obsidian run seed")])

    _add("w334_lava_flow_plus_water_cobble", 77, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        1.8,
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        0.5,
    ], [("cobble", "execute if block {x} 79 {z} minecraft:cobblestone run seed")])

    _add("w334_lava_blue_ice_soul_soil_basalt", 78, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 78 {z} minecraft:soul_soil",
        "setblock {xp1} 79 {z} minecraft:blue_ice",
        "setblock {xm1} 79 {z} minecraft:lava[level=0]",
        1.6,
    ], [("basalt", "execute if block {x} 79 {z} minecraft:basalt run seed")])

    _add("w334_sponge_absorbs_water", 79, [
        "fill {xm2} 79 {zm2} {xp2} 79 {zp2} minecraft:stone",
        "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sponge",
        0.3,
    ], [("wet", "execute if block {x} 79 {z} minecraft:wet_sponge run seed"),
        ("dry", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w334_sponge_dry_stays_dry", 80, [
        "setblock {x} 79 {z} minecraft:sponge",
        0.2,
    ], [("still_dry", "execute if block {x} 79 {z} minecraft:sponge run seed")])

    _add("w334_water_washes_torch", 81, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("washed", "execute unless block {x} 79 {z} minecraft:torch run seed")])

    _add("w334_water_washes_redstone_wire", 82, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:redstone_wire",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("washed", "execute unless block {x} 79 {z} minecraft:redstone_wire run seed")])

    _add("w334_water_washes_button", 83, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:oak_button[face=floor]",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("washed", "execute unless block {x} 79 {z} minecraft:oak_button run seed")])

    _add("w334_water_washes_lever", 84, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:lever[face=floor]",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("washed", "execute unless block {x} 79 {z} minecraft:lever run seed")])

    _add("w334_water_washes_carpet", 85, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:blue_carpet",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("washed", "execute unless block {x} 79 {z} minecraft:blue_carpet run seed")])

    _add("w334_water_washes_flower", 86, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 78 {z} minecraft:grass_block",
        "setblock {x} 79 {z} minecraft:dandelion",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("washed", "execute unless block {x} 79 {z} minecraft:dandelion run seed")])

    _add("w334_water_does_not_wash_sign", 87, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:oak_sign",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("kept", "execute if block {x} 79 {z} minecraft:oak_sign run seed")])

    _add("w334_water_does_not_wash_ladder", 88, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:ladder[facing=south]",
        "setblock {xm1} 79 {z} minecraft:water[level=0]",
        0.4,
    ], [("kept", "execute if block {x} 79 {z} minecraft:ladder run seed")])

    _add("w334_waterlog_stairs_state", 89, [
        "setblock {x} 79 {z} minecraft:oak_stairs[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oak_stairs[waterlogged=true] run seed")])

    _add("w334_waterlog_slab_state", 90, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=bottom,waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:stone_slab[waterlogged=true] run seed")])

    _add("w334_waterlog_fence_state", 91, [
        "setblock {x} 79 {z} minecraft:oak_fence[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oak_fence[waterlogged=true] run seed")])

    _add("w334_waterlog_chest_state", 92, [
        "setblock {x} 79 {z} minecraft:chest[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:chest[waterlogged=true] run seed")])

    _add("w334_waterlog_iron_bars_state", 93, [
        "setblock {x} 79 {z} minecraft:iron_bars[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:iron_bars[waterlogged=true] run seed")])

    _add("w334_waterlog_chain_state", 94, [
        "setblock {x} 79 {z} minecraft:chain[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:chain[waterlogged=true] run seed")])

    _add("w334_waterlog_leaves_state", 95, [
        "setblock {x} 79 {z} minecraft:oak_leaves[persistent=true,waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oak_leaves[waterlogged=true] run seed")])

    _add("w334_bubble_column_soul_sand_up", 96, [
        "fill {xm1} 79 {zm1} {xp1} 80 {zp1} minecraft:glass",
        "setblock {x} 78 {z} minecraft:soul_sand",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {x} 80 {z} minecraft:water[level=0]",
        0.5,
    ], [("up", "execute if block {x} 79 {z} minecraft:bubble_column[drag=false] run seed")])

    _add("w334_bubble_column_magma_down", 97, [
        "fill {xm1} 79 {zm1} {xp1} 80 {zp1} minecraft:glass",
        "setblock {x} 78 {z} minecraft:magma_block",
        "setblock {x} 79 {z} minecraft:water[level=0]",
        "setblock {x} 80 {z} minecraft:water[level=0]",
        0.5,
    ], [("down", "execute if block {x} 79 {z} minecraft:bubble_column[drag=true] run seed")])

    _add("w334_concrete_powder_cyan_hardens", 98, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:cyan_concrete_powder",
        0.3,
    ], [("hard", "execute if block {x} 79 {z} minecraft:cyan_concrete run seed")])

    _add("w334_concrete_powder_lime_hardens", 99, [
        "fill {xm2} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "fill {xm1} 79 {z} {xp1} 79 {z} minecraft:air",
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:lime_concrete_powder",
        0.3,
    ], [("hard", "execute if block {x} 79 {z} minecraft:lime_concrete run seed")])

    # =========================================================================
    # BATCH 15 (100..124): Deep Gravity, Support-Loss, Cactus, Sugar Cane
    # =========================================================================
    _add("w334_grav_sand_falls", 100, [
        "setblock {x} 82 {z} minecraft:sand",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:sand run seed"),
        ("air", "execute if block {x} 82 {z} minecraft:air run seed")])

    _add("w334_grav_red_sand_falls", 101, [
        "setblock {x} 82 {z} minecraft:red_sand",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:red_sand run seed")])

    _add("w334_grav_gravel_falls", 102, [
        "setblock {x} 82 {z} minecraft:gravel",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:gravel run seed")])

    _add("w334_grav_anvil_falls", 103, [
        "setblock {x} 82 {z} minecraft:anvil",
        1.0,
    ], [("landed", "execute if block {x} 79 {z} minecraft:anvil run seed")])

    _add("w334_grav_dragon_egg_falls", 104, [
        "setblock {x} 82 {z} minecraft:dragon_egg",
        0.6,
    ], [("landed", "execute if block {x} 79 {z} minecraft:dragon_egg run seed")])

    _add("w334_grav_sand_on_torch_breaks", 105, [
        "setblock {x} 79 {z} minecraft:torch",
        "setblock {x} 82 {z} minecraft:sand",
        0.7,
    ], [("torch_kept", "execute if block {x} 79 {z} minecraft:torch run seed"),
        ("no_sand", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_grav_sand_on_slab_breaks", 106, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=bottom]",
        "setblock {x} 82 {z} minecraft:sand",
        0.7,
    ], [("slab_kept", "execute if block {x} 79 {z} minecraft:stone_slab[type=bottom] run seed"),
        ("no_sand", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_cactus_breaks_adj_solid", 107, [
        "setblock {x} 78 {z} minecraft:sand",
        "setblock {x} 79 {z} minecraft:cactus",
        "setblock {xp1} 79 {z} minecraft:stone",
        0.25,
    ], [("popped", "execute if block {x} 79 {z} minecraft:air run seed")])

    _add("w334_sup_cactus_breaks_floor_removed", 108, [
        "setblock {x} 79 {z} minecraft:sand",
        "setblock {x} 80 {z} minecraft:cactus",
        "setblock {x} 79 {z} minecraft:air",
        0.25,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_sugarcane_breaks_floor_removed", 109, [
        "setblock {xp1} 79 {z} minecraft:water[level=0]",
        "setblock {x} 79 {z} minecraft:sand",
        "setblock {x} 80 {z} minecraft:sugar_cane",
        "setblock {x} 79 {z} minecraft:air",
        0.25,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_torch_floor_removed", 110, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:torch",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_wall_torch_wall_removed", 111, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:wall_torch[facing=east]",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w334_sup_carpet_floor_removed", 112, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:white_carpet",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_rail_floor_removed", 113, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:rail",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_pressure_plate_floor_removed", 114, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:oak_pressure_plate",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_redstone_wire_floor_removed", 115, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:redstone_wire",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_repeater_floor_removed", 116, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:repeater",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_comparator_floor_removed", 117, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:comparator",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_lever_wall_removed", 118, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:lever[face=wall,facing=east]",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w334_sup_button_wall_removed", 119, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:stone_button[face=wall,facing=east]",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    _add("w334_sup_lantern_floor_removed", 120, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:lantern[hanging=false]",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_hanging_lantern_ceiling_removed", 121, [
        "setblock {x} 81 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:lantern[hanging=true]",
        "setblock {x} 81 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_snow_layer_floor_removed", 122, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:snow[layers=2]",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w334_sup_door_floor_removed_both_halves", 123, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {x} 80 {z} minecraft:oak_door[half=lower]",
        "setblock {x} 81 {z} minecraft:oak_door[half=upper]",
        "setblock {x} 79 {z} minecraft:air",
        0.25,
    ], [("low", "execute if block {x} 80 {z} minecraft:air run seed"),
        ("up", "execute if block {x} 81 {z} minecraft:air run seed")])

    _add("w334_sup_ladder_wall_removed", 124, [
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:ladder[facing=east]",
        "setblock {x} 79 {z} minecraft:air",
        0.2,
    ], [("popped", "execute if block {xp1} 79 {z} minecraft:air run seed")])

    # =========================================================================
    # BATCH 16 (125..149): Deep Hoppers, Droppers, Dispensers, Composter, Cauldrons
    # =========================================================================
    _add("w334_hopper_pulls_from_chest_above", 125, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "setblock {x} 80 {z} minecraft:chest",
        "item replace block {x} 80 {z} container.0 with minecraft:diamond 1",
        0.6,
    ], [("in_hopper", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:diamond\"}}] run seed")])

    _add("w334_hopper_pushes_into_chest_side", 126, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:gold_ingot 1",
        0.6,
    ], [("in_chest", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:gold_ingot\"}}] run seed")])

    _add("w334_hopper_pushes_into_barrel_down", 127, [
        "setblock {x} 79 {z} minecraft:barrel",
        "setblock {x} 80 {z} minecraft:hopper[facing=down]",
        "item replace block {x} 80 {z} container.0 with minecraft:emerald 1",
        0.6,
    ], [("in_barrel", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:emerald\"}}] run seed")])

    _add("w334_hopper_locked_by_redstone", 128, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:hopper[facing=east]",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        "item replace block {x} 79 {z} container.0 with minecraft:iron_ingot 1",
        0.6,
    ], [("locked", "execute if block {x} 79 {z} minecraft:hopper[enabled=false] run seed"),
        ("stayed", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:iron_ingot\"}}] run seed")])

    _add("w334_hopper_pulls_item_entity_above", 129, [
        "setblock {x} 79 {z} minecraft:hopper[facing=down]",
        "summon minecraft:item {xc} 80.2 {zc} {{Item:{{id:\"minecraft:apple\",count:1}}}}",
        0.6,
    ], [("sucked", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:apple\"}}] run seed")])

    _add("w334_dropper_fires_into_chest", 130, [
        "setblock {xp1} 79 {z} minecraft:chest",
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:coal 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("in_chest", "execute if data block {xp1} 79 {z} Items[{{id:\"minecraft:coal\"}}] run seed")])

    _add("w334_dropper_fires_item_into_air", 131, [
        "setblock {x} 79 {z} minecraft:dropper[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:stick 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("empty", "execute unless data block {x} 79 {z} Items[{{Slot:0b}}] run seed"),
        ("spawned", "execute positioned {xp1c} 79 {zc} if entity @e[type=minecraft:item,distance=..3] run seed")])

    _add("w334_dispenser_places_water_bucket", 132, [
        "fill {x} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:water_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("water", "execute if block {xp1} 79 {z} minecraft:water[level=0] run seed"),
        ("bucket", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed")])

    _add("w334_dispenser_places_lava_bucket", 133, [
        "fill {x} 79 {zm1} {xp2} 79 {zp1} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:lava_bucket 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("lava", "execute if block {xp1} 79 {z} minecraft:lava[level=0] run seed"),
        ("bucket", "execute if data block {x} 79 {z} Items[{{id:\"minecraft:bucket\"}}] run seed")])

    _add("w334_dispenser_ignites_fire_with_flint", 134, [
        "setblock {x} 79 {z} minecraft:dispenser[facing=east]",
        "item replace block {x} 79 {z} container.0 with minecraft:flint_and_steel 1",
        "setblock {xm1} 79 {z} minecraft:redstone_block",
        0.35,
    ], [("fire", "execute if block {xp1} 79 {z} minecraft:fire run seed")])

    _add("w334_composter_level_0_comp_0", 135, [
        "setblock {x} 79 {z} minecraft:composter[level=0]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_composter_level_5_comp_5", 136, [
        "setblock {x} 79 {z} minecraft:composter[level=5]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    _add("w334_composter_level_8_comp_8", 137, [
        "setblock {x} 79 {z} minecraft:composter[level=8]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p8", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=8] run seed")])

    _add("w334_cauldron_empty_comp_0", 138, [
        "setblock {x} 79 {z} minecraft:cauldron",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_cauldron_water_lvl1_comp_1", 139, [
        "setblock {x} 79 {z} minecraft:water_cauldron[level=1]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p1", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=1] run seed")])

    _add("w334_cauldron_water_lvl3_comp_3", 140, [
        "setblock {x} 79 {z} minecraft:water_cauldron[level=3]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p3", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w334_cauldron_lava_comp_3", 141, [
        "setblock {x} 79 {z} minecraft:lava_cauldron",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p3", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=3] run seed")])

    _add("w334_cauldron_powder_snow_lvl2_comp_2", 142, [
        "setblock {x} 79 {z} minecraft:powder_snow_cauldron[level=2]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p2", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w334_cake_bites_0_comp_14", 143, [
        "setblock {x} 79 {z} minecraft:cake[bites=0]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p14", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=14] run seed")])

    _add("w334_cake_bites_6_comp_2", 144, [
        "setblock {x} 79 {z} minecraft:cake[bites=6]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p2", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=2] run seed")])

    _add("w334_end_portal_frame_eye_comp_15", 145, [
        "setblock {x} 79 {z} minecraft:end_portal_frame[eye=true]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    _add("w334_end_portal_frame_no_eye_comp_0", 146, [
        "setblock {x} 79 {z} minecraft:end_portal_frame[eye=false]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p0", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=0] run seed")])

    _add("w334_respawn_anchor_charges_2_comp_7", 147, [
        "setblock {x} 79 {z} minecraft:respawn_anchor[charges=2]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p7", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=7] run seed")])

    _add("w334_beehive_honey_5_comp_5", 148, [
        "setblock {x} 79 {z} minecraft:beehive[honey_level=5]",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p5", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=5] run seed")])

    _add("w334_decorated_pot_full_stack_comp_15", 149, [
        "setblock {x} 79 {z} minecraft:decorated_pot",
        "item replace block {x} 79 {z} container.0 with minecraft:brick 64",
        "setblock {xp1} 79 {z} minecraft:comparator[facing=west]",
        "setblock {xp2} 79 {z} minecraft:redstone_wire",
        0.25,
    ], [("p15", "execute if block {xp2} 79 {z} minecraft:redstone_wire[power=15] run seed")])

    # =========================================================================
    # BATCH 17 (150..174): Deep Mob & Entity NBT, Variants, Age, Flags
    # =========================================================================
    _add("w334_nbt_noai_flag", 150, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{NoAI:1b}} run seed")])

    _add("w334_nbt_silent_flag", 151, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Silent:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Silent:1b}} run seed")])

    _add("w334_nbt_invulnerable_flag", 152, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Invulnerable:1b}} run seed")])

    _add("w334_nbt_glowing_flag", 153, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Glowing:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Glowing:1b}} run seed")])

    _add("w334_nbt_nogravity_flag", 154, [
        "summon minecraft:pig {xc} 82 {zc} {{NoAI:1b,NoGravity:1b,Tags:[\"w334m\"]}}",
        0.3,
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{NoGravity:1b}} run seed"),
        ("hover", "execute positioned {xc} 82 {zc} if entity @e[tag=w334m,distance=..0.5] run seed")])

    _add("w334_nbt_custom_name_visible", 155, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,CustomName:'\"Porky\"',CustomNameVisible:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if entity @e[tag=w334m,name=Porky] run seed"),
        ("vis", "execute if data entity @e[tag=w334m,limit=1] {{CustomNameVisible:1b}} run seed")])

    _add("w334_nbt_persistence_required", 156, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,PersistenceRequired:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{PersistenceRequired:1b}} run seed")])

    _add("w334_nbt_left_handed", 157, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,LeftHanded:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{LeftHanded:1b}} run seed")])

    _add("w334_nbt_can_pickup_loot", 158, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,CanPickUpLoot:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{CanPickUpLoot:1b}} run seed")])

    _add("w334_nbt_zombie_is_baby", 159, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,IsBaby:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{IsBaby:1b}} run seed")])

    _add("w334_nbt_pig_baby_age", 160, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Age:-24000,Tags:[\"w334m\"]}}",
        "execute store result score a w334s run data get entity @e[tag=w334m,limit=1] Age",
    ], [("ok", "execute if score a w334s matches ..-1000 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_nbt_sheep_color_magenta", 161, [
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Color:2b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Color:2b}} run seed")])

    _add("w334_nbt_sheep_sheared", 162, [
        "summon minecraft:sheep {xc} 79 {zc} {{NoAI:1b,Sheared:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Sheared:1b}} run seed")])

    _add("w334_nbt_slime_size_3_hp", 163, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:slime {xc} 79 {zc} {{NoAI:1b,Size:3,Tags:[\"w334m\"]}}",
        "execute store result score mh w334s run attribute @e[tag=w334m,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score mh w334s matches 16 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_nbt_slime_size_0_hp", 164, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:slime {xc} 79 {zc} {{NoAI:1b,Size:0,Tags:[\"w334m\"]}}",
        "execute store result score mh w334s run attribute @e[tag=w334m,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score mh w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_nbt_creeper_powered", 165, [
        "summon minecraft:creeper {xc} 79 {zc} {{NoAI:1b,powered:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{powered:1b}} run seed")])

    _add("w334_nbt_villager_profession", 166, [
        "summon minecraft:villager {xc} 79 {zc} {{NoAI:1b,VillagerData:{{profession:\"minecraft:librarian\",type:\"minecraft:taiga\",level:3}},Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{VillagerData:{{profession:\"minecraft:librarian\",level:3}}}} run seed")])

    _add("w334_nbt_horse_tame", 167, [
        "summon minecraft:horse {xc} 79 {zc} {{NoAI:1b,Tame:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Tame:1b}} run seed")])

    _add("w334_nbt_armor_stand_small_arms", 168, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Small:1b,ShowArms:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Small:1b,ShowArms:1b}} run seed")])

    _add("w334_nbt_armor_stand_nobase_invis", 169, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,NoBasePlate:1b,Invisible:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{NoBasePlate:1b,Invisible:1b}} run seed")])

    _add("w334_nbt_armor_stand_marker", 170, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Marker:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{Marker:1b}} run seed")])

    _add("w334_nbt_passengers_summon", 171, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334v\"],Passengers:[{{id:\"minecraft:armor_stand\",NoGravity:1b,Tags:[\"w334p\"]}}]}}",
    ], [("ok", "execute as @e[tag=w334v] on passengers if entity @s[tag=w334p] run seed")])

    _add("w334_nbt_hand_items_summon", 172, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,HandItems:[{{id:\"minecraft:iron_sword\",count:1}},{{}}],Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] HandItems[{{id:\"minecraft:iron_sword\"}}] run seed")])

    _add("w334_nbt_armor_items_summon", 173, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,ArmorItems:[{{}},{{}},{{}},{{id:\"minecraft:diamond_helmet\",count:1}}],Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] ArmorItems[{{id:\"minecraft:diamond_helmet\"}}] run seed")])

    _add("w334_nbt_frog_variant_warm", 174, [
        "summon minecraft:frog {xc} 79 {zc} {{NoAI:1b,variant:\"minecraft:warm\",Tags:[\"w334m\"]}}",
    ], [("ok", "execute if data entity @e[tag=w334m,limit=1] {{variant:\"minecraft:warm\"}} run seed")])

    # =========================================================================
    # BATCH 18 (175..199): Deep Selectors (@n, #entity_tags, dx/dy/dz, scores)
    # =========================================================================
    _add("w334_sel_at_n_nearest_1_21", 175, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334near\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w334far\"]}}",
    ], [("ok", "execute positioned {xc} 79 {zc} if entity @n[type=minecraft:armor_stand,tag=w334near] run seed")])

    _add("w334_sel_at_n_picks_closest_only", 176, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334c\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w334c\"]}}",
        "execute positioned {xc} 79 {zc} store result score n w334s if entity @n[tag=w334c]",
    ], [("ok", "execute if score n w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_sel_entity_tag_undead", 177, [
        "summon minecraft:skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334u\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w334u\"]}}",
    ], [("sk", "execute if entity @e[tag=w334u,type=#minecraft:undead] run seed"),
        ("cnt1", "execute if entity @e[tag=w334u,type=!#minecraft:undead] run seed")])

    _add("w334_sel_entity_tag_arthropod", 178, [
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334a\"]}}",
    ], [("ok", "execute if entity @e[tag=w334a,type=#minecraft:arthropod] run seed")])

    _add("w334_sel_entity_tag_skeletons", 179, [
        "summon minecraft:stray {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334sk\"]}}",
    ], [("ok", "execute if entity @e[tag=w334sk,type=#minecraft:skeletons] run seed")])

    _add("w334_sel_entity_tag_zombies", 180, [
        "summon minecraft:husk {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334z\"]}}",
    ], [("ok", "execute if entity @e[tag=w334z,type=#minecraft:zombies] run seed")])

    _add("w334_sel_entity_tag_illager", 181, [
        "summon minecraft:vindicator {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334i\"]}}",
    ], [("ok", "execute if entity @e[tag=w334i,type=#minecraft:illager] run seed")])

    _add("w334_sel_entity_tag_raiders", 182, [
        "summon minecraft:pillager {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334r\"]}}",
    ], [("ok", "execute if entity @e[tag=w334r,type=#minecraft:raiders] run seed")])

    _add("w334_sel_distance_range", 183, [
        "summon minecraft:armor_stand {xp2c} 79 {zc} {{NoGravity:1b,Tags:[\"w334d\"]}}",
    ], [("in", "execute positioned {xc} 79 {zc} if entity @e[tag=w334d,distance=1.5..2.5] run seed"),
        ("out", "execute positioned {xc} 79 {zc} unless entity @e[tag=w334d,distance=..1.0] run seed")])

    _add("w334_sel_dx_dy_dz_box", 184, [
        "summon minecraft:armor_stand {xp1c} 80 {zp1c} {{NoGravity:1b,Tags:[\"w334b\"]}}",
    ], [("in", "execute if entity @e[tag=w334b,x={x},y=79,z={z},dx=2,dy=2,dz=2] run seed"),
        ("out", "execute unless entity @e[tag=w334b,x={x},y=83,z={z},dx=2,dy=2,dz=2] run seed")])

    _add("w334_sel_y_rotation", 185, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[45f,0f],Tags:[\"w334r\"]}}",
    ], [("ok", "execute if entity @e[tag=w334r,y_rotation=40..50] run seed")])

    _add("w334_sel_x_rotation", 186, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[0f,-30f],Tags:[\"w334r\"]}}",
    ], [("ok", "execute if entity @e[tag=w334r,x_rotation=-35..-25] run seed")])

    _add("w334_sel_multi_tags_and_neg", 187, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334a\",\"w334b\"]}}",
    ], [("ok", "execute if entity @e[tag=w334a,tag=w334b,tag=!w334c] run seed")])

    _add("w334_sel_empty_tag_matches_untagged", 188, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b}}",
    ], [("ok", "execute positioned {xc} 79 {zc} if entity @e[type=minecraft:armor_stand,distance=..1,tag=] run seed")])

    _add("w334_sel_neg_empty_tag_matches_tagged", 189, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334x\"]}}",
    ], [("ok", "execute positioned {xc} 79 {zc} if entity @e[type=minecraft:armor_stand,distance=..1,tag=!] run seed")])

    _add("w334_sel_scores_multi_range", 190, [
        "scoreboard objectives add w334a dummy",
        "scoreboard objectives add w334b dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334s\"]}}",
        "scoreboard players set @e[tag=w334s,limit=1] w334a 5",
        "scoreboard players set @e[tag=w334s,limit=1] w334b -2",
    ], [("ok", "execute if entity @e[tag=w334s,scores={{w334a=1..10,w334b=..0}}] run seed")],
    cleanup_cmds=["scoreboard objectives remove w334a", "scoreboard objectives remove w334b"])

    _add("w334_sel_sort_nearest_limit_1", 191, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334s\",\"w334first\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w334s\",\"w334second\"]}}",
    ], [("ok", "execute positioned {xc} 79 {zc} as @e[tag=w334s,sort=nearest,limit=1] if entity @s[tag=w334first] run seed")])

    _add("w334_sel_sort_furthest_limit_1", 192, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334s\",\"w334first\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w334s\",\"w334second\"]}}",
    ], [("ok", "execute positioned {xc} 79 {zc} as @e[tag=w334s,sort=furthest,limit=1] if entity @s[tag=w334second] run seed")])

    _add("w334_sel_nbt_positive_match", 193, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Small:1b,Tags:[\"w334n\"]}}",
    ], [("ok", "execute if entity @e[tag=w334n,nbt={{Small:1b}}] run seed")])

    _add("w334_sel_nbt_negative_match", 194, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334n\"]}}",
    ], [("ok", "execute if entity @e[tag=w334n,nbt=!{{Small:1b}}] run seed")])

    _add("w334_sel_name_negated", 195, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,CustomName:'\"Bob\"',Tags:[\"w334n\"]}}",
    ], [("ok", "execute if entity @e[tag=w334n,name=!Alice] run seed"),
        ("no_bob", "execute unless entity @e[tag=w334n,name=!Bob] run seed")])

    _add("w334_sel_multi_neg_types", 196, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334m\"]}}",
    ], [("ok", "execute if entity @e[tag=w334m,type=!minecraft:player,type=!minecraft:armor_stand] run seed")])

    _add("w334_sel_player_level_range", 197, [
        "xp set {bot} 15 levels",
    ], [("ok", "execute if entity @a[name={bot},level=10..20] run seed")],
    cleanup_cmds=["xp set {bot} 0 levels", "xp set {bot} 0 points"])

    _add("w334_sel_gamemode_negated", 198, [
        "gamemode creative {bot}",
    ], [("ok", "execute if entity @a[name={bot},gamemode=!survival] run seed")])

    _add("w334_sel_limit_2_of_3", 199, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334l\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w334l\"]}}",
        "summon minecraft:armor_stand {xp2c} 79 {zc} {{NoGravity:1b,Tags:[\"w334l\"]}}",
        "execute store result score c w334s if entity @e[tag=w334l,limit=2]",
    ], [("ok", "execute if score c w334s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    # =========================================================================
    # BATCH 19 (200..224): Deep /damage, /kill, /ride, /tp, /spreadplayers
    # =========================================================================
    _add("w334_dmg_generic_reduces_hp", 200, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "damage @e[tag=w334d,limit=1] 4 minecraft:generic",
        "execute store result score hp w334s run data get entity @e[tag=w334d,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 6 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_fall_reduces_hp", 201, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "damage @e[tag=w334d,limit=1] 3 minecraft:fall",
        "execute store result score hp w334s run data get entity @e[tag=w334d,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 7 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_magic_bypasses_armor", 202, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "attribute @e[tag=w334d,sort=nearest,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w334d,sort=nearest,limit=1] 5 minecraft:magic",
        "execute store result score hp w334s run data get entity @e[tag=w334d,sort=nearest,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 15 run seed")],
    cleanup_cmds=["kill @e[tag=w334d]", "scoreboard objectives remove w334s"])

    _add("w334_dmg_sonic_boom_bypasses_armor", 203, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "attribute @e[tag=w334d,sort=nearest,limit=1] minecraft:generic.armor base set 20",
        "damage @e[tag=w334d,sort=nearest,limit=1] 6 minecraft:sonic_boom",
        "execute store result score hp w334s run data get entity @e[tag=w334d,sort=nearest,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 14 run seed")],
    cleanup_cmds=["kill @e[tag=w334d]", "scoreboard objectives remove w334s"])

    _add("w334_dmg_invulnerable_immune_generic", 204, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w334d\"]}}",
        "execute store success score ok w334s run damage @e[tag=w334d,limit=1] 5 minecraft:generic",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_invulnerable_hit_by_generic_kill", 205, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w334d\"]}}",
        "execute store success score ok w334s run damage @e[tag=w334d,limit=1] 5 minecraft:generic_kill",
    ], [("ok", "execute if score ok w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_invulnerable_hit_by_out_of_world", 206, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w334d\"]}}",
        "execute store success score ok w334s run damage @e[tag=w334d,limit=1] 5 minecraft:out_of_world",
    ], [("ok", "execute if score ok w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_blaze_immune_lava", 207, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:blaze {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "execute store success score ok w334s run damage @e[tag=w334d,limit=1] 4 minecraft:lava",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_blaze_immune_in_fire", 208, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:blaze {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "execute store success score ok w334s run damage @e[tag=w334d,limit=1] 4 minecraft:in_fire",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_iron_golem_immune_fall", 209, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:iron_golem {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "execute store success score ok w334s run damage @e[tag=w334d,limit=1] 4 minecraft:fall",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_by_attacker_ok", 210, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "summon minecraft:zombie {xp2c} 79 {zc} {{NoAI:1b,Tags:[\"w334atk\"]}}",
        "damage @e[tag=w334d,limit=1] 3 minecraft:mob_attack by @e[tag=w334atk,limit=1]",
        "execute store result score hp w334s run data get entity @e[tag=w334d,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 7 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_at_pos_ok", 211, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "damage @e[tag=w334d,limit=1] 2 minecraft:generic at {xp2} 79 {z}",
        "execute store result score hp w334s run data get entity @e[tag=w334d,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 8 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_kill_invulnerable_succeeds", 212, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Invulnerable:1b,Tags:[\"w334k\"]}}",
        "kill @e[tag=w334k]",
        0.2,
    ], [("gone", "execute unless entity @e[tag=w334k] run seed")])

    _add("w334_kill_returns_count", 213, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334k\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w334k\"]}}",
        "execute store result score c w334s run kill @e[tag=w334k]",
    ], [("ok", "execute if score c w334s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_ride_mount_self_fail", 214, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334r\"]}}",
        "execute store success score ok w334s run ride @e[tag=w334r,limit=1] mount @e[tag=w334r,limit=1]",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_ride_mount_player_fail", 215, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334r\"]}}",
        "execute store success score ok w334s run ride @e[tag=w334r,limit=1] mount {bot}",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_ride_already_riding_fail", 216, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334v1\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w334v2\"]}}",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334r\"]}}",
        "ride @e[tag=w334r,limit=1] mount @e[tag=w334v1,limit=1]",
        "execute store success score ok w334s run ride @e[tag=w334r,limit=1] mount @e[tag=w334v2,limit=1]",
    ], [("fail", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_ride_dismount_ok", 217, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334v\"]}}",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334r\"]}}",
        "ride @e[tag=w334r,limit=1] mount @e[tag=w334v,limit=1]",
        "execute store success score ok w334s run ride @e[tag=w334r,limit=1] dismount",
    ], [("ok", "execute if score ok w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_tp_relative_offset", 218, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334t\"]}}",
        "execute as @e[tag=w334t] at @s run tp @s ~2 ~1 ~-1",
    ], [("ok", "execute positioned {xp2c} 80 {zm1c} if entity @e[tag=w334t,distance=..0.5] run seed")])

    _add("w334_tp_local_caret_offset", 219, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[0f,0f],Tags:[\"w334t\"]}}",
        "execute as @e[tag=w334t] at @s run tp @s ^ ^ ^2",
    ], [("ok", "execute positioned {xc} 79 {zp2} if entity @e[tag=w334t,distance=..1.0] run seed")])

    _add("w334_tp_set_rotation", 220, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334t\"]}}",
        "tp @e[tag=w334t,limit=1] {xc} 79 {zc} 135 -15",
    ], [("yaw", "execute if entity @e[tag=w334t,y_rotation=130..140] run seed"),
        ("pitch", "execute if entity @e[tag=w334t,x_rotation=-20..-10] run seed")])

    _add("w334_spreadplayers_basic", 221, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334sp\"]}}",
        "execute store success score ok w334s run spreadplayers {x} {z} 1 3 false @e[tag=w334sp]",
    ], [("ok", "execute if score ok w334s matches 1 run seed"),
        ("in_range", "execute positioned {xc} 79 {zc} if entity @e[tag=w334sp,distance=..6] run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_spreadplayers_under_y", 222, [
        "scoreboard objectives add w334s dummy",
        "fill {xm3} 84 {zm3} {xp3} 84 {zp3} minecraft:stone",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334sp\"]}}",
        "spreadplayers {x} {z} 1 2 under 83 false @e[tag=w334sp]",
        "execute store result score y w334s run data get entity @e[tag=w334sp,limit=1] Pos[1]",
    ], [("ok", "execute if score y w334s matches 78..82 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_summon_returns_success_1", 223, [
        "scoreboard objectives add w334s dummy",
        "execute store success score ok w334s run summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w334s\"]}}",
    ], [("ok", "execute if score ok w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_dmg_zero_amount_no_hurt", 224, [
        "scoreboard objectives add w334s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w334d\"]}}",
        "damage @e[tag=w334d,limit=1] 0 minecraft:generic",
        "execute store result score hp w334s run data get entity @e[tag=w334d,limit=1] Health",
    ], [("ok", "execute if score hp w334s matches 10 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    # =========================================================================
    # BATCH 20 (225..249): Deep 1.21.1 new blocks & /return /random /tick
    # =========================================================================
    _add("w334_blk_exposed_copper_bulb", 225, [
        "setblock {x} 79 {z} minecraft:exposed_copper_bulb[lit=true,powered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:exposed_copper_bulb[lit=true,powered=false] run seed")])

    _add("w334_blk_weathered_copper_bulb", 226, [
        "setblock {x} 79 {z} minecraft:weathered_copper_bulb[lit=true,powered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:weathered_copper_bulb[lit=true,powered=false] run seed")])

    _add("w334_blk_oxidized_copper_bulb", 227, [
        "setblock {x} 79 {z} minecraft:oxidized_copper_bulb[lit=true,powered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oxidized_copper_bulb[lit=true,powered=false] run seed")])

    _add("w334_blk_waxed_copper_bulb", 228, [
        "setblock {x} 79 {z} minecraft:waxed_copper_bulb[lit=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:waxed_copper_bulb[lit=true] run seed")])

    _add("w334_blk_copper_grate_waterlogged", 229, [
        "setblock {x} 79 {z} minecraft:copper_grate[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:copper_grate[waterlogged=true] run seed")])

    _add("w334_blk_chiseled_copper", 230, [
        "setblock {x} 79 {z} minecraft:chiseled_copper",
    ], [("ok", "execute if block {x} 79 {z} minecraft:chiseled_copper run seed")])

    _add("w334_blk_tuff_stairs", 231, [
        "setblock {x} 79 {z} minecraft:tuff_stairs[facing=east,half=top]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:tuff_stairs[facing=east,half=top] run seed")])

    _add("w334_blk_polished_tuff_slab", 232, [
        "setblock {x} 79 {z} minecraft:polished_tuff_slab[type=double]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:polished_tuff_slab[type=double] run seed")])

    _add("w334_blk_tuff_brick_wall", 233, [
        "setblock {x} 79 {z} minecraft:tuff_brick_wall[up=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:tuff_brick_wall[up=true] run seed")])

    _add("w334_blk_heavy_core_waterlogged", 234, [
        "setblock {x} 79 {z} minecraft:heavy_core[waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:heavy_core[waterlogged=true] run seed")])

    _add("w334_blk_trial_spawner_state", 235, [
        "setblock {x} 79 {z} minecraft:trial_spawner[ominous=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:trial_spawner[ominous=true] run seed")])

    _add("w334_blk_vault_state", 236, [
        "setblock {x} 79 {z} minecraft:vault[vault_state=inactive,facing=north,ominous=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:vault[vault_state=inactive,facing=north,ominous=true] run seed")])

    _add("w334_blk_decorated_pot_cracked", 237, [
        "setblock {x} 79 {z} minecraft:decorated_pot[cracked=true,facing=south]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:decorated_pot[cracked=true,facing=south] run seed")])

    _add("w334_blk_crafter_orientation", 238, [
        "setblock {x} 79 {z} minecraft:crafter[orientation=down_north,crafting=false,triggered=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:crafter[orientation=down_north] run seed")])

    _add("w334_blk_calibrated_sculk_sensor", 239, [
        "setblock {x} 79 {z} minecraft:calibrated_sculk_sensor[facing=west,waterlogged=false]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:calibrated_sculk_sensor[facing=west] run seed")])

    _add("w334_return_value_42", 240, [
        "scoreboard objectives add w334s dummy",
        "execute store result score r w334s run return 42",
    ], [("ok", "execute if score r w334s matches 42 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_return_value_neg5", 241, [
        "scoreboard objectives add w334s dummy",
        "execute store result score r w334s run return -5",
    ], [("ok", "execute if score r w334s matches -5 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_return_fail_success_0", 242, [
        "scoreboard objectives add w334s dummy",
        "execute store success score ok w334s run return fail",
    ], [("ok", "execute if score ok w334s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_return_run_forwards_score", 243, [
        "scoreboard objectives add w334s dummy",
        "scoreboard players set a w334s 88",
        "execute store result score r w334s run return run scoreboard players get a w334s",
    ], [("ok", "execute if score r w334s matches 88 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_random_value_range_in_bounds", 244, [
        "scoreboard objectives add w334s dummy",
        "execute store result score r w334s run random value 10..20",
    ], [("ok", "execute if score r w334s matches 10..20 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_random_roll_range_in_bounds", 245, [
        "scoreboard objectives add w334s dummy",
        "execute store result score r w334s run random roll 1..6",
    ], [("ok", "execute if score r w334s matches 1..6 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_random_reset_all_ok", 246, [
        "scoreboard objectives add w334s dummy",
        "execute store success score ok w334s run random reset *",
    ], [("ok", "execute if score ok w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_tick_rate_20_ok", 247, [
        "scoreboard objectives add w334s dummy",
        "execute store success score ok w334s run tick rate 20",
    ], [("ok", "execute if score ok w334s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w334s"])

    _add("w334_tick_freeze_unfreeze_ok", 248, [
        "scoreboard objectives add w334s dummy",
        "execute store success score f w334s run tick freeze",
        "execute store success score u w334s run tick unfreeze",
    ], [("f", "execute if score f w334s matches 1 run seed"),
        ("u", "execute if score u w334s matches 1 run seed")],
    cleanup_cmds=["tick unfreeze", "scoreboard objectives remove w334s"])

    _add("w334_forceload_query_count", 249, [
        "scoreboard objectives add w334s dummy",
        "forceload add {x} {z}",
        "execute store result score c w334s run forceload query",
    ], [("ok", "execute if score c w334s matches 1.. run seed")],
    cleanup_cmds=["forceload remove {x} {z}", "scoreboard objectives remove w334s"])
