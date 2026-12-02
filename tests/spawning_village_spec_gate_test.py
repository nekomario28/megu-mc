#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for `tools/spawning_village_spec_gate.py`.

Three things are held down here, because each one is a way the gate could be
decorative:

* the audit passes on the real tree, and it fails (exit 1) when a rule is planted
  broken in a copy of that tree. The planted cases cover a drifted cap, a drifted
  raider-table number, a deleted regression anchor, a deleted source file and a
  closed tracked gap - the gate is only worth wiring into CI if it can go red.
* the ledger is shrink-only: every entry names a real invariant, ids are unique,
  and the ceiling is not raised silently.
* the bytecode parsers read what they claim. The synthetic `javap -c` blocks below
  are copied from the shapes the pinned jar produces (`MobCategory.<clinit>`,
  `Raid.getNumGroups`, `RaiderType.<clinit>`, `DimensionType.<clinit>`,
  `NaturalSpawner.<clinit>`, `WorldgenRandom.seedSlimeChunk`), so a parser
  regression fails without needing the jar.

When the pinned jar, the mappings and `javap` are all present, one more class
checks the whole chain: `--extract` must reproduce `SPEC` exactly, which is what
makes the hermetic half bytecode-grounded rather than hand-maintained.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GATE = ROOT / "tools" / "spawning_village_spec_gate.py"
JAR = Path(
    os.environ.get(
        "MEGU_VANILLA_JAR",
        str(Path.home() / ".cache/mc-spine-audit/load/vanilla/server.jar"),
    )
).expanduser()
MAPPINGS = Path(
    os.environ.get(
        "MEGU_VANILLA_MAPPINGS", str(Path.home() / ".cache/megu-work/mc121/server.txt")
    )
).expanduser()

sys.path.insert(0, str(ROOT / "tools"))
import spawning_village_spec_gate as gate  # noqa: E402  (path set above)

HAVE_REFERENCE = bool(JAR.is_file() and MAPPINGS.is_file() and shutil.which("javap"))

#: The interpreter to re-enter the gate with. An embedded Python (and some
#: launchers) point `sys.executable` at something that is not Python, so fall back
#: to the `python3` on PATH the same way the other gate tests here do.
PYTHON = sys.executable if Path(sys.executable).name.lower().startswith("python") else "python3"


def run_gate(*args, cwd=None):
    """Run the gate as a user would: a subprocess, so exit codes are real."""
    return subprocess.run(
        [PYTHON, str(GATE), *args],
        capture_output=True,
        text=True,
        cwd=cwd,
    )


def copy_audited_tree(dest):
    """Copy only the files the audit reads, keeping their relative paths."""
    for name in gate.audited_files():
        if any(char in name for char in "*?["):
            continue
        source = ROOT / name
        target = Path(dest) / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)


def patch(dest, name, old, new):
    """Replace one exact string in a copied source file."""
    path = Path(dest) / name
    text = path.read_text(encoding="utf-8")
    if old not in text:
        raise AssertionError(f"{old!r} is not in {name}; the fixture drifted")
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


class PlantedLedger:
    """Run a block with `TRACKED_GAPS` replaced by `entries`.

    The shipped ledger is empty, so the ledger half of the audit — a `TRACKED`
    entry for a fault that still holds, a `FAIL` for one that no longer does — is
    exercised by planting entries in memory rather than by shipping a divergence
    the tree no longer carries.
    """

    def __init__(self, entries):
        self.entries = entries

    def __enter__(self):
        self.original = gate.TRACKED_GAPS
        self.ceiling = gate.MAX_TRACKED_GAPS
        gate.TRACKED_GAPS = self.entries
        # The ratchet pairs with the entry: planting one is exactly the "explicit
        # edit here" the ceiling asks for, so raise it in the same step.
        gate.MAX_TRACKED_GAPS = max(self.ceiling, len(self.entries))
        return self.entries

    def __exit__(self, *exc):
        gate.TRACKED_GAPS = self.original
        gate.MAX_TRACKED_GAPS = self.ceiling
        return False


# --------------------------------------------------------------------------- #
# The real tree
# --------------------------------------------------------------------------- #


class AuditOnTheRealTree(unittest.TestCase):
    def test_audit_passes_with_no_failures(self):
        result = run_gate("--audit")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("FAIL 0", result.stdout)
        self.assertNotIn("[FAIL]", result.stdout)
        self.assertTrue(result.stdout.rstrip().endswith("OK"), result.stdout)

    def test_audit_covers_every_invariant_and_ledger_entry(self):
        result = run_gate("--audit")
        for invariant in gate.INVARIANTS:
            self.assertIn(f"[PASS] {invariant['id']}", result.stdout)
        for gap in gate.TRACKED_GAPS:
            self.assertIn(f"[TRACKED] {gap['id']}", result.stdout)
        self.assertEqual(result.stdout.count("[PASS]"), len(gate.INVARIANTS))

    def test_every_invariant_cites_a_bytecode_owner(self):
        # A citation that does not name a vanilla class is not a citation.
        owners = {
            "MobCategory",
            "NaturalSpawner",
            "Mob",
            "ServerChunkCache",
            "WorldgenRandom",
            "Slime",
            "DimensionType",
            "Animal",
            "AgeableMob",
            "Villager",
            "GossipType",
            "Raid",
        }
        for invariant in gate.INVARIANTS:
            self.assertTrue(
                any(owner in invariant["citation"] for owner in owners),
                f"{invariant['id']} cites no vanilla owner: {invariant['citation']}",
            )
            for _path, _pattern, why in invariant["prod"] + invariant["tests"]:
                self.assertTrue(why.strip(), invariant["id"])

    def test_json_report_is_machine_readable(self):
        result = run_gate("--audit", "--json")
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["schema"], gate.AUDIT_SCHEMA)
        self.assertEqual(report["jar_sha1"], gate.JAR_SHA1)
        self.assertTrue(report["ok"])
        self.assertEqual(report["counts"]["fail"], 0)
        self.assertEqual(len(report["invariants"]), len(gate.INVARIANTS))
        self.assertEqual(len(report["tracked_gaps"]), len(gate.TRACKED_GAPS))
        self.assertEqual(report["orphan_gaps"], [])

    def test_audited_files_all_exist(self):
        for name in gate.audited_files():
            if any(char in name for char in "*?["):
                continue
            self.assertTrue((ROOT / name).is_file(), name)

    def test_missing_root_is_not_a_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = run_gate("--audit", "--root", str(Path(tmp) / "absent"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("not a directory", result.stderr)

    def test_no_mode_is_a_usage_error(self):
        result = run_gate()
        self.assertEqual(result.returncode, 2)
        self.assertIn("--extract or --audit", result.stderr)


# --------------------------------------------------------------------------- #
# Planted regressions: the gate must go red
# --------------------------------------------------------------------------- #


class AuditCatchesRegressions(unittest.TestCase):
    def test_drifted_monster_cap_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            copy_audited_tree(tmp)
            patch(tmp, "src/natural_spawner.rs", "Self::Monster => 70,", "Self::Monster => 72,")
            result = run_gate("--audit", "--root", tmp)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("[FAIL] mob_category.caps", result.stdout)
        self.assertIn("monster cap", result.stdout)

    def test_drifted_raider_table_number_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            copy_audited_tree(tmp)
            patch(tmp, "src/villager_raid.rs", "    [5, 2, 2, 1, 2],", "    [5, 2, 2, 1, 3],")
            result = run_gate("--audit", "--root", tmp)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("[FAIL] raid.waves", result.stdout)

    def test_drifted_moon_phase_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            copy_audited_tree(tmp)
            patch(
                tmp,
                "src/natural_spawner.rs",
                "= [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];",
                "= [1.0, 0.75, 0.5, 0.25, 0.1, 0.25, 0.5, 0.75];",
            )
            result = run_gate("--audit", "--root", tmp)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("[FAIL] dimension_type.moon_brightness", result.stdout)

    def test_removed_regression_anchor_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            copy_audited_tree(tmp)
            patch(
                tmp,
                "src/villager_raid.rs",
                "fn raid_difficulty_wave_counts_match_vanilla_1_21_1",
                "fn wave_counts_were_renamed",
            )
            result = run_gate("--audit", "--root", tmp)
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("[FAIL] raid.waves", result.stdout)
        self.assertIn("wave counts", result.stdout)

    def test_missing_source_file_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            copy_audited_tree(tmp)
            (Path(tmp) / "src" / "villager_raid.rs").unlink()
            result = run_gate("--audit", "--root", tmp)
        self.assertEqual(result.returncode, 1, result.stdout)
        for invariant in gate.INVARIANTS:
            if any(check[0] == "src/villager_raid.rs" for check in invariant["prod"]):
                self.assertIn(f"[FAIL] {invariant['id']}", result.stdout)

    def test_relative_root_works(self):
        # CI copies a tree and cds into it; a relative --root must behave the same.
        with tempfile.TemporaryDirectory() as tmp:
            copy_audited_tree(tmp)
            result = run_gate("--audit", "--root", ".", cwd=tmp)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


# --------------------------------------------------------------------------- #
# Ledger hygiene
# --------------------------------------------------------------------------- #


class Ledger(unittest.TestCase):
    """The ledger's shape and its two verdicts, over the shipped table and plants.

    The shipped ledger is empty because every audited sub-rule is implemented, so
    the shape rules run over `PLANTS` as well — entries written the way the ledger
    writes them — instead of being vacuous loops.
    """

    #: A well-formed entry for a rule that still holds in its divergent shape: the
    #: old 80-tick love write is gone and the 600-tick one is present.
    PLANTS = [
        {
            "id": "planted.divergent",
            "invariant": "animal.breeding",
            "kind": "divergent",
            "detail": "a planted entry in the ledger's own shape",
            "markers": [
                (gate.INTERACT, r"\*love = ANIMAL_LOVE_TICKS;", "present"),
                (gate.INTERACT, r"\*love = 80;", "absent"),
            ],
        },
    ]

    def table(self):
        return [*gate.TRACKED_GAPS, *self.PLANTS]

    def test_every_gap_names_a_known_invariant(self):
        known = {invariant["id"] for invariant in gate.INVARIANTS}
        for gap in self.table():
            self.assertIn(gap["invariant"], known, gap["id"])

    def test_gap_ids_are_unique(self):
        ids = [gap["id"] for gap in self.table()]
        self.assertEqual(len(ids), len(set(ids)), ids)

    def test_ledger_is_shrink_only(self):
        self.assertLessEqual(len(gate.TRACKED_GAPS), gate.MAX_TRACKED_GAPS)
        for gap in self.table():
            self.assertTrue(gap["detail"].strip(), gap["id"])
            self.assertIn(gap["kind"], {"divergent", "unimplemented"}, gap["id"])
            self.assertTrue(gap["markers"], gap["id"])
            expectations = {marker[2] for marker in gap["markers"]}
            self.assertTrue(expectations <= {"present", "absent"}, gap["id"])
            self.assertIn("absent", expectations, gap["id"])

    def test_gaps_do_not_claim_a_closed_rule(self):
        # Every "absent" marker must still be absent on the real tree, which is
        # what the audit itself enforces; assert the same thing here so a stale
        # ledger entry fails in the unit suite too.
        paths = [*gate.audited_files(), *(p for gap in self.PLANTS for p, _, _ in gap["markers"])]
        cache = gate.read_sources(ROOT, paths)
        for gap in self.table():
            for path, pattern, expectation in gap["markers"]:
                found = gate.matches(cache, path, pattern)
                self.assertEqual(
                    found,
                    expectation == "present",
                    f"{gap['id']}: {path} {pattern} should be {expectation}",
                )

    def test_the_shipped_ledger_is_empty(self):
        """Every audited sub-rule is implemented, so nothing is declared."""
        self.assertEqual(gate.TRACKED_GAPS, [])
        self.assertEqual(gate.MAX_TRACKED_GAPS, 0)
        report = gate.run_audit(ROOT)
        self.assertTrue(report["ok"])
        self.assertEqual(report["tracked_gaps"], [])
        self.assertEqual(report["counts"]["tracked_gaps"], 0)

    def test_a_planted_gap_is_reported_as_tracked(self):
        with PlantedLedger(self.PLANTS):
            report = gate.run_audit(ROOT)
        self.assertTrue(report["ok"])
        self.assertEqual(
            [(row["id"], row["status"]) for row in report["tracked_gaps"]],
            [("planted.divergent", "TRACKED")],
        )
        self.assertIn("[TRACKED] planted.divergent", gate.format_audit(report))

    def test_closed_gap_demands_a_ledger_update(self):
        """The rule the entry waived now holds, so the entry has to go."""
        closed = [
            {
                "id": "planted.stale",
                "invariant": "animal.breeding",
                "kind": "divergent",
                "detail": "a planted entry whose divergent shape is gone",
                "markers": [(gate.INTERACT, r"\*love = 80;", "present")],
            }
        ]
        with PlantedLedger(closed):
            report = gate.run_audit(ROOT)
        self.assertFalse(report["ok"])
        row = report["tracked_gaps"][0]
        self.assertEqual(row["status"], "FAIL")
        self.assertIn("the divergent shape is gone", row["problems"][0])
        self.assertIn("CLOSED?", gate.format_audit(report))

    def test_implemented_rule_closes_its_gap(self):
        """An `absent` marker that the tree now carries fails the ledger entry."""
        implemented = [
            {
                "id": "planted.implemented",
                "invariant": "ageable_mob.growth",
                "kind": "unimplemented",
                "detail": "a planted entry for a rule the tree now implements",
                "markers": [
                    (gate.INTERACT, r"fn feeding_age_up_ticks\(", "absent"),
                ],
            }
        ]
        with PlantedLedger(implemented):
            report = gate.run_audit(ROOT)
        self.assertFalse(report["ok"])
        row = report["tracked_gaps"][0]
        self.assertEqual(row["status"], "FAIL")
        self.assertIn("the rule now exists", row["problems"][0])

    def test_orphan_gap_names_an_invariant_that_does_not_exist(self):
        orphan = [
            {
                "id": "planted.orphan",
                "invariant": "nope.not.a.rule",
                "kind": "divergent",
                "detail": "a planted entry pointing at no invariant",
                "markers": [(gate.INTERACT, r"\*love = 80;", "absent")],
            }
        ]
        with PlantedLedger(orphan):
            report = gate.run_audit(ROOT)
        self.assertFalse(report["ok"])
        self.assertEqual(report["orphan_gaps"], ["planted.orphan"])


# --------------------------------------------------------------------------- #
# Bytecode parsing, from synthetic javap blocks
# --------------------------------------------------------------------------- #

MOB_CATEGORY_CLINIT = """
  static {};
    Code:
         0: new           #2                  // class btq
         3: dup
         4: ldc           #100                // String MONSTER
         6: iconst_0
         7: ldc           #102                // String monster
         9: bipush        70
        11: iconst_0
        12: iconst_0
        13: sipush        128
        16: invokespecial #104                // Method "<init>":(Ljava/lang/String;ILjava/lang/String;IZZI)V
        19: putstatic     #82                 // Field a:Lbtq;
        22: new           #2                  // class btq
        25: dup
        26: ldc           #106                // String CREATURE
        28: iconst_1
        29: ldc           #108                // String creature
        31: bipush        10
        33: iconst_1
        34: iconst_1
        35: sipush        128
        38: invokespecial #104                // Method "<init>":(Ljava/lang/String;ILjava/lang/String;IZZI)V
        41: putstatic     #84                 // Field b:Lbtq;
        44: return
"""

DIFFICULTY_SWITCH = """
  public static int a(bqo);
    Code:
         0: aload_0
         1: invokevirtual #1                  // Method bqo.a:()I
         4: tableswitch   { // 1 to 3
                       1: 36
                       2: 38
                       3: 40
                 default: 43
            }
        36: iconst_3
        37: ireturn
        38: iconst_5
        39: ireturn
        40: bipush        7
        42: ireturn
        43: iconst_0
        44: ireturn
"""

RAIDER_CLINIT = """
  static {};
    Code:
         0: new           #2                  // class coi$b
         3: dup
         4: ldc           #64                 // String VINDICATOR
         6: iconst_0
         7: getstatic     #69                 // Field bsx.bk:Lbsx;
        10: bipush        3
        12: newarray       int
        14: dup
        15: iconst_0
        16: iconst_0
        17: iastore
        18: dup
        19: iconst_1
        20: iconst_4
        21: iastore
        22: dup
        23: iconst_2
        24: iconst_2
        25: iastore
        26: invokespecial #71                 // Method "<init>":(Ljava/lang/String;ILbsx;[I)V
        29: putstatic     #52                 // Field a:Lcoi$b;
        32: new           #2                  // class coi$b
        35: dup
        36: ldc           #83                 // String WITCH
        38: iconst_1
        39: getstatic     #87                 // Field bsx.bw:Lbsx;
        42: bipush        3
        44: newarray       int
        46: dup
        47: iconst_0
        48: iconst_0
        49: iastore
        50: dup
        51: iconst_1
        52: iconst_0
        53: iastore
        54: dup
        55: iconst_2
        56: iconst_3
        57: iastore
        58: invokespecial #71                 // Method "<init>":(Ljava/lang/String;ILbsx;[I)V
        61: putstatic     #56                 // Field c:Lcoi$b;
        64: return
"""

MOON_CLINIT = """
  static {};
    Code:
         0: bipush        3
         2: newarray       float
         4: dup
         5: iconst_0
         6: fconst_1
         7: fastore
         8: dup
         9: iconst_1
        10: ldc_w         #556                // float 0.75f
        13: fastore
        14: dup
        15: iconst_2
        16: fconst_0
        17: fastore
        18: putstatic     #560                // Field j:[F
        21: return
"""

SPAWNER_CLINIT = """
  static {};
    Code:
         0: ldc2_w        #774                // double 17.0d
         3: ldc2_w        #776                // double 2.0d
         6: invokestatic  #783                // Method java/lang/Math.pow:(DD)D
         9: d2i
        10: putstatic     #785                // Field e:I
        13: return
"""

SEED_METHOD = """
  public static ayw a(int, int, long, long);
    Code:
         0: lload_2
         1: iload_0
         2: iload_0
         3: imul
         4: ldc           #63                 // int 4987142
         6: imul
         7: i2l
         8: ladd
         9: iload_0
        10: ldc           #64                 // int 5947611
        12: imul
        13: i2l
        14: ladd
        15: iload_1
        16: iload_1
        17: imul
        18: i2l
        19: ldc2_w        #65                 // long 4392871l
        22: lmul
        23: ladd
        24: iload_1
        25: ldc           #67                 // int 389711
        27: imul
        28: i2l
        29: ladd
        30: lload         4
        32: lxor
        33: invokestatic  #70                 // InterfaceMethod ayw.a:(J)Layw;
        36: areturn

  public void a(long, int, int, int);
    Code:
         0: iload_3
         1: i2l
         2: ldc2_w        #58                 // long 341873128712l
         5: lmul
         6: lload_1
         7: ladd
         8: lstore        6
        10: return
"""

FIELD_AND_METHOD_CLASH = """
public final class btq extends java.lang.Enum<btq> {
  public static final btq g;

  public int g();
    Code:
         0: bipush        32
         2: ireturn
}
"""


class BytecodeParsing(unittest.TestCase):
    def test_enum_rows_read_caps_and_despawn_distance(self):
        rows = gate.enum_rows(gate.clinit_body(MOB_CATEGORY_CLINIT), 7)
        self.assertEqual(rows[0][2:], ["monster", 70, 0, 0, 128])
        self.assertEqual(rows[1][2:], ["creature", 10, 1, 1, 128])

    def test_enum_rows_reject_a_short_constructor(self):
        with self.assertRaises(gate.SpecError):
            gate.enum_rows(gate.clinit_body(MOB_CATEGORY_CLINIT), 8)

    def test_switch_values_read_the_difficulty_groups(self):
        groups, default = gate.switch_values(DIFFICULTY_SWITCH)
        self.assertEqual(groups, {1: 3, 2: 5, 3: 7})
        self.assertEqual(default, 0)

    def test_switch_values_refuse_a_non_literal_target(self):
        with self.assertRaises(gate.SpecError):
            gate.switch_values(DIFFICULTY_SWITCH.replace("36: iconst_3", "36: aload_0"))

    def test_int_arrays_read_the_raider_tables(self):
        rows = dict(gate.int_arrays(gate.clinit_body(RAIDER_CLINIT)))
        self.assertEqual(rows["VINDICATOR"], [0, 4, 2])
        self.assertEqual(rows["WITCH"], [0, 0, 3])

    def test_float_array_reads_the_moon_phases(self):
        table = gate.float_array_to_field(gate.clinit_body(MOON_CLINIT), "j")
        self.assertEqual(table, [1.0, 0.75, 0.0])

    def test_math_pow_is_the_cap_area(self):
        self.assertEqual(gate.math_pow_int(gate.clinit_body(SPAWNER_CLINIT)), 289)

    def test_seed_constants_keep_bytecode_order(self):
        body = gate.member_body(SEED_METHOD, "a", 4, ["int", "int", "long", "long"])
        order = [
            value
            for kind, value in gate.constants(body)
            if kind in ("int", "long")
        ]
        self.assertEqual(order, [4987142, 5947611, 4392871, 389711])

    def test_member_body_skips_the_enum_field_of_the_same_name(self):
        # `MobCategory.WATER_AMBIENT` is field `g` and `getNoDespawnDistance` is
        # method `g`; reading the field would silently return no instructions.
        body = gate.member_body(FIELD_AND_METHOD_CLASH, "g", 0)
        self.assertIn("bipush        32", body)
        with self.assertRaises(gate.SpecError):
            gate.member_body(FIELD_AND_METHOD_CLASH, "g", 1)

    def test_member_body_needs_the_parameter_list(self):
        # Two `a` methods of the same arity; only the primitive list separates them.
        with self.assertRaises(gate.SpecError):
            gate.member_body(SEED_METHOD, "a", 4)

    def test_literal_before_finds_the_modulo_divisor(self):
        body = """
    Code:
         0: lload_1
         1: ldc2_w        #267                // long 24000l
         4: ldiv
         5: lrem
        """
        self.assertEqual(gate.literal_before(body, "lrem"), ("long", 24000))


# --------------------------------------------------------------------------- #
# The chain: extraction must reproduce SPEC (needs the pinned reference)
# --------------------------------------------------------------------------- #


@unittest.skipUnless(HAVE_REFERENCE, "pinned jar, mappings and javap are required")
class ExtractionMatchesSpec(unittest.TestCase):
    def extract(self):
        result = run_gate("--extract", "--jar", str(JAR), "--mappings", str(MAPPINGS))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def test_extraction_reproduces_spec(self):
        payload = json.loads(self.extract().stdout)
        self.assertEqual(payload["schema"], gate.SCHEMA)
        self.assertEqual(payload["jar_sha1"], gate.JAR_SHA1)
        self.assertEqual(payload["invariants"], gate.SPEC)

    def test_extraction_is_deterministic(self):
        first = json.loads(self.extract().stdout)
        second = json.loads(self.extract().stdout)
        self.assertEqual(first, second)

    def test_extraction_rejects_a_foreign_jar(self):
        with tempfile.TemporaryDirectory() as tmp:
            bogus = Path(tmp) / "server.jar"
            bogus.write_bytes(b"not the pinned jar")
            result = run_gate("--extract", "--jar", str(bogus), "--mappings", str(MAPPINGS))
        self.assertEqual(result.returncode, 2)
        self.assertIn("not the pinned", result.stderr)

    def test_extraction_rejects_absent_mappings(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = run_gate("--extract", "--jar", str(JAR), "--mappings", str(Path(tmp) / "none.txt"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("mappings absent", result.stderr)

    def test_extraction_rejects_an_absent_jar(self):
        result = run_gate("--extract", "--jar", str(ROOT / "no-such-server.jar"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("server jar absent", result.stderr)


if __name__ == "__main__":
    unittest.main()
