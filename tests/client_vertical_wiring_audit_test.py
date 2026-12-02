#!/usr/bin/env python3
"""Fixture tests for tools/client_vertical_wiring_audit.py.

Drives the real entry point against synthetic Rust trees to prove the gate
actually fails on the defect class it exists for: half-wired vertical slices
(S2C events dropped by `_ => {}`, C2S commands only ever sent from tests,
HUD fields nobody writes, screens nothing can reach).
"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
AUDIT = ROOT / "tools/client_vertical_wiring_audit.py"
WAIVERS = ROOT / "specs/client-vertical-wiring-waivers.json"
sys.path.insert(0, str(ROOT / "tools"))

import client_vertical_wiring_audit as audit  # noqa: E402  (path set above)

# `sys.executable` is `/proc/self/exe`, which reports the launcher rather than the
# interpreter when this file runs under one (an AppImage exporting `APPIMAGE`), so
# fall back to the interpreter name on `PATH` instead of spawning the launcher.
PYTHON = sys.executable if Path(sys.executable).name.lower().startswith("python") else "python3"


def put(root, name, content):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def run(root, *args):
    return subprocess.run(
        [PYTHON, str(AUDIT), "--root", str(root), *args],
        text=True, capture_output=True, check=False, timeout=60,
    )


def waivers_file(root, entries):
    path = root / "waivers.json"
    path.write_text(json.dumps({"version": 1, "waivers": entries}))
    return ["--waivers", str(path)]


def empty_waivers(root):
    return waivers_file(root, [])


PROTOCOL = """\
pub enum PlayEvent {
    Handled { x: i32 },
    Dropped,
}
"""

WORLD = """\
use crate::protocol::PlayEvent;
impl WorldState {
    pub fn apply_play_event(&mut self, event: &PlayEvent) {
        match event {
            PlayEvent::Handled { .. } => {}
            _ => {}
        }
    }
}
"""

LIVE_SESSION = """\
enum WorkerCommand {
    Ping,
    Place,
}
struct LiveSession { outgoing: Sender<WorkerCommand> }
impl LiveSession {
    pub fn send_ping(&mut self) {
        let _ = self.outgoing.try_send(WorkerCommand::Ping);
    }
    pub fn place(&mut self) {
        let _ = self.outgoing.try_send(WorkerCommand::Place { pos: [0; 3] });
    }
    pub fn latest_fps(&self) -> f32 {
        60.0
    }
    pub fn latest_orphan(&self) -> f32 {
        0.0
    }
    fn apply_play(&mut self, event: PlayEvent) {
        match event {
            PlayEvent::Handled { .. } => {}
            _ => {}
        }
    }
    fn worker(&mut self, cmd: WorkerCommand) {
        match cmd {
            WorkerCommand::Ping => {}
            WorkerCommand::Place { .. } => {}
        }
    }
}
#[cfg(test)]
mod tests {
    fn drives_place() {
        session.place();
    }
}
"""

WINDOW = """\
fn drive(live: &mut LiveSession, ui: &mut UiState) {
    live.send_ping();
    let _fps = live.latest_fps();
    crate::vanilla_font::try_load_local_minecraft_fonts(&paths);
    ui.screen = Screen::Title;
    ui.hud.health = 20.0;
    ui.hud.debug_overlay.clone_from(&overlay);
    live.hud.health = 20.0;
}
"""

UI_STATE = """\
pub enum Screen {
    Title,
    Dead,
}
pub struct HudState {
    pub health: f32,
    pub armor: u8,
    pub debug_overlay: F3DebugOverlay,
}
"""

HUD_WIDGETS = """\
pub struct TitleOverlay;
pub struct F3DebugOverlay;
pub struct OrphanOverlay;
"""

UI_LAYOUT = """\
fn layout(hud: &HudState) -> TitleOverlay {
    let _ = hud.debug_overlay;
    TitleOverlay
}
"""

DEATH_SCREEN = "pub struct DeadScreenState;\n"


def make_root(root):
    put(root, "client-app/src/protocol.rs", PROTOCOL)
    put(root, "client-app/src/world.rs", WORLD)
    put(root, "client-gpu/src/live_session.rs", LIVE_SESSION)
    put(root, "client-gpu/src/window.rs", WINDOW)
    put(root, "client-ui/src/state.rs", UI_STATE)
    put(root, "client-ui/src/hud_widgets.rs", HUD_WIDGETS)
    put(root, "client-ui/src/layout.rs", UI_LAYOUT)
    put(root, "client-ui/src/death_screen.rs", DEATH_SCREEN)


def gaps(report):
    out = {}
    for check, entry in report["checks"].items():
        out[check] = {item["id"] for item in entry["unwaived"]}
    return out


def report(root, *extra):
    result = run(root, *extra, "--json")
    assert result.returncode in (0, 1, 2), result.stderr
    return result, json.loads(result.stdout)


class FixtureTests(unittest.TestCase):
    def test_every_half_wired_surface_is_reported(self):
        """The fixture has exactly one gap per check; all four must surface."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            result, data = report(root, *empty_waivers(root), "--report-only")
            found = gaps(data)
            self.assertEqual(found["s2c_play_event_consumption"],
                             {"PlayEvent::Dropped"})
            self.assertEqual(found["worker_command_producers"],
                             {"WorkerCommand::Place"})
            self.assertEqual(found["hud_state_writers"], {"HudState::armor"})
            self.assertEqual(found["screen_state_reachability"],
                             {"Screen::Dead", "DeadScreenState"})
            self.assertEqual(found["hud_widget_overlays_wired"],
                             {"OrphanOverlay"})
            self.assertEqual(found["live_session_latest_getters_consumed"],
                             {"latest_orphan"})
            self.assertEqual(
                found["no_f3_actionbar_hijack_and_font_loader_wired"],
                set())

    def test_unwaived_gaps_fail_by_default(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            result = run(root, *empty_waivers(root))
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("UNWIRED PlayEvent::Dropped", result.stdout)
            self.assertIn("UNWIRED WorkerCommand::Place", result.stdout)
            self.assertIn("UNWIRED HudState::armor", result.stdout)
            self.assertIn("UNWIRED DeadScreenState", result.stdout)

    def test_test_only_producer_call_does_not_count(self):
        """place() is only invoked under #[cfg(test)] — it must still fail."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            result, data = report(root, *empty_waivers(root), "--report-only")
            item = data["checks"]["worker_command_producers"]
            ids = {w["id"] for w in item["unwaived"]}
            self.assertIn("WorkerCommand::Place", ids)
            self.assertNotIn("WorkerCommand::Ping", ids)

    def test_fully_waived_fixture_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            entries = [
                {"check": "s2c_play_event_consumption", "id": "PlayEvent::Dropped",
                 "priority": "P1", "reason": "fixture gap"},
                {"check": "worker_command_producers", "id": "WorkerCommand::Place",
                 "priority": "P0", "reason": "fixture gap"},
                {"check": "hud_state_writers", "id": "HudState::armor",
                 "priority": "P1", "reason": "fixture gap"},
                {"check": "screen_state_reachability", "id": "Screen::Dead",
                 "priority": "P1", "reason": "fixture gap"},
                {"check": "screen_state_reachability", "id": "DeadScreenState",
                 "priority": "P0", "reason": "fixture gap"},
                {"check": "hud_widget_overlays_wired", "id": "OrphanOverlay",
                 "priority": "P2", "reason": "fixture gap"},
                {"check": "live_session_latest_getters_consumed",
                 "id": "latest_orphan", "priority": "P2",
                 "reason": "fixture gap"},
                # The module contracts name real client subsystems; the fixture
                # carries none of them, so every one is a fixture gap. Read the
                # list from the audit so a contract added there cannot leave
                # this fixture half-waived.
                *({"check": audit.CHECK_LIVE_MODULES, "id": name,
                   "priority": "P2", "reason": "the fixture carries no client module"}
                  for name in audit.LIVE_CLIENT_MODULE_CONTRACTS),
            ]
            result = run(root, *waivers_file(root, entries))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_f3_actionbar_hijack_is_caught(self):
        """Writing a "F3 |" string into hud.actionbar must fail check 7."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-gpu/src/window.rs", WINDOW + """\
fn hijack(ui: &mut UiState) {
    ui.hud.actionbar = format!("F3 | stats");
}
""")
            entries = [
                {"check": "s2c_play_event_consumption", "id": "PlayEvent::Dropped",
                 "priority": "P1", "reason": "gap"},
                {"check": "worker_command_producers", "id": "WorkerCommand::Place",
                 "priority": "P0", "reason": "gap"},
                {"check": "hud_state_writers", "id": "HudState::armor",
                 "priority": "P1", "reason": "gap"},
                {"check": "screen_state_reachability", "id": "Screen::Dead",
                 "priority": "P1", "reason": "gap"},
                {"check": "screen_state_reachability", "id": "DeadScreenState",
                 "priority": "P0", "reason": "gap"},
                {"check": "hud_widget_overlays_wired", "id": "OrphanOverlay",
                 "priority": "P2", "reason": "gap"},
                {"check": "live_session_latest_getters_consumed",
                 "id": "latest_orphan", "priority": "P2", "reason": "gap"},
                *({"check": audit.CHECK_LIVE_MODULES, "id": name,
                   "priority": "P2", "reason": "the fixture carries no client module"}
                  for name in audit.LIVE_CLIENT_MODULE_CONTRACTS),
            ]
            result, data = report(
                root, *waivers_file(root, entries), "--report-only")
            self.assertIn(
                "window_actionbar_f3_hijack",
                gaps(data)["no_f3_actionbar_hijack_and_font_loader_wired"])
            self.assertNotIn(
                "vanilla_font_loader_wired",
                gaps(data)["no_f3_actionbar_hijack_and_font_loader_wired"])

    def test_missing_font_loader_call_is_caught(self):
        """Dropping the vanilla-font loader call must fail check 7."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            put(root, "client-gpu/src/window.rs",
                WINDOW.replace(
                    "    crate::vanilla_font"
                    "::try_load_local_minecraft_fonts(&paths);\n", ""))
            result, data = report(
                root, *empty_waivers(root), "--report-only")
            self.assertIn(
                "vanilla_font_loader_wired",
                gaps(data)["no_f3_actionbar_hijack_and_font_loader_wired"])

    def test_fixed_item_reports_stale_waiver(self):
        """Waiving a wired item is stale: reported, fatal only on --fail-on-stale."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            entries = [
                {"check": "s2c_play_event_consumption", "id": "PlayEvent::Handled",
                 "priority": "P1", "reason": "stale: actually wired"},
            ]
            result = run(root, *waivers_file(root, entries))
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("STALE WAIVER", result.stdout)
            # --fail-on-stale also fails (there are other unwaived gaps, so
            # isolate the stale path by waiving everything else too).
            entries += [
                {"check": "s2c_play_event_consumption", "id": "PlayEvent::Dropped",
                 "priority": "P1", "reason": "gap"},
                {"check": "worker_command_producers", "id": "WorkerCommand::Place",
                 "priority": "P0", "reason": "gap"},
                {"check": "hud_state_writers", "id": "HudState::armor",
                 "priority": "P1", "reason": "gap"},
                {"check": "screen_state_reachability", "id": "Screen::Dead",
                 "priority": "P1", "reason": "gap"},
                {"check": "screen_state_reachability", "id": "DeadScreenState",
                 "priority": "P0", "reason": "gap"},
                {"check": "hud_widget_overlays_wired", "id": "OrphanOverlay",
                 "priority": "P2", "reason": "gap"},
                {"check": "live_session_latest_getters_consumed",
                 "id": "latest_orphan", "priority": "P2", "reason": "gap"},
                *({"check": audit.CHECK_LIVE_MODULES, "id": name,
                   "priority": "P2", "reason": "the fixture carries no client module"}
                  for name in audit.LIVE_CLIENT_MODULE_CONTRACTS),
            ]
            result = run(root, *waivers_file(root, entries))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("STALE WAIVER", result.stdout)
            result = run(root, *waivers_file(root, entries), "--fail-on-stale")
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)

    def test_malformed_waiver_entry_rejects(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            make_root(root)
            entries = [{"check": "nope", "id": "x", "priority": "P9"}]
            result = run(root, *waivers_file(root, entries))
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)


class RealRepoTests(unittest.TestCase):
    def test_current_tree_passes_with_committed_waivers(self):
        result = subprocess.run(
            [PYTHON, str(AUDIT)],
            text=True, capture_output=True, check=False, timeout=300, cwd=ROOT)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("0 unwaived", result.stdout)

    def test_json_counts_cover_every_item(self):
        result = subprocess.run(
            [PYTHON, str(AUDIT), "--json"],
            text=True, capture_output=True, check=False, timeout=300, cwd=ROOT)
        self.assertEqual(result.returncode, 0, result.stderr)
        data = json.loads(result.stdout)
        for check, entry in data["checks"].items():
            with self.subTest(check=check):
                counts = entry["counts"]
                self.assertEqual(counts["unwaived"], 0)
                self.assertGreater(counts["wired"], 0)


if __name__ == "__main__":
    unittest.main()
