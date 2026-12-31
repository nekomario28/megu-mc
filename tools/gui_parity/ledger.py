# SPDX-License-Identifier: LGPL-3.0-or-later
"""Tier 0: Auto-extracted Vanilla 1.21.1 GUI Coverage Ledger (3-valued: MATCH / DIFF / UNKNOWN).

The denominator is mechanically extracted from the decompiled Vanilla 1.21.1 Java tree
(`/data/mcaudit/vanilla-1.21.1-src`) and client JAR so no screen, menu, widget, event,
environment, asset/font, or packet/side-effect can be silently omitted.

Rules:
- Every entry starts as UNKNOWN with an explicit reason until observed by BOTH
  Vanilla 1.21.1 Oracle and Megu Probe.
- Static regex checks (`tools/gui_parity_xray.py`) are auxiliary lint only and can
  NEVER transition an entry from UNKNOWN to MATCH.
- Gate pass requires: required_coverage == 100%, required_unknown == 0,
  required_diff == 0, and mutation_kill_rate == 100%.
"""
from __future__ import annotations

import json
import re
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

from .schema import VERDICT_DIFF, VERDICT_MATCH, VERDICT_UNKNOWN, Verdict
from .vanilla_screen_extractor import (
    NON_UI_COMPONENT_NAMES,
    extract_gui_hierarchy,
)

REPO_ROOT = Path(__file__).resolve().parents[2]
VANILLA_SRC = Path("/data/mcaudit/vanilla-1.21.1-src")

# Required Phase-1 / core GUI parity entries that MUST reach 100% MATCH with UNKNOWN=0.
# Every non-required vanilla class is ALSO tracked in the full ledger as UNKNOWN until covered.
REQUIRED_LEDGER_IDS = frozenset(
    {
        # Screens (required regression scope)
        "screen:InventoryScreen",
        "screen:AbstractContainerScreen",
        # Widgets / primitives
        "widget:SlotHighlight",
        "widget:DragGhostSlot",
        "widget:SlotHitBox",
        "widget:Tooltip",
        "widget:ItemStackDecoration",
        "widget:TextRenderer",
        # States
        "state:slot_empty_unhovered",
        "state:slot_empty_hovered",
        "state:slot_item_unhovered",
        "state:slot_item_hovered",
        "state:slot_drag_quick_craft",
        "state:slot_tooltip_visible",
        # Events
        "event:mouseMoved",
        "event:mouseClicked",
        "event:mouseDragged",
        "event:mouseReleased",
        "event:keyPressed",
        # Environments
        "env:gui_scale_matrix",
        "env:locale_en_us",
        "env:locale_ja_jp",
        "env:font_vanilla_jar_loaded",
        "env:font_no_vanilla_jar_fallback",
        # Assets / fonts
        "asset:cjk_glyph_coverage",
        "asset:gui_slot_overlay_semantics",
        # Packets / side effects
        "packet:ServerboundContainerClickPacket",
        "side_effect:click_sound_and_cursor",
    }
)


@dataclass
class LedgerEntry:
    id: str
    dimension: str  # screen | widget | state | event | environment | asset | packet | side_effect
    vanilla_owner: str
    required: bool
    status: Verdict = VERDICT_UNKNOWN
    reason: str = "unobserved"
    cases: list[str] = field(default_factory=list)
    diff_clusters: list[str] = field(default_factory=list)
    tiers_observed: list[str] = field(default_factory=list)


def _discover_vanilla_screens() -> list[tuple[str, str]]:
    """Scan decompiled Vanilla 1.21.1 sources for all Screen subclasses."""
    screens_root = VANILLA_SRC / "net/minecraft/client/gui/screens"
    if not screens_root.is_dir():
        return []
    class_re = re.compile(r"\b(?:public\s+)?(?:abstract\s+)?class\s+([A-Za-z0-9_]+)\b(?:<[^>]+>)?\s+extends\s+([A-Za-z0-9_$.]+)")
    parents: dict[str, tuple[str, str]] = {}
    for java in sorted(screens_root.rglob("*.java")):
        txt = java.read_text(encoding="utf-8", errors="replace")
        m = class_re.search(txt)
        if not m:
            continue
        cls_name = m.group(1)
        base_name = m.group(2).split(".")[-1]
        rel = java.relative_to(VANILLA_SRC).as_posix()
        parents[cls_name] = (base_name, rel)

    def is_screen(name: str, seen: set[str] | None = None) -> bool:
        if name == "Screen":
            return True
        seen = seen or set()
        if name in seen or name not in parents:
            return False
        seen.add(name)
        return is_screen(parents[name][0], seen)

    out: list[tuple[str, str]] = []
    for cls_name, (_, rel) in sorted(parents.items()):
        if is_screen(cls_name):
            out.append((cls_name, rel))
    return out


def _discover_vanilla_widgets() -> list[tuple[str, str]]:
    comp_root = VANILLA_SRC / "net/minecraft/client/gui/components"
    if not comp_root.is_dir():
        return []
    out: list[tuple[str, str]] = []
    for java in sorted(comp_root.rglob("*.java")):
        if java.stem in NON_UI_COMPONENT_NAMES:
            continue
        rel = java.relative_to(VANILLA_SRC).as_posix()
        out.append((java.stem, rel))
    return out


def _discover_vanilla_menu_types() -> list[str]:
    mt = VANILLA_SRC / "net/minecraft/world/inventory/MenuType.java"
    if not mt.is_file():
        return []
    txt = mt.read_text(encoding="utf-8", errors="replace")
    return sorted(set(re.findall(r'MenuType\.register\("([^"]+)"', txt)))


def build_initial_ledger() -> dict[str, LedgerEntry]:
    """Construct the complete auto-extracted Coverage Ledger with every entry initialized to UNKNOWN."""
    entries: dict[str, LedgerEntry] = {}

    def add(entry_id: str, dimension: str, vanilla_owner: str) -> None:
        entries[entry_id] = LedgerEntry(
            id=entry_id,
            dimension=dimension,
            vanilla_owner=vanilla_owner,
            required=entry_id in REQUIRED_LEDGER_IDS,
            status=VERDICT_UNKNOWN,
            reason="unobserved",
        )

    # 1. All Vanilla 1.21.1 Screen classes (auto-extracted)
    discovered_screens = _discover_vanilla_screens()
    if not discovered_screens:
        add("screen:InventoryScreen", "screen", "net/minecraft/client/gui/screens/inventory/InventoryScreen.java")
        add("screen:AbstractContainerScreen", "screen", "net/minecraft/client/gui/screens/inventory/AbstractContainerScreen.java")
    else:
        for cls_name, rel in discovered_screens:
            add(f"screen:{cls_name}", "screen", rel)

    # 2. All Vanilla MenuTypes (auto-extracted)
    for mtype in _discover_vanilla_menu_types():
        add(f"menu:{mtype}", "screen", f"net/minecraft/world/inventory/MenuType.java#{mtype}")

    # 3. Core widgets + all auto-discovered GUI component classes
    core_widgets = [
        ("widget:SlotHighlight", "AbstractContainerScreen.renderSlotHighlight"),
        ("widget:DragGhostSlot", "AbstractContainerScreen.renderSlot (quickCraft)"),
        ("widget:SlotHitBox", "AbstractContainerScreen.isHovering"),
        ("widget:Tooltip", "GuiGraphics.renderTooltip / TooltipRenderUtil"),
        ("widget:ItemStackDecoration", "GuiGraphics.renderItemDecorations"),
        ("widget:TextRenderer", "net.minecraft.client.gui.Font"),
    ]
    for wid, owner in core_widgets:
        add(wid, "widget", owner)
    for cls_name, rel in _discover_vanilla_widgets():
        add(f"widget:{cls_name}", "widget", rel)

    # 4. States
    for sid, owner in [
        ("state:slot_empty_unhovered", "AbstractContainerScreen.render"),
        ("state:slot_empty_hovered", "AbstractContainerScreen.render"),
        ("state:slot_item_unhovered", "AbstractContainerScreen.render"),
        ("state:slot_item_hovered", "AbstractContainerScreen.render"),
        ("state:slot_drag_quick_craft", "AbstractContainerScreen.mouseDragged"),
        ("state:slot_tooltip_visible", "AbstractContainerScreen.renderTooltip"),
        ("state:recipe_book_open", "RecipeBookComponent.render"),
        ("state:carried_stack_floating", "AbstractContainerScreen.renderFloatingItem"),
        ("state:snapback_animation", "AbstractContainerScreen.render"),
    ]:
        add(sid, "state", owner)

    # 5. Events (GuiEventListener surface)
    for ev in [
        "mouseMoved",
        "mouseClicked",
        "mouseReleased",
        "mouseDragged",
        "mouseScrolled",
        "keyPressed",
        "keyReleased",
        "charTyped",
        "resize",
        "tick",
    ]:
        add(f"event:{ev}", "event", f"net.minecraft.client.gui.components.events.GuiEventListener.{ev}")

    # 6. Environments
    for eid, owner in [
        ("env:gui_scale_matrix", "Window.calculateScale (0=Auto,1,2,3,4)"),
        ("env:locale_en_us", "LanguageManager (en_us)"),
        ("env:locale_ja_jp", "LanguageManager (ja_jp)"),
        ("env:font_vanilla_jar_loaded", "FontManager + UnihexProvider"),
        ("env:font_no_vanilla_jar_fallback", "Megu builtin FontAtlas/font_cjk fallback"),
        ("env:force_unicode_font", "Options.forceUnicodeFont"),
        ("env:resource_pack_override", "PackRepository + GuiSpriteManager"),
    ]:
        add(eid, "environment", owner)

    # 7. Assets & Fonts
    for aid, owner in [
        ("asset:cjk_glyph_coverage", "Font.getGlyphInfo / UnihexProvider / Megu font_cjk"),
        ("asset:gui_slot_overlay_semantics", "RenderType.guiOverlay + AbstractContainerScreen"),
        ("asset:gui_sprites_nine_slice", "GuiSpriteManager + GuiSpriteScaling"),
        ("asset:underwater_screen_overlay", "ScreenEffectRenderer.renderWater"),
    ]:
        add(aid, "asset", owner)

    # 8. Packets & Side effects
    for pid, owner in [
        ("packet:ServerboundContainerClickPacket", "MultiPlayerGameMode.handleInventoryMouseClick"),
        ("packet:ServerboundContainerClosePacket", "AbstractContainerScreen.onClose"),
        ("packet:ServerboundRenameItemPacket", "AnvilScreen.onNameChanged"),
        ("packet:ServerboundSetBeaconPacket", "BeaconScreen"),
    ]:
        add(pid, "packet", owner)

    for sfid, owner in [
        ("side_effect:click_sound_and_cursor", "SoundManager / GLFW cursor"),
        ("side_effect:clipboard", "ClipboardManager"),
        ("side_effect:narration", "Screen.updateNarratorState"),
    ]:
        add(sfid, "side_effect", owner)

    return entries


def record_observation(
    ledger: dict[str, LedgerEntry],
    entry_ids: list[str],
    *,
    case_id: str,
    verdict: Verdict,
    tier: str,
    cluster_ids: list[str] | None = None,
    reason: str = "",
) -> None:
    """Update ledger entries strictly: DIFF dominates MATCH; UNKNOWN never turns into MATCH."""
    for eid in entry_ids:
        entry = ledger.get(eid)
        if entry is None:
            continue
        if case_id not in entry.cases:
            entry.cases.append(case_id)
        if tier not in entry.tiers_observed:
            entry.tiers_observed.append(tier)
        if cluster_ids:
            for cid in cluster_ids:
                if cid not in entry.diff_clusters:
                    entry.diff_clusters.append(cid)

        if verdict == VERDICT_DIFF:
            entry.status = VERDICT_DIFF
            entry.reason = reason or f"diff in {case_id}"
        elif verdict == VERDICT_MATCH:
            if entry.status != VERDICT_DIFF:
                entry.status = VERDICT_MATCH
                entry.reason = "verified_by_differential_oracle"
        else:
            # UNKNOWN observation cannot promote to MATCH, nor hide an existing DIFF.
            if entry.status == VERDICT_UNKNOWN and reason:
                entry.reason = reason


def propagate_abstract_verdicts(ledger: dict[str, LedgerEntry]) -> None:
    """Derive 3-valued verdicts for pure abstract classes & interfaces from ALL concrete subclasses.

    Rules (strict 3-valued logic, never fakes MATCH):
    - An `abstract_base` with >= 1 concrete subclass in the ledger becomes:
      * `DIFF` if ANY concrete subclass is `DIFF`
      * `MATCH` iff ALL concrete subclasses are `MATCH` (0 DIFF and 0 UNKNOWN)
      * `UNKNOWN` otherwise (with explicit count of remaining concrete subclasses)
    """
    hierarchy = extract_gui_hierarchy(_discover_vanilla_screens(), _discover_vanilla_widgets())
    for lid, info in hierarchy.items():
        if info.classification != "abstract_base":
            continue
        entry = ledger.get(lid)
        if entry is None or entry.status != VERDICT_UNKNOWN:
            continue
        subs = [ledger[s] for s in info.concrete_subclasses if s in ledger]
        if not subs:
            continue
        diffs = [s for s in subs if s.status == VERDICT_DIFF]
        unknowns = [s for s in subs if s.status == VERDICT_UNKNOWN]
        if diffs:
            entry.status = VERDICT_DIFF
            entry.reason = f"inherited_diff_from_subclasses({len(diffs)}): " + ", ".join(s.id for s in diffs[:3])
            for s in diffs:
                for cid in s.diff_clusters:
                    if cid not in entry.diff_clusters:
                        entry.diff_clusters.append(cid)
        elif not unknowns:
            entry.status = VERDICT_MATCH
            entry.reason = f"all_{len(subs)}_concrete_subclasses_verified_by_differential_oracle"
            if "tier1_semantic" not in entry.tiers_observed:
                entry.tiers_observed.append("tier1_semantic")
            entry.cases = sorted({c for s in subs for c in s.cases})[:8]
        else:
            entry.reason = f"waiting_on_{len(unknowns)}_of_{len(subs)}_concrete_subclasses"


def summarize_ledger(ledger: dict[str, LedgerEntry]) -> dict[str, Any]:
    """Compute required + total coverage metrics without ever collapsing UNKNOWN into MATCH."""
    propagate_abstract_verdicts(ledger)
    all_entries = list(ledger.values())
    req_entries = [e for e in all_entries if e.required]

    def tally(items: list[LedgerEntry]) -> dict[str, Any]:
        total = len(items)
        matched = sum(1 for e in items if e.status == VERDICT_MATCH)
        diffed = sum(1 for e in items if e.status == VERDICT_DIFF)
        unknown = sum(1 for e in items if e.status == VERDICT_UNKNOWN)
        observed = matched + diffed
        return {
            "total": total,
            "match": matched,
            "diff": diffed,
            "unknown": unknown,
            "observed": observed,
            "observed_pct": round((observed / total * 100.0) if total else 0.0, 2),
            "match_pct": round((matched / total * 100.0) if total else 0.0, 2),
        }

    by_dim: dict[str, dict[str, Any]] = {}
    dims = sorted({e.dimension for e in all_entries})
    for d in dims:
        by_dim[d] = tally([e for e in all_entries if e.dimension == d])

    req_tally = tally(req_entries)
    total_tally = tally(all_entries)
    return {
        "schema": "megu-gui-coverage-ledger/1",
        "required": req_tally,
        "total": total_tally,
        "by_dimension": by_dim,
        "gate_pass": (
            req_tally["total"] > 0
            and req_tally["unknown"] == 0
            and req_tally["diff"] == 0
            and req_tally["match"] == req_tally["total"]
        ),
        "entries": [asdict(e) for e in sorted(all_entries, key=lambda x: (not x.required, x.dimension, x.id))],
    }


def format_ledger_compact(summary: dict[str, Any]) -> str:
    req = summary["required"]
    tot = summary["total"]
    lines = [
        f"LEDGER required: MATCH={req['match']}/{req['total']} ({req['match_pct']}%) DIFF={req['diff']} UNKNOWN={req['unknown']} | gate={'PASS' if summary['gate_pass'] else 'FAIL'}",
        f"LEDGER full_1.21.1: MATCH={tot['match']}/{tot['total']} ({tot['match_pct']}%) DIFF={tot['diff']} UNKNOWN={tot['unknown']}",
    ]
    for dim, t in summary["by_dimension"].items():
        lines.append(f"  {dim:<12} total={t['total']:3d} match={t['match']:3d} diff={t['diff']:3d} unknown={t['unknown']:3d}")
    return "\n".join(lines)


if __name__ == "__main__":
    led = build_initial_ledger()
    summ = summarize_ledger(led)
    print(format_ledger_compact(summ))
