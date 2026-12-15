"""Vanilla 1.21.1 deep edge-case suite: Waves 2551-2581 (/random value, roll, deterministic reset, and /tag multi-tag selectors)."""
from __future__ import annotations
import time


def register_waves_2551_2581(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 216000 + (idx % 20) * 32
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
    # 0..59: /random value range bounds (exact, positive, negative, wide)
    _ranges = [
        (0, 2), (1, 3), (42, 45), (-7, -5), (999, 1001), (-1001, -999),
        (0, 1), (0, 10), (1, 6), (1, 20), (10, 50), (100, 200),
        (-10, -1), (-50, 50), (-100, 0), (-5, 5), (500, 510), (0, 1000),
        (-1000, 1000), (7, 9),
    ]
    for _k in range(60):
        _lo, _hi = _ranges[_k % len(_ranges)]
        _rng = f"{_lo}..{_hi}" if _lo != _hi else f"{_lo}..{_hi}"
        _add(
            f"w2551_rv_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2551",
                "scoreboard objectives add w2551 dummy",
                f"execute store result score r1 w2551 run random value {_lo}..{_hi}",
                f"execute store success score s1 w2551 run random value {_lo}..{_hi}",
            ],
            [
                ("in_rng", f"execute if score r1 w2551 matches {_lo}..{_hi} run seed"),
                ("s1", "execute if score s1 w2551 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2551"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 60..119: /random roll range bounds
    for _k in range(60):
        _lo, _hi = _ranges[_k % len(_ranges)]
        _add(
            f"w2551_rr_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2551",
                "scoreboard objectives add w2551 dummy",
                f"execute store result score r1 w2551 run random roll {_lo}..{_hi}",
                f"execute store success score s1 w2551 run random roll {_lo}..{_hi}",
            ],
            [
                ("in_rng", f"execute if score r1 w2551 matches {_lo}..{_hi} run seed"),
                ("s1", "execute if score s1 w2551 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2551"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 120..169: /random reset <seq> <seed> false false deterministic reproducibility
    for _k in range(50):
        _seed = 1000 + _k * 37
        _seq = f"megu:seq_{_k}"
        _add(
            f"w2551_rs_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2551",
                "scoreboard objectives add w2551 dummy",
                f"random reset {_seq} {_seed} false false",
                f"execute store result score a1 w2551 run random value 0..10000 {_seq}",
                f"execute store result score a2 w2551 run random value 0..10000 {_seq}",
                f"random reset {_seq} {_seed} false false",
                f"execute store result score b1 w2551 run random value 0..10000 {_seq}",
                f"execute store result score b2 w2551 run random value 0..10000 {_seq}",
            ],
            [
                ("eq1", "execute if score a1 w2551 = b1 w2551 run seed"),
                ("eq2", "execute if score a2 w2551 = b2 w2551 run seed"),
            ],
            ["scoreboard objectives remove w2551"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 170..209: /tag add/remove/list return values & duplicate/missing errors
    for _k in range(40):
        _n = 1 + (_k % 5)
        _setup = [
            "scoreboard objectives remove w2551",
            "scoreboard objectives add w2551 dummy",
            "summon minecraft:armor_stand {x} 80 {z} {NoGravity:1b,Tags:[base2551]}",
        ]
        for _j in range(_n):
            _setup.append(f"tag @e[tag=base2551,limit=1] add t_{_j}")
        _setup += [
            "execute store success score dup w2551 run tag @e[tag=base2551,limit=1] add t_0",
            "execute store result score cnt w2551 run tag @e[tag=base2551,limit=1] list",
            "execute store success score rm1 w2551 run tag @e[tag=base2551,limit=1] remove t_0",
            "execute store success score rm2 w2551 run tag @e[tag=base2551,limit=1] remove t_0",
        ]
        _add(
            f"w2551_tg_{_k:02d}", _i, _setup,
            [
                ("dup0", "execute if score dup w2551 matches 0 run seed"),
                ("cnt", f"execute if score cnt w2551 matches {_n + 1} run seed"),
                ("rm1", "execute if score rm1 w2551 matches 1 run seed"),
                ("rm2", "execute if score rm2 w2551 matches 0 run seed"),
            ],
            ["scoreboard objectives remove w2551"],
        )
        _i += 1

    # 210..249: Multi-tag selector combinations (tag=, tag=!, multi-tag, NBT Tags)
    for _k in range(40):
        _add(
            f"w2551_ts_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2551",
                "scoreboard objectives add w2551 dummy",
                "summon minecraft:armor_stand {x} 80 {z} {NoGravity:1b}",
                "summon minecraft:armor_stand {xp1} 80 {z} {NoGravity:1b,Tags:[ta,tb]}",
                "summon minecraft:armor_stand {xp2} 80 {z} {NoGravity:1b,Tags:[ta,tc]}",
                "execute store result score c_ab w2551 run execute if entity @e[type=minecraft:armor_stand,tag=ta,tag=tb,tag=!tc]",
                "execute store result score c_none w2551 run execute if entity @e[type=minecraft:armor_stand,tag=]",
                "execute store result score c_any w2551 run execute if entity @e[type=minecraft:armor_stand,tag=!]",
            ],
            [
                ("ab", "execute if score c_ab w2551 matches 1 run seed"),
                ("none", "execute if score c_none w2551 matches 1 run seed"),
                ("any", "execute if score c_any w2551 matches 2 run seed"),
            ],
            ["scoreboard objectives remove w2551"],
        )
        _i += 1
