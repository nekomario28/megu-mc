#!/usr/bin/env python3
"""Unit tests for tools/server_parity_audit.py (positive + negative gates)."""
from __future__ import annotations

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

TOOLS_DIR = Path(__file__).resolve().parents[1] / "tools"
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import server_parity_audit as audit


def write_tree(root: Path, files: dict[str, str]) -> None:
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")


def clean_fixture_files() -> dict[str, str]:
    """Minimal synthetic server tree passing all 5 invariants with 0 ratchet debt."""
    return {
        "src/main.rs": """
static WORLD_SPAWN: Mutex<(f64, f64, f64, f32)> = Mutex::new((0.5, 16.0, 0.5, 0.0));

fn resolve_safe_world_spawn_pos(dim: DimId, raw: (f64, f64, f64, f32)) -> (f64, f64, f64, f32) {
    let _ = WORLD_SPAWN.lock();
    raw
}

fn break_block(reg: &BReg, dim: DimId, state: u32) {
    if reg.in_tag(state, "minecraft:doors") || reg.name_of(state) == "minecraft:water" {
        let _ = reg.state_id("minecraft:air");
        drop_spawn_in_dim(dim, (0.0, 64.0, 0.0));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tests_are_ignored_by_production_gate() {
        let _ = reg.state_id("water");
        let _ = SystemTime::now();
        let _ = WORLD_SPAWN.lock();
    }
}
""",
    }


class ServerParityAuditTests(unittest.TestCase):
    def _run_on(
        self,
        files: dict[str, str],
        world_spawn_ratchet: int = 0,
        dead_code_ratchet: int = 0,
        system_time_ratchet: int = 0,
        hardcoded_block_list_ratchet: int = 0,
    ) -> dict:
        with tempfile.TemporaryDirectory(prefix="server-parity-audit-") as tmp:
            root = Path(tmp)
            write_tree(root, files)
            return audit.run_audit(
                root,
                world_spawn_ratchet=world_spawn_ratchet,
                dead_code_ratchet=dead_code_ratchet,
                system_time_ratchet=system_time_ratchet,
                hardcoded_block_list_ratchet=hardcoded_block_list_ratchet,
            )

    def test_clean_tree_passes_cli_json_and_ignores_cfg_test(self):
        with tempfile.TemporaryDirectory(prefix="server-parity-cli-") as tmp:
            root = Path(tmp)
            write_tree(root, clean_fixture_files())
            proc = subprocess.run(
                [
                    sys.executable,
                    str(TOOLS_DIR / "server_parity_audit.py"),
                    "--repo",
                    str(root),
                    "--json",
                    "--world-spawn-ratchet",
                    "0",
                    "--dead-code-ratchet",
                    "0",
                    "--system-time-ratchet",
                    "0",
                    "--hardcoded-block-list-ratchet",
                    "0",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            payload = json.loads(proc.stdout)
            self.assertTrue(payload["ok"])
            self.assertEqual(len(payload["checks"]), 5)
            self.assertTrue(all(c["ok"] for c in payload["checks"]))

    def test_catches_unnamespaced_state_id_in_tag_and_block_name(self):
        files = clean_fixture_files()
        files["src/fluid.rs"] = """
fn handle(reg: &BReg, st: u32, block_name: &str) {
    let _ = reg.state_id("water");
    let _ = reg.in_tag(st, "doors");
    if block_name == "kelp" || reg.name_of(st) == "stone" {}
}
"""
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][0]
        self.assertEqual(chk["name"], "unnamespaced_minecraft_ids")
        self.assertFalse(chk["ok"])
        self.assertEqual(chk["count"], 4)
        self.assertTrue(all("src/fluid.rs:" in v["location"] for v in chk["violations"]))

    def test_catches_multidim_drop_spawn_misuse(self):
        files = clean_fixture_files()
        files["src/loot.rs"] = """
fn eject_item(dim: DimId, pos: (f64, f64, f64)) {
    drop_spawn(pos);
}
fn overworld_only_helper(pos: (f64, f64, f64)) {
    drop_spawn(pos);
}
"""
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][1]
        self.assertEqual(chk["name"], "multidim_drop_spawn_misuse")
        self.assertFalse(chk["ok"])
        self.assertEqual(chk["count"], 1)
        self.assertIn("eject_item", chk["violations"][0]["message"])

    def test_catches_raw_world_spawn_hazard_regression(self):
        files = clean_fixture_files()
        files["src/portal.rs"] = """
fn exit_end() -> (f64, f64, f64) {
    let (x, y, z, _) = *WORLD_SPAWN.lock().unwrap();
    (x, y, z)
}
"""
        report = self._run_on(files, world_spawn_ratchet=0)
        self.assertFalse(report["ok"])
        chk = report["checks"][2]
        self.assertEqual(chk["name"], "raw_world_spawn_hazard")
        self.assertFalse(chk["ok"])
        self.assertEqual(chk["count"], 1)
        self.assertIn("src/portal.rs:", chk["violations"][0]["location"])

    def test_catches_dead_code_and_system_time_regressions(self):
        files = clean_fixture_files()
        files["src/hygiene.rs"] = """
#[allow(dead_code)]
fn unused_helper() {}

fn timestamp() {
    let _ = SystemTime::now();
}
"""
        report = self._run_on(files, dead_code_ratchet=0, system_time_ratchet=0)
        self.assertFalse(report["ok"])
        chk = report["checks"][3]
        self.assertEqual(chk["name"], "hygiene_invariants")
        self.assertFalse(chk["ok"])
        self.assertEqual(chk["dead_code_count"], 1)
        self.assertEqual(chk["system_time_count"], 1)
        self.assertEqual(len(chk["violations"]), 2)

    def test_catches_hardcoded_block_list_regression(self):
        files = clean_fixture_files()
        files["redstone/src/engine.rs"] = """
fn is_wooden_door(name: &str) -> bool {
    matches!(
        name,
        "oak_door" | "spruce_door" | "birch_door" | "jungle_door"
    )
}
"""
        report = self._run_on(files, hardcoded_block_list_ratchet=0)
        self.assertFalse(report["ok"])
        chk = report["checks"][4]
        self.assertEqual(chk["name"], "hardcoded_block_list_ratchet")
        self.assertFalse(chk["ok"])
        self.assertEqual(chk["count"], 1)
        self.assertIn("doors", chk["violations"][0]["message"])

        # Same tree passes when ratchet is 1.
        ok_report = self._run_on(files, hardcoded_block_list_ratchet=1)
        self.assertTrue(ok_report["checks"][4]["ok"])


if __name__ == "__main__":
    unittest.main()
