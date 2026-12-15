"""Waves 1458-1488: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1458_1488(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1458-1488 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 181000 + 20 * (idx % 25)
        z = -52 + 20 * (idx // 25)
        expected = {k: True for k, _ in checks}

        def _scenario(ctx,
                      _x=x, _z=z, _setup=tuple(setup_cmds),
                      _checks=tuple(checks), _cleanup=tuple(cleanup_cmds),
                      _floor=floor, _settle=settle_after):
            live = ctx.settle >= 0.1
            wait = (1.05 if _floor else 0.20) if live else 0.0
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
                client.command("tp @e[type=!minecraft:player] ~500 -200 ~500")
                client.command("kill @e[type=!minecraft:player]")
                fmt = {
                    "x": _x, "z": _z, "bot": ctx.name,
                    "xp1": _x + 1, "xp2": _x + 2, "xp3": _x + 3,
                    "xm1": _x - 1, "xm2": _x - 2, "xm3": _x - 3,
                    "zp1": _z + 1, "zp2": _z + 2, "zp3": _z + 3,
                    "zm1": _z - 1, "zm2": _z - 2, "zm3": _z - 3,
                }
                def _fmt(s):
                    for k, v in fmt.items():
                        s = s.replace("{" + k + "}", str(v))
                    return s
                for cmd in _setup:
                    client.command(_fmt(cmd))
                if live and _settle > 0:
                    time.sleep(_settle)
                out = {}
                for key, check_cmd in _checks:
                    out[key] = (
                        edge_run_for_key_fn(
                            client, ctx, _fmt(check_cmd),
                            expect="commands.seed.success",
                        )
                        == "commands.seed.success"
                    )
                for cmd in _cleanup:
                    client.command(_fmt(cmd))
                client.command("tp @e[type=!minecraft:player] ~500 -200 ~500")
                client.command("kill @e[type=!minecraft:player]")
                return out

        scenarios.append((name, _scenario, expected))

    _i = 0
    def add(name, setup_cmds, checks, **kw):
        nonlocal _i
        _add(name, _i, setup_cmds, checks, **kw)
        _i += 1

    blocks = [
        "minecraft:oak_stairs[facing=north,half=top,shape=straight]",
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight]",
        "minecraft:oak_log[axis=x]", "minecraft:oak_log[axis=z]",
        "minecraft:stone_slab[type=top]", "minecraft:stone_slab[type=double]",
        "minecraft:barrel[facing=up,open=true]", "minecraft:barrel[facing=west,open=false]",
        "minecraft:furnace[facing=south,lit=false]", "minecraft:dispenser[facing=down]",
        "minecraft:dropper[facing=north]", "minecraft:hopper[facing=east,enabled=true]",
        "minecraft:observer[facing=west]", "minecraft:piston[facing=up]",
        "minecraft:sticky_piston[facing=south]", "minecraft:chiseled_bookshelf[facing=north]",
        "minecraft:crafter[orientation=north_up]", "minecraft:decorated_pot[facing=east]",
        "minecraft:redstone_lamp[lit=false]", "minecraft:emerald_block",
    ]
    for bi, blk in enumerate(blocks):
        short = blk.split(":")[1].split("[")[0][:12]
        add(f"w1458_cl_norm_{bi:02d}_{short}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {blk}",
                "execute store result score r1 cl_o run clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z} replace normal",
            ],
            [("ok", f"execute if score r1 cl_o matches 1 if block {{xp2}} 79 {{z}} {blk} if block {{x}} 79 {{z}} {blk} run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_move_{bi:02d}_{short}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {blk}",
                "execute store result score r1 cl_o run clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z} replace move",
            ],
            [("ok", f"execute if score r1 cl_o matches 1 if block {{xp2}} 79 {{z}} {blk} if block {{x}} 79 {{z}} minecraft:air run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_forc_{bi:02d}_{short}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {blk}",
                "setblock {xp1} 79 {z} minecraft:gold_block",
                "execute store result score r1 cl_o run clone {x} 79 {z} {xp1} 79 {z} {xp1} 79 {z} replace force",
            ],
            [("ok", f"execute if score r1 cl_o matches 2 if block {{xp1}} 79 {{z}} {blk} if block {{xp2}} 79 {{z}} minecraft:gold_block run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_ovfl_{bi:02d}_{short}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {blk}",
                "setblock {xp1} 79 {z} minecraft:gold_block",
                "execute store success score r1 cl_o run clone {x} 79 {z} {xp1} 79 {z} {xp1} 79 {z} replace normal",
            ],
            [("ok", "execute if score r1 cl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])

    for mi in range(25):
        add(f"w1458_cl_mask_{mi:02d}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                "setblock {x} 79 {z} minecraft:diamond_block",
                "setblock {xp1} 79 {z} minecraft:air",
                "setblock {xp2} 79 {z} minecraft:iron_block",
                "setblock {xp3} 79 {z} minecraft:gold_block",
                "execute store result score r1 cl_o run clone {x} 79 {z} {xp1} 79 {z} {xp2} 79 {z} masked normal",
            ],
            [("ok", "execute if score r1 cl_o matches 1 if block {xp2} 79 {z} minecraft:diamond_block if block {xp3} 79 {z} minecraft:gold_block run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_mmov_{mi:02d}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                "setblock {x} 79 {z} minecraft:emerald_block",
                "setblock {xp1} 79 {z} minecraft:air",
                "setblock {xp2} 79 {z} minecraft:iron_block",
                "setblock {xp3} 79 {z} minecraft:gold_block",
                "execute store result score r1 cl_o run clone {x} 79 {z} {xp1} 79 {z} {xp2} 79 {z} masked move",
            ],
            [("ok", "execute if score r1 cl_o matches 1 if block {x} 79 {z} minecraft:air if block {xp2} 79 {z} minecraft:emerald_block if block {xp3} 79 {z} minecraft:gold_block run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])

    filt_cases = [
        ("minecraft:stone", "minecraft:stone", "minecraft:dirt", "minecraft:stone"),
        ("minecraft:oak_planks", "minecraft:oak_planks", "minecraft:stone", "#minecraft:planks"),
        ("minecraft:oak_log", "minecraft:oak_log", "minecraft:stone", "#minecraft:logs"),
        ("minecraft:white_wool", "minecraft:white_wool", "minecraft:glass", "#minecraft:wool"),
        ("minecraft:red_wool", "minecraft:red_wool", "minecraft:stone", "#minecraft:wool"),
        ("minecraft:oak_stairs[facing=north]", "minecraft:oak_stairs[facing=north]", "minecraft:oak_stairs[facing=south]", "minecraft:oak_stairs[facing=north]"),
        ("minecraft:diamond_block", "minecraft:diamond_block", "minecraft:gold_block", "minecraft:diamond_block"),
        ("minecraft:iron_block", "minecraft:iron_block", "minecraft:copper_block", "minecraft:iron_block"),
        ("minecraft:glass", "minecraft:glass", "minecraft:stone", "minecraft:glass"),
        ("minecraft:obsidian", "minecraft:obsidian", "minecraft:cobblestone", "minecraft:obsidian"),
        ("minecraft:sand", "minecraft:sand", "minecraft:stone", "#minecraft:sand"),
        ("minecraft:spruce_planks", "minecraft:spruce_planks", "minecraft:stone", "#minecraft:planks"),
        ("minecraft:coal_ore", "minecraft:coal_ore", "minecraft:stone", "#minecraft:coal_ores"),
        ("minecraft:iron_ore", "minecraft:iron_ore", "minecraft:stone", "#minecraft:iron_ores"),
        ("minecraft:gold_ore", "minecraft:gold_ore", "minecraft:stone", "#minecraft:gold_ores"),
    ]
    for fi, (b1, exp_b1, b2, flt) in enumerate(filt_cases):
        add(f"w1458_cl_fnrm_{fi:02d}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {b1}",
                f"setblock {{xp1}} 79 {{z}} {b2}",
                "setblock {xp2} 79 {z} minecraft:bedrock",
                "setblock {xp3} 79 {z} minecraft:bedrock",
                f"execute store result score r1 cl_o run clone {{x}} 79 {{z}} {{xp1}} 79 {{z}} {{xp2}} 79 {{z}} filtered {flt} normal",
            ],
            [("ok", f"execute if score r1 cl_o matches 1 if block {{xp2}} 79 {{z}} {exp_b1} if block {{xp3}} 79 {{z}} minecraft:bedrock run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_fmov_{fi:02d}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {b1}",
                f"setblock {{xp1}} 79 {{z}} {b2}",
                "setblock {xp2} 79 {z} minecraft:bedrock",
                "setblock {xp3} 79 {z} minecraft:bedrock",
                f"execute store result score r1 cl_o run clone {{x}} 79 {{z}} {{xp1}} 79 {{z}} {{xp2}} 79 {{z}} filtered {flt} move",
            ],
            [("ok", f"execute if score r1 cl_o matches 1 if block {{x}} 79 {{z}} minecraft:air if block {{xp1}} 79 {{z}} {b2} if block {{xp2}} 79 {{z}} {exp_b1} run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_fzer_{fi:02d}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"setblock {{x}} 79 {{z}} {b2}",
                f"execute store success score r1 cl_o run clone {{x}} 79 {{z}} {{x}} 79 {{z}} {{xp2}} 79 {{z}} filtered {flt} normal",
            ],
            [("ok", "execute if score r1 cl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])
        add(f"w1458_cl_cube_{fi:02d}",
            [
                "scoreboard objectives remove cl_o",
                "scoreboard objectives add cl_o dummy",
                f"fill {{xm2}} 79 {{zm2}} {{xm1}} 80 {{zm1}} {b1}",
                "execute store result score r1 cl_o run clone {xm2} 79 {zm2} {xm1} 80 {zm1} {xp1} 79 {zp1} replace normal",
            ],
            [("ok", f"execute if score r1 cl_o matches 8 if block {{xp1}} 79 {{zp1}} {exp_b1} if block {{xp2}} 80 {{zp2}} {exp_b1} run seed")],
            cleanup_cmds=["scoreboard objectives remove cl_o"])

    be_cases = [
        ("minecraft:chest", '{Items:[{Slot:0b,id:"minecraft:diamond",count:5}]}', 'Items[{Slot:0b,id:"minecraft:diamond",count:5}]'),
        ("minecraft:barrel", '{Items:[{Slot:2b,id:"minecraft:emerald",count:3}]}', 'Items[{Slot:2b,id:"minecraft:emerald",count:3}]'),
        ("minecraft:hopper", '{Items:[{Slot:1b,id:"minecraft:iron_ingot",count:7}]}', 'Items[{Slot:1b,id:"minecraft:iron_ingot",count:7}]'),
        ("minecraft:dispenser", '{Items:[{Slot:4b,id:"minecraft:arrow",count:16}]}', 'Items[{Slot:4b,id:"minecraft:arrow",count:16}]'),
        ("minecraft:dropper", '{Items:[{Slot:0b,id:"minecraft:gold_ingot",count:9}]}', 'Items[{Slot:0b,id:"minecraft:gold_ingot",count:9}]'),
        ("minecraft:furnace", '{Items:[{Slot:0b,id:"minecraft:raw_iron",count:4}]}', 'Items[{Slot:0b,id:"minecraft:raw_iron",count:4}]'),
        ("minecraft:blast_furnace", '{Items:[{Slot:0b,id:"minecraft:raw_gold",count:2}]}', 'Items[{Slot:0b,id:"minecraft:raw_gold",count:2}]'),
        ("minecraft:smoker", '{Items:[{Slot:0b,id:"minecraft:beef",count:6}]}', 'Items[{Slot:0b,id:"minecraft:beef",count:6}]'),
        ("minecraft:shulker_box", '{Items:[{Slot:0b,id:"minecraft:apple",count:12}]}', 'Items[{Slot:0b,id:"minecraft:apple",count:12}]'),
        ("minecraft:crafter", '{Items:[{Slot:0b,id:"minecraft:stick",count:8}]}', 'Items[{Slot:0b,id:"minecraft:stick",count:8}]'),
        ("minecraft:decorated_pot", '{item:{id:"minecraft:emerald",count:1}}', 'item.id'),
        ("minecraft:jukebox", '{RecordItem:{id:"minecraft:music_disc_13",count:1}}', 'RecordItem.id'),
        ("minecraft:brewing_stand", '{Items:[{Slot:3b,id:"minecraft:nether_wart",count:5}]}', 'Items[{Slot:3b,id:"minecraft:nether_wart",count:5}]'),
        ("minecraft:trapped_chest", '{Items:[{Slot:0b,id:"minecraft:coal",count:10}]}', 'Items[{Slot:0b,id:"minecraft:coal",count:10}]'),
        ("minecraft:chiseled_bookshelf", '{Items:[{Slot:0b,id:"minecraft:book",count:1}]}', 'Items[{Slot:0b,id:"minecraft:book",count:1}]'),
    ]
    for bei, (blk, nbt, path) in enumerate(be_cases):
        short = blk.split(":")[1][:12]
        add(f"w1458_cl_ben_{bei:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}{nbt}",
                "clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z} replace normal",
            ],
            [("ok", f"execute if data block {{xp2}} 79 {{z}} {path} run seed")])
        add(f"w1458_cl_bem_{bei:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}{nbt}",
                "clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z} replace move",
            ],
            [("ok", f"execute if data block {{xp2}} 79 {{z}} {path} if block {{x}} 79 {{z}} minecraft:air run seed")])
        add(f"w1458_cl_bek_{bei:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}{nbt}",
                "clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z} masked normal",
            ],
            [("ok", f"execute if data block {{xp2}} 79 {{z}} {path} run seed")])
        add(f"w1458_cl_bef_{bei:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}{nbt}",
                f"clone {{x}} 79 {{z}} {{x}} 79 {{z}} {{xp2}} 79 {{z}} filtered {blk} normal",
            ],
            [("ok", f"execute if data block {{xp2}} 79 {{z}} {path} run seed")])

