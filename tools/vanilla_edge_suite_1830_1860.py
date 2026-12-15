"""Waves 1830-1860: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1830_1860(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1830-1860 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 193000 + 20 * (idx % 25)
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

    lockables = [
        "minecraft:chest", "minecraft:trapped_chest", "minecraft:barrel",
        "minecraft:shulker_box", "minecraft:white_shulker_box", "minecraft:red_shulker_box",
        "minecraft:blue_shulker_box", "minecraft:green_shulker_box", "minecraft:yellow_shulker_box",
        "minecraft:black_shulker_box", "minecraft:purple_shulker_box",
        "minecraft:hopper", "minecraft:dropper", "minecraft:dispenser",
        "minecraft:furnace", "minecraft:blast_furnace", "minecraft:smoker",
        "minecraft:brewing_stand", "minecraft:crafter", "minecraft:beacon",
    ]
    for li, blk in enumerate(lockables):
        short = blk.split(":")[1][:12]
        add(f"w1830_be_lck_{li:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}",
                'data merge block {x} 79 {z} {Lock:"SecretKey"}',
            ],
            [("ok", 'execute if data block {x} 79 {z} {Lock:"SecretKey"} run seed')])
        add(f"w1830_be_nam_{li:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}",
                'data merge block {x} 79 {z} {CustomName:\'"Box1"\'}',
            ],
            [("ok", 'execute if data block {x} 79 {z} CustomName run seed')])
        add(f"w1830_be_rlk_{li:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}{{Lock:\"Key\"}}",
                "data remove block {x} 79 {z} Lock",
            ],
            [("ok", "execute unless data block {x} 79 {z} Lock run seed")])
        add(f"w1830_be_mlk_{li:02d}_{short}",
            [
                f"setblock {{x}} 79 {{z}} {blk}",
                'data modify block {x} 79 {z} Lock set value "NewKey"',
            ],
            [("ok", 'execute if data block {x} 79 {z} {Lock:"NewKey"} run seed')])
        add(f"w1830_be_cpy_{li:02d}_{short}",
            [
                "data remove storage t:be k",
                f"setblock {{x}} 79 {{z}} {blk}{{Lock:\"CopyMe\"}}",
                "data modify storage t:be k set from block {x} 79 {z} Lock",
            ],
            [("ok", 'execute if data storage t:be {k:"CopyMe"} run seed')],
            cleanup_cmds=["data remove storage t:be k"])

    special_be = [
        ("minecraft:furnace", "{BurnTime:120s}", "BurnTime", "1..120"),
        ("minecraft:furnace", "{CookTimeTotal:200s}", "CookTimeTotal", "200"),
        ("minecraft:blast_furnace", "{BurnTime:200s}", "BurnTime", "1..200"),
        ("minecraft:smoker", "{BurnTime:80s}", "BurnTime", "1..80"),
        ("minecraft:hopper", "{TransferCooldown:8}", "TransferCooldown", "0..8"),
        ("minecraft:brewing_stand", "{Fuel:15b}", "Fuel", "15"),
        ("minecraft:brewing_stand", "{Fuel:20b}", "Fuel", "20"),
        ("minecraft:crafter", "{crafting_ticks_remaining:10}", "crafting_ticks_remaining", "0..10"),
        ("minecraft:crafter", "{triggered:1b}", "triggered", "1"),
        ("minecraft:chiseled_bookshelf", "{last_interacted_slot:3}", "last_interacted_slot", "3"),
        ("minecraft:lectern", "{Page:0}", "Page", "0"),
        ("minecraft:spawner", "{MinSpawnDelay:100s,MaxSpawnDelay:400s,SpawnCount:6s}", "SpawnCount", "6"),
        ("minecraft:spawner", "{SpawnRange:8s}", "SpawnRange", "8"),
        ("minecraft:spawner", "{MaxNearbyEntities:12s,RequiredPlayerRange:24s}", "RequiredPlayerRange", "24"),
        ("minecraft:spawner", "{MaxNearbyEntities:12s}", "MaxNearbyEntities", "12"),
        ("minecraft:spawner", "{MinSpawnDelay:100s}", "MinSpawnDelay", "100"),
        ("minecraft:spawner", "{MinSpawnDelay:100s,MaxSpawnDelay:400s}", "MaxSpawnDelay", "400"),
        ("minecraft:command_block", '{Command:"seed"}', "Command", "4"),
        ("minecraft:command_block", "{SuccessCount:7}", "SuccessCount", "7"),
        ("minecraft:command_block", "{auto:1b}", "auto", "1"),
    ]
    for si, (blk, nbt, path, want) in enumerate(special_be):
        short = blk.split(":")[1][:10]
        for rep in range(5):
            add(f"w1830_spbe_{si:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove be_o",
                    "scoreboard objectives add be_o dummy",
                    f"setblock {{x}} 79 {{z}} {blk}{nbt}",
                    f"execute store result score r1 be_o run data get block {{x}} 79 {{z}} {path}",
                ],
                [("ok", f"execute if score r1 be_o matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove be_o"])

    non_be = [
        "minecraft:stone", "minecraft:dirt", "minecraft:oak_planks",
        "minecraft:glass", "minecraft:diamond_block", "minecraft:gold_block",
        "minecraft:iron_block", "minecraft:obsidian", "minecraft:bedrock",
        "minecraft:sand",
    ]
    for ni, blk in enumerate(non_be):
        short = blk.split(":")[1][:10]
        for rep in range(5):
            add(f"w1830_nbe_{ni:02d}_{short}_{rep}",
                [
                    "scoreboard objectives remove be_o",
                    "scoreboard objectives add be_o dummy",
                    f"setblock {{x}} 79 {{z}} {blk}",
                    "execute store success score r1 be_o run data get block {x} 79 {z}",
                    'execute store success score r2 be_o run data merge block {x} 79 {z} {Lock:"X"}',
                ],
                [("ok", "execute if score r1 be_o matches 0 if score r2 be_o matches 0 run seed")],
                cleanup_cmds=["scoreboard objectives remove be_o"])

