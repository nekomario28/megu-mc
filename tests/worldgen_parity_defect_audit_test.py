#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Hermetic tests for tools/worldgen_parity_defect_audit.py.

Every rule gets a synthetic worldgen module that must fail on the exact shape the
project kept re-fixing — the inverted `OreFeature` chance test, the premature
`surface_mats` build inside `max_extension_top`, a `betweenClosed` claim on a
z-fastest walk, `state_of(..).unwrap_or(0)`, and `as i32` on a negative-capable
float — plus the fixed form that must pass. Masking cases prove a ``#[cfg(test)]``
item, a comment or a string can never inflate a count, and the ratchet cases prove a
new finding fails immediately while a fixed one is reported as stale.
"""

import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))

import worldgen_parity_defect_audit as audit

STUB = '// stub module for the hermetic tree\n'


def build(root, files):
    """Write ``{relative path: text}`` under ``root``."""
    for relative, text in files.items():
        target = Path(root) / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding='utf-8')


def findings(root, rule=None):
    """The non-allow-listed findings of ``root``, optionally for one rule."""
    report = audit.audit(root)
    return [item for item in report['findings']
            if not item['allowed'] and (rule is None or item['rule'] == rule)]


def run(root, *argv):
    """Run the CLI, returning ``(exit code, stdout, stderr)``."""
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = audit.main(['--root', str(root), *argv])
    return code, out.getvalue(), err.getvalue()


class TempTree(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)

    def tearDown(self):
        self._dir.cleanup()

    def tree(self, files):
        build(self.root, files)
        return self.root

    def full_tree(self, files):
        """A tree ``main`` accepts: every audited module present, then the fixture."""
        build(self.root, {path: STUB for path in audit.WORLDGEN_FILES})
        build(self.root, files)
        return self.root


class ChanceCompareRule(TempTree):
    """Rule 1: the vanilla `nextFloat() < chance` test written as `>=`."""

    def test_flags_a_chance_comparison_inversion(self):
        # The generic shape still fails closed: a negated early-exit gate is suspect unless
        # a pinned bytecode/oracle citation allow-lists that exact site.
        self.tree({'worldgen/src/feature.rs': (
            'fn generic_air_discard_ok(discard: f32, r: &mut Xor) -> bool {\n'
            '    if discard <= 0.0 {\n'
            '        return true;\n'
            '    }\n'
            '    if discard < 1.0 && r.next_f32() >= discard {\n'
            '        return true;\n'
            '    }\n'
            '    false\n'
            '}\n')})
        found = findings(self.root, audit.RULE_CHANCE)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], 'generic_air_discard_ok')
        self.assertEqual(found[0]['line'], 5)
        self.assertNotIn('allow-listed', found[0]['detail'])


    def test_the_ore_skip_check_has_a_pinned_allowlist_entry(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn ore_air_discard_ok(discard: f32, r: &mut Xor) -> bool {\n'
            '    if discard < 1.0 && r.next_f32() >= discard {\n'
            '        return true;\n'
            '    }\n'
            '    false\n'
            '}\n')})
        report = audit.audit(self.root)
        ore = [item for item in report['findings']
               if item['rule'] == audit.RULE_CHANCE
               and item['symbol'] == 'ore_air_discard_ok']
        self.assertEqual(len(ore), 1, ore)
        self.assertTrue(ore[0]['allowed'], ore)
        self.assertIn('OreFeature.shouldSkipAirCheck', ore[0]['detail'])

    def test_flags_a_value_position_roll(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn roll(rng: &mut Xor) -> bool { rng.next_f64() >= 0.7 }\n')})
        found = findings(self.root, audit.RULE_CHANCE)
        self.assertEqual(len(found), 1, found)
        self.assertIn('complement', found[0]['detail'])

    def test_flags_an_inverted_while_gate(self):
        # A loop condition has no early-exit equivalence: the complement changes which
        # iterations run, not only which cells are accepted.
        self.tree({'worldgen/src/tree.rs': (
            'fn hanger(rng: &mut Xor, air: bool) {\n'
            '    while air && rng.next_f32() >= 0.5 {\n'
            '        break;\n'
            '    }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_CHANCE)
        self.assertEqual(len(found), 1, found)
        self.assertIn('loop condition', found[0]['detail'])

    def test_an_early_exit_gate_is_reported_unless_documented(self):
        # Documented shapes live in the allow-list; the shape alone is not a licence,
        # because `OreFeature` was exactly this shape and was wrong.
        self.tree({'worldgen/src/feature.rs': (
            'fn gate(rng: &mut Xor, chance: f32) -> bool {\n'
            '    if rng.next_f32() >= chance {\n'
            '        return false;\n'
            '    }\n'
            '    true\n'
            '}\n')})
        found = findings(self.root, audit.RULE_CHANCE)
        self.assertEqual(len(found), 1, found)
        self.assertIn('early-exit gate', found[0]['detail'])
        self.assertIn('allow-list entry', found[0]['detail'])

    def test_greater_than_is_a_vanilla_comparison(self):
        # `nextFloat() > p` is a different vanilla test, not the inversion.
        self.tree({'worldgen/src/feature.rs': (
            'fn roll(rng: &mut Xor, density: f32) -> bool {\n'
            '    if rng.next_f32() > density {\n'
            '        return false;\n'
            '    }\n'
            '    true\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_CHANCE), [])

    def test_less_than_acceptance_is_clean(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn ok(rng: &mut Xor, discard: f32) -> bool {\n'
            '    if rng.next_f32() < discard {\n'
            '        return true;\n'
            '    }\n'
            '    false\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_CHANCE), [])

    def test_degenerate_bounds_cannot_express_a_chance(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn ok(rng: &mut Xor) -> bool {\n'
            '    if rng.next_f32() >= 0.0 || rng.next_f32() >= 1.0 {\n'
            '        return true;\n'
            '    }\n'
            '    false\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_CHANCE), [])

    def test_ignores_cfg_test_items_comments_and_strings(self):
        self.tree({'worldgen/src/feature.rs': (
            '// if rng.next_f32() >= chance { return; } in a comment is not code\n'
            'fn doc() -> &\'static str { "rng.next_f32() >= chance" }\n'
            '#[cfg(test)]\n'
            'mod ore_order_tests {\n'
            '    fn probe(rng: &mut Xor, chance: f32) -> bool { rng.next_f32() >= chance }\n'
            '}\n'
            '#[test]\n'
            'fn probe() { assert!(Xor::seed_worldgen(0).next_f32() >= 0.5); }\n')})
        self.assertEqual(findings(self.root, audit.RULE_CHANCE), [])


class SurfaceMatsRule(TempTree):
    """Rule 2: the lazy surface scan built from a section/height bound query."""

    def test_flags_the_wave3_max_extension_top_build(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn max_extension_top(&mut self, cc: &ChunkCols) -> i32 {\n'
            '    cc.surface_mats(self)\n'
            '        .ext_range\n'
            '        .iter()\n'
            '        .map(|&(_, high)| i32::from(high))\n'
            '        .max()\n'
            '        .unwrap_or(i32::MIN)\n'
            '}\n')})
        found = findings(self.root, audit.RULE_SURFACE)
        self.assertEqual(len(found), 1, found)
        self.assertIn('max_extension_top', found[0]['detail'])
        self.assertEqual(found[0]['line'], 2)

    def test_flags_a_section_shaped_query(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn section_above_surface(&mut self, cc: &ChunkCols) -> bool {\n'
            '    cc.surface_mats(self).rd[0] > 0\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_SURFACE)), 1)

    def test_flags_a_height_shaped_query(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn height_bound(&mut self, cc: &ChunkCols) -> i32 {\n'
            '    i32::from(cc.surface_mats(self).ext_range[0].1)\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_SURFACE)), 1)

    def test_flags_the_eager_builder_too(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn section_scan(&mut self) {\n'
            '    let m = self.build_surface_mats(0, 0, &cc);\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_SURFACE)), 1)

    def test_passes_in_a_fill_function(self):
        # Section fill legitimately drives the memo: that is when the scan is meant to run.
        self.tree({'worldgen/src/worldgen.rs': (
            'fn base_section_rows(&mut self, cc: &ChunkCols, sy: i32) -> bool {\n'
            '    let m = cc.surface_mats(self);\n'
            '    m.rd[0] > 0\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_SURFACE), [])

    def test_passes_on_the_memo_definition(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'pub(crate) fn surface_mats(&self, g: &mut Gen) -> &SurfaceMats {\n'
            '    self.mats.get_or_init(|| g.build_surface_mats(self.cx, self.cz, self))\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_SURFACE), [])

    def test_ignores_cfg_test_items(self):
        self.tree({'worldgen/src/worldgen.rs': (
            '#[cfg(test)]\n'
            'mod mats_order_tests {\n'
            '    fn section_probe(&mut self, cc: &ChunkCols) -> i32 {\n'
            '        i32::from(cc.surface_mats(self).ext_range[0].1)\n'
            '    }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_SURFACE), [])


class AxisOrderRule(TempTree):
    """Rule 3: a box walk z-fastest where `betweenClosed` walks x-fastest."""

    def test_flags_a_z_fastest_rng_footprint(self):
        # The BasaltColumnsFeature bug: the candidate footprint advanced z before x.
        self.tree({'worldgen/src/feature.rs': (
            'fn bc_place_column(ctx: &mut FC, rng: &mut Xor, reach: i32) {\n'
            '    for dx in -reach..=reach {\n'
            '        for dz in -reach..=reach {\n'
            '            if rng.next_f32() < 0.5 {\n'
            '                ctx.set(dx, 0, dz, 1);\n'
            '            }\n'
            '        }\n'
            '    }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_AXIS)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], 'bc_place_column')
        self.assertIn('for dz', found[0]['detail'])

    def test_flags_a_contradicted_between_closed_claim(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn footprint(ctx: &mut FC) {\n'
            '    // `BlockPos.betweenClosed` visits x fastest, then y, then z.\n'
            '    for x in 0..2 {\n'
            '        for z in 0..2 {\n'
            '            ctx.set(x, 0, z, 1);\n'
            '        }\n'
            '    }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_AXIS)
        self.assertEqual(len(found), 1, found)
        self.assertIn('claims `betweenClosed`', found[0]['detail'])

    def test_flags_a_claim_made_in_the_function_documentation(self):
        self.tree({'worldgen/src/feature.rs': (
            '/// The 3x3 footprint, walked in `BlockPos.betweenClosed` order.\n'
            'fn footprint(ctx: &mut FC) {\n'
            '    for x in 0..2 {\n'
            '        for z in 0..2 {\n'
            '            ctx.set(x, 0, z, 1);\n'
            '        }\n'
            '    }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_AXIS)
        self.assertEqual(len(found), 1, found)
        self.assertIn('claims `betweenClosed`', found[0]['detail'])

    def test_passes_the_vanilla_order(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn footprint(ctx: &mut FC, rng: &mut Xor, reach: i32) {\n'
            '    for dz in -reach..=reach {\n'
            '        for dx in -reach..=reach {\n'
            '            if rng.next_f32() < 0.5 {\n'
            '                ctx.set(dx, 0, dz, 1);\n'
            '            }\n'
            '        }\n'
            '    }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_AXIS), [])

    def test_passes_an_explicit_y_x_z_triple_nest(self):
        # Vanilla writes this nest literally (the mined-shaft collapse sweep); it is not a
        # `betweenClosed` walk and the y loop is what marks it.
        self.tree({'worldgen/src/mineshaft_piece.rs': (
            'fn random_collapse(&mut self, rng: &mut Xor, b: [i32; 6]) {\n'
            '    for y in b[1]..=b[4] {\n'
            '        for x in b[0]..=b[3] {\n'
            '            for z in b[2]..=b[5] {\n'
            '                if rng.next_f32() > 0.5 {\n'
            '                    continue;\n'
            '                }\n'
            '            }\n'
            '        }\n'
            '    }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_AXIS), [])

    def test_passes_a_walk_that_draws_nothing(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn fill(ctx: &mut FC) {\n'
            '    for x in 0..16 {\n'
            '        for z in 0..16 {\n'
            '            ctx.set(x, 0, z, 1);\n'
            '        }\n'
            '    }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_AXIS), [])

    def test_ignores_a_cfg_test_walk(self):
        self.tree({'worldgen/src/feature.rs': (
            '#[cfg(test)]\n'
            'mod footprint_order_tests {\n'
            '    fn probe(rng: &mut Xor) {\n'
            '        for x in 0..2 {\n'
            '            for z in 0..2 {\n'
            '                let _ = rng.next_f32();\n'
            '            }\n'
            '        }\n'
            '    }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_AXIS), [])


class ZeroFallbackRule(TempTree):
    """Rule 4: a missing vanilla block silently becoming air."""

    def test_flags_unwrap_or_zero_on_a_state_lookup(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn place(reg: &BReg, ctx: &mut FC) {\n'
            '    let stone = reg.state_of("minecraft:stone", None).unwrap_or(0);\n'
            '    ctx.set(0, 0, 0, stone);\n'
            '}\n')})
        found = findings(self.root, audit.RULE_ZERO)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['line'], 2)

    def test_flags_unwrap_or_default_on_a_checked_state(self):
        self.tree({'worldgen/src/template_structures.rs': (
            'fn marker(reg: &BReg, world: &mut W, pos: Pos) {\n'
            '    let chest = reg.checked_state("minecraft:chest", &[]).unwrap_or_default();\n'
            '    world.set(pos.0, pos.1, pos.2, chest);\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_ZERO)), 1)

    def test_passes_a_non_block_lookup(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn pick(mats: &[u32], i: usize) -> u32 {\n'
            '    mats.get(i).copied().unwrap_or(0)\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ZERO), [])

    def test_passes_a_name_lookup(self):
        # A name lookup cannot fall back to air, and `String::default` is not state 0.
        self.tree({'worldgen/src/worldgen.rs': (
            'fn label(reg: &BReg, state: u32) -> String {\n'
            '    reg.name_of(state).unwrap_or_default()\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ZERO), [])

    def test_passes_a_non_air_fallback(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn place(reg: &BReg) -> u32 {\n'
            '    reg.state_of("minecraft:stone", None).unwrap_or(1)\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ZERO), [])

    def test_ignores_a_cfg_test_lookup(self):
        self.tree({'worldgen/src/feature.rs': (
            '#[cfg(test)]\n'
            'mod registry_tests {\n'
            '    fn fallback(reg: &BReg) -> u32 { reg.state_of("minecraft:stone", None).unwrap_or(0) }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ZERO), [])


class NonVanillaTruncRule(TempTree):
    """Rule 5: `as i32` truncating toward zero where `Mth.floor` does not."""

    def test_flags_a_negative_coordinate_cast(self):
        self.tree({'worldgen/src/feature.rs': (
            'fn offset() -> i32 {\n'
            '    let y = (-0.3f64) as i32;\n'
            '    y\n'
            '}\n')})
        found = findings(self.root, audit.RULE_TRUNC)
        self.assertEqual(len(found), 1, found)
        self.assertIn('truncates', found[0]['detail'])

    def test_flags_a_scaled_coordinate(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn scale(x: f64) -> i32 {\n'
            '    (x * 16.0) as i32\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_TRUNC)), 1)

    def test_flags_a_float_constant(self):
        self.tree({'worldgen/src/generation_math.rs': (
            'const SIN_STEPS: f32 = 10430.378;\n'
            'fn index(v: f32) -> i32 {\n'
            '    (v * SIN_STEPS) as i32\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_TRUNC)), 1)

    def test_flags_a_noise_sample(self):
        self.tree({'worldgen/src/generation_providers.rs': (
            'fn cell(noise: &Noise, x: f64) -> i32 {\n'
            '    (noise.sample(x) * 4.0) as i32\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_TRUNC)), 1)

    def test_passes_a_floored_cast(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn scale(x: f64) -> i32 {\n'
            '    (x * 16.0).floor() as i32\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_TRUNC), [])

    def test_passes_a_rounded_cast(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn scale(x: f64) -> i32 {\n'
            '    (x * 16.0).round() as i32\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_TRUNC), [])

    def test_passes_an_integer_cast(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn widen(i: usize, height: i16) -> i32 {\n'
            '    i as i32 + i32::from(height)\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_TRUNC), [])

    def test_passes_a_bare_codec_read(self):
        # Vanilla's `GsonHelper.getAsInt` is `intValue()`, i.e. the same truncation.
        self.tree({'worldgen/src/worldgen.rs': (
            'fn parse(row: &J) -> i32 {\n'
            '    row.get("y").map(J::num).unwrap_or(0.0) as i32\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_TRUNC), [])

    def test_flags_a_codec_read_with_arithmetic(self):
        self.tree({'worldgen/src/worldgen.rs': (
            'fn parse(row: &J) -> i32 {\n'
            '    (row.get("y").map(J::num).unwrap_or(0.0) * 2.0) as i32\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_TRUNC)), 1)

    def test_ignores_a_cfg_test_cast(self):
        self.tree({'worldgen/src/feature.rs': (
            '#[cfg(test)]\n'
            'mod cast_tests {\n'
            '    fn probe(x: f64) -> i32 { (x * 16.0) as i32 }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_TRUNC), [])


class ModuleCoverage(TempTree):
    """A worldgen module must not drop out of the census silently."""

    def test_missing_module_exits_two(self):
        self.tree({'src/anvil_io.rs': 'fn nothing() {}\n',
                   'worldgen/src/feature.rs': 'fn nothing() {}\n'})
        code, _, err = run(self.root, '--write-baseline')
        self.assertEqual(code, 2)
        self.assertIn('missing worldgen module', err)

    def test_every_declared_module_is_scanned(self):
        self.full_tree({})
        report = audit.audit(self.root)
        self.assertEqual(report['files_scanned'], len(audit.WORLDGEN_FILES))
        self.assertEqual(report['missing'], [])


class BaselineRatchet(TempTree):
    """Ceilings, fingerprints, staleness and determinism."""

    def seed(self, extra=False):
        body = ('fn scale(x: f64) -> i32 {\n'
                '    (x * 16.0) as i32\n'
                '}\n')
        if extra:
            body += ('fn scale2(x: f64) -> i32 {\n'
                     '    (x * 32.0) as i32\n'
                     '}\n')
        self.full_tree({'worldgen/src/worldgen.rs': body})

    def test_write_baseline_then_verify_passes(self):
        self.seed()
        code, out, _ = run(self.root, '--write-baseline')
        self.assertEqual(code, 0, out)
        self.assertEqual(run(self.root)[0], 0)

    def test_new_finding_fails_immediately(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.seed(extra=True)
        code, out, _ = run(self.root)
        self.assertEqual(code, 1, out)
        self.assertIn('scale2', out)
        self.assertIn(audit.RULE_TRUNC, out)

    def test_growth_in_one_function_fails(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.full_tree({'worldgen/src/worldgen.rs': (
            'fn scale(x: f64, y: f64) -> i32 {\n'
            '    let a = (x * 16.0) as i32;\n'
            '    let b = (y * 16.0) as i32;\n'
            '    a + b\n'
            '}\n')})
        code, out, _ = run(self.root)
        self.assertEqual(code, 1, out)
        self.assertIn('baseline allows 1', out)

    def test_fail_on_stale_fails_when_debt_is_fixed(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.full_tree({'worldgen/src/worldgen.rs': (
            'fn scale(x: f64) -> i32 {\n'
            '    (x * 16.0).floor() as i32\n'
            '}\n')})
        self.assertEqual(run(self.root)[0], 0)
        code, out, _ = run(self.root, '--fail-on-stale')
        self.assertEqual(code, 1, out)
        self.assertIn('tighten the baseline', out)
        self.assertIn('worldgen/src/worldgen.rs::scale', out)

    def test_write_baseline_never_raises_a_ceiling(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        before = json.loads((self.root / audit.BASELINE).read_text())
        self.seed(extra=True)
        self.assertEqual(run(self.root, '--write-baseline')[0], 1)
        after = json.loads((self.root / audit.BASELINE).read_text())
        self.assertEqual(before, after)

    def test_write_baseline_is_deterministic(self):
        self.seed(extra=True)
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        first = (self.root / audit.BASELINE).read_text()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.assertEqual(first, (self.root / audit.BASELINE).read_text())
        parsed = json.loads(first)
        self.assertEqual(sorted(parsed['ceilings']), sorted(audit.RULES))
        self.assertEqual(sorted(parsed['findings']), sorted(audit.RULES))
        self.assertEqual(first, json.dumps(parsed, indent=2, sort_keys=True) + '\n')

    def test_allow_list_rot_is_reported_as_stale(self):
        # A tree that carries none of the documented shapes cannot exercise the allow-list,
        # so --fail-on-stale must surface the rot instead of failing silently.
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        code, out, _ = run(self.root, '--fail-on-stale')
        self.assertEqual(code, 1, out)
        self.assertIn('allow-list', out)
        self.assertIn('worldgen/src/feature.rs::gen_basalt_pillar', out)

    def test_missing_baseline_without_write_flag_exits_two(self):
        self.seed()
        code, _, err = run(self.root)
        self.assertEqual(code, 2)
        self.assertIn('missing baseline', err)

    def test_malformed_baseline_exits_two(self):
        self.seed()
        (self.root / audit.BASELINE).parent.mkdir(parents=True, exist_ok=True)
        (self.root / audit.BASELINE).write_text('{"ceilings": {"nope": {}}}')
        code, _, err = run(self.root)
        self.assertEqual(code, 2)
        self.assertIn('unknown rule', err)

    def test_json_report_carries_the_census(self):
        self.seed(extra=True)
        code, out, _ = run(self.root, '--write-baseline', '--json')
        self.assertEqual(code, 0, out)
        payload = json.loads(out)
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['rules'][audit.RULE_TRUNC], 2)
        self.assertEqual(payload['files'][audit.RULE_TRUNC], {'worldgen/src/worldgen.rs': 2})
        self.assertEqual(payload['files_scanned'], len(audit.WORLDGEN_FILES))

    def test_report_lists_each_rule_and_the_per_file_split(self):
        self.seed(extra=True)
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        code, out, _ = run(self.root, '--report')
        self.assertEqual(code, 0, out)
        for rule in audit.RULES:
            self.assertIn(rule, out)
        self.assertIn('by file', out)
        self.assertIn('worst offenders', out)


class LiveWorkspace(unittest.TestCase):
    """The real workspace: the gate passes and the baseline is honest."""

    def test_live_tree_passes(self):
        report = audit.audit(ROOT)
        self.assertGreaterEqual(report['files_scanned'], len(audit.WORLDGEN_FILES))
        self.assertEqual(report['missing'], [])
        code, out, err = run(ROOT)
        self.assertEqual(code, 0, out + err)

    def test_live_tree_passes_under_fail_on_stale(self):
        # Proves the pinned census and every allow-list entry still match real code.
        code, out, err = run(ROOT, '--fail-on-stale')
        self.assertEqual(code, 0, out + err)

    def test_live_baseline_pins_every_rule(self):
        baseline = json.loads((ROOT / audit.BASELINE).read_text())
        self.assertEqual(sorted(baseline['ceilings']), sorted(audit.RULES))
        self.assertEqual(sorted(baseline['findings']), sorted(audit.RULES))
        report = audit.audit(ROOT)
        for rule in audit.RULES:
            for file, count in report['files'][rule].items():
                self.assertGreaterEqual(baseline['ceilings'][rule].get(file, 0), count,
                                        f'{rule} {file} is above its ceiling')

    def test_live_allow_list_still_matches(self):
        report = audit.audit(ROOT)
        self.assertGreater(report['allowlisted'], 0)
        hits = {symbol for _, _, symbol in report['allow_hits']}
        for _, _, symbol, _, _ in audit.ALLOW:
            self.assertIn(symbol, hits, f'allow-list entry {symbol} matched nothing')

    def test_live_report_prints_the_census(self):
        code, out, _ = run(ROOT, '--report')
        self.assertEqual(code, 0, out)
        self.assertIn(audit.RULE_SURFACE, out)
        self.assertIn('worldgen modules', out)


if __name__ == '__main__':
    unittest.main(verbosity=2)
