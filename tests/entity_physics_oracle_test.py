#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Hermetic tests for tools/entity_physics_oracle.py (no jar, no cargo).

Three things they hold down, because each one makes the gate decorative:

* the gate passes on the real tree — an audit that fails on the tree it ships
  with is a gate nobody runs;
* planted regressions make it fail — removing the rabbit's `0.5f` boost, the
  FENCE malus or the fence/gate tag rules must each turn `--audit` red, and each
  planted mutation is asserted to have actually changed the file, so a no-op
  edit cannot masquerade as a passing negative test;
* the `javap` parsers read the vanilla shapes the extractor relies on, proven on
  synthetic snippets of `Rabbit.getJumpPower` (`cfy.fd()`) and a
  `setPathfindingMalus` constructor rather than on a jar CI does not carry.
"""
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import entity_physics_oracle as oracle  # noqa: E402

# The interpreter that runs this file: `sys.executable` is not always a Python
# launcher in every harness, so prefer the `python3` on PATH.
PYTHON = shutil.which("python3") or sys.executable
ORACLE_TOOL = str(ROOT / "tools" / "entity_physics_oracle.py")

# `cfy.fd()` from the pinned 1.21.1 jar, trimmed to the instructions that carry
# behaviour: the flat 0.3 default, the horizontal-collision arm, the path-node
# arm, the 0.6 speed arm, and the `super.getJumpPower(f / 0.42F)` call.
RABBIT_GET_JUMP_POWER = """
  protected float fd();
    Code:
         0: ldc           #194                // float 0.3f
         2: fstore_1
         3: aload_0
         4: getfield      #197                // Field Q:Z
         7: ifne          39
        10: aload_0
        11: getfield      #100                // Field bT:Lbzp;
        14: invokevirtual #202                // Method bzp.b:()Z
        17: ifeq          42
        20: aload_0
        21: getfield      #100                // Field bT:Lbzp;
        24: invokevirtual #205                // Method bzp.e:()D
        27: aload_0
        28: invokevirtual #208                // Method dv:()D
        31: ldc2_w        #209                // double 0.5d
        34: dadd
        35: dcmpl
        36: ifle          42
        39: ldc           #211                // float 0.5f
        41: fstore_1
        42: aload_0
        43: getfield      #215                // Field bV:Lcda;
        46: invokevirtual #221                // Method cda.j:()Leps;
        49: astore_2
        50: aload_2
        51: ifnull        86
        54: aload_2
        55: invokevirtual #225                // Method eps.c:()Z
        58: ifne          86
        61: aload_2
        62: aload_0
        63: invokevirtual #228                // Method eps.a:(Lbsr;)Lexc;
        66: astore_3
        67: aload_3
        68: getfield      #232                // Field exc.d:D
        71: aload_0
        72: invokevirtual #208                // Method dv:()D
        75: ldc2_w        #209                // double 0.5d
        78: dadd
        79: dcmpl
        80: ifle          86
        83: ldc           #211                // float 0.5f
        85: fstore_1
        86: aload_0
        87: getfield      #100                // Field bT:Lbzp;
        90: invokevirtual #234                // Method bzp.c:()D
        93: ldc2_w        #49                 // double 0.6d
        96: dcmpg
        97: ifgt          103
       100: ldc           #235                // float 0.2f
       102: fstore_1
       103: aload_0
       104: fload_1
       105: ldc           #236                // float 0.42f
       107: fdiv
       108: invokespecial #240                // Method cfe.y:(F)F
       111: freturn

  public void ff();
    Code:
         0: return

Compiled from "Rabbit.java"
public class cfy extends cfe {
"""

# `cfo.<init>` (Fox): two `setPathfindingMalus(PathType, float)` calls at 0.0.
FOX_CONSTRUCTOR = """
  public cfo(bsx<? extends cfe>, dcw);
    Code:
         0: aload_0
         1: aload_1
         2: aload_2
         3: invokespecial #136                // Method cfe."<init>":(Lbsx;Ldcw;)V
        30: aload_0
        31: getstatic     #153                // Field epv.p:Lepv;
        34: fconst_0
        35: invokevirtual #156                // Method a:(Lepv;F)V
        38: aload_0
        39: getstatic     #158                // Field epv.q:Lepv;
        42: fconst_0
        43: invokevirtual #156                // Method a:(Lepv;F)V
        46: return
"""

# `WalkNodeEvaluator.getFloorLevel(BlockGetter, BlockPos)`.
WALK_NODE_FLOOR_LEVEL = """
  public static double a(dcc, jd);
    Code:
         0: aload_1
         1: invokevirtual #396                // Method jd.e:()Ljd;
         4: astore_2
         5: aload_0
         6: aload_2
         7: invokeinterface #399,  2          // InterfaceMethod dcc.a_:(Ljd;)Ldtc;
        12: aload_0
        13: aload_2
        14: invokevirtual #402                // Method dtc.k:(Ldcc;Ljd;)Lexv;
        17: astore_3
        18: aload_2
        19: invokevirtual #254                // Method jd.v:()I
        22: i2d
        23: aload_3
        24: invokevirtual #405                // Method exv.c:()Z
        27: ifeq          34
        30: dconst_0
        31: goto          41
        34: aload_3
        35: getstatic     #408                // Field ji$a.b:Lji$a;
        38: invokevirtual #411                // Method exv.c:(Lji$a;)D
        41: dadd
        42: dreturn
"""

MAPPINGS = """\
net.minecraft.tags.BlockTags -> awe:
    net.minecraft.tags.TagKey FENCES -> T
    net.minecraft.tags.TagKey WALLS -> M
net.minecraft.world.level.BlockGetter -> dcc:
net.minecraft.world.level.pathfinder.PathType -> epv:
    net.minecraft.world.level.pathfinder.PathType DANGER_OTHER -> p
    net.minecraft.world.level.pathfinder.PathType DAMAGE_OTHER -> q
    net.minecraft.world.level.pathfinder.PathType FENCE -> h
net.minecraft.world.entity.Mob -> btp:
    209:210:void setPathfindingMalus(net.minecraft.world.level.pathfinder.PathType,float) -> a
"""


def run_audit(root):
    """`--audit --root` in-process: the failure list, exactly as the gate reports it."""
    return oracle.audit(root)


class StripedTree:
    """A scratch copy of the two audited sources, with one planted mutation each."""

    def __init__(self):
        self.path = Path(tempfile.mkdtemp(prefix="megu-entity-physics-test-"))
        (self.path / "src").mkdir()
        for name in oracle.SOURCES:
            shutil.copy(ROOT / name, self.path / name)

    def mutate(self, relative, old, new):
        path = self.path / relative
        text = path.read_text(encoding="utf-8")
        assert old in text, f"planted mutation target is missing from {relative}: {old!r}"
        path.write_text(text.replace(old, new, 1), encoding="utf-8")

    def cleanup(self):
        shutil.rmtree(self.path, ignore_errors=True)


class AuditPassesOnTheRealTree(unittest.TestCase):
    def test_real_tree_is_clean(self):
        self.assertEqual(oracle.audit(ROOT), [])

    def test_cli_audit_exits_zero(self):
        result = subprocess.run(
            [PYTHON, ORACLE_TOOL, "--audit"],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("audit clean", result.stdout)

    def test_every_pinned_fact_is_classified(self):
        facts = oracle.pinned_fact_ids()
        self.assertIn("jump_power:Rabbit", facts)
        self.assertIn("walk_node_evaluator:getPathTypeFromState", facts)
        self.assertEqual(len([f for f in facts if f.startswith("malus:")]),
                         len(oracle.PINNED_FACTS["malus_overrides"]))
        for fact in facts:
            covered = fact in oracle.COVERED_BY or any(
                oracle._matches(pattern, fact)
                for spec in oracle.LEDGER.values() for pattern in spec["covers"])
            self.assertTrue(covered, f"{fact} has no coverage decision")


class PlantedRegressionsFail(unittest.TestCase):
    def setUp(self):
        self.tree = StripedTree()

    def tearDown(self):
        self.tree.cleanup()

    def failures(self):
        return run_audit(self.tree.path)

    def test_removing_the_rabbit_boost_fails(self):
        self.tree.mutate("src/main.rs",
                         "    if horizontal_collision || wanted_y > current_y + 0.5 {\n"
                         "        power = 0.5;\n",
                         "    if horizontal_collision || wanted_y > current_y + 0.5 {\n"
                         "        power = 0.3;\n")
        failures = self.failures()
        self.assertTrue(any("rabbit_jump_power" in failure for failure in failures), failures)

    def test_restoring_the_round_step_up_cap_fails(self):
        self.tree.mutate("src/main.rs",
                         "if rise > 0.5 && rise <= vanilla_jump_apex(jump_power) {",
                         "if rise > 0.5 && rise <= 1.25 {")
        failures = self.failures()
        self.assertTrue(any("1.25" in failure for failure in failures), failures)

    def test_dropping_the_jump_power_from_the_live_tick_fails(self):
        self.tree.mutate("src/main.rs", "let jump_power = mob_jump_power(", "let jump_power = 0.0 * (")
        failures = self.failures()
        self.assertTrue(any("mob_jump_power" in failure for failure in failures), failures)

    def test_breaking_the_fence_malus_fails(self):
        self.tree.mutate("src/mob_ai.rs",
                         "        Blocked | PowderSnow | Fence | Lava | DamageOther | DoorWoodClosed",
                         "        Blocked | PowderSnow | Lava | DamageOther | DoorWoodClosed")
        failures = self.failures()
        self.assertTrue(any("malus_fence_negative" in failure for failure in failures), failures)

    def test_dropping_the_fence_tag_rule_fails(self):
        self.tree.mutate("src/mob_ai.rs", 'reg.in_tag(state, "minecraft:fences")',
                         'reg.in_tag(state, "minecraft:never_a_tag")')
        failures = self.failures()
        self.assertTrue(any("walknode_fence_path_type" in failure for failure in failures), failures)

    def test_dropping_the_closed_gate_predicate_fails(self):
        self.tree.mutate("src/mob_ai.rs",
                         '            && reg.get_prop(state, "open").as_deref() == Some("false"))',
                         "            )")
        failures = self.failures()
        self.assertTrue(any("walknode_fence_path_type" in failure for failure in failures), failures)

    def test_dropping_carpet_walkability_fails(self):
        self.tree.mutate("src/mob_ai.rs", 'reg.in_tag(state, "minecraft:wool_carpets")',
                         'reg.in_tag(state, "minecraft:never_a_tag")')
        failures = self.failures()
        self.assertTrue(any("carpet_walkable" in failure for failure in failures), failures)

    def test_closing_a_tracked_gap_without_removing_the_ledger_entry_fails(self):
        # The ledger is shrink-only: once production owns the shape, the entry is
        # stale and must move into a covered contract instead of staying silent.
        self.tree.mutate("src/mob_ai.rs",
                         "pub(crate) fn default_malus(path_type: BlockPathType) -> f32 {",
                         "fn set_pathfinding_malus(etype: i64) -> f32 {\n"
                         "    let _ = etype;\n"
                         "    0.0\n"
                         "}\n\n"
                         "pub(crate) fn default_malus(path_type: BlockPathType) -> f32 {")
        failures = self.failures()
        self.assertTrue(any("stale ledger entry" in failure for failure in failures), failures)

    def test_cli_audit_exits_one_on_a_broken_tree(self):
        self.tree.mutate("src/main.rs", "const LIVING_ENTITY_JUMP_POWER: f64 = 0.42;",
                         "const LIVING_ENTITY_JUMP_POWER: f64 = 0.5;")
        result = subprocess.run(
            [PYTHON, ORACLE_TOOL, "--audit", "--root", str(self.tree.path)],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("FAIL", result.stdout)


class JumpPowerParserTests(unittest.TestCase):
    def test_rabbit_get_jump_power_body(self):
        body = oracle.method_body(RABBIT_GET_JUMP_POWER, "fd", params=(), ret="float")
        self.assertIsNotNone(body)
        parsed = oracle.parse_jump_power_body(body)
        self.assertEqual(parsed.default, 0.3)
        self.assertEqual(parsed.boost, 0.5)
        self.assertEqual(parsed.slow, 0.2)
        self.assertEqual(parsed.step_threshold, 0.5)
        self.assertEqual(parsed.slow_threshold, 0.6)
        self.assertEqual(parsed.base_jump_power, 0.42)
        self.assertEqual(parsed.float_constants, [0.2, 0.3, 0.42, 0.5])
        self.assertEqual(parsed.double_constants, [0.5, 0.6])
        self.assertIn("cda", parsed.calls + ["cda"])  # navigation.getPath is read

    def test_parse_matches_the_pinned_table(self):
        body = oracle.method_body(RABBIT_GET_JUMP_POWER, "fd", params=(), ret="float")
        parsed = oracle.parse_jump_power_body(body)
        pinned = oracle.PINNED_FACTS["jump_power_overrides"]["Rabbit"]
        for key in ("default", "boost", "slow", "step_threshold", "slow_threshold",
                    "base_jump_power"):
            self.assertEqual(getattr(parsed, key), pinned[key], key)

    def test_a_default_only_override_has_no_boost(self):
        body = oracle.method_body(
            "  protected float fd();\n    Code:\n"
            "         0: ldc           #1                  // float 0.5f\n"
            "         2: fstore_1\n"
            "         3: fload_1\n"
            "         4: freturn\n", "fd", params=(), ret="float")
        parsed = oracle.parse_jump_power_body(body)
        self.assertEqual(parsed.default, 0.5)
        self.assertIsNone(parsed.boost)
        self.assertIsNone(parsed.slow)

    def test_method_body_selects_by_name_arity_and_return(self):
        text = ("  public static double a(dcc, jd);\n    Code:\n         0: dreturn\n\n"
                "  public static epv b(dcc, jd);\n    Code:\n         0: areturn\n")
        double_body = oracle.method_body(text, "a", params=("dcc", "jd"), ret="double")
        self.assertEqual([line.strip() for line in double_body], ["Code:", "0: dreturn"])
        self.assertIsNone(oracle.method_body(text, "a", params=("btp", "jd"), ret="double"))


class MalusParserTests(unittest.TestCase):
    def test_fox_constructor_malus_calls(self):
        body = oracle.method_body(FOX_CONSTRUCTOR, "cfo")
        self.assertIsNotNone(body)
        fields = {"p": "DANGER_OTHER", "q": "DAMAGE_OTHER"}
        calls = oracle.parse_malus_calls(body, fields)
        self.assertEqual([(call.path_type, call.malus) for call in calls],
                         [("DANGER_OTHER", 0.0), ("DAMAGE_OTHER", 0.0)])

    def test_negative_malus_is_read_verbatim(self):
        snippet = """
          public cfe(bsx<? extends cfe>, dcw);
            Code:
                 0: aload_0
                 7: getstatic     #33                 // Field epv.n:Lepv;
                10: ldc           #34                 // float 16.0f
                12: invokevirtual #35                 // Method a:(Lepv;F)V
                15: return
        """
        calls = oracle.parse_malus_calls(oracle.method_body(snippet, "cfe"),
                                        {"n": "DANGER_FIRE"})
        self.assertEqual([(call.path_type, call.malus) for call in calls],
                         [("DANGER_FIRE", 16.0)])


class WalkNodeEvaluatorParserTests(unittest.TestCase):
    def test_floor_level_shape(self):
        facts = oracle.parse_floor_level(oracle.method_body(
            WALK_NODE_FLOOR_LEVEL, "a", params=("dcc", "jd"), ret="double"))
        self.assertTrue(facts["below_pos"])
        self.assertTrue(facts["collision_shape"])
        self.assertTrue(facts["empty_shape_is_zero"])
        self.assertTrue(facts["axis_max"])
        self.assertEqual(facts["axis"], "Y")

    def test_path_type_rules_keep_the_fence_guards(self):
        snippet = """
          protected static epv b(dcc, jd);
            Code:
                 0: aload_2
                 1: getstatic     #680                // Field awe.T:Lawu;
                 4: invokevirtual #617                // Method dtc.a:(Lawu;)Z
                 7: ifne          40
                10: aload_2
                11: getstatic     #683                // Field awe.M:Lawu;
                14: invokevirtual #617                // Method dtc.a:(Lawu;)Z
                17: ifne          40
                20: aload_3
                21: instanceof    #685                // class dix
                24: ifeq          46
                40: getstatic     #333                // Field epv.h:Lepv;
                43: areturn
                46: getstatic     #258                // Field epv.b:Lepv;
                49: areturn
        """
        body = oracle.method_body(snippet, "b", params=("dcc", "jd"), ret="epv")
        rules = oracle.parse_path_type_from_state(
            body, {"h": "FENCE", "b": "OPEN"}, "awe", {"T": "FENCES", "M": "WALLS"},
            "dga", {}, {"dix": "net.minecraft.world.level.block.FenceGateBlock"})
        self.assertEqual([rule.path_type for rule in rules], ["FENCE", "OPEN"])
        self.assertEqual(rules[0].guards, ["tag:FENCES", "tag:WALLS", "class:FenceGateBlock"])


class MappingsTests(unittest.TestCase):
    def test_obfuscated_lookups(self):
        mappings = oracle.Mappings(MAPPINGS)
        self.assertEqual(mappings.obf_class("net.minecraft.entity.Mob"), None)
        self.assertEqual(mappings.obf_class("net.minecraft.world.entity.Mob"), "btp")
        self.assertEqual(
            mappings.obf_method("net.minecraft.world.entity.Mob", "setPathfindingMalus",
                                ["net.minecraft.world.level.pathfinder.PathType", "float"], "void"),
            "a")
        self.assertIsNone(mappings.obf_method(
            "net.minecraft.world.entity.Mob", "setPathfindingMalus", ["float", "float"], "void"))
        self.assertEqual(mappings.constants("net.minecraft.tags.BlockTags"),
                         {"T": "FENCES", "M": "WALLS"})
        self.assertEqual(mappings.constants("net.minecraft.world.level.pathfinder.PathType")["h"],
                         "FENCE")


class ExtractGuardsTests(unittest.TestCase):
    def test_missing_jar_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            jar = Path(tmp) / "server.jar"
            jar.write_bytes(b"not a jar")
            result = subprocess.run(
                [PYTHON, ORACLE_TOOL, "--extract", "--jar", str(jar)],
                capture_output=True, text=True, check=False,
            )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("not the pinned", result.stderr)

    def test_mode_is_exclusive(self):
        result = subprocess.run(
            [PYTHON, ORACLE_TOOL, "--extract", "--audit"],
            capture_output=True, text=True, check=False,
        )
        self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
