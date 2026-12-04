#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""CLIENT-VISUAL-SMOKE runner: automated client visual/interaction smoke proof.

beta.3 shipped with visual/interaction defect classes no gate caught: garbled
glyphs, one-chunk rendering, an invisible player, a mirrored hand, and no
sprint. ``client-gpu/tests/client_visual_smoke_tests.rs`` now drives the
production seams each class broke — retained-UI tessellation + font-atlas ink,
multi-section meshing + composed-frame rasterization, the entity-BER staging
seam, the viewmodel pass, and the local-player physics kernel — and writes one
JSON fragment per scene into ``$MEGU_VISUAL_SMOKE_REPORT``.

This tool is the fail-closed contract around those fragments:

  --run --report-dir DIR [--out RECEIPT.json]
      Runs ``client_visual_smoke_tests`` through ``bash
      tools/cargo_memsafe.sh`` with ``MEGU_REQUIRE_GPU=1`` and
      ``MEGU_VISUAL_SMOKE_REPORT=<report-dir>``, then validates every scene
      fragment. A scene that skipped, crashed, or wrote nothing leaves no
      fragment and is reported missing — a silent pass is impossible.

  --check-report DIR [--out RECEIPT.json]
      Offline validation only: no Cargo, no GPU, no network. Useful in CI for
      a report directory produced elsewhere, and for the self-test fixtures.

  --self-test
      Proves the validator rejects every broken shape (missing scene, failed
      status, malformed JSON, wrong schema, missing/below-floor/non-numeric
      metric, undeclared file, software rasteriser) and that ``--run``'s
      wiring is correct, using an injected capture runner — no Cargo, no GPU.

The receipt is the artifact: ``schema: megu-client-visual-smoke/1``, a ``PASS``
or ``FAIL`` verdict, every finding, and the per-scene metrics. It carries no
wall-clock time, so two runs over the same evidence are byte-identical.

Which scenes must exist and which metric floors they must clear is declared
once, in ``SCENES`` below — the Rust test asserts the same invariants at the
source; this table is the independent second encoding a reviewer diffs
against, so a threshold loosened on one side still fails on the other.

Usage:
    python3 tools/client_visual_smoke.py --run --report-dir DIR \\
        [--out RECEIPT.json]
    python3 tools/client_visual_smoke.py --check-report DIR [--out RECEIPT.json]
    python3 tools/client_visual_smoke.py --self-test

Exit: 0 PASS, 1 FAIL, 2 unreadable input / bad usage.

Self-test: ``python3 tests/client_visual_smoke_test.py``.
"""

import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]

SCHEMA = "megu-client-visual-smoke/1"
SCENE_SCHEMA = "megu-visual-smoke-scene/1"
SMOKE_SOURCE = ROOT / "client-gpu/tests/client_visual_smoke_tests.rs"

# The five defect classes beta.3 shipped silently. `required` metric keys must
# be present and numeric; `minimums` are the invariant floors (the Rust scene
# asserts the same values at the source — this is the second, independent
# encoding). `adapter_required` scenes must name the GPU adapter they proved
# on so a software rasteriser cannot pose as GPU evidence.
SCENES = {
    "title_text_glyphs": {
        "required": ("glyph_quads", "distinct_glyph_cells", "ui_textured_quads"),
        "minimums": {"glyph_quads": 16.0, "distinct_glyph_cells": 12.0},
        "adapter_required": True,
    },
    "world_multi_chunk": {
        "required": ("sections_meshed", "sections_resident", "terrain_regions_lit"),
        "minimums": {
            "sections_meshed": 9.0,
            "sections_resident": 9.0,
            "terrain_regions_lit": 4.0,
        },
        "adapter_required": True,
    },
    "third_person_player": {
        "required": ("rig_quads", "changed_px"),
        "minimums": {"rig_quads": 24.0, "changed_px": 250.0},
        "adapter_required": True,
    },
    "first_person_hand": {
        "required": ("separation_px", "hand_px_main", "hand_px_off"),
        "minimums": {
            "separation_px": 4.0,
            "hand_px_main": 100.0,
            "hand_px_off": 100.0,
        },
        "adapter_required": True,
    },
    "sprint_state_machine": {
        "required": ("walk_distance", "sprint_distance", "speed_ratio"),
        "minimums": {"walk_distance": 5.0, "speed_ratio": 1.18},
        "adapter_required": False,
    },
    "hud_ingame_overlay": {
        "required": (
            "sprite_quads",
            "distinct_sprite_cells",
            "ui_sprite_quads",
            "gui_sprite_atlas_bound",
            "hud_diff_px",
        ),
        "minimums": {
            "sprite_quads": 40.0,
            "distinct_sprite_cells": 15.0,
            "ui_sprite_quads": 20.0,
            "gui_sprite_atlas_bound": 0.5,
            "hud_diff_px": 1500.0,
        },
        "adapter_required": True,
    },
    "inventory_item_icons": {
        "required": (
            "icon_quads",
            "distinct_icon_cells",
            "ui_item_icon_quads",
            "item_icon_atlas_bound",
            "ui_diff_px",
        ),
        "minimums": {
            "icon_quads": 30.0,
            "distinct_icon_cells": 10.0,
            "ui_item_icon_quads": 15.0,
            "item_icon_atlas_bound": 0.5,
            "ui_diff_px": 8000.0,
        },
        "adapter_required": True,
    },
    "first_person_swing": {
        "required": ("geom_delta_mid", "hand_px_swing", "hand_return_gap_px"),
        "minimums": {
            "geom_delta_mid": 0.004,
            "geom_return_gap": 0.003,
            "hand_px_swing": 80.0,
            "hand_return_gap_px": 60.0,
        },
        "adapter_required": True,
    },
    "chunk_fade_in": {
        "required": (
            "fade_alpha_mid",
            "fade_alpha_full",
            "terrain_diff_full",
            "fade_effect_px",
            "sections_resident",
        ),
        "minimums": {
            "fade_alpha_mid": 0.4,
            "fade_alpha_full": 0.99,
            "terrain_diff_full": 4000.0,
            "fade_effect_px": 800.0,
            "sections_resident": 9.0,
        },
        "adapter_required": True,
    },
}
SCENE_ORDER = tuple(SCENES)

# Software rasterisers report themselves as ordinary adapters; a capture that
# lost its GPU is only visible if something names them (same marker list the
# CF-5 proof uses — one convention, not two).
SOFTWARE_ADAPTERS = (
    "llvmpipe",
    "lavapipe",
    "softpipe",
    "swrast",
    "swiftshader",
    "software rasterizer",
    "microsoft basic render driver",
)

# Central-only Cargo entry point (a delegated lane never runs this).
CARGO_WRAPPER = ("bash", "tools/cargo_memsafe.sh")
SMOKE_ARGS = (
    "test",
    "--manifest-path",
    "client-gpu/Cargo.toml",
    "--test",
    "client_visual_smoke_tests",
    "--",
    "--nocapture",
)


def error(findings, code, detail):
    """Record a finding that fails the proof."""
    findings.append({"severity": "error", "code": code, "detail": detail})


def is_software_adapter(adapter):
    """The software-rasteriser marker `adapter` carries, or None."""
    folded = adapter.casefold()
    return next((mark for mark in SOFTWARE_ADAPTERS if mark in folded), None)


def numeric_metric(value):
    """`value` as a finite float, or None when it is not a JSON number."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    number = float(value)
    return number if math.isfinite(number) else None


def validate_report(report_dir, findings):
    """Validate every scene fragment under `report_dir`.

    Returns `{scene: {"status", "metrics", "adapter"}}` for the scenes that
    passed every check; every broken shape is an `error` finding. Missing
    evidence is a failure, never a skip.
    """
    report_dir = Path(report_dir)
    scenes = {}
    if not report_dir.is_dir():
        error(
            findings,
            "report_dir_missing",
            f"{report_dir}: no scene report directory — the smoke suite "
            "never ran or wrote elsewhere",
        )
        return scenes
    present = {p.stem for p in report_dir.glob("*.json")}
    for scene in SCENE_ORDER:
        if scene not in present:
            error(
                findings,
                "scene_missing",
                f"{report_dir}: scene {scene} wrote no fragment — it skipped, "
                "crashed, or failed an assertion",
            )
    for name in sorted(present - set(SCENE_ORDER)):
        error(
            findings,
            "scene_undeclared",
            f"{report_dir}: {name}.json is not a declared smoke scene",
        )
    for scene in SCENE_ORDER:
        if scene not in present:
            continue
        path = report_dir / f"{scene}.json"
        try:
            doc = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as failure:
            error(findings, "scene_unreadable", f"{path}: {failure}")
            continue
        if not isinstance(doc, dict):
            error(findings, "scene_unreadable", f"{path}: fragment is not a JSON object")
            continue
        if doc.get("schema") != SCENE_SCHEMA:
            error(
                findings,
                "scene_schema",
                f"{path}: schema {doc.get('schema')!r} != {SCENE_SCHEMA!r}",
            )
            continue
        if doc.get("scene") != scene:
            error(
                findings,
                "scene_name_mismatch",
                f"{path}: fragment declares scene {doc.get('scene')!r}",
            )
            continue
        if doc.get("status") != "pass":
            error(
                findings,
                "scene_status",
                f"{path}: status {doc.get('status')!r} — a scene that did not "
                "pass is not evidence",
            )
            continue
        contract = SCENES[scene]
        adapter = doc.get("adapter")
        adapter = adapter if isinstance(adapter, str) and adapter else None
        if contract["adapter_required"]:
            if adapter is None:
                error(
                    findings,
                    "adapter_missing",
                    f"{path}: GPU scene carries no adapter identity — the "
                    "capture cannot be attributed to real hardware",
                )
                continue
            marker = is_software_adapter(adapter)
            if marker is not None:
                error(
                    findings,
                    "software_adapter",
                    f"{path}: adapter {adapter!r} is a software rasteriser "
                    f"({marker!r}); its pixels are not GPU evidence",
                )
                continue
        metrics = doc.get("metrics")
        if not isinstance(metrics, dict):
            error(findings, "scene_metrics_shape", f"{path}: metrics is not an object")
            continue
        bad_metric = None
        clean = {}
        for key, value in metrics.items():
            number = numeric_metric(value)
            if number is None:
                bad_metric = key
                break
            clean[key] = number
        if bad_metric is not None:
            error(
                findings,
                "scene_metric_invalid",
                f"{path}: metric {bad_metric!r} is not a finite JSON number",
            )
            continue
        missing = [key for key in contract["required"] if key not in clean]
        if missing:
            error(
                findings,
                "scene_metric_missing",
                f"{path}: required metrics absent: {', '.join(missing)}",
            )
            continue
        below = [
            f"{key}={clean[key]:g} < {floor:g}"
            for key, floor in contract["minimums"].items()
            if key in clean and clean[key] < floor
        ]
        if below:
            error(
                findings,
                "scene_metric_below_floor",
                f"{path}: {'; '.join(below)} — the defect-class invariant "
                "did not hold",
            )
            continue
        scenes[scene] = {
            "status": "pass",
            "adapter": adapter,
            "metrics": clean,
        }
    return scenes


def invoke_capture(argv, env):
    """Run one smoke capture; return `(exit code, stdout, stderr)`.

    The single place this tool shells out, so the test suite proves the
    capture wiring — argv, environment, receipt — without Cargo or a GPU.
    """
    completed = subprocess.run(
        argv, cwd=str(ROOT), env=env, capture_output=True, text=True, check=False
    )
    return completed.returncode, completed.stdout, completed.stderr


def tail(text, limit=2000):
    """The last `limit` characters of a stream, for the receipt."""
    return text if len(text) <= limit else "..." + text[-limit:]


def prepare_report_dir(path, findings):
    """Create an empty report directory, refusing to reuse stale evidence."""
    path = Path(path)
    if path.exists():
        stale = sorted(entry.name for entry in path.iterdir())
        if stale:
            error(
                findings,
                "stale_report_dir",
                f"{path}: refusing to capture into a non-empty directory "
                f"({', '.join(stale[:5])}); stale fragments would be "
                "verified as new evidence",
            )
            return False
    else:
        path.mkdir(parents=True)
    return True


def run_capture(report_dir, runner=invoke_capture):
    """Run the smoke suite once and validate its fragments.

    `runner` is injectable so tests prove the wiring — argv, environment,
    receipt assembly — without Cargo or a GPU.
    """
    findings = []
    report_dir = Path(report_dir)
    ready = prepare_report_dir(report_dir, findings)
    capture = None
    if ready:
        env = dict(os.environ)
        # Fail closed on a skipped adapter and write the fragments where the
        # validator reads them; the caller's TMPDIR is inherited untouched.
        env["MEGU_REQUIRE_GPU"] = "1"
        env["MEGU_VISUAL_SMOKE_REPORT"] = str(report_dir)
        argv = CARGO_WRAPPER + SMOKE_ARGS
        code, stdout, stderr = runner(argv, env)
        capture = {
            "argv": list(argv),
            "exit": code,
            "stdout_tail": tail(stdout),
            "stderr_tail": tail(stderr),
        }
        if code != 0:
            error(
                findings,
                "capture_failed",
                f"smoke suite exited {code}; its fragments are not evidence",
            )
    scenes = validate_report(report_dir, findings)
    receipt = {
        "schema": SCHEMA,
        "mode": "run",
        "verdict": "FAIL" if any(f["severity"] == "error" for f in findings) else "PASS",
        "report_dir": str(report_dir),
        "capture": capture,
        "scenes": scenes,
        "findings": findings,
    }
    return receipt


def check_report(report_dir):
    """Validate an existing report directory; return the receipt."""
    findings = []
    scenes = validate_report(report_dir, findings)
    return {
        "schema": SCHEMA,
        "mode": "check",
        "verdict": "FAIL" if any(f["severity"] == "error" for f in findings) else "PASS",
        "report_dir": str(report_dir),
        "scenes": scenes,
        "findings": findings,
    }


def write_receipt(receipt, out):
    text = json.dumps(receipt, indent=2, sort_keys=True) + "\n"
    if out is None or str(out) == "-":
        sys.stdout.write(text)
    else:
        Path(out).write_text(text, encoding="utf-8")


def self_test():
    """Prove the validator rejects every broken shape; exit 0/1."""
    failures = []

    def check(name, fn):
        try:
            fn()
        except AssertionError as failure:
            failures.append(f"{name}: {failure}")
        except Exception as failure:  # noqa: BLE001 - report, don't crash
            failures.append(f"{name}: unexpected {type(failure).__name__}: {failure}")

    def good_fragment(scene):
        contract = SCENES[scene]
        metrics = {key: 1.0 for key in contract["required"]}
        for key, floor in contract["minimums"].items():
            metrics[key] = floor + 1.0
        doc = {
            "schema": SCENE_SCHEMA,
            "scene": scene,
            "status": "pass",
            "metrics": metrics,
        }
        if contract["adapter_required"]:
            doc["adapter"] = "Test GPU Adapter"
        return doc

    def write_report(root, mutate=None, omit=()):
        root = Path(root)
        root.mkdir(parents=True, exist_ok=True)
        for scene in SCENE_ORDER:
            if scene in omit:
                continue
            doc = good_fragment(scene)
            if mutate is not None:
                doc = mutate(scene, doc) or doc
            (root / f"{scene}.json").write_text(
                json.dumps(doc), encoding="utf-8"
            )
        return root

    def verdict_of(receipt):
        return receipt["verdict"]

    def codes_of(receipt):
        return {f["code"] for f in receipt["findings"] if f["severity"] == "error"}

    with tempfile.TemporaryDirectory(prefix="megu-smoke-selftest-") as tmp:
        base = Path(tmp)

        def case(name, expected_verdict, expected_code=None, **kwargs):
            def run():
                report = kwargs.pop("report")
                receipt = check_report(report)
                assert verdict_of(receipt) == expected_verdict, (
                    f"verdict {verdict_of(receipt)} != {expected_verdict}; "
                    f"findings={receipt['findings']}"
                )
                if expected_code is not None:
                    codes = codes_of(receipt)
                    assert expected_code in codes, (
                        f"missing finding {expected_code!r}; got {sorted(codes)}"
                    )
            return run

        # 1. A complete, honest report passes.
        good = write_report(base / "good")
        check("good_report_passes", case("good", "PASS", report=good))

        # 2. Missing scene fragment.
        missing = write_report(base / "missing", omit=("sprint_state_machine",))
        check(
            "missing_scene_fails",
            case("missing", "FAIL", "scene_missing", report=missing),
        )

        # 3. Scene that did not pass.
        def fail_status(scene, doc):
            if scene == "world_multi_chunk":
                doc["status"] = "fail"
            return doc

        failed = write_report(base / "failed", mutate=fail_status)
        check(
            "failed_status_fails",
            case("failed", "FAIL", "scene_status", report=failed),
        )

        # 4. Malformed JSON.
        broken = write_report(base / "broken")
        (broken / "title_text_glyphs.json").write_text("{not json", encoding="utf-8")
        check(
            "malformed_json_fails",
            case("malformed", "FAIL", "scene_unreadable", report=broken),
        )

        # 5. Wrong schema.
        wrong = write_report(base / "wrong")
        doc = json.loads((wrong / "title_text_glyphs.json").read_text())
        doc["schema"] = "something-else/9"
        (wrong / "title_text_glyphs.json").write_text(json.dumps(doc))
        check(
            "wrong_schema_fails",
            case("wrong", "FAIL", "scene_schema", report=wrong),
        )

        # 6. Missing required metric.
        short = write_report(base / "short")
        doc = json.loads((short / "world_multi_chunk.json").read_text())
        del doc["metrics"]["terrain_regions_lit"]
        (short / "world_multi_chunk.json").write_text(json.dumps(doc))
        check(
            "missing_metric_fails",
            case("short", "FAIL", "scene_metric_missing", report=short),
        )

        # 7. Metric below the invariant floor.
        low = write_report(base / "low")
        doc = json.loads((low / "first_person_hand.json").read_text())
        doc["metrics"]["separation_px"] = 0.5
        (low / "first_person_hand.json").write_text(json.dumps(doc))
        check(
            "below_floor_fails",
            case("low", "FAIL", "scene_metric_below_floor", report=low),
        )

        # 8. Non-numeric metric.
        nan = write_report(base / "nan")
        doc = json.loads((nan / "sprint_state_machine.json").read_text())
        doc["metrics"]["speed_ratio"] = "fast"
        (nan / "sprint_state_machine.json").write_text(json.dumps(doc))
        check(
            "non_numeric_metric_fails",
            case("nan", "FAIL", "scene_metric_invalid", report=nan),
        )

        # 9. Undeclared extra fragment.
        extra = write_report(base / "extra")
        (extra / "mystery_scene.json").write_text(
            json.dumps(good_fragment("title_text_glyphs"))
        )
        check(
            "undeclared_scene_fails",
            case("extra", "FAIL", "scene_undeclared", report=extra),
        )

        # 10. Missing report directory entirely.
        check(
            "missing_dir_fails",
            case("missing_dir", "FAIL", "report_dir_missing",
                 report=base / "does-not-exist"),
        )

        # 11. Software rasteriser posing as GPU evidence.
        sw = write_report(base / "sw")
        for scene in SCENE_ORDER:
            if not SCENES[scene]["adapter_required"]:
                continue
            path = sw / f"{scene}.json"
            doc = json.loads(path.read_text())
            doc["adapter"] = "llvmpipe (LLVM 17.0.6, 256 bits)"
            path.write_text(json.dumps(doc))
        check(
            "software_adapter_fails",
            case("sw", "FAIL", "software_adapter", report=sw),
        )

        # 12. GPU scene with no adapter identity.
        noadapter = write_report(base / "noadapter")
        for scene in SCENE_ORDER:
            if not SCENES[scene]["adapter_required"]:
                continue
            path = noadapter / f"{scene}.json"
            doc = json.loads(path.read_text())
            doc.pop("adapter", None)
            path.write_text(json.dumps(doc))
        check(
            "missing_adapter_fails",
            case("noadapter", "FAIL", "adapter_missing", report=noadapter),
        )

        # 13. --run wiring: injected runner plants good fragments.
        def fake_runner(argv, env):
            assert env["MEGU_REQUIRE_GPU"] == "1"
            assert env["MEGU_VISUAL_SMOKE_REPORT"]
            assert tuple(argv[:2]) == ("bash", "tools/cargo_memsafe.sh")
            assert "--test" in argv and "client_visual_smoke_tests" in argv
            out = Path(env["MEGU_VISUAL_SMOKE_REPORT"])
            write_report(out)
            return 0, "test result: ok. 5 passed", ""

        run_dir = base / "run-ok"
        receipt = run_capture(run_dir, runner=fake_runner)
        assert verdict_of(receipt) == "PASS", (
            f"run receipt verdict {verdict_of(receipt)}; "
            f"findings={receipt['findings']}"
        )
        assert receipt["capture"]["exit"] == 0
        assert set(receipt["scenes"]) == set(SCENE_ORDER)

        # 14. --run wiring: a failed capture is never verified as evidence.
        def failing_runner(argv, env):
            return 101, "", "panicked at visual_smoke_first_person_hand"

        run_dir2 = base / "run-fail"
        receipt2 = run_capture(run_dir2, runner=failing_runner)
        assert verdict_of(receipt2) == "FAIL"
        assert "capture_failed" in codes_of(receipt2)
        assert "scene_missing" in codes_of(receipt2)

        # 15. --run refuses a non-empty report dir (stale evidence).
        stale = write_report(base / "stale")
        (stale / "junk.txt").write_text("old")
        receipt3 = run_capture(stale, runner=fake_runner)
        assert verdict_of(receipt3) == "FAIL"
        assert "stale_report_dir" in codes_of(receipt3)

    if failures:
        for failure in failures:
            print(f"SELF-TEST FAIL: {failure}")
        return 1
    print("client_visual_smoke self-test: all cases behaved as required")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--run", action="store_true", help="capture + verify")
    group.add_argument(
        "--check-report", metavar="DIR", help="verify an existing report dir"
    )
    group.add_argument("--self-test", action="store_true", help="validator self-test")
    parser.add_argument("--report-dir", metavar="DIR", help="fragment output dir (--run)")
    parser.add_argument("--out", metavar="PATH", help="receipt path ('-' = stdout)")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()
    if args.run:
        if not args.report_dir:
            parser.error("--run requires --report-dir DIR")
        receipt = run_capture(args.report_dir)
    else:
        receipt = check_report(args.check_report)
    write_receipt(receipt, args.out)
    return 0 if receipt["verdict"] == "PASS" else 1


if __name__ == "__main__":
    sys.exit(main())
