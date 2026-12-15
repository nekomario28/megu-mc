"""Waves 1768-1798: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1768_1798(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1768-1798 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 191000 + 20 * (idx % 25)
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

    criteria = [
        "dummy", "trigger", "deathCount", "playerKillCount", "totalKillCount",
        "health", "xp", "level", "food", "air", "armor",
        "minecraft.custom:minecraft.jump", "minecraft.custom:minecraft.deaths",
        "minecraft.custom:minecraft.play_time", "minecraft.custom:minecraft.walk_one_cm",
        "minecraft.mined:minecraft.stone", "minecraft.mined:minecraft.dirt",
        "minecraft.used:minecraft.diamond_pickaxe", "minecraft.used:minecraft.stone",
        "minecraft.crafted:minecraft.stick", "minecraft.picked_up:minecraft.diamond",
        "minecraft.dropped:minecraft.cobblestone", "minecraft.killed:minecraft.zombie",
        "minecraft.killed_by:minecraft.skeleton", "teamkill.red", "teamkill.blue",
        "killedByTeam.red", "killedByTeam.blue", "minecraft.broken:minecraft.iron_pickaxe",
        "minecraft.custom:minecraft.sprint_one_cm",
    ]
    for ci, crit in enumerate(criteria):
        add(f"w1768_crit_add_{ci:02d}",
            [
                "scoreboard objectives remove sc_c",
                "scoreboard objectives remove sc_r",
                "scoreboard objectives add sc_r dummy",
                f"execute store success score r1 sc_r run scoreboard objectives add sc_c {crit}",
                f"execute store success score r2 sc_r run scoreboard objectives add sc_c {crit}",
            ],
            [("ok", "execute if score r1 sc_r matches 1 if score r2 sc_r matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove sc_c", "scoreboard objectives remove sc_r"],
            floor=False)
        add(f"w1768_crit_rem_{ci:02d}",
            [
                "scoreboard objectives remove sc_c",
                "scoreboard objectives remove sc_r",
                "scoreboard objectives add sc_r dummy",
                f"scoreboard objectives add sc_c {crit}",
                "execute store success score r1 sc_r run scoreboard objectives remove sc_c",
                "execute store success score r2 sc_r run scoreboard objectives remove sc_c",
            ],
            [("ok", "execute if score r1 sc_r matches 1 if score r2 sc_r matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove sc_r"],
            floor=False)

    slots = [
        "list", "sidebar", "below_name",
        "sidebar.team.red", "sidebar.team.blue", "sidebar.team.green",
        "sidebar.team.gold", "sidebar.team.aqua", "sidebar.team.yellow",
        "sidebar.team.white",
    ]
    for si, sl in enumerate(slots):
        add(f"w1768_disp_{si:02d}",
            [
                "scoreboard objectives remove sc_d",
                "scoreboard objectives remove sc_r",
                "scoreboard objectives add sc_d dummy",
                "scoreboard objectives add sc_r dummy",
                f"scoreboard objectives setdisplay {sl}",
                f"execute store success score r1 sc_r run scoreboard objectives setdisplay {sl} sc_d",
                f"execute store success score r2 sc_r run scoreboard objectives setdisplay {sl} sc_d",
                f"execute store success score r3 sc_r run scoreboard objectives setdisplay {sl}",
                f"execute store success score r4 sc_r run scoreboard objectives setdisplay {sl}",
            ],
            [("ok", "execute if score r1 sc_r matches 1 if score r2 sc_r matches 0 if score r3 sc_r matches 1 if score r4 sc_r matches 0 run seed")],
            cleanup_cmds=[f"scoreboard objectives setdisplay {sl}", "scoreboard objectives remove sc_d", "scoreboard objectives remove sc_r"],
            floor=False)
    mod_cmds = [
        'displayname "Custom"',
        "rendertype hearts",
        "rendertype integer",
        "displayautoupdate true",
        "displayautoupdate false",
        "numberformat blank",
        'numberformat styled {"color":"gold"}',
        'numberformat fixed "MAX"',
        "numberformat",
    ]
    for mi, mc in enumerate(mod_cmds):
        for rep in range(5):
            add(f"w1768_mod_{mi:02d}_{rep}",
                [
                    "scoreboard objectives remove sc_m",
                    "scoreboard objectives remove sc_r",
                    "scoreboard objectives add sc_m dummy",
                    "scoreboard objectives add sc_r dummy",
                    f"execute store success score r1 sc_r run scoreboard objectives modify sc_m {mc}",
                ],
                [("ok", "execute if score r1 sc_r matches 1 run seed")],
                cleanup_cmds=["scoreboard objectives remove sc_m", "scoreboard objectives remove sc_r"],
                floor=False)
    for pi in range(15):
        add(f"w1768_pdisp_{pi:02d}",
            [
                "scoreboard objectives remove sc_p",
                "scoreboard objectives remove sc_r",
                "scoreboard objectives add sc_p dummy",
                "scoreboard objectives add sc_r dummy",
                "scoreboard players set p1 sc_p 42",
                'execute store success score r1 sc_r run scoreboard players display name p1 sc_p "PlayerOne"',
                "execute store success score r2 sc_r run scoreboard players display numberformat p1 sc_p blank",
                "execute store success score r3 sc_r run scoreboard players display name p1 sc_p",
                "execute store success score r4 sc_r run scoreboard players display numberformat p1 sc_p",
            ],
            [("ok", "execute if score r1 sc_r matches 1 if score r2 sc_r matches 1 if score r3 sc_r matches 1 if score r4 sc_r matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sc_p", "scoreboard objectives remove sc_r"],
            floor=False)

    math_cases = [
        (2147483647, "+=", 1, -2147483648, 1),
        (-2147483648, "-=", 1, 2147483647, 1),
        (100000, "*=", 100000, 1410065408, 1),
        (-2147483648, "/=", -1, -2147483648, 1),
        (10, "/=", 0, 10, 0),
        (10, "%=", 0, 10, 0),
        (0, "/=", 0, 0, 0),
        (0, "%=", 0, 0, 0),
        (-7, "/=", 2, -4, 1),
        (-7, "%=", 2, 1, 1),
        (7, "/=", -2, -4, 1),
        (7, "%=", -2, -1, 1),
        (-7, "/=", -2, 3, 1),
        (-7, "%=", -2, -1, 1),
        (-1, "/=", 3, -1, 1),
        (-1, "%=", 3, 2, 1),
        (1, "/=", -3, -1, 1),
        (1, "%=", -3, -2, 1),
        (5, "<", 3, 3, 1),
        (5, "<", 9, 5, 1),
        (5, ">", 9, 9, 1),
        (5, ">", 3, 5, 1),
        (-10, "<", -20, -20, 1),
        (-10, ">", -20, -10, 1),
    ]
    for mi, (a, op, b, want, wok) in enumerate(math_cases):
        for rep in range(5):
            add(f"w1768_mth_{mi:02d}_{rep}",
                [
                    "scoreboard objectives remove sm_o",
                    "scoreboard objectives add sm_o dummy",
                    f"scoreboard players set a sm_o {a}",
                    f"scoreboard players set b sm_o {b}",
                    f"execute store success score ok sm_o run scoreboard players operation a sm_o {op} b sm_o",
                ],
                [("ok", f"execute if score ok sm_o matches {wok} if score a sm_o matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove sm_o"],
                floor=False)

