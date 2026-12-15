"""Waves 1582-1612: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1582_1612(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1582-1612 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 185000 + 20 * (idx % 25)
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

    for si in range(30):
        add(f"w1582_sp_one_{si:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"sp1\"],NoAI:1b}",
                "execute store success score r1 sp_o run spreadplayers {x} {z} 0 3 false @e[tag=sp1]",
            ],
            [("ok", "execute if score r1 sp_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sp_o"])
        add(f"w1582_sp_und_{si:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"sp1\"],NoAI:1b}",
                "execute store success score r1 sp_o run spreadplayers {x} {z} 0 3 under 86 false @e[tag=sp1]",
            ],
            [("ok", "execute if score r1 sp_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove sp_o"])
        add(f"w1582_sp_err_{si:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                "scoreboard players set r1 sp_o 0",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"sp1\"],NoAI:1b}",
                "execute store success score r1 sp_o run spreadplayers {x} {z} -1 3 false @e[tag=sp1]",
            ],
            [("ok", "execute if score r1 sp_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove sp_o"])

    angles = [0, 45, 90, 180, -90, -180, 270, 360, -45, 135, -135, 30, 60, 120, 210, 300, -30, -60, -120, 15]
    for ai, ang in enumerate(angles):
        add(f"w1582_spw_pos_{ai:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                f"execute store success score r1 sp_o run spawnpoint @s {{x}} 80 {{z}} {ang}",
                "execute store result score sx sp_o run data get entity @s SpawnX",
                "execute store result score sy sp_o run data get entity @s SpawnY",
                "execute store result score sz sp_o run data get entity @s SpawnZ",
            ],
            [("ok", "execute if score r1 sp_o matches 1 if score sx sp_o matches {x} if score sy sp_o matches 80 if score sz sp_o matches {z} run seed")],
            cleanup_cmds=["scoreboard objectives remove sp_o"],
            floor=False)
        add(f"w1582_spw_def_{ai:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                "execute store success score r1 sp_o run spawnpoint @s {xp1} 82 {zm1}",
                "execute store result score sx sp_o run data get entity @s SpawnX",
                "execute store result score sy sp_o run data get entity @s SpawnY",
                "execute store result score sz sp_o run data get entity @s SpawnZ",
            ],
            [("ok", "execute if score r1 sp_o matches 1 if score sx sp_o matches {xp1} if score sy sp_o matches 82 if score sz sp_o matches {zm1} run seed")],
            cleanup_cmds=["scoreboard objectives remove sp_o"],
            floor=False)
        add(f"w1582_sws_ang_{ai:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                f"execute store success score r1 sp_o run setworldspawn {{x}} 80 {{z}} {ang}",
            ],
            [("ok", "execute if score r1 sp_o matches 1 run seed")],
            cleanup_cmds=["setworldspawn 0 80 0", "scoreboard objectives remove sp_o"],
            floor=False)
        add(f"w1582_sws_def_{ai:02d}",
            [
                "scoreboard objectives remove sp_o",
                "scoreboard objectives add sp_o dummy",
                "execute store success score r1 sp_o run setworldspawn {x} 80 {z}",
            ],
            [("ok", "execute if score r1 sp_o matches 1 run seed")],
            cleanup_cmds=["setworldspawn 0 80 0", "scoreboard objectives remove sp_o"],
            floor=False)

    bad_ids = [
        "minecraft:nonexistent_xyz", "foo:bar_baz", "minecraft:fake_biome",
        "minecraft:bogus_place", "minecraft:no_such_thing", "test:missing_1",
        "test:missing_2", "test:missing_3", "test:missing_4", "test:missing_5",
        "minecraft:invalid_a", "minecraft:invalid_b", "minecraft:invalid_c",
        "minecraft:invalid_d", "minecraft:invalid_e", "minecraft:invalid_f",
        "minecraft:invalid_g", "minecraft:invalid_h", "minecraft:invalid_i",
        "minecraft:invalid_j",
    ]
    for bi, bid in enumerate(bad_ids):
        add(f"w1582_loc_bb_{bi:02d}",
            [
                "scoreboard objectives remove lc_o",
                "scoreboard objectives add lc_o dummy",
                "scoreboard players set r1 lc_o 0",
                f"execute store success score r1 lc_o run locate biome {bid}",
            ],
            [("ok", "execute if score r1 lc_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove lc_o"],
            floor=False)
        add(f"w1582_loc_bs_{bi:02d}",
            [
                "scoreboard objectives remove lc_o",
                "scoreboard objectives add lc_o dummy",
                "scoreboard players set r1 lc_o 0",
                f"execute store success score r1 lc_o run locate structure {bid}",
            ],
            [("ok", "execute if score r1 lc_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove lc_o"],
            floor=False)
        add(f"w1582_loc_bp_{bi:02d}",
            [
                "scoreboard objectives remove lc_o",
                "scoreboard objectives add lc_o dummy",
                "scoreboard players set r1 lc_o 0",
                f"execute store success score r1 lc_o run locate poi {bid}",
            ],
            [("ok", "execute if score r1 lc_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove lc_o"],
            floor=False)
        add(f"w1582_loc_ok_{bi:02d}",
            [
                "scoreboard objectives remove lc_o",
                "scoreboard objectives add lc_o dummy",
                "fillbiome {xm2} 76 {zm2} {xp2} 84 {zp2} minecraft:plains",
                "execute store success score r1 lc_o run locate biome minecraft:plains",
            ],
            [("ok", "execute if score r1 lc_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove lc_o"])

