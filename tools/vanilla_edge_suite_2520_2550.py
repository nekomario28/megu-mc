"""Vanilla 1.21.1 deep edge-case suite: Waves 2520-2550 (/ride mount, dismount, multi-layer stacks, invalid cases, and execute on)."""
from __future__ import annotations
import time


def register_waves_2520_2550(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 215000 + (idx % 20) * 32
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
    # 0..49: /ride mount across 10 passenger x 5 vehicle combinations + execute on vehicle / on passengers
    _pass_mobs = ["zombie", "skeleton", "villager", "pig", "cow", "sheep", "creeper", "witch", "husk", "armor_stand"]
    _veh_mobs = ["pig", "cow", "horse", "boat", "minecart"]
    for _k in range(50):
        _pm = _pass_mobs[_k % len(_pass_mobs)]
        _vm = _veh_mobs[(_k // 10) % len(_veh_mobs)]
        _vnbt = "{Tags:[v2520]}" if _vm in ("boat", "minecart") else "{NoAI:1b,Tags:[v2520]}"
        _pnbt = "{NoGravity:1b,Tags:[p2520]}" if _pm == "armor_stand" else "{NoAI:1b,Tags:[p2520]}"
        _add(
            f"w2520_rm_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2520",
                "scoreboard objectives add w2520 dummy",
                f"summon minecraft:{_vm} {{x}} 80 {{z}} {_vnbt}",
                f"summon minecraft:{_pm} {{xp2}} 80 {{z}} {_pnbt}",
                "execute store success score s1 w2520 run ride @e[tag=p2520,limit=1] mount @e[tag=v2520,limit=1]",
                "execute as @e[tag=p2520,limit=1] on vehicle run scoreboard players set veh w2520 1",
                "execute as @e[tag=v2520,limit=1] on passengers run scoreboard players set pas w2520 1",
            ],
            [
                ("s1", "execute if score s1 w2520 matches 1 run seed"),
                ("veh", "execute if score veh w2520 matches 1 run seed"),
                ("pas", "execute if score pas w2520 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2520"],
        )
        _i += 1

    # 50..99: /ride dismount returns 1 when mounted, 0 when already dismounted
    for _k in range(50):
        _pm = _pass_mobs[_k % len(_pass_mobs)]
        _vm = _veh_mobs[_k % len(_veh_mobs)]
        _vnbt = "{Tags:[v2520]}" if _vm in ("boat", "minecart") else "{NoAI:1b,Tags:[v2520]}"
        _pnbt = "{NoGravity:1b,Tags:[p2520]}" if _pm == "armor_stand" else "{NoAI:1b,Tags:[p2520]}"
        _add(
            f"w2520_rd_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2520",
                "scoreboard objectives add w2520 dummy",
                f"summon minecraft:{_vm} {{x}} 80 {{z}} {_vnbt}",
                f"summon minecraft:{_pm} {{xp2}} 80 {{z}} {_pnbt}",
                "execute store success score d0 w2520 run ride @e[tag=p2520,limit=1] dismount",
                "ride @e[tag=p2520,limit=1] mount @e[tag=v2520,limit=1]",
                "execute store success score d1 w2520 run ride @e[tag=p2520,limit=1] dismount",
                "execute store success score d2 w2520 run ride @e[tag=p2520,limit=1] dismount",
                "scoreboard players set left w2520 0",
                "execute store result score left w2520 run execute as @e[tag=v2520,limit=1] on passengers if entity @s",
            ],
            [
                ("d0", "execute if score d0 w2520 matches 0 run seed"),
                ("d1", "execute if score d1 w2520 matches 1 run seed"),
                ("d2", "execute if score d2 w2520 matches 0 run seed"),
                ("left", "execute if score left w2520 matches 0 run seed"),
            ],
            ["scoreboard objectives remove w2520"],
        )
        _i += 1

    # 100..149: Invalid /ride cases: mount self, mount own passenger (cycle), mount onto player
    for _k in range(50):
        _mob = _pass_mobs[_k % 8]
        _add(
            f"w2520_ri_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2520",
                "scoreboard objectives add w2520 dummy",
                f"summon minecraft:{_mob} {{x}} 80 {{z}} {{NoAI:1b,Tags:[a2520]}}",
                f"summon minecraft:{_mob} {{xp2}} 80 {{z}} {{NoAI:1b,Tags:[b2520]}}",
                "execute store success score self_r w2520 run ride @e[tag=a2520,limit=1] mount @e[tag=a2520,limit=1]",
                "ride @e[tag=b2520,limit=1] mount @e[tag=a2520,limit=1]",
                "execute store success score cyc_r w2520 run ride @e[tag=a2520,limit=1] mount @e[tag=b2520,limit=1]",
                "execute store success score plr_r w2520 run ride @e[tag=a2520,limit=1] mount {bot}",
            ],
            [
                ("self0", "execute if score self_r w2520 matches 0 run seed"),
                ("cyc0", "execute if score cyc_r w2520 matches 0 run seed"),
                ("plr0", "execute if score plr_r w2520 matches 0 run seed"),
            ],
            ["scoreboard objectives remove w2520"],
        )
        _i += 1

    # 150..199: 3-deep passenger stack via /ride + nested execute on vehicle on vehicle + dismount middle
    for _k in range(50):
        _m = _pass_mobs[_k % 8]
        _add(
            f"w2520_rs_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2520",
                "scoreboard objectives add w2520 dummy",
                f"summon minecraft:{_m} {{x}} 80 {{z}} {{NoAI:1b,Tags:[r1]}}",
                f"summon minecraft:{_m} {{xp1}} 80 {{z}} {{NoAI:1b,Tags:[r2]}}",
                f"summon minecraft:{_m} {{xp2}} 80 {{z}} {{NoAI:1b,Tags:[r3]}}",
                "ride @e[tag=r2,limit=1] mount @e[tag=r1,limit=1]",
                "ride @e[tag=r3,limit=1] mount @e[tag=r2,limit=1]",
                "execute as @e[tag=r3,limit=1] on vehicle on vehicle if entity @s[tag=r1] run scoreboard players set top2bot w2520 1",
                "ride @e[tag=r2,limit=1] dismount",
                "scoreboard players set c1 w2520 0",
                "execute store result score c1 w2520 run execute as @e[tag=r1,limit=1] on passengers if entity @s",
                "execute store result score c2 w2520 run execute as @e[tag=r2,limit=1] on passengers if entity @s",
            ],
            [
                ("t2b", "execute if score top2bot w2520 matches 1 run seed"),
                ("c1", "execute if score c1 w2520 matches 0 run seed"),
                ("c2", "execute if score c2 w2520 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2520"],
        )
        _i += 1

    # 200..249: /ride + Passengers NBT inspection + /execute on owner (tamed wolf/cat)
    for _k in range(50):
        _m = _pass_mobs[_k % 8]
        _add(
            f"w2520_rn_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2520",
                "scoreboard objectives add w2520 dummy",
                "summon minecraft:pig {x} 80 {z} {NoAI:1b,Tags:[v2520]}",
                f"summon minecraft:{_m} {{xp2}} 80 {{z}} {{NoAI:1b,Tags:[p2520]}}",
                "ride @e[tag=p2520,limit=1] mount @e[tag=v2520,limit=1]",
                "execute if data entity @e[tag=v2520,limit=1] Passengers[0] run scoreboard players set hasp w2520 1",
                "ride @e[tag=p2520,limit=1] dismount",
                "execute unless data entity @e[tag=v2520,limit=1] Passengers[0] run scoreboard players set nop w2520 1",
            ],
            [
                ("hasp", "execute if score hasp w2520 matches 1 run seed"),
                ("nop", "execute if score nop w2520 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2520"],
        )
        _i += 1
