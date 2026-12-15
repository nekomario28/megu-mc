"""Vanilla 1.21.1 deep edge-case suite: Waves 2113-2143 (/worldborder deep math, clamping, and state)."""
from __future__ import annotations
import time


def register_waves_2113_2143(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 202000 + (idx % 20) * 32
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

    # 1) set & get across sizes + idempotent set=0 (100 scenarios)
    sizes = [1, 2, 10, 25, 50, 100, 250, 500, 1000, 5000, 10000, 50000, 100000, 500000, 1000000, 5000000, 10000000, 20000000, 30000000, 59999968]
    for si, sz in enumerate(sizes):
        for rep in range(5):
            add(f"w2113_wb_set_{si:02d}_{rep}",
                [
                    "scoreboard objectives remove wb_o",
                    "scoreboard objectives add wb_o dummy",
                    "worldborder set 1234",
                    f"execute store success score r1 wb_o run worldborder set {sz}",
                    f"execute store success score r2 wb_o run worldborder set {sz}",
                    "execute store result score r3 wb_o run worldborder get",
                ],
                [("ok", f"execute if score r1 wb_o matches 1 if score r2 wb_o matches 0 if score r3 wb_o matches {sz} run seed")],
                cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove wb_o"],
                floor=False)

    # 2) add positive & negative deltas (75 scenarios)
    deltas = [(100, 50, 150), (100, -40, 60), (500, 250, 750), (1000, -999, 1), (200, 800, 1000),
              (50, 50, 100), (300, -100, 200), (10, 90, 100), (10000, -5000, 5000), (42, 58, 100),
              (80, -30, 50), (120, 80, 200), (600, -200, 400), (25, 75, 100), (150, -50, 100)]
    for di, (base, d, want) in enumerate(deltas):
        for rep in range(5):
            add(f"w2113_wb_add_{di:02d}_{rep}",
                [
                    "scoreboard objectives remove wb_o",
                    "scoreboard objectives add wb_o dummy",
                    f"worldborder set {base}",
                    f"execute store success score r1 wb_o run worldborder add {d}",
                    "execute store result score r2 wb_o run worldborder get",
                ],
                [("ok", f"execute if score r1 wb_o matches 1 if score r2 wb_o matches {want} run seed")],
                cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove wb_o"],
                floor=False)

    # 3) center, damage amount/buffer, warning distance/time idempotence (75 scenarios)
    for ci in range(25):
        cx, cz = ci * 10 - 95, ci * 5 - 47
        add(f"w2113_wb_ctr_{ci:02d}",
            [
                "scoreboard objectives remove wb_o",
                "scoreboard objectives add wb_o dummy",
                f"execute store success score r1 wb_o run worldborder center {cx} {cz}",
            ],
            [("ok", "execute if score r1 wb_o matches 1 run seed")],
            cleanup_cmds=["worldborder center 0 0", "scoreboard objectives remove wb_o"],
            floor=False)
        add(f"w2113_wb_dmg_{ci:02d}",
            [
                "scoreboard objectives remove wb_o",
                "scoreboard objectives add wb_o dummy",
                "worldborder damage amount 0.2",
                "worldborder damage buffer 5.0",
                f"execute store success score r1 wb_o run worldborder damage amount {ci + 1}.5",
                f"execute store success score r2 wb_o run worldborder damage amount {ci + 1}.5",
                f"execute store success score r3 wb_o run worldborder damage buffer {ci + 6}.0",
                f"execute store success score r4 wb_o run worldborder damage buffer {ci + 6}.0",
            ],
            [("ok", "execute if score r1 wb_o matches 1 if score r2 wb_o matches 0 if score r3 wb_o matches 1 if score r4 wb_o matches 0 run seed")],
            cleanup_cmds=["worldborder damage amount 0.2", "worldborder damage buffer 5.0", "scoreboard objectives remove wb_o"],
            floor=False)
        add(f"w2113_wb_wrn_{ci:02d}",
            [
                "scoreboard objectives remove wb_o",
                "scoreboard objectives add wb_o dummy",
                "worldborder warning distance 5",
                "worldborder warning time 15",
                f"execute store success score r1 wb_o run worldborder warning distance {ci + 10}",
                f"execute store success score r2 wb_o run worldborder warning distance {ci + 10}",
                f"execute store success score r3 wb_o run worldborder warning time {ci + 20}",
                f"execute store success score r4 wb_o run worldborder warning time {ci + 20}",
            ],
            [("ok", "execute if score r1 wb_o matches 1 if score r2 wb_o matches 0 if score r3 wb_o matches 1 if score r4 wb_o matches 0 run seed")],
            cleanup_cmds=["worldborder warning distance 5", "worldborder warning time 15", "scoreboard objectives remove wb_o"],
            floor=False)
