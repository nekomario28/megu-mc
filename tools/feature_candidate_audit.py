#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Deterministic audit for the "feature draw-stream desync" worldgen defect class.

CORRECTED 2026-12-04 — the candidate replay below is UNSOUND for any placed
feature whose configured feature consumes RNG (nearly all of them), and its
``desync``/``count`` verdicts must not be trusted. Measured counter-evidence,
chunk (-28,45) ``trees_jungle`` seed 0: the vanilla carved capture's typed
draw stream for the whole placed feature (window serial 4089, 3,050 typed
draws across all 50 candidates) is *value-for-value identical* to the port's
``FEATURE_DRAW_LIMIT=5000`` trace — including every interleaved candidate
offset — while this replay predicts a different second candidate. The replay
loop draws all ``count`` in_square offsets back-to-back, but vanilla draws
each candidate's offsets only after the previous candidate's configured
feature has finished consuming the shared stream (lazy ``flatMap`` pull
exactly as documented below). Replaying positions therefore requires
simulating each configured feature's draw consumption, which is the thing
being audited — circular. The sound audit is the direct typed draw-stream
comparison (native ``SDRAW`` lines inside the feature's ``SPWINDOW`` vs the
port's ``DRAW`` lines), which is what produced the verdict above: the
``trees_jungle`` RNG stream in this chunk is byte-exact, so the M2 block
mismatches are not a tree-feature draw desync; the remaining suspect is
cross-chunk feature write ordering at the decoration borders (vanilla itself
is nondeterministic there — MC-239247 — even pinned to one CPU). The
xoroshiro128++ core, population/feature seed layout and int-provider tests
in ``tests/feature_candidate_audit_test.py`` remain valid; the candidate
oracle test pins the unsound back-to-back model and is documentation of the
mistake, not of vanilla.

Vanilla's ``PlacedFeature.placeWithBiomeCheck`` evaluates the placement
modifiers lazily, interleaved with the configured feature's own RNG draws:

    count -> in_square -> surf_water_depth -> heightmap -> biome -> cf.place -> (next candidate)

If the configured feature consumes a *different number* of ``WorldgenRandom``
draws than vanilla, every later candidate's ``in_square`` offset lands on a
shifted stream and the whole feature is placed at wrong positions — the
signature behind the M2 ``trees_jungle`` / ``huge_fungus`` block mismatches.
The placement modifiers themselves are byte-exact (verified against the
1.21.1 bytecode), so a candidate-stream divergence after the first matching
candidate localises the defect to the configured feature's draw consumption.

This audit replays vanilla's modifier-stage candidate stream for one
``(chunk, placed_feature)`` and compares it with the candidate origins the
port actually emitted (via ``FEATURE_ATTEMPT_TRACE`` + ``INSQ_TRACE`` during
``--export-anvil-window``). It reports:

* ``match``     — every candidate origin equals the vanilla replay;
* ``desync``    — the streams agree up to a candidate then diverge, which can
                  only happen when the configured feature consumed the wrong
                  number of draws (the in_square offsets are pure functions of
                  the stream position);
* ``count``     — the candidate counts differ;
* ``unavailable`` — tracing produced no candidates (feature absent, biome
                  filter, or the trace knobs were not honoured).

Vanilla owners: ``dzx.b`` feature seed, ``eiz`` placement modifiers,
``eiv.b`` placeWithBiomeCheck. Megu owners: ``populate_body`` / ``apply_modifiers``
in ``src/feature.rs`` and the configured-feature draw sites in ``src/tree.rs``.

Usage:
    tools/feature_candidate_audit.py --megu /path/to/megu \
        --datapack-root /path/to/checkout \
        --vanilla-jar /path/to/server.jar \
        --chunk -28 45 --feature trees_jungle [--seed 0] [--dim overworld]

The audit needs a built ``megu`` binary (it shells out to
``--export-anvil-window``); it performs no cargo invocation and boots no
server. It reads the datapack tree under ``--datapack-root`` exactly as the
binary does.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

M64 = (1 << 64) - 1


def u64(v):
    return v & M64


def s64(v):
    v &= M64
    return v - (1 << 64) if v >= (1 << 63) else v


def rotl(x, k):
    return u64((x << k) | (x >> (64 - k)))


def stafford13(z):
    z = u64(z)
    z = u64((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9)
    z = u64((z ^ (z >> 27)) * 0x94D049BB133111EB)
    return z ^ (z >> 31)


class Xor:
    """Vanilla ``dzz``/``dzy`` xoroshiro128++ wrapped by ``dzx`` WorldgenRandom."""

    def __init__(self, seed):
        l = u64(seed ^ 0x6A09E667F3BCC909)
        m = u64(l + 0x9E3779B97F4A7C15)
        self.s0 = stafford13(l)
        self.s1 = stafford13(m)
        if (self.s0 | self.s1) == 0:
            self.s0, self.s1 = 0x9E3779B97F4A7C15, 0x6A09E667F3BCC909

    def next_long_raw(self):
        s0, s1 = self.s0, self.s1
        res = u64(rotl(u64(s0 + s1), 17) + s0)
        s1 = u64(s1 ^ s0)
        self.s0 = u64(rotl(s0, 49) ^ s1 ^ u64(s1 << 21))
        self.s1 = rotl(s1, 28)
        return res

    def next(self, bits):
        return self.next_long_raw() >> (64 - bits)

    def next_i64_legacy(self):
        # ``dyn.g()``: ``(nextInt() << 32) + nextInt()`` where each ``next(32)``
        # is sign-extended to a 64-bit int before combining.
        def sext32(v):
            v &= 0xFFFFFFFF
            return v - (1 << 32) if v >= (1 << 31) else v

        hi = self.next(32)
        lo = self.next(32)
        return u64(s64(sext32(hi) << 32) + sext32(lo))

    def next_int(self, bound):
        if bound <= 0:
            raise ValueError("bound must be positive")
        if bound & (bound - 1) == 0:
            return s64((bound * self.next(31)) >> 31) & M64
        while True:
            i = self.next(31)
            j = i % bound
            if s64(i) - j + (bound - 1) >= 0:
                return j

    def next_float(self):
        return self.next(24) * (1.0 / 16777216.0)

    def next_double(self):
        # dyn.h(): two next(26)/next(27) combined; only used by float providers
        # we do not replay here, kept for completeness.
        return (self.next(26) * (1 << 27) + self.next(27)) * (1.0 / 9007199254740992.0)


def population_seed(seed, bx, bz):
    """``dzx.a(seed,bx,bz)`` — the per-chunk population/decoration seed.

    Vanilla builds a ``RandomSource`` from ``seed``, draws two legacy
    ``nextLong``s (``l``, ``m``), forces both odd, and returns
    ``bx*l + bz*m ^ seed``. Verified against ``tests/data/random_next_int_1211.tsv``.
    """
    r = Xor(seed)
    l = r.next_i64_legacy() | 1
    m = r.next_i64_legacy() | 1
    return u64(s64(bx) * s64(l) + s64(bz) * s64(m)) ^ u64(seed)


def feature_seed(pop, index, step):
    """``dzx.b(pop,index,step)`` = pop + index + 10000*step."""
    return u64(pop + index + 10000 * step)


def ip_get_const(ip):
    """Resolve a *constant* int provider to its int, else None.

    Handles ``{"type":"constant","value":N}`` and a bare JSON number.
    """
    if isinstance(ip, dict):
        t = ip.get("type", "")
        t = t.split(":", 1)[-1]
        if t == "constant":
            v = ip.get("value")
            return int(v) if isinstance(v, (int, float)) else None
        return None
    if isinstance(ip, (int, float)) and float(ip).is_integer():
        return int(ip)
    return None


def ip_get(ip, rng):
    """Sample an int provider, replaying vanilla's draw order.

    Supports the providers the overworld/nether vegetation counts use:
    ``constant``, ``uniform`` (nextInt(max-min+1)+min), ``weighted_list``
    (nextInt(total) then subtract weights). Anything else raises so the
    caller reports ``unavailable`` rather than silently mis-replaying.
    """
    if isinstance(ip, dict):
        t = ip.get("type", "").split(":", 1)[-1]
        if t == "constant":
            return int(ip.get("value"))
        if t == "uniform":
            lo = int(ip.get("min_inclusive", ip.get("min", 0)))
            hi = int(ip.get("max_inclusive", ip.get("max", 0)))
            if hi < lo:
                lo, hi = hi, lo
            return lo + rng.next_int(hi - lo + 1)
        if t == "weighted_list":
            dist = ip.get("distribution", [])
            total = sum(max(0, int(e.get("weight", 1))) for e in dist)
            if total <= 0:
                return int(dist[0].get("data", 0)) if dist else 0
            roll = rng.next_int(total)
            for e in dist:
                roll -= max(0, int(e.get("weight", 1)))
                if roll < 0:
                    return int(e.get("data", 0))
            return int(dist[-1].get("data", 0))
        raise ValueError(f"unsupported int provider {t}")
    if isinstance(ip, (int, float)) and float(ip).is_integer():
        return int(ip)
    raise ValueError("unparseable int provider")


def replay_candidates(seed, cx, cz, step, index, bx, bz, placements):
    """Replay the modifier stage for a placed feature.

    Only the modifiers that consume RNG and produce in-chunk candidates are
    modelled: ``count`` (any int provider -> only constant supported), then
    ``in_square`` (nextInt(16) x/z per candidate). Other draw-free filters
    (biome, heightmap, surface_water_depth) do not move the stream; draw
    modifiers we cannot model (rarity, random_offset, ...) abort the replay.

    Returns (candidates, status). candidates are (x, z) block coords.
    """
    # Resolve the placed feature's config + placement list.
    pf = placements.get("feature")
    mods = placements.get("placement", [])
    if pf is None:
        return [], "unavailable:no-configured-feature"

    # Walk the modifier list; model count -> in_square. Any other draw
    # modifier makes the replay unsound -> report unavailable.
    count_ip = None
    in_square = False
    saw_count = False
    for m in mods:
        t = m.get("type", "")
        t = t.split(":", 1)[-1]
        if t == "count":
            count_ip = m.get("count")
            saw_count = True
        elif t == "count_on_every_layer":
            return [], "unavailable:count_on_every_layer"
        elif t == "in_square":
            in_square = True
        elif t in ("biome", "heightmap", "surface_water_depth_filter",
                   "surface_relative_threshold", "height_range",
                   "environment_scan", "fixed_placement"):
            continue  # draw-free for stream purposes
        else:
            return [], f"unavailable:modifier:{t}"

    if not in_square:
        return [], "unavailable:no-in_square"

    pop = population_seed(seed, bx, bz)
    rng = Xor(feature_seed(pop, index, step))

    # A ``count`` modifier repeats the downstream stream ``count`` times; with
    # no count modifier the placement yields a single candidate.
    try:
        n = ip_get(count_ip, rng) if saw_count else 1
    except (ValueError, KeyError, TypeError) as exc:
        return [], f"unavailable:count-provider:{exc}"

    candidates = []
    for _ in range(n):
        dx = rng.next_int(16)
        dz = rng.next_int(16)
        candidates.append((bx + dx, bz + dz))
    # UNSOUND for count > 1 when the configured feature consumes RNG: vanilla
    # interleaves each candidate's in_square draws with the previous
    # candidate's feature execution (see the module docstring correction).
    # The positions below are only vanilla-correct for the first candidate.
    if len(candidates) > 1:
        return candidates, "unsound:positions-after-candidate-0-not-replayable"
    return candidates, "ok"


def load_json(path):
    with open(path) as f:
        return json.load(f)


def find_placed_feature(dp_root, dim, name):
    """Locate a placed_feature JSON under the datapack tree."""
    base = Path(dp_root) / "datapacks" / "vanilla" / "data" / "minecraft" / "worldgen" / "placed_feature"
    p = base / f"{name}.json"
    if p.exists():
        return load_json(p)
    # Some dims namespace differently; fall back to a recursive search.
    for q in Path(dp_root).rglob(f"placed_feature/{name}.json"):
        return load_json(q)
    return None


def megu_candidates(megu, dp_root, jar, dim, cx, cz, seed, feature):
    """Run megu export with candidate tracing; return ordered (x,z) list.

    ``INSQ_TRACE`` fires for every ``in_square`` candidate landing in the
    traced chunk, across *all* features, so the raw lines must be scoped to
    the target feature's ``SATTEMPT .. TRACE`` window — that window is the
    only place its own modifier stream runs.
    """
    env = dict(os.environ)
    env["MEGU_SEED"] = str(seed)
    env["INSQ_TRACE"] = f"{cx},{cz}"
    env["FEATURE_ATTEMPT_TRACE"] = "1"
    if jar:
        env["MEGU_VANILLA_JAR"] = str(jar)
    with tempfile.TemporaryDirectory(dir="/data/tmp") as td:
        out = Path(td) / "w"
        cmd = [str(megu), "--export-anvil-window", dim, str(cx), str(cz), "1", str(out)]
        proc = subprocess.run(cmd, cwd=dp_root, env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True, timeout=600)
        log = proc.stderr + "\n" + proc.stdout
        lines = log.splitlines()
        # Locate the SATTEMPT for this feature in this chunk, then collect
        # INSQ lines until the feature's TRACE line closes the window.
        feat_name = feature if ":" in feature else f"minecraft:{feature}"
        start = None
        for i, line in enumerate(lines):
            if line.startswith("SATTEMPT ") and line.split()[1] == feat_name \
                    and line.split()[2:4] == [str(cx), str(cz)]:
                start = i
                break
        if start is None:
            return [], log
        pts = []
        for line in lines[start + 1:]:
            if line.startswith("TRACE ") or line.startswith("SATTEMPT "):
                break
            if line.startswith("INSQ "):
                _, x, z = line.split()[:3]
                pts.append((int(x), int(z)))
        return pts, log


def step_index_for_feature(order_path, dim, feature):
    """Return (step, per_step_index) for a placed feature in feature_order json.

    ``feature_order_1211.json`` stores ``steps`` as a list of feature-name
    lists: ``steps[step][index]`` is the placed feature's name. Vanilla's
    ``dzx.b`` index argument is that per-step position.
    """
    d = load_json(order_path)
    dimkey = {"overworld": "overworld", "nether": "nether", "end": "end"}.get(dim, dim)
    steps = d.get(dimkey, {}).get("steps", [])
    for step_i, feats in enumerate(steps):
        names = []
        if isinstance(feats, list):
            for f in feats:
                if isinstance(f, str):
                    names.append(f)
                elif isinstance(f, dict):
                    names.append(f.get("feature", f.get("name", "")))
        elif isinstance(feats, dict):
            names = feats.get("features", [])
        for i, name in enumerate(names):
            if name == feature or name.endswith(":" + feature):
                return step_i, i
    return None, None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--megu", required=True)
    ap.add_argument("--datapack-root", required=True)
    ap.add_argument("--vanilla-jar", default=None)
    ap.add_argument("--order", default="assets/feature_order_1211.json")
    ap.add_argument("--chunk", nargs=2, type=int, required=True)
    ap.add_argument("--feature", required=True)
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--dim", default="overworld")
    args = ap.parse_args()

    cx, cz = args.chunk
    bx, bz = cx * 16, cz * 16
    dp_root = Path(args.datapack_root)
    order_path = dp_root / args.order

    step, index = step_index_for_feature(order_path, args.dim, args.feature)
    if step is None:
        print(json.dumps({"status": "unavailable", "reason": "feature-not-in-order"}))
        return 2

    pf = find_placed_feature(dp_root, args.dim, args.feature)
    if pf is None:
        print(json.dumps({"status": "unavailable", "reason": "no-placed-feature-json"}))
        return 2

    vanilla, status = replay_candidates(args.seed, cx, cz, step, index, bx, bz, pf)

    megu_bin = getattr(args, "megu")
    megu_pts, log = megu_candidates(megu_bin, dp_root, args.vanilla_jar,
                                    args.dim, cx, cz, args.seed, args.feature)

    # Classify.
    n_v, n_m = len(vanilla), len(megu_pts)
    first_diff = None
    for i in range(min(n_v, n_m)):
        if vanilla[i] != megu_pts[i]:
            first_diff = i
            break

    if status != "ok":
        verdict = "unavailable"
        reason = status
    elif n_v == 0 and n_m == 0:
        verdict, reason = "match", "no-candidates"
    elif n_v != n_m:
        verdict, reason = "count", f"vanilla={n_v} megu={n_m}"
    elif first_diff is None:
        verdict, reason = "match", f"{n_v} candidates identical"
    else:
        verdict = "desync"
        reason = (f"first divergence at candidate {first_diff}: "
                  f"vanilla={vanilla[first_diff]} megu={megu_pts[first_diff]} "
                  f"(configured feature consumed a different draw count)")

    print(json.dumps({
        "status": verdict, "reason": reason,
        "chunk": [cx, cz], "feature": args.feature,
        "step": step, "index": index, "seed": args.seed,
        "vanilla_candidates": n_v, "megu_candidates": n_m,
        "first_divergence": first_diff,
        "vanilla_head": vanilla[:8], "megu_head": megu_pts[:8],
    }, indent=2))
    return 0 if verdict == "match" else 1


if __name__ == "__main__":
    sys.exit(main())
