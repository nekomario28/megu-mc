#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fast self-test suite (<1s) verifying the low-quota tooling and GUI parity infrastructure."""
from __future__ import annotations

import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT))
sys.path.insert(0, str(REPO_ROOT / "tools"))

from megu_cli.edit_ops import apply_patch_ops  # noqa: E402
from tools.gui_parity.ledger import (  # noqa: E402
    build_initial_ledger,
    record_observation,
    summarize_ledger,
)
from tools.gui_parity.pixel_diff import diff_rgba_with_roi, rasterize_canonical_ops  # noqa: E402
from tools.gui_parity.schema import VERDICT_DIFF, VERDICT_MATCH, VERDICT_UNKNOWN  # noqa: E402
from tools.gui_parity.triage import build_triage_plan, compare_reports  # noqa: E402


def test_patch_atomicity_and_syntax_rollback() -> None:
    tmp_rel = "tools/gui_parity/_tmp_selftest_scratch.py"
    tmp_abs = REPO_ROOT / tmp_rel
    try:
        rc, _ = apply_patch_ops([{"op": "write", "file": tmp_rel, "content": "x = 1\n"}])
        assert rc == 0 and tmp_abs.read_text() == "x = 1\n"
        # Invalid Python syntax must fail and leave file completely untouched
        rc2, _ = apply_patch_ops([{"op": "replace", "file": tmp_rel, "old": "x = 1", "new": "def broken(:"}])
        assert rc2 != 0 and tmp_abs.read_text() == "x = 1\n"
        # Failed second op must roll back first op atomically
        rc3, _ = apply_patch_ops([
            {"op": "replace", "file": tmp_rel, "old": "x = 1", "new": "x = 2"},
            {"op": "replace", "file": tmp_rel, "old": "NOT_PRESENT", "new": "y = 3"},
        ])
        assert rc3 != 0 and tmp_abs.read_text() == "x = 1\n"
    finally:
        if tmp_abs.exists():
            tmp_abs.unlink()


def test_ledger_three_valued_invariants() -> None:
    led = build_initial_ledger()
    s0 = summarize_ledger(led)
    assert s0["required"]["unknown"] == s0["required"]["total"]
    assert not s0["gate_pass"]
    # DIFF must dominate MATCH and UNKNOWN can never become MATCH
    record_observation(led, ["widget:SlotHighlight"], case_id="c1", verdict=VERDICT_UNKNOWN, tier="t1")
    assert led["widget:SlotHighlight"].status == VERDICT_UNKNOWN
    record_observation(led, ["widget:SlotHighlight"], case_id="c2", verdict=VERDICT_MATCH, tier="t1")
    assert led["widget:SlotHighlight"].status == VERDICT_MATCH
    record_observation(led, ["widget:SlotHighlight"], case_id="c3", verdict=VERDICT_DIFF, tier="t1")
    assert led["widget:SlotHighlight"].status == VERDICT_DIFF
    record_observation(led, ["widget:SlotHighlight"], case_id="c4", verdict=VERDICT_MATCH, tier="t1")
    assert led["widget:SlotHighlight"].status == VERDICT_DIFF


def test_pixel_diff_roi_attribution() -> None:
    op_fill = {
        "order": 0,
        "kind": "FillRect",
        "role": "slot_highlight",
        "rect": {"x": 20, "y": 20, "w": 16, "h": 16},
        "color": {"r": 255, "g": 255, "b": 255, "a": 128},
    }
    op_border = {
        "order": 0,
        "kind": "BorderRect",
        "role": "slot_highlight",
        "rect": {"x": 20, "y": 20, "w": 16, "h": 16},
        "color": {"r": 255, "g": 255, "b": 255, "a": 128},
        "thickness": 2,
    }
    a = rasterize_canonical_ops(64, 64, [op_fill])
    b = rasterize_canonical_ops(64, 64, [op_border])
    same = diff_rgba_with_roi(a, a, 64, 64, [op_fill], [op_fill])
    assert same["match"] and same["changed_pixels"] == 0
    diff = diff_rgba_with_roi(a, b, 64, 64, [op_fill], [op_border])
    assert not diff["match"]
    # Interior 12x12 = 144 pixels differ between 16x16 FillRect and 2px BorderRect!
    assert diff["changed_pixels"] == 144, f"expected 144 interior px, got {diff['changed_pixels']}"
    assert diff["roi_count"] == 1
    assert any(o["role"] == "slot_highlight" for o in diff["rois"][0]["vanilla_ops"])


def test_triage_and_compare() -> None:
    base = {
        "ledger": {
            "required": {"match": 3, "diff": 25, "unknown": 0},
            "total": {"match": 3, "diff": 25, "unknown": 214},
            "entries": [
                {"id": "widget:SlotHighlight", "status": "DIFF", "diff_clusters": ["slot_highlight.alpha"]},
                {"id": "state:slot_empty_unhovered", "status": "MATCH", "diff_clusters": []},
            ],
        },
        "diff_clusters": [
            {"cluster_id": "slot_highlight.alpha", "occurrences": 10, "sample_cases": ["c1"]},
        ],
    }
    curr = {
        "ledger": {
            "required": {"match": 4, "diff": 24, "unknown": 0},
            "total": {"match": 4, "diff": 24, "unknown": 214},
            "entries": [
                {"id": "widget:SlotHighlight", "status": "MATCH", "diff_clusters": []},
                {"id": "state:slot_empty_unhovered", "status": "MATCH", "diff_clusters": []},
            ],
        },
        "diff_clusters": [],
    }
    plan = build_triage_plan(base)
    assert plan["items"][0]["ledger_unlock_count"] == 1
    delta = compare_reports(base, curr)
    assert delta["required_match_delta"] == 1
    assert delta["resolved_clusters"] == ["slot_highlight.alpha"]
    assert delta["regressions"] == []


def main() -> int:
    tests = [
        test_patch_atomicity_and_syntax_rollback,
        test_ledger_three_valued_invariants,
        test_pixel_diff_roi_attribution,
        test_triage_and_compare,
    ]
    for fn in tests:
        fn()
    print(f"GUI PARITY INFRA SELF-TEST: {len(tests)}/{len(tests)} PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
