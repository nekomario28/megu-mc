# SPDX-License-Identifier: LGPL-3.0-or-later
"""Semantic GUI Differential Comparator & Root-Cause Clusterer.

Strictly distinguishes FillRect vs FillGradient vs BorderRect even on identical
rectangles, and verifies color, alpha, blend, layer, depth_test, gradient, clip,
z-order (including item-vs-highlight ordering), hit-test boundaries, focus/state,
packets, side effects, and per-glyph font resolution (including CJK missing glyphs).
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import asdict, dataclass
from typing import Any

from .schema import VERDICT_DIFF, VERDICT_MATCH, VERDICT_UNKNOWN, Verdict


@dataclass
class DiffFinding:
    case_id: str
    step_index: int
    category: str
    cluster_id: str
    field: str
    vanilla: Any
    megu: Any
    detail: str


def _ops_by_role(ops: list[dict[str, Any]], role: str) -> list[dict[str, Any]]:
    return [op for op in ops if op.get("role") == role]


def _color_rgb(c: dict[str, Any] | None) -> tuple[int, int, int] | None:
    if not isinstance(c, dict):
        return None
    return (int(c["r"]), int(c["g"]), int(c["b"]))


def _color_alpha(c: dict[str, Any] | None) -> int | None:
    if not isinstance(c, dict):
        return None
    return int(c["a"])


def _compare_fill_role(
    case_id: str,
    step_idx: int,
    role: str,
    v_ops: list[dict[str, Any]],
    m_ops: list[dict[str, Any]],
    out: list[DiffFinding],
) -> None:
    v_list = _ops_by_role(v_ops, role)
    m_list = _ops_by_role(m_ops, role)
    if len(v_list) != len(m_list):
        out.append(
            DiffFinding(
                case_id,
                step_idx,
                f"{role}_count_mismatch",
                f"{role}.count",
                f"{role}.count",
                len(v_list),
                len(m_list),
                f"Vanilla emitted {len(v_list)} '{role}' op(s), Megu emitted {len(m_list)}",
            )
        )
    for idx in range(min(len(v_list), len(m_list))):
        vo, mo = v_list[idx], m_list[idx]
        # 1. Kind: FillRect vs BorderRect vs FillGradient are STRICTLY distinct!
        if vo.get("kind") != mo.get("kind"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "draw_kind_mismatch",
                    f"{role}.kind_{vo.get('kind')}_vs_{mo.get('kind')}",
                    f"{role}[{idx}].kind",
                    vo.get("kind"),
                    mo.get("kind"),
                    f"Same role '{role}' has different primitive semantics: Vanilla={vo.get('kind')} vs Megu={mo.get('kind')}",
                )
            )
        # 2. Rect geometry
        if vo.get("rect") != mo.get("rect"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "rect_mismatch",
                    f"{role}.rect",
                    f"{role}[{idx}].rect",
                    vo.get("rect"),
                    mo.get("rect"),
                    f"Bounding rect mismatch on '{role}'",
                )
            )
        # 3. Color RGB & Alpha separately (so alpha mutations fire alpha_mismatch cleanly)
        if _color_rgb(vo.get("color")) != _color_rgb(mo.get("color")):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "color_rgb_mismatch",
                    f"{role}.color_rgb",
                    f"{role}[{idx}].color.rgb",
                    _color_rgb(vo.get("color")),
                    _color_rgb(mo.get("color")),
                    f"RGB mismatch on '{role}'",
                )
            )
        if _color_alpha(vo.get("color")) != _color_alpha(mo.get("color")):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "alpha_mismatch",
                    f"{role}.alpha",
                    f"{role}[{idx}].color.a",
                    _color_alpha(vo.get("color")),
                    _color_alpha(mo.get("color")),
                    f"Alpha mismatch on '{role}': Vanilla={_color_alpha(vo.get('color'))} vs Megu={_color_alpha(mo.get('color'))}",
                )
            )
        # 4. Gradient bottom color
        if vo.get("color_bottom") != mo.get("color_bottom"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "gradient_mismatch",
                    f"{role}.gradient",
                    f"{role}[{idx}].color_bottom",
                    vo.get("color_bottom"),
                    mo.get("color_bottom"),
                    f"Gradient color_bottom mismatch on '{role}'",
                )
            )
        # 5. Blend / layer / depth_test
        if (vo.get("layer"), vo.get("blend"), vo.get("depth_test")) != (
            mo.get("layer"),
            mo.get("blend"),
            mo.get("depth_test"),
        ):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "blend_layer_mismatch",
                    f"{role}.blend_layer",
                    f"{role}[{idx}].layer_blend_depth",
                    (vo.get("layer"), vo.get("blend"), vo.get("depth_test")),
                    (mo.get("layer"), mo.get("blend"), mo.get("depth_test")),
                    f"RenderType/blend/depth semantics mismatch on '{role}'",
                )
            )
        # 6. Clip scissor
        if vo.get("clip") != mo.get("clip"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "clip_mismatch",
                    f"{role}.clip",
                    f"{role}[{idx}].clip",
                    vo.get("clip"),
                    mo.get("clip"),
                    f"Scissor clip mismatch on '{role}'",
                )
            )


def _compare_z_relation(
    case_id: str,
    step_idx: int,
    role_a: str,
    role_b: str,
    v_ops: list[dict[str, Any]],
    m_ops: list[dict[str, Any]],
    out: list[DiffFinding],
) -> None:
    """Compare relative draw ordering between two overlapping primitives at the same slot rect."""
    v_as = _ops_by_role(v_ops, role_a)
    v_bs = _ops_by_role(v_ops, role_b)
    m_as = _ops_by_role(m_ops, role_a)
    m_bs = _ops_by_role(m_ops, role_b)
    if not (v_as and v_bs and m_as and m_bs):
        return

    def overlapping_pair(alist: list[dict[str, Any]], blist: list[dict[str, Any]]) -> tuple[int, int] | None:
        for a in alist:
            ra = a["rect"]
            for b in blist:
                rb = b["rect"]
                if abs(ra["x"] - rb["x"]) <= 2 and abs(ra["y"] - rb["y"]) <= 2:
                    return (int(a["order"]), int(b["order"]))
        return None

    vp = overlapping_pair(v_as, v_bs)
    mp = overlapping_pair(m_as, m_bs)
    if vp is None or mp is None:
        return
    v_after = vp[0] > vp[1]
    m_after = mp[0] > mp[1]
    if v_after != m_after:
        out.append(
            DiffFinding(
                case_id,
                step_idx,
                "z_order_mismatch",
                f"z_order.{role_a}_vs_{role_b}",
                f"z_order({role_a} after {role_b})",
                v_after,
                m_after,
                f"Vanilla draws {role_a} {'OVER' if v_after else 'UNDER'} {role_b} (orders {vp}), "
                f"Megu draws {role_a} {'OVER' if m_after else 'UNDER'} {role_b} (orders {mp})",
            )
        )


def _compare_text_and_glyphs(
    case_id: str,
    step_idx: int,
    v_ops: list[dict[str, Any]],
    m_ops: list[dict[str, Any]],
    out: list[DiffFinding],
) -> None:
    v_texts = [op for op in v_ops if op.get("kind") == "TextRun"]
    m_texts = [op for op in m_ops if op.get("kind") == "TextRun"]

    # Match text runs by role first, then by exact text content
    for vt in v_texts:
        role = vt.get("role", "text")
        text = vt.get("text", "")
        cand = [mt for mt in m_texts if mt.get("role") == role and mt.get("text") == text]
        if not cand:
            cand = [mt for mt in m_texts if mt.get("text") == text]
        if not cand and role in ("probe_label", "inventory_title"):
            cand = [mt for mt in m_texts if mt.get("role") == role]
        if not cand:
            if role in ("probe_label", "tooltip_text", "slot_count"):
                out.append(
                    DiffFinding(
                        case_id,
                        step_idx,
                        "text_missing",
                        f"text.{role}.missing",
                        f"text.{role}",
                        text,
                        None,
                        f"Expected TextRun '{text}' ({role}) missing in Megu",
                    )
                )
            continue
        mt = cand[0]
        # Scissor clip parity on text runs
        if vt.get("clip") != mt.get("clip"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "clip_mismatch",
                    f"text.{role}.clip",
                    f"text.{role}.clip",
                    vt.get("clip"),
                    mt.get("clip"),
                    f"Text '{text}' clip scissor mismatch: Vanilla={vt.get('clip')} vs Megu={mt.get('clip')}",
                )
            )
        # Text color parity on key verified roles (catches silent color/dimming drift)
        if role in ("probe_label", "slot_count", "edit_box_text") and _color_rgb(vt.get("color")) != _color_rgb(mt.get("color")):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "text_color_mismatch",
                    f"text.{role}.color",
                    f"text.{role}.color",
                    _color_rgb(vt.get("color")),
                    _color_rgb(mt.get("color")),
                    f"Text '{text}' RGB color mismatch: Vanilla={_color_rgb(vt.get('color'))} vs Megu={_color_rgb(mt.get('color'))}",
                )
            )
        # Drop-shadow parity
        if vt.get("drop_shadow") != mt.get("drop_shadow"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "text_shadow_mismatch",
                    f"text.{role}.drop_shadow",
                    f"text.{role}.drop_shadow",
                    vt.get("drop_shadow"),
                    mt.get("drop_shadow"),
                    f"Text '{text}' drop_shadow mismatch: Vanilla={vt.get('drop_shadow')} vs Megu={mt.get('drop_shadow')}",
                )
            )
        # Per-glyph coverage parity (catches CJK missing glyphs when Vanilla JAR is absent!)
        v_glyphs = vt.get("glyphs") or []
        m_glyphs = mt.get("glyphs") or []
        m_by_cp = {g.get("codepoint"): g for g in m_glyphs}
        missing_chars: list[str] = []
        for vg in v_glyphs:
            cp = vg.get("codepoint")
            mg = m_by_cp.get(cp)
            if not vg.get("missing") and (mg is None or mg.get("missing")):
                missing_chars.append(str(vg.get("ch", f"U+{cp:04X}")))
        if missing_chars:
            uniq = "".join(dict.fromkeys(missing_chars))
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "cjk_glyph_missing",
                    "font.glyph_missing_vs_vanilla",
                    f"text.{role}.glyphs",
                    "covered_by_vanilla_font",
                    f"missing:{uniq}",
                    f"Megu fell back to missing glyph box for '{uniq}' in '{text}' while Vanilla resolved real glyphs",
                )
            )


def _compare_sprites(
    case_id: str,
    step_idx: int,
    v_ops: list[dict[str, Any]],
    m_ops: list[dict[str, Any]],
    out: list[DiffFinding],
) -> None:
    """Compare explicit Sprite draw ops (sprite key + rect) when emitted by Vanilla."""
    v_sp = [op for op in v_ops if op.get("kind") == "Sprite"]
    if not v_sp:
        return
    m_sp = [op for op in m_ops if op.get("kind") == "Sprite"]
    if len(v_sp) != len(m_sp):
        out.append(
            DiffFinding(
                case_id,
                step_idx,
                "sprite_mismatch",
                "sprite.count",
                "sprites.len",
                len(v_sp),
                len(m_sp),
                f"Sprite op count mismatch: Vanilla={len(v_sp)} vs Megu={len(m_sp)}",
            )
        )
        return
    for idx, (vs, ms) in enumerate(zip(v_sp, m_sp)):
        if vs.get("sprite") != ms.get("sprite") or vs.get("rect") != ms.get("rect"):
            out.append(
                DiffFinding(
                    case_id,
                    step_idx,
                    "sprite_mismatch",
                    f"sprite.{vs.get('role', 'sprite')}",
                    f"sprites[{idx}]",
                    {"sprite": vs.get("sprite"), "rect": vs.get("rect")},
                    {"sprite": ms.get("sprite"), "rect": ms.get("rect")},
                    f"Sprite '{vs.get('sprite')}' geometry/key mismatch",
                )
            )


def _compare_tooltip_gradient(
    case_id: str,
    step_idx: int,
    v_ops: list[dict[str, Any]],
    m_ops: list[dict[str, Any]],
    out: list[DiffFinding],
) -> None:
    v_grads = [op for op in v_ops if op.get("role") == "tooltip_bg" and op.get("kind") == "FillGradient"]
    if not v_grads:
        return
    m_grads = [op for op in m_ops if op.get("kind") == "FillGradient"]
    if not m_grads:
        out.append(
            DiffFinding(
                case_id,
                step_idx,
                "gradient_mismatch",
                "tooltip.missing_fill_gradient",
                "tooltip_bg.FillGradient",
                len(v_grads),
                0,
                "Vanilla TooltipRenderUtil emits vertical FillGradient border (0x505000FF->0x5028007F), Megu emitted 0 FillGradient ops",
            )
        )


def compare_traces(
    vanilla: dict[str, Any],
    megu: dict[str, Any],
) -> tuple[Verdict, list[DiffFinding]]:
    """Compare one Vanilla 1.21.1 trace and one Megu trace with strict 3-valued Verdict."""
    if not vanilla or not megu or vanilla.get("error") or megu.get("error"):
        return VERDICT_UNKNOWN, []

    case_id = str(vanilla.get("case_id", megu.get("case_id", "unknown")))
    findings: list[DiffFinding] = []

    # 1. Environment & GUI scale / panel origin parity
    ve, me = vanilla.get("env", {}), megu.get("env", {})
    for key in ("effective_scale", "gui_w", "gui_h", "left_pos", "top_pos"):
        if key in ve and key in me and ve[key] != me[key]:
            findings.append(
                DiffFinding(
                    case_id,
                    -1,
                    "env_scale_mismatch",
                    f"env.{key}",
                    f"env.{key}",
                    ve[key],
                    me[key],
                    f"Environment metric '{key}' diverged: Vanilla={ve[key]} vs Megu={me[key]}",
                )
            )

    # 1b. Full slot_layout geometry parity across ALL slots of the menu
    v_layout = vanilla.get("slot_layout")
    m_layout = megu.get("slot_layout")
    if isinstance(v_layout, list) and isinstance(m_layout, list):
        if len(v_layout) != len(m_layout):
            findings.append(
                DiffFinding(
                    case_id,
                    -1,
                    "slot_layout_count_mismatch",
                    "slot_layout.count",
                    "slot_layout.len",
                    len(v_layout),
                    len(m_layout),
                    f"Slot count diverged: Vanilla={len(v_layout)} vs Megu={len(m_layout)}",
                )
            )
        m_by_idx = {int(s["index"]): (int(s["x"]), int(s["y"])) for s in m_layout}
        for vs_l in v_layout:
            idx = int(vs_l["index"])
            vxy = (int(vs_l["x"]), int(vs_l["y"]))
            mxy = m_by_idx.get(idx)
            if mxy != vxy:
                findings.append(
                    DiffFinding(
                        case_id,
                        -1,
                        "slot_layout_coord_mismatch",
                        "slot_layout.coords",
                        f"slot_layout[{idx}]",
                        vxy,
                        mxy,
                        f"Slot {idx} origin diverged: Vanilla={vxy} vs Megu={mxy}",
                    )
                )

    v_steps = vanilla.get("steps") or []
    m_steps = megu.get("steps") or []
    if len(v_steps) != len(m_steps):
        findings.append(
            DiffFinding(
                case_id,
                -1,
                "step_count_mismatch",
                "trace.steps",
                "steps.len",
                len(v_steps),
                len(m_steps),
                "Step count mismatch between Vanilla and Megu",
            )
        )

    for s_idx in range(min(len(v_steps), len(m_steps))):
        vs, ms = v_steps[s_idx], m_steps[s_idx]
        v_ops = vs.get("draw_ops") or []
        m_ops = ms.get("draw_ops") or []

        # 2. Semantic draw op comparison
        _compare_fill_role(case_id, s_idx, "slot_highlight", v_ops, m_ops, findings)
        _compare_fill_role(case_id, s_idx, "drag_ghost_fill", v_ops, m_ops, findings)
        _compare_fill_role(case_id, s_idx, "screen_backdrop", v_ops, m_ops, findings)
        _compare_fill_role(case_id, s_idx, "edit_box_selection", v_ops, m_ops, findings)
        _compare_z_relation(case_id, s_idx, "slot_highlight", "slot_item", v_ops, m_ops, findings)
        _compare_z_relation(case_id, s_idx, "drag_ghost_fill", "slot_item", v_ops, m_ops, findings)
        _compare_tooltip_gradient(case_id, s_idx, v_ops, m_ops, findings)
        _compare_sprites(case_id, s_idx, v_ops, m_ops, findings)
        _compare_text_and_glyphs(case_id, s_idx, v_ops, m_ops, findings)

        # 3. Hit-test boundary probes
        v_hits = vs.get("hit_probes") or []
        m_hits = ms.get("hit_probes") or []
        for hi in range(min(len(v_hits), len(m_hits))):
            vh, mh = v_hits[hi], m_hits[hi]
            if (vh.get("target_kind"), vh.get("target_id")) != (mh.get("target_kind"), mh.get("target_id")):
                findings.append(
                    DiffFinding(
                        case_id,
                        s_idx,
                        "hit_test_mismatch",
                        "slot_hitbox.target_mismatch",
                        f"hit_probe[{hi}]@({vh.get('x')},{vh.get('y')})",
                        f"{vh.get('target_kind')}:{vh.get('target_id')}",
                        f"{mh.get('target_kind')}:{mh.get('target_id')}",
                        f"Hit test diverged at ({vh.get('x')},{vh.get('y')}): Vanilla={vh.get('target_kind')}:{vh.get('target_id')} vs Megu={mh.get('target_kind')}:{mh.get('target_id')}",
                    )
                )
            elif vh.get("hit_rect") != mh.get("hit_rect"):
                findings.append(
                    DiffFinding(
                        case_id,
                        s_idx,
                        "hit_rect_mismatch",
                        "slot_hitbox.rect_offset",
                        f"hit_probe[{hi}].hit_rect",
                        vh.get("hit_rect"),
                        mh.get("hit_rect"),
                        f"Hit box geometry diverged: Vanilla={vh.get('hit_rect')} vs Megu={mh.get('hit_rect')}",
                    )
                )

        # 3b. Widget layout geometry parity for non-container screens (ZERO skip list!)
        v_widgets = vs.get("widgets")
        m_widgets = ms.get("widgets")
        if isinstance(v_widgets, list) and isinstance(m_widgets, list):
            m_wmap = {w.get("id"): w.get("rect") for w in m_widgets}
            for vw in v_widgets:
                wid = vw.get("id")
                vr = vw.get("rect")
                mr = m_wmap.get(wid)
                if mr is None:
                    findings.append(
                        DiffFinding(
                            case_id,
                            s_idx,
                            "widget_missing",
                            f"widget_geom.{wid}.missing",
                            f"widgets.{wid}",
                            vr,
                            None,
                            f"Vanilla widget '{wid}' rect={vr} missing in Megu screen",
                        )
                    )
                elif mr != vr:
                    findings.append(
                        DiffFinding(
                            case_id,
                            s_idx,
                            "widget_rect_mismatch",
                            f"widget_geom.{wid}.rect",
                            f"widgets.{wid}.rect",
                            vr,
                            mr,
                            f"Widget '{wid}' rect diverged: Vanilla={vr} vs Megu={mr}",
                        )
                    )

        # 4. Focus & state transitions
        for st_key in ("hovered_slot", "focused_widget", "carried_item", "carried_count", "slots_snapshot", "edit_text"):
            if vs.get(st_key) != ms.get(st_key):
                findings.append(
                    DiffFinding(
                        case_id,
                        s_idx,
                        "state_mismatch",
                        f"state.{st_key}",
                        f"state.{st_key}",
                        vs.get(st_key),
                        ms.get(st_key),
                        f"State '{st_key}' diverged",
                    )
                )

        # 5. Outgoing packets
        v_pkts = vs.get("packets") or []
        m_pkts = ms.get("packets") or []
        if len(v_pkts) != len(m_pkts):
            findings.append(
                DiffFinding(
                    case_id,
                    s_idx,
                    "packet_count_mismatch",
                    "packet.count",
                    "packets.len",
                    len(v_pkts),
                    len(m_pkts),
                    f"Packet count diverged: Vanilla={len(v_pkts)} vs Megu={len(m_pkts)}",
                )
            )
        for pi in range(min(len(v_pkts), len(m_pkts))):
            vp, mp = v_pkts[pi], m_pkts[pi]
            for pk in ("kind", "container_id", "slot_num", "button_num", "click_type", "carried_item", "carried_count", "changed_slots"):
                if vp.get(pk) != mp.get(pk):
                    findings.append(
                        DiffFinding(
                            case_id,
                            s_idx,
                            "packet_field_mismatch",
                            f"packet.{pk}",
                            f"packets[{pi}].{pk}",
                            vp.get(pk),
                            mp.get(pk),
                            f"Packet field '{pk}' diverged: Vanilla={vp.get(pk)} vs Megu={mp.get(pk)}",
                        )
                    )

        # 6. Side effects (sounds, cursor, clipboard, narration)
        v_se = vs.get("side_effects") or {}
        m_se = ms.get("side_effects") or {}
        for sk in ("sounds", "cursor_shape", "clipboard", "narration"):
            if v_se.get(sk) != m_se.get(sk):
                findings.append(
                    DiffFinding(
                        case_id,
                        s_idx,
                        "side_effect_mismatch",
                        f"side_effect.{sk}",
                        f"side_effects.{sk}",
                        v_se.get(sk),
                        m_se.get(sk),
                        f"Side effect '{sk}' diverged",
                    )
                )

    verdict: Verdict = VERDICT_DIFF if findings else VERDICT_MATCH
    return verdict, findings


def cluster_findings(findings: list[DiffFinding]) -> list[dict[str, Any]]:
    """Aggregate raw findings into deduplicated root-cause clusters."""
    groups: dict[str, list[DiffFinding]] = defaultdict(list)
    for f in findings:
        groups[f.cluster_id].append(f)
    clusters: list[dict[str, Any]] = []
    for cid, items in sorted(groups.items(), key=lambda kv: (-len(kv[1]), kv[0])):
        sample = items[0]
        cases = sorted({i.case_id for i in items})
        clusters.append(
            {
                "cluster_id": cid,
                "category": sample.category,
                "occurrences": len(items),
                "cases_count": len(cases),
                "sample_cases": cases[:4],
                "sample": asdict(sample),
            }
        )
    return clusters
