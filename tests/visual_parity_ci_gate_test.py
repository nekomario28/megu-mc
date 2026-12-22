#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for `tools/visual_parity_ci_gate.py`.

The gate is the CI exit condition for roadmap item #1, so it has to be wrong in
a way that *fails*, never in a way that passes. This module drives it as CI
does — through the CLI, in a subprocess, with a real capture directory on disk —
and pins each behaviour the gate exists for:

* the offline `--self-test` matrix passes,
* a complete six-scene corpus passes, and the `--json` result says so,
* a missing scene, a renamed scene, a blank frame, and a corpus whose day and
  night frames are the same picture all fail,
* a baseline diff catches a one-pixel regression under `exact` and accepts the
  same one-LSB drift under `adapter`,
* a `skip.json` marker exits 0 with an observable `SKIP:` line only under
  `--allow-skip-no-gpu`, and fails under `--require-gpu` and when neither flag
  is given.

The corpora are built with `tools/pixel_parity.py`'s own encoder and schema
constants, so a fixture cannot drift from the format the Rust capture path
writes.
"""
import json
from pathlib import Path
import hashlib
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
GATE = ROOT / "tools" / "visual_parity_ci_gate.py"
sys.path.insert(0, str(ROOT / "tools"))

import pixel_parity as pp  # noqa: E402  (path set above)
import visual_parity_ci_gate as gate  # noqa: E402

W = 24
H = 16
NOON = "01_sky_clouds_noon.png"
NIGHT = "02_sky_clouds_night.png"
CRACK = "04_crack_stage_5.png"

# Mean luma the gate's corpus relations expect: bright noon, dark night, dark
# purple-black End sky, neutral everything else.
TINTS = {
    NOON: (0.30, 0.45, 0.85),
    NIGHT: (0.05, 0.06, 0.12),
    "03_end_sky.png": (0.10, 0.06, 0.16),
    CRACK: (0.28, 0.22, 0.18),
    "05_entity_armor_glow.png": (0.22, 0.24, 0.26),
    "06_cjk_hud_ui.png": (0.35, 0.30, 0.25),
}


def gradient_rgba(tint, seed=0):
    """A frame with many distinct colours, all opaque and none blown out."""
    red, green, blue = tint
    rgba = bytearray()
    for y in range(H):
        for x in range(W):
            rgba += bytes((
                min(255, int(255 * red) + (x * 3 + seed) % 40),
                min(255, int(255 * green) + (y * 4 + seed) % 40),
                min(255, int(255 * blue) + ((x + y) * 2 + seed) % 40),
                255,
            ))
    return bytes(rgba)


def scene_rgba(name, seed=0):
    # A frame for a scene the gate does not require (an "unexpected frame"
    # fixture) gets the neutral tint: it only has to be a healthy render.
    return gradient_rgba(TINTS.get(name, (0.30, 0.35, 0.40)), seed)


def meta_for(name, rgba, **overrides):
    meta = {
        "schema": pp.SCHEMA,
        "frame": name,
        "width": W,
        "height": H,
        "preset": "Vanilla",
        "render_scale_percent": 100,
        "sample_count": 1,
        "backend": "Vulkan",
        "adapter": "unittest-adapter",
        "driver": "unittest-driver",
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


def write_scene(directory, name, rgba=None, meta=None):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    rgba = scene_rgba(name) if rgba is None else rgba
    (directory / name).write_bytes(pp.encode_png_rgba(W, H, rgba))
    (directory / (Path(name).stem + pp.META_SUFFIX)).write_text(
        json.dumps(meta if meta is not None else meta_for(name, rgba)),
        encoding="utf-8")
    return directory


def write_corpus(directory, **overrides):
    directory = Path(directory)
    for name, _ in gate.REQUIRED_SCENES:
        write_scene(directory, name, overrides.get(name))
    return directory


def write_skip(directory, record=None):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    record = {"status": gate.SKIP_STATUS, "reason": gate.SKIP_REASON_NO_GPU} \
        if record is None else record
    (directory / gate.SKIP_FILE).write_text(json.dumps(record), encoding="utf-8")
    return directory


def run_gate(*args):
    """Run the real CLI the way CI does: a subprocess, not an import."""
    return subprocess.run(
        [sys.executable, str(GATE), *args],
        capture_output=True, text=True, timeout=300)


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="megu-visual-parity-gate-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def corpus(self, label, **overrides):
        return write_corpus(self.root / label, **overrides)


class SelfTest(Base):
    def test_the_offline_self_test_matrix_passes(self):
        result = run_gate("--self-test")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PASS", result.stdout)

    def test_the_gate_module_exposes_the_rust_scene_contract(self):
        # The Rust suite writes these exact filenames; the gate's copy is the
        # contract both sides are checked against.
        self.assertEqual(
            gate.SCENE_NAMES,
            ("01_sky_clouds_noon.png", "02_sky_clouds_night.png",
             "03_end_sky.png", "04_crack_stage_5.png",
             "05_entity_armor_glow.png", "06_cjk_hud_ui.png"))
        rust = (ROOT / "client-gpu" / "tests" / "all_tests"
                / "visual_parity_ci_tests.rs").read_text(encoding="utf-8")
        for name in gate.SCENE_NAMES:
            self.assertIn(
                f'"{name}"', rust,
                f"visual_parity_ci_tests.rs no longer emits {name}")


class Pass(Base):
    def test_a_complete_corpus_passes(self):
        result = run_gate("--capture-dir", str(self.corpus("good")))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PASS", result.stdout)

    def test_the_json_result_names_every_required_scene(self):
        result = run_gate("--capture-dir", str(self.corpus("good")), "--json")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        payload = json.loads(result.stdout)
        self.assertTrue(payload["ok"])
        self.assertFalse(payload["skipped"])
        self.assertEqual(payload["profile"], "exact")
        self.assertEqual(tuple(payload["required_scenes"]), gate.SCENE_NAMES)
        self.assertEqual(payload["failures"], [])

    def test_an_identical_baseline_passes(self):
        reference = self.corpus("good")
        result = run_gate("--capture-dir", str(reference),
                          "--baseline", str(reference))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


class Failures(Base):
    def test_a_missing_scene_fails(self):
        directory = self.corpus("missing")
        (directory / "03_end_sky.png").unlink()
        (directory / "03_end_sky.meta.json").unlink()
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("required scene is missing", result.stderr)
        self.assertIn("03_end_sky.png", result.stderr)

    def test_a_renamed_scene_fails(self):
        directory = self.corpus("renamed")
        (directory / "06_cjk_hud_ui.png").rename(directory / "06_hud_ui.png")
        (directory / "06_cjk_hud_ui.meta.json").rename(directory / "06_hud_ui.meta.json")
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("unexpected frame", result.stderr)

    def test_a_blank_frame_fails(self):
        directory = self.corpus("blank")
        write_scene(directory, NOON, bytes([0, 0, 0, 255]) * (W * H))
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("blank frame", result.stderr)

    def test_a_white_out_frame_fails(self):
        directory = self.corpus("whiteout")
        write_scene(directory, NIGHT, bytes([255, 255, 255, 255]) * (W * H))
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("white-out", result.stderr)

    def test_an_identical_day_and_night_frame_fails(self):
        directory = self.corpus("same", **{NIGHT: scene_rgba(NOON)})
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("identical", result.stderr)

    def test_a_hud_frame_without_atlas_evidence_fails(self):
        directory = self.corpus("flat-hud")
        rgba = scene_rgba("06_cjk_hud_ui.png")
        write_scene(directory, "06_cjk_hud_ui.png", rgba, meta=meta_for(
            "06_cjk_hud_ui.png", rgba,
            gui_sprite_atlas_bound=False, ui_sprite_quads=0,
            ui_item_icon_quads=0, ui_textured_quads=0, ui_solid_quads=24))
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("gui_sprite_atlas_bound", result.stderr)
        self.assertIn("atlas-sampled quad", result.stderr)

    def test_corrupt_metadata_fails_closed(self):
        directory = self.corpus("corrupt")
        (directory / "01_sky_clouds_noon.meta.json").write_text(
            "{not json", encoding="utf-8")
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("unreadable metadata", result.stderr)
        self.assertNotIn("PASS", result.stdout)

    def test_a_non_vanilla_preset_fails(self):
        directory = self.corpus("natural")
        rgba = scene_rgba(NOON)
        write_scene(directory, NOON, rgba,
                    meta=meta_for(NOON, rgba, preset="MeguNatural"))
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("not a vanilla parity capture", result.stderr)


class BaselineDiff(Base):
    def one_pixel_off(self):
        reference = self.corpus("baseline")
        pixels = bytearray(scene_rgba(CRACK))
        pixels[0] = (pixels[0] + 1) % 255
        current = self.corpus("one-pixel")
        write_scene(current, CRACK, bytes(pixels))
        return reference, current

    def test_a_one_pixel_regression_fails_under_exact(self):
        reference, current = self.one_pixel_off()
        result = run_gate("--capture-dir", str(current),
                          "--baseline", str(reference))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("parity failure", result.stderr)
        self.assertIn("pixels differ", result.stderr)

    def test_the_same_drift_passes_under_adapter(self):
        reference, current = self.one_pixel_off()
        result = run_gate("--capture-dir", str(current),
                          "--baseline", str(reference), "--profile", "adapter")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PASS", result.stdout)


class SkipContract(Base):
    def test_an_allowed_skip_exits_zero_with_an_observable_line(self):
        directory = write_skip(self.root / "skip-allowed")
        result = run_gate("--capture-dir", str(directory), "--allow-skip-no-gpu")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("SKIP:", result.stdout)
        self.assertIn(gate.SKIP_REASON_NO_GPU, result.stdout)

    def test_the_skip_is_reported_in_the_json_result(self):
        directory = write_skip(self.root / "skip-json")
        result = run_gate("--capture-dir", str(directory),
                          "--allow-skip-no-gpu", "--json")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        payload = json.loads(result.stdout)
        self.assertTrue(payload["ok"])
        self.assertTrue(payload["skipped"])
        self.assertEqual(payload["reason"], gate.SKIP_REASON_NO_GPU)

    def test_require_gpu_turns_the_skip_into_a_failure(self):
        directory = write_skip(self.root / "skip-required")
        result = run_gate("--capture-dir", str(directory), "--require-gpu")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("--require-gpu", result.stderr)
        self.assertNotIn("PASS", result.stdout)

    def test_an_unrequested_skip_fails(self):
        directory = write_skip(self.root / "skip-unrequested")
        result = run_gate("--capture-dir", str(directory))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("--allow-skip-no-gpu", result.stderr)

    def test_a_skip_marker_beside_frames_fails(self):
        directory = write_skip(self.root / "skip-and-frames")
        write_scene(directory, "00_extra.png")
        result = run_gate("--capture-dir", str(directory), "--allow-skip-no-gpu")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("never both", result.stderr)

    def test_an_unknown_skip_reason_fails(self):
        directory = write_skip(self.root / "skip-unknown",
                               {"status": "skipped", "reason": "adapter_slow"})
        result = run_gate("--capture-dir", str(directory), "--allow-skip-no-gpu")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("is not 'no_gpu_adapter'", result.stderr)

    def test_the_two_skip_flags_are_mutually_exclusive(self):
        directory = write_skip(self.root / "skip-both")
        result = run_gate("--capture-dir", str(directory),
                          "--allow-skip-no-gpu", "--require-gpu")
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn("mutually exclusive", result.stderr)

    def test_a_missing_capture_dir_is_a_usage_error(self):
        result = run_gate("--allow-skip-no-gpu")
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn("--capture-dir is required", result.stderr)


if __name__ == "__main__":
    unittest.main()
