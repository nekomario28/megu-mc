"""Vanilla 1.21.1 deep edge-case suite: Waves 2392-2426 (Deep entity selector sorting, limits, distances, tags, and type tags)."""
from __future__ import annotations
import time


def register_waves_2392_2426(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 211000 + (idx % 20) * 32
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

    # 1) sort=nearest / furthest + limit=1..3 (75 scenarios)
    for si in range(25):
        add(f"w2392_srt_n_{si:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"sr\",\"n1\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp2} 80 {z} {Tags:[\"sr\",\"n2\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp4} 80 {z} {Tags:[\"sr\",\"n3\"],NoGravity:1b}",
                "execute positioned {x} 80 {z} store success score r1 sl_o if entity @e[tag=sr,sort=nearest,limit=1,tag=n1]",
                "execute positioned {x} 80 {z} store success score r2 sl_o if entity @e[tag=sr,sort=furthest,limit=1,tag=n3]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"])
        add(f"w2392_lim_{si:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:armor_stand {xm2} 80 {z} {Tags:[\"lm\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xm1} 80 {z} {Tags:[\"lm\"],NoGravity:1b}",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"lm\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp1} 80 {z} {Tags:[\"lm\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp2} 80 {z} {Tags:[\"lm\"],NoGravity:1b}",
                "execute store result score r1 sl_o if entity @e[tag=lm,limit=2]",
                "execute store result score r2 sl_o if entity @e[tag=lm,limit=4]",
                "execute store result score r3 sl_o if entity @e[tag=lm]",
            ],
            [("ok", "execute if score r1 sl_o matches 2 if score r2 sl_o matches 4 if score r3 sl_o matches 5 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"])
        add(f"w2392_dst_{si:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"ds\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp3} 80 {z} {Tags:[\"ds\"],NoGravity:1b}",
                "execute positioned {x} 80 {z} store result score r1 sl_o if entity @e[tag=ds,distance=..1]",
                "execute positioned {x} 80 {z} store result score r2 sl_o if entity @e[tag=ds,distance=2..4]",
                "execute positioned {x} 80 {z} store result score r3 sl_o if entity @e[tag=ds,distance=..5]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 1 if score r3 sl_o matches 2 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"])

    # 2) Entity type tags (#minecraft:undead, #minecraft:skeletons, #minecraft:raiders, etc.) (100 scenarios)
    tag_cases = [
        ("minecraft:zombie", "#minecraft:undead", 1),
        ("minecraft:skeleton", "#minecraft:undead", 1),
        ("minecraft:pig", "#minecraft:undead", 0),
        ("minecraft:skeleton", "#minecraft:skeletons", 1),
        ("minecraft:stray", "#minecraft:skeletons", 1),
        ("minecraft:bogged", "#minecraft:skeletons", 1),
        ("minecraft:zombie", "#minecraft:skeletons", 0),
        ("minecraft:pillager", "#minecraft:raiders", 1),
        ("minecraft:vindicator", "#minecraft:raiders", 1),
        ("minecraft:witch", "#minecraft:raiders", 1),
        ("minecraft:cow", "#minecraft:raiders", 0),
        ("minecraft:bee", "#minecraft:arthropod", 1),
        ("minecraft:spider", "#minecraft:arthropod", 1),
        ("minecraft:sheep", "#minecraft:arthropod", 0),
        ("minecraft:cod", "#minecraft:aquatic", 1),
        ("minecraft:chicken", "#minecraft:aquatic", 0),
        ("minecraft:zombie", "#minecraft:zombies", 1),
        ("minecraft:husk", "#minecraft:zombies", 1),
        ("minecraft:drowned", "#minecraft:zombies", 1),
        ("minecraft:creeper", "#minecraft:zombies", 0),
    ]
    for ti, (mob, ttag, want) in enumerate(tag_cases):
        short = mob.split(":")[1][:8]
        for rep in range(5):
            add(f"w2392_ttg_{ti:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove sl_o",
                    "scoreboard objectives add sl_o dummy",
                    f'summon {mob} {{x}} 80 {{z}} {{Tags:["tt"],NoAI:1b,ArmorItems:[{{}},{{}},{{}},{{id:"minecraft:iron_helmet",count:1}}]}}',
                    f"execute store success score r1 sl_o if entity @e[tag=tt,type={ttag}]",
                ],
                [("ok", f"execute if score r1 sl_o matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove sl_o"])

    # 3) Multi-objective scores={} selector ranges & empty/non-empty tag= (75 scenarios)
    for mi in range(25):
        v1, v2 = mi + 5, mi * 2 + 10
        add(f"w2392_msc_{mi:02d}",
            [
                "scoreboard objectives remove s1",
                "scoreboard objectives remove s2",
                "scoreboard objectives add s1 dummy",
                "scoreboard objectives add s2 dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"sc\"],NoGravity:1b}",
                f"scoreboard players set @e[tag=sc,limit=1] s1 {v1}",
                f"scoreboard players set @e[tag=sc,limit=1] s2 {v2}",
                f"execute store success score r1 s1 if entity @e[tag=sc,scores={{s1={v1-1}..{v1+1},s2={v2}..}}]",
                f"execute store success score r2 s1 if entity @e[tag=sc,scores={{s1={v1+2}..}}]",
            ],
            [("ok", "execute if score r1 s1 matches 1 if score r2 s1 matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove s1", "scoreboard objectives remove s2"])
        add(f"w2392_etg_{mi:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {NoGravity:1b}",
                "summon minecraft:armor_stand {xp1} 80 {z} {Tags:[\"has\"],NoGravity:1b}",
                "execute store result score r1 sl_o if entity @e[type=minecraft:armor_stand,tag=]",
                "execute store result score r2 sl_o if entity @e[type=minecraft:armor_stand,tag=!]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"])
        add(f"w2392_dxb_{mi:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"bx\"],NoGravity:1b}",
                "summon minecraft:armor_stand {xp3} 80 {z} {Tags:[\"bx\"],NoGravity:1b}",
                "execute store result score r1 sl_o if entity @e[tag=bx,x={xm1},y=79,z={zm1},dx=2,dy=3,dz=2]",
                "execute store result score r2 sl_o if entity @e[tag=bx,x={xm1},y=79,z={zm1},dx=5,dy=3,dz=2]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 2 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"])
