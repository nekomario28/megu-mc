"""Vanilla 1.21.1 deep edge-case suite: Waves 2268-2298 (/summon non-mob entity types, display entities, and Passengers NBT)."""
from __future__ import annotations
import time


def register_waves_2268_2298(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 207000 + (idx % 20) * 32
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

    # 1) Non-mob & display entities summon + type selector + data get (150 scenarios)
    entities = [
        ("minecraft:marker", "{Tags:[\"se\"]}", "minecraft:marker"),
        ("minecraft:text_display", "{Tags:[\"se\"],text:'\"Hi\"'}", "minecraft:text_display"),
        ("minecraft:block_display", "{Tags:[\"se\"],block_state:{Name:\"minecraft:stone\"}}", "minecraft:block_display"),
        ("minecraft:item_display", "{Tags:[\"se\"],item:{id:\"minecraft:diamond\",count:1}}", "minecraft:item_display"),
        ("minecraft:interaction", "{Tags:[\"se\"],width:2.0f,height:2.0f}", "minecraft:interaction"),
        ("minecraft:area_effect_cloud", "{Tags:[\"se\"],Duration:200,Radius:2.0f}", "minecraft:area_effect_cloud"),
        ("minecraft:armor_stand", "{Tags:[\"se\"],NoGravity:1b,Small:1b}", "minecraft:armor_stand"),
        ("minecraft:boat", "{Tags:[\"se\"],Type:\"oak\"}", "minecraft:boat"),
        ("minecraft:chest_boat", "{Tags:[\"se\"],Type:\"spruce\"}", "minecraft:chest_boat"),
        ("minecraft:minecart", "{Tags:[\"se\"]}", "minecraft:minecart"),
        ("minecraft:chest_minecart", "{Tags:[\"se\"]}", "minecraft:chest_minecart"),
        ("minecraft:hopper_minecart", "{Tags:[\"se\"]}", "minecraft:hopper_minecart"),
        ("minecraft:furnace_minecart", "{Tags:[\"se\"]}", "minecraft:furnace_minecart"),
        ("minecraft:tnt_minecart", "{Tags:[\"se\"]}", "minecraft:tnt_minecart"),
        ("minecraft:command_block_minecart", "{Tags:[\"se\"]}", "minecraft:command_block_minecart"),
        ("minecraft:end_crystal", "{Tags:[\"se\"],ShowBottom:0b}", "minecraft:end_crystal"),
        ("minecraft:item", "{Tags:[\"se\"],Item:{id:\"minecraft:apple\",count:3}}", "minecraft:item"),
        ("minecraft:experience_orb", "{Tags:[\"se\"],Value:5s}", "minecraft:experience_orb"),
        ("minecraft:zombie", "{Tags:[\"se\"],NoAI:1b,ArmorItems:[{},{},{},{id:\"minecraft:iron_helmet\",count:1}]}", "minecraft:zombie"),
        ("minecraft:skeleton", "{Tags:[\"se\"],NoAI:1b,ArmorItems:[{},{},{},{id:\"minecraft:iron_helmet\",count:1}]}", "minecraft:skeleton"),
        ("minecraft:villager", "{Tags:[\"se\"],NoAI:1b}", "minecraft:villager"),
        ("minecraft:iron_golem", "{Tags:[\"se\"],NoAI:1b}", "minecraft:iron_golem"),
        ("minecraft:snow_golem", "{Tags:[\"se\"],NoAI:1b}", "minecraft:snow_golem"),
        ("minecraft:creeper", "{Tags:[\"se\"],NoAI:1b}", "minecraft:creeper"),
        ("minecraft:witch", "{Tags:[\"se\"],NoAI:1b}", "minecraft:witch"),
        ("minecraft:slime", "{Tags:[\"se\"],NoAI:1b,Size:1}", "minecraft:slime"),
        ("minecraft:magma_cube", "{Tags:[\"se\"],NoAI:1b,Size:1}", "minecraft:magma_cube"),
        ("minecraft:blaze", "{Tags:[\"se\"],NoAI:1b}", "minecraft:blaze"),
        ("minecraft:allay", "{Tags:[\"se\"],NoAI:1b}", "minecraft:allay"),
        ("minecraft:armadillo", "{Tags:[\"se\"],NoAI:1b}", "minecraft:armadillo"),
    ]
    for ei, (etype, nbt, chk_type) in enumerate(entities):
        short = etype.split(":")[1][:10]
        for rep in range(5):
            add(f"w2268_sum_{ei:02d}_{short}_{rep}",
                [f"summon {etype} {{x}} 80 {{z}} {nbt}"],
                [("ok", f"execute if entity @e[tag=se,type={chk_type}] run seed")])

    # 2) Nested Passengers NBT summon (100 scenarios)
    pairs = [
        ("minecraft:cow", "minecraft:pig"),
        ("minecraft:horse", "minecraft:villager"),
        ("minecraft:boat", "minecraft:sheep"),
        ("minecraft:minecart", "minecraft:chicken"),
        ("minecraft:spider", "minecraft:skeleton"),
        ("minecraft:pig", "minecraft:chicken"),
        ("minecraft:camel", "minecraft:villager"),
        ("minecraft:llama", "minecraft:wolf"),
        ("minecraft:strider", "minecraft:piglin"),
        ("minecraft:armor_stand", "minecraft:cat"),
    ]
    for pi, (veh, pas) in enumerate(pairs):
        short = veh.split(":")[1][:8]
        for rep in range(5):
            add(f"w2268_pas2_{pi:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove ps_o",
                    "scoreboard objectives add ps_o dummy",
                    f'summon {veh} {{x}} 80 {{z}} {{Tags:["v"],NoAI:1b,Passengers:[{{id:"{pas}",Tags:["p"],NoAI:1b,ArmorItems:[{{}},{{}},{{}},{{id:"minecraft:iron_helmet",count:1}}]}}]}}',
                    "execute as @e[tag=p,limit=1] on vehicle store success score r1 ps_o if entity @s[tag=v]",
                ],
                [("ok", "execute if score r1 ps_o matches 1 run seed")],
                cleanup_cmds=["scoreboard objectives remove ps_o"])
            add(f"w2268_pas3_{pi:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove ps_o",
                    "scoreboard objectives add ps_o dummy",
                    f'summon {veh} {{x}} 80 {{z}} {{Tags:["v"],NoAI:1b,Passengers:[{{id:"minecraft:pig",Tags:["m"],NoAI:1b,Passengers:[{{id:"minecraft:chicken",Tags:["t"],NoAI:1b}}]}}]}}',
                    "execute as @e[tag=t,limit=1] on vehicle on vehicle store success score r1 ps_o if entity @s[tag=v]",
                ],
                [("ok", "execute if score r1 ps_o matches 1 run seed")],
                cleanup_cmds=["scoreboard objectives remove ps_o"])
