#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Tests for tools/combat_survival_spec_gate.py.

Three things have to hold, and each is driven against the shape that breaks it
rather than against a description of the shape:

* `--audit` is green on the real tree, so the gate cannot be decoration.
* `--audit` is red (exit 1) on a planted regression in a copy of the tree, for
  every half of every invariant: a dropped production constant, a changed
  number, a deleted regression test, and a ledger entry that has gone stale
  because the rule it waived now holds.
* `--extract` reads the pinned jar deterministically, and its parsing fails
  closed on a body that does not carry the pinned instruction.

The synthetic trees are built by copying only the files the spec anchors name,
so these tests stay hermetic and fast; the one real-jar test is skipped by name
when the pinned inputs are absent, which is the clean-room checkout case.
"""

import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parent.parent
TOOL = REPO / "tools" / "combat_survival_spec_gate.py"

spec = importlib.util.spec_from_file_location("combat_survival_spec_gate", TOOL)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

PINNED_JAR = Path.home() / ".cache/mc-spine-audit/load/vanilla/server.jar"


def run(*args, root=None):
    command = [sys.executable, str(TOOL), *args]
    if root is not None:
        command.extend(["--root", str(root)])
    return subprocess.run(command, capture_output=True, text=True, timeout=600)


def anchored_files():
    """Every file the spec anchors, in both its halves."""
    names = set()
    for invariant in gate.SPEC:
        for evidence in (*invariant.prod, *invariant.tests):
            names.add(evidence.path)
    return sorted(names)


def tree_copy():
    """A tree holding just the files the spec anchors, and nothing else."""
    root = Path(tempfile.mkdtemp(prefix="megu-combat-spec-test-"))
    for rel in anchored_files():
        source = REPO / rel
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    return root


def edit(root, rel, old, new, occurrence=0):
    path = Path(root) / rel
    text = path.read_text(encoding="utf-8")
    if old not in text:
        raise AssertionError(f"{rel} does not contain {old!r}; the fixture drifted")
    head, _, tail = partition_nth(text, old, occurrence)
    path.write_text(head + new + tail, encoding="utf-8")


def partition_nth(text, needle, occurrence):
    """Split `text` around the `occurrence`-th (0-based) `needle`."""
    start = -1
    for _ in range(occurrence + 1):
        start = text.find(needle, start + 1)
        if start < 0:
            raise AssertionError(f"no occurrence {occurrence} of {needle!r}")
    return text[:start], needle, text[start + len(needle):]


def remove(root, rel):
    (Path(root) / rel).unlink()


class RealTree(unittest.TestCase):
    """The gate has to be green here, or it is measuring the wrong tree."""

    def test_audit_passes_on_the_repository(self):
        result = run("--audit")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("invariants hold", result.stdout)
        self.assertNotIn("FAIL", result.stdout)

    def test_every_group_is_covered(self):
        groups = {invariant.group for invariant in gate.SPEC}
        self.assertEqual(groups, set(gate.GROUPS))
        for group in gate.GROUPS:
            self.assertGreaterEqual(
                sum(1 for invariant in gate.SPEC if invariant.group == group), 2,
                f"{group} carries fewer than two invariants",
            )

    def test_invariant_ids_are_unique_and_resolved(self):
        identifiers = [invariant.id for invariant in gate.SPEC]
        self.assertEqual(len(identifiers), len(set(identifiers)))
        anchored = set(anchored_files())
        for rel in anchored:
            self.assertTrue((REPO / rel).is_file(), f"{rel} is anchored but absent")

    def test_ledger_entries_name_real_invariants(self):
        by_id = {invariant.id: invariant for invariant in gate.SPEC}
        for identifier in gate.TRACKED_GAPS:
            self.assertIn(identifier, by_id)
            invariant = by_id[identifier]
            missing = (gate.check(REPO, invariant.prod)
                       or gate.check(REPO, invariant.tests))
            self.assertTrue(missing, f"{identifier} is green; drop it from the ledger")

    def test_the_tree_declares_no_gaps(self):
        """Every pinned rule holds here, so the ledger is empty rather than stale.

        The ledger-shape and stale-entry rules stay under test through the
        synthetic entries in `StaleLedger`; this one states the fact about the
        real tree, which is what closing the gaps bought.
        """
        result = run("--audit")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(gate.TRACKED_GAPS, {})
        self.assertNotIn("  GAP  ", result.stdout)
        self.assertIn(f"{len(gate.SPEC)}/{len(gate.SPEC)} invariants hold", result.stdout)


class StaleLedger(unittest.TestCase):
    """The ledger side of the audit, driven by synthetic entries.

    The real ledger is empty, so these build `Gap`s over invariants the tree does
    and does not carry rather than editing the shipped table: a ledger that
    cannot demand its own entry back is a waiver, not a measurement.
    """

    def setUp(self):
        self.root = tree_copy()
        self.addCleanup(shutil.rmtree, self.root, True)

    def test_stale_ledger_entry_is_red(self):
        """A waived rule that starts holding has to demand its ledger entry back."""
        gaps = dict(gate.TRACKED_GAPS)
        gaps["leash.knot.survives"] = gate.Gap(
            detail="planted: this rule holds, so the entry is stale",
            kind="implementation",
        )
        report, failed = gate.audit(self.root, gaps=gaps)
        self.assertTrue(failed)
        stale = [row for row in report["findings"] if row["kind"] == "stale ledger"]
        self.assertEqual([row["id"] for row in stale], ["leash.knot.survives"])
        text = gate.render(report, False)
        self.assertIn("FAIL leash.knot.survives (stale ledger)", text)
        self.assertIn("remove it from TRACKED_GAPS", text)

    def test_a_declared_gap_is_reported_as_a_gap_not_a_failure(self):
        """A ledger entry that still names a failing rule passes, as a GAP."""
        edit(self.root, "src/main.rs", "const TNT_FUSE_GT: u64 = 80;",
             "const TNT_FUSE_GT: u64 = 60;")
        gaps = dict(gate.TRACKED_GAPS)
        gaps["explosion.tnt.fuse"] = gate.Gap(detail="planted", kind="implementation")
        report, failed = gate.audit(self.root, gaps=gaps)
        self.assertFalse(failed)
        self.assertEqual([row["id"] for row in report["gaps"]], ["explosion.tnt.fuse"])
        self.assertIn("GAP  explosion.tnt.fuse", gate.render(report, False))


class PlantedRegressions(unittest.TestCase):
    """A rule that disappears from the tree has to turn the gate red."""

    def setUp(self):
        self.root = tree_copy()
        self.addCleanup(shutil.rmtree, self.root, True)

    def assert_red(self, identifier):
        result = run("--audit", root=self.root)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"FAIL {identifier}", result.stdout)
        return result

    def test_pristine_copy_is_green(self):
        result = run("--audit", root=self.root)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_changed_tnt_fuse_is_red(self):
        edit(self.root, "src/main.rs",
             "const TNT_FUSE_GT: u64 = 80;", "const TNT_FUSE_GT: u64 = 60;")
        self.assert_red("explosion.tnt.fuse")

    def test_changed_tnt_power_is_red(self):
        edit(self.root, "src/combat_and_health.rs",
             "explode_at_dim(pdim, p.x, p.y, p.z, 4.0);",
             "explode_at_dim(pdim, p.x, p.y, p.z, 3.0);")
        self.assert_red("explosion.tnt.power")

    def test_swapped_creeper_radius_is_red(self):
        edit(self.root, "src/combat_and_health.rs",
             "if powered {\n        6.0\n    } else {\n        3.0",
             "if powered {\n        3.0\n    } else {\n        6.0")
        self.assert_red("explosion.creeper.radius")

    def test_creeper_flee_goals_removed_is_red(self):
        edit(self.root, "src/mob_ai.rs",
             "    (3, MobGoalKind::AvoidEntity(AVOID_CAT)),\n", "")
        self.assert_red("explosion.creeper.goals")

    def test_changed_crit_multiplier_is_red(self):
        edit(self.root, "src/combat_and_health.rs",
             "if critical { 1.5 } else { 1.0 }", "if critical { 1.2 } else { 1.0 }")
        self.assert_red("combat.crit.multiplier")

    def test_armor_floor_removed_is_red(self):
        edit(self.root, "src/combat_and_health.rs",
             "let lo = armor * 0.2;", "let lo = armor * 0.1;")
        self.assert_red("combat.armor.formula")

    def test_epf_cap_removed_is_red(self):
        # Replace both `enchant_epf` and `mob_enchant_epf` caps so no `epf.min(20)` remains.
        edit(self.root, "src/combat_and_health.rs", "epf.min(20)", "epf.min(30)")
        edit(self.root, "src/combat_and_health.rs", "epf.min(20)", "epf.min(30)")
        self.assert_red("combat.enchant.epf_cap")

    def test_sweep_gate_widened_is_red(self):
        edit(self.root, "src/combat_and_health.rs",
             "charge > 0.9 && on_ground && !sprinting && !critical",
             "charge > 0.5 && on_ground && !sprinting && !critical")
        self.assert_red("combat.sweep.gate")

    def test_food_regen_threshold_changed_is_red(self):
        edit(self.root, "src/player_mechanisms.rs",
             "} else if can_heal && self.food_level >= 18 {",
             "} else if can_heal && self.food_level >= 17 {")
        self.assert_red("food.regen.normal")

    def test_starvation_difficulty_floor_changed_is_red(self):
        edit(self.root, "src/player_mechanisms.rs",
             "|| (health > 1.0 && difficulty == HungerDifficulty::Normal)",
             "|| (health > 2.0 && difficulty == HungerDifficulty::Normal)")
        self.assert_red("food.starvation")

    def test_leash_elastic_threshold_changed_is_red(self):
        edit(self.root, "src/main.rs", "elastic_start: 6.0,", "elastic_start: 5.0,")
        self.assert_red("leash.elastic")

    def test_leash_impulse_changed_is_red(self):
        edit(self.root, "src/main.rs",
             "let impulse = |d: f64| 0.4 * d * d * d.signum();",
             "let impulse = |d: f64| 0.2 * d * d * d.signum();")
        self.assert_red("leash.impulse")

    def test_cross_dimension_snap_removed_is_red(self):
        edit(self.root, "src/main.rs", "if adim != tdim {", "if false {")
        self.assert_red("leash.cross_dimension")

    def test_resistance_formula_changed_is_red(self):
        # The same expression serves the player and the mob mitigation paths; the
        # invariant anchors the player's `resistance_damage_factor`, which is the
        # second site in file order.
        edit(self.root, "src/combat_and_health.rs",
             "((25.0 - 5.0 * (amp as f64 + 1.0)) / 25.0).max(0.0)",
             "((25.0 - 4.0 * (amp as f64 + 1.0)) / 25.0).max(0.0)",
             occurrence=1)
        self.assert_red("effects.resistance")

    def test_deleted_regression_test_is_red(self):
        remove(self.root, "src/effect_tests.rs")
        result = self.assert_red("effects.hunger_exhaustion")
        self.assertIn("regression test", result.stdout)

    def test_knot_survival_back_on_a_name_shape_is_red(self):
        """The knot's fence predicate is the tag, not a block-id name shape."""
        edit(self.root, "src/main.rs",
             'if !reg.in_tag(block_at_dim(dim, x, y, z), "minecraft:fences") {',
             'if !reg.name_of(block_at_dim(dim, x, y, z)).ends_with("_fence") {')
        self.assert_red("leash.knot.fence_tag_owner")

    def test_knot_tag_regression_anchor_removed_is_red(self):
        edit(self.root, "src/main.rs",
             "fn leash_knot_uses_the_fence_tag()",
             "fn the_fence_tag_test_was_renamed()")
        result = self.assert_red("leash.knot.fence_tag_owner")
        self.assertIn("regression test", result.stdout)

    def test_unknown_ledger_entry_is_red(self):
        gaps = dict(gate.TRACKED_GAPS)
        gaps["nope.not.a.rule"] = gate.Gap(detail="planted", kind="implementation")
        report, failed = gate.audit(self.root, gaps=gaps)
        self.assertTrue(failed)
        kinds = {finding["kind"] for finding in report["findings"]}
        self.assertIn("ledger", kinds)
        unknown = [finding for finding in report["findings"] if finding["kind"] == "ledger"]
        self.assertEqual(unknown[0]["id"], "nope.not.a.rule")

    def test_missing_root_fails_closed(self):
        result = run("--audit", root=Path(self.root) / "absent")
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("not a directory", result.stderr)


class Parsing(unittest.TestCase):
    """The reader has to fail closed on a body it cannot see the rule in."""

    BLOCKS = """Compiled from "SourceFile"
public class cji {
  private static final int e;

  public cji(bsx<? extends cji>, dcw);
    Code:
         0: aload_0
        60: bipush        80
        62: invokevirtual #99                 // Method b:(I)V
        65: return

  public void l();
    Code:
         0: return

  static {};
    Code:
         0: iconst_1
         1: putstatic     #5                  // Field e:I
         4: return
}
"""

    CONSTANTS = """Compiled from "SourceFile"
public class btk {
  public static final double q_ = 10.0d;
  public static final double r_ = 6.0d;
  private static final int e = 80;
  private static final java.lang.String b = "fuse";
  private float notAFinal;
}
"""

    def test_method_blocks_split_on_headers(self):
        blocks = gate.method_blocks(self.BLOCKS)
        self.assertEqual(
            [header for header, _ in blocks],
            ["public cji(bsx<? extends cji>, dcw);", "public void l();", "static {};"],
        )
        self.assertTrue(any("bipush" in line for line in blocks[0][1]))
        self.assertFalse(any("bipush" in line for line in blocks[1][1]))

    def test_constant_fields_reads_only_static_finals(self):
        values = gate.constant_fields(self.CONSTANTS)
        self.assertEqual(values["q_"], "10.0d")
        self.assertEqual(values["r_"], "6.0d")
        self.assertEqual(values["e"], "80")
        self.assertEqual(values["b"], '"fuse"')
        self.assertNotIn("notAFinal", values)

    def test_literal_tokens_tolerate_column_padding(self):
        pattern = gate._literal("bipush        80")
        import re

        self.assertIsNotNone(re.search(pattern, "        60: bipush        80\n"))
        self.assertIsNone(re.search(pattern, "        60: bipush        60\n"))

    def test_a_method_without_the_token_fails_closed(self):
        oracle = _StubOracle(self.BLOCKS, self.CONSTANTS)
        probe = gate.SequenceProbe("net.minecraft.world.entity.item.PrimedTnt",
                                   "<init>", ("float 4.0f",))
        with self.assertRaises(gate.SpecError):
            gate.run_probe(oracle, probe)

    def test_a_constant_that_drifted_fails_closed(self):
        oracle = _StubOracle(self.BLOCKS, self.CONSTANTS)
        probe = gate.FieldProbe("net.minecraft.world.entity.Leashable",
                                "LEASH_TOO_FAR_DIST", "9.0d")
        with self.assertRaises(gate.SpecError) as caught:
            gate.run_probe(oracle, probe)
        self.assertIn("9.0d", str(caught.exception))

    def test_a_present_sequence_and_constant_pass(self):
        oracle = _StubOracle(self.BLOCKS, self.CONSTANTS)
        sequence = gate.run_probe(
            oracle,
            gate.SequenceProbe("net.minecraft.world.entity.item.PrimedTnt",
                               "<init>", ("bipush        80",)),
        )
        self.assertEqual(sequence["matched"], ["bipush        80"])
        constant = gate.run_probe(
            oracle,
            gate.FieldProbe("net.minecraft.world.entity.Leashable",
                            "LEASH_ELASTIC_DIST", "6.0d"),
        )
        self.assertEqual(constant["value"], "6.0d")


class _StubMappings:
    """Just enough mappings for the parser tests: one class, two members."""

    obf_field = staticmethod(lambda _cls, member: {
        "LEASH_ELASTIC_DIST": "r_", "LEASH_TOO_FAR_DIST": "q_",
    }[member])

    def obf_class(self, named):
        return {"net.minecraft.world.entity.item.PrimedTnt": "cji",
                "net.minecraft.world.entity.Leashable": "btk"}[named]

    def obf_methods(self, _named, member):
        return {"explode": ["w"]}[member]


class _StubOracle:
    def __init__(self, blocks, constants):
        self.mappings = _StubMappings()
        self._blocks = blocks
        self._constants = constants
        self.inner = Path("stub.jar")

    def disassembly(self, _obf):
        return self._blocks

    def constants(self, _obf):
        return self._constants


class Extraction(unittest.TestCase):
    """`--extract` re-derives the pins; the pinned jar has to agree with them."""

    def pinned_inputs(self):
        if not PINNED_JAR.is_file():
            self.skipTest(f"pinned jar absent: {PINNED_JAR}")
        if gate.sha1_of(PINNED_JAR) != gate.JAR_SHA1:
            self.skipTest(f"not the pinned jar: {PINNED_JAR}")
        try:
            gate.find_mappings(None)
        except gate.SpecError:
            self.skipTest("pinned Mojang mappings absent")

    def test_extract_matches_every_pin(self):
        self.pinned_inputs()
        result = run("--extract", "--jar", str(PINNED_JAR), "--json")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["schema"], gate.SCHEMA)
        self.assertEqual(report["jar_sha1"], gate.JAR_SHA1)
        self.assertEqual(report["invariants"], len(gate.SPEC))
        self.assertEqual([row["id"] for row in report["derived"]],
                         sorted(invariant.id for invariant in gate.SPEC))
        for row in report["derived"]:
            self.assertTrue(row["evidence"], f"{row['id']} derived nothing")
            self.assertEqual(row["rule"], next(
                invariant.rule for invariant in gate.SPEC if invariant.id == row["id"]))
        gaps = {row["id"] for row in report["derived"]}
        self.assertTrue(set(gate.TRACKED_GAPS) <= gaps)

    def test_extract_is_deterministic(self):
        self.pinned_inputs()
        first = run("--extract", "--jar", str(PINNED_JAR), "--json").stdout
        second = run("--extract", "--jar", str(PINNED_JAR), "--json").stdout
        self.assertEqual(first, second)

    def test_a_wrong_jar_fails_closed(self):
        with tempfile.NamedTemporaryFile(suffix=".jar") as other:
            other.write(b"not the pinned jar")
            other.flush()
            result = run("--extract", "--jar", other.name)
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("not the pinned 1.21.1 server jar", result.stderr)

    def test_a_missing_jar_fails_closed(self):
        result = run("--extract", "--jar", str(Path(tempfile.gettempdir()) / "absent.jar"))
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("pinned jar absent", result.stderr)


class Arguments(unittest.TestCase):
    def test_one_mode_is_required(self):
        result = run()
        self.assertEqual(result.returncode, 2)

    def test_modes_are_exclusive(self):
        result = run("--audit", "--extract")
        self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main()
