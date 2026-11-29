#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pure-Python hermetic regression tests for the hardcode guard."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'tools/hardcode_guard_audit.py'
spec = importlib.util.spec_from_file_location('hardcode_guard', SCRIPT)
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)


class HardcodeGuardTest(unittest.TestCase):
    BLOCKS = ('stone', 'dirt', 'sand', 'gravel', 'clay', 'granite', 'diorite',
              'andesite', 'tuff', 'calcite')
    ITEMS = ('apple', 'bread', 'porkchop', 'beef', 'chicken', 'carrot', 'potato', 'kelp')
    BIOMES = ('plains', 'desert', 'ocean', 'taiga', 'jungle', 'savanna', 'swamp', 'badlands')

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / 'src').mkdir()
        self.baseline({}, {})

    def baseline(self, counts, traps, registry=None):
        file = self.root / 'audit/hardcode_guard_baseline.json'
        file.parent.mkdir(exist_ok=True)
        data = {'counts': counts, 'namespace_traps': traps}
        if registry is not None:
            data['vanilla_registry_tables'] = registry
        file.write_text(json.dumps(data))

    def facts(self, **sections):
        """Merge sections into the synthetic graphics facts artifact."""
        file = self.root / 'assets/vanilla_graphics_facts_1211.json'
        file.parent.mkdir(parents=True, exist_ok=True)
        data = json.loads(file.read_text()) if file.is_file() else {}
        data.update(sections)
        file.write_text(json.dumps(data))

    def graphics_facts(self):
        """The dyes/effects artifact the vanilla_identifier_table rule reads."""
        self.facts(
            mob_effects={'entries': [{'id': effect} for effect in
                                    ('speed', 'slowness', 'haste', 'mining_fatigue')]},
            dyes={'order': ['white', 'orange', 'magenta', 'light_blue']})

    def registry(self, blocks=BLOCKS, items=ITEMS, biomes=BIOMES):
        """Synthetic block/item/biome artifacts, one per vocabulary source."""
        if blocks is not None:
            (self.root / 'assets').mkdir(parents=True, exist_ok=True)
            (self.root / 'assets/blocks_1211.json').write_text(
                json.dumps([{'name': name} for name in blocks]))
        if items is not None:
            self.graphics_facts()
            self.facts(item_use={'entries': [{'id': 'minecraft:' + name}
                                             for name in items]})
        if biomes is not None:
            directory = self.root / 'datapacks/vanilla/data/minecraft/worldgen/biome'
            for biome in biomes:
                path = directory / f'{biome}.json'
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('{}')

    def source(self, path, contents):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(contents)

    def table(self, names, kind='const'):
        """A Rust literal table of registry names: const slice or match arms."""
        if kind == 'match':
            arms = '\n'.join(f'        "{name}" => 1,' for name in names)
            return f'match name {{\n{arms}\n        _ => 0,\n    }}\n'
        values = ', '.join(f'"{name}"' for name in names)
        return f'static VANILLA: [&str; {len(names)}] = [{values}];\n'

    def run_audit(self, *args):
        return subprocess.run([sys.executable, str(SCRIPT), '--root', str(self.root),
                               '--json', *args], capture_output=True, text=True)

    def check(self, code, rule=None):
        result = self.run_audit()
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)
        data = json.loads(result.stdout)
        if rule:
            self.assertIn(rule, [f['rule'] for f in data['findings']])
        return data

    def test_clean_generic_file(self):
        self.source('client-port/src/dynamic_light_resolver.rs', 'let name = "minecraft:stone";')
        self.check(0)

    def test_generic_mod_id_fails(self):
        self.source('mod-offload/src/engine.rs', 'let block = "botania:mana_pool";')
        findings = self.check(1, 'zero_mod_id_in_generic_engine')['findings']
        self.assertEqual(findings[0]['line'], 1)
        self.assertIn('botania:mana_pool', findings[0]['literal'])

    def test_comments_and_cfg_test_ignored(self):
        self.source('mod-offload/src/engine.rs', '''// "botania:mana_pool"
/* nested /* "create:shaft" */ */
#[cfg(test)] mod tests { fn fixture() { let x = "iceandfire:fire_dragon"; } }
let name = "minecraft:stone";
''')
        self.check(0)

    def test_compound_cfg_test_modules_and_production(self):
        path = 'src/blocks.rs'
        self.source(path, '''#[cfg(all(test, feature = "mod-suite"))]
mod t { fn x() { let _ = "create:shaft"; } }
#[cfg(all(feature = "mod-suite", test))]
mod other { fn x() { let _ = "botania:pool"; } }
''')
        self.assertEqual(self.check(0)['counts'], {})
        self.source(path, (self.root / path).read_text() + 'let _ = "create:shaft";\n')
        findings = self.check(1, 'mod_namespace_spread_ratchet')['findings']
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]['line'], 5)

    def test_compound_cfg_without_test_is_production(self):
        self.source('src/blocks.rs', '''#[cfg(all(feature = "mod-suite", feature = "extra"))]
mod production { fn x() { let _ = "create:shaft"; } }
''')
        findings = self.check(1, 'mod_namespace_spread_ratchet')['findings']
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]['line'], 2)

    def test_individual_test_function_ignored(self):
        self.source('src/blocks.rs', '''#[cfg(feature = "mod-suite")]
#[test]
fn test_block() { if true { let _ = "create:shaft"; } }
let _ = "botania:pool";
''')
        findings = self.check(1, 'mod_namespace_spread_ratchet')['findings']
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]['line'], 4)

    def test_raw_strings_and_nested_test_braces(self):
        self.source('client-port/src/builtin_shadow_wgsl.rs', '''#[cfg(test)]
mod tests { fn t() { if true { let v = r#"create:shaft"#; } } }
let value = r#"aether:skyroot"#;
''')
        self.check(1, 'zero_mod_id_in_generic_engine')

    def test_namespace_suffix_trap(self):
        self.source('src/blocks.rs', 'name.starts_with("minecraft:") && name.ends_with("_bed")')
        self.check(1, 'vanilla_only_namespace_suffix_trap')

    def test_format_forced_namespace(self):
        self.source('src/blocks.rs', 'format!("minecraft:{block}") == other')
        self.check(1, 'vanilla_only_namespace_suffix_trap')

    def test_comment_cannot_complete_expression(self):
        self.source('src/blocks.rs', 'name.starts_with("minecraft:") /* && name.ends_with("_bed") */')
        self.check(0)

    def test_spread_ratchet_match_growth_and_drop(self):
        path = 'client-gpu/src/renderer.rs'
        self.baseline({path: 1}, {})
        self.source(path, 'let x = "botania:pool";')
        self.check(0)
        self.source(path, 'let x = "botania:pool";\nlet y = "create:shaft";')
        self.check(1, 'mod_namespace_spread_ratchet')
        self.source(path, 'let x = "minecraft:stone";')
        data = self.check(0)
        self.assertEqual(data['improvements'][0]['current'], 0)

    def test_new_file_spread_fails(self):
        self.source('client-app/src/new.rs', 'let block = "thermal:machine";')
        self.check(1, 'mod_namespace_spread_ratchet')

    def test_trap_ratchet_never_grows(self):
        path = 'src/blocks.rs'
        line = 'name.starts_with("minecraft:") && name.ends_with("_bed")\n'
        self.baseline({}, {path: 1})
        self.source(path, line)
        self.check(0)
        self.source(path, line * 2)
        self.check(1, 'vanilla_only_namespace_suffix_trap')

    def test_block_table_in_production_code_fails(self):
        """A freshly planted block table in production code is a regression."""
        self.registry()
        self.source('src/blocks.rs', self.table(self.BLOCKS[:9]))
        findings = self.check(1, 'vanilla_registry_tables')['findings']
        self.assertEqual(findings[0]['line'], 1)
        self.assertIn('stone', findings[0]['literal'])

    def test_item_table_from_the_graphics_artifact_fails(self):
        self.registry(blocks=None, biomes=None)
        self.source('src/food.rs', self.table(self.ITEMS[:8]))
        data = self.check(1, 'vanilla_registry_tables')
        self.assertEqual(data['vanilla_registry_tables'], {'src/food.rs': 1})

    def test_biome_table_from_the_datapack_fails(self):
        self.registry(blocks=None, items=None)
        self.source('src/worldgen.rs', self.table([f'minecraft:{biome}'
                                                   for biome in self.BIOMES]))
        data = self.check(1, 'vanilla_registry_tables')
        self.assertEqual(data['registry']['families'], {'biomes': 8})

    def test_match_arms_are_a_registry_table(self):
        self.registry()
        self.source('src/blocks.rs', self.table(self.BLOCKS[:8], kind='match'))
        self.check(1, 'vanilla_registry_tables')

    def test_registry_table_inside_cfg_test_is_ignored(self):
        self.registry()
        self.source('src/blocks.rs',
                    '#[cfg(test)]\nmod tests {\n' + self.table(self.BLOCKS[:9]) + '}\n')
        self.assertEqual(self.check(0)['vanilla_registry_tables'], {})

    def test_registry_threshold_is_eight_distinct_names(self):
        self.registry()
        self.source('src/blocks.rs', self.table(self.BLOCKS[:7]))
        self.check(0)
        # Eight literals of seven distinct names are still seven names.
        self.source('src/blocks.rs', self.table(self.BLOCKS[:7] + (self.BLOCKS[0],)))
        self.check(0)
        self.source('src/blocks.rs', self.table(self.BLOCKS[:8]))
        self.check(1, 'vanilla_registry_tables')

    def test_new_client_crate_is_scanned(self):
        """`client-*/src/` is discovered, so a new client crate arrives guarded."""
        self.registry()
        self.source('client-newcrate/src/screen.rs', self.table(self.BLOCKS[:9]))
        self.check(1, 'vanilla_registry_tables')

    def test_registry_table_ratchet_never_grows(self):
        path = 'src/blocks.rs'
        self.registry()
        self.baseline({}, {}, {path: 1})
        self.source(path, self.table(self.BLOCKS[:9]))
        self.check(0)
        self.source(path, self.table(self.BLOCKS[:9]) + self.table(self.BLOCKS[2:]))
        self.check(1, 'vanilla_registry_tables')
        self.source(path, 'static NAMES: [&str; 1] = ["stone"];')
        data = self.check(0)
        self.assertEqual([item for item in data['improvements']
                          if item.get('rule') == 'vanilla_registry_tables'],
                         [{'file': path, 'current': 0, 'baseline': 1,
                           'rule': 'vanilla_registry_tables'}])

    def test_missing_registry_artifacts_disable_the_rule(self):
        """A clean-room checkout keeps the rule off instead of failing it."""
        self.source('src/blocks.rs', self.table(self.BLOCKS[:9]))
        data = self.check(0)
        self.assertEqual(data['registry'], 'absent')
        self.assertEqual(data['vanilla_registry_tables'], {})

    def test_partial_registry_artifacts_still_guard_their_family(self):
        self.registry(blocks=None, items=None)
        self.source('src/worldgen.rs', self.table([f'minecraft:{biome}'
                                                   for biome in self.BIOMES]))
        self.source('src/blocks.rs', self.table(self.BLOCKS[:9]))
        findings = self.check(1, 'vanilla_registry_tables')['findings']
        self.assertEqual([finding['file'] for finding in findings], ['src/worldgen.rs'])

    def test_malformed_registry_artifact_fails_closed(self):
        (self.root / 'assets').mkdir(parents=True, exist_ok=True)
        (self.root / 'assets/blocks_1211.json').write_text('{"blocks": []}')
        self.source('src/blocks.rs', 'let x = 1;')
        result = self.run_audit()
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn('blocks_1211.json', result.stderr)

    def test_generated_file_is_data_not_debt(self):
        self.registry()
        self.source('src/generated_tables.rs',
                    '// @generated by tools/vanilla_data/gen_vanilla_data.sh\n'
                    + self.table(self.BLOCKS[:9]))
        self.check(0)

    def test_vocabulary_counts_are_printed(self):
        self.registry()
        self.source('src/blocks.rs', 'let x = 1;')
        result = subprocess.run([sys.executable, str(SCRIPT), '--root', str(self.root)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('registry: 26 ids (biomes 8, blocks 10, items 8)', result.stdout)

    def test_update_baseline_never_raises(self):
        self.graphics_facts()
        self.source('src/blocks.rs', 'let a = "create:shaft";')
        result = self.run_audit('--update-baseline')
        self.assertEqual(result.returncode, 1)
        self.assertEqual(json.loads((self.root / 'audit/hardcode_guard_baseline.json').read_text())['counts'], {})

    def test_update_baseline_refuses_to_zero_recorded_registry_ceilings(self):
        """Recorded registry debt must not ratchet to 0 because the data is absent."""
        self.graphics_facts()
        self.baseline({}, {}, {'src/blocks.rs': 3})
        self.source('src/blocks.rs', 'let x = 1;')
        result = self.run_audit('--update-baseline')
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn('vanilla_registry_tables', result.stderr)
        self.assertIn('gen_vanilla_data.sh', result.stderr)
        data = json.loads((self.root / 'audit/hardcode_guard_baseline.json').read_text())
        self.assertEqual(data['vanilla_registry_tables'], {'src/blocks.rs': 3})

    def test_update_baseline_refuses_while_the_vocabulary_is_absent(self):
        """A ratchet update would write the disabled state into the baseline."""
        self.source('src/blocks.rs', 'let a = "minecraft:stone";')
        result = self.run_audit('--update-baseline')
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn('vanilla_identifier_table', result.stderr)
        self.assertIn('vanilla_graphics_facts_gate.py', result.stderr)
        data = json.loads((self.root / 'audit/hardcode_guard_baseline.json').read_text())
        self.assertNotIn('vanilla_tables', data)

    def test_live_repository_passes(self):
        result = subprocess.run([sys.executable, str(SCRIPT), '--root', str(ROOT)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_ci_calls_both_gates(self):
        workflow = (ROOT / '.github/workflows/ci.yml').read_text()
        self.assertIn('python3 tools/hardcode_guard_audit.py', workflow)
        self.assertIn('python3 tests/hardcode_guard_test.py', workflow)


if __name__ == '__main__':
    unittest.main()
