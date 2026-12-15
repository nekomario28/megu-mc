"""Waves 1675-1705: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1675_1705(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1675-1705 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 188000 + 20 * (idx % 25)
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

    align_cases = [
        ("x", "1.7 80.7 1.7", "1.0 80.7 1.7"),
        ("x", "-0.3 80.7 1.7", "-1.0 80.7 1.7"),
        ("y", "1.7 80.9 1.7", "1.7 80.0 1.7"),
        ("z", "1.7 80.7 -0.1", "1.7 80.7 -1.0"),
        ("xy", "-1.2 80.8 2.5", "-2.0 80.0 2.5"),
        ("xz", "-0.5 80.5 -0.5", "-1.0 80.5 -1.0"),
        ("yz", "2.9 80.9 -2.1", "2.9 80.0 -3.0"),
        ("xyz", "1.9 80.9 1.9", "1.0 80.0 1.0"),
        ("xyz", "-0.01 80.01 -0.99", "-1.0 80.0 -1.0"),
        ("xyz", "-3.5 81.2 -4.8", "-4.0 81.0 -5.0"),
    ]
    for ai, (axes, pos, want) in enumerate(align_cases):
        px, py, pz = [float(v) for v in pos.split()]
        wx, wy, wz = [int(round(float(v) * 10)) for v in want.split()]
        for rep in range(7):
            add(f"w1675_aln_{ai:02d}_{axes}_{rep}",
                [
                    "scoreboard objectives remove ex_o",
                    "scoreboard objectives add ex_o dummy",
                    f"execute positioned {px} {py} {pz} align {axes} run summon minecraft:marker ~ ~ ~ {{Tags:[\"am\"]}}",
                    "execute store result score rx ex_o run data get entity @e[tag=am,limit=1] Pos[0] 10",
                    "execute store result score ry ex_o run data get entity @e[tag=am,limit=1] Pos[1] 10",
                    "execute store result score rz ex_o run data get entity @e[tag=am,limit=1] Pos[2] 10",
                ],
                [("ok", f"execute if score rx ex_o matches {wx} if score ry ex_o matches {wy} if score rz ex_o matches {wz} run seed")],
                cleanup_cmds=["scoreboard objectives remove ex_o"],
                floor=False)

    rot_cases = [
        (0, 0, 5, 0, 0, 5),
        (90, 0, 5, -5, 0, 0),
        (180, 0, 5, 0, 0, -5),
        (-90, 0, 5, 5, 0, 0),
        (0, -90, 5, 0, 5, 0),
        (0, 90, 5, 0, -5, 0),
        (0, 0, 10, 0, 0, 10),
        (90, 0, 10, -10, 0, 0),
        (180, 0, 10, 0, 0, -10),
        (-90, 0, 10, 10, 0, 0),
        (0, -90, 4, 0, 4, 0),
        (0, 90, 4, 0, -4, 0),
    ]
    for ri, (yaw, pitch, dist, dx, dy, dz) in enumerate(rot_cases):
        for rep in range(5):
            add(f"w1675_rot_{ri:02d}_{rep}",
                [
                    "scoreboard objectives remove ex_o",
                    "scoreboard objectives add ex_o dummy",
                    f"execute positioned {{x}} 80 {{z}} rotated {yaw} {pitch} positioned ^ ^ ^{dist} run summon minecraft:marker ~ ~ ~ {{Tags:[\"rm\"]}}",
                ],
                [("ok", f"execute positioned {{x}} 80 {{z}} positioned ~{dx} ~{dy} ~{dz} if entity @e[tag=rm,distance=..1.5] run seed")],
                cleanup_cmds=["scoreboard objectives remove ex_o"])

    for bi in range(15):
        add(f"w1675_blk_all_{bi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "setblock {xm2} 79 {z} minecraft:stone",
                "setblock {xm1} 79 {z} minecraft:gold_block",
                "setblock {xm2} 80 {z} minecraft:air",
                "setblock {xm1} 80 {z} minecraft:iron_block",
                "clone {xm2} 79 {z} {xm1} 80 {z} {xp1} 79 {z} replace normal",
                "execute store result score r1 ex_o if blocks {xm2} 79 {z} {xm1} 80 {z} {xp1} 79 {z} all",
            ],
            [("ok", "execute if score r1 ex_o matches 4 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1675_blk_msk_{bi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "setblock {xm2} 79 {z} minecraft:stone",
                "setblock {xm1} 79 {z} minecraft:gold_block",
                "setblock {xm2} 80 {z} minecraft:air",
                "setblock {xm1} 80 {z} minecraft:iron_block",
                "clone {xm2} 79 {z} {xm1} 80 {z} {xp1} 79 {z} replace normal",
                "setblock {xp1} 80 {z} minecraft:diamond_block",
                "execute store result score r1 ex_o if blocks {xm2} 79 {z} {xm1} 80 {z} {xp1} 79 {z} masked",
                "execute store success score r2 ex_o if blocks {xm2} 79 {z} {xm1} 80 {z} {xp1} 79 {z} all",
            ],
            [("ok", "execute if score r1 ex_o matches 3 if score r2 ex_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1675_blk_unl_{bi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "setblock {xm1} 79 {z} minecraft:stone",
                "setblock {xp1} 79 {z} minecraft:dirt",
                "execute store success score r1 ex_o unless blocks {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} all",
            ],
            [("ok", "execute if score r1 ex_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1675_blk_stm_{bi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "setblock {xm1} 79 {z} minecraft:oak_stairs[facing=north]",
                "setblock {xp1} 79 {z} minecraft:oak_stairs[facing=south]",
                "execute store success score r1 ex_o if blocks {xm1} 79 {z} {xm1} 79 {z} {xp1} 79 {z} all",
            ],
            [("ok", "execute if score r1 ex_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])

    for di in range(20):
        add(f"w1675_lod_{di:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "execute store success score r1 ex_o if loaded {x} 80 {z}",
                "execute store success score r2 ex_o if loaded 999999 80 999999",
            ],
            [("ok", "execute if score r1 ex_o matches 1 if score r2 ex_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"],
            floor=False)
        add(f"w1675_dim_{di:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "execute store success score r1 ex_o if dimension minecraft:overworld",
                "execute store success score r2 ex_o if dimension minecraft:the_nether",
                "execute in minecraft:the_nether store success score r3 ex_o if dimension minecraft:the_nether",
                "execute in minecraft:the_end store success score r4 ex_o if dimension minecraft:the_end",
            ],
            [("ok", "execute if score r1 ex_o matches 1 if score r2 ex_o matches 0 if score r3 ex_o matches 1 if score r4 ex_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"],
            floor=False)
        add(f"w1675_anc_{di:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "execute as @s at @s anchored feet positioned ^ ^ ^0 run summon minecraft:marker ~ ~ ~ {Tags:[\"af\"]}",
                "execute as @s at @s anchored eyes positioned ^ ^ ^0 run summon minecraft:marker ~ ~ ~ {Tags:[\"ae\"]}",
                "execute store result score yf ex_o run data get entity @e[tag=af,limit=1] Pos[1] 100",
                "execute store result score ye ex_o run data get entity @e[tag=ae,limit=1] Pos[1] 100",
                "scoreboard players operation ye ex_o -= yf ex_o",
            ],
            [("ok", "execute if score ye ex_o matches 160..165 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"],
            floor=False)

