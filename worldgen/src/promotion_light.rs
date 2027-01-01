// promotion_light.rs — the chunk-promotion light boundary: `FC::begin_promotion_pass` and the
// two light layers the pass reads (`SkyLightEngine` via `ChunkSkyLightSources`, and the
// block-light flood), plus the sky-light-source snapshot they materialize.
//
// Split out of `generation_context` because it is a phase of its own, and declared *inside*
// that module so an `impl` block here still reaches the private fields of `FC` that hold the
// pass (`promo_light`, the commit view, the prefetch window). The promotion pass runs on a
// pool worker now (`pop_parallel::PoolJob::PromoteAndFlush`), so every read of owner state in
// here answers from the shared `PopReadView` the job carries rather than from `&mut Gen`:
//
// * base terrain, columns and post-carve heightmaps: `pop_view()` (lock-free shards);
// * `feat_c` / `feat_hm`: `commit_view` (already the promotion pass' source);
// * `sky_light_sources` / `feat_emitters`: the same view, moved there by `pop_read_view`;
// * `promoted_chunks`: the job's box snapshot (`set_commit_promoted`), taken by the owner when
//   it selects the chunk, because no live job's box can meet another's.

use super::*;

/// The block-light field of one chunk-promotion pass: cell -> 1..=15, with every other cell 0.
/// Built once by [`FC::begin_promotion_pass`] from the state as of the boundary and reused for
/// every mark of that chunk (see there for why the pass must not relight).
pub struct PromoLight {
    block: HashMap<(i32, i32, i32), u8>,
}

impl FC<'_> {

    /// Refresh `ChunkSkyLightSources` (`eoo`) for chunk `(cx, cz)` at promotion time:
    /// `INITIALIZE_LIGHT` calls `ChunkSkyLightSources.fillFrom` (`eoo.a(duy)`), and every
    /// later `ProtoChunk.setBlockState` (`dvs`) calls `ChunkSkyLightSources.update`
    /// (`eoo.a(dcc,III)`) until the chunk is promoted to `FULL`, after which no `FEATURES`
    /// pass can write into it.
    pub fn ensure_sky_light_sources(&mut self, cx: i32, cz: i32) {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_default_air {
            return;
        }
        if self.sky_light_present(cx, cz)
            && (self.promoted_here(cx, cz)
                || self.wr.chunk_max_y(cx, cz, self.g.world_min_y) < self.g.world_min_y)
        {
            return;
        }
        if self.owner.is_none() {
            if let Some(sources) = Self::compute_sky_light_sources_readonly(
                self.g,
                self.commit_view,
                &self.wr,
                cx,
                cz,
            ) {
                self.store_sky_light_sources(cx, cz, sources);
                return;
            }
        }
        let Some(reg) = breg() else { return };
        let min_y = self.g.world_min_y;
        let top = min_y + self.g.world_height - 1;
        let mut sources = Box::new([min_y as i16; 256]);
        for lz in 0..16i32 {
            for lx in 0..16i32 {
                let wx = cx * 16 + lx;
                let wz = cz * 16 + lz;
                let mut yy = (self.heightmap(HeightmapKind::WorldSurface, wx, wz) - 1).min(top);
                let mut lowest = min_y;
                while yy >= min_y {
                    if reg.opacity_of(self.get(wx, yy, wz)) > 0 {
                        lowest = yy + 1;
                        break;
                    }
                    yy -= 1;
                }
                sources[(lz as usize) * 16 + lx as usize] = lowest as i16;
            }
        }
        self.store_sky_light_sources(cx, cz, sources);
    }

    /// Lock-free, read-only variant of `ensure_sky_light_sources` used to compute
    /// sky-light sources for promoted chunk neighbours in parallel when every
    /// section of `(cx, cz)` is already prefetched in `g.terr_c`.
    pub fn compute_sky_light_sources_readonly(
        g: &Gen,
        commit_view: Option<&crate::worldgen::PopReadView>,
        wr: &FlatChunkWriteMap,
        cx: i32,
        cz: i32,
    ) -> Option<Box<[i16; 256]>> {
        let reg = breg()?;
        let min_y = g.world_min_y;
        let height = g.world_height;
        let top = min_y + height - 1;
        let sec_count = ((height + 15) / 16).max(0) as usize;
        if sec_count == 0 {
            return Some(Box::new([min_y as i16; 256]));
        }
        let mut secs: Vec<std::sync::Arc<[u32; 4096]>> = Vec::with_capacity(sec_count);
        for si in 0..sec_count {
            let sy = min_y + (si as i32) * 16;
            secs.push(match commit_view {
                Some(v) => v.prefetched_section(cx, sy, cz)?,
                None => g.prefetched_section(cx, sy, cz)?,
            });
        }
        // When `col_c` holds this chunk with no surface extensions (`reach == i16::MIN`),
        // `cc.wtop(lx, lz)` is the exact per-column topmost non-air base block, avoiding
        // both the 24x4096 chunk-wide section scan and per-column air scans from mountain tops.
        let cc_owned = commit_view.and_then(|v| v.col_c_get(cx, cz));
        let cc_wtop = match commit_view {
            Some(_) => cc_owned.as_deref().and_then(|c| c.wtop_only()),
            None => g.col_c_wtop_only(cx, cz),
        };
        let base_top_y = if cc_wtop.is_some() {
            min_y - 1
        } else {
            let mut bty = min_y - 1;
            for si in (0..sec_count).rev() {
                if secs[si].iter().any(|&v| v != 0) {
                    bty = (min_y + (si as i32) * 16 + 15).min(top);
                    break;
                }
            }
            bty
        };
        // Per-column upper bound of writes in `wr` targeting `(cx, cz)` (`None` in O(24) when empty).
        let wr_col_tops = wr.chunk_col_max_y(cx, cz, min_y);
        let view_feat_lock = commit_view.and_then(|v| v.feat_c_lock(cx, cz));
        let view_feat_guard = view_feat_lock
            .as_ref()
            .map(|l| l.read().unwrap_or_else(|e| e.into_inner()));
        let feat_bucket = match &view_feat_guard {
            Some(guard) => Some(&**guard),
            None => g.feat_c_bucket(cx, cz),
        };
        let view_hm_lock = commit_view.and_then(|v| v.feat_hm_lock(cx, cz));
        let view_hm_guard = view_hm_lock
            .as_ref()
            .map(|l| l.read().unwrap_or_else(|e| e.into_inner()));
        let gen_min_y = g.min_y;
        let mut sources = Box::new([min_y as i16; 256]);
        for lz in 0..16i32 {
            let wz = cz * 16 + lz;
            let lz_bits = ((lz & 15) as u32) << 4;
            for lx in 0..16i32 {
                let wx = cx * 16 + lx;
                let col_idx = (lz as usize) * 16 + lx as usize;
                let fh = match &view_hm_guard {
                    Some(arr) => arr[col_idx].saturating_sub(1),
                    None => match commit_view {
                        Some(v) => v.feature_height(wx, wz, 0),
                        None => g.feature_height(wx, wz, 0),
                    }
                    .saturating_sub(1),
                };
                let col_wr_top = wr_col_tops.map_or(min_y - 1, |t| t[col_idx]);
                let col_base_top = match cc_wtop {
                    Some(cc) => cc.wtop(lx as usize, lz as usize),
                    None => base_top_y,
                };
                let mut yy = col_base_top.max(fh).max(col_wr_top).min(top);
                let mut lowest = min_y;
                let xz_bits = lz_bits | (lx & 15) as u32;
                let cell_xz = (lz << 4) | lx;
                let mut cur_si = usize::MAX;
                let mut cur_sec: &[u32; 4096] = &secs[0];
                while yy >= min_y {
                    let si = ((yy - min_y) >> 4) as usize;
                    if si != cur_si {
                        cur_si = si;
                        cur_sec = &secs[si];
                    }
                    let base_st = cur_sec[(((yy & 15) << 8) | cell_xz) as usize];
                    let st = if yy <= col_wr_top {
                        if let Some(&s) = wr.get(&(wx, yy, wz)) {
                            s
                        } else if yy <= fh || base_st != 0 {
                            feat_bucket
                                .and_then(|b| {
                                    let k = ((yy - gen_min_y) as u32) << 8 | xz_bits;
                                    b.get(k)
                                })
                                .unwrap_or(base_st)
                        } else {
                            0
                        }
                    } else if yy <= fh || base_st != 0 {
                        feat_bucket
                            .and_then(|b| {
                                let k = ((yy - gen_min_y) as u32) << 8 | xz_bits;
                                b.get(k)
                            })
                            .unwrap_or(base_st)
                    } else {
                        0
                    };
                    if st != 0 && reg.opacity_of(st) > 0 {
                        lowest = yy + 1;
                        break;
                    }
                    yy -= 1;
                }
                sources[col_idx] = lowest as i16;
            }
        }
        Some(sources)
    }

    /// The chunk-promotion boundary: sample the light the pass reads once.
    ///
    /// 1.21.1 consumes `postProcessGeneration`'s marks when the proto chunk is promoted
    /// (`ChunkMap`'s `prepareTickingChunk` lambda, its first statement), which is after
    /// `INITIALIZE_LIGHT`/`LIGHT` have run - so `BushBlock.updateShape` there re-asks
    /// `MushroomBlock.canSurvive` against a **lit** engine while the same check at `FEATURES`
    /// time read the uninitialized one. The port has no light stage, so this samples the two
    /// layers the check can see, at the boundary and not before it:
    ///
    /// * block light: a multi-source flood from every state in the promoted chunk's 3x3 with
    ///   `getLightEmission() > 0`, attenuating `max(1, getLightBlock())` per entered cell
    ///   (`LayerLightEngine`'s rule). Sources are enumerated from the write layers (the
    ///   in-flight chunk's `wr` and the neighbouring `feat_c` buckets), because those are the
    ///   only cells a generation-time light source can be in without a full terrain scan; the
    ///   flood's *reads* still go through [`FC::get`], so terrain occludes and terrain lava is
    ///   not skipped once the flood reaches it.
    /// * sky light: [`FC::sky_light`], and only in a dimension with a sky layer.
    ///
    /// Sampled **before** the pass rewrites anything and reused for every mark of the promoted
    /// chunk. `postProcessGeneration` sets with flags `20` (`UPDATE_INVISIBLE |
    /// UPDATE_KNOWN_SHAPE`), which carries no light update, so a mark must not change the light
    /// a later mark of the same chunk reads; that is also what keeps the pass independent of
    /// mark order.
    ///
    /// Only sampled when a mark is itself a `hasPostProcess` block: nothing else in the pass
    /// reads light, and the flood must not be paid by every chunk that only carries a fence.
    pub fn begin_promotion_pass(
        &mut self,
        cx: i32,
        cz: i32,
        marks: &[(i32, i32, i32)],
        initial_states: &mut Vec<u32>,
    ) {
        self.promo_light = None;
        initial_states.clear();
        let Some(reg) = breg() else { return };
        initial_states.reserve(marks.len());
        let mut targets: Vec<(i32, i32, i32)> = Vec::new();
        for &(x, y, z) in marks {
            let st = self.get(x, y, z);
            initial_states.push(st);
            if st != 0 && reg.has_post_process(st) {
                targets.push((x, y, z));
            }
        }
        if !targets.is_empty() {
            if self.g.has_skylight() {
                // `ChunkPyramid.GENERATION_PYRAMID` (`dvy.a`): `LIGHT` on `(cx, cz)` requires
                // `INITIALIZE_LIGHT` (`ChunkSkyLightSources.fillFrom`, `eoo.a(duy)`) on its
                // full 3x3. Materializing lazily here avoids scanning 256x9 columns on chunks
                // with no `hasPostProcess` marks while preserving the exact pre-postprocess
                // snapshot (paired with the opacity-change guard in `FC::set_impl`).
                for ox in -1..=1 {
                    for oz in -1..=1 {
                        self.ensure_sky_light_sources(cx + ox, cz + oz);
                    }
                }
            }
            let effective_targets = if crate::trace_env::env_str!("POSTPROC_TRACE").is_some() {
                marks
            } else {
                targets.as_slice()
            };
            let field = self.sample_block_light(cx, cz, reg, effective_targets);
            self.promo_light = Some(field);
        }
    }

    /// End the promotion pass: drop the sample, so nothing after the boundary (a later
    /// chunk's pass, a feature-time read) can answer from a field sampled for a chunk that
    /// is already promoted.
    pub fn end_promotion_pass(&mut self) {
        self.promo_light = None;
    }

    fn sample_block_light(
        &mut self,
        cx: i32,
        cz: i32,
        reg: &BReg,
        targets: &[(i32, i32, i32)],
    ) -> PromoLight {
        #[inline]
        fn can_reach_any(pos: (i32, i32, i32), v: u8, targets: &[(i32, i32, i32)]) -> bool {
            let lim = v as i32;
            targets.iter().any(|&(tx, ty, tz)| {
                (pos.0 - tx).abs() + (pos.1 - ty).abs() + (pos.2 - tz).abs() < lim
            })
        }
        let mut sources: Vec<((i32, i32, i32), u8)> = Vec::new();
        for (&pos, &st) in self.wr.iter() {
            if st == 0 {
                continue;
            }
            let l = reg.luminance_of(st);
            if l > 0 && can_reach_any(pos, l, targets) {
                sources.push((pos, l));
            }
        }
        let gen_min_y = self.g.min_y;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let ncx = cx + dx;
                let ncz = cz + dz;
                let view_emit;
                let emitter_keys = match self.commit_view {
                    Some(v) => {
                        view_emit = v.feat_emitters_read(ncx, ncz);
                        view_emit.get(&(ncx, ncz)).map(|k| k.as_slice())
                    }
                    None => self.g.feat_emitter_keys(ncx, ncz),
                };
                let Some(emitter_keys) = emitter_keys else {
                    continue;
                };
                if emitter_keys.is_empty() {
                    continue;
                }
                if let Some(v) = self.commit_view {
                    let lock_opt = if self.commit_feat_locks_valid
                        && self.pref_anchor == Some((cx, cz))
                    {
                        self.commit_feat_locks[((dx + 1) * 3 + (dz + 1)) as usize].as_ref()
                    } else {
                        None
                    };
                    let owned_lock;
                    let lock_ref = if let Some(l) = lock_opt {
                        Some(l)
                    } else {
                        owned_lock = v.feat_c_lock(ncx, ncz);
                        owned_lock.as_ref()
                    };
                    if let Some(lock) = lock_ref {
                        let bucket = lock.read().unwrap_or_else(|e| e.into_inner());
                        for &k in emitter_keys {
                            let Some(st) = bucket.get(k) else {
                                continue;
                            };
                            if st == 0 {
                                continue;
                            }
                            let l = reg.luminance_of(st);
                            if l > 0 {
                                let pos = (
                                    ncx * 16 + (k & 15) as i32,
                                    gen_min_y + (k >> 8) as i32,
                                    ncz * 16 + ((k >> 4) & 15) as i32,
                                );
                                if can_reach_any(pos, l, targets) {
                                    sources.push((pos, l));
                                }
                            }
                        }
                    }
                } else if let Some(bucket) = self.g.feat_c_bucket(ncx, ncz) {
                    for &k in emitter_keys {
                        let Some(st) = bucket.get(k) else {
                            continue;
                        };
                        if st == 0 {
                            continue;
                        }
                        let l = reg.luminance_of(st);
                        if l > 0 {
                            let pos = (
                                ncx * 16 + (k & 15) as i32,
                                gen_min_y + (k >> 8) as i32,
                                ncz * 16 + ((k >> 4) & 15) as i32,
                            );
                            if can_reach_any(pos, l, targets) {
                                sources.push((pos, l));
                            }
                        }
                    }
                }
            }
        }
        if sources.is_empty() {
            return PromoLight {
                block: HashMap::new(),
            };
        }
        // Max-propagation is a fixed point, so the seed order cannot change the answer; the
        // sort is for the *trace*: two runs of the same chunk must flood in the same order.
        sources.sort_unstable();
        let mut block: HashMap<(i32, i32, i32), u8> = HashMap::new();
        let mut queue: std::collections::VecDeque<((i32, i32, i32), u8)> =
            std::collections::VecDeque::new();
        for (pos, l) in sources {
            if block.get(&pos).copied().unwrap_or(0) < l {
                block.insert(pos, l);
                queue.push_back((pos, l));
            }
        }
        while let Some((pos, v)) = queue.pop_front() {
            if v < 2 {
                continue;
            }
            for (dx, dy, dz) in [
                (0i32, -1i32, 0i32),
                (0, 1, 0),
                (0, 0, -1),
                (0, 0, 1),
                (-1, 0, 0),
                (1, 0, 0),
            ] {
                let n = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
                if self.out_of_h(n.1) {
                    continue;
                }
                let cost = reg.opacity_of(self.get(n.0, n.1, n.2)).max(1);
                let Some(nv) = v.checked_sub(cost) else {
                    continue;
                };
                if nv >= 1
                    && can_reach_any(n, nv, targets)
                    && block.get(&n).copied().unwrap_or(0) < nv
                {
                    block.insert(n, nv);
                    queue.push_back((n, nv));
                }
            }
        }
        PromoLight { block }
    }

    /// `LevelReader.getRawBrightness(pos, 0)` (`dcz.b(jd,int)`) as of the promotion boundary,
    /// i.e. `max(blockLight, skyLight - 0)`.
    ///
    /// `None` outside a promotion pass. Feature placement uses
    /// [`FC::feature_brightness`] for the earlier light-storage state.
    pub fn raw_brightness(&mut self, x: i32, y: i32, z: i32) -> Option<u8> {
        let block = self.promo_light.as_ref()?.block.get(&(x, y, z)).copied().unwrap_or(0);
        if !self.g.has_skylight() {
            return Some(block);
        }
        let sky = self.sky_light(x, y, z);
        Some(block.max(sky))
    }

    /// Direct vertical sky light at `(x, y, z)` before sideways spread, matching
    /// `SkyLightEngine` (`eox.class`): cells at `y >= lowestSourceY` (from the chunk's
    /// `ChunkSkyLightSources` snapshot) receive direct skylight `15`; downward movement
    /// through `opacity == 0` costs `0` only while `v == 15`, and `max(1, opacity)` once
    /// attenuated (`v < 15`).
    fn direct_column_sky(&mut self, reg: &BReg, x: i32, y: i32, z: i32) -> u8 {
        let top = self.g.world_min_y + self.g.world_height - 1;
        let src_y = self.sky_light_source(x, z);
        if let Some(sy) = src_y {
            if y >= sy {
                return 15;
            }
        }
        let start = src_y.map_or(top, |sy| (sy - 1).min(top));
        let mut v: u8 = 15;
        let mut yy = start;
        while yy >= y {
            let op = reg.opacity_of(self.get(x, yy, z));
            v = if v == 15 && op == 0 {
                15
            } else {
                v.saturating_sub(op.max(1))
            };
            if v == 0 {
                return 0;
            }
            yy -= 1;
        }
        v
    }

    /// The sky term of [`FC::raw_brightness`]: direct vertical sky light plus local sideways
    /// sky-light propagation (`SkyLightEngine` `eox`: moving down into `opacity == 0` costs `0`
    /// only when `v == 15`; all other steps cost `max(1, opacity)`). Sideways spread from
    /// open-sky columns adjacent to a canopy edge raises under-canopy sky light from 12 to 13,
    /// popping `MushroomBlock` during `LevelChunk.postProcessGeneration`.
    fn sky_light(&mut self, x: i32, y: i32, z: i32) -> u8 {
        let Some(reg) = breg() else { return 15 };
        let s0 = self.direct_column_sky(reg, x, y, z);
        if s0 >= 14 {
            return s0;
        }
        let min_y = self.g.world_min_y;
        let top = min_y + self.g.world_height - 1;
        let max_d = (14 - s0) as i32;
        let top_y = (y + max_d).min(top);
        let bot_y = (y - max_d).max(min_y);
        let sx = (2 * max_d + 1) as usize;
        let sy = (top_y - bot_y + 1) as usize;
        let x0 = x - max_d;
        let z0 = z - max_d;
        let idx = |px: i32, py: i32, pz: i32| -> usize {
            ((py - bot_y) as usize * sx + (pz - z0) as usize) * sx + (px - x0) as usize
        };
        let mut grid = vec![0u8; sx * sx * sy];
        let mut buckets: [Vec<(i32, i32, i32)>; 16] = std::array::from_fn(|_| Vec::new());
        for nx in x - max_d..=x + max_d {
            let rem = max_d - (nx - x).abs();
            for nz in z - rem..=z + rem {
                let src_y = self.sky_light_source(nx, nz);
                let mut v = if top_y < top {
                    self.direct_column_sky(reg, nx, top_y + 1, nz)
                } else {
                    15
                };
                for py in (bot_y..=top_y).rev() {
                    v = if src_y.is_some_and(|sy| py >= sy) {
                        15
                    } else {
                        let op = reg.opacity_of(self.get(nx, py, nz));
                        if v == 15 && op == 0 {
                            15
                        } else {
                            v.saturating_sub(op.max(1))
                        }
                    };
                    if v == 0 {
                        break;
                    }
                    grid[idx(nx, py, nz)] = v;
                    let hdist = (nx - x).abs() + (nz - z).abs() + (y - py).max(0);
                    if i32::from(v) > i32::from(s0) + hdist {
                        buckets[v as usize].push((nx, py, nz));
                    }
                }
            }
        }
        for v in (s0 + 1..=15).rev() {
            while let Some((px, py, pz)) = buckets[v as usize].pop() {
                if grid[idx(px, py, pz)] != v {
                    continue;
                }
                if (px, py, pz) == (x, y, z) {
                    return v;
                }
                for (dx, dy, dz) in [
                    (0i32, -1i32, 0i32),
                    (0, 1, 0),
                    (0, 0, -1),
                    (0, 0, 1),
                    (-1, 0, 0),
                    (1, 0, 0),
                ] {
                    let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
                    if ny < bot_y || ny > top_y || (nx - x).abs() + (nz - z).abs() > max_d {
                        continue;
                    }
                    let op = reg.opacity_of(self.get(nx, ny, nz));
                    let cost = if v == 15 && dy == -1 && op == 0 {
                        0
                    } else {
                        op.max(1)
                    };
                    let nv = v.saturating_sub(cost);
                    let hdist = (nx - x).abs() + (nz - z).abs() + (y - ny).max(0);
                    if i32::from(nv) > i32::from(s0) + hdist {
                        let ni = idx(nx, ny, nz);
                        if nv > grid[ni] {
                            grid[ni] = nv;
                            buckets[nv as usize].push((nx, ny, nz));
                        }
                    }
                }
            }
        }
        grid[idx(x, y, z)].max(s0)
    }
}
