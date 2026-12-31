# SPDX-License-Identifier: LGPL-3.0-or-later
"""Impact-ranked Fix Planner (`triage`) and 5-line Baseline Delta Comparator (`compare`)."""
from __future__ import annotations

import json
from collections import defaultdict
from pathlib import Path
from typing import Any

# Owner map linking canonical diff cluster prefixes to (megu_owner, vanilla_owner).
CLUSTER_OWNERS: list[tuple[str, str, str]] = [
    ("slot_highlight.", "client-ui/src/container_screen.rs + draw.rs", "AbstractContainerScreen.renderSlotHighlight"),
    ("z_order.slot_highlight", "client-ui/src/container_screen.rs", "AbstractContainerScreen.render"),
    ("drag_ghost_fill.", "client-ui/src/container_screen.rs", "AbstractContainerScreen.renderSlot"),
    ("slot_hitbox.", "client-ui/src/container_screen.rs (slot_at/slot_rect)", "AbstractContainerScreen.isHovering"),
    ("slot_layout.", "client-ui/src/container_screen.rs (ALL_VANILLA_MENUS)", "net.minecraft.world.inventory.*Menu"),
    ("tooltip.", "client-ui/src/draw.rs + container_screen.rs", "TooltipRenderUtil.renderTooltipBackground"),
    ("font.glyph_missing", "client-ui/src/font_cjk.rs + glyph_cache.rs", "FontManager + UnihexProvider"),
    ("env.", "client-ui/src/state/ui_state_core.rs + core/ui_contract", "Window.calculateScale"),
    ("packet.", "client-ui/src/container_screen.rs (click_mode)", "AbstractContainerMenu.clicked"),
    ("text.", "client-ui/src/container_screen.rs + draw.rs", "Font.drawString / AbstractContainerScreen.renderLabels"),
    ("screen_backdrop.", "client-ui/src/layout/ + draw.rs", "Screen.renderTransparentBackground / DeathScreen.renderDeathBackground"),
    ("edit_box_selection.", "client-ui/src/draw.rs + layout/", "EditBox.renderHighlight (RenderType.guiTextHighlight)"),
    ("widget_geom.", "client-ui/src/layout/", "TitleScreen / PauseScreen / DeathScreen / OptionsScreen"),
    ("side_effect.", "client-ui/src/state/ + client-gpu/src/window/", "SoundManager / GLFW cursor / ClipboardManager / Narrator"),
]


def _resolve_owner(cluster_id: str) -> tuple[str, str]:
    for prefix, megu_owner, vanilla_owner in CLUSTER_OWNERS:
        if cluster_id.startswith(prefix):
            return megu_owner, vanilla_owner
    return ("client-ui/src/", "net.minecraft.client.gui.*")


def build_triage_plan(report: dict[str, Any]) -> dict[str, Any]:
    """Group diff clusters by Megu owner and rank by total Ledger + case unlock impact."""
    clusters = report.get("diff_clusters") or []
    ledger_entries = (report.get("ledger") or {}).get("entries") or []

    # Map cluster_id -> impacted ledger entries
    cluster_ledger: dict[str, set[str]] = defaultdict(set)
    for e in ledger_entries:
        for cid in e.get("diff_clusters") or []:
            cluster_ledger[cid].add(e["id"])

    by_owner: dict[str, dict[str, Any]] = {}
    for cl in clusters:
        cid = cl["cluster_id"]
        megu_owner, vanilla_owner = _resolve_owner(cid)
        bucket = by_owner.setdefault(
            megu_owner,
            {
                "megu_owner": megu_owner,
                "vanilla_owners": set(),
                "clusters": [],
                "occurrences": 0,
                "impacted_cases": set(),
                "impacted_ledger_ids": set(),
            },
        )
        bucket["vanilla_owners"].add(vanilla_owner)
        bucket["clusters"].append(cid)
        bucket["occurrences"] += int(cl.get("occurrences", 0))
        bucket["impacted_cases"].update(cl.get("sample_cases") or [])
        bucket["impacted_ledger_ids"].update(cluster_ledger.get(cid, set()))

    ranked = []
    for b in by_owner.values():
        ranked.append(
            {
                "megu_owner": b["megu_owner"],
                "vanilla_owners": sorted(b["vanilla_owners"]),
                "cluster_count": len(b["clusters"]),
                "clusters": sorted(b["clusters"]),
                "occurrences": b["occurrences"],
                "ledger_unlock_count": len(b["impacted_ledger_ids"]),
                "ledger_ids": sorted(b["impacted_ledger_ids"]),
            }
        )
    ranked.sort(key=lambda r: (-r["ledger_unlock_count"], -r["occurrences"], r["megu_owner"]))
    return {"schema": "megu-gui-triage-plan/1", "items": ranked}


def format_triage_compact(plan: dict[str, Any]) -> str:
    items = plan.get("items") or []
    if not items:
        return "TRIAGE: 0 diff clusters (all observed items MATCH!)"
    lines = [f"=== GUI PARITY IMPACT-RANKED FIX PLAN ({len(items)} owner groups) ==="]
    for i, it in enumerate(items, 1):
        c_preview = ", ".join(it["clusters"][:3])
        if len(it["clusters"]) > 3:
            c_preview += f" (+{len(it['clusters']) - 3})"
        lines.append(
            f"  P{i} [unlocks {it['ledger_unlock_count']:2d} ledger, x{it['occurrences']:3d} hits] "
            f"{it['megu_owner']}  <=  {it['vanilla_owners'][0]}"
        )
        lines.append(f"      clusters: {c_preview}")
    return "\n".join(lines)


def compare_reports(baseline: dict[str, Any], current: dict[str, Any]) -> dict[str, Any]:
    """Compute compact delta between two saved `megu-gui-parity-report/1` JSON files."""
    b_req = (baseline.get("ledger") or {}).get("required") or {}
    c_req = (current.get("ledger") or {}).get("required") or {}
    b_tot = (baseline.get("ledger") or {}).get("total") or {}
    c_tot = (current.get("ledger") or {}).get("total") or {}

    b_entries = {e["id"]: e["status"] for e in (baseline.get("ledger") or {}).get("entries") or []}
    c_entries = {e["id"]: e["status"] for e in (current.get("ledger") or {}).get("entries") or []}

    newly_matched = sorted(k for k, v in c_entries.items() if v == "MATCH" and b_entries.get(k) != "MATCH")
    regressions = sorted(k for k, v in c_entries.items() if v == "DIFF" and b_entries.get(k) == "MATCH")
    newly_observed = sorted(k for k, v in c_entries.items() if v != "UNKNOWN" and b_entries.get(k) == "UNKNOWN")

    b_clusters = {c["cluster_id"] for c in baseline.get("diff_clusters") or []}
    c_clusters = {c["cluster_id"] for c in current.get("diff_clusters") or []}

    return {
        "schema": "megu-gui-parity-delta/1",
        "required_match_delta": int(c_req.get("match", 0)) - int(b_req.get("match", 0)),
        "required_diff_delta": int(c_req.get("diff", 0)) - int(b_req.get("diff", 0)),
        "total_match_delta": int(c_tot.get("match", 0)) - int(b_tot.get("match", 0)),
        "total_unknown_delta": int(c_tot.get("unknown", 0)) - int(b_tot.get("unknown", 0)),
        "newly_matched": newly_matched,
        "regressions": regressions,
        "newly_observed": newly_observed,
        "resolved_clusters": sorted(b_clusters - c_clusters),
        "new_clusters": sorted(c_clusters - b_clusters),
    }


def format_compare_compact(delta: dict[str, Any]) -> str:
    lines = [
        f"DELTA req_match={delta['required_match_delta']:+d} req_diff={delta['required_diff_delta']:+d} "
        f"| full_match={delta['total_match_delta']:+d} full_unknown={delta['total_unknown_delta']:+d} "
        f"| regressions={len(delta['regressions'])}",
        f"  resolved_clusters ({len(delta['resolved_clusters'])}): {', '.join(delta['resolved_clusters'][:6]) or '(none)'}",
        f"  new_clusters      ({len(delta['new_clusters'])}): {', '.join(delta['new_clusters'][:6]) or '(none)'}",
    ]
    if delta["regressions"]:
        lines.append(f"  REGRESSIONS: {', '.join(delta['regressions'][:8])}")
    return "\n".join(lines)


def load_json(path: str | Path) -> dict[str, Any]:
    return json.loads(Path(path).read_text(encoding="utf-8"))


_VANILLA_CLASS_HINTS: list[tuple[str, str]] = [
    ("slot_highlight", "AbstractContainerScreen.renderSlotHighlight"),
    ("z_order.slot_highlight", "AbstractContainerScreen.render"),
    ("drag_ghost_fill", "AbstractContainerScreen.renderSlot"),
    ("slot_hitbox", "AbstractContainerScreen.isHovering"),
    ("tooltip", "TooltipRenderUtil.renderTooltipBackground"),
    ("edit_box", "EditBox.renderHighlight"),
    ("screen_backdrop", "Screen.renderTransparentBackground"),
    ("widget_geom.back_to_game", "PauseScreen.createPauseMenu"),
    ("widget_geom.advancements", "PauseScreen.createPauseMenu"),
    ("widget_geom.stats", "PauseScreen.createPauseMenu"),
    ("widget_geom.disconnect", "PauseScreen.createPauseMenu"),
    ("widget_geom.options", "PauseScreen.createPauseMenu"),
    ("widget_geom.search_box", "SelectWorldScreen.init"),
    ("widget_geom.respawn", "DeathScreen.init"),
    ("widget_geom.singleplayer", "TitleScreen.createNormalMenuOptions"),
    ("side_effect.sounds", "AbstractWidget.playDownSound"),
]

_MEGU_SLICE_HINTS: list[tuple[str, str]] = [
    ("slot_highlight", "client-ui/src/container_screen.rs:render_slots"),
    ("drag_ghost_fill", "client-ui/src/container_screen.rs:render_slots"),
    ("slot_hitbox", "client-ui/src/container_screen.rs:slot_at"),
    ("edit_box", "client-ui/src/layout/ctx.rs:textfield"),
    ("widget_geom.back_to_game", "client-ui/src/layout/screens_modal.rs:pause"),
    ("widget_geom.advancements", "client-ui/src/layout/screens_modal.rs:pause"),
    ("widget_geom.stats", "client-ui/src/layout/screens_modal.rs:pause"),
    ("widget_geom.disconnect", "client-ui/src/layout/screens_modal.rs:pause"),
    ("widget_geom.options", "client-ui/src/layout/screens_modal.rs:pause"),
    ("widget_geom.respawn", "client-ui/src/layout/screens_modal.rs:death"),
    ("side_effect", "client-ui/src/state/ui_state_input.rs:handle_click"),
]


def build_bug_bundle(
    report: dict[str, Any],
    target: str | None = None,
    *,
    max_lines: int = 110,
    repo_root: Path | None = None,
) -> list[str]:
    """One-shot differential debug bundle: diff sample + Vanilla 1.21.1 ref + Megu slice."""
    import subprocess
    import sys

    root = repo_root or Path(__file__).resolve().parents[2]
    clusters = report.get("diff_clusters") or []
    if not clusters:
        return ["BUG-BUNDLE: 0 diff clusters in report (all observed cases MATCH!)"]

    matched = []
    if target:
        t_low = target.lower()
        for cl in clusters:
            cid = cl.get("cluster_id", "")
            cases = cl.get("sample_cases") or []
            if t_low in cid.lower() or any(t_low in c.lower() for c in cases):
                matched.append(cl)
    if not matched:
        matched = clusters[:3]

    primary = matched[0]
    cid = primary["cluster_id"]
    megu_owner, vanilla_owner = _resolve_owner(cid)
    out = [
        f"=== GUI PARITY BUG-BUNDLE (target={target or 'top'} | matched={len(matched)}/{len(clusters)} clusters) ===",
        f"PRIMARY: [{primary['category']}] {cid} (x{primary['occurrences']} in {primary['cases_count']} case(s): {primary.get('sample_cases')[:4]})",
        f"OWNERS : Megu={megu_owner}  <=  Vanilla={vanilla_owner}",
    ]
    for cl in matched[:4]:
        s = cl["sample"]
        out.append(
            f"  DIFF {cl['cluster_id']} @ {s.get('case_id')}[step {s.get('step_index')}] "
            f"field={s.get('field')}: vanilla={s.get('vanilla')} vs megu={s.get('megu')}"
        )

    vref = next((v for p, v in _VANILLA_CLASS_HINTS if cid.startswith(p)), None)
    mslice = next((m for p, m in _MEGU_SLICE_HINTS if cid.startswith(p)), None)

    rem = max(20, max_lines - len(out))
    half = max(12, rem // 2)
    if vref:
        parts = vref.split(".", 1)
        cmd = [sys.executable, str(root / "tools" / "vanilla_ref.py"), "java", parts[0]]
        if len(parts) == 2:
            cmd.append(parts[1])
        proc = subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=False)
        vlines = (proc.stdout or proc.stderr).splitlines()
        out.append(f"--- VANILLA 1.21.1 ({vref}) ---")
        out.extend(vlines[: half - 1])
        if len(vlines) > half - 1:
            out.append(f"... (+{len(vlines) - (half - 1)} lines)")

    if mslice and len(out) < max_lines - 4:
        from tools.megu_cli.index import load_or_update_index, slice_target
        idx, _ = load_or_update_index()
        cap = max(10, max_lines - len(out) - 2)
        _, mtxt = slice_target(idx, mslice, max_lines=cap)
        out.append(f"--- MEGU ({mslice}) ---")
        out.extend(mtxt.splitlines()[:cap])

    return out[:max_lines]


def probe_case_pixels(
    case_id: str,
    *,
    slot: int | None = None,
    rect_str: str | None = None,
    out_png: str | None = None,
) -> dict[str, Any]:
    """Run WarmMeguDaemon on a named scenario, rasterize PNG, and inspect exact RGBA + draw ops."""
    from tools.gui_parity.megu_daemon import WarmMeguDaemon
    from tools.gui_parity.scenarios import (
        all_menus_scenarios,
        boundary_scenarios,
        non_container_scenarios,
        pairwise_scenarios,
        required_scenarios,
    )
    from tools.pixel_parity import decode_png_rgba

    all_sc = (
        required_scenarios()
        + non_container_scenarios()
        + boundary_scenarios()
        + all_menus_scenarios()
        + pairwise_scenarios()
    )
    sc = next((s for s in all_sc if s.case_id == case_id), None)
    if sc is None:
        avail = [s.case_id for s in required_scenarios()[:6]]
        raise ValueError(f"unknown case_id '{case_id}' (e.g. {avail})")

    png_path = Path(out_png or f"/data/tmp/megu-gui-parity-tier2/probe_{case_id}.png")
    png_path.parent.mkdir(parents=True, exist_ok=True)
    req = json.loads(json.dumps(sc.request))
    req["steps"][-1]["capture_raster_png"] = str(png_path)

    with WarmMeguDaemon() as md:
        trace = md.query(req)

    env = trace["env"]
    w, h, rgba = decode_png_rgba(png_path.read_bytes())
    step = trace["steps"][-1]
    ops = step.get("draw_ops", [])

    roi: tuple[int, int, int, int]
    if rect_str:
        rx, ry, rw, rh = (int(v) for v in rect_str.split(",")[0:4])
        roi = (rx, ry, rw, rh)
    elif slot is not None:
        sl = next((s for s in trace.get("slot_layout", []) if int(s["index"]) == slot), None)
        if sl is None:
            raise ValueError(f"slot {slot} not in case '{case_id}' slot_layout")
        roi = (int(env["left_pos"]) + int(sl["x"]), int(env["top_pos"]) + int(sl["y"]), 16, 16)
    else:
        roi = (0, 0, min(16, w), min(16, h))

    rx, ry, rw, rh = roi

    def px(x: int, y: int) -> list[int] | None:
        if x < 0 or y < 0 or x >= w or y >= h:
            return None
        i = (y * w + x) * 4
        return [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]

    uniq = sorted({tuple(px(rx + dx, ry + dy)) for dy in range(rh) for dx in range(rw) if px(rx + dx, ry + dy)})
    interesting = [
        {"role": o["role"], "kind": o["kind"], "order": o["order"], "rect": o["rect"], "color": o["color"], "layer": o["layer"]}
        for o in ops
        if o.get("role") in ("slot_highlight", "slot_item", "drag_ghost_fill", "edit_box_selection", "tooltip_bg")
    ]
    return {
        "case_id": case_id,
        "png": str(png_path),
        "image_size": [w, h],
        "roi": {"x": rx, "y": ry, "w": rw, "h": rh},
        "samples": {
            "outside_tl": px(rx - 1, ry - 1),
            "corner_tl": px(rx, ry),
            "edge_top": px(rx + rw // 2, ry),
            "center": px(rx + rw // 2, ry + rh // 2),
            "corner_br": px(rx + rw - 1, ry + rh - 1),
        },
        "unique_colors_in_roi": len(uniq),
        "sample_colors": [list(c) for c in uniq[:6]],
        "semantic_ops": interesting[:8],
    }
