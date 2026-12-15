"""Vanilla 1.21.1 deep edge-case suite: Waves 2175-2205 (/advancement and /recipe deep grant, revoke, give, and take)."""
from __future__ import annotations
import time


def register_waves_2175_2205(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 204000 + (idx % 20) * 32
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

    advs = [
        "minecraft:story/root", "minecraft:story/mine_stone", "minecraft:story/upgrade_tools",
        "minecraft:story/smelt_iron", "minecraft:story/obtain_armor", "minecraft:story/lava_bucket",
        "minecraft:story/iron_tools", "minecraft:story/deflect_arrow", "minecraft:story/form_obsidian",
        "minecraft:story/mine_diamond", "minecraft:story/enter_the_nether", "minecraft:story/shiny_gear",
        "minecraft:story/enchant_item", "minecraft:story/cure_zombie_villager", "minecraft:story/follow_ender_eye",
        "minecraft:story/enter_the_end", "minecraft:nether/root", "minecraft:end/root",
        "minecraft:adventure/root", "minecraft:husbandry/root",
    ]
    # 1) advancement only grant/revoke idempotence + selector (100 scenarios)
    for ai, adv in enumerate(advs):
        short = adv.split("/")[-1][:10]
        add(f"w2175_adv_only_{ai:02d}_{short}",
            [
                "scoreboard objectives remove ad_o",
                "scoreboard objectives add ad_o dummy",
                "advancement revoke @s everything",
                f"execute store result score r1 ad_o run advancement grant @s only {adv}",
                f"execute store success score r2 ad_o run advancement grant @s only {adv}",
                f"execute store result score r3 ad_o run advancement revoke @s only {adv}",
                f"execute store success score r4 ad_o run advancement revoke @s only {adv}",
            ],
            [("ok", "execute if score r1 ad_o matches 1 if score r2 ad_o matches 0 if score r3 ad_o matches 1 if score r4 ad_o matches 0 run seed")],
            cleanup_cmds=["advancement revoke @s everything", "scoreboard objectives remove ad_o"],
            floor=False)
        add(f"w2175_adv_sel_{ai:02d}_{short}",
            [
                "advancement revoke @s everything",
                f"advancement grant @s only {adv}",
            ],
            [("ok", f"execute if entity @s[advancements={{{adv}=true}}] run seed")],
            cleanup_cmds=["advancement revoke @s everything"],
            floor=False)
        add(f"w2175_adv_unt_{ai:02d}_{short}",
            [
                "scoreboard objectives remove ad_o",
                "scoreboard objectives add ad_o dummy",
                "advancement revoke @s everything",
                f"execute store result score r1 ad_o run advancement grant @s until {adv}",
            ],
            [("ok", f"execute if score r1 ad_o matches 1.. if entity @s[advancements={{{adv}=true}}] run seed")],
            cleanup_cmds=["advancement revoke @s everything", "scoreboard objectives remove ad_o"],
            floor=False)
        add(f"w2175_adv_frm_{ai:02d}_{short}",
            [
                "scoreboard objectives remove ad_o",
                "scoreboard objectives add ad_o dummy",
                "advancement revoke @s everything",
                f"execute store result score r1 ad_o run advancement grant @s from {adv}",
                f"execute store result score r2 ad_o run advancement revoke @s from {adv}",
            ],
            [("ok", "execute if score r1 ad_o matches 1.. if score r1 ad_o = r2 ad_o run seed")],
            cleanup_cmds=["advancement revoke @s everything", "scoreboard objectives remove ad_o"],
            floor=False)
        add(f"w2175_adv_thr_{ai:02d}_{short}",
            [
                "scoreboard objectives remove ad_o",
                "scoreboard objectives add ad_o dummy",
                "advancement revoke @s everything",
                f"execute store result score r1 ad_o run advancement grant @s through {adv}",
                f"execute store result score r2 ad_o run advancement revoke @s through {adv}",
            ],
            [("ok", "execute if score r1 ad_o matches 1.. if score r1 ad_o = r2 ad_o run seed")],
            cleanup_cmds=["advancement revoke @s everything", "scoreboard objectives remove ad_o"],
            floor=False)

    # 2) recipe give/take idempotence + wildcard * (150 scenarios)
    recipes = [
        "minecraft:oak_planks", "minecraft:stick", "minecraft:crafting_table", "minecraft:furnace",
        "minecraft:chest", "minecraft:torch", "minecraft:wooden_pickaxe", "minecraft:stone_pickaxe",
        "minecraft:iron_pickaxe", "minecraft:diamond_pickaxe", "minecraft:iron_sword", "minecraft:diamond_sword",
        "minecraft:bow", "minecraft:arrow", "minecraft:bread", "minecraft:cake",
        "minecraft:bucket", "minecraft:compass", "minecraft:clock", "minecraft:shears",
        "minecraft:shield", "minecraft:anvil", "minecraft:enchanting_table", "minecraft:bookshelf",
        "minecraft:hopper", "minecraft:piston", "minecraft:repeater", "minecraft:comparator",
        "minecraft:observer", "minecraft:crafter",
    ]
    for ri, rec in enumerate(recipes):
        short = rec.split(":")[1][:10]
        for rep in range(5):
            add(f"w2175_rec_{ri:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove rc_o",
                    "scoreboard objectives add rc_o dummy",
                    "recipe take @s *",
                    f"execute store result score r1 rc_o run recipe give @s {rec}",
                    f"execute store success score r2 rc_o run recipe give @s {rec}",
                    f"execute store result score r3 rc_o run recipe take @s {rec}",
                    f"execute store success score r4 rc_o run recipe take @s {rec}",
                ],
                [("ok", "execute if score r1 rc_o matches 1 if score r2 rc_o matches 0 if score r3 rc_o matches 1 if score r4 rc_o matches 0 run seed")],
                cleanup_cmds=["recipe take @s *", "scoreboard objectives remove rc_o"],
                floor=False)
