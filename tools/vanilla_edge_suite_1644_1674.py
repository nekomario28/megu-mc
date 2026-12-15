"""Waves 1644-1674: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1644_1674(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1644-1674 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 187000 + 20 * (idx % 25)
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

    str_cases = [
        ("abcdef", "0 3", "abc"),
        ("abcdef", "2 5", "cde"),
        ("abcdef", "0 6", "abcdef"),
        ("abcdef", "3", "def"),
        ("abcdef", "0", "abcdef"),
        ("abcdef", "-3", "def"),
        ("abcdef", "-4 -1", "cde"),
        ("abcdef", "1 -1", "bcde"),
        ("abcdef", "0 -2", "abcd"),
        ("abcdef", "-6 2", "ab"),
        ("hello_world", "0 5", "hello"),
        ("hello_world", "6 11", "world"),
        ("hello_world", "-5", "world"),
        ("hello_world", "5 6", "_"),
        ("hello_world", "2 -2", "llo_wor"),
        ("0123456789", "0 1", "0"),
        ("0123456789", "9 10", "9"),
        ("0123456789", "-1", "9"),
        ("0123456789", "3 7", "3456"),
        ("0123456789", "-7 -3", "3456"),
        ("minecraft", "0 4", "mine"),
        ("minecraft", "4 9", "craft"),
        ("minecraft", "-5", "craft"),
        ("a", "0 1", "a"),
        ("a", "-1", "a"),
    ]
    for si, (src, slc, want) in enumerate(str_cases):
        add(f"w1644_str_set_{si:02d}",
            [
                "data remove storage t:s a",
                "data remove storage t:s b",
                f'data merge storage t:s {{a:"{src}"}}',
                f"data modify storage t:s b set string storage t:s a {slc}",
            ],
            [("ok", f'execute if data storage t:s {{b:"{want}"}} run seed')],
            cleanup_cmds=["data remove storage t:s a", "data remove storage t:s b"],
            floor=False)
        add(f"w1644_str_app_{si:02d}",
            [
                "data remove storage t:s a",
                "data remove storage t:s lst",
                f'data merge storage t:s {{a:"{src}",lst:["x"]}}',
                f"data modify storage t:s lst append string storage t:s a {slc}",
            ],
            [("ok", f'execute if data storage t:s {{lst:["x","{want}"]}} run seed')],
            cleanup_cmds=["data remove storage t:s a", "data remove storage t:s lst"],
            floor=False)
        add(f"w1644_str_pre_{si:02d}",
            [
                "data remove storage t:s a",
                "data remove storage t:s lst",
                f'data merge storage t:s {{a:"{src}",lst:["x"]}}',
                f"data modify storage t:s lst prepend string storage t:s a {slc}",
            ],
            [("ok", f'execute if data storage t:s {{lst:["{want}","x"]}} run seed')],
            cleanup_cmds=["data remove storage t:s a", "data remove storage t:s lst"],
            floor=False)
        add(f"w1644_str_len_{si:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "data remove storage t:s a",
                "data remove storage t:s b",
                f'data merge storage t:s {{a:"{src}"}}',
                f"data modify storage t:s b set string storage t:s a {slc}",
                "execute store result score r1 dm_o run data get storage t:s b",
            ],
            [("ok", f"execute if score r1 dm_o matches {len(want)} run seed")],
            cleanup_cmds=["data remove storage t:s a", "data remove storage t:s b", "scoreboard objectives remove dm_o"],
            floor=False)

    ins_cases = [
        (0, "[99,1,2,3]"), (1, "[1,99,2,3]"), (2, "[1,2,99,3]"), (3, "[1,2,3,99]"),
        (-1, "[1,2,3,99]"), (-2, "[1,2,99,3]"), (-3, "[1,99,2,3]"), (-4, "[99,1,2,3]"),
    ]
    for ii, (idx, want) in enumerate(ins_cases):
        for rep in range(3):
            add(f"w1644_ins_{ii:02d}_{rep}",
                [
                    "data remove storage t:s l",
                    "data merge storage t:s {l:[1,2,3]}",
                    f"data modify storage t:s l insert {idx} value 99",
                ],
                [("ok", f"execute if data storage t:s {{l:{want}}} run seed")],
                cleanup_cmds=["data remove storage t:s l"],
                floor=False)
    for oi, bad_idx in enumerate([4, 5, 10, -5, -6, -10, 99, -99]):
        add(f"w1644_ins_oob_{oi:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "data remove storage t:s l",
                "data merge storage t:s {l:[1,2,3]}",
                f"execute store success score r1 dm_o run data modify storage t:s l insert {bad_idx} value 99",
            ],
            [("ok", "execute if score r1 dm_o matches 0 run seed")],
            cleanup_cmds=["data remove storage t:s l", "scoreboard objectives remove dm_o"],
            floor=False)
    noop_vals = [
        ("1", "1"), ("-5", "-5"), ('"abc"', '"abc"'), ("[1,2]", "[1,2]"),
        ("{a:1,b:2}", "{a:1,b:2}"), ("1b", "1b"), ("3.5d", "3.5d"), ("0L", "0L"),
        ("10s", "10s"), ("2.5f", "2.5f"), ("[]", "[]"), ("{}", "{}"),
    ]
    for ni, (v1, v2) in enumerate(noop_vals):
        add(f"w1644_noop_set_{ni:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "data remove storage t:s x",
                f"data merge storage t:s {{x:{v1}}}",
                f"execute store success score r1 dm_o run data modify storage t:s x set value {v2}",
            ],
            [("ok", "execute if score r1 dm_o matches 0 run seed")],
            cleanup_cmds=["data remove storage t:s x", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1644_chng_set_{ni:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "data remove storage t:s x",
                f"data merge storage t:s {{x:{v1}}}",
                "execute store success score r1 dm_o run data modify storage t:s x set value 777",
            ],
            [("ok", "execute if score r1 dm_o matches 1 run seed")],
            cleanup_cmds=["data remove storage t:s x", "scoreboard objectives remove dm_o"],
            floor=False)
    for mi in range(24):
        add(f"w1644_mrg_deep_{mi:02d}",
            [
                "data remove storage t:s c",
                f"data merge storage t:s {{c:{{a:{mi},b:10}}}}",
                f"data modify storage t:s c merge value {{b:{mi + 5},d:99}}",
            ],
            [("ok", f"execute if data storage t:s {{c:{{a:{mi},b:{mi + 5},d:99}}}} run seed")],
            cleanup_cmds=["data remove storage t:s c"],
            floor=False)

    scale_cases = [
        ("10", "1", 10), ("10", "2", 20), ("10", "0.5", 5), ("10", "0.1", 1),
        ("10", "-1", -10), ("10", "-0.5", -5), ("10", "0", 0),
        ("3", "0.5", 1), ("-3", "0.5", -2), ("-1", "0.5", -1), ("1", "0.5", 0),
        ("7", "0.25", 1), ("-7", "0.25", -2), ("1.9d", "1", 1), ("-1.1d", "1", -2),
        ("-0.1d", "1", -1), ("0.9d", "1", 0), ("2.5d", "2", 5), ("-2.5d", "2", -5),
        ("3.75d", "100", 375), ("-3.75d", "100", -375), ("100", "0.01", 1),
        ("50", "0.01", 0), ("-50", "0.01", -1), ("123", "10", 1230),
        ("-123", "10", -1230), ("5", "1.5", 7), ("-5", "1.5", -8),
        ("9", "0.333333", 2), ("-9", "0.333333", -3), ("1000", "0.001", 1),
        ("999", "0.001", 0), ("-1", "0.001", -1), ("42", "0.5", 21), ("-42", "0.5", -21),
    ]
    for sci, (val, sc, want) in enumerate(scale_cases):
        add(f"w1644_scl_sto_{sci:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "data remove storage t:s n",
                f"data merge storage t:s {{n:{val}}}",
                f"execute store result score r1 dm_o run data get storage t:s n {sc}",
            ],
            [("ok", f"execute if score r1 dm_o matches {want} run seed")],
            cleanup_cmds=["data remove storage t:s n", "scoreboard objectives remove dm_o"],
            floor=False)
        add(f"w1644_scl_sto2_{sci:02d}",
            [
                "scoreboard objectives remove dm_o",
                "scoreboard objectives add dm_o dummy",
                "data remove storage t:s n",
                f"data merge storage t:s {{n:{val}}}",
                f"execute store result score r1 dm_o run data get storage t:s n {sc}",
                "execute store success score r2 dm_o run data get storage t:s n",
            ],
            [("ok", f"execute if score r1 dm_o matches {want} if score r2 dm_o matches 1 run seed")],
            cleanup_cmds=["data remove storage t:s n", "scoreboard objectives remove dm_o"],
            floor=False)

