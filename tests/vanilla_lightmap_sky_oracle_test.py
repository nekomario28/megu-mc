#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Vanilla light-map / sky / fog bytecode oracle: values, math, drift controls.

Four groups, separated by what they need:

  Evaluator          the reference arithmetic of `LightTexture` with no jar at
                     all: the graded ramp, the torch ramp, the grey floor, the
                     End tint. These are the same texels `client-gpu` pins.
  Pins               the offset pins and the equation windows must be coherent
                     (one signature per scope, no duplicate offsets, a shape
                     window for every method the constants live in).
  DriftControls      negative controls: a one-bit constant shift, a dropped
                     offset, a swapped opcode, a reverted `getSkyDarken` clock
                     and an invented literal must each be rejected. A verifier
                     that cannot fail is not a verifier.
  PinnedJar          the pinned client jar plus the pinned Mojang mappings:
                     regeneration, the `lightmap.rs` comparison and the CLI
                     contract. Skips with a printed reason when an input is
                     absent, because a silent pass there is the false green
                     this oracle exists to remove.
"""

import contextlib
import io
import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_lightmap_sky_oracle as oracle  # noqa: E402

JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))
LIGHTMAP_RS = ROOT / "client-gpu/src/lightmap.rs"

# `data/minecraft/dimension_type/*.json` as the pinned jar ships them. The End
# and the Overworld are `0.0`, the Nether `0.1`; the End's brightness comes from
# `forceBrightLightmap`, never from `ambientLight` (`geo$a` ctor `(.., 1, 0)`).
DIMENSION_AMBIENT_LIGHT = {"overworld": 0.0, "the_nether": 0.1, "the_end": 0.0}


def pinned_values():
    """Every constant the pins name, read from the pinned literal text.

    No jar and no second table: the pin *is* the literal and the offset, so the
    expected value cannot drift away from what the oracle looks for.
    """
    values = {}
    for pins in oracle.CONSTANT_PINS.values():
        for _offset, opcode, text, name in pins[1]:
            if opcode.startswith("fconst"):
                kind, raw = "float", opcode[-1]
            elif opcode.startswith("iconst"):
                kind, raw = "int", ("-1" if opcode == "iconst_m1" else opcode[-1])
            elif opcode in ("bipush", "sipush"):
                kind, raw = "int", text.split()[0]
            else:
                kind, raw = text.split(" ", 1)
            if kind == "float":
                value = oracle.f32(float(raw.rstrip("f")))
            elif kind == "double":
                value = float(raw.rstrip("d"))
            elif kind == "int":
                value = int(raw)
            else:
                raise AssertionError(f"unreadable pinned literal {text!r}")
            if name in values:
                assert oracle.f32_bits(values[name]) == oracle.f32_bits(value), (
                    f"pin {name} carries two values")
            values[name] = value
    return values


def synthetic_facts(values=None):
    """The slice of the extracted facts `check_lightmap_rust` reads."""
    values = dict(pinned_values() if values is None else values)
    return {
        "light_texture": {
            "values": {name: values[name] for name in (
                "end_tint_r", "end_tint_g", "end_tint_b", "end_blend",
                "grey_r", "grey_g", "grey_b", "grey_blend",
                "darken_world_r", "darken_world_g", "darken_world_b")},
            "constants": {},
        },
        "dimension_types": {
            name: {"ambient_light": light,
                   "source": f"data/minecraft/dimension_type/{name}.json"}
            for name, light in DIMENSION_AMBIENT_LIGHT.items()
        },
        "dimension_effects": {
            "dimensions": {
                "overworld": {"force_bright_lightmap": False,
                              "constant_ambient_light": False},
                "nether": {"force_bright_lightmap": False,
                           "constant_ambient_light": True},
                "end": {"force_bright_lightmap": True,
                        "constant_ambient_light": False},
            },
        },
    }


def params(**overrides):
    base = {
        "sky_darken": 1.0,
        "sky_flash": False,
        "block_flicker": 0.0,
        "gamma": 0.5,
        "night_vision_factor": 0.0,
        "darkness_factor": 0.0,
        "darkness_pulse": 0.0,
        "darken_world": 0.0,
        "ambient_light": 0.0,
        "force_bright_lightmap": False,
    }
    base.update(overrides)
    return base


def next_float(value):
    """The next f32 above `value`: a one-bit constant drift."""
    bits = struct.unpack("<I", struct.pack("<f", value))[0]
    return struct.unpack("<f", struct.pack("<I", bits + 1))[0]


def rust_with(replacements):
    """`lightmap.rs` with a set of exact replacements applied."""
    source = LIGHTMAP_RS.read_text()
    for old, new in replacements:
        assert old in source, f"the fixture text is gone: {old!r}"
        source = source.replace(old, new, 1)
    return source


class Evaluator(unittest.TestCase):
    """The reference arithmetic, with no jar and no Rust."""

    def setUp(self):
        self.values = pinned_values()

    def test_f32_helper_is_binary32(self):
        self.assertEqual(oracle.f32_bits(oracle.f32(0.1)), 0x3DCCCCCD)
        self.assertNotEqual(oracle.f32(0.1), 0.1)
        self.assertEqual(oracle.f32(oracle.f32(0.1)), oracle.f32(0.1))

    def test_light_curve_is_the_four_minus_three_ramp(self):
        values = self.values
        self.assertEqual(oracle.get_brightness(values, 0.0, 0), 0.0)
        # `l / (4 - 3l)` at `l = 5 / 15` is `1 / 9`; the retired
        # `l / (3 - 2l)` ramp gave `0.2` there.
        self.assertAlmostEqual(oracle.get_brightness(values, 0.0, 5), 1.0 / 9.0, places=6)
        self.assertEqual(oracle.get_brightness(values, 0.0, 15), 1.0)
        # The dimension floor is `Mth.lerp(ambient, curve, 1.0)`, applied to
        # every level, so a Nether texel never falls below 0.1.
        self.assertAlmostEqual(oracle.get_brightness(values, 0.1, 0), 0.1, places=6)
        self.assertAlmostEqual(oracle.get_brightness(values, 0.25, 0), 0.25, places=6)

    def test_not_gamma_is_one_minus_the_fourth(self):
        self.assertEqual(oracle.gamma_curve(0.0), 0.0)
        self.assertEqual(oracle.gamma_curve(1.0), 1.0)
        self.assertAlmostEqual(oracle.gamma_curve(0.5), 0.9375, places=6)

    def test_sky_brightness_matches_the_vanilla_lift(self):
        values = self.values
        self.assertAlmostEqual(oracle.sky_brightness(values, 0.2, False), 0.24, places=6)
        self.assertEqual(oracle.sky_brightness(values, 0.2, True), 1.0)

    def test_noon_texels_match_the_client_gpu_pins(self):
        # The same texels `client-gpu/src/lightmap.rs` asserts at HEAD: a full
        # torch is white, open sky is the vanilla `251`, a half torch keeps the
        # warm ramp `133,111,82`, and absolute darkness keeps the grey floor.
        values = self.values
        noon = params()
        self.assertEqual(oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, noon, 15, 0)), [252, 252, 252])
        self.assertEqual(oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, noon, 0, 15)), [251, 251, 251])
        self.assertEqual(oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, noon, 7, 0)), [133, 111, 82])
        self.assertEqual(oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, noon, 0, 0)), [25, 25, 25])
        self.assertEqual(oracle.stored_linear_bytes(
            oracle.lightmap_rgb(values, noon, 7, 0)), [61, 41, 22])
        self.assertEqual(oracle.stored_linear_bytes(
            oracle.lightmap_rgb(values, noon, 0, 15)), [246, 246, 246])

    def test_midnight_and_end_keep_their_own_palettes(self):
        values = self.values
        midnight = params(sky_darken=0.2)
        self.assertEqual(oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, midnight, 0, 15)), [80, 80, 125])
        self.assertEqual(oracle.stored_linear_bytes(
            oracle.lightmap_rgb(values, midnight, 0, 15)), [21, 21, 53])
        end = params(force_bright_lightmap=True)
        red, green, blue = oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, end, 0, 0))
        # The End tint `(0.99, 1.12, 1.0)` lifts green over red and blue, and
        # never lands on the grey Overworld floor.
        self.assertGreater(green, red)
        self.assertEqual(red, blue)
        self.assertNotEqual([red, green, blue], [25, 25, 25])

    def test_a_constant_drift_moves_a_reference_texel(self):
        """A drifted constant must reach the texel that constant owns.

        The drift is `1e-4` relative: the byte pin in `lightmap.rs` is a
        quantised view, so a one-ulp shift is below its resolution. Bit-exact
        constant comparison is `check_lightmap_rust`'s job (and
        `test_one_bit_constant_drift_is_reported` covers that path); this
        control proves the evaluator is wired to each constant at all.
        """
        values = dict(self.values)
        cases = (
            ("sky_lift", params(), 0, 15),
            ("sky_bias", params(), 0, 15),
            ("ramp_warm_mul", params(), 7, 0),
            ("grey_blend", params(), 0, 0),
            ("end_blend", params(force_bright_lightmap=True), 0, 0),
            ("darkness_shade_scale",
             params(darkness_factor=1.0, darkness_pulse=1.0), 0, 15),
        )
        for name, case, block, sky in cases:
            reference = oracle.lightmap_rgb(values, case, block, sky)
            drifted = dict(values)
            drifted[name] = oracle.f32(values[name] * (1.0 + 1.0e-4))
            changed = oracle.lightmap_rgb(drifted, case, block, sky)
            self.assertNotEqual(
                changed, reference,
                f"a drift of {name} did not reach ({block}, {sky})")
        self.assertEqual(oracle.vanilla_gamma_bytes(
            oracle.lightmap_rgb(values, params(), 0, 15)), [251, 251, 251])

    def test_day_clock_is_the_eased_dimension_time(self):
        # `DimensionType.timeOfDay(0)` is the eased sunrise phase, and the sky
        # darken pair of complements lands on the clamped cosine.
        self.assertAlmostEqual(oracle.vanilla_time_of_day(6_000), 0.0, places=7)
        self.assertAlmostEqual(oracle.vanilla_time_of_day(18_000), 0.5, places=7)
        values = self.values
        self.assertAlmostEqual(oracle.sky_darken(values, 6_000, 0.0, 0.0), 1.0, places=6)
        self.assertAlmostEqual(oracle.sky_darken(values, 18_000, 0.0, 0.0), 0.2, places=6)
        self.assertAlmostEqual(oracle.sky_darken(values, 0, 0.0, 0.0), 0.704_297_5, places=5)
        self.assertAlmostEqual(oracle.sky_darken(values, 6_000, 1.0, 0.0), 0.75, places=6)
        self.assertAlmostEqual(oracle.sky_darken(values, 6_000, 1.0, 1.0), 0.578_125, places=6)

    def test_storage_transform_is_the_srgb_pair(self):
        # Linear storage in eight bits is only honest above the shadow band:
        # one linear code near black is worth a dozen display codes.
        for gamma_byte in (25, 67, 128, 190, 251):
            stored = oracle.stored_linear_bytes([gamma_byte / 255.0] * 3)[0]
            displayed = oracle.round_trip_gamma(stored)
            self.assertAlmostEqual(displayed, gamma_byte, delta=4.0)


class Pins(unittest.TestCase):
    """The pin tables, with no jar."""

    def test_every_scope_has_one_signature_and_unique_offsets(self):
        for table in (oracle.CONSTANT_PINS, oracle.MEMBER_PINS):
            for scope, (signature, pins) in table.items():
                self.assertTrue(signature, scope)
                offsets = [pin[0] for pin in pins]
                self.assertEqual(offsets, sorted(set(offsets)),
                                 f"{scope} pins an offset twice")

    def test_every_shape_belongs_to_a_pinned_method(self):
        for scope, name in oracle.SHAPE_PINS:
            self.assertTrue(scope in oracle.CONSTANT_PINS
                            or scope in oracle.MEMBER_PINS,
                            f"shape {scope}/{name} has no pinned method")
            shape = oracle.parse_shape(oracle.SHAPE_PINS[(scope, name)])
            offsets = [offset for offset, _ in shape]
            self.assertEqual(offsets, sorted(set(offsets)),
                             f"{scope}/{name} pins an offset twice")

    def test_every_member_pin_names_an_official_owner(self):
        for scope, (_signature, pins) in oracle.MEMBER_PINS.items():
            for _offset, _opcode, role, member in pins:
                self.assertRegex(member, r"^[A-Za-z_][A-Za-z0-9_]*$", scope)
                self.assertTrue(oracle.expected_class(role).startswith(
                    "net.minecraft") or role in oracle.CLASSES, role)

    def test_pinned_values_are_the_expected_lightmap_constants(self):
        values = pinned_values()
        for name, expected in (
                ("sky_lift", 0.95), ("sky_bias", 0.05), ("sky_tint_blend", 0.35),
                ("flicker_bias", 1.5), ("end_blend", 0.25), ("grey_blend", 0.04),
                ("darkness_shade_scale", 0.45), ("byte_scale", 255.0)):
            self.assertEqual(oracle.f32_bits(values[name]),
                             oracle.f32_bits(expected), name)

    def test_shape_parser_rejects_an_odd_pin(self):
        with self.assertRaises(oracle.FactsError):
            oracle.parse_shape("0 ldc 2")


class DriftControls(unittest.TestCase):
    """Each control breaks one link and must be reported, never absorbed."""

    def setUp(self):
        self.facts = synthetic_facts()
        self.source = LIGHTMAP_RS.read_text()

    def test_clean_source_has_no_problem(self):
        self.assertEqual(oracle.check_lightmap_rust(self.source, self.facts), [])

    def test_one_bit_constant_drift_is_reported(self):
        drift = repr(next_float(0.04))
        drifted = rust_with([
            ("const LIGHTMAP_GREY_BLEND: f32 = 0.04;",
             f"const LIGHTMAP_GREY_BLEND: f32 = {drift};"),
        ])
        problems = oracle.check_lightmap_rust(drifted, self.facts)
        self.assertTrue(any("LIGHTMAP_GREY_BLEND" in problem for problem in problems),
                        problems)

    def test_vector_constant_drift_is_reported(self):
        drifted = rust_with([("const DARKEN_WORLD_TINT: [f32; 3] = [0.7, 0.6, 0.6];",
                              "const DARKEN_WORLD_TINT: [f32; 3] = [0.7, 0.6, 0.61];")])
        problems = oracle.check_lightmap_rust(drifted, self.facts)
        self.assertTrue(any("DARKEN_WORLD_TINT" in problem for problem in problems),
                        problems)

    def test_equation_drift_is_reported(self):
        drifted = rust_with([
            ("let green = ramp * ((ramp * 0.6 + 0.4) * 0.6 + 0.4);",
             "let green = ramp * ((ramp * 0.6 + 0.4) * 0.6 + 0.4000001);"),
        ])
        problems = oracle.check_lightmap_rust(drifted, self.facts)
        self.assertTrue(any("green" in problem or "0.6 + 0.4" in problem
                            for problem in problems), problems)

    def test_invented_literal_is_reported(self):
        drifted = rust_with([
            ("let mut color = [red, green, blue];",
             "let mut color = [red * 0.93, green, blue];"),
        ])
        problems = oracle.check_lightmap_rust(drifted, self.facts)
        self.assertTrue(any("no bytecode owner" in problem for problem in problems),
                        problems)

    def test_reverting_the_sky_clock_is_reported(self):
        drifted = rust_with([
            ("let time_of_day = megu_kernel::vanilla_time_of_day("
             "(world_time_ticks % 24_000) as i64);",
             "let time_of_day = ((world_time_ticks % 24_000) as f32 / 24_000.0 "
             "- 0.25).rem_euclid(1.0);"),
        ])
        problems = oracle.check_lightmap_rust(drifted, self.facts)
        self.assertTrue(any("DimensionType.timeOfDay" in problem for problem in problems),
                        problems)

    def test_end_ambient_matches_datapack_and_drift_fails(self):
        # The datapack says 0.0 and lightmap.rs now matches 0.0 directly, so
        # no registered divergence remains and drifting back to 0.25 fails.
        self.assertEqual(oracle.check_lightmap_rust(self.source, self.facts), [])
        self.assertIsNone(oracle.registered_mismatch("END_AMBIENT_LIGHT", 0.25))
        drifted = self.source.replace(
            "pub const END_AMBIENT_LIGHT: f32 = 0.0;",
            "pub const END_AMBIENT_LIGHT: f32 = 0.25;",
            1,
        )
        self.assertNotEqual(oracle.check_lightmap_rust(drifted, self.facts), [])
        facts = synthetic_facts()
        facts["light_texture"]["values"]["end_tint_r"] = 0.98
        self.assertNotEqual(oracle.check_lightmap_rust(self.source, facts), [])

    def test_one_bit_constant_drift_fails_the_pin_comparison(self):
        expected = pinned_values()["sky_lift"]
        self.assertTrue(oracle.same_constant(expected, ("float", expected)))
        self.assertFalse(oracle.same_constant(expected, ("float", next_float(expected))))
        self.assertFalse(oracle.same_constant(255.0, ("float", 255.00001)))

    def test_a_dropped_offset_is_rejected(self):
        pin = (60, "ldc", "float 0.95f", "sky_lift")
        body = [(59, "fload_3", ""), (62, "fmul", "")]
        with self.assertRaises(oracle.FactsError):
            oracle.extract_constants({"sig": body}, "light_texture.update", [pin],
                                     "sig", "gey")

    def test_a_swapped_opcode_is_rejected(self):
        pin = (60, "ldc", "float 0.95f", "sky_lift")
        body = [(60, "fconst_1", "")]
        with self.assertRaises(oracle.FactsError):
            oracle.extract_constants({"sig": body}, "light_texture.update", [pin],
                                     "sig", "gey")

    def test_a_drifted_literal_text_is_rejected(self):
        pin = (60, "ldc", "float 0.95f", "sky_lift")
        body = [(60, "ldc", "#1 // float 0.96f")]
        with self.assertRaises(oracle.FactsError):
            oracle.extract_constants({"sig": body}, "light_texture.update", [pin],
                                     "sig", "gey")

    def test_a_swapped_equation_opcode_fails_the_shape(self):
        name = "texel_ramp"
        shape = oracle.parse_shape(oracle.SHAPE_PINS[("light_texture.update", name)])
        body = [(offset, opcode) for offset, opcode in shape]
        self.assertEqual(len(body), len(shape))
        drifted = list(body)
        index = 5
        drifted[index] = (drifted[index][0], "fadd")
        with self.assertRaises(oracle.FactsError):
            oracle.verify_shape(
                [(offset, opcode, "") for offset, opcode in drifted],
                "light_texture.update", name,
                [(offset, opcode) for offset, opcode in body])

    def test_reference_validation_rejects_a_non_monotone_table(self):
        rows = [{
            "name": "synthetic",
            "params": params(),
            "texels": [
                {"block_light": 15, "sky_light": 0, "rgb": [0.2, 0.2, 0.2],
                 "vanilla_rgba": [51, 51, 51, 255], "stored_rgba": [4, 4, 4, 255],
                 "round_trip_gamma": [52.0, 52.0, 52.0]},
                {"block_light": 7, "sky_light": 0, "rgb": [0.5, 0.5, 0.5],
                 "vanilla_rgba": [127, 127, 127, 255],
                 "stored_rgba": [51, 51, 51, 255],
                 "round_trip_gamma": [127.1, 127.1, 127.1]},
            ],
        }]
        with self.assertRaises(oracle.FactsError):
            oracle.validate_reference(rows)


class PinnedJar(unittest.TestCase):
    """The pinned client jar and mappings: regeneration and the CLI contract."""

    def setUp(self):
        if not JAR.is_file() or not MAPPINGS.is_file():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")

    def run_cli(self, *arguments):
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            status = oracle.main(list(arguments))
        return status, stdout.getvalue(), stderr.getvalue()

    def test_extraction_reproduces_every_pin(self):
        """Every offset pin, member pin and equation window matches the jar."""
        status, output, error = self.run_cli("--json", os.devnull)
        self.assertEqual(status, 0, error)
        status, output, error = self.run_cli("--dump")
        self.assertEqual(status, 0, error)
        facts = json.loads(output)
        self.assertEqual(facts["jar_sha1"], oracle.CLIENT_JAR_SHA1)
        self.assertGreater(len(facts["equation_shapes"]), 20)
        # The dimension floors come out of the jar's datapack, and the effects
        # flags out of the constructors.
        self.assertEqual(facts["dimension_types"]["the_end"]["ambient_light"], 0.0)
        self.assertEqual(facts["dimension_types"]["the_nether"]["ambient_light"], 0.1)
        self.assertTrue(facts["dimension_effects"]["dimensions"]["end"]["force_bright_lightmap"])
        self.assertTrue(facts["dimension_effects"]["dimensions"]["nether"]["constant_ambient_light"])
        self.assertFalse(facts["dimension_effects"]["dimensions"]["overworld"]["force_bright_lightmap"])
        # The reference table is the evaluated 16x16 lane and is quantisation
        # honest by construction.
        self.assertEqual(len(facts["reference"]["parameter_sets"]), 8)
        self.assertEqual(facts["reference"]["fog_colors"]["lava"], [0.6, 0.1, 0.0])
        self.assertEqual(facts["reference"]["fog_colors"]["powder_snow"],
                         [0.623, 0.734, 0.785])
        self.assertEqual(facts["reference"]["fog_colors"]["water_transition_ms"], 5000.0)

    def test_the_module_pin_matches_the_oracle_output(self):
        """Every emitted vector must still be in `lightmap.rs`: no stale pin."""
        status, output, error = self.run_cli("--dump")
        self.assertEqual(status, 0, error)
        facts = json.loads(output)
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            oracle.emit_rust_test(facts)
        emitted = [line.strip() for line in stdout.getvalue().splitlines()
                   if line.strip().startswith("(")]
        self.assertTrue(emitted)
        source = LIGHTMAP_RS.read_text()
        for line in emitted:
            self.assertIn(line, source, f"lightmap.rs pin is stale: {line}")

    def test_verify_matches_the_lightmap_module(self):
        status, _stdout, stderr = self.run_cli("--verify")
        self.assertEqual(status, 0, stderr)
        self.assertNotIn("lightmap:", stderr)

    def test_strict_passes_with_zero_divergences(self):
        status, _stdout, stderr = self.run_cli("--verify", "--strict")
        self.assertEqual(status, 0, stderr)
        self.assertEqual(stderr.strip(), "")

    def test_missing_inputs_fail_closed(self):
        missing = str(ROOT / "does-not-exist.jar")
        status, _stdout, stderr = self.run_cli("--verify", "--jar", missing)
        self.assertEqual(status, 2, stderr)
        status, _stdout, stderr = self.run_cli(
            "--verify", "--jar", missing, "--allow-missing-oracle")
        self.assertEqual(status, 0, stderr)
        status, _stdout, _stderr = self.run_cli(
            "--verify", "--jar", missing, "--allow-missing-oracle", "--strict")
        self.assertEqual(status, 2)

    def test_a_drifted_jar_is_rejected(self):
        with tempfile.NamedTemporaryFile(suffix=".jar") as handle:
            handle.write(b"not the pinned jar")
            handle.flush()
            status, _stdout, stderr = self.run_cli("--verify", "--jar", handle.name)
            self.assertEqual(status, 2, stderr)
            self.assertIn("not the pinned 1.21.1 client jar", stderr)


if __name__ == "__main__":
    unittest.main()
