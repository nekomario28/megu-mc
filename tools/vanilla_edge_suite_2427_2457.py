"""Vanilla 1.21.1 deep edge-case suite: Waves 2427-2457 (/attribute base, modifiers, stacking math, and player/entity attributes)."""
from __future__ import annotations
import time


def register_waves_2427_2457(scenarios, edge_run_for_key_fn, play_fn):
    def _add(name, idx, setup_cmds, checks, cleanup_cmds=(), floor=True, settle=0.12):
        x = 212000 + (idx % 20) * 32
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

    # 0..49: attribute base set/get with scale across 10 attributes x 5 values
    _base_attrs = [
        ("generic.max_health", [20, 30, 40, 50, 100], 1),
        ("generic.movement_speed", [0.1, 0.2, 0.25, 0.3, 0.5], 100),
        ("generic.attack_damage", [2, 5, 8, 12, 20], 1),
        ("generic.armor", [0, 4, 10, 16, 20], 1),
        ("generic.armor_toughness", [0, 2, 5, 10, 15], 1),
        ("generic.knockback_resistance", [0.0, 0.2, 0.5, 0.8, 1.0], 10),
        ("generic.scale", [0.5, 1.0, 1.5, 2.0, 3.0], 10),
        ("generic.step_height", [0.5, 1.0, 1.5, 2.0, 3.0], 10),
        ("generic.gravity", [0.04, 0.08, 0.1, 0.2, 0.5], 100),
        ("generic.safe_fall_distance", [2, 3, 5, 10, 20], 1),
    ]
    _i = 0
    for _ai, (_attr, _vals, _sc) in enumerate(_base_attrs):
        for _vi, _val in enumerate(_vals):
            _bonus = 0.5 if _attr == 'player.block_interaction_range' else (2.0 if _attr == 'player.entity_interaction_range' else 0.0)
            _exp = int(round((_val + _bonus) * _sc))
            _add(
                f"w2427_ab_{_ai:02d}_{_vi}", _i,
                [
                    "scoreboard objectives remove w2427",
                    "scoreboard objectives add w2427 dummy",
                    "summon minecraft:zombie {x} 80 {z} {NoAI:1b,Tags:[a2427]}",
                    f"attribute @e[tag=a2427,limit=1] minecraft:{_attr} base set {_val}",
                    f"execute store result score r1 w2427 run attribute @e[tag=a2427,limit=1] minecraft:{_attr} base get {_sc}",
                    f"execute store result score r2 w2427 run attribute @e[tag=a2427,limit=1] minecraft:{_attr} get {_sc}",
                ],
                [
                    ("base_ok", f"execute if score r1 w2427 matches {_exp} run seed"),
                    ("get_ok", f"execute if score r2 w2427 matches {_exp} run seed"),
                ],
                ["scoreboard objectives remove w2427"],
            )
            _i += 1

    # 50..99: attribute modifier add_value + modifier value get + duplicate error + remove
    for _k in range(50):
        _base = 10 + (_k % 5) * 4
        _addv = 2 + (_k % 7) * 3
        _tot = _base + _addv
        _mid = f"megu:m2427_{_k}"
        _add(
            f"w2427_am_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2427",
                "scoreboard objectives add w2427 dummy",
                "summon minecraft:zombie {x} 80 {z} {NoAI:1b,Tags:[a2427]}",
                f"attribute @e[tag=a2427,limit=1] minecraft:generic.max_health base set {_base}",
                f"execute store success score s1 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier add {_mid} {_addv} add_value",
                f"execute store success score s2 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier add {_mid} {_addv} add_value",
                f"execute store result score r1 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health get 1",
                f"execute store result score r2 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier value get {_mid} 1",
                f"execute store success score s3 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier remove {_mid}",
                f"execute store result score r3 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health get 1",
            ],
            [
                ("s1", "execute if score s1 w2427 matches 1 run seed"),
                ("dup_fail", "execute if score s2 w2427 matches 0 run seed"),
                ("tot", f"execute if score r1 w2427 matches {_tot} run seed"),
                ("mval", f"execute if score r2 w2427 matches {_addv} run seed"),
                ("rem", "execute if score s3 w2427 matches 1 run seed"),
                ("after", f"execute if score r3 w2427 matches {_base} run seed"),
            ],
            ["scoreboard objectives remove w2427"],
        )
        _i += 1

    # 100..149: add_value + add_multiplied_base + add_multiplied_total stacking math
    for _k in range(50):
        _base = 10 + (_k % 4) * 5
        _av = 2 + (_k % 3) * 2
        _mb = [0.5, 1.0, 0.25, 1.5, 2.0][_k % 5]
        _mt = [0.5, 1.0, 0.25, 0.0, 1.0][(_k // 5) % 5]
        # Vanilla formula: (base + av) * (1 + mb) * (1 + mt)
        _exp = int((_base + _av) * (1.0 + _mb) * (1.0 + _mt) * 100)
        _add(
            f"w2427_as_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2427",
                "scoreboard objectives add w2427 dummy",
                "summon minecraft:zombie {x} 80 {z} {NoAI:1b,Tags:[a2427]}",
                f"attribute @e[tag=a2427,limit=1] minecraft:generic.max_health base set {_base}",
                f"attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier add megu:av {_av} add_value",
                f"attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier add megu:mb {_mb} add_multiplied_base",
                f"attribute @e[tag=a2427,limit=1] minecraft:generic.max_health modifier add megu:mt {_mt} add_multiplied_total",
                "execute store result score r1 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.max_health get 100",
            ],
            [("stack_ok", f"execute if score r1 w2427 matches {_exp} run seed")],
            ["scoreboard objectives remove w2427"],
        )
        _i += 1

    # 150..199: Player-specific & generic attributes on player
    _p_attrs = [
        ("player.block_interaction_range", [3.0, 4.5, 6.0, 8.0, 10.0], 4.5, 10),
        ("player.entity_interaction_range", [2.0, 3.0, 5.0, 7.0, 9.0], 3.0, 10),
        ("player.block_break_speed", [0.5, 1.0, 2.0, 4.0, 8.0], 1.0, 10),
        ("player.submerged_mining_speed", [0.2, 0.5, 1.0, 2.0, 5.0], 0.2, 10),
        ("player.sneaking_speed", [0.1, 0.3, 0.5, 0.8, 1.0], 0.3, 10),
        ("generic.jump_strength", [0.4, 0.6, 0.8, 1.0, 1.5], 0.42, 10),
        ("generic.oxygen_bonus", [0.0, 1.0, 3.0, 5.0, 10.0], 0.0, 1),
        ("generic.water_movement_efficiency", [0.0, 0.2, 0.5, 0.8, 1.0], 0.0, 10),
        ("generic.movement_efficiency", [0.0, 0.2, 0.5, 0.8, 1.0], 0.0, 10),
        ("generic.burning_time", [0.2, 0.5, 1.0, 2.0, 5.0], 1.0, 10),
    ]
    for _ai, (_attr, _vals, _def, _sc) in enumerate(_p_attrs):
        for _vi, _val in enumerate(_vals):
            _bonus = 0.5 if _attr == 'player.block_interaction_range' else (2.0 if _attr == 'player.entity_interaction_range' else 0.0)
            _exp = int(round((_val + _bonus) * _sc))
            _add(
                f"w2427_pa_{_ai:02d}_{_vi}", _i,
                [
                    "scoreboard objectives remove w2427",
                    "scoreboard objectives add w2427 dummy",
                    f"attribute {{bot}} minecraft:{_attr} base set {_val}",
                    f"execute store result score r1 w2427 run attribute {{bot}} minecraft:{_attr} get {_sc}",
                ],
                [("ok", f"execute if score r1 w2427 matches {_exp} run seed")],
                [
                    f"attribute {{bot}} minecraft:{_attr} base set {_def}",
                    "scoreboard objectives remove w2427",
                ],
                floor=False, settle=0.05,
            )
            _i += 1

    # 200..249: Attribute modifier persistence & entity types (armor_stand, zombie, skeleton, pig, villager)
    _mobs = ["zombie", "skeleton", "pig", "villager", "cow", "sheep", "creeper", "spider", "witch", "husk"]
    for _k in range(50):
        _mob = _mobs[_k % len(_mobs)]
        _scv = [0.5, 1.5, 2.0, 2.5, 3.0][(_k // 10) % 5]
        _exp = int(round(_scv * 10))
        _add(
            f"w2427_me_{_k:02d}", _i,
            [
                "scoreboard objectives remove w2427",
                "scoreboard objectives add w2427 dummy",
                f"summon minecraft:{_mob} {{x}} 80 {{z}} {{NoAI:1b,Tags:[a2427]}}",
                f"attribute @e[tag=a2427,limit=1] minecraft:generic.scale base set {_scv}",
                "execute store result score r1 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.scale get 10",
                "execute store success score s1 w2427 run attribute @e[tag=a2427,limit=1] minecraft:generic.scale modifier remove megu:nonexistent",
            ],
            [
                ("sc_ok", f"execute if score r1 w2427 matches {_exp} run seed"),
                ("rem_miss", "execute if score s1 w2427 matches 0 run seed"),
            ],
            ["scoreboard objectives remove w2427"],
        )
        _i += 1
