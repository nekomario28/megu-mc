# SPDX-License-Identifier: LGPL-3.0-or-later
"""3-Valued Render & Texture Parity Diff Engine + Root-Cause Clusterer.

Compares Vanilla 1.21.1 JAR truth against Megu's production `megu_render_probe`
across 5 dimensions (`texture_2d`, `sprite_9slice`, `block_model`, `culling_3d`,
`lighting_3d`) with strict `MATCH` / `DIFF` / `UNKNOWN` semantics.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import asdict, dataclass
from typing import Any

VERDICT_MATCH = "MATCH"
VERDICT_DIFF = "DIFF"
VERDICT_UNKNOWN = "UNKNOWN"


@dataclass
class RenderFinding:
    dimension: str
    item_id: str
    category: str
    cluster_id: str
    vanilla: Any
    megu: Any
    detail: str


def compare_render_traces(
    vanilla: dict[str, Any],
    megu: dict[str, Any],
) -> dict[str, Any]:
    """Compare Vanilla 1.21.1 render truth vs Megu production probe trace."""
    findings: list[RenderFinding] = []
    ledger: dict[str, dict[str, Any]] = {}

    def record(item_id: str, dim: str, status: str, detail: str = "") -> None:
        ledger[item_id] = {"id": item_id, "dimension": dim, "status": status, "detail": detail}

    if not vanilla or not megu or megu.get("error"):
        return {
            "schema": "megu-render-parity-report/1",
            "verdict": VERDICT_UNKNOWN,
            "error": megu.get("error") if isinstance(megu, dict) else "missing_probe_output",
            "findings": [],
            "clusters": [],
            "ledger": {"total": 0, "match": 0, "diff": 0, "unknown": 1, "by_dimension": {}},
        }

    # ------------------------------------------------------------------
    # 1. 2D Block & Item Textures (blocks atlas) + Procedural Fallbacks
    # ------------------------------------------------------------------
    m_blocks_atlas: dict[str, dict[str, int]] = megu.get("blocks_atlas", {})
    v_block_tex: dict[str, dict[str, Any]] = vanilla.get("block_textures", {})
    for key, vinfo in v_block_tex.items():
        lid = f"tex:block/{key}"
        minfo = m_blocks_atlas.get(key) or m_blocks_atlas.get(f"minecraft:{key}")
        if minfo is None:
            record(lid, "texture_2d", VERDICT_DIFF, "missing_from_blocks_atlas")
            findings.append(
                RenderFinding(
                    "texture_2d", lid, "texture_missing", "texture.block.missing_from_atlas",
                    vinfo, None, f"Vanilla block texture '{key}' missing from Megu blocks atlas",
                )
            )
        elif int(minfo.get("w", 0)) != int(vinfo["w"]) or int(minfo.get("h", 0)) != int(vinfo["h"]):
            record(lid, "texture_2d", VERDICT_DIFF, "dimension_mismatch")
            findings.append(
                RenderFinding(
                    "texture_2d", lid, "texture_dim_mismatch", "texture.block.dimensions",
                    (vinfo["w"], vinfo["h"]), (minfo.get("w"), minfo.get("h")),
                    f"Block texture '{key}' dimensions diverged",
                )
            )
        else:
            record(lid, "texture_2d", VERDICT_MATCH)

    v_item_tex: dict[str, dict[str, Any]] = vanilla.get("item_textures", {})
    for key, vinfo in v_item_tex.items():
        lid = f"tex:item/{key}"
        minfo = m_blocks_atlas.get(key) or m_blocks_atlas.get(f"minecraft:{key}")
        if minfo is None:
            record(lid, "texture_2d", VERDICT_DIFF, "missing_from_blocks_atlas")
            findings.append(
                RenderFinding(
                    "texture_2d", lid, "texture_missing", "texture.item.missing_from_atlas",
                    vinfo, None, f"Vanilla item texture '{key}' missing from Megu blocks atlas",
                )
            )
        elif int(minfo.get("w", 0)) != int(vinfo["w"]) or int(minfo.get("h", 0)) != int(vinfo["h"]):
            record(lid, "texture_2d", VERDICT_DIFF, "dimension_mismatch")
            findings.append(
                RenderFinding(
                    "texture_2d", lid, "texture_dim_mismatch", "texture.item.dimensions",
                    (vinfo["w"], vinfo["h"]), (minfo.get("w"), minfo.get("h")),
                    f"Item texture '{key}' dimensions diverged",
                )
            )
        else:
            record(lid, "texture_2d", VERDICT_MATCH)

    # Silent procedural fallback checks on JAR-loaded runtime assets
    rt = megu.get("runtime_assets", {})
    jar_entities = set(vanilla.get("jar_entity_textures", []))
    real_entity_fallbacks = [
        p for p in (rt.get("entity_procedural_paths") or [])
        if (not jar_entities) or (p in jar_entities)
    ]
    for check_key, val, expected, cluster in [
        ("atlas:entity_procedural_fallbacks", len(real_entity_fallbacks), 0, "texture.entity.procedural_fallback"),
        ("atlas:particle_procedural_fallbacks", len(rt.get("particle_procedural_paths", [])), 0, "texture.particle.procedural_fallback"),
        ("atlas:gui_procedural_fallbacks", int(rt.get("gui_sprites_procedural", -1)), 0, "texture.gui.procedural_fallback"),
        ("atlas:extras_procedural_fallbacks", int(rt.get("atlas_extras_fallback_count", -1)), 0, "texture.extras.procedural_fallback"),
        ("atlas:title_panorama_6faces", bool(rt.get("gui_panorama", False)), True, "texture.panorama.missing"),
    ]:
        if val != expected:
            record(check_key, "texture_2d", VERDICT_DIFF, f"got={val} expected={expected}")
            findings.append(
                RenderFinding(
                    "texture_2d", check_key, "procedural_fallback", cluster,
                    expected, val, f"{check_key} fell back to procedural/incomplete (got={val}, expected={expected})",
                )
            )
        else:
            record(check_key, "texture_2d", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 2. GUI 9-Slice Sprite Metadata Parity (.mcmeta)
    # ------------------------------------------------------------------
    v_gui_sprites: dict[str, dict[str, Any]] = vanilla.get("gui_sprites", {})
    m_nine_slices: dict[str, dict[str, int]] = megu.get("gui_nine_slices", {})
    for sprite_key, m_border in m_nine_slices.items():
        lid = f"nine_slice:{sprite_key}"
        vinfo = v_gui_sprites.get(sprite_key)
        if vinfo is None:
            record(lid, "sprite_9slice", VERDICT_UNKNOWN, "sprite_not_in_vanilla_jar")
            continue
        v_border = vinfo.get("nine_slice")
        if v_border != m_border:
            record(lid, "sprite_9slice", VERDICT_DIFF, f"v={v_border} m={m_border}")
            findings.append(
                RenderFinding(
                    "sprite_9slice", lid, "nine_slice_mismatch", "sprite.nine_slice.border",
                    v_border, m_border, f"9-slice border mismatch on '{sprite_key}': Vanilla={v_border} vs Megu={m_border}",
                )
            )
        else:
            record(lid, "sprite_9slice", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 3. Exhaustive BlockState Variants BakedModel Parity (ALL ~9,000+ variants!)
    # ------------------------------------------------------------------
    m_models: dict[str, dict[str, Any]] = megu.get("blockstate_models", {})
    variant_list = vanilla.get("all_variant_states") or vanilla.get("blockstates", [])
    by_block_variants: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for vs in variant_list:
        by_block_variants[vs["block"]].append(vs)

    for bname, vlist in sorted(by_block_variants.items()):
        lid = f"model:{bname}"
        zero_states: list[str] = []
        bad_uv_total = 0
        bad_norm_total = 0
        missing_texs: set[str] = set()
        probed_any = False
        for vs in vlist:
            mres = m_models.get(vs["state"]) or m_models.get(bname)
            if mres is None:
                continue
            probed_any = True
            qcount = int(mres.get("quad_count", 0))
            bad_uv_total += int(mres.get("bad_uv_quads", 0))
            bad_norm_total += int(mres.get("bad_normal_quads", 0))
            for mt in mres.get("missing_textures") or []:
                missing_texs.add(mt)
            if bool(vs["expects_quads"]) and qcount == 0:
                zero_states.append(vs["state"])
        if not probed_any:
            record(lid, "block_model", VERDICT_UNKNOWN, "not_probed")
        elif zero_states:
            record(lid, "block_model", VERDICT_DIFF, f"zero_quad_variants={len(zero_states)}")
            findings.append(
                RenderFinding(
                    "block_model", lid, "zero_quad_black_hole", "model.zero_quad_black_hole",
                    ">=1 quads", 0, f"Block '{bname}' has {len(zero_states)} variant(s) baking to 0 quads: {zero_states[:2]}",
                )
            )
        elif bad_uv_total > 0:
            record(lid, "block_model", VERDICT_DIFF, f"bad_uv_quads={bad_uv_total}")
            findings.append(
                RenderFinding(
                    "block_model", lid, "bad_uv_quad", "model.bad_uv",
                    0, bad_uv_total, f"Block '{bname}' emitted {bad_uv_total} quad(s) with NaN or OOB UVs",
                )
            )
        elif bad_norm_total > 0:
            record(lid, "block_model", VERDICT_DIFF, f"bad_normal_quads={bad_norm_total}")
            findings.append(
                RenderFinding(
                    "block_model", lid, "bad_normal_quad", "model.bad_normal",
                    0, bad_norm_total, f"Block '{bname}' emitted {bad_norm_total} quad(s) with degenerate/NaN normals",
                )
            )
        elif missing_texs:
            mt_list = sorted(missing_texs)
            record(lid, "block_model", VERDICT_DIFF, f"missing_textures={mt_list[:3]}")
            findings.append(
                RenderFinding(
                    "block_model", lid, "missing_model_texture", "model.missing_texture_ref",
                    "all_in_blocks_atlas", mt_list, f"Block '{bname}' references texture(s) absent from blocks atlas: {mt_list[:3]}",
                )
            )
        else:
            record(lid, "block_model", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 3b. Production BlockTable Audit across ALL ~26,684 Vanilla States
    #     (Detects false OPAQUE / ALL_FACES occlusion -> 3D BLACK HOLES,
    #      plus solid blocks wrongly demoted to cutout like melon/pumpkin!)
    # ------------------------------------------------------------------
    m_btable: dict[str, dict[str, Any]] = megu.get("block_table", {})
    v_rt: dict[str, str] = vanilla.get("render_types", {})
    v_solid: dict[str, bool] = vanilla.get("solid_render", {})
    for bname, bt in sorted(m_btable.items()):
        lid = f"btable:{bname}"
        v_layer = v_rt.get(bname, "solid")
        is_solid_render = v_solid.get(bname)
        any_opaque = bool(bt.get("any_opaque", False))
        any_opaque_full = bool(bt.get("any_opaque_full", False))
        any_full_occ = bool(bt.get("any_full_occlusion", any_opaque_full))
        default_opaque_full = bool(bt.get("default_opaque_full", False))
        default_full_occ = bool(bt.get("default_full_occlusion", default_opaque_full))
        wl_missing = int(bt.get("waterlogged_missing_fluid", 0))
        if v_layer in ("cutout", "translucent", "tripwire") and (any_opaque or any_full_occ):
            record(lid, "block_table_3d", VERDICT_DIFF, f"vanilla={v_layer} megu=OPAQUE/ALL_FACES")
            findings.append(
                RenderFinding(
                    "block_table_3d", lid, "false_opaque_occlusion", "btable.non_solid_layer_marked_opaque",
                    v_layer, "OPAQUE|ALL_FACES", f"Block '{bname}' is Vanilla '{v_layer}' but Megu BlockTable marks it OPAQUE or ALL_FACES (black transparent holes!)",
                )
            )
        elif v_layer == "cutout_mipped" and is_solid_render is False and (any_opaque_full or any_full_occ):
            record(lid, "block_table_3d", VERDICT_DIFF, "cutout_mipped_non_solid_marked_opaque_full")
            findings.append(
                RenderFinding(
                    "block_table_3d", lid, "false_opaque_occlusion", "btable.cutout_mipped_non_solid_black_hole",
                    "non_occluding_cutout", "OPAQUE|ALL_FACES",
                    f"Block '{bname}' is cutout_mipped with isSolidRender=false but Megu BlockTable marks it OPAQUE or ALL_FACES (3D black hole!)",
                )
            )
        elif is_solid_render is False and (default_opaque_full or default_full_occ) and v_layer != "cutout_mipped":
            record(lid, "block_table_3d", VERDICT_DIFF, "isSolidRender_false_marked_opaque_full")
            findings.append(
                RenderFinding(
                    "block_table_3d", lid, "false_opaque_occlusion", "btable.non_solid_marked_opaque_full",
                    "non_occluding", "OPAQUE|ALL_FACES",
                    f"Block '{bname}' has Vanilla isSolidRender=false but Megu default state is OPAQUE or ALL_FACES (culls neighbors -> 3D black hole!)",
                )
            )
        elif v_layer == "solid" and is_solid_render is True and not any_opaque_full:
            record(lid, "block_table_3d", VERDICT_DIFF, "solid_block_wrongly_non_opaque")
            findings.append(
                RenderFinding(
                    "block_table_3d", lid, "solid_wrongly_cutout", "btable.solid_wrongly_cutout",
                    "OPAQUE|ALL_FACES", "non_opaque",
                    f"Block '{bname}' is Vanilla solid+isSolidRender=true but Megu has no OPAQUE|ALL_FACES state",
                )
            )
        elif wl_missing > 0:
            record(lid, "block_table_3d", VERDICT_DIFF, f"waterlogged_missing_fluid={wl_missing}")
            findings.append(
                RenderFinding(
                    "block_table_3d", lid, "waterlogged_missing_fluid", "btable.waterlogged_missing_fluid",
                    0, wl_missing, f"Block '{bname}' has {wl_missing} waterlogged=true state(s) missing WATERLOGGED flag",
                )
            )
        else:
            record(lid, "block_table_3d", VERDICT_MATCH)

    # 3c. All Vanilla 1.21.1 Item Model texture references vs Megu blocks atlas
    for im_name, tex_refs in sorted(vanilla.get("item_models", {}).items()):
        lid = f"item_model:{im_name}"
        missing = [
            t
            for t in tex_refs
            if (t.startswith(("block/", "item/")) and t not in m_blocks_atlas and f"minecraft:{t}" not in m_blocks_atlas)
        ]
        if missing:
            record(lid, "item_model", VERDICT_DIFF, f"missing_textures={missing[:3]}")
            findings.append(
                RenderFinding(
                    "item_model", lid, "missing_model_texture", "item_model.missing_texture_ref",
                    "all_in_blocks_atlas", missing,
                    f"Item model '{im_name}' references texture(s) absent from blocks atlas: {missing[:3]}",
                )
            )
        else:
            record(lid, "item_model", VERDICT_MATCH)

    # Extra 2D asset integrity checks (colormaps, animated .mcmeta, BER UVs)
    for chk in megu.get("asset_checks", []):
        cid = f"asset2d:{chk['id']}"
        if not chk.get("ok"):
            cat = str(chk.get("failure_category") or "texture_missing")
            record(cid, "texture_2d", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                RenderFinding(
                    "texture_2d", cid, cat, f"asset2d.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(cid, "texture_2d", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 4. 3D Black-Hole Culling, Visibility Graph & Chunk Seam Probes
    # ------------------------------------------------------------------
    cull_cases: list[dict[str, Any]] = megu.get("culling_3d", [])
    for c in cull_cases:
        cid = f"cull3d:{c['id']}"
        passed = bool(c.get("ok"))
        if not passed:
            cat = str(c.get("failure_category") or "black_hole_face_cull")
            record(cid, "culling_3d", VERDICT_DIFF, str(c.get("detail", "")))
            findings.append(
                RenderFinding(
                    "culling_3d", cid, cat, f"culling3d.{c['id']}",
                    c.get("expected"), c.get("actual"), str(c.get("detail", "")),
                )
            )
        else:
            record(cid, "culling_3d", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 5. 3D Lighting & Lightmap Black-Spot Probes
    # ------------------------------------------------------------------
    light_cases: list[dict[str, Any]] = megu.get("lighting_3d", [])
    for l in light_cases:
        lid = f"light3d:{l['id']}"
        passed = bool(l.get("ok"))
        if not passed:
            cat = str(l.get("failure_category") or "light_blackout")
            record(lid, "lighting_3d", VERDICT_DIFF, str(l.get("detail", "")))
            findings.append(
                RenderFinding(
                    "lighting_3d", lid, cat, f"lighting3d.{l['id']}",
                    l.get("expected"), l.get("actual"), str(l.get("detail", "")),
                )
            )
        else:
            record(lid, "lighting_3d", VERDICT_MATCH)

    # Summarize 3-valued ledger
    by_dim: dict[str, dict[str, Any]] = {}
    all_entries = list(ledger.values())
    for dim in sorted({e["dimension"] for e in all_entries}):
        items = [e for e in all_entries if e["dimension"] == dim]
        m = sum(1 for e in items if e["status"] == VERDICT_MATCH)
        d = sum(1 for e in items if e["status"] == VERDICT_DIFF)
        u = sum(1 for e in items if e["status"] == VERDICT_UNKNOWN)
        by_dim[dim] = {
            "total": len(items),
            "match": m,
            "diff": d,
            "unknown": u,
            "match_pct": round((m / len(items) * 100.0) if items else 0.0, 2),
        }

    tot_m = sum(1 for e in all_entries if e["status"] == VERDICT_MATCH)
    tot_d = sum(1 for e in all_entries if e["status"] == VERDICT_DIFF)
    tot_u = sum(1 for e in all_entries if e["status"] == VERDICT_UNKNOWN)

    # Cluster findings
    grouped: dict[str, list[RenderFinding]] = defaultdict(list)
    for f in findings:
        grouped[f.cluster_id].append(f)
    clusters = [
        {
            "cluster_id": cid,
            "dimension": fs[0].dimension,
            "category": fs[0].category,
            "occurrences": len(fs),
            "sample_items": [f.item_id for f in fs[:5]],
            "sample_detail": fs[0].detail,
        }
        for cid, fs in sorted(grouped.items(), key=lambda kv: (-len(kv[1]), kv[0]))
    ]

    verdict = VERDICT_DIFF if tot_d > 0 else (VERDICT_UNKNOWN if tot_u > 0 else VERDICT_MATCH)
    return {
        "schema": "megu-render-parity-report/1",
        "verdict": verdict,
        "ledger": {
            "total": len(all_entries),
            "match": tot_m,
            "diff": tot_d,
            "unknown": tot_u,
            "match_pct": round((tot_m / len(all_entries) * 100.0) if all_entries else 0.0, 2),
            "by_dimension": by_dim,
        },
        "clusters": clusters,
        "findings_count": len(findings),
        "sample_findings": [asdict(f) for f in findings[:40]],
    }
