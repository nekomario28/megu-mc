"""Vanilla 1.21.1 deep edge-case suite: Waves 2582-2612 (/data storage lists, string slicing, scale factors, cross-domain copy, and store types)."""
from __future__ import annotations
import time


def register_waves_2582_2612(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 217000 + (idx % 20) * 32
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
    # 0..59: /data modify storage list append/prepend/insert/remove + negative index + OOB error
    for _k in range(60):
        _v0 = 10 + _k
        _v1 = 20 + _k
        _v2 = 30 + _k
        _v3 = 40 + _k
        _add(
            f"w2582_dl_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2582",
                "scoreboard objectives add w2582 dummy",
                "data remove storage megu:s2582 arr",
                f"data modify storage megu:s2582 arr set value [{_v0},{_v1}]",
                f"data modify storage megu:s2582 arr append value {_v2}",
                f"data modify storage megu:s2582 arr prepend value {_v3}",
                "execute store result score len1 w2582 run data get storage megu:s2582 arr",
                "execute store result score first w2582 run data get storage megu:s2582 arr[0]",
                "execute store result score last w2582 run data get storage megu:s2582 arr[-1]",
                "execute store success score oob w2582 run data modify storage megu:s2582 arr insert 99 value 1",
                "data remove storage megu:s2582 arr[-1]",
                "execute store result score len2 w2582 run data get storage megu:s2582 arr",
            ],
            [
                ("len1", "execute if score len1 w2582 matches 4 run seed"),
                ("first", f"execute if score first w2582 matches {_v3} run seed"),
                ("last", f"execute if score last w2582 matches {_v2} run seed"),
                ("oob0", "execute if score oob w2582 matches 0 run seed"),
                ("len2", "execute if score len2 w2582 matches 3 run seed"),
            ],
            ["data remove storage megu:s2582 arr", "scoreboard objectives remove w2582"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 60..119: /data modify storage string slicing (positive, negative, omitted end, single char)
    _slices = [
        ("abcdefghij", 0, 5, "abcde"),
        ("abcdefghij", 2, 7, "cdefg"),
        ("abcdefghij", -4, None, "ghij"),
        ("abcdefghij", 0, -2, "abcdefgh"),
        ("abcdefghij", -6, -1, "efghi"),
        ("0123456789", 3, 4, "3"),
        ("hello_world", 6, None, "world"),
        ("hello_world", 0, 5, "hello"),
        ("minecraft", 4, 9, "craft"),
        ("minecraft", -5, None, "craft"),
        ("testing123", 0, -3, "testing"),
        ("testing123", -3, None, "123"),
    ]
    for _k in range(60):
        _src, _s, _e, _exp = _slices[_k % len(_slices)]
        _tail = f"{_s} {_e}" if _e is not None else f"{_s}"
        _add(
            f"w2582_ds_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2582",
                "scoreboard objectives add w2582 dummy",
                "data remove storage megu:s2582 src",
                "data remove storage megu:s2582 out",
                f'data modify storage megu:s2582 src set value "{_src}"',
                f"data modify storage megu:s2582 out set string storage megu:s2582 src {_tail}",
                f'execute if data storage megu:s2582 {{out:"{_exp}"}} run scoreboard players set ok w2582 1',
                "execute store result score slen w2582 run data get storage megu:s2582 out",
            ],
            [
                ("eq", "execute if score ok w2582 matches 1 run seed"),
                ("len", f"execute if score slen w2582 matches {len(_exp)} run seed"),
            ],
            ["data remove storage megu:s2582 src", "data remove storage megu:s2582 out", "scoreboard objectives remove w2582"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 120..169: /data get with scale factors (0.1, 0.5, 2, 10, -1, -10) across numeric types
    _scales = [
        ("100", "0.1", 10),
        ("25", "2", 50),
        ("12.5d", "10", 125),
        ("3.25f", "100", 325),
        ("40s", "0.5", 20),
        ("10b", "-1", -10),
        ("7.5d", "-2", -15),
        ("1000L", "0.01", 10),
        ("-20", "-3", 60),
        ("15.0f", "4", 60),
    ]
    for _k in range(50):
        _lit, _sc, _exp = _scales[_k % len(_scales)]
        _add(
            f"w2582_dc_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2582",
                "scoreboard objectives add w2582 dummy",
                f"data modify storage megu:s2582 v set value {_lit}",
                f"execute store result score r1 w2582 run data get storage megu:s2582 v {_sc}",
            ],
            [("ok", f"execute if score r1 w2582 matches {_exp} run seed")],
            ["data remove storage megu:s2582 v", "scoreboard objectives remove w2582"],
            floor=False, settle=0.05,
        )
        _i += 1

    # 170..209: Cross-domain copy: block -> storage -> block (chest Items)
    for _k in range(40):
        _cnt = 1 + (_k % 16)
        _add(
            f"w2582_dx_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2582",
                "scoreboard objectives add w2582 dummy",
                "data remove storage megu:s2582 tmp",
                "setblock {x} 80 {z} minecraft:chest",
                "setblock {xp2} 80 {z} minecraft:chest",
                f"item replace block {{x}} 80 {{z}} container.0 with minecraft:emerald {_cnt}",
                "data modify storage megu:s2582 tmp set from block {x} 80 {z} Items",
                "data modify block {xp2} 80 {z} Items set from storage megu:s2582 tmp",
                "execute store result score c1 w2582 run data get block {xp2} 80 {z} Items[0].count",
            ],
            [("ok", f"execute if score c1 w2582 matches {_cnt} run seed")],
            ["data remove storage megu:s2582 tmp", "scoreboard objectives remove w2582"],
        )
        _i += 1

    # 210..249: /execute store result storage <ns> <path> <type> <scale> across 6 numeric types
    _stypes = ["byte", "short", "int", "long", "float", "double"]
    for _k in range(40):
        _st = _stypes[_k % len(_stypes)]
        _val = 5 + (_k % 20) * 3
        _add(
            f"w2582_dt_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2582",
                "scoreboard objectives add w2582 dummy",
                "data remove storage megu:s2582 n",
                f"scoreboard players set p w2582 {_val}",
                f"execute store result storage megu:s2582 n {_st} 1 run scoreboard players get p w2582",
                "execute store result score r1 w2582 run data get storage megu:s2582 n 1",
            ],
            [("ok", f"execute if score r1 w2582 matches {_val} run seed")],
            ["data remove storage megu:s2582 n", "scoreboard objectives remove w2582"],
            floor=False, settle=0.05,
        )
        _i += 1
