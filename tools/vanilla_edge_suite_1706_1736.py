"""Waves 1706-1736: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1706_1736(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1706-1736 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 189000 + 20 * (idx % 25)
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

    yrot_cases = [
        (0, "-10..10", 1), (0, "10..20", 0),
        (175, "170..-170", 1), (-175, "170..-170", 1), (0, "170..-170", 0),
        (90, "80..100", 1), (-90, "-100..-80", 1), (180, "170..-170", 1),
        (-180, "170..-170", 1), (45, "0..90", 1), (-45, "-90..0", 1),
        (135, "90..180", 1), (-135, "-180..-90", 1), (10, "15..-15", 0),
        (-20, "15..-15", 1),
    ]
    for yi, (yaw, rng, want) in enumerate(yrot_cases):
        add(f"w1706_yrot_{yi:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                f"summon minecraft:armor_stand {{x}} 80 {{z}} {{Tags:[\"yr\"],NoGravity:1b,Rotation:[{yaw}.0f,0.0f]}}",
                f"execute store success score r1 sl_o if entity @e[tag=yr,y_rotation={rng}]",
            ],
            [("ok", f"execute if score r1 sl_o matches {want} run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)
    xrot_cases = [
        (0, "-10..10", 1), (45, "40..50", 1), (-45, "-50..-40", 1),
        (90, "85..90", 1), (-90, "-90..-85", 1), (30, "-10..10", 0),
        (-30, "0..90", 0), (0, "..0", 1), (0, "0..", 1), (60, "50..", 1),
        (-60, "..-50", 1), (15, "10..20", 1), (-15, "-20..-10", 1),
        (89, "..80", 0), (-89, "-80..", 0),
    ]
    for xi, (pit, rng, want) in enumerate(xrot_cases):
        add(f"w1706_xrot_{xi:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                f"summon minecraft:armor_stand {{x}} 80 {{z}} {{Tags:[\"xr\"],NoGravity:1b,Rotation:[0.0f,{pit}.0f]}}",
                f"execute store success score r1 sl_o if entity @e[tag=xr,x_rotation={rng}]",
            ],
            [("ok", f"execute if score r1 sl_o matches {want} run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)
    for di in range(15):
        add(f"w1706_dneg_{di:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"db\"],NoAI:1b}",
                "execute store success score r1 sl_o if entity @e[tag=db,x={xp2},y=82,z={zp2},dx=-4,dy=-4,dz=-4]",
                "execute store success score r2 sl_o if entity @e[tag=db,x={xm3},y=80,z={zm3},dx=-2,dy=2,dz=-2]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)
        add(f"w1706_dzer_{di:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"db\"],NoAI:1b}",
                "execute store success score r1 sl_o if entity @e[tag=db,x={x},y=80,z={z},dx=0,dy=0,dz=0]",
                "execute store success score r2 sl_o if entity @e[tag=db,x={xp3},y=80,z={zp3},dx=0,dy=0,dz=0]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)

    sc_cases = [
        (5, 10, "{sa=5,sb=10}", 1),
        (5, 10, "{sa=1..5,sb=10..}", 1),
        (5, 10, "{sa=..5,sb=..10}", 1),
        (5, 10, "{sa=6..}", 0),
        (-5, 0, "{sa=-10..-1,sb=0}", 1),
        (-5, 0, "{sa=0..}", 0),
        (0, 0, "{sa=0,sb=0}", 1),
        (100, -100, "{sa=50..150,sb=-200..-50}", 1),
        (1, 2, "{sa=1..1,sb=2..2}", 1),
        (1, 2, "{sa=1,sb=3}", 0),
    ]
    for si, (va, vb, filt, want) in enumerate(sc_cases):
        for rep in range(6):
            add(f"w1706_sc_{si:02d}_{rep}",
                [
                    "scoreboard objectives remove sa",
                    "scoreboard objectives remove sb",
                    "scoreboard objectives add sa dummy",
                    "scoreboard objectives add sb dummy",
                    "summon minecraft:pig {x} 80 {z} {Tags:[\"sc1\"],NoAI:1b}",
                    f"scoreboard players set @e[tag=sc1,limit=1] sa {va}",
                    f"scoreboard players set @e[tag=sc1,limit=1] sb {vb}",
                    f"execute store success score r1 sa if entity @e[tag=sc1,scores={filt}]",
                ],
                [("ok", f"execute if score r1 sa matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove sa", "scoreboard objectives remove sb"],
                floor=False)

    for ci in range(20):
        add(f"w1706_sort_{ci:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"sr\",\"near\"],NoAI:1b}",
                "summon minecraft:pig {xp3} 80 {z} {Tags:[\"sr\",\"far\"],NoAI:1b}",
                "execute positioned {x} 80 {z} store success score r1 sl_o if entity @e[tag=sr,sort=nearest,limit=1,tag=near]",
                "execute positioned {x} 80 {z} store success score r2 sl_o if entity @e[tag=sr,sort=furthest,limit=1,tag=far]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)
        add(f"w1706_team_{ci:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "team remove sl_t",
                "team add sl_t",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"tm1\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"tm2\"],NoAI:1b}",
                "team join sl_t @e[tag=tm1,limit=1]",
                "execute store success score r1 sl_o if entity @e[tag=tm1,team=sl_t]",
                "execute store success score r2 sl_o if entity @e[tag=tm1,team=!]",
                "execute store success score r3 sl_o if entity @e[tag=tm2,team=]",
                "execute store success score r4 sl_o if entity @e[tag=tm2,team=!sl_t]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 1 if score r3 sl_o matches 1 if score r4 sl_o matches 1 run seed")],
            cleanup_cmds=["team remove sl_t", "scoreboard objectives remove sl_o"],
            floor=False)
        add(f"w1706_ntag_{ci:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"nt\",\"a\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"nt\",\"b\"],NoAI:1b}",
                "summon minecraft:pig {xp2} 80 {z} {Tags:[\"nt\",\"c\"],NoAI:1b}",
                "execute store result score r1 sl_o if entity @e[tag=nt,tag=!a,tag=!b]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)
        add(f"w1706_nnbt_{ci:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"nn\"],Silent:1b,NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {z} {Tags:[\"nn\"],Silent:0b,NoAI:1b}",
                "execute store result score r1 sl_o if entity @e[tag=nn,nbt=!{Silent:1b}]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sl_o"],
            floor=False)

    for ai in range(25):
        add(f"w1706_adv_{ai:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "advancement revoke @s everything",
                "advancement grant @s only minecraft:story/root",
                "execute store success score r1 sl_o if entity @s[advancements={minecraft:story/root=true,minecraft:story/mine_stone=false}]",
                "execute store success score r2 sl_o if entity @s[advancements={minecraft:story/root=false}]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 0 run seed")],
            cleanup_cmds=["advancement revoke @s everything", "scoreboard objectives remove sl_o"],
            floor=False)
        add(f"w1706_gm_{ai:02d}",
            [
                "scoreboard objectives remove sl_o",
                "scoreboard objectives add sl_o dummy",
                "xp set @s 15 levels",
                "execute store success score r1 sl_o if entity @s[gamemode=creative,level=10..20]",
                "execute store success score r2 sl_o if entity @s[gamemode=!creative]",
            ],
            [("ok", "execute if score r1 sl_o matches 1 if score r2 sl_o matches 0 run seed")],
            cleanup_cmds=["xp set @s 0 levels", "scoreboard objectives remove sl_o"],
            floor=False)

