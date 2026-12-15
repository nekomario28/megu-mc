"""Vanilla 1.21.1 deep edge-case suite: Waves 2051-2081 (/item replace deep cross-container and cross-entity)."""
from __future__ import annotations
import time


def register_waves_2051_2081(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 200000 + (idx % 20) * 32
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

    containers = [
        "minecraft:chest", "minecraft:trapped_chest", "minecraft:barrel",
        "minecraft:shulker_box", "minecraft:hopper", "minecraft:dispenser",
        "minecraft:dropper", "minecraft:furnace", "minecraft:blast_furnace",
        "minecraft:smoker", "minecraft:brewing_stand", "minecraft:crafter",
    ]
    items = [
        "minecraft:diamond", "minecraft:emerald", "minecraft:gold_ingot",
        "minecraft:iron_ingot", "minecraft:apple", "minecraft:coal",
    ]
    # 1) block -> block across all 12 containers (60 scenarios)
    for ci, blk in enumerate(containers):
        short = blk.split(":")[1][:10]
        for rep in range(5):
            it = items[(ci + rep) % len(items)]
            cnt = (rep + 1) * 3
            add(f"w2051_b2b_{ci:02d}_{short}_{rep}",
                [
                    f"setblock {{xm1}} 79 {{z}} {blk}",
                    f"setblock {{xp1}} 79 {{z}} {blk}",
                    f"item replace block {{xm1}} 79 {{z}} container.0 with {it} {cnt}",
                    "item replace block {xp1} 79 {z} container.0 from block {xm1} 79 {z} container.0",
                ],
                [("ok", f"execute if items block {{xp1}} 79 {{z}} container.0 {it}[count={cnt}] run seed")])

    # 2) block -> entity (player & armor_stand) & entity -> block (120 scenarios)
    for ci, blk in enumerate(containers):
        short = blk.split(":")[1][:10]
        for rep in range(5):
            it = items[(ci + rep) % len(items)]
            add(f"w2051_b2p_{ci:02d}_{short}_{rep}",
                [
                    "clear @s",
                    f"setblock {{x}} 79 {{z}} {blk}",
                    f"item replace block {{x}} 79 {{z}} container.0 with {it} 4",
                    "item replace entity @s hotbar.2 from block {x} 79 {z} container.0",
                ],
                [("ok", f"execute if items entity @s hotbar.2 {it}[count=4] run seed")],
                cleanup_cmds=["clear @s"])
            add(f"w2051_p2b_{ci:02d}_{short}_{rep}",
                [
                    "clear @s",
                    f"setblock {{x}} 79 {{z}} {blk}",
                    f"item replace entity @s hotbar.3 with {it} 7",
                    "item replace block {x} 79 {z} container.0 from entity @s hotbar.3",
                ],
                [("ok", f"execute if items block {{x}} 79 {{z}} container.0 {it}[count=7] run seed")],
                cleanup_cmds=["clear @s"])

    # 3) entity -> entity across armor/weapon/enderchest/inventory slots (70 scenarios)
    slots = [
        "weapon.mainhand", "weapon.offhand", "armor.head", "armor.chest",
        "armor.legs", "armor.feet", "hotbar.0", "hotbar.8",
        "inventory.0", "inventory.10", "inventory.26",
        "enderchest.0", "enderchest.13", "enderchest.26",
    ]
    armor_items = {
        "armor.chest": ["minecraft:leather_chestplate", "minecraft:chainmail_chestplate", "minecraft:iron_chestplate", "minecraft:golden_chestplate", "minecraft:diamond_chestplate"],
        "armor.legs": ["minecraft:leather_leggings", "minecraft:chainmail_leggings", "minecraft:iron_leggings", "minecraft:golden_leggings", "minecraft:diamond_leggings"],
        "armor.feet": ["minecraft:leather_boots", "minecraft:chainmail_boots", "minecraft:iron_boots", "minecraft:golden_boots", "minecraft:diamond_boots"],
    }
    for si, sl in enumerate(slots):
        for rep in range(5):
            if sl in armor_items:
                it = armor_items[sl][rep % len(armor_items[sl])]
                cnt = 1
            else:
                it = items[(si + rep) % len(items)]
                cnt = 5
            add(f"w2051_sl_{si:02d}_{rep}",
                [
                    "clear @s",
                    f"item replace entity @s {sl} with {it} {cnt}",
                ],
                [("ok", f"execute if items entity @s {sl} {it}[count={cnt}] run seed")],
                cleanup_cmds=["clear @s", f"item replace entity @s {sl} with minecraft:air"],
                floor=False)
