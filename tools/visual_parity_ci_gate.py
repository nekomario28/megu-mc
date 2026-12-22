#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""CI gate for the headless GPU visual-parity capture corpus.

`client-gpu/tests/all_tests/visual_parity_ci_tests.rs` renders four formerly
manual spot-check domains on a real adapter and writes, per scene, a PNG plus
the `<scene>.meta.json` provenance sidecar produced by
`GpuRenderer::capture_frame_view`. Pixels without provenance are not evidence,
so this gate never trusts them: it loads every required scene through
`tools/pixel_parity.py` (which refuses a stale schema, a digest that does not
describe the pixels, a blank/white-out/non-opaque frame, and UI chrome whose
census contradicts its own atlas bindings) and then applies the corpus-level
facts the four domains claim:

  * all six scenes are present and nothing else is (a renamed or dropped scene
    must fail the gate rather than silently shrink the corpus),
  * every frame is a `Vanilla` preset capture at the native render scale,
  * night is dark and noon is bright, and the two are not the same frame,
  * The End's frame is dark and purple-black rather than a grey blow-out,
  * the CJK HUD frame proves it sampled packed sprite texels
    (`gui_sprite_atlas_bound` plus `ui_textured_quads > 0`).

A host with no adapter cannot render these scenes. That is not a pass and not a
crash: the suite records it as `skip.json` (`{"status": "skipped", "reason":
"no_gpu_adapter"}`), and this gate accepts that *only* when the caller opted in
with `--allow-skip-no-gpu`, fails it under `--require-gpu`, and fails it when
neither flag is given so an unrequested skip can never read as green.

Usage:
    python3 tools/visual_parity_ci_gate.py --capture-dir DIR \\
        [--baseline DIR] [--profile exact|adapter] \\
        [--allow-skip-no-gpu | --require-gpu] [--json]
    python3 tools/visual_parity_ci_gate.py --self-test

Exit: 0 pass (or an allowed, reported skip), 1 gate failure,
      2 unreadable input / bad usage.

Self-test: ``python3 tools/visual_parity_ci_gate.py --self-test``
(unittest entry point: ``python3 tests/visual_parity_ci_gate_test.py``).
"""

import argparse
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import pixel_parity as pp  # noqa: E402  (path set above)

# --- corpus contract -------------------------------------------------------
#
# The filenames are the Rust suite's output contract
# (`visual_parity_ci_tests.rs`). Each entry names the domain its pixels prove,
# so a failure says which visual domain lost its evidence.
REQUIRED_SCENES = (
    ("01_sky_clouds_noon.png", "noon sky + white cloud deck"),
    ("02_sky_clouds_night.png", "midnight cloud deck (display-space sRGB decode)"),
    ("03_end_sky.png", "The End's 0x282828 end-sky tint"),
    ("04_crack_stage_5.png", "block-break destroy stage 5 decal"),
    ("05_entity_armor_glow.png", "entity armor shells + glowing outline"),
    ("06_cjk_hud_ui.png", "CJK HUD + 9-slice chrome"),
)
SCENE_NAMES = tuple(name for name, _ in REQUIRED_SCENES)

SKIP_FILE = "skip.json"
SKIP_STATUS = "skipped"
SKIP_REASON_NO_GPU = "no_gpu_adapter"

NOON = "01_sky_clouds_noon.png"
NIGHT = "02_sky_clouds_night.png"
END_SKY = "03_end_sky.png"
HUD = "06_cjk_hud_ui.png"

# Corpus-level thresholds. They are shape checks on the *relation* between two
# frames captured from one pose, not per-adapter pixel pins, so they hold for
# any adapter that renders the scenes at all.
NOON_MIN_LUMA = 90.0
NIGHT_MAX_LUMA = 70.0
END_SKY_MAX_LUMA = 80.0
END_SKY_MIN_BLUE_OVER_RED = 0.0

QUIET = False


def report(message):
    if not QUIET:
        print(message)


def _mean_luma(frame):
    total = 0.0
    for index in range(0, len(frame.rgba), 4):
        total += (0.2126 * frame.rgba[index]
                  + 0.7152 * frame.rgba[index + 1]
                  + 0.0722 * frame.rgba[index + 2])
    return total / max(frame.pixels, 1)


def _mean_channel(frame, channel):
    total = 0
    for index in range(channel, len(frame.rgba), 4):
        total += frame.rgba[index]
    return total / max(frame.pixels, 1)


def load_skip_marker(capture_dir):
    """Return the validated skip record, or `None` when there is no marker."""
    path = Path(capture_dir) / SKIP_FILE
    if not path.is_file():
        return None
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise pp.FrameError(f"{path}: unreadable skip marker: {error}") from error
    if not isinstance(record, dict):
        raise pp.FrameError(f"{path}: skip marker is not a JSON object")
    if record.get("status") != SKIP_STATUS:
        raise pp.FrameError(
            f"{path}: skip marker status {record.get('status')!r} is not "
            f"{SKIP_STATUS!r}")
    if record.get("reason") != SKIP_REASON_NO_GPU:
        raise pp.FrameError(
            f"{path}: skip reason {record.get('reason')!r} is not "
            f"{SKIP_REASON_NO_GPU!r}; an unknown reason is not a known skip")
    return record


def capture_frames(capture_dir):
    """`*.png` names in `capture_dir`; a directory of nothing is not a corpus."""
    directory = Path(capture_dir)
    if not directory.is_dir():
        raise pp.FrameError(f"{directory}: not a capture directory")
    return sorted(path.name for path in directory.glob("*.png") if path.is_file())


def _scene_failures(frame):
    """Scene-independent corpus checks: preset and native render scale."""
    failures = []
    if frame.meta["preset"] != "Vanilla":
        failures.append(
            f"{frame.name}: preset {frame.meta['preset']!r} is not a vanilla "
            "parity capture")
    if frame.meta["render_scale_percent"] != 100:
        failures.append(
            f"{frame.name}: render_scale_percent is "
            f"{frame.meta['render_scale_percent']} (want 100)")
    return failures


def check_corpus(capture_dir, profile="exact"):
    """Validate one capture corpus; return `(ok, failures, warnings)`."""
    failures = []
    warnings = []
    profile = profile or "exact"
    try:
        names = capture_frames(capture_dir)
    except pp.FrameError as error:
        return False, [str(error)], warnings
    present = set(names)
    for name, domain in REQUIRED_SCENES:
        if name not in present:
            failures.append(
                f"{name}: required scene is missing ({domain})")
    required = {name for name, _ in REQUIRED_SCENES}
    for name in sorted(present - required):
        failures.append(
            f"{name}: unexpected frame; the corpus is exactly the six required "
            "scenes")
    frames = {}
    for name in SCENE_NAMES:
        if name not in present:
            continue
        try:
            frame = pp.load_frame(capture_dir, name)
        except pp.FrameError as error:
            failures.append(str(error))
            continue
        failures.extend(pp._health_failures(frame))
        failures.extend(pp._ui_failures(frame))
        failures.extend(_scene_failures(frame))
        frames[name] = frame

    # The CJK HUD scene exists to prove the UI sampled packed atlas texels.
    # `pixel_parity` only enforces that for `*_gui`/`*_hud` frame names, and
    # this scene is `_ui`, so the corpus states the fact itself.
    hud = frames.get(HUD)
    if hud is not None:
        if not hud.meta["gui_sprite_atlas_bound"]:
            failures.append(
                f"{HUD}: a HUD frame must report gui_sprite_atlas_bound; an "
                "unbound atlas means the chrome degraded to flat rectangles")
        if hud.meta["ui_textured_quads"] <= 0:
            failures.append(
                f"{HUD}: the HUD frame drew no atlas-sampled quad "
                f"({hud.meta['ui_solid_quads']} untextured quads)")

    noon = frames.get(NOON)
    night = frames.get(NIGHT)
    if noon is not None and night is not None:
        noon_luma = _mean_luma(noon)
        night_luma = _mean_luma(night)
        if noon_luma < NOON_MIN_LUMA:
            failures.append(
                f"{NOON}: noon frame is too dark ({noon_luma:.1f} < "
                f"{NOON_MIN_LUMA})")
        if night_luma > NIGHT_MAX_LUMA:
            failures.append(
                f"{NIGHT}: midnight frame is too bright ({night_luma:.1f} > "
                f"{NIGHT_MAX_LUMA}); the cloud tint is a display-space factor")
        if night_luma >= noon_luma:
            failures.append(
                f"{NIGHT}: midnight is not darker than noon "
                f"({night_luma:.1f} >= {noon_luma:.1f})")
        if noon.rgba == night.rgba:
            failures.append(
                f"{NIGHT}: day and night frames are identical")
        if (noon.width, noon.height) != (night.width, night.height):
            failures.append(
                f"{NIGHT}: extent differs from {NOON} "
                f"({night.width}x{night.height} != {noon.width}x{noon.height})")

    end_sky = frames.get(END_SKY)
    if end_sky is not None:
        end_luma = _mean_luma(end_sky)
        if end_luma > END_SKY_MAX_LUMA:
            failures.append(
                f"{END_SKY}: end sky is not dark ({end_luma:.1f} > "
                f"{END_SKY_MAX_LUMA}); 0x282828 is a display-space multiply")
        blue = _mean_channel(end_sky, 2)
        red = _mean_channel(end_sky, 0)
        if blue < red + END_SKY_MIN_BLUE_OVER_RED:
            failures.append(
                f"{END_SKY}: end sky lost its purple tint (blue {blue:.1f} < "
                f"red {red:.1f})")

    if profile not in ("exact", "adapter"):
        failures.append(f"unknown profile {profile!r}")
    report(
        f"visual parity ci: {len(frames)}/{len(SCENE_NAMES)} scenes validated "
        f"({profile} profile)")
    return not failures, failures, warnings


def evaluate(args):
    """Full gate run: `(ok, failures, warnings, skipped)`."""
    capture_dir = Path(args.capture_dir)
    warnings = []
    try:
        marker = load_skip_marker(capture_dir)
    except pp.FrameError as error:
        return False, [str(error)], warnings, False
    if marker is not None:
        try:
            names = capture_frames(capture_dir)
        except pp.FrameError as error:
            return False, [str(error)], warnings, False
        if names:
            return False, [
                f"{capture_dir}: the capture directory holds {len(names)} frame(s) "
                f"and a {SKIP_FILE} marker; a run either rendered or skipped, "
                "never both"], warnings, False
        if args.require_gpu:
            return False, [
                f"{capture_dir}: {SKIP_FILE} says "
                f"{SKIP_REASON_NO_GPU!r} but --require-gpu demanded real GPU "
                "evidence"], warnings, False
        if not args.allow_skip_no_gpu:
            return False, [
                f"{capture_dir}: {SKIP_FILE} says "
                f"{SKIP_REASON_NO_GPU!r}; pass --allow-skip-no-gpu to accept a "
                "host without an adapter (or --require-gpu to demand one)"], \
                warnings, False
        report(
            f"SKIP: {SKIP_REASON_NO_GPU} — {capture_dir} recorded no rendered "
            "scenes and --allow-skip-no-gpu accepts that; no pixels were judged")
        return True, [], [f"{capture_dir}: skipped ({SKIP_REASON_NO_GPU})"], True
    if args.require_gpu:
        report("visual parity ci: --require-gpu set and the corpus is present")
    ok, failures, corpus_warnings = check_corpus(capture_dir, args.profile)
    warnings.extend(corpus_warnings)
    if ok and args.baseline:
        base_ok, base_failures, base_warnings = pp.compare(
            Path(args.baseline), capture_dir, args.profile, False)
        warnings.extend(base_warnings)
        if not base_ok:
            failures.append(f"baseline {Path(args.baseline)}: parity failure")
            failures.extend(base_failures)
    return ok and not failures, failures, warnings, False


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--capture-dir", help="directory of captured scenes")
    parser.add_argument("--baseline", help="reference scene directory to diff")
    parser.add_argument("--profile", choices=("exact", "adapter"), default="exact",
                        help="pixel comparison policy (default: exact)")
    parser.add_argument("--allow-skip-no-gpu", action="store_true",
                        help=f"accept a {SKIP_FILE} marker from a host with no adapter")
    parser.add_argument("--require-gpu", action="store_true",
                        help="a skip marker is a failure: real GPU evidence is required")
    parser.add_argument("--json", action="store_true", help="machine-readable result")
    parser.add_argument("--self-test", action="store_true",
                        help="run the offline synthetic self-test")
    parser.add_argument("--quiet", action="store_true", help="suppress progress lines")
    args = parser.parse_args(argv)
    global QUIET
    # `--json` owns stdout: the machine-readable result must be the only thing
    # a caller has to parse, so progress lines are silenced (the skip and the
    # warnings still appear on stderr and inside the payload).
    QUIET = args.quiet or args.json
    if args.self_test:
        return self_test_main()
    if args.allow_skip_no_gpu and args.require_gpu:
        print("visual parity ci: --allow-skip-no-gpu and --require-gpu are "
              "mutually exclusive", file=sys.stderr)
        return 2
    if not args.capture_dir:
        print("visual parity ci: --capture-dir is required", file=sys.stderr)
        return 2
    ok, failures, warnings, skipped = evaluate(args)
    for warning in warnings:
        print(f"visual parity ci: WARN {warning}", file=sys.stderr)
    if args.json:
        print(json.dumps({
            "ok": ok,
            "skipped": skipped,
            "reason": SKIP_REASON_NO_GPU if skipped else None,
            "profile": args.profile,
            "capture_dir": str(args.capture_dir),
            "baseline": None if not args.baseline else str(args.baseline),
            "required_scenes": list(SCENE_NAMES),
            "failures": list(failures),
            "warnings": list(warnings),
        }, indent=2))
    else:
        if not ok:
            for failure in failures:
                print(f"visual parity ci: FAIL {failure}", file=sys.stderr)
        elif skipped:
            report("visual parity ci: PASS (skipped: no GPU adapter)")
        else:
            report(f"visual parity ci: PASS ({args.profile} profile, "
                   f"{len(warnings)} warnings)")
    return 0 if ok else 1


# ---------------------------------------------------------------------------
# Offline self-test
# ---------------------------------------------------------------------------
#
# The gate is only worth wiring into CI if a broken corpus cannot be mistaken
# for a good one, so the self-test builds synthetic corpora that carry every
# failure shape the gate exists to catch — and the two shapes it must accept.

SELF_W = 24
SELF_H = 16

# One extent for every scene keeps the synthetic corpus cheap; the frame health
# and corpus relations are what is under test here, not per-scene geometry.
SCENE_TINT = {
    NOON: (0.30, 0.45, 0.85),
    NIGHT: (0.05, 0.06, 0.12),
    END_SKY: (0.10, 0.06, 0.16),
    "04_crack_stage_5.png": (0.28, 0.22, 0.18),
    "05_entity_armor_glow.png": (0.22, 0.24, 0.26),
    HUD: (0.35, 0.30, 0.25),
}


def gradient_rgba(tint, seed=0):
    """A frame with many distinct colours, all opaque and none blown out."""
    red, green, blue = tint
    rgba = bytearray()
    for y in range(SELF_H):
        for x in range(SELF_W):
            rgba += bytes((
                min(255, int(255 * red) + (x * 3 + seed) % 40),
                min(255, int(255 * green) + (y * 4 + seed) % 40),
                min(255, int(255 * blue) + ((x + y) * 2 + seed) % 40),
                255,
            ))
    return bytes(rgba)


def neutral_rgba(seed=0):
    """A frame that satisfies the health checks without any scene relation."""
    return gradient_rgba((0.30, 0.35, 0.40), seed)


def meta_for(name, rgba, **overrides):
    meta = {
        "schema": pp.SCHEMA,
        "frame": name,
        "width": SELF_W,
        "height": SELF_H,
        "preset": "Vanilla",
        "render_scale_percent": 100,
        "sample_count": 1,
        "backend": "Vulkan",
        "adapter": "self-test-adapter",
        "driver": "self-test-driver",
        "driver_info": "0",
        "vendor_id": 0,
        "device_id": 0,
        "shader_f16": False,
        "subgroup_ops": False,
        "world_time_ticks": 6000,
        "gui_sprite_atlas_bound": True,
        "item_icon_atlas_bound": False,
        "ui_sprite_quads": 9,
        "ui_item_icon_quads": 0,
        "ui_textured_quads": 9,
        "ui_solid_quads": 14,
        "camera": {
            "position": [8.0, 16.0, 26.0],
            "yaw_deg": 0.0,
            "pitch_deg": -12.0,
            "fov_deg": 70.0,
            "roll_rad": 0.0,
            "near": 0.05,
            "far": 768.0,
        },
        "rgba_sha256": hashlib.sha256(rgba).hexdigest(),
    }
    meta.update(overrides)
    return meta


def write_scene(directory, name, rgba=None, meta=None, meta_text=None):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    rgba = gradient_rgba(SCENE_TINT.get(name, (0.3, 0.3, 0.3))) if rgba is None else rgba
    (directory / name).write_bytes(pp.encode_png_rgba(SELF_W, SELF_H, rgba))
    if meta_text is None:
        meta = meta_for(name, rgba) if meta is None else meta
        meta_text = json.dumps(meta)
    (directory / (Path(name).stem + pp.META_SUFFIX)).write_text(
        meta_text, encoding="utf-8")
    return directory


def write_corpus(directory, **overrides):
    """Every required scene; `overrides` maps a scene name to its RGBA."""
    directory = Path(directory)
    for name, _ in REQUIRED_SCENES:
        write_scene(directory, name, overrides.get(name))
    return directory


class SelfTest:
    def __init__(self, root):
        self.root = Path(root)
        self.cases = 0

    def directory(self, label):
        return self.root / label

    def corpus(self, label, **overrides):
        return write_corpus(self.directory(label), **overrides)

    def check(self, label, capture_dir, want_ok=True, needle=None,
              profile="exact", baseline=None, allow_skip=False, require_gpu=False):
        argv = ["--capture-dir", str(capture_dir), "--profile", profile, "--quiet"]
        if baseline is not None:
            argv += ["--baseline", str(baseline)]
        if allow_skip:
            argv.append("--allow-skip-no-gpu")
        if require_gpu:
            argv.append("--require-gpu")
        self.cases += 1
        code = main(argv)
        want_code = 0 if want_ok else 1
        if code != want_code:
            raise AssertionError(
                f"{label}: expected exit {want_code}, got {code}")
        if needle is not None and want_ok is False:
            ok, failures, _, _ = evaluate(_Args(capture_dir, baseline, profile,
                                                allow_skip, require_gpu))
            if ok or not any(needle in item for item in failures):
                raise AssertionError(
                    f"{label}: expected a failure mentioning {needle!r}; "
                    f"got {failures}")

    def check_code(self, label, argv, want_code):
        self.cases += 1
        code = main(argv + ["--quiet"])
        if code != want_code:
            raise AssertionError(f"{label}: expected exit {want_code}, got {code}")


class _Args:
    """The subset of the argparse namespace `evaluate` reads."""

    def __init__(self, capture_dir, baseline, profile, allow_skip, require_gpu):
        self.capture_dir = str(capture_dir)
        self.baseline = None if baseline is None else str(baseline)
        self.profile = profile
        self.allow_skip_no_gpu = allow_skip
        self.require_gpu = require_gpu


def _skip_corpus(directory, frames=0):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    (directory / SKIP_FILE).write_text(
        json.dumps({"status": SKIP_STATUS, "reason": SKIP_REASON_NO_GPU}),
        encoding="utf-8")
    for index in range(frames):
        write_scene(directory, f"00_extra_{index}.png", neutral_rgba(index))
    return directory


def self_test_main():
    import tempfile

    with tempfile.TemporaryDirectory(prefix="megu-visual-parity-ci-") as tmp:
        test = SelfTest(tmp)

        # --- must pass -----------------------------------------------------
        good = test.corpus("good")
        test.check("complete corpus", good)
        test.check("complete corpus under adapter", good, profile="adapter")
        test.check("identical baseline", good, baseline=good)

        # --- corpus shape --------------------------------------------------
        missing = test.corpus("missing")
        (missing / SCENE_NAMES[2]).unlink()
        (missing / (Path(SCENE_NAMES[2]).stem + pp.META_SUFFIX)).unlink()
        test.check("missing scene", missing, want_ok=False,
                   needle="required scene is missing")

        renamed = test.corpus("renamed")
        (renamed / HUD).rename(renamed / "06_hud_ui.png")
        (renamed / (Path(HUD).stem + pp.META_SUFFIX)).rename(
            renamed / (Path("06_hud_ui.png").stem + pp.META_SUFFIX))
        test.check("renamed scene", renamed, want_ok=False,
                   needle="unexpected frame")

        extra = test.corpus("extra")
        write_scene(extra, "07_extra.png", neutral_rgba())
        test.check("unexpected frame", extra, want_ok=False,
                   needle="unexpected frame")

        empty = test.directory("empty")
        empty.mkdir(parents=True, exist_ok=True)
        test.check("empty capture directory", empty, want_ok=False,
                   needle="required scene is missing")
        test.check("absent capture directory", test.directory("absent"),
                   want_ok=False, needle="not a capture directory")

        # --- frame failures -------------------------------------------------
        blank = test.corpus("blank")
        blank_rgba = bytes([0, 0, 0, 255]) * (SELF_W * SELF_H)
        write_scene(blank, NOON, blank_rgba)
        test.check("blank frame", blank, want_ok=False, needle="blank frame")

        whiteout = test.corpus("whiteout")
        white_rgba = bytes([255, 255, 255, 255]) * (SELF_W * SELF_H)
        write_scene(whiteout, NOON, white_rgba)
        test.check("white-out frame", whiteout, want_ok=False, needle="white-out")

        translucent = test.corpus("translucent")
        rgba = bytearray(neutral_rgba())
        rgba[3] = 250
        write_scene(translucent, NOON, bytes(rgba))
        test.check("non-opaque frame", translucent, want_ok=False,
                   needle="non-opaque")

        # --- metadata failures ----------------------------------------------
        corrupt = test.corpus("corrupt-meta")
        (corrupt / (Path(NOON).stem + pp.META_SUFFIX)).write_text(
            "{not json", encoding="utf-8")
        test.check("corrupt meta", corrupt, want_ok=False,
                   needle="unreadable metadata")

        stale = test.corpus("stale-meta")
        (stale / (Path(NIGHT).stem + pp.META_SUFFIX)).write_text(
            json.dumps(meta_for(NIGHT, neutral_rgba(7))), encoding="utf-8")
        test.check("stale digest", stale, want_ok=False, needle="stale metadata")

        no_meta = test.corpus("no-meta")
        (no_meta / (Path(END_SKY).stem + pp.META_SUFFIX)).unlink()
        test.check("missing sidecar", no_meta, want_ok=False,
                   needle="missing metadata sidecar")

        natural = test.corpus("megu-natural")
        write_scene(natural, NOON, meta=meta_for(NOON, gradient_rgba(SCENE_TINT[NOON]),
                                                 preset="MeguNatural"))
        test.check("non-vanilla preset", natural, want_ok=False,
                   needle="not a vanilla parity capture")

        scaled = test.corpus("scaled")
        write_scene(scaled, NIGHT, meta=meta_for(NIGHT, gradient_rgba(SCENE_TINT[NIGHT]),
                                                 render_scale_percent=75))
        test.check("non-native render scale", scaled, want_ok=False,
                   needle="render_scale_percent is 75")

        # --- scene relations -------------------------------------------------
        dark_noon = test.corpus("dark-noon", **{NOON: gradient_rgba((0.02, 0.02, 0.03))})
        test.check("noon too dark", dark_noon, want_ok=False,
                   needle="noon frame is too dark")

        bright_night = test.corpus("bright-night",
                                   **{NIGHT: gradient_rgba((0.40, 0.40, 0.42))})
        test.check("night too bright", bright_night, want_ok=False,
                   needle="midnight frame is too bright")

        same = test.corpus("same-frame",
                           **{NIGHT: gradient_rgba(SCENE_TINT[NOON])})
        test.check("day and night identical", same, want_ok=False,
                   needle="midnight is not darker than noon")

        bright_end = test.corpus("bright-end",
                                 **{END_SKY: gradient_rgba((0.55, 0.55, 0.55))})
        test.check("end sky blown out", bright_end, want_ok=False,
                   needle="end sky is not dark")

        grey_end = test.corpus("grey-end",
                               **{END_SKY: gradient_rgba((0.35, 0.33, 0.30))})
        test.check("end sky lost its tint", grey_end, want_ok=False,
                   needle="lost its purple tint")

        # --- UI provenance ---------------------------------------------------
        flat_hud = test.corpus("flat-hud")
        write_scene(flat_hud, HUD, meta=meta_for(
            HUD, gradient_rgba(SCENE_TINT[HUD]),
            gui_sprite_atlas_bound=False, ui_sprite_quads=0,
            ui_item_icon_quads=0, ui_textured_quads=0, ui_solid_quads=24))
        test.check("HUD with no bound atlas", flat_hud, want_ok=False,
                   needle="must report gui_sprite_atlas_bound")
        test.check("HUD with no textured quad", flat_hud, want_ok=False,
                   needle="drew no atlas-sampled quad")

        # --- skip marker contract -------------------------------------------
        skip_ok = _skip_corpus(test.directory("skip-allowed"))
        test.check("skip marker accepted", skip_ok, allow_skip=True)
        test.check("skip marker under --require-gpu", skip_ok, want_ok=False,
                   require_gpu=True, needle="--require-gpu demanded real GPU")
        test.check("skip marker with no flag", skip_ok, want_ok=False,
                   needle="--allow-skip-no-gpu")

        mixed = _skip_corpus(test.directory("skip-and-frames"), frames=2)
        test.check("skip marker plus frames", mixed, want_ok=False,
                   allow_skip=True, needle="never both")

        bad_skip = test.directory("skip-bad-reason")
        bad_skip.mkdir(parents=True, exist_ok=True)
        (bad_skip / SKIP_FILE).write_text(
            json.dumps({"status": SKIP_STATUS, "reason": "adapter_is_slow"}),
            encoding="utf-8")
        test.check("unknown skip reason", bad_skip, want_ok=False,
                   allow_skip=True, needle="is not 'no_gpu_adapter'")

        broken_skip = test.directory("skip-broken")
        broken_skip.mkdir(parents=True, exist_ok=True)
        (broken_skip / SKIP_FILE).write_text("[1, 2]", encoding="utf-8")
        test.check("skip marker of the wrong type", broken_skip, want_ok=False,
                   allow_skip=True, needle="not a JSON object")

        # --- baseline diff ---------------------------------------------------
        reference = test.corpus("baseline")
        crack = "04_crack_stage_5.png"
        pixels_off = bytearray(gradient_rgba(SCENE_TINT[crack]))
        pixels_off[0] = (pixels_off[0] + 1) % 255
        one_pixel = test.corpus("one-pixel")
        write_scene(one_pixel, crack, bytes(pixels_off))
        test.check("one-pixel regression under exact", one_pixel,
                   want_ok=False, baseline=reference, needle="parity failure")
        test.check("one-pixel regression under adapter", one_pixel,
                   baseline=reference, profile="adapter")

        # --- CLI contract ----------------------------------------------------
        test.check_code("mutually exclusive skip flags",
                        ["--capture-dir", str(good), "--allow-skip-no-gpu",
                         "--require-gpu"], 2)
        test.check_code("missing --capture-dir",
                        ["--allow-skip-no-gpu"], 2)

        print(f"visual parity ci gate: PASS ({test.cases} self-test cases)")
        return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except pp.FrameError as error:
        print(f"visual parity ci: FAIL {error}", file=sys.stderr)
        sys.exit(2)
