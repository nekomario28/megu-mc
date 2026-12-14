"""Waves 303-333: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios (2400 -> 2650).

Covers:
  Batch  1 (  0.. 24): Deep /scoreboard advanced ops, divide-by-zero, display, reset & trigger
  Batch  2 ( 25.. 49): Deep /team options, colors, collisionRule, visibility, selectors & errors
  Batch  3 ( 50.. 74): Deep /data nested paths, negative list index, slicing, no-op & remove errors
  Batch  4 ( 75.. 99): Deep /execute if/unless blocks, data, score, loaded, on, store storage
  Batch  5 (100..124): Deep /attribute 1.21.1 attributes, modifier ops stacking & base reset
  Batch  6 (125..149): Deep /tag, /trigger, /title, /tellraw, /playsound, /particle return values
  Batch  7 (150..174): Deep /give, /clear, /item 1.21.1 item components, predicates & slot errors
  Batch  8 (175..199): Deep /effect infinite, clear errors, overwrite rules & 1.21.1 mob immunities
  Batch  9 (200..224): Deep /gamemode, /gamerule, /time, /worldborder, /defaultgamemode & /weather
  Batch 10 (225..249): Deep /fill, /clone, /setblock modes, filters, overlap & OOB errors
"""
from __future__ import annotations

import time


def register_waves_303_333(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 303-333 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 45860 + 20 * idx
        z = -52
        expected = {k: True for k, _ in checks}

        def _scenario(ctx,
                      _x=x, _z=z, _setup=tuple(setup_cmds),
                      _checks=tuple(checks), _cleanup=tuple(cleanup_cmds),
                      _floor=floor, _settle=settle_after):
            live = ctx.settle >= 0.1
            wait = 0.25 if live else 0.0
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
                client.command(f"kill @e[type=!minecraft:player,x={_x},y=80,z={_z},distance=..14]")
                fmt = {
                    "x": _x, "z": _z, "bot": ctx.name,
                    "xm1": _x - 1, "xm2": _x - 2, "xm3": _x - 3, "xm4": _x - 4,
                    "xp1": _x + 1, "xp2": _x + 2, "xp3": _x + 3, "xp4": _x + 4,
                    "zm1": _z - 1, "zm2": _z - 2, "zm3": _z - 3, "zm4": _z - 4,
                    "zp1": _z + 1, "zp2": _z + 2, "zp3": _z + 3, "zp4": _z + 4,
                    "zc": _z + 0.5, "zm1c": _z - 0.5, "zp1c": _z + 1.5,
                    "xc": _x + 0.5, "xp1c": _x + 1.5, "xm1c": _x - 0.5,
                    "xp2c": _x + 2.5, "xp3c": _x + 3.5,
                }
                for item in _setup:
                    if isinstance(item, (int, float)):
                        if live:
                            time.sleep(float(item))
                    else:
                        cmd = item.format(**fmt)
                        assert len(cmd) < 256, f"cmd too long ({len(cmd)}): {cmd}"
                        client.command(cmd)
                if _settle > 0 and live:
                    time.sleep(_settle)
                out = {}
                for field, check_cmd in _checks:
                    cmd = check_cmd.format(**fmt)
                    assert len(cmd) < 256, f"check too long ({len(cmd)}): {cmd}"
                    res = edge_run_for_key_fn(client, ctx, cmd, expect="commands.seed.success")
                    out[field] = (res == "commands.seed.success")
                for item in _cleanup:
                    cmd = item.format(**fmt)
                    client.command(cmd)
                client.command(f"kill @e[type=!minecraft:player,x={_x},y=80,z={_z},distance=..14]")
                if _floor:
                    client.command(f"fill {_x-4} 79 {_z-4} {_x+4} 88 {_z+4} minecraft:air")
            return out

        _scenario.__name__ = f"sc_{name}"
        scenarios.append((name, _scenario, expected))

    # =========================================================================
    # BATCH 1 (0..24): Deep /scoreboard advanced ops, div0, display, reset
    # =========================================================================
    _add("w303_sb_div_floor_neg", 0, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s -7",
        "scoreboard players set b w303s 2",
        "scoreboard players operation a w303s /= b w303s",
    ], [("ok", "execute if score a w303s matches -4 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_mod_floor_neg", 1, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s -7",
        "scoreboard players set b w303s 3",
        "scoreboard players operation a w303s %= b w303s",
    ], [("ok", "execute if score a w303s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_div_by_zero_fail", 2, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 10",
        "scoreboard players set b w303s 0",
        "execute store success score ok w303s run scoreboard players operation a w303s /= b w303s",
    ], [("fail", "execute if score ok w303s matches 0 run seed"),
        ("unchanged", "execute if score a w303s matches 10 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_mod_by_zero_fail", 3, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 10",
        "scoreboard players set b w303s 0",
        "execute store success score ok w303s run scoreboard players operation a w303s %= b w303s",
    ], [("fail", "execute if score ok w303s matches 0 run seed"),
        ("unchanged", "execute if score a w303s matches 10 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_mul_neg", 4, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s -6",
        "scoreboard players set b w303s -7",
        "scoreboard players operation a w303s *= b w303s",
    ], [("ok", "execute if score a w303s matches 42 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_swap_op", 5, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 11",
        "scoreboard players set b w303s 99",
        "scoreboard players operation a w303s >< b w303s",
    ], [("a", "execute if score a w303s matches 99 run seed"),
        ("b", "execute if score b w303s matches 11 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_min_op", 6, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 50",
        "scoreboard players set b w303s -3",
        "scoreboard players operation a w303s < b w303s",
    ], [("ok", "execute if score a w303s matches -3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_max_op", 7, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s -50",
        "scoreboard players set b w303s -3",
        "scoreboard players operation a w303s > b w303s",
    ], [("ok", "execute if score a w303s matches -3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_assign_unset_creates_zero", 8, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 12",
        "scoreboard players operation a w303s = unset_h w303s",
    ], [("ok", "execute if score a w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_add_overflow_wrap", 9, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 2147483647",
        "scoreboard players add a w303s 1",
    ], [("ok", "execute if score a w303s matches -2147483648 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_sub_underflow_wrap", 10, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s -2147483648",
        "scoreboard players remove a w303s 1",
    ], [("ok", "execute if score a w303s matches 2147483647 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_reset_single_obj", 11, [
        "scoreboard objectives add w303a dummy",
        "scoreboard objectives add w303b dummy",
        "scoreboard players set p w303a 5",
        "scoreboard players set p w303b 7",
        "scoreboard players reset p w303a",
    ], [("a_gone", "execute unless score p w303a matches -2147483648..2147483647 run seed"),
        ("b_kept", "execute if score p w303b matches 7 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303a", "scoreboard objectives remove w303b"])

    _add("w303_sb_reset_all_objs", 12, [
        "scoreboard objectives add w303a dummy",
        "scoreboard objectives add w303b dummy",
        "scoreboard players set p w303a 5",
        "scoreboard players set p w303b 7",
        "scoreboard players reset p",
    ], [("a_gone", "execute unless score p w303a matches -2147483648..2147483647 run seed"),
        ("b_gone", "execute unless score p w303b matches -2147483648..2147483647 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303a", "scoreboard objectives remove w303b"])

    _add("w303_sb_obj_dup_add_fail", 13, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run scoreboard objectives add w303s dummy",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_obj_remove_missing_fail", 14, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run scoreboard objectives remove w303_nope",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_setdisplay_sidebar_dup_fail", 15, [
        "scoreboard objectives add w303s dummy",
        "scoreboard objectives setdisplay sidebar w303s",
        "execute store success score ok w303s run scoreboard objectives setdisplay sidebar w303s",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives setdisplay sidebar", "scoreboard objectives remove w303s"])

    _add("w303_sb_setdisplay_clear_empty_fail", 16, [
        "scoreboard objectives add w303s dummy",
        "scoreboard objectives setdisplay sidebar",
        "execute store success score ok w303s run scoreboard objectives setdisplay sidebar",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_modify_rendertype_hearts", 17, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run scoreboard objectives modify w303s rendertype hearts",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_modify_displayname", 18, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run scoreboard objectives modify w303s displayname \"Title\"",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_enable_non_trigger_fail", 19, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run scoreboard players enable {bot} w303s",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_enable_trigger_ok", 20, [
        "scoreboard objectives add w303s dummy",
        "scoreboard objectives add w303t trigger",
        "execute store success score ok w303s run scoreboard players enable {bot} w303t",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s", "scoreboard objectives remove w303t"])

    _add("w303_sb_get_unset_fails", 21, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run scoreboard players get ghost w303s",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_get_set_returns_val", 22, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set h w303s 73",
        "execute store result score r w303s run scoreboard players get h w303s",
    ], [("ok", "execute if score r w303s matches 73 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_sb_list_obj_count", 23, [
        "scoreboard objectives add w303a dummy",
        "scoreboard objectives add w303b dummy",
        "execute store result score cnt w303a run scoreboard objectives list",
    ], [("ok", "execute if score cnt w303a matches 2.. run seed")],
    cleanup_cmds=["scoreboard objectives remove w303a", "scoreboard objectives remove w303b"])

    _add("w303_sb_players_add_returns_new_val", 24, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 10",
        "execute store result score r w303s run scoreboard players add a w303s 15",
    ], [("ok", "execute if score r w303s matches 25 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 2 (25..49): Deep /team options, colors, visibility, selectors
    # =========================================================================
    _add("w303_team_dup_add_fail", 25, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team add w303t",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_remove_missing_fail", 26, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run team remove w303_missing",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_team_color_same_fail", 27, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "team modify w303t color red",
        "execute store success score ok w303s run team modify w303t color red",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_color_reset_ok", 28, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "team modify w303t color blue",
        "execute store success score ok w303s run team modify w303t color reset",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_ff_same_true_fail", 29, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t friendlyFire true",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_ff_false_ok", 30, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t friendlyFire false",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_see_invis_same_fail", 31, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t seeFriendlyInvisibles true",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_see_invis_false_ok", 32, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t seeFriendlyInvisibles false",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_nametag_never", 33, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t nametagVisibility never",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_nametag_same_fail", 34, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t nametagVisibility always",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_deathmsg_hide_other", 35, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t deathMessageVisibility hideForOtherTeams",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_collision_never", 36, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t collisionRule never",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_collision_same_fail", 37, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t collisionRule always",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_prefix_ok", 38, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t prefix \"[A] \"",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_suffix_ok", 39, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t suffix \" [Z]\"",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_displayname_ok", 40, [
        "scoreboard objectives add w303s dummy",
        "team add w303t",
        "execute store success score ok w303s run team modify w303t displayName \"Alpha\"",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303t", "scoreboard objectives remove w303s"])

    _add("w303_team_switch_moves_member", 41, [
        "team add w303a",
        "team add w303b",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303m\"]}}",
        "team join w303a @e[tag=w303m,limit=1]",
        "team join w303b @e[tag=w303m,limit=1]",
    ], [("in_b", "execute if entity @e[tag=w303m,team=w303b] run seed"),
        ("not_a", "execute unless entity @e[tag=w303m,team=w303a] run seed")],
    cleanup_cmds=["team remove w303a", "team remove w303b"])

    _add("w303_team_selector_empty_team", 42, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303m\"]}}",
    ], [("no_team", "execute if entity @e[tag=w303m,team=] run seed")])

    _add("w303_team_selector_neg_empty_team", 43, [
        "team add w303a",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303m\"]}}",
        "team join w303a @e[tag=w303m,limit=1]",
    ], [("has_team", "execute if entity @e[tag=w303m,team=!] run seed")],
    cleanup_cmds=["team remove w303a"])

    _add("w303_team_selector_not_specific", 44, [
        "team add w303a",
        "team add w303b",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303m\"]}}",
        "team join w303a @e[tag=w303m,limit=1]",
    ], [("not_b", "execute if entity @e[tag=w303m,team=!w303b] run seed")],
    cleanup_cmds=["team remove w303a", "team remove w303b"])

    _add("w303_team_list_members_count", 45, [
        "scoreboard objectives add w303s dummy",
        "team add w303a",
        "team join w303a m1",
        "team join w303a m2",
        "team join w303a m3",
        "execute store result score c w303s run team list w303a",
    ], [("ok", "execute if score c w303s matches 3 run seed")],
    cleanup_cmds=["team remove w303a", "scoreboard objectives remove w303s"])

    _add("w303_team_empty_returns_removed", 46, [
        "scoreboard objectives add w303s dummy",
        "team add w303a",
        "team join w303a m1",
        "team join w303a m2",
        "execute store result score c w303s run team empty w303a",
    ], [("ok", "execute if score c w303s matches 2 run seed")],
    cleanup_cmds=["team remove w303a", "scoreboard objectives remove w303s"])

    _add("w303_team_leave_returns_count", 47, [
        "scoreboard objectives add w303s dummy",
        "team add w303a",
        "team join w303a m1 m2",
        "execute store result score c w303s run team leave m1",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["team remove w303a", "scoreboard objectives remove w303s"])

    _add("w303_team_join_returns_count", 48, [
        "scoreboard objectives add w303s dummy",
        "team add w303a",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303tj\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w303tj\"]}}",
        "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[\"w303tj\"]}}",
        "execute store result score c w303s run team join w303a @e[tag=w303tj]",
    ], [("ok", "execute if score c w303s matches 3 run seed")],
    cleanup_cmds=["kill @e[tag=w303tj]", "team remove w303a", "scoreboard objectives remove w303s"])

    _add("w303_team_empty_already_empty_fail", 49, [
        "scoreboard objectives add w303s dummy",
        "team add w303a",
        "execute store success score ok w303s run team empty w303a",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["team remove w303a", "scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 3 (50..74): Deep /data storage/entity/block nested paths & errors
    # =========================================================================
    _add("w303_data_list_neg_idx", 50, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[10,20,30]}}",
        "execute store result score v w303s run data get storage w303:s arr[-1]",
    ], [("ok", "execute if score v w303s matches 30 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_list_neg_idx2", 51, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[10,20,30]}}",
        "execute store result score v w303s run data get storage w303:s arr[-2]",
    ], [("ok", "execute if score v w303s matches 20 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_list_oob_fail", 52, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[10,20]}}",
        "execute store success score ok w303s run data get storage w303:s arr[5]",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_list_prepend", 53, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[20,30]}}",
        "data modify storage w303:s arr prepend value 10",
        "execute store result score v w303s run data get storage w303:s arr[0]",
    ], [("ok", "execute if score v w303s matches 10 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_list_append", 54, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[10,20]}}",
        "data modify storage w303:s arr append value 30",
        "execute store result score v w303s run data get storage w303:s arr[-1]",
    ], [("ok", "execute if score v w303s matches 30 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_list_insert_mid", 55, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[10,30]}}",
        "data modify storage w303:s arr insert 1 value 20",
        "execute store result score v w303s run data get storage w303:s arr[1]",
    ], [("ok", "execute if score v w303s matches 20 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_list_len_via_get", 56, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[1,2,3,4,5]}}",
        "execute store result score v w303s run data get storage w303:s arr",
    ], [("ok", "execute if score v w303s matches 5 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_compound_size_via_get", 57, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{obj:{{a:1,b:2,c:3}}}}",
        "execute store result score v w303s run data get storage w303:s obj",
    ], [("ok", "execute if score v w303s matches 3 run seed")],
    cleanup_cmds=["data remove storage w303:s obj", "scoreboard objectives remove w303s"])

    _add("w303_data_string_len_via_get", 58, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{txt:\"abcdef\"}}",
        "execute store result score v w303s run data get storage w303:s txt",
    ], [("ok", "execute if score v w303s matches 6 run seed")],
    cleanup_cmds=["data remove storage w303:s txt", "scoreboard objectives remove w303s"])

    _add("w303_data_get_scale", 59, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{val:2.5d}}",
        "execute store result score v w303s run data get storage w303:s val 10",
    ], [("ok", "execute if score v w303s matches 25 run seed")],
    cleanup_cmds=["data remove storage w303:s val", "scoreboard objectives remove w303s"])

    _add("w303_data_string_slice", 60, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{src:\"hello_world\"}}",
        "data modify storage w303:s out set string storage w303:s src 0 5",
        "execute store result score v w303s run data get storage w303:s out",
    ], [("ok", "execute if score v w303s matches 5 run seed")],
    cleanup_cmds=["data remove storage w303:s src", "data remove storage w303:s out", "scoreboard objectives remove w303s"])

    _add("w303_data_string_slice_neg", 61, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{src:\"abcdef\"}}",
        "data modify storage w303:s out set string storage w303:s src -3",
        "execute store result score v w303s run data get storage w303:s out",
    ], [("ok", "execute if score v w303s matches 3 run seed")],
    cleanup_cmds=["data remove storage w303:s src", "data remove storage w303:s out", "scoreboard objectives remove w303s"])

    _add("w303_data_remove_missing_fail", 62, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{a:1}}",
        "execute store success score ok w303s run data remove storage w303:s nope",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["data remove storage w303:s a", "scoreboard objectives remove w303s"])

    _add("w303_data_modify_noop_fail", 63, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{a:7}}",
        "execute store success score ok w303s run data modify storage w303:s a set value 7",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["data remove storage w303:s a", "scoreboard objectives remove w303s"])

    _add("w303_data_merge_noop_fail", 64, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{a:7}}",
        "execute store success score ok w303s run data merge storage w303:s {{a:7}}",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["data remove storage w303:s a", "scoreboard objectives remove w303s"])

    _add("w303_data_merge_block_non_be_fail", 65, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score ok w303s run data merge block {x} 79 {z} {{CustomName:'\"X\"'}}",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_data_get_block_non_be_fail", 66, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score ok w303s run data get block {x} 79 {z}",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_data_merge_nested_deep", 67, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{a:{{b:{{c:42}}}}}}",
        "execute store result score v w303s run data get storage w303:s a.b.c",
    ], [("ok", "execute if score v w303s matches 42 run seed")],
    cleanup_cmds=["data remove storage w303:s a", "scoreboard objectives remove w303s"])

    _add("w303_data_modify_merge_compound", 68, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{m:{{x:1}}}}",
        "data modify storage w303:s m merge value {{y:2}}",
        "execute store result score v w303s run data get storage w303:s m",
    ], [("ok", "execute if score v w303s matches 2 run seed")],
    cleanup_cmds=["data remove storage w303:s m", "scoreboard objectives remove w303s"])

    _add("w303_data_list_filter_match", 69, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{xs:[{{id:1,v:10}},{{id:2,v:25}}]}}",
        "execute store result score v w303s run data get storage w303:s xs[{{id:2}}].v",
    ], [("ok", "execute if score v w303s matches 25 run seed")],
    cleanup_cmds=["data remove storage w303:s xs", "scoreboard objectives remove w303s"])

    _add("w303_data_remove_list_elem", 70, [
        "scoreboard objectives add w303s dummy",
        "data merge storage w303:s {{arr:[10,20,30]}}",
        "data remove storage w303:s arr[1]",
        "execute store result score v w303s run data get storage w303:s arr[1]",
    ], [("ok", "execute if score v w303s matches 30 run seed")],
    cleanup_cmds=["data remove storage w303:s arr", "scoreboard objectives remove w303s"])

    _add("w303_data_set_from_entity", 71, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303e\"]}}",
        "data modify storage w303:s ng set from entity @e[tag=w303e,limit=1] NoGravity",
        "execute store result score v w303s run data get storage w303:s ng",
    ], [("ok", "execute if score v w303s matches 1 run seed")],
    cleanup_cmds=["data remove storage w303:s ng", "scoreboard objectives remove w303s"])

    _add("w303_data_merge_entity_player_fail", 72, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run data merge entity {bot} {{NoGravity:1b}}",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_data_block_chest_lock", 73, [
        "setblock {x} 79 {z} minecraft:chest",
        "data merge block {x} 79 {z} {{Lock:\"Key123\"}}",
    ], [("ok", "execute if data block {x} 79 {z} {{Lock:\"Key123\"}} run seed")])

    _add("w303_data_set_from_block", 74, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 12",
        "data modify storage w303:s cnt set from block {x} 79 {z} Items[0].count",
        "execute store result score v w303s run data get storage w303:s cnt",
    ], [("ok", "execute if score v w303s matches 12 run seed")],
    cleanup_cmds=["data remove storage w303:s cnt", "scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 4 (75..99): Deep /execute conditionals & subcommands
    # =========================================================================
    _add("w303_exec_if_blocks_all_match", 75, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:iron_block",
        "setblock {x} 79 {zp2} minecraft:gold_block",
        "setblock {xp1} 79 {zp2} minecraft:iron_block",
    ], [("ok", "execute if blocks {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} all run seed")])

    _add("w303_exec_if_blocks_all_mismatch", 76, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {zp2} minecraft:gold_block",
        "setblock {xp1} 79 {zp2} minecraft:iron_block",
    ], [("ok", "execute unless blocks {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} all run seed")])

    _add("w303_exec_if_blocks_masked_ignores_air", 77, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {zp2} minecraft:gold_block",
        "setblock {xp1} 79 {zp2} minecraft:iron_block",
    ], [("ok", "execute if blocks {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} masked run seed")])

    _add("w303_exec_if_blocks_returns_volume", 78, [
        "scoreboard objectives add w303s dummy",
        "fill {x} 79 {z} {xp1} 79 {zp1} minecraft:stone",
        "fill {x} 81 {z} {xp1} 81 {zp1} minecraft:stone",
        "execute store result score v w303s if blocks {x} 79 {z} {xp1} 79 {zp1} {x} 81 {z} all",
    ], [("ok", "execute if score v w303s matches 4 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_exec_if_data_storage", 79, [
        "data merge storage w303:s {{flag:1b}}",
    ], [("ok", "execute if data storage w303:s flag run seed")],
    cleanup_cmds=["data remove storage w303:s flag"])

    _add("w303_exec_unless_data_storage", 80, [
        "data remove storage w303:s missing_key",
    ], [("ok", "execute unless data storage w303:s missing_key run seed")])

    _add("w303_exec_if_score_unset_false", 81, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 5",
    ], [("ok", "execute unless score a w303s > ghost w303s run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_exec_if_score_lt", 82, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 3",
        "scoreboard players set b w303s 5",
    ], [("ok", "execute if score a w303s < b w303s run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_exec_if_score_le", 83, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 5",
        "scoreboard players set b w303s 5",
    ], [("ok", "execute if score a w303s <= b w303s run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_exec_if_score_ge", 84, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 5",
        "scoreboard players set b w303s 5",
    ], [("ok", "execute if score a w303s >= b w303s run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_exec_if_score_eq", 85, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s -9",
        "scoreboard players set b w303s -9",
    ], [("ok", "execute if score a w303s = b w303s run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_exec_if_loaded_here", 86, [
    ], [("ok", "execute if loaded {x} 79 {z} run seed")])

    _add("w303_exec_unless_loaded_far", 87, [
    ], [("ok", "execute unless loaded 900000 79 900000 run seed")])

    _add("w303_exec_on_vehicle", 88, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303v\"]}}",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303r\"]}}",
        "ride @e[tag=w303r,limit=1] mount @e[tag=w303v,limit=1]",
    ], [("ok", "execute as @e[tag=w303r] on vehicle if entity @s[tag=w303v] run seed")])

    _add("w303_exec_on_passengers", 89, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303v\"]}}",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303r\"]}}",
        "ride @e[tag=w303r,limit=1] mount @e[tag=w303v,limit=1]",
    ], [("ok", "execute as @e[tag=w303v] on passengers if entity @s[tag=w303r] run seed")])

    _add("w303_exec_positioned_as", 90, [
        "setblock {xp2} 79 {z} minecraft:emerald_block",
        "summon minecraft:armor_stand {xp2c} 80 {zc} {{NoGravity:1b,Tags:[\"w303p\"]}}",
    ], [("ok", "execute positioned as @e[tag=w303p,limit=1] if block ~ ~-1 ~ minecraft:emerald_block run seed")])

    _add("w303_exec_rotated_as", 91, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[90f,0f],Tags:[\"w303r\"]}}",
        "setblock {xm2} 79 {z} minecraft:diamond_block",
    ], [("ok", "execute positioned {xc} 79 {zc} rotated as @e[tag=w303r,limit=1] if block ^ ^ ^2 minecraft:diamond_block run seed")])

    _add("w303_exec_facing_entity", 92, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303a\"]}}",
        "summon minecraft:armor_stand {xp3c} 79 {zc} {{NoGravity:1b,Tags:[\"w303b\"]}}",
        "setblock {xp2} 79 {z} minecraft:gold_block",
    ], [("ok", "execute positioned {xc} 79 {zc} facing entity @e[tag=w303b,limit=1] feet if block ^ ^ ^2 minecraft:gold_block run seed")])

    _add("w303_exec_store_storage_int", 93, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 123",
        "execute store result storage w303:s out int 1 run scoreboard players get a w303s",
        "execute store result score b w303s run data get storage w303:s out",
    ], [("ok", "execute if score b w303s matches 123 run seed")],
    cleanup_cmds=["data remove storage w303:s out", "scoreboard objectives remove w303s"])

    _add("w303_exec_store_storage_scale", 94, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 15",
        "execute store result storage w303:s out double 0.1 run scoreboard players get a w303s",
        "execute store result score b w303s run data get storage w303:s out 100",
    ], [("ok", "execute if score b w303s matches 150 run seed")],
    cleanup_cmds=["data remove storage w303:s out", "scoreboard objectives remove w303s"])

    _add("w303_exec_store_storage_byte_clamp", 95, [
        "scoreboard objectives add w303s dummy",
        "scoreboard players set a w303s 50",
        "execute store result storage w303:s out byte 1 run scoreboard players get a w303s",
        "execute store result score b w303s run data get storage w303:s out",
    ], [("ok", "execute if score b w303s matches 50 run seed")],
    cleanup_cmds=["data remove storage w303:s out", "scoreboard objectives remove w303s"])

    _add("w303_exec_align_xyz", 96, [
        "setblock {x} 79 {z} minecraft:lapis_block",
    ], [("ok", "execute positioned {xc} 79.9 {zc} align xyz if block ~ ~ ~ minecraft:lapis_block run seed")])

    _add("w303_exec_anchored_eyes", 97, [
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Rotation:[0f,0f],Tags:[\"w303a\"]}}",
        "setblock {x} 80 {zp2} minecraft:emerald_block",
    ], [("ok", "execute as @e[tag=w303a] at @s anchored eyes if block ^ ^ ^2 minecraft:emerald_block run seed")])

    _add("w303_exec_in_overworld", 98, [
        "setblock {x} 79 {z} minecraft:redstone_block",
    ], [("ok", "execute in minecraft:overworld if block {x} 79 {z} minecraft:redstone_block run seed")])

    _add("w303_exec_if_entity_count", 99, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303c\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w303c\"]}}",
        "summon minecraft:armor_stand {xp2c} 79 {zc} {{NoGravity:1b,Tags:[\"w303c\"]}}",
        "execute store result score n w303s if entity @e[tag=w303c]",
    ], [("ok", "execute if score n w303s matches 3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 5 (100..124): Deep /attribute 1.21.1 attributes & modifier stacking
    # =========================================================================
    _add("w303_attr_base_get_scale", 100, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health base get 10",
    ], [("ok", "execute if score v w303s matches 100 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_base_set_and_get", 101, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health base set 30",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score v w303s matches 30 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_add_value", 102, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 5 add_value",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score v w303s matches 15 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_add_mult_base", 103, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 0.5 add_multiplied_base",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score v w303s matches 15 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_add_mult_total", 104, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 1.0 add_multiplied_total",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score v w303s matches 20 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_stack_all3", 105, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 10 add_value",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m2 0.5 add_multiplied_base",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m3 1.0 add_multiplied_total",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score v w303s matches 60 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_dup_fail", 106, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 5 add_value",
        "execute store success score ok w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 5 add_value",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_remove_ok", 107, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 5 add_value",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier remove w303:m1",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score v w303s matches 10 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_remove_missing_fail", 108, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "execute store success score ok w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier remove w303:nope",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_value_get", 109, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier add w303:m1 7.5 add_value",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier value get w303:m1 10",
    ], [("ok", "execute if score v w303s matches 75 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_mod_value_get_missing_fail", 110, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "execute store success score ok w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.max_health modifier value get w303:nope",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_scale_1_21", 111, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.scale base set 2.5",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.scale get 10",
    ], [("ok", "execute if score v w303s matches 25 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_step_height_1_21", 112, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.step_height base set 1.5",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.step_height get 10",
    ], [("ok", "execute if score v w303s matches 15 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_gravity_1_21", 113, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.gravity base set 0.04",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.gravity get 100",
    ], [("ok", "execute if score v w303s matches 4 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_safe_fall_1_21", 114, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.safe_fall_distance base set 8",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.safe_fall_distance get",
    ], [("ok", "execute if score v w303s matches 8 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_fall_dmg_mult_1_21", 115, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.fall_damage_multiplier base set 0.5",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.fall_damage_multiplier get 10",
    ], [("ok", "execute if score v w303s matches 5 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_armor_set", 116, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.armor base set 12",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.armor get",
    ], [("ok", "execute if score v w303s matches 12 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_armor_toughness_set", 117, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.armor_toughness base set 6",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.armor_toughness get",
    ], [("ok", "execute if score v w303s matches 6 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_kb_resist_set", 118, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.knockback_resistance base set 0.7",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.knockback_resistance get 10",
    ], [("ok", "execute if score v w303s matches 7 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_attack_dmg_set", 119, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.attack_damage base set 9",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.attack_damage get",
    ], [("ok", "execute if score v w303s matches 9 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_move_speed_set", 120, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.movement_speed base set 0.5",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.movement_speed get 100",
    ], [("ok", "execute if score v w303s matches 50 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_jump_strength_1_21", 121, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "attribute @e[tag=w303a,limit=1] minecraft:generic.jump_strength base set 0.8",
        "execute store result score v w303s run attribute @e[tag=w303a,limit=1] minecraft:generic.jump_strength get 10",
    ], [("ok", "execute if score v w303s matches 8 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_attr_player_block_reach", 122, [
        "scoreboard objectives add w303s dummy",
        "attribute {bot} minecraft:player.block_interaction_range base set 6.5",
        "execute store result score v w303s run attribute {bot} minecraft:player.block_interaction_range base get 10",
    ], [("ok", "execute if score v w303s matches 65 run seed")],
    cleanup_cmds=["attribute {bot} minecraft:player.block_interaction_range base set 4.5", "scoreboard objectives remove w303s"])

    _add("w303_attr_player_entity_reach", 123, [
        "scoreboard objectives add w303s dummy",
        "attribute {bot} minecraft:player.entity_interaction_range base set 5.0",
        "execute store result score v w303s run attribute {bot} minecraft:player.entity_interaction_range base get 10",
    ], [("ok", "execute if score v w303s matches 50 run seed")],
    cleanup_cmds=["attribute {bot} minecraft:player.entity_interaction_range base set 3.0", "scoreboard objectives remove w303s"])

    _add("w303_attr_unsupported_entity_fail", 124, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303a\"]}}",
        "execute store success score ok w303s run attribute @e[tag=w303a,limit=1] minecraft:player.block_interaction_range get",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 6 (125..149): Deep /tag, /trigger, /title, /tellraw, /playsound
    # =========================================================================
    _add("w303_tag_dup_add_fail", 125, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\"]}}",
        "execute store success score ok w303s run tag @e[tag=w303t,limit=1] add w303t",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_tag_remove_missing_fail", 126, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\"]}}",
        "execute store success score ok w303s run tag @e[tag=w303t,limit=1] remove w303_nope",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_tag_list_count", 127, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\",\"t1\",\"t2\"]}}",
        "execute store result score c w303s run tag @e[tag=w303t,limit=1] list",
    ], [("ok", "execute if score c w303s matches 3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_tag_add_returns_count", 128, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\"]}}",
        "execute store result score c w303s run tag @e[tag=w303t] add w303new",
    ], [("ok", "execute if score c w303s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_tag_remove_returns_count", 129, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:armor_stand {xc} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\",\"w303rm\"]}}",
        "summon minecraft:armor_stand {xp1c} 79 {zc} {{NoGravity:1b,Tags:[\"w303t\"]}}",
        "execute store result score c w303s run tag @e[tag=w303t] remove w303rm",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_trigger_disabled_fail", 130, [
        "scoreboard objectives add w303s dummy",
        "scoreboard objectives add w303t trigger",
        "execute store success score ok w303s run trigger w303t",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s", "scoreboard objectives remove w303t"])

    _add("w303_trigger_simple_inc", 131, [
        "scoreboard objectives add w303t trigger",
        "scoreboard players enable {bot} w303t",
        "trigger w303t",
    ], [("ok", "execute if score {bot} w303t matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303t"])

    _add("w303_trigger_add_val", 132, [
        "scoreboard objectives add w303t trigger",
        "scoreboard players set {bot} w303t 10",
        "scoreboard players enable {bot} w303t",
        "trigger w303t add 5",
    ], [("ok", "execute if score {bot} w303t matches 15 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303t"])

    _add("w303_trigger_set_val", 133, [
        "scoreboard objectives add w303t trigger",
        "scoreboard players enable {bot} w303t",
        "trigger w303t set 42",
    ], [("ok", "execute if score {bot} w303t matches 42 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303t"])

    _add("w303_trigger_auto_locks_after_use", 134, [
        "scoreboard objectives add w303s dummy",
        "scoreboard objectives add w303t trigger",
        "scoreboard players enable {bot} w303t",
        "trigger w303t",
        "execute store success score ok w303s run trigger w303t",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s", "scoreboard objectives remove w303t"])

    _add("w303_trigger_non_trigger_fail", 135, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run trigger w303s",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_title_title_ok", 136, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run title {bot} title \"Hello\"",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["title {bot} clear", "scoreboard objectives remove w303s"])

    _add("w303_title_subtitle_ok", 137, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run title {bot} subtitle \"Sub\"",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["title {bot} clear", "scoreboard objectives remove w303s"])

    _add("w303_title_actionbar_ok", 138, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run title {bot} actionbar \"Bar\"",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["title {bot} clear", "scoreboard objectives remove w303s"])

    _add("w303_title_times_ok", 139, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run title {bot} times 5 20 5",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["title {bot} reset", "scoreboard objectives remove w303s"])

    _add("w303_title_clear_ok", 140, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run title {bot} clear",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_title_reset_ok", 141, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run title {bot} reset",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_tellraw_ok", 142, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run tellraw {bot} {{\"text\":\"hi\"}}",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_tellraw_no_target_fail", 143, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run tellraw @a[tag=w303_none] \"hi\"",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_playsound_ok", 144, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run playsound minecraft:entity.experience_orb.pickup master {bot} {x} 85 {z}",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_stopsound_ok", 145, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run stopsound {bot} master",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_particle_ok", 146, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run particle minecraft:flame {x} 80 {z} 0 0 0 0 1 normal {bot}",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_say_ok", 147, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run say w303_ping",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_msg_ok", 148, [
        "scoreboard objectives add w303s dummy",
        "execute store result score c w303s run msg {bot} w303_dm",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_me_ok", 149, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run me waves",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 7 (150..174): Deep /give, /clear, /item 1.21.1 item components
    # =========================================================================
    _add("w303_give_custom_data_and_clear", 150, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:stick[minecraft:custom_data={{w303:1}}] 3",
        "execute store result score c w303s run clear {bot} minecraft:stick[minecraft:custom_data={{w303:1}}]",
    ], [("ok", "execute if score c w303s matches 3 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_custom_data_mismatch", 151, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:stick[minecraft:custom_data={{w303:1}}] 2",
        "execute store success score ok w303s run clear {bot} minecraft:stick[minecraft:custom_data={{w303:2}}]",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_give_unbreakable_and_clear", 152, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:diamond_sword[minecraft:unbreakable={{}}] 1",
        "execute store result score c w303s run clear {bot} minecraft:diamond_sword[minecraft:unbreakable]",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_negated_component", 153, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:diamond_sword[minecraft:unbreakable={{}}] 1",
        "give {bot} minecraft:diamond_sword 1",
        "execute store result score c w303s run clear {bot} minecraft:diamond_sword[!minecraft:unbreakable]",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_give_damage_component_clear", 154, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:iron_pickaxe[minecraft:damage=10] 1",
        "execute store result score c w303s run clear {bot} minecraft:iron_pickaxe[minecraft:damage=10]",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_damage_mismatch", 155, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:iron_pickaxe[minecraft:damage=10] 1",
        "execute store success score ok w303s run clear {bot} minecraft:iron_pickaxe[minecraft:damage=20]",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_wildcard_component", 156, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:golden_apple[minecraft:custom_data={{tag:9}}] 2",
        "give {bot} minecraft:apple 3",
        "execute store result score c w303s run clear {bot} *[minecraft:custom_data={{tag:9}}]",
    ], [("ok", "execute if score c w303s matches 2 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_item_tag_planks", 157, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:oak_planks 4",
        "give {bot} minecraft:spruce_planks 3",
        "execute store result score c w303s run clear {bot} #minecraft:planks",
    ], [("ok", "execute if score c w303s matches 7 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_dry_run_preserves", 158, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:emerald 5",
        "execute store result score dry w303s run clear {bot} minecraft:emerald 0",
        "execute store result score real w303s run clear {bot} minecraft:emerald",
    ], [("dry", "execute if score dry w303s matches 5 run seed"),
        ("real", "execute if score real w303s matches 5 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_clear_partial_leaves_rest", 159, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:diamond 10",
        "execute store result score r1 w303s run clear {bot} minecraft:diamond 4",
        "execute store result score r2 w303s run clear {bot} minecraft:diamond 0",
    ], [("r1", "execute if score r1 w303s matches 4 run seed"),
        ("r2", "execute if score r2 w303s matches 6 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_armor_head", 160, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "item replace entity {bot} armor.head with minecraft:diamond_helmet 1",
        "execute store result score c w303s run clear {bot} minecraft:diamond_helmet 0",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_armor_chest", 161, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "item replace entity {bot} armor.chest with minecraft:iron_chestplate 1",
        "execute store result score c w303s run clear {bot} minecraft:iron_chestplate 0",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_armor_legs", 162, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "item replace entity {bot} armor.legs with minecraft:golden_leggings 1",
        "execute store result score c w303s run clear {bot} minecraft:golden_leggings 0",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_armor_feet", 163, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "item replace entity {bot} armor.feet with minecraft:leather_boots 1",
        "execute store result score c w303s run clear {bot} minecraft:leather_boots 0",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_offhand", 164, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "item replace entity {bot} weapon.offhand with minecraft:shield 1",
        "execute store result score c w303s run clear {bot} minecraft:shield 0",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_enderchest", 165, [
        "scoreboard objectives add w303s dummy",
        "item replace entity {bot} enderchest.0 with minecraft:nether_star 1",
        "execute store result score c w303s run data get entity {bot} EnderItems[{{Slot:0b}}].count",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} enderchest.0 with minecraft:air", "scoreboard objectives remove w303s"])

    _add("w303_item_copy_block_to_block", 166, [
        "setblock {x} 79 {z} minecraft:chest",
        "setblock {xp2} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.0 with minecraft:gold_ingot 9",
        "item replace block {xp2} 79 {z} container.3 from block {x} 79 {z} container.0",
    ], [("ok", "execute if data block {xp2} 79 {z} Items[{{Slot:3b,id:\"minecraft:gold_ingot\",count:9}}] run seed")])

    _add("w303_item_copy_entity_to_block", 167, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:chest",
        "item replace entity {bot} hotbar.0 with minecraft:emerald 7",
        "item replace block {x} 79 {z} container.2 from entity {bot} hotbar.0",
    ], [("ok", "execute if data block {x} 79 {z} Items[{{Slot:2b,id:\"minecraft:emerald\",count:7}}] run seed")],
    cleanup_cmds=["clear {bot}"])

    _add("w303_item_copy_block_to_entity", 168, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:barrel",
        "item replace block {x} 79 {z} container.5 with minecraft:amethyst_shard 11",
        "item replace entity {bot} hotbar.4 from block {x} 79 {z} container.5",
        "execute store result score c w303s run clear {bot} minecraft:amethyst_shard 0",
    ], [("ok", "execute if score c w303s matches 11 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_item_replace_invalid_slot_chest_fail", 169, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:chest",
        "execute store success score ok w303s run item replace block {x} 79 {z} container.30 with minecraft:stone 1",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_item_replace_hopper_slot5_fail", 170, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:hopper",
        "execute store success score ok w303s run item replace block {x} 79 {z} container.5 with minecraft:stone 1",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_item_replace_hopper_slot4_ok", 171, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:hopper",
        "execute store success score ok w303s run item replace block {x} 79 {z} container.4 with minecraft:stone 1",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_item_replace_air_clears_slot", 172, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 5",
        "item replace block {x} 79 {z} container.0 with minecraft:air",
    ], [("ok", "execute unless data block {x} 79 {z} Items[{{Slot:0b}}] run seed")])

    _add("w303_give_stack_over_64_splits", 173, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:cobblestone 100",
        "execute store result score c w303s run clear {bot} minecraft:cobblestone 0",
    ], [("ok", "execute if score c w303s matches 100 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    _add("w303_give_max_stack_size_comp", 174, [
        "clear {bot}",
        "scoreboard objectives add w303s dummy",
        "give {bot} minecraft:ender_pearl[minecraft:max_stack_size=64] 32",
        "execute store result score c w303s run clear {bot} minecraft:ender_pearl 0",
    ], [("ok", "execute if score c w303s matches 32 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 8 (175..199): Deep /effect infinite, clear errors, 1.21 immunities
    # =========================================================================
    _add("w303_eff_infinite_duration", 175, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed infinite 1",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:speed\",duration:-1}}] run seed")])

    _add("w303_eff_clear_none_fail", 176, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "execute store success score ok w303s run effect clear @e[tag=w303e,limit=1]",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_clear_wrong_type_fail", 177, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 30 0",
        "execute store success score ok w303s run effect clear @e[tag=w303e,limit=1] minecraft:strength",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_clear_specific_keeps_other", 178, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 30 0",
        "effect give @e[tag=w303e,limit=1] minecraft:strength 30 0",
        "effect clear @e[tag=w303e,limit=1] minecraft:speed",
    ], [("gone", "execute unless data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:speed\"}}] run seed"),
        ("kept", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:strength\"}}] run seed")])

    _add("w303_eff_clear_all_ok", 179, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 30 0",
        "effect give @e[tag=w303e,limit=1] minecraft:jump_boost 30 0",
        "effect clear @e[tag=w303e,limit=1]",
    ], [("ok", "execute unless data entity @e[tag=w303e,limit=1] active_effects run seed")])

    _add("w303_eff_hide_particles_true", 180, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 30 0 true",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:speed\",show_particles:0b}}] run seed")])

    _add("w303_eff_hide_particles_false", 181, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 30 0 false",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:speed\"}}] unless data entity @e[tag=w303e,limit=1] active_effects[{{show_particles:0b}}] run seed")])

    _add("w303_eff_poison_zombie_immune", 182, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:poison 20 0",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_poison_spider_immune", 183, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:spider {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:poison 20 0",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_regen_zombie_immune", 184, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:regeneration 20 0",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_wither_wskeleton_immune", 185, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:wither_skeleton {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:wither 20 0",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_instant_health_harms_zombie", 186, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:instant_health 1 0",
        "execute store result score hp w303s run data get entity @e[tag=w303e,limit=1] Health",
    ], [("ok", "execute if score hp w303s matches ..19 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_instant_damage_heals_zombie", 187, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Health:10f,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:instant_damage 1 0",
        "execute store result score hp w303s run data get entity @e[tag=w303e,limit=1] Health",
    ], [("ok", "execute if score hp w303s matches 11.. run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_instant_damage_harms_pig", 188, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:instant_damage 1 0",
        "execute store result score hp w303s run data get entity @e[tag=w303e,limit=1] Health",
    ], [("ok", "execute if score hp w303s matches ..9 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_instant_health_heals_pig", 189, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Health:4f,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:instant_health 1 0",
        "execute store result score hp w303s run data get entity @e[tag=w303e,limit=1] Health",
    ], [("ok", "execute if score hp w303s matches 5.. run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_1_21_wind_charged", 190, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:wind_charged 30 0",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:wind_charged\"}}] run seed")])

    _add("w303_eff_1_21_weaving", 191, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:weaving 30 0",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:weaving\"}}] run seed")])

    _add("w303_eff_1_21_oozing", 192, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:oozing 30 0",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:oozing\"}}] run seed")])

    _add("w303_eff_1_21_infested", 193, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:infested 30 0",
    ], [("ok", "execute if data entity @e[tag=w303e,limit=1] active_effects[{{id:\"minecraft:infested\"}}] run seed")])

    _add("w303_eff_absorption_adds_hearts", 194, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:absorption 30 0",
        "execute store result score ab w303s run data get entity @e[tag=w303e,limit=1] AbsorptionAmount",
    ], [("ok", "execute if score ab w303s matches 4 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_health_boost_max_hp", 195, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:health_boost 30 0",
        "execute store result score mh w303s run attribute @e[tag=w303e,limit=1] minecraft:generic.max_health get",
    ], [("ok", "execute if score mh w303s matches 14 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_shorter_same_amp_fail", 196, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 100 1",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:speed 20 1",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_higher_amp_replaces", 197, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "effect give @e[tag=w303e,limit=1] minecraft:speed 100 0",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:speed 20 2",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_eff_armor_stand_fail", 198, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:boat {xc} 79 {zc} {{Tags:[\"w303e\"]}}",
        "execute store success score ok w303s run effect give @e[tag=w303e,limit=1] minecraft:speed 30 0",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w303e]", "scoreboard objectives remove w303s"])

    _add("w303_eff_returns_affected_count", 199, [
        "scoreboard objectives add w303s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w303e\"]}}",
        "execute store result score c w303s run effect give @e[tag=w303e] minecraft:speed 30 0",
    ], [("ok", "execute if score c w303s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 9 (200..224): Deep /gamemode, /gamerule, /time, /worldborder
    # =========================================================================
    _add("w303_gm_same_returns_zero", 200, [
        "scoreboard objectives add w303s dummy",
        "gamemode creative {bot}",
        "execute store result score c w303s run gamemode creative {bot}",
    ], [("ok", "execute if score c w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_gm_change_returns_one", 201, [
        "scoreboard objectives add w303s dummy",
        "gamemode creative {bot}",
        "execute store result score c w303s run gamemode adventure {bot}",
    ], [("ok", "execute if score c w303s matches 1 run seed")],
    cleanup_cmds=["gamemode creative {bot}", "scoreboard objectives remove w303s"])

    _add("w303_gm_spectator_selector", 202, [
        "gamemode spectator {bot}",
    ], [("ok", "execute if entity @a[name={bot},gamemode=spectator] run seed")],
    cleanup_cmds=["gamemode creative {bot}"])

    _add("w303_gr_keep_inventory_toggle", 203, [
        "scoreboard objectives add w303s dummy",
        "gamerule keepInventory true",
        "execute store result score v w303s run gamerule keepInventory",
    ], [("ok", "execute if score v w303s matches 1 run seed")],
    cleanup_cmds=["gamerule keepInventory false", "scoreboard objectives remove w303s"])

    _add("w303_gr_mob_griefing_false", 204, [
        "scoreboard objectives add w303s dummy",
        "gamerule mobGriefing false",
        "execute store result score v w303s run gamerule mobGriefing",
    ], [("ok", "execute if score v w303s matches 0 run seed")],
    cleanup_cmds=["gamerule mobGriefing true", "scoreboard objectives remove w303s"])

    _add("w303_gr_random_tick_speed", 205, [
        "scoreboard objectives add w303s dummy",
        "gamerule randomTickSpeed 7",
        "execute store result score v w303s run gamerule randomTickSpeed",
    ], [("ok", "execute if score v w303s matches 7 run seed")],
    cleanup_cmds=["gamerule randomTickSpeed 3", "scoreboard objectives remove w303s"])

    _add("w303_gr_max_entity_cramming", 206, [
        "scoreboard objectives add w303s dummy",
        "gamerule maxEntityCramming 16",
        "execute store result score v w303s run gamerule maxEntityCramming",
    ], [("ok", "execute if score v w303s matches 16 run seed")],
    cleanup_cmds=["gamerule maxEntityCramming 24", "scoreboard objectives remove w303s"])

    _add("w303_gr_spawn_radius", 207, [
        "scoreboard objectives add w303s dummy",
        "gamerule spawnRadius 5",
        "execute store result score v w303s run gamerule spawnRadius",
    ], [("ok", "execute if score v w303s matches 5 run seed")],
    cleanup_cmds=["gamerule spawnRadius 10", "scoreboard objectives remove w303s"])

    _add("w303_gr_sleeping_pct", 208, [
        "scoreboard objectives add w303s dummy",
        "gamerule playersSleepingPercentage 50",
        "execute store result score v w303s run gamerule playersSleepingPercentage",
    ], [("ok", "execute if score v w303s matches 50 run seed")],
    cleanup_cmds=["gamerule playersSleepingPercentage 100", "scoreboard objectives remove w303s"])

    _add("w303_gr_snow_accum_height", 209, [
        "scoreboard objectives add w303s dummy",
        "gamerule snowAccumulationHeight 4",
        "execute store result score v w303s run gamerule snowAccumulationHeight",
    ], [("ok", "execute if score v w303s matches 4 run seed")],
    cleanup_cmds=["gamerule snowAccumulationHeight 1", "scoreboard objectives remove w303s"])

    _add("w303_gr_cmd_mod_block_limit", 210, [
        "scoreboard objectives add w303s dummy",
        "gamerule commandModificationBlockLimit 1000",
        "execute store result score v w303s run gamerule commandModificationBlockLimit",
    ], [("ok", "execute if score v w303s matches 1000 run seed")],
    cleanup_cmds=["gamerule commandModificationBlockLimit 32768", "scoreboard objectives remove w303s"])

    _add("w303_gr_do_daylight_cycle", 211, [
        "scoreboard objectives add w303s dummy",
        "gamerule doDaylightCycle false",
        "execute store result score v w303s run gamerule doDaylightCycle",
    ], [("ok", "execute if score v w303s matches 0 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w303s"])

    _add("w303_gr_do_weather_cycle", 212, [
        "scoreboard objectives add w303s dummy",
        "gamerule doWeatherCycle false",
        "execute store result score v w303s run gamerule doWeatherCycle",
    ], [("ok", "execute if score v w303s matches 0 run seed")],
    cleanup_cmds=["gamerule doWeatherCycle true", "scoreboard objectives remove w303s"])

    _add("w303_time_set_noon", 213, [
        "scoreboard objectives add w303s dummy",
        "gamerule doDaylightCycle false",
        "time set noon",
        "execute store result score t w303s run time query daytime",
    ], [("ok", "execute if score t w303s matches 6000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w303s"])

    _add("w303_time_set_midnight", 214, [
        "scoreboard objectives add w303s dummy",
        "gamerule doDaylightCycle false",
        "time set midnight",
        "execute store result score t w303s run time query daytime",
    ], [("ok", "execute if score t w303s matches 18000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w303s"])

    _add("w303_time_set_day", 215, [
        "scoreboard objectives add w303s dummy",
        "gamerule doDaylightCycle false",
        "time set day",
        "execute store result score t w303s run time query daytime",
    ], [("ok", "execute if score t w303s matches 1000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w303s"])

    _add("w303_time_set_night", 216, [
        "scoreboard objectives add w303s dummy",
        "gamerule doDaylightCycle false",
        "time set night",
        "execute store result score t w303s run time query daytime",
    ], [("ok", "execute if score t w303s matches 13000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w303s"])

    _add("w303_time_add_1d", 217, [
        "scoreboard objectives add w303s dummy",
        "gamerule doDaylightCycle false",
        "time set 0",
        "time add 1d",
        "execute store result score d w303s run time query day",
    ], [("ok", "execute if score d w303s matches 1 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w303s"])

    _add("w303_time_query_gametime", 218, [
        "scoreboard objectives add w303s dummy",
        "execute store result score g w303s run time query gametime",
    ], [("ok", "execute if score g w303s matches 1.. run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_wb_set_and_get", 219, [
        "scoreboard objectives add w303s dummy",
        "worldborder set 500000",
        "execute store result score w w303s run worldborder get",
    ], [("ok", "execute if score w w303s matches 500000 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w303s"])

    _add("w303_wb_add_delta", 220, [
        "scoreboard objectives add w303s dummy",
        "worldborder set 500000",
        "worldborder add 1000",
        "execute store result score w w303s run worldborder get",
    ], [("ok", "execute if score w w303s matches 501000 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w303s"])

    _add("w303_wb_set_same_fail", 221, [
        "scoreboard objectives add w303s dummy",
        "worldborder set 500000",
        "execute store success score ok w303s run worldborder set 500000",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w303s"])

    _add("w303_wb_damage_amount_same_fail", 222, [
        "scoreboard objectives add w303s dummy",
        "worldborder damage amount 0.5",
        "execute store success score ok w303s run worldborder damage amount 0.5",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["worldborder damage amount 0.2", "scoreboard objectives remove w303s"])

    _add("w303_wb_warning_distance_same_fail", 223, [
        "scoreboard objectives add w303s dummy",
        "worldborder warning distance 12",
        "execute store success score ok w303s run worldborder warning distance 12",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["worldborder warning distance 5", "scoreboard objectives remove w303s"])

    _add("w303_weather_clear_ok", 224, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run weather clear 600",
    ], [("ok", "execute if score ok w303s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    # =========================================================================
    # BATCH 10 (225..249): Deep /fill, /clone, /setblock modes & errors
    # =========================================================================
    _add("w303_fill_replace_filter_block", 225, [
        "setblock {x} 79 {z} minecraft:dirt",
        "setblock {xp1} 79 {z} minecraft:stone",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:dirt",
    ], [("replaced", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ("kept", "execute if block {xp1} 79 {z} minecraft:stone run seed")])

    _add("w303_fill_replace_filter_tag", 226, [
        "setblock {x} 79 {z} minecraft:oak_planks",
        "setblock {xp1} 79 {z} minecraft:stone",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:iron_block replace #minecraft:planks",
    ], [("replaced", "execute if block {x} 79 {z} minecraft:iron_block run seed"),
        ("kept", "execute if block {xp1} 79 {z} minecraft:stone run seed")])

    _add("w303_fill_keep_only_air", 227, [
        "setblock {x} 79 {z} minecraft:diamond_block",
        "setblock {xp1} 79 {z} minecraft:air",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:emerald_block keep",
    ], [("kept", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
        ("filled", "execute if block {xp1} 79 {z} minecraft:emerald_block run seed")])

    _add("w303_fill_hollow_clears_interior", 228, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:gold_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone hollow",
    ], [("shell", "execute if block {xm1} 79 {zm1} minecraft:stone run seed"),
        ("inside_air", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w303_fill_outline_preserves_interior", 229, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:gold_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone outline",
    ], [("shell", "execute if block {xm1} 79 {zm1} minecraft:stone run seed"),
        ("inside_kept", "execute if block {x} 80 {z} minecraft:gold_block run seed")])

    _add("w303_fill_noop_fail", 230, [
        "scoreboard objectives add w303s dummy",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:stone",
        "execute store success score ok w303s run fill {x} 79 {z} {xp1} 79 {z} minecraft:stone",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_fill_returns_changed_count", 231, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "setblock {xp1} 79 {z} minecraft:dirt",
        "setblock {xp2} 79 {z} minecraft:dirt",
        "execute store result score c w303s run fill {x} 79 {z} {xp2} 79 {z} minecraft:stone",
    ], [("ok", "execute if score c w303s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_fill_destroy_drops_item", 232, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "fill {x} 79 {z} {x} 79 {z} minecraft:air destroy",
    ], [("air", "execute if block {x} 79 {z} minecraft:air run seed"),
        ("item", "execute positioned {xc} 79 {zc} if entity @e[type=minecraft:item,distance=..2] run seed")])

    _add("w303_setblock_keep_nonair_fail", 233, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score ok w303s run setblock {x} 79 {z} minecraft:gold_block keep",
    ], [("fail", "execute if score ok w303s matches 0 run seed"),
        ("kept", "execute if block {x} 79 {z} minecraft:stone run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_setblock_keep_air_ok", 234, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:air",
        "execute store success score ok w303s run setblock {x} 79 {z} minecraft:gold_block keep",
    ], [("ok", "execute if score ok w303s matches 1 run seed"),
        ("placed", "execute if block {x} 79 {z} minecraft:gold_block run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_setblock_same_replace_fail", 235, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:gold_block",
        "execute store success score ok w303s run setblock {x} 79 {z} minecraft:gold_block replace",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_setblock_destroy_drops_item", 236, [
        "setblock {x} 79 {z} minecraft:diamond_block",
        "setblock {x} 79 {z} minecraft:air destroy",
    ], [("air", "execute if block {x} 79 {z} minecraft:air run seed"),
        ("item", "execute positioned {xc} 79 {zc} if entity @e[type=minecraft:item,distance=..2] run seed")])

    _add("w303_setblock_oob_y_fail", 237, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run setblock {x} 400 {z} minecraft:stone",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_setblock_neg_oob_y_fail", 238, [
        "scoreboard objectives add w303s dummy",
        "execute store success score ok w303s run setblock {x} -100 {z} minecraft:stone",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_clone_masked_skips_air", 239, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:air",
        "setblock {x} 79 {zp2} minecraft:stone",
        "setblock {xp1} 79 {zp2} minecraft:diamond_block",
        "clone {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} masked",
    ], [("copied", "execute if block {x} 79 {zp2} minecraft:gold_block run seed"),
        ("kept", "execute if block {xp1} 79 {zp2} minecraft:diamond_block run seed")])

    _add("w303_clone_filtered_block", 240, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:iron_block",
        "clone {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} filtered minecraft:gold_block",
    ], [("copied", "execute if block {x} 79 {zp2} minecraft:gold_block run seed"),
        ("skipped", "execute if block {xp1} 79 {zp2} minecraft:air run seed")])

    _add("w303_clone_filtered_tag", 241, [
        "setblock {x} 79 {z} minecraft:birch_planks",
        "setblock {xp1} 79 {z} minecraft:stone",
        "clone {x} 79 {z} {xp1} 79 {z} {x} 79 {zp2} filtered #minecraft:planks",
    ], [("copied", "execute if block {x} 79 {zp2} minecraft:birch_planks run seed"),
        ("skipped", "execute if block {xp1} 79 {zp2} minecraft:air run seed")])

    _add("w303_clone_overlap_normal_fail", 242, [
        "scoreboard objectives add w303s dummy",
        "fill {x} 79 {z} {xp2} 79 {z} minecraft:gold_block",
        "execute store success score ok w303s run clone {x} 79 {z} {xp2} 79 {z} {xp1} 79 {z} replace normal",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_clone_overlap_force_ok", 243, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp1} 79 {z} minecraft:iron_block",
        "clone {x} 79 {z} {xp1} 79 {z} {xp1} 79 {z} replace force",
    ], [("b1", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("b2", "execute if block {xp2} 79 {z} minecraft:iron_block run seed")])

    _add("w303_clone_move_clears_source", 244, [
        "setblock {x} 79 {z} minecraft:emerald_block",
        "clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z} replace move",
    ], [("src_air", "execute if block {x} 79 {z} minecraft:air run seed"),
        ("dst_set", "execute if block {xp2} 79 {z} minecraft:emerald_block run seed")])

    _add("w303_clone_preserves_chest_nbt", 245, [
        "setblock {x} 79 {z} minecraft:chest",
        "item replace block {x} 79 {z} container.0 with minecraft:diamond 6",
        "clone {x} 79 {z} {x} 79 {z} {xp2} 79 {z}",
    ], [("ok", "execute if data block {xp2} 79 {z} Items[{{Slot:0b,id:\"minecraft:diamond\",count:6}}] run seed")])

    _add("w303_clone_returns_count", 246, [
        "scoreboard objectives add w303s dummy",
        "fill {x} 79 {z} {xp1} 79 {zp1} minecraft:gold_block",
        "execute store result score c w303s run clone {x} 79 {z} {xp1} 79 {zp1} {x} 81 {z}",
    ], [("ok", "execute if score c w303s matches 4 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_clone_oob_y_fail", 247, [
        "scoreboard objectives add w303s dummy",
        "setblock {x} 79 {z} minecraft:gold_block",
        "execute store success score ok w303s run clone {x} 79 {z} {x} 79 {z} {x} 400 {z}",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w303s"])

    _add("w303_fill_volume_limit_fail", 248, [
        "scoreboard objectives add w303s dummy",
        "gamerule commandModificationBlockLimit 5",
        "execute store success score ok w303s run fill {x} 79 {z} {xp2} 80 {z} minecraft:stone",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["gamerule commandModificationBlockLimit 32768", "scoreboard objectives remove w303s"])

    _add("w303_clone_volume_limit_fail", 249, [
        "scoreboard objectives add w303s dummy",
        "gamerule commandModificationBlockLimit 3",
        "execute store success score ok w303s run clone {x} 79 {z} {xp1} 80 {z} {x} 82 {z}",
    ], [("fail", "execute if score ok w303s matches 0 run seed")],
    cleanup_cmds=["gamerule commandModificationBlockLimit 32768", "scoreboard objectives remove w303s"])
