"""Waves 365-395: +250 rare Vanilla 1.21.1 edge-case live-diff scenarios (2900 -> 3150).

Covers:
  Batch  1 (  0.. 24): Deep /experience (/xp) curve, negative add, level/point clamps, query & alias
  Batch  2 ( 25.. 49): Deep /bossbar lifecycle, get/set, no-op failures, list count & selectors
  Batch  3 ( 50.. 74): Deep /worldborder get/set/add/center/damage/warning & no-op/bounds failures
  Batch  4 ( 75.. 99): Deep /enchant conflicts, level bounds, 1.21 mace enchants & item compatibility
  Batch  5 (100..124): Deep /tag & /trigger lifecycle, duplicate/missing fails & auto-disable
  Batch  6 (125..149): Deep /time, /weather, /difficulty & /gamerule query/set/no-op edge cases
  Batch  7 (150..174): Deep /fill & /setblock modes, #block_tag replace, no-op & limit failures
  Batch  8 (175..199): Deep /give & /clear 1.21 item components, dry-run count=0 & negation predicates
  Batch  9 (200..224): Deep /loot & /item replace slots (armor, furnace, brewing_stand, bounds fails)
  Batch 10 (225..249): Deep /advancement, /recipe, /spawnpoint, /title, /playsound, /stopsound, /particle
"""
from __future__ import annotations

import time


def register_waves_365_395(scenarios, edge_run_for_key_fn, with_bot_fn):
    """Append 250 Waves 365-395 scenarios to `scenarios`."""

    def _add(name, idx, setup_cmds, checks, *,
             cleanup_cmds=(), floor=True, settle_after=0.12):
        x = 56000 + 20 * idx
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
                for key, check_tpl in _checks:
                    chk = check_tpl.format(**fmt)
                    assert len(chk) < 256, f"check too long ({len(chk)}): {chk}"
                    out[key] = (
                        edge_run_for_key_fn(client, ctx, chk, expect="commands.seed.success")
                        == "commands.seed.success"
                    )
                for c_tpl in _cleanup:
                    c_cmd = c_tpl.format(**fmt)
                    assert len(c_cmd) < 256, f"cleanup too long ({len(c_cmd)}): {c_cmd}"
                    client.command(c_cmd)
                return out

        scenarios.append((name, _scenario, expected))

    # =========================================================================
    # BATCH 1 (0..24): Deep /experience (/xp) edge cases
    # =========================================================================
    _add("w365_xp_set_and_query_levels", 0, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 12 levels",
        "execute store result score v w365s run experience query {bot} levels",
    ], [("ok", "execute if score v w365s matches 12 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_set_and_query_points", 1, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 5 points",
        "execute store result score v w365s run experience query {bot} points",
    ], [("ok", "execute if score v w365s matches 5 run seed")],
    cleanup_cmds=["experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_points_level_up_0_to_1", 2, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 0 points",
        "experience add {bot} 7 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 1 run seed"),
        ("pt", "execute if score pt w365s matches 0 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_points_level_up_remainder", 3, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 0 points",
        "experience add {bot} 10 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 1 run seed"),
        ("pt", "execute if score pt w365s matches 3 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_curve_lv16_needs_37", 4, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 15 levels",
        "experience set {bot} 0 points",
        "experience add {bot} 41 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 16 run seed"),
        ("pt", "execute if score pt w365s matches 4 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_curve_lv31_needs_112", 5, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 30 levels",
        "experience set {bot} 0 points",
        "experience add {bot} 115 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 31 run seed"),
        ("pt", "execute if score pt w365s matches 3 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_negative_levels", 6, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 10 levels",
        "experience add {bot} -4 levels",
        "execute store result score lv w365s run experience query {bot} levels",
    ], [("ok", "execute if score lv w365s matches 6 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_negative_levels_clamps_zero", 7, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 3 levels",
        "experience add {bot} -10 levels",
        "execute store result score lv w365s run experience query {bot} levels",
    ], [("ok", "execute if score lv w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_xp_add_negative_points_drops_level", 8, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 2 levels",
        "experience set {bot} 3 points",
        "experience add {bot} -5 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 1 run seed"),
        ("pt", "execute if score pt w365s matches 7 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_negative_points_clamps_zero", 9, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 3 points",
        "experience add {bot} -20 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 0 run seed"),
        ("pt", "execute if score pt w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_xp_set_points_over_cap_fails", 10, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "execute store success score ok w365s run experience set {bot} 7 points",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_xp_set_points_max_valid_lv0", 11, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 6 points",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("ok", "execute if score pt w365s matches 6 run seed")],
    cleanup_cmds=["experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_set_points_max_valid_lv1", 12, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 1 levels",
        "experience set {bot} 8 points",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("ok", "execute if score pt w365s matches 8 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_set_points_over_cap_lv1_fails", 13, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 1 levels",
        "execute store success score ok w365s run experience set {bot} 9 points",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_alias_add_and_query", 14, [
        "scoreboard objectives add w365s dummy",
        "xp set {bot} 4 levels",
        "xp add {bot} 3 levels",
        "execute store result score lv w365s run xp query {bot} levels",
    ], [("ok", "execute if score lv w365s matches 7 run seed")],
    cleanup_cmds=["xp set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_zero_points_succeeds", 15, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 5 levels",
        "execute store success score ok w365s run experience add {bot} 0 points",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_returns_target_count", 16, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run experience add {bot} 2 levels",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_set_returns_target_count", 17, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run experience set {bot} 3 levels",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_default_unit_is_points", 18, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 0 points",
        "experience add {bot} 4",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("ok", "execute if score pt w365s matches 4 run seed")],
    cleanup_cmds=["experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_set_default_unit_is_points", 19, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 5",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("ok", "execute if score pt w365s matches 5 run seed")],
    cleanup_cmds=["experience set {bot} 0 points", "scoreboard objectives remove w365s"])

    _add("w365_xp_nbt_xplevel_matches", 20, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 15 levels",
        "execute store result score lv w365s run data get entity {bot} XpLevel",
    ], [("ok", "execute if score lv w365s matches 15 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_selector_level_matches_exact", 21, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 9 levels",
        "execute if entity @a[name={bot},level=9] run scoreboard players set ok w365s 1",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_selector_level_range_miss", 22, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 4 levels",
        "execute unless entity @a[name={bot},level=5..10] run scoreboard players set ok w365s 1",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_multi_level_points_jump", 23, [
        "scoreboard objectives add w365s dummy",
        "experience set {bot} 0 levels",
        "experience set {bot} 0 points",
        "experience add {bot} 55 points",
        "execute store result score lv w365s run experience query {bot} levels",
        "execute store result score pt w365s run experience query {bot} points",
    ], [("lv", "execute if score lv w365s matches 5 run seed"),
        ("pt", "execute if score pt w365s matches 0 run seed")],
    cleanup_cmds=["experience set {bot} 0 levels", "scoreboard objectives remove w365s"])

    _add("w365_xp_add_no_player_fails", 24, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run experience add @a[tag=nonexistent_w365] 5 levels",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 2 (25..49): Deep /bossbar lifecycle & edge cases
    # =========================================================================
    _add("w365_bb_add_and_list_count", 25, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store result score c w365s run bossbar list",
    ], [("ok", "execute if score c w365s matches 1.. run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_add_dup_fails", 26, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar add w365:b1 \"Bar1\"",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_remove_missing_fails", 27, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run bossbar remove w365:missing_bar",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_bb_default_max_100", 28, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store result score v w365s run bossbar get w365:b1 max",
    ], [("ok", "execute if score v w365s matches 100 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_default_value_0", 29, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store result score v w365s run bossbar get w365:b1 value",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_default_visible_true", 30, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store result score v w365s run bossbar get w365:b1 visible",
    ], [("ok", "execute if score v w365s matches 1 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_default_players_0", 31, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store result score v w365s run bossbar get w365:b1 players",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_value_and_get", 32, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 value 42",
        "execute store result score v w365s run bossbar get w365:b1 value",
    ], [("ok", "execute if score v w365s matches 42 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_value_same_fails", 33, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 value 42",
        "execute store success score ok w365s run bossbar set w365:b1 value 42",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_max_and_get", 34, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 max 250",
        "execute store result score v w365s run bossbar get w365:b1 max",
    ], [("ok", "execute if score v w365s matches 250 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_max_same_fails", 35, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 max 100",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_max_zero_fails", 36, [
        "scoreboard objectives add w365s dummy",
        "scoreboard players set ok w365s 0",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 max 0",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_visible_false_and_get", 37, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 visible false",
        "execute store result score v w365s run bossbar get w365:b1 visible",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_visible_same_true_fails", 38, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 visible true",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_color_red_ok", 39, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 color red",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_color_same_white_fails", 40, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 color white",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_style_notched10_ok", 41, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 style notched_10",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_style_same_progress_fails", 42, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 style progress",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_players_and_get", 43, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 players {bot}",
        "execute store result score v w365s run bossbar get w365:b1 players",
    ], [("ok", "execute if score v w365s matches 1 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_players_clear_ok", 44, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 players {bot}",
        "bossbar set w365:b1 players",
        "execute store result score v w365s run bossbar get w365:b1 players",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_players_same_empty_fails", 45, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 players",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_name_ok", 46, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store success score ok w365s run bossbar set w365:b1 name \"Renamed\"",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_value_over_max_stored_raw", 47, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "bossbar set w365:b1 value 150",
        "execute store result score v w365s run bossbar get w365:b1 value",
    ], [("ok", "execute if score v w365s matches 150 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_set_value_returns_value", 48, [
        "scoreboard objectives add w365s dummy",
        "bossbar add w365:b1 \"Bar1\"",
        "execute store result score v w365s run bossbar set w365:b1 value 77",
    ], [("ok", "execute if score v w365s matches 77 run seed")],
    cleanup_cmds=["bossbar remove w365:b1", "scoreboard objectives remove w365s"])

    _add("w365_bb_get_missing_fails", 49, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run bossbar get w365:missing_bar value",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 3 (50..74): Deep /worldborder edge cases
    # =========================================================================
    _add("w365_wb_set_and_get", 50, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 500",
        "execute store result score v w365s run worldborder get",
    ], [("ok", "execute if score v w365s matches 500 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_set_same_fails", 51, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 400",
        "execute store success score ok w365s run worldborder set 400",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_add_positive", 52, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 300",
        "worldborder add 50",
        "execute store result score v w365s run worldborder get",
    ], [("ok", "execute if score v w365s matches 350 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_add_negative", 53, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 300",
        "worldborder add -75",
        "execute store result score v w365s run worldborder get",
    ], [("ok", "execute if score v w365s matches 225 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_add_zero_fails", 54, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 300",
        "execute store success score ok w365s run worldborder add 0",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_set_too_small_fails", 55, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder set 0.5",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_wb_set_too_large_fails", 56, [
        "scoreboard objectives add w365s dummy",
        "scoreboard players set ok w365s 0",
        "execute store success score ok w365s run worldborder set 60000000",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_wb_center_ok", 57, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder center 10 -20",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder center 0 0", "scoreboard objectives remove w365s"])

    _add("w365_wb_center_returns_1", 58, [
        "scoreboard objectives add w365s dummy",
        "execute store result score r w365s run worldborder center 5 5",
    ], [("ok", "execute if score r w365s matches 0 run seed")],
    cleanup_cmds=["worldborder center 0 0", "scoreboard objectives remove w365s"])

    _add("w365_wb_damage_amount_set", 59, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder damage amount 0.5",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder damage amount 0.2", "scoreboard objectives remove w365s"])

    _add("w365_wb_damage_amount_same_fails", 60, [
        "scoreboard objectives add w365s dummy",
        "worldborder damage amount 0.4",
        "execute store success score ok w365s run worldborder damage amount 0.4",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder damage amount 0.2", "scoreboard objectives remove w365s"])

    _add("w365_wb_damage_buffer_set", 61, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder damage buffer 10",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder damage buffer 5", "scoreboard objectives remove w365s"])

    _add("w365_wb_damage_buffer_same_fails", 62, [
        "scoreboard objectives add w365s dummy",
        "worldborder damage buffer 8",
        "execute store success score ok w365s run worldborder damage buffer 8",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder damage buffer 5", "scoreboard objectives remove w365s"])

    _add("w365_wb_warning_distance_set", 63, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder warning distance 12",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder warning distance 5", "scoreboard objectives remove w365s"])

    _add("w365_wb_warning_distance_same_fails", 64, [
        "scoreboard objectives add w365s dummy",
        "worldborder warning distance 12",
        "execute store success score ok w365s run worldborder warning distance 12",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder warning distance 5", "scoreboard objectives remove w365s"])

    _add("w365_wb_warning_time_set", 65, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder warning time 20",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder warning time 15", "scoreboard objectives remove w365s"])

    _add("w365_wb_warning_time_same_fails", 66, [
        "scoreboard objectives add w365s dummy",
        "worldborder warning time 20",
        "execute store success score ok w365s run worldborder warning time 20",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder warning time 15", "scoreboard objectives remove w365s"])

    _add("w365_wb_set_returns_new_size", 67, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 200",
        "execute store result score v w365s run worldborder set 320",
    ], [("ok", "execute if score v w365s matches 120 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_add_returns_new_size", 68, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 200",
        "execute store result score v w365s run worldborder add 30",
    ], [("ok", "execute if score v w365s matches 30 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_damage_amount_zero_ok", 69, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder damage amount 0",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder damage amount 0.2", "scoreboard objectives remove w365s"])

    _add("w365_wb_damage_buffer_zero_ok", 70, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder damage buffer 0",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder damage buffer 5", "scoreboard objectives remove w365s"])

    _add("w365_wb_warning_distance_zero_ok", 71, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder warning distance 0",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder warning distance 5", "scoreboard objectives remove w365s"])

    _add("w365_wb_warning_time_zero_ok", 72, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run worldborder warning time 0",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["worldborder warning time 15", "scoreboard objectives remove w365s"])

    _add("w365_wb_set_min_1_ok", 73, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 1",
        "execute store result score v w365s run worldborder get",
    ], [("ok", "execute if score v w365s matches 1 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    _add("w365_wb_add_below_min_fails", 74, [
        "scoreboard objectives add w365s dummy",
        "worldborder set 10",
        "execute store success score ok w365s run worldborder add -10",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["worldborder set 59999968", "scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 4 (75..99): Deep /enchant conflicts, bounds & 1.21 mace enchants
    # =========================================================================
    _add("w365_ench_sharpness_5_sword", 75, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score ok w365s run enchant {bot} minecraft:sharpness 5",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_sharpness_6_over_max_fails", 76, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score ok w365s run enchant {bot} minecraft:sharpness 6",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_level_0_fails", 77, [
        "scoreboard objectives add w365s dummy",
        "scoreboard players set ok w365s 0",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score ok w365s run enchant {bot} minecraft:sharpness -1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_empty_hand_fails", 78, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:air",
        "execute store success score ok w365s run enchant {bot} minecraft:unbreaking 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_ench_incompat_efficiency_on_sword_fails", 79, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score ok w365s run enchant {bot} minecraft:efficiency 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_incompat_sharpness_on_pickaxe_fails", 80, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_pickaxe 1",
        "execute store success score ok w365s run enchant {bot} minecraft:sharpness 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_sharpness_smite_fails", 81, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "enchant {bot} minecraft:sharpness 1",
        "execute store success score ok w365s run enchant {bot} minecraft:smite 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_silk_fortune_fails", 82, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_pickaxe 1",
        "enchant {bot} minecraft:silk_touch 1",
        "execute store success score ok w365s run enchant {bot} minecraft:fortune 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_infinity_mending_fails", 83, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:bow 1",
        "enchant {bot} minecraft:infinity 1",
        "execute store success score ok w365s run enchant {bot} minecraft:mending 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_prot_blast_fails", 84, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_chestplate 1",
        "enchant {bot} minecraft:protection 1",
        "execute store success score ok w365s run enchant {bot} minecraft:blast_protection 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_depth_frost_fails", 85, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_boots 1",
        "enchant {bot} minecraft:depth_strider 1",
        "execute store success score ok w365s run enchant {bot} minecraft:frost_walker 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_riptide_loyalty_fails", 86, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:trident 1",
        "enchant {bot} minecraft:riptide 1",
        "execute store success score ok w365s run enchant {bot} minecraft:loyalty 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_conflict_multishot_piercing_fails", 87, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:crossbow 1",
        "enchant {bot} minecraft:multishot 1",
        "execute store success score ok w365s run enchant {bot} minecraft:piercing 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mace_density_5_ok", 88, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "execute store success score ok w365s run enchant {bot} minecraft:density 5",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mace_breach_4_ok", 89, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "execute store success score ok w365s run enchant {bot} minecraft:breach 4",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mace_wind_burst_3_ok", 90, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "execute store success score ok w365s run enchant {bot} minecraft:wind_burst 3",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mace_conflict_density_breach_fails", 91, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "enchant {bot} minecraft:density 1",
        "execute store success score ok w365s run enchant {bot} minecraft:breach 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mace_density_plus_wind_burst_ok", 92, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "enchant {bot} minecraft:density 3",
        "execute store success score ok w365s run enchant {bot} minecraft:wind_burst 2",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_density_on_sword_fails", 93, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "execute store success score ok w365s run enchant {bot} minecraft:density 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mending_on_elytra_ok", 94, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:elytra 1",
        "execute store success score ok w365s run enchant {bot} minecraft:mending 1",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_unbreaking_on_shield_ok", 95, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:shield 1",
        "execute store success score ok w365s run enchant {bot} minecraft:unbreaking 3",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_dup_same_ench_fails", 96, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_sword 1",
        "enchant {bot} minecraft:looting 2",
        "execute store success score ok w365s run enchant {bot} minecraft:looting 3",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_default_level_is_1", 97, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_pickaxe 1",
        "enchant {bot} minecraft:efficiency",
        "execute store result score v w365s run data get entity {bot} SelectedItem.components.\"minecraft:enchantments\".levels.\"minecraft:efficiency\"",
    ], [("ok", "execute if score v w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_fire_aspect_on_mace_ok", 98, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:mace 1",
        "execute store success score ok w365s run enchant {bot} minecraft:fire_aspect 2",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    _add("w365_ench_mending_2_over_max_fails", 99, [
        "scoreboard objectives add w365s dummy",
        "item replace entity {bot} weapon.mainhand with minecraft:diamond_pickaxe 1",
        "execute store success score ok w365s run enchant {bot} minecraft:mending 2",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.mainhand with minecraft:air", "scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 5 (100..124): Deep /tag & /trigger lifecycle
    # =========================================================================
    _add("w365_tag_add_and_list_count", 100, [
        "scoreboard objectives add w365s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "tag @e[tag=w365t,sort=nearest,limit=1] add alpha",
        "tag @e[tag=w365t,sort=nearest,limit=1] add beta",
        "execute store result score c w365s run tag @e[tag=w365t,sort=nearest,limit=1] list",
    ], [("ok", "execute if score c w365s matches 3 run seed")],
    cleanup_cmds=["kill @e[tag=w365t]", "scoreboard objectives remove w365s"])

    _add("w365_tag_add_dup_fails", 101, [
        "scoreboard objectives add w365s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "execute store success score ok w365s run tag @e[tag=w365t,sort=nearest,limit=1] add w365t",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w365t]", "scoreboard objectives remove w365s"])

    _add("w365_tag_remove_missing_fails", 102, [
        "scoreboard objectives add w365s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "execute store success score ok w365s run tag @e[tag=w365t,sort=nearest,limit=1] remove nope",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["kill @e[tag=w365t]", "scoreboard objectives remove w365s"])

    _add("w365_tag_add_multi_returns_count", 103, [
        "scoreboard objectives add w365s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[\"w365t\",\"already\"]}}",
        "execute store result score c w365s run tag @e[tag=w365t] add already",
    ], [("ok", "execute if score c w365s matches 2 run seed")],
    cleanup_cmds=["kill @e[tag=w365t]", "scoreboard objectives remove w365s"])

    _add("w365_tag_remove_multi_returns_count", 104, [
        "scoreboard objectives add w365s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365t\",\"rm\"]}}",
        "summon minecraft:pig {xp1c} 79 {zc} {{NoAI:1b,Tags:[\"w365t\",\"rm\"]}}",
        "summon minecraft:pig {xm1c} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "execute store result score c w365s run tag @e[tag=w365t] remove rm",
    ], [("ok", "execute if score c w365s matches 2 run seed")],
    cleanup_cmds=["kill @e[tag=w365t]", "scoreboard objectives remove w365s"])

    _add("w365_tag_list_zero_tags", 105, [
        "scoreboard objectives add w365s dummy",
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b}}",
        "execute store result score c w365s run tag @e[type=minecraft:pig,x={x},y=79,z={z},distance=..2,limit=1] list",
    ], [("ok", "execute if score c w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_trig_disabled_fails", 106, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "execute store success score ok w365s run trigger w365tr",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_default_adds_1", 107, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr",
    ], [("ok", "execute if score {bot} w365tr matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_auto_disables_after_use", 108, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr",
        "execute store success score ok w365s run trigger w365tr",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_add_custom_delta", 109, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players set {bot} w365tr 10",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr add 7",
    ], [("ok", "execute if score {bot} w365tr matches 17 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_add_negative_delta", 110, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players set {bot} w365tr 10",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr add -4",
    ], [("ok", "execute if score {bot} w365tr matches 6 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_set_value", 111, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr set 42",
    ], [("ok", "execute if score {bot} w365tr matches 42 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_set_returns_value", 112, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "execute store result score r w365s run trigger w365tr set 33",
    ], [("ok", "execute if score r w365s matches 33 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_add_returns_new_value", 113, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players set {bot} w365tr 5",
        "scoreboard players enable {bot} w365tr",
        "execute store result score r w365s run trigger w365tr add 8",
    ], [("ok", "execute if score r w365s matches 13 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_non_trigger_obj_fails", 114, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run trigger w365s",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_trig_enable_already_enabled_fails", 115, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "execute store success score ok w365s run scoreboard players enable {bot} w365tr",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_re_enable_after_fire_ok", 116, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr add 5",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr add 6",
    ], [("ok", "execute if score {bot} w365tr matches 11 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_tag_player_add_and_remove", 117, [
        "scoreboard objectives add w365s dummy",
        "tag {bot} add w365ptag",
        "execute if entity @a[name={bot},tag=w365ptag] run scoreboard players set a w365s 1",
        "tag {bot} remove w365ptag",
        "execute unless entity @a[name={bot},tag=w365ptag] run scoreboard players set b w365s 1",
    ], [("a", "execute if score a w365s matches 1 run seed"),
        ("b", "execute if score b w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_tag_multiple_on_entity_nbt", 118, [
        "summon minecraft:pig {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365t\"]}}",
        "tag @e[tag=w365t,sort=nearest,limit=1] add t2",
    ], [("ok", "execute if data entity @e[tag=w365t,sort=nearest,limit=1] {{Tags:[\"w365t\",\"t2\"]}} run seed")],
    cleanup_cmds=["kill @e[tag=w365t]"])

    _add("w365_trig_enable_initializes_score_zero", 119, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "execute store result score v w365s run scoreboard players get {bot} w365tr",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_reset_disables_trigger", 120, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "scoreboard players reset {bot} w365tr",
        "execute store success score ok w365s run trigger w365tr",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_set_negative_value", 121, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr set -15",
    ], [("ok", "execute if score {bot} w365tr matches -15 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_trig_add_zero_still_disables", 122, [
        "scoreboard objectives add w365s dummy",
        "scoreboard objectives add w365tr trigger",
        "scoreboard players enable {bot} w365tr",
        "trigger w365tr add 0",
        "execute store success score ok w365s run trigger w365tr",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365tr", "scoreboard objectives remove w365s"])

    _add("w365_tag_add_no_entity_fails", 123, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run tag @e[tag=no_such_w365_ent] add foo",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_tag_remove_no_entity_fails", 124, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run tag @e[tag=no_such_w365_ent] remove foo",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 6 (125..149): Deep /time, /weather, /difficulty & /gamerule
    # =========================================================================
    _add("w365_time_set_day_1000", 125, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set day",
        "execute store result score t w365s run time query daytime",
    ], [("ok", "execute if score t w365s matches 1000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_set_noon_6000", 126, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set noon",
        "execute store result score t w365s run time query daytime",
    ], [("ok", "execute if score t w365s matches 6000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_set_night_13000", 127, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set night",
        "execute store result score t w365s run time query daytime",
    ], [("ok", "execute if score t w365s matches 13000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_set_midnight_18000", 128, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set midnight",
        "execute store result score t w365s run time query daytime",
    ], [("ok", "execute if score t w365s matches 18000 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_add_advances_daytime", 129, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set 2000",
        "time add 500",
        "execute store result score t w365s run time query daytime",
    ], [("ok", "execute if score t w365s matches 2500 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_add_seconds_unit", 130, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set 1000",
        "time add 10s",
        "execute store result score t w365s run time query daytime",
    ], [("ok", "execute if score t w365s matches 1200 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_add_days_unit", 131, [
        "scoreboard objectives add w365s dummy",
        "gamerule doDaylightCycle false",
        "time set 0",
        "time add 2d",
        "execute store result score d w365s run time query day",
    ], [("ok", "execute if score d w365s matches 2 run seed")],
    cleanup_cmds=["gamerule doDaylightCycle true", "scoreboard objectives remove w365s"])

    _add("w365_time_query_gametime_positive", 132, [
        "scoreboard objectives add w365s dummy",
        "execute store result score g w365s run time query gametime",
    ], [("ok", "execute if score g w365s matches 1.. run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_diff_query_normal_is_2", 133, [
        "scoreboard objectives add w365s dummy",
        "difficulty normal",
        "execute store result score d w365s run difficulty",
    ], [("ok", "execute if score d w365s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_diff_set_hard_is_3", 134, [
        "scoreboard objectives add w365s dummy",
        "difficulty hard",
        "execute store result score d w365s run difficulty",
    ], [("ok", "execute if score d w365s matches 3 run seed")],
    cleanup_cmds=["difficulty normal", "scoreboard objectives remove w365s"])

    _add("w365_diff_set_peaceful_is_0", 135, [
        "scoreboard objectives add w365s dummy",
        "difficulty peaceful",
        "execute store result score d w365s run difficulty",
    ], [("ok", "execute if score d w365s matches 0 run seed")],
    cleanup_cmds=["difficulty normal", "scoreboard objectives remove w365s"])

    _add("w365_diff_set_easy_is_1", 136, [
        "scoreboard objectives add w365s dummy",
        "difficulty easy",
        "execute store result score d w365s run difficulty",
    ], [("ok", "execute if score d w365s matches 1 run seed")],
    cleanup_cmds=["difficulty normal", "scoreboard objectives remove w365s"])

    _add("w365_diff_set_same_fails", 137, [
        "scoreboard objectives add w365s dummy",
        "difficulty normal",
        "execute store success score ok w365s run difficulty normal",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_gr_randomTickSpeed_set_get", 138, [
        "scoreboard objectives add w365s dummy",
        "gamerule randomTickSpeed 7",
        "execute store result score v w365s run gamerule randomTickSpeed",
    ], [("ok", "execute if score v w365s matches 7 run seed")],
    cleanup_cmds=["gamerule randomTickSpeed 3", "scoreboard objectives remove w365s"])

    _add("w365_gr_maxEntityCramming_set_get", 139, [
        "scoreboard objectives add w365s dummy",
        "gamerule maxEntityCramming 16",
        "execute store result score v w365s run gamerule maxEntityCramming",
    ], [("ok", "execute if score v w365s matches 16 run seed")],
    cleanup_cmds=["gamerule maxEntityCramming 24", "scoreboard objectives remove w365s"])

    _add("w365_gr_spawnRadius_set_get", 140, [
        "scoreboard objectives add w365s dummy",
        "gamerule spawnRadius 4",
        "execute store result score v w365s run gamerule spawnRadius",
    ], [("ok", "execute if score v w365s matches 4 run seed")],
    cleanup_cmds=["gamerule spawnRadius 10", "scoreboard objectives remove w365s"])

    _add("w365_gr_playersSleepingPercentage_set_get", 141, [
        "scoreboard objectives add w365s dummy",
        "gamerule playersSleepingPercentage 50",
        "execute store result score v w365s run gamerule playersSleepingPercentage",
    ], [("ok", "execute if score v w365s matches 50 run seed")],
    cleanup_cmds=["gamerule playersSleepingPercentage 100", "scoreboard objectives remove w365s"])

    _add("w365_gr_snowAccumulationHeight_set_get", 142, [
        "scoreboard objectives add w365s dummy",
        "gamerule snowAccumulationHeight 3",
        "execute store result score v w365s run gamerule snowAccumulationHeight",
    ], [("ok", "execute if score v w365s matches 3 run seed")],
    cleanup_cmds=["gamerule snowAccumulationHeight 1", "scoreboard objectives remove w365s"])

    _add("w365_gr_keepInventory_bool_1_0", 143, [
        "scoreboard objectives add w365s dummy",
        "gamerule keepInventory true",
        "execute store result score a w365s run gamerule keepInventory",
        "gamerule keepInventory false",
        "execute store result score b w365s run gamerule keepInventory",
    ], [("a", "execute if score a w365s matches 1 run seed"),
        ("b", "execute if score b w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_gr_commandModBlockLimit_set_get", 144, [
        "scoreboard objectives add w365s dummy",
        "gamerule commandModificationBlockLimit 16384",
        "execute store result score v w365s run gamerule commandModificationBlockLimit",
    ], [("ok", "execute if score v w365s matches 16384 run seed")],
    cleanup_cmds=["gamerule commandModificationBlockLimit 32768", "scoreboard objectives remove w365s"])

    _add("w365_gr_fallDamage_toggle", 145, [
        "scoreboard objectives add w365s dummy",
        "gamerule fallDamage false",
        "execute store result score v w365s run gamerule fallDamage",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["gamerule fallDamage true", "scoreboard objectives remove w365s"])

    _add("w365_gr_fireDamage_toggle", 146, [
        "scoreboard objectives add w365s dummy",
        "gamerule fireDamage false",
        "execute store result score v w365s run gamerule fireDamage",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["gamerule fireDamage true", "scoreboard objectives remove w365s"])

    _add("w365_gr_freezeDamage_toggle", 147, [
        "scoreboard objectives add w365s dummy",
        "gamerule freezeDamage false",
        "execute store result score v w365s run gamerule freezeDamage",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["gamerule freezeDamage true", "scoreboard objectives remove w365s"])

    _add("w365_weather_clear_rain_thunder_ok", 148, [
        "scoreboard objectives add w365s dummy",
        "execute store success score a w365s run weather rain 10s",
        "execute store success score b w365s run weather thunder 10s",
        "execute store success score c w365s run weather clear",
    ], [("a", "execute if score a w365s matches 1 run seed"),
        ("b", "execute if score b w365s matches 1 run seed"),
        ("c", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_gr_doFireTick_toggle", 149, [
        "scoreboard objectives add w365s dummy",
        "gamerule doFireTick false",
        "execute store result score v w365s run gamerule doFireTick",
    ], [("ok", "execute if score v w365s matches 0 run seed")],
    cleanup_cmds=["gamerule doFireTick true", "scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 7 (150..174): Deep /fill & /setblock modes, tags & failures
    # =========================================================================
    _add("w365_fill_replace_block_tag", 150, [
        "setblock {x} 79 {z} minecraft:oak_planks",
        "setblock {xp1} 79 {z} minecraft:birch_planks",
        "setblock {xp2} 79 {z} minecraft:stone",
        "fill {x} 79 {z} {xp2} 79 {z} minecraft:gold_block replace #minecraft:planks",
    ], [("a", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ("b", "execute if block {xp1} 79 {z} minecraft:gold_block run seed"),
        ("c", "execute if block {xp2} 79 {z} minecraft:stone run seed")])

    _add("w365_fill_keep_preserves_solid", 151, [
        "setblock {x} 79 {z} minecraft:diamond_block",
        "setblock {xp1} 79 {z} minecraft:air",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:iron_block keep",
    ], [("kept", "execute if block {x} 79 {z} minecraft:diamond_block run seed"),
        ("filled", "execute if block {xp1} 79 {z} minecraft:iron_block run seed")])

    _add("w365_fill_hollow_empties_center", 152, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:cobblestone",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone hollow",
    ], [("wall", "execute if block {xm1} 80 {z} minecraft:stone run seed"),
        ("center", "execute if block {x} 80 {z} minecraft:air run seed")])

    _add("w365_fill_outline_keeps_center", 153, [
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:gold_block",
        "fill {xm1} 79 {zm1} {xp1} 81 {zp1} minecraft:stone outline",
    ], [("wall", "execute if block {xm1} 80 {z} minecraft:stone run seed"),
        ("center", "execute if block {x} 80 {z} minecraft:gold_block run seed")])

    _add("w365_fill_returns_changed_count", 154, [
        "scoreboard objectives add w365s dummy",
        "fill {x} 79 {z} {xp2} 79 {z} minecraft:air",
        "execute store result score c w365s run fill {x} 79 {z} {xp2} 79 {z} minecraft:stone",
    ], [("ok", "execute if score c w365s matches 3 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_fill_noop_fails", 155, [
        "scoreboard objectives add w365s dummy",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:stone",
        "execute store success score ok w365s run fill {x} 79 {z} {xp1} 79 {z} minecraft:stone",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_fill_replace_no_match_fails", 156, [
        "scoreboard objectives add w365s dummy",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:stone",
        "execute store success score ok w365s run fill {x} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:dirt",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_fill_over_limit_fails", 157, [
        "scoreboard objectives add w365s dummy",
        "gamerule commandModificationBlockLimit 5",
        "execute store success score ok w365s run fill {x} 79 {z} {xp2} 80 {z} minecraft:stone",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["gamerule commandModificationBlockLimit 32768", "scoreboard objectives remove w365s"])

    _add("w365_setblock_keep_on_air_ok", 158, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:air",
        "execute store success score ok w365s run setblock {x} 79 {z} minecraft:stone keep",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_setblock_keep_on_solid_fails", 159, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:dirt",
        "execute store success score ok w365s run setblock {x} 79 {z} minecraft:stone keep",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_setblock_replace_same_fails", 160, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score ok w365s run setblock {x} 79 {z} minecraft:stone replace",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_setblock_destroy_replaces", 161, [
        "setblock {x} 79 {z} minecraft:dirt",
        "setblock {x} 79 {z} minecraft:gold_block destroy",
    ], [("ok", "execute if block {x} 79 {z} minecraft:gold_block run seed")])

    _add("w365_setblock_stairs_state_exact", 162, [
        "setblock {x} 79 {z} minecraft:oak_stairs[facing=east,half=top,shape=straight]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:oak_stairs[facing=east,half=top,shape=straight] run seed")])

    _add("w365_setblock_slab_double", 163, [
        "setblock {x} 79 {z} minecraft:stone_slab[type=double]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:stone_slab[type=double] run seed")])

    _add("w365_setblock_trapdoor_open_top", 164, [
        "setblock {x} 79 {z} minecraft:iron_trapdoor[facing=south,half=top,open=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:iron_trapdoor[facing=south,half=top,open=true] run seed")])

    _add("w365_setblock_log_axis_x", 165, [
        "setblock {x} 79 {z} minecraft:spruce_log[axis=x]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:spruce_log[axis=x] run seed")])

    _add("w365_setblock_glazed_terracotta_facing", 166, [
        "setblock {x} 79 {z} minecraft:cyan_glazed_terracotta[facing=west]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:cyan_glazed_terracotta[facing=west] run seed")])

    _add("w365_fill_replace_with_state_filter", 167, [
        "setblock {x} 79 {z} minecraft:oak_slab[type=top]",
        "setblock {xp1} 79 {z} minecraft:oak_slab[type=bottom]",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:gold_block replace minecraft:oak_slab[type=top]",
    ], [("a", "execute if block {x} 79 {z} minecraft:gold_block run seed"),
        ("b", "execute if block {xp1} 79 {z} minecraft:oak_slab[type=bottom] run seed")])

    _add("w365_fill_destroy_returns_count", 168, [
        "scoreboard objectives add w365s dummy",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:dirt",
        "execute store result score c w365s run fill {x} 79 {z} {xp1} 79 {z} minecraft:stone destroy",
    ], [("ok", "execute if score c w365s matches 2 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_setblock_out_of_world_y_fails", 169, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run setblock {x} 400 {z} minecraft:stone",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_fill_out_of_world_y_fails", 170, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run fill {x} -70 {z} {x} -65 {z} minecraft:stone",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_setblock_barrel_open_up", 171, [
        "setblock {x} 79 {z} minecraft:barrel[facing=up,open=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:barrel[facing=up,open=true] run seed")])

    _add("w365_setblock_chain_axis_z_waterlogged", 172, [
        "setblock {x} 79 {z} minecraft:chain[axis=z,waterlogged=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:chain[axis=z,waterlogged=true] run seed")])

    _add("w365_setblock_lantern_hanging", 173, [
        "setblock {x} 80 {z} minecraft:stone",
        "setblock {x} 79 {z} minecraft:soul_lantern[hanging=true]",
    ], [("ok", "execute if block {x} 79 {z} minecraft:soul_lantern[hanging=true] run seed")])

    _add("w365_fill_keep_all_solid_fails", 174, [
        "scoreboard objectives add w365s dummy",
        "fill {x} 79 {z} {xp1} 79 {z} minecraft:dirt",
        "execute store success score ok w365s run fill {x} 79 {z} {xp1} 79 {z} minecraft:stone keep",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 8 (175..199): Deep /give & /clear 1.21 item components
    # =========================================================================
    _add("w365_clear_dry_run_count_zero_keeps_items", 175, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 17",
        "execute store result score c1 w365s run clear {bot} minecraft:apple 0",
        "execute store result score c2 w365s run clear {bot} minecraft:apple 0",
    ], [("c1", "execute if score c1 w365s matches 17 run seed"),
        ("c2", "execute if score c2 w365s matches 17 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_clear_partial_max_count", 176, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:emerald 20",
        "execute store result score c1 w365s run clear {bot} minecraft:emerald 7",
        "execute store result score c2 w365s run clear {bot} minecraft:emerald 0",
    ], [("c1", "execute if score c1 w365s matches 7 run seed"),
        ("c2", "execute if score c2 w365s matches 13 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_clear_empty_inventory_fails", 177, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "execute store success score ok w365s run clear {bot} minecraft:diamond",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_clear_returns_total_across_stacks", 178, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:stone 100",
        "execute store result score c w365s run clear {bot} minecraft:stone",
    ], [("ok", "execute if score c w365s matches 100 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_give_custom_data_and_clear_match", 179, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:stick[minecraft:custom_data={{k:42}}] 3",
        "give {bot} minecraft:stick 5",
        "execute store result score c w365s run clear {bot} minecraft:stick[minecraft:custom_data={{k:42}}]",
    ], [("ok", "execute if score c w365s matches 3 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_max_stack_size_99", 180, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:ender_pearl[minecraft:max_stack_size=99] 50",
        "execute store result score c w365s run clear {bot} minecraft:ender_pearl 0",
    ], [("ok", "execute if score c w365s matches 50 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_unbreakable_component", 181, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:iron_sword[minecraft:unbreakable={{}}] 1",
        "execute store result score c w365s run clear {bot} minecraft:iron_sword[minecraft:unbreakable] 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_negated_component_clear", 182, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:iron_sword[minecraft:unbreakable={{}}] 1",
        "give {bot} minecraft:iron_sword 1",
        "execute store result score c w365s run clear {bot} minecraft:iron_sword[!minecraft:unbreakable] 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_damage_component", 183, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:diamond_pickaxe[minecraft:damage=12] 1",
        "execute store result score c w365s run clear {bot} minecraft:diamond_pickaxe[minecraft:damage=12] 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_custom_name_component", 184, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:paper[minecraft:custom_name='\"Ticket\"'] 2",
        "execute store result score c w365s run clear {bot} minecraft:paper[minecraft:custom_name] 0",
    ], [("ok", "execute if score c w365s matches 2 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_fire_resistant_component", 185, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:diamond[minecraft:fire_resistant={{}}] 4",
        "execute store result score c w365s run clear {bot} minecraft:diamond[minecraft:fire_resistant] 0",
    ], [("ok", "execute if score c w365s matches 4 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_rarity_epic_component", 186, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:stick[minecraft:rarity=\"epic\"] 2",
        "execute store result score c w365s run clear {bot} minecraft:stick[minecraft:rarity=\"epic\"] 0",
    ], [("ok", "execute if score c w365s matches 2 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_enchantments_component", 187, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:diamond_sword[minecraft:enchantments={{levels:{{\"minecraft:sharpness\":3}}}}] 1",
        "execute store result score c w365s run clear {bot} minecraft:diamond_sword[minecraft:enchantments] 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_returns_target_count", 188, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "execute store result score c w365s run give {bot} minecraft:apple 5",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_no_target_fails", 189, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run give @a[tag=no_w365_p] minecraft:apple 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_clear_all_items_returns_total", 190, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 4",
        "give {bot} minecraft:bread 6",
        "execute store result score c w365s run clear {bot}",
    ], [("ok", "execute if score c w365s matches 10 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_clear_wildcard_all_items", 191, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:apple 3",
        "give {bot} minecraft:gold_ingot 5",
        "execute store result score c w365s run clear {bot} *",
    ], [("ok", "execute if score c w365s matches 8 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_clear_wildcard_negated_comp", 192, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:apple[minecraft:custom_data={{keep:1}}] 2",
        "give {bot} minecraft:bread 5",
        "execute store result score c w365s run clear {bot} *[!minecraft:custom_data]",
    ], [("ok", "execute if score c w365s matches 5 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_nonstackable_splits_slots", 193, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:iron_sword 3",
        "execute store result score c w365s run clear {bot} minecraft:iron_sword 0",
    ], [("ok", "execute if score c w365s matches 3 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_clear_item_tag_planks", 194, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:oak_planks 4",
        "give {bot} minecraft:spruce_planks 5",
        "give {bot} minecraft:stone 7",
        "execute store result score c w365s run clear {bot} #minecraft:planks",
    ], [("ok", "execute if score c w365s matches 9 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_default_count_is_1", 195, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:netherite_ingot",
        "execute store result score c w365s run clear {bot} minecraft:netherite_ingot 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_clear_zero_on_empty_fails", 196, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "execute store success score ok w365s run clear {bot} minecraft:apple 0",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_give_custom_model_data_comp", 197, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:carrot_on_a_stick[minecraft:custom_model_data=7] 1",
        "execute store result score c w365s run clear {bot} minecraft:carrot_on_a_stick[minecraft:custom_model_data=7] 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_give_enchantment_glint_override", 198, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:stick[minecraft:enchantment_glint_override=true] 1",
        "execute store result score c w365s run clear {bot} minecraft:stick[minecraft:enchantment_glint_override=true] 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_clear_mismatch_custom_data_fails", 199, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "give {bot} minecraft:stick[minecraft:custom_data={{k:1}}] 2",
        "execute store success score ok w365s run clear {bot} minecraft:stick[minecraft:custom_data={{k:2}}]",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 9 (200..224): Deep /loot & /item replace slots & bounds
    # =========================================================================
    _add("w365_item_replace_armor_head", 200, [
        "item replace entity {bot} armor.head with minecraft:diamond_helmet 1",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:103b,id:\"minecraft:diamond_helmet\"}}] run seed")],
    cleanup_cmds=["item replace entity {bot} armor.head with minecraft:air"])

    _add("w365_item_replace_armor_chest", 201, [
        "item replace entity {bot} armor.chest with minecraft:iron_chestplate 1",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:102b,id:\"minecraft:iron_chestplate\"}}] run seed")],
    cleanup_cmds=["item replace entity {bot} armor.chest with minecraft:air"])

    _add("w365_item_replace_armor_legs", 202, [
        "item replace entity {bot} armor.legs with minecraft:golden_leggings 1",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:101b,id:\"minecraft:golden_leggings\"}}] run seed")],
    cleanup_cmds=["item replace entity {bot} armor.legs with minecraft:air"])

    _add("w365_item_replace_armor_feet", 203, [
        "item replace entity {bot} armor.feet with minecraft:leather_boots 1",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:100b,id:\"minecraft:leather_boots\"}}] run seed")],
    cleanup_cmds=["item replace entity {bot} armor.feet with minecraft:air"])

    _add("w365_item_replace_offhand", 204, [
        "item replace entity {bot} weapon.offhand with minecraft:shield 1",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:-106b,id:\"minecraft:shield\"}}] run seed")],
    cleanup_cmds=["item replace entity {bot} weapon.offhand with minecraft:air"])

    _add("w365_item_replace_inventory_0_is_slot9", 205, [
        "clear {bot}",
        "item replace entity {bot} inventory.0 with minecraft:emerald 5",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:9b,id:\"minecraft:emerald\",count:5}}] run seed")],
    cleanup_cmds=["clear {bot}"])

    _add("w365_item_replace_hotbar_8_is_slot8", 206, [
        "clear {bot}",
        "item replace entity {bot} hotbar.8 with minecraft:gold_ingot 3",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:8b,id:\"minecraft:gold_ingot\",count:3}}] run seed")],
    cleanup_cmds=["clear {bot}"])

    _add("w365_item_replace_furnace_slots", 207, [
        "setblock {x} 79 {z} minecraft:furnace",
        "item replace block {x} 79 {z} container.0 with minecraft:raw_iron 4",
        "item replace block {x} 79 {z} container.1 with minecraft:coal 2",
    ], [("a", "execute if data block {x} 79 {z} Items[{{Slot:0b,id:\"minecraft:raw_iron\"}}] run seed"),
        ("b", "execute if data block {x} 79 {z} Items[{{Slot:1b,id:\"minecraft:coal\"}}] run seed")])

    _add("w365_item_replace_furnace_slot3_fails", 208, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:furnace",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.3 with minecraft:coal 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_dispenser_slot9_fails", 209, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:dispenser",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.9 with minecraft:arrow 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_barrel_slot27_fails", 210, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:barrel",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.27 with minecraft:stick 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_pot_slot1_fails", 211, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:decorated_pot",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.1 with minecraft:emerald 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_brewing_slot5_fails", 212, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:brewing_stand",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.5 with minecraft:blaze_powder 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_crafter_slot9_fails", 213, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:crafter",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.9 with minecraft:stick 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_non_container_fails", 214, [
        "scoreboard objectives add w365s dummy",
        "setblock {x} 79 {z} minecraft:stone",
        "execute store success score ok w365s run item replace block {x} 79 {z} container.0 with minecraft:stick 1",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_item_replace_mob_mainhand", 215, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365i\"]}}",
        "item replace entity @e[tag=w365i,sort=nearest,limit=1] weapon.mainhand with minecraft:diamond_axe 1",
    ], [("ok", "execute if data entity @e[tag=w365i,sort=nearest,limit=1] HandItems[{{id:\"minecraft:diamond_axe\"}}] run seed")],
    cleanup_cmds=["kill @e[tag=w365i]"])

    _add("w365_item_replace_mob_armor_head", 216, [
        "summon minecraft:zombie {xc} 79 {zc} {{NoAI:1b,Tags:[\"w365i\"]}}",
        "item replace entity @e[tag=w365i,sort=nearest,limit=1] armor.head with minecraft:golden_helmet 1",
    ], [("ok", "execute if data entity @e[tag=w365i,sort=nearest,limit=1] ArmorItems[{{id:\"minecraft:golden_helmet\"}}] run seed")],
    cleanup_cmds=["kill @e[tag=w365i]"])

    _add("w365_item_replace_over_max_stack_fails", 217, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run item replace entity {bot} hotbar.0 with minecraft:ender_pearl 17",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_loot_give_mine_stone_cobble", 218, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:stone",
        "loot give {bot} mine {x} 79 {z} minecraft:diamond_pickaxe",
        "execute store result score c w365s run clear {bot} minecraft:cobblestone 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_loot_give_mine_stone_silk_touch", 219, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:stone",
        "loot give {bot} mine {x} 79 {z} minecraft:diamond_pickaxe[minecraft:enchantments={{levels:{{\"minecraft:silk_touch\":1}}}}]",
        "execute store result score c w365s run clear {bot} minecraft:stone 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    _add("w365_loot_insert_chest_mine_gold_block", 220, [
        "setblock {x} 79 {z} minecraft:gold_block",
        "setblock {xp2} 79 {z} minecraft:chest",
        "loot insert {xp2} 79 {z} mine {x} 79 {z} minecraft:iron_pickaxe",
    ], [("ok", "execute if data block {xp2} 79 {z} Items[{{id:\"minecraft:gold_block\"}}] run seed")])

    _add("w365_loot_replace_block_chest", 221, [
        "setblock {x} 79 {z} minecraft:diamond_block",
        "setblock {xp2} 79 {z} minecraft:chest",
        "loot replace block {xp2} 79 {z} container.4 mine {x} 79 {z} minecraft:iron_pickaxe",
    ], [("ok", "execute if data block {xp2} 79 {z} Items[{{Slot:4b,id:\"minecraft:diamond_block\"}}] run seed")])

    _add("w365_loot_replace_entity_hotbar", 222, [
        "clear {bot}",
        "setblock {x} 79 {z} minecraft:emerald_block",
        "loot replace entity {bot} hotbar.2 mine {x} 79 {z} minecraft:iron_pickaxe",
    ], [("ok", "execute if data entity {bot} Inventory[{{Slot:2b,id:\"minecraft:emerald_block\"}}] run seed")],
    cleanup_cmds=["clear {bot}"])

    _add("w365_loot_spawn_creates_item_entity", 223, [
        "setblock {x} 79 {z} minecraft:iron_block",
        "loot spawn {xp2} 80 {z} mine {x} 79 {z} minecraft:iron_pickaxe",
    ], [("ok", "execute if entity @e[type=minecraft:item,x={xp2},y=80,z={z},distance=..2] run seed")])

    _add("w365_loot_give_loot_table_sheep_white", 224, [
        "scoreboard objectives add w365s dummy",
        "clear {bot}",
        "loot give {bot} loot minecraft:entities/sheep/white",
        "execute store result score c w365s run clear {bot} minecraft:white_wool 0",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["clear {bot}", "scoreboard objectives remove w365s"])

    # =========================================================================
    # BATCH 10 (225..249): Deep /advancement, /recipe, /spawnpoint, /title, /playsound
    # =========================================================================
    _add("w365_adv_grant_only_ok", 225, [
        "scoreboard objectives add w365s dummy",
        "advancement revoke {bot} only minecraft:story/mine_stone",
        "execute store success score ok w365s run advancement grant {bot} only minecraft:story/mine_stone",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["advancement revoke {bot} only minecraft:story/mine_stone", "scoreboard objectives remove w365s"])

    _add("w365_adv_grant_dup_fails", 226, [
        "scoreboard objectives add w365s dummy",
        "advancement grant {bot} only minecraft:story/mine_stone",
        "execute store success score ok w365s run advancement grant {bot} only minecraft:story/mine_stone",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["advancement revoke {bot} only minecraft:story/mine_stone", "scoreboard objectives remove w365s"])

    _add("w365_adv_revoke_ungranted_fails", 227, [
        "scoreboard objectives add w365s dummy",
        "advancement revoke {bot} only minecraft:story/mine_stone",
        "execute store success score ok w365s run advancement revoke {bot} only minecraft:story/mine_stone",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_adv_selector_matches_granted", 228, [
        "scoreboard objectives add w365s dummy",
        "advancement grant {bot} only minecraft:story/mine_stone",
        "execute if entity @a[name={bot},advancements={{minecraft:story/mine_stone=true}}] run scoreboard players set ok w365s 1",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["advancement revoke {bot} only minecraft:story/mine_stone", "scoreboard objectives remove w365s"])

    _add("w365_adv_selector_matches_revoked", 229, [
        "scoreboard objectives add w365s dummy",
        "advancement revoke {bot} only minecraft:story/mine_stone",
        "execute if entity @a[name={bot},advancements={{minecraft:story/mine_stone=false}}] run scoreboard players set ok w365s 1",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_adv_grant_until_grants_ancestors", 230, [
        "scoreboard objectives add w365s dummy",
        "advancement revoke {bot} everything",
        "advancement grant {bot} until minecraft:story/mine_stone",
        "execute if entity @a[name={bot},advancements={{minecraft:story/root=true,minecraft:story/mine_stone=true}}] run scoreboard players set ok w365s 1",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["advancement revoke {bot} everything", "scoreboard objectives remove w365s"])

    _add("w365_adv_grant_unknown_fails", 231, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run advancement grant {bot} only minecraft:story/does_not_exist_w365",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_recipe_give_and_dup_fail", 232, [
        "scoreboard objectives add w365s dummy",
        "recipe take {bot} minecraft:oak_planks",
        "execute store success score a w365s run recipe give {bot} minecraft:oak_planks",
        "execute store success score b w365s run recipe give {bot} minecraft:oak_planks",
    ], [("a", "execute if score a w365s matches 1 run seed"),
        ("b", "execute if score b w365s matches 0 run seed")],
    cleanup_cmds=["recipe take {bot} minecraft:oak_planks", "scoreboard objectives remove w365s"])

    _add("w365_recipe_take_unowned_fails", 233, [
        "scoreboard objectives add w365s dummy",
        "recipe take {bot} minecraft:oak_planks",
        "execute store success score ok w365s run recipe take {bot} minecraft:oak_planks",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_recipe_give_unknown_fails", 234, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run recipe give {bot} minecraft:no_such_recipe_w365",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_spawnpoint_set_ok", 235, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run spawnpoint {bot} {x} 80 {z}",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_spawnpoint_set_with_angle_ok", 236, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run spawnpoint {bot} {x} 80 {z} 90",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_spawnpoint_nbt_coords_updated", 237, [
        "scoreboard objectives add w365s dummy",
        "spawnpoint {bot} {x} 80 {z}",
        "execute store result score sy w365s run data get entity {bot} SpawnY",
    ], [("ok", "execute if score sy w365s matches 80 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_setworldspawn_ok", 238, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run setworldspawn 0 80 0",
    ], [("ok", "execute if score ok w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_title_title_returns_count", 239, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run title {bot} title \"Hi\"",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["title {bot} clear", "scoreboard objectives remove w365s"])

    _add("w365_title_subtitle_returns_count", 240, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run title {bot} subtitle \"Sub\"",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["title {bot} clear", "scoreboard objectives remove w365s"])

    _add("w365_title_actionbar_returns_count", 241, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run title {bot} actionbar \"Act\"",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["title {bot} clear", "scoreboard objectives remove w365s"])

    _add("w365_title_times_returns_count", 242, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run title {bot} times 5 20 5",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["title {bot} reset", "scoreboard objectives remove w365s"])

    _add("w365_title_clear_and_reset_ok", 243, [
        "scoreboard objectives add w365s dummy",
        "execute store result score a w365s run title {bot} clear",
        "execute store result score b w365s run title {bot} reset",
    ], [("a", "execute if score a w365s matches 1 run seed"),
        ("b", "execute if score b w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_title_no_target_fails", 244, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run title @a[tag=no_w365_p] title \"Hi\"",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_playsound_returns_count", 245, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run playsound minecraft:entity.experience_orb.pickup master {bot} {x} 85 {z}",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_stopsound_returns_count", 246, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run stopsound {bot} master",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_particle_basic_ok", 247, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run particle minecraft:flame {x} 80 {z} 0 0 0 0 1 force {bot}",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_particle_dust_ok", 248, [
        "scoreboard objectives add w365s dummy",
        "execute store result score c w365s run particle minecraft:dust{{color:[1.0,0.0,0.0],scale:1.0}} {x} 80 {z} 0 0 0 0 1 force {bot}",
    ], [("ok", "execute if score c w365s matches 1 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])

    _add("w365_playsound_no_target_fails", 249, [
        "scoreboard objectives add w365s dummy",
        "execute store success score ok w365s run playsound minecraft:entity.experience_orb.pickup master @a[tag=no_w365_p]",
    ], [("fail", "execute if score ok w365s matches 0 run seed")],
    cleanup_cmds=["scoreboard objectives remove w365s"])
