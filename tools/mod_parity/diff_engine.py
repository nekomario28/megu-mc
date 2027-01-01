# SPDX-License-Identifier: LGPL-3.0-or-later
"""3-valued (MATCH / DIFF / UNKNOWN) Generic Mod Parity Differential Engine.

Produces:
  - 7-dimension Coverage Ledger (`loader_meta`, `mod_assets_2d`, `mod_models_3d`,
    `mod_btable_3d`, `mod_data_gameplay`, `mod_wire_sync`, `mod_isolation_sec`)
  - 4-tier summary (`T0_STATIC`, `T1_SEMANTIC`, `T2_PIXEL_BYTE`, `T3_LIVE_E2E`)
    compatible with `tools/megu_cli/ledger.py`
  - Root-Cause Diff Clustering
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import asdict, dataclass
from typing import Any

VERDICT_MATCH = "MATCH"
VERDICT_DIFF = "DIFF"
VERDICT_UNKNOWN = "UNKNOWN"


@dataclass
class ModFinding:
    dimension: str
    item_id: str
    category: str
    cluster_id: str
    expected: Any
    actual: Any
    detail: str


def compare_mod_traces(
    corpus: dict[str, Any],
    probe: dict[str, Any],
    hardcode: dict[str, Any],
) -> dict[str, Any]:
    """Compare synthetic unknown-mod corpus ground truth against Megu's real probe output."""
    ledger: dict[str, dict[str, Any]] = {}
    findings: list[ModFinding] = []

    def record(item_id: str, dimension: str, verdict: str, reason: str = "") -> None:
        ledger[item_id] = {"dimension": dimension, "verdict": verdict, "reason": reason}

    # ------------------------------------------------------------------
    # 1. loader_meta: Fabric / NeoForge / Forge / Jar-in-Jar generic load
    # ------------------------------------------------------------------
    m_loaders: dict[str, dict[str, Any]] = probe.get("loader_meta", {})
    for exp in corpus.get("expected_mods", []):
        mid = exp["mod_id"]
        lid = f"loader:{mid}"
        got = m_loaders.get(mid)
        if got is None:
            record(lid, "loader_meta", VERDICT_UNKNOWN, "not_probed")
            continue
        ok = bool(got.get("ok", False))
        got_id = str(got.get("mod_id") or "")
        nested_expected = list(exp.get("nested_mod_ids") or [])
        nested_got = list(got.get("nested_mod_ids") or [])
        if not ok or got_id != mid:
            record(lid, "loader_meta", VERDICT_DIFF, f"ok={ok} got_id={got_id}")
            findings.append(
                ModFinding(
                    "loader_meta", lid, "loader_meta_reject", f"loader.{exp['loader']}.reject",
                    mid, got_id, f"Unknown {exp['loader']} mod '{mid}' failed generic load: {got.get('error', '')}",
                )
            )
        elif any(n not in nested_got for n in nested_expected):
            record(lid, "loader_meta", VERDICT_DIFF, f"missing_jij={nested_expected}")
            findings.append(
                ModFinding(
                    "loader_meta", lid, "jij_missing", "loader.jij.dropped",
                    nested_expected, nested_got, f"Host mod '{mid}' lost nested Jar-in-Jar mod(s): expected={nested_expected}, got={nested_got}",
                )
            )
        else:
            record(lid, "loader_meta", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 2. mod_assets_2d: arbitrary-namespace textures, collision isolation, i18n
    # ------------------------------------------------------------------
    m_tex: dict[str, dict[str, Any]] = probe.get("mod_textures", {})
    for key, exp in sorted(corpus.get("expected_textures", {}).items()):
        lid = f"tex:{key}"
        got = m_tex.get(key)
        if got is None:
            record(lid, "mod_assets_2d", VERDICT_DIFF, "missing_texture")
            findings.append(
                ModFinding(
                    "mod_assets_2d", lid, "mod_texture_missing", "assets.mod_texture_missing",
                    exp, None, f"Mod texture '{key}' missing from loaded resource pack layers",
                )
            )
        elif int(got.get("w", 0)) != int(exp["w"]) or int(got.get("h", 0)) != int(exp["h"]):
            record(lid, "mod_assets_2d", VERDICT_DIFF, "dim_mismatch")
            findings.append(
                ModFinding(
                    "mod_assets_2d", lid, "mod_texture_dim", "assets.mod_texture_dim",
                    (exp["w"], exp["h"]), (got.get("w"), got.get("h")),
                    f"Mod texture '{key}' dimensions diverged",
                )
            )
        elif list(got.get("sample_rgba", [])) != list(exp["rgba"]):
            record(lid, "mod_assets_2d", VERDICT_DIFF, "rgba_collision_or_corrupt")
            findings.append(
                ModFinding(
                    "mod_assets_2d", lid, "namespace_collision", "assets.namespace_collision",
                    exp["rgba"], got.get("sample_rgba"),
                    f"Mod texture '{key}' pixel RGBA diverged (namespace clobber/collision!)",
                )
            )
        else:
            record(lid, "mod_assets_2d", VERDICT_MATCH)

    # Verify Vanilla texture integrity was NOT clobbered by loading mod JARs
    vanilla_guard = probe.get("vanilla_non_clobber")
    if vanilla_guard is None:
        record("asset:vanilla_non_clobber", "mod_assets_2d", VERDICT_UNKNOWN, "not_probed")
    elif not bool(vanilla_guard.get("ok")):
        record("asset:vanilla_non_clobber", "mod_assets_2d", VERDICT_DIFF, str(vanilla_guard.get("detail", "")))
        findings.append(
            ModFinding(
                "mod_assets_2d", "asset:vanilla_non_clobber", "vanilla_clobber", "assets.vanilla_clobbered",
                "vanilla_intact", vanilla_guard.get("detail"),
                f"Loading unknown mod JARs corrupted Vanilla texture(s): {vanilla_guard.get('detail')}",
            )
        )
    else:
        record("asset:vanilla_non_clobber", "mod_assets_2d", VERDICT_MATCH)

    # Verify en_us and ja_jp i18n keys for unknown mod namespaces
    m_i18n: dict[str, dict[str, str]] = probe.get("mod_translations", {})
    for locale, kv in sorted(corpus.get("expected_translations", {}).items()):
        got_loc = m_i18n.get(locale)
        for tk, tv in sorted(kv.items()):
            lid = f"i18n:{locale}:{tk}"
            if got_loc is None:
                record(lid, "mod_assets_2d", VERDICT_UNKNOWN, f"locale_{locale}_not_probed")
            elif got_loc.get(tk) != tv:
                record(lid, "mod_assets_2d", VERDICT_DIFF, f"got={got_loc.get(tk)!r}")
                findings.append(
                    ModFinding(
                        "mod_assets_2d", lid, "mod_i18n_missing", f"assets.i18n.{locale}",
                        tv, got_loc.get(tk), f"Mod translation '{tk}' ({locale}) mismatch",
                    )
                )
            else:
                record(lid, "mod_assets_2d", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 3. mod_models_3d: arbitrary-namespace variants & multipart baking
    # ------------------------------------------------------------------
    m_models: dict[str, dict[str, Any]] = probe.get("mod_models", {})
    for exp in corpus.get("expected_blockstates", []):
        st = exp["state"]
        lid = f"model:{st}"
        got = m_models.get(st)
        if got is None:
            record(lid, "mod_models_3d", VERDICT_UNKNOWN, "not_probed")
            continue
        qcount = int(got.get("quad_count", 0))
        bad_uv = int(got.get("bad_uv_quads", 0))
        bad_norm = int(got.get("bad_normal_quads", 0))
        missing_t = list(got.get("missing_textures") or [])
        if qcount < int(exp["min_quads"]):
            record(lid, "mod_models_3d", VERDICT_DIFF, f"quads={qcount}<{exp['min_quads']}")
            findings.append(
                ModFinding(
                    "mod_models_3d", lid, "mod_zero_quad_hole", "models.zero_quad_black_hole",
                    f">={exp['min_quads']}", qcount, f"Mod blockstate '{st}' baked only {qcount} quads (3D hole!)",
                )
            )
        elif bad_uv > 0 or bad_norm > 0:
            record(lid, "mod_models_3d", VERDICT_DIFF, f"bad_uv={bad_uv} bad_norm={bad_norm}")
            findings.append(
                ModFinding(
                    "mod_models_3d", lid, "mod_bad_geometry", "models.bad_uv_or_normal",
                    0, {"bad_uv": bad_uv, "bad_norm": bad_norm},
                    f"Mod blockstate '{st}' emitted bad UV/normal quads",
                )
            )
        elif missing_t:
            record(lid, "mod_models_3d", VERDICT_DIFF, f"missing_tex={missing_t}")
            findings.append(
                ModFinding(
                    "mod_models_3d", lid, "mod_missing_model_tex", "models.missing_texture_ref",
                    "all_resolved", missing_t, f"Mod blockstate '{st}' missing textures: {missing_t}",
                )
            )
        else:
            record(lid, "mod_models_3d", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 4. mod_btable_3d: dynamic mod state bands, StoredSection, 3D culling, light
    # ------------------------------------------------------------------
    btable_checks: list[dict[str, Any]] = probe.get("mod_btable_3d", [])
    if not btable_checks:
        record("btable3d:suite", "mod_btable_3d", VERDICT_UNKNOWN, "not_probed")
    for chk in btable_checks:
        lid = f"btable3d:{chk['id']}"
        if not bool(chk.get("ok")):
            cat = str(chk.get("failure_category") or "dynamic_state_bug")
            record(lid, "mod_btable_3d", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                ModFinding(
                    "mod_btable_3d", lid, cat, f"btable3d.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(lid, "mod_btable_3d", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 5. mod_data_gameplay: data/<ns>/ recipe, legacy recipes/, c: tags, loot
    # ------------------------------------------------------------------
    data_checks: list[dict[str, Any]] = probe.get("mod_data_gameplay", [])
    if not data_checks:
        record("data:suite", "mod_data_gameplay", VERDICT_UNKNOWN, "not_probed")
    for chk in data_checks:
        lid = f"data:{chk['id']}"
        if not bool(chk.get("ok")):
            cat = str(chk.get("failure_category") or "mod_data_drop")
            record(lid, "mod_data_gameplay", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                ModFinding(
                    "mod_data_gameplay", lid, cat, f"data.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(lid, "mod_data_gameplay", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 6. mod_wire_sync: MSY1/MSH1, MRS1, neoforge_wire, unsafe URL reject
    # ------------------------------------------------------------------
    wire_checks: list[dict[str, Any]] = probe.get("mod_wire_sync", [])
    if not wire_checks:
        record("wire:suite", "mod_wire_sync", VERDICT_UNKNOWN, "not_probed")
    for chk in wire_checks:
        lid = f"wire:{chk['id']}"
        if not bool(chk.get("ok")):
            cat = str(chk.get("failure_category") or "mod_wire_mismatch")
            record(lid, "mod_wire_sync", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                ModFinding(
                    "mod_wire_sync", lid, cat, f"wire.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(lid, "mod_wire_sync", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 7. mod_isolation_sec: traversal/corrupt fail-closed + generic hardcode audit
    # ------------------------------------------------------------------
    sec_checks: list[dict[str, Any]] = probe.get("mod_isolation_sec", [])
    if not sec_checks:
        record("sec:suite", "mod_isolation_sec", VERDICT_UNKNOWN, "not_probed")
    for chk in sec_checks:
        lid = f"sec:{chk['id']}"
        if not bool(chk.get("ok")):
            cat = str(chk.get("failure_category") or "security_bypass")
            record(lid, "mod_isolation_sec", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                ModFinding(
                    "mod_isolation_sec", lid, cat, f"sec.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(lid, "mod_isolation_sec", VERDICT_MATCH)

    hc_violations = list(hardcode.get("strict_violations") or [])
    if hc_violations:
        record("sec:generic_no_mod_hardcodes", "mod_isolation_sec", VERDICT_DIFF, f"violations={len(hc_violations)}")
        sample = hc_violations[0]
        findings.append(
            ModFinding(
                "mod_isolation_sec",
                "sec:generic_no_mod_hardcodes",
                "mod_hardcode_violation",
                "sec.generic_mod_hardcode",
                0,
                len(hc_violations),
                f"{len(hc_violations)} hardcoded famous mod ID(s) in strict generic pipeline, e.g. {sample['file']}:{sample['line']} \"{sample['mod_id']}\"",
            )
        )
    else:
        record("sec:generic_no_mod_hardcodes", "mod_isolation_sec", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 8. mod_substrate_connect: ModSpineHost + BlockCapabilityBus + mod-offload
    # ------------------------------------------------------------------
    sub_checks: list[dict[str, Any]] = probe.get("mod_substrate_connect", [])
    if not sub_checks:
        record("substrate:suite", "mod_substrate_connect", VERDICT_UNKNOWN, "not_probed")
    for chk in sub_checks:
        lid = f"substrate:{chk['id']}"
        if not bool(chk.get("ok")):
            cat = str(chk.get("failure_category") or "substrate_autobind_bug")
            record(lid, "mod_substrate_connect", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                ModFinding(
                    "mod_substrate_connect", lid, cat, f"substrate.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(lid, "mod_substrate_connect", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # 9. mod_hybrid_tiering: Per-Mod Hybrid Lane assignment & unique ownership
    # ------------------------------------------------------------------
    hy_checks: list[dict[str, Any]] = probe.get("mod_hybrid_tiering", [])
    if not hy_checks:
        record("hybrid:suite", "mod_hybrid_tiering", VERDICT_UNKNOWN, "not_probed")
    for chk in hy_checks:
        lid = f"hybrid:{chk['id']}"
        if not bool(chk.get("ok")):
            cat = str(chk.get("failure_category") or "hybrid_tier_bug")
            record(lid, "mod_hybrid_tiering", VERDICT_DIFF, str(chk.get("detail", "")))
            findings.append(
                ModFinding(
                    "mod_hybrid_tiering", lid, cat, f"hybrid.{chk['id']}",
                    chk.get("expected"), chk.get("actual"), str(chk.get("detail", "")),
                )
            )
        else:
            record(lid, "mod_hybrid_tiering", VERDICT_MATCH)

    # ------------------------------------------------------------------
    # Rollup by dimension, 4-tier ledger compatibility, and clusters
    # ------------------------------------------------------------------
    by_dim: dict[str, dict[str, int]] = defaultdict(lambda: {"total": 0, "match": 0, "diff": 0, "unknown": 0})
    for row in ledger.values():
        d = by_dim[row["dimension"]]
        d["total"] += 1
        d[row["verdict"].lower()] += 1

    total = len(ledger)
    n_match = sum(1 for r in ledger.values() if r["verdict"] == VERDICT_MATCH)
    n_diff = sum(1 for r in ledger.values() if r["verdict"] == VERDICT_DIFF)
    n_unk = sum(1 for r in ledger.values() if r["verdict"] == VERDICT_UNKNOWN)
    verdict = VERDICT_DIFF if n_diff > 0 else (VERDICT_UNKNOWN if n_unk > 0 else VERDICT_MATCH)

    def _dim_verdict(dims: tuple[str, ...]) -> str:
        sub = [r["verdict"] for r in ledger.values() if r["dimension"] in dims]
        if not sub:
            return VERDICT_UNKNOWN
        if VERDICT_DIFF in sub:
            return VERDICT_DIFF
        if VERDICT_UNKNOWN in sub:
            return VERDICT_UNKNOWN
        return VERDICT_MATCH

    tiers = {
        "T0_STATIC": VERDICT_DIFF if hc_violations else VERDICT_MATCH,
        "T1_SEMANTIC": _dim_verdict(("loader_meta", "mod_data_gameplay", "mod_wire_sync", "mod_isolation_sec", "mod_hybrid_tiering")),
        "T2_PIXEL_BYTE": _dim_verdict(("mod_assets_2d", "mod_models_3d", "mod_btable_3d")),
        "T3_LIVE_E2E": _dim_verdict(("mod_btable_3d", "mod_wire_sync", "mod_substrate_connect", "mod_hybrid_tiering")),
    }

    clusters_map: dict[str, list[ModFinding]] = defaultdict(list)
    for f in findings:
        clusters_map[f.cluster_id].append(f)
    clusters = [
        {
            "cluster_id": cid,
            "category": items[0].category,
            "dimension": items[0].dimension,
            "count": len(items),
            "sample_items": [it.item_id for it in items[:4]],
            "summary": items[0].detail,
        }
        for cid, items in sorted(clusters_map.items(), key=lambda kv: (-len(kv[1]), kv[0]))
    ]

    return {
        "schema": "megu-mod-parity-report/1",
        "verdict": verdict,
        "tiers": tiers,
        "ledger": {
            "total": total,
            "match": n_match,
            "diff": n_diff,
            "unknown": n_unk,
            "match_pct": round((n_match / total * 100.0) if total else 0.0, 2),
            "by_dimension": {
                k: {**v, "match_pct": round((v["match"] / v["total"] * 100.0) if v["total"] else 0.0, 2)}
                for k, v in sorted(by_dim.items())
            },
        },
        "hardcode_audit": hardcode,
        "clusters": clusters,
        "findings_count": len(findings),
        "sample_findings": [asdict(f) for f in findings[:25]],
    }
