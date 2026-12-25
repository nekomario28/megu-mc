#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fault-injection tests for tools/input_basis_audit.py.

The guard exists because one shipped bug re-derived the movement input's yaw
rotation inside an input consumer: the ridden-mount path rotated the window's
right-positive strafe through vanilla's left-positive `xxa`, so `D` steered to
the camera's left. Each case below plants a shape of that class (the shipped
one verbatim, then its variants) in a private tree and requires the audit to
name it — and requires the owner-routed form to pass, so a rule that reports
everything, or nothing, fails here.

The last two cases copy the real `client-gpu/src/window.rs` and re-inject the
mount rotation that commit 4997e4784 removed: the guard has to catch the
regression in the file shape the tree actually has.

Run: python3 tests/input_basis_audit_test.py
"""

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "input_basis_audit.py"
SPEC = importlib.util.spec_from_file_location("input_basis_audit", TOOL)
audit_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(audit_module)

# The shipped defect, reverted to the code commit 4997e4784 replaced: the
# ridden-mount displacement, hand-rotated with the unflipped strafe.
SHIPPED_MOUNT = '''fn advance_frame_movement(&mut self, dt: f32) {
    let input = self.keys.move_input();
    if let Some(vpos) = live.riding_vehicle_position() {
        let yaw = (self.camera.yaw_deg - 180.0).rem_euclid(360.0);
        let yaw_rad = yaw.to_radians() as f64;
        let speed = 6.0 * f64::from(dt.min(0.1));
        let fwd = f64::from(input.forward) * speed;
        let strafe = f64::from(input.strafe) * speed;
        let vx = vpos[0] - yaw_rad.sin() * fwd + yaw_rad.cos() * strafe;
        let vz = vpos[2] + yaw_rad.cos() * fwd + yaw_rad.sin() * strafe;
        live.send_move_vehicle(vx, vpos[1], vz, yaw, pitch);
    }
}
'''

OWNER_ROUTED = '''fn mount_move_delta(input: MoveInput, yaw_deg: f32, speed: f64) -> [f64; 3] {
    let vector =
        megu_kernel::player_physics::relative_input(-input.strafe, input.forward, 1.0, yaw_deg);
    [vector[0] * speed, 0.0, vector[2] * speed]
}
'''


class InputBasisAudit(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def run_audit(self, *extra):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main(["--root", str(self.root), *extra])
        stdout = out.getvalue()
        report = json.loads(stdout) if stdout.strip().startswith("{") else {}
        return code, report, err.getvalue()

    def rules(self):
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 1, stderr)
        return [finding["rule"] for finding in report["findings"]]

    def test_the_shipped_mount_rotation_fails_the_guard(self):
        self.write("client-gpu/src/window.rs", SHIPPED_MOUNT)
        self.assertEqual(self.rules(), ["input_basis_derivation"])
        code, report, _ = self.run_audit("--json")
        finding = report["findings"][0]
        self.assertEqual(finding["function"], "advance_frame_movement")
        self.assertEqual((finding["file"], finding["line"]),
                         ("client-gpu/src/window.rs", 9))

    def test_the_owner_routed_form_passes(self):
        self.write("client-gpu/src/window.rs", OWNER_ROUTED)
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 0, stderr)
        self.assertEqual(report["findings"], [])

    def test_a_destructured_sin_cos_on_a_yaw_default_fails_the_guard(self):
        # The other half of the class: bind sin/cos once, then compose them
        # with the input. `let (sin, cos) = yaw.sin_cos();`
        self.write("client-gpu/src/window.rs",
                   'fn steer(input: MoveInput, yaw_deg: f32) -> [f64; 3] {\n'
                   '    let (sin, cos) = (yaw_deg as f64).to_radians().sin_cos();\n'
                   '    [f64::from(input.strafe) * cos - f64::from(input.forward) * sin,\n'
                   '     0.0,\n'
                   '     f64::from(input.forward) * cos + f64::from(input.strafe) * sin]\n'
                   '}\n')
        self.assertEqual(self.rules(), ["input_basis_derivation"])

    def test_a_camera_style_field_receiver_fails_the_guard(self):
        self.write("client-gpu/src/window.rs",
                   'fn look(&self, input: MoveInput) -> [f64; 2] {\n'
                   '    let (sin, cos) = self.yaw_deg.to_radians().sin_cos();\n'
                   '    [f64::from(input.forward) * sin, f64::from(input.strafe) * cos]\n'
                   '}\n')
        self.assertEqual(self.rules(), ["input_basis_derivation"])

    def test_a_bob_phase_oscillation_is_not_a_yaw_rotation(self):
        # `step_local_player_physics` shapes the walk bob with sin/cos of a
        # phase counter while holding the movement input: a rule that only
        # looks for "sin and cos next to an input" fails here.
        self.write("client-gpu/src/window.rs",
                   'fn step(forward: f32, strafe: f32, bob_phase: f32) -> f32 {\n'
                   '    let offset = (bob_phase.sin() * 0.035, (bob_phase * 2.0).cos() * 0.025);\n'
                   '    offset.0 * forward + offset.1 * strafe\n'
                   '}\n')
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 0, (stderr, report))

    def test_an_entity_look_basis_without_a_movement_input_passes(self):
        self.write("client-gpu/src/window.rs",
                   'fn head_rotation(yaw: f32, pitch: f32) -> [f32; 3] {\n'
                   '    let (sin, cos) = yaw.to_radians().sin_cos();\n'
                   '    [sin, pitch.cos(), cos]\n'
                   '}\n')
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 0, (stderr, report))

    def test_a_comment_or_string_is_not_a_derivation(self):
        self.write("client-gpu/src/window.rs",
                   '// yaw.sin() with input.forward is exactly what this file must not do\n'
                   'fn note() -> &\'static str { "input.strafe * yaw.cos()" }\n')
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 0, (stderr, report))

    def test_a_declared_exception_is_not_a_finding(self):
        self.write("src/commands_execute.rs",
                   'fn resolve_position(&self, pos: ExecutePosition) -> [f64; 3] {\n'
                   '    let [Local(left), Local(up), Local(forward)] = coords;\n'
                   '    let (sy, cy) = yaw.sin_cos();\n'
                   '    [left * cy - forward * sy, up, forward * cy]\n'
                   '}\n')
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 0, (stderr, report))
        # The same body under a name nobody declared must still fail.
        self.write("src/commands_execute.rs",
                   'fn new_position(&self, pos: ExecutePosition) -> [f64; 3] {\n'
                   '    let [Local(left), Local(up), Local(forward)] = coords;\n'
                   '    let (sy, cy) = yaw.sin_cos();\n'
                   '    [left * cy - forward * sy, up, forward * cy]\n'
                   '}\n')
        self.assertEqual(self.rules(), ["input_basis_derivation"])

    def test_a_tree_without_rust_sources_fails_closed(self):
        empty = self.root / "empty"
        empty.mkdir()
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main(["--root", str(empty)])
        self.assertEqual(code, 2)
        self.assertIn("no Rust sources", err.getvalue())

    def test_the_real_window_file_is_clean_and_the_mount_regression_is_not(self):
        from rust_module_files import read_rust_module_text

        source = read_rust_module_text(ROOT / "client-gpu/src/window.rs", include_tests=False)
        self.write("client-gpu/src/window.rs", source)
        code, report, stderr = self.run_audit("--json")
        self.assertEqual(code, 0, (stderr, report))
        # The seam really is the owner call, in whatever formatting the file
        # currently uses; the regression is then appended beside it.
        self.assertIn("relative_input(-input.strafe, input.forward", source)
        self.write("client-gpu/src/window.rs",
                   source + "\n" + SHIPPED_MOUNT.replace(
                       "advance_frame_movement", "regressed_mount_steering"))
        self.assertEqual(self.rules(), ["input_basis_derivation"])

    def test_live_repository_passes(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit_module.main([])
        self.assertEqual(code, 0, out.getvalue() + err.getvalue())
        self.assertIn("PASS", out.getvalue())


if __name__ == "__main__":
    unittest.main()
