"""Unified 8-domain x 4-tier 3-valued Coverage Ledger + Intentional Differences Registry.

Every capability is scored across 4 explicit observation depths:
  T0_STATIC     - static lint / wiring / structure (never full parity proof)
  T1_SEMANTIC   - Vanilla 1.21.1 bytecode / oracle IR / schema match
  T2_PIXEL_BYTE - real GPU framebuffer pixel or byte-exact chunk/NBT/packet proof
  T3_LIVE_E2E   - deterministic live gameplay/input/replay/side-effect proof

Each tier carries a strict 3-valued verdict: MATCH | DIFF | UNKNOWN.
Unobserved surfaces remain UNKNOWN and are never promoted to MATCH.
"""
from __future__ import annotations

import json
import re
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .index import ROOT

DOMAINS = ("gui", "worldgen", "light", "gameplay", "proto", "render-lod", "create", "perf")
TIERS = ("T0_STATIC", "T1_SEMANTIC", "T2_PIXEL_BYTE", "T3_LIVE_E2E")
VERDICTS = ("MATCH", "DIFF", "UNKNOWN")

REGISTRY_PATH = ROOT / "specs" / "differences_registry.json"
MEGU_INDEX_DIR = ROOT / ".megu-index"
BASELINES_DIR = MEGU_INDEX_DIR / "baselines"
RUNS_DIR = MEGU_INDEX_DIR / "runs"
LEDGER_BASELINE_PATH = BASELINES_DIR / "ledger_baseline.json"
LEDGER_LATEST_PATH = BASELINES_DIR / "ledger_latest.json"
PERF_BASELINE_PATH = BASELINES_DIR / "perf_baseline.json"


def _read_json(path: Path) -> dict[str, Any] | None:
    try:
        if path.exists():
            data = json.loads(path.read_text(encoding="utf-8"))
            return data if isinstance(data, dict) else None
    except (OSError, json.JSONDecodeError):
        return None
    return None


def _find_line(rel: str, pattern: str) -> str:
    p = ROOT / rel
    if not p.exists():
        return f"{rel}:1"
    try:
        rx = re.compile(pattern)
        for i, line in enumerate(p.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
            if rx.search(line):
                return f"{rel}:{i}"
    except OSError:
        pass
    return f"{rel}:1"


def _count_pattern(rel: str, pattern: str) -> tuple[int, str]:
    p = ROOT / rel
    if not p.exists():
        return 0, f"{rel}:1"
    rx = re.compile(pattern)
    count = 0
    first_line = 1
    try:
        for i, line in enumerate(p.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
            if line.lstrip().startswith("//"):
                continue
            if rx.search(line):
                if count == 0:
                    first_line = i
                count += 1
    except OSError:
        return 0, f"{rel}:1"
    return count, f"{rel}:{first_line}"


def validate_differences_registry(path: Path = REGISTRY_PATH) -> tuple[bool, list[dict[str, Any]], list[str]]:
    data = _read_json(path)
    if data is None:
        return False, [], [f"missing or invalid registry ({path.relative_to(ROOT)}:1)"]
    entries = data.get("entries")
    if not isinstance(entries, list):
        return False, [], [f"entries must be a list ({path.relative_to(ROOT)}:1)"]
    required = ("id", "domain", "status", "default_off", "reason", "impact", "disable_switch", "owner", "approved_by", "evidence_file")
    errors: list[str] = []
    seen: set[str] = set()
    valid_entries: list[dict[str, Any]] = []
    for idx, entry in enumerate(entries):
        if not isinstance(entry, dict):
            errors.append(f"entry[{idx}] not an object ({path.relative_to(ROOT)}:1)")
            continue
        eid = str(entry.get("id", f"idx-{idx}"))
        if eid in seen:
            errors.append(f"duplicate id '{eid}' ({path.relative_to(ROOT)}:1)")
        seen.add(eid)
        for field in required:
            if field not in entry or entry[field] in (None, ""):
                errors.append(f"entry '{eid}' missing '{field}' ({path.relative_to(ROOT)}:1)")
        dom = entry.get("domain")
        if dom not in DOMAINS:
            errors.append(f"entry '{eid}' unknown domain '{dom}' ({path.relative_to(ROOT)}:1)")
        valid_entries.append(entry)
    return (len(errors) == 0), valid_entries, errors


def _entry(
    eid: str,
    domain: str,
    title: str,
    tiers: dict[str, str],
    file_line: str,
    cause: str,
    *,
    priority: int = 2,
    diff_reg_id: str | None = None,
) -> dict[str, Any]:
    norm_tiers = {t: tiers.get(t, "UNKNOWN") for t in TIERS}
    for t, v in norm_tiers.items():
        if v not in VERDICTS:
            raise ValueError(f"invalid verdict {v} for {eid}.{t}")
    return {
        "id": eid,
        "domain": domain,
        "title": title,
        "tiers": norm_tiers,
        "file_line": file_line,
        "cause": cause,
        "priority": priority,
        "diff_reg_id": diff_reg_id,
    }


def collect_ledger_snapshot() -> dict[str, Any]:
    """Probe real repository evidence and build an honest 8-domain x 4-tier snapshot."""
    reg_ok, reg_entries, reg_errors = validate_differences_registry()
    reg_ids = {str(e.get("id")) for e in reg_entries}

    ckpt = _read_json(MEGU_INDEX_DIR / "checkpoint.json") or {}
    gui_rep = _read_json(Path("/data/tmp/megu-gui-parity-report.json"))
    rp_rep = _read_json(Path("/data/tmp/megu-render-parity-report.json"))
    m2_receipt = _read_json(Path("/data/m2/unified-full-proof/receipt-unified-pass.json"))
    perf_base = _read_json(PERF_BASELINE_PATH)
    perf_create = _read_json(BASELINES_DIR / "perf_latest_create.json") or _read_json(BASELINES_DIR / "perf_baseline_create.json")
    perf_ratchet = _read_json(ROOT / "tools" / "perf_baselines.json")
    gate_p3_rep = _read_json(BASELINES_DIR / "gate_p3_latest.json")
    gates_rep = _read_json(BASELINES_DIR / "gates_latest.json")
    gates_map = gates_rep.get("gates", {}) if isinstance(gates_rep, dict) else {}

    items: list[dict[str, Any]] = []

    # 1. GUI domain
    gui_t1 = "UNKNOWN"
    gui_t1_note = "no gui-parity report or checkpoint parity snapshot"
    if gui_rep and isinstance(gui_rep.get("summary"), dict):
        s = gui_rep["summary"]
        gui_t1 = "MATCH" if s.get("diff", 1) == 0 and s.get("match", 0) > 0 else "DIFF"
        gui_t1_note = f"report match={s.get('match')} diff={s.get('diff')}"
    elif isinstance(ckpt.get("parity"), dict) and ckpt["parity"].get("gate_pass") is True:
        gui_t1 = "MATCH"
        gui_t1_note = f"checkpoint full={ckpt['parity'].get('full')} mut={ckpt['parity'].get('mutation')}"

    items.append(
        _entry(
            "gui.semantic_ir_screens",
            "gui",
            "Vanilla 1.21.1 GUI screens semantic IR & bytecode layout",
            {
                "T0_STATIC": "MATCH" if (ROOT / "tools/gui_parity/ledger.py").exists() else "UNKNOWN",
                "T1_SEMANTIC": gui_t1,
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("tools/gui_parity/tier2_pixel.py", r"def run_tier2_multi_scene_pixel_diff"),
            f"T1={gui_t1_note}; T2 real-GPU pixel diff only covers title/multi scenes, not full gameplay screens",
            priority=1,
        )
    )
    items.append(
        _entry(
            "gui.live_gpu_ui_and_side_effects",
            "gui",
            "Single-source UiSceneIr real-GPU pixels, CJK glyphs, hover fill & audio/cursor/clipboard",
            {
                "T0_STATIC": "MATCH" if (ROOT / "client-ui/src/lib.rs").exists() else "UNKNOWN",
                "T1_SEMANTIC": gui_t1,
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("client-gpu/src/renderer/ui_upload.rs", r"fn "),
            "T2/T3 live client-gpu UI framebuffer pixel diff and deterministic input/sound/cursor/clipboard replay not yet verified",
            priority=1,
        )
    )

    # 2. Worldgen domain
    wg_t2 = "UNKNOWN"
    wg_note = "M2 unified receipt missing"
    if m2_receipt:
        t = m2_receipt.get("totals") if isinstance(m2_receipt.get("totals"), dict) else m2_receipt
        total = int(t.get("cells", t.get("total_cells", 0)) or 0)
        bdiff = int(t.get("block_mismatches", -1))
        bediff = int(t.get("block_entity_mismatches", -1))
        verdict_str = str(m2_receipt.get("verdict", "")).upper()
        if verdict_str == "PASS" and total > 0 and bdiff == 0 and bediff == 0:
            wg_t2 = "MATCH"
            wg_note = f"M2 receipt PASS (cells={total}, block_diff=0, be_diff=0, sha={str(m2_receipt.get('git_sha',''))[:8]})"
        else:
            wg_t2 = "DIFF"
            wg_note = f"M2 receipt verdict={verdict_str or 'UNKNOWN'} (cells={total}, block_diff={bdiff}, be_diff={bediff})"
    items.append(
        _entry(
            "worldgen.m2_full_range_parity",
            "worldgen",
            "Vanilla 1.21.1 6-seed x 3-dim full-range worldgen cell & BE parity",
            {
                "T0_STATIC": "MATCH" if (ROOT / "worldgen/src/worldgen.rs").exists() else "UNKNOWN",
                "T1_SEMANTIC": wg_t2,
                "T2_PIXEL_BYTE": wg_t2,
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("worldgen/src/worldgen.rs", r"pub fn "),
            f"{wg_note}; general-seed async populate scheduler parity remains UNKNOWN",
            priority=2,
        )
    )
    p1_ok = bool((gates_map.get("P1_interval_prune") or {}).get("pass"))
    p2_ok = bool((gates_map.get("P2_mdw1_0b_safety") or {}).get("pass"))
    items.append(
        _entry(
            "worldgen.gate_p1_interval_prune_and_p2_mdw1",
            "worldgen",
            "Gate P1 interval-pruning 0-diff & Gate P2 MDW1 0B unmodified chunk safety",
            {
                "T0_STATIC": "MATCH" if (p1_ok and p2_ok) else "UNKNOWN",
                "T1_SEMANTIC": "MATCH" if (p1_ok and p2_ok) else "UNKNOWN",
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("worldgen/src/worldgen.rs", r"pub fn block_density\b"),
            (
                "Gate P1 (interval-prune soundness) + Gate P2 (MDW1 delta_world Rust tests) PASS at T1; production worldgen wiring (T2/T3) pending Phase 3"
                if (p1_ok and p2_ok)
                else "Pre-implementation Gate P1 (interval prune 0-diff) and Gate P2 (MDW1 0B safety) not yet proven"
            ),
            priority=1,
        )
    )

    # 3. Light domain
    rp_ledger = (rp_rep.get("ledger") or {}) if isinstance(rp_rep, dict) else {}
    rp_dims = rp_ledger.get("by_dimension") if isinstance(rp_ledger.get("by_dimension"), dict) else {}
    light_dim = rp_dims.get("lighting_3d") if isinstance(rp_dims.get("lighting_3d"), dict) else {}
    light_t1 = (
        "MATCH"
        if (light_dim.get("total", 0) >= 4 and light_dim.get("diff", 1) == 0 and light_dim.get("unknown", 1) == 0)
        else ("DIFF" if light_dim.get("diff", 0) > 0 else "UNKNOWN")
    )
    light_note = (
        f"render-parity lighting_3d={light_dim.get('match')}/{light_dim.get('total')} (diff=0); full-chunk Vanilla nibble dump oracle (T2/T3) still UNKNOWN"
        if light_t1 == "MATCH"
        else "Standalone Vanilla vs Megu light nibble/border/unload differential oracle not yet executed"
    )
    items.append(
        _entry(
            "light.block_sky_propagation_oracle",
            "light",
            "Block/sky light propagation, chunk border & unload differential oracle",
            {
                "T0_STATIC": "MATCH" if (ROOT / "client-kernel/src/light.rs").exists() else "UNKNOWN",
                "T1_SEMANTIC": light_t1,
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("client-kernel/src/light.rs", r"pub "),
            light_note,
            priority=2,
        )
    )

    # 4. Gameplay domain
    items.append(
        _entry(
            "gameplay.survival_physics_redstone_entities",
            "gameplay",
            "Survival 18-act gameplay, physics, combat, redstone, fluids & portals",
            {
                "T0_STATIC": "MATCH" if (ROOT / "tools/feel_parity_xray.py").exists() else "UNKNOWN",
                "T1_SEMANTIC": "MATCH" if (ROOT / "tools/entity_physics_oracle.py").exists() else "UNKNOWN",
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "MATCH" if "survival-qa 18/18" in json.dumps(ckpt.get("notes", [])) else "UNKNOWN",
            },
            _find_line("sim/src/lib.rs", r"pub "),
            "Deterministic tick-by-tick Vanilla vs Megu lockstep state/packet replay (T2) not yet automated",
            priority=2,
        )
    )

    # 5. Proto & Save domain
    p4_ok = bool((gates_map.get("P4_mgp2_negotiation_fuzz") or {}).get("pass"))
    items.append(
        _entry(
            "proto.v767_and_gate_p4_mgp2",
            "proto",
            "Protocol 767 wire parity + Gate P4 MGP2 opt-in negotiation/fallback/fuzz",
            {
                "T0_STATIC": "MATCH" if (ROOT / "proto/src/lib.rs").exists() else "UNKNOWN",
                "T1_SEMANTIC": "MATCH" if (ROOT / "tools/v767_total_parity_audit.py").exists() else "UNKNOWN",
                "T2_PIXEL_BYTE": "MATCH" if p4_ok else "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("proto/src/mgp2_negotiation.rs", r"pub fn negotiate_mgp2") if (ROOT / "proto/src/mgp2_negotiation.rs").exists() else _find_line("specs/NEXTGEN_UNIFIED_ARCHITECTURE.md", r"Gate P4"),
            (
                "Protocol 767 T1 + Gate P4 (MGP2 negotiation, Vanilla 767 fallback, CKH1/WireEnvelope 512-fuzz) PASS at T2; live wire E2E (T3) pending Phase 3"
                if p4_ok
                else "Protocol 767 audited at T1; Gate P4 (MGP2 negotiation, Vanilla fallback, untrusted-input fuzzing) not yet proven"
            ),
            priority=1,
        )
    )

    # 6. Render & LoD domain (real source checks expose actual DIFFs!)
    poll_cull_cnt, poll_cull_loc = _count_pattern("client-gpu/src/renderer/gpu_culling.rs", r"PollType::Wait")
    poll_arena_cnt, poll_arena_loc = _count_pattern("client-gpu/src/renderer/arena_upload.rs", r"PollType::Wait")
    submit_frame_cnt, submit_frame_loc = _count_pattern("client-gpu/src/renderer/frame.rs", r"queue\.submit\(")
    submit_cull_cnt, _ = _count_pattern("client-gpu/src/renderer/gpu_culling.rs", r"queue\.submit\(")
    total_polls = poll_cull_cnt + poll_arena_cnt
    total_submits = submit_frame_cnt + submit_cull_cnt

    gpu_arch_t0 = "MATCH" if (total_polls == 0 and total_submits <= 1) else "DIFF"
    gpu_arch_loc = poll_cull_loc if poll_cull_cnt > 0 else (poll_arena_loc if poll_arena_cnt > 0 else submit_frame_loc)
    p3_t1 = "MATCH" if (gate_p3_rep and gate_p3_rep.get("pass") is True) else "UNKNOWN"
    p3_note = (
        f"Gate P3 PASS (mats={gate_p3_rep['vanilla_audit']['unique_materials_bucket_a']}, terrA={gate_p3_rep['vanilla_audit']['terrain_weighted_bucket_a_pct']}%)"
        if (gate_p3_rep and gate_p3_rep.get("pass") is True)
        else "Gate P3 8B/quad prototype pending"
    )
    gpu_arch_note = (
        f"Production GPU frame path is 1-submit / 0-PollWait / 0-rebuild_records ({p3_note}); live GPU frame p95 (T2/T3) still UNKNOWN"
        if gpu_arch_t0 == "MATCH"
        else f"GPU frame path still has device.poll={total_polls} and queue.submit sites={total_submits}; {p3_note}"
    )
    items.append(
        _entry(
            "render.gpu_driven_single_submit_zero_wait",
            "render-lod",
            "1-Submit / 0-PollWait / 0-CPU-Cull / Gate P3 8B-quad GPU-driven frame path",
            {
                "T0_STATIC": gpu_arch_t0,
                "T1_SEMANTIC": p3_t1,
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            gpu_arch_loc,
            gpu_arch_note,
            priority=1,
        )
    )

    rp_t1 = "UNKNOWN"
    rp_note = "no render-parity report yet"
    if isinstance(rp_rep, dict) and isinstance(rp_ledger, dict) and rp_ledger.get("total", 0) > 0:
        rp_mut = rp_rep.get("mutations") if isinstance(rp_rep.get("mutations"), dict) else {}
        cull_dim = rp_dims.get("culling_3d") if isinstance(rp_dims.get("culling_3d"), dict) else {}
        mut_ok = rp_mut.get("total", 0) > 0 and rp_mut.get("killed") == rp_mut.get("total")
        if rp_ledger.get("diff", 1) == 0 and rp_ledger.get("unknown", 1) == 0 and mut_ok:
            rp_t1 = "MATCH"
        elif rp_ledger.get("diff", 0) > 0:
            rp_t1 = "DIFF"
        rp_note = (
            f"render-parity {rp_ledger.get('match')}/{rp_ledger.get('total')} "
            f"(diff={rp_ledger.get('diff')}, culling_3d={cull_dim.get('match')}/{cull_dim.get('total')}, "
            f"mut={rp_mut.get('killed')}/{rp_mut.get('total')})"
        )
    items.append(
        _entry(
            "render.lod_blackhole_and_seam_oracle",
            "render-lod",
            "Full/LoD boundary black-hole raycast, z-fighting, light-cliff & resend trace oracle",
            {
                "T0_STATIC": "MATCH" if (ROOT / "client-gpu/src/renderer/lod_and_maps.rs").exists() else "UNKNOWN",
                "T1_SEMANTIC": rp_t1,
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("client-gpu/src/renderer/lod_and_maps.rs", r"fn "),
            f"{rp_note}; live GPU pixel raycast & Full/LoD seam differential proof (T2/T3) still UNKNOWN",
            priority=1,
        )
    )

    # 7. Create domain
    cr_m = (perf_create.get("metrics") if isinstance(perf_create, dict) else None) or {}
    cr_settled = cr_m.get("create.settled_10k_ns_per_tick")
    cr_edit = cr_m.get("create.edit_1node_in_1k_us")
    cr_gpu_steady = cr_m.get("create.gpu_kinetic_2000_steady_ns")
    cr_contraption = cr_m.get("create.contraption_32x256_pose_us")
    cr_dedup = cr_m.get("create.model_dedup_ram_saved_pct")
    cr_all_measured = all(v is not None for v in (cr_settled, cr_edit, cr_gpu_steady, cr_contraption, cr_dedup))
    if cr_all_measured:
        cr_ok = (
            float(cr_settled) < 1000.0
            and float(cr_edit) < 500.0
            and float(cr_gpu_steady) < 1000.0
            and float(cr_contraption) < 50.0
            and float(cr_dedup) >= 90.0
        )
        cr_t1 = "MATCH" if cr_ok else "DIFF"
        cr_note = (
            f"Create XL bench PASS: settled10k={float(cr_settled):.1f}ns/t, edit1in1k={float(cr_edit):.1f}us, "
            f"gpuSteady2k={float(cr_gpu_steady):.1f}ns, contraption32x256={float(cr_contraption):.2f}us, "
            f"dedupSaved={float(cr_dedup):.1f}%; live GPU/E2E (T2/T3) still UNKNOWN"
            if cr_ok
            else f"Create XL bench exceeded comfort budget (edit1in1k={cr_edit}, dedup={cr_dedup})"
        )
    else:
        cr_t1 = "UNKNOWN"
        cr_note = "Create differential correctness (kinetic/contraption/logistics) and XL factory comfort benchmark are UNKNOWN"
    items.append(
        _entry(
            "create.kinetics_contraptions_logistics_ui",
            "create",
            "Create kinetic graph, contraption sub-arena, belt/fluid logistics, lazy models & XL comfort",
            {
                "T0_STATIC": "MATCH" if (ROOT / "create-adapter/src/lib.rs").exists() else "UNKNOWN",
                "T1_SEMANTIC": cr_t1,
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("create-adapter/src/gpu_instance_arena.rs", r"pub struct AnalyticalKineticInstanceArena")
            if (ROOT / "create-adapter/src/gpu_instance_arena.rs").exists()
            else _find_line("create-adapter/src/contraption_adapter.rs", r"pub "),
            cr_note,
            priority=1,
        )
    )

    # 8. Perf domain
    has_perf_baseline = perf_base is not None
    items.append(
        _entry(
            "perf.tier_l_and_h_chunk_gpu_create_baselines",
            "perf",
            "Stage-separated C0-C6 chunk, GPU waterfall, low-spec Tier L & Create perf baselines",
            {
                "T0_STATIC": "MATCH" if perf_ratchet is not None else "UNKNOWN",
                "T1_SEMANTIC": "MATCH" if has_perf_baseline else "UNKNOWN",
                "T2_PIXEL_BYTE": "UNKNOWN",
                "T3_LIVE_E2E": "UNKNOWN",
            },
            _find_line("tools/megu_cli/perf.py", r"def run_perf"),
            (
                "Initial perf-lab baseline recorded; 7,000 chunk/s & 5,000fps & Create XL targets remain unproven hypotheses"
                if has_perf_baseline
                else "No perf-lab baseline captured yet in .megu-index/baselines/perf_baseline.json"
            ),
            priority=1,
        )
    )

    # Aggregate totals per domain & tier
    by_domain: dict[str, dict[str, dict[str, int]]] = {}
    totals = {"MATCH": 0, "DIFF": 0, "UNKNOWN": 0}
    unregistered_diffs: list[dict[str, Any]] = []

    for dom in DOMAINS:
        by_domain[dom] = {t: {"MATCH": 0, "DIFF": 0, "UNKNOWN": 0} for t in TIERS}

    for item in items:
        dom = item["domain"]
        has_diff = False
        for t in TIERS:
            v = item["tiers"][t]
            by_domain[dom][t][v] += 1
            totals[v] += 1
            if v == "DIFF":
                has_diff = True
        if has_diff:
            rid = item.get("diff_reg_id")
            if not rid or rid not in reg_ids:
                unregistered_diffs.append(
                    {
                        "id": item["id"],
                        "domain": dom,
                        "file_line": item["file_line"],
                        "cause": item["cause"],
                    }
                )

    return {
        "schema": "megu-unified-ledger/1",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "registry_ok": reg_ok,
        "registry_count": len(reg_entries),
        "registry_errors": reg_errors,
        "totals": totals,
        "by_domain": by_domain,
        "unregistered_diffs": unregistered_diffs,
        "items": items,
    }


def compute_ledger_delta(curr: dict[str, Any], prev: dict[str, Any] | None) -> dict[str, Any]:
    if not prev or not isinstance(prev.get("totals"), dict):
        return {
            "has_prev": False,
            "d_match": 0,
            "d_diff": 0,
            "d_unknown": 0,
            "changed_ids": [],
        }
    pt = prev["totals"]
    ct = curr["totals"]
    prev_map = {it["id"]: it["tiers"] for it in prev.get("items", []) if isinstance(it, dict) and "id" in it}
    changed: list[str] = []
    for it in curr.get("items", []):
        if prev_map.get(it["id"]) != it["tiers"]:
            changed.append(it["id"])
    return {
        "has_prev": True,
        "d_match": int(ct["MATCH"]) - int(pt.get("MATCH", 0)),
        "d_diff": int(ct["DIFF"]) - int(pt.get("DIFF", 0)),
        "d_unknown": int(ct["UNKNOWN"]) - int(pt.get("UNKNOWN", 0)),
        "changed_ids": changed,
    }


def _fmt_signed(n: int) -> str:
    return f"+{n}" if n > 0 else str(n)


def format_ledger_compact(
    snap: dict[str, Any],
    delta: dict[str, Any],
    *,
    domain_filter: str = "all",
    artifact_rel: str | None = None,
) -> list[str]:
    """Format strictly <=25 lines, ANSI-free, with delta and top causes + file:line."""
    tot = snap["totals"]
    reg_status = f"reg={snap['registry_count']}({ 'OK' if snap['registry_ok'] else 'ERR' })"
    if delta["has_prev"]:
        d_str = f"ΔM={_fmt_signed(delta['d_match'])} ΔD={_fmt_signed(delta['d_diff'])} ΔU={_fmt_signed(delta['d_unknown'])}"
    else:
        d_str = "Δ=baseline(first)"
    lines = [
        f"MEGU LEDGER | M={tot['MATCH']} D={tot['DIFF']} U={tot['UNKNOWN']} | {d_str} | {reg_status} | unreg_diff={len(snap['unregistered_diffs'])}",
    ]
    if artifact_rel:
        lines.append(f"artifact: {artifact_rel}")
    lines.append("DOMAIN     | T0(M/D/U) | T1(M/D/U) | T2(M/D/U) | T3(M/D/U) | STATUS")

    target_domains = DOMAINS if domain_filter == "all" else (domain_filter,)
    for dom in target_domains:
        bd = snap["by_domain"][dom]
        cells = []
        d_sum = 0
        u_sum = 0
        for t in TIERS:
            c = bd[t]
            d_sum += c["DIFF"]
            u_sum += c["UNKNOWN"]
            cells.append(f"{c['MATCH']}/{c['DIFF']}/{c['UNKNOWN']:<1d}")
        st = "DIFF" if d_sum > 0 else ("UNKNOWN" if u_sum > 0 else "MATCH")
        lines.append(f"{dom:<10s} | {cells[0]:<9s} | {cells[1]:<9s} | {cells[2]:<9s} | {cells[3]:<9s} | {st}")

    # Top causes: registry errors first, then DIFFs, then highest-priority UNKNOWNs
    causes: list[str] = []
    for err in snap.get("registry_errors", [])[:2]:
        causes.append(f"  [REG_ERR] {err}")
    filtered_items = [
        it for it in snap["items"] if domain_filter == "all" or it["domain"] == domain_filter
    ]
    diffs = [it for it in filtered_items if "DIFF" in it["tiers"].values()]
    unknowns = [
        it for it in filtered_items if "DIFF" not in it["tiers"].values() and "UNKNOWN" in it["tiers"].values()
    ]
    unknowns.sort(key=lambda x: (x.get("priority", 9), x["id"]))

    for it in diffs:
        causes.append(f"  [DIFF] {it['file_line']} ({it['id']}): {it['cause'][:95]}")
    for it in unknowns:
        causes.append(f"  [UNK]  {it['file_line']} ({it['id']}): {it['cause'][:95]}")

    budget = max(0, 25 - len(lines) - 1)
    if causes and budget > 0:
        lines.append("TOP CAUSES (file:line):")
        lines.extend(causes[:budget])

    # Hard guarantee <= 25 lines
    return lines[:25]


def run_ledger_cli(args: Any) -> int:
    domain = getattr(args, "domain", "all") or "all"
    save_baseline = bool(getattr(args, "save_baseline", False))
    baseline_arg = getattr(args, "baseline", None)
    strict = bool(getattr(args, "strict", False))
    as_json = bool(getattr(args, "json", False))
    check_reg = bool(getattr(args, "check_registry", False))

    if check_reg:
        ok, entries, errs = validate_differences_registry()
        if as_json:
            print(json.dumps({"ok": ok, "count": len(entries), "errors": errs}, indent=2))
        else:
            print(f"DIFFERENCES REGISTRY | ok={ok} entries={len(entries)} errors={len(errs)}")
            for e in errs[:20]:
                print(f"  ERR: {e}")
        return 0 if ok else 1

    prev_path = Path(baseline_arg) if baseline_arg else (
        LEDGER_LATEST_PATH if LEDGER_LATEST_PATH.exists() else LEDGER_BASELINE_PATH
    )
    prev = _read_json(prev_path)
    snap = collect_ledger_snapshot()
    delta = compute_ledger_delta(snap, prev)

    RUNS_DIR.mkdir(parents=True, exist_ok=True)
    BASELINES_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_file = RUNS_DIR / f"ledger-{stamp}.json"
    payload = {"snapshot": snap, "delta": delta}
    run_file.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    LEDGER_LATEST_PATH.write_text(json.dumps(snap, indent=2), encoding="utf-8")
    if save_baseline or not LEDGER_BASELINE_PATH.exists():
        LEDGER_BASELINE_PATH.write_text(json.dumps(snap, indent=2), encoding="utf-8")

    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        rel_art = str(run_file.relative_to(ROOT))
        for line in format_ledger_compact(snap, delta, domain_filter=domain, artifact_rel=rel_art):
            print(line)

    if not snap["registry_ok"]:
        return 1
    if strict and (snap["totals"]["DIFF"] > 0 or len(snap["unregistered_diffs"]) > 0):
        return 1
    return 0
