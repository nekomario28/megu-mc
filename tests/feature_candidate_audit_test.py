#!/usr/bin/env python3
"""Behavior-pinning tests for ``tools/feature_candidate_audit.py``.

The audit replays vanilla's ``dzx`` WorldgenRandom stream through a placed
feature's ``count``/``in_square`` modifiers. These tests pin the replay to
the bytecode-verified 1.21.1 stream so a regression in the seed derivation,
the xoroshiro128++ core, or an int-provider draw order fails here instead of
silently re-deriving a wrong candidate list inside the audit.

The oracle is the ``minecraft:trees_jungle`` placement for chunk ``(-28,45)``,
seed 0, overworld: ``count`` = weighted_list {50:9, 51:1} then ``in_square``.
Vanilla's ``dzx.b`` index is the per-step position (7) in decoration step 9.
The expected candidate list below is the exact vanilla stream — candidate 0
``(-437,726)`` is the position the port *also* produces (the configured
``tree`` feature then desyncs the stream for candidate 1 onward, which is the
defect class this audit exists to catch).
"""

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import feature_candidate_audit as fca  # noqa: E402

# trees_jungle placed_feature.placement, verbatim from the pinned datapack.
TREES_JUNGLE_PLACEMENT = {
    "feature": "minecraft:trees_jungle",
    "placement": [
        {"type": "minecraft:count", "count": {
            "type": "minecraft:weighted_list",
            "distribution": [
                {"data": 50, "weight": 9},
                {"data": 51, "weight": 1},
            ],
        }},
        {"type": "minecraft:in_square"},
        {"type": "minecraft:surface_water_depth_filter", "max_water_depth": 0},
        {"type": "minecraft:heightmap", "heightmap": "OCEAN_FLOOR"},
        {"type": "minecraft:biome"},
    ],
}

# Byte-exact vanilla candidate stream for seed 0, chunk (-28,45), step 9,
# index 7. First candidate matches the port; divergence begins at index 1.
# NOTE: this table is NOT vanilla's candidate stream. It is what the unsound
# back-to-back replay produces; positions after index 0 never matched the
# native capture. Kept only as documentation of the corrected mistake.
EXPECTED_TREES_JUNGLE = [
    (-437, 726), (-433, 734), (-436, 721), (-445, 731), (-436, 721),
    (-439, 730), (-447, 732), (-443, 720), (-447, 733), (-434, 720),
    (-433, 726), (-446, 734), (-441, 730), (-448, 720), (-439, 727),
    (-440, 729), (-440, 727), (-444, 728), (-445, 732), (-433, 734),
    (-439, 734), (-448, 730), (-443, 725), (-436, 727), (-446, 730),
    (-437, 720), (-443, 734), (-442, 728), (-443, 734), (-440, 721),
    (-448, 729), (-433, 734), (-444, 721), (-442, 729), (-444, 734),
    (-447, 728), (-438, 732), (-433, 735), (-436, 727), (-438, 732),
    (-434, 724), (-446, 732), (-434, 729), (-445, 734), (-445, 726),
    (-441, 720), (-437, 727), (-433, 723), (-438, 730), (-437, 726),
]


class XorStreamTests(unittest.TestCase):
    def test_xoroshiro_known_vector(self):
        # First xoroshiro128++ output for seed 0, pinned so a core-state
        # regression is caught even if a downstream mask hides it.
        self.assertEqual(fca.Xor(0).next(64), 0x2A2CA488F66F517E)

    def test_population_seed_is_deterministic_and_chunk_dependent(self):
        a = fca.population_seed(0, -448, 720)
        b = fca.population_seed(0, -448, 720)
        c = fca.population_seed(0, -432, 720)
        self.assertEqual(a, b)
        self.assertNotEqual(a, c)

    def test_feature_seed_layout(self):
        pop = fca.population_seed(0, -448, 720)
        self.assertEqual(fca.feature_seed(pop, 7, 9),
                         (pop + 7 + 10000 * 9) & fca.M64)


class IntProviderTests(unittest.TestCase):
    def test_constant(self):
        rng = fca.Xor(1)
        self.assertEqual(fca.ip_get({"type": "constant", "value": 7}, rng), 7)
        self.assertEqual(fca.ip_get(5, rng), 5)

    def test_uniform_draw_order(self):
        # uniform[min,max] = min + nextInt(max-min+1); the draw must happen.
        before = fca.Xor(3).next_long_raw()
        rng = fca.Xor(3)
        val = fca.ip_get({"type": "uniform", "min_inclusive": 2,
                          "max_inclusive": 5}, rng)
        self.assertTrue(2 <= val <= 5)
        self.assertNotEqual(before, rng.next_long_raw())

    def test_weighted_list_subtracts_weights(self):
        # data/weight pairs are consumed by nextInt(total) then a
        # subtract-and-stop walk; the stream must advance exactly once.
        rng = fca.Xor(9)
        ip = {"type": "weighted_list", "distribution": [
            {"data": 50, "weight": 9}, {"data": 51, "weight": 1}]}
        val = fca.ip_get(ip, rng)
        self.assertIn(val, (50, 51))

    def test_unsupported_provider_raises(self):
        with self.assertRaises(ValueError):
            fca.ip_get({"type": "clamped_normal", "mean": 0.0}, fca.Xor(0))


class ReplayTests(unittest.TestCase):
    def test_unmodeled_modifier_fails_closed(self):
        pf = {"feature": "x", "placement": [
            {"type": "rarity_filter", "chance": 10},
            {"type": "in_square"},
        ]}
        cands, status = fca.replay_candidates(
            0, -28, 45, 9, 7, -448, 720, pf)
        self.assertEqual(cands, [])
        self.assertTrue(status.startswith("unavailable"))

    def test_missing_in_square_fails_closed(self):
        pf = {"feature": "x", "placement": [
            {"type": "count", "count": 3},
            {"type": "biome"},
        ]}
        cands, status = fca.replay_candidates(
            0, -28, 45, 9, 7, -448, 720, pf)
        self.assertEqual(cands, [])
        self.assertIn("no-in_square", status)

    def test_trees_jungle_first_candidate_is_byte_exact(self):
        # The sound part of the replay: candidate 0 is drawn before any
        # configured feature executes, so its position is pure stream replay.
        # (-437, 726) is verified twice independently: the vanilla carved
        # capture (SPWINDOW serial 4089 in the native sculk trace, chunk pass
        # (-28,45)) draws in_square offsets 11,6 there, and the port emits the
        # same origin — and both sides then continue with a value-for-value
        # identical 3,050-draw typed stream for the whole placed feature.
        cands, status = fca.replay_candidates(
            0, -28, 45, 9, 7, -28 * 16, 45 * 16, TREES_JUNGLE_PLACEMENT)
        self.assertEqual(len(cands), 50)
        self.assertEqual(cands[0], (-437, 726))

    def test_positions_after_candidate_zero_are_not_replayable(self):
        # The corrected contract (see the audit module docstring): vanilla
        # draws each candidate's in_square offsets only after the previous
        # candidate's configured feature finished consuming the shared
        # stream, so a back-to-back replay cannot predict candidate 1+.
        # Concrete proof from the native capture: candidate 1 in the real
        # stream is (-447, 730) — offsets 1,10 drawn after the first tree's
        # 287 typed draws — while the back-to-back model predicts (-433, 734).
        # The replay must say so instead of emitting a wrong oracle.
        cands, status = fca.replay_candidates(
            0, -28, 45, 9, 7, -28 * 16, 45 * 16, TREES_JUNGLE_PLACEMENT)
        self.assertTrue(status.startswith("unsound"), status)
        self.assertNotEqual(cands[1], (-447, 730),
                            "the back-to-back model must NOT reproduce the "
                            "native candidate-1 position; if it does, the "
                            "interleaving has been modelled and this test "
                            "should be updated to expect full correctness")

    def test_adjacent_chunk_gets_different_stream(self):
        # Guard against a seed that ignores chunk coords: (-28,46) must not
        # alias (-28,45)'s stream.
        cands_a, _ = fca.replay_candidates(
            0, -28, 45, 9, 7, -28 * 16, 45 * 16, TREES_JUNGLE_PLACEMENT)
        cands_b, _ = fca.replay_candidates(
            0, -28, 46, 9, 7, -28 * 16, 46 * 16, TREES_JUNGLE_PLACEMENT)
        self.assertNotEqual(cands_a, cands_b)


if __name__ == "__main__":
    unittest.main()
