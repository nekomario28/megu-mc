"""Waves 1551-1581: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1551_1581(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1551-1581 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 184000 + 20 * (idx % 25)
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
                    "xp1": _x + 1, "xp2": _x + 2, "xp3": _x + 3, "xp16": _x + 16,
                    "xm1": _x - 1, "xm2": _x - 2, "xm3": _x - 3,
                    "zp1": _z + 1, "zp2": _z + 2, "zp3": _z + 3, "zp16": _z + 16,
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

    ranges = [
        ("0..2", 0, 2), ("1..3", 1, 3), ("40..45", 40, 45), ("-10..-5", -10, -5),
        ("0..1", 0, 1), ("1..6", 1, 6), ("1..20", 1, 20), ("1..100", 1, 100),
        ("-10..10", -10, 10), ("-100..-50", -100, -50), ("1000..2000", 1000, 2000),
        ("0..1000", 0, 1000), ("-500..500", -500, 500), ("5..10", 5, 10), ("990..999", 990, 999),
    ]
    for ri, (rng, lo, hi) in enumerate(ranges):
        add(f"w1551_rnd_val_{ri:02d}",
            [
                "scoreboard objectives remove rn_o",
                "scoreboard objectives add rn_o dummy",
                f"execute store result score r1 rn_o run random value {rng}",
            ],
            [("ok", f"execute if score r1 rn_o matches {lo}..{hi} run seed")],
            cleanup_cmds=["scoreboard objectives remove rn_o"],
            floor=False)
        add(f"w1551_rnd_rol_{ri:02d}",
            [
                "scoreboard objectives remove rn_o",
                "scoreboard objectives add rn_o dummy",
                f"execute store result score r1 rn_o run random roll {rng}",
            ],
            [("ok", f"execute if score r1 rn_o matches {lo}..{hi} run seed")],
            cleanup_cmds=["scoreboard objectives remove rn_o"],
            floor=False)
        add(f"w1551_rnd_det_{ri:02d}",
            [
                "scoreboard objectives remove rn_o",
                "scoreboard objectives add rn_o dummy",
                f"random reset test:s{ri} 12345 false false",
                f"execute store result score r1 rn_o run random value {rng} test:s{ri}",
                f"random reset test:s{ri} 12345 false false",
                f"execute store result score r2 rn_o run random value {rng} test:s{ri}",
            ],
            [("ok", f"execute if score r1 rn_o = r2 rn_o if score r1 rn_o matches {lo}..{hi} run seed")],
            cleanup_cmds=["scoreboard objectives remove rn_o"],
            floor=False)
        add(f"w1551_rnd_eq_{ri:02d}",
            [
                "scoreboard objectives remove rn_o",
                "scoreboard objectives add rn_o dummy",
                f"random reset test:a{ri} 777 false false",
                f"random reset test:b{ri} 777 false false",
                f"execute store result score r1 rn_o run random value {rng} test:a{ri}",
                f"execute store result score r2 rn_o run random value {rng} test:b{ri}",
            ],
            [("ok", "execute if score r1 rn_o = r2 rn_o run seed")],
            cleanup_cmds=["scoreboard objectives remove rn_o"],
            floor=False)
        add(f"w1551_rnd_rst_{ri:02d}",
            [
                "scoreboard objectives remove rn_o",
                "scoreboard objectives add rn_o dummy",
                f"random value {rng} test:q{ri}",
                "execute store success score r1 rn_o run random reset *",
            ],
            [("ok", "execute if score r1 rn_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove rn_o"],
            floor=False)
        add(f"w1551_rnd_err_{ri:02d}",
            [
                "scoreboard objectives remove rn_o",
                "scoreboard objectives add rn_o dummy",
                "scoreboard players set r1 rn_o 0",
                f"execute store success score r1 rn_o run random value {hi + 5}..{lo - 1}",
            ],
            [("ok", "execute if score r1 rn_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove rn_o"],
            floor=False)

    for fi in range(20):
        add(f"w1551_fl_cyc_{fi:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "forceload remove all",
                "execute store result score r1 fl_o run forceload add {x} {z}",
                "execute store success score r2 fl_o run forceload add {x} {z}",
                "execute store success score r3 fl_o run forceload query {x} {z}",
                "execute store result score r4 fl_o run forceload remove {x} {z}",
                "execute store success score r5 fl_o run forceload remove {x} {z}",
            ],
            [("ok", "execute if score r1 fl_o matches 1 if score r2 fl_o matches 0 if score r3 fl_o matches 1 if score r4 fl_o matches 1 if score r5 fl_o matches 0 run seed")],
            cleanup_cmds=["forceload remove all", "scoreboard objectives remove fl_o"],
            floor=False)
        add(f"w1551_fl_cnt_{fi:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "forceload remove all",
                "forceload add {x} {z}",
                "forceload add {x} {z} {xp16} {zp16}",
                "execute store result score r1 fl_o run forceload query",
                "forceload remove all",
                "execute store result score r2 fl_o run forceload query",
            ],
            [("ok", "execute if score r1 fl_o matches 4 if score r2 fl_o matches 0 run seed")],
            cleanup_cmds=["forceload remove all", "scoreboard objectives remove fl_o"],
            floor=False)
        add(f"w1551_fl_qun_{fi:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "forceload remove all",
                "execute store success score r1 fl_o run forceload query {x} {z}",
            ],
            [("ok", "execute if score r1 fl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"],
            floor=False)
        add(f"w1551_fl_rem_{fi:02d}",
            [
                "scoreboard objectives remove fl_o",
                "scoreboard objectives add fl_o dummy",
                "forceload remove all",
                "forceload add {x} {z}",
                "execute store success score r1 fl_o run forceload remove all",
                "execute store success score r2 fl_o run forceload query {x} {z}",
            ],
            [("ok", "execute if score r1 fl_o matches 1 if score r2 fl_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove fl_o"],
            floor=False)

    biomes = [
        "minecraft:plains", "minecraft:desert", "minecraft:forest",
        "minecraft:taiga", "minecraft:snowy_taiga", "minecraft:swamp",
        "minecraft:savanna", "minecraft:badlands", "minecraft:jungle",
        "minecraft:birch_forest", "minecraft:dark_forest", "minecraft:cherry_grove",
        "minecraft:mushroom_fields", "minecraft:deep_dark", "minecraft:lush_caves",
        "minecraft:dripstone_caves", "minecraft:meadow", "minecraft:grove",
        "minecraft:snowy_plains", "minecraft:sunflower_plains",
    ]
    for bi, bm in enumerate(biomes):
        short = bm.split(":")[1][:12]
        add(f"w1551_fb_set_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                f"execute store success score r1 fb_o run fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} {bm}",
            ],
            [("ok", f"execute if score r1 fb_o matches 1 if biome {{x}} 80 {{z}} {bm} run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        add(f"w1551_fb_rep_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                f"fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} {bm}",
                f"execute store success score r1 fb_o run fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} minecraft:ocean replace {bm}",
            ],
            [("ok", "execute if score r1 fb_o matches 1 if biome {x} 80 {z} minecraft:ocean run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        other = "minecraft:nether_wastes" if bm != "minecraft:nether_wastes" else "minecraft:the_end"
        add(f"w1551_fb_mis_{bi:02d}_{short}",
            [
                "scoreboard objectives remove fb_o",
                "scoreboard objectives add fb_o dummy",
                f"fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} {bm}",
                f"execute store result score r1 fb_o run fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} minecraft:ocean replace {other}",
            ],
            [("ok", f"execute if score r1 fb_o matches 0 if biome {{x}} 80 {{z}} {bm} run seed")],
            cleanup_cmds=["scoreboard objectives remove fb_o"])
        add(f"w1551_fb_unl_{bi:02d}_{short}",
            [
                f"fillbiome {{xm2}} 76 {{zm2}} {{xp2}} 84 {{zp2}} {bm}",
            ],
            [("ok", f"execute unless biome {{x}} 80 {{z}} {other} run seed")])

