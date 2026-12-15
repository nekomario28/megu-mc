"""Vanilla 1.21.1 deep edge-case suite: Waves 1989-2019 (/execute deep chaining: on, summon, in, facing, positioned over)."""
from __future__ import annotations
import time


def register_waves_1989_2019(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 198000 + (idx % 20) * 32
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

    # 1) execute summon + as + store + data - 50 scenarios
    mobs = ["minecraft:pig", "minecraft:cow", "minecraft:sheep", "minecraft:chicken", "minecraft:armor_stand"]
    for si in range(50):
        mob = mobs[si % len(mobs)]
        add(f"w1989_sum_{si:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                f"execute positioned {{x}} 80 {{z}} summon {mob} run tag @s add es1",
                "execute store result score r1 ex_o if entity @e[tag=es1]",
            ],
            [("ok", "execute if score r1 ex_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])

    # 2) execute on vehicle / passengers / owner - 75 scenarios
    for ri in range(25):
        add(f"w1989_on_veh_{ri:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "summon minecraft:cow {x} 80 {z} {Tags:[\"veh\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"rid\"],NoAI:1b}",
                "ride @e[tag=rid,limit=1] mount @e[tag=veh,limit=1]",
                "execute as @e[tag=rid,limit=1] on vehicle store success score r1 ex_o if entity @s[tag=veh]",
                "execute as @e[tag=veh,limit=1] on passengers store success score r2 ex_o if entity @s[tag=rid]",
            ],
            [("ok", "execute if score r1 ex_o matches 1 if score r2 ex_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1989_on_none_{ri:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"solo\"],NoAI:1b}",
                "scoreboard players set r1 ex_o 0",
                "scoreboard players set r2 ex_o 0",
                "execute as @e[tag=solo,limit=1] on vehicle store success score r1 ex_o run seed",
                "execute as @e[tag=solo,limit=1] on passengers store success score r2 ex_o run seed",
            ],
            [("ok", "execute if score r1 ex_o matches 0 if score r2 ex_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1989_on_chn_{ri:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "summon minecraft:cow {x} 80 {z} {Tags:[\"v1\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"v2\"],NoAI:1b}",
                "summon minecraft:chicken {xp2} 80 {z} {Tags:[\"v3\"],NoAI:1b}",
                "ride @e[tag=v2,limit=1] mount @e[tag=v1,limit=1]",
                "ride @e[tag=v3,limit=1] mount @e[tag=v2,limit=1]",
                "execute as @e[tag=v1,limit=1] on passengers on passengers store success score r1 ex_o if entity @s[tag=v3]",
            ],
            [("ok", "execute if score r1 ex_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])

    # 3) execute in dimension coordinate scaling (overworld <-> nether 8x) - 50 scenarios
    for di in range(25):
        add(f"w1989_in_n_{di:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "execute positioned {x} 80 {z} in minecraft:the_nether in minecraft:overworld run summon minecraft:marker ~ ~ ~ {Tags:[\"dm\"]}",
                "execute store result score rx ex_o run data get entity @e[tag=dm,limit=1] Pos[0]",
                "execute store result score rz ex_o run data get entity @e[tag=dm,limit=1] Pos[2]",
            ],
            [("ok", "execute if score rx ex_o matches {x} if score rz ex_o matches {z} run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1989_in_e_{di:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "execute positioned {x} 80 {z} in minecraft:the_end in minecraft:overworld run summon minecraft:marker ~ ~ ~ {Tags:[\"dm\"]}",
                "execute store result score rx ex_o run data get entity @e[tag=dm,limit=1] Pos[0]",
                "execute store result score rz ex_o run data get entity @e[tag=dm,limit=1] Pos[2]",
            ],
            [("ok", "execute if score rx ex_o matches {x} if score rz ex_o matches {z} run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])

    # 4) execute facing / anchored / positioned over - 75 scenarios
    for fi in range(25):
        add(f"w1989_fac_pos_{fi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "execute positioned {x} 80 {z} facing {x} 80 {zp4} positioned ^ ^ ^2 run summon minecraft:marker ~ ~ ~ {Tags:[\"fm\"]}",
                "execute store result score rz ex_o run data get entity @e[tag=fm,limit=1] Pos[2]",
            ],
            [("ok", "execute if score rz ex_o matches {zp2} run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1989_fac_ent_{fi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "summon minecraft:armor_stand {xp4} 80 {z} {Tags:[\"ft\"],NoGravity:1b}",
                "execute positioned {x} 80 {z} facing entity @e[tag=ft,limit=1] feet positioned ^ ^ ^2 run summon minecraft:marker ~ ~ ~ {Tags:[\"fm\"]}",
                "execute store result score rx ex_o run data get entity @e[tag=fm,limit=1] Pos[0]",
            ],
            [("ok", "execute if score rx ex_o matches {xp2} run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
        add(f"w1989_pos_ov_{fi:02d}",
            [
                "scoreboard objectives remove ex_o",
                "scoreboard objectives add ex_o dummy",
                "setblock {x} 82 {z} minecraft:stone",
                "execute positioned {x} 80 {z} positioned over world_surface run summon minecraft:marker ~ ~ ~ {Tags:[\"om\"]}",
                "execute store result score ry ex_o run data get entity @e[tag=om,limit=1] Pos[1]",
            ],
            [("ok", "execute if score ry ex_o matches 83 run seed")],
            cleanup_cmds=["scoreboard objectives remove ex_o"])
