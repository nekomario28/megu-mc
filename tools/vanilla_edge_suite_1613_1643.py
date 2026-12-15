"""Waves 1613-1643: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1613_1643(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1613-1643 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 186000 + 20 * (idx % 25)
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

    block_tables = [
        ("minecraft:blocks/stone", "minecraft:cobblestone"),
        ("minecraft:blocks/cobblestone", "minecraft:cobblestone"),
        ("minecraft:blocks/dirt", "minecraft:dirt"),
        ("minecraft:blocks/oak_planks", "minecraft:oak_planks"),
        ("minecraft:blocks/oak_log", "minecraft:oak_log"),
        ("minecraft:blocks/sand", "minecraft:sand"),
        ("minecraft:blocks/diamond_block", "minecraft:diamond_block"),
        ("minecraft:blocks/iron_block", "minecraft:iron_block"),
        ("minecraft:blocks/gold_block", "minecraft:gold_block"),
        ("minecraft:blocks/emerald_block", "minecraft:emerald_block"),
        ("minecraft:blocks/coal_block", "minecraft:coal_block"),
        ("minecraft:blocks/obsidian", "minecraft:obsidian"),
        ("minecraft:blocks/crafting_table", "minecraft:crafting_table"),
        ("minecraft:blocks/furnace", "minecraft:furnace"),
        ("minecraft:blocks/chest", "minecraft:chest"),
        ("minecraft:blocks/barrel", "minecraft:barrel"),
        ("minecraft:blocks/hopper", "minecraft:hopper"),
        ("minecraft:blocks/dispenser", "minecraft:dispenser"),
        ("minecraft:blocks/dropper", "minecraft:dropper"),
        ("minecraft:blocks/piston", "minecraft:piston"),
        ("minecraft:blocks/redstone_block", "minecraft:redstone_block"),
        ("minecraft:blocks/lapis_block", "minecraft:lapis_block"),
        ("minecraft:blocks/quartz_block", "minecraft:quartz_block"),
        ("minecraft:blocks/bricks", "minecraft:bricks"),
        ("minecraft:blocks/stone_bricks", "minecraft:stone_bricks"),
        ("minecraft:blocks/white_wool", "minecraft:white_wool"),
        ("minecraft:blocks/red_wool", "minecraft:red_wool"),
        ("minecraft:blocks/hay_block", "minecraft:hay_block"),
        ("minecraft:blocks/sponge", "minecraft:sponge"),
        ("minecraft:blocks/pumpkin", "minecraft:pumpkin"),
    ]
    for li, (tbl, item) in enumerate(block_tables):
        short = item.split(":")[1][:12]
        add(f"w1613_lt_giv_{li:02d}_{short}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "clear @s",
                f"execute store result score r1 lt_o run loot give @s loot {tbl}",
                f"execute store result score r2 lt_o run clear @s {item} 0",
            ],
            [("ok", "execute if score r1 lt_o matches 1 if score r2 lt_o matches 1 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove lt_o"],
            floor=False)
        add(f"w1613_lt_ins_{li:02d}_{short}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "setblock {x} 79 {z} minecraft:chest",
                f"execute store result score r1 lt_o run loot insert {{x}} 79 {{z}} loot {tbl}",
            ],
            [("ok", f"execute if score r1 lt_o matches 1 if items block {{x}} 79 {{z}} container.0 {item} run seed")],
            cleanup_cmds=["scoreboard objectives remove lt_o"])
        add(f"w1613_lt_rbl_{li:02d}_{short}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "setblock {x} 79 {z} minecraft:barrel",
                f"execute store result score r1 lt_o run loot replace block {{x}} 79 {{z}} container.5 1 loot {tbl}",
            ],
            [("ok", f"execute if score r1 lt_o matches 1 if items block {{x}} 79 {{z}} container.5 {item} run seed")],
            cleanup_cmds=["scoreboard objectives remove lt_o"])

    mine_cases = [
        ("minecraft:stone", "minecraft:diamond_pickaxe", "minecraft:cobblestone"),
        ("minecraft:stone", "minecraft:diamond_pickaxe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:stone"),
        ("minecraft:glass", "minecraft:diamond_pickaxe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:glass"),
        ("minecraft:grass_block", "minecraft:diamond_shovel", "minecraft:dirt"),
        ("minecraft:grass_block", "minecraft:diamond_shovel[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:grass_block"),
        ("minecraft:diamond_ore", "minecraft:diamond_pickaxe", "minecraft:diamond"),
        ("minecraft:diamond_ore", "minecraft:diamond_pickaxe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:diamond_ore"),
        ("minecraft:coal_ore", "minecraft:diamond_pickaxe", "minecraft:coal"),
        ("minecraft:coal_ore", "minecraft:diamond_pickaxe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:coal_ore"),
        ("minecraft:iron_ore", "minecraft:diamond_pickaxe", "minecraft:raw_iron"),
        ("minecraft:iron_ore", "minecraft:diamond_pickaxe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:iron_ore"),
        ("minecraft:gold_ore", "minecraft:diamond_pickaxe", "minecraft:raw_gold"),
        ("minecraft:emerald_ore", "minecraft:diamond_pickaxe", "minecraft:emerald"),
        ("minecraft:emerald_ore", "minecraft:diamond_pickaxe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:emerald_ore"),
        ("minecraft:oak_leaves[persistent=true]", "minecraft:shears", "minecraft:oak_leaves"),
        ("minecraft:cobweb", "minecraft:shears", "minecraft:cobweb"),
        ("minecraft:cobweb", "minecraft:diamond_sword", "minecraft:string"),
        ("minecraft:bookshelf", "minecraft:diamond_axe", "minecraft:book"),
        ("minecraft:bookshelf", "minecraft:diamond_axe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:bookshelf"),
        ("minecraft:melon", "minecraft:diamond_axe[minecraft:enchantments={levels:{\"minecraft:silk_touch\":1}}]", "minecraft:melon"),
    ]
    for mi, (blk, tool, want) in enumerate(mine_cases):
        add(f"w1613_lt_min_{mi:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "clear @s",
                f"setblock {{x}} 79 {{z}} {blk}",
                f"execute store result score r1 lt_o run loot give @s mine {{x}} 79 {{z}} {tool}",
                f"execute store result score r2 lt_o run clear @s {want} 0",
            ],
            [("ok", "execute if score r1 lt_o matches 1.. if score r2 lt_o matches 1.. run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove lt_o"])
        add(f"w1613_lt_mh_{mi:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "clear @s",
                f"item replace entity @s weapon.mainhand with {tool}",
                f"setblock {{x}} 79 {{z}} {blk}",
                "execute store result score r1 lt_o run loot give @s mine {x} 79 {z} mainhand",
                f"execute store result score r2 lt_o run clear @s {want} 0",
            ],
            [("ok", "execute if score r1 lt_o matches 1.. if score r2 lt_o matches 1.. run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove lt_o"])
        add(f"w1613_lt_oh_{mi:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "clear @s",
                f"item replace entity @s weapon.offhand with {tool}",
                f"setblock {{x}} 79 {{z}} {blk}",
                "execute store result score r1 lt_o run loot give @s mine {x} 79 {z} offhand",
                f"execute store result score r2 lt_o run clear @s {want} 0",
            ],
            [("ok", "execute if score r1 lt_o matches 1.. if score r2 lt_o matches 1.. run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove lt_o"])
        add(f"w1613_lt_ren_{mi:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "summon minecraft:armor_stand {x} 80 {z} {Tags:[\"la\"]}",
                f"setblock {{xp1}} 79 {{z}} {blk}",
                f"execute store result score r1 lt_o run loot replace entity @e[tag=la,limit=1] armor.head 1 mine {{xp1}} 79 {{z}} {tool}",
            ],
            [("ok", f"execute if score r1 lt_o matches 1.. if items entity @e[tag=la,limit=1] armor.head {want} run seed")],
            cleanup_cmds=["scoreboard objectives remove lt_o"])

    for ei in range(20):
        add(f"w1613_lt_mis_{ei:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "scoreboard players set r1 lt_o 0",
                f"execute store result score r1 lt_o run loot give @s loot test:missing_tbl_{ei}",
            ],
            [("ok", "execute if score r1 lt_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove lt_o"],
            floor=False)
        add(f"w1613_lt_spw_{ei:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "execute store result score r1 lt_o run loot spawn {x} 80 {z} loot minecraft:blocks/diamond_block",
            ],
            [("ok", "execute if score r1 lt_o matches 1 if entity @e[type=minecraft:item,distance=..15] run seed")],
            cleanup_cmds=["kill @e[type=minecraft:item]", "scoreboard objectives remove lt_o"])
        add(f"w1613_lt_kpig_{ei:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "clear @s",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"lp\"],NoAI:1b}",
                "execute store result score r1 lt_o run loot give @s kill @e[tag=lp,limit=1]",
                "execute store result score r2 lt_o run clear @s minecraft:porkchop 0",
            ],
            [("ok", "execute if score r1 lt_o matches 1.. if score r2 lt_o matches 1..3 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove lt_o"])
        add(f"w1613_lt_kshp_{ei:02d}",
            [
                "scoreboard objectives remove lt_o",
                "scoreboard objectives add lt_o dummy",
                "clear @s",
                "summon minecraft:sheep {x} 80 {z} {Tags:[\"ls\"],Color:0b,NoAI:1b}",
                "execute store result score r1 lt_o run loot give @s kill @e[tag=ls,limit=1]",
                "execute store result score r2 lt_o run clear @s minecraft:white_wool 0",
            ],
            [("ok", "execute if score r1 lt_o matches 1.. if score r2 lt_o matches 1 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove lt_o"])

