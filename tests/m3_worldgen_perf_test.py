#!/usr/bin/env python3
"""Contracts for tools/m3_worldgen_perf_proof.py.

The point of this harness is that a speedup claim is only allowed when both sides did the
same work, and that the 50 ms tick budget has evidence. These tests pin exactly that:

* equal work verifies PASS (megu receipt + vanilla receipt, matched seeds/window/chunks/
  non-air);
* unequal work never compares timings: a chunks difference and a non-air difference each
  fail on their own;
* a tick p99 above 50 ms fails, an overrun rate above the gate fails, and missing tick
  telemetry fails instead of passing silently;
* a throughput ratio above `--max-ratio` fails;
* schema/engine/verdict disagreements fail rather than being trusted;
* `--run` drives a stand-in binary through the documented `MEGU_WG_DUMP*` environment
  contract and records the work identity it measured (chunk count from the dump, non-air
  count from the canonical dump), so the measurement path is exercised without cargo.

Run: /usr/bin/python3 tests/m3_worldgen_perf_test.py
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import stat
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

_spec = importlib.util.spec_from_file_location(
    "m3_worldgen_perf_proof", ROOT / "tools" / "m3_worldgen_perf_proof.py")
m3 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(m3)

TICK_OK = ("[tick] observed_tps=19.97 avg_work_ms=8.21 max_work_ms=21.44 over_budget=0/100",
           "[tick] observed_tps=19.90 avg_work_ms=11.50 max_work_ms=15.77 over_budget=0/100")
TICK_SLOW = ("[tick] observed_tps=19.40 avg_work_ms=44.10 max_work_ms=58.02 over_budget=3/100",)
STUB = '''#!/usr/bin/env python3
"""Stand-in for the built binary: honours the documented MEGU_WG_DUMP* contract."""
import os
import sys
from pathlib import Path

n = int(os.environ["MEGU_WG_DUMP_N"])
x = int(os.environ["MEGU_WG_DUMP_X"])
z = int(os.environ["MEGU_WG_DUMP_Z"])
dump = Path(os.environ["MEGU_WG_DUMP"])
canon = Path(os.environ["MEGU_WG_DUMP_CANON"])
rows = int(os.environ.get("STUB_ROWS", "5"))
dump.write_bytes(b"\\x00" * (n * n * 32))
lines = []
for dz in range(n):
    for dx in range(n):
        lines.append(f"# chunk {x + dx},{z + dz} min_y -64 height 384 cells {rows}")
        for index in range(rows):
            lines.append(f"{x * 16 + index}\\t-64\\t{z * 16}\\tminecraft:stone")
canon.write_text("\\n".join(lines) + "\\n")
print(f"[wgdump] {n * n} chunks -> {dump} ({n * n * 32} bytes) in 2.5ms", file=sys.stderr)
'''

# Records which cache directory each process was handed, and how full it already was, so
# the cold/warm pair can be checked from the outside.
CACHE_STUB = '''#!/usr/bin/env python3
"""Stand-in that logs the datapack cache directory it was given and its prior contents."""
import os
from pathlib import Path

cache = Path(os.environ["MEGU_DATAPACK_CACHE_DIR"])
dump = Path(os.environ["MEGU_WG_DUMP"])
canon = Path(os.environ["MEGU_WG_DUMP_CANON"])
n = int(os.environ["MEGU_WG_DUMP_N"])
before = ",".join(sorted(p.name for p in cache.iterdir()))
with Path(os.environ["STUB_LOG"]).open("a", encoding="utf-8") as log:
    log.write("n=" + str(n) + " cache=" + str(cache) + " before=" + before + "\\n")
(cache / "pack-cache.bin").write_text("pack")
dump.write_bytes(b"\\x00" * (n * n * 32))
lines = []
for dz in range(n):
    for dx in range(n):
        lines.append(f"# chunk {dx},{dz} min_y -64 height 384 cells 1")
        lines.append(f"{dx}\\t-64\\t{dz}\\tminecraft:stone")
canon.write_text("\\n".join(lines) + "\\n")
print(f"[wgdump] {n * n} chunks -> {dump} ({n * n * 32} bytes) in 2.5ms")
'''


def make_arm(phase_ms, chunks, non_air, samples, *, rss=512.0):
    arm = {
        "wall_ms": phase_ms * 1.2,
        "phase_ms": phase_ms,
        "chunks": chunks,
        "chunks_per_sec": chunks / (phase_ms / 1000.0),
        "peak_rss_mib": rss,
        "ms_per_chunk": phase_ms / chunks,
        "non_air_blocks": non_air,
        "dump_bytes": 1024,
        "dump_sha256": "d" * 64,
        "samples_ms": list(samples),
        "sample_count": len(samples),
    }
    arm.update(m3.distribution(samples))
    return arm


def make_receipt(*, engine="megu", cold_phase=100.0, warm_phase=80.0, chunks=27,
                 non_air=50000, seeds=(0, -1, 4242), window=None,
                 tick_lines=TICK_OK, verdict="PASS"):
    window = window or m3.CHUNK_WINDOW
    dimensions = {}
    for dimension_id, preset in m3.PRESETS:
        dimensions[dimension_id] = {
            "preset": preset,
            "seeds": sorted(seeds),
            "work": m3.work_identity(dimension_id, seeds, window, chunks, non_air),
            "cold": make_arm(cold_phase, chunks, non_air, (4.0, 5.0, 6.0)),
            "warm": make_arm(warm_phase, chunks, non_air, (3.0, 4.0, 5.0)),
        }
    receipt = {
        "schema": m3.SCHEMA,
        "engine": engine,
        "verdict": verdict,
        "git_sha": "a" * 40,
        "binary": {"path": "/tmp/megu", "sha256": "b" * 64},
        "host": {"machine": "test"},
        "config": {"seeds": sorted(seeds),
                   "chunk_window": {"origin": list(window["origin"]), "n": window["n"]}},
        "dimensions": dimensions,
        "ticks": m3.tick_metrics(list(tick_lines) if tick_lines else []),
        "totals": {"chunks": chunks * len(m3.PRESETS), "non_air_blocks": non_air * len(m3.PRESETS)},
    }
    if engine == "vanilla":
        # A baseline has to declare how it was measured; a copy, so a test that edits the
        # runner cannot leak into the module's canonical recipe.
        receipt["config"]["runner"] = json.loads(json.dumps(m3.VANILLA_RUNNER_RECIPE))
    return receipt


def run_cli(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = m3.main(argv)
    return code, out.getvalue(), err.getvalue()


class PerfProofContracts(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="m3-proof-")
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def write(self, document, name):
        path = self.tmp / name
        path.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n")
        return path

    # ------------------------------------------------------------------ equal work

    def test_equal_work_passes(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla", cold_phase=110.0, warm_phase=90.0)
        self.assertEqual(m3.verify_receipt(receipt, vanilla), [])

    def test_unequal_chunk_count_never_compares_timings(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        vanilla["dimensions"]["minecraft:the_nether"]["work"]["total_chunks"] = 26
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("unequal work on `total_chunks`" in finding for finding in findings),
                        findings)

    def test_unequal_non_air_blocks_never_compares_timings(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        vanilla["dimensions"]["minecraft:the_end"]["work"]["non_air_blocks"] = 49999
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("unequal work on `non_air_blocks`" in finding
                            for finding in findings), findings)

    def test_unequal_seed_and_window_are_found(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        vanilla["dimensions"]["minecraft:overworld"]["work"]["seeds"] = [0, 4242]
        vanilla["dimensions"]["minecraft:overworld"]["work"]["chunk_window"]["n"] = 4
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("unequal work on `seeds`" in finding for finding in findings),
                        findings)
        self.assertTrue(any("unequal work on `chunk_window`" in finding for finding in findings),
                        findings)

    def test_missing_vanilla_receipt_is_a_finding(self):
        findings = m3.verify_receipt(make_receipt(), None)
        self.assertTrue(any("no vanilla receipt" in finding for finding in findings), findings)

    # ----------------------------------------------------------- baseline hygiene

    def test_vanilla_baseline_cannot_disagree_with_itself(self):
        """The 177-block drift: cold 294463, warm 294286 on seed 0 Overworld.

        The baseline is the side that is not reproducible, and the finding has to say so
        instead of reading as the port having generated 177 fewer blocks.
        """
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        row = vanilla["dimensions"]["minecraft:overworld"]
        row["cold"]["non_air_blocks"] = 294463
        row["warm"]["non_air_blocks"] = 294286
        row["work"]["non_air_blocks"] = 294463
        row["per_seed"] = {"0": {"cold": {"non_air_blocks": 294463},
                                 "warm": {"non_air_blocks": 294286}}}
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("the vanilla baseline disagrees with itself on non-air blocks" in
                            finding for finding in findings), findings)
        pooled = [finding for finding in findings
                  if "minecraft:overworld/pooled:" in finding]
        self.assertTrue(pooled, findings)
        self.assertIn("cold exceeds warm by 177", pooled[0])
        self.assertTrue(any("/seed 0:" in finding for finding in findings), findings)
        # The equal-work gate is untouched (it still refuses the comparison), but it now
        # names the baseline as the unreproducible side rather than the port.
        self.assertTrue(any("unequal work" in finding
                            and "the baseline - not the port - is the side" in finding
                            for finding in findings), findings)
        # The dimensions the baseline reproduced against itself keep a plain finding.
        self.assertFalse(any("minecraft:the_nether/pooled:" in finding for finding in findings))

    def test_port_side_drift_is_its_own_finding(self):
        receipt = make_receipt()
        receipt["dimensions"]["minecraft:the_nether"]["warm"]["non_air_blocks"] = 49999
        findings = m3.verify_receipt(receipt)
        self.assertTrue(any("the port (megu) disagrees with itself" in finding
                            for finding in findings), findings)
        self.assertFalse(any("the vanilla baseline disagrees with itself" in finding
                             for finding in findings), findings)

    def test_work_identity_must_be_both_measured_arms(self):
        receipt = make_receipt()
        receipt["dimensions"]["minecraft:the_end"]["warm"]["non_air_blocks"] = 49998
        findings = m3.verify_receipt(receipt)
        self.assertTrue(any("is not the measured warm 49998" in finding
                            for finding in findings), findings)

    def test_vanilla_runner_contract_is_required(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        vanilla["config"].pop("runner")
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("declares no `config.runner`" in finding for finding in findings),
                        findings)

    def test_vanilla_runner_rejects_a_live_world(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        runner = vanilla["config"]["runner"]
        runner["gamerules"]["randomTickSpeed"] = 3
        runner["post_generation_ticks"] = 20
        runner["players"] = 1
        runner["world_policy"] = "reuse-cold-world"
        runner["tick_freeze"] = False
        findings = m3.verify_receipt(receipt, vanilla)
        for needle in ("sets randomTickSpeed=3", "post-generation tick(s)",
                       "1 player(s)", "world_policy is 'reuse-cold-world'",
                       "`tick_freeze`"):
            self.assertTrue(any(needle in finding for finding in findings), (needle, findings))

    def test_vanilla_runner_rejects_an_unfrozen_world(self):
        """A runner that never froze the clock measured worldgen plus live ticks."""
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        vanilla["config"]["runner"].pop("tick_freeze")
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("`tick_freeze`" in finding for finding in findings), findings)

    def test_print_vanilla_runner_prints_a_recipe_that_verifies(self):
        code, stdout, _err = run_cli(["--print-vanilla-runner"])
        self.assertEqual(code, 0)
        recipe = json.loads(stdout)
        self.assertEqual(recipe["gamerules"]["randomTickSpeed"], 0)
        self.assertEqual(recipe["post_generation_ticks"], 0)
        self.assertEqual(recipe["players"], 0)
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        vanilla["config"]["runner"] = recipe
        self.assertEqual(m3.verify_receipt(receipt, vanilla), [])

    def test_vanilla_receipt_must_name_the_reference_engine(self):
        vanilla = make_receipt(engine="megu")
        findings = m3.verify_receipt(make_receipt(), vanilla)
        self.assertTrue(any("engine 'megu' is not 'vanilla'" in finding for finding in findings),
                        findings)

    # ------------------------------------------------------------------ throughput

    def test_ratio_regression_fails(self):
        receipt = make_receipt(cold_phase=120.0)
        vanilla = make_receipt(engine="vanilla", cold_phase=100.0)
        findings = m3.verify_receipt(receipt, vanilla, max_ratio=1.0)
        self.assertTrue(any("ratio 1.200" in finding and "exceeds" in finding
                            for finding in findings), findings)
        # The same pair passes a gate that allows 25% headroom, so the gate — not the
        # receipt — decides.
        self.assertEqual([f for f in m3.verify_receipt(receipt, vanilla, max_ratio=1.25)
                          if "ratio" in f], [])

    def test_ratio_uses_phase_time_of_equal_work(self):
        receipt = make_receipt(cold_phase=50.0)
        vanilla = make_receipt(engine="vanilla", cold_phase=100.0)
        self.assertEqual(m3.verify_receipt(receipt, vanilla), [])
        summary = m3.comparison_summary(receipt, vanilla, 1.0)
        self.assertAlmostEqual(summary["minecraft:overworld"]["cold"]["ratio"], 0.5)

    def test_summary_reports_no_ratio_over_unequal_work(self):
        receipt = make_receipt(cold_phase=50.0, warm_phase=40.0)
        vanilla = make_receipt(engine="vanilla", cold_phase=100.0, warm_phase=80.0)
        vanilla["dimensions"]["minecraft:overworld"]["cold"]["non_air_blocks"] = 49999
        summary = m3.comparison_summary(receipt, vanilla, 1.0)
        arm = summary["minecraft:overworld"]["cold"]
        self.assertNotIn("ratio", arm, "a ratio over unequal work is the defect this gate prevents")
        self.assertIn("unequal work", arm["skipped"])
        self.assertEqual(arm["vanilla_non_air_blocks"], 49999)
        # The arm that still matches keeps its ratio.
        self.assertAlmostEqual(summary["minecraft:overworld"]["warm"]["ratio"], 0.5)

    # ------------------------------------------------------------------ tick budget

    def test_tick_p99_over_fifty_ms_fails(self):
        receipt = make_receipt(tick_lines=TICK_OK + TICK_SLOW)
        vanilla = make_receipt(engine="vanilla")
        findings = m3.verify_receipt(receipt, vanilla)
        self.assertTrue(any("tick p99" in finding and "exceeds" in finding for finding in findings),
                        findings)

    def test_tick_overrun_rate_fails(self):
        ticks = m3.tick_metrics(["[tick] observed_tps=18.0 avg_work_ms=40.0 max_work_ms=49.0 "
                                 "over_budget=5/100"])
        self.assertGreater(ticks["overrun_rate"], 0.01)
        receipt = make_receipt(tick_lines=[TICK_OK[0]])
        receipt["ticks"] = ticks
        findings = m3.verify_receipt(receipt, make_receipt(engine="vanilla"))
        self.assertTrue(any("overrun rate" in finding for finding in findings), findings)

    def test_missing_tick_telemetry_fails(self):
        receipt = make_receipt(tick_lines=())
        findings = m3.verify_receipt(receipt, make_receipt(engine="vanilla"))
        self.assertTrue(any("tick telemetry was not measured" in finding for finding in findings),
                        findings)

    def test_tick_metrics_are_window_weighted(self):
        ticks = m3.tick_metrics([
            "[tick] observed_tps=19.90 avg_work_ms=10.0 max_work_ms=12.0 over_budget=0/100",
            "[tick] observed_tps=19.90 avg_work_ms=20.0 max_work_ms=25.0 over_budget=0/100",
        ])
        self.assertEqual(ticks["samples"], 2)
        self.assertEqual(ticks["ticks"], 200)
        self.assertAlmostEqual(ticks["mean_ms"], 15.0)
        self.assertEqual(ticks["max_ms"], 25.0)
        self.assertEqual(ticks["overrun_rate"], 0.0)
        self.assertIn("window maxima", ticks["statistic"])

    # ------------------------------------------------------------------- schema/gates

    def test_schema_validation(self):
        good = make_receipt()
        self.assertEqual(m3.verify_receipt(good, make_receipt(engine="vanilla")), [])
        broken = dict(good, schema="megu-m3-worldgen-perf/0")
        self.assertTrue(any("schema" in finding for finding in m3.verify_receipt(broken)))
        wrong_engine = dict(good, engine="vanilla")
        self.assertTrue(any("engine" in finding for finding in m3.verify_receipt(wrong_engine)))
        lying = dict(good, verdict="PASS",
                     dimensions=json.loads(json.dumps(good["dimensions"])))
        lying["dimensions"]["minecraft:overworld"]["cold"]["sample_count"] = 0
        findings = m3.verify_receipt(lying, make_receipt(engine="vanilla"))
        self.assertTrue(any("per-chunk sample(s)" in finding for finding in findings), findings)
        self.assertTrue(any("verdict 'PASS' disagrees" in finding for finding in findings),
                        findings)

    def test_unmeasured_percentiles_and_zero_work_fail(self):
        receipt = make_receipt()
        receipt["dimensions"]["minecraft:overworld"]["cold"].update(
            {"p99_ms": None, "non_air_blocks": 0, "chunks": 0})
        findings = m3.verify_receipt(receipt, make_receipt(engine="vanilla"))
        self.assertTrue(any("`p99_ms` is not measured" in finding for finding in findings),
                       findings)
        self.assertTrue(any("zero non-air blocks" in finding for finding in findings), findings)
        self.assertTrue(any("no chunk generated" in finding for finding in findings), findings)

    def test_cli_verify_and_missing_files(self):
        receipt = make_receipt()
        vanilla = make_receipt(engine="vanilla")
        code, stdout, _err = run_cli(["--verify-receipt", str(self.write(receipt, "megu.json")),
                                      "--vanilla", str(self.write(vanilla, "vanilla.json"))])
        self.assertEqual(code, 0, stdout)
        self.assertIn("PASS", stdout)
        code, _out, err = run_cli(["--verify-receipt", str(self.tmp / "absent.json")])
        self.assertEqual(code, 2, err)
        code, _out, err = run_cli(["--verify-receipt", str(self.write(receipt, "megu.json"))])
        self.assertEqual(code, 1, "no vanilla baseline must not verify")

    # ----------------------------------------------------------------- measurement

    def test_run_drives_the_binary_and_records_measured_work(self):
        binary = self.tmp / "stub-megu"
        binary.write_text(STUB)
        binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
        window = {"origin": [0, 0], "n": 1}
        receipt = m3.build_receipt(binary, seeds=(0, -1, 4242), window=window,
                                   tick_log=str(self.write_log(TICK_OK)))
        for dimension_id, _preset in m3.PRESETS:
            row = receipt["dimensions"][dimension_id]
            self.assertEqual(row["work"]["total_chunks"], 3, "one chunk per seed")
            self.assertEqual(row["work"]["non_air_blocks"], 15, "5 canon rows x 3 seeds")
            self.assertEqual(row["cold"]["chunks"], 3)
            self.assertEqual(row["cold"]["sample_count"], 3)
            self.assertAlmostEqual(row["cold"]["phase_ms"], 7.5, places=6)
            self.assertAlmostEqual(row["cold"]["chunks_per_sec"], 3 / 0.0075, places=3)
            self.assertIsNotNone(row["cold"]["p99_ms"])
            self.assertGreater(row["cold"]["peak_rss_mib"], 0.0)
            self.assertIn("0", row["per_seed"])
        self.assertTrue(receipt["ticks"]["measured"])
        # Same work on the reference side: the receipt verifies PASS end to end.
        vanilla = make_receipt(engine="vanilla", chunks=3, non_air=15, window=window,
                               cold_phase=7.5, warm_phase=7.5)
        self.assertEqual(m3.verify_receipt(receipt, vanilla), [])
        out = self.tmp / "run.json"
        # The CLI uses the declared 3x3 window, so the matching baseline is 9 chunks per
        # seed (27 total) and 9 x 5 canon rows x 3 seeds = 135 non-air blocks. The stub
        # reports a fixed 2.5 ms per aggregate run, i.e. 7.5 ms pooled over three seeds.
        default_baseline = make_receipt(engine="vanilla", chunks=27, non_air=135,
                                       cold_phase=7.5, warm_phase=7.5)
        code, stdout, _err = run_cli(["--run", "--binary", str(binary), "--out", str(out),
                                      "--tick-log", str(self.write_log(TICK_OK)),
                                      "--vanilla", str(self.write(default_baseline,
                                                                 "vanilla.json"))])
        self.assertEqual(code, 0, stdout)
        written = json.loads(out.read_text())
        self.assertEqual(written["verdict"], "PASS", written.get("findings"))
        self.assertEqual(written["comparison"]["minecraft:overworld"]["cold"]["ratio"], 1.0)

    def test_run_without_a_binary_is_exit_2(self):
        code, _out, err = run_cli(["--run", "--binary", str(self.tmp / "absent"),
                                   "--out", str(self.tmp / "r.json")])
        self.assertEqual(code, 2, err)
        self.assertIn("does not exist", err)
        code, _out, err = run_cli(["--run", "--out", str(self.tmp / "r.json")])
        self.assertEqual(code, 2, err)
        self.assertIn("--binary", err)

    def test_warm_arm_reuses_the_cache_the_cold_arm_populated(self):
        """A "warm" pass reading a different, empty cache is a second cold run."""
        binary = self.tmp / "stub-cache"
        binary.write_text(CACHE_STUB)
        binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
        log = self.tmp / "cache.log"
        m3.build_receipt(binary, seeds=(0,), window={"origin": [0, 0], "n": 1},
                         binary_env={"STUB_LOG": str(log)},
                         workdir_parent=str(self.tmp))
        runs = [line for line in log.read_text().splitlines() if "cache-sample" not in line]
        self.assertEqual(len(runs), 2 * len(m3.PRESETS), runs)
        by_cache = {}
        for line in runs:
            cache = line.split("cache=", 1)[1].split(" before=", 1)[0]
            by_cache.setdefault(cache, []).append(line.split("before=", 1)[1])
        self.assertEqual(len(by_cache), len(m3.PRESETS),
                         "one cache directory per (preset, seed) window")
        for cache, before in by_cache.items():
            self.assertEqual(before, ["", "pack-cache.bin"],
                             f"{cache}: the cold pass must fill it and the warm pass read it")

    def test_canonical_dump_must_match_its_own_cell_count(self):
        path = self.tmp / "canon"
        path.write_text("# chunk 0,0 min_y -64 height 384 cells 2\n"
                        "0\t-64\t0\tminecraft:stone\n"
                        "1\t-64\t0\tminecraft:dirt\n")
        self.assertEqual(m3.count_canon_cells(path), {"chunks": 1, "non_air_blocks": 2})
        self.assertFalse(path.exists(), "a counted dump is removed, not left to be recounted")
        path.write_text("# chunk 0,0 min_y -64 height 384 cells 3\n"
                        "0\t-64\t0\tminecraft:stone\n")
        with self.assertRaises(m3.PerfError) as raised:
            m3.count_canon_cells(path)
        self.assertIn("declares 3 cell(s) and holds 1", str(raised.exception))
        path.write_text("# world seed 0\n# chunk 0,0 min_y -64 height 384 cells 0\n")
        with self.assertRaises(m3.PerfError) as raised:
            m3.count_canon_cells(path)
        self.assertIn("unrecognized header row", str(raised.exception))

    def test_missing_phase_line_is_not_a_measurement(self):
        binary = self.tmp / "silent"
        binary.write_text("#!/usr/bin/env python3\nimport sys\nsys.exit(0)\n")
        binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
        with self.assertRaises(m3.PerfError) as raised:
            m3.build_receipt(binary, seeds=(0,), window={"origin": [0, 0], "n": 1})
        self.assertIn("no `[wgdump]` phase line", str(raised.exception))

    def test_distribution_and_percentile_are_monotone(self):
        values = [5.0, 1.0, 3.0, 9.0]
        stats = m3.distribution(values)
        self.assertEqual(stats["n"], 4)
        self.assertLessEqual(stats["p50_ms"], stats["p95_ms"])
        self.assertLessEqual(stats["p95_ms"], stats["p99_ms"])
        self.assertLessEqual(stats["p99_ms"], stats["max_ms"])
        self.assertAlmostEqual(m3.percentile([0.0, 10.0], 50), 5.0)
        self.assertEqual(m3.distribution([]), {"n": 0})

    def write_log(self, lines):
        path = self.tmp / "server.log"
        path.write_text("\n".join(lines) + "\n")
        return path


if __name__ == "__main__":
    unittest.main()
