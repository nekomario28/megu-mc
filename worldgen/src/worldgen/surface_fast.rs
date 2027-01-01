// SPDX-License-Identifier: LGPL-3.0-or-later

//! Data-driven per-biome compiled flat `SurfaceRules` engine.
//!
//! At `GenData` load time, specializes the loaded `surface_rule` AST once per
//! biome leaf (`0..biome_count.min(128)` + out-of-range fallback) into a tiny
//! contiguous linear bytecode slice (`Box<[SurfOp]>`):
//!
//! - Statically folds `Cond::Biome(mask)`, `Cond::Prelim = true` (guaranteed
//!   inside `scan_surface_column_lazy_into`), `Cond::False`, and `Cond::Not`.
//! - Prunes dead `Cond` wrappers whose specialized bodies become empty.
//! - Truncates unreachable siblings after unconditional `Rule::Block`.
//! - Pre-resolves `YA::get(min_y, top)` anchors into plain `i32` immediates.
//! - Fuses `Rule::Cond(Cond::VGrad, Rule::Block)` into a single `VGradBlock` op.
//!
//! All content is derived purely from the loaded datapack AST; zero hardcoded
//! biome names or block states exist here.

use super::{Cond, Gen, LazySdb, Lcg, Rule, SC, Split, hash_block_pos, lmap};

#[derive(Clone, Copy)]
enum FastCond {
    NoiseTh {
        cid: u16,
        ni: u16,
        is3d: bool,
        lo: f64,
        hi: f64,
    },
    VGrad {
        ta: i32,
        fa: i32,
        legacy_seed: u64,
        sp: Split,
    },
    YAbove {
        anchor: i32,
        mult: i32,
        sd: bool,
    },
    Water {
        off: i32,
        mult: i32,
        sd: bool,
    },
    Steep,
    Temperature,
    Hole,
    StoneD {
        off: i32,
        sdep: bool,
        sec: i32,
        ceil: bool,
    },
}

#[derive(Clone)]
enum SurfOp {
    RetBlock(u32),
    RetBandlands,
    OreVein {
        density: usize,
        rich: usize,
        gap: usize,
        ore: u32,
        raw: u32,
        fill: u32,
        rawc: f32,
        ymin: i32,
        ymax: i32,
    },
    VGradBlock {
        ta: i32,
        fa: i32,
        legacy_seed: u64,
        sp: Split,
        st: u32,
    },
    JumpIfFalse {
        cond: FastCond,
        neg: bool,
        skip_to: u16,
    },
}

#[derive(Clone)]
pub(super) struct CompiledSurfaceRules {
    root: usize,
    prelim_by_leaf: Box<[Box<[SurfOp]>]>,
    prelim_fallback: Box<[SurfOp]>,
}

enum ResolvedCond {
    Static(bool),
    Dynamic(FastCond, bool),
}

fn resolve_cond(
    cid: usize,
    conds: &[Cond],
    leaf: Option<u16>,
    prelim_known: bool,
    min_y: i32,
    top: i32,
) -> Option<ResolvedCond> {
    let mut cur = cid;
    let mut neg = false;
    let mut depth = 0usize;
    loop {
        depth += 1;
        if depth > 64 {
            return None;
        }
        match *conds.get(cur)? {
            Cond::False => return Some(ResolvedCond::Static(neg)),
            Cond::Prelim if prelim_known => return Some(ResolvedCond::Static(!neg)),
            Cond::Prelim => return None,
            Cond::Biome(mask) => {
                let matched = leaf.is_some_and(|l| usize::from(l) < 128 && ((mask >> l) & 1) == 1);
                return Some(ResolvedCond::Static(matched ^ neg));
            }
            Cond::Not(inner) => {
                cur = inner;
                neg = !neg;
            }
            Cond::NoiseTh { ni, is3d, lo, hi } => {
                let cid_u16 = u16::try_from(cur).ok()?;
                let ni_u16 = u16::try_from(ni).ok()?;
                return Some(ResolvedCond::Dynamic(
                    FastCond::NoiseTh {
                        cid: cid_u16,
                        ni: ni_u16,
                        is3d,
                        lo,
                        hi,
                    },
                    neg,
                ));
            }
            Cond::VGrad {
                legacy_seed,
                sp,
                t,
                f,
                ..
            } => {
                return Some(ResolvedCond::Dynamic(
                    FastCond::VGrad {
                        ta: t.get(min_y, top),
                        fa: f.get(min_y, top),
                        legacy_seed,
                        sp,
                    },
                    neg,
                ));
            }
            Cond::YAbove { a, mult, sd } => {
                return Some(ResolvedCond::Dynamic(
                    FastCond::YAbove {
                        anchor: a.get(min_y, top),
                        mult,
                        sd,
                    },
                    neg,
                ));
            }
            Cond::Water { off, mult, sd } => {
                return Some(ResolvedCond::Dynamic(FastCond::Water { off, mult, sd }, neg));
            }
            Cond::Steep => return Some(ResolvedCond::Dynamic(FastCond::Steep, neg)),
            Cond::Temperature => return Some(ResolvedCond::Dynamic(FastCond::Temperature, neg)),
            Cond::Hole => return Some(ResolvedCond::Dynamic(FastCond::Hole, neg)),
            Cond::StoneD {
                off,
                sdep,
                sec,
                ceil,
            } => {
                return Some(ResolvedCond::Dynamic(
                    FastCond::StoneD {
                        off,
                        sdep,
                        sec,
                        ceil,
                    },
                    neg,
                ));
            }
        }
    }
}

/// Compile `rid` into `ops`, returning `Some(true)` if execution is guaranteed
/// to return a block (making any subsequent siblings in the enclosing `Seq`
/// unreachable), `Some(false)` otherwise, or `None` on overflow/unsupported.
fn compile_rule_node(
    rid: usize,
    rules: &[Rule],
    conds: &[Cond],
    leaf: Option<u16>,
    prelim_known: bool,
    min_y: i32,
    top: i32,
    ops: &mut Vec<SurfOp>,
) -> Option<bool> {
    match rules.get(rid)? {
        Rule::Block(st) => {
            ops.push(SurfOp::RetBlock(*st));
            Some(true)
        }
        Rule::Bandlands => {
            ops.push(SurfOp::RetBandlands);
            Some(false)
        }
        Rule::OreVein {
            density,
            rich,
            gap,
            ore,
            raw,
            fill,
            rawc,
            ymin,
            ymax,
        } => {
            ops.push(SurfOp::OreVein {
                density: *density,
                rich: *rich,
                gap: *gap,
                ore: *ore,
                raw: *raw,
                fill: *fill,
                rawc: *rawc,
                ymin: *ymin,
                ymax: *ymax,
            });
            Some(false)
        }
        Rule::Seq(children) => {
            for &sub in children.iter() {
                if compile_rule_node(sub, rules, conds, leaf, prelim_known, min_y, top, ops)? {
                    return Some(true);
                }
            }
            Some(false)
        }
        Rule::Cond(ci, ri) => {
            match resolve_cond(*ci, conds, leaf, prelim_known, min_y, top)? {
                ResolvedCond::Static(false) => Some(false),
                ResolvedCond::Static(true) => {
                    compile_rule_node(*ri, rules, conds, leaf, prelim_known, min_y, top, ops)
                }
                ResolvedCond::Dynamic(cond, neg) => {
                    // Fuse `Cond(VGrad, Block)` (bedrock floor / deepslate band).
                    if !neg {
                        if let (
                            FastCond::VGrad {
                                ta,
                                fa,
                                legacy_seed,
                                sp,
                            },
                            Some(Rule::Block(st)),
                        ) = (cond, rules.get(*ri))
                        {
                            ops.push(SurfOp::VGradBlock {
                                ta,
                                fa,
                                legacy_seed,
                                sp,
                                st: *st,
                            });
                            return Some(false);
                        }
                    }
                    let jump_idx = ops.len();
                    ops.push(SurfOp::JumpIfFalse {
                        cond,
                        neg,
                        skip_to: 0,
                    });
                    let _ = compile_rule_node(*ri, rules, conds, leaf, prelim_known, min_y, top, ops)?;
                    if ops.len() == jump_idx + 1 {
                        // Dead wrapper: entire body pruned away for this biome.
                        ops.pop();
                        return Some(false);
                    }
                    let target = u16::try_from(ops.len()).ok()?;
                    if let SurfOp::JumpIfFalse { skip_to, .. } = &mut ops[jump_idx] {
                        *skip_to = target;
                    }
                    Some(false)
                }
            }
        }
    }
}

impl CompiledSurfaceRules {
    pub(super) fn compile(
        rules: &[Rule],
        conds: &[Cond],
        root: usize,
        biome_count: usize,
        min_y: i32,
        height: i32,
    ) -> Option<Self> {
        let top = min_y + height - 1;
        let n_leaves = biome_count.min(128);
        let mut prelim_by_leaf = Vec::with_capacity(n_leaves);
        for leaf in 0..n_leaves {
            let mut ops = Vec::with_capacity(16);
            compile_rule_node(root, rules, conds, Some(leaf as u16), true, min_y, top, &mut ops)?;
            prelim_by_leaf.push(ops.into_boxed_slice());
        }
        let mut fb_ops = Vec::with_capacity(16);
        compile_rule_node(root, rules, conds, None, true, min_y, top, &mut fb_ops)?;
        Some(Self {
            root,
            prelim_by_leaf: prelim_by_leaf.into_boxed_slice(),
            prelim_fallback: fb_ops.into_boxed_slice(),
        })
    }

    #[inline]
    pub(super) fn matches_root(&self, root: usize) -> bool {
        self.root == root
    }

    #[inline]
    fn ops_for_leaf(&self, leaf: u16) -> &[SurfOp] {
        self.prelim_by_leaf
            .get(usize::from(leaf))
            .map(|b| b.as_ref())
            .unwrap_or(&self.prelim_fallback)
    }

    #[inline]
    pub(super) fn eval_prelim(
        &self,
        g: &mut Gen,
        leaf: u16,
        c: &mut SC,
        heightmap: &[i16; 256],
        mut sdb_lazy: Option<&mut LazySdb<'_>>,
    ) -> Option<u32> {
        let ops = self.ops_for_leaf(leaf);
        let mut pc = 0usize;
        let len = ops.len();
        while pc < len {
            match &ops[pc] {
                SurfOp::RetBlock(st) => return Some(*st),
                SurfOp::RetBandlands => {
                    let bands = g.bands.as_ref()?;
                    let ni = g.band_off_ni?;
                    let off = match c.band_off {
                        Some((bx, bz, off)) if bx == c.x && bz == c.z => off,
                        _ => {
                            let off = (g.noises[ni].get(c.x as f64, 0.0, c.z as f64) * 4.0).round()
                                as i32;
                            c.band_off = Some((c.x, c.z, off));
                            off
                        }
                    };
                    return Some(bands[((c.y + off).rem_euclid(192)) as usize]);
                }
                SurfOp::VGradBlock {
                    ta,
                    fa,
                    legacy_seed,
                    sp,
                    st,
                } => {
                    if c.y <= *ta {
                        return Some(*st);
                    }
                    if c.y < *fa {
                        let m = (c.y as f32 - *ta as f32) / (*fa as f32 - *ta as f32) * (0.0 - 1.0)
                            + 1.0;
                        let hit = if g.legacy_random_source {
                            Lcg::new(*legacy_seed ^ hash_block_pos(c.x, c.y, c.z) as u64).next_f32()
                                < m
                        } else {
                            sp.pos(c.x, c.y, c.z).next_f32() < m
                        };
                        if hit {
                            return Some(*st);
                        }
                    }
                    pc += 1;
                }
                SurfOp::JumpIfFalse {
                    cond,
                    neg,
                    skip_to,
                } => {
                    let ok = match *cond {
                        FastCond::StoneD {
                            off,
                            sdep,
                            sec,
                            ceil,
                        } => {
                            let depth = if sdep { c.run_depth } else { 0 };
                            let range = if sec == 0 {
                                0
                            } else {
                                lmap(g.sec_depth(c), -1.0, 1.0, 0.0, sec as f64).trunc() as i32
                            };
                            let limit = 1 + off + depth + range;
                            if ceil {
                                if let Some(lz) = sdb_lazy.as_deref_mut() {
                                    g.sdb_le_limit(c, lz, limit)
                                } else {
                                    c.sdb <= limit
                                }
                            } else {
                                c.sda <= limit
                            }
                        }
                        FastCond::YAbove { anchor, mult, sd } => {
                            c.y + if sd { c.sda } else { 0 } >= anchor + c.run_depth * mult
                        }
                        FastCond::Water { off, mult, sd } => {
                            c.fluid == i32::MIN
                                || c.y + if sd { c.sda } else { 0 }
                                    >= c.fluid + off + c.run_depth * mult
                        }
                        FastCond::NoiseTh {
                            cid,
                            ni,
                            is3d,
                            lo,
                            hi,
                        } => {
                            let cid = usize::from(cid);
                            let ni = usize::from(ni);
                            if !is3d {
                                if let Some(&v) = c.nt.get(cid) {
                                    if v != 0 {
                                        let ok = v == 2;
                                        if ok ^ *neg {
                                            pc += 1;
                                        } else {
                                            pc = usize::from(*skip_to);
                                        }
                                        continue;
                                    }
                                }
                            }
                            let v = if is3d {
                                g.noises[ni].get(c.x as f64, c.y as f64, c.z as f64)
                            } else {
                                g.noises[ni].get(c.x as f64, 0.0, c.z as f64)
                            };
                            let ok = v >= lo && v <= hi;
                            if !is3d {
                                if c.nt.len() <= cid {
                                    c.nt.resize(g.conds.len(), 0);
                                }
                                c.nt[cid] = if ok { 2 } else { 1 };
                            }
                            ok
                        }
                        FastCond::VGrad {
                            ta,
                            fa,
                            legacy_seed,
                            sp,
                        } => {
                            if c.y <= ta {
                                true
                            } else if c.y >= fa {
                                false
                            } else {
                                let m =
                                    (c.y as f32 - ta as f32) / (fa as f32 - ta as f32) * (0.0 - 1.0)
                                        + 1.0;
                                if g.legacy_random_source {
                                    Lcg::new(legacy_seed ^ hash_block_pos(c.x, c.y, c.z) as u64)
                                        .next_f32()
                                        < m
                                } else {
                                    sp.pos(c.x, c.y, c.z).next_f32() < m
                                }
                            }
                        }
                        FastCond::Steep => {
                            if let Some(s) = c.steep {
                                s
                            } else {
                                let lx = c.x & 15;
                                let lz = c.z & 15;
                                let t = |lx: i32, lz: i32| -> i32 {
                                    heightmap[(lz.clamp(0, 15) as usize) * 16
                                        + (lx.clamp(0, 15) as usize)]
                                        as i32
                                };
                                let s = t(lx, lz + 1) >= t(lx, lz - 1) + 4
                                    || t(lx - 1, lz) >= t(lx + 1, lz) + 4;
                                c.steep = Some(s);
                                s
                            }
                        }
                        FastCond::Temperature => g
                            .biome_weather
                            .get(usize::from(leaf))
                            .is_some_and(|weather| weather.cold(c.x, c.y, c.z)),
                        FastCond::Hole => c.run_depth <= 0,
                    };
                    if ok ^ *neg {
                        pc += 1;
                    } else {
                        pc = usize::from(*skip_to);
                    }
                }
                SurfOp::OreVein {
                    density,
                    rich,
                    gap,
                    ore,
                    raw,
                    fill,
                    rawc,
                    ymin,
                    ymax,
                } => {
                    if c.y >= *ymin && c.y < *ymax {
                        let d = g.eval(*density, c.x, c.y, c.z, &mut c.memo);
                        if d > 0.0 {
                            if let Some(sp) = g.ore_split.as_ref() {
                                let mut r = sp.pos(c.x, c.y, c.z);
                                if r.next_f32() <= 0.7 {
                                    let richness = g.eval(*rich, c.x, c.y, c.z, &mut c.memo) as f32;
                                    let gapv = g.eval(*gap, c.x, c.y, c.z, &mut c.memo);
                                    return Some(if r.next_f32() < richness && gapv > -0.3 {
                                        if r.next_f32() < *rawc { *raw } else { *ore }
                                    } else {
                                        *fill
                                    });
                                }
                            }
                        }
                    }
                    pc += 1;
                }
            }
        }
        None
    }
}

/// Fast uniform-section / uniform-quart Voronoi biome resolver for a chunk's
/// interior (`lx ∈ 2..=13, lz ∈ 2..=13`) when no biome overlay regions are active.
///
/// `BiomeManager.getBiome` selects one of the 8 quart corners `(bx+{0,1}, by+{0,1}, bz+{0,1})`
/// where `(bx, by, bz) = ((x-2)>>2, (y-2)>>2, (z-2)>>2)`. For interior columns of a chunk,
/// all 8 corners lie inside `chunk_secs`. If they all carry the same biome leaf, the
/// fiddled distance computation cannot change the outcome and is skipped bit-exactly.
#[inline]
pub(super) fn interior_uniform_biome_leaf(
    chunk_secs: &[super::SectionBiomePalette],
    x: i32,
    y: i32,
    z: i32,
    min_qy: i32,
    max_qy: i32,
    sec_min_qy: i32,
) -> Option<u16> {
    let by = (y - 2) >> 2;
    let qy0 = by.clamp(min_qy, max_qy);
    let qy1 = (by + 1).clamp(min_qy, max_qy);
    let s0 = ((qy0 - sec_min_qy) >> 2) as usize;
    let s1 = ((qy1 - sec_min_qy) >> 2) as usize;
    if let super::SectionBiomePalette::Single(l0) = chunk_secs[s0] {
        if s0 == s1 || matches!(chunk_secs[s1], super::SectionBiomePalette::Single(l1) if l1 == l0)
        {
            return Some(l0);
        }
    }
    if s0 == s1 {
        let bx = ((x - 2) >> 2) & 3;
        let bz = ((z - 2) >> 2) & 3;
        let ly0 = qy0 & 3;
        let ly1 = qy1 & 3;
        let sec = &chunk_secs[s0];
        let l0 = sec.get(bx, ly0, bz);
        if sec.get(bx + 1, ly0, bz) == l0
            && sec.get(bx, ly0, bz + 1) == l0
            && sec.get(bx + 1, ly0, bz + 1) == l0
            && (ly0 == ly1
                || (sec.get(bx, ly1, bz) == l0
                    && sec.get(bx + 1, ly1, bz) == l0
                    && sec.get(bx, ly1, bz + 1) == l0
                    && sec.get(bx + 1, ly1, bz + 1) == l0))
        {
            return Some(l0);
        }
    }
    None
}
