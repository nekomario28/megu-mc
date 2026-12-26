#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fault-injection tests for tools/layer_merge_audit.py.

The guard exists because one shipped merge admitted blockstates
last-write-wins on a highest-priority-first walk, so the *lowest* layer won and
a resource pack's `blockstates/` override was silently ignored. Each case below
plants one shape of that class in a private tree and requires the audit to name
it, and requires the correct counterpart of the same shape to pass.

Run: python3 tests/layer_merge_audit_test.py
"""

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "layer_merge_audit.py"
SPEC = importlib.util.spec_from_file_location("layer_merge_audit", TOOL)
audit_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(audit_module)

# The merged admission as it shipped: highest-priority-first walk with
# last-write-wins, i.e. the lowest layer's blockstate wins.
SHIPPED = '''fn new(layers: Vec<Vec<(String, String)>>) -> Self {
    let mut catalog = Self::default();
    for (layer_index, layer) in layers.iter().enumerate().rev() {
        for (entry, text) in layer {
            if let Some((kind, id)) = asset_entry_id(entry) {
                match kind {
                    AssetKind::Blockstate => {
                        catalog.blockstates.insert(id, definition);
                    }
                    _ => {}
                }
            }
        }
    }
    catalog
}
'''

FIXED = SHIPPED.replace(
    "catalog.blockstates.insert(id, definition);",
    "catalog.blockstates.entry(id).or_insert(definition);")

# The other correct shape: a low-to-high walk that lets the last write win.
LOW_TO_HIGH = '''fn build(layers: &[ResourcePackLayer]) -> Self {
    let mut blockstates: BTreeMap<String, BlockStateDef> = BTreeMap::new();
    for layer in layers {
        for (id, text) in &layer.blockstates {
            blockstates.insert(normalize_asset_id(id), def);
        }
    }
    Self { blockstates }
}
'''

# The prefilter idiom the texture stack uses: a highest-first walk where the
# select closure refuses ids a higher layer already claimed.
PREFILTER = '''fn textures_from_stack(packs: &[AssetInput<'_>]) -> BTreeMap<String, Decoded> {
    let mut sprites = BTreeMap::new();
    for input in packs.iter().rev() {
        let Ok(layer) = input.open(true, |name| !sprites.contains_key(name)) else {
            continue;
        };
        for name in layer.names() {
            sprites.insert(name, decoded);
        }
    }
    sprites
}
'''


class LayerMergeAudit(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.saved_sites = dict(audit_module.SITES)
        self.saved_defects = dict(audit_module.KNOWN_LOWEST_WINS)

    def tearDown(self):
        audit_module.KNOWN_LOWEST_WINS.clear()
        audit_module.KNOWN_LOWEST_WINS.update(self.saved_defects)
        audit_module.SITES.clear()
        audit_module.SITES.update(self.saved_sites)

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def run_audit(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main(["--root", str(self.root), "--json"])
        stdout = out.getvalue()
        report = json.loads(stdout) if stdout.strip().startswith("{") else {}
        return code, report, err.getvalue()

    def rules(self):
        _code, report, stderr = self.run_audit()
        return [finding["rule"] for finding in report["findings"]], stderr

    def test_the_shipped_last_write_wins_admission_fails_as_drift(self):
        self.write("client-port/src/vanilla_block_models.rs", SHIPPED)
        rules, _ = self.rules()
        self.assertIn("layer_merge_shape_drift", rules)
        _code, report, _ = self.run_audit()
        drift = next(finding for finding in report["findings"]
                     if finding["rule"] == "layer_merge_shape_drift")
        self.assertEqual(drift["declared"], "high-to-low/first-wins")
        self.assertEqual(drift["observed"], "high-to-low/last-wins")

    def test_the_fixed_first_write_wins_admission_passes(self):
        self.write("client-port/src/vanilla_block_models.rs", FIXED)
        rules, stderr = self.rules()
        self.assertNotIn("layer_merge_shape_drift", rules, stderr)
        self.assertNotIn("layer_merge_lowest_wins", rules, stderr)

    def test_a_new_merge_site_must_be_declared(self):
        self.write("client-port/src/fresh.rs", LOW_TO_HIGH.replace("fn build", "fn merge_new"))
        rules, _ = self.rules()
        self.assertIn("layer_merge_undeclared", rules)
        _code, report, _ = self.run_audit()
        undeclared = next(finding for finding in report["findings"]
                          if finding["rule"] == "layer_merge_undeclared")
        self.assertEqual(undeclared["function"], "merge_new")

    def test_a_low_to_high_last_write_merge_passes(self):
        self.write("client-port/src/asset_pipeline.rs", LOW_TO_HIGH)
        rules, stderr = self.rules()
        self.assertNotIn("layer_merge_undeclared", rules, stderr)
        self.assertNotIn("layer_merge_shape_drift", rules, stderr)

    def test_a_contains_key_prefilter_is_first_wins(self):
        self.write("client-gpu/src/vanilla_jar.rs", PREFILTER)
        rules, stderr = self.rules()
        self.assertNotIn("layer_merge_undeclared", rules, stderr)
        self.assertNotIn("layer_merge_shape_drift", rules, stderr)
        self.assertNotIn("layer_merge_lowest_wins", rules, stderr)

    def test_a_declared_pair_that_resolves_to_the_lowest_layer_fails(self):
        # low-to-high + first-write-wins keeps the lowest layer.
        self.write("client-port/src/fresh.rs", LOW_TO_HIGH.replace(
            "blockstates.insert(normalize_asset_id(id), def);",
            "blockstates.entry(normalize_asset_id(id)).or_insert(def);"))
        audit_module.SITES[("client-port/src/fresh.rs", "build")] = (
            "low-to-high", "first-wins", "high", "planted lowest-wins merge")
        rules, _ = self.rules()
        self.assertIn("layer_merge_lowest_wins", rules)

    def test_a_declared_known_defect_is_a_warning_not_a_finding(self):
        # The live tree has no declared defect left, so this test plants its own:
        # a lowest-wins site plus the `KNOWN_LOWEST_WINS` entry that documents it.
        self.write("worldgen/src/block_registry.rs", LOW_TO_HIGH.replace(
            "fn build", "fn dp_tag_files").replace(
            "blockstates.insert(normalize_asset_id(id), def);",
            "blockstates.entry(normalize_asset_id(id)).or_insert(def);"))
        audit_module.SITES[("worldgen/src/block_registry.rs", "dp_tag_files")] = (
            "low-to-high", "first-wins", "high", "planted known defect")
        audit_module.KNOWN_LOWEST_WINS[("worldgen/src/block_registry.rs", "dp_tag_files")] = (
            "planted known defect; the fixture is the fix this entry waits for")
        rules, _ = self.rules()
        self.assertNotIn("layer_merge_lowest_wins", rules)
        _code, report, _ = self.run_audit()
        self.assertTrue(report["warnings"])

    def test_a_renamed_declared_site_fails_as_missing(self):
        self.write("client-port/src/vanilla_block_models.rs",
                   SHIPPED.replace("fn new(", "fn renamed("))
        rules, _ = self.rules()
        self.assertIn("layer_merge_missing", rules)

    def test_a_comment_or_string_is_not_a_merge_site(self):
        self.write("client-port/src/notes.rs",
                   '// for layer in layers { blockstates.insert(id, def); }\n'
                   'fn note() -> &\'static str { "for layer in layers { insert }" }\n')
        rules, stderr = self.rules()
        self.assertNotIn("layer_merge_undeclared", rules, stderr)

    def test_a_tree_without_rust_sources_fails_closed(self):
        empty = self.root / "empty"
        empty.mkdir()
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main(["--root", str(empty)])
        self.assertEqual(code, 2)
        self.assertIn("no Rust sources", err.getvalue())

    def test_live_repository_passes_without_findings_or_warnings(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main([])
        self.assertEqual(code, 0, out.getvalue() + err.getvalue())
        self.assertIn("PASS", out.getvalue())
        self.assertNotIn("WARNING", out.getvalue())


if __name__ == "__main__":
    unittest.main()
