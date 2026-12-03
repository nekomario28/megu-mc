#!/usr/bin/env python3
"""Classify every `*_leaves[distance=...]` mismatch between two Anvil captures.

    tools/leaf_distance_mismatch_probe.py --native /data/m2/native --megu /data/m2/megu-v3 \
        [--seed 0:0,2 --seed 9223372036854775807:1,0] [--walk-sample seed:cx,cz]

The M2 overworld comparison carries ~1,300 leaf cells whose *only* differing
property is `distance`. Three questions decide which layer owns that:

1. Is the cell adjacent to a log? A leaf touching `#minecraft:logs` settles at 1
   in a faithful `TreeFeature.updateLeaves` walk unless the walk never reached it.
2. Is the value *tight* (`d == min(neighbour)+1`), *improvable* (a neighbour offers
   a shorter path) or *orphan* (no neighbour at `d-1`)? Native's saved field is the
   pre-tick walk output, so it is tight wherever the walk reached the cell; a cell
   that is tight in the reference and improvable in the port is a relaxation the
   port's walk did not perform.
3. Does re-running the walk (`--walk-sample`) over the *reference* scene reproduce
   the reference value or the port's? If it reproduces the port's, the walk is
   faithful and the input sets/box, not the walk, are the owner.

`--walk-sample` replays `TreeFeature.updateLeaves`' bucket walk (pinned 1.21.1
`edq.a(dcx,ejj,Set,Set,Set)`) over one 6-connected leaf/log component: seven
`HashSet` buckets in table order, `min(getOptionalDistanceAt, depth+1)` enqueue,
`depth = Math.min(depth, nd)` inside the direction loop, write `distance=depth` on
every pop at `depth != 0`. `HashSet` iteration order is the emulated table order
(bin index ascending, insertion order inside a bin, 16 -> 32 at the 13th entry),
which is what `src/generation_leaf_queue.rs` models in Rust.

Why a probe and not a unit test: the claim is about two saved worlds, and the
capture-side facts (`InhabitedTime`, `block_ticks`) that decide "pre-tick or
post-tick" only exist there.

Exit codes: 0 measured (mismatches printed, not fatal), 2 unusable input.
"""
from __future__ import annotations

import argparse
import collections
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import m2_worldgen_parity_proof as proof

DIRS = ((0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0))
LOG_SUFFIXES = ("_log", "_wood", "_stem", "_hyphae")


class ProbeError(Exception):
    pass


def is_log(state: str) -> bool:
    name = state.split("[")[0]
    return name.endswith(LOG_SUFFIXES)


def is_leaf(state: str) -> bool:
    return "distance=" in state


def distance(state: str) -> int:
    return int(state.split("distance=")[1].split(",")[0])


def leaf_name(state: str) -> str:
    return state.split("[")[0]


def java_pos_hash(p) -> int:
    """`Vec3i.hashCode`: `(y + z * 31) * 31 + x`, then `HashMap.hash`'s spread."""
    h = ((p[1] + p[2] * 31) * 31 + p[0]) & 0xFFFFFFFF
    return (h ^ (h >> 16)) & 0xFFFFFFFF


class JavaSet:
    """`java.util.HashSet<BlockPos>` iteration order, as far as the tree walk observes it.

    Bin index ascending; insertion order inside a bin; a resize splits each bin in
    order (lo half kept at its index, hi half at index + oldCapacity), which is what
    `HashMap.resize` does for a non-tree bin. Tree bins need >= 9 entries in one bin
    and capacity >= 64; `src/generation_leaf_queue.rs` models those cases and
    asserts instead of guessing when a tie cannot be replayed.
    """

    def __init__(self) -> None:
        self.cap = 16
        self.n = 0
        self.bins: list[list] = [[] for _ in range(16)]
        self.have: set = set()

    def add(self, p) -> None:
        if p in self.have:
            return
        self.bins[java_pos_hash(p) & (self.cap - 1)].append(p)
        self.have.add(p)
        self.n += 1
        if self.n > self.cap * 3 // 4:
            self._grow()

    def _grow(self) -> None:
        old, self.cap = self.bins, self.cap * 2
        self.bins = [[] for _ in range(self.cap)]
        self.have = set()
        for b in old:
            for p in b:
                self.bins[java_pos_hash(p) & (self.cap - 1)].append(p)
                self.have.add(p)

    def pop(self):
        for i in range(self.cap):
            if self.bins[i]:
                p = self.bins[i].pop(0)
                self.have.discard(p)
                self.n -= 1
                return p
        return None

    def __bool__(self) -> bool:
        return self.n > 0

    def order(self):
        return [p for b in self.bins for p in b]


def blocked_at(state: str) -> bool:
    """A cell the walk may look *through*: `getOptionalDistanceAt` is present but the
    cell is not a leaf, so it is prefilled (roots/decorations) rather than written."""
    return not is_leaf(state)


def cell_getter(chunk):
    min_y = chunk["min_y"]

    def get(x, y, z):
        index = ((y - min_y) // 16) * 4096 + ((y - min_y) % 16) * 256 + (z % 16) * 16 + (x % 16)
        return chunk["cells"][index]

    return get


def classify(get, p) -> str:
    d = distance(get(*p))
    best = 99
    lowest = 99
    for dx, dy, dz in DIRS:
        s = get(p[0] + dx, p[1] + dy, p[2] + dz)
        if is_log(s):
            v = 0
        elif is_leaf(s):
            v = distance(s)
        else:
            v = 99
        lowest = min(lowest, v)
        best = min(best, v + 1)
    if d == best:
        return "tight"
    if d > best:
        return "improvable"
    return "bridge" if lowest == d - 1 else "orphan"


def walk(get, logs, leaves, box):
    """One `TreeFeature.updateLeaves` pass over `box`; returns the resulting field."""
    state = {p: 7 for p in leaves}
    log_set = set(logs)
    buckets = [JavaSet() for _ in range(7)]
    shape = set()
    seed = JavaSet()
    for p in logs:
        seed.add(p)
    for p in seed.order():
        buckets[0].add(p)
    depth = 0
    guard = 0
    while depth < 7:
        while depth < 7 and not buckets[depth]:
            depth += 1
        if depth >= 7:
            break
        p = buckets[depth].pop()
        guard += 1
        if guard > 4_000_000:
            raise ProbeError("walk did not terminate")
        if not inside(box, p):
            continue
        if depth != 0:
            state[p] = depth
        shape.add(p)
        for dx, dy, dz in DIRS:
            n = (p[0] + dx, p[1] + dy, p[2] + dz)
            if not inside(box, n) or n in shape:
                continue
            if n in log_set:
                od = 0
            elif n in state:
                od = state[n]
            else:
                continue
            nd = min(od, depth + 1)
            if nd < 7:
                buckets[nd].add(n)
                depth = min(depth, nd)
    return state


def inside(box, p) -> bool:
    return (box[0] <= p[0] <= box[1] and box[2] <= p[1] <= box[3]
            and box[4] <= p[2] <= box[5])


def components(get, box, y_lo, y_hi):
    """6-connected leaf/log components fully inside `box`, with their bounding box."""
    seen = set()
    out = []
    for x in range(box[0], box[1] + 1):
        for z in range(box[2], box[3] + 1):
            for y in range(y_lo, y_hi):
                p = (x, y, z)
                if p in seen or not (is_log(get(*p)) or is_leaf(get(*p))):
                    continue
                seen.add(p)
                stack, comp = [p], [p]
                while stack:
                    u = stack.pop()
                    for dx, dy, dz in DIRS:
                        n = (u[0] + dx, u[1] + dy, u[2] + dz)
                        if n in seen or not inside(box, n):
                            continue
                        s = get(*n)
                        if is_log(s) or is_leaf(s):
                            seen.add(n)
                            comp.append(n)
                            stack.append(n)
                out.append(comp)
    return out


def chunk_ids(world):
    region = Path(world) / "region"
    if not region.is_dir():
        raise ProbeError(f"{world} has no region/ directory")
    ids = []
    for f in sorted(region.glob("*.mca")):
        parts = f.name.split(".")
        if len(parts) < 4:
            continue
        rx, rz = int(parts[1]), int(parts[2])
        for i in range(32):
            for j in range(32):
                ids.append((rx * 32 + i, rz * 32 + j))
    return ids


def load(world, cx, cz, cache):
    return proof.load_chunk(world, cx, cz, cache)


def parse_seeds(values, native_root, megu_root):
    """`--seed 0:0,2` limits both captures to one seed directory and chunk."""
    if not values:
        seeds = sorted({p.name for p in Path(native_root).iterdir() if p.is_dir()})
        return [(s, None) for s in seeds]
    out = []
    for raw in values:
        name, _, chunk = raw.partition(":")
        seed = name if name.startswith("seed") else f"seed{name}"
        where = None
        if chunk:
            cx, cz = chunk.split(",")
            where = (int(cx), int(cz))
        out.append((seed, where))
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--native", required=True)
    ap.add_argument("--megu", required=True)
    ap.add_argument("--dimension", default="minecraft:overworld")
    ap.add_argument("--seed", action="append", default=[], help="seed[:cx,cz]")
    ap.add_argument("--walk-sample", default=None, help="seed:cx,cz — replay the walk there")
    ap.add_argument("--max-print", type=int, default=12)
    args = ap.parse_args()

    pairs = collections.Counter()
    total = collections.Counter()
    seeds = parse_seeds(args.seed, args.native, args.megu)
    if not seeds:
        raise ProbeError(f"no seed directories under {args.native}")
    for seed, only in seeds:
        nw = proof.dimension_world(str(Path(args.native) / seed), args.dimension)
        mw = proof.dimension_world(str(Path(args.megu) / seed), args.dimension)
        ncache, mcache = {}, {}
        for cx, cz in chunk_ids(nw):
            if only is not None and (cx, cz) != only:
                continue
            try:
                a = load(nw, cx, cz, ncache)
                b = load(mw, cx, cz, mcache)
            except proof.ProofError:
                # A chunk the capture did not save on either side is not a finding.
                continue
            ga, gb = cell_getter(a), cell_getter(b)
            for k, (sa, sb) in enumerate(zip(a["cells"], b["cells"])):
                if not is_leaf(sa):
                    continue
                y = a["min_y"] + (k // 4096) * 16 + ((k % 4096) // 256)
                z = (k % 256) // 16
                x = k % 16
                total["leaf_cells"] += 1
                p = (x, y, z)
                log_adj = any(is_log(ga(p[0] + d[0], p[1] + d[1], p[2] + d[2])) for d in DIRS)
                if log_adj:
                    total["log_adjacent"] += 1
                    if distance(sa) == 1:
                        total["native_at_1"] += 1
                    if is_leaf(sb) and distance(sb) == 1:
                        total["megu_at_1"] += 1
                if sa == sb:
                    continue
                if is_leaf(sb) and leaf_name(sa) == leaf_name(sb):
                    pairs[("same name", distance(sa) - distance(sb))] += 1
                    cls = (classify(ga, p), classify(gb, p) if is_leaf(gb(*p)) else "?")
                    pairs[("class", cls)] += 1
                else:
                    pairs[("other", leaf_name(sa) if is_leaf(sb) else "block")] += 1
                if total["printed"] < args.max_print:
                    total["printed"] += 1
                    print(f"  {seed} ({cx},{cz}) {p} native={sa} megu={sb}")
            print(f"{seed} ({cx},{cz}): {dict(total)}")

    print("\nsummary")
    print(f"  leaf cells                 {total['leaf_cells']}")
    print(f"  log-adjacent leaves        {total['log_adjacent']}"
          f"  (native at 1: {total['native_at_1']}, megu at 1: {total['megu_at_1']})")
    for key in sorted(k for k in pairs if k[0] in ("same name", "class")):
        print(f"  {key[0]:9s} {key[1]!s:28s} {pairs[key]}")

    if args.walk_sample:
        seed, _, chunk = args.walk_sample.partition(":")
        if not seed.startswith("seed"):
            seed = f"seed{seed}"
        cx, cz = (int(v) for v in chunk.split(","))
        nw = proof.dimension_world(str(Path(args.native) / seed), args.dimension)
        mw = proof.dimension_world(str(Path(args.megu) / seed), args.dimension)
        a = load(nw, cx, cz, {})
        b = load(mw, cx, cz, {})
        ga, gb = cell_getter(a), cell_getter(b)
        box = (0, 15, 0, 15)
        print(f"\nwalk sample {seed} ({cx},{cz}): replaying updateLeaves per component")
        flat = 0
        for comp in components(ga, box, a["min_y"], a["min_y"] + a["height"]):
            xs = [p[0] for p in comp]
            ys = [p[1] for p in comp]
            zs = [p[2] for p in comp]
            full = (min(xs), max(xs), min(ys), max(ys), min(zs), max(zs))
            others = [p for p in comp if not inside(full, p)]
            if others:
                continue
            logs = [p for p in comp if is_log(ga(*p))]
            leaves = [p for p in comp if is_leaf(ga(*p))]
            if len(logs) < 2 or len(leaves) < 6:
                continue
            field = walk(ga, logs, leaves, full)
            nat = sum(1 for p in leaves if field[p] == distance(ga(*p)))
            meg = sum(1 for p in leaves if is_leaf(gb(*p)) and field[p] == distance(gb(*p)))
            flat += 1
            print(f"  box={full} logs={len(logs)} leaves={len(leaves)}"
                  f" walk==native {nat}/{len(leaves)} walk==megu {meg}/{len(leaves)}")
        if not flat:
            print("  (no component with >=2 logs and >=6 leaves fully inside the chunk)")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except ProbeError as error:
        print(f"leaf probe: {error}", file=sys.stderr)
        sys.exit(2)
