"""Vanilla 1.21.1 deep edge-case suite: Waves 2644-2676 (/loot block/mine/give and 1.21.1 item data components with /clear predicates)."""
from __future__ import annotations
import time


def register_waves_2644_2676(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 219000 + (idx % 20) * 32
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
    # 0..49: /loot replace block container.0 loot minecraft:blocks/<blk> (25 blocks x 2 containers)
    _loot_blocks = [
        "diamond_block", "iron_block", "gold_block", "emerald_block", "coal_block",
        "lapis_block", "redstone_block", "copper_block", "quartz_block", "hay_block",
        "bone_block", "slime_block", "honey_block", "obsidian", "crying_obsidian",
        "bricks", "oak_log", "spruce_log", "birch_log", "jungle_log",
        "acacia_log", "dark_oak_log", "sandstone", "cobblestone", "stone_bricks",
    ]
    for _k in range(50):
        _blk = _loot_blocks[_k % len(_loot_blocks)]
        _ctr = "chest" if _k < 25 else "barrel"
        _add(
            f"w2644_lb_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2644",
                "scoreboard objectives add w2644 dummy",
                f"setblock {{x}} 80 {{z}} minecraft:{_ctr}",
                f"execute store result score r1 w2644 run loot replace block {{x}} 80 {{z}} container.0 loot minecraft:blocks/{_blk}",
                f"execute if items block {{x}} 80 {{z}} container.0 minecraft:{_blk} run scoreboard players set ok w2644 1",
            ],
            [
                ("r1", "execute if score r1 w2644 matches 1 run seed"),
                ("ok", "execute if score ok w2644 matches 1 run seed"),
            ],
            ["scoreboard objectives remove w2644"],
        )
        _i += 1

    # 50..99: /loot insert <pos> mine <block_pos> with diamond_pickaxe vs silk_touch pickaxe
    _mine_cases = [
        ("stone", "minecraft:diamond_pickaxe", "minecraft:cobblestone"),
        ("stone", "minecraft:diamond_pickaxe[enchantments={levels:{'minecraft:silk_touch':1}}]", "minecraft:stone"),
        ("diamond_ore", "minecraft:diamond_pickaxe", "minecraft:diamond"),
        ("diamond_ore", "minecraft:diamond_pickaxe[enchantments={levels:{'minecraft:silk_touch':1}}]", "minecraft:diamond_ore"),
        ("coal_ore", "minecraft:diamond_pickaxe", "minecraft:coal"),
        ("coal_ore", "minecraft:diamond_pickaxe[enchantments={levels:{'minecraft:silk_touch':1}}]", "minecraft:coal_ore"),
        ("emerald_ore", "minecraft:diamond_pickaxe", "minecraft:emerald"),
        ("emerald_ore", "minecraft:diamond_pickaxe[enchantments={levels:{'minecraft:silk_touch':1}}]", "minecraft:emerald_ore"),
        ("glass", "minecraft:diamond_pickaxe[enchantments={levels:{'minecraft:silk_touch':1}}]", "minecraft:glass"),
        ("grass_block", "minecraft:diamond_shovel[enchantments={levels:{'minecraft:silk_touch':1}}]", "minecraft:grass_block"),
    ]
    for _k in range(50):
        _blk, _tool, _exp_item = _mine_cases[_k % len(_mine_cases)]
        _add(
            f"w2644_lm_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2644",
                "scoreboard objectives add w2644 dummy",
                "setblock {x} 80 {z} minecraft:chest",
                f"setblock {{xp2}} 80 {{z}} minecraft:{_blk}",
                f"item replace entity {{bot}} weapon.mainhand with {_tool}",
                "execute store result score r1 w2644 run loot insert {x} 80 {z} mine {xp2} 80 {z} mainhand",
                f"execute if items block {{x}} 80 {{z}} container.0 {_exp_item} run scoreboard players set ok w2644 1",
            ],
            [
                ("r1", "execute if score r1 w2644 matches 1 run seed"),
                ("ok", "execute if score ok w2644 matches 1 run seed"),
            ],
            ["clear {bot}", "scoreboard objectives remove w2644"],
        )
        _i += 1

    # 100..149: /loot give & /loot replace entity with block loot tables
    for _k in range(50):
        _blk = _loot_blocks[_k % len(_loot_blocks)]
        _add(
            f"w2644_lg_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2644",
                "scoreboard objectives add w2644 dummy",
                "clear {bot}",
                f"execute store result score r1 w2644 run loot give {{bot}} loot minecraft:blocks/{_blk}",
                f"execute store result score c1 w2644 run clear {{bot}} minecraft:{_blk} 0",
            ],
            [
                ("r1", "execute if score r1 w2644 matches 1 run seed"),
                ("c1", "execute if score c1 w2644 matches 1 run seed"),
            ],
            ["clear {bot}", "scoreboard objectives remove w2644"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 150..199: 1.21.1 item components via /give + /clear predicate + /execute if items
    _comps = [
        ("minecraft:stick", "custom_data={megu:1}", "custom_data={megu:1}"),
        ("minecraft:stick", "custom_data={tag:'alpha'}", "custom_data={tag:'alpha'}"),
        ("minecraft:apple", "max_stack_size=16", "max_stack_size=16"),
        ("minecraft:diamond_sword", "unbreakable={}", "unbreakable={}"),
        ("minecraft:diamond_sword", "damage=5", "damage=5"),
        ("minecraft:stick", "rarity='epic'", "rarity='epic'"),
        ("minecraft:stick", "fire_resistant={}", "fire_resistant={}"),
        ("minecraft:stick", "hide_tooltip={}", "hide_tooltip={}"),
        ("minecraft:stick", "enchantment_glint_override=true", "enchantment_glint_override=true"),
        ("minecraft:diamond_sword", "repair_cost=3", "repair_cost=3"),
    ]
    for _k in range(50):
        _item, _gcomp, _pcomp = _comps[_k % len(_comps)]
        _cnt = 1 if "sword" in _item else (1 + (_k % 4))
        _add(
            f"w2644_ic_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2644",
                "scoreboard objectives add w2644 dummy",
                "clear {bot}",
                f"give {{bot}} {_item}[{_gcomp}] {_cnt}",
                f"execute store result score c1 w2644 run clear {{bot}} {_item}[{_pcomp}] 0",
                f"execute store success score s1 w2644 run execute if items entity {{bot}} container.* {_item}[{_pcomp}]",
            ],
            [
                ("c1", f"execute if score c1 w2644 matches {_cnt} run seed"),
                ("s1", "execute if score s1 w2644 matches 1 run seed"),
            ],
            ["clear {bot}", "scoreboard objectives remove w2644"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 200..249: /clear partial count, dry-run (0), and mismatched component returns 0
    for _k in range(50):
        _give_n = 5 + (_k % 10)
        _take_n = 1 + (_k % 4)
        _rem_n = _give_n - _take_n
        _add(
            f"w2644_cl_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2644",
                "scoreboard objectives add w2644 dummy",
                "clear {bot}",
                f"give {{bot}} minecraft:emerald[custom_data={{k:7}}] {_give_n}",
                "execute store result score miss w2644 run clear {bot} minecraft:emerald[custom_data={k:8}] 0",
                "execute store result score dry w2644 run clear {bot} minecraft:emerald[custom_data={k:7}] 0",
                f"execute store result score taken w2644 run clear {{bot}} minecraft:emerald[custom_data={{k:7}}] {_take_n}",
                "execute store result score left w2644 run clear {bot} minecraft:emerald[custom_data={k:7}] 0",
            ],
            [
                ("miss0", "execute if score miss w2644 matches 0 run seed"),
                ("dry", f"execute if score dry w2644 matches {_give_n} run seed"),
                ("taken", f"execute if score taken w2644 matches {_take_n} run seed"),
                ("left", f"execute if score left w2644 matches {_rem_n} run seed"),
            ],
            ["clear {bot}", "scoreboard objectives remove w2644"],
            floor=False, settle=0.05,
        )
        _i += 1
