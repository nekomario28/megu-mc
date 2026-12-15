"""Waves 1489-1519: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1489_1519(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1489-1519 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 182000 + 20 * (idx % 25)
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

    dims = [
        (0, 0, 0, 1, 1),
        (1, 1, 1, 8, 8),
        (2, 2, 2, 27, 26),
        (3, 2, 2, 36, 34),
        (3, 3, 2, 48, 44),
        (3, 3, 3, 64, 56),
        (4, 2, 2, 45, 42),
        (2, 3, 2, 36, 34),
        (2, 2, 3, 36, 34),
        (4, 3, 2, 60, 54),
    ]
    mats = ["minecraft:stone", "minecraft:oak_planks", "minecraft:glass"]
    fi = 0
    for dx, dy, dz, hol_cnt, out_cnt in dims:
        for mat in mats:
            short = mat.split(":")[1][:6]
            check_int = " if block {xm1} 80 {zm1} minecraft:air" if (dx >= 2 and dy >= 2 and dz >= 2) else ""
            add(f"w1489_fl_hol_{fi:02d}_{short}",
                [
                    "scoreboard objectives remove fl_o",
                    "scoreboard objectives add fl_o dummy",
                    f"execute positioned {{xm2}} 79 {{zm2}} run fill ~ ~ ~ ~{dx} ~{dy} ~{dz} minecraft:gold_block",
                    f"execute positioned {{xm2}} 79 {{zm2}} store result score r1 fl_o run fill ~ ~ ~ ~{dx} ~{dy} ~{dz} {mat} hollow",
                ],
                [("ok", f"execute if score r1 fl_o matches {hol_cnt} if block {{xm2}} 79 {{zm2}} {mat}{check_int} run seed")],
                cleanup_cmds=["scoreboard objectives remove fl_o"])
            check_int2 = " if block {xm1} 80 {zm1} minecraft:gold_block" if (dx >= 2 and dy >= 2 and dz >= 2) else ""
            add(f"w1489_fl_out_{fi:02d}_{short}",
                [
                    "scoreboard objectives remove fl_o",
                    "scoreboard objectives add fl_o dummy",
                    f"execute positioned {{xm2}} 79 {{zm2}} run fill ~ ~ ~ ~{dx} ~{dy} ~{dz} minecraft:gold_block",
                    f"execute positioned {{xm2}} 79 {{zm2}} store result score r1 fl_o run fill ~ ~ ~ ~{dx} ~{dy} ~{dz} {mat} outline",
                ],
                [("ok", f"execute if score r1 fl_o matches {out_cnt} if block {{xm2}} 79 {{zm2}} {mat}{check_int2} run seed")],
                cleanup_cmds=["scoreboard objectives remove fl_o"])
            fi += 1

    for ki in range(20):
        add(f"w1489_fl_keep_{ki:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:air",
                "fill {xm1} 79 {zm1} {xp1} 79 {zm1} minecraft:iron_block",
                "setblock {xm1} 79 {z} minecraft:iron_block",
                "setblock {x} 79 {z} minecraft:iron_block",
                "execute store result score r1 fl_o run fill {xm1} 79 {zm1} {xp1} 79 {zp1} minecraft:gold_block keep",
            ],
            [("ok", "execute if score r1 fl_o matches 4 if block {xm1} 79 {zm1} minecraft:iron_block if block {xp1} 79 {zp1} minecraft:gold_block run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])
        add(f"w1489_fl_dest_{ki:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "fill {xm1} 79 {zm1} {xp1} 79 {zm1} minecraft:dirt",
                "execute store result score r1 fl_o run fill {xm1} 79 {zm1} {xp1} 79 {zm1} minecraft:stone destroy",
            ],
            [("ok", "execute if score r1 fl_o matches 3 if block {x} 79 {zm1} minecraft:stone run seed")],
            cleanup_cmds=["kill @e[type=minecraft:item]", "scoreboard objectives remove fl_o"])
        add(f"w1489_fl_noop_{ki:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "fill {xm1} 79 {zm1} {xp1} 79 {zm1} minecraft:diamond_block",
                "execute store success score r1 fl_o run fill {xm1} 79 {zm1} {xp1} 79 {zm1} minecraft:diamond_block",
            ],
            [("ok", "execute if score r1 fl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])

    rep_cases = [
        ("minecraft:dirt", "minecraft:stone", "minecraft:dirt", "minecraft:gold_block"),
        ("minecraft:oak_planks", "minecraft:stone", "#minecraft:planks", "minecraft:diamond_block"),
        ("minecraft:birch_planks", "minecraft:cobblestone", "#minecraft:planks", "minecraft:emerald_block"),
        ("minecraft:oak_log", "minecraft:stone", "#minecraft:logs", "minecraft:iron_block"),
        ("minecraft:white_wool", "minecraft:glass", "#minecraft:wool", "minecraft:red_wool"),
        ("minecraft:oak_stairs[facing=north]", "minecraft:oak_stairs[facing=south]", "minecraft:oak_stairs[facing=north]", "minecraft:gold_block"),
        ("minecraft:stone_slab[type=top]", "minecraft:stone_slab[type=bottom]", "minecraft:stone_slab[type=top]", "minecraft:iron_block"),
        ("minecraft:oak_log[axis=x]", "minecraft:oak_log[axis=y]", "minecraft:oak_log[axis=x]", "minecraft:diamond_block"),
        ("minecraft:coal_ore", "minecraft:stone", "#minecraft:coal_ores", "minecraft:coal_block"),
        ("minecraft:iron_ore", "minecraft:stone", "#minecraft:iron_ores", "minecraft:iron_block"),
        ("minecraft:gold_ore", "minecraft:stone", "#minecraft:gold_ores", "minecraft:gold_block"),
        ("minecraft:diamond_ore", "minecraft:stone", "#minecraft:diamond_ores", "minecraft:diamond_block"),
        ("minecraft:sand", "minecraft:stone", "#minecraft:sand", "minecraft:sandstone"),
        ("minecraft:red_sand", "minecraft:stone", "#minecraft:sand", "minecraft:red_sandstone"),
        ("minecraft:oak_leaves[persistent=true]", "minecraft:stone", "#minecraft:leaves", "minecraft:glass"),
    ]
    for ri, (src1, src2, flt, dst) in enumerate(rep_cases):
        add(f"w1489_fl_rep2_{ri:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                f"setblock {{xm1}} 79 {{z}} {src1}",
                f"setblock {{x}} 79 {{z}} {src2}",
                f"setblock {{xp1}} 79 {{z}} {src1}",
                f"execute store result score r1 fl_o run fill {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} {dst} replace {flt}",
            ],
            [("ok", f"execute if score r1 fl_o matches 2 if block {{xm1}} 79 {{z}} {dst} if block {{x}} 79 {{z}} {src2} if block {{xp1}} 79 {{z}} {dst} run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])
        add(f"w1489_fl_rep0_{ri:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                f"fill {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} {src2}",
                f"execute store success score r1 fl_o run fill {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} {dst} replace {flt}",
            ],
            [("ok", "execute if score r1 fl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])
        add(f"w1489_fl_rep3_{ri:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                f"fill {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} {src1}",
                f"execute store result score r1 fl_o run fill {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} {dst} replace {flt}",
            ],
            [("ok", f"execute if score r1 fl_o matches 3 if block {{x}} 79 {{z}} {dst} run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])
        add(f"w1489_fl_rev_{ri:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                f"fill {{xp1}} 79 {{z}} {{xm1}} 79 {{z}} {src1}",
                f"execute store result score r1 fl_o run fill {{xp1}} 79 {{z}} {{xm1}} 79 {{z}} {dst} replace {flt}",
            ],
            [("ok", f"execute if score r1 fl_o matches 3 if block {{x}} 79 {{z}} {dst} run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])
        add(f"w1489_fl_be_{ri:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                'execute store result score r1 fl_o run fill {xm1} 79 {z} {x} 79 {z} minecraft:chest{Items:[{Slot:0b,id:"minecraft:diamond",count:1}]}',
            ],
            [("ok", 'execute if score r1 fl_o matches 2 if data block {xm1} 79 {z} Items[0].id if data block {x} 79 {z} Items[0].id run seed')],
            cleanup_cmds=["scoreboard objectives remove fl_o"])
        add(f"w1489_fl_rair_{ri:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "setblock {xm1} 79 {z} minecraft:air",
                f"setblock {{x}} 79 {{z}} {src2}",
                "setblock {xp1} 79 {z} minecraft:air",
                f"execute store result score r1 fl_o run fill {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} {dst} replace minecraft:air",
            ],
            [("ok", f"execute if score r1 fl_o matches 2 if block {{xm1}} 79 {{z}} {dst} if block {{x}} 79 {{z}} {src2} run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"])

    for ei in range(20):
        add(f"w1489_fl_big_{ei:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "execute store success score r1 fl_o run fill {x} 79 {z} ~40 ~40 ~40 minecraft:stone",
            ],
            [("ok", "execute if score r1 fl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"],
            floor=False)
        add(f"w1489_fl_oob_{ei:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "execute store success score r1 fl_o run fill {x} 400 {z} {x} 401 {z} minecraft:stone",
            ],
            [("ok", "execute if score r1 fl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"],
            floor=False)

