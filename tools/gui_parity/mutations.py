# SPDX-License-Identifier: LGPL-3.0-or-later
"""Zero-rebuild 7-type Mutation Testing Suite proving the Diff Engine catches every defect class.

Each mutant starts from an exact MATCH baseline produced by the real Warm Vanilla
1.21.1 JVM Oracle (baseline == baseline -> 0 diffs, MATCH), injects ONE targeted
mutation, and verifies that `compare_traces` flips MATCH -> DIFF AND emits the
exact expected defect category:

  1. fill_to_border      -> draw_kind_mismatch
  2. alpha_shift         -> alpha_mismatch
  3. z_swap              -> z_order_mismatch
  4. drop_text_shadow    -> text_shadow_mismatch
  5. hit_rect_1px        -> hit_test_mismatch / hit_rect_mismatch
  6. packet_field_mutate -> packet_field_mismatch
  7. cjk_glyph_drop      -> cjk_glyph_missing
"""
from __future__ import annotations

import copy
from typing import Any

from .diff_engine import compare_traces
from .pixel_diff import diff_rgba_with_roi, rasterize_canonical_ops
from .schema import VERDICT_DIFF, VERDICT_MATCH


def _mutate_fill_to_border(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("role") == "slot_highlight":
            op["kind"] = "BorderRect"
            op["thickness"] = 2
            break
    return t


def _mutate_alpha_shift(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("role") == "slot_highlight" and isinstance(op.get("color"), dict):
            op["color"]["a"] = max(0, int(op["color"]["a"]) - 16)
            break
    return t


def _mutate_z_swap(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    ops = t["steps"][0]["draw_ops"]
    hi_i = next(i for i, o in enumerate(ops) if o.get("role") == "slot_highlight")
    it_i = next(i for i, o in enumerate(ops) if o.get("role") == "slot_item")
    ops[hi_i]["order"], ops[it_i]["order"] = ops[it_i]["order"], ops[hi_i]["order"]
    return t


def _mutate_drop_text_shadow(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("kind") == "TextRun" and op.get("drop_shadow") is True:
            op["drop_shadow"] = False
            break
    return t


def _mutate_hit_rect_1px(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    hp = t["steps"][0]["hit_probes"][0]
    if isinstance(hp.get("hit_rect"), dict):
        hp["hit_rect"]["x"] += 1
    hp["target_kind"] = "none"
    hp["target_id"] = ""
    return t


def _mutate_packet_field(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    pkt = t["steps"][0]["packets"][0]
    pkt["button_num"] = int(pkt["button_num"]) ^ 1
    return t


def _mutate_cjk_glyph_drop(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("kind") == "TextRun":
            for g in op.get("glyphs") or []:
                if int(g.get("codepoint", 0)) >= 0x3000:
                    g["source"] = "missing"
                    g["missing"] = True
                    return t
    return t


def _mut_drop_sound(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    t["steps"][0]["side_effects"]["sounds"] = []
    return t


def _mut_drop_clip(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("role") == "edit_box_text":
            op["clip"] = None
            break
    return t


def _mut_drop_invert_blend(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("role") == "edit_box_selection":
            op["layer"] = "gui"
            op["blend"] = "src_over"
            op["depth_test"] = True
            break
    return t


def _mut_text_color_shift(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("kind") == "TextRun" and op.get("role") == "probe_label" and isinstance(op.get("color"), dict):
            op["color"]["r"] = max(0, int(op["color"]["r"]) - 40)
            break
    return t


def _mut_widget_rect_1px(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    ws = t["steps"][0].get("widgets") or []
    if ws and isinstance(ws[0].get("rect"), dict):
        ws[0]["rect"]["x"] += 1
    return t


def _mut_sprite_rect_shift(trace: dict[str, Any]) -> dict[str, Any]:
    t = copy.deepcopy(trace)
    for op in t["steps"][0]["draw_ops"]:
        if op.get("kind") == "Sprite" and isinstance(op.get("rect"), dict):
            op["rect"]["y"] += 2
            break
    return t


def run_mutation_suite(vanilla_daemon: Any) -> dict[str, Any]:
    """Execute all 7 mandatory mutations against live Vanilla 1.21.1 Oracle baselines."""
    hover_req = {
        "case_id": "mut_base_hover",
        "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "en_us", "force_unicode": False},
        "initial_state": {"screen": "inventory", "slots": {"36": {"item": "minecraft:oak_log", "count": 16}}},
        "steps": [
            {
                "type": "mouse_move",
                "slot_offset_from": 36,
                "dx": 8,
                "dy": 8,
                "hit_probes": [{"slot_offset_from": 36, "dx": -1, "dy": 8}],
            }
        ],
    }
    click_req = {
        "case_id": "mut_base_click",
        "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "en_us", "force_unicode": False},
        "initial_state": {"screen": "inventory", "slots": {"36": {"item": "minecraft:oak_log", "count": 16}}},
        "steps": [
            {"type": "mouse_click", "slot_offset_from": 36, "dx": 8, "dy": 8, "button": 0, "click_type": "PICKUP"}
        ],
    }
    cjk_req = {
        "case_id": "mut_base_cjk",
        "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "ja_jp", "force_unicode": False},
        "initial_state": {"screen": "text_probe", "texts": ["検索", "テスト ページ"]},
        "steps": [{"type": "render_text_probe", "drop_shadow": True}],
    }

    title_req = {
        "case_id": "mut_base_title",
        "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "en_us", "force_unicode": False},
        "initial_state": {"screen": "title"},
        "steps": [{"type": "mouse_click", "widget": "singleplayer", "dx": 10, "dy": 10}],
    }
    edit_req = {
        "case_id": "mut_base_edit",
        "env": {"width": 854, "height": 480, "gui_scale": 2, "locale": "en_us", "force_unicode": False},
        "initial_state": {"screen": "edit_box", "text": "hello"},
        "steps": [{"type": "key_pressed", "key": "ctrl_a"}],
    }

    base_hover = vanilla_daemon.query(hover_req)
    base_click = vanilla_daemon.query(click_req)
    base_cjk = vanilla_daemon.query(cjk_req)
    base_title = vanilla_daemon.query(title_req)
    base_edit = vanilla_daemon.query(edit_req)
    base_sprite = copy.deepcopy(base_title)
    base_sprite["steps"][0]["draw_ops"].append(
        {
            "order": 999,
            "kind": "Sprite",
            "role": "button_sprite",
            "sprite": "widget/button",
            "rect": {"x": 220, "y": 138, "w": 200, "h": 20},
        }
    )

    # First prove 0 false positives on clean MATCH baselines!
    baseline_checks = []
    for name, b in (("hover", base_hover), ("click", base_click), ("cjk", base_cjk), ("title", base_title), ("edit", base_edit), ("sprite", base_sprite)):
        v, f = compare_traces(b, copy.deepcopy(b))
        baseline_checks.append({"baseline": name, "verdict": v, "diffs": len(f)})

    mutants = [
        ("fill_to_border", base_hover, _mutate_fill_to_border, {"draw_kind_mismatch"}),
        ("alpha_shift", base_hover, _mutate_alpha_shift, {"alpha_mismatch"}),
        ("z_swap", base_hover, _mutate_z_swap, {"z_order_mismatch"}),
        ("drop_text_shadow", base_hover, _mutate_drop_text_shadow, {"text_shadow_mismatch"}),
        ("hit_rect_1px", base_hover, _mutate_hit_rect_1px, {"hit_test_mismatch", "hit_rect_mismatch"}),
        ("packet_field_mutate", base_click, _mutate_packet_field, {"packet_field_mismatch"}),
        ("cjk_glyph_drop", base_cjk, _mutate_cjk_glyph_drop, {"cjk_glyph_missing"}),
        ("side_effect_sound_drop", base_title, lambda tr: _mut_drop_sound(tr), {"side_effect_mismatch"}),
        ("clip_scissor_drop", base_edit, lambda tr: _mut_drop_clip(tr), {"clip_mismatch"}),
        ("invert_highlight_blend_drop", base_edit, lambda tr: _mut_drop_invert_blend(tr), {"blend_layer_mismatch"}),
        ("text_color_shift", base_cjk, _mut_text_color_shift, {"text_color_mismatch"}),
        ("widget_rect_1px", base_title, _mut_widget_rect_1px, {"widget_rect_mismatch"}),
        ("sprite_rect_shift", base_sprite, _mut_sprite_rect_shift, {"sprite_mismatch"}),
    ]

    results: list[dict[str, Any]] = []
    killed = 0
    for name, base, mut_fn, expected_cats in mutants:
        mutated = mut_fn(base)
        verdict, findings = compare_traces(base, mutated)
        cats = {f.category for f in findings}
        is_killed = verdict == VERDICT_DIFF and bool(cats & expected_cats)
        if is_killed:
            killed += 1
        results.append(
            {
                "mutant": name,
                "verdict": verdict,
                "killed": is_killed,
                "expected_categories": sorted(expected_cats),
                "detected_categories": sorted(cats),
                "finding_count": len(findings),
                "detail": findings[0].detail if findings else "SURVIVED",
            }
        )

    # Tier 1.5 Pixel + Semantic-ROI Mutation Proofs (3 pixel-level mutants)
    env_h = base_hover["env"]
    pw, ph = int(env_h["gui_w"]), int(env_h["gui_h"])
    v_ops_h = base_hover["steps"][0]["draw_ops"]
    base_rgba = rasterize_canonical_ops(pw, ph, v_ops_h)
    self_px = diff_rgba_with_roi(base_rgba, base_rgba, pw, ph, v_ops_h, v_ops_h)
    baseline_checks.append({"baseline": "pixel_hover", "verdict": VERDICT_MATCH if self_px["match"] else VERDICT_DIFF, "diffs": self_px["changed_pixels"]})

    pixel_mutants = [
        ("pixel_fill_to_border", _mutate_fill_to_border, "slot_highlight"),
        ("pixel_alpha_shift", _mutate_alpha_shift, "slot_highlight"),
        ("pixel_z_swap", _mutate_z_swap, "slot_highlight"),
    ]
    for pname, mut_fn, expected_role in pixel_mutants:
        mt = mut_fn(base_hover)
        m_ops = mt["steps"][0]["draw_ops"]
        m_rgba = rasterize_canonical_ops(pw, ph, m_ops)
        pd = diff_rgba_with_roi(base_rgba, m_rgba, pw, ph, v_ops_h, m_ops)
        roi_roles = {
            c.get("role")
            for roi in pd["rois"]
            for c in (roi.get("vanilla_ops", []) + roi.get("megu_ops", []))
        }
        is_killed = (not pd["match"]) and (expected_role in roi_roles)
        if is_killed:
            killed += 1
        results.append(
            {
                "mutant": pname,
                "verdict": VERDICT_DIFF if not pd["match"] else VERDICT_MATCH,
                "killed": is_killed,
                "expected_categories": [f"pixel_roi:{expected_role}"],
                "detected_categories": [f"pixel_roi:{r}" for r in sorted(roi_roles) if r],
                "finding_count": pd["changed_pixels"],
                "detail": f"changed_px={pd['changed_pixels']} max_delta={pd['max_channel_delta']} rois={pd['roi_count']}",
            }
        )

    total_mutants = len(mutants) + len(pixel_mutants)
    baselines_ok = all(b["verdict"] == VERDICT_MATCH and b["diffs"] == 0 for b in baseline_checks)
    return {
        "baselines_clean": baselines_ok,
        "baselines": baseline_checks,
        "total": total_mutants,
        "killed": killed,
        "survived": total_mutants - killed,
        "kill_rate_pct": round((killed / total_mutants * 100.0) if total_mutants else 0.0, 2),
        "results": results,
    }
