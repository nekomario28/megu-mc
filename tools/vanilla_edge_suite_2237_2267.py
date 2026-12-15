"""Vanilla 1.21.1 deep edge-case suite: Waves 2237-2267 (/tp and /teleport coordinates, relative/local, and rotation)."""
from __future__ import annotations
import time


def register_waves_2237_2267(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 206000 + (idx % 20) * 32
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

    # 1) Absolute tp + Pos readback (50 scenarios)
    for ti in range(50):
        dx = (ti % 5) - 2
        dz = ((ti // 5) % 5) - 2
        add(f"w2237_tp_abs_{ti:02d}",
            [
                "scoreboard objectives remove tp_o",
                "scoreboard objectives add tp_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"tm\"],NoGravity:1b}",
                f"tp @e[tag=tm,limit=1] {{x}} 81 {{z}}",
                f"execute positioned {{x}} 81 {{z}} run tp @e[tag=tm,limit=1] ~{dx} ~ ~{dz}",
                "execute store result score rx tp_o run data get entity @e[tag=tm,limit=1] Pos[0]",
                "execute store result score ry tp_o run data get entity @e[tag=tm,limit=1] Pos[1]",
                "execute store result score rz tp_o run data get entity @e[tag=tm,limit=1] Pos[2]",
            ],
            [("ok", f"execute if score ry tp_o matches 81 if entity @e[tag=tm,x={{x}},y=81,z={{z}},distance=..5] run seed")],
            cleanup_cmds=["scoreboard objectives remove tp_o"])

    # 2) tp with yaw & pitch rotation readback (100 scenarios)
    rots = [
        (0, 0), (90, 0), (-90, 0), (-180, 0), (45, 30), (-45, -30),
        (135, 45), (-135, -45), (0, 90), (0, -90), (60, 15), (-60, -15),
        (120, 60), (-120, -60), (30, 0), (-30, 0), (150, 10), (-150, -10),
        (15, 75), (-15, -75),
    ]
    for ri, (yaw, pitch) in enumerate(rots):
        for rep in range(5):
            add(f"w2237_tp_rot_{ri:02d}_{rep}",
                [
                    "scoreboard objectives remove tp_o",
                    "scoreboard objectives add tp_o dummy",
                    "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"tm\"],NoGravity:1b}",
                    f"tp @e[tag=tm,limit=1] {{x}} 80 {{z}} {yaw} {pitch}",
                    "execute store result score ry tp_o run data get entity @e[tag=tm,limit=1] Rotation[0]",
                    "execute store result score rp tp_o run data get entity @e[tag=tm,limit=1] Rotation[1]",
                ],
                [("ok", f"execute if score ry tp_o matches {yaw-1}..{yaw+1} if score rp tp_o matches {pitch-1}..{pitch+1} run seed")],
                cleanup_cmds=["scoreboard objectives remove tp_o"])

    # 3) tp <entity> <target entity> (50 scenarios)
    for ei in range(50):
        add(f"w2237_tp_ent_{ei:02d}",
            [
                "scoreboard objectives remove tp_o",
                "scoreboard objectives add tp_o dummy",
                "summon minecraft:armor_stand {xm2} 80 {zm2} {Tags:[\"ta\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp2} 81 {zp2} {Tags:[\"tb\"],NoGravity:1b}",
                "teleport @e[tag=ta,limit=1] @e[tag=tb,limit=1]",
                "execute store result score rx tp_o run data get entity @e[tag=ta,limit=1] Pos[0]",
                "execute store result score ry tp_o run data get entity @e[tag=ta,limit=1] Pos[1]",
                "execute store result score rz tp_o run data get entity @e[tag=ta,limit=1] Pos[2]",
            ],
            [("ok", "execute if score rx tp_o matches {xp2} if score ry tp_o matches 81 if score rz tp_o matches {zp2} run seed")],
            cleanup_cmds=["scoreboard objectives remove tp_o"])

    # 4) tp facing <pos> and facing entity <target> (50 scenarios)
    for fi in range(25):
        add(f"w2237_tp_fp_{fi:02d}",
            [
                "scoreboard objectives remove tp_o",
                "scoreboard objectives add tp_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"tm\"],NoGravity:1b}",
                "tp @e[tag=tm,limit=1] {x} 80 {z} facing {x} 80 {zp4}",
                "execute store result score ry tp_o run data get entity @e[tag=tm,limit=1] Rotation[0]",
            ],
            [("ok", "execute if score ry tp_o matches -2..2 run seed")],
            cleanup_cmds=["scoreboard objectives remove tp_o"])
        add(f"w2237_tp_fe_{fi:02d}",
            [
                "scoreboard objectives remove tp_o",
                "scoreboard objectives add tp_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"tm\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xm4} 80 {z} {Tags:[\"tt\"],NoGravity:1b}",
                "tp @e[tag=tm,limit=1] {x} 80 {z} facing entity @e[tag=tt,limit=1] feet",
                "execute store result score ry tp_o run data get entity @e[tag=tm,limit=1] Rotation[0]",
            ],
            [("ok", "execute if score ry tp_o matches 88..92 run seed")],
            cleanup_cmds=["scoreboard objectives remove tp_o"])
