"""Vanilla 1.21.1 deep edge-case suite: Waves 2144-2174 (/xp and /experience deep levels and points math)."""
from __future__ import annotations
import time


def register_waves_2144_2174(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 203000 + (idx % 20) * 32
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

    # 1) Exact Vanilla XP points->level rollover across 0..50 (100 scenarios)
    # Vanilla level cost: L<16: 2L+7, 16..30: 5L-38, >=31: 9L-158
    def xp_for_level(L):
        tot = 0
        for k in range(L):
            tot += (2*k + 7) if k < 16 else ((5*k - 38) if k < 31 else (9*k - 158))
        return tot
    for li in range(50):
        pts = xp_for_level(li) + 3
        add(f"w2144_xp_pt_{li:02d}",
            [
                "scoreboard objectives remove xp_o",
                "scoreboard objectives add xp_o dummy",
                "xp set @s 0 levels",
                "xp set @s 0 points",
                f"xp add @s {pts} points",
                "execute store result score r1 xp_o run xp query @s levels",
                "execute store result score r2 xp_o run xp query @s points",
            ],
            [("ok", f"execute if score r1 xp_o matches {li} if score r2 xp_o matches 2..3 run seed")],
            cleanup_cmds=["xp set @s 0 levels", "xp set @s 0 points", "scoreboard objectives remove xp_o"],
            floor=False)
        add(f"w2144_xp_lv_{li:02d}",
            [
                "scoreboard objectives remove xp_o",
                "scoreboard objectives add xp_o dummy",
                "xp set @s 0 levels",
                "xp set @s 0 points",
                f"experience set @s {li} levels",
                "experience add @s 5 levels",
                "experience add @s -2 levels",
                "execute store result score r1 xp_o run experience query @s levels",
            ],
            [("ok", f"execute if score r1 xp_o matches {li + 3} run seed")],
            cleanup_cmds=["xp set @s 0 levels", "xp set @s 0 points", "scoreboard objectives remove xp_o"],
            floor=False)

    # 2) Negative clamping to 0 (levels & points) (75 scenarios)
    for ni in range(25):
        add(f"w2144_xp_cll_{ni:02d}",
            [
                "scoreboard objectives remove xp_o",
                "scoreboard objectives add xp_o dummy",
                f"xp set @s {ni + 1} levels",
                f"xp add @s -{ni + 50} levels",
                "execute store result score r1 xp_o run xp query @s levels",
            ],
            [("ok", "execute if score r1 xp_o matches 0 run seed")],
            cleanup_cmds=["xp set @s 0 levels", "xp set @s 0 points", "scoreboard objectives remove xp_o"],
            floor=False)
        add(f"w2144_xp_clp_{ni:02d}",
            [
                "scoreboard objectives remove xp_o",
                "scoreboard objectives add xp_o dummy",
                "xp set @s 2 levels",
                "xp set @s 5 points",
                "xp add @s -9999 points",
                "execute store result score r1 xp_o run xp query @s levels",
                "execute store result score r2 xp_o run xp query @s points",
            ],
            [("ok", "execute if score r1 xp_o matches 0 if score r2 xp_o matches 0 run seed")],
            cleanup_cmds=["xp set @s 0 levels", "xp set @s 0 points", "scoreboard objectives remove xp_o"],
            floor=False)
        add(f"w2144_xp_err_{ni:02d}",
            [
                "scoreboard objectives remove xp_o",
                "scoreboard objectives add xp_o dummy",
                "xp set @s 0 levels",
                "scoreboard players set r1 xp_o 1",
                f"execute store success score r1 xp_o run xp set @s {ni + 10} points",
            ],
            [("ok", "execute if score r1 xp_o matches 0 run seed")],
            cleanup_cmds=["xp set @s 0 levels", "xp set @s 0 points", "scoreboard objectives remove xp_o"],
            floor=False)

    # 3) Selector level= matching after xp set/add (75 scenarios)
    for si in range(25):
        lv = si * 2 + 1
        add(f"w2144_xp_sel1_{si:02d}",
            [
                "xp set @s 0 levels",
                f"xp set @s {lv} levels",
            ],
            [("ok", f"execute if entity @s[level={lv}] unless entity @s[level={lv+1}] run seed")],
            cleanup_cmds=["xp set @s 0 levels"],
            floor=False)
        add(f"w2144_xp_sel2_{si:02d}",
            [
                "xp set @s 0 levels",
                f"xp set @s {lv} levels",
            ],
            [("ok", f"execute if entity @s[level={lv-1}..{lv+1}] run seed")],
            cleanup_cmds=["xp set @s 0 levels"],
            floor=False)
        add(f"w2144_xp_nbt_{si:02d}",
            [
                "scoreboard objectives remove xp_o",
                "scoreboard objectives add xp_o dummy",
                "xp set @s 0 levels",
                f"xp set @s {lv} levels",
                "execute store result score r1 xp_o run data get entity @s XpLevel",
            ],
            [("ok", f"execute if score r1 xp_o matches {lv} run seed")],
            cleanup_cmds=["xp set @s 0 levels", "scoreboard objectives remove xp_o"],
            floor=False)
