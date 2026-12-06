#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Offline unit tests for `tools/cf5_vanilla_capture.py` and the
`--vanilla-corpus` leg of `tools/cf5_pixel_proof.py`.

No live Minecraft launch happens here: every case drives the pure functions
directly —

* the 1.21.1 version-manifest rules/classifier/natives filtering (Linux
  x86_64 vs Windows/macOS exclusion) on a synthetic manifest plus, when the
  host carries it, the real `~/.minecraft/versions/1.21.1/1.21.1.json`,
* deterministic `options.txt` generation and hash stability,
* the pure-Python XWD / raw-BGRA -> RGBA -> PNG path and the blank /
  white-out / non-opaque frame rejection,
* the `latest.log` GL renderer parser and software-renderer detection,
* the `megu-vanilla-client-frame/1` sidecar round trip and its fail-closed
  rejection of missing or stale provenance, including the `mode: "gallery"`
  requirement that the full scene block be present and pinned,
* the Source RCON client's framing, login and command round trip against a
  loopback mock server, plus its fail-closed auth, oversize and error paths,
* the generated demo section: the closed-form heightmap, the water/tree/glass
  loops, determinism and the block-id validation against the extracted
  registry artifact,
* the Megu -> vanilla camera transform (`feet_y = eye_y - 1.62`,
  `vanilla_yaw = megu_yaw + 180`, `vanilla_pitch = -megu_pitch`) and the
  scene pose/clock readback verification,
* the pinned gallery `options.txt`/`server.properties` and the scene spec
  digests,
* `cf5_pixel_proof --vanilla-corpus` metrics: identical frames give PSNR
  inf / MAE 0, a one-pixel shift gives the exact MAE, and missing provenance
  fails the proof closed.

Run: python3 tests/cf5_vanilla_capture_test.py
"""

import contextlib
import hashlib
import io
import json
import math
from pathlib import Path
import socket
import struct
import sys
import tempfile
import threading
import unittest
import unittest.mock
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import cf5_pixel_proof as cf5  # noqa: E402  (path set above)
import cf5_vanilla_capture as vc  # noqa: E402  (path set above)
import pixel_parity as parity  # noqa: E402  (path set above)

VIEW_W = 16
VIEW_H = 12
HARDWARE_ADAPTER = {
    "adapter": "AMD Radeon RX 7800 XT (RADV NAVI32)",
    "driver": "radv",
    "driver_info": "Mesa 24.2.7",
}
GUI_FRAME = "01_vanilla_gui.png"
DAY_FRAME = "02_vanilla_day.png"

REAL_VERSION_JSON = Path.home() / ".minecraft/versions/1.21.1/1.21.1.json"
REAL_CLIENT_JAR = Path.home() / ".cache/megu-client-media-audit/client.jar"
REAL_JAVA = Path("/usr/lib/jvm/java-21-openjdk/bin/java")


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


def shifted(rgba, pixels, delta=4):
    """`rgba` with `delta` added to the red channel of each `(x, y)` pixel."""
    out = bytearray(rgba)
    for x, y in pixels:
        at = (y * VIEW_W + x) * 4
        out[at] = min(255, out[at] + delta)
    return bytes(out)


def meta_for(name, rgba, **overrides):
    """A complete `megu-pixel-parity-frame/2` sidecar for a Megu gallery frame."""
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


def write_megu_frame(directory, name, rgba):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    (directory / name).write_bytes(parity.encode_png_rgba(VIEW_W, VIEW_H, rgba))
    (directory / (Path(name).stem + parity.META_SUFFIX)).write_text(
        json.dumps(meta_for(name, rgba)), encoding="utf-8"
    )


def write_megu_run(directory, rgba=None):
    """A full declared Megu capture — one frame per gallery source dump."""
    rgba = gradient() if rgba is None else rgba
    for name in cf5.declared_frames():
        write_megu_frame(directory, name, rgba)
    return Path(directory)


class PinnedJarFixture(unittest.TestCase):
    """A dummy client jar plus the pin patched to its real digest.

    `load_vanilla_frame` requires the sidecar's `client_jar_sha1` to equal
    the module pin, so tests patch the pin to the dummy jar's actual SHA-1:
    the write/load consistency is what is under test, not Mojang's build.
    """

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="megu-cf5-vanilla-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.jar = self.root / "client.jar"
        self.jar.write_bytes(b"cf5-test-client-jar")
        self.jar_sha1 = hashlib.sha1(self.jar.read_bytes()).hexdigest()
        original = vc.CLIENT_JAR_SHA1
        vc.CLIENT_JAR_SHA1 = self.jar_sha1
        self.addCleanup(setattr, vc, "CLIENT_JAR_SHA1", original)

    def write_vanilla(self, directory, name, rgba):
        return vc.write_vanilla_frame(
            directory, name, VIEW_W, VIEW_H, rgba, mode="title",
            client_jar=self.jar, options_text=vc.generate_options_text(),
            gl_info={"gl_renderer": "CF5 Test GPU", "gl_vendor": "CF5",
                     "gl_version": "4.6"},
            software_renderer=False,
        )


class SyntheticManifest:
    """Builds a small but rule-complete 1.21.1-style version manifest."""

    @staticmethod
    def manifest():
        def lib(name, rules=None, natives=None, classifiers=None):
            group, artifact, version = name.split(":")
            jar = f"{artifact}-{version}.jar"
            entry = {"name": name, "downloads": {"artifact": {
                "path": f"{group.replace('.', '/')}/{artifact}/{version}/{jar}"}}}
            if rules is not None:
                entry["rules"] = rules
            if natives is not None:
                entry["natives"] = natives
                entry["downloads"]["classifiers"] = classifiers or {}
            return entry

        return {
            "id": vc.VANILLA_VERSION,
            "mainClass": vc.MAIN_CLASS,
            "downloads": {"client": {"sha1": vc.CLIENT_JAR_SHA1}},
            "assetIndex": {"id": vc.ASSET_INDEX_ID, "sha1": "0" * 40},
            "libraries": [
                lib("fake:always:1.0"),
                lib("fake:osx-only:1.0",
                    rules=[{"action": "allow", "os": {"name": "osx"}}]),
                lib("fake:windows-only:1.0",
                    rules=[{"action": "allow", "os": {"name": "windows"}}]),
                lib("fake:not-linux:1.0",
                    rules=[{"action": "allow"},
                           {"action": "disallow", "os": {"name": "linux"}}]),
                lib("fake:linux-32bit-only:1.0",
                    rules=[{"action": "allow",
                            "os": {"name": "linux", "arch": "x86"}}]),
                lib("org.lwjgl:lwjgl:3.3.3",
                    natives={"linux": "natives-linux", "windows": "natives-windows",
                             "osx": "natives-osx"},
                    classifiers={
                        "natives-linux": {"path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar"},
                        "natives-windows": {"path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-windows.jar"},
                        "natives-osx": {"path": "org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-osx.jar"},
                    }),
            ],
        }


class ManifestRulesTest(unittest.TestCase):
    def test_linux_x86_64_selection_excludes_windows_and_macos(self):
        manifest = SyntheticManifest.manifest()
        entries = vc.linux_library_entries(manifest)
        paths = [rel for _name, rel in entries]
        self.assertIn("fake/always/1.0/always-1.0.jar", paths)
        self.assertIn("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar", paths)
        self.assertIn("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar", paths)
        for excluded in ("osx", "windows", "not-linux", "32bit"):
            self.assertFalse(
                any(excluded in p for p in paths),
                f"a non-Linux-x86_64 entry leaked into the classpath: {paths}",
            )
        # Exactly one natives classifier per natives-carrying library.
        native_entries = [p for p in paths if "natives" in p]
        self.assertEqual(native_entries,
                         ["org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar"])

    def test_library_allowed_rules(self):
        self.assertTrue(vc.library_allowed({"name": "a"}))
        self.assertFalse(vc.library_allowed(
            {"name": "b", "rules": [{"action": "allow", "os": {"name": "osx"}}]}))
        self.assertFalse(vc.library_allowed(
            {"name": "c", "rules": [{"action": "allow"},
                                   {"action": "disallow", "os": {"name": "linux"}}]}))
        self.assertFalse(vc.library_allowed(
            {"name": "d", "rules": [{"action": "allow",
                                    "os": {"name": "linux", "arch": "x86"}}]},
            arch="x86_64"))

    def test_load_version_json_rejects_a_disagreeing_pin(self):
        with tempfile.TemporaryDirectory(prefix="megu-cf5-manifest-") as tmp:
            path = Path(tmp) / "1.21.1.json"
            manifest = SyntheticManifest.manifest()
            path.write_text(json.dumps(manifest), encoding="utf-8")
            self.assertEqual(vc.load_version_json(path)["id"], vc.VANILLA_VERSION)
            manifest["downloads"]["client"]["sha1"] = "0" * 40
            path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(vc.CaptureError):
                vc.load_version_json(path)

    def test_check_libraries_counts_native_so_entries(self):
        with tempfile.TemporaryDirectory(prefix="megu-cf5-libs-") as tmp:
            libs = Path(tmp)
            manifest = SyntheticManifest.manifest()
            for _name, rel in vc.linux_library_entries(manifest):
                target = libs / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                if rel.endswith("-natives-linux.jar"):
                    with zipfile.ZipFile(target, "w") as archive:
                        archive.writestr("liblwjgl.so", b"\x7fELF-fake")
                        archive.writestr("libopenal.so", b"\x7fELF-fake")
                        archive.writestr("LICENSE.txt", b"not a native")
                else:
                    target.write_bytes(b"fake jar")
            report = vc.check_libraries(manifest, libs)
            self.assertTrue(report["ok"], report)
            self.assertEqual(report["required"], report["present"])
            self.assertEqual(report["natives_linux_jars"], 1)
            self.assertEqual(report["native_so_entries"], 2)
            # A missing artifact fails closed.
            (libs / "fake/always/1.0/always-1.0.jar").unlink()
            report = vc.check_libraries(manifest, libs)
            self.assertFalse(report["ok"])
            self.assertTrue(report["missing"])

    def test_extract_natives_writes_only_so_files(self):
        with tempfile.TemporaryDirectory(prefix="megu-cf5-natives-") as tmp:
            libs = Path(tmp)
            manifest = SyntheticManifest.manifest()
            for _name, rel in vc.linux_library_entries(manifest):
                target = libs / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                if rel.endswith("-natives-linux.jar"):
                    with zipfile.ZipFile(target, "w") as archive:
                        archive.writestr("liblwjgl.so", b"\x7fELF-fake")
                        archive.writestr("README.txt", b"skip me")
                else:
                    target.write_bytes(b"fake jar")
            dest = Path(tmp) / "out"
            count = vc.extract_natives(manifest, libs, dest)
            self.assertEqual(count, 1)
            self.assertEqual([p.name for p in dest.iterdir()], ["liblwjgl.so"])

    @unittest.skipUnless(REAL_VERSION_JSON.is_file(),
                         "host has no ~/.minecraft/versions/1.21.1/1.21.1.json")
    def test_real_1211_manifest_pins_the_client_jar(self):
        manifest = vc.load_version_json(REAL_VERSION_JSON)
        self.assertEqual(manifest["downloads"]["client"]["sha1"], vc.CLIENT_JAR_SHA1)
        entries = vc.linux_library_entries(manifest)
        self.assertGreater(len(entries), 40)
        native_linux = [rel for _n, rel in entries if rel.endswith("-natives-linux.jar")]
        self.assertTrue(any("lwjgl" in rel for rel in native_linux))
        self.assertFalse(any("windows" in rel or "macos" in rel or "osx" in rel
                             for _n, rel in entries))


class OptionsTest(unittest.TestCase):
    REQUIRED_KEYS = (
        "overrideWidth:", "overrideHeight:", "guiScale:", "fov:70",
        "fovEffectScale:0.0", "gamma:", "renderDistance:", "graphicsMode:1",
        "ao:true", 'clouds:"true"', "bobView:false", "autoJump:false",
        "entityShadows:false", "panoramaScrollSpeed:0.0",
        "enableVsync:false", "pauseOnLostFocus:false",
        "narrator:0", "onboardAccessibility:false", "tutorialStep:none",
        "skipMultiplayerWarning:true", "joinedFirstServer:true", "lang:en_us",
    )

    def test_generation_is_deterministic_and_hash_stable(self):
        first = vc.generate_options_text()
        second = vc.generate_options_text()
        self.assertEqual(first, second)
        self.assertEqual(vc.options_sha256(first), vc.options_sha256(second))
        self.assertEqual(
            vc.options_sha256(first),
            hashlib.sha256(first.encode("utf-8")).hexdigest(),
        )

    def test_pinned_gallery_parameters_are_present(self):
        text = vc.generate_options_text()
        for key in self.REQUIRED_KEYS:
            self.assertIn(key, text)
        self.assertIn("overrideWidth:320", text)
        self.assertIn("overrideHeight:180", text)
        self.assertIn("guiScale:1", text)

    def test_fov_effect_scale_is_pinned_off(self):
        """`fovEffectScale:0.0` collapses every vanilla FOV modifier (§6.2).

        Without it a spectator frame renders at 77 deg while Megu renders the
        fixed 70 deg camera, and every pixel of the frame misses.
        """
        self.assertIn("fovEffectScale:0.0", vc.generate_options_text())
        self.assertEqual(vc.DEFAULT_FOV_EFFECT_SCALE, 0.0)
        defaulted = vc.generate_options_text()
        scaled = vc.generate_options_text(fov_effect_scale=1.0)
        self.assertNotEqual(defaulted, scaled)
        self.assertNotEqual(vc.options_sha256(defaulted), vc.options_sha256(scaled))

    def test_parameters_change_the_hash(self):
        base = vc.options_sha256(vc.generate_options_text())
        other = vc.options_sha256(vc.generate_options_text(width=160, height=90))
        self.assertNotEqual(base, other)

    def test_main_print_options_exits_zero(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = vc.main(["--print-options"])
        self.assertEqual(code, 0)
        self.assertIn("fov:70", out.getvalue())


def build_xwd(width, height, rgba_pixels, endian="<", byte_order=0, bpp=32):
    """Synthesize an XWD v7 ZPixmap dump from RGBA pixels."""
    header_size = 100 + 8  # 25 CARD32 fields + 8-byte window name
    bytes_per_line = width * (bpp // 8)
    fields = [
        header_size, 7, 2, 24, width, height, 0, byte_order, 8, 0, 8, bpp,
        bytes_per_line, 4, 0xFF0000, 0xFF00, 0xFF, 8, 0, 0,
        width, height, 0, 0, 0,
    ]
    header = struct.pack(endian + "25I", *fields) + b"cf5test\x00"
    order = "little" if byte_order == 0 else "big"
    pixels = bytearray()
    for i in range(width * height):
        r, g, b, _a = rgba_pixels[i * 4:i * 4 + 4]
        value = (r << 16) | (g << 8) | b
        pixels += value.to_bytes(4, order)[: bpp // 8]
    return bytes(header + pixels)


class PixelPlumbingTest(unittest.TestCase):
    def test_bgra_to_rgba_swaps_channels_and_forces_opaque(self):
        raw = bytes((10, 20, 30, 0, 50, 60, 70, 0))  # 2 BGRA pixels
        rgba = vc.bgra_to_rgba(raw, 2, 1)
        self.assertEqual(rgba, bytes((30, 20, 10, 255, 70, 60, 50, 255)))
        with self.assertRaises(vc.CaptureError):
            vc.bgra_to_rgba(b"\x00" * 4, 2, 1)

    def test_xwd_little_endian_round_trip(self):
        rgba = gradient()[: 2 * 2 * 4]
        data = build_xwd(2, 2, rgba, endian="<", byte_order=0)
        w, h, out = vc.xwd_to_rgba(data)
        self.assertEqual((w, h), (2, 2))
        self.assertEqual(out, rgba)

    def test_xwd_big_endian_round_trip(self):
        rgba = gradient()[: 2 * 2 * 4]
        data = build_xwd(2, 2, rgba, endian=">", byte_order=1)
        w, h, out = vc.xwd_to_rgba(data)
        self.assertEqual((w, h, out), (2, 2, rgba))

    def test_xwd_rejects_garbage_and_truncation(self):
        with self.assertRaises(vc.CaptureError):
            vc.xwd_to_rgba(b"not an xwd file at all, definitely not")
        rgba = gradient()[: 2 * 2 * 4]
        data = build_xwd(2, 2, rgba)
        with self.assertRaises(vc.CaptureError):
            vc.xwd_to_rgba(data[:-6])  # truncated pixel data

    def test_png_round_trip_through_the_stdlib_encoder(self):
        rgba = gradient()
        png = parity.encode_png_rgba(VIEW_W, VIEW_H, rgba)
        w, h, out = parity.decode_png_rgba(png)
        self.assertEqual((w, h, out), (VIEW_W, VIEW_H, rgba))

    def test_health_rejects_blank_whiteout_and_non_opaque(self):
        self.assertEqual(vc.frame_health_failures("f", VIEW_W, VIEW_H, gradient()), [])
        blank = bytes(VIEW_W * VIEW_H * 4)
        self.assertTrue(any("blank" in f for f in
                            vc.frame_health_failures("f", VIEW_W, VIEW_H, blank)))
        white = b"\xff\xff\xff\xff" * (VIEW_W * VIEW_H)
        failures = vc.frame_health_failures("f", VIEW_W, VIEW_H, white)
        self.assertTrue(any("white-out" in f or "flat" in f for f in failures))
        transparent = bytearray(gradient())
        transparent[3] = 0
        self.assertTrue(any("non-opaque" in f for f in
                            vc.frame_health_failures("f", VIEW_W, VIEW_H, bytes(transparent))))


class GlLogTest(unittest.TestCase):
    def test_parses_renderer_line_and_detects_llvmpipe(self):
        log = (
            "[main/INFO]: Backend library: LWJGL version 3.3.3\n"
            "[Render thread/INFO]: OpenAL initialized\n"
            "[Render thread/INFO]: OpenGL renderer: llvmpipe (LLVM 17.0.6, 256 bits)\n"
        )
        info = vc.parse_gl_info(log)
        self.assertIsNotNone(info)
        self.assertIn("llvmpipe", info["gl_renderer"])
        self.assertEqual(vc.software_renderer_marker(info["gl_renderer"]), "llvmpipe")
        hardware = vc.parse_gl_info("OpenGL renderer: AMD Radeon RX 7800 XT")
        self.assertIsNone(vc.software_renderer_marker(hardware["gl_renderer"]))

    def test_parses_crash_style_gl_info_line(self):
        info = vc.parse_gl_info(
            "GL info: Mesa, llvmpipe (LLVM 17.0.6, 256 bits), OpenGL 4.5 Mesa 24.2.7"
        )
        self.assertIn("llvmpipe", info["gl_renderer"])
        self.assertEqual(info["gl_vendor"], "Mesa")

    def test_missing_renderer_line_is_none(self):
        self.assertIsNone(vc.parse_gl_info("[main/INFO]: nothing useful here\n"))

    def test_wait_for_log_markers(self):
        with tempfile.TemporaryDirectory(prefix="megu-cf5-log-") as tmp:
            log = Path(tmp) / "latest.log"
            log.write_text("OpenAL initialized\nCreated: 1024x512x4 gui atlas\n",
                           encoding="utf-8")
            self.assertTrue(vc.wait_for_log_markers(
                log, ("OpenAL initialized", vc.ATLAS_CREATED_RE), timeout=5))
            with self.assertRaises(vc.CaptureError):
                vc.wait_for_log_markers(log, ("never appears",), timeout=0.2, poll=0.05)


class VanillaFrameSidecarTest(PinnedJarFixture):
    def test_write_then_load_round_trip(self):
        rgba = gradient()
        meta = self.write_vanilla(self.root / "corpus", DAY_FRAME, rgba)
        self.assertEqual(meta["schema"], vc.FRAME_SCHEMA)
        self.assertEqual(meta["client_jar_sha1"], self.jar_sha1)
        frame = vc.load_vanilla_frame(self.root / "corpus", DAY_FRAME)
        self.assertEqual(frame.rgba, rgba)
        self.assertEqual(frame.meta["scene"], DAY_FRAME)

    def test_missing_sidecar_fails_closed(self):
        rgba = gradient()
        self.write_vanilla(self.root / "corpus", DAY_FRAME, rgba)
        (self.root / "corpus" / (Path(DAY_FRAME).stem + parity.META_SUFFIX)).unlink()
        with self.assertRaises(parity.FrameError):
            vc.vanilla_frame_names(self.root / "corpus")
        with self.assertRaises(parity.FrameError):
            vc.load_vanilla_frame(self.root / "corpus", DAY_FRAME)

    def test_wrong_schema_and_stale_digest_fail_closed(self):
        rgba = gradient()
        self.write_vanilla(self.root / "corpus", DAY_FRAME, rgba)
        sidecar = self.root / "corpus" / (Path(DAY_FRAME).stem + parity.META_SUFFIX)
        meta = json.loads(sidecar.read_text(encoding="utf-8"))
        meta["schema"] = "megu-vanilla-client-frame/0"
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaises(parity.FrameError) as raised:
            vc.load_vanilla_frame(self.root / "corpus", DAY_FRAME)
        self.assertIn("stale metadata schema", str(raised.exception))

        meta["schema"] = vc.FRAME_SCHEMA
        meta["rgba_sha256"] = "0" * 64
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaises(parity.FrameError) as raised:
            vc.load_vanilla_frame(self.root / "corpus", DAY_FRAME)
        self.assertIn("stale metadata", str(raised.exception))

    def test_unpinned_client_jar_sha1_fails_closed(self):
        rgba = gradient()
        self.write_vanilla(self.root / "corpus", DAY_FRAME, rgba)
        sidecar = self.root / "corpus" / (Path(DAY_FRAME).stem + parity.META_SUFFIX)
        meta = json.loads(sidecar.read_text(encoding="utf-8"))
        meta["client_jar_sha1"] = "0" * 40
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaises(parity.FrameError) as raised:
            vc.load_vanilla_frame(self.root / "corpus", DAY_FRAME)
        self.assertIn("pinned 1.21.1 client", str(raised.exception))


class VanillaCorpusComparisonTest(PinnedJarFixture):
    CORPUS_FRAMES = (GUI_FRAME, DAY_FRAME)

    def setUp(self):
        super().setUp()
        self.megu_rgba = gradient()
        self.run1 = write_megu_run(self.root / "run1", self.megu_rgba)
        self.run2 = write_megu_run(self.root / "run2", self.megu_rgba)

    def write_corpus(self, rgba_by_frame=None):
        corpus = self.root / "vanilla-corpus"
        for name in self.CORPUS_FRAMES:
            rgba = self.megu_rgba if rgba_by_frame is None else rgba_by_frame[name]
            self.write_vanilla(corpus, name, rgba)
        return corpus

    def verify(self, corpus, **kwargs):
        receipt = cf5.verify(self.run1, self.run2, vanilla_corpus=corpus, **kwargs)
        return receipt, receipt["verdict"], [f["code"] for f in receipt["findings"]]

    def test_identical_frames_give_psnr_inf_and_mae_zero(self):
        corpus = self.write_corpus()
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "PASS", receipt["findings"])
        self.assertEqual(receipt["repeat_parity_verdict"], "PASS")
        self.assertEqual(receipt["vanilla_parity_verdict"], "PASS")
        block = receipt["vanilla_corpus_comparison"]
        self.assertTrue(block["ok"])
        self.assertEqual(block["verdict"], "PASS")
        self.assertEqual(
            block["thresholds"],
            {
                "tolerance": cf5.DEFAULT_VANILLA_TOLERANCE,
                "min_psnr": cf5.DEFAULT_VANILLA_MIN_PSNR,
                "min_within_tolerance_percent": cf5.DEFAULT_VANILLA_MIN_WITHIN_TOLERANCE_PERCENT,
            },
        )
        self.assertEqual(set(block["frames"]), set(self.CORPUS_FRAMES))
        for name in self.CORPUS_FRAMES:
            metrics = block["frames"][name]
            self.assertTrue(metrics["passed"], metrics)
            self.assertEqual(metrics["failures"], [])
            self.assertTrue(math.isinf(metrics["psnr"]), metrics)
            for channel in "rgba":
                self.assertEqual(metrics["mae"][channel], 0.0)
            self.assertEqual(metrics["max_channel_delta"], 0)
            self.assertEqual(metrics["within_tolerance_percent"], 100.0)
            self.assertEqual(metrics["mean_luminance_delta"], 0.0)

    def test_a_shift_gives_the_exact_mae(self):
        shifted_rgba = shifted(self.megu_rgba, [(1, 1)], delta=4)
        corpus = self.write_corpus({DAY_FRAME: shifted_rgba, GUI_FRAME: self.megu_rgba})
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "PASS", receipt["findings"])
        metrics = receipt["vanilla_corpus_comparison"]["frames"][DAY_FRAME]
        pixels = VIEW_W * VIEW_H
        self.assertAlmostEqual(metrics["mae"]["r"], 4 / pixels)
        self.assertAlmostEqual(metrics["rmse"]["r"], math.sqrt(16 / pixels))
        for channel in "gba":
            self.assertEqual(metrics["mae"][channel], 0.0)
        self.assertEqual(metrics["max_channel_delta"], 4)
        self.assertAlmostEqual(metrics["within_tolerance_percent"],
                               100.0 * (pixels - 1) / pixels)
        self.assertAlmostEqual(metrics["mean_luminance_delta"], 0.2126 * 4 / pixels)
        self.assertTrue(math.isfinite(metrics["psnr"]))

    def test_missing_provenance_fails_closed(self):
        corpus = self.write_corpus()
        (corpus / (Path(DAY_FRAME).stem + parity.META_SUFFIX)).unlink()
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("vanilla_corpus_unreadable", codes)

    def test_stale_provenance_fails_closed(self):
        corpus = self.write_corpus()
        sidecar = corpus / (Path(DAY_FRAME).stem + parity.META_SUFFIX)
        meta = json.loads(sidecar.read_text(encoding="utf-8"))
        meta["schema"] = "something-else/9"
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("vanilla_corpus_frame_invalid", codes)

    def test_corpus_frame_without_megu_counterpart_fails(self):
        corpus = self.write_corpus()
        # A corpus frame the Megu gallery never captured is missing evidence.
        self.write_vanilla(corpus, "99_vanilla_extra.png", self.megu_rgba)
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("vanilla_corpus_missing_frame", codes)

    def test_megu_only_frames_are_a_warning_not_a_failure(self):
        corpus = self.write_corpus()
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "PASS", receipt["findings"])
        self.assertIn("vanilla_corpus_frame_absent", codes)
        self.assertTrue(any("03_megu_natural_cave_skylight.png" in f["detail"]
                            for f in receipt["findings"]
                            if f["code"] == "vanilla_corpus_frame_absent"))
        gaps = receipt["vanilla_corpus_comparison"]["coverage_gap"]
        gap_frames = {entry["frame"] for entry in gaps}
        self.assertIn("03_megu_natural_cave_skylight.png", gap_frames)
        for entry in gaps:
            self.assertEqual(entry["status"], "coverage_gap")
            self.assertNotIn(entry["frame"], self.CORPUS_FRAMES)

    def test_divergent_vanilla_frame_fails_vanilla_parity_without_false_green(self):
        # Deterministic Megu-vs-Megu repeat parity passes, while the vanilla
        # corpus frame has severe pixel divergence (PSNR ~9 dB, 0% within tol 2).
        divergent = gradient(seed=90)
        corpus = self.write_corpus({DAY_FRAME: divergent, GUI_FRAME: self.megu_rgba})
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(receipt["repeat_parity_verdict"], "PASS")
        self.assertEqual(receipt["vanilla_parity_verdict"], "FAIL")
        self.assertEqual(verdict, "FAIL")
        self.assertIn("vanilla_parity_threshold", codes)
        block = receipt["vanilla_corpus_comparison"]
        self.assertFalse(block["ok"])
        self.assertEqual(block["verdict"], "FAIL")
        self.assertFalse(block["frames"][DAY_FRAME]["passed"])
        self.assertTrue(block["frames"][DAY_FRAME]["failures"])
        self.assertLess(block["frames"][DAY_FRAME]["psnr"], cf5.DEFAULT_VANILLA_MIN_PSNR)
        self.assertTrue(block["frames"][GUI_FRAME]["passed"])

        # CLI must also exit non-zero and report separated verdicts.
        receipt_path = self.root / "divergent-receipt.json"
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = cf5.main([
                "--compare", "--run1", str(self.run1), "--run2", str(self.run2),
                "--vanilla-corpus", str(corpus), "--out", str(receipt_path),
            ])
        self.assertEqual(code, 1)
        self.assertIn("repeat_parity=PASS", out.getvalue())
        self.assertIn("vanilla_parity=FAIL", out.getvalue())
        self.assertIn("ERROR vanilla_parity_threshold", err.getvalue())

    def test_custom_vanilla_thresholds_fail_when_strict_and_pass_when_relaxed(self):
        shifted_rgba = shifted(self.megu_rgba, [(x, 0) for x in range(16)], delta=10)
        corpus = self.write_corpus({DAY_FRAME: shifted_rgba, GUI_FRAME: self.megu_rgba})
        receipt, verdict, codes = self.verify(
            corpus, vanilla_min_psnr=40.0, vanilla_min_within_tolerance_percent=99.0
        )
        self.assertEqual(verdict, "FAIL")
        self.assertEqual(receipt["repeat_parity_verdict"], "PASS")
        self.assertEqual(receipt["vanilla_parity_verdict"], "FAIL")
        self.assertFalse(receipt["vanilla_corpus_comparison"]["ok"])
        self.assertIn("vanilla_parity_threshold", codes)

        relaxed, verdict, codes = self.verify(
            corpus, vanilla_min_psnr=10.0, vanilla_min_within_tolerance_percent=50.0
        )
        self.assertEqual(verdict, "PASS", relaxed["findings"])
        self.assertEqual(relaxed["vanilla_parity_verdict"], "PASS")
        self.assertTrue(relaxed["vanilla_corpus_comparison"]["ok"])
        self.assertNotIn("vanilla_parity_threshold", codes)

    def test_blank_vanilla_frame_fails_closed(self):
        corpus = self.write_corpus({DAY_FRAME: bytes(VIEW_W * VIEW_H * 4),
                                    GUI_FRAME: self.megu_rgba})
        receipt, verdict, codes = self.verify(corpus)
        self.assertEqual(verdict, "FAIL")
        self.assertIn("vanilla_corpus_blank_frame", codes)

    def test_main_wires_vanilla_corpus_into_the_receipt(self):
        corpus = self.write_corpus()
        receipt_path = self.root / "receipt.json"
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = cf5.main([
                "--compare", "--run1", str(self.run1), "--run2", str(self.run2),
                "--vanilla-corpus", str(corpus), "--out", str(receipt_path),
            ])
        self.assertEqual(code, 0, err.getvalue())
        receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
        self.assertEqual(receipt["schema"], cf5.SCHEMA)
        self.assertEqual(receipt["verdict"], "PASS")
        self.assertIn("vanilla_corpus_comparison", receipt)
        self.assertEqual(len(receipt["vanilla_corpus_comparison"]["frames"]), 2)
        self.assertIn("vanilla corpus", out.getvalue())


class InspectInstallTest(unittest.TestCase):
    """Inspect tests run against the *real* 1.21.1 pin (no patching)."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="megu-cf5-inspect-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.jar = self.root / "client.jar"
        self.jar.write_bytes(b"cf5-test-client-jar")
        self.jar_sha1 = hashlib.sha1(self.jar.read_bytes()).hexdigest()

    def make_fake_jvm(self, major):
        jvm = self.root / f"java-{major}-fake"
        (jvm / "bin").mkdir(parents=True)
        java = jvm / "bin" / "java"
        java.write_bytes(b"#!/bin/sh\n")
        java.chmod(0o755)
        (jvm / "release").write_text(f'JAVA_VERSION="{major}.0.1"\n', encoding="utf-8")
        return java

    def test_find_java_validates_major_21_without_launching(self):
        java21 = self.make_fake_jvm(21)
        report = vc.find_java(str(java21))
        self.assertTrue(report["ok"])
        self.assertEqual(report["major"], 21)
        java27 = self.make_fake_jvm(27)
        self.assertFalse(vc.find_java(str(java27))["ok"])
        self.assertFalse(vc.find_java(str(self.root / "no-such-java"))["ok"])

    def test_select_client_jar_requires_the_pinned_sha1(self):
        report = vc.select_client_jar(str(self.jar), expected_sha1=self.jar_sha1)
        self.assertTrue(report["ok"])
        self.assertEqual(report["sha1"], self.jar_sha1)
        wrong = vc.select_client_jar(str(self.jar), expected_sha1="0" * 40)
        self.assertFalse(wrong["ok"])
        self.assertIn("pinned", wrong["detail"])

    def test_inspect_install_fails_closed_and_exits_2(self):
        # Everything present except the client jar pin: ready must be False.
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = vc.main([
                "--inspect-install",
                "--java", str(self.make_fake_jvm(21)),
                "--client-jar", str(self.jar),  # sha1 is not the 1.21.1 pin
                "--version-json", str(REAL_VERSION_JSON),
            ])
        self.assertEqual(code, 2)
        self.assertIn("NOT ready", err.getvalue())

    def test_inspect_install_reports_json(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = vc.main(["--inspect-install", "--client-jar",
                            str(self.root / "missing.jar")])
        self.assertEqual(code, 2)
        report = json.loads(out.getvalue())
        self.assertEqual(report["schema"], vc.INSPECT_SCHEMA)
        self.assertFalse(report["ready"])
        self.assertFalse(report["checks"]["client_jar"]["ok"])

    @unittest.skipUnless(
        REAL_CLIENT_JAR.is_file() and REAL_VERSION_JSON.is_file() and REAL_JAVA.is_file(),
        "host lacks the real 1.21.1 install under ~/.minecraft / ~/.cache",
    )
    def test_real_host_install_is_ready(self):
        report = vc.inspect_install()
        self.assertTrue(report["ready"], json.dumps(report["checks"], indent=2))
        jar = report["checks"]["client_jar"]
        self.assertEqual(jar["sha1"], vc.CLIENT_JAR_SHA1)
        self.assertEqual(len(jar["sha256"]), 64)
        self.assertTrue(report["checks"]["libraries"]["ok"])
        self.assertGreater(report["checks"]["libraries"]["native_so_entries"], 0)
        self.assertTrue(report["checks"]["assets_index"]["ok"])
        self.assertTrue(report["checks"]["xvfb"]["ok"])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = vc.main(["--inspect-install"])
        self.assertEqual(code, 0)
        self.assertTrue(json.loads(out.getvalue())["ready"])


# --- Source RCON --------------------------------------------------------------


def _recv_exact(sock, count):
    data = b""
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise EOFError(f"closed after {len(data)} of {count} bytes")
        data += chunk
    return data


class MockRconServer:
    """A loopback Source-RCON server: framing, login and command replies.

    The client under test is the only thing driving it, so the mock records
    every frame it received (`self.frames`) — which is what makes the wire
    format itself checkable, not just the reply the client parsed.
    """

    def __init__(self, password="cf5-rcon-pass", responses=None,
                 reject_auth=False):
        self.password = password
        self.responses = dict(responses or {})
        self.reject_auth = reject_auth
        self.frames = []
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(1)
        self.port = self.sock.getsockname()[1]
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *_exception):
        try:
            self.sock.close()
        finally:
            self._thread.join(timeout=5)
        return False

    def _reply(self, conn, request_id, kind, body):
        payload = struct.pack("<ii", request_id, kind) + body.encode() + b"\x00\x00"
        conn.sendall(struct.pack("<i", len(payload)) + payload)

    def _serve(self):
        try:
            conn, _address = self.sock.accept()
        except OSError:
            return
        with conn:
            conn.settimeout(10.0)
            authed = False
            while True:
                try:
                    (length,) = struct.unpack("<i", _recv_exact(conn, 4))
                    body = _recv_exact(conn, length)
                except (OSError, EOFError, struct.error):
                    return
                request_id, kind = struct.unpack_from("<ii", body, 0)
                payload = body[8:]
                if payload.endswith(b"\x00\x00"):
                    payload = payload[:-2]
                text = payload.decode("utf-8")
                self.frames.append({
                    "length": length,
                    "id": request_id,
                    "type": kind,
                    "body": text,
                    "payload_bytes": len(payload),
                })
                if kind == vc.RCON_SERVERDATA_AUTH:
                    if self.reject_auth or text != self.password:
                        self._reply(conn, -1, vc.RCON_SERVERDATA_AUTH_RESPONSE, "")
                    else:
                        self._reply(conn, request_id,
                                    vc.RCON_SERVERDATA_AUTH_RESPONSE, "")
                        authed = True
                    continue
                if kind == vc.RCON_SERVERDATA_EXECCOMMAND:
                    if not authed:
                        return
                    self._reply(conn, request_id,
                                vc.RCON_SERVERDATA_RESPONSE_VALUE,
                                self.responses.get(text, ""))


class RconClientTest(unittest.TestCase):
    PASSWORD = "cf5-rcon-pass"

    def test_login_and_command_round_trip_framing(self):
        responses = {
            "time query daytime": "The time is 6000",
            "data get entity MeguAudit Pos":
                "MeguAudit has the following entity data: [8.0d, 13.38d, 26.0d]",
        }
        with MockRconServer(self.PASSWORD, responses) as server:
            with vc.RconClient("127.0.0.1", server.port, self.PASSWORD) as rcon:
                self.assertEqual(rcon.command("time query daytime"),
                                 "The time is 6000")
                # A leading slash is stripped before the frame is written.
                self.assertEqual(
                    rcon.command("/data get entity MeguAudit Pos"),
                    responses["data get entity MeguAudit Pos"],
                )
        login, first, second = server.frames
        self.assertEqual(login["type"], vc.RCON_SERVERDATA_AUTH)
        self.assertEqual(login["body"], self.PASSWORD)
        self.assertEqual(first["type"], vc.RCON_SERVERDATA_EXECCOMMAND)
        self.assertEqual(first["body"], "time query daytime")
        self.assertEqual(second["body"], "data get entity MeguAudit Pos")
        # `length` counts request_id + type + payload + the two NULs.
        for frame in server.frames:
            self.assertEqual(frame["length"], 4 + 4 + frame["payload_bytes"] + 2)
        self.assertEqual([frame["id"] for frame in server.frames], [1, 2, 3])

    def test_rejected_password_fails_closed(self):
        with MockRconServer(self.PASSWORD, reject_auth=True) as server:
            with self.assertRaises(vc.CaptureError) as raised:
                vc.RconClient("127.0.0.1", server.port, self.PASSWORD).connect()
        self.assertIn("rejected", str(raised.exception))

    def test_unreachable_server_fails_closed(self):
        port = vc.pick_free_port()
        with self.assertRaises(vc.CaptureError) as raised:
            vc.RconClient("127.0.0.1", port, self.PASSWORD, timeout=5.0).connect()
        self.assertIn("cannot reach", str(raised.exception))

    def test_command_error_feedback_is_not_success(self):
        responses = {
            "setblock 1 2 3 minecraft:nope":
                "Unknown or incomplete command, see below for error",
            "list": "There are 0 of a max of 1 players online:",
        }
        with MockRconServer(self.PASSWORD, responses) as server:
            with vc.RconClient("127.0.0.1", server.port, self.PASSWORD) as rcon:
                # `command` returns the raw text, `expect_ok` refuses it.
                self.assertIn("Unknown or incomplete command",
                              rcon.command("setblock 1 2 3 minecraft:nope"))
                with self.assertRaises(vc.CaptureError) as raised:
                    rcon.expect_ok("setblock 1 2 3 minecraft:nope")
                self.assertIn("failed", str(raised.exception))
                self.assertEqual(rcon.expect_ok("list"),
                                 responses["list"])

    def test_oversized_command_is_refused_before_the_wire(self):
        with MockRconServer(self.PASSWORD) as server:
            with vc.RconClient("127.0.0.1", server.port, self.PASSWORD) as rcon:
                with self.assertRaises(vc.CaptureError) as raised:
                    rcon.command("x" * (vc.RCON_MAX_PACKET_BYTES + 16))
        self.assertIn("exceeds", str(raised.exception))
        self.assertEqual(len(server.frames), 1)  # only the login frame

    def test_closed_connection_fails_closed(self):
        with MockRconServer(self.PASSWORD) as server:
            rcon = vc.RconClient("127.0.0.1", server.port, self.PASSWORD).connect()
            rcon.close()
            with self.assertRaises(vc.CaptureError) as raised:
                rcon.command("list")
        self.assertIn("not connected", str(raised.exception))


class ServerReadbackParseTest(unittest.TestCase):
    def test_parses_nbt_number_lists(self):
        self.assertEqual(
            vc.parse_number_list(
                "MeguAudit has the following entity data: [8.0d, 13.38d, 26.0d]"
            ),
            [8.0, 13.38, 26.0],
        )
        self.assertEqual(
            vc.parse_number_list(
                "MeguAudit has the following entity data: [180.0f, -75.0f]"
            ),
            [180.0, -75.0],
        )
        with self.assertRaises(vc.CaptureError):
            vc.parse_number_list("no list here")
        with self.assertRaises(vc.CaptureError):
            vc.parse_number_list("[8.0d, nope]")

    def test_parses_time_dimension_and_player_count(self):
        self.assertEqual(vc.parse_last_int("The time is 18000"), 18000)
        self.assertEqual(
            vc.parse_quoted(
                'MeguAudit has the following entity data: "minecraft:overworld"'
            ),
            "minecraft:overworld",
        )
        self.assertEqual(
            vc.parse_online_players("There are 0 of a max of 1 players online:"),
            0,
        )
        with self.assertRaises(vc.CaptureError):
            vc.parse_online_players("players unknown")
        self.assertTrue(vc.parse_tested("Test passed"))
        self.assertFalse(vc.parse_tested("Test failed"))
        with self.assertRaises(vc.CaptureError):
            vc.parse_tested("something else")


def gradient_for(width, height, seed=0):
    """A healthy frame at any extent: many distinct colours, opaque."""
    rgba = bytearray()
    for y in range(height):
        for x in range(width):
            rgba += bytes((
                (x * 11 + seed) % 180 + 30,
                (y * 13 + seed) % 180 + 30,
                (x * 5 + y * 7 + seed) % 180 + 30,
                255,
            ))
    return bytes(rgba)


# --- demo section generation --------------------------------------------------


def terrain_only_roles():
    """The heightmap loops alone, rebuilt independently of the generator."""
    cells = {}
    for x in range(16):
        for z in range(16):
            height = 6 + ((x * 7 + z * 11 + x * z) % 5)
            for y in range(height):
                cells[(x, y, z)] = "grass" if y + 1 == height else (
                    "dirt" if y + 3 >= height else "stone")
    return cells


class DemoSectionTest(unittest.TestCase):
    def setUp(self):
        self.blocks = vc.demo_section_blocks()
        self.by_cell = {(x, y, z): role for x, y, z, role in self.blocks}

    def test_heightmap_is_the_closed_form(self):
        for x in range(16):
            for z in range(16):
                expected = 6 + ((x * 7 + z * 11 + x * z) % 5)
                self.assertEqual(vc.demo_column_height(x, z), expected)
                self.assertTrue(6 <= expected <= 10)
                surface = (x, expected - 1, z)
                if surface in {(5, 9, pane_z) for pane_z in range(6, 11)}:
                    # The glass pane replaces the grass cell it meets.
                    self.assertEqual(self.by_cell[surface], "glass")
                else:
                    self.assertEqual(self.by_cell[surface], "grass")
                for y in range(expected):
                    below = expected - 1 - y
                    want = ("grass" if below + 1 == expected
                            else "dirt" if below + 3 >= expected else "stone")
                    if want == "grass":
                        continue  # the glass pane may replace the surface cell
                    self.assertEqual(self.by_cell[(x, below, z)], want)

    def test_terrain_layers_are_grass_dirt_stone(self):
        terrain = terrain_only_roles()
        features = set()
        for x in range(1, 4):
            for z in range(1, 4):
                for y in range(vc.demo_column_height(x, z), 8):
                    features.add((x, y, z))
        features |= {(12, 9, 12), (12, 10, 12), (12, 11, 12)}
        features |= {(x, y, z) for x in range(10, 15)
                     for y in range(11, 14) for z in range(10, 15)}
        features |= {(5, 9, z) for z in range(6, 11)}
        for cell, role in terrain.items():
            if cell in features:
                continue
            self.assertEqual(self.by_cell[cell], role)
        # Stone is the deep fill, dirt the three-block cap, grass the surface.
        self.assertEqual(sum(1 for role in terrain.values() if role == "stone"),
                         1323)
        self.assertEqual(sum(1 for role in terrain.values() if role == "dirt"),
                         512)

    def test_water_pool_fills_the_low_corner_to_y_eight(self):
        expected = set()
        for x in range(1, 4):
            for z in range(1, 4):
                height = vc.demo_column_height(x, z)
                for y in range(height, 8):
                    expected.add((x, y, z))
        generated = {cell for cell, role in self.by_cell.items()
                     if role == "water"}
        self.assertEqual(generated, expected)
        self.assertEqual(len(generated), 5)

    def test_tree_is_a_log_column_with_a_hollow_leaf_cube(self):
        logs = {cell for cell, role in self.by_cell.items() if role == "log"}
        self.assertEqual(logs, {(12, 9, 12), (12, 10, 12), (12, 11, 12)})
        leaves = {cell for cell, role in self.by_cell.items()
                  if role == "leaves"}
        expected = {
            (x, y, z)
            for x in range(10, 15)
            for y in range(11, 14)
            for z in range(10, 15)
            if (x, y, z) not in ((12, 11, 12), (12, 12, 12))
        }
        self.assertEqual(leaves, expected)
        self.assertEqual(len(leaves), 73)

    def test_glass_pane_row_overwrites_one_grass_cell(self):
        glass = {cell for cell, role in self.by_cell.items() if role == "glass"}
        self.assertEqual(glass, {(5, 9, z) for z in range(6, 11)})
        # The fixture's `Section::set` overwrites, and `(5, 9, 9)` is where the
        # pane meets the heightmap (`demo_column_height(5, 9) == 10`).
        self.assertIn((5, 9, 9), terrain_only_roles())
        self.assertEqual(self.by_cell[(5, 9, 9)], "glass")

    def test_generation_is_deterministic_and_command_shaped(self):
        self.assertEqual(self.blocks, vc.demo_section_blocks())
        self.assertEqual(
            [(x, y, z) for x, y, z, _role in self.blocks],
            [(x, y, z) for x, y, z, _role in vc.demo_section_blocks()],
        )
        commands = vc.demo_setblock_commands(self.blocks)
        self.assertEqual(len(commands), len(self.blocks))
        for command, (x, y, z, role) in zip(commands, self.blocks):
            self.assertEqual(
                command,
                f"setblock {x} {y} {z} {vc.DEMO_BLOCK_IDS[role]}",
            )
            self.assertFalse(command.startswith("/"))
        self.assertEqual(
            vc.hash_json(list(commands)),
            vc.hash_json(list(vc.demo_setblock_commands())),
        )

    def test_expected_cells_cover_the_whole_section(self):
        expected = vc.demo_expected_cells(self.blocks)
        self.assertEqual(len(expected), 16 ** 3)
        for (x, y, z, role) in self.blocks:
            self.assertEqual(expected[(x, y, z)], vc.DEMO_BLOCK_IDS[role])
        air = [cell for cell, block_id in expected.items()
               if block_id == "minecraft:air"]
        self.assertEqual(len(air), len(expected) - len(self.blocks))
        self.assertEqual(expected, vc.demo_expected_cells())

    def test_flow_guards_are_the_pool_edge_air_cells(self):
        """Scheduled fluid ticks spread a source into adjacent air.

        The fixture's pool is static mesh content, so the harness derives the
        cells vanilla's `FlowingFluid` can reach and reports them instead of
        assuming the built world equals the fixture.
        """
        guards = vc.demo_flow_guard_cells(self.blocks)
        self.assertEqual(guards, ((3, 7, 0),))
        for cell in guards:
            self.assertNotIn(cell, self.by_cell)
        sources = {(x, y, z) for x, y, z, role in self.blocks if role == "water"}
        self.assertEqual(len(sources), 5)
        for cell in guards:
            touching = any(
                abs(cell[0] - sx) + abs(cell[1] - sy) + abs(cell[2] - sz) == 1
                for sx, sy, sz in sources
            )
            self.assertTrue(touching, cell)

    @unittest.skipUnless(
        vc.BLOCK_STATES_ASSET.is_file(),
        "assets/block_states_1211.json not present in clean-room CI",
    )
    def test_block_ids_come_from_the_extracted_registry(self):
        wanted = vc.verify_demo_block_ids()
        self.assertEqual(wanted, sorted(wanted))
        self.assertIn(vc.DEMO_SUPPORT_BLOCK_ID, wanted)
        self.assertIn("minecraft:grass_block", wanted)
        self.assertEqual(set(wanted),
                         set(vc.DEMO_BLOCK_IDS.values())
                         | {vc.DEMO_SUPPORT_BLOCK_ID})

    def test_registry_pin_and_missing_ids_fail_closed(self):
        with tempfile.TemporaryDirectory(prefix="megu-cf5-registry-") as tmp:
            path = Path(tmp) / "blocks.json"
            path.write_text(json.dumps({
                "jar_sha1": vc.SERVER_JAR_SHA1,
                "blocks": [["minecraft:stone", 1, 1]],
            }), encoding="utf-8")
            self.assertEqual(vc.registry_block_names(path), {"minecraft:stone"})
            with self.assertRaises(vc.CaptureError) as raised:
                vc.verify_demo_block_ids(path=path)
            self.assertIn("minecraft:dirt", str(raised.exception))
            path.write_text(json.dumps({"jar_sha1": "0" * 40,
                                        "blocks": [["minecraft:stone", 1, 1]]}),
                            encoding="utf-8")
            with self.assertRaises(vc.CaptureError) as raised:
                vc.registry_block_names(path)
            self.assertIn("pinned server jar", str(raised.exception))
        # The real artifact lists every id the generator emits.
        if vc.BLOCK_STATES_ASSET.is_file():
            names = vc.registry_block_names()
            for block_id in vc.DEMO_BLOCK_IDS.values():
                self.assertIn(block_id, names)


# --- camera transform ----------------------------------------------------------


def gallery_scene(name):
    for scene in vc.GALLERY_SCENES:
        if scene.name == name:
            return scene
    raise AssertionError(f"no gallery scene named {name}")


class CameraTransformTest(unittest.TestCase):
    def test_feet_are_the_eye_pose_minus_the_eye_height(self):
        for scene in vc.GALLERY_SCENES:
            pose = vc.vanilla_pose(scene.eye, scene.megu_yaw_deg, scene.megu_pitch_deg)
            self.assertAlmostEqual(pose["feet"][1], scene.eye[1] - 1.62)
            self.assertEqual(pose["feet"][0], float(scene.eye[0]))
            self.assertEqual(pose["feet"][2], float(scene.eye[2]))
        day = vc.vanilla_pose((8.0, 15.0, 26.0), 0.0, -16.0)
        self.assertAlmostEqual(day["feet"][1], 13.38)

    def test_yaw_is_rotated_180_and_pitch_is_negated(self):
        for scene in vc.GALLERY_SCENES:
            pose = scene.pose()
            self.assertEqual(pose["yaw_deg"], 180.0)
            self.assertEqual(pose["pitch_deg"], -float(scene.megu_pitch_deg))
        self.assertEqual(gallery_scene("05_vanilla_jar_sun.png").pose()["pitch_deg"],
                         -75.0)
        self.assertEqual(gallery_scene("01_vanilla_hud.png").pose()["pitch_deg"],
                         12.0)
        for megu_yaw in (0.0, 90.0, -90.0, 45.0):
            self.assertEqual(
                vc.vanilla_pose((0.0, 0.0, 0.0), megu_yaw, 0.0)["yaw_deg"],
                vc.normalize_yaw_degrees(megu_yaw + 180.0),
            )

    def test_yaw_normalization_keeps_the_vanilla_range(self):
        self.assertEqual(vc.normalize_yaw_degrees(180.0), 180.0)
        self.assertEqual(vc.normalize_yaw_degrees(-180.0), 180.0)
        self.assertEqual(vc.normalize_yaw_degrees(190.0), -170.0)
        self.assertEqual(vc.normalize_yaw_degrees(540.0), 180.0)
        self.assertEqual(vc.normalize_yaw_degrees(0.0), 0.0)

    def test_pitch_outside_plus_minus_90_fails_closed(self):
        for pitch in (-90.5, 90.5, 180.0):
            with self.assertRaises(vc.CaptureError):
                vc.vanilla_pose((0.0, 0.0, 0.0), 0.0, pitch)
        with self.assertRaises(vc.CaptureError):
            vc.vanilla_pose((0.0, 0.0), 0.0, 0.0)

    def test_tp_command_is_the_exact_vanilla_line(self):
        day = gallery_scene("02_vanilla_day.png")
        pose = day.pose()
        self.assertEqual(
            vc.tp_command("MeguAudit", pose["feet"], pose["yaw_deg"],
                          pose["pitch_deg"]),
            "tp MeguAudit 8.000 13.380 26.000 180.000 16.000",
        )
        sun = gallery_scene("05_vanilla_jar_sun.png").pose()
        self.assertEqual(
            vc.tp_command("MeguAudit", sun["feet"], sun["yaw_deg"],
                          sun["pitch_deg"]),
            "tp MeguAudit 8.000 198.380 26.000 180.000 -75.000",
        )


class SceneReadbackVerifyTest(unittest.TestCase):
    def readback(self, scene, **overrides):
        pose = scene.pose()
        readback = {
            "pos": list(scene.expected_feet()),
            "rotation": [pose["yaw_deg"], pose["pitch_deg"]],
            "daytime": int(scene.world_time_ticks),
            "gametime": 1200,
            "dimension": vc.SCENE_DIMENSION,
        }
        readback.update(overrides)
        return readback

    def test_matching_readback_passes(self):
        for scene in vc.GALLERY_SCENES:
            self.assertTrue(
                vc.verify_scene_readback(scene, self.readback(scene))
            )

    def test_a_pose_clock_or_dimension_drift_fails_closed(self):
        scene = gallery_scene("02_vanilla_day.png")
        for overrides in (
            {"pos": [8.0, 15.0, 26.0]},
            {"rotation": [0.0, 16.0]},
            {"rotation": [180.0, -16.0]},
            {"daytime": 18000},
            {"dimension": "minecraft:the_nether"},
        ):
            with self.assertRaises(vc.CaptureError) as raised:
                vc.verify_scene_readback(scene, self.readback(scene, **overrides))
            self.assertIn("disagrees with the scene", str(raised.exception))

    def test_supported_scene_expects_the_support_top(self):
        scene = gallery_scene("01_vanilla_hud.png")
        self.assertEqual(scene.support_cell(), [8, 13, 26])
        self.assertEqual(scene.expected_feet(), [8.0, 14.0, 26.0])
        self.assertTrue(vc.verify_scene_readback(scene, self.readback(scene)))
        with self.assertRaises(vc.CaptureError):
            vc.verify_scene_readback(
                scene, self.readback(scene, pos=[8.0, 14.38, 26.0])
            )

    def test_scene_commands_pin_pose_clock_and_freeze(self):
        day = gallery_scene("02_vanilla_day.png")
        commands = vc.scene_commands(day, "MeguAudit")
        # A frozen scene never lets the world tick: no unfreeze at all.
        self.assertNotIn("tick unfreeze", commands)
        self.assertEqual(commands[0], "gamemode spectator MeguAudit")
        self.assertIn("tp MeguAudit 8.000 13.380 26.000 180.000 16.000", commands)
        self.assertIn("time set 6000", commands)
        self.assertEqual(commands[-1], "tick freeze")
        self.assertFalse(any("setblock" in command for command in commands))

        hud = gallery_scene("01_vanilla_hud.png")
        hud_commands = vc.scene_commands(hud, "MeguAudit")
        self.assertEqual(hud_commands[0], "tick unfreeze")
        self.assertIn("gamemode survival MeguAudit", hud_commands)
        self.assertIn(
            f"setblock 8 13 26 {vc.DEMO_SUPPORT_BLOCK_ID}", hud_commands
        )
        self.assertNotIn("tick freeze", hud_commands)

        night = gallery_scene("02_vanilla_night.png")
        self.assertIn("time set 18000", vc.scene_commands(night, "MeguAudit"))


# --- scene spec and server provisioning ---------------------------------------


class GallerySceneSpecTest(unittest.TestCase):
    def test_anchor_set_and_extents(self):
        names = [scene.name for scene in vc.GALLERY_SCENES]
        self.assertEqual(names, [
            "01_vanilla_hud.png", "02_vanilla_day.png",
            "02_vanilla_night.png", "05_vanilla_jar_sun.png",
        ])
        self.assertEqual((gallery_scene("01_vanilla_hud.png").width,
                          gallery_scene("01_vanilla_hud.png").height),
                         (320, 180))
        for name in ("02_vanilla_day.png", "02_vanilla_night.png",
                     "05_vanilla_jar_sun.png"):
            scene = gallery_scene(name)
            self.assertEqual((scene.width, scene.height), (160, 90))
        self.assertEqual(
            [len(group) for group in
             vc.group_scenes_by_extent(vc.GALLERY_SCENES)], [1, 3]
        )

    def test_scene_spec_carries_pose_clock_and_options_hash(self):
        scene = gallery_scene("02_vanilla_night.png")
        spec = scene.spec()
        self.assertEqual(spec["schema"], vc.SCENE_SPEC_SCHEMA)
        self.assertEqual(spec["world_time_ticks"], 18000)
        self.assertEqual(spec["megu_pose"]["eye"], [8.0, 15.0, 26.0])
        self.assertEqual(spec["vanilla_pose"]["rotation"], [180.0, 16.0])
        self.assertEqual(spec["vanilla_pose"]["eye_height"], 1.62)
        self.assertEqual(spec["fov_effect_scale"], 0.0)
        self.assertEqual(spec["options_sha256"], vc.options_sha256(
            vc.generate_options_text(width=160, height=90)))
        self.assertEqual(spec, gallery_scene("02_vanilla_night.png").spec())
        self.assertEqual(len(scene.spec_sha256()), 64)
        self.assertNotEqual(scene.spec_sha256(),
                            gallery_scene("02_vanilla_day.png").spec_sha256())

    def test_sun_scene_is_above_the_cloud_deck(self):
        scene = gallery_scene("05_vanilla_jar_sun.png")
        self.assertEqual(scene.eye[1], vc.CLOUD_DECK_EYE_Y)
        self.assertGreater(scene.eye[1], 192.33)
        self.assertEqual(scene.megu_pitch_deg, 75.0)

    def test_scene_selection_fails_closed_on_unknown_names(self):
        self.assertEqual(vc.select_gallery_scenes(None), vc.GALLERY_SCENES)
        only = vc.select_gallery_scenes(["02_vanilla_night.png"])
        self.assertEqual([scene.name for scene in only],
                         ["02_vanilla_night.png"])
        with self.assertRaises(vc.CaptureError) as raised:
            vc.select_gallery_scenes(["99_nope.png"])
        self.assertIn("unknown scene", str(raised.exception))


class ServerProvisioningTest(unittest.TestCase):
    def properties_text(self):
        return vc.generate_server_properties(25565, 25575, "secret-pass")

    def test_pinned_server_properties(self):
        text = self.properties_text()
        for key in (
            "online-mode=false",
            "level-type=minecraft\\:flat",
            '"layers":[]',
            '"biome":"minecraft:plains"',
            "enable-rcon=true",
            "rcon.port=25575",
            "rcon.password=secret-pass",
            "server-port=25565",
            "view-distance=12",
            "simulation-distance=12",
            "spawn-protection=0",
            "pvp=false",
            "difficulty=peaceful",
            "gamemode=spectator",
            "allow-flight=true",
            "max-players=1",
            "level-seed=0",
        ):
            self.assertIn(key, text)
        self.assertNotIn("enable-rcon=false", text)

    def test_ephemeral_values_change_the_properties(self):
        base = vc.options_sha256(self.properties_text())
        self.assertNotEqual(
            base,
            vc.options_sha256(vc.generate_server_properties(25566, 25575, "p")),
        )
        self.assertNotEqual(
            base,
            vc.options_sha256(vc.generate_server_properties(25565, 25576, "p")),
        )

    def test_password_and_ports_are_generated_per_run(self):
        first = vc.generate_rcon_password()
        self.assertEqual(len(first), 32)
        self.assertNotEqual(first, vc.generate_rcon_password())
        port = vc.pick_free_port()
        self.assertTrue(1024 <= port <= 65535)
        self.assertNotEqual(port, vc.pick_free_port((port,)))

    def test_prepare_server_dir_writes_eula_and_refuses_stale_dirs(self):
        with tempfile.TemporaryDirectory(prefix="megu-cf5-server-") as tmp:
            directory = Path(tmp) / "server"
            report = vc.prepare_server_dir(directory, 25565, 25575, "pw")
            self.assertEqual((directory / "eula.txt").read_text(encoding="utf-8"),
                             "eula=true\n")
            self.assertTrue((directory / "server.properties").is_file())
            self.assertEqual(report["server_port"], 25565)
            self.assertEqual(report["rcon_port"], 25575)
            self.assertEqual(len(report["properties_sha256"]), 64)
            with self.assertRaises(vc.CaptureError) as raised:
                vc.prepare_server_dir(directory, 25565, 25575, "pw")
            self.assertIn("non-empty server directory", str(raised.exception))

    def test_server_argv_pins_language_and_memory(self):
        argv = vc.server_argv("/usr/lib/jvm/java-21/bin/java", "server.jar")
        self.assertIn("-Duser.language=en", argv)
        self.assertIn("-Duser.country=US", argv)
        self.assertIn("-Xmx1G", argv)
        self.assertEqual(argv[-2:], ["server.jar", "nogui"])


# --- gallery frames ------------------------------------------------------------


class GalleryFrameSidecarTest(PinnedJarFixture):
    def context(self):
        return vc.GalleryContext(
            out_dir=self.root,
            rcon=None,
            player=vc.OFFLINE_USERNAME,
            java="/usr/bin/java",
            client_jar=self.jar,
            assets_dir=self.root / "assets",
            asset_index=vc.ASSET_INDEX_ID,
            natives_dir=self.root / "natives",
            classpath="client.jar",
            xdotool="/usr/bin/xdotool",
            server_jar={"sha1": vc.SERVER_JAR_SHA1, "sha256": "e" * 64},
            server_port=25565,
            server_log=self.root / "server-console.log",
            properties_sha256="p" * 64,
            # The shape `build_demo_world` returns.
            world={
                "cells": len(vc.demo_section_blocks()),
                "commands_sha256": "w" * 64,
                "fluid_flow": True,
                "fluid_flow_cells": [{"cell": [3, 7, 0],
                                      "expected": "minecraft:air"}],
            },
        )

    def readback(self, scene):
        pose = scene.pose()
        return {
            "pos": scene.expected_feet(),
            "rotation": [pose["yaw_deg"], pose["pitch_deg"]],
            "daytime": int(scene.world_time_ticks),
            "gametime": 900,
            "dimension": vc.SCENE_DIMENSION,
        }

    def write_gallery(self, directory, scene, rgba):
        readback = self.readback(scene)
        state = vc.gallery_scene_state(scene, self.context(), readback)
        extra = {
            "server_jar_sha1": vc.SERVER_JAR_SHA1,
            "camera_pose": vc.gallery_camera_pose(scene, readback),
            "world_time_ticks": int(scene.world_time_ticks),
            "gametime": int(readback["gametime"]),
            "scene_spec_sha256": scene.spec_sha256(),
            "scene_state": state,
        }
        return vc.write_vanilla_frame(
            directory, scene.name, scene.width, scene.height, rgba,
            mode="gallery", client_jar=self.jar,
            options_text=scene.options_text(),
            gl_info={"gl_renderer": "CF5 Test GPU", "gl_vendor": "CF5",
                     "gl_version": "4.6"},
            software_renderer=False, extra=extra,
        )

    def gallery_rgba(self, scene):
        return gradient_for(scene.width, scene.height)

    def test_gallery_sidecar_round_trips_with_its_scene_block(self):
        scene = gallery_scene("02_vanilla_day.png")
        # The scene extents are 160x90, so the fixture's frame is re-extented.
        rgba = self.gallery_rgba(scene)
        directory = self.root / "gallery"
        meta = self.write_gallery(directory, scene, rgba)
        self.assertEqual(meta["mode"], "gallery")
        self.assertEqual(meta["server_jar_sha1"], vc.SERVER_JAR_SHA1)
        self.assertEqual(meta["world_time_ticks"], 6000)
        self.assertAlmostEqual(meta["camera_pose"]["feet"][1], 13.38)
        self.assertEqual(meta["camera_pose"]["rotation"], [180.0, 16.0])
        self.assertEqual(meta["scene_state"]["schema"], vc.SCENE_SPEC_SCHEMA)
        self.assertIn("rgba_sha256", meta)
        self.assertIs(meta["scene_state"]["world_fluid_flow"], True)
        self.assertEqual(meta["scene_state"]["world_build_cells"],
                         len(vc.demo_section_blocks()))
        self.assertEqual(meta["scene_state"]["options_sha256"],
                         vc.options_sha256(scene.options_text()))
        frame = vc.load_vanilla_frame(directory, scene.name)
        self.assertEqual(frame.rgba, rgba)

    def test_missing_scene_state_fails_closed(self):
        scene = gallery_scene("02_vanilla_day.png")
        directory = self.root / "gallery"
        self.write_gallery(directory, scene, self.gallery_rgba(scene))
        sidecar = directory / (Path(scene.name).stem + parity.META_SUFFIX)
        meta = json.loads(sidecar.read_text(encoding="utf-8"))
        del meta["scene_state"]
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaises(parity.FrameError) as raised:
            vc.load_vanilla_frame(directory, scene.name)
        self.assertIn("no scene_state block", str(raised.exception))

    def test_unpinned_or_inconsistent_scene_state_fails_closed(self):
        scene = gallery_scene("02_vanilla_day.png")
        directory = self.root / "gallery"
        self.write_gallery(directory, scene, self.gallery_rgba(scene))
        sidecar = directory / (Path(scene.name).stem + parity.META_SUFFIX)
        original = json.loads(sidecar.read_text(encoding="utf-8"))

        cases = (
            ("server_jar_sha1", "0" * 40, "pinned 1.21.1 server"),
            ("schema", "megu-cf5-vanilla-scene/0", "stale scene_state schema"),
            ("daytime", 18000, "records daytime"),
            ("tick_frozen", "yes", "must be a boolean"),
        )
        for key, value, message in cases:
            meta = json.loads(json.dumps(original))
            meta["scene_state"][key] = value
            sidecar.write_text(json.dumps(meta), encoding="utf-8")
            with self.assertRaises(parity.FrameError) as raised:
                vc.load_vanilla_frame(directory, scene.name)
            self.assertIn(message, str(raised.exception), key)

        meta = json.loads(json.dumps(original))
        meta["scene_spec_sha256"] = "0" * 64
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaises(parity.FrameError) as raised:
            vc.load_vanilla_frame(directory, scene.name)
        self.assertIn("disagree on scene_spec_sha256", str(raised.exception))

        meta = json.loads(json.dumps(original))
        for key in vc.GALLERY_SCENE_STATE_FIELDS:
            meta["scene_state"].pop(key, None)
        sidecar.write_text(json.dumps(meta), encoding="utf-8")
        with self.assertRaises(parity.FrameError) as raised:
            vc.load_vanilla_frame(directory, scene.name)
        self.assertIn("scene_state is missing", str(raised.exception))

    def test_gallery_mode_without_xdotool_or_server_jar_fails_before_launch(self):
        """Both refusals must happen before any process is started."""
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = vc.main([
                "--capture-gallery-scenes",
                "--server-jar", str(self.root / "missing-server.jar"),
                "--out-dir", str(self.root / "out"),
            ])
        self.assertEqual(code, 2)
        self.assertIn("pinned 1.21.1 server", err.getvalue())
        self.assertFalse((self.root / "out").exists())

        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = vc.main([
                "--capture-gallery-scenes",
                "--out-dir", str(self.root / "out2"),
                "--scenes", "99_unknown.png",
            ])
        self.assertEqual(code, 2)
        self.assertIn("unknown scene", err.getvalue())

    def test_cli_rejects_two_modes_and_a_missing_out_dir(self):
        with self.assertRaises(SystemExit):
            with contextlib.redirect_stderr(io.StringIO()):
                vc.main(["--capture-gallery-scenes", "--print-options"])
        with self.assertRaises(SystemExit):
            with contextlib.redirect_stderr(io.StringIO()):
                vc.main(["--capture-gallery-scenes"])


# --- vanilla's unsecure-server toast -----------------------------------------


class ToastSettleTest(PinnedJarFixture):
    """`SystemToast.UNSECURE_SERVER_WARNING` must never reach a captured frame.

    Joining an offline dedicated server (`online-mode=false`) makes Vanilla
    raise the "Chat messages can't be verified" system toast, and `F1` hides
    the HUD but not system toasts, so the gallery waits it out once per client
    session. These pin the constant, the fail-closed validation, the CLI flag
    and the value the gallery metadata records.
    """

    def test_the_wait_covers_the_display_time_and_the_fade(self):
        # `SystemToast.DISPLAY_TIME` is 5000 ms; the toast then fades out, and
        # the join-to-toast gap follows the server's join marker.
        self.assertGreater(vc.TOAST_SETTLE_SECONDS, 5.0)
        self.assertLess(vc.TOAST_SETTLE_SECONDS, 10.0)

    def test_a_zero_wait_sleeps_not_at_all(self):
        with unittest.mock.patch("time.sleep") as sleep:
            vc.settle_client_toasts(0.0)
        sleep.assert_not_called()

    def test_a_positive_wait_sleeps_exactly_once_for_that_long(self):
        with unittest.mock.patch("time.sleep") as sleep:
            vc.settle_client_toasts(vc.TOAST_SETTLE_SECONDS)
        sleep.assert_called_once_with(vc.TOAST_SETTLE_SECONDS)

    def test_negative_and_nan_waits_fail_closed_instead_of_clamping(self):
        for value in (-1.0, float("nan")):
            with self.subTest(value=value):
                with unittest.mock.patch("time.sleep") as sleep:
                    with self.assertRaises(vc.CaptureError):
                        vc.settle_client_toasts(value)
                sleep.assert_not_called()

    def test_the_cli_flag_defaults_to_the_constant_and_is_passed_through(self):
        with unittest.mock.patch.object(vc, "run_gallery_capture",
                                        return_value={}) as capture:
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(vc.main([
                    "--capture-gallery-scenes",
                    "--out-dir", str(self.root / "default"),
                ]), 0)
                self.assertEqual(vc.main([
                    "--capture-gallery-scenes",
                    "--out-dir", str(self.root / "explicit"),
                    "--toast-wait", "0.25",
                ]), 0)
        self.assertEqual(
            [call.kwargs["toast_wait"] for call in capture.call_args_list],
            [vc.TOAST_SETTLE_SECONDS, 0.25],
        )

    def test_a_negative_toast_wait_fails_closed_before_any_launch(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = vc.main([
                "--capture-gallery-scenes",
                "--out-dir", str(self.root / "out"),
                "--toast-wait", "-1",
            ])
        self.assertEqual(code, 2)
        self.assertIn("toast settle wait", err.getvalue())
        self.assertFalse((self.root / "out").exists())


# --- gallery orchestration (offline, no Java) ---------------------------------


class FakeProcess:
    """A process stand-in: alive until terminated, then exited."""

    def __init__(self):
        self.returncode = None
        self.terminated = False
        self.killed = False

    def poll(self):
        return self.returncode

    def terminate(self):
        self.terminated = True
        self.returncode = -15

    def kill(self):
        self.killed = True
        self.returncode = -9

    def wait(self, timeout=None):
        return self.returncode


class FakeRcon:
    """A stand-in for the dedicated server's RCON, with its readback contract.

    It answers `data get entity … Pos` from the `/tp` it was given and snaps the
    y to a support block's top face the way a real player settles on one, so the
    orchestration is exercised against the same contract a live server offers:
    if the harness asked for the wrong pose, the readback disagrees.
    """

    pose_offset = 0.0
    instances = []

    def __init__(self, host, port, password, timeout=None):
        self.host = host
        self.port = port
        self.commands = []
        self.blocks = {}
        self.day_time = 6000
        self.game_time = 1200
        self.tp = ([0.0, 0.0, 0.0], [0.0, 0.0])
        FakeRcon.instances.append(self)

    def connect(self, login_timeout=None):
        return self

    def __enter__(self):
        return self

    def __exit__(self, *_exception):
        return False

    def close(self):
        pass

    def command(self, command_text):
        text = command_text.strip().removeprefix("/")
        self.commands.append(text)
        name = vc.OFFLINE_USERNAME
        if text.startswith("setblock "):
            parts = text.split()
            self.blocks[(int(parts[1]), int(parts[2]), int(parts[3]))] = parts[4]
            return f"Changed the block at {parts[1]}, {parts[2]}, {parts[3]}"
        if text.startswith("tp "):
            parts = text.split()
            position = [float(value) + FakeRcon.pose_offset
                        for value in parts[2:5]]
            rotation = [float(value) for value in parts[5:7]]
            # A player standing over a support block settles on its top face.
            cell = (math.floor(position[0]),
                    math.floor(float(parts[3])) - 1,
                    math.floor(position[2]))
            if cell in self.blocks:
                position[1] = float(math.floor(float(parts[3])))
            self.tp = (position, rotation)
            return f"Teleported {name}"
        if text == f"data get entity {name} Pos":
            return (f"{name} has the following entity data: "
                    f"[{self.tp[0][0]}d, {self.tp[0][1]}d, {self.tp[0][2]}d]")
        if text == f"data get entity {name} Rotation":
            return (f"{name} has the following entity data: "
                    f"[{self.tp[1][0]}f, {self.tp[1][1]}f]")
        if text == f"data get entity {name} Dimension":
            return f'{name} has the following entity data: "minecraft:overworld"'
        if text.startswith("time set "):
            self.day_time = int(text.split()[2])
            return f"Set the time to {self.day_time}"
        if text == "time query daytime":
            return f"The time is {self.day_time}"
        if text == "time query gametime":
            return f"The time is {self.game_time}"
        if text == "list":
            return "There are 0 of a max of 1 players online:"
        if text.startswith("execute if block "):
            return "Test passed"
        return ""

    def expect_ok(self, command_text):
        return self.command(command_text)

    def run(self, commands):
        return [self.expect_ok(command) for command in commands]


class GalleryOrchestrationTest(PinnedJarFixture):
    """`run_gallery_capture` end to end, with the server and client faked.

    No Java runs here: the fake server, RCON client, Xvfb and client process
    provide the contract each real component offers, so the wiring (scene
    order, RCON sequence, readback verification, sidecar content, teardown) is
    what is under test.
    """

    SCENE = "02_vanilla_day.png"

    def setUp(self):
        super().setUp()
        FakeRcon.instances = []
        FakeRcon.pose_offset = 0.0
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.out_dir = self.root / "capture"
        self.pressed = []
        self.processes = []
        self.server_log = None
        self._install()

    def _patch(self, target, new=None, **kwargs):
        if new is not None:
            return self.stack.enter_context(
                unittest.mock.patch.object(vc, target, new, **kwargs)
            )
        return self.stack.enter_context(
            unittest.mock.patch.object(vc, target, **kwargs)
        )

    def _install(self):
        java = self.root / "java"
        java.write_text("#!/bin/sh\n", encoding="utf-8")
        java.chmod(0o755)
        server_jar = self.root / "server.jar"
        server_jar.write_bytes(b"cf5-test-server-jar")
        report = {
            "schema": vc.INSPECT_SCHEMA,
            "version": vc.VANILLA_VERSION,
            "ready": True,
            "checks": {
                "java": {"ok": True, "path": str(java), "major": 21},
                "client_jar": {"ok": True, "path": str(self.jar),
                               "sha1": self.jar_sha1, "sha256": "c" * 64},
                "version_json": {"ok": True, "path": str(self.root / "v.json"),
                                 "id": vc.VANILLA_VERSION},
                "libraries_dir": {"ok": True, "path": str(self.root / "libs")},
                "assets_dir": {"ok": True, "path": str(self.root / "assets")},
                "assets_index": {"ok": True},
                "xvfb": {"ok": True, "path": "/usr/bin/Xvfb"},
                "xdotool": {"ok": True, "path": "/usr/bin/xdotool"},
            },
        }
        self._patch("inspect_install", return_value=report)
        self._patch("load_version_json",
                    return_value={"id": vc.VANILLA_VERSION,
                                  "assetIndex": {"id": vc.ASSET_INDEX_ID}})
        self._patch("select_server_jar",
                    return_value={"ok": True, "path": str(server_jar),
                                  "sha1": vc.SERVER_JAR_SHA1,
                                  "sha256": "e" * 64})
        self._patch("extract_natives", return_value=3)
        self._patch("linux_classpath", return_value=str(self.jar))
        self._patch("RconClient", FakeRcon)
        self._patch("pick_free_display", return_value=99)
        self._patch("start_xvfb", side_effect=self._fake_xvfb)
        self._patch("boot_server", side_effect=self._fake_boot)
        self._patch("focus_client_window", side_effect=lambda *a, **k: "1")
        self._patch("press_keys", side_effect=self._record_press)
        self._patch("capture_frame_png", side_effect=self._fake_frame)
        if not vc.BLOCK_STATES_ASSET.is_file():
            self._patch(
                "verify_demo_block_ids",
                return_value=sorted(
                    set(vc.DEMO_BLOCK_IDS.values()) | {vc.DEMO_SUPPORT_BLOCK_ID}
                ),
            )
        self.stack.enter_context(
            unittest.mock.patch("subprocess.Popen", side_effect=self._fake_client)
        )
        # The scene settle and the toast wait are real waits in production;
        # here the fake world is already in its final state and no toast is
        # drawn, so waiting proves nothing and costs the suite seconds per
        # scene. The handle is kept so a test can assert what was waited for.
        self.sleep = self.stack.enter_context(
            unittest.mock.patch("time.sleep", return_value=None)
        )

    # -- fakes ------------------------------------------------------------

    def _fake_xvfb(self, display, width, height):
        return self._new_process()

    def _new_process(self):
        process = FakeProcess()
        self.processes.append(process)
        return process

    def _fake_boot(self, java, server_jar, server_dir, log_path, **kwargs):
        self.server_log = Path(log_path)
        self.server_log.write_text(
            "[Server thread/INFO]: Starting minecraft server version 1.21.1\n"
            '[Server thread/INFO]: Done (1.234s)! For help, type "help"\n',
            encoding="utf-8",
        )
        return self._new_process()

    def _fake_client(self, argv, cwd=None, stdout=None, **kwargs):
        game_dir = Path(cwd)
        (game_dir / "logs").mkdir(parents=True, exist_ok=True)
        (game_dir / "logs" / "latest.log").write_text(
            "[Render thread/INFO]: OpenAL initialized on device CF5\n"
            "[Render thread/INFO]: Created: 1024x512x4 gui atlas\n"
            "[Render thread/INFO]: OpenGL renderer: CF5 Test GPU\n",
            encoding="utf-8",
        )
        if self.server_log is not None:
            with open(self.server_log, "a", encoding="utf-8") as handle:
                handle.write(f"[Server thread/INFO]: {vc.OFFLINE_USERNAME} "
                             "joined the game\n")
        return self._new_process()

    def _record_press(self, xdotool, display, keys):
        self.pressed.append(keys)

    def _fake_frame(self, game_dir, display, width, height, xdotool,
                    timeout=None):
        return parity.encode_png_rgba(width, height, gradient_for(width, height))

    # -- tests ------------------------------------------------------------

    def test_captures_the_scene_and_writes_its_provenance(self):
        summary = vc.run_gallery_capture(self.out_dir, scenes=[self.SCENE])
        self.assertEqual(summary["schema"], vc.GALLERY_SCHEMA)
        self.assertEqual([frame["scene"] for frame in summary["frames"]],
                         [self.SCENE])
        self.assertEqual(summary["server_jar_sha1"], vc.SERVER_JAR_SHA1)
        self.assertEqual(summary["world_build"]["verified_cells"], 16 ** 3)
        self.assertFalse(summary["world_build"]["fluid_flow"])
        self.assertTrue((self.out_dir / "gallery-scenes.json").is_file())

        frame = vc.load_vanilla_frame(self.out_dir, self.SCENE)
        self.assertEqual((frame.width, frame.height), (160, 90))
        state = frame.meta["scene_state"]
        self.assertEqual(state["daytime"], 6000)
        self.assertEqual(state["dimension"], "minecraft:overworld")
        self.assertEqual(state["gamemode"], "spectator")
        self.assertIs(state["tick_frozen"], True)
        self.assertEqual(state["render_distance_chunks"], 12)
        self.assertEqual(state["server_jar_sha1"], vc.SERVER_JAR_SHA1)
        pose = frame.meta["camera_pose"]
        self.assertEqual(pose["rotation"], [180.0, 16.0])
        self.assertAlmostEqual(pose["feet"][1], 13.38, places=6)
        self.assertEqual(pose["megu"]["eye"], [8.0, 15.0, 26.0])
        self.assertEqual(frame.meta["world_time_ticks"], 6000)

        commands = FakeRcon.instances[0].commands
        self.assertIn("forceload add 0 0", commands)
        self.assertIn("gamemode spectator MeguAudit", commands)
        self.assertIn("tp MeguAudit 8.000 13.380 26.000 180.000 16.000",
                      commands)
        self.assertIn("time set 6000", commands)
        self.assertIn("tick freeze", commands)
        self.assertEqual(
            sum(1 for command in commands if command.startswith("setblock ")),
            len(vc.demo_section_blocks()),
        )
        self.assertEqual(self.pressed, ["F1", "F3+d"])
        self.assertTrue(all(process.terminated for process in self.processes))

    def test_two_extents_run_one_client_each(self):
        summary = vc.run_gallery_capture(self.out_dir)
        self.assertEqual([frame["scene"] for frame in summary["frames"]],
                         [scene.name for scene in vc.GALLERY_SCENES])
        self.assertEqual({(frame["width"], frame["height"])
                          for frame in summary["frames"]},
                         {(320, 180), (160, 90)})
        # One server plus one Xvfb and one client per extent group.
        self.assertEqual(len(self.processes), 1 + 2 * 2)
        for scene in vc.GALLERY_SCENES:
            self.assertTrue((self.out_dir / scene.name).is_file())
            vc.load_vanilla_frame(self.out_dir, scene.name)
        # The survival scene keeps the HUD and never freezes the tick.
        hud = vc.load_vanilla_frame(self.out_dir, "01_vanilla_hud.png")
        self.assertIs(hud.meta["scene_state"]["tick_frozen"], False)
        self.assertEqual(hud.meta["scene_state"]["gamemode"], "survival")
        self.assertTrue(hud.meta["camera_pose"]["support_cell"])
        self.assertAlmostEqual(hud.meta["camera_pose"]["eye"][1], 15.62,
                               places=6)

    def test_the_toast_wait_runs_once_per_client_before_its_first_frame(self):
        order = []
        capture = vc.capture_scene

        def record_capture(*args, **kwargs):
            order.append(("capture", args[0].name))
            return capture(*args, **kwargs)

        def record_sleep(seconds):
            order.append(("sleep", seconds))

        self.sleep.side_effect = record_sleep
        self._patch("capture_scene", new=record_capture)
        summary = vc.run_gallery_capture(self.out_dir)

        toast_waits = [index for index, (kind, value) in enumerate(order)
                       if kind == "sleep" and value == vc.TOAST_SETTLE_SECONDS]
        captures = [index for index, (kind, _) in enumerate(order)
                    if kind == "capture"]
        # One wait per client session — two extents, two clients, four scenes —
        # and each session's wait precedes that session's first frame.
        self.assertEqual(len(toast_waits), 2)
        self.assertEqual(len(captures), len(vc.GALLERY_SCENES))
        self.assertLess(toast_waits[0], captures[0])
        self.assertLess(toast_waits[1], captures[1])
        self.assertEqual(summary["toast_settle_seconds"],
                         vc.TOAST_SETTLE_SECONDS)
        recorded = json.loads(
            (self.out_dir / "gallery-scenes.json").read_text(encoding="utf-8")
        )
        self.assertEqual(recorded["toast_settle_seconds"],
                         vc.TOAST_SETTLE_SECONDS)

    def test_a_zero_toast_wait_skips_the_wait_and_records_it(self):
        summary = vc.run_gallery_capture(self.out_dir, scenes=[self.SCENE],
                                         toast_wait=0.0)
        waited = [call.args[0] for call in self.sleep.call_args_list]
        self.assertNotIn(vc.TOAST_SETTLE_SECONDS, waited)
        self.assertNotIn(0.0, waited)
        self.assertEqual(summary["toast_settle_seconds"], 0.0)

    def test_a_negative_toast_wait_is_refused_before_the_server_boots(self):
        with self.assertRaises(vc.CaptureError) as raised:
            vc.run_gallery_capture(self.out_dir, scenes=[self.SCENE],
                                   toast_wait=-0.5)
        self.assertIn("toast settle wait", str(raised.exception))
        self.assertEqual(self.processes, [])
        self.assertFalse(self.out_dir.exists())

    def test_a_readback_drift_fails_closed_without_frames(self):
        FakeRcon.pose_offset = 0.5
        with self.assertRaises(vc.CaptureError) as raised:
            vc.run_gallery_capture(self.out_dir, scenes=[self.SCENE])
        self.assertIn("disagrees with the scene", str(raised.exception))
        self.assertFalse((self.out_dir / self.SCENE).exists())
        self.assertFalse((self.out_dir / "gallery-scenes.json").exists())
        self.assertTrue(all(process.terminated for process in self.processes))

    def test_a_non_empty_out_dir_is_refused(self):
        self.out_dir.mkdir()
        (self.out_dir / "stale.png").write_bytes(b"not a frame")
        with self.assertRaises(vc.CaptureError) as raised:
            vc.run_gallery_capture(self.out_dir, scenes=[self.SCENE])
        self.assertIn("non-empty directory", str(raised.exception))
        self.assertEqual(self.processes, [])


if __name__ == "__main__":
    unittest.main()
