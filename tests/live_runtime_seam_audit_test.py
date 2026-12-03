#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Hermetic tests for tools/live_runtime_seam_audit.py.

Every rule gets a synthetic Rust tree that must fail, the fix that must pass, and
a masking case (``#[cfg(test)]`` item, comment, string) that must never inflate a
count. The ratchet tests prove a new finding fails, a fixed finding is reported
as stale, and an unwired ``GenerationPayload`` variant fails even under
``--write-baseline``.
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

import live_runtime_seam_audit as audit


def build(root, files):
    """Write ``{relative path: text}`` under ``root``."""
    for relative, text in files.items():
        target = Path(root) / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding='utf-8')


def findings(root, rule=None):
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


class OverworldHelperRule(TempTree):
    """Rule 1: an Overworld-only helper called from a dimension-aware function."""

    def test_flags_overworld_helper_in_dim_aware_fn(self):
        self.tree({'src/main.rs': (
            'fn block_at_dim(dim: DimId, x: i32, y: i32, z: i32) -> u32 { dim as u32 }\n'
            'fn blast(dim: DimId, x: i32, y: i32, z: i32) -> u32 {\n'
            '    block_at(x, y, z)\n'
            '}\n')})
        found = findings(self.root, audit.RULE_HELPER)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], 'blast')
        self.assertEqual(found[0]['line'], 3)
        self.assertIn('block_at_dim()', found[0]['detail'])

    def test_flags_when_body_reaches_another_dimension(self):
        self.tree({'src/main.rs': (
            'fn tick(x: i32, y: i32, z: i32) -> u32 {\n'
            '    if x == i32::from(DimId::Nether as u8) { return 0; }\n'
            '    set_block(x, y, z, 1);\n'
            '    0\n'
            '}\n')})
        found = findings(self.root, audit.RULE_HELPER)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], 'tick')

    def test_passes_when_the_dimension_aware_counterpart_is_used(self):
        self.tree({'src/main.rs': (
            'fn block_at_dim(dim: DimId, x: i32, y: i32, z: i32) -> u32 { dim as u32 }\n'
            'fn blast(dim: DimId, x: i32, y: i32, z: i32) -> u32 {\n'
            '    block_at_dim(dim, x, y, z)\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_HELPER), [])

    def test_overworld_forwarder_is_the_seam_not_a_violation(self):
        # The `*_dim` counterpart and the Overworld wrapper that delegates to it
        # are the definition of the seam; neither is reported.
        self.tree({'src/main.rs': (
            'fn height_at_dim(dim: DimId, x: i32, z: i32) -> i32 {\n'
            '    if dim == DimId::Overworld { return height_at(x, z); }\n'
            '    0\n'
            '}\n'
            'fn height_at(x: i32, z: i32) -> i32 { 64 }\n')})
        self.assertEqual(findings(self.root, audit.RULE_HELPER), [])

    def test_ignores_cfg_test_items_comments_and_strings(self):
        self.tree({'src/main.rs': (
            'fn block_at_dim(dim: DimId, x: i32, y: i32, z: i32) -> u32 { dim as u32 }\n'
            '// block_at(x, y, z) inside a comment is not a call site\n'
            'fn doc(dim: DimId) -> &\'static str { "block_at(1, 2, 3)" }\n'
            '#[cfg(test)]\n'
            'mod regression_tests {\n'
            '    fn probe(dim: DimId, x: i32, y: i32, z: i32) -> u32 {\n'
            '        block_at(x, y, z)\n'
            '    }\n'
            '}\n'
            '#[test]\n'
            'fn probe() { block_at(0, 0, 0); block_at_dim(DimId::Overworld, 0, 0, 0); }\n')})
        self.assertEqual(findings(self.root, audit.RULE_HELPER), [])


class OverworldHardcodeRule(TempTree):
    """Rule 2: ``DimId::Overworld`` inside a live runtime tick/action function."""

    def test_flags_overworld_guard_in_spawner_tick(self):
        self.tree({'src/main.rs': (
            'fn spawner_tick() {\n'
            '    let spawner_dim = dim_of();\n'
            '    if *spawner_dim != DimId::Overworld { return; }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_TICK)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], 'spawner_tick')
        self.assertEqual(found[0]['line'], 3)

    def test_flags_overworld_argument_in_projectile_tick(self):
        self.tree({'src/main.rs': (
            'fn projectile_tick() {\n'
            '    set_block_dim(DimId::Overworld, 4, 5, 6, 0);\n'
            '}\n')})
        found = findings(self.root, audit.RULE_TICK)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], 'projectile_tick')

    def test_flags_every_live_function_family(self):
        families = ('mob_cell_tick', 'hopper_suck', 'tether_move', 'cart_update',
                    'redstone_step', 'fluid_tick')
        body = ''.join(f'fn {name}() {{ let _ = DimId::Overworld; }}\n'
                       for name in families)
        self.tree({'src/main.rs': body})
        symbols = sorted(item['symbol'] for item in findings(self.root,
                                                             audit.RULE_TICK))
        self.assertEqual(symbols, sorted(families))

    def test_passes_when_the_dimension_is_carried_through(self):
        self.tree({'src/main.rs': (
            'fn spawner_tick(dim: DimId) {\n'
            '    let _ = block_at_dim(dim, 0, 0, 0);\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_TICK), [])

    def test_canonical_overworld_forwarder_is_exempt(self):
        self.tree({'src/main.rs': (
            'fn redstone_update_dim(dim: DimId, x: i32) { let _ = (dim, x); }\n'
            'fn redstone_update(x: i32) { redstone_update_dim(DimId::Overworld, x); }\n')})
        self.assertEqual(findings(self.root, audit.RULE_TICK), [])

    def test_ignores_cfg_test_items_comments_and_strings(self):
        self.tree({'src/main.rs': (
            '// fn spawner_tick() { if *d != DimId::Overworld { return; } }\n'
            'const NOTE: &str = "fn spawner_tick() { DimId::Overworld }";\n'
            '#[cfg(test)]\n'
            'fn spawner_tick() { if *dim != DimId::Overworld { return; } }\n'
            '#[cfg(all(test, megu_vanilla_data))]\n'
            'mod vanilla_tests { fn mob_tick() { let _ = DimId::Overworld; } }\n'
            '#[test]\n'
            'fn hopper_tick() { let _ = DimId::Overworld; }\n')})
        self.assertEqual(findings(self.root, audit.RULE_TICK), [])

    def test_negative_cfg_keeps_production_visible(self):
        # `#[cfg(not(test))]` compiles in production, so it is not masked.
        self.tree({'src/main.rs': (
            '#[cfg(not(test))]\n'
            'fn spawner_tick() { if *d != DimId::Overworld { return; } }\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_TICK)), 1)

    def test_allow_list_is_line_matched_and_reported_when_stale(self):
        self.tree({'src/main.rs': (
            'fn snow_accumulate_tick() {\n'
            '    if RAINING == 0 || dim != DimId::Overworld { return; }\n'
            '}\n'
            'fn fire_random_tick() {\n'
            '    let _ = (DimId::Overworld, RAINING);\n'
            '}\n')})
        report = audit.audit(self.root)
        allowed = [item for item in report['findings'] if item['allowed']]
        # snow_accumulate_tick is allow-listed on its precipitation line …
        self.assertEqual([item['file'] for item in allowed], ['src/main.rs'])
        self.assertIn('precipitation', allowed[0]['detail'])
        # … while a second Overworld literal in the same family is still reported.
        self.assertEqual(len(findings(self.root, audit.RULE_TICK)), 1)


class NamedEntityRule(TempTree):
    """Rule 3: a named entity literal inside a generic dispatcher."""

    def test_flags_named_entity_in_spawner_dispatcher(self):
        self.tree({'src/main.rs': (
            "impl crate::spawner::World for SpawnerRuntimeWorld<'_> {\n"
            '    fn nearby(&mut self, origin: (i32, i32, i32), range: i32) -> usize {\n'
            '        let cave_spider = name_to_etype("cave_spider").unwrap();\n'
            '        0\n'
            '    }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_ENTITY)
        self.assertEqual(len(found), 1, found)
        self.assertEqual(found[0]['symbol'], "SpawnerRuntimeWorld<'_>::nearby")
        self.assertIn('cave_spider', found[0]['detail'])

    def test_flags_named_entity_in_generation_payload_handler(self):
        self.tree({'src/main.rs': (
            'fn materialize_generation_payloads_for_dim(dim: DimId, staged: Vec<u8>) {\n'
            '    let etype = name_to_etype("blaze").unwrap();\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_ENTITY)), 1)

    def test_passes_when_the_configured_entity_is_read(self):
        self.tree({'src/main.rs': (
            "impl crate::spawner::World for SpawnerRuntimeWorld<'_> {\n"
            '    fn nearby(&mut self) -> usize {\n'
            '        let wanted = self.entity_id;\n'
            '        0\n'
            '    }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ENTITY), [])

    def test_ignores_named_entities_outside_a_generic_dispatcher(self):
        self.tree({'src/main.rs': (
            'fn summon_cave_spider() -> i64 {\n'
            '    name_to_etype("cave_spider").unwrap()\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ENTITY), [])

    def test_ignores_cfg_test_and_comment_occurrences(self):
        self.tree({'src/main.rs': (
            '// name_to_etype("cave_spider") inside a comment\n'
            '#[cfg(test)]\n'
            "impl crate::spawner::World for SpawnerRuntimeWorld<'_> {\n"
            '    fn nearby(&mut self) -> usize { name_to_etype("cave_spider").unwrap() }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ENTITY), [])


class MagicEtypeRule(TempTree):
    """Rule 4: bare numeric entity ids in production mob logic."""

    def test_flags_numeric_equality_and_multi_literal_match(self):
        self.tree({'src/main.rs': (
            'fn live_tick(m: &Mob) {\n'
            '    if m.etype == 91 { return; }\n'
            '    if matches!(m.etype, 124 | 91) { return; }\n'
            '}\n')})
        found = findings(self.root, audit.RULE_ETYPE)
        self.assertEqual(len(found), 2, found)
        self.assertEqual(sorted(item['line'] for item in found), [2, 3])
        self.assertEqual({item['symbol'] for item in found}, {'live_tick'})

    def test_flags_multiline_matches_macro(self):
        self.tree({'src/main.rs': (
            'fn tick(m: &Mob) {\n'
            '    if matches!(\n'
            '        m.etype,\n'
            '        15 | 122\n'
            '    ) { return; }\n'
            '}\n')})
        self.assertEqual(len(findings(self.root, audit.RULE_ETYPE)), 1)

    def test_passes_for_named_predicates(self):
        self.tree({'src/main.rs': (
            'fn tick(m: &Mob) {\n'
            '    if m.etype == ETYPE_CREEPER { return; }\n'
            '    if is_sheep(m.etype) { return; }\n'
            '}\n')})
        self.assertEqual(findings(self.root, audit.RULE_ETYPE), [])

    def test_ignores_cfg_test_comment_and_string(self):
        self.tree({'src/main.rs': (
            '// if m.etype == 91 {}\n'
            'const DOC: &str = "m.etype == 91";\n'
            '#[cfg(test)]\n'
            'fn tick(m: &Mob) { if m.etype == 91 { return; } }\n')})
        self.assertEqual(findings(self.root, audit.RULE_ETYPE), [])


PAYLOAD_ENUM = (
    'pub(crate) enum GenerationPayload {\n'
    '    /// A container.\n'
    '    Container { slots: u8 },\n'
    '    /// A sign.\n'
    '    Sign([String; 4]),\n'
    '{extra}'
    '}\n')


class PayloadSeamRule(TempTree):
    """Rule 5: every payload variant must reach both consumers."""

    def payload_tree(self, extra, live_body, anvil_body):
        return self.tree({
            'src/generation_payload.rs': PAYLOAD_ENUM.replace('{extra}', extra),
            'src/main.rs': (
                'fn materialize_generation_payloads_for_dim(dim: DimId, staged: Vec<u8>) {\n'
                '    match payload {\n' + live_body +
                '        _ => {}\n'
                '    }\n'
                '}\n'),
            'src/anvil_io.rs': (
                'fn anvil_authored_block_entity(payload: &GenerationPayload) {\n'
                '    match payload {\n' + anvil_body +
                '        _ => None,\n'
                '    };\n'
                '}\n'),
        })

    def test_passes_when_both_consumers_name_every_variant(self):
        self.payload_tree(
            extra='    FooBar(u8),\n',
            live_body=('        GenerationPayload::Container { .. } => {}\n'
                       '        GenerationPayload::Sign(_) => {}\n'
                       '        GenerationPayload::FooBar(_) => {}\n'),
            anvil_body=('        GenerationPayload::Container { .. } => None,\n'
                        '        GenerationPayload::Sign(_) => None,\n'
                        '        GenerationPayload::FooBar(_) => None,\n'))
        self.assertEqual(findings(self.root, audit.RULE_PAYLOAD), [])
        self.assertEqual(sorted(audit.audit(self.root)['payload_variants']),
                         ['Container', 'FooBar', 'Sign'])

    def test_flags_a_variant_missing_from_the_live_materializer(self):
        self.payload_tree(
            extra='    FooBar(u8),\n',
            live_body=('        GenerationPayload::Container { .. } => {}\n'
                       '        GenerationPayload::Sign(_) => {}\n'),
            anvil_body=('        GenerationPayload::Container { .. } => None,\n'
                        '        GenerationPayload::Sign(_) => None,\n'
                        '        GenerationPayload::FooBar(_) => None,\n'))
        found = findings(self.root, audit.RULE_PAYLOAD)
        self.assertEqual([(item['file'], item['symbol']) for item in found],
                         [('src/main.rs', 'FooBar')])

    def test_flags_a_variant_missing_from_the_anvil_serializer(self):
        self.payload_tree(
            extra='    FooBar(u8),\n',
            live_body=('        GenerationPayload::Container { .. } => {}\n'
                       '        GenerationPayload::Sign(_) => {}\n'
                       '        GenerationPayload::FooBar(_) => {}\n'),
            anvil_body=('        GenerationPayload::Container { .. } => None,\n'
                        '        GenerationPayload::Sign(_) => None,\n'))
        found = findings(self.root, audit.RULE_PAYLOAD)
        self.assertEqual([(item['file'], item['symbol']) for item in found],
                         [('src/anvil_io.rs', 'FooBar')])

    def test_gap_fails_even_under_write_baseline(self):
        self.payload_tree(
            extra='    FooBar(u8),\n',
            live_body='        GenerationPayload::Container { .. } => {}\n',
            anvil_body='        GenerationPayload::Container { .. } => None,\n')
        code, out, _ = run(self.root, '--write-baseline')
        self.assertEqual(code, 1, out)
        self.assertIn('FooBar', out)
        baseline = json.loads((self.root / audit.BASELINE).read_text())
        self.assertNotIn(audit.RULE_PAYLOAD, baseline['findings'])
        self.assertNotIn(audit.RULE_PAYLOAD, baseline['ceilings'])

    def test_reports_a_missing_enum(self):
        self.tree({'src/generation_payload.rs': 'pub(crate) struct Payload;\n',
                   'src/main.rs': 'fn materialize_generation_payloads_for_dim() {}\n',
                   'src/anvil_io.rs': 'fn anvil_authored_block_entity() {}\n'})
        found = findings(self.root, audit.RULE_PAYLOAD)
        self.assertEqual(len(found), 1, found)
        self.assertIn('not found', found[0]['detail'])


class BaselineRatchet(TempTree):
    """Baseline ceilings, fingerprints, staleness and determinism."""

    def seed(self, tick=False):
        body = ('fn spawner_tick() {\n'
                '    if *d != DimId::Overworld { return; }\n'
                '}\n')
        if tick:
            body += 'fn mob_cell_tick() { let _ = DimId::Overworld; }\n'
        self.tree({'src/main.rs': body})

    def test_write_baseline_then_verify_passes(self):
        self.seed()
        code, out, _ = run(self.root, '--write-baseline')
        self.assertEqual(code, 0, out)
        code, out, _ = run(self.root)
        self.assertEqual(code, 0, out)

    def test_new_finding_fails_immediately(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.seed(tick=True)
        code, out, _ = run(self.root)
        self.assertEqual(code, 1, out)
        self.assertIn('mob_cell_tick', out)

    def test_growth_in_one_function_fails(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.tree({'src/main.rs': (
            'fn spawner_tick() {\n'
            '    if *d != DimId::Overworld { return; }\n'
            '    let _ = DimId::Overworld;\n'
            '}\n')})
        code, out, _ = run(self.root)
        self.assertEqual(code, 1, out)
        self.assertIn('baseline allows 1', out)

    def test_fail_on_stale_fails_when_debt_is_fixed(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.tree({'src/main.rs': (
            'fn spawner_tick(dim: DimId) {\n'
            '    let _ = dim;\n'
            '}\n')})
        self.assertEqual(run(self.root)[0], 0)
        code, out, _ = run(self.root, '--fail-on-stale')
        self.assertEqual(code, 1, out)
        self.assertIn('tighten the baseline', out)

    def test_write_baseline_never_raises_a_ceiling(self):
        self.seed()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        before = json.loads((self.root / audit.BASELINE).read_text())
        self.seed(tick=True)
        self.assertEqual(run(self.root, '--write-baseline')[0], 1)
        after = json.loads((self.root / audit.BASELINE).read_text())
        self.assertEqual(before, after)

    def test_write_baseline_is_deterministic(self):
        self.seed(tick=True)
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        first = (self.root / audit.BASELINE).read_text()
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        self.assertEqual(first, (self.root / audit.BASELINE).read_text())
        parsed = json.loads(first)
        self.assertEqual(sorted(parsed['ceilings']), sorted(parsed['findings']))
        self.assertEqual(first, json.dumps(parsed, indent=2, sort_keys=True) + '\n')

    def test_allow_list_rot_is_reported_as_stale(self):
        # A tree with no Overworld-only weather code leaves every allow-list
        # entry unmatched, which --fail-on-stale must surface.
        self.tree({'src/main.rs': 'fn tick(dim: DimId) { let _ = dim; }\n'})
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        code, out, _ = run(self.root, '--fail-on-stale')
        self.assertEqual(code, 1, out)
        self.assertIn('allow-list', out)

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
        self.seed(tick=True)
        code, out, _ = run(self.root, '--write-baseline', '--json')
        self.assertEqual(code, 0, out)
        payload = json.loads(out)
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['rules'][audit.RULE_TICK], 2)
        self.assertEqual(payload['files'][audit.RULE_TICK], {'src/main.rs': 2})

    def test_report_lists_each_rule(self):
        self.seed(tick=True)
        self.assertEqual(run(self.root, '--write-baseline')[0], 0)
        code, out, _ = run(self.root, '--report')
        self.assertEqual(code, 0, out)
        for rule in audit.RULES:
            self.assertIn(rule, out)
        self.assertIn('worst offenders', out)


class FileClassification(TempTree):
    """Test-only files are dropped by declaration evidence, not by filename."""

    def test_cfg_test_module_file_is_not_scanned(self):
        self.tree({'src/main.rs': (
            '#[cfg(test)]\n'
            'mod regression_tests;\n'
            'fn spawner_tick() { let _ = DimId::Overworld; }\n'),
            'src/regression_tests.rs': (
                'fn mob_tick() { let _ = DimId::Overworld; }\n')})
        report = audit.audit(self.root)
        self.assertEqual(report['files_scanned'], 1)
        self.assertEqual(sorted(report['files'][audit.RULE_TICK]),
                         ['src/main.rs'])

    def test_production_module_file_is_scanned(self):
        self.tree({'src/main.rs': 'mod spawner;\n',
                   'src/spawner.rs': 'fn spawner_tick() { let _ = DimId::Overworld; }\n'})
        report = audit.audit(self.root)
        self.assertEqual(report['files_scanned'], 2)
        self.assertIn('src/spawner.rs', report['files'][audit.RULE_TICK])

    def test_path_attributed_test_module_is_not_scanned(self):
        self.tree({'src/main.rs': (
            '#[cfg(test)]\n'
            '#[path = "pinned_tests.rs"]\n'
            'mod pinned;\n'),
            'src/pinned_tests.rs': 'fn mob_tick() { let _ = DimId::Overworld; }\n'})
        self.assertEqual(audit.audit(self.root)['files_scanned'], 1)

    def test_undeclared_file_is_treated_as_production(self):
        self.tree({'src/standalone.rs': 'fn mob_tick() { let _ = DimId::Overworld; }\n'})
        self.assertEqual(len(findings(self.root, audit.RULE_TICK)), 1)


class LiveWorkspace(unittest.TestCase):
    """The real workspace: the gate passes and the payload seam is complete."""

    def test_live_tree_passes(self):
        report = audit.audit(ROOT)
        self.assertGreater(report['files_scanned'], 50)
        self.assertEqual(findings(ROOT, audit.RULE_PAYLOAD), [])
        self.assertIn('Spawner', report['payload_variants'])
        code, out, err = run(ROOT)
        self.assertEqual(code, 0, out + err)

    def test_live_tree_reports_a_census(self):
        code, out, _ = run(ROOT, '--report')
        self.assertEqual(code, 0, out)
        self.assertIn('overworld_hardcode_in_live_tick', out)


if __name__ == '__main__':
    unittest.main(verbosity=2)
