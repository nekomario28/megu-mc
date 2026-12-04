#!/usr/bin/env python3
"""Contracts for the interleaved A/B and vanilla-baseline halves of `m3_worldgen_perf_proof`.

`tests/m3_worldgen_perf_test.py` pins the equal-work/ratio/tick gates of one-sided `--run`.
This file pins the two modes that close the comparison:

* `--run-vanilla`: the baseline receipt's own schema (`config.runner`, the jar binding, the
  shared air definition), its cold/warm self-consistency, and the two ways it must refuse to
  measure (a window the server already generated, a saved window whose chunks are missing);
* `--interleaved`: the ABBA schedule (both engines take the first slot across rounds), the
  per-pair ratio and 4% noise-floor classification, the median gate, and the refusal to
  report a ratio over unequal work or over rounds that disagree with themselves;
* `--live-tick-seconds`: the capture helper reads *this* artifact's `[tick]` lines into a
  log, and fails closed when the artifact emits fewer than three windows.

Everything here runs against stubs and fakes: the real baseline run is central's, and a
lane must not start a JVM. Run: `/usr/bin/python3 tests/m3_worldgen_perf_proof_test.py`.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import stat
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

_spec = importlib.util.spec_from_file_location(
    "m3_worldgen_perf_proof", ROOT / "tools" / "m3_worldgen_perf_proof.py")
m3 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(m3)

import chunk_triage  # noqa: E402

TICK_OK = ("[tick] observed_tps=19.97 avg_work_ms=8.21 max_work_ms=21.44 over_budget=0/100",
           "[tick] observed_tps=19.90 avg_work_ms=11.50 max_work_ms=15.77 over_budget=0/100",
           "[tick] observed_tps=19.93 avg_work_ms=9.40 max_work_ms=18.02 over_budget=0/100")

# A `[tick]` emitter that is not the server: the capture helper must not care *how* the
# lines arrive, only that they came from the artifact it launched.
TICK_SPEAKER = '''#!/usr/bin/env python3
"""Stand-in server: prints a listening banner and `[tick]` windows, then idles."""
import sys
import time

print("megu v1.21.1 listening 127.0.0.1:0 (offline identities)", file=sys.stderr, flush=True)
for index in range(int(sys.argv[1])):
    tps = 20.0 - index * 0.1
    print(f"[tick] observed_tps={tps:.2f} avg_work_ms=9.00 max_work_ms={18 + index}.00 "
          f"over_budget=0/100", file=sys.stderr, flush=True)
time.sleep(30)
'''

SILENT_SPEAKER = '''#!/usr/bin/env python3
"""Stand-in server that starts but never reports a tick window."""
import sys
import time

print("megu v1.21.1 listening 127.0.0.1:0", file=sys.stderr, flush=True)
time.sleep(30)
'''

NO_BANNER_SPEAKER = '''#!/usr/bin/env python3
"""Stand-in server that never reaches its listener."""
import sys
import time

print("megu v1.21.1 starting", file=sys.stderr, flush=True)
time.sleep(30)
'''

# A server that says one last thing while shutting down. The capture's log must
# still be open when the pump drains that line — closing it at the end of the
# collect window is what let `keep()` write to a closed file (ValueError).
TERMINATION_SPEAKER = '''#!/usr/bin/env python3
"""Stand-in server whose shutdown writes a final stderr line."""
import signal
import sys
import time


def on_term(signum, frame):
    print("shutdown-marker", file=sys.stderr, flush=True)
    sys.exit(0)


signal.signal(signal.SIGTERM, on_term)
print("megu v1.21.1 listening 127.0.0.1:0 (offline identities)", file=sys.stderr, flush=True)
for index in range(4):
    print(f"[tick] observed_tps=20.00 avg_work_ms=9.00 max_work_ms=18.{index}00 "
          f"over_budget=0/100", file=sys.stderr, flush=True)
time.sleep(30)
'''


def make_arm(phase_ms, chunks, non_air, samples, *, rss=512.0, y_window=None):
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
    if y_window is not None:
        arm["y_window"] = {"min_y": y_window[0], "height": y_window[1]}
    arm.update(m3.distribution(samples))
    return arm


def make_vanilla_arm(phase_ms, chunks, non_air, *, y_window=(-64, 384)):
    return {
        "wall_ms": phase_ms * 1.5,
        "phase_ms": phase_ms,
        "startup_ms": 9000.0,
        "save_ms": 120.0,
        "chunks": chunks,
        "chunks_per_sec": chunks / (phase_ms / 1000.0),
        "ms_per_chunk": phase_ms / chunks,
        "peak_rss_mib": 1400.0,
        "non_air_blocks": non_air,
        "samples_ms": [],
        "sample_count": 0,
        "y_window": {"min_y": y_window[0], "height": y_window[1]},
        "distribution": {"measured": False, "reason": "test"},
    }


class FakeProcess:
    """The slice of a `Popen` the phase loop reads: a pid and `poll()`."""

    def __init__(self):
        self.pid = os.getpid()
        self.returncode = None

    def poll(self):
        return self.returncode


class FakeConsole:
    """A console server that answers the phase protocol without a JVM.

    `forced` starts `False` (the window is not loaded before the forceload, so the spawn
    guard passes) or `True` (the spawn preparation already generated it, so the guard must
    refuse the arm).
    """

    def __init__(self, argv, cwd, *, log_path=None, env=None, preloaded=False,
                 freeze_acks=True):
        self.argv = list(argv)
        self.cwd = Path(cwd)
        self.lines = []
        self.commands = []
        self.forced = preloaded
        self.freeze_acks = freeze_acks
        self.returncode = None
        self._process = FakeProcess()
        self._log_path = log_path

    def start(self):
        self.lines.append("[Server thread/INFO] Done (2.345s)! For help, type \"help\"")

    def mark(self):
        return len(self.lines)

    def send(self, command):
        self.commands.append(command)
        if command == "tick freeze":
            if self.freeze_acks:
                time.sleep(0.001)
                self.lines.append("[Server thread/INFO] The game is frozen")
            return
        if "forceload add" in command:
            self.forced = True
        if "save-all flush" in command:
            self.lines.append("[Server thread/INFO] Saved the game")
            return
        if "if loaded" in command:
            if self.forced:
                time.sleep(0.001)
                self.lines.append("[Server thread/INFO] " + command.split("run ")[-1])
            return
        if command.startswith("say "):
            time.sleep(0.001)
            self.lines.append("[Server thread/INFO] [Server] " + command[4:])

    def tail(self, count=8):
        return " | ".join(self.lines[-count:])

    def close(self, *, command="stop", timeout=180):
        self._process.returncode = 0
        self.returncode = 0
        return 0


def run_cli(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = m3.main(argv)
    return code, out.getvalue(), err.getvalue()


class ScheduleContracts(unittest.TestCase):
    def test_abba_alternation_is_balanced(self):
        steps = m3.interleaved_schedule(["overworld", "nether"], [0, -1], 2)
        self.assertEqual(len(steps), 8, "rounds x dimensions x seeds")
        round0 = [step for step in steps if step["round"] == 0]
        round1 = [step for step in steps if step["round"] == 1]
        self.assertTrue(all(step["order"] == ["megu", "vanilla"] for step in round0))
        self.assertTrue(all(step["order"] == ["vanilla", "megu"] for step in round1))
        # Every (dimension, seed) is measured in both orders, so neither engine is
        # systematically the one that runs into a warm host.
        pairs = {(step["dimension"], step["seed"]) for step in steps}
        self.assertEqual(len(pairs), 4)
        for dimension, seed in pairs:
            orders = [tuple(step["order"]) for step in steps
                      if step["dimension"] == dimension and step["seed"] == seed]
            self.assertEqual(sorted(orders), [("megu", "vanilla"), ("vanilla", "megu")])
        # The order inside a round is reversed too, so no pair is always first in time.
        self.assertEqual([step["dimension"] for step in round0],
                         list(reversed([step["dimension"] for step in round1])))
        self.assertEqual([step["seed"] for step in round0],
                         list(reversed([step["seed"] for step in round1])))

    def test_odd_rounds_cannot_balance(self):
        for rounds in (1, 3, 5):
            with self.assertRaises(m3.PerfError) as raised:
                m3.interleaved_schedule(["overworld"], [0], rounds)
            self.assertIn("even number", str(raised.exception))

    def test_cache_state_alternates_with_the_round(self):
        steps = m3.interleaved_schedule(["overworld"], [0], 4)
        self.assertEqual([step["cache_state"] for step in steps],
                         ["cold", "warm", "cold", "warm"])


class NoiseFloorContracts(unittest.TestCase):
    def test_classification_boundaries(self):
        self.assertEqual(m3.noise_floor_class(0.90), "FASTER")
        self.assertEqual(m3.noise_floor_class(0.9599), "FASTER")
        self.assertEqual(m3.noise_floor_class(0.96), "WITHIN_NOISE")
        self.assertEqual(m3.noise_floor_class(1.0), "WITHIN_NOISE")
        self.assertEqual(m3.noise_floor_class(1.04), "WITHIN_NOISE")
        self.assertEqual(m3.noise_floor_class(1.0401), "SLOWER")
        self.assertIsNone(m3.noise_floor_class(None))
        # The floor is the plan's 4%, and the claim threshold is the plan's x1.10.
        self.assertAlmostEqual(m3.NOISE_FLOOR, 0.04)
        self.assertAlmostEqual(m3.CLAIM_RATIO, 0.90)

    def test_ratio_summary_reports_median_and_classes(self):
        stats = m3.ratio_summary([0.5, 1.0, 1.2])
        self.assertEqual(stats["n"], 3)
        self.assertAlmostEqual(stats["median"], 1.0)
        self.assertEqual(stats["classifications"], {"FASTER": 1, "SLOWER": 1, "WITHIN_NOISE": 1})
        self.assertEqual(stats["min"], 0.5)
        self.assertEqual(stats["max"], 1.2)
        self.assertEqual(m3.ratio_summary([])["n"], 0)

    def test_pair_summary_records_order_and_ratios(self):
        rows = [
            {"round": 0, "dimension": "minecraft:overworld", "seed": 0,
             "order": ["megu", "vanilla"], "cache_state": "cold",
             "megu": {"chunks": 9, "non_air_blocks": 900, "phase_ms": 50.0},
             "vanilla": {"chunks": 9, "non_air_blocks": 900, "phase_ms": 100.0}},
            {"round": 1, "dimension": "minecraft:overworld", "seed": 0,
             "order": ["vanilla", "megu"], "cache_state": "warm",
             "megu": {"chunks": 9, "non_air_blocks": 900, "phase_ms": 110.0},
             "vanilla": {"chunks": 9, "non_air_blocks": 900, "phase_ms": 100.0}},
        ]
        summary = m3.interleaved_summary(rows, max_ratio=1.0)
        self.assertEqual(len(summary["pairs"]), 2)
        self.assertEqual(summary["pairs"][0]["order"], ["megu", "vanilla"])
        self.assertEqual(summary["pairs"][1]["order"], ["vanilla", "megu"])
        self.assertAlmostEqual(summary["pairs"][0]["ratio"], 0.5)
        self.assertAlmostEqual(summary["pairs"][1]["ratio"], 1.1)
        overworld = summary["per_dimension"]["minecraft:overworld"]
        self.assertAlmostEqual(overworld["median"], 0.8)
        self.assertEqual(overworld["classifications"], {"FASTER": 1, "SLOWER": 1})
        # The median is inside the gate, so the single slow pair is noise, not a finding.
        self.assertEqual(summary["findings"], [])
        strict = m3.interleaved_summary(rows, max_ratio=0.7)
        self.assertTrue(any("median ratio" in finding for finding in strict["findings"]),
                        strict["findings"])

    def test_unequal_work_reports_no_ratio(self):
        rows = [{"round": 0, "dimension": "minecraft:the_nether", "seed": 0,
                 "order": ["megu", "vanilla"], "cache_state": "cold",
                 "megu": {"chunks": 9, "non_air_blocks": 899, "phase_ms": 50.0},
                 "vanilla": {"chunks": 9, "non_air_blocks": 900, "phase_ms": 100.0}}]
        summary = m3.interleaved_summary(rows, max_ratio=1.0)
        pair = summary["pairs"][0]
        self.assertIsNone(
            pair["ratio"], "a ratio over unequal work is the defect this gate prevents")
        self.assertEqual(pair["classification"], "UNEQUAL_WORK")
        self.assertFalse(pair["equal_work"])
        self.assertTrue(any("unequal work" in finding for finding in summary["findings"]),
                        summary["findings"])
        self.assertEqual(summary["per_dimension"], {})

    def test_rounds_that_disagree_fail_closed(self):
        first = make_arm(10.0, 9, 900, (1.0, 2.0, 3.0))
        second = make_arm(11.0, 9, 901, (1.0, 2.0, 3.0))
        with self.assertRaises(m3.PerfError) as raised:
            m3.combine_rounds([first, second], label="megu overworld seed 0 cold")
        self.assertIn("not reproducible", str(raised.exception))

    def test_combine_rounds_takes_the_median_not_the_sum(self):
        arms = [make_arm(10.0, 9, 900, (1.0, 2.0, 3.0)),
                make_arm(20.0, 9, 900, (4.0, 5.0, 6.0)),
                make_arm(12.0, 9, 900, (7.0, 8.0, 9.0))]
        combined = m3.combine_rounds(arms, label="megu overworld seed 0 cold")
        self.assertAlmostEqual(combined["phase_ms"], 12.0, msg="median, never a sum")
        self.assertEqual(combined["chunks"], 9)
        self.assertEqual(combined["rounds"], 3)
        self.assertEqual(combined["sample_count"], 9, "samples are pooled, not summed twice")


class ArgumentContracts(unittest.TestCase):
    def test_seed_lists(self):
        self.assertEqual(m3.parse_seeds(None), m3.SEEDS)
        self.assertEqual(m3.parse_seeds("0,-1,4242"), (0, -1, 4242))
        self.assertEqual(m3.parse_seeds("0, 0,-1"), (0, -1))
        for bad in ("x", "0,x", "  "):
            with self.assertRaises(m3.PerfError):
                m3.parse_seeds(bad)
        with self.assertRaises(m3.PerfError) as raised:
            m3.parse_seeds(str(1 << 63))
        self.assertIn("signed 64-bit", str(raised.exception))

    def test_dimension_lists(self):
        self.assertEqual(m3.parse_dimensions(None),
                         tuple(dimension for dimension, _preset in m3.PRESETS))
        self.assertEqual(m3.parse_dimensions("overworld"), ("minecraft:overworld",))
        self.assertEqual(m3.parse_dimensions("the_end,minecraft:the_nether"),
                         ("minecraft:the_end", "minecraft:the_nether"))
        with self.assertRaises(m3.PerfError) as raised:
            m3.parse_dimensions("the_moon")
        self.assertIn("is not one of", str(raised.exception))

    def test_window_overrides(self):
        self.assertEqual(m3.parse_window(None, None), {"origin": [0, 0], "n": 3})
        self.assertEqual(m3.parse_window("2000,3000", 5), {"origin": [2000, 3000], "n": 5})
        for bad in ("1", "1,2,3", "a,b"):
            with self.assertRaises(m3.PerfError):
                m3.parse_window(bad, None)
        with self.assertRaises(m3.PerfError) as raised:
            m3.parse_window(None, 0)
        self.assertIn("at least 1 chunk", str(raised.exception))

    def test_live_tick_floor_is_three_windows(self):
        # Three windows of 100 ticks at 20 TPS is 15 s; the floor must not be lower.
        self.assertGreaterEqual(m3.MIN_LIVE_TICK_SECONDS, 15.0)
        self.assertEqual(m3.LIVE_TICK_MIN_WINDOWS, 3)


class VanillaRunnerContracts(unittest.TestCase):
    def test_gamerule_and_property_records_are_the_recipe(self):
        commands = m3.gamerule_commands(m3.VANILLA_RUNNER_RECIPE)
        self.assertEqual(len(commands), len(m3.VANILLA_RUNNER_RECIPE["gamerules"]))
        self.assertIn("gamerule randomTickSpeed 0", commands)
        self.assertIn("gamerule doFireTick false", commands)
        text = m3.server_properties_text(4242, m3.VANILLA_RUNNER_RECIPE)
        self.assertIn("level-seed=4242", text)
        self.assertIn("level-type=minecraft:normal", text)
        self.assertIn("generate-structures=true", text)
        self.assertIn("view-distance=10", text)
        self.assertIn("pause-when-empty-seconds=0", text)
        self.assertIn("max-tick-time=-1", text)
        self.assertNotIn("level-seed=0\n", text)

    def test_jar_binding_is_pinned(self):
        with tempfile.TemporaryDirectory(prefix="m3-vanilla-") as name:
            jar = Path(name) / "server.jar"
            jar.write_bytes(b"not the bundler")
            with self.assertRaises(m3.PerfError) as raised:
                m3.pin_jar(jar)
            self.assertIn("is not the pinned 1.21.1 bundler", str(raised.exception))
            with self.assertRaises(m3.PerfError) as raised:
                m3.pin_jar(Path(name) / "absent.jar")
            self.assertIn("does not exist", str(raised.exception))

    def test_fixture_base_needs_libraries(self):
        with tempfile.TemporaryDirectory(prefix="m3-fixture-") as name:
            base = Path(name)
            jar = base / "server.jar"
            jar.write_bytes(b"x")
            with self.assertRaises(m3.PerfError) as raised:
                m3.fixture_base_for(jar, base)
            self.assertIn("needs `libraries/`", str(raised.exception))
            (base / "libraries").mkdir()
            self.assertEqual(m3.fixture_base_for(jar, base), base.resolve())

    def test_java_preference_and_failure(self):
        with tempfile.TemporaryDirectory(prefix="m3-java-") as name:
            fake = Path(name) / "java"
            fake.write_text("#!/bin/sh\nexit 0\n")
            self.assertEqual(m3.java_executable(fake), str(fake))
            with self.assertRaises(m3.PerfError) as raised:
                m3.java_executable(Path(name) / "absent-java")
            self.assertIn("no java runtime", str(raised.exception))

    def test_a_window_over_the_spawn_anchor_is_refused_before_the_run(self):
        """The spawn area is generated at startup, so timing it would time a disk load."""
        with self.assertRaises(m3.PerfError) as raised:
            m3.spawn_window_check({"origin": [0, 0], "n": 3})
        message = str(raised.exception)
        self.assertIn("chunk (0,0)", message)
        self.assertIn("--window-origin", message)
        self.assertIn("disk load", message)
        for origin, n in (([-1, -1], 2), ([0, 0], 1), ([-2, 0], 3)):
            with self.assertRaises(m3.PerfError):
                m3.spawn_window_check({"origin": origin, "n": n})
        for origin, n in (([200, 200], 3), ([-8, -8], 3), ([1, 1], 3), ([-8, 1], 3)):
            self.assertEqual(m3.spawn_window_check({"origin": origin, "n": n}),
                             {"origin": origin, "n": n})

    def test_the_run_refuses_a_spawn_window_without_measuring(self):
        with tempfile.TemporaryDirectory(prefix="m3-spawn-run-") as base_dir:
            base = Path(base_dir)
            jar = base / "server.jar"
            jar.write_bytes(b"\x00" * 8)
            (base / "libraries").mkdir()
            binding = {"path": str(jar), "sha1": m3.vanilla_java.JAR_SHA1,
                       "sha256": "b" * 64}
            with mock.patch.object(m3, "pin_jar", lambda path: binding), \
                 mock.patch.object(m3, "java_executable", lambda preferred=None: "/bin/java"), \
                 mock.patch.object(m3, "fixture_base_for", lambda jar, base=None: base), \
                 mock.patch.object(m3, "measure_vanilla_arm",
                                   side_effect=AssertionError("must not measure")):
                with self.assertRaises(m3.PerfError) as raised:
                    m3.build_vanilla_receipt(jar, seeds=(0,), workdir_parent=base)
            self.assertIn("chunk (0,0)", str(raised.exception))

    def test_missing_saved_window_fails_closed(self):
        with tempfile.TemporaryDirectory(prefix="m3-world-") as name:
            world = Path(name) / "world"
            (world / "region").mkdir(parents=True)
            with self.assertRaises(m3.PerfError) as raised:
                m3.count_vanilla_window(world, "minecraft:overworld", [(0, 0)], -64, 384)
            self.assertIn("missing region file", str(raised.exception))

    def test_phase_refuses_a_pre_generated_window(self):
        """A chunk the spawn preparation already generated is never timed."""
        with tempfile.TemporaryDirectory(prefix="m3-spawn-") as name:
            workdir = Path(name)
            console = FakeConsole(["java"], workdir, preloaded=True)
            with mock.patch.object(m3.m2, "ConsoleProcess",
                                   lambda *a, **kw: console), \
                 mock.patch.object(m3, "prepare_server_dir",
                                   lambda rundir, **kw: Path(rundir).mkdir(parents=True)
                                   or Path(rundir)):
                with self.assertRaises(m3.PerfError) as raised:
                    m3.measure_vanilla_arm(
                        "java", "/jar/server.jar", workdir, "minecraft:overworld", 0,
                        {"origin": [0, 0], "n": 1}, arm_label="cold", workdir=workdir,
                        y_window=(-64, 384))
            message = str(raised.exception)
            self.assertIn("already answered `if loaded`", message)
            self.assertIn("--window-origin", message)
            self.assertIn("spawn preparation", message)

    def test_phase_measures_generation_and_counts_the_saved_window(self):
        with tempfile.TemporaryDirectory(prefix="m3-phase-") as name:
            workdir = Path(name)
            console = FakeConsole(["java"], workdir)
            counts = {"chunks": 1, "non_air_blocks": 4321, "air_cells": {"air": 1},
                      "min_y": -64, "height": 384, "world": str(workdir / "server-cold/world")}
            with mock.patch.object(m3.m2, "ConsoleProcess",
                                   lambda *a, **kw: console), \
                 mock.patch.object(m3, "prepare_server_dir",
                                   lambda rundir, **kw: Path(rundir).mkdir(parents=True)
                                   or Path(rundir)), \
                 mock.patch.object(m3, "read_vmhwm_mib", lambda pid: 512.0), \
                 mock.patch.object(m3, "count_vanilla_window", lambda *a, **kw: dict(counts)):
                arm = m3.measure_vanilla_arm(
                    "java", "/jar/server.jar", workdir, "minecraft:overworld", 0,
                    {"origin": [0, 0], "n": 1}, arm_label="cold", workdir=workdir,
                    y_window=(-64, 384))
            self.assertGreater(arm["phase_ms"], 0.0)
            self.assertGreaterEqual(arm["startup_ms"], 0.0)
            self.assertEqual(arm["chunks"], 1)
            self.assertEqual(arm["non_air_blocks"], 4321)
            self.assertEqual(arm["y_window"], {"min_y": -64, "height": 384})
            # The baseline is aggregate-only and says so instead of faking a distribution.
            self.assertEqual(arm["sample_count"], 0)
            self.assertFalse(arm["distribution"]["measured"])
            self.assertIn("tick", arm["distribution"]["reason"])
            # The recipe's gamerules were applied through the console before the phase.
            self.assertIn("gamerule randomTickSpeed 0", console.commands)
            self.assertTrue(any(command.startswith("forceload") or "forceload add" in command
                                for command in console.commands))
            self.assertIn("save-all flush", console.commands)
            # The game clock is frozen before the window is forceloaded: without it the
            # saved chunks carry whatever the live ticks added after generation.
            freeze_at = console.commands.index("tick freeze")
            forceload_at = next(i for i, command in enumerate(console.commands)
                                if "forceload add" in command)
            self.assertLess(freeze_at, forceload_at,
                            "tick freeze must precede the forceload phase")
            self.assertLess(freeze_at,
                            next(i for i, command in enumerate(console.commands)
                                 if command.startswith("say ")),
                            "tick freeze must precede the phase marker")

    def test_phase_refuses_when_the_game_never_freezes(self):
        """A server that never acknowledges `tick freeze` is not a pure-worldgen arm."""
        with tempfile.TemporaryDirectory(prefix="m3-nofreeze-") as name:
            workdir = Path(name)
            console = FakeConsole(["java"], workdir, freeze_acks=False)
            with mock.patch.object(m3.m2, "ConsoleProcess",
                                   lambda *a, **kw: console), \
                 mock.patch.object(m3, "prepare_server_dir",
                                   lambda rundir, **kw: Path(rundir).mkdir(parents=True)
                                   or Path(rundir)):
                with self.assertRaises(m3.PerfError) as raised:
                    m3.measure_vanilla_arm(
                        "java", "/jar/server.jar", workdir, "minecraft:overworld", 0,
                        {"origin": [0, 0], "n": 1}, arm_label="cold", workdir=workdir,
                        y_window=(-64, 384), freeze_timeout_s=0.5)
            self.assertIn("tick freeze", str(raised.exception))

    def build_receipt_with(self, *, vanilla_arm, name="vanilla-receipt.json"):
        """`build_vanilla_receipt` with the JVM and the jar replaced by a stub."""
        calls = []

        def fake_arm(java, jar, base, dimension, seed, window, *, arm_label, workdir,
                     y_window, **kw):
            calls.append((dimension, seed, arm_label, y_window))
            return vanilla_arm(dimension, seed, arm_label, y_window)

        with tempfile.TemporaryDirectory(prefix="m3-vanilla-receipt-") as base_dir:
            base = Path(base_dir)
            jar = base / "server.jar"
            jar.write_bytes(b"\x00" * 32)
            (base / "libraries").mkdir()
            binding = {"path": str(jar), "sha1": m3.vanilla_java.JAR_SHA1,
                       "sha256": "b" * 64}
            with mock.patch.object(m3, "pin_jar", lambda path: binding), \
                 mock.patch.object(m3, "java_executable", lambda preferred=None: "/bin/java"), \
                 mock.patch.object(m3, "fixture_base_for",
                                   lambda jar, base=None: Path(base_dir)), \
                 mock.patch.object(m3, "vanilla_dimension_windows",
                                   lambda packs=None: {
                                       dimension: (-64, 384) if preset == "overworld"
                                       else (0, 256)
                                       for dimension, preset in m3.PRESETS}), \
                 mock.patch.object(m3, "measure_vanilla_arm", fake_arm):
                receipt = m3.build_vanilla_receipt(
                    jar, seeds=(0, -1, 4242), window={"origin": [200, 200], "n": 1},
                    workdir_parent=base)
        return receipt, calls

    def test_receipt_declares_the_runner_and_the_shared_air_definition(self):
        receipt, calls = self.build_receipt_with(
            vanilla_arm=lambda dimension, seed, label, window:
            make_vanilla_arm(900.0, 1, 4321, y_window=window))
        self.assertEqual(receipt["engine"], "vanilla")
        self.assertEqual(receipt["schema"], m3.SCHEMA)
        self.assertEqual(receipt["config"]["runner"]["world_policy"], "fresh-per-arm")
        self.assertEqual(receipt["config"]["runner"]["post_generation_ticks"], 0)
        self.assertEqual(receipt["config"]["runner"]["players"], 0)
        self.assertIs(receipt["config"]["runner"]["tick_freeze"], True)
        self.assertEqual(receipt["config"]["runner"]["gamerules"]["randomTickSpeed"], 0)
        self.assertIn("sha1", receipt["config"]["runner"]["jar"])
        self.assertEqual(receipt["config"]["air_definition"], m3.AIR_DEFINITION)
        self.assertEqual(m3.AIR_STATES, chunk_triage.AIR_STATES,
                         "the air definition is the tree's, not a second list")
        self.assertIn("minecraft:cave_air", m3.AIR_DEFINITION)
        self.assertEqual(len(calls), 2 * len(m3.PRESETS) * 3,
                         "one cold and one warm arm per (dimension, seed)")
        self.assertEqual([label for *_prefix, label, _window in calls].count("cold"), 9)
        self.assertEqual(receipt["verdict"], None)
        self.assertEqual(receipt["totals"]["chunks"], 9)
        self.assertEqual(receipt["totals"]["non_air_blocks"], 4321 * 9)

    def test_receipt_is_self_consistent_and_matches_equal_work(self):
        receipt, _calls = self.build_receipt_with(
            vanilla_arm=lambda dimension, seed, label, window:
            make_vanilla_arm(900.0, 1, 4321, y_window=window))
        self.assertEqual(m3.vanilla_receipt_findings(receipt), [])
        megu = {
            "schema": m3.SCHEMA, "engine": "megu", "verdict": None,
            "git_sha": "a" * 40,
            "binary": {"path": "/tmp/megu", "sha256": "b" * 64},
            "config": {"seeds": sorted([0, -1, 4242])},
            "dimensions": {}, "ticks": {"measured": False, "samples": 0, "ticks": 0},
        }
        for dimension_id, row in receipt["dimensions"].items():
            megu["dimensions"][dimension_id] = {
                "work": dict(row["work"]),
                "cold": make_arm(500.0, 3, 4321 * 3, (4.0, 5.0, 6.0)),
                "warm": make_arm(400.0, 3, 4321 * 3, (3.0, 4.0, 5.0)),
            }
        # The window both sides record must be the same rectangle for the same cells.
        self.assertEqual(receipt["dimensions"]["minecraft:overworld"]["work"]["y_window"],
                         {"min_y": -64, "height": 384})
        self.assertEqual(receipt["dimensions"]["minecraft:the_nether"]["work"]["y_window"],
                         {"min_y": 0, "height": 256})
        unequal = [finding for finding in m3.verify_receipt(megu, receipt)
                   if "unequal work" in finding]
        self.assertEqual(unequal, [], "equal chunks and non-air over the same window")

    def test_baseline_drift_is_a_finding_on_the_baseline(self):
        def drifting(dimension, seed, label, window):
            arm = make_vanilla_arm(900.0, 1, 4321, y_window=window)
            if dimension == "minecraft:overworld" and seed == 0 and label == "warm":
                arm["non_air_blocks"] = 4144
            return arm
        receipt, _calls = self.build_receipt_with(vanilla_arm=drifting)
        findings = m3.vanilla_receipt_findings(receipt)
        self.assertTrue(any("the vanilla baseline disagrees with itself on non-air blocks"
                            in finding for finding in findings), findings)
        self.assertTrue(any("cold exceeds warm by 177" in finding for finding in findings),
                        f"the drift that motivated this gate is named exactly: {findings}")

    def test_missing_jar_and_java_are_exit_2(self):
        with tempfile.TemporaryDirectory(prefix="m3-cli-") as name:
            out = str(Path(name) / "vanilla.json")
            code, _out, err = run_cli(["--run-vanilla", "--jar", str(Path(name) / "no.jar"),
                                       "--out", out])
            self.assertEqual(code, 2, err)
            self.assertIn("does not exist", err)
            code, _out, err = run_cli(["--run-vanilla", "--out", out])
            self.assertEqual(code, 2, err)
            self.assertIn("--jar", err)
            code, _out, err = run_cli(["--run-vanilla", "--jar", str(Path(name) / "no.jar")])
            self.assertEqual(code, 2, err)
            self.assertIn("--out", err)


class InterleavedContracts(unittest.TestCase):
    def test_interleaved_end_to_end_writes_three_receipts(self):
        with tempfile.TemporaryDirectory(prefix="m3-interleaved-") as name:
            binary = Path(name) / "stub-megu"
            binary.write_text("#!/usr/bin/env python3\nimport sys\nsys.exit(0)\n")
            binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
            jar = Path(name) / "server.jar"
            jar.write_bytes(b"\x00" * 32)
            (Path(name) / "libraries").mkdir()
            out_dir = Path(name) / "out"
            tick_log = Path(name) / "server.log"
            tick_log.write_text("\n".join(TICK_OK) + "\n")
            binding = {"path": str(jar), "sha1": m3.vanilla_java.JAR_SHA1,
                       "sha256": "b" * 64}
            windows = {dimension: (-64, 384) if preset == "overworld" else (0, 256)
                       for dimension, preset in m3.PRESETS}

            def fake_megu(binary_path, binary_env, preset, seed, window, *, cold, workdir,
                          timeout_s):
                # The port dumps the dimension type's window, which is what the baseline
                # counts; the two engines have to record the same rectangle.
                y_window = (-64, 384) if preset == "overworld" else (0, 256)
                return make_arm(100.0, 9, 9000, (4.0, 5.0, 6.0), y_window=y_window)

            def fake_vanilla(java, jar_path, base, dimension, seed, window, *, arm_label,
                             workdir, y_window, **kw):
                return make_vanilla_arm(120.0, 9, 9000, y_window=y_window)

            with mock.patch.object(m3, "pin_jar", lambda path: binding), \
                 mock.patch.object(m3, "java_executable", lambda preferred=None: "/bin/java"), \
                 mock.patch.object(m3, "fixture_base_for", lambda jar, base=None: Path(name)), \
                 mock.patch.object(m3, "vanilla_dimension_windows", lambda packs=None: windows), \
                 mock.patch.object(m3, "measure_arm", fake_megu), \
                 mock.patch.object(m3, "measure_vanilla_arm", fake_vanilla):
                code, stdout, err = run_cli([
                    "--interleaved", "--binary", str(binary), "--jar", str(jar),
                    "--out-dir", str(out_dir), "--rounds", "2",
                    "--window-origin", "200,200", "--window-n", "1",
                    "--tick-log", str(tick_log)])
            self.assertEqual(code, 0, stdout + err)
            summary = json.loads((out_dir / "interleaved-summary.json").read_text())
            megu = json.loads((out_dir / "megu-receipt.json").read_text())
            vanilla = json.loads((out_dir / "vanilla-receipt.json").read_text())
            self.assertEqual(summary["verdict"], "PASS", summary["findings"])
            self.assertEqual(len(summary["pairs"]), 2 * 3 * 3, "rounds x seeds x dimensions")
            self.assertAlmostEqual(summary["overall"]["median"], 100.0 / 120.0)
            self.assertEqual(summary["overall"]["classifications"], {"FASTER": 18})
            self.assertEqual(summary["noise_floor"], 0.04)
            self.assertEqual(megu["engine"], "megu")
            self.assertEqual(vanilla["engine"], "vanilla")
            self.assertEqual(vanilla["config"]["runner"]["world_policy"], "fresh-per-arm")
            self.assertEqual(vanilla["jar"], binding)
            self.assertTrue(megu["ticks"]["measured"])
            self.assertGreaterEqual(megu["ticks"]["samples"], 3)
            # The written receipts re-verify from disk, which is the command central runs.
            code, stdout, err = run_cli([
                "--verify-receipt", str(out_dir / "megu-receipt.json"),
                "--vanilla", str(out_dir / "vanilla-receipt.json")])
            self.assertEqual(code, 0, stdout + err)
            self.assertIn("PASS", stdout)
            for dimension_id, _preset in m3.PRESETS:
                self.assertIn(dimension_id, megu["dimensions"])
                arm = megu["dimensions"][dimension_id]["cold"]
                self.assertGreaterEqual(arm["sample_count"], 3)
                per_seed = megu["dimensions"][dimension_id]["per_seed"]["0"]["cold"]
                self.assertEqual(per_seed["rounds"], 1, "one cold round per (dimension, seed)")
                # Both receipts record the same rectangle, so the equal-work gate compares
                # cells and not two different windows.
                expected = {"min_y": -64, "height": 384}
                if _preset != "overworld":
                    expected = {"min_y": 0, "height": 256}
                self.assertEqual(megu["dimensions"][dimension_id]["work"]["y_window"], expected)
                self.assertEqual(vanilla["dimensions"][dimension_id]["work"]["y_window"],
                                 expected)

    def test_a_window_mismatch_between_engines_is_a_finding(self):
        """Two different y rectangles over equal totals are a coincidence, not equal work."""
        window = {"origin": [0, 0], "n": 1}
        mine = m3.work_identity("minecraft:the_end", (0,), window, 9, 900, (0, 256))
        theirs = m3.work_identity("minecraft:the_end", (0,), window, 9, 900, (-64, 384))
        findings = m3.equal_work_findings(mine, theirs, "minecraft:the_end")
        self.assertEqual(len(findings), 1, findings)
        self.assertIn("unequal work on `y_window`", findings[0])
        self.assertEqual(m3.equal_work_findings(
            mine, m3.work_identity("minecraft:the_end", (0,), window, 9, 900, (0, 256)),
            "minecraft:the_end"), [])
        # A receipt written before the window was recorded has none to disagree with: the
        # field is optional, and an absent record is not unequal work.
        legacy = {key: value for key, value in theirs.items() if key != "y_window"}
        self.assertEqual(m3.equal_work_findings(mine, legacy, "minecraft:the_end"), [])

    def test_interleaved_refuses_odd_rounds_and_missing_arguments(self):
        with tempfile.TemporaryDirectory(prefix="m3-cli-") as name:
            binary = Path(name) / "stub"
            binary.write_text("#!/usr/bin/env python3\n")
            binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
            jar = Path(name) / "server.jar"
            jar.write_bytes(b"\x00")
            out_dir = str(Path(name) / "out")
            code, _out, err = run_cli(["--interleaved", "--binary", str(binary),
                                       "--jar", str(jar), "--out-dir", out_dir,
                                       "--rounds", "3"])
            self.assertEqual(code, 2, err)
            self.assertIn("even number", err)
            code, _out, err = run_cli(["--interleaved", "--jar", str(jar),
                                       "--out-dir", out_dir])
            self.assertEqual(code, 2, err)
            self.assertIn("--binary", err)
            code, _out, err = run_cli(["--interleaved", "--binary", str(binary),
                                       "--out-dir", out_dir])
            self.assertEqual(code, 2, err)
            self.assertIn("--jar", err)
            code, _out, err = run_cli(["--interleaved", "--binary", str(binary),
                                       "--jar", str(jar)])
            self.assertEqual(code, 2, err)
            self.assertIn("--out-dir", err)
            # A path that is a file, not a directory, is invalid input (exit 2), not a crash.
            blocked = Path(name) / "not-a-dir"
            blocked.write_text("x")
            code, _out, err = run_cli(["--interleaved", "--binary", str(binary),
                                       "--jar", str(jar), "--out-dir", str(blocked)])
            self.assertEqual(code, 2, err)
            self.assertIn("is not a directory", err)
            code, _out, err = run_cli(["--run-vanilla", "--jar", str(jar),
                                       "--out", str(blocked / "receipt.json")])
            self.assertEqual(code, 2, err)
            self.assertIn("ERROR", err)


class LiveTickCaptureContracts(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="m3-live-")
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def script(self, body, name):
        path = self.tmp / name
        path.write_text(body)
        path.chmod(path.stat().st_mode | stat.S_IEXEC)
        return path

    def test_two_tick_evidence_sources_are_refused(self):
        with mock.patch.object(m3, "measure_arm", side_effect=AssertionError("must not measure")):
            with self.assertRaises(m3.PerfError) as raised:
                m3.build_interleaved("/bin/true", "/jar/server.jar",
                                     dimensions=("minecraft:overworld",),
                                     window={"origin": [200, 200], "n": 1},
                                     live_tick_seconds=20.0,
                                     live_tick_log=str(self.tmp / "live.log"),
                                     tick_log=str(self.tmp / "other.log"))
        self.assertIn("both name the tick evidence", str(raised.exception))

    def test_capture_reads_the_artifacts_own_tick_windows(self):
        speaker = self.script(TICK_SPEAKER, "speaker")
        log = self.tmp / "live-streaming-server.log"
        capture = m3.capture_live_ticks([str(speaker), "4"], 0.6, log, listen_deadline=10.0)
        self.assertEqual(capture["samples"], 4)
        self.assertEqual(capture["ticks"], 400)
        self.assertGreaterEqual(capture["samples"], m3.LIVE_TICK_MIN_WINDOWS)
        text = log.read_text()
        self.assertIn("listening", text)
        self.assertEqual(len([line for line in text.splitlines() if "[tick]" in line]), 4)
        # The captured log is what the gate parses, and it passes.
        metrics = m3.tick_metrics(text.splitlines())
        self.assertTrue(metrics["measured"])
        self.assertLessEqual(metrics["p99_ms"], m3.TICK_BUDGET_MS)
        self.assertEqual(metrics["overrun_rate"], 0.0)

    def test_capture_fails_closed_with_too_few_windows(self):
        speaker = self.script(TICK_SPEAKER, "thin")
        log = self.tmp / "thin.log"
        with self.assertRaises(m3.PerfError) as raised:
            m3.capture_live_ticks([str(speaker), "2"], 0.6, log, listen_deadline=10.0)
        message = str(raised.exception)
        self.assertIn("only 2 `[tick]` window(s)", message)
        self.assertIn("--live-tick-seconds", message)
        self.assertTrue(log.exists(), "the failing capture keeps its log to be inspected")

    def test_capture_fails_closed_on_a_silent_server(self):
        speaker = self.script(SILENT_SPEAKER, "silent")
        with self.assertRaises(m3.PerfError) as raised:
            m3.capture_live_ticks([str(speaker)], 0.3, self.tmp / "silent.log",
                                  listen_deadline=5.0)
        self.assertIn("`[tick]` window(s)", str(raised.exception))

    def test_too_short_a_live_window_is_refused_before_measuring(self):
        """A capture below the floor would only be discovered after the whole run."""
        with tempfile.TemporaryDirectory(prefix="m3-live-floor-") as name:
            binary = Path(name) / "stub"
            binary.write_text("#!/usr/bin/env python3\n")
            binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
            jar = Path(name) / "server.jar"
            jar.write_bytes(b"\x00")
            with mock.patch.object(m3, "measure_arm",
                                   side_effect=AssertionError("must not measure")):
                with self.assertRaises(m3.PerfError) as raised:
                    m3.build_interleaved(binary, jar, dimensions=("minecraft:overworld",),
                                         live_tick_seconds=m3.MIN_LIVE_TICK_SECONDS - 1.0,
                                         live_tick_log=str(Path(name) / "live.log"))
            message = str(raised.exception)
            self.assertIn("is below the", message)
            self.assertIn("--live-tick-seconds", message)
            self.assertIn("3 windows", message)

    def test_capture_fails_closed_without_a_listener(self):
        speaker = self.script(NO_BANNER_SPEAKER, "nobanner")
        with self.assertRaises(m3.PerfError) as raised:
            m3.capture_live_ticks([str(speaker)], 0.3, self.tmp / "none.log",
                                  listen_deadline=1.0)
        self.assertIn("no 'listening' banner", str(raised.exception))

    def test_shutdown_lines_reach_the_log_not_a_closed_file(self):
        """The log must outlive the pump that writes it.

        A child that emits during shutdown used to hit `keep()` after the `with`
        closed the log — `ValueError: I/O operation on closed file` on the pump
        thread and a lost line of evidence. The marker below is emitted strictly
        after the collect window ends, so it lands in exactly that gap.
        """
        speaker = self.script(TERMINATION_SPEAKER, "terminating")
        log = self.tmp / "live.log"
        errors = []
        hook = threading.excepthook
        threading.excepthook = lambda args: errors.append(args)
        try:
            capture = m3.capture_live_ticks([str(speaker)], 0.4, log,
                                            listen_deadline=10.0)
        finally:
            threading.excepthook = hook
        self.assertEqual(errors, [], "the pump thread faulted on a closed log")
        self.assertGreaterEqual(capture["samples"], m3.LIVE_TICK_MIN_WINDOWS)
        text = log.read_text()
        self.assertIn("shutdown-marker", text,
                      "a line emitted while the server shuts down is evidence too")


class CanonAirContracts(unittest.TestCase):
    def test_air_kinds_are_not_counted_as_non_air(self):
        with tempfile.TemporaryDirectory(prefix="m3-canon-") as name:
            path = Path(name) / "canon"
            path.write_text("# chunk 0,0 min_y 0 height 256 cells 3\n"
                            "0\t0\t0\tminecraft:stone\n"
                            "1\t0\t0\tminecraft:cave_air\n"
                            "2\t0\t0\tminecraft:void_air\n")
            window = {}
            counts = m3.count_canon_cells(path, window)
            self.assertEqual(counts, {"chunks": 1, "non_air_blocks": 1})
            self.assertEqual(window, {"min_y": 0, "height": 256})

    def test_a_row_without_a_state_is_not_a_measurement(self):
        with tempfile.TemporaryDirectory(prefix="m3-canon-") as name:
            path = Path(name) / "canon"
            path.write_text("# chunk 0,0 min_y -64 height 384 cells 1\n0\t-64\t0\n")
            with self.assertRaises(m3.PerfError) as raised:
                m3.count_canon_cells(path)
            self.assertIn("no state", str(raised.exception))

    def test_chunks_of_one_dump_must_share_a_window(self):
        with tempfile.TemporaryDirectory(prefix="m3-canon-") as name:
            path = Path(name) / "canon"
            path.write_text("# chunk 0,0 min_y -64 height 384 cells 0\n"
                            "# chunk 1,0 min_y 0 height 256 cells 0\n")
            with self.assertRaises(m3.PerfError) as raised:
                m3.count_canon_cells(path)
            self.assertIn("mixes y windows", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
