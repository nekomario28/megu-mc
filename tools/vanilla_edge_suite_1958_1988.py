"""Vanilla 1.21.1 deep edge-case suite: Waves 1958-1988 (/scoreboard deep operations, trigger, and objective modify)."""
from __future__ import annotations
import time


def register_waves_1958_1988(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 197000 + (idx % 20) * 32
        z = (idx // 20) * 32
        expected = {k: True for k, _ in checks}

        def _scenario(ctx, _x=x, _z=z, _setup=tuple(setup_cmds),
                      _checks=tuple(checks), _cleanup=tuple(cleanup_cmds),
                      _floor=floor, _settle=settle):
            live = ctx.settle >= 0.1
            wait = (1.05 if _floor else 0.20) if live else 0.0
            with play_fn(ctx) as client:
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
                    "xp1": _x + 1, "xp2": _x + 2, "xp3": _x + 3, "xp4": _x + 4,
                    "xm1": _x - 1, "xm2": _x - 2, "xm3": _x - 3, "xm4": _x - 4,
                    "zp1": _z + 1, "zp2": _z + 2, "zp3": _z + 3, "zp4": _z + 4,
                    "zm1": _z - 1, "zm2": _z - 2, "zm3": _z - 3, "zm4": _z - 4,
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

    # 1) Arithmetic & comparison ops (150 scenarios)
    op_cases = [
        ("+=", 10, 5, 15), ("+=", -10, 25, 15), ("+=", 0, -7, -7),
        ("-=", 10, 5, 5), ("-=", 5, 12, -7), ("-=", -4, -9, 5),
        ("*=", 6, 7, 42), ("*=", -3, 8, -24), ("*=", -4, -5, 20), ("*=", 99, 0, 0),
        ("/=", 20, 4, 5), ("/=", 7, 2, 3), ("/=", -7, 2, -4), ("/=", 7, -2, -4), ("/=", -7, -2, 3),
        ("%=", 7, 3, 1), ("%=", 10, 5, 0), ("%=", -7, 3, 2), ("%=", -1, 5, 4), ("%=", 17, 6, 5),
        ("=", 10, 99, 99), ("=", -5, 0, 0),
        ("<", 10, 5, 5), ("<", 3, 9, 3), ("<", -8, -2, -8),
        (">", 10, 5, 10), (">", 3, 9, 9), (">", -8, -2, -2),
        ("><", 11, 22, 22), ("><", -3, 7, 7),
    ]
    for oi, (op, a, b, want) in enumerate(op_cases):
        for rep in range(5):
            add(f"w1958_op_{oi:02d}_{rep}",
                [
                    "scoreboard objectives remove sb_o",
                    "scoreboard objectives add sb_o dummy",
                    f"scoreboard players set a sb_o {a}",
                    f"scoreboard players set b sb_o {b}",
                    f"scoreboard players operation a sb_o {op} b sb_o",
                ],
                [("ok", f"execute if score a sb_o matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove sb_o"],
                floor=False)

    # 2) Division/modulo by zero (leaves target unchanged, returns 0) - 25 scenarios
    for zi in range(25):
        v = zi * 3 + 7
        op = "/=" if zi % 2 == 0 else "%="
        add(f"w1958_div0_{zi:02d}",
            [
                "scoreboard objectives remove sb_o",
                "scoreboard objectives add sb_o dummy",
                f"scoreboard players set a sb_o {v}",
                "scoreboard players set z sb_o 0",
                "scoreboard players set r1 sb_o 1",
                f"execute store success score r1 sb_o run scoreboard players operation a sb_o {op} z sb_o",
            ],
            [("ok", f"execute if score r1 sb_o matches 0 if score a sb_o matches {v} run seed")],
            cleanup_cmds=["scoreboard objectives remove sb_o"],
            floor=False)

    # 3) trigger lifecycle (disabled -> fail, enable -> bare/add/set -> auto-disabled) - 50 scenarios
    for ti in range(25):
        add(f"w1958_trg_add_{ti:02d}",
            [
                "scoreboard objectives remove tr_o",
                "scoreboard objectives add tr_o trigger",
                "scoreboard players set r0 tr_o 1",
                "execute store success score r0 tr_o run trigger tr_o",
                "scoreboard players enable @s tr_o",
                f"execute store result score r1 tr_o run trigger tr_o add {ti + 1}",
                "scoreboard players set r2 tr_o 1",
                "execute store success score r2 tr_o run trigger tr_o",
            ],
            [("ok", f"execute if score r0 tr_o matches 0 if score r1 tr_o matches {ti + 1} if score r2 tr_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_o"],
            floor=False)
        add(f"w1958_trg_set_{ti:02d}",
            [
                "scoreboard objectives remove tr_o",
                "scoreboard objectives add tr_o trigger",
                "scoreboard players enable @s tr_o",
                f"execute store result score r1 tr_o run trigger tr_o set {ti * 5 - 20}",
                "execute store result score r2 tr_o run scoreboard players get @s tr_o",
            ],
            [("ok", f"execute if score r1 tr_o matches {ti * 5 - 20} if score r2 tr_o matches {ti * 5 - 20} run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_o"],
            floor=False)

    # 4) players reset / add / remove / objective modify - 25 scenarios
    for mi in range(25):
        add(f"w1958_mod_{mi:02d}",
            [
                "scoreboard objectives remove sb_o",
                "scoreboard objectives add sb_o dummy",
                f"scoreboard players set p1 sb_o {mi + 10}",
                "scoreboard players add p1 sb_o 5",
                "scoreboard players remove p1 sb_o 3",
                "execute store result score r1 sb_o run scoreboard players get p1 sb_o",
                "scoreboard players reset p1 sb_o",
                "scoreboard players set r2 sb_o 0",
                "execute store success score r2 sb_o if score p1 sb_o matches ..",
            ],
            [("ok", f"execute if score r1 sb_o matches {mi + 12} if score r2 sb_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove sb_o"],
            floor=False)
