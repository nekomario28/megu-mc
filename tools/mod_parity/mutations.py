# SPDX-License-Identifier: LGPL-3.0-or-later
"""12-mutant Verification Suite for the Generic Mod Parity Engine.

Proves that every structural mod defect class (loader rejection, JiJ drop,
namespace collision, Vanilla clobber, i18n drop, 3D zero-quad hole, 0x8000
dynamic state corruption, false-opaque mod black hole, common-tag drop,
unsafe URL acceptance, path traversal acceptance, and hardcoded mod IDs) is
deterministically KILLED by `diff_engine.compare_mod_traces`.
"""
from __future__ import annotations

import copy
from typing import Any

from .diff_engine import VERDICT_DIFF, VERDICT_MATCH, compare_mod_traces


def _build_clean_baseline(corpus: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    loader_meta = {}
    for exp in corpus["expected_mods"]:
        loader_meta[exp["mod_id"]] = {
            "ok": True,
            "mod_id": exp["mod_id"],
            "loader": exp["loader"],
            "nested_mod_ids": list(exp.get("nested_mod_ids") or []),
            "error": "",
        }
    mod_textures = {
        k: {"w": v["w"], "h": v["h"], "sample_rgba": list(v["rgba"])}
        for k, v in corpus["expected_textures"].items()
    }
    mod_models = {
        exp["state"]: {
            "quad_count": exp["min_quads"],
            "bad_uv_quads": 0,
            "bad_normal_quads": 0,
            "missing_textures": [],
        }
        for exp in corpus["expected_blockstates"]
    }
    mod_translations = copy.deepcopy(corpus["expected_translations"])
    probe = {
        "loader_meta": loader_meta,
        "mod_textures": mod_textures,
        "vanilla_non_clobber": {"ok": True, "detail": "vanilla stone/grass intact"},
        "mod_translations": mod_translations,
        "mod_models": mod_models,
        "mod_btable_3d": [
            {"id": "dynamic_band_below_0x8000_roundtrip", "ok": True, "failure_category": "dynamic_state_band_bug"},
            {"id": "dynamic_band_above_0x8000_roundtrip", "ok": True, "failure_category": "dynamic_state_band_bug"},
            {"id": "dynamic_band_1m_roundtrip", "ok": True, "failure_category": "dynamic_state_band_bug"},
            {"id": "mod_cutout_no_black_hole_cull", "ok": True, "failure_category": "mod_false_opaque_black_hole"},
            {"id": "mod_emissive_light_propagates", "ok": True, "failure_category": "mod_light_blackout"},
            {"id": "mrs1_v3_translucent_and_tinted_no_black_hole", "ok": True, "failure_category": "mrs1_v3_translucent_bug"},
            {"id": "mrs1_v3_partial_slab_and_foliage_tint", "ok": True, "failure_category": "mrs1_v3_partial_or_tint_bug"},
        ],
        "mod_substrate_connect": [
            {"id": "unknown_mod_auto_binds_spine_and_offload_kernel", "ok": True, "failure_category": "substrate_autobind_bug"},
            {"id": "cross_mod_capability_bus_item_fluid_energy", "ok": True, "failure_category": "substrate_cross_mod_transfer_bug"},
            {"id": "signal_driven_compat_classifier_zero_mod_names", "ok": True, "failure_category": "substrate_signal_classifier_bug"},
        ],
        "mod_hybrid_tiering": [
            {"id": "per_mod_hybrid_lane_assignment_unique_ownership", "ok": True, "failure_category": "hybrid_tier_bug"},
        ],
        "mod_data_gameplay": [
            {"id": "recipe_1211_singular_dir", "ok": True, "failure_category": "mod_data_drop"},
            {"id": "recipe_legacy_plural_dir", "ok": True, "failure_category": "mod_data_drop"},
            {"id": "common_c_tags_ingots_gems", "ok": True, "failure_category": "mod_common_tag_drop"},
        ],
        "mod_wire_sync": [
            {"id": "msy1_manifest_roundtrip_and_diff", "ok": True, "failure_category": "mod_wire_mismatch"},
            {"id": "msy1_rejects_unsafe_url", "ok": True, "failure_category": "mod_wire_unsafe_url"},
            {"id": "neoforge_registry_wire_roundtrip", "ok": True, "failure_category": "mod_wire_mismatch"},
        ],
        "mod_isolation_sec": [
            {"id": "reject_path_traversal_jar", "ok": True, "failure_category": "security_traversal_bypass"},
            {"id": "reject_corrupt_jar", "ok": True, "failure_category": "security_corrupt_bypass"},
        ],
    }
    hardcode = {
        "schema": "megu-mod-hardcode-audit/1",
        "strict_files_checked": 12,
        "strict_violations": [],
        "tracked_debt_count": 0,
        "tracked_debt_files": [],
    }
    return probe, hardcode


def run_mod_mutation_suite(corpus: dict[str, Any]) -> dict[str, Any]:
    base_probe, base_hc = _build_clean_baseline(corpus)
    base_res = compare_mod_traces(corpus, base_probe, base_hc)
    baselines_clean = base_res["verdict"] == VERDICT_MATCH and base_res["findings_count"] == 0

    def m_loader_fabric(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["loader_meta"]["synth_alpha"]["ok"] = False

    def m_loader_neoforge(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["loader_meta"]["synth_beta"]["ok"] = False

    def m_jij_drop(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["loader_meta"]["synth_jij_host"]["nested_mod_ids"] = []

    def m_ns_collision(p: dict[str, Any], h: dict[str, Any]) -> None:
        # synth_beta clobbered synth_alpha:block/shared_ore with green pixels!
        p["mod_textures"]["synth_alpha:block/shared_ore"]["sample_rgba"] = [20, 220, 40, 255]

    def m_vanilla_clobber(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["vanilla_non_clobber"] = {"ok": False, "detail": "minecraft:block/stone overwritten"}

    def m_i18n_drop(p: dict[str, Any], h: dict[str, Any]) -> None:
        del p["mod_translations"]["ja_jp"]["block.synth_alpha.ruby_ore"]

    def m_zero_quad(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_models"]["synth_alpha:pipe_node[east=true,north=true,south=false,west=false]"]["quad_count"] = 0

    def m_0x8000_band(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_btable_3d"][0]["ok"] = False
        p["mod_btable_3d"][0]["detail"] = "State ID 26685 clamped/dropped by StoredSection"

    def m_false_opaque_hole(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_btable_3d"][3]["ok"] = False
        p["mod_btable_3d"][3]["detail"] = "Mod non-opaque block culled neighbor stone face"

    def m_common_tag_drop(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_data_gameplay"][2]["ok"] = False

    def m_unsafe_url(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_wire_sync"][1]["ok"] = False

    def m_traversal_bypass(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_isolation_sec"][0]["ok"] = False

    def m_hardcode_leak(p: dict[str, Any], h: dict[str, Any]) -> None:
        h["strict_violations"].append(
            {"file": "mod-adapter-core/src/mod_router.rs", "line": 768, "mod_id": "sodium", "snippet": '"sodium",'}
        )

    def m_mrs1_v3_translucent(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_btable_3d"][5]["ok"] = False

    def m_mrs1_v3_slab_tint(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_btable_3d"][6]["ok"] = False

    def m_substrate_autobind(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_substrate_connect"][0]["ok"] = False

    def m_substrate_transfer(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_substrate_connect"][1]["ok"] = False

    def m_hybrid_tier_double_exec(p: dict[str, Any], h: dict[str, Any]) -> None:
        p["mod_hybrid_tiering"][0]["ok"] = False

    mutants = [
        ("loader_rejects_unknown_fabric", m_loader_fabric, "loader_meta_reject"),
        ("loader_rejects_unknown_neoforge", m_loader_neoforge, "loader_meta_reject"),
        ("jij_nested_jar_dropped", m_jij_drop, "jij_missing"),
        ("namespace_collision_clobber", m_ns_collision, "namespace_collision"),
        ("mod_clobbers_vanilla_texture", m_vanilla_clobber, "vanilla_clobber"),
        ("mod_i18n_ja_jp_missing", m_i18n_drop, "mod_i18n_missing"),
        ("mod_model_zero_quad_hole", m_zero_quad, "mod_zero_quad_hole"),
        ("dynamic_state_0x8000_band_bug", m_0x8000_band, "dynamic_state_band_bug"),
        ("dynamic_mod_false_opaque_hole", m_false_opaque_hole, "mod_false_opaque_black_hole"),
        ("mod_common_tag_dropped", m_common_tag_drop, "mod_common_tag_drop"),
        ("msy1_unsafe_url_accepted", m_unsafe_url, "mod_wire_unsafe_url"),
        ("evil_traversal_jar_accepted", m_traversal_bypass, "security_traversal_bypass"),
        ("generic_pipeline_mod_hardcode", m_hardcode_leak, "mod_hardcode_violation"),
        ("mrs1_v3_translucent_demoted", m_mrs1_v3_translucent, "mrs1_v3_translucent_bug"),
        ("mrs1_v3_slab_or_tint_dropped", m_mrs1_v3_slab_tint, "mrs1_v3_partial_or_tint_bug"),
        ("substrate_autobind_dropped", m_substrate_autobind, "substrate_autobind_bug"),
        ("substrate_cross_mod_transfer_bug", m_substrate_transfer, "substrate_cross_mod_transfer_bug"),
        ("hybrid_tier_double_exec_bug", m_hybrid_tier_double_exec, "hybrid_tier_bug"),
    ]

    results: list[dict[str, Any]] = []
    killed = 0
    for name, fn, expected_cat in mutants:
        p_mut = copy.deepcopy(base_probe)
        h_mut = copy.deepcopy(base_hc)
        fn(p_mut, h_mut)
        res = compare_mod_traces(corpus, p_mut, h_mut)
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
