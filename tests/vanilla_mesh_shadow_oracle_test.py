#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Vanilla block-model shadow / AO bytecode oracle: math, pins, drift, jar.

Four groups, separated by what they need:

  Evaluator      the reference arithmetic with no jar at all: the corner blend,
                 the packed-light read, `ClientLevel.getShade`, the AO
                 admission gate and the greedy ramp's divergences. The scalar
                 fixture each test reads is the oracle value set, and the
                 `PinnedJar` group proves the fixture is the extraction's.
  Pins           the offset pins must be coherent (unique offsets, one
                 signature per scope, a window for every equation, four sample
                 slots per table) before any of them is trusted.
  DriftControls  negative controls: a shifted brightness, a dropped zero
                 substitution, a lost gate fallback, a wrong `AO_SHADE` table
                 and an unrecognised greedy rule must each be rejected. A
                 verifier that cannot fail is not a verifier.
  PinnedJar      the pinned client jar plus the pinned Mojang mappings:
                 regeneration, the canonical vectors, the greedy ramp's
                 divergence set, the `ambient_occlusion.rs` comparison and the
                 CLI contract. Skips with a printed reason when an input is
                 absent, because a silent pass there is the false green this
                 oracle exists to remove.
"""

import contextlib
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_mesh_shadow_oracle as oracle  # noqa: E402

JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))
OCCLUSION_RS = ROOT / "client-port/src/ambient_occlusion.rs"
MESH_RS = ROOT / "client-port/src/mesh.rs"
MESHER_RS = ROOT / "client-port/src/mesher.rs"

# The oracle's own scalar values, as `BlockBehaviour.getShadeBrightness` and
# `AmbientOcclusionFace` define them. The `PinnedJar` group asserts that the
# extraction produces exactly these, so this is a fixture, not a second source.
SHADE_BRIGHTNESS = {"full_cube": 0.2, "open": 1.0}
CORNER_WEIGHT = 0.25
BLEND_SHIFT = 2
BLEND_MASK = 0x00FF00FF
EMISSIVE_LIGHT = 15728880
BLOCK_SHIFT = 20
SKY_SHIFT = 4
CONSTANT_AMBIENT = 0.9


def facts():
    """A fact set carrying only what the pure arithmetic reads."""
    return {
        "shade_brightness": dict(SHADE_BRIGHTNESS),
        "ambient_occlusion_face": {
            "corner_weight": CORNER_WEIGHT,
            "blend": {"shift": BLEND_SHIFT, "mask": BLEND_MASK},
        },
        "light_color": {
            "emissive_light": EMISSIVE_LIGHT,
            "block_shift": BLOCK_SHIFT,
            "sky_shift": SKY_SHIFT,
        },
        "face_shade": {
            "constant_ambient_light": CONSTANT_AMBIENT,
            "unshaded": [1.0, CONSTANT_AMBIENT],
            "directions": {
                "DOWN": {"conditional": True, "values": [CONSTANT_AMBIENT, 0.5]},
                "UP": {"conditional": True, "values": [CONSTANT_AMBIENT, 1.0]},
                "NORTH": {"conditional": False, "values": [0.8]},
                "SOUTH": {"conditional": False, "values": [0.8]},
                "WEST": {"conditional": False, "values": [0.6]},
                "EAST": {"conditional": False, "values": [0.6]},
            },
        },
    }


class Evaluator(unittest.TestCase):
    """The reference arithmetic, with no jar."""

    def test_f32_helper_is_binary32(self):
        self.assertEqual(oracle.f32(0.1), 0.10000000149011612)
        self.assertEqual(oracle.f32_bits(oracle.f32(0.2)), 0x3E4CCCCD)
        self.assertNotEqual(oracle.f32_bits(0.4), oracle.f32_bits(0.2) * 2)

    def test_brightness_bands_are_the_five_step_table(self):
        bands = oracle.brightness_bands(facts())
        self.assertEqual([oracle.f32_bits(value) for value in bands],
                         [oracle.f32_bits(value)
                          for value in (1.0, 0.8, 0.6, 0.4, 0.2)])
        self.assertEqual(bands[0], SHADE_BRIGHTNESS["open"])
        self.assertEqual(bands[-1], oracle.f32(SHADE_BRIGHTNESS["full_cube"]))

    def test_blend_substitutes_zero_and_truncates(self):
        table = facts()
        centre = oracle.pack_light(table, 7, 9)
        self.assertEqual(oracle.blend_light(table, 0, 0, 0, centre), centre)
        # 15 + 14 + 13 + 12 = 54 across the sky lane, 54 >> 2 = 13.
        self.assertEqual(
            oracle.blend_light(table, oracle.pack_light(table, 0, 15),
                               oracle.pack_light(table, 0, 14),
                               oracle.pack_light(table, 0, 13),
                               oracle.pack_light(table, 0, 12)),
            oracle.pack_light(table, 0, 13))
        # A round-half-up would have made this 1; vanilla truncates.
        self.assertEqual(
            oracle.blend_light(table, oracle.pack_light(table, 0, 2),
                               oracle.pack_light(table, 0, 0),
                               oracle.pack_light(table, 0, 0),
                               oracle.pack_light(table, 0, 0)),
            oracle.pack_light(table, 0, 0))

    def test_blend_lanes_are_independent(self):
        table = facts()
        self.assertEqual(
            oracle.blend_light(table, oracle.pack_light(table, 12, 0),
                               oracle.pack_light(table, 4, 0),
                               oracle.pack_light(table, 0, 15),
                               oracle.pack_light(table, 0, 15)),
            oracle.pack_light(table, 4, 7))

    def test_get_light_color_is_the_packed_pair_with_the_emission_clamp(self):
        table = facts()
        cell = oracle.cell(light=oracle.pack_light(table, 4, 12), emission=9)
        self.assertEqual(oracle.get_light_color(table, cell),
                         oracle.pack_light(table, 4, 12))
        cell = oracle.cell(light=oracle.pack_light(table, 4, 3), emission=9)
        self.assertEqual(oracle.get_light_color(table, cell),
                         oracle.pack_light(table, 4, 9),
                         "an emissive cell lifts its own sky term to the emission")
        cell = oracle.cell(light=oracle.pack_light(table, 4, 3),
                           emission=9, emissive_rendering=True)
        self.assertEqual(oracle.get_light_color(table, cell), EMISSIVE_LIGHT)

    def test_face_shade_is_the_client_level_table(self):
        table = facts()
        shaded = {name: oracle.face_shade(table, name) for name in oracle.FACES}
        self.assertEqual([oracle.f32_bits(shaded[name]) for name in oracle.FACES],
                         [oracle.f32_bits(value)
                          for value in (0.5, 1.0, 0.8, 0.8, 0.6, 0.6)])
        nether = {name: oracle.face_shade(table, name, constant_ambient=True)
                  for name in oracle.FACES}
        self.assertEqual([oracle.f32_bits(nether[name]) for name in oracle.FACES],
                         [oracle.f32_bits(value)
                          for value in (0.9, 0.9, 0.8, 0.8, 0.6, 0.6)])
        self.assertEqual(oracle.face_shade(table, "NORTH", shaded=False), 1.0)
        self.assertEqual(
            oracle.face_shade(table, "NORTH", shaded=False, constant_ambient=True),
            CONSTANT_AMBIENT)

    def test_ao_gate_is_the_three_way_admission_test(self):
        table = facts()
        self.assertTrue(oracle.ao_gate(table))
        self.assertFalse(oracle.ao_gate(table, emission=15),
                         "a glowstone face is never ambient-occluded")
        self.assertFalse(oracle.ao_gate(table, model_ambient_occlusion=False))
        self.assertFalse(oracle.ao_gate(table, use_ambient_occlusion=False),
                         "smooth lighting off disables AO on every quad")

    def test_count_ramp_is_the_two_bit_ramp(self):
        table = facts()
        values = oracle.count_ramp_values(table)
        self.assertEqual([oracle.f32_bits(value) for value in values],
                         [oracle.f32_bits(value)
                          for value in (0.4, 0.6, 0.8, 1.0)])
        self.assertEqual(oracle.count_ramp(sides=0, diagonal=0, both=False), 3)
        self.assertEqual(oracle.count_ramp(sides=2, diagonal=1, both=True), 0)
        self.assertEqual(oracle.count_ramp(sides=1, diagonal=0, both=False), 2)

    def test_the_ramp_diverges_exactly_where_the_gate_breaks_the_alias(self):
        comparison = oracle.count_ramp_comparison(facts())
        self.assertEqual(comparison["cases"], 32)
        self.assertEqual(comparison["divergence_count"], 6)
        rows = {(tuple(row["sides"]), row["diagonal_occluded"],
                 row["gate_cells_occluded"]): row
                for row in comparison["divergences"]}
        # Two occluded sides whose front-adjacent gate cells are open: the
        # diagonal participates, so vanilla keeps 0.6 where the ramp floors at
        # 0.4. A two-high wall (gate closed) agrees with the ramp, which is why
        # the ramp's collapse is only right when the gate correlates.
        both_sides = rows[((1, 1), 0, 0)]
        self.assertEqual(both_sides["vanilla"], oracle.f32(0.6))
        self.assertEqual(both_sides["count_ramp"], oracle.f32(0.4))
        # One occluded side with both gate cells occluding: vanilla substitutes
        # the open side into the diagonal and darkens, the ramp does not.
        one_side = rows[((1, 0), 0, 2)]
        self.assertEqual(one_side["vanilla"], oracle.f32(0.6))
        self.assertEqual(one_side["count_ramp"], oracle.f32(0.8))

    def test_reachable_corner_values_stop_at_four_without_an_inset(self):
        comparison = oracle.count_ramp_comparison(facts())
        self.assertEqual(
            [oracle.f32_bits(value)
             for value in comparison["reachable_corner_values"]],
            [oracle.f32_bits(value) for value in (1.0, 0.8, 0.6, 0.4)])


class Pins(unittest.TestCase):
    """The offset pins must be coherent before anything is trusted."""

    def test_every_scope_has_one_signature_and_unique_offsets(self):
        for scope, (signature, pins) in oracle.CONSTANT_PINS.items():
            self.assertTrue(signature, scope)
            # One offset may carry two names when the compiler shares a literal
            # (`getShade` answers 0.8 for two faces); a name may not move.
            names = [(offset, name) for offset, _opcode, _text, name in pins]
            self.assertEqual(len(names), len(set(names)),
                             f"{scope} pins one name twice")
            for offset, _opcode, _text, name in pins:
                same = {row[2] for row in pins if row[0] == offset}
                self.assertEqual(len(same), 1,
                                 f"{scope}/{name} shares offset {offset} with a "
                                 f"different literal: {sorted(same)}")
        for scope, (signature, pins) in oracle.MEMBER_PINS.items():
            self.assertTrue(signature, scope)
            offsets = [offset for offset, *_rest in pins]
            self.assertEqual(len(offsets), len(set(offsets)),
                             f"{scope} pins an offset twice")
        for _offset, _opcode, _slot, name in oracle.LOCAL_PINS:
            self.assertTrue(name)

    def test_every_local_slot_and_name_is_unique(self):
        slots = [slot for _offset, _opcode, slot, _name in oracle.LOCAL_PINS]
        names = [name for _offset, _opcode, _slot, name in oracle.LOCAL_PINS]
        self.assertEqual(len(slots), len(set(slots)))
        self.assertEqual(len(names), len(set(names)))
        for prefix in ("side0", "side1", "side2", "side3", "diagonal0",
                       "diagonal1", "diagonal2", "diagonal3", "open0", "open1",
                       "open2", "open3", "centre"):
            self.assertTrue(any(name.startswith(prefix) for name in names), prefix)

    def test_every_corner_window_reads_four_samples_and_a_weight(self):
        for corner, window in oracle.CORNER_WINDOWS.items():
            self.assertEqual(len(window), 6, corner)
            self.assertEqual(window[4][2], "float 0.25f", corner)
            self.assertTrue(window[5][1] == "fstore", corner)
        for corner, window in oracle.BLEND_WINDOWS.items():
            self.assertEqual(len(window), 4, corner)
        for corner in oracle.CORNERS:
            self.assertIn(corner, oracle.VERTEX_WINDOWS)

    def test_the_gate_pairs_are_two_distinct_open_flags_each(self):
        names = [name for _offset, _opcode, _operand, name in oracle.GATE_PINS]
        for index in range(4):
            self.assertIn(f"diagonal{index}_gate_open_a", names)
            self.assertIn(f"diagonal{index}_gate_open_b", names)
            self.assertIn(f"diagonal{index}_fallback", names)
        self.assertEqual(len(names), len(set(names)))

    def test_every_shape_window_covers_all_six_faces(self):
        self.assertEqual(tuple(oracle.SHAPE_WINDOWS), oracle.FACES)
        for face, window in oracle.SHAPE_WINDOWS.items():
            self.assertEqual(len(window), 7, face)
            self.assertEqual([entry[1] for entry in window],
                             ["iconst_1", "ldc_w", "ldc_w", "invokevirtual",
                              "iconst_0", "invokevirtual", "invokevirtual"], face)

    def test_every_equation_window_names_a_pinned_method(self):
        windows = oracle._equation_windows()
        scopes = set(oracle.CONSTANT_PINS)
        for name in windows:
            scope = name.split("/")[0]
            if scope == "calculate_shape":
                self.assertIn("model_block_renderer.calculate_shape", scopes)
            else:
                self.assertIn(scope, scopes, name)

    def test_no_compare_scopes_are_the_two_halves_of_the_ao_path(self):
        roles = [role for role, _signature in oracle.NO_COMPARE_SCOPES]
        self.assertEqual(roles, ["ao_face", "vertex_consumer"])
        for role in roles:
            self.assertIn(role, oracle.CLASSES)

    def test_the_enum_scopes_are_disassembled(self):
        for role in oracle.ENUM_SCOPES:
            self.assertIn(role, oracle.BODY_ROLES)


class DriftControls(unittest.TestCase):
    """Negative controls: each real defect class must be rejected."""

    def test_clean_module_has_no_problem(self):
        problems = oracle.check_occlusion_rust(OCCLUSION_RS.read_text(), facts())
        self.assertEqual(problems, [])

    def test_a_flattened_five_step_table_is_reported(self):
        drifted = OCCLUSION_RS.read_text().replace(
            "pub const AO_BRIGHTNESS: [f32; 5] = [1.0, 0.8, 0.6, 0.4, 0.2];",
            "pub const AO_BRIGHTNESS: [f32; 5] = [1.0, 0.8, 0.6, 0.4, 0.4];")
        problems = oracle.check_occlusion_rust(drifted, facts())
        self.assertTrue(any("AO_BRIGHTNESS" in problem for problem in problems),
                        problems)

    def test_a_drifted_shade_brightness_is_reported(self):
        drifted = OCCLUSION_RS.read_text().replace(
            "pub const SHADE_BRIGHTNESS_FULL_CUBE: f32 = 0.2;",
            "pub const SHADE_BRIGHTNESS_FULL_CUBE: f32 = 0.25;")
        problems = oracle.check_occlusion_rust(drifted, facts())
        self.assertTrue(any("SHADE_BRIGHTNESS_FULL_CUBE" in problem
                            for problem in problems), problems)

    def test_a_lost_zero_substitution_is_reported(self):
        body = oracle.rust_function_body(OCCLUSION_RS.read_text(), "blend")
        self.assertIn("== 0", body)
        drifted = OCCLUSION_RS.read_text().replace(
            "if value.0 == 0 { centre } else { value }", "value")
        problems = oracle.check_occlusion_rust(drifted, facts())
        self.assertTrue(any("substitute a zero sample" in problem
                            for problem in problems), problems)

    def test_a_rounded_average_is_reported(self):
        drifted = OCCLUSION_RS.read_text().replace(">> 2) as u8", ">> 1) as u8")
        problems = oracle.check_occlusion_rust(drifted, facts())
        self.assertTrue(any("shift by 2" in problem for problem in problems),
                        problems)

    def test_a_lost_gate_fallback_is_reported(self):
        drifted = OCCLUSION_RS.read_text().replace(
            "samples.sides[0]", "samples.diagonals[0]")
        problems = oracle.check_occlusion_rust(drifted, facts())
        self.assertTrue(any("side sample 0" in problem for problem in problems),
                        problems)

    def test_a_drifted_ao_shade_table_is_reported(self):
        source = "    const AO_SHADE: [f32; 4] = [0.4, 0.6, 0.8, 0.9];"
        problems = oracle.check_ao_shade(source, facts(), "renderer.rs")
        self.assertEqual(len(problems), 1)
        source = "    const AO_SHADE: [f32; 4] = [0.4, 0.6, 0.8, 1.0];"
        self.assertEqual(oracle.check_ao_shade(source, facts(), "renderer.rs"), [])

    def test_the_wgsl_ao_shade_form_is_read(self):
        source = "const AO_SHADE = array<f32, 4>(0.4, 0.6, 0.9, 1.0);"
        problems = oracle.check_ao_shade(source, facts(), "subworld_render.rs")
        self.assertEqual(len(problems), 1)
        source = "const AO_SHADE = array<f32, 4>(0.4, 0.6, 0.8, 1.0);"
        self.assertEqual(
            oracle.check_ao_shade(source, facts(), "subworld_render.rs"), [])

    def test_a_reintroduced_ramp_is_reported(self):
        """The occupancy-count rule is the defect class; it must fail closed.

        `mesh.rs` no longer carries it, so this control rebuilds the rule the
        audit found divergent and proves the checker still rejects it.
        """
        ramp = facts()
        ramp["count_ramp"] = oracle.count_ramp_comparison(ramp)
        legacy = ("fn shade_fast() -> u32 { let both = a & b; "
                  "if both != 0 { 0 } else { 3 - a - b - d } }")
        reported = oracle.check_mesh_rust(legacy, ramp)
        self.assertTrue(any("ramp is back" in entry["text"]
                            for entry in reported), reported)
        self.assertTrue(any("diverges" in entry["text"] for entry in reported))

    def test_an_empty_greedy_rule_fails_closed(self):
        ramp = facts()
        ramp["count_ramp"] = oracle.count_ramp_comparison(ramp)
        unrecognised = oracle.check_mesh_rust("fn unrelated() {}", ramp)
        self.assertTrue(any("cannot be certified" in entry["text"]
                            for entry in unrecognised), unrecognised)

    def test_a_vanilla_shaped_greedy_rule_stops_the_finding(self):
        ramp = facts()
        ramp["count_ramp"] = oracle.count_ramp_comparison(ramp)
        fixed = ("fn shade_fast() -> u32 { CORNER_SAMPLES[0]; centre_full; "
                 "crate::ambient_occlusion::gate_open(true, 0); ao_slot; "
                 "AO_LEVEL_CLOSED; 0 }")
        self.assertEqual(oracle.check_mesh_rust(fixed, ramp), [])

    def test_a_half_fixed_greedy_rule_is_reported(self):
        """Every landmark is required: dropping the centre term reopens the P0."""
        ramp = facts()
        ramp["count_ramp"] = oracle.count_ramp_comparison(ramp)
        half = ("fn shade_fast() -> u32 { CORNER_SAMPLES[0]; gate_open; "
                "ao_slot; AO_LEVEL_CLOSED; 0 }")
        reported = oracle.check_mesh_rust(half, ramp)
        self.assertTrue(any("centre_full" in entry["text"] for entry in reported),
                        reported)


class PinnedJar(unittest.TestCase):
    """The pinned jar and mappings: regeneration, vectors and the CLI contract.

    Skips with a printed reason when an input is absent. A silent pass here is
    the false green this oracle exists to remove.
    """

    @classmethod
    def setUpClass(cls):
        missing = [str(path) for path in (JAR, MAPPINGS) if not path.is_file()]
        if missing:
            raise unittest.SkipTest(
                "bytecode tier unverified: set MEGU_VANILLA_CLIENT_JAR / "
                "MEGU_VANILLA_MAPPINGS (missing " + ", ".join(missing) + ")")
        payload = JAR.read_bytes()
        with tempfile.TemporaryDirectory(prefix="megu-mesh-shadow-test-") as work:
            cls.facts = oracle.build(oracle.PinnedJar(payload, Path(work)),
                                     oracle.Mappings(MAPPINGS.read_text()))

    def test_every_pin_reproduces(self):
        facts = self.facts
        self.assertEqual(facts["minecraft"], "1.21.1")
        self.assertEqual(facts["jar_sha1"], oracle.CLIENT_JAR_SHA1)
        self.assertEqual(facts["directions"]["order"], list(oracle.FACES))
        for name in oracle.FACES:
            self.assertEqual(facts["directions"]["table"][name]["data3d"],
                             oracle.FACES.index(name))

    def test_the_fixture_is_the_extraction(self):
        facts = self.facts
        self.assertEqual(facts["shade_brightness"]["full_cube"],
                         oracle.f32(SHADE_BRIGHTNESS["full_cube"]))
        self.assertEqual(facts["shade_brightness"]["open"],
                         oracle.f32(SHADE_BRIGHTNESS["open"]))
        self.assertEqual(facts["ambient_occlusion_face"]["corner_weight"],
                         oracle.f32(CORNER_WEIGHT))
        self.assertEqual(facts["ambient_occlusion_face"]["blend"]["shift"],
                         BLEND_SHIFT)
        self.assertEqual(facts["ambient_occlusion_face"]["blend"]["mask"],
                         BLEND_MASK)
        self.assertEqual(facts["light_color"]["emissive_light"], EMISSIVE_LIGHT)
        self.assertEqual(facts["light_color"]["block_shift"], BLOCK_SHIFT)
        self.assertEqual(facts["light_color"]["sky_shift"], SKY_SHIFT)
        self.assertEqual(facts["face_shade"]["constant_ambient_light"],
                         oracle.f32(CONSTANT_AMBIENT))

    def test_the_sample_order_comes_from_the_jar(self):
        table = self.facts["adjacency"]["table"]
        self.assertEqual(table["DOWN"]["directions"],
                         ["WEST", "EAST", "NORTH", "SOUTH"])
        self.assertEqual(table["UP"]["directions"],
                         ["EAST", "WEST", "NORTH", "SOUTH"])
        for name in oracle.FACES:
            row = table[name]
            self.assertTrue(row["do_non_cubic_weight"], name)
            self.assertEqual(len(set(row["directions"])), 4, name)
            for key in ("vert0", "vert1", "vert2", "vert3"):
                self.assertEqual(len(row["weights"][key]), 8, f"{name}/{key}")
                self.assertEqual(sorted(row["indices"][key]),
                                 sorted(row["indices"][key]), f"{name}/{key}")
        self.assertEqual(self.facts["vertex_remap"]["table"]["DOWN"], [0, 1, 2, 3])
        self.assertEqual(self.facts["vertex_remap"]["table"]["UP"], [2, 3, 0, 1])

    def test_the_corner_pairing_is_the_jars(self):
        corners = self.facts["ambient_occlusion_face"]["corners"]
        self.assertEqual(corners["g"]["sides"], [3, 0])
        self.assertEqual(corners["h"]["sides"], [2, 0])
        self.assertEqual(corners["i"]["sides"], [2, 1])
        self.assertEqual(corners["j"]["sides"], [3, 1])
        self.assertEqual([corners[corner]["diagonal"] for corner in oracle.CORNERS],
                         [1, 0, 2, 3])
        self.assertEqual(self.facts["ambient_occlusion_face"]["diagonal_gate"]["pairs"],
                         {"0": [2, 0], "1": [3, 0], "2": [2, 1], "3": [3, 1]})

    def test_the_face_shade_table_comes_from_the_jar(self):
        table = self.facts["face_shade"]["directions"]
        self.assertEqual([oracle.f32_bits(table[name]["values"][0])
                          for name in oracle.FACES],
                         [oracle.f32_bits(value)
                          for value in (0.9, 0.9, 0.8, 0.8, 0.6, 0.6)])
        self.assertEqual(table["DOWN"]["values"][1], oracle.f32(0.5))
        self.assertEqual(table["UP"]["values"][1], oracle.f32(1.0))
        self.assertEqual(self.facts["face_shade"]["switch_cases"],
                         {"DOWN": 1, "UP": 2, "NORTH": 3, "SOUTH": 4,
                          "WEST": 5, "EAST": 6})

    def test_the_ao_gate_is_the_three_way_test(self):
        members = self.facts["ao_gate"]["members"]
        self.assertEqual([row["member"] for row in members],
                         ["useAmbientOcclusion", "getLightEmission",
                          "useAmbientOcclusion"])
        self.assertEqual(members[1]["class"],
                         "net.minecraft.world.level.block.state.BlockState")

    def test_there_is_no_render_time_quad_diagonal_test(self):
        self.assertFalse(self.facts["quad_flip"]["present"])
        self.assertEqual(self.facts["quad_flip"]["no_compare_scopes"],
                         ["ao_face", "vertex_consumer"])

    def test_the_canonical_vectors(self):
        expected = {
            "open_top": [1.0, 1.0, 1.0, 1.0],
            "one_side": [0.8, 0.8, 1.0, 1.0],
            "two_sides_open_gate": [0.8, 0.6, 0.8, 1.0],
            "two_sides_closed_ring": [0.8, 0.4, 0.8, 1.0],
            "down_face": [0.8, 0.8, 1.0, 1.0],
            "inset_face": [0.8, 0.8, 0.8, 0.8],
            "inset_darkest": [0.2, 0.2, 0.2, 0.2],
            "glass_gate": [0.8, 0.6, 1.0, 1.0],
            "nether_shade": [1.0, 1.0, 1.0, 1.0],
            "unshaded": [1.0, 1.0, 1.0, 1.0],
            "inset_shape_blend": [0.7, 0.7, 0.8, 0.8],
        }
        cases = {case["name"]: case for case in self.facts["canonical"]}
        self.assertEqual(set(cases), set(expected))
        for name, values in expected.items():
            # A blended corner is a sum of f32 products, so it can sit one ULP
            # from the literal decimal; compare the arithmetic, not the bits.
            for corner, value in zip(oracle.CORNERS, values):
                self.assertAlmostEqual(cases[name]["unshaded"][corner], value,
                                       places=5, msg=f"{name}/{corner}")
        self.assertEqual(cases["down_face"]["shade"], oracle.f32(0.5))
        self.assertEqual(cases["nether_shade"]["shade"], oracle.f32(0.9))
        self.assertEqual(cases["unshaded"]["shade"], 1.0)

    def test_the_greedy_ramp_divergence_set(self):
        ramp = self.facts["count_ramp"]
        self.assertEqual(ramp["cases"], 32)
        self.assertEqual(ramp["divergence_count"], 6)
        self.assertEqual(
            [oracle.f32_bits(value) for value in ramp["reachable_corner_values"]],
            [oracle.f32_bits(value) for value in (1.0, 0.8, 0.6, 0.4)])

    def test_the_repository_modules_agree(self):
        self.assertEqual(
            oracle.check_occlusion_rust(OCCLUSION_RS.read_text(), self.facts), [])
        for path in (oracle.RENDERER_RS, oracle.SUBWORLD_RS):
            self.assertEqual(
                oracle.check_ao_shade(path.read_text(), self.facts,
                                      str(path.relative_to(ROOT))), [])

    def test_the_two_gate_predicates_are_kept_apart(self):
        """`mesh.md` P2-1 used to be one opacity bool for both predicates.

        The module now carries `gate_open(isViewBlocking, getLightBlock)` and
        `AoSample::full_cube`/`AoCell::collision_full` separately, so the gap
        list is empty and glass — collision-full, not view blocking — can no
        longer close a diagonal gate.
        """
        source = OCCLUSION_RS.read_text()
        self.assertEqual(oracle.occlusion_gaps(source), [])
        self.assertIn("pub const fn gate_open(view_blocking: bool, light_block: u8)",
                      source)
        self.assertIn("collision_full", source)
        self.assertIn("SHAPE_WEIGHT_INDICES", source)
        self.assertIn("DO_NON_CUBIC_WEIGHT", source)
        gate = self.facts["ambient_occlusion_face"]["diagonal_gate"]
        self.assertIn("side sample 0", gate["equation"])
        members = {member["member"] for member in gate["members"]}
        self.assertIn("isViewBlocking", members)
        self.assertIn("isCollisionShapeFullBlock",
                      self.facts["shade_brightness"]["predicate"].split("?")[0])

    def test_the_shape_weight_table_is_the_jars(self):
        source = OCCLUSION_RS.read_text()
        self.assertEqual(oracle.check_shape_weight_table(source, self.facts), [])
        drifted = source.replace("[10, 3, 10, 9, 4, 9, 4, 3]",
                                 "[10, 3, 10, 9, 4, 9, 4, 4]", 1)
        self.assertNotEqual(drifted, source)
        self.assertTrue(oracle.check_shape_weight_table(drifted, self.facts))

    def test_the_greedy_path_carries_the_vanilla_landmarks(self):
        source = MESH_RS.read_text()
        self.assertEqual(oracle.check_mesh_rust(source, self.facts), [])
        for landmark, _ in oracle.GREEDY_LANDMARKS:
            self.assertIn(landmark, source)
        # The ramp and its lookup table are gone from the production path.
        self.assertNotIn("AO_LUT", source)
        self.assertNotIn("build_ao_lut", source)

    def test_the_greedy_mesher_packs_all_five_levels(self):
        source = MESH_RS.read_text()
        self.assertIn("const CORNER_SAMPLES", source)
        self.assertIn("fn ao_slot", source)
        self.assertIn("let mut levels = [AO_LEVEL_OPEN; 4];", source)
        self.assertIn("let gate = face_gate_bits(", source)
        # Three bits per corner, not two.
        self.assertIn("((s >> 8) & 7) as u8", source)

    def test_the_blocked_upstream_items_are_named_and_kept_honest(self):
        ids = {entry["id"] for entry in oracle.BLOCKED_UPSTREAM}
        self.assertEqual(ids, {"greedy-ao-wire-is-four-slot",
                               "emissive-blocks-take-ao"})
        for entry in oracle.BLOCKED_UPSTREAM:
            self.assertTrue(entry["reason"])
            self.assertTrue(entry["owner"])
            self.assertTrue(entry["requires"])
        self.assertEqual(
            oracle.check_blocked_upstream(MESH_RS.read_text(),
                                          OCCLUSION_RS.read_text()), [])
        # A blocked item fails again when the part this tier owns disappears.
        stripped = MESH_RS.read_text().replace("ao_slot", "unrelated_slot")
        problems = oracle.check_blocked_upstream(
            stripped, OCCLUSION_RS.read_text())
        self.assertTrue(any("greedy-ao-wire-is-four-slot" in problem
                            for problem in problems), problems)
        stripped = OCCLUSION_RS.read_text().replace("fn ao_enabled(", "fn disabled(")
        problems = oracle.check_blocked_upstream(MESH_RS.read_text(), stripped)
        self.assertTrue(any("emissive-blocks-take-ao" in problem
                            for problem in problems), problems)

    def test_verify_passes_and_strict_passes_the_fixed_items(self):
        with contextlib.redirect_stderr(io.StringIO()) as captured:
            status = oracle.verify(self.facts, strict=False)
        self.assertEqual(status, 0, captured.getvalue())
        self.assertIn("matches the bytecode oracle",
                      _stdout_of(oracle.verify, self.facts, False))
        with contextlib.redirect_stderr(io.StringIO()) as captured:
            self.assertEqual(oracle.verify(self.facts, strict=True), 0,
                             captured.getvalue())
        self.assertNotIn("refusing to pass", captured.getvalue())
        # The two remaining links leave the mesher, and both are named.
        self.assertIn("blocked upstream [greedy-ao-wire-is-four-slot]",
                      captured.getvalue())
        self.assertIn("blocked upstream [emissive-blocks-take-ao]",
                      captured.getvalue())

    def test_the_rust_test_carries_the_same_rows(self):
        """`--emit-rust-test` is the regeneration path; the committed rows must
        be its output verbatim, so a re-read of the bytecode shows up as a diff
        of `client-port/src/mesher.rs` rather than as a silently re-pinned
        helper."""
        emitted = _stdout_of(oracle.emit_rust_test, self.facts).splitlines()
        rows = [line.strip() for line in emitted
                if line.strip().startswith('("')]
        source = MESHER_RS.read_text()
        self.assertEqual(len(rows), 7, rows)
        self.assertIn(
            "const CASES: [(&str, bool, bool, bool, bool, f32); {}] = ["
            .format(len(rows)), source)
        for row in rows:
            self.assertIn(row, source,
                          f"mesher.rs does not pin the emitted row {row}")
            name = row.split('"')[1]
            self.assertIn(name, {case["name"] for case in self.facts["canonical"]})

    def test_the_cli_contract(self):
        self.assertEqual(
            oracle.main(["--verify", "--allow-missing-oracle",
                         "--jar", "/nonexistent.jar",
                         "--mappings", "/nonexistent.txt"]), 0)
        self.assertEqual(
            oracle.main(["--verify", "--jar", "/nonexistent.jar",
                         "--mappings", "/nonexistent.txt"]), 2)
        with self.assertRaises(SystemExit):
            oracle.main([])


def _stdout_of(function, *args):
    """The stdout one oracle call writes, so a message can be asserted."""
    buffer = io.StringIO()
    with contextlib.redirect_stdout(buffer):
        function(*args)
    return buffer.getvalue()


if __name__ == "__main__":
    unittest.main()
