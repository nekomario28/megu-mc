#!/usr/bin/env python3
"""Fixture tests for tools/play_wire_roundtrip_audit.py.

Drives the real entry point against a synthetic repo tree to prove the ratchet
fails closed on the defect class it exists for: a play packet that gains
production codecs on both wire directions without a round-trip registration,
a registration whose codecs disappeared, and a baseline entry that stopped
being an uncovered codec pair.
"""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
AUDIT = ROOT / "tools/play_wire_roundtrip_audit.py"

TABLE = """\
pub static V767_PACKETS: &[PacketMeta] = &[
    (PacketPhase::Play, PacketDir::Serverbound, "move_player_pos", 0x1a),
    (PacketPhase::Play, PacketDir::Serverbound, "pick_item", 0x37),
    (PacketPhase::Play, PacketDir::Clientbound, "system_chat", 0x62),
    (PacketPhase::Play, PacketDir::Clientbound, "ghost_chat", 0x63),
    (PacketPhase::Play, PacketDir::Clientbound, "bare_packet", 0x64),
];
"""

CLIENT = """\
pub fn encode_move_player_pos(x: f64) -> (&'static str, Vec<u8>) {
    ("move_player_pos", Vec::new())
}
pub fn encode_pick_item() -> (&'static str, Vec<u8>) {
    ("pick_item", Vec::new())
}
pub fn encode_change_difficulty() -> (&'static str, Vec<u8>) {
    ("change_difficulty", Vec::new())
}
fn decode_play_event(&mut self, name: &str) -> Result<PlayEvent, String> {
    match name {
        "system_chat" => Ok(PlayEvent::SystemChat { text: String::new() }),
        _ => Err("unknown".into()),
    }
}
"""

SERVER = """\
fn play_c2s_player_movement() {}
fn decode_pick_item() {}
fn emit_system_chat() {
    send_packet(s, 0x62, Vec::new());
}
"""

TESTS = """\
#[test]
fn movement_roundtrip() {
    let (_name, body) = cwire::encode_move_player_pos(1.0);
    let _ = cwire::encode_pick_item();
    s2c("system_chat", &body);
}
"""


def put(root, name, content):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def fixture(root, *, client=CLIENT, server=SERVER, tests=TESTS):
    put(root, "proto/src/data_v767.rs", TABLE)
    put(root, "client-app/src/protocol.rs", client)
    put(root, "src/play_protocol.rs", server)
    put(root, "src/play_wire_roundtrip_tests.rs", tests)


def run(root):
    return subprocess.run(
        [sys.executable, str(AUDIT), "--root", str(root)],
        text=True, capture_output=True, check=False, timeout=60,
    )


class PlayWireRoundtripAuditTest(unittest.TestCase):
    def test_registered_pairs_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp))
            result = run(Path(tmp))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("PASS", result.stdout)

    def test_unregistered_c2s_pair_fails(self):
        tests = TESTS.replace("cwire::encode_move_player_pos(1.0)", "Vec::new()")
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp), tests=tests)
            result = run(Path(tmp))
            self.assertEqual(result.returncode, 1)
            self.assertIn("serverbound move_player_pos", result.stdout)

    def test_unregistered_s2c_pair_fails(self):
        tests = TESTS.replace('s2c("system_chat", &body);', "")
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp), tests=tests)
            result = run(Path(tmp))
            self.assertEqual(result.returncode, 1)
            self.assertIn("clientbound system_chat", result.stdout)

    def test_stale_s2c_registration_fails(self):
        tests = TESTS + '\n#[test]\nfn ghost() {\n    s2c("ghost_chat", &[]);\n}\n'
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp), tests=tests)
            result = run(Path(tmp))
            self.assertEqual(result.returncode, 1)
            self.assertIn("clientbound ghost_chat: stale", result.stdout)

    def test_covered_baseline_entry_fails(self):
        # change_difficulty sits in C2S_BASELINE; registering coverage for it
        # must force the baseline entry out.
        tests = TESTS + "\n#[test]\nfn diff() {\n    let _ = cwire::encode_change_difficulty();\n}\n"
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp), tests=tests)
            result = run(Path(tmp))
            self.assertEqual(result.returncode, 1)
            self.assertIn("serverbound change_difficulty: covered and baselined",
                          result.stdout)

    def test_missing_tree_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = run(Path(tmp))
            self.assertEqual(result.returncode, 1)
            self.assertIn("missing", result.stdout)


if __name__ == "__main__":
    unittest.main()
