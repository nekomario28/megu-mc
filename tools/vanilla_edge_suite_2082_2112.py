"""Vanilla 1.21.1 deep edge-case suite: Waves 2082-2112 (/bossbar deep lifecycle, colors, styles, and edge cases)."""
from __future__ import annotations
import time


def register_waves_2082_2112(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 201000 + (idx % 20) * 32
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

    colors = ["blue", "green", "pink", "purple", "red", "white", "yellow"]
    styles = ["progress", "notched_6", "notched_10", "notched_12", "notched_20"]
    # 1) All 7 colors x 5 styles = 35 x 2 = 70 scenarios
    idx = 0
    for col in colors:
        for sty in styles:
            bid = f"t:b{idx}"
            add(f"w2082_bb_cs_{idx:02d}",
                [
                    "scoreboard objectives remove bb_o",
                    "scoreboard objectives add bb_o dummy",
                    f'bossbar add {bid} "Bar"',
                    f"execute store success score r1 bb_o run bossbar set {bid} color {col}",
                    f"execute store success score r2 bb_o run bossbar set {bid} color {col}",
                    f"execute store success score r3 bb_o run bossbar set {bid} style {sty}",
                    f"execute store success score r4 bb_o run bossbar set {bid} style {sty}",
                ],
                [("ok", f"execute if score r1 bb_o matches {0 if col == 'white' else 1} if score r2 bb_o matches 0 if score r3 bb_o matches {0 if sty == 'progress' else 1} if score r4 bb_o matches 0 run seed")],
                cleanup_cmds=[f"bossbar remove {bid}", "scoreboard objectives remove bb_o"],
                floor=False)
            add(f"w2082_bb_vm_{idx:02d}",
                [
                    "scoreboard objectives remove bb_o",
                    "scoreboard objectives add bb_o dummy",
                    f'bossbar add {bid} "Bar"',
                    f"bossbar set {bid} max {(idx + 1) * 10}",
                    f"bossbar set {bid} value {(idx + 1) * 5}",
                    f"execute store result score r1 bb_o run bossbar get {bid} max",
                    f"execute store result score r2 bb_o run bossbar get {bid} value",
                ],
                [("ok", f"execute if score r1 bb_o matches {(idx + 1) * 10} if score r2 bb_o matches {(idx + 1) * 5} run seed")],
                cleanup_cmds=[f"bossbar remove {bid}", "scoreboard objectives remove bb_o"],
                floor=False)
            idx += 1

    # 2) visible toggle & idempotence (60 scenarios)
    for vi in range(30):
        bid = f"t:v{vi}"
        add(f"w2082_bb_vis_{vi:02d}",
            [
                "scoreboard objectives remove bb_o",
                "scoreboard objectives add bb_o dummy",
                f'bossbar add {bid} "V"',
                f"execute store result score r0 bb_o run bossbar get {bid} visible",
                f"execute store success score r1 bb_o run bossbar set {bid} visible false",
                f"execute store success score r2 bb_o run bossbar set {bid} visible false",
                f"execute store result score r3 bb_o run bossbar get {bid} visible",
                f"execute store success score r4 bb_o run bossbar set {bid} visible true",
            ],
            [("ok", "execute if score r0 bb_o matches 1 if score r1 bb_o matches 1 if score r2 bb_o matches 0 if score r3 bb_o matches 0 if score r4 bb_o matches 1 run seed")],
            cleanup_cmds=[f"bossbar remove {bid}", "scoreboard objectives remove bb_o"],
            floor=False)
        add(f"w2082_bb_plr_{vi:02d}",
            [
                "scoreboard objectives remove bb_o",
                "scoreboard objectives add bb_o dummy",
                f'bossbar add {bid} "P"',
                f"execute store result score r0 bb_o run bossbar get {bid} players",
                f"bossbar set {bid} players @s",
                f"execute store result score r1 bb_o run bossbar get {bid} players",
                f"bossbar set {bid} players",
                f"execute store result score r2 bb_o run bossbar get {bid} players",
            ],
            [("ok", "execute if score r0 bb_o matches 0 if score r1 bb_o matches 1 if score r2 bb_o matches 0 run seed")],
            cleanup_cmds=[f"bossbar remove {bid}", "scoreboard objectives remove bb_o"],
            floor=False)

    # 3) add/remove/duplicate/missing/list counts (120 scenarios)
    for li in range(40):
        b1, b2 = f"t:l{li}a", f"t:l{li}b"
        add(f"w2082_bb_dup_{li:02d}",
            [
                "scoreboard objectives remove bb_o",
                "scoreboard objectives add bb_o dummy",
                f'execute store success score r1 bb_o run bossbar add {b1} "A"',
                "scoreboard players set r2 bb_o 1",
                f'execute store success score r2 bb_o run bossbar add {b1} "A2"',
                f"execute store success score r3 bb_o run bossbar remove {b1}",
                "scoreboard players set r4 bb_o 1",
                f"execute store success score r4 bb_o run bossbar remove {b1}",
            ],
            [("ok", "execute if score r1 bb_o matches 1 if score r2 bb_o matches 0 if score r3 bb_o matches 1 if score r4 bb_o matches 0 run seed")],
            cleanup_cmds=[f"bossbar remove {b1}", "scoreboard objectives remove bb_o"],
            floor=False)
        add(f"w2082_bb_lst_{li:02d}",
            [
                "scoreboard objectives remove bb_o",
                "scoreboard objectives add bb_o dummy",
                f'bossbar add {b1} "A"',
                f'bossbar add {b2} "B"',
                "execute store result score r1 bb_o run bossbar list",
                f"bossbar remove {b1}",
                f"bossbar remove {b2}",
                "execute store result score r2 bb_o run bossbar list",
            ],
            [("ok", "execute if score r1 bb_o matches 2.. if score r2 bb_o matches 0.. if score r1 bb_o > r2 bb_o run seed")],
            cleanup_cmds=[f"bossbar remove {b1}", f"bossbar remove {b2}", "scoreboard objectives remove bb_o"],
            floor=False)
        add(f"w2082_bb_mis_{li:02d}",
            [
                "scoreboard objectives remove bb_o",
                "scoreboard objectives add bb_o dummy",
                "scoreboard players set r1 bb_o 1",
                f"execute store success score r1 bb_o run bossbar get t:nope_{li} value",
                "scoreboard players set r2 bb_o 1",
                f"execute store success score r2 bb_o run bossbar set t:nope_{li} value 5",
            ],
            [("ok", "execute if score r1 bb_o matches 0 if score r2 bb_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove bb_o"],
            floor=False)
