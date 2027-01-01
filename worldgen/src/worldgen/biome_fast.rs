// SPDX-License-Identifier: LGPL-3.0-or-later

//! Data-driven depth-sliced `Climate.RTree` column acceleration (100% bit-exact 0-diff).
//!
//! In Vanilla 1.21.1, a chunk's 16 horizontal quart columns `(lqx, lqz)` each evaluate
//! 96 vertical quarts (`y = -64..319`) whose 5 horizontal climate coordinates
//! `(temperature, humidity, continentalness, erosion, weirdness)` are identical across Y;
//! only `depth` (`dim 4`) varies. Moreover, Overworld's 7,593-leaf R-tree has only 4 distinct
//! leaf `depth` spans (`[0,0]`, `[2000,9000]`, `[10000,10000]`, `[11000,11000]`) and Nether
//! has 1 (`[0,0]`).
//!
//! Partitioning the R-tree once at load time by distinct leaf `bounds[4]` spans (preserving
//! exact DFS preorder `rank` for tie-breaking) reduces `build_section_biomes` from 1,536
//! full 6D R-tree searches per chunk to `16 * K` 5D searches (where `K=4` in Overworld,
//! with two of the four slices having only 2 leaves and 1 leaf!). Every vertical quart then
//! resolves in `K` integer adds + 1 incumbent `ps_dist` check, preserving exact Vanilla
//! `Climate.RTree.search` incumbent & array-order tie-breaking.

use super::{dim_dist_sq, ps_dist, BTNode, BT};

/// Maximum distinct `bounds[4]` depth spans eligible for depth-sliced column acceleration.
const MAX_DEPTH_SLICES: usize = 8;

#[derive(Debug, Clone)]
struct SliceNode {
    bounds: [[i32; 2]; 7],
    /// For internal nodes: first child index in `DepthSlice::nodes`.
    /// For leaves (`child_len == 0`): biome leaf id (`u16`).
    child_start: u32,
    child_len: u16,
    /// Original DFS preorder leaf rank in the full `BT` (for exact tie-breaking across slices).
    leaf_rank: u32,
    off6_sq: i64,
}

impl SliceNode {
    /// 5D + offset squared distance (omits `dim 4` / depth because every leaf in the slice
    /// shares the exact same `bounds[4]`), bounded by `bound`.
    #[inline(always)]
    fn dist5_bounded(&self, t: &[i64; 7], bound: i64) -> i64 {
        let mut sum = dim_dist_sq(self.bounds[0], t[0]);
        if sum >= bound {
            return bound;
        }
        sum += dim_dist_sq(self.bounds[1], t[1]);
        if sum >= bound {
            return bound;
        }
        sum += dim_dist_sq(self.bounds[2], t[2]);
        if sum >= bound {
            return bound;
        }
        sum += dim_dist_sq(self.bounds[3], t[3]);
        if sum >= bound {
            return bound;
        }
        sum += dim_dist_sq(self.bounds[5], t[5]);
        if sum >= bound {
            return bound;
        }
        sum + if t[6] == 0 {
            self.off6_sq
        } else {
            dim_dist_sq(self.bounds[6], t[6])
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct DepthSlice {
    d_span: [i32; 2],
    nodes: Vec<SliceNode>,
}

impl DepthSlice {
    /// Find exact earliest-rank leaf in this slice minimizing 5D + offset distance to `t`.
    #[inline]
    fn search_5d(&self, t: &[i64; 7]) -> Option<(i64, u32, u16, [[i32; 2]; 7])> {
        if self.nodes.is_empty() {
            return None;
        }
        // Returns (best_d5, best_rank, best_leaf, best_bounds)
        let mut best: (i64, u32, u16, [[i32; 2]; 7]) = (i64::MAX, u32::MAX, 0, [[0, 0]; 7]);
        self.search_node_5d(0, t, &mut best);
        if best.0 < i64::MAX {
            Some(best)
        } else {
            None
        }
    }

    fn search_node_5d(&self, idx: usize, t: &[i64; 7], best: &mut (i64, u32, u16, [[i32; 2]; 7])) {
        let node = &self.nodes[idx];
        if node.child_len == 0 {
            let d = node.dist5_bounded(t, best.0);
            if d < best.0 {
                *best = (d, node.leaf_rank, node.child_start as u16, node.bounds);
            }
            return;
        }
        let start = node.child_start as usize;
        let end = start + node.child_len as usize;
        for ci in start..end {
            let child = &self.nodes[ci];
            let d = child.dist5_bounded(t, best.0);
            if d < best.0 {
                if child.child_len == 0 {
                    *best = (d, child.leaf_rank, child.child_start as u16, child.bounds);
                    if d == 0 {
                        return;
                    }
                } else {
                    self.search_node_5d(ci, t, best);
                    if best.0 == 0 {
                        return;
                    }
                }
            }
        }
    }
}

/// Build depth-partitioned pruned subtrees from `BT::nodes` once at load time.
/// Returns `Vec::new()` if the tree has `> MAX_DEPTH_SLICES` distinct depth spans or is empty.
pub(super) fn build_depth_slices(nodes: &[BTNode]) -> Vec<DepthSlice> {
    if nodes.is_empty() {
        return Vec::new();
    }
    // Pass 1: assign exact DFS preorder leaf ranks and collect distinct `bounds[4]` spans.
    let mut ranks = vec![0u32; nodes.len()];
    let mut next_rank = 0u32;
    let mut spans: Vec<[i32; 2]> = Vec::new();
    fn assign_ranks(
        nodes: &[BTNode],
        idx: usize,
        ranks: &mut [u32],
        next_rank: &mut u32,
        spans: &mut Vec<[i32; 2]>,
    ) {
        let n = &nodes[idx];
        if n.child_len == 0 {
            ranks[idx] = *next_rank;
            *next_rank += 1;
            let sp = n.bounds[4];
            if !spans.contains(&sp) {
                spans.push(sp);
            }
            return;
        }
        let start = n.child_start as usize;
        let end = start + n.child_len as usize;
        for ci in start..end {
            assign_ranks(nodes, ci, ranks, next_rank, spans);
        }
    }
    assign_ranks(nodes, 0, &mut ranks, &mut next_rank, &mut spans);
    if spans.is_empty() || spans.len() > MAX_DEPTH_SLICES {
        return Vec::new();
    }

    // Pass 2: for each distinct depth span, build a pruned contiguous-children subtree
    // preserving exact DFS preorder and recomputing tight bounding boxes.
    let mut out = Vec::with_capacity(spans.len());
    for d_span in spans {
        let mut keep = vec![false; nodes.len()];
        fn mark_keep(nodes: &[BTNode], idx: usize, d_span: [i32; 2], keep: &mut [bool]) -> bool {
            let n = &nodes[idx];
            if n.child_len == 0 {
                let ok = n.bounds[4] == d_span;
                keep[idx] = ok;
                return ok;
            }
            let start = n.child_start as usize;
            let end = start + n.child_len as usize;
            let mut any = false;
            for ci in start..end {
                if mark_keep(nodes, ci, d_span, keep) {
                    any = true;
                }
            }
            keep[idx] = any;
            any
        }
        if !mark_keep(nodes, 0, d_span, &mut keep) {
            continue;
        }

        // Flatten surviving nodes breadth-first / slot-allocated so every node's children stay contiguous.
        let mut s_nodes: Vec<SliceNode> = Vec::new();
        fn emit_subtree(
            orig: &[BTNode],
            ranks: &[u32],
            keep: &[bool],
            orig_idx: usize,
            dst_idx: usize,
            out: &mut Vec<SliceNode>,
        ) -> [[i32; 2]; 7] {
            let n = &orig[orig_idx];
            if n.child_len == 0 {
                out[dst_idx] = SliceNode {
                    bounds: n.bounds,
                    child_start: n.child_start,
                    child_len: 0,
                    leaf_rank: ranks[orig_idx],
                    off6_sq: n.off6_sq,
                };
                return n.bounds;
            }
            let start = n.child_start as usize;
            let end = start + n.child_len as usize;
            let mut kept_children: Vec<usize> = Vec::new();
            for ci in start..end {
                if keep[ci] {
                    kept_children.push(ci);
                }
            }
            // Collapse single-child internal wrappers directly to keep depth minimal.
            if kept_children.len() == 1 {
                return emit_subtree(orig, ranks, keep, kept_children[0], dst_idx, out);
            }
            let child_start = out.len() as u32;
            let child_len = kept_children.len() as u16;
            for _ in 0..kept_children.len() {
                out.push(SliceNode {
                    bounds: [[0, 0]; 7],
                    child_start: 0,
                    child_len: 0,
                    leaf_rank: 0,
                    off6_sq: 0,
                });
            }
            let mut lo = [i32::MAX; 7];
            let mut hi = [i32::MIN; 7];
            for (k, &ci) in kept_children.iter().enumerate() {
                let cb = emit_subtree(orig, ranks, keep, ci, child_start as usize + k, out);
                for d in 0..7 {
                    lo[d] = lo[d].min(cb[d][0]);
                    hi[d] = hi[d].max(cb[d][1]);
                }
            }
            let bounds = std::array::from_fn(|d| [lo[d], hi[d]]);
            let dd = if 0 < bounds[6][0] as i64 {
                bounds[6][0] as i64
            } else if 0 > bounds[6][1] as i64 {
                -(bounds[6][1] as i64)
            } else {
                0
            };
            out[dst_idx] = SliceNode {
                bounds,
                child_start,
                child_len,
                leaf_rank: u32::MAX,
                off6_sq: dd * dd,
            };
            bounds
        }
        s_nodes.push(SliceNode {
            bounds: [[0, 0]; 7],
            child_start: 0,
            child_len: 0,
            leaf_rank: 0,
            off6_sq: 0,
        });
        emit_subtree(nodes, &ranks, &keep, 0, 0, &mut s_nodes);
        out.push(DepthSlice {
            d_span,
            nodes: s_nodes,
        });
    }
    out
}

#[derive(Clone, Copy)]
struct SliceWinner {
    d_5d: i64,
    d_span: [i32; 2],
    rank: u32,
    leaf: u16,
    bounds: [[i32; 2]; 7],
}

#[derive(Clone, Copy)]
struct ColSliceCache {
    len: u8,
    winners: [SliceWinner; MAX_DEPTH_SLICES],
}

impl ColSliceCache {
    const EMPTY: Self = Self {
        len: 0,
        winners: [SliceWinner {
            d_5d: i64::MAX,
            d_span: [0, 0],
            rank: u32::MAX,
            leaf: 0,
            bounds: [[0, 0]; 7],
        }; MAX_DEPTH_SLICES],
    };
}

pub(super) struct DepthBoundColCache {
    cols: [[Option<ColSliceCache>; 4]; 4],
}

impl DepthBoundColCache {
    #[inline]
    pub(super) fn new() -> Self {
        Self {
            cols: [[None; 4]; 4],
        }
    }

    #[inline]
    pub(super) fn search_exact(
        &mut self,
        tree: &BT,
        cx4: usize,
        cz4: usize,
        target: &[i64; 7],
        last: &mut Option<(u16, [[i32; 2]; 7])>,
    ) -> u16 {
        if !tree.depth_slices.is_empty() {
            let cached = *self.cols[cx4][cz4].get_or_insert_with(|| {
                let mut cc = ColSliceCache::EMPTY;
                for slice in &tree.depth_slices {
                    if let Some((d_5d, rank, leaf, bounds)) = slice.search_5d(target) {
                        let idx = cc.len as usize;
                        cc.winners[idx] = SliceWinner {
                            d_5d,
                            d_span: slice.d_span,
                            rank,
                            leaf,
                            bounds,
                        };
                        cc.len += 1;
                    }
                }
                cc
            });
            if cached.len > 0 {
                let depth = target[4];
                let mut best_d = i64::MAX;
                let mut best_rank = u32::MAX;
                let mut best_idx = 0usize;
                for i in 0..cached.len as usize {
                    let w = &cached.winners[i];
                    let d = w.d_5d + dim_dist_sq(w.d_span, depth);
                    if d < best_d || (d == best_d && w.rank < best_rank) {
                        best_d = d;
                        best_rank = w.rank;
                        best_idx = i;
                    }
                }
                let d_last = last.as_ref().map_or(i64::MAX, |(_, b)| ps_dist(b, target));
                if d_last <= best_d {
                    return last.unwrap().0;
                }
                let win = &cached.winners[best_idx];
                *last = Some((win.leaf, win.bounds));
                return win.leaf;
            }
        }
        let mut best = last
            .as_ref()
            .map_or((i64::MAX, 0), |(id, bounds)| (ps_dist(bounds, target), *id));
        if let Some(bounds) = tree.search(target, &mut best) {
            *last = Some((best.1, *bounds));
        }
        best.1
    }
}
