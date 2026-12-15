"""Vanilla 1.21.1 deep edge-case suite: Waves 2206-2236 (/time, /tick, /weather, and /seed edge cases)."""
from __future__ import annotations
import time


def register_waves_2206_2236(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 205000 + (idx % 20) * 32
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

    # 1) /time set named & numeric + units (t, s, d) + query daytime/day (125 scenarios)
    time_cases = [
        ("day", 1000), ("noon", 6000), ("night", 13000), ("midnight", 18000),
        ("0", 0), ("500", 500), ("12000", 12000), ("23999", 23999),
        ("100t", 100), ("5s", 100), ("60s", 1200), ("1d", 0),
        ("2500", 2500), ("7500", 7500), ("15000", 15000), ("20000", 20000),
        ("10s", 200), ("30s", 600), ("120s", 2400), ("1t", 1),
        ("4000", 4000), ("8000", 8000), ("16000", 16000), ("22000", 22000), ("1234", 1234),
    ]
    for ti, (tval, want) in enumerate(time_cases):
        for rep in range(5):
            add(f"w2206_tm_set_{ti:02d}_{rep}",
                [
                    "scoreboard objectives remove tm_o",
                    "scoreboard objectives add tm_o dummy",
                    "gamerule doDaylightCycle false",
                    f"time set {tval}",
                    "execute store result score r1 tm_o run time query daytime",
                ],
                [("ok", f"execute if score r1 tm_o matches {want} run seed")],
                cleanup_cmds=["gamerule doDaylightCycle true", "time set day", "scoreboard objectives remove tm_o"],
                floor=False)

    # 2) /time add & day counter (50 scenarios)
    for ai in range(25):
        delta = (ai + 1) * 100
        add(f"w2206_tm_add_{ai:02d}",
            [
                "scoreboard objectives remove tm_o",
                "scoreboard objectives add tm_o dummy",
                "gamerule doDaylightCycle false",
                "time set 1000",
                f"time add {delta}",
                "execute store result score r1 tm_o run time query daytime",
            ],
            [("ok", f"execute if score r1 tm_o matches {1000 + delta} run seed")],
            cleanup_cmds=["gamerule doDaylightCycle true", "time set day", "scoreboard objectives remove tm_o"],
            floor=False)
        add(f"w2206_tm_day_{ai:02d}",
            [
                "scoreboard objectives remove tm_o",
                "scoreboard objectives add tm_o dummy",
                "gamerule doDaylightCycle false",
                f"time set {ai + 1}d",
                "execute store result score r1 tm_o run time query day",
            ],
            [("ok", f"execute if score r1 tm_o matches {ai + 1} run seed")],
            cleanup_cmds=["gamerule doDaylightCycle true", "time set day", "scoreboard objectives remove tm_o"],
            floor=False)

    # 3) /tick rate, freeze/unfreeze, query (75 scenarios)
    rates = [1, 5, 10, 15, 20, 25, 30, 40, 50, 60, 80, 100, 150, 200, 500]
    for ri, rate in enumerate(rates):
        for rep in range(5):
            add(f"w2206_tk_rt_{ri:02d}_{rep}",
                [
                    "scoreboard objectives remove tk_o",
                    "scoreboard objectives add tk_o dummy",
                    f"execute store result score r1 tk_o run tick rate {rate}",
                    "execute store success score r2 tk_o run tick freeze",
                    "execute store success score r3 tk_o run tick unfreeze",
                    "tick rate 20",
                ],
                [("ok", f"execute if score r1 tk_o matches {rate} if score r2 tk_o matches 1 if score r3 tk_o matches 1 run seed")],
                cleanup_cmds=["tick unfreeze", "tick rate 20", "scoreboard objectives remove tk_o"],
                floor=False)
