"""Waves 1427-1457: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios."""
from __future__ import annotations

import time


def register_waves_1427_1457(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 1427-1457 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 180000 + 20 * (idx % 25)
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

    recipes = [
        "minecraft:oak_planks", "minecraft:stick", "minecraft:crafting_table",
        "minecraft:furnace", "minecraft:chest", "minecraft:torch",
        "minecraft:iron_ingot_from_smelting_raw_iron", "minecraft:iron_ingot_from_blasting_raw_iron",
        "minecraft:cooked_beef", "minecraft:cooked_beef_from_smoking",
        "minecraft:stone_bricks", "minecraft:stone_bricks_from_stone_stonecutting",
        "minecraft:netherite_sword_smithing", "minecraft:diamond_pickaxe",
        "minecraft:bow", "minecraft:shield", "minecraft:piston",
        "minecraft:observer", "minecraft:hopper", "minecraft:crafter",
        "minecraft:brewing_stand", "minecraft:enchanting_table", "minecraft:anvil",
        "minecraft:beacon", "minecraft:book", "minecraft:bookshelf",
        "minecraft:chiseled_bookshelf", "minecraft:composter", "minecraft:barrel",
        "minecraft:blast_furnace",
    ]
    for ri, rec in enumerate(recipes):
        short = rec.split(":")[1][:18]
        add(f"w1427_rec_give_{ri:02d}_{short}",
            [
                "scoreboard objectives remove r_t",
                "scoreboard objectives add r_t dummy",
                "recipe take @s *",
                f"execute store result score r1 r_t run recipe give @s {rec}",
                f"execute store success score r2 r_t run recipe give @s {rec}",
            ],
            [("ok", "execute if score r1 r_t matches 1 if score r2 r_t matches 0 run seed")],
            cleanup_cmds=["recipe take @s *", "scoreboard objectives remove r_t"],
            floor=False)
        add(f"w1427_rec_take_{ri:02d}_{short}",
            [
                "scoreboard objectives remove r_t",
                "scoreboard objectives add r_t dummy",
                "recipe take @s *",
                f"recipe give @s {rec}",
                f"execute store result score r1 r_t run recipe take @s {rec}",
                f"execute store success score r2 r_t run recipe take @s {rec}",
            ],
            [("ok", "execute if score r1 r_t matches 1 if score r2 r_t matches 0 run seed")],
            cleanup_cmds=["recipe take @s *", "scoreboard objectives remove r_t"],
            floor=False)
        add(f"w1427_rec_miss_{ri:02d}_{short}",
            [
                "scoreboard objectives remove r_t",
                "scoreboard objectives add r_t dummy",
                "recipe take @s *",
                f"execute store success score r1 r_t run recipe take @s {rec}",
            ],
            [("ok", "execute if score r1 r_t matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove r_t"],
            floor=False)
    for wi in range(10):
        add(f"w1427_rec_wild_{wi:02d}",
            [
                "scoreboard objectives remove r_t",
                "scoreboard objectives add r_t dummy",
                "recipe take @s *",
                "execute store result score r1 r_t run recipe give @s *",
                "execute store success score r2 r_t run recipe give @s *",
                "execute store result score r3 r_t run recipe take @s *",
                "execute store success score r4 r_t run recipe take @s *",
            ],
            [("ok", "execute if score r1 r_t matches 100.. if score r2 r_t matches 0 if score r3 r_t = r1 r_t if score r4 r_t matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove r_t"],
            floor=False)

    for ti, val in enumerate([1, 2, 5, 10, 42, -1, -5, -100, 0, 999, -999, 12345]):
        add(f"w1427_trig_add_{ti:02d}",
            [
                "scoreboard objectives remove tr_o",
                "scoreboard objectives add tr_o trigger",
                "scoreboard players set @s tr_o 10",
                "scoreboard players enable @s tr_o",
                f"execute store result score r1 tr_o run trigger tr_o add {val}",
                "execute store success score r2 tr_o run trigger tr_o",
            ],
            [("ok", f"execute if score @s tr_o matches {10 + val} if score r1 tr_o matches {10 + val} if score r2 tr_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_o"],
            floor=False)
        add(f"w1427_trig_set_{ti:02d}",
            [
                "scoreboard objectives remove tr_o",
                "scoreboard objectives add tr_o trigger",
                "scoreboard players enable @s tr_o",
                f"execute store result score r1 tr_o run trigger tr_o set {val}",
                "execute store success score r2 tr_o run trigger tr_o set 0",
            ],
            [("ok", f"execute if score @s tr_o matches {val} if score r1 tr_o matches {val} if score r2 tr_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_o"],
            floor=False)
    for bi in range(16):
        add(f"w1427_trig_bare_{bi:02d}",
            [
                "scoreboard objectives remove tr_o",
                "scoreboard objectives add tr_o trigger",
                "scoreboard players enable @s tr_o",
                "execute store result score r1 tr_o run trigger tr_o",
                "scoreboard players enable @s tr_o",
                "execute store result score r2 tr_o run trigger tr_o",
            ],
            [("ok", "execute if score @s tr_o matches 2 if score r1 tr_o matches 1 if score r2 tr_o matches 2 run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_o"],
            floor=False)
    for ei in range(15):
        add(f"w1427_trig_dis_{ei:02d}",
            [
                "scoreboard objectives remove tr_o",
                "scoreboard objectives add tr_o trigger",
                "execute store success score r1 tr_o run trigger tr_o",
                "execute store success score r2 tr_o run trigger tr_o add 5",
                "execute store success score r3 tr_o run trigger tr_o set 7",
            ],
            [("ok", "execute if score r1 tr_o matches 0 if score r2 tr_o matches 0 if score r3 tr_o matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_o"],
            floor=False)
    for di in range(15):
        add(f"w1427_trig_dum_{di:02d}",
            [
                "scoreboard objectives remove tr_d",
                "scoreboard objectives add tr_d dummy",
                "execute store success score r1 tr_d run scoreboard players enable @s tr_d",
                "execute store success score r2 tr_d run trigger tr_d",
            ],
            [("ok", "execute if score r1 tr_d matches 0 if score r2 tr_d matches 0 run seed")],
            cleanup_cmds=["scoreboard objectives remove tr_d"],
            floor=False)

    bool_rules = [
        ("announceAdvancements", "true"), ("blockExplosionDropDecay", "true"),
        ("commandBlockOutput", "true"), ("disableElytraMovementCheck", "false"),
        ("disableRaids", "false"), ("doDaylightCycle", "true"),
        ("doEntityDrops", "true"), ("doFireTick", "true"),
        ("doImmediateRespawn", "false"), ("doInsomnia", "true"),
        ("doLimitedCrafting", "false"), ("doMobLoot", "true"),
        ("doMobSpawning", "true"), ("doPatrolSpawning", "true"),
        ("doTileDrops", "true"), ("doTraderSpawning", "true"),
        ("doVinesSpread", "true"), ("doWardenSpawning", "true"),
        ("doWeatherCycle", "true"), ("drowningDamage", "true"),
        ("enderPearlsVanishOnDeath", "true"), ("fallDamage", "true"),
        ("fireDamage", "true"), ("forgiveDeadPlayers", "true"),
        ("freezeDamage", "true"), ("globalSoundEvents", "true"),
        ("keepInventory", "false"), ("lavaSourceConversion", "false"),
        ("logAdminCommands", "true"), ("mobExplosionDropDecay", "true"),
        ("mobGriefing", "true"), ("naturalRegeneration", "true"),
        ("projectilesCanBreakBlocks", "true"), ("reducedDebugInfo", "false"),
        ("sendCommandFeedback", "true"), ("showDeathMessages", "true"),
        ("spectatorsGenerateChunks", "true"), ("tntExplosionDropDecay", "false"),
        ("universalAnger", "false"), ("waterSourceConversion", "true"),
    ]
    for gi, (rule, default_val) in enumerate(bool_rules):
        flipped = "false" if default_val == "true" else "true"
        want_flip = 0 if flipped == "false" else 1
        want_def = 0 if default_val == "false" else 1
        add(f"w1427_gr_bool_{gi:02d}_{rule[:14]}",
            [
                "scoreboard objectives remove gr_o",
                "scoreboard objectives add gr_o dummy",
                f"gamerule {rule} {flipped}",
                f"execute store result score r1 gr_o run gamerule {rule}",
                f"gamerule {rule} {default_val}",
                f"execute store result score r2 gr_o run gamerule {rule}",
            ],
            [("ok", f"execute if score r1 gr_o matches {want_flip} if score r2 gr_o matches {want_def} run seed")],
            cleanup_cmds=[f"gamerule {rule} {default_val}", "scoreboard objectives remove gr_o"],
            floor=False)
    int_rules = [
        ("randomTickSpeed", 3, [0, 1, 10, 100]),
        ("maxEntityCramming", 24, [0, 1, 12, 64]),
        ("spawnRadius", 10, [0, 1, 5, 32]),
        ("playersSleepingPercentage", 100, [0, 50, 101, 200]),
        ("snowAccumulationHeight", 1, [0, 4, 8, 16]),
        ("commandModificationBlockLimit", 32768, [1, 1024, 65536, 100000]),
        ("maxCommandChainLength", 65536, [4, 16, 1024, 65536]),
        ("maxCommandForkCount", 65536, [4, 16, 1024, 65536]),
        ("playersNetherPortalDefaultDelay", 80, [0, 1, 40, 120]),
        ("playersNetherPortalCreativeDelay", 1, [0, 5, 20, 80]),
    ]
    ig = 0
    for rule, default_val, vals in int_rules:
        for v in vals:
            add(f"w1427_gr_int_{ig:02d}_{rule[:12]}_{v}",
                [
                    "scoreboard objectives remove gr_o",
                    "scoreboard objectives add gr_o dummy",
                    f"gamerule {rule} {v}",
                    f"execute store result score r1 gr_o run gamerule {rule}",
                    f"gamerule {rule} {default_val}",
                ],
                [("ok", f"execute if score r1 gr_o matches {v} run seed")],
                cleanup_cmds=[f"gamerule {rule} {default_val}", "scoreboard objectives remove gr_o"],
                floor=False)
            ig += 1

