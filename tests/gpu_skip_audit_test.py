#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fault-injection tests for tools/gpu_skip_audit.py.

The guard exists because a GPU-dependent test that prints SKIP and returns
reports `ok` while rendering nothing. Each case below plants that shape (or a
silent equivalent) in a private tree and requires the audit to name it, then
re-runs the same shape routed through the owner and requires a pass, so a rule
that cannot tell the two apart fails here.

Ownership is per function, so the shapes that matter most are the ones a
file-level check waves through: a second test in the same file that returns
silently, a `#[cfg(test)]` module inside `client-gpu/src/`, and a raw
`Instance`/`request_adapter` acquisition that never mentions the seam.

The last cases run against the real tree: a regression injected into a real
test file has to be caught in the shape the tree actually has, not only in a
synthetic fixture.

Run: python3 tests/gpu_skip_audit_test.py
"""

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "gpu_skip_audit.py"
SPEC = importlib.util.spec_from_file_location("gpu_skip_audit", TOOL)
audit_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(audit_module)

OWNER = '''/// The one owner of "this GPU-dependent test cannot run here".
pub fn skip_without_gpu(detail: impl std::fmt::Display) {
    if gpu_required() {
        panic!("MEGU_REQUIRE_GPU=1: this test did not run ({detail})");
    }
    eprintln!("SKIP {detail}");
}
'''

# One file, two device gates: the first routes through the owner, the second
# returns silently. A file-level rule sees the owner call and passes both.
MASKED_FILE = '''#[test]
fn loud_test() {
    let Ok(ctx) = request_gpu_device(pref, None, None) else {
        skip_without_gpu("no adapter");
        return;
    };
    render(&ctx);
}

#[test]
fn silent_test() {
    let Ok(ctx) = request_gpu_device(pref, None, None) else {
        return;
    };
    render(&ctx);
}
'''


class GpuSkipAudit(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "client-gpu/tests").mkdir(parents=True)
        (self.root / "client-gpu/src").mkdir(parents=True)
        (self.root / "client-gpu/src/renderer.rs").write_text(OWNER)

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def run_audit(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main(["--root", str(self.root), "--json"])
        stdout = out.getvalue()
        report = json.loads(stdout) if stdout.strip() else {}
        return code, report, err.getvalue()

    def test_raw_skip_message_fails_the_guard(self):
        self.write("client-gpu/tests/panorama.rs",
                   'fn t() {\n'
                   '    let Ok(ctx) = request_gpu_device(pref, None, None) else {\n'
                   '        eprintln!("SKIP panorama smoke: no wgpu adapter");\n'
                   '        return;\n'
                   '    };\n'
                   '}\n')
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 1, stderr)
        rules = [finding["rule"] for finding in report["findings"]]
        self.assertIn("gpu_skip_message_owner", rules)
        message = next(finding for finding in report["findings"]
                       if finding["rule"] == "gpu_skip_message_owner")
        self.assertEqual(message["line"], 3)

    def test_owner_routed_skip_passes(self):
        self.write("client-gpu/tests/panorama.rs",
                   'fn t() {\n'
                   '    let Ok(ctx) = request_gpu_device(pref, None, None) else {\n'
                   '        skip_without_gpu("panorama smoke: no wgpu adapter");\n'
                   '        return;\n'
                   '    };\n'
                   '}\n')
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, stderr)
        self.assertEqual(report["findings"], [])

    def test_a_silent_device_gate_fails_the_guard(self):
        self.write("client-gpu/tests/atlas.rs",
                   'fn t() {\n'
                   '    if probe_adapters(RenderBackendPreference::Auto).is_empty() {\n'
                   '        return;\n'
                   '    }\n'
                   '    render();\n'
                   '}\n')
        code, report, _ = self.run_audit()
        self.assertEqual(code, 1)
        self.assertEqual([finding["rule"] for finding in report["findings"]],
                         ["gpu_availability_owner"])

    def test_a_sibling_test_cannot_mask_a_silent_device_gate(self):
        # One owner call in the file used to license every other test in it.
        self.write("client-gpu/tests/mixed.rs", MASKED_FILE)
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 1, stderr)
        findings = report["findings"]
        self.assertEqual([finding["rule"] for finding in findings],
                         ["gpu_availability_owner"])
        self.assertIn("fn silent_test()", findings[0]["literal"])
        self.assertEqual(findings[0]["line"], 12)

    def test_a_cfg_test_module_in_src_is_scanned(self):
        self.write("client-gpu/src/atlas.rs",
                   'pub fn upload() {}\n'
                   '\n'
                   '#[cfg(test)]\n'
                   'mod tests {\n'
                   '    use super::*;\n'
                   '\n'
                   '    #[test]\n'
                   '    fn silent_gate() {\n'
                   '        if probe_adapters(RenderBackendPreference::Auto).is_empty() {\n'
                   '            return;\n'
                   '        }\n'
                   '        upload();\n'
                   '    }\n'
                   '}\n')
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 1, stderr)
        findings = report["findings"]
        self.assertEqual([finding["rule"] for finding in findings],
                         ["gpu_availability_owner"])
        self.assertIn("fn silent_gate()", findings[0]["literal"])
        self.assertEqual(findings[0]["file"], "client-gpu/src/atlas.rs")

    def test_a_cfg_test_module_routed_through_the_seam_passes(self):
        self.write("client-gpu/src/atlas.rs",
                   'pub fn upload() {}\n'
                   '\n'
                   '#[cfg(test)]\n'
                   'mod tests {\n'
                   '    use super::*;\n'
                   '\n'
                   '    #[test]\n'
                   '    fn loud_gate() {\n'
                   '        let Some(ctx) = gpu_device_for_test(pref) else {\n'
                   '            return;\n'
                   '        };\n'
                   '        upload(&ctx);\n'
                   '    }\n'
                   '}\n')
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, (stderr, report))

    def test_a_raw_skip_in_a_src_cfg_test_module_fails(self):
        self.write("client-gpu/src/live.rs",
                   '#[cfg(test)]\n'
                   'mod tests {\n'
                   '    #[test]\n'
                   '    fn raw_skip() {\n'
                   '        if probe_adapters(pref).is_empty() {\n'
                   '            eprintln!("SKIP live render: no adapter");\n'
                   '            return;\n'
                   '        }\n'
                   '        crate::renderer::skip_without_gpu("live render");\n'
                   '    }\n'
                   '}\n')
        code, report, _ = self.run_audit()
        self.assertEqual(code, 1)
        rules = sorted(finding["rule"] for finding in report["findings"])
        self.assertEqual(rules, ["gpu_skip_message_owner"])

    def test_a_direct_adapter_request_in_a_test_fails(self):
        self.write("client-gpu/tests/direct.rs",
                   'fn probe() -> Option<wgpu::Adapter> {\n'
                   '    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::default());\n'
                   '    pollster::block_on(instance.request_adapter(&Default::default())).ok()\n'
                   '}\n')
        code, report, _ = self.run_audit()
        self.assertEqual(code, 1)
        findings = report["findings"]
        self.assertEqual(len(findings), 1, findings)
        self.assertEqual(findings[0]["rule"], "gpu_availability_owner")
        self.assertIn("fn probe()", findings[0]["literal"])

    def test_a_helper_that_reaches_the_seam_is_clean(self):
        self.write("client-gpu/tests/helper.rs",
                   'fn device() -> Option<GpuDevice> {\n'
                   '    gpu_device_for_test(RenderBackendPreference::Auto)\n'
                   '}\n'
                   '\n'
                   '#[test]\n'
                   'fn renders() {\n'
                   '    let Some(ctx) = device() else {\n'
                   '        return;\n'
                   '    };\n'
                   '    render(&ctx);\n'
                   '}\n')
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, (stderr, report))

    def test_production_device_probe_is_not_a_test_skip(self):
        # `--headless-probe` reports "no GPU" and exits; production code must
        # not call the test-only owner.
        self.write("client-gpu/src/main.rs",
                   'fn main() {\n'
                   '    for report in probe_adapters(pref) {\n'
                   '        println!("{report}");\n'
                   '    }\n'
                   '}\n')
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, stderr)
        self.assertEqual(report["findings"], [])

    def test_a_comment_is_not_a_skip_site(self):
        self.write("client-gpu/tests/notes.rs",
                   '// SKIP: this comment describes the old behaviour\n'
                   '/* SKIP negation is the point */\n'
                   'fn t() {}\n')
        code, report, _ = self.run_audit()
        self.assertEqual(code, 0, report)

    def test_the_owner_may_print_its_own_message(self):
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, stderr)
        self.assertEqual(report["findings"], [])

    def test_a_tree_without_the_scanned_directories_fails_closed(self):
        empty = self.root / "empty"
        empty.mkdir()
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main(["--root", str(empty)])
        self.assertEqual(code, 2)
        self.assertIn("no client-gpu/src or client-gpu/tests", err.getvalue())

    def test_the_real_panorama_file_is_clean_and_a_regression_in_it_is_not(self):
        source = ROOT / "client-gpu/tests/panorama_pass_tests.rs"
        (self.root / "client-gpu/tests/panorama_pass_tests.rs").write_text(
            source.read_text())
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, (stderr, report))
        regressed = source.read_text().replace(
            'skip_without_gpu("',
            'eprintln!("SKIP ');
        self.assertNotEqual(regressed, source.read_text(),
                            "the real file has no owner call to regress")
        (self.root / "client-gpu/tests/panorama_pass_tests.rs").write_text(regressed)
        code, report, _ = self.run_audit()
        self.assertEqual(code, 1)
        self.assertIn("gpu_skip_message_owner",
                      [finding["rule"] for finding in report["findings"]])

    def test_the_real_gallery_file_catches_a_masked_sibling_test(self):
        # The gallery is the file this rule was written for: it already calls
        # the owner once, so a file-level check would pass a second test that
        # returned silently on the same absent adapter.
        source = ROOT / "client-gpu/tests/visual_parity_gallery_tests.rs"
        text = source.read_text()
        sibling = ('\n#[test]\n'
                   'fn injected_silent_gallery() {\n'
                   '    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None)\n'
                   '    else {\n'
                   '        return;\n'
                   '    };\n'
                   '    let _ = ctx;\n'
                   '}\n')
        path = self.root / "client-gpu/tests/visual_parity_gallery_tests.rs"
        path.write_text(text)
        code, report, stderr = self.run_audit()
        self.assertEqual(code, 0, (stderr, report))
        path.write_text(text + sibling)
        code, report, _ = self.run_audit()
        self.assertEqual(code, 1)
        findings = report["findings"]
        self.assertEqual([finding["rule"] for finding in findings],
                         ["gpu_availability_owner"])
        self.assertIn("fn injected_silent_gallery()", findings[0]["literal"])

    def test_live_repository_passes(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main([])
        self.assertEqual(code, 0, out.getvalue() + err.getvalue())
        self.assertIn("PASS", out.getvalue())


if __name__ == "__main__":
    unittest.main()
