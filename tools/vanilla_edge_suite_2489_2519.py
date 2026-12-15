"""Vanilla 1.21.1 deep edge-case suite: Waves 2489-2519 (/gamerule boolean and integer rules, modification limits, and runtime interactions)."""
from __future__ import annotations
import time


def register_waves_2489_2519(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 214000 + (idx % 20) * 32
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
    # 0..59: 30 boolean gamerules x 2 (set false + set true, verify query store result, restore default)
    _bool_rules = [
        ("doDaylightCycle", "true"),
        ("doWeatherCycle", "true"),
        ("doMobSpawning", "true"),
        ("doFireTick", "true"),
        ("keepInventory", "false"),
        ("mobGriefing", "true"),
        ("naturalRegeneration", "true"),
        ("doTileDrops", "true"),
        ("doEntityDrops", "true"),
        ("doMobLoot", "true"),
        ("sendCommandFeedback", "true"),
        ("commandBlockOutput", "true"),
        ("announceAdvancements", "true"),
        ("showDeathMessages", "true"),
        ("doImmediateRespawn", "false"),
        ("drowningDamage", "true"),
        ("fallDamage", "true"),
        ("fireDamage", "true"),
        ("freezeDamage", "true"),
        ("doInsomnia", "true"),
        ("forgiveDeadPlayers", "true"),
        ("universalAnger", "false"),
        ("lavaSourceConversion", "false"),
        ("waterSourceConversion", "true"),
        ("globalSoundEvents", "true"),
        ("doVinesSpread", "true"),
        ("blockExplosionDropDecay", "true"),
        ("mobExplosionDropDecay", "true"),
        ("tntExplosionDropDecay", "false"),
        ("projectilesCanBreakBlocks", "true"),
    ]
    for _ri, (_rule, _def) in enumerate(_bool_rules):
        for _ti, (_val, _exp) in enumerate([("false", 0), ("true", 1)]):
            _add(
                f"w2489_gb_{_ri:02d}_{_ti}", _i,
                [
                    "scoreboard objectives remove w2489",
                    "scoreboard objectives add w2489 dummy",
                    f"gamerule {_rule} {_val}",
                    f"execute store result score r1 w2489 run gamerule {_rule}",
                    f"gamerule {_rule} {_def}",
                ],
                [("ok", f"execute if score r1 w2489 matches {_exp} run seed")],
                [f"gamerule {_rule} {_def}", "scoreboard objectives remove w2489"],
                floor=False, settle=0.05,
            )
            _i += 1

    # 60..119: 10 integer gamerules x 6 values
    _int_rules = [
        ("randomTickSpeed", [0, 1, 3, 10, 50, 100], 3),
        ("maxEntityCramming", [0, 5, 12, 24, 48, 100], 24),
        ("spawnRadius", [0, 1, 5, 10, 20, 50], 10),
        ("maxCommandChainLength", [2, 10, 100, 1000, 32768, 65536], 65536),
        ("commandModificationBlockLimit", [10, 100, 1000, 4096, 16384, 32768], 32768),
        ("playersSleepingPercentage", [0, 25, 50, 75, 100, 101], 100),
        ("snowAccumulationHeight", [0, 1, 2, 4, 6, 8], 1),
        ("playersNetherPortalDefaultDelay", [0, 10, 40, 80, 100, 200], 80),
        ("playersNetherPortalCreativeDelay", [0, 1, 5, 10, 20, 40], 1),
        ("spawnChunkRadius", [0, 1, 2, 3, 5, 10], 2),
    ]
    for _ri, (_rule, _vals, _def) in enumerate(_int_rules):
        for _vi, _val in enumerate(_vals):
            _add(
                f"w2489_gi_{_ri:02d}_{_vi}", _i,
                [
                    "scoreboard objectives remove w2489",
                    "scoreboard objectives add w2489 dummy",
                    f"gamerule {_rule} {_val}",
                    f"execute store result score r1 w2489 run gamerule {_rule}",
                    f"gamerule {_rule} {_def}",
                ],
                [("ok", f"execute if score r1 w2489 matches {_val} run seed")],
                [f"gamerule {_rule} {_def}", "scoreboard objectives remove w2489"],
                floor=False, settle=0.05,
            )
            _i += 1

    # 120..169: commandModificationBlockLimit gating /fill and /clone
    for _k in range(50):
        _lim = 5 + (_k % 10) * 2
        _ok_w = 2  # 2x2x1 = 4 <= _lim
        _add(
            f"w2489_gm_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2489",
                "scoreboard objectives add w2489 dummy",
                f"gamerule commandModificationBlockLimit {_lim}",
                # 5x5x2 = 50 > _lim -> must fail
                "execute store success score s_big w2489 run fill {x} 80 {z} {xp4} 81 {zp4} minecraft:glass",
                # 2x2x1 = 4 <= _lim -> must succeed
                "execute store success score s_ok w2489 run fill {x} 80 {z} {xp1} 80 {zp1} minecraft:gold_block",
                "gamerule commandModificationBlockLimit 32768",
            ],
            [
                ("big_fail", "execute if score s_big w2489 matches 0 run seed"),
                ("small_ok", "execute if score s_ok w2489 matches 1 run seed"),
                ("blk", "execute if block {x} 80 {z} minecraft:gold_block run seed"),
            ],
            ["gamerule commandModificationBlockLimit 32768", "scoreboard objectives remove w2489"],
        )
        _i += 1

    # 170..209: damage gamerules (fallDamage, fireDamage, drowningDamage, freezeDamage) + /damage on survival player/mob
    _dmg_types = [
        ("fallDamage", "minecraft:fall"),
        ("fireDamage", "minecraft:in_fire"),
        ("drowningDamage", "minecraft:drown"),
        ("freezeDamage", "minecraft:freeze"),
    ]
    for _k in range(40):
        _rule, _dtype = _dmg_types[_k % 4]
        _amt = 1 + (_k % 5)
        _add(
            f"w2489_gd_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2489",
                "scoreboard objectives add w2489 dummy",
                f"gamerule {_rule} false",
                f"execute store result score g0 w2489 run gamerule {_rule}",
                "summon minecraft:zombie {x} 80 {z} {NoAI:1b,Tags:[d2489]}",
                f"execute store success score s1 w2489 run damage @e[tag=d2489,limit=1] {_amt} {_dtype}",
                f"gamerule {_rule} true",
                f"execute store result score g1 w2489 run gamerule {_rule}",
            ],
            [
                ("g0", "execute if score g0 w2489 matches 0 run seed"),
                ("s1", "execute if score s1 w2489 matches 1 run seed"),
                ("g1", "execute if score g1 w2489 matches 1 run seed"),
            ],
            [f"gamerule {_rule} true", "scoreboard objectives remove w2489"],
        )
        _i += 1

    # 210..249: doDaylightCycle false freezes daytime across ticks
    for _k in range(40):
        _t = 1000 + _k * 500
        _add(
            f"w2489_gt_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2489",
                "scoreboard objectives add w2489 dummy",
                "gamerule doDaylightCycle false",
                f"time set {_t}",
                "execute store result score t1 w2489 run time query daytime",
            ],
            [("ok", f"execute if score t1 w2489 matches {_t % 24000} run seed")],
            ["gamerule doDaylightCycle true", "scoreboard objectives remove w2489"],
            floor=False, settle=0.10,
        )
        _i += 1
