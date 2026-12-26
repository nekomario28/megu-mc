#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Tests for tools/redstone_fluid_spec_gate.py.

Three kinds of evidence, because the gate has three ways to be wrong:

  AuditTree        the real checkout PASSes, the tracked-gap ledger is empty - every
                   rule, the portal landing search included, is implemented - and every
                   entry carries a regression test and a bytecode anchor.
  AuditRegressions a synthetic copy of the audited files with one invariant broken -
                   a drifted literal, a deleted rule, a deleted regression test, a
                   stale tracked-gap entry. Each must exit 1 and name the invariant, so
                   the gate fails on the defect class it exists for instead of only
                   passing on the tree as it happens to be today.
  PinnedBytecode   the readers over synthetic javap text, plus the real pinned jar
                   when the checkout has it: the pinned numbers may only come from
                   bytecode, and the readers must refuse a shape they do not model.

The gate is called in-process rather than spawned: this tree's test environment may
run under an embedded Python where `sys.executable` is a launcher that cannot be
re-executed, and the behaviour under test is `main`'s exit status, not the
interpreter. The code under test is still `main(argv)`, the same entry the CLI uses.

Run: python3 tests/redstone_fluid_spec_gate_test.py
"""
import contextlib
import dataclasses
import io
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import redstone_fluid_spec_gate as gate  # noqa: E402

JAR = gate.DEFAULT_JAR
MAPPINGS = gate.DEFAULT_MAPPINGS

REDSTONE_ANALOG = "redstone/src/analog.rs"
REDSTONE_TYPES = "redstone/src/types.rs"
REDSTONE_ENGINE = "redstone/src/engine.rs"
REDSTONE_P4B = "redstone/src/tests/p4b_parity_tests.rs"
FLUID = "src/flowing_fluid.rs"
PROTOCOL = "src/play_protocol.rs"
PORTAL_SHAPE_PART = "src/play_protocol_part_11.rs"
PORTAL_TEST_PART = "src/play_protocol_tests_part_18.rs"


def run(argv):
    """`main(argv)` in-process, with its streams captured: (status, out, err)."""
    out = io.StringIO()
    err = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        status = gate.main(argv)
    return status, out.getvalue(), err.getvalue()


def run_audit(root):
    return run(["--audit", "--root", str(root)])


def audited_files():
    """Every named file the invariant table reads, without the tree-wide globs."""
    return sorted({pattern for invariant in gate.INVARIANTS
                   for check in invariant.checks for pattern in check.patterns
                   if pattern.endswith(".rs") and "*" not in pattern})


class AuditTree(unittest.TestCase):
    def test_real_tree_passes(self):
        status, out, err = run_audit(ROOT)
        self.assertEqual(status, 0, out + err)
        self.assertIn("0 fail", out)

    def test_every_invariant_reports_pass_or_gap(self):
        for invariant in gate.INVARIANTS:
            status, detail = gate.audit_invariant(ROOT, invariant)
            if invariant.gap:
                self.assertEqual(status, "gap", "%s: %s" % (invariant.key, detail))
            else:
                self.assertEqual(status, "pass", "%s: %s" % (invariant.key, detail))

    def test_every_area_of_the_specification_is_covered(self):
        areas = {invariant.area for invariant in gate.INVARIANTS}
        self.assertEqual(areas, {"piston", "redstone", "fluid", "portal"})

    def test_every_implemented_invariant_is_guarded_by_a_regression_test(self):
        # A PASS row with no test behind it is decoration: it would keep saying PASS
        # after the behaviour it describes was deleted.
        for invariant in gate.INVARIANTS:
            if invariant.gap:
                continue
            tests = [name for check in invariant.checks for name in check.tests]
            self.assertTrue(tests, "%s pins no regression test" % invariant.key)

    def test_every_implemented_invariant_has_bytecode_or_an_explicit_reason(self):
        for invariant in gate.INVARIANTS:
            if invariant.gap or invariant.anchors:
                continue
            # The gamerule entry reads rule names, not numbers, so it carries no anchor.
            self.assertEqual(invariant.key, "fluid.source_conversion_gamerules")

    def test_tracked_gap_ledger_is_empty_and_matches_the_table(self):
        expected = [invariant.key for invariant in gate.INVARIANTS if invariant.gap]
        self.assertEqual(list(gate.TRACKED_GAPS), expected)
        self.assertEqual(list(gate.TRACKED_GAPS), [],
                         "every rule in the table is implemented; a row that is still "
                         "missing belongs in the ledger, not silently absent")
        for invariant in gate.INVARIANTS:
            self.assertEqual(invariant.gap, "", "%s still records a gap" % invariant.key)

    def test_a_missing_source_tree_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            status, _, err = run_audit(tmp)
        self.assertEqual(status, 2, err)
        self.assertIn("no src/ directory", err)


class AuditRegressions(unittest.TestCase):
    """One broken invariant at a time; the gate must exit 1 and name it."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        (self.root / "src").mkdir()
        (self.root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        extras = {p.relative_to(ROOT).as_posix()
                  for p in (ROOT / "src").glob("play_protocol*.rs")}
        for name in sorted(set(audited_files()) | extras | {PORTAL_SHAPE_PART, PORTAL_TEST_PART}):
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, target)

    def tearDown(self):
        self._tmp.cleanup()

    def rewrite(self, name, old, new):
        path = self.root / name
        text = path.read_text(encoding="utf-8")
        self.assertIn(old, text, "%s no longer contains the mutation target" % name)
        path.write_text(text.replace(old, new, 1), encoding="utf-8")

    def assert_fails_on(self, key):
        status, out, err = run_audit(self.root)
        self.assertEqual(status, 1, out + err)
        failing = [line for line in out.splitlines() if line.startswith("FAIL")]
        self.assertTrue(any(key in line for line in failing),
                        "expected %s to FAIL, got:\n%s" % (key, out))

    def test_baseline_copy_passes(self):
        status, out, err = run_audit(self.root)
        self.assertEqual(status, 0, out + err)

    def test_a_drifted_push_cap_fails(self):
        self.rewrite(REDSTONE_ANALOG, "pub const RS_PISTON_MAX_PUSH: usize = 12;",
                     "pub const RS_PISTON_MAX_PUSH: usize = 13;")
        self.assert_fails_on("piston.max_push_depth")

    def test_a_drifted_repeater_multiplier_fails(self):
        self.rewrite(REDSTONE_TYPES, "2 * u64::from(self.delay.clamp(1, 4))",
                     "3 * u64::from(self.delay.clamp(1, 4))")
        self.assert_fails_on("redstone.repeater_delay")

    def test_a_deleted_slime_honey_clash_fails(self):
        self.rewrite(
            REDSTONE_ANALOG,
            "        (RsSticky::Slime, RsSticky::Honey) | (RsSticky::Honey, RsSticky::Slime)\n",
            "")
        self.assert_fails_on("piston.slime_honey_non_stick")

    def test_a_drifted_burnout_threshold_fails(self):
        self.rewrite(REDSTONE_ENGINE, "pub const BURNOUT_THRESHOLD: usize = 8;",
                     "pub const BURNOUT_THRESHOLD: usize = 9;")
        self.assert_fails_on("redstone.torch_burnout")

    def test_a_deleted_regression_test_fails(self):
        self.rewrite(REDSTONE_P4B, "fn p4b_parity_observer_two_tick_pulse() {",
                     "fn p4b_parity_observer_pulse_renamed() {")
        self.assert_fails_on("redstone.observer_pulse")

    def test_a_drifted_water_tick_delay_fails(self):
        self.rewrite(FLUID, "Kind::Water => 5,", "Kind::Water => 6,")
        self.assert_fails_on("fluid.water_physics")

    def test_a_drifted_portal_width_bound_fails(self):
        self.rewrite(PORTAL_SHAPE_PART, "if hi - lo - 1 < 2 || hi - lo - 1 > 21 {",
                     "if hi - lo - 1 < 1 || hi - lo - 1 > 21 {")
        self.assert_fails_on("portal.shape_bounds")

    def test_a_drifted_portal_search_cap_fails(self):
        self.rewrite(PORTAL_SHAPE_PART, "const SAFE_TRAVEL_MAX_ENTITY_XY: f32 = 4.0;",
                     "const SAFE_TRAVEL_MAX_ENTITY_XY: f32 = 5.0;")
        self.assert_fails_on("portal.collision_free_landing")

    def test_a_deleted_collision_free_landing_test_fails(self):
        self.rewrite(PORTAL_TEST_PART, "fn portal_collision_free_search_nudges_an_obstructed_landing() {",
                     "fn portal_collision_free_search_renamed() {")
        self.assert_fails_on("portal.collision_free_landing")

    def test_a_deleted_source_file_fails(self):
        (self.root / FLUID).unlink()
        self.assert_fails_on("fluid.water_physics")

    def test_a_stale_tracked_gap_fails_until_the_entry_is_deleted(self):
        # The ledger is empty, so the shrink-only rule is proven on a synthetic entry:
        # a gap row whose absence markers already match the tree has been implemented
        # and must be deleted rather than kept as a permanent excuse.
        implemented = next(invariant for invariant in gate.INVARIANTS
                           if invariant.key == "portal.collision_free_landing")
        stale = dataclasses.replace(
            implemented,
            checks=(gate.check((PROTOCOL,),
                               (gate.marker("collision-free search",
                                            r"fn portal_find_collision_free_position\("),),
                               absent=True),),
            gap="Megu never runs the collision-free search.",
        )
        status, detail = gate.audit_invariant(ROOT, stale)
        self.assertEqual(status, "fail", detail)
        self.assertIn("delete the ledger entry", detail)
        self.assertIn("collision-free search", detail)
        # And with the markers gone the same entry is a legitimate gap again, so the
        # FAIL above is the implementation, not the entry's presence.
        status, detail = gate.audit_invariant(
            ROOT, dataclasses.replace(stale, checks=(gate.check((PROTOCOL,),
                                                               (gate.marker("absent rule",
                                                                            r"fn no_such_rule\("),),
                                                               absent=True),)))
        self.assertEqual(status, "gap", detail)


class PinnedBytecode(unittest.TestCase):
    """The readers, over synthetic javap text and over the real pinned jar."""

    def test_a_constant_int_return_is_read(self):
        body = gate.parse_methods(
            'public class probe {\n'
            '  public int a(dcz);\n'
            '    Code:\n'
            '         0: iconst_5\n'
            '         1: ireturn\n'
            '}\n')["public int a(dcz)"]
        self.assertEqual(gate.int_return(body, "probe.a"), 5)

    def test_a_method_with_a_second_return_is_not_a_constant(self):
        body = gate.parse_methods(
            'public class probe {\n'
            '  public int a(dcz);\n'
            '    Code:\n'
            '         0: iconst_5\n'
            '         1: ireturn\n'
            '         2: iconst_1\n'
            '         3: ireturn\n'
            '}\n')["public int a(dcz)"]
        with self.assertRaises(gate.GateError):
            gate.int_return(body, "probe.a")

    def test_a_wide_constant_is_read_from_bipush_and_sipush(self):
        self.assertEqual(gate.push_int(("bipush", "30")), 30)
        self.assertEqual(gate.push_int(("sipush", "300")), 300)
        self.assertEqual(gate.push_int(("iconst_m1", "")), -1)
        self.assertEqual(gate.push_int(("ldc_w", "#7  // int 21")), 21)
        self.assertIsNone(gate.push_int(("aload_1", "")))

    def test_a_two_armed_int_branch_reports_both_arms_and_its_condition(self):
        body = gate.parse_methods(
            'public class probe {\n'
            '  public int a(dcz);\n'
            '    Code:\n'
            '         0: aload_1\n'
            '         1: invokeinterface #205,  1          // InterfaceMethod dcz.D_:()Ldwy;\n'
            '         6: invokevirtual #208                // Method dwy.i:()Z\n'
            '         9: ifeq          17\n'
            '        12: bipush        10\n'
            '        14: goto          19\n'
            '        17: bipush        30\n'
            '        19: ireturn\n'
            '}\n')["public int a(dcz)"]
        values, condition = gate.conditional_int(body, "probe.a", StubPinned(), "dwy")
        self.assertEqual(values, [10, 30])
        self.assertEqual(condition, "dwy.ultraWarm")

    def test_a_body_without_a_branch_fails_closed(self):
        body = gate.parse_methods(
            'public class probe {\n'
            '  public int a(dcz);\n'
            '    Code:\n'
            '         0: aload_1\n'
            '         1: ireturn\n'
            '}\n')["public int a(dcz)"]
        with self.assertRaises(gate.GateError):
            gate.conditional_int(body, "probe.a", StubPinned(), "dwy")

    def test_a_multiplier_returns_the_constant_factor(self):
        body = gate.parse_methods(
            'public class probe {\n'
            '  protected int g(dtc);\n'
            '    Code:\n'
            '         0: aload_1\n'
            '         1: invokevirtual #130                // Method dtc.c:()I\n'
            '         4: iconst_2\n'
            '         5: imul\n'
            '         6: ireturn\n'
            '}\n')["protected int g(dtc)"]
        self.assertEqual(gate.int_multiplier(body, "probe.getDelay"), 2)

    def test_an_integer_property_range_is_read_from_the_static_initializer(self):
        methods = gate.parse_methods(
            'public class probe {\n'
            '  static {};\n'
            '    Code:\n'
            '         0: ldc_w         #580                // String power\n'
            '         3: iconst_0\n'
            '         4: bipush        15\n'
            '         6: invokestatic  #442                // Method duc.a:(Ljava/lang/String;II)Lduc;\n'
            '         9: putstatic     #582                // Field aT:Lduc;\n'
            '        12: return\n'
            '}\n')
        self.assertEqual(gate.property_range(methods, "power", StubPinned()), [0, 15])

    def test_a_property_created_by_another_class_fails_closed(self):
        methods = gate.parse_methods(
            'public class probe {\n'
            '  static {};\n'
            '    Code:\n'
            '         0: ldc_w         #580                // String power\n'
            '         3: iconst_0\n'
            '         4: bipush        15\n'
            '         6: invokestatic  #442                // Method dcw.a:(Ljava/lang/String;II)Ldcw;\n'
            '         9: putstatic     #582                // Field aT:Ldcw;\n'
            '        12: return\n'
            '}\n')
        with self.assertRaises(gate.GateError):
            gate.property_range(methods, "power", StubPinned())

    def test_a_missing_property_fails_closed(self):
        methods = gate.parse_methods(
            'public class probe {\n'
            '  static {};\n'
            '    Code:\n'
            '         0: ldc_w         #580                // String eye\n'
            '         3: iconst_0\n'
            '         4: iconst_1\n'
            '         5: invokestatic  #442                // Method duc.a:(Ljava/lang/String;II)Lduc;\n'
            '         8: putstatic     #582                // Field aT:Lduc;\n'
            '        11: return\n'
            '}\n')
        with self.assertRaises(gate.GateError):
            gate.property_range(methods, "power", StubPinned())

    def test_the_real_jar_produces_the_pinned_numbers(self):
        if not JAR.is_file():
            self.skipTest("no pinned server jar at %s" % JAR)
        if not MAPPINGS.is_file():
            self.skipTest("no official mappings at %s" % MAPPINGS)
        status, out, err = run(["--extract", "--jar", str(JAR), "--mappings", str(MAPPINGS)])
        self.assertEqual(status, 0, err)
        payload = json.loads(out)
        self.assertEqual(payload["schema"], gate.SCHEMA)
        self.assertEqual(payload["jar_sha1"], gate.JAR_SHA1)
        self.assertEqual(payload["minecraft"], "1.21.1")
        rows = payload["invariants"]
        self.assertEqual(rows["piston.max_push_depth"]["bytecode"], [12])
        self.assertEqual(rows["portal.shape_bounds"]["bytecode"], [2, 3, 21, 21])
        self.assertEqual(rows["fluid.water_physics"]["bytecode"], [5, 1, 4])
        self.assertEqual(rows["fluid.lava_physics"]["bytecode"], [10, 30, 1, 2, 4, 2])
        self.assertEqual(rows["redstone.repeater_delay"]["bytecode"], [2])
        self.assertEqual(rows["redstone.wire_power_range"]["bytecode"], [0, 15])
        self.assertEqual(rows["redstone.torch_burnout"]["bytecode"], [60, 8, 160, 2])
        self.assertEqual(rows["portal.horizontal_scale"]["bytecode"], [8.0])
        self.assertEqual(rows["portal.collision_free_landing"]["bytecode"], [4.0, 1.0])
        self.assertFalse(rows["portal.collision_free_landing"]["tracked_gap"])
        self.assertEqual(payload["tracked_gaps"], [])
        for key, row in rows.items():
            self.assertTrue(row["match"], "%s bytecode %s, pinned %s"
                            % (key, row["bytecode"], row["pinned"]))

    def test_a_wrong_jar_is_refused_before_anything_is_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            impostor = Path(tmp) / "server.jar"
            impostor.write_bytes(b"not the pinned build")
            status, _, err = run(["--extract", "--jar", str(impostor)])
        self.assertEqual(status, 2, err)
        self.assertIn("not the pinned 1.21.1 server jar", err)

    def test_a_missing_mappings_file_is_an_input_error(self):
        if not JAR.is_file():
            self.skipTest("no pinned server jar at %s" % JAR)
        with tempfile.TemporaryDirectory() as tmp:
            status, _, err = run(["--extract", "--jar", str(JAR),
                                  "--mappings", str(Path(tmp) / "absent.txt")])
        self.assertEqual(status, 2, err)
        self.assertIn("no official mappings", err)


class StubPinned:
    """The two mapping lookups the readers make, answered without a jar."""

    class _Mappings:
        @staticmethod
        def named_class(obf):
            return {
                "duc": "net.minecraft.world.level.block.state.properties.IntegerProperty",
                "dga": "net.minecraft.world.level.block.Blocks",
            }.get(obf)

    def __init__(self):
        self.mappings = self._Mappings()

    @staticmethod
    def condition_name(owner_obf, operand):
        match = re.search(r"// Method ([\w$]+)\.([\w$]+):", operand)
        if match is None:
            return None
        return "%s.ultraWarm" % match.group(1)


if __name__ == "__main__":
    unittest.main()
