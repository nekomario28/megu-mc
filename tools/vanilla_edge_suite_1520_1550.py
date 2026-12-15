"""Waves 1520-1550: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1520_1550(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1520-1550 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 183000 + 20 * (idx % 25)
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

    vehicles = [
        "minecraft:boat", "minecraft:chest_boat", "minecraft:minecart",
        "minecraft:horse", "minecraft:donkey", "minecraft:mule",
        "minecraft:pig", "minecraft:strider", "minecraft:camel",
        "minecraft:llama", "minecraft:trader_llama", "minecraft:skeleton_horse",
        "minecraft:zombie_horse", "minecraft:zombie", "minecraft:skeleton",
        "minecraft:cow", "minecraft:sheep", "minecraft:villager",
        "minecraft:iron_golem", "minecraft:armor_stand", "minecraft:spider",
        "minecraft:cave_spider", "minecraft:ravager", "minecraft:hoglin",
        "minecraft:sniffer",
    ]
    for vi, veh in enumerate(vehicles):
        short = veh.split(":")[1][:12]
        add(f"w1520_rd_mnt_{vi:02d}_{short}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                f"summon {veh} {{x}} 80 {{z}} {{Tags:[\"veh\"],NoAI:1b}}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"rid\"],NoAI:1b}",
                "execute store success score r1 rd_o run ride @e[tag=rid,limit=1] mount @e[tag=veh,limit=1]",
                "execute as @e[tag=rid,limit=1] on vehicle store success score r2 rd_o run seed",
            ],
            [("ok", "execute if score r1 rd_o matches 1 if score r2 rd_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_pas_{vi:02d}_{short}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                f"summon {veh} {{x}} 80 {{z}} {{Tags:[\"veh\"],NoAI:1b}}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"rid\"],NoAI:1b}",
                "ride @e[tag=rid,limit=1] mount @e[tag=veh,limit=1]",
                "execute as @e[tag=veh,limit=1] on passengers store success score r1 rd_o run seed",
            ],
            [("ok", "execute if score r1 rd_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_dis_{vi:02d}_{short}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                f"summon {veh} {{x}} 80 {{z}} {{Tags:[\"veh\"],NoAI:1b}}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"rid\"],NoAI:1b}",
                "ride @e[tag=rid,limit=1] mount @e[tag=veh,limit=1]",
                "execute store success score r1 rd_o run ride @e[tag=rid,limit=1] dismount",
                "execute store success score r2 rd_o run ride @e[tag=rid,limit=1] dismount",
            ],
            [("ok", "execute if score r1 rd_o matches 1 if score r2 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_cyc_{vi:02d}_{short}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                f"summon {veh} {{x}} 80 {{z}} {{Tags:[\"veh\"],NoAI:1b}}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"rid\"],NoAI:1b}",
                "ride @e[tag=rid,limit=1] mount @e[tag=veh,limit=1]",
                "execute store success score r1 rd_o run ride @e[tag=veh,limit=1] mount @e[tag=rid,limit=1]",
            ],
            [("ok", "execute if score r1 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])

    for si in range(15):
        add(f"w1520_rd_slf_{si:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"p1\"],NoAI:1b}",
                "execute store success score r1 rd_o run ride @e[tag=p1,limit=1] mount @e[tag=p1,limit=1]",
            ],
            [("ok", "execute if score r1 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_alr_{si:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:boat {x} 80 {z} {Tags:[\"v1\"]}",
                "summon minecraft:boat {xp2} 80 {z} {Tags:[\"v2\"]}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"p1\"],NoAI:1b}",
                "ride @e[tag=p1,limit=1] mount @e[tag=v1,limit=1]",
                "execute store success score r1 rd_o run ride @e[tag=p1,limit=1] mount @e[tag=v2,limit=1]",
            ],
            [("ok", "execute if score r1 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_stk_{si:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:cow {x} 80 {z} {Tags:[\"va\"],NoAI:1b}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"vb\"],NoAI:1b}",
                "summon minecraft:chicken {x} 80 {zp2} {Tags:[\"vc\"],NoAI:1b}",
                "ride @e[tag=vb,limit=1] mount @e[tag=va,limit=1]",
                "ride @e[tag=vc,limit=1] mount @e[tag=vb,limit=1]",
                "execute as @e[tag=vc,limit=1] on vehicle on vehicle if entity @s[tag=va] store success score r1 rd_o run seed",
            ],
            [("ok", "execute if score r1 rd_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_b2_{si:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:boat {x} 80 {z} {Tags:[\"bt\"]}",
                "summon minecraft:chicken {x} 80 {zp1} {Tags:[\"c1\"],NoAI:1b}",
                "summon minecraft:chicken {xp1} 80 {zp1} {Tags:[\"c2\"],NoAI:1b}",
                "summon minecraft:chicken {xm1} 80 {zp1} {Tags:[\"c3\"],NoAI:1b}",
                "execute store success score r1 rd_o run ride @e[tag=c1,limit=1] mount @e[tag=bt,limit=1]",
                "execute store success score r2 rd_o run ride @e[tag=c2,limit=1] mount @e[tag=bt,limit=1]",
                "execute store success score r3 rd_o run ride @e[tag=c3,limit=1] mount @e[tag=bt,limit=1]",
            ],
            [("ok", "execute if score r1 rd_o matches 1 if score r2 rd_o matches 1 if score r3 rd_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_m1_{si:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:minecart {x} 80 {z} {Tags:[\"mc\"]}",
                "summon minecraft:pig {x} 80 {zp1} {Tags:[\"p1\"],NoAI:1b}",
                "summon minecraft:pig {xp1} 80 {zp1} {Tags:[\"p2\"],NoAI:1b}",
                "execute store success score r1 rd_o run ride @e[tag=p1,limit=1] mount @e[tag=mc,limit=1]",
                "execute store success score r2 rd_o run ride @e[tag=p2,limit=1] mount @e[tag=mc,limit=1]",
            ],
            [("ok", "execute if score r1 rd_o matches 1 if score r2 rd_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_rd_ndis_{si:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"p1\"],NoAI:1b}",
                "execute store success score r1 rd_o run ride @e[tag=p1,limit=1] dismount",
            ],
            [("ok", "execute if score r1 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])

    for ci in range(20):
        add(f"w1520_on_nveh_{ci:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"p1\"],NoAI:1b}",
                "scoreboard players set r1 rd_o 0",
                "execute as @e[tag=p1,limit=1] on vehicle run scoreboard players set r1 rd_o 1",
            ],
            [("ok", "execute if score r1 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_on_npas_{ci:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:boat {x} 80 {z} {Tags:[\"bt\"]}",
                "scoreboard players set r1 rd_o 0",
                "execute as @e[tag=bt,limit=1] on passengers run scoreboard players set r1 rd_o 1",
            ],
            [("ok", "execute if score r1 rd_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])
        add(f"w1520_on_2pas_{ci:02d}",
            [
                "scoreboard objectives remove rd_o",
                "scoreboard objectives add rd_o dummy",
                "summon minecraft:boat {x} 80 {z} {Tags:[\"bt\"]}",
                "summon minecraft:chicken {x} 80 {zp1} {Tags:[\"c1\"],NoAI:1b}",
                "summon minecraft:chicken {xp1} 80 {zp1} {Tags:[\"c2\"],NoAI:1b}",
                "ride @e[tag=c1,limit=1] mount @e[tag=bt,limit=1]",
                "ride @e[tag=c2,limit=1] mount @e[tag=bt,limit=1]",
                "scoreboard players set r1 rd_o 0",
                "execute as @e[tag=bt,limit=1] on passengers run scoreboard players add r1 rd_o 1",
            ],
            [("ok", "execute if score r1 rd_o matches 2 run seed")],
            cleanup_cmds=["scoreboard objectives remove rd_o"])

