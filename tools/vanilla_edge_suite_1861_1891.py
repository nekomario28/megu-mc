"""Waves 1861-1891: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1861_1891(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1861-1891 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 194000 + 20 * (idx % 25)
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

    mob_nbt = [
        ("minecraft:sheep", "{Color:14b,Sheared:1b}", "Color", 14),
        ("minecraft:sheep", "{Color:11b,Sheared:0b}", "Color", 11),
        ("minecraft:sheep", "{Color:5b,Sheared:1b}", "Sheared", 1),
        ("minecraft:axolotl", "{Variant:4}", "Variant", 4),
        ("minecraft:axolotl", "{Variant:2}", "Variant", 2),
        ("minecraft:rabbit", "{RabbitType:99}", "RabbitType", 99),
        ("minecraft:rabbit", "{RabbitType:3}", "RabbitType", 3),
        ("minecraft:slime", "{Size:3}", "Size", 3),
        ("minecraft:slime", "{Size:0}", "Size", 0),
        ("minecraft:magma_cube", "{Size:2}", "Size", 2),
        ("minecraft:creeper", "{powered:1b,Fuse:45s,ExplosionRadius:5b}", "Fuse", 45),
        ("minecraft:creeper", "{powered:1b,ExplosionRadius:6b}", "ExplosionRadius", 6),
        ("minecraft:creeper", "{powered:1b}", "powered", 1),
        ("minecraft:horse", "{Tame:1b,Temper:50}", "Temper", 50),
        ("minecraft:horse", "{Tame:1b}", "Tame", 1),
        ("minecraft:llama", "{Variant:3,Strength:5}", "Strength", 5),
        ("minecraft:llama", "{Variant:2}", "Variant", 2),
        ("minecraft:parrot", "{Variant:3}", "Variant", 3),
        ("minecraft:parrot", "{Variant:4}", "Variant", 4),
        ("minecraft:iron_golem", "{PlayerCreated:1b}", "PlayerCreated", 1),
        ("minecraft:snow_golem", "{Pumpkin:0b}", "Pumpkin", 0),
        ("minecraft:snow_golem", "{Pumpkin:1b}", "Pumpkin", 1),
        ("minecraft:armor_stand", "{Small:1b,ShowArms:1b,NoBasePlate:1b,Marker:1b}", "Small", 1),
        ("minecraft:armor_stand", "{ShowArms:1b}", "ShowArms", 1),
        ("minecraft:armor_stand", "{NoBasePlate:1b}", "NoBasePlate", 1),
        ("minecraft:armor_stand", "{Marker:1b}", "Marker", 1),
        ("minecraft:villager", "{VillagerData:{level:3}}", "VillagerData.level", 3),
        ("minecraft:villager", "{Xp:120}", "Xp", 120),
        ("minecraft:bee", "{HasNectar:1b,HasStung:0b}", "HasNectar", 1),
        ("minecraft:bogged", "{sheared:1b}", "sheared", 1),
    ]
    for mi, (mob, nbt, path, want) in enumerate(mob_nbt):
        short = mob.split(":")[1][:10]
        add(f"w1861_mb_sum_{mi:02d}_{short}",
            [
                "scoreboard objectives remove mb_o",
                "scoreboard objectives add mb_o dummy",
                f"summon {mob} {{x}} 80 {{z}} {nbt[:-1]},Tags:[\"mt\"],NoAI:1b}}",
                f"execute store result score r1 mb_o run data get entity @e[tag=mt,limit=1] {path}",
            ],
            [("ok", f"execute if score r1 mb_o matches {want} run seed")],
            cleanup_cmds=["scoreboard objectives remove mb_o"])
        add(f"w1861_mb_mrg_{mi:02d}_{short}",
            [
                "scoreboard objectives remove mb_o",
                "scoreboard objectives add mb_o dummy",
                f"summon {mob} {{x}} 80 {{z}} {{Tags:[\"mt\"],NoAI:1b}}",
                f"data merge entity @e[tag=mt,limit=1] {nbt}",
                f"execute store result score r1 mb_o run data get entity @e[tag=mt,limit=1] {path}",
            ],
            [("ok", f"execute if score r1 mb_o matches {want} run seed")],
            cleanup_cmds=["scoreboard objectives remove mb_o"])
        add(f"w1861_mb_ifd_{mi:02d}_{short}",
            [
                f"summon {mob} {{x}} 80 {{z}} {nbt[:-1]},Tags:[\"mt\"],NoAI:1b}}",
            ],
            [("ok", f"execute if data entity @e[tag=mt,limit=1] {path} run seed")])
        add(f"w1861_mb_sel_{mi:02d}_{short}",
            [
                f"summon {mob} {{x}} 80 {{z}} {nbt[:-1]},Tags:[\"mt\"],NoAI:1b}}",
            ],
            [("ok", f"execute if entity @e[tag=mt,nbt={nbt}] run seed")])

    uni_flags = [
        ("PersistenceRequired", "1b", 1), ("NoAI", "1b", 1), ("Silent", "1b", 1),
        ("NoGravity", "1b", 1), ("Glowing", "1b", 1), ("Invulnerable", "1b", 1),
        ("LeftHanded", "1b", 1), ("CanPickUpLoot", "1b", 1),
        ("Age", "-24000", -24000), ("Age", "0", 0),
    ]
    uni_mobs = ["minecraft:pig", "minecraft:cow", "minecraft:sheep", "minecraft:villager"]
    ui = 0
    for fld, val, want in uni_flags:
        for mob in uni_mobs:
            short = mob.split(":")[1][:6]
            add(f"w1861_uf_s_{ui:02d}_{short}",
                [
                    "scoreboard objectives remove mb_o",
                    "scoreboard objectives add mb_o dummy",
                    f"summon {mob} {{x}} 80 {{z}} {{{fld}:{val},Tags:[\"um\"],NoAI:1b}}",
                    f"execute store result score r1 mb_o run data get entity @e[tag=um,limit=1] {fld}",
                ],
                [("ok", f"execute if score r1 mb_o matches {want}..{want + 5} run seed" if fld == "Age" else f"execute if score r1 mb_o matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove mb_o"])
            add(f"w1861_uf_m_{ui:02d}_{short}",
                [
                    "scoreboard objectives remove mb_o",
                    "scoreboard objectives add mb_o dummy",
                    f"summon {mob} {{x}} 80 {{z}} {{Tags:[\"um\"],NoAI:1b}}",
                    f"data merge entity @e[tag=um,limit=1] {{{fld}:{val}}}",
                    f"execute store result score r1 mb_o run data get entity @e[tag=um,limit=1] {fld}",
                ],
                [("ok", f"execute if score r1 mb_o matches {want}..{want + 5} run seed" if fld == "Age" else f"execute if score r1 mb_o matches {want} run seed")],
                cleanup_cmds=["scoreboard objectives remove mb_o"])
            ui += 1

    str_mobs = [
        ("minecraft:fox", '{Type:"snow"}', '{Type:"snow"}'),
        ("minecraft:fox", '{Type:"red"}', '{Type:"red"}'),
        ("minecraft:mooshroom", '{Type:"brown"}', '{Type:"brown"}'),
        ("minecraft:mooshroom", '{Type:"red"}', '{Type:"red"}'),
        ("minecraft:wolf", '{variant:"minecraft:snowy"}', '{variant:"minecraft:snowy"}'),
        ("minecraft:wolf", '{variant:"minecraft:ashen"}', '{variant:"minecraft:ashen"}'),
        ("minecraft:cat", '{variant:"minecraft:black"}', '{variant:"minecraft:black"}'),
        ("minecraft:frog", '{variant:"minecraft:cold"}', '{variant:"minecraft:cold"}'),
        ("minecraft:panda", '{MainGene:"playful",HiddenGene:"lazy"}', '{MainGene:"playful"}'),
        ("minecraft:villager", '{VillagerData:{profession:"minecraft:librarian"}}', '{VillagerData:{profession:"minecraft:librarian"}}'),
    ]
    for si, (mob, nbt, chk) in enumerate(str_mobs):
        short = mob.split(":")[1][:8]
        for rep in range(5):
            add(f"w1861_sm_{si:02d}_{short}_{rep}",
                [
                    f"summon {mob} {{x}} 80 {{z}} {nbt[:-1]},Tags:[\"sm\"],NoAI:1b}}",
                ],
                [("ok", f"execute if data entity @e[tag=sm,limit=1] {chk} run seed")])

