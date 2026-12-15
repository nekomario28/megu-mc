"""Waves 1799-1829: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1799_1829(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1799-1829 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 192000 + 20 * (idx % 25)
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

    attr_cases = [
        (10, [("test:m1", 5, "add_value")], 1500),
        (10, [("test:m1", 5, "add_value"), ("test:m2", -3, "add_value")], 1200),
        (10, [("test:m1", 0.5, "add_multiplied_base")], 1500),
        (10, [("test:m1", 0.5, "add_multiplied_base"), ("test:m2", 0.5, "add_multiplied_base")], 2000),
        (10, [("test:m1", 0.5, "add_multiplied_total")], 1500),
        (10, [("test:m1", 0.5, "add_multiplied_total"), ("test:m2", 0.5, "add_multiplied_total")], 2250),
        (10, [("test:m1", 4, "add_value"), ("test:m2", 0.5, "add_multiplied_base")], 2100),
        (10, [("test:m1", 4, "add_value"), ("test:m2", 0.5, "add_multiplied_total")], 2100),
        (10, [("test:m1", 2, "add_value"), ("test:m2", 0.5, "add_multiplied_base"), ("test:m3", 0.5, "add_multiplied_total")], 2700),
        (8, [("test:m1", 2, "add_value"), ("test:m2", 0.25, "add_multiplied_base"), ("test:m3", 0.25, "add_multiplied_base"), ("test:m4", 0.2, "add_multiplied_total")], 1800),
        (20, [("test:m1", -5, "add_value"), ("test:m2", -0.2, "add_multiplied_base")], 1200),
        (20, [("test:m1", -0.5, "add_multiplied_total"), ("test:m2", -0.5, "add_multiplied_total")], 500),
        (10, [("test:m1", 10, "add_value"), ("test:m2", 0.5, "add_multiplied_total")], 3000),
        (4, [("test:m1", 6, "add_value"), ("test:m2", 1.0, "add_multiplied_base"), ("test:m3", 0.5, "add_multiplied_total")], 3000),
        (10, [("test:m1", 0, "add_value")], 1000),
    ]
    for ai, (base, mods, want100) in enumerate(attr_cases):
        cmds = [
            "scoreboard objectives remove at_o",
            "scoreboard objectives add at_o dummy",
            "summon minecraft:pig {x} 80 {z} {Tags:[\"am\"],NoAI:1b}",
            f"attribute @e[tag=am,limit=1] minecraft:generic.armor base set {base}",
        ]
        for mid, mv, mop in mods:
            cmds.append(f"attribute @e[tag=am,limit=1] minecraft:generic.armor modifier add {mid} {mv} {mop}")
        cmds.append("execute store result score r1 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor get 100")
        add(f"w1799_att_f_{ai:02d}", cmds,
            [("ok", f"execute if score r1 at_o matches {want100} run seed")],
            cleanup_cmds=["scoreboard objectives remove at_o"])
        m0_id, m0_v, m0_op = mods[0]
        add(f"w1799_att_dup_{ai:02d}",
            [
                "scoreboard objectives remove at_o",
                "scoreboard objectives add at_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"am\"],NoAI:1b}",
                f"execute store success score r1 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor modifier add {m0_id} {m0_v} {m0_op}",
                f"execute store success score r2 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor modifier add {m0_id} {m0_v} {m0_op}",
            ],
            [("ok", "execute if score r1 at_o matches 1 if score r2 at_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove at_o"])
        want_mv = int(round(m0_v * 100))
        add(f"w1799_att_rem_{ai:02d}",
            [
                "scoreboard objectives remove at_o",
                "scoreboard objectives add at_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"am\"],NoAI:1b}",
                f"attribute @e[tag=am,limit=1] minecraft:generic.armor modifier add {m0_id} {m0_v} {m0_op}",
                f"execute store result score r1 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor modifier value get {m0_id} 100",
                f"execute store success score r2 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor modifier remove {m0_id}",
                f"execute store success score r3 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor modifier remove {m0_id}",
            ],
            [("ok", f"execute if score r1 at_o matches {want_mv} if score r2 at_o matches 1 if score r3 at_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove at_o"])
        cmds_p = [
            "scoreboard objectives remove at_o",
            "scoreboard objectives add at_o dummy",
            f"attribute @s minecraft:generic.armor base set {base}",
        ]
        cl_p = ["attribute @s minecraft:generic.armor base set 0", "scoreboard objectives remove at_o"]
        for mid, mv, mop in mods:
            cmds_p.append(f"attribute @s minecraft:generic.armor modifier add {mid} {mv} {mop}")
            cl_p.insert(0, f"attribute @s minecraft:generic.armor modifier remove {mid}")
        cmds_p.append("execute store result score r1 at_o run attribute @s minecraft:generic.armor get 100")
        add(f"w1799_att_p_{ai:02d}", cmds_p,
            [("ok", f"execute if score r1 at_o matches {want100} run seed")],
            cleanup_cmds=cl_p)
        add(f"w1799_att_b_{ai:02d}",
            [
                "scoreboard objectives remove at_o",
                "scoreboard objectives add at_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"am\"],NoAI:1b}",
                f"attribute @e[tag=am,limit=1] minecraft:generic.armor base set {base}",
                "execute store result score r1 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor base get 10",
            ],
            [("ok", f"execute if score r1 at_o matches {base * 10} run seed")],
            cleanup_cmds=["scoreboard objectives remove at_o"])
        add(f"w1799_att_m_{ai:02d}",
            [
                "scoreboard objectives remove at_o",
                "scoreboard objectives add at_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"am\"],NoAI:1b}",
                "execute store success score r1 at_o run attribute @e[tag=am,limit=1] minecraft:generic.armor modifier value get test:nope",
            ],
            [("ok", "execute if score r1 at_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove at_o"])

    for ei in range(20):
        add(f"w1799_eff_stk_{ei:02d}",
            [
                "scoreboard objectives remove ef_o",
                "scoreboard objectives add ef_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"ep\"],NoAI:1b}",
                "execute store success score r1 ef_o run effect give @e[tag=ep,limit=1] minecraft:speed 100 3 true",
                "execute store success score r2 ef_o run effect give @e[tag=ep,limit=1] minecraft:speed 100 1 true",
                "execute store success score r3 ef_o run effect give @e[tag=ep,limit=1] minecraft:speed 50 3 true",
                "execute store success score r4 ef_o run effect give @e[tag=ep,limit=1] minecraft:speed 200 3 true",
            ],
            [("ok", "execute if score r1 ef_o matches 1 if score r2 ef_o matches 0 if score r3 ef_o matches 0 if score r4 ef_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove ef_o"])
        add(f"w1799_eff_inf_{ei:02d}",
            [
                "scoreboard objectives remove ef_o",
                "scoreboard objectives add ef_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"ep\"],NoAI:1b}",
                "effect give @e[tag=ep,limit=1] minecraft:strength infinite 2 true",
                "execute store result score r1 ef_o run data get entity @e[tag=ep,limit=1] active_effects[0].duration",
                "execute store result score r2 ef_o run data get entity @e[tag=ep,limit=1] active_effects[0].amplifier",
            ],
            [("ok", "execute if score r1 ef_o matches -1 if score r2 ef_o matches 2 run seed")],
            cleanup_cmds=["scoreboard objectives remove ef_o"])
        add(f"w1799_eff_und_{ei:02d}",
            [
                "scoreboard objectives remove ef_o",
                "scoreboard objectives add ef_o dummy",
                "summon minecraft:zombie {x} 80 {z} {Tags:[\"ez\"],NoAI:1b,Health:10.0f,ArmorItems:[{},{},{},{id:\"minecraft:iron_helmet\",count:1}]}",
                "effect give @e[tag=ez,limit=1] minecraft:instant_damage 1 0",
                "execute store result score r1 ef_o run data get entity @e[tag=ez,limit=1] Health",
            ],
            [("ok", "execute if score r1 ef_o matches 14..20 run seed")],
            cleanup_cmds=["scoreboard objectives remove ef_o"])
        add(f"w1799_eff_uh_{ei:02d}",
            [
                "scoreboard objectives remove ef_o",
                "scoreboard objectives add ef_o dummy",
                "summon minecraft:zombie {x} 80 {z} {Tags:[\"ez\"],NoAI:1b,Health:20.0f,ArmorItems:[{},{},{},{id:\"minecraft:iron_helmet\",count:1}]}",
                "effect give @e[tag=ez,limit=1] minecraft:instant_health 1 0",
                "execute store result score r1 ef_o run data get entity @e[tag=ez,limit=1] Health",
            ],
            [("ok", "execute if score r1 ef_o matches 1..15 run seed")],
            cleanup_cmds=["scoreboard objectives remove ef_o"])

    for di in range(20):
        add(f"w1799_dmg_inv_{di:02d}",
            [
                "scoreboard objectives remove dg_o",
                "scoreboard objectives add dg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"dp\"],NoAI:1b,Invulnerable:1b}",
                "execute store success score r1 dg_o run damage @e[tag=dp,limit=1] 5 minecraft:generic",
                "execute store success score r2 dg_o run damage @e[tag=dp,limit=1] 5 minecraft:generic_kill",
            ],
            [("ok", "execute if score r1 dg_o matches 0 if score r2 dg_o matches 1 run seed")],
            cleanup_cmds=["scoreboard objectives remove dg_o"])
        add(f"w1799_dmg_abs_{di:02d}",
            [
                "scoreboard objectives remove dg_o",
                "scoreboard objectives add dg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"dp\"],NoAI:1b}",
                "effect give @e[tag=dp,limit=1] minecraft:absorption 100 1 true",
                "damage @e[tag=dp,limit=1] 4 minecraft:generic",
                "execute store result score r1 dg_o run data get entity @e[tag=dp,limit=1] Health",
                "execute store result score r2 dg_o run data get entity @e[tag=dp,limit=1] AbsorptionAmount",
            ],
            [("ok", "execute if score r1 dg_o matches 10 if score r2 dg_o matches 4 run seed")],
            cleanup_cmds=["scoreboard objectives remove dg_o"])
        add(f"w1799_dmg_res_{di:02d}",
            [
                "scoreboard objectives remove dg_o",
                "scoreboard objectives add dg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"dp\"],NoAI:1b}",
                "effect give @e[tag=dp,limit=1] minecraft:resistance 100 4 true",
                "damage @e[tag=dp,limit=1] 6 minecraft:generic",
                "execute store result score r1 dg_o run data get entity @e[tag=dp,limit=1] Health",
            ],
            [("ok", "execute if score r1 dg_o matches 10 run seed")],
            cleanup_cmds=["scoreboard objectives remove dg_o"])
        add(f"w1799_dmg_oow_{di:02d}",
            [
                "scoreboard objectives remove dg_o",
                "scoreboard objectives add dg_o dummy",
                "summon minecraft:pig {x} 80 {z} {Tags:[\"dp\"],NoAI:1b}",
                "effect give @e[tag=dp,limit=1] minecraft:resistance 100 4 true",
                "damage @e[tag=dp,limit=1] 4 minecraft:out_of_world",
                "execute store result score r1 dg_o run data get entity @e[tag=dp,limit=1] Health",
            ],
            [("ok", "execute if score r1 dg_o matches 6 run seed")],
            cleanup_cmds=["scoreboard objectives remove dg_o"])

