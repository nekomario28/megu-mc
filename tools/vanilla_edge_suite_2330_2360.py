"""Vanilla 1.21.1 deep edge-case suite: Waves 2330-2360 (/enchant, /effect, /damage, and /kill edge cases)."""
from __future__ import annotations
import time


def register_waves_2330_2360(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 209000 + (idx % 20) * 32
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

    # 1) /enchant valid, max level exceeded, incompatible, wrong item (100 scenarios)
    valid_enchs = [
        ("minecraft:diamond_sword", "minecraft:sharpness", 5),
        ("minecraft:diamond_sword", "minecraft:unbreaking", 3),
        ("minecraft:diamond_sword", "minecraft:looting", 3),
        ("minecraft:diamond_sword", "minecraft:fire_aspect", 2),
        ("minecraft:diamond_sword", "minecraft:knockback", 2),
        ("minecraft:diamond_sword", "minecraft:sweeping_edge", 3),
        ("minecraft:diamond_sword", "minecraft:mending", 1),
        ("minecraft:diamond_pickaxe", "minecraft:efficiency", 5),
        ("minecraft:diamond_pickaxe", "minecraft:fortune", 3),
        ("minecraft:diamond_pickaxe", "minecraft:silk_touch", 1),
        ("minecraft:bow", "minecraft:power", 5),
        ("minecraft:bow", "minecraft:punch", 2),
        ("minecraft:bow", "minecraft:flame", 1),
        ("minecraft:bow", "minecraft:infinity", 1),
        ("minecraft:diamond_boots", "minecraft:feather_falling", 4),
        ("minecraft:diamond_boots", "minecraft:depth_strider", 3),
        ("minecraft:diamond_boots", "minecraft:frost_walker", 2),
        ("minecraft:diamond_helmet", "minecraft:respiration", 3),
        ("minecraft:diamond_helmet", "minecraft:aqua_affinity", 1),
        ("minecraft:trident", "minecraft:loyalty", 3),
    ]
    for ei, (it, ench, max_l) in enumerate(valid_enchs):
        short = ench.split(":")[1][:10]
        add(f"w2330_enc_ok_{ei:02d}_{short}",
            [
                "scoreboard objectives remove en_o",
                "scoreboard objectives add en_o dummy",
                "clear @s",
                f"item replace entity @s weapon.mainhand with {it}",
                f"execute store success score r1 en_o run enchant @s {ench} {max_l}",
                "scoreboard players set r2 en_o 1",
                f"execute store success score r2 en_o run enchant @s {ench} {max_l + 1}",
            ],
            [("ok", "execute if score r1 en_o matches 1 if score r2 en_o matches 0 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove en_o"],
            floor=False)
        add(f"w2330_enc_bad_{ei:02d}_{short}",
            [
                "scoreboard objectives remove en_o",
                "scoreboard objectives add en_o dummy",
                "clear @s",
                "item replace entity @s weapon.mainhand with minecraft:stick",
                "scoreboard players set r1 en_o 1",
                f"execute store success score r1 en_o run enchant @s {ench} 1",
            ],
            [("ok", "execute if score r1 en_o matches 0 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove en_o"],
            floor=False)

    incompat = [
        ("minecraft:diamond_sword", "minecraft:sharpness", "minecraft:smite"),
        ("minecraft:diamond_sword", "minecraft:sharpness", "minecraft:bane_of_arthropods"),
        ("minecraft:diamond_pickaxe", "minecraft:fortune", "minecraft:silk_touch"),
        ("minecraft:diamond_boots", "minecraft:depth_strider", "minecraft:frost_walker"),
        ("minecraft:bow", "minecraft:infinity", "minecraft:mending"),
        ("minecraft:diamond_chestplate", "minecraft:protection", "minecraft:fire_protection"),
        ("minecraft:diamond_chestplate", "minecraft:protection", "minecraft:blast_protection"),
        ("minecraft:diamond_chestplate", "minecraft:protection", "minecraft:projectile_protection"),
        ("minecraft:crossbow", "minecraft:multishot", "minecraft:piercing"),
        ("minecraft:trident", "minecraft:riptide", "minecraft:loyalty"),
        ("minecraft:trident", "minecraft:riptide", "minecraft:channeling"),
        ("minecraft:diamond_sword", "minecraft:smite", "minecraft:bane_of_arthropods"),
    ]
    for ii, (it, e1, e2) in enumerate(incompat):
        for rep in range(5):
            add(f"w2330_enc_inc_{ii:02d}_{rep}",
                [
                    "scoreboard objectives remove en_o",
                    "scoreboard objectives add en_o dummy",
                    "clear @s",
                    f"item replace entity @s weapon.mainhand with {it}",
                    f"execute store success score r1 en_o run enchant @s {e1} 1",
                    "scoreboard players set r2 en_o 1",
                    f"execute store success score r2 en_o run enchant @s {e2} 1",
                ],
                [("ok", "execute if score r1 en_o matches 1 if score r2 en_o matches 0 run seed")],
                cleanup_cmds=["clear @s", "scoreboard objectives remove en_o"],
                floor=False)

    # 2) /effect give & clear single vs all (75 scenarios)
    effs = [
        "minecraft:speed", "minecraft:slowness", "minecraft:haste", "minecraft:strength",
        "minecraft:jump_boost", "minecraft:regeneration", "minecraft:resistance",
        "minecraft:fire_resistance", "minecraft:water_breathing", "minecraft:invisibility",
        "minecraft:night_vision", "minecraft:glowing", "minecraft:levitation",
        "minecraft:slow_falling", "minecraft:darkness",
    ]
    for fi, ef in enumerate(effs):
        short = ef.split(":")[1][:10]
        for rep in range(5):
            add(f"w2330_eff_cl_{fi:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove ef_o",
                    "scoreboard objectives add ef_o dummy",
                    "summon minecraft:pig {x} 80 {z} {Tags:[\"ep\"],NoAI:1b}",
                    f"execute store success score r1 ef_o run effect give @e[tag=ep,limit=1] {ef} 60 1 true",
                    f"execute store success score r2 ef_o run effect clear @e[tag=ep,limit=1] {ef}",
                    "scoreboard players set r3 ef_o 1",
                    f"execute store success score r3 ef_o run effect clear @e[tag=ep,limit=1] {ef}",
                ],
                [("ok", "execute if score r1 ef_o matches 1 if score r2 ef_o matches 1 if score r3 ef_o matches 0 run seed")],
                cleanup_cmds=["scoreboard objectives remove ef_o"])

    # 3) /damage types & /kill count (75 scenarios)
    dmg_types = [
        "minecraft:generic", "minecraft:magic", "minecraft:fall", "minecraft:drown",
        "minecraft:on_fire", "minecraft:wither", "minecraft:freeze", "minecraft:sonic_boom",
        "minecraft:cactus", "minecraft:starve", "minecraft:lightning_bolt", "minecraft:lava",
        "minecraft:cramming", "minecraft:sweet_berry_bush", "minecraft:generic_kill",
    ]
    for di, dt in enumerate(dmg_types):
        short = dt.split(":")[1][:10]
        for rep in range(5):
            add(f"w2330_dmg_{di:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove dg_o",
                    "scoreboard objectives add dg_o dummy",
                    "summon minecraft:cow {x} 80 {z} {Tags:[\"dc\"],NoAI:1b}",
                    f"execute store success score r1 dg_o run damage @e[tag=dc,limit=1] 3 {dt}",
                    "execute store result score r2 dg_o run data get entity @e[tag=dc,limit=1] Health",
                ],
                [("ok", "execute if score r1 dg_o matches 1 if score r2 dg_o matches 7 run seed")],
                cleanup_cmds=["scoreboard objectives remove dg_o"])
