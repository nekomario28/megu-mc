"""Waves 1737-1767: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1737_1767(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1737-1767 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 190000 + 20 * (idx % 25)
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

    comp_cases = [
        ("minecraft:diamond_sword", "damage=5", "damage=5", "damage=6"),
        ("minecraft:diamond_sword", "damage=0", "damage=0", "damage=1"),
        ("minecraft:diamond_sword", "max_damage=500", "max_damage=500", "max_damage=100"),
        ("minecraft:diamond_sword", "unbreakable={}", "unbreakable", "!unbreakable"),
        ("minecraft:diamond_sword", "repair_cost=7", "repair_cost=7", "repair_cost=8"),
        ("minecraft:diamond_sword", "enchantment_glint_override=true", "enchantment_glint_override=true", "enchantment_glint_override=false"),
        ("minecraft:diamond_sword", "enchantment_glint_override=false", "enchantment_glint_override=false", "enchantment_glint_override=true"),
        ("minecraft:apple", "max_stack_size=16", "max_stack_size=16", "max_stack_size=64"),
        ("minecraft:apple", "max_stack_size=99", "max_stack_size=99", "max_stack_size=64"),
        ("minecraft:apple", "fire_resistant={}", "fire_resistant", "!fire_resistant"),
        ("minecraft:apple", "hide_tooltip={}", "hide_tooltip", "!hide_tooltip"),
        ("minecraft:apple", "hide_additional_tooltip={}", "hide_additional_tooltip", "!hide_additional_tooltip"),
        ("minecraft:apple", "rarity=epic", "rarity=epic", "rarity=common"),
        ("minecraft:apple", "rarity=rare", "rarity=rare", "rarity=uncommon"),
        ("minecraft:apple", "custom_model_data=42", "custom_model_data=42", "custom_model_data=43"),
        ("minecraft:apple", "custom_model_data=-7", "custom_model_data=-7", "custom_model_data=7"),
        ("minecraft:leather_helmet", "dyed_color=16711680", "dyed_color={rgb:16711680}", "dyed_color={rgb:255}"),
        ("minecraft:filled_map", "map_id=12", "map_id=12", "map_id=13"),
        ("minecraft:filled_map", "map_color=255", "map_color=255", "map_color=1"),
        ("minecraft:ominous_bottle", "ominous_bottle_amplifier=3", "ominous_bottle_amplifier=3", "ominous_bottle_amplifier=1"),
        ("minecraft:stick", 'custom_name=\'"Hero"\'', 'custom_name=\'"Hero"\'', 'custom_name=\'"Other"\''),
        ("minecraft:stick", 'item_name=\'"Wand"\'', 'item_name=\'"Wand"\'', 'item_name=\'"Stick"\''),
        ("minecraft:stick", "custom_data={k:1}", "custom_data={k:1}", "custom_data={k:2}"),
        ("minecraft:stick", "custom_data={a:1,b:2}", "custom_data~{a:1}", "custom_data={a:1}"),
        ("minecraft:diamond_pickaxe", "enchantments={levels:{\"minecraft:efficiency\":5}}", "enchantments~[{enchantments:\"minecraft:efficiency\",levels:5}]", "enchantments~[{enchantments:\"minecraft:unbreaking\"}]"),
        ("minecraft:enchanted_book", "stored_enchantments={levels:{\"minecraft:mending\":1}}", "stored_enchantments~[{enchantments:\"minecraft:mending\"}]", "stored_enchantments~[{enchantments:\"minecraft:sharpness\"}]"),
        ("minecraft:potion", "potion_contents={potion:\"minecraft:swiftness\"}", "potion_contents={potion:\"minecraft:swiftness\"}", "potion_contents={potion:\"minecraft:healing\"}"),
        ("minecraft:goat_horn", "instrument=\"minecraft:ponder_goat_horn\"", "instrument=\"minecraft:ponder_goat_horn\"", "instrument=\"minecraft:sing_goat_horn\""),
        ("minecraft:stick", "food={nutrition:4,saturation:2.0f}", "food", "!food"),
        ("minecraft:iron_sword", "damage=10,repair_cost=3", "damage=10,repair_cost=3", "damage=10,repair_cost=4"),
    ]
    for ci, (item, give_c, pos_p, neg_p) in enumerate(comp_cases):
        short = item.split(":")[1][:10]
        add(f"w1737_cmp_pos_{ci:02d}_{short}",
            [
                "scoreboard objectives remove cp_o",
                "scoreboard objectives add cp_o dummy",
                "clear @s",
                f"item replace entity @s weapon.mainhand with {item}[{give_c}]",
                f"execute store success score r1 cp_o if items entity @s weapon.mainhand {item}[{pos_p}]",
                f"execute store success score r2 cp_o if items entity @s weapon.mainhand {item}[{neg_p}]",
            ],
            [("ok", "execute if score r1 cp_o matches 1 if score r2 cp_o matches 0 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove cp_o"],
            floor=False)
        add(f"w1737_cmp_clr_{ci:02d}_{short}",
            [
                "scoreboard objectives remove cp_o",
                "scoreboard objectives add cp_o dummy",
                "clear @s",
                f"item replace entity @s weapon.mainhand with {item}[{give_c}]",
                f"execute store result score r1 cp_o run clear @s {item}[{pos_p}] 0",
                f"execute store result score r2 cp_o run clear @s {item}[{neg_p}] 0",
            ],
            [("ok", "execute if score r1 cp_o matches 1 if score r2 cp_o matches 0 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove cp_o"],
            floor=False)
        add(f"w1737_cmp_wld_{ci:02d}_{short}",
            [
                "scoreboard objectives remove cp_o",
                "scoreboard objectives add cp_o dummy",
                "clear @s",
                f"item replace entity @s weapon.mainhand with {item}[{give_c}]",
                f"execute store success score r1 cp_o if items entity @s weapon.mainhand *[{pos_p}]",
            ],
            [("ok", "execute if score r1 cp_o matches 1 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove cp_o"],
            floor=False)
        add(f"w1737_cmp_or_{ci:02d}_{short}",
            [
                "scoreboard objectives remove cp_o",
                "scoreboard objectives add cp_o dummy",
                "clear @s",
                f"item replace entity @s weapon.mainhand with {item}[{give_c}]",
                f"execute store success score r1 cp_o if items entity @s weapon.mainhand {item}[{neg_p}|{pos_p}]",
            ],
            [("ok", "execute if score r1 cp_o matches 1 run seed")],
            cleanup_cmds=["clear @s", "scoreboard objectives remove cp_o"],
            floor=False)
        add(f"w1737_cmp_blk_{ci:02d}_{short}",
            [
                "scoreboard objectives remove cp_o",
                "scoreboard objectives add cp_o dummy",
                "setblock {x} 79 {z} minecraft:chest",
                f"item replace block {{x}} 79 {{z}} container.0 with {item}[{give_c}]",
                f"execute store success score r1 cp_o if items block {{x}} 79 {{z}} container.0 {item}[{pos_p}]",
            ],
            [("ok", "execute if score r1 cp_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove cp_o"])

    rem_cases = [
        ("minecraft:diamond_sword", "damage"),
        ("minecraft:diamond_sword", "max_damage"),
        ("minecraft:apple", "food"),
        ("minecraft:enchanted_golden_apple", "rarity"),
        ("minecraft:diamond_sword", "attribute_modifiers"),
        ("minecraft:diamond_pickaxe", "tool"),
        ("minecraft:apple", "max_stack_size"),
        ("minecraft:potion", "potion_contents"),
        ("minecraft:diamond_sword", "repair_cost"),
        ("minecraft:diamond_sword", "enchantments"),
    ]
    for ri, (item, comp) in enumerate(rem_cases):
        for rep in range(10):
            add(f"w1737_rem_{ri:02d}_{comp[:8]}_{rep}",
                [
                    "scoreboard objectives remove cp_o",
                    "scoreboard objectives add cp_o dummy",
                    "clear @s",
                    f"item replace entity @s weapon.mainhand with {item}[!{comp}]",
                    f"execute store success score r1 cp_o if items entity @s weapon.mainhand {item}[!{comp}]",
                    f"execute store success score r2 cp_o if items entity @s weapon.mainhand {item}[{comp}]",
                ],
                [("ok", "execute if score r1 cp_o matches 1 if score r2 cp_o matches 0 run seed")],
                cleanup_cmds=["clear @s", "scoreboard objectives remove cp_o"],
                floor=False)

