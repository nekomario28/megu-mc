"""Waves 1892-1926: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1892_1926(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1892-1926 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 195000 + 20 * (idx % 25)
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

    for ti in range(20):
        add(f"w1892_tag_id_{ti:02d}",
            [
                "scoreboard objectives remove tg_o",
                "scoreboard objectives add tg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"base\"],NoAI:1b}",
                "execute store success score r1 tg_o run tag @e[tag=base,limit=1] add t1",
                "execute store success score r2 tg_o run tag @e[tag=base,limit=1] add t1",
                "execute store success score r3 tg_o run tag @e[tag=base,limit=1] remove t1",
                "execute store success score r4 tg_o run tag @e[tag=base,limit=1] remove t1",
            ],
            [("ok", "execute if score r1 tg_o matches 1 if score r2 tg_o matches 0 if score r3 tg_o matches 1 if score r4 tg_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove tg_o"])
        add(f"w1892_tag_cnt_{ti:02d}",
            [
                "scoreboard objectives remove tg_o",
                "scoreboard objectives add tg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"base\",\"a\",\"b\",\"c\"],NoAI:1b}",
                "execute store result score r1 tg_o run tag @e[tag=base,limit=1] list",
            ],
            [("ok", "execute if score r1 tg_o matches 4 run seed")],
            cleanup_cmds=["scoreboard objectives remove tg_o"])
        add(f"w1892_tag_mlt_{ti:02d}",
            [
                "scoreboard objectives remove tg_o",
                "scoreboard objectives add tg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"m\",\"has\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"m\"],NoAI:1b}",
                "summon minecraft:pig {xp2} 80 {z} {Tags:[\"m\"],NoAI:1b}",
                "execute store result score r1 tg_o run tag @e[tag=m] add has",
            ],
            [("ok", "execute if score r1 tg_o matches 2 run seed")],
            cleanup_cmds=["scoreboard objectives remove tg_o"])

    team_mods = [
        ('displayName "RedTeam"', 1),
        ("color red", 1),
        ("color blue", 1),
        ("color reset", 1),
        ("friendlyFire false", 1),
        ("friendlyFire true", 1),
        ("seeFriendlyInvisibles false", 1),
        ("seeFriendlyInvisibles true", 1),
        ("nametagVisibility never", 1),
        ("nametagVisibility hideForOtherTeams", 1),
        ("nametagVisibility hideForOwnTeam", 1),
        ("nametagVisibility always", 1),
        ("deathMessageVisibility never", 1),
        ("deathMessageVisibility hideForOtherTeams", 1),
        ("deathMessageVisibility always", 1),
        ("collisionRule never", 1),
        ("collisionRule pushOtherTeams", 1),
        ("collisionRule pushOwnTeam", 1),
        ("collisionRule always", 1),
        ('prefix "[R] "', 1),
        ('suffix " !"', 1),
    ]
    for mi, (opt, _) in enumerate(team_mods):
        add(f"w1892_tm_mod_{mi:02d}",
            [
                "scoreboard objectives remove tm_o",
                "scoreboard objectives add tm_o dummy",
                "team remove t_m",
                "team add t_m",
                "team modify t_m color gold",
                "team modify t_m friendlyFire false",
                "team modify t_m seeFriendlyInvisibles false",
                "team modify t_m nametagVisibility hideForOwnTeam",
                "team modify t_m deathMessageVisibility hideForOwnTeam",
                "team modify t_m collisionRule pushOwnTeam",
                f"team modify t_m {opt}",
                "execute store success score r1 tm_o run team list t_m",
            ],
            [("ok", "execute if score r1 tm_o matches 1 run seed")],
            cleanup_cmds=["team remove t_m", "scoreboard objectives remove tm_o"],
            floor=False)
    for ti in range(23):
        add(f"w1892_tm_ops_{ti:02d}",
            [
                "scoreboard objectives remove tm_o",
                "scoreboard objectives add tm_o dummy",
                "team remove t_m",
                "team add t_m",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"tp\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"tp\"],NoAI:1b}",
                "execute store result score r1 tm_o run team join t_m @e[tag=tp]",
                "execute store result score r2 tm_o run team list t_m",
                "execute store result score r3 tm_o run team empty t_m",
                "execute store success score r4 tm_o run team empty t_m",
            ],
            [("ok", "execute if score r1 tm_o matches 2 if score r2 tm_o matches 2 if score r3 tm_o matches 2 if score r4 tm_o matches 0 run seed")],
            cleanup_cmds=["team remove t_m", "scoreboard objectives remove tm_o"])
        add(f"w1892_tm_dup_{ti:02d}",
            [
                "scoreboard objectives remove tm_o",
                "scoreboard objectives add tm_o dummy",
                "team remove t_m",
                "execute store success score r1 tm_o run team add t_m",
                "execute store success score r2 tm_o run team add t_m",
            ],
            [("ok", "execute if score r1 tm_o matches 1 if score r2 tm_o matches 0 run seed")],
            cleanup_cmds=["team remove t_m", "scoreboard objectives remove tm_o"],
            floor=False)
        add(f"w1892_tm_lv_{ti:02d}",
            [
                "scoreboard objectives remove tm_o",
                "scoreboard objectives add tm_o dummy",
                "team remove t_m",
                "team add t_m",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"tp\"],NoAI:1b}",
                "team join t_m @e[tag=tp]",
                "execute store result score r1 tm_o run team list t_m",
                "team leave @e[tag=tp]",
                "execute store result score r2 tm_o run team list t_m",
            ],
            [("ok", "execute if score r1 tm_o matches 1 if score r2 tm_o matches 0 run seed")],
            cleanup_cmds=["team remove t_m", "scoreboard objectives remove tm_o"])

    diffs = ["peaceful", "easy", "normal", "hard"]
    for di, d in enumerate(diffs):
        other = "easy" if d != "easy" else "hard"
        for rep in range(5):
            add(f"w1892_dif_{di}_{d[:4]}_{rep}",
                [
                    "scoreboard objectives remove gm_o",
                    "scoreboard objectives add gm_o dummy",
                    f"difficulty {other}",
                    f"execute store success score r1 gm_o run difficulty {d}",
                    f"execute store success score r2 gm_o run difficulty {d}",
                ],
                [("ok", "execute if score r1 gm_o matches 1 if score r2 gm_o matches 0 run seed")],
                cleanup_cmds=["difficulty normal", "scoreboard objectives remove gm_o"],
                floor=False)
    gms = ["survival", "creative", "adventure", "spectator"]
    for gi, g in enumerate(gms):
        other = "survival" if g != "survival" else "adventure"
        for rep in range(5):
            add(f"w1892_gm_{gi}_{g[:4]}_{rep}",
                [
                    "scoreboard objectives remove gm_o",
                    "scoreboard objectives add gm_o dummy",
                    f"gamemode {other} @s",
                    f"execute store result score r1 gm_o run gamemode {g} @s",
                    f"execute store result score r2 gm_o run gamemode {g} @s",
                ],
                [("ok", "execute if score r1 gm_o matches 1 if score r2 gm_o matches 0 run seed")],
                cleanup_cmds=["gamemode creative @s", "scoreboard objectives remove gm_o"],
                floor=False)
    w_cases = [
        "clear", "clear 100", "clear 10s", "clear 1d", "clear 200t",
        "rain", "rain 100", "rain 10s", "rain 1d", "rain 200t",
        "thunder", "thunder 100", "thunder 10s", "thunder 1d", "thunder 200t",
        "clear 500", "rain 500", "thunder 500", "clear 5s", "rain 5s",
    ]
    for wi, wc in enumerate(w_cases):
        add(f"w1892_wth_{wi:02d}",
            [
                "scoreboard objectives remove gm_o",
                "scoreboard objectives add gm_o dummy",
                f"execute store success score r1 gm_o run weather {wc}",
            ],
            [("ok", "execute if score r1 gm_o matches 1 run seed")],
            cleanup_cmds=["weather clear", "scoreboard objectives remove gm_o"],
            floor=False)
    misc_cmds = [
        'title @s title "Hi"',
        'title @s subtitle "Sub"',
        'title @s actionbar "Bar"',
        "title @s times 10 40 10",
        "title @s clear",
        "title @s reset",
        "playsound minecraft:entity.experience_orb.pickup master @s",
        "playsound minecraft:block.note_block.harp record @s ~ ~ ~ 1 1",
        "playsound minecraft:ambient.cave ambient @s ~ ~ ~ 0.5 2 0",
        "playsound minecraft:entity.arrow.hit_player player @s",
        "stopsound @s",
        "stopsound @s master",
        "stopsound @s master minecraft:entity.experience_orb.pickup",
        "stopsound @s * minecraft:ambient.cave",
        'tellraw @s "plain"',
        'tellraw @s {"text":"colored","color":"gold"}',
        'tellraw @s {"translate":"commands.seed.success","with":["1"]}',
        'tellraw @s {"selector":"@s"}',
        'tellraw @s {"keybind":"key.jump"}',
        'tellraw @s [{"text":"a"},{"text":"b"}]',
    ]
    for mci, mc in enumerate(misc_cmds):
        for rep in range(2):
            add(f"w1892_msc_{mci:02d}_{rep}",
                [
                    "scoreboard objectives remove gm_o",
                    "scoreboard objectives add gm_o dummy",
                    f"execute store success score r1 gm_o run {mc}",
                ],
                [("ok", "execute if score r1 gm_o matches 1 run seed")],
                cleanup_cmds=["scoreboard objectives remove gm_o"],
                floor=False)

