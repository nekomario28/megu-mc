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
    # 3. Exhaustive BlockState BakedModel Parity (Zero-Quad Black Holes & Missing Textures)
    # ------------------------------------------------------------------
    m_models: dict[str, dict[str, Any]] = megu.get("blockstate_models", {})
    for bs in vanilla.get("blockstates", []):
        bname = bs["block"]
        lid = f"model:{bname}"
        expects = bool(bs["expects_quads"])
        mres = m_models.get(bname)
        if mres is None:
            record(lid, "block_model", VERDICT_UNKNOWN, "not_probed")
            continue
        qcount = int(mres.get("quad_count", 0))
        bad_uvs = int(mres.get("bad_uv_quads", 0))
        missing_texs = list(mres.get("missing_textures") or [])
        if expects and qcount == 0:
            record(lid, "block_model", VERDICT_DIFF, "zero_quad_black_hole")
            findings.append(
                RenderFinding(
                    "block_model", lid, "zero_quad_black_hole", "model.zero_quad_black_hole",
                    ">=1 quads", 0, f"Block '{bs['state']}' has Vanilla elements but Megu baked 0 quads (invisible/black hole!)",
                )
            )
        elif bad_uvs > 0:
            record(lid, "block_model", VERDICT_DIFF, f"bad_uv_quads={bad_uvs}")
            findings.append(
                RenderFinding(
                    "block_model", lid, "bad_uv_quad", "model.bad_uv",
                    0, bad_uvs, f"Block '{bs['state']}' emitted {bad_uvs} quad(s) with NaN or out-of-range UVs",
                )
            )
        elif missing_texs:
            record(lid, "block_model", VERDICT_DIFF, f"missing_textures={missing_texs[:3]}")
            findings.append(
                RenderFinding(
                    "block_model", lid, "missing_model_texture", "model.missing_texture_ref",
                    "all_in_blocks_atlas", missing_texs, f"Block '{bs['state']}' references texture(s) absent from blocks atlas: {missing_texs[:3]}",
                )
            )
        else:
            record(lid, "block_model", VERDICT_MATCH)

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
