"""Vanilla 1.21.1 deep edge-case suite: Waves 2361-2391 (/fillbiome and /clone filtered with block-entity NBT preservation)."""
from __future__ import annotations
import time


def register_waves_2361_2391(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 210000 + (idx % 20) * 32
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

    # 1) /fillbiome across 20 biomes + execute if biome (100 scenarios)
    biomes = [
        "minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:taiga",
        "minecraft:swamp", "minecraft:jungle", "minecraft:savanna", "minecraft:badlands",
        "minecraft:snowy_plains", "minecraft:cherry_grove", "minecraft:birch_forest",
        "minecraft:dark_forest", "minecraft:mangrove_swamp", "minecraft:meadow",
        "minecraft:grove", "minecraft:beach", "minecraft:river", "minecraft:ocean",
        "minecraft:mushroom_fields", "minecraft:deep_dark",
    ]
    for bi, bio in enumerate(biomes):
        short = bio.split(":")[1][:10]
        for rep in range(5):
            add(f"w2361_bio_{bi:02d}_{short}_{rep}",
                [
                    f"fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} {bio}",
                ],
                [("ok", f"execute if biome {{x}} 80 {{z}} {bio} run seed")])

    # 2) /clone filtered normal/force/move (75 scenarios)
    filt_blocks = [
        "minecraft:gold_block", "minecraft:iron_block", "minecraft:diamond_block",
        "minecraft:emerald_block", "minecraft:redstone_block", "minecraft:lapis_block",
        "minecraft:coal_block", "minecraft:copper_block", "minecraft:obsidian",
        "minecraft:quartz_block", "minecraft:bricks", "minecraft:prismarine",
        "minecraft:sandstone", "minecraft:deepslate", "minecraft:oak_planks",
    ]
    for fi, blk in enumerate(filt_blocks):
        short = blk.split(":")[1][:10]
        for rep in range(5):
            add(f"w2361_clf_{fi:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove cl_o",
                    "scoreboard objectives add cl_o dummy",
                    f"setblock {{xm2}} 79 {{z}} {blk}",
                    "setblock {xm1} 79 {z} minecraft:dirt",
                    f"execute store result score r1 cl_o run clone {{xm2}} 79 {{z}} {{xm1}} 79 {{z}} {{xp1}} 79 {{z}} filtered {blk} normal",
                ],
                [("ok", f"execute if score r1 cl_o matches 1 if block {{xp1}} 79 {{z}} {blk} if block {{xp2}} 79 {{z}} minecraft:air run seed")],
                cleanup_cmds=["scoreboard objectives remove cl_o"])

    # 3) /clone preserving block-entity NBT (chest, barrel, hopper, furnace, command_block) (75 scenarios)
    be_blocks = [
        ("minecraft:chest", '{Lock:"CL1"}', '{Lock:"CL1"}'),
        ("minecraft:barrel", '{Lock:"CL2"}', '{Lock:"CL2"}'),
        ("minecraft:hopper", '{Lock:"CL3"}', '{Lock:"CL3"}'),
        ("minecraft:dispenser", '{Lock:"CL4"}', '{Lock:"CL4"}'),
        ("minecraft:dropper", '{Lock:"CL5"}', '{Lock:"CL5"}'),
        ("minecraft:furnace", '{Lock:"CL6"}', '{Lock:"CL6"}'),
        ("minecraft:blast_furnace", '{Lock:"CL7"}', '{Lock:"CL7"}'),
        ("minecraft:smoker", '{Lock:"CL8"}', '{Lock:"CL8"}'),
        ("minecraft:brewing_stand", '{Lock:"CL9"}', '{Lock:"CL9"}'),
        ("minecraft:crafter", '{Lock:"CL10"}', '{Lock:"CL10"}'),
        ("minecraft:shulker_box", '{Lock:"CL11"}', '{Lock:"CL11"}'),
        ("minecraft:trapped_chest", '{Lock:"CL12"}', '{Lock:"CL12"}'),
        ("minecraft:command_block", '{Command:"seed",SuccessCount:3}', '{Command:"seed",SuccessCount:3}'),
        ("minecraft:chiseled_bookshelf", '{last_interacted_slot:2}', '{last_interacted_slot:2}'),
        ("minecraft:beacon", '{Lock:"CL15"}', '{Lock:"CL15"}'),
    ]
    for bi, (blk, nbt, chk) in enumerate(be_blocks):
        short = blk.split(":")[1][:10]
        for rep in range(5):
            add(f"w2361_cbe_{bi:02d}_{short}_{rep}",
                [
                    f"setblock {{xm2}} 79 {{z}} {blk}{nbt}",
                    "clone {xm2} 79 {z} {xm2} 79 {z} {xp2} 79 {z} replace normal",
                ],
                [("ok", f"execute if data block {{xp2}} 79 {{z}} {chk} run seed")])
