"""Vanilla 1.21.1 deep edge-case suite: Waves 1927-1957 (/data modify deep list, string slice, and compound merge)."""
from __future__ import annotations
import time


def register_waves_1927_1957(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 196000 + (idx % 20) * 32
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

    # 1) string slicing (positive & negative indices) - 50 scenarios
    str_cases = [
        ("abcdef", "0 3", "abc", 3), ("abcdef", "2 5", "cde", 3),
        ("abcdef", "1 -1", "bcde", 4), ("abcdef", "-3", "def", 3),
        ("abcdef", "0 -2", "abcd", 4), ("hello_world", "0 5", "hello", 5),
        ("hello_world", "6 11", "world", 5), ("hello_world", "-5", "world", 5),
        ("minecraft", "0 4", "mine", 4), ("minecraft", "4 9", "craft", 5),
        ("0123456789", "2 7", "23456", 5), ("0123456789", "-4 -1", "678", 3),
        ("0123456789", "3", "3456789", 7), ("0123456789", "-1", "9", 1),
        ("rust_megu", "0 4", "rust", 4), ("rust_megu", "5", "megu", 4),
        ("xyz", "0 1", "x", 1), ("xyz", "1 2", "y", 1),
        ("xyz", "2 3", "z", 1), ("xyz", "-2 -1", "y", 1),
        ("ab_cd_ef", "3 5", "cd", 2), ("ab_cd_ef", "-2", "ef", 2),
        ("12345", "1 4", "234", 3), ("12345", "-3 -1", "34", 2),
        ("testing", "0 7", "testing", 7),
    ]
    for si, (src, sl, want, wlen) in enumerate(str_cases):
        add(f"w1927_str_val_{si:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f'data merge storage t:dm {{s:"{src}",o:""}}',
                f"data modify storage t:dm o set string storage t:dm s {sl}",
                "execute store result score r1 dm_o run data get storage t:dm o",
            ],
            [("ok", f'execute if score r1 dm_o matches {wlen} if data storage t:dm {{o:"{want}"}} run seed')],
            cleanup_cmds=["data remove storage t:dm s", "data remove storage t:dm o", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1927_str_id_{si:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f'data merge storage t:dm {{s:"{src}",o:"{want}"}}',
                f"execute store success score r1 dm_o run data modify storage t:dm o set string storage t:dm s {sl}",
            ],
            [("ok", "execute if score r1 dm_o matches 0 run seed")],
            cleanup_cmds=["data remove storage t:dm s", "data remove storage t:dm o", "scoreboard objectives remove dm_o"],
            floor=False)

    # 2) list append/prepend/insert/remove/negative index - 100 scenarios
    for li in range(25):
        v1, v2, v3 = li + 1, li + 10, li + 20
        add(f"w1927_lst_app_{li:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"data merge storage t:dm {{a:[{v1}]}}",
                f"data modify storage t:dm a append value {v2}",
                f"data modify storage t:dm a prepend value {v3}",
                "execute store result score r1 dm_o run data get storage t:dm a[0]",
                "execute store result score r2 dm_o run data get storage t:dm a[-1]",
                "execute store result score r3 dm_o run data get storage t:dm a",
            ],
            [("ok", f"execute if score r1 dm_o matches {v3} if score r2 dm_o matches {v2} if score r3 dm_o matches 3 run seed")],
            cleanup_cmds=["data remove storage t:dm a", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1927_lst_ins_{li:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"data merge storage t:dm {{a:[{v1},{v2}]}}",
                f"data modify storage t:dm a insert 1 value {v3}",
                "execute store result score r1 dm_o run data get storage t:dm a[1]",
                "execute store result score r2 dm_o run data get storage t:dm a",
            ],
            [("ok", f"execute if score r1 dm_o matches {v3} if score r2 dm_o matches 3 run seed")],
            cleanup_cmds=["data remove storage t:dm a", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1927_lst_neg_{li:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"data merge storage t:dm {{a:[{v1},{v2},{v3}]}}",
                "data remove storage t:dm a[-1]",
                "execute store result score r1 dm_o run data get storage t:dm a[-1]",
                "execute store result score r2 dm_o run data get storage t:dm a",
            ],
            [("ok", f"execute if score r1 dm_o matches {v2} if score r2 dm_o matches 2 run seed")],
            cleanup_cmds=["data remove storage t:dm a", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1927_lst_flt_{li:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"data merge storage t:dm {{a:[{{k:1,v:{v1}}},{{k:2,v:{v2}}},{{k:1,v:{v3}}}]}}",
                "data remove storage t:dm a[{k:1}]",
                "execute store result score r1 dm_o run data get storage t:dm a[0].v",
                "execute store result score r2 dm_o run data get storage t:dm a",
            ],
            [("ok", f"execute if score r1 dm_o matches {v2} if score r2 dm_o matches 1 run seed")],
            cleanup_cmds=["data remove storage t:dm a", "scoreboard objectives remove dm_o"],
            floor=False)

    # 3) compound deep merge, scale get, from storage/block/entity - 100 scenarios
    for ci in range(25):
        a, b = ci + 2, ci + 5
        add(f"w1927_mrg_deep_{ci:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"data merge storage t:dm {{p:{{x:{a},y:1}}}}",
                f"data modify storage t:dm p merge value {{y:{b},z:9}}",
                "execute store result score r1 dm_o run data get storage t:dm p.x",
                "execute store result score r2 dm_o run data get storage t:dm p.y",
                "execute store result score r3 dm_o run data get storage t:dm p.z",
            ],
            [("ok", f"execute if score r1 dm_o matches {a} if score r2 dm_o matches {b} if score r3 dm_o matches 9 run seed")],
            cleanup_cmds=["data remove storage t:dm p", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1927_scl_get_{ci:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"data merge storage t:dm {{v:{a}.5d}}",
                "execute store result score r1 dm_o run data get storage t:dm v 10",
                "execute store result score r2 dm_o run data get storage t:dm v 2",
            ],
            [("ok", f"execute if score r1 dm_o matches {a*10+5} if score r2 dm_o matches {a*2+1} run seed")],
            cleanup_cmds=["data remove storage t:dm v", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1927_blk_sto_{ci:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "setblock {x} 79 {z} minecraft:chest{Lock:\"K1\"}",
                "data modify storage t:dm lk set from block {x} 79 {z} Lock",
                "setblock {xp1} 79 {z} minecraft:barrel",
                "data modify block {xp1} 79 {z} Lock set from storage t:dm lk",
            ],
            [("ok", 'execute if data block {xp1} 79 {z} {Lock:"K1"} run seed')],
            cleanup_cmds=["data remove storage t:dm lk", "scoreboard objectives remove dm_o"])
        add(f"w1927_ent_sto_{ci:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                f"summon minecraft:pig {{x}} 80 {{z}} {{Tags:[\"d1\"],NoAI:1b,Age:-{a*100}}}",
                "data modify storage t:dm ag set from entity @e[tag=d1,limit=1] Age",
                "execute store result score r1 dm_o run data get storage t:dm ag",
            ],
            [("ok", f"execute if score r1 dm_o matches {-a*100}..{-a*100+20} run seed")],
            cleanup_cmds=["data remove storage t:dm ag", "scoreboard objectives remove dm_o"])
