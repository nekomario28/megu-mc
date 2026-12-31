# SPDX-License-Identifier: LGPL-3.0-or-later
"""8-Mutant Mutation Testing Suite for the 3D Render & 2D Texture Parity Engine.

Proves the diff engine deterministically kills every defect class:
  1. missing_atlas_texture     -> texture_missing
  2. procedural_fallback_leak  -> procedural_fallback
  3. nine_slice_border_shift   -> nine_slice_mismatch
  4. block_model_zero_quad     -> zero_quad_black_hole
  5. block_model_bad_uv        -> bad_uv_quad
  6. false_opaque_face_cull    -> black_hole_face_cull
  7. false_vis_graph_seal      -> black_hole_vis_occlusion
  8. chunk_seam_light_blackout -> light_blackout
"""
from __future__ import annotations

import copy
from typing import Any

from .diff_engine import VERDICT_DIFF, VERDICT_MATCH, compare_render_traces


def _build_clean_baseline(vanilla: dict[str, Any]) -> dict[str, Any]:
    """Construct a synthetic exact-MATCH baseline from Vanilla truth to prove 0 false positives."""
    blocks_atlas: dict[str, dict[str, int]] = {}
    for k, v in vanilla.get("block_textures", {}).items():
        blocks_atlas[k] = {"w": int(v["w"]), "h": int(v["h"])}
    for k, v in vanilla.get("item_textures", {}).items():
        blocks_atlas[k] = {"w": int(v["w"]), "h": int(v["h"])}
    gui_nine_slices = {
        k: dict(v["nine_slice"])
        for k, v in vanilla.get("gui_sprites", {}).items()
        if isinstance(v.get("nine_slice"), dict)
    }
    models = {
        vs["state"]: {
            "quad_count": 6 if vs["expects_quads"] else 0,
            "bad_uv_quads": 0,
            "bad_normal_quads": 0,
            "missing_textures": [],
        }
        for vs in (vanilla.get("all_variant_states") or vanilla.get("blockstates", []))
    }
    btable = {
        "stone": {
            "any_opaque": True,
            "any_opaque_full": True,
            "any_full_occlusion": True,
            "default_opaque_full": True,
            "default_full_occlusion": True,
            "waterlogged_missing_fluid": 0,
        },
        "melon": {
            "any_opaque": True,
            "any_opaque_full": True,
            "any_full_occlusion": True,
            "default_opaque_full": True,
            "default_full_occlusion": True,
            "waterlogged_missing_fluid": 0,
        },
        "mangrove_roots": {
            "any_opaque": False,
            "any_opaque_full": False,
            "any_full_occlusion": False,
            "default_opaque_full": False,
            "default_full_occlusion": False,
            "waterlogged_missing_fluid": 0,
        },
    }
    return {
        "blocks_atlas": blocks_atlas,
        "runtime_assets": {
            "entity_procedural_paths": [],
            "particle_procedural_paths": [],
            "gui_sprites_procedural": 0,
            "atlas_extras_fallback_count": 0,
            "gui_panorama": True,
        },
        "gui_nine_slices": gui_nine_slices,
        "blockstate_models": models,
        "block_table": btable,
        "asset_checks": [{"id": "colormaps_256x256", "ok": True}],
        "culling_3d": [
            {"id": "stone_vs_glass_keeps_face", "ok": True, "failure_category": "black_hole_face_cull"},
            {"id": "vis_wall_with_window_open", "ok": True, "failure_category": "black_hole_vis_occlusion"},
        ],
        "lighting_3d": [
            {"id": "torch_crosses_chunk_seam", "ok": True, "failure_category": "light_blackout"},
        ],
    }


def _m_missing_tex(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    k = next(iter(out["blocks_atlas"].keys()))
    del out["blocks_atlas"][k]
    return out


def _m_proc_fallback(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    out["runtime_assets"]["entity_procedural_paths"] = ["assets/minecraft/textures/entity/creeper/creeper.png"]
    return out


def _m_nine_slice(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    k = next(iter(out["gui_nine_slices"].keys()))
    out["gui_nine_slices"][k]["left"] += 1
    return out


def _m_zero_quad(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    for k, v in out["blockstate_models"].items():
        if v["quad_count"] > 0:
            v["quad_count"] = 0
            break
    return out


def _m_bad_uv(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    for k, v in out["blockstate_models"].items():
        if v["quad_count"] > 0:
            v["bad_uv_quads"] = 1
            break
    return out


def _m_face_cull(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    out["culling_3d"][0]["ok"] = False
    out["culling_3d"][0]["detail"] = "Injected false opaque cull against glass"
    return out


def _m_vis_seal(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    out["culling_3d"][1]["ok"] = False
    out["culling_3d"][1]["detail"] = "Injected false FaceVisibility seal across glass window"
    return out


def _m_light_blackout(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    out["lighting_3d"][0]["ok"] = False
    out["lighting_3d"][0]["detail"] = "Injected chunk-seam torch blackout (light=0)"
    return out


def _m_bad_normal(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    for v in out["blockstate_models"].values():
        if v["quad_count"] > 0:
            v["bad_normal_quads"] = 1
            break
    return out


def _m_btable_black_hole(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    out["block_table"]["mangrove_roots"]["any_opaque_full"] = True
    out["block_table"]["mangrove_roots"]["any_full_occlusion"] = True
    return out


def _m_btable_solid_wrongly_cutout(m: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(m)
    out["block_table"]["melon"]["any_opaque"] = False
    out["block_table"]["melon"]["any_opaque_full"] = False
    out["block_table"]["melon"]["default_opaque_full"] = False
    return out


def run_render_mutation_suite(vanilla: dict[str, Any]) -> dict[str, Any]:
    base = _build_clean_baseline(vanilla)
    base_res = compare_render_traces(vanilla, base)
    baselines_clean = base_res["verdict"] == VERDICT_MATCH and base_res["findings_count"] == 0

    mutants = [
        ("missing_atlas_texture", _m_missing_tex, "texture_missing"),
        ("procedural_fallback_leak", _m_proc_fallback, "procedural_fallback"),
        ("nine_slice_border_shift", _m_nine_slice, "nine_slice_mismatch"),
        ("block_model_zero_quad_hole", _m_zero_quad, "zero_quad_black_hole"),
        ("block_model_bad_uv", _m_bad_uv, "bad_uv_quad"),
        ("block_model_bad_normal", _m_bad_normal, "bad_normal_quad"),
        ("btable_false_opaque_hole", _m_btable_black_hole, "false_opaque_occlusion"),
        ("btable_solid_wrongly_cutout", _m_btable_solid_wrongly_cutout, "solid_wrongly_cutout"),
        ("false_opaque_face_cull", _m_face_cull, "black_hole_face_cull"),
        ("false_vis_graph_seal", _m_vis_seal, "black_hole_vis_occlusion"),
        ("chunk_seam_light_blackout", _m_light_blackout, "light_blackout"),
    ]

    results: list[dict[str, Any]] = []
    killed = 0
    for name, fn, expected_cat in mutants:
        res = compare_render_traces(vanilla, fn(base))
        cats = {c["category"] for c in res["clusters"]}
        is_killed = res["verdict"] == VERDICT_DIFF and expected_cat in cats
        if is_killed:
            killed += 1
        results.append(
            {
                "mutant": name,
                "killed": is_killed,
                "expected": expected_cat,
                "detected": sorted(cats),
            }
        )

    return {
        "baselines_clean": baselines_clean,
        "total": len(mutants),
        "killed": killed,
        "kill_rate_pct": round((killed / len(mutants) * 100.0) if mutants else 0.0, 2),
        "results": results,
    }
