# SPDX-License-Identifier: LGPL-3.0-or-later
"""Static genericness & mod-hardcode audit for Megu's mod architecture (T0_STATIC).

Detects hardcoded famous mod IDs inside live (non-test) generic routing,
rendering, and adapter paths so mod support stays genuinely generic rather than
silently relying on mod-name lookup tables.
"""
from __future__ import annotations

import re
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]

# Famous third-party mod IDs that must NEVER be required inside generic pipelines.
FAMOUS_MOD_IDS = (
    "sodium",
    "embeddium",
    "rubidium",
    "lithium",
    "iris",
    "oculus",
    "vulkanmod",
    "optifine",
    "optifabric",
    "nvidium",
    "ferritecore",
    "modernfix",
    "c2me",
    "starlight",
    "krypton",
    "mekanism",
    "ae2",
    "appliedenergistics2",
    "refinedstorage",
    "immersiveengineering",
    "waystones",
    "carryon",
    "pipez",
    "sophisticatedbackpacks",
    "biomesoplenty",
    "twilightforest",
    "farmersdelight",
    "botania",
    "thaumcraft",
)

MOD_ID_RE = re.compile(r'"(' + "|".join(FAMOUS_MOD_IDS) + r')"')

# Generic pipeline files that MUST NOT branch on hardcoded third-party mod names.
STRICT_GENERIC_FILES = [
    "mod-adapter-core/src/mod_router.rs",
    "mod-adapter-core/src/substrate_connector.rs",
    "mod-adapter-core/src/data_loader.rs",
    "mod-adapter-core/src/mod_sync.rs",
    "mod-adapter-core/src/neoforge_wire.rs",
    "mod-adapter-core/src/dep_resolver.rs",
    "proto/src/mod_wire.rs",
    "client-app/src/world.rs",
    "client-port/src/vanilla_block_models.rs",
    "client-port/src/model_baker.rs",
    "client-port/src/atlas.rs",
    "client-gpu/src/live_session/assets.rs",
    "client-gpu/src/live_session/modsync.rs",
    "mod-bridge/src/mod_runtime_select.rs",
]

# Known compatibility-disposition files tracked as debt (reported explicitly, not hidden).
TRACKED_DEBT_FILES = [
    "mod-adapter-core/src/hard_mod_primitives.rs",
    "mod-adapter-core/src/auto_adapter.rs",
    "client-port/src/vanilla_plus_nature.rs",
    "client-port/src/classic_ores.rs",
]


def _strip_cfg_test_and_comments(src: str) -> list[tuple[int, str]]:
    """Return (1-based line_no, line) excluding #[cfg(test)] tails and line comments."""
    out: list[tuple[int, str]] = []
    for idx, raw in enumerate(src.splitlines(), start=1):
        stripped = raw.strip()
        if stripped.startswith("#[cfg(test)]"):
            break
        if stripped.startswith("//"):
            continue
        code = raw.split("//", 1)[0]
        out.append((idx, code))
    return out


def scan_file_for_mod_hardcodes(rel_path: str) -> list[dict[str, Any]]:
    path = REPO_ROOT / rel_path
    if not path.is_file():
        return []
    hits: list[dict[str, Any]] = []
    for lineno, code in _strip_cfg_test_and_comments(path.read_text(encoding="utf-8", errors="replace")):
        for m in MOD_ID_RE.finditer(code):
            hits.append(
                {
                    "file": rel_path,
                    "line": lineno,
                    "mod_id": m.group(1),
                    "snippet": code.strip()[:100],
                }
            )
    return hits


def run_mod_hardcode_audit() -> dict[str, Any]:
    """Audit generic mod pipeline files for hardcoded third-party mod IDs."""
    strict_hits: list[dict[str, Any]] = []
    for rel in STRICT_GENERIC_FILES:
        strict_hits.extend(scan_file_for_mod_hardcodes(rel))

    debt_hits: list[dict[str, Any]] = []
    for rel in TRACKED_DEBT_FILES:
        debt_hits.extend(scan_file_for_mod_hardcodes(rel))

    return {
        "schema": "megu-mod-hardcode-audit/1",
        "strict_files_checked": len(STRICT_GENERIC_FILES),
        "strict_violations": strict_hits,
        "tracked_debt_count": len(debt_hits),
        "tracked_debt_files": sorted({h["file"] for h in debt_hits}),
    }
