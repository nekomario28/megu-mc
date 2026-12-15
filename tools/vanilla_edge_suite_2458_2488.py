"""Vanilla 1.21.1 deep edge-case suite: Waves 2458-2488 (/team options, colors, membership, cross-team transfer, and team selectors)."""
from __future__ import annotations
import time


def register_waves_2458_2488(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 213000 + (idx % 20) * 32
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
    # 0..49: team add/remove/list return counts & duplicate error
    for _k in range(50):
        _n = 1 + (_k % 5)
        _setup = ["scoreboard objectives remove w2458", "scoreboard objectives add w2458 dummy"]
        _cleanup = ["scoreboard objectives remove w2458"]
        for _j in range(_n):
            _tn = f"t2458_{_k}_{_j}"
            _setup.append(f"team remove {_tn}")
            _setup.append(f"execute store success score a{_j} w2458 run team add {_tn}")
            _cleanup.append(f"team remove {_tn}")
        _t0 = f"t2458_{_k}_0"
        _setup.append(f"execute store success score dup w2458 run team add {_t0}")
        _setup.append(f"execute store success score rem w2458 run team remove {_t0}")
        _setup.append(f"execute store success score rem2 w2458 run team remove {_t0}")
        _add(
            f"w2458_tl_{_k:02d}", _i, _setup,
            [
                ("a0", "execute if score a0 w2458 matches 1 run seed"),
                ("dup0", "execute if score dup w2458 matches 0 run seed"),
                ("rem1", "execute if score rem w2458 matches 1 run seed"),
                ("rem2", "execute if score rem2 w2458 matches 0 run seed"),
            ],
            _cleanup, floor=False, settle=0.05,
        )
        _i += 1

    # 50..99: team join/leave/list count on fake names & mobs
    for _k in range(50):
        _n = 1 + (_k % 5)
        _tn = f"tm2458_{_k}"
        _setup = [
            "scoreboard objectives remove w2458",
            "scoreboard objectives add w2458 dummy",
            f"team remove {_tn}",
            f"team add {_tn}",
        ]
        for _j in range(_n):
            _setup.append(f"team join {_tn} fake_{_k}_{_j}")
        _setup.append(f"execute store result score c1 w2458 run team list {_tn}")
        _setup.append(f"execute store result score l1 w2458 run team leave fake_{_k}_0")
        _setup.append(f"execute store result score c2 w2458 run team list {_tn}")
        _add(
            f"w2458_tj_{_k:02d}", _i, _setup,
            [
                ("c1", f"execute if score c1 w2458 matches {_n} run seed"),
                ("l1", "execute if score l1 w2458 matches 1 run seed"),
                ("c2", f"execute if score c2 w2458 matches {_n - 1} run seed"),
            ],
            [f"team remove {_tn}", "scoreboard objectives remove w2458"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 100..149: team modify color, friendlyFire, seeFriendlyInvisibles, collisionRule, nametagVisibility, deathMessageVisibility
    _colors = ["black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple",
               "gold", "gray", "dark_gray", "blue", "green", "aqua", "red", "light_purple",
               "yellow", "white"]
    _coll = ["never", "pushOtherTeams", "pushOwnTeam"]
    _vis = ["never", "hideForOtherTeams", "hideForOwnTeam"]
    for _k in range(50):
        _tn = f"to2458_{_k}"
        _col = _colors[_k % len(_colors)]
        _ff = "false"
        _sfi = "false"
        _cr = _coll[_k % len(_coll)]
        _nv = _vis[_k % len(_vis)]
        _dv = _vis[(_k + 1) % len(_vis)]
        _add(
            f"w2458_tm_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2458",
                "scoreboard objectives add w2458 dummy",
                f"team remove {_tn}",
                f"team add {_tn}",
                f"execute store success score s1 w2458 run team modify {_tn} color {_col}",
                f"execute store success score s2 w2458 run team modify {_tn} friendlyFire {_ff}",
                f"execute store success score s3 w2458 run team modify {_tn} seeFriendlyInvisibles {_sfi}",
                f"execute store success score s4 w2458 run team modify {_tn} collisionRule {_cr}",
                f"execute store success score s5 w2458 run team modify {_tn} nametagVisibility {_nv}",
                f"execute store success score s6 w2458 run team modify {_tn} deathMessageVisibility {_dv}",
            ],
            [
                ("s1", "execute if score s1 w2458 matches 1 run seed"),
                ("s2", "execute if score s2 w2458 matches 1 run seed"),
                ("s3", "execute if score s3 w2458 matches 1 run seed"),
                ("s4", "execute if score s4 w2458 matches 1 run seed"),
                ("s5", "execute if score s5 w2458 matches 1 run seed"),
                ("s6", "execute if score s6 w2458 matches 1 run seed"),
            ],
            [f"team remove {_tn}", "scoreboard objectives remove w2458"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 150..199: team modify displayName/prefix/suffix + entity selector team= / team=! / team=
    for _k in range(50):
        _tn = f"ts2458_{_k}"
        _add(
            f"w2458_ts_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2458",
                "scoreboard objectives add w2458 dummy",
                f"team remove {_tn}",
                f"team add {_tn}",
                f'execute store success score s1 w2458 run team modify {_tn} displayName "Disp_{_tn}"',
                f'execute store success score s2 w2458 run team modify {_tn} prefix "[{_k}] "',
                f'execute store success score s3 w2458 run team modify {_tn} suffix " *"',
                "summon minecraft:armor_stand {x} 80 {z} {NoGravity:1b,Tags:[u2458,a]}",
                "summon minecraft:armor_stand {xp2} 80 {z} {NoGravity:1b,Tags:[u2458,b]}",
                f"team join {_tn} @e[tag=a,limit=1]",
                f"execute store result score c_in w2458 run execute if entity @e[tag=u2458,team={_tn}]",
                f"execute store result score c_not w2458 run execute if entity @e[tag=u2458,team=!{_tn}]",
                "execute store result score c_none w2458 run execute if entity @e[tag=u2458,team=]",
            ],
            [
                ("s1", "execute if score s1 w2458 matches 1 run seed"),
                ("s2", "execute if score s2 w2458 matches 1 run seed"),
                ("s3", "execute if score s3 w2458 matches 1 run seed"),
                ("in", "execute if score c_in w2458 matches 1 run seed"),
                ("not", "execute if score c_not w2458 matches 1 run seed"),
                ("none", "execute if score c_none w2458 matches 1 run seed"),
            ],
            [f"team remove {_tn}", "scoreboard objectives remove w2458"],
        )
        _i += 1

    # 200..249: cross-team transfer, team empty, team remove clears membership
    for _k in range(50):
        _t1 = f"tx1_{_k}"
        _t2 = f"tx2_{_k}"
        _add(
            f"w2458_tx_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2458",
                "scoreboard objectives add w2458 dummy",
                f"team remove {_t1}",
                f"team remove {_t2}",
                f"team add {_t1}",
                f"team add {_t2}",
                "summon minecraft:armor_stand {x} 80 {z} {NoGravity:1b,Tags:[u2458]}",
                f"team join {_t1} @e[tag=u2458,limit=1]",
                f"team join {_t2} @e[tag=u2458,limit=1]",
                f"execute store result score c1 w2458 run team list {_t1}",
                f"execute store result score c2 w2458 run team list {_t2}",
                f"execute store result score emp w2458 run team empty {_t2}",
                "execute store result score none w2458 run execute if entity @e[tag=u2458,team=]",
            ],
            [
                ("c1", "execute if score c1 w2458 matches 0 run seed"),
                ("c2", "execute if score c2 w2458 matches 1 run seed"),
                ("emp", "execute if score emp w2458 matches 1 run seed"),
                ("none", "execute if score none w2458 matches 1 run seed"),
            ],
            [f"team remove {_t1}", f"team remove {_t2}", "scoreboard objectives remove w2458"],
        )
        _i += 1
