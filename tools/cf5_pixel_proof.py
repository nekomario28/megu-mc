#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Automated CF-5 rendering pixel-parity proof runner.

CF-5's claim is that the production offscreen capture path renders the gallery
frames byte-identically twice on one GPU and — when a pinned reference exists —
identically against that reference, with every frame carrying the
``megu-pixel-parity-frame/2`` sidecar that says what it proves, on a real
hardware adapter. Assembled by hand that claim was a sequence of human steps:
run the gallery twice, eyeball the directories, run the comparator, remember
which frames were supposed to be there. Every failure this runner reports is a
failure a human could silently miss — a missing sidecar, a stale digest, a GUI
frame whose chrome sampled no atlas, a capture that quietly fell back to
llvmpipe, a gallery frame that stopped being dumped.

Two modes, and only one of them shells out:

  --compare --run1 DIR --run2 DIR [--baseline DIR] [--profile exact|adapter]
            Pure offline verification. No Cargo, no GPU, no network: it drives
            ``tools/pixel_parity.py`` in ``--strict`` mode over the directories
            it is given and assembles the receipt.

  --capture --out-dir DIR [--baseline DIR]
            Runs ``visual_parity_gallery_tests`` twice through
            ``bash tools/cargo_memsafe.sh`` with ``MEGU_REQUIRE_GPU=1`` and
            ``MEGU_DUMP_GALLERY=<out-dir>/run1`` / ``<out-dir>/run2``, then
            applies exactly the ``--compare`` verification above. The inherited
            environment is passed through untouched, so the caller's ``TMPDIR``
            (``/data/tmp`` on this host) still owns temp files.

The receipt is the artifact: ``schema: megu-cf5-pixel-proof/1``, a ``PASS`` or
``FAIL`` verdict, every finding that produced it, per-frame evidence, and the
repeat/baseline comparison results. It carries no wall-clock time, so two runs
over the same frames are byte-identical and a receipt diff is a real behaviour
diff rather than a timestamp.

Which frames must exist is not restated here: the gallery source declares them
by dumping them (``dump_gallery("<name>.png", ...)``), and ``ANCHOR_FRAMES``
below only pins the seven frame names the CF-5 brief contracts for. A frame the
source declares but the run does not carry is reported when it is an anchor
(missing evidence, FAIL) or as a warning when it is optional (`05_*`-style,
jar-gated evidence that a machine without a vanilla client JAR cannot produce).

Usage:
    python3 tools/cf5_pixel_proof.py --compare --run1 DIR --run2 DIR \\
        [--baseline DIR] [--vanilla-corpus DIR] [--profile exact|adapter] \\
        [--out RECEIPT.json]
    python3 tools/cf5_pixel_proof.py --capture --out-dir DIR \\
        [--baseline DIR] [--vanilla-corpus DIR] [--out RECEIPT.json]

`--vanilla-corpus DIR` adds the cross-engine leg: every frame the real
Vanilla 1.21.1 client corpus (`tools/cf5_vanilla_capture.py`) carries that
also exists in the Megu run is compared with per-channel MAE/RMSE, PSNR,
mean luminance delta and within-tolerance percentage, after both sides pass
provenance and non-blank verification. Results land under
`vanilla_corpus_comparison` in the receipt; a missing corpus frame, stale
provenance, an unreadable corpus, or a frame that misses the PSNR /
within-tolerance thresholds fails `vanilla_parity_verdict` closed (without
masking `repeat_parity_verdict`), and Megu-only scenes with no vanilla
counterpart are recorded explicitly under `coverage_gap`.

Exit: 0 PASS, 1 FAIL, 2 unreadable input / bad usage.

Self-test: ``python3 tests/cf5_pixel_proof_test.py``.
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import pixel_parity as parity  # noqa: E402  (path set above)
import cf5_vanilla_capture as vanilla_capture  # noqa: E402  (path set above)

SCHEMA = "megu-cf5-pixel-proof/1"
GALLERY_SOURCE = ROOT / "client-gpu/tests/visual_parity_gallery_tests.rs"

# The gallery source declares its frame set by dumping it. Reading the names
# from the source is what keeps this runner from carrying a second copy of the
# corpus: a frame that stops being dumped stops being expected, and a frame
# added to the gallery is expected with no edit here.
DUMP_CALL = re.compile(r'dump_gallery\(\s*"([\w.-]+\.png)"')

# The frame set the CF-5 brief contracts for. These are this repository's own
# gallery frame names (a corpus declaration, like `pixel_parity.GUI_FRAME_SUFFIXES`),
# never vanilla content. A missing anchor is missing evidence; a declared frame
# that is not an anchor is optional evidence (the jar-gated `05_*` frames).
ANCHOR_FRAMES = (
    "01_vanilla_gui.png",
    "01_vanilla_hud.png",
    "02_vanilla_day.png",
    "02_vanilla_night.png",
    "03_megu_natural_cave_skylight.png",
    "03_vanilla_reference.png",
    "04_menu_blur_and_outline.png",
)
MIN_GALLERY_FRAMES = 7

# Explicit cross-engine vanilla corpus parity thresholds. A vanilla corpus
# comparison only reports `ok: true` / `vanilla_parity_verdict: "PASS"` when
# every compared frame satisfies both thresholds.
DEFAULT_VANILLA_TOLERANCE = 2
DEFAULT_VANILLA_MIN_PSNR = 30.0
DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT = 95.0

# Sidecar fields copied into the receipt: the pixel evidence a reviewer reads
# without opening the sidecar itself.
RECORDED_META = (
    "preset",
    "backend",
    "adapter",
    "shader_f16",
    "subgroup_ops",
    "render_scale_percent",
    "world_time_ticks",
    "gui_sprite_atlas_bound",
    "item_icon_atlas_bound",
    "ui_sprite_quads",
    "ui_item_icon_quads",
    "ui_textured_quads",
    "ui_solid_quads",
    "rgba_sha256",
)

# Software rasterisers report themselves as ordinary adapters, so a capture
# that lost its GPU is only visible if something names them. Marker names, not
# a capability table: the receipt records which marker matched.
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
GALLERY_ARGS = (
    "test",
    "--manifest-path",
    "client-gpu/Cargo.toml",
    "--test",
    "visual_parity_gallery_tests",
    "--",
    "--nocapture",
)
CAPTURE_RUNS = ("run1", "run2")


def error(findings, code, detail):
    """Record a finding that fails the proof."""
    findings.append({"severity": "error", "code": code, "detail": detail})


def warning(findings, code, detail):
    """Record a finding that a reviewer must see but that cannot fail on its own."""
    findings.append({"severity": "warning", "code": code, "detail": detail})


def declared_frames(source=GALLERY_SOURCE):
    """Frame names the gallery source dumps, in declaration order."""
    text = Path(source).read_text(encoding="utf-8")
    names = []
    for name in DUMP_CALL.findall(text):
        if name not in names:
            names.append(name)
    return names


def is_software_adapter(adapter):
    """The software-rasteriser marker `adapter` carries, or None."""
    folded = adapter.casefold()
    return next((mark for mark in SOFTWARE_ADAPTERS if mark in folded), None)


def is_gui_frame(name):
    """`true` when the corpus declares this frame as GUI/HUD evidence."""
    return Path(name).stem.endswith(tuple(parity.GUI_FRAME_SUFFIXES))


def inspect_run(directory, findings, allow_software):
    """Validate every frame in `directory`; return `(frames, adapters)`."""
    directory = Path(directory)
    frames = {}
    adapters = []
    try:
        names = parity.frame_names(directory)
    except parity.FrameError as failure:
        error(findings, "run_unreadable", str(failure))
        return frames, adapters
    for name in names:
        try:
            frame = parity.load_frame(directory, name)
        except parity.FrameError as failure:
            error(findings, "frame_invalid", str(failure))
            continue
        meta = frame.meta
        if meta["adapter"] not in adapters:
            adapters.append(meta["adapter"])
        record = {"width": frame.width, "height": frame.height}
        record.update({key: meta[key] for key in RECORDED_META})
        frames[name] = record
        if is_gui_frame(name):
            if not meta["gui_sprite_atlas_bound"]:
                error(
                    findings,
                    "gui_frame_untextured",
                    f"{name}: a GUI/HUD frame must report gui_sprite_atlas_bound; an "
                    "unbound atlas means the chrome degraded to vector fallbacks",
                )
            if meta["ui_textured_quads"] <= 0:
                error(
                    findings,
                    "gui_frame_untextured",
                    f"{name}: a GUI/HUD frame drew {meta['ui_solid_quads']} untextured "
                    "quads and no atlas-sampled quad",
                )
    for adapter in adapters:
        marker = is_software_adapter(adapter)
        if marker is None:
            continue
        detail = (
            f"{directory}: adapter {adapter!r} is a software rasteriser "
            f"({marker!r}); its pixels are not GPU evidence"
        )
        if allow_software:
            warning(findings, "software_adapter", detail)
        else:
            error(findings, "software_adapter", detail)
    if len(adapters) > 1:
        error(
            findings,
            "adapter_disagreement",
            f"{directory}: frames were captured on different adapters "
            f"({', '.join(repr(adapter) for adapter in adapters)}); one run is one device",
        )
    declared = declared_frames()
    for name in declared:
        if name in ANCHOR_FRAMES and name not in frames:
            error(findings, "missing_frame", f"{directory}: anchor frame {name} is absent")
    for name in declared:
        if name in frames or name in ANCHOR_FRAMES:
            continue
        warning(
            findings,
            "optional_frame_absent",
            f"{directory}: declared frame {name} is absent; it is optional evidence "
            "(a jar-gated frame a machine without the vanilla client JAR cannot dump)",
        )
    for name in frames:
        if name not in declared:
            warning(
                findings,
                "undeclared_frame",
                f"{directory}: frame {name} is not declared by "
                f"{GALLERY_SOURCE.relative_to(ROOT).as_posix()}",
            )
    if len(frames) < MIN_GALLERY_FRAMES:
        error(
            findings,
            "frame_count",
            f"{directory}: {len(frames)} gallery frames, fewer than the "
            f"{MIN_GALLERY_FRAMES} CF-5 pins",
        )
    return frames, adapters


def compare_pair(label, base, current, profile, findings, strict=True):
    """Run the comparator for one pair; return its receipt block.

    `strict` turns the comparator's warnings into failures, which is what the
    repeat comparison needs: two captures on one GPU must be byte-identical, so
    even an in-tolerance drift is a broken capture. The pinned-baseline
    comparison under `--profile adapter` is the one case that must not: drift
    inside the documented tolerance is exactly what that profile asserts, and
    it stays in the receipt as a warning instead of disappearing.
    """
    ok, failures, warnings = parity.compare(base, current, profile, strict=strict)
    for failure in failures:
        error(findings, f"{label}_parity", failure)
    for note in warnings:
        warning(findings, f"{label}_warning", note)
    return {
        "base": str(base),
        "current": str(current),
        "profile": profile,
        "strict": strict,
        "ok": ok,
        "failures": failures,
        "warnings": warnings,
    }


def compare_vanilla_corpus(
    run_dir,
    corpus_dir,
    findings,
    tolerance=DEFAULT_VANILLA_TOLERANCE,
    min_psnr=DEFAULT_VANILLA_MIN_PSNR,
    min_within_tolerance_percent=DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT,
):
    """Compare each vanilla-client corpus frame against the Megu run.

    Only matching frame names are compared; Megu frames that the corpus does
    not carry are recorded explicitly under ``coverage_gap`` (and logged as
    warnings) rather than silently skipped. The corpus is the reference side,
    so a corpus frame with no Megu counterpart, an unreadable corpus directory,
    missing/stale provenance on either side, or a frame failing the explicit
    PSNR / within-tolerance thresholds fails closed with ``ok: False``.
    Metrics come from `cf5_vanilla_capture.compare_frames_rgba`; both sides
    must additionally pass the non-blank health bar before their pixels are
    measured.
    """
    block = {
        "corpus": str(corpus_dir),
        "tolerance": tolerance,
        "thresholds": {
            "tolerance": tolerance,
            "min_psnr": min_psnr,
            "min_within_tolerance_percent": min_within_tolerance_percent,
        },
        "frames": {},
        "coverage_gap": [],
        "verdict": "FAIL",
        "ok": False,
    }
    try:
        corpus_names = vanilla_capture.vanilla_frame_names(corpus_dir)
    except parity.FrameError as failure:
        error(findings, "vanilla_corpus_unreadable", str(failure))
        return block
    try:
        megu_names = parity.frame_names(run_dir)
    except parity.FrameError as failure:
        error(findings, "vanilla_corpus_run_unreadable", str(failure))
        return block
    findings_start = len(findings)
    megu_name_set = set(megu_names)
    corpus_name_set = set(corpus_names)
    for name in corpus_names:
        if name not in megu_name_set:
            error(findings, "vanilla_corpus_missing_frame",
                  f"{corpus_dir}: vanilla corpus frame {name} has no Megu "
                  f"counterpart in {run_dir}")
            continue
        try:
            vanilla = vanilla_capture.load_vanilla_frame(corpus_dir, name)
        except parity.FrameError as failure:
            error(findings, "vanilla_corpus_frame_invalid", str(failure))
            continue
        try:
            megu = parity.load_frame(run_dir, name)
        except parity.FrameError as failure:
            error(findings, "vanilla_corpus_megu_frame_invalid", str(failure))
            continue
        if (megu.width, megu.height) != (vanilla.width, vanilla.height):
            error(findings, "vanilla_corpus_extent",
                  f"{name}: Megu {megu.width}x{megu.height} != vanilla "
                  f"{vanilla.width}x{vanilla.height}")
            continue
        frame_errors_start = len(findings)
        for side, frame in (("megu", megu), ("vanilla", vanilla)):
            failures = vanilla_capture.frame_health_failures(
                f"{name}[{side}]", frame.width, frame.height, frame.rgba
            )
            for failure in failures:
                error(findings, "vanilla_corpus_blank_frame", failure)
        if any(f["severity"] == "error" for f in findings[frame_errors_start:]):
            continue
        metrics = vanilla_capture.compare_frames_rgba(
            name, megu.width, megu.height, megu.rgba, vanilla.rgba, tolerance
        )
        frame_failures = []
        if metrics["psnr"] < min_psnr:
            frame_failures.append(
                f"PSNR {metrics['psnr']:.2f} dB < {min_psnr:.2f} dB"
            )
        if metrics["within_tolerance_percent"] < min_within_tolerance_percent:
            frame_failures.append(
                f"within_tolerance_percent {metrics['within_tolerance_percent']:.2f}% "
                f"(tol {tolerance}) < {min_within_tolerance_percent:.2f}%"
            )
        metrics["passed"] = not frame_failures
        metrics["failures"] = frame_failures
        if frame_failures:
            error(
                findings,
                "vanilla_parity_threshold",
                f"{name}: failed vanilla parity thresholds ({'; '.join(frame_failures)})",
            )
        block["frames"][name] = metrics
    for name in megu_names:
        if name not in corpus_name_set:
            block["coverage_gap"].append(
                {
                    "frame": name,
                    "status": "coverage_gap",
                    "reason": "no_vanilla_corpus_counterpart",
                }
            )
            warning(findings, "vanilla_corpus_frame_absent",
                    f"{run_dir}: Megu frame {name} has no vanilla corpus "
                    "counterpart (coverage_gap; not cross-engine compared)")
    block["ok"] = bool(block["frames"]) and not any(
        f["severity"] == "error" for f in findings[findings_start:]
    )
    block["verdict"] = "PASS" if block["ok"] else "FAIL"
    return block


def verify(
    run1,
    run2,
    baseline=None,
    profile="exact",
    allow_software=False,
    vanilla_corpus=None,
    vanilla_tolerance=DEFAULT_VANILLA_TOLERANCE,
    vanilla_min_psnr=DEFAULT_VANILLA_MIN_PSNR,
    vanilla_min_within_tolerance_percent=DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT,
):
    """Verify a captured gallery pair; return the receipt dictionary."""
    findings = []
    run1 = Path(run1)
    run2 = Path(run2)
    frames, adapters = inspect_run(run1, findings, allow_software)
    other_frames, other_adapters = inspect_run(run2, findings, allow_software)
    for name in sorted(set(frames) - set(other_frames)):
        error(findings, "repeat_missing_frame", f"run2 is missing frame {name}")
    for name in sorted(set(other_frames) - set(frames)):
        error(findings, "repeat_extra_frame", f"run2 carries undeclared frame {name}")
    repeat = compare_pair("repeat", run1, run2, profile, findings)
    baseline_parity = None
    if baseline is not None:
        baseline_parity = compare_pair(
            "baseline", Path(baseline), run1, profile, findings,
            strict=profile == "exact",
        )
    repeat_parity_verdict = (
        "FAIL"
        if any(f["severity"] == "error" for f in findings) or not repeat["ok"]
        else "PASS"
    )
    markers = [marker for marker in map(is_software_adapter, adapters) if marker is not None]
    markers.extend(
        marker for marker in map(is_software_adapter, other_adapters) if marker is not None
    )
    hardware = bool(adapters) and not markers
    vanilla_block = None
    vanilla_parity_verdict = "UNVERIFIED"
    if vanilla_corpus is not None:
        vanilla_block = compare_vanilla_corpus(
            run1,
            vanilla_corpus,
            findings,
            tolerance=vanilla_tolerance,
            min_psnr=vanilla_min_psnr,
            min_within_tolerance_percent=vanilla_min_within_tolerance_percent,
        )
        vanilla_parity_verdict = "PASS" if vanilla_block["ok"] else "FAIL"
    receipt = {
        "schema": SCHEMA,
        "mode": "compare",
        "verdict": "FAIL" if any(f["severity"] == "error" for f in findings) else "PASS",
        "repeat_parity_verdict": repeat_parity_verdict,
        "vanilla_parity_verdict": vanilla_parity_verdict,
        "profile": profile,
        "allow_software_renderer": allow_software,
        "runs": {
            "run1": str(run1),
            "run2": str(run2),
            "baseline": None if baseline is None else str(baseline),
        },
        "declared_frames": declared_frames(),
        "frames": frames,
        "gpu": {
            "adapters": adapters + [a for a in other_adapters if a not in adapters],
            "hardware": hardware,
            "software_markers": sorted(set(markers)),
        },
        "repeat_parity": repeat,
        "baseline_parity": baseline_parity,
        "vanilla_corpus_comparison": vanilla_block,
        "findings": findings,
    }
    return receipt


def invoke_capture(argv, env):
    """Run one gallery capture; return `(exit code, stdout, stderr)`.

    The single place this tool shells out, so the test suite proves the capture
    wiring — argv, environment, receipt — without Cargo or a GPU.
    """
    completed = subprocess.run(
        argv, cwd=str(ROOT), env=env, capture_output=True, text=True, check=False
    )
    return completed.returncode, completed.stdout, completed.stderr


def tail(text, limit=2000):
    """The last `limit` characters of a stream, for the receipt."""
    return text if len(text) <= limit else "..." + text[-limit:]


def prepare_run_dir(path, findings):
    """Create an empty capture directory, refusing to reuse stale evidence."""
    path = Path(path)
    if path.exists():
        stale = sorted(entry.name for entry in path.iterdir())
        if stale:
            error(
                findings,
                "stale_capture_dir",
                f"{path}: refusing to capture into a non-empty directory "
                f"({', '.join(stale[:5])}); stale frames would be verified as new evidence",
            )
            return False
    else:
        path.mkdir(parents=True)
    return True


def capture(
    out_dir,
    baseline=None,
    profile="exact",
    allow_software=False,
    vanilla_corpus=None,
    vanilla_tolerance=DEFAULT_VANILLA_TOLERANCE,
    vanilla_min_psnr=DEFAULT_VANILLA_MIN_PSNR,
    vanilla_min_within_tolerance_percent=DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT,
):
    """Run the gallery twice and verify it; return the receipt dictionary."""
    findings = []
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    runs = {label: out_dir / label for label in CAPTURE_RUNS}
    ready = True
    for run_dir in runs.values():
        ready = prepare_run_dir(run_dir, findings) and ready
    captures = []
    captured = ready
    if ready:
        for label in CAPTURE_RUNS:
            env = dict(os.environ)
            # Fail closed on a skipped adapter and write the frames where the
            # verification below reads them; the caller's TMPDIR is inherited.
            env["MEGU_REQUIRE_GPU"] = "1"
            env["MEGU_DUMP_GALLERY"] = str(runs[label])
            argv = CARGO_WRAPPER + GALLERY_ARGS
            code, stdout, stderr = invoke_capture(argv, env)
            captures.append(
                {
                    "run": label,
                    "argv": list(argv),
                    "exit": code,
                    "stdout_tail": tail(stdout),
                    "stderr_tail": tail(stderr),
                }
            )
            if code != 0:
                error(
                    findings,
                    "capture_failed",
                    f"{label}: gallery run exited {code}; its frames are not evidence",
                )
                captured = False
                break
    # A run that never completed has no frames to verify: verifying empty
    # directories would report a dozen derived failures instead of the one
    # cause, so the receipt keeps the empty shape and the capture finding.
    receipt = (
        verify(
            runs["run1"],
            runs["run2"],
            baseline,
            profile,
            allow_software,
            vanilla_corpus,
            vanilla_tolerance,
            vanilla_min_psnr,
            vanilla_min_within_tolerance_percent,
        )
        if captured
        else empty_receipt(profile, allow_software, runs, baseline)
    )
    receipt["mode"] = "capture"
    receipt["out_dir"] = str(out_dir)
    receipt["captures"] = captures
    receipt["findings"] = findings + receipt["findings"]
    if any(item["severity"] == "error" for item in findings):
        receipt["repeat_parity_verdict"] = "FAIL"
    receipt["verdict"] = (
        "FAIL" if any(item["severity"] == "error" for item in receipt["findings"]) else "PASS"
    )
    return receipt


def empty_receipt(profile, allow_software, runs, baseline):
    """The receipt shape for a capture that produced no verifiable frames."""
    return {
        "schema": SCHEMA,
        "mode": "capture",
        "verdict": "FAIL",
        "repeat_parity_verdict": "FAIL",
        "vanilla_parity_verdict": "UNVERIFIED",
        "profile": profile,
        "allow_software_renderer": allow_software,
        "runs": {
            "run1": str(runs["run1"]),
            "run2": str(runs["run2"]),
            "baseline": None if baseline is None else str(baseline),
        },
        "declared_frames": declared_frames(),
        "frames": {},
        "gpu": {"adapters": [], "hardware": False, "software_markers": []},
        "repeat_parity": None,
        "baseline_parity": None,
        "vanilla_corpus_comparison": None,
        "findings": [],
    }


def write_receipt(receipt, path):
    """Write the receipt as stable JSON (no timestamps, sorted keys for frames)."""
    text = json.dumps(receipt, indent=2, sort_keys=False) + "\n"
    if path is None:
        sys.stdout.write(text)
        return
    path = Path(path)
    if path.parent != Path(""):
        path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def report(receipt, out_path):
    """Print the human summary and emit the receipt."""
    for finding in receipt["findings"]:
        print(
            f"cf5 pixel proof: {finding['severity'].upper()} {finding['code']}: "
            f"{finding['detail']}",
            file=sys.stdout if finding["severity"] == "warning" else sys.stderr,
        )
    verdict = receipt["verdict"]
    repeat_verdict = receipt.get("repeat_parity_verdict", verdict)
    vanilla_verdict = receipt.get("vanilla_parity_verdict", "UNVERIFIED")
    frames = len(receipt["frames"])
    adapters = ", ".join(receipt["gpu"]["adapters"]) or "none"
    corpus = receipt.get("vanilla_corpus_comparison")
    if corpus is not None:
        compared = len(corpus["frames"])
        gaps = len(corpus.get("coverage_gap", ()))
        print(
            f"cf5 pixel proof: vanilla corpus {corpus['corpus']} compared on "
            f"{compared} frame(s), {gaps} coverage gap(s), "
            f"{'ok' if corpus['ok'] else 'NOT ok'} "
            f"(vanilla_parity={vanilla_verdict})"
        )
    where = "" if out_path is None else f" -> {out_path}"
    print(
        f"cf5 pixel proof: {verdict} (repeat_parity={repeat_verdict}, "
        f"vanilla_parity={vanilla_verdict}, {frames} frames, "
        f"{receipt['profile']} profile, adapter {adapters}){where}"
    )
    if out_path is None:
        write_receipt(receipt, None)
    return 0 if verdict == "PASS" else 1


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="CF-5 rendering pixel-parity proof runner (no Cargo in --compare)."
    )
    parser.add_argument("--compare", action="store_true",
                        help="verify two existing capture directories (offline)")
    parser.add_argument("--capture", action="store_true",
                        help="capture the gallery twice through tools/cargo_memsafe.sh, "
                             "then verify")
    parser.add_argument("--run1", help="first capture directory (--compare)")
    parser.add_argument("--run2", help="second capture directory (--compare)")
    parser.add_argument("--out-dir", help="capture root; run1/ and run2/ are created in it")
    parser.add_argument("--baseline", help="pinned reference frame directory")
    parser.add_argument("--vanilla-corpus",
                        help="real Vanilla 1.21.1 client capture corpus; matching "
                             "frames are cross-engine compared and recorded under "
                             "vanilla_corpus_comparison")
    parser.add_argument("--vanilla-tolerance", type=int,
                        default=DEFAULT_VANILLA_TOLERANCE,
                        help="per-pixel channel tolerance for the vanilla corpus "
                             f"within-tolerance metric (default: {DEFAULT_VANILLA_TOLERANCE})")
    parser.add_argument("--vanilla-min-psnr", type=float,
                        default=DEFAULT_VANILLA_MIN_PSNR,
                        help="minimum PSNR (dB) required for a vanilla corpus frame "
                             f"to pass vanilla parity (default: {DEFAULT_VANILLA_MIN_PSNR})")
    parser.add_argument("--vanilla-min-within-percent", type=float,
                        default=DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT,
                        help="minimum percentage of pixels within --vanilla-tolerance "
                             "required for a vanilla corpus frame to pass vanilla parity "
                             f"(default: {DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT})")
    parser.add_argument("--profile", choices=("exact", "adapter"), default="exact",
                        help="comparison policy (default: exact)")
    parser.add_argument("--out", help="receipt path (default: stdout)")
    parser.add_argument("--allow-software-renderer", action="store_true",
                        help="record a software rasteriser (llvmpipe) adapter as a warning "
                             "instead of failing; the receipt still says so")
    args = parser.parse_args(argv)

    if args.compare == args.capture:
        parser.error("choose exactly one of --compare / --capture")
    out_path = None if args.out is None else Path(args.out)
    try:
        if args.compare:
            if not args.run1 or not args.run2:
                parser.error("--compare needs --run1 DIR and --run2 DIR")
            receipt = verify(
                args.run1, args.run2, args.baseline, args.profile,
                args.allow_software_renderer, args.vanilla_corpus,
                args.vanilla_tolerance, args.vanilla_min_psnr,
                args.vanilla_min_within_percent,
            )
        else:
            if not args.out_dir:
                parser.error("--capture needs --out-dir DIR")
            receipt = capture(
                args.out_dir, args.baseline, args.profile, args.allow_software_renderer,
                args.vanilla_corpus, args.vanilla_tolerance, args.vanilla_min_psnr,
                args.vanilla_min_within_percent,
            )
    except OSError as failure:
        print(f"cf5 pixel proof: ERROR {failure}", file=sys.stderr)
        return 2
    code = report(receipt, out_path)
    if out_path is not None:
        write_receipt(receipt, out_path)
    return code


if __name__ == "__main__":
    sys.exit(main())
