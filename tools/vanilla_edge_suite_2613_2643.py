"""Vanilla 1.21.1 deep edge-case suite: Waves 2613-2643 (/execute if/unless blocks, score, data, dimension, loaded, biome, and items)."""
from __future__ import annotations
import time


def register_waves_2613_2643(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 218000 + (idx % 20) * 32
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
    # 0..59: /execute if|unless blocks all vs masked + exact volume count in store result
    for _k in range(60):
        _blk = ["minecraft:oak_planks", "minecraft:gold_block", "minecraft:iron_block",
                "minecraft:diamond_block", "minecraft:bricks", "minecraft:quartz_block"][_k % 6]
        _add(
            f"w2613_eb_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2613",
                "scoreboard objectives add w2613 dummy",
                f"setblock {{x}} 80 {{z}} {_blk}",
                "setblock {xp1} 80 {z} minecraft:air",
                f"setblock {{x}} 80 {{zp2}} {_blk}",
                "setblock {xp1} 80 {zp2} minecraft:glass",
                # all must fail (air vs glass), masked must succeed (air in source ignored) and return 1 non-air matched
                "execute store result score r_all w2613 run execute if blocks {x} 80 {z} {xp1} 80 {z} {x} 80 {zp2} all",
                "execute store result score r_msk w2613 run execute if blocks {x} 80 {z} {xp1} 80 {z} {x} 80 {zp2} masked",
                "execute store success score u_all w2613 run execute unless blocks {x} 80 {z} {xp1} 80 {z} {x} 80 {zp2} all",
            ],
            [
                ("all0", "execute if score r_all w2613 matches 0 run seed"),
                ("msk1", "execute if score r_msk w2613 matches 1 run seed"),
                ("uall", "execute if score u_all w2613 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2613"],
        )
        _i += 1

    # 60..109: /execute if score (<, <=, =, >=, >) + matches ranges + unset score always false
    for _k in range(50):
        _a = (_k % 11) - 5
        _b = ((_k // 5) % 11) - 5
        _ops = [("<", _a < _b), ("<=", _a <= _b), ("=", _a == _b), (">=", _a >= _b), (">", _a > _b)]
        _op, _res = _ops[_k % 5]
        _exp = 1 if _res else 0
        _add(
            f"w2613_es_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2613",
                "scoreboard objectives add w2613 dummy",
                f"scoreboard players set a w2613 {_a}",
                f"scoreboard players set b w2613 {_b}",
                f"execute store success score r1 w2613 run execute if score a w2613 {_op} b w2613",
                f"execute store success score r2 w2613 run execute if score unset w2613 {_op} b w2613",
                f"execute store success score r3 w2613 run execute if score a w2613 matches {_a}..{_a + 2}",
            ],
            [
                ("op", f"execute if score r1 w2613 matches {_exp} run seed"),
                ("unset0", "execute if score r2 w2613 matches 0 run seed"),
                ("rng1", "execute if score r3 w2613 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2613"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 110..159: /execute if|unless data on block, entity, storage with compound filter & match count
    for _k in range(50):
        _cnt = 1 + (_k % 10)
        _add(
            f"w2613_ed_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2613",
                "scoreboard objectives add w2613 dummy",
                "setblock {x} 80 {z} minecraft:chest",
                f"item replace block {{x}} 80 {{z}} container.0 with minecraft:diamond {_cnt}",
                "item replace block {x} 80 {z} container.1 with minecraft:emerald 1",
                f'execute store result score c1 w2613 run execute if data block {{x}} 80 {{z}} Items[{{id:"minecraft:diamond",count:{_cnt}}}]',
                'execute store result score c2 w2613 run execute if data block {x} 80 {z} Items[{id:"minecraft:coal"}]',
                'execute store success score u1 w2613 run execute unless data block {x} 80 {z} Items[{id:"minecraft:coal"}]',
            ],
            [
                ("c1", "execute if score c1 w2613 matches 1 run seed"),
                ("c2", "execute if score c2 w2613 matches 0 run seed"),
                ("u1", "execute if score u1 w2613 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2613"],
        )
        _i += 1

    # 160..209: /execute if dimension, if loaded (loaded vs far unloaded), if biome
    for _k in range(50):
        _add(
            f"w2613_el_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2613",
                "scoreboard objectives add w2613 dummy",
                "execute store success score d_ow w2613 run execute if dimension minecraft:overworld",
                "execute store success score d_ne w2613 run execute if dimension minecraft:the_nether",
                "execute store success score l_ok w2613 run execute if loaded {x} 80 {z}",
                "execute store success score l_no w2613 run execute if loaded 20000000 80 20000000",
                "execute store success score b_ok w2613 run execute if biome {x} 80 {z} #minecraft:is_overworld",
            ],
            [
                ("ow", "execute if score d_ow w2613 matches 1 run seed"),
                ("ne", "execute if score d_ne w2613 matches 0 run seed"),
                ("lok", "execute if score l_ok w2613 matches 1 run seed"),
                ("lno", "execute if score l_no w2613 matches 0 run seed"),
                ("bok", "execute if score b_ok w2613 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2613"],
        )
        _i += 1

    # 210..249: /execute if items across containers (chest/barrel/hopper/dropper/dispenser) + store result
    _ctrs = ["chest", "barrel", "hopper", "dropper", "dispenser"]
    for _k in range(40):
        _ctr = _ctrs[_k % len(_ctrs)]
        _n = 1 + (_k % 4)
        _setup = [
            "scoreboard objectives remove w2613",
            "scoreboard objectives add w2613 dummy",
            f"setblock {{x}} 80 {{z}} minecraft:{_ctr}",
        ]
        for _j in range(_n):
            _setup.append(f"item replace block {{x}} 80 {{z}} container.{_j} with minecraft:iron_ingot 2")
        _setup += [
            "execute store result score r1 w2613 run execute if items block {x} 80 {z} container.* minecraft:iron_ingot",
            "execute store result score r2 w2613 run execute if items block {x} 80 {z} container.* minecraft:gold_ingot",
        ]
        _add(
            f"w2613_ei_{_k:02d}", _i, _setup,
            [
                ("r1", f"execute if score r1 w2613 matches {_n * 2} run seed"),
                ("r2", "execute if score r2 w2613 matches 0 run seed"),
            ],
            ["scoreboard objectives remove w2613"],
        )
        _i += 1
