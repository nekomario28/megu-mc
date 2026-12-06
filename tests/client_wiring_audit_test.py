#!/usr/bin/env python3
"""Unit tests for tools/client_wiring_audit.py (positive + negative gates)."""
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

import client_wiring_audit as audit


def write_tree(root: Path, files: dict[str, str]) -> None:
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")


def clean_fixture_files() -> dict[str, str]:
    """Minimal synthetic client tree satisfying all three wiring invariants."""
    return {
        "client-ui/src/state.rs": """
pub struct VisualStyleSettings {
    pub preset: u8,
    pub external_shader_pack_name: Option<String>,
    pub blocks_and_skins_3d: bool,
}

pub struct QolSettings {
    pub smooth_zoom: bool,
    pub show_subtitles: bool,
    pub blocked_chat_senders: Vec<String>,
}

pub struct UiSettings {
    pub fullscreen: bool,
    pub fov_deg: u16,
    pub visual: VisualStyleSettings,
    pub qol: QolSettings,
    pub vanilla: VanillaOptions,
}
""",
        "client-ui/src/vanilla_options.rs": """
pub struct VanillaOptions {
    pub main_hand_right: bool,
    pub view_bobbing: bool,
    pub raw_mouse_input: bool,
}
""",
        "client-ui/src/layout.rs": """
fn render_options(v: &VanillaOptions) {
    let _ = (v.main_hand_right, v.view_bobbing, v.raw_mouse_input);
}
""",
        "client-ui/src/container_screen.rs": """
pub fn inventory_paper_doll_rect() -> (i32, i32, i32, i32) { (0, 0, 50, 70) }
fn draw(kind: MenuScreenKind) {
    if kind == MenuScreenKind::Inventory {
        let _ = inventory_paper_doll_rect();
    }
}
""",
        "client-app/src/settings.rs": """
pub struct ClientQolSettings {
    pub smooth_zoom: bool,
    pub show_subtitles: bool,
}

pub struct ClientSettings {
    pub fullscreen: bool,
    pub fov: u8,
    pub preset: u8,
    pub blocks_and_skins_3d: bool,
    pub qol: ClientQolSettings,
}
""",
        "client-gpu/src/viewmodel_pass.rs": """
impl ViewmodelPass {
    pub fn set_arm_model(&mut self, _arm_model: ArmModel) {}
}
""",
        "client-gpu/src/live_session.rs": """
impl LiveSession {
    fn sync_local_player_render(&mut self) {
        let _ = TrackedEntity {
            last_animation: self.local_swing_animation(),
        };
    }
}
""",
        "client-gpu/src/window.rs": """
fn boot(text: &str) {
    let mut persisted_settings = ClientSettings::default();
    persisted_settings.apply_vanilla_options_txt(text);
    viewmodel.set_arm_model(arm);
    let _ = (opts.main_hand_right, opts.view_bobbing);
}

fn apply_client_settings_to_ui(src: &ClientSettings, ui: &mut UiSettings) {
    ui.fullscreen = src.fullscreen;
    ui.fov_deg = src.fov as u16;
    ui.visual.preset = src.preset;
    ui.visual.blocks_and_skins_3d = src.blocks_and_skins_3d;
    ui.qol.smooth_zoom = src.qol.smooth_zoom;
    ui.qol.show_subtitles = src.qol.show_subtitles;
}

fn ui_to_client_settings(ui: &UiSettings, base: &ClientSettings) -> ClientSettings {
    let mut out = base.clone();
    out.fullscreen = ui.fullscreen;
    out.fov = ui.fov_deg as u8;
    out.preset = ui.visual.preset;
    out.blocks_and_skins_3d = ui.visual.blocks_and_skins_3d;
    out.qol.smooth_zoom = ui.qol.smooth_zoom;
    out.qol.show_subtitles = ui.qol.show_subtitles;
    out
}

fn entity_rig_pose(live: &LiveSession, eid: i32, tracked: Option<&TrackedEntity>) -> EntityRigPose {
    let mut pose = EntityRigPose::default();
    pose.base.slim_arms = tracked.is_some_and(|e| {
        live.player_skins.get(&e.uuid).map(|s| s.slim).unwrap_or_else(|| default_skin_for_uuid(e.uuid).1)
    });
    pose
}
""",
    }


class ClientWiringAuditTests(unittest.TestCase):
    def _run_on(self, files: dict[str, str], ratchet: int = 1) -> dict:
        with tempfile.TemporaryDirectory(prefix="wiring-audit-test-") as tmp:
            root = Path(tmp)
            write_tree(root, files)
            return audit.run_audit(root, ratchet=ratchet)

    def test_clean_tree_passes_all_invariants_and_cli_json(self):
        with tempfile.TemporaryDirectory(prefix="wiring-audit-cli-") as tmp:
            root = Path(tmp)
            write_tree(root, clean_fixture_files())
            proc = subprocess.run(
                [
                    sys.executable,
                    str(TOOLS_DIR / "client_wiring_audit.py"),
                    "--root",
                    str(root),
                    "--json",
                    "--vanilla-unwired-ratchet",
                    "1",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            payload = json.loads(proc.stdout)
            self.assertTrue(payload["ok"])
            self.assertEqual(len(payload["checks"]), 3)
            self.assertTrue(all(c["ok"] for c in payload["checks"]))

    def test_catches_unpersisted_ui_setting(self):
        files = clean_fixture_files()
        files["client-ui/src/state.rs"] = files["client-ui/src/state.rs"].replace(
            "pub show_subtitles: bool,",
            "pub show_subtitles: bool,\n    pub shiny_new_toggle: bool,",
        )
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][0]
        self.assertEqual(chk["name"], "settings_persistence_symmetry")
        self.assertFalse(chk["ok"])
        self.assertTrue(any("shiny_new_toggle" in v["message"] for v in chk["violations"]))
        self.assertTrue(any("client-ui/src/state.rs:" in v["location"] for v in chk["violations"]))

    def test_catches_vanilla_options_overwrite_regression(self):
        files = clean_fixture_files()
        files["client-gpu/src/window.rs"] = files["client-gpu/src/window.rs"].replace(
            "persisted_settings.apply_vanilla_options_txt(text);",
            "persisted_settings = ClientSettings::import_vanilla_options_txt(text);",
        )
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][0]
        self.assertFalse(chk["ok"])
        self.assertTrue(
            any("import_vanilla_options_txt" in v["message"] for v in chk["violations"])
        )

    def test_catches_vanilla_options_unwired_ratchet_regression(self):
        files = clean_fixture_files()
        # With 1 unwired option (`raw_mouse_input`), ratchet=0 must fail.
        report = self._run_on(files, ratchet=0)
        self.assertFalse(report["ok"])
        chk = report["checks"][1]
        self.assertEqual(chk["name"], "vanilla_options_live_wiring_ratchet")
        self.assertFalse(chk["ok"])
        self.assertEqual(chk["unwired_fields"], ["raw_mouse_input"])

    def test_catches_uncalled_set_arm_model(self):
        files = clean_fixture_files()
        files["client-gpu/src/window.rs"] = files["client-gpu/src/window.rs"].replace(
            "viewmodel.set_arm_model(arm);",
            "// omitted",
        )
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][2]
        self.assertFalse(chk["ok"])
        self.assertTrue(any("set_arm_model" in v["message"] for v in chk["violations"]))

    def test_catches_slim_arms_ignoring_player_skins(self):
        files = clean_fixture_files()
        files["client-gpu/src/window.rs"] = files["client-gpu/src/window.rs"].replace(
            "live.player_skins.get(&e.uuid).map(|s| s.slim).unwrap_or_else(|| default_skin_for_uuid(e.uuid).1)",
            "default_skin_for_uuid(e.uuid).1",
        )
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][2]
        self.assertFalse(chk["ok"])
        self.assertTrue(any("player_skins" in v["message"] for v in chk["violations"]))

    def test_catches_hardcoded_last_animation_none(self):
        files = clean_fixture_files()
        files["client-gpu/src/live_session.rs"] = files["client-gpu/src/live_session.rs"].replace(
            "last_animation: self.local_swing_animation(),",
            "last_animation: None,",
        )
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][2]
        self.assertFalse(chk["ok"])
        self.assertTrue(any("last_animation: None" in v["message"] for v in chk["violations"]))

    def test_catches_missing_inventory_paper_doll(self):
        files = clean_fixture_files()
        files["client-ui/src/container_screen.rs"] = """
fn draw(kind: MenuScreenKind) {
    if kind == MenuScreenKind::Inventory {
        let _ = 1;
    }
}
"""
        report = self._run_on(files)
        self.assertFalse(report["ok"])
        chk = report["checks"][2]
        self.assertFalse(chk["ok"])
        self.assertTrue(any("inventory_paper_doll_rect" in v["message"] for v in chk["violations"]))


if __name__ == "__main__":
    unittest.main()
