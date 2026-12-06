#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fail-closed tests for `tools/cf5_pixel_proof.py`.

The CF-5 proof runner is only worth wiring into a release gate if a wrong
receipt is impossible to mistake for a passing one, so every case below plants
a failure shape the runner exists to catch and requires it to name it:

* a frame with no sidecar, a sidecar whose digest does not describe its pixels,
  and an anchor frame that stopped being captured,
* a GUI/HUD frame whose chrome sampled no atlas,
* a repeat capture that drifted by one pixel,
* a software rasteriser (llvmpipe) capture reported as if it were GPU evidence,
* a pinned baseline that no longer matches the capture,
* a gallery frame that is dumped but not declared by the gallery source (a
  warning, not a pass-with-nothing-said),
* a capture run that exited non-zero and must not be verified as if it had
  produced evidence, and a capture into a directory holding stale frames.

Because a delegated lane never runs Cargo, `--capture` is exercised through
`cf5_pixel_proof.invoke_capture`: the fake records the exact argv and
environment the real run would get and plants the frames the gallery would have
dumped, so the wiring — wrapper, `MEGU_REQUIRE_GPU=1`, `MEGU_DUMP_GALLERY`, an
inherited `TMPDIR` — is proven without a GPU.

Run: python3 tests/cf5_pixel_proof_test.py
"""

import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import cf5_pixel_proof as cf5  # noqa: E402  (path set above)
import pixel_parity as parity  # noqa: E402  (path set above)

VIEW_W = 16
VIEW_H = 12
HARDWARE_ADAPTER = {
    "adapter": "AMD Radeon RX 7800 XT (RADV NAVI32)",
    "driver": "radv",
    "driver_info": "Mesa 24.2.7",
}
SOFTWARE_ADAPTER = {
    "adapter": "llvmpipe (LLVM 17.0.6, 256 bits)",
    "driver": "llvmpipe",
    "driver_info": "Mesa 24.2.7",
}
GUI_FRAME = "01_vanilla_gui.png"
HUD_FRAME = "01_vanilla_hud.png"
DAY_FRAME = "02_vanilla_day.png"


def gradient(seed=0):
    """A healthy frame: many distinct colours, opaque, no blown-out pixels."""
    rgba = bytearray()
    for y in range(VIEW_H):
        for x in range(VIEW_W):
            rgba += bytes(
                (
                    (x * 11 + seed) % 180 + 30,
                    (y * 13 + seed) % 180 + 30,
                    (x * 5 + y * 7 + seed) % 180 + 30,
                    255,
                )
            )
    return bytes(rgba)


def bumped(rgba, pixels, delta=4):
    """`rgba` with `delta` added to one channel of each `(x, y)` pixel."""
    out = bytearray(rgba)
    for x, y in pixels:
        at = (y * VIEW_W + x) * 4
        out[at] = min(255, out[at] + delta)
    return bytes(out)


def meta_for(name, rgba, **overrides):
    """A complete `megu-pixel-parity-frame/2` sidecar for `name`."""
    gui = Path(name).stem.endswith(tuple(parity.GUI_FRAME_SUFFIXES))
    meta = {
        "schema": parity.SCHEMA,
        "frame": name,
        "width": VIEW_W,
        "height": VIEW_H,
        "preset": "Vanilla",
        "render_scale_percent": 100,
        "sample_count": 1,
        "backend": "Vulkan",
        "vendor_id": 4098,
        "device_id": 29772,
        "shader_f16": False,
        "subgroup_ops": True,
        "world_time_ticks": 6000,
        "gui_sprite_atlas_bound": gui,
        "item_icon_atlas_bound": gui,
        "ui_sprite_quads": 6 if gui else 0,
        "ui_item_icon_quads": 2 if gui else 0,
        "ui_textured_quads": 8 if gui else 0,
        "ui_solid_quads": 14 if gui else 0,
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
    meta.update(HARDWARE_ADAPTER)
    meta.update(overrides)
    return meta


def write_frame(directory, name, rgba=None, meta=None, meta_text=None):
    """Write one capture — PNG plus (unless suppressed) its sidecar."""
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    rgba = gradient() if rgba is None else rgba
    (directory / name).write_bytes(parity.encode_png_rgba(VIEW_W, VIEW_H, rgba))
    if meta_text is None:
        meta = meta_for(name, rgba) if meta is None else meta
        meta_text = json.dumps(meta)
    (directory / (Path(name).stem + parity.META_SUFFIX)).write_text(meta_text, encoding="utf-8")


def write_run(directory, names=None, rgba=None, skip=(), **meta_overrides):
    """Write a full declared capture — one frame per gallery source dump."""
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    rgba = gradient() if rgba is None else rgba
    for name in cf5.declared_frames() if names is None else names:
        if name in skip:
            continue
        write_frame(directory, name, rgba, meta_for(name, rgba, **meta_overrides))
    return directory


class ProofFixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="megu-cf5-proof-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def pair(self, label, run1_rgba=None, run2_rgba=None, **overrides):
        """Two identical-by-default captures under `label`."""
        run1 = write_run(self.root / label / "run1", rgba=run1_rgba, **overrides)
        run2 = write_run(self.root / label / "run2", rgba=run1_rgba
                         if run2_rgba is None else run2_rgba, **overrides)
        return run1, run2

    def verdict(self, run1, run2, baseline=None, **kwargs):
        receipt = cf5.verify(run1, run2, baseline, **kwargs)
        return receipt, receipt["verdict"], [item["code"] for item in receipt["findings"]]

    def run_main(self, argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = cf5.main(argv)
        return code, out.getvalue(), err.getvalue()


class CompareMode(ProofFixture):
    def test_a_complete_pair_passes(self):
        run1, run2 = self.pair("clean")
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "PASS", receipt["findings"])
        self.assertEqual(receipt["repeat_parity_verdict"], "PASS")
        self.assertEqual(receipt["vanilla_parity_verdict"], "UNVERIFIED")
        self.assertFalse([code for code in codes if code != "optional_frame_absent"])
        self.assertEqual(receipt["schema"], cf5.SCHEMA)
        self.assertTrue(receipt["repeat_parity"]["ok"])
        self.assertTrue(receipt["gpu"]["hardware"])
        self.assertEqual(receipt["gpu"]["adapters"], [HARDWARE_ADAPTER["adapter"]])
        self.assertIn(GUI_FRAME, receipt["frames"])
        self.assertEqual(receipt["frames"][GUI_FRAME]["ui_textured_quads"], 8)
        self.assertEqual(receipt["frames"][GUI_FRAME]["gui_sprite_atlas_bound"], True)
        self.assertEqual(receipt["frames"][DAY_FRAME]["ui_textured_quads"], 0)
        self.assertIsNone(receipt["baseline_parity"])

    def test_an_optional_frame_being_absent_is_only_a_warning(self):
        """A jar-gated `05_*` frame cannot exist without the vanilla client JAR."""
        declared = [name for name in cf5.declared_frames() if name.startswith("05_")]
        run1 = write_run(self.root / "optional" / "run1", skip=set(declared))
        run2 = write_run(self.root / "optional" / "run2", skip=set(declared))
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "PASS", receipt["findings"])
        for name in declared:
            self.assertIn("optional_frame_absent", codes)
            self.assertTrue(
                any(name in item["detail"] for item in receipt["findings"]
                    if item["code"] == "optional_frame_absent"),
                receipt["findings"],
            )

    def test_a_null_space_frame_directory_fails(self):
        empty = self.root / "empty"
        empty.mkdir()
        receipt, verdict, codes = self.verdict(empty, empty)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("run_unreadable", codes)

    def test_a_missing_sidecar_fails(self):
        run1, run2 = self.pair("no-meta")
        (run1 / (Path(DAY_FRAME).stem + parity.META_SUFFIX)).unlink()
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("frame_invalid", codes)
        self.assertTrue(
            any("missing metadata sidecar" in item["detail"] for item in receipt["findings"]),
            receipt["findings"],
        )

    def test_a_stale_digest_fails(self):
        run1, run2 = self.pair("stale")
        path = run1 / (Path(DAY_FRAME).stem + parity.META_SUFFIX)
        meta = json.loads(path.read_text(encoding="utf-8"))
        meta["rgba_sha256"] = "0" * 64
        path.write_text(json.dumps(meta), encoding="utf-8")
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("frame_invalid", codes)
        self.assertTrue(any("stale metadata" in item["detail"] for item in receipt["findings"]))

    def test_a_missing_anchor_frame_fails(self):
        # Two anchors missing leaves fewer frames than CF-5 pins, so both the
        # named absence and the count floor fire.
        skip = {DAY_FRAME, "02_vanilla_night.png"}
        run1 = write_run(self.root / "anchor" / "run1", skip=skip)
        run2 = write_run(self.root / "anchor" / "run2", skip=skip)
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("missing_frame", codes)
        self.assertIn("frame_count", codes)
        self.assertTrue(
            any(DAY_FRAME in item["detail"] for item in receipt["findings"]
                if item["code"] == "missing_frame"),
            receipt["findings"],
        )

    def test_a_gui_frame_without_a_bound_atlas_fails(self):
        run1, run2 = self.pair("gui-unbound")
        for run in (run1, run2):
            write_frame(
                run, GUI_FRAME, gradient(),
                meta_for(GUI_FRAME, gradient(), gui_sprite_atlas_bound=False,
                         item_icon_atlas_bound=False, ui_sprite_quads=0,
                         ui_item_icon_quads=0, ui_textured_quads=0, ui_solid_quads=20),
            )
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("gui_frame_untextured", codes)
        self.assertTrue(
            any("gui_sprite_atlas_bound" in item["detail"] for item in receipt["findings"])
        )

    def test_a_gui_frame_without_textured_quads_fails(self):
        run1, run2 = self.pair("gui-flat")
        for run in (run1, run2):
            write_frame(
                run, HUD_FRAME, gradient(),
                meta_for(HUD_FRAME, gradient(), ui_sprite_quads=0,
                         ui_item_icon_quads=0, ui_textured_quads=0, ui_solid_quads=30),
            )
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("gui_frame_untextured", codes)

    def test_repeat_drift_fails(self):
        run1, run2 = self.pair("drift")
        write_frame(run2, DAY_FRAME, bumped(gradient(), [(1, 1)]))
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertEqual(receipt["repeat_parity_verdict"], "FAIL")
        self.assertEqual(receipt["vanilla_parity_verdict"], "UNVERIFIED")
        self.assertIn("repeat_parity", codes)
        self.assertFalse(receipt["repeat_parity"]["ok"])

    def test_a_frame_only_one_run_captured_fails(self):
        run1, run2 = self.pair("asymmetric")
        (run2 / DAY_FRAME).unlink()
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("repeat_missing_frame", codes)

    def test_a_software_adapter_fails_unless_explicitly_allowed(self):
        run1, run2 = self.pair("llvmpipe", **SOFTWARE_ADAPTER)
        receipt, verdict, codes = self.verdict(run1, run2)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("software_adapter", codes)
        self.assertFalse(receipt["gpu"]["hardware"])

        allowed, verdict, codes = self.verdict(run1, run2, allow_software=True)
        self.assertEqual(verdict, "PASS", allowed["findings"])
        self.assertIn("software_adapter", codes)
        self.assertEqual(allowed["gpu"]["software_markers"], ["llvmpipe"])
        self.assertFalse(allowed["gpu"]["hardware"])

    def test_frames_from_two_adapters_in_one_run_fail(self):
        run1, run2 = self.pair("mixed", **SOFTWARE_ADAPTER)
        write_frame(run1, DAY_FRAME, gradient(), meta_for(DAY_FRAME, gradient()))
        receipt, verdict, codes = self.verdict(run1, run2, allow_software=True)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("adapter_disagreement", codes)

    def test_a_pinned_baseline_is_compared(self):
        run1, run2 = self.pair("baseline")
        baseline = write_run(self.root / "baseline" / "reference")
        receipt, verdict, _ = self.verdict(run1, run2, baseline=baseline)
        self.assertEqual(verdict, "PASS", receipt["findings"])
        self.assertTrue(receipt["baseline_parity"]["ok"])
        self.assertEqual(receipt["baseline_parity"]["base"], str(baseline))

        drifted = write_run(self.root / "baseline" / "drifted")
        write_frame(drifted, DAY_FRAME, bumped(gradient(), [(2, 2)], delta=9))
        receipt, verdict, codes = self.verdict(run1, run2, baseline=drifted)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("baseline_parity", codes)
        self.assertFalse(receipt["baseline_parity"]["ok"])

    def test_the_adapter_profile_tolerates_a_shifted_baseline(self):
        """In-tolerance cross-adapter drift passes and stays in the receipt."""
        run1, run2 = self.pair("tolerant")
        baseline = write_run(
            self.root / "tolerant" / "reference",
            rgba=bumped(gradient(), [(x, 0) for x in range(4)], delta=1),
        )
        receipt, verdict, codes = self.verdict(
            run1, run2, baseline=baseline, profile="adapter"
        )
        self.assertEqual(verdict, "PASS", receipt["findings"])
        self.assertEqual(receipt["profile"], "adapter")
        self.assertFalse(receipt["baseline_parity"]["strict"])
        self.assertTrue(receipt["baseline_parity"]["warnings"])
        self.assertIn("baseline_warning", codes)
        self.assertTrue(receipt["repeat_parity"]["strict"])

    def test_main_writes_a_reproducible_receipt(self):
        run1, run2 = self.pair("receipt")
        first = self.root / "receipt" / "first.json"
        second = self.root / "receipt" / "second.json"
        argv = ["--compare", "--run1", str(run1), "--run2", str(run2)]
        code, _, _ = self.run_main(argv + ["--out", str(first)])
        self.assertEqual(code, 0)
        code, _, _ = self.run_main(argv + ["--out", str(second)])
        self.assertEqual(code, 0)
        self.assertEqual(first.read_bytes(), second.read_bytes())
        receipt = json.loads(first.read_text(encoding="utf-8"))
        self.assertEqual(receipt["verdict"], "PASS")
        self.assertNotIn("generated_at", receipt)

    def test_main_exits_one_on_a_failing_proof(self):
        run1, run2 = self.pair("failing")
        write_frame(run2, DAY_FRAME, bumped(gradient(), [(3, 3)]))
        code, out, err = self.run_main(
            ["--compare", "--run1", str(run1), "--run2", str(run2)]
        )
        self.assertEqual(code, 1)
        self.assertIn("FAIL", out)
        self.assertIn("ERROR repeat_parity", err)

    def test_main_rejects_ambiguous_or_incomplete_usage(self):
        runs = ["--run1", "a", "--run2", "b"]
        for argv in (runs, ["--compare", "--capture"] + runs, ["--capture"] + runs):
            with self.assertRaises(SystemExit) as raised:
                self.run_main(argv)
            self.assertEqual(raised.exception.code, 2)


class GalleryCorpus(unittest.TestCase):
    def test_the_anchors_are_declared_by_the_gallery_source(self):
        declared = cf5.declared_frames()
        self.assertGreaterEqual(len(declared), cf5.MIN_GALLERY_FRAMES)
        for name in cf5.ANCHOR_FRAMES:
            self.assertIn(name, declared, f"gallery source no longer dumps {name}")

    def test_declared_frames_follow_the_source(self):
        """The frame set is read from the source, not restated in the tool."""
        with tempfile.TemporaryDirectory(prefix="megu-cf5-corpus-") as tmp:
            source = Path(tmp) / "gallery.rs"
            source.write_text(
                'fn fixture() {\n'
                '    dump_gallery("aa_first.png", 1, 1, &[]);\n'
                '    dump_gallery(\n'
                '        "bb_second.png",\n'
                '        2,\n'
                '        2,\n'
                '        &[],\n'
                '    );\n'
                '}\n',
                encoding="utf-8",
            )
            self.assertEqual(cf5.declared_frames(source), ["aa_first.png", "bb_second.png"])


class CaptureMode(ProofFixture):
    def setUp(self):
        super().setUp()
        self.calls = []
        self.original = cf5.invoke_capture
        self.addCleanup(setattr, cf5, "invoke_capture", self.original)

    def fake_runner(self, code=0, plant=True, stderr="gallery output"):
        def invoke(argv, env):
            self.calls.append({"argv": list(argv), "env": dict(env)})
            if plant:
                write_run(Path(env["MEGU_DUMP_GALLERY"]))
            return code, "running 4 tests\ntest result: ok", stderr

        cf5.invoke_capture = invoke

    def test_capture_wires_the_gallery_runner(self):
        self.fake_runner()
        out_dir = self.root / "capture"
        receipt = cf5.capture(out_dir)
        self.assertEqual(receipt["verdict"], "PASS", receipt["findings"])
        self.assertEqual(receipt["mode"], "capture")
        self.assertEqual(len(self.calls), 2)
        expected_argv = list(cf5.CARGO_WRAPPER) + list(cf5.GALLERY_ARGS)
        for call, run in zip(self.calls, ("run1", "run2")):
            self.assertEqual(call["argv"], expected_argv)
            self.assertEqual(call["env"]["MEGU_REQUIRE_GPU"], "1")
            self.assertEqual(call["env"]["MEGU_DUMP_GALLERY"], str(out_dir / run))
            # The caller's temp root still owns temp files (no `/tmp` literal).
            self.assertEqual(call["env"].get("TMPDIR"), os.environ.get("TMPDIR"))
            for name in ("PATH", "HOME"):
                if name in os.environ:
                    self.assertEqual(call["env"][name], os.environ[name])
        self.assertIn("bash", expected_argv[0])
        self.assertIn("tools/cargo_memsafe.sh", expected_argv[1])
        self.assertIn("--manifest-path", expected_argv)
        self.assertIn("visual_parity_gallery_tests", expected_argv)
        self.assertEqual([item["exit"] for item in receipt["captures"]], [0, 0])
        self.assertIn("gallery output", receipt["captures"][0]["stderr_tail"])

    def test_a_failed_capture_is_never_verified_as_evidence(self):
        self.fake_runner(code=101, plant=False)
        receipt = cf5.capture(self.root / "failed")
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertEqual(receipt["repeat_parity_verdict"], "FAIL")
        self.assertEqual(receipt["vanilla_parity_verdict"], "UNVERIFIED")
        self.assertEqual([item["code"] for item in receipt["findings"]], ["capture_failed"])
        self.assertEqual(receipt["frames"], {})
        self.assertIsNone(receipt["repeat_parity"])
        self.assertEqual(len(self.calls), 1, "a failed run must stop the second capture")

    def test_a_capture_that_dumps_nothing_fails(self):
        self.fake_runner(plant=False)
        receipt = cf5.capture(self.root / "silent")
        self.assertEqual(receipt["verdict"], "FAIL")
        codes = [item["code"] for item in receipt["findings"]]
        self.assertIn("run_unreadable", codes)
        self.assertNotIn("capture_failed", codes)

    def test_a_stale_capture_directory_is_refused(self):
        self.fake_runner()
        out_dir = self.root / "stale"
        write_run(out_dir / "run1")
        receipt = cf5.capture(out_dir)
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertEqual([item["code"] for item in receipt["findings"]], ["stale_capture_dir"])
        self.assertEqual(self.calls, [], "stale evidence must stop the capture first")

    def test_capture_receipt_is_written_by_main(self):
        self.fake_runner()
        out_dir = self.root / "via-main"
        receipt_path = self.root / "via-main" / "receipt.json"
        code, _, _ = self.run_main(
            ["--capture", "--out-dir", str(out_dir), "--out", str(receipt_path)]
        )
        self.assertEqual(code, 0)
        receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(receipt["schema"], cf5.SCHEMA)
        self.assertEqual(receipt["verdict"], "PASS")
        self.assertEqual(receipt["out_dir"], str(out_dir))
        self.assertEqual(len(receipt["captures"]), 2)


if __name__ == "__main__":
    unittest.main()
