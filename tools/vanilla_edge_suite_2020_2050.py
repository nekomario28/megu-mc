"""Vanilla 1.21.1 deep edge-case suite: Waves 2020-2050 (/fill and /setblock modes and block-state properties)."""
from __future__ import annotations
import time


def register_waves_2020_2050(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 199000 + (idx % 20) * 32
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

    # 1) /fill modes (replace, keep, hollow, outline, destroy, replace <filter>) - 100 scenarios
    blocks = [
        "minecraft:stone", "minecraft:oak_planks", "minecraft:glass", "minecraft:gold_block",
        "minecraft:iron_block", "minecraft:diamond_block", "minecraft:bricks", "minecraft:obsidian",
        "minecraft:quartz_block", "minecraft:copper_block", "minecraft:prismarine", "minecraft:deepslate",
        "minecraft:sandstone", "minecraft:cobblestone", "minecraft:spruce_planks", "minecraft:birch_planks",
        "minecraft:emerald_block", "minecraft:lapis_block", "minecraft:redstone_block", "minecraft:coal_block",
    ]
    for bi, blk in enumerate(blocks):
        short = blk.split(":")[1][:10]
        add(f"w2020_fl_hol_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                f"execute store result score r1 fb_o run fill {{xm1}} 79 {{zm1}} {{xp1}} 81 {{zp1}} {blk} hollow",
            ],
            [("ok", f"execute if score r1 fb_o matches 26..27 if block {{x}} 80 {{z}} minecraft:air if block {{xm1}} 79 {{zm1}} {blk} run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        add(f"w2020_fl_out_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                "setblock {x} 80 {z} minecraft:emerald_block",
                f"execute store result score r1 fb_o run fill {{xm1}} 79 {{zm1}} {{xp1}} 81 {{zp1}} {blk} outline",
            ],
            [("ok", f"execute if score r1 fb_o matches 26 if block {{x}} 80 {{z}} minecraft:emerald_block if block {{xp1}} 81 {{zp1}} {blk} run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        add(f"w2020_fl_keep_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                "setblock {x} 79 {z} minecraft:bedrock",
                f"execute store result score r1 fb_o run fill {{x}} 79 {{z}} {{xp1}} 79 {{z}} {blk} keep",
            ],
            [("ok", f"execute if score r1 fb_o matches 1 if block {{x}} 79 {{z}} minecraft:bedrock if block {{xp1}} 79 {{z}} {blk} run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        add(f"w2020_fl_rpf_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                "setblock {x} 79 {z} minecraft:dirt",
                "setblock {xp1} 79 {z} minecraft:bedrock",
                f"execute store result score r1 fb_o run fill {{x}} 79 {{z}} {{xp1}} 79 {{z}} {blk} replace minecraft:dirt",
            ],
            [("ok", f"execute if score r1 fb_o matches 1 if block {{x}} 79 {{z}} {blk} if block {{xp1}} 79 {{z}} minecraft:bedrock run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        add(f"w2020_sb_keep_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                "setblock {x} 79 {z} minecraft:bedrock",
                "scoreboard players set r1 fb_o 1",
                f"execute store success score r1 fb_o run setblock {{x}} 79 {{z}} {blk} keep",
                f"execute store success score r2 fb_o run setblock {{xp1}} 79 {{z}} {blk} keep",
            ],
            [("ok", f"execute if score r1 fb_o matches 0 if score r2 fb_o matches 1 if block {{xp1}} 79 {{z}} {blk} run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])

    # 2) Block state properties roundtrip - 150 scenarios
    state_cases = [
        ("minecraft:oak_stairs[facing=north,half=top,waterlogged=false]", "minecraft:oak_stairs[facing=north,half=top]"),
        ("minecraft:oak_stairs[facing=south,half=bottom]", "minecraft:oak_stairs[facing=south,half=bottom]"),
        ("minecraft:oak_stairs[facing=east,half=top]", "minecraft:oak_stairs[facing=east,half=top]"),
        ("minecraft:oak_stairs[facing=west,half=bottom]", "minecraft:oak_stairs[facing=west,half=bottom]"),
        ("minecraft:stone_slab[type=top]", "minecraft:stone_slab[type=top]"),
        ("minecraft:stone_slab[type=bottom]", "minecraft:stone_slab[type=bottom]"),
        ("minecraft:stone_slab[type=double]", "minecraft:stone_slab[type=double]"),
        ("minecraft:oak_log[axis=x]", "minecraft:oak_log[axis=x]"),
        ("minecraft:oak_log[axis=y]", "minecraft:oak_log[axis=y]"),
        ("minecraft:oak_log[axis=z]", "minecraft:oak_log[axis=z]"),
        ("minecraft:oak_trapdoor[facing=north,half=top,open=true]", "minecraft:oak_trapdoor[facing=north,half=top,open=true]"),
        ("minecraft:oak_trapdoor[facing=east,half=bottom,open=false]", "minecraft:oak_trapdoor[facing=east,half=bottom,open=false]"),
        ("minecraft:barrel[facing=up,open=true]", "minecraft:barrel[facing=up,open=true]"),
        ("minecraft:barrel[facing=down,open=false]", "minecraft:barrel[facing=down,open=false]"),
        ("minecraft:furnace[facing=east,lit=true]", "minecraft:furnace[facing=east,lit=true]"),
        ("minecraft:hopper[facing=north,enabled=true]", "minecraft:hopper[facing=north,enabled=true]"),
        ("minecraft:dispenser[facing=up,triggered=true]", "minecraft:dispenser[facing=up,triggered=true]"),
        ("minecraft:dropper[facing=south,triggered=false]", "minecraft:dropper[facing=south,triggered=false]"),
        ("minecraft:observer[facing=west,powered=false]", "minecraft:observer[facing=west,powered=false]"),
        ("minecraft:piston[facing=up,extended=false]", "minecraft:piston[facing=up,extended=false]"),
        ("minecraft:sticky_piston[facing=north,extended=false]", "minecraft:sticky_piston[facing=north,extended=false]"),
        ("minecraft:repeater[facing=east,delay=4,locked=false]", "minecraft:repeater[facing=east,delay=4]"),
        ("minecraft:comparator[facing=south,mode=subtract]", "minecraft:comparator[facing=south,mode=subtract]"),
        ("minecraft:redstone_lamp[lit=false]", "minecraft:redstone_lamp[lit=false]"),
        ("minecraft:chest[facing=west,type=single]", "minecraft:chest[facing=west,type=single]"),
        ("minecraft:lectern[facing=north,has_book=false]", "minecraft:lectern[facing=north,has_book=false]"),
        ("minecraft:crafter[orientation=north_up,crafting=false]", "minecraft:crafter[orientation=north_up]"),
        ("minecraft:chiseled_bookshelf[facing=east,slot_0_occupied=true]", "minecraft:chiseled_bookshelf[facing=east,slot_0_occupied=true]"),
        ("minecraft:water[level=0]", "minecraft:water[level=0]"),
        ("minecraft:composter[level=5]", "minecraft:composter[level=5]"),
    ]
    for si, (set_s, chk_s) in enumerate(state_cases):
        for rep in range(5):
            add(f"w2020_st_{si:02d}_{rep}",
                [f"setblock {{x}} 79 {{z}} {set_s}"],
                [("ok", f"execute if block {{x}} 79 {{z}} {chk_s} run seed")])
