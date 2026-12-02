#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fail-closed self-test for `tools/pixel_parity.py`.

The pixel-parity gate is only worth wiring into `tests/verify.sh` if a broken
comparator is impossible to mistake for a passing one, so this proves the
comparator rejects every failure shape the gate exists to catch — and accepts
the two shapes it must accept:

* passes identical frames under `exact`,
* passes an in-tolerance (and reports it as a warning) frame under `adapter`,
* fails a one-pixel change under `exact`,
* fails a channel delta beyond the adapter tolerance,
* fails a missing `frame.meta.json`,
* fails stale metadata (a digest that does not describe these pixels),
* fails metadata that belongs to another frame or another extent,
* fails an empty baseline/current directory and an unmatched frame,
* fails blank, white-out and non-opaque frames,
* fails `shader_f16`, `MeguNatural` and mismatched camera/clock frames under
  `adapter`, because those are different renders, not adapter drift,
* fails a GUI/HUD frame whose UI sampled no atlas — an unbound sprite atlas or
  zero textured quads — and a sidecar whose textured count contradicts its own
  sprite/icon census, while still passing a world-only frame that legitimately
  drew no textured UI.

Usage:
    python3 tests/pixel_parity_gate.py --self-test
    python3 tests/pixel_parity_gate.py --baseline DIR --current DIR [--profile ...]
"""

import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import pixel_parity as pp  # noqa: E402  (path set above)

VIEW_W = 16
VIEW_H = 12
FRAME = "00_parity_frame.png"
WARM_ADAPTER = {"adapter": "self-test-adapter", "driver": "self-test-driver"}


def gradient_rgba(seed=0):
    """A frame with many distinct colours, all opaque and none blown out."""
    rgba = bytearray()
    for y in range(VIEW_H):
        for x in range(VIEW_W):
            rgba += bytes((
                (x * 11 + seed) % 180 + 30,
                (y * 13 + seed) % 180 + 30,
                (x * 5 + y * 7 + seed) % 180 + 30,
                255,
            ))
    return bytes(rgba)


def shifted(rgba, delta):
    """Add `delta` to every RGB channel (clamped), leaving alpha alone."""
    out = bytearray(rgba)
    for i in range(0, len(out), 4):
        for channel in range(3):
            out[i + channel] = max(0, min(255, out[i + channel] + delta))
    return bytes(out)


def bumped(rgba, pixels, delta=1):
    """Add `delta` to the RGB channels of `pixels` `(x, y)` positions only."""
    out = bytearray(rgba)
    for x, y in pixels:
        at = (y * VIEW_W + x) * 4
        for channel in range(3):
            out[at + channel] = max(0, min(255, out[at + channel] + delta))
    return bytes(out)


def meta_for(name, rgba, **overrides):
    meta = {
        "schema": pp.SCHEMA,
        "frame": name,
        "width": VIEW_W,
        "height": VIEW_H,
        "preset": "Vanilla",
        "render_scale_percent": 100,
        "sample_count": 1,
        "backend": "Vulkan",
        "driver_info": "0",
        "vendor_id": 0,
        "device_id": 0,
        "shader_f16": False,
        "subgroup_ops": False,
        "world_time_ticks": 6000,
        "gui_sprite_atlas_bound": True,
        "item_icon_atlas_bound": True,
        "ui_sprite_quads": 6,
        "ui_item_icon_quads": 2,
        "ui_textured_quads": 8,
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
    meta.update(WARM_ADAPTER)
    meta.update(overrides)
    return meta


def write_frame(directory, name=FRAME, rgba=None, meta=None, meta_text=None):
    """Write one capture into `directory` — PNG plus (unless suppressed) meta."""
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    rgba = gradient_rgba() if rgba is None else rgba
    (directory / name).write_bytes(pp.encode_png_rgba(VIEW_W, VIEW_H, rgba))
    if meta_text is None:
        meta = meta_for(name, rgba) if meta is None else meta
        meta_text = json.dumps(meta)
    (directory / (Path(name).stem + pp.META_SUFFIX)).write_text(meta_text, encoding="utf-8")
    return directory


class SelfTest:
    def __init__(self, root):
        self.root = Path(root)
        self.cases = 0

    def directory(self, label):
        return self.root / label

    def check(self, label, baseline, current, profile="exact", strict=False,
              want_ok=True, needle=None):
        passed, failures, warnings = pp.compare(baseline, current, profile, strict)
        self.cases += 1
        if passed != want_ok:
            raise AssertionError(
                f"{label}: expected ok={want_ok}, got ok={passed}; "
                f"failures={failures} warnings={warnings}"
            )
        if needle is not None and not any(needle in item for item in failures):
            raise AssertionError(
                f"{label}: expected a failure mentioning {needle!r}; got {failures}"
            )

    def check_cli(self, label, argv, want_code):
        self.cases += 1
        code = pp.main(argv)
        if code != want_code:
            raise AssertionError(f"{label}: expected exit {want_code}, got {code}")


def self_test_main():
    base_rgba = gradient_rgba()
    with tempfile.TemporaryDirectory(prefix="megu-pixel-parity-") as tmp:
        test = SelfTest(tmp)

        reference = write_frame(test.directory("reference"), rgba=base_rgba)
        identical = write_frame(test.directory("identical"), rgba=base_rgba)

        # --- must pass -----------------------------------------------------
        test.check("identical frames under exact", reference, identical)
        test.check("identical frames under adapter", reference, identical, profile="adapter")

        # Two pixels one LSB off: inside every adapter tolerance, reported as
        # a warning, and `--strict` refuses to hide it.
        tolerant = write_frame(
            test.directory("tolerant"),
            rgba=bumped(base_rgba, [(1, 1), (VIEW_W - 2, VIEW_H - 2)]),
        )
        test.check("in-tolerance drift under adapter", reference, tolerant, profile="adapter")
        test.check(
            "in-tolerance drift under adapter --strict",
            reference,
            tolerant,
            profile="adapter",
            strict=True,
            want_ok=False,
            needle="adapter drift",
        )

        # --- pixel failures ------------------------------------------------
        one_pixel = write_frame(
            test.directory("one-pixel"),
            rgba=bumped(base_rgba, [(VIEW_W // 2, VIEW_H // 2)], delta=1),
        )
        test.check(
            "one-pixel change under exact",
            reference,
            one_pixel,
            want_ok=False,
            needle="pixels differ",
        )

        # Each adapter tolerance is proven on its own, so widening one of them
        # cannot hide behind another rule still failing the same frame.
        beyond = write_frame(
            test.directory("beyond-max"), rgba=bumped(base_rgba, [(3, 3)], delta=3)
        )
        test.check(
            "single-pixel channel delta 3 under adapter",
            reference,
            beyond,
            profile="adapter",
            want_ok=False,
            needle="max channel delta",
        )

        many_two = write_frame(
            test.directory("beyond-p99"),
            rgba=bumped(base_rgba, [(x, 0) for x in range(4)], delta=2),
        )
        test.check(
            "p99 channel delta 2 under adapter",
            reference,
            many_two,
            profile="adapter",
            want_ok=False,
            needle="p99 channel delta",
        )

        systematic = write_frame(
            test.directory("beyond-mean"),
            rgba=bumped(base_rgba, [(x, 1) for x in range(20)], delta=1),
        )
        test.check(
            "systematic one-LSB bias under adapter",
            reference,
            systematic,
            profile="adapter",
            want_ok=False,
            needle="mean |delta|",
        )

        translucent = bytearray(base_rgba)
        translucent[3] = 254
        translucent = write_frame(test.directory("translucent"), rgba=bytes(translucent))
        test.check(
            "non-opaque frame",
            reference,
            translucent,
            want_ok=False,
            needle="non-opaque",
        )

        blank = write_frame(test.directory("blank"), rgba=bytes([0, 0, 0, 255]) * (VIEW_W * VIEW_H))
        test.check(
            "blank frame",
            reference,
            blank,
            want_ok=False,
            needle="blank frame",
        )

        whiteout = write_frame(
            test.directory("whiteout"), rgba=bytes([255, 255, 255, 255]) * (VIEW_W * VIEW_H)
        )
        test.check(
            "white-out frame",
            reference,
            whiteout,
            want_ok=False,
            needle="white-out",
        )

        # --- metadata failures --------------------------------------------
        no_meta = test.directory("no-meta")
        no_meta.mkdir(parents=True, exist_ok=True)
        (no_meta / FRAME).write_bytes(pp.encode_png_rgba(VIEW_W, VIEW_H, base_rgba))
        test.check(
            "missing frame.meta.json",
            reference,
            no_meta,
            want_ok=False,
            needle="missing metadata sidecar",
        )

        stale = write_frame(
            test.directory("stale-meta"),
            rgba=base_rgba,
            meta=meta_for(FRAME, shifted(base_rgba, 1)),
        )
        test.check(
            "stale metadata digest",
            reference,
            stale,
            want_ok=False,
            needle="stale metadata",
        )

        wrong_frame = write_frame(
            test.directory("wrong-frame"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, frame="other_frame.png"),
        )
        test.check(
            "metadata for another frame",
            reference,
            wrong_frame,
            want_ok=False,
            needle="metadata describes",
        )

        wrong_extent = write_frame(
            test.directory("wrong-extent"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, width=VIEW_W * 2),
        )
        test.check(
            "metadata for another extent",
            reference,
            wrong_extent,
            want_ok=False,
            needle="does not match its metadata",
        )

        stale_schema = write_frame(
            test.directory("stale-schema"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, schema="megu-pixel-parity-frame/1"),
        )
        test.check(
            "stale metadata schema",
            reference,
            stale_schema,
            want_ok=False,
            needle="stale metadata schema",
        )

        # --- UI provenance failures ---------------------------------------
        #
        # The false green this gate exists for: a frame named like GUI evidence
        # whose chrome was flat rectangles, because no sprite atlas was bound
        # and no quad sampled one. Its pixels look plausible, so only the
        # sidecar can refuse it.
        gui_reference = write_frame(
            test.directory("gui-reference"), name="01_vanilla_gui.png", rgba=base_rgba
        )
        unbound_gui = write_frame(
            test.directory("gui-unbound"),
            name="01_vanilla_gui.png",
            rgba=base_rgba,
            meta=meta_for(
                "01_vanilla_gui.png",
                base_rgba,
                gui_sprite_atlas_bound=False,
                item_icon_atlas_bound=False,
                ui_sprite_quads=0,
                ui_item_icon_quads=0,
                ui_textured_quads=0,
                ui_solid_quads=20,
            ),
        )
        test.check(
            "GUI frame with no bound sprite atlas",
            gui_reference,
            unbound_gui,
            want_ok=False,
            needle="must report gui_sprite_atlas_bound",
        )
        test.check(
            "GUI frame that drew only untextured quads",
            gui_reference,
            unbound_gui,
            want_ok=False,
            needle="flat rectangles are not GUI evidence",
        )
        hud_reference = write_frame(
            test.directory("hud-reference"), name="01_vanilla_hud.png", rgba=base_rgba
        )
        untextured_hud = write_frame(
            test.directory("hud-untextured"),
            name="01_vanilla_hud.png",
            rgba=base_rgba,
            meta=meta_for(
                "01_vanilla_hud.png",
                base_rgba,
                ui_sprite_quads=0,
                ui_item_icon_quads=0,
                ui_textured_quads=0,
                ui_solid_quads=37,
            ),
        )
        test.check(
            "HUD frame with a bound atlas but zero textured quads",
            hud_reference,
            untextured_hud,
            want_ok=False,
            needle="flat rectangles are not GUI evidence",
        )
        test.check(
            "textured GUI frame passes",
            gui_reference,
            write_frame(test.directory("gui-ok"), name="01_vanilla_gui.png", rgba=base_rgba),
        )

        # A world-only capture legitimately draws no UI: it must keep passing,
        # or the rule would force every frame to claim GUI evidence.
        world_reference = write_frame(
            test.directory("world-reference"), name="02_vanilla_day.png", rgba=base_rgba
        )
        test.check(
            "world frame with no UI quads passes",
            world_reference,
            write_frame(
                test.directory("world-only"),
                name="02_vanilla_day.png",
                rgba=base_rgba,
                meta=meta_for(
                    "02_vanilla_day.png",
                    base_rgba,
                    gui_sprite_atlas_bound=False,
                    item_icon_atlas_bound=False,
                    ui_sprite_quads=0,
                    ui_item_icon_quads=0,
                    ui_textured_quads=0,
                    ui_solid_quads=0,
                ),
            ),
        )

        # A sidecar that contradicts its own census is refused whatever the
        # frame's name: the numbers are the claim, so they have to agree.
        census_lie = write_frame(
            test.directory("census-lie"),
            rgba=base_rgba,
            meta=meta_for(
                FRAME,
                base_rgba,
                ui_sprite_quads=0,
                ui_item_icon_quads=0,
                ui_textured_quads=3,
            ),
        )
        test.check(
            "sidecar whose textured count contradicts its census",
            reference,
            census_lie,
            want_ok=False,
            needle="own census",
        )

        # Quads that sampled an atlas must say which atlas was bound.
        unbound_sprite = write_frame(
            test.directory("sprite-unbound"),
            rgba=base_rgba,
            meta=meta_for(
                FRAME,
                base_rgba,
                gui_sprite_atlas_bound=False,
                ui_sprite_quads=6,
                ui_item_icon_quads=0,
                ui_textured_quads=6,
            ),
        )
        test.check(
            "sprite quads drawn with no bound sprite atlas",
            reference,
            unbound_sprite,
            want_ok=False,
            needle="with no bound sprite atlas",
        )
        unbound_icon = write_frame(
            test.directory("icon-unbound"),
            rgba=base_rgba,
            meta=meta_for(
                FRAME,
                base_rgba,
                item_icon_atlas_bound=False,
                ui_sprite_quads=0,
                ui_item_icon_quads=2,
                ui_textured_quads=2,
            ),
        )
        test.check(
            "item-icon quads drawn with no bound icon atlas",
            reference,
            unbound_icon,
            want_ok=False,
            needle="with no bound icon atlas",
        )

        # Types: a count that is a boolean, or a binding flag that is a count,
        # is a sidecar no reader can trust.
        boolean_count = write_frame(
            test.directory("boolean-count"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, ui_textured_quads=True),
        )
        test.check(
            "boolean where a quad count belongs",
            reference,
            boolean_count,
            want_ok=False,
            needle="must be a non-negative integer quad count",
        )
        count_flag = write_frame(
            test.directory("count-flag"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, gui_sprite_atlas_bound=1),
        )
        test.check(
            "count where a binding flag belongs",
            reference,
            count_flag,
            want_ok=False,
            needle="must be a boolean",
        )

        # --- corpus failures ----------------------------------------------
        empty = test.directory("empty")
        empty.mkdir(parents=True, exist_ok=True)
        test.check(
            "empty current directory",
            reference,
            empty,
            want_ok=False,
            needle="contains no *.png",
        )
        test.check(
            "empty baseline directory",
            empty,
            reference,
            want_ok=False,
            needle="contains no *.png",
        )

        extra = write_frame(test.directory("extra"), rgba=base_rgba)
        (extra / "01_extra.meta.json").write_text(
            json.dumps(meta_for("01_extra.png", base_rgba)), encoding="utf-8"
        )
        test.check(
            "orphan metadata sidecar",
            reference,
            extra,
            want_ok=False,
            needle="stale metadata sidecar",
        )

        unmatched = write_frame(test.directory("unmatched"), name="01_extra.png", rgba=base_rgba)
        test.check(
            "unmatched frame",
            reference,
            unmatched,
            want_ok=False,
            needle="no baseline counterpart",
        )

        # --- adapter-profile contract failures -----------------------------
        f16 = write_frame(
            test.directory("f16"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, shader_f16=True),
        )
        test.check(
            "shader_f16 frame under adapter",
            reference,
            f16,
            profile="adapter",
            want_ok=False,
            needle="shader_f16 is enabled",
        )

        natural = write_frame(
            test.directory("megu-natural"),
            rgba=base_rgba,
            meta=meta_for(FRAME, base_rgba, preset="MeguNatural"),
        )
        test.check(
            "MeguNatural frame under adapter",
            reference,
            natural,
            profile="adapter",
            want_ok=False,
            needle="is not pixel-parity comparable",
        )

        other_camera = write_frame(
            test.directory("other-camera"),
            rgba=base_rgba,
            meta=meta_for(
                FRAME,
                base_rgba,
                camera={
                    "position": [9.0, 16.0, 26.0],
                    "yaw_deg": 0.0,
                    "pitch_deg": -12.0,
                    "fov_deg": 70.0,
                    "roll_rad": 0.0,
                    "near": 0.05,
                    "far": 768.0,
                },
            ),
        )
        test.check(
            "different camera under adapter",
            reference,
            other_camera,
            profile="adapter",
            want_ok=False,
            needle="do not share camera",
        )

        # --- CLI exit contract --------------------------------------------
        test.check_cli(
            "CLI passes identical frames",
            ["--baseline", str(reference), "--current", str(identical)],
            0,
        )
        test.check_cli(
            "CLI fails a one-pixel change",
            ["--baseline", str(reference), "--current", str(one_pixel)],
            1,
        )

        print(f"pixel parity gate: PASS ({test.cases} self-test cases)")
        return 0


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if "--self-test" in argv:
        return self_test_main()
    return pp.main(argv)


class UiProvenanceGate(unittest.TestCase):
    """`python3 -m unittest tests.pixel_parity_gate` entry point.

    The script self-test is the full matrix; this class exists so the unittest
    run of this file is not a silent zero-test pass, and it pins the GUI
    false-green rule on its own: a frame the corpus declares GUI evidence must
    prove it sampled bound atlases, whatever its pixels look like.
    """

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="megu-pixel-parity-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def gui_pair(self, label, overrides):
        """A `01_vanilla_gui.png` baseline and a variant carrying `overrides`."""
        baseline = write_frame(self.root / f"{label}-baseline",
                               name="01_vanilla_gui.png")
        current = write_frame(
            self.root / f"{label}-current",
            name="01_vanilla_gui.png",
            meta=meta_for("01_vanilla_gui.png", gradient_rgba(), **overrides),
        )
        return baseline, current

    def test_a_textured_gui_frame_passes(self):
        passed, failures, _ = pp.compare(*self.gui_pair("ok", {}), "exact")
        self.assertTrue(passed, failures)

    def test_an_unbound_sprite_atlas_rejects_a_gui_frame(self):
        baseline, current = self.gui_pair(
            "unbound",
            {
                "gui_sprite_atlas_bound": False,
                "item_icon_atlas_bound": False,
                "ui_sprite_quads": 0,
                "ui_item_icon_quads": 0,
                "ui_textured_quads": 0,
                "ui_solid_quads": 20,
            },
        )
        passed, failures, _ = pp.compare(baseline, current, "exact")
        self.assertFalse(passed)
        self.assertTrue(
            any("must report gui_sprite_atlas_bound" in failure for failure in failures),
            failures,
        )
        self.assertTrue(
            any("flat rectangles are not GUI evidence" in failure for failure in failures),
            failures,
        )

    def test_a_world_frame_without_ui_quads_still_passes(self):
        baseline = write_frame(self.root / "world-baseline", name="02_vanilla_day.png")
        current = write_frame(
            self.root / "world-current",
            name="02_vanilla_day.png",
            meta=meta_for(
                "02_vanilla_day.png",
                gradient_rgba(),
                gui_sprite_atlas_bound=False,
                item_icon_atlas_bound=False,
                ui_sprite_quads=0,
                ui_item_icon_quads=0,
                ui_textured_quads=0,
                ui_solid_quads=0,
            ),
        )
        passed, failures, _ = pp.compare(baseline, current, "exact")
        self.assertTrue(passed, failures)

    def test_the_script_self_test_passes(self):
        self.assertEqual(self_test_main(), 0)


if __name__ == "__main__":
    sys.exit(main())
