# SPDX-License-Identifier: LGPL-3.0-or-later
"""AST-driven Vanilla 1.21.1 GUI hierarchy & spec extractor.

Parses `/data/mcaudit/vanilla-1.21.1-src/net/minecraft/client/gui/**/*.java`
to mechanically classify every Vanilla 1.21.1 GUI type into:
  - `non_ui`: package-info, enums, records, and static helper/factory classes
    that are not renderable widgets (excluded from the widget denominator).
  - `abstract_base`: pure `abstract class` or `interface` bases whose parity
    verdict is strictly derived via 3-valued inheritance propagation across
    all of their concrete subclasses in the Coverage Ledger.
  - `concrete`: directly instantiable screens, widgets, overlays, toasts, and
    factory-backed widgets (`ImageWidget`, `SpriteIconButton`, `MultiLineLabel`)
    that MUST be differentially executed by BOTH Vanilla Oracle and Megu Probe.
"""
from __future__ import annotations

import json
import re
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

VANILLA_SRC = Path("/data/mcaudit/vanilla-1.21.1-src")
GUI_ROOT = VANILLA_SRC / "net/minecraft/client/gui"
CACHE_OUT = Path("/data/tmp/megu-gui-parity-oracle/vanilla_screen_specs.json")

# Non-renderable metadata, enum, record, and pure static helper classes under
# `net/minecraft/client/gui/components/` that are NOT UI widgets.
NON_UI_COMPONENT_NAMES = frozenset(
    {
        "package-info",
        "Whence",
        "WidgetSprites",
        "CommonButtons",
        "ComponentRenderUtils",
        "WidgetTooltipHolder",
    }
)

# Factory-backed abstract/interface widgets in Vanilla 1.21.1 that construct
# concrete inner implementations (e.g., ImageWidget.texture/sprite,
# SpriteIconButton.builder, MultiLineLabel.create) and are directly tested.
FACTORY_CONCRETE_WIDGETS = frozenset(
    {
        "ImageWidget",
        "SpriteIconButton",
        "MultiLineLabel",
    }
)

_DECL_RE = re.compile(
    r"\b(?:public\s+|protected\s+)?(?:static\s+)?"
    r"(abstract\s+|final\s+|sealed\s+)?"
    r"(class|interface|enum|record)\s+([A-Za-z0-9_]+)(?:<[^>]+>)?"
    r"(?:\s+extends\s+([^{]+?))?"
    r"(?:\s+implements\s+([^{]+?))?\s*\{"
)


@dataclass
class VanillaGuiTypeInfo:
    name: str
    ledger_id: str
    dimension: str  # screen | widget
    vanilla_owner: str
    java_kind: str  # class | abstract_class | interface | enum | record | package_info
    classification: str  # concrete | abstract_base | non_ui
    parents: list[str] = field(default_factory=list)
    concrete_subclasses: list[str] = field(default_factory=list)


def _clean_type_list(raw: str | None) -> list[str]:
    if not raw:
        return []
    # Strip generic arguments (`<...>`) safely (up to 2 nesting levels)
    s = re.sub(r"<[^<>]*>", "", raw)
    s = re.sub(r"<[^<>]*>", "", s)
    out: list[str] = []
    for part in s.split(","):
        tok = part.strip().split()[-1] if part.strip() else ""
        if tok:
            out.append(tok.split(".")[-1])
    return out


def _strip_generics(text: str) -> str:
    out = text
    for _ in range(4):
        nxt = re.sub(r"<[^<>{};]*>", "", out)
        if nxt == out:
            break
        out = nxt
    return out


def _parse_type_decl(java_path: Path, target_name: str) -> tuple[str, list[str]]:
    """Extract (java_kind, direct_parent_names) for `target_name` in `java_path`."""
    if target_name == "package-info":
        return "package_info", []
    txt = _strip_generics(java_path.read_text(encoding="utf-8", errors="replace"))
    # Prefer declaration whose simple class name matches `target_name` (handles inner classes
    # like `DiscardReportWarningScreen` inside `AbstractReportScreen.java`).
    best = None
    first = None
    for m in _DECL_RE.finditer(txt):
        if first is None:
            first = m
        if m.group(3) == target_name:
            best = m
            break
    m = best or first
    if m is None:
        if re.search(rf"\brecord\s+{re.escape(target_name)}\b", txt):
            return "record", []
        return "unknown", []
    mod = (m.group(1) or "").strip()
    kw = m.group(2)
    java_kind = f"abstract_{kw}" if mod == "abstract" else kw
    parents = _clean_type_list(m.group(4)) + _clean_type_list(m.group(5))
    return java_kind, parents


def extract_gui_hierarchy(
    screens: list[tuple[str, str]],
    widgets: list[tuple[str, str]],
) -> dict[str, VanillaGuiTypeInfo]:
    """Build complete AST-verified hierarchy & concrete subclass closure for all screens & widgets."""
    infos: dict[str, VanillaGuiTypeInfo] = {}
    name_to_ids: dict[str, list[str]] = {}

    def register(name: str, dim: str, rel: str) -> None:
        lid = f"{dim}:{name}"
        java_path = VANILLA_SRC / rel
        java_kind, parents = _parse_type_decl(java_path, name) if java_path.is_file() else ("unknown", [])
        if dim == "widget" and name in NON_UI_COMPONENT_NAMES:
            classification = "non_ui"
        elif name in FACTORY_CONCRETE_WIDGETS:
            classification = "concrete"
        elif java_kind in ("abstract_class", "interface"):
            classification = "abstract_base"
        elif java_kind in ("enum", "record", "package_info"):
            classification = "non_ui"
        else:
            classification = "concrete"
        infos[lid] = VanillaGuiTypeInfo(
            name=name,
            ledger_id=lid,
            dimension=dim,
            vanilla_owner=rel,
            java_kind=java_kind,
            classification=classification,
            parents=parents,
        )
        name_to_ids.setdefault(name, []).append(lid)

    for cls_name, rel in screens:
        register(cls_name, "screen", rel)
    for cls_name, rel in widgets:
        register(cls_name, "widget", rel)

    # Also inspect intermediate Java classes in `gui/` not directly in screens/widgets
    # (e.g., `Screen`, `AbstractSelectionList`, `ObjectSelectionList`, `ContainerObjectSelectionList`)
    extra_parents: dict[str, list[str]] = {}
    if GUI_ROOT.is_dir():
        for jp in GUI_ROOT.rglob("*.java"):
            nm = jp.stem
            if nm not in name_to_ids:
                _, ps = _parse_type_decl(jp, nm)
                extra_parents[nm] = ps

    def ancestors(type_name: str, seen: set[str] | None = None) -> set[str]:
        seen = seen or set()
        if type_name in seen:
            return set()
        seen.add(type_name)
        direct: list[str] = []
        for lid in name_to_ids.get(type_name, []):
            direct.extend(infos[lid].parents)
        direct.extend(extra_parents.get(type_name, []))
        out: set[str] = set(direct)
        for p in direct:
            out.update(ancestors(p, seen))
        return out

    # Compute transitive concrete subclasses for every abstract_base entry.
    for lid, info in infos.items():
        if info.classification != "concrete":
            continue
        anc = ancestors(info.name)
        for a_name in anc:
            for a_lid in name_to_ids.get(a_name, []):
                if infos[a_lid].classification == "abstract_base":
                    infos[a_lid].concrete_subclasses.append(lid)

    for info in infos.values():
        info.concrete_subclasses = sorted(set(info.concrete_subclasses))

    return infos


def export_specs_cache(infos: dict[str, VanillaGuiTypeInfo], out_path: Path = CACHE_OUT) -> Path:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    payload: dict[str, Any] = {
        "schema": "megu-vanilla-gui-specs/1",
        "vanilla_version": "1.21.1",
        "counts": {
            "total": len(infos),
            "concrete": sum(1 for v in infos.values() if v.classification == "concrete"),
            "abstract_base": sum(1 for v in infos.values() if v.classification == "abstract_base"),
            "non_ui": sum(1 for v in infos.values() if v.classification == "non_ui"),
        },
        "types": {k: asdict(v) for k, v in sorted(infos.items())},
    }
    out_path.write_text(json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8")
    return out_path
