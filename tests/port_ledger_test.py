#!/usr/bin/env python3
"""Planted-fault controls for the vanilla-to-Rust owner ledger.

`tools/port_ledger.py --verify` claims that every registered vanilla
`Class.method` has exactly one Rust owner, that the owner file still exists and
that its symbol is still in it. Each test below breaks one claim in a copy of the
real ledger and requires the audit to fail, so a rule that quietly stopped
working cannot pass as maintenance.

Run: python3 tests/port_ledger_test.py
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "port_ledger.py"
LEDGER = ROOT / "tools" / "port_ledger.json"

# The owners the brief names, used as positive controls: if any of these stops
# resolving, the ledger no longer describes the ports it was seeded with.
BRIEF_OWNERS = {
    "MapItem.update": "src/map_data.rs",
    "HealOrHarmMobEffect.applyInstantenousEffect": "src/effects.rs",
    "FarmBlock.randomTick": "src/world_mechanisms.rs",
    "EntityRenderDispatcher.renderShadow": "client-port/src/entity_aux_visuals.rs",
    "FogRenderer.setupFog": "client-kernel/src/entity_interp.rs",
    "LecternRenderer.render": "client-port/src/ber_instancing.rs",
    "PlayerModel.createMesh": "client-port/src/entity_rig.rs",
    "ScoreboardSaveData.save": "src/anvil_io.rs",
    "BlockLootSubProvider": "src/chest_loot.rs",
    "RecipeManager": "src/play_protocol_part_14.rs",
}


def run(*argv):
    environment = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    result = subprocess.run([sys.executable, str(SCRIPT), *argv], cwd=ROOT,
                            capture_output=True, text=True, timeout=120, env=environment)
    return result.returncode, result.stdout + result.stderr


class PortLedgerTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="spine-ledger-")
        self.addCleanup(self._tmp.cleanup)

    def entries(self):
        return json.loads(LEDGER.read_text())["entries"]

    def entry(self, vanilla):
        return next(entry for entry in self.entries() if entry["vanilla"] == vanilla)

    def mutated(self, mutate):
        """The real ledger with one claim broken, written beside the checkout."""
        data = json.loads(LEDGER.read_text())
        mutate(data["entries"])
        path = Path(self._tmp.name) / "ledger.json"
        path.write_text(json.dumps(data, indent=1) + "\n")
        return path

    def verify(self, ledger):
        return run("--verify", "--root", str(ROOT), "--ledger", str(ledger))

    def test_verify_passes_on_the_real_ledger(self):
        exit_code, output = run("--verify")
        self.assertEqual(exit_code, 0, output)
        self.assertIn("port ledger: PASS", output)
        self.assertRegex(output, r"port ledger: \d+ entries, \d+ owner files")
        self.assertIn("0 duplicate vanilla owner(s)", output)

    def test_brief_owners_all_resolve_to_the_seeded_file(self):
        for vanilla, owner in BRIEF_OWNERS.items():
            with self.subTest(vanilla=vanilla):
                exit_code, output = run("where", vanilla)
                self.assertEqual(exit_code, 0, output)
                self.assertIn(f"{vanilla} -> {owner}:", output)

    def test_where_unknown_member_fails(self):
        exit_code, output = run("where", "EndPortalBlock.onPlace")
        self.assertEqual(exit_code, 1, output)
        self.assertIn("no owner registered", output)

    def test_where_is_exact_not_a_prefix(self):
        # `MapItem` is registered only as `MapItem.update`; a bare class name is
        # a different (unported) claim and must not silently borrow the member.
        exit_code, output = run("where", "MapItem")
        self.assertEqual(exit_code, 1, output)
        self.assertIn("MapItem.update", output)

    def test_duplicate_owner_fails(self):
        def mutate(entries):
            entries.append({"vanilla": "FarmBlock.randomTick", "owner": "src/redstone_host.rs",
                            "symbol": "update_neighbour_for_output_signal"})
        exit_code, output = self.verify(self.mutated(mutate))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("[duplicate-owner] FarmBlock.randomTick", output)
        self.assertIn("src/world_mechanisms.rs::farmland_random_tick", output)

    def test_duplicate_owner_is_seen_through_case_and_underscores(self):
        def mutate(entries):
            entries.append({"vanilla": "farm_block.random_tick", "owner": "src/redstone_host.rs",
                            "symbol": "update_neighbour_for_output_signal"})
        exit_code, output = self.verify(self.mutated(mutate))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("[duplicate-owner]", output)

    def test_missing_symbol_fails(self):
        def mutate(entries):
            self.entry_in(entries, "FarmBlock.randomTick")["symbol"] = "farmland_tick_gone"
        exit_code, output = self.verify(self.mutated(mutate))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("[missing-symbol] FarmBlock.randomTick", output)
        self.assertIn("never mentions 'farmland_tick_gone'", output)

    def test_missing_owner_file_fails(self):
        def mutate(entries):
            self.entry_in(entries, "MapItem.update")["owner"] = "src/map_data_gone.rs"
        exit_code, output = self.verify(self.mutated(mutate))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("[missing-owner-file] MapItem.update", output)

    def test_malformed_vanilla_name_fails(self):
        def mutate(entries):
            entries.append({"vanilla": "farmBlock.randomTick", "owner": "src/map_data.rs",
                            "symbol": "map_tick_map"})
        exit_code, output = self.verify(self.mutated(mutate))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("[malformed-vanilla-name] farmBlock.randomTick", output)

    def test_owner_path_may_not_leave_the_checkout(self):
        def mutate(entries):
            self.entry_in(entries, "MapItem.update")["owner"] = "../outside/map_data.rs"
        exit_code, output = self.verify(self.mutated(mutate))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("[malformed-owner-path] MapItem.update", output)

    def test_where_reports_a_broken_claim_instead_of_a_line(self):
        def mutate(entries):
            self.entry_in(entries, "MapItem.update")["symbol"] = "map_tick_map_gone"
        ledger = self.mutated(mutate)
        exit_code, output = run("where", "MapItem.update", "--root", str(ROOT),
                                "--ledger", str(ledger))
        self.assertEqual(exit_code, 1, output)
        self.assertIn("the claim is broken", output)

    def test_malformed_ledger_fails_closed(self):
        path = Path(self._tmp.name) / "ledger.json"
        path.write_text('{"entries": []}\n')
        exit_code, output = self.verify(path)
        self.assertEqual(exit_code, 2, output)
        self.assertIn("port ledger: FAIL", output)
        self.assertNotIn("port ledger: PASS", output)

    def test_real_ledger_entries_re_resolve_without_the_tool(self):
        # An independent re-read of the checked-in data: a bug in the tool must
        # not be the only thing standing behind a claim the file makes.
        data = json.loads(LEDGER.read_text())
        self.assertGreaterEqual(len(data["entries"]), len(BRIEF_OWNERS))
        seen = {}
        for entry in data["entries"]:
            with self.subTest(vanilla=entry["vanilla"]):
                self.assertRegex(entry["vanilla"], r"^[A-Z][A-Za-z0-9_]*(?:\.[a-z]\w*)?$")
                key = re.sub(r"[\s_]", "", entry["vanilla"].replace("#", ".")).lower()
                self.assertNotIn(key, seen, f"{entry['vanilla']} has a second owner")
                seen[key] = entry["owner"]
                owner = ROOT / entry["owner"]
                self.assertTrue(owner.is_file(), f"{entry['owner']} does not exist")
                self.assertRegex(owner.read_text(errors="replace"),
                                 r"\b(?:fn|const|static|struct|enum|trait|type|mod)\s+"
                                 + re.escape(entry["symbol"]) + r"\b")

    def entry_in(self, entries, vanilla):
        return next(entry for entry in entries if entry["vanilla"] == vanilla)


if __name__ == "__main__":
    unittest.main(verbosity=2)
