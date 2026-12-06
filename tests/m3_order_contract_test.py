#!/usr/bin/env python3
"""Contracts for tools/m3_order_contract.py — the order-tolerant M3 parity gate.

Vanilla worldgen is nondeterministic run-to-run (MC-239247): two frozen-clock
runs of the same (seed, dimension, window) differ at contested feature writes.
These tests pin the contract that replaces impossible bit-equality:

* a port inside the vanilla non-air self-envelope passes; outside fails;
* order-free invariants (structure starts, biome quarts) must match exactly —
  they cannot be moved by feature ordering, so a mismatch is a real defect;
* the free-running cell distance must not exceed the vanilla-vs-vanilla floor
  when no canonical replay pins the order;
* a canonical-order replay must reproduce its vanilla run cell-for-cell;
* `verify-receipt` re-derives every verdict from recorded metrics and fails
  closed on a forged or incomplete receipt;
* the M3 verifier's `--order-contract` path excuses `non_air_blocks` only for
  contract-covered dimensions whose port count lies inside the envelope.

Fixtures are real Anvil region files built with `make_chunk_nbt` + the region
writer from `m2_worldgen_parity_test`, read back through `chunk_triage` — the
same path the contract uses on live captures.

Run: /usr/bin/python3 tests/m3_order_contract_test.py
"""
from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tests"))
from chunk_triage_test import make_chunk_nbt  # noqa: E402
from m2_worldgen_parity_test import LongArray, nbt_encode, write_region  # noqa: E402

_spec = importlib.util.spec_from_file_location(
    "m3_order_contract", ROOT / "tools" / "m3_order_contract.py")
moc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(moc)

_spec3 = importlib.util.spec_from_file_location(
    "m3_worldgen_perf_proof", ROOT / "tools" / "m3_worldgen_perf_proof.py")
m3 = importlib.util.module_from_spec(_spec3)
_spec3.loader.exec_module(m3)

GIT_SHA = "a" * 40
MEGU_SHA = "b" * 64
MIN_Y, HEIGHT = -64, 32
WINDOW = {"origin": [0, 0], "n": 1}
Y_WINDOW = {"min_y": MIN_Y, "height": HEIGHT}


def _nbt(cx, cz, *, blocks=None, biome="minecraft:plains", starts=None):
    nbt = make_chunk_nbt(cx, cz, min_y=MIN_Y, height=HEIGHT,
                         blocks=blocks or {}, biome=biome, starts=starts or {})
    for section in nbt["sections"]:
        data = section["block_states"].get("data")
        if data is not None:
            section["block_states"]["data"] = LongArray(data)
        for key in list((section.get("Heightmaps") or {})):
            section["Heightmaps"][key] = LongArray(section["Heightmaps"][key])
    return nbt


def _write_world(root, chunks):
    """Write `{(cx,cz): nbt}` as Anvil regions; return the dimension world dir."""
    world = Path(root) / "world"
    payloads = {(cx, cz): zlib.compress(nbt_encode(nbt))
                for (cx, cz), nbt in chunks.items()}
    write_region(world, payloads)
    return world


def _stone_field(cx, cz, *, y=-60, count=64):
    """A deterministic `count`-cell stone floor inside the fixture window."""
    blocks = {}
    idx = 0
    for lz in range(16):
        for lx in range(16):
            if idx >= count:
                return blocks
            blocks[(cx * 16 + lx, y, cz * 16 + lz)] = ("minecraft:stone", {})
            idx += 1
    return blocks


def _leaves(cx, cz, positions, *, y=-40, name="minecraft:oak_leaves"):
    return {(cx * 16 + lx, y + dy, cz * 16 + lz): (name, {})
            for (lx, lz, dy) in positions}


def _merge(*dicts):
    out = {}
    for d in dicts:
        out.update(d)
    return out


class OrderContractFixture(unittest.TestCase):
    """Shared builders for the contract scenarios."""

    def setUp(self):
        tmp_dir = "/data/tmp" if Path("/data/tmp").is_dir() else None
        self.tmp = tempfile.TemporaryDirectory(dir=tmp_dir)
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def _order_file(self, name, text="0,0\n"):
        path = self.root / name
        path.write_text(text)
        return path

    def _manifest(self, units, *, seeds=(0,)):
        return {
            "schema": moc.MANIFEST_SCHEMA,
            "git_sha": GIT_SHA,
            "jar": {"path": "server.jar", "sha1": "c" * 40},
            "megu": {"sha256": MEGU_SHA},
            "config": {
                "seeds": list(seeds),
                "chunk_window": dict(WINDOW),
                "y_window": dict(Y_WINDOW),
                "min_vanilla_runs": 2,
                "dimensions": {"minecraft:overworld": {"preset": "overworld"}},
            },
            "units": units,
        }

    def _collect(self, manifest):
        mpath = self.root / "manifest.json"
        mpath.write_text(json.dumps(manifest))
        out = self.root / "contract.json"
        receipt = moc.collect(str(mpath), str(out))
        return receipt, out

    def _base_chunks(self, *, leaf_positions, extra=None, biome="minecraft:plains",
                     starts=None):
        blocks = _merge(_stone_field(0, 0), _leaves(0, 0, leaf_positions),
                        extra or {})
        return {(0, 0): _nbt(0, 0, blocks=blocks, biome=biome, starts=starts)}

    def _scenario_worlds(self):
        """vanilla-A, vanilla-B (ordering noise), port==A, replay==A.

        Per chunk: 64 stone + leaves. A/port carry 4 leaves (non-air 68); B
        resolved the contested writes differently and kept only 2 (non-air 66),
        so the vanilla self-envelope is [66, 68] and the A-B cell floor is the
        6 leaf cells that moved.
        """
        va = _write_world(self.root / "va", self._base_chunks(
            leaf_positions=[(1, 1, 0), (2, 1, 0), (3, 1, 0), (4, 1, 0)]))
        vb = _write_world(self.root / "vb", self._base_chunks(
            leaf_positions=[(5, 1, 0), (6, 1, 0)]))
        port = _write_world(self.root / "port", self._base_chunks(
            leaf_positions=[(1, 1, 0), (2, 1, 0), (3, 1, 0), (4, 1, 0)]))
        replay = _write_world(self.root / "replay", self._base_chunks(
            leaf_positions=[(1, 1, 0), (2, 1, 0), (3, 1, 0), (4, 1, 0)]))
        return va, vb, port, replay

    def _unit(self, va, vb, port, *, replay=None, order_a=None, order_b=None,
              extra_runs=None):
        runs = [
            {"label": "a", "world": str(va),
             **({"order_tsv": str(order_a)} if order_a else {})},
            {"label": "b", "world": str(vb),
             **({"order_tsv": str(order_b)} if order_b else {})},
        ]
        runs.extend(extra_runs or [])
        unit = {
            "dimension": "minecraft:overworld",
            "seed": 0,
            "port": {"world": str(port), "order_binding": "default"},
            "vanilla_runs": runs,
        }
        if replay is not None:
            unit["canonical_replays"] = [replay]
        return unit


class CollectVerdict(OrderContractFixture):
    def test_pass_when_port_is_a_vanilla_order_member(self):
        va, vb, port, replay = self._scenario_worlds()
        order_a = self._order_file("order-a.tsv", "0,0\n1,0\n")
        order_b = self._order_file("order-b.tsv", "1,0\n0,0\n")
        unit = self._unit(va, vb, port, order_a=order_a, order_b=order_b,
                          replay={"vanilla_run": "a", "world": str(replay),
                                  "order_tsv": str(order_a)})
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "PASS", receipt["findings"])
        unit_rec = receipt["units"]["minecraft:overworld/0"]
        self.assertEqual(unit_rec["verdict"], "PASS")
        self.assertEqual(unit_rec["canonical_replays"][0]["diffs"], 0)
        # The vanilla pair really did differ — the fixture exercises the envelope.
        self.assertGreater(
            unit_rec["cell_metrics"]["vanilla_pairs"][0]["diffs"], 0)

    def test_fails_when_port_non_air_outside_envelope(self):
        va, vb, _port, _replay = self._scenario_worlds()
        # A port that added 30 solid cells is outside any vanilla sample.
        bad_blocks = _merge(_stone_field(0, 0),
                            _leaves(0, 0, [(1, 1, 0), (2, 1, 0), (3, 1, 0),
                                           (4, 1, 0)]),
                            _stone_field(0, 0, y=-50, count=30))
        bad_port = _write_world(self.root / "badport",
                                {(0, 0): _nbt(0, 0, blocks=bad_blocks)})
        unit = self._unit(va, vb, bad_port)
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertTrue(any("outside the vanilla self-envelope" in f
                            for f in receipt["findings"]))

    def test_fails_on_biome_mismatch(self):
        va, _vb, port, _replay = self._scenario_worlds()
        desert = _write_world(self.root / "desert", self._base_chunks(
            leaf_positions=[(5, 1, 0), (6, 1, 0), (7, 1, 0), (8, 1, 0)],
            biome="minecraft:desert"))
        unit = self._unit(va, desert, port)
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertTrue(any("biome quart" in f for f in receipt["findings"]))

    def test_fails_on_structure_start_mismatch(self):
        va, _vb, port, _replay = self._scenario_worlds()
        with_struct = _write_world(self.root / "struct", self._base_chunks(
            leaf_positions=[(5, 1, 0), (6, 1, 0), (7, 1, 0), (8, 1, 0)],
            starts={"minecraft:village_plains": {"id": "x"}}))
        unit = self._unit(va, with_struct, port)
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertTrue(any("structure-start" in f for f in receipt["findings"]))

    def test_fails_when_fewer_than_min_vanilla_runs(self):
        va, _vb, port, _replay = self._scenario_worlds()
        unit = self._unit(va, va, port)
        unit["vanilla_runs"] = unit["vanilla_runs"][:1]
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertTrue(any("unmeasured" in f for f in receipt["findings"]))

    def test_cell_envelope_fails_without_replay_when_port_is_far(self):
        va, vb, _port, _replay = self._scenario_worlds()
        # Port differs from BOTH vanilla runs by far more than the A-B pair does,
        # and no canonical replay pins the order: a defect signal.
        far_blocks = _merge(_stone_field(0, 0),
                            {(0 * 16 + lx, -45, 0 * 16 + lz):
                             ("minecraft:gold_ore", {})
                             for lx in range(8) for lz in range(8)})
        far_port = _write_world(self.root / "farport",
                                {(0, 0): _nbt(0, 0, blocks=far_blocks)})
        unit = self._unit(va, vb, far_port)  # no canonical_replays
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertTrue(any("cell distance" in f or "self-envelope" in f
                            for f in receipt["findings"]))

    def test_canonical_replay_mismatch_is_a_defect(self):
        va, vb, port, _replay = self._scenario_worlds()
        # The "replay" world is actually a different order member: it must NOT
        # match vanilla-A cell-for-cell, which the contract reports as a defect.
        wrong = _write_world(self.root / "wrongreplay", self._base_chunks(
            leaf_positions=[(5, 1, 0), (6, 1, 0), (7, 1, 0), (8, 1, 0)]))
        order_a = self._order_file("order-a.tsv", "0,0\n1,0\n")
        unit = self._unit(va, vb, port, order_a=order_a,
                          replay={"vanilla_run": "a", "world": str(wrong),
                                  "order_tsv": str(order_a)})
        receipt, _ = self._collect(self._manifest([unit]))
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertTrue(any("implementation defect" in f
                            for f in receipt["findings"]))

    def test_replay_bound_to_wrong_order_fails_closed(self):
        va, vb, port, _replay = self._scenario_worlds()
        order_a = self._order_file("order-a.tsv", "0,0\n1,0\n")
        order_other = self._order_file("order-other.tsv", "9,9\n")
        unit = self._unit(va, vb, port, order_a=order_a,
                          replay={"vanilla_run": "a", "world": str(port),
                                  "order_tsv": str(order_other)})
        mpath = self.root / "manifest.json"
        mpath.write_text(json.dumps(self._manifest([unit])))
        out = self.root / "contract.json"
        with self.assertRaises(moc.ContractError):
            moc.collect(str(mpath), str(out))

    def test_declared_non_air_mismatch_fails_closed(self):
        va, vb, port, _replay = self._scenario_worlds()
        unit = self._unit(va, vb, port)
        unit["port"]["non_air_blocks"] = 1  # lies about the world
        mpath = self.root / "manifest.json"
        mpath.write_text(json.dumps(self._manifest([unit])))
        with self.assertRaises(moc.ContractError):
            moc.collect(str(mpath), str(self.root / "c.json"))


class VerifyReceipt(OrderContractFixture):
    def _receipt(self):
        va, vb, port, replay = self._scenario_worlds()
        order_a = self._order_file("order-a.tsv", "0,0\n1,0\n")
        unit = self._unit(va, vb, port, order_a=order_a,
                          replay={"vanilla_run": "a", "world": str(replay),
                                  "order_tsv": str(order_a)})
        receipt, out = self._collect(self._manifest([unit]))
        return receipt, out

    def test_verify_receipt_passes_a_good_receipt(self):
        _receipt, out = self._receipt()
        findings, receipt = moc.verify_receipt(str(out))
        self.assertEqual(findings, [])
        self.assertEqual(receipt["verdict"], "PASS")

    def test_verify_receipt_fails_on_forged_pass(self):
        receipt, out = self._receipt()
        # Forge: claim PASS while a recorded replay has diffs.
        doc = json.loads(out.read_text())
        doc["units"]["minecraft:overworld/0"]["canonical_replays"][0]["diffs"] = 7
        doc["units"]["minecraft:overworld/0"]["verdict"] = "PASS"
        doc["verdict"] = "PASS"
        doc["findings"] = []
        forged = self.root / "forged.json"
        forged.write_text(json.dumps(doc))
        findings, _ = moc.verify_receipt(str(forged))
        self.assertTrue(findings)

    def test_verify_receipt_fails_on_envelope_violation(self):
        receipt, out = self._receipt()
        doc = json.loads(out.read_text())
        # Push the recorded port count outside the recorded envelope.
        doc["units"]["minecraft:overworld/0"]["port"]["non_air"] = 999999
        doc["units"]["minecraft:overworld/0"]["port_non_air"] = 999999
        doc["verdict"] = "PASS"
        doc["findings"] = []
        bad = self.root / "bad.json"
        bad.write_text(json.dumps(doc))
        findings, _ = moc.verify_receipt(str(bad))
        self.assertTrue(any("outside" in f for f in findings))

    def test_verify_receipt_never_upgrades_a_fail(self):
        # A receipt collect marked FAIL stays FAIL under verify even if the
        # recomputable metrics look clean (the failing evidence is recorded).
        va, vb, port, _replay = self._scenario_worlds()
        desert = _write_world(self.root / "desert", self._base_chunks(
            leaf_positions=[(5, 1, 0), (6, 1, 0), (7, 1, 0), (8, 1, 0)],
            biome="minecraft:desert"))
        unit = self._unit(va, desert, port)
        _receipt, out = self._collect(self._manifest([unit]))
        findings, receipt = moc.verify_receipt(str(out))
        self.assertEqual(receipt["verdict"], "FAIL")

    def test_verify_receipt_rejects_bad_schema(self):
        bad = self.root / "bad.json"
        bad.write_text(json.dumps({"schema": "nope"}))
        findings, _ = moc.verify_receipt(str(bad))
        self.assertTrue(findings)


class M3Integration(OrderContractFixture):
    """The `--order-contract` path inside tools/m3_worldgen_perf_proof.py.

    `verify_receipt` gates on all three dimensions and >=3 seeds, so the
    fixtures build complete receipts: overworld carries the vanilla non-air
    drift the contract excuses; nether/end are strict-equal controls.
    """

    SEEDS = (0, 4242, -1)

    @staticmethod
    def _arm(non_air, phase_ms):
        arm = {
            "wall_ms": phase_ms * 1.2, "phase_ms": float(phase_ms),
            "chunks": 3, "chunks_per_sec": 3 / (phase_ms / 1000.0),
            "peak_rss_mib": 512.0, "ms_per_chunk": phase_ms / 3.0,
            "non_air_blocks": non_air, "dump_bytes": 1024,
            "dump_sha256": "d" * 64,
            "samples_ms": [float(phase_ms)] * 5, "sample_count": 5,
        }
        arm.update(m3.distribution([float(phase_ms)] * 5))
        return arm

    @staticmethod
    def _dim(preset, seeds, non_air, phase_ms, *, per_seed=None):
        work = m3.work_identity("minecraft:" + preset, seeds,
                                {"origin": [0, 0], "n": 1}, 3, non_air,
                                y_window=(MIN_Y, HEIGHT))
        cold = M3Integration._arm(non_air, phase_ms)
        warm = M3Integration._arm(non_air, phase_ms + 1)
        return {
            "preset": preset, "seeds": sorted(seeds), "work": work,
            "cold": cold, "warm": warm,
            "per_seed": per_seed or {},
        }

    def _megu_receipt(self, overworld_non_air=204):
        dims = {
            "minecraft:overworld": self._dim(
                "overworld", self.SEEDS, overworld_non_air, 10.0),
            "minecraft:the_nether": self._dim(
                "nether", self.SEEDS, 300, 30.0),
            "minecraft:the_end": self._dim(
                "end", self.SEEDS, 150, 8.0),
        }
        return {
            "schema": m3.SCHEMA, "engine": "megu", "git_sha": GIT_SHA,
            "binary": {"sha256": MEGU_SHA, "path": "megu"},
            "config": {"seeds": sorted(self.SEEDS),
                       "chunk_window": {"origin": [0, 0], "n": 1}},
            "dimensions": dims,
            "ticks": {"measured": True, "samples": 100, "ticks": 100,
                      "mean_ms": 8.0, "p99_ms": 20.0, "max_ms": 30.0,
                      "overrun_rate": 0.0},
            "verdict": "PASS",
        }

    def _vanilla_receipt(self, overworld_cold=204, overworld_warm=198):
        dims = {
            "minecraft:overworld": self._dim(
                "overworld", self.SEEDS, overworld_cold, 20.0),
            "minecraft:the_nether": self._dim(
                "nether", self.SEEDS, 300, 60.0),
            "minecraft:the_end": self._dim(
                "end", self.SEEDS, 150, 16.0),
        }
        # Vanilla's warm pass drifts on overworld only (ordering noise).
        dims["minecraft:overworld"]["warm"]["non_air_blocks"] = overworld_warm
        dims["minecraft:overworld"]["warm"]["work"] = dims[
            "minecraft:overworld"]["work"]
        return {
            "schema": m3.SCHEMA, "engine": "vanilla", "git_sha": GIT_SHA,
            "jar": {"path": "server.jar", "sha1": "c" * 40},
            "config": {"seeds": sorted(self.SEEDS),
                       "chunk_window": {"origin": [0, 0], "n": 1},
                       "runner": dict(m3.VANILLA_RUNNER_RECIPE)},
            "dimensions": dims,
            "verdict": "PASS",
        }

    def _order_contract_doc(self):
        """A PASS contract covering overworld for all three seeds.

        Each seed's unit reuses the same fixture worlds (the fixtures carry no
        seed), giving per-seed envelope [66, 68] and pooled [198, 204].
        """
        va, vb, port, _replay = self._scenario_worlds()
        units = [self._unit(va, vb, port) for _ in self.SEEDS]
        for unit, seed in zip(units, self.SEEDS):
            unit["seed"] = seed
        receipt, _ = self._collect(self._manifest(
            units, seeds=self.SEEDS))
        return receipt

    def test_strict_non_air_fails_without_contract(self):
        # Vanilla cold/warm drift apart (ordering) and the port matches cold:
        # without a contract the non-air difference is unequal work -> FAIL.
        megu = self._megu_receipt()
        vanilla = self._vanilla_receipt()
        findings = m3.verify_receipt(megu, vanilla)
        self.assertTrue(any("unequal work" in f for f in findings), findings)
        self.assertTrue(any("disagrees with itself on non-air" in f
                            for f in findings), findings)

    def test_order_contract_excuses_non_air_within_envelope(self):
        contract = self._order_contract_doc()
        megu = self._megu_receipt()
        vanilla = self._vanilla_receipt()
        findings = m3.verify_receipt(megu, vanilla, order_contract=contract)
        self.assertFalse(
            any("unequal work" in f for f in findings), findings)
        self.assertFalse(
            any("disagrees with itself on non-air" in f for f in findings),
            findings)

    def test_order_contract_still_fails_outside_envelope(self):
        contract = self._order_contract_doc()
        # Port pooled count (210) is above the contract's pooled max (204).
        megu = self._megu_receipt(overworld_non_air=210)
        vanilla = self._vanilla_receipt()
        findings = m3.verify_receipt(megu, vanilla, order_contract=contract)
        self.assertTrue(any("outside the order contract" in f
                            for f in findings), findings)

    def test_order_contract_binary_mismatch_fails_closed(self):
        contract = self._order_contract_doc()
        contract["megu"]["sha256"] = "0" * 64  # measured a different build
        megu = self._megu_receipt()
        vanilla = self._vanilla_receipt()
        findings = m3.verify_receipt(megu, vanilla, order_contract=contract)
        self.assertTrue(any("does not match this receipt's binary" in f
                            for f in findings), findings)
        # And the strict non-air findings return (no coverage granted).
        self.assertTrue(any("unequal work" in f for f in findings), findings)

    def test_interleaved_summary_uses_unit_envelope(self):
        contract = self._order_contract_doc()
        results = [{
            "round": 0, "dimension": "minecraft:overworld", "seed": 0,
            "order": "AB", "cache_state": "cold",
            "megu": {"phase_ms": 10.0, "chunks": 1, "non_air_blocks": 68},
            "vanilla": {"phase_ms": 20.0, "chunks": 1, "non_air_blocks": 66},
        }]
        summary = m3.interleaved_summary(results, order_contract=contract)
        self.assertTrue(summary["pairs"][0]["equal_work"])
        self.assertTrue(summary["pairs"][0]["non_air_order_tolerant"])
        # Without the contract the same pair is unequal work.
        strict = m3.interleaved_summary(results)
        self.assertFalse(strict["pairs"][0]["equal_work"])
        self.assertTrue(strict["findings"])


if __name__ == "__main__":
    unittest.main()
