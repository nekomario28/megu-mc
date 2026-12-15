"""Vanilla 1.21.1 deep edge-case suite: Waves 2299-2329 (/give, /clear partial/dry-run, and item components)."""
from __future__ import annotations
import time


def register_waves_2299_2329(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 208000 + (idx % 20) * 32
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

    # 1) /give + /clear partial count + /clear 0 dry-run (100 scenarios)
    items = [
        "minecraft:stone", "minecraft:diamond", "minecraft:emerald", "minecraft:apple",
        "minecraft:arrow", "minecraft:coal", "minecraft:iron_ingot", "minecraft:gold_ingot",
        "minecraft:oak_planks", "minecraft:glass", "minecraft:stick", "minecraft:bread",
        "minecraft:torch", "minecraft:redstone", "minecraft:lapis_lazuli", "minecraft:quartz",
        "minecraft:brick", "minecraft:flint", "minecraft:feather", "minecraft:string",
    ]
    for ii, it in enumerate(items):
        short = it.split(":")[1][:10]
        for rep in range(5):
            give_n = 10 + rep * 5
            take_n = 4 + rep
            rem_n = give_n - take_n
            add(f"w2299_clr_pt_{ii:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove cg_o",
                    "scoreboard objectives add cg_o dummy",
                    "clear @s",
                    f"give @s {it} {give_n}",
                    f"execute store result score r1 cg_o run clear @s {it} 0",
                    f"execute store result score r2 cg_o run clear @s {it} {take_n}",
                    f"execute store result score r3 cg_o run clear @s {it} 0",
                ],
                [("ok", f"execute if score r1 cg_o matches {give_n} if score r2 cg_o matches {take_n} if score r3 cg_o matches {rem_n} run seed")],
                cleanup_cmds=["clear @s", "scoreboard objectives remove cg_o"],
                floor=False)

    # 2) /give with 1.21.1 components + /clear component match + Inventory NBT (150 scenarios)
    comp_items = [
        ("minecraft:diamond_sword", "damage=25", "damage=25"),
        ("minecraft:diamond_sword", "unbreakable={}", "unbreakable"),
        ("minecraft:diamond_sword", "repair_cost=12", "repair_cost=12"),
        ("minecraft:diamond_sword", "enchantment_glint_override=true", "enchantment_glint_override=true"),
        ("minecraft:diamond_sword", "max_damage=777", "max_damage=777"),
        ("minecraft:apple", "max_stack_size=32", "max_stack_size=32"),
        ("minecraft:apple", "rarity=epic", "rarity=epic"),
        ("minecraft:apple", "fire_resistant={}", "fire_resistant"),
        ("minecraft:apple", "hide_tooltip={}", "hide_tooltip"),
        ("minecraft:apple", "hide_additional_tooltip={}", "hide_additional_tooltip"),
        ("minecraft:apple", "custom_model_data=123", "custom_model_data=123"),
        ("minecraft:apple", "custom_model_data=-42", "custom_model_data=-42"),
        ("minecraft:leather_chestplate", "dyed_color=65280", "dyed_color={rgb:65280}"),
        ("minecraft:filled_map", "map_id=9", "map_id=9"),
        ("minecraft:filled_map", "map_color=16711680", "map_color=16711680"),
        ("minecraft:ominous_bottle", "ominous_bottle_amplifier=4", "ominous_bottle_amplifier=4"),
        ("minecraft:stick", 'custom_name=\'"Alpha"\'', 'custom_name=\'"Alpha"\''),
        ("minecraft:stick", 'item_name=\'"Beta"\'', 'item_name=\'"Beta"\''),
        ("minecraft:stick", "custom_data={foo:42}", "custom_data={foo:42}"),
        ("minecraft:stick", "custom_data={a:1,b:2}", "custom_data~{b:2}"),
        ("minecraft:potion", 'potion_contents={potion:"minecraft:strength"}', 'potion_contents={potion:"minecraft:strength"}'),
        ("minecraft:goat_horn", 'instrument="minecraft:seek_goat_horn"', 'instrument="minecraft:seek_goat_horn"'),
        ("minecraft:stick", "food={nutrition:6,saturation:3.0f}", "food"),
        ("minecraft:diamond_pickaxe", "enchantments={levels:{\"minecraft:efficiency\":4}}", "enchantments~[{enchantments:\"minecraft:efficiency\",levels:4}]"),
        ("minecraft:enchanted_book", "stored_enchantments={levels:{\"minecraft:sharpness\":5}}", "stored_enchantments~[{enchantments:\"minecraft:sharpness\",levels:5}]"),
        ("minecraft:diamond_pickaxe", "!tool", "!tool"),
        ("minecraft:apple", "!food", "!food"),
        ("minecraft:diamond_sword", "!max_damage", "!max_damage"),
        ("minecraft:diamond_sword", "damage=5,repair_cost=2", "damage=5,repair_cost=2"),
        ("minecraft:apple", "rarity=rare,max_stack_size=8", "rarity=rare,max_stack_size=8"),
    ]
    for ci, (it, gc, pc) in enumerate(comp_items):
        short = it.split(":")[1][:10]
        for rep in range(5):
            add(f"w2299_gvc_{ci:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove cg_o",
                    "scoreboard objectives add cg_o dummy",
                    "clear @s",
                    f"give @s {it}[{gc}] 1",
                    f"execute store result score r1 cg_o run clear @s {it}[{pc}] 0",
                    f"execute store result score r2 cg_o run clear @s {it}[{pc}] 1",
                    f"execute store result score r3 cg_o run clear @s {it} 0",
                ],
                [("ok", "execute if score r1 cg_o matches 1 if score r2 cg_o matches 1 if score r3 cg_o matches 0 run seed")],
                cleanup_cmds=["clear @s", "scoreboard objectives remove cg_o"],
                floor=False)
