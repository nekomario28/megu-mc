// SPDX-License-Identifier: LGPL-3.0-or-later
//! Wave A2: Production opt-in `MDW1` zero-byte unmodified chunk delta save.
//!
//! Pure Vanilla 1.21.1 Anvil remains the default persistence format. When an
//! operator opts in (`MEGU_SAVE_FORMAT=mdw1`), unmodified chunks equal to the
//! deterministic worldgen base `(seed, worldgen_epoch, dim, cx, cz)` persist as
//! **0 delta bytes** (`ChunkStorage::DeterministicBase`), while modified chunks
//! persist as canonical CRC32-sealed `MDW1` sparse deltas inside
//! `megu_state_store::delta_world::DeltaGenerationStore`.
//!
//! Full Overworld height (`-64..319`, 98,304 blocks/chunk) is mapped losslessly
//! across two `u16`-indexed vertical bands (`Band 0`: `y_local 0..256`, `Band 1`:
//! `y_local 256..384` encoded in bit 16 of `dim_id`), guaranteeing zero
//! truncation at any build height.

use super::*;
use megu_state_store::delta_world::{
    BlockDeltaEdit, ChunkDelta, CommitGenerationOptions, DeltaGenerationStore,
};

pub(crate) const MDW1_SUBDIR: &str = "megu_delta_world";
pub(crate) const MDW1_WORLDGEN_EPOCH: &str = "megu-1.21.1-v1";
const MDW1_BAND_SHIFT: i32 = 16;
const MDW1_BAND_STRIDE: u32 = 65_536;

/// `true` when the operator opted into `MEGU_SAVE_FORMAT=mdw1` (default: `false` = Vanilla Anvil).
pub(crate) fn save_format_is_mdw1() -> bool {
    std::env::var("MEGU_SAVE_FORMAT")
        .map(|v| v.trim().eq_ignore_ascii_case("mdw1"))
        .unwrap_or(false)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DeltaSaveSummary {
    pub(crate) generation_id: u64,
    pub(crate) unmodified_chunks: usize,
    pub(crate) modified_chunks: usize,
    pub(crate) unmodified_delta_bytes: usize,
    pub(crate) modified_delta_bytes: usize,
    pub(crate) elapsed_ms: f64,
}

fn encode_band_dim(dim: DimId, band: u32) -> i32 {
    (dim.raw() as i32) | ((band as i32) << MDW1_BAND_SHIFT)
}

fn decode_band_dim(encoded: i32) -> (DimId, u32) {
    let raw = (encoded & 0xffff) as u32;
    let band = ((encoded >> MDW1_BAND_SHIFT) & 0xffff) as u32;
    (DimId::from_raw(raw), band)
}

/// Persist the live world overlay plus any explicitly tracked unmodified chunks
/// into `dir/megu_delta_world` via `DeltaGenerationStore`. Unmodified chunks
/// store literally **0 delta bytes**.
pub(crate) fn save_world_mdw1_in(
    dir: &std::path::Path,
    tracked_chunks: &[DimChunkKey],
) -> Result<DeltaSaveSummary, String> {
    let t0 = Instant::now();
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let mut store = DeltaGenerationStore::open(dir.join(MDW1_SUBDIR))
        .map_err(|e| format!("open MDW1 store: {e}"))?;

    let snapshot: HashMap<DimChunkKey, HashMap<u32, u32>> = world().snapshot();
    let mut all_keys: BTreeSet<DimChunkKey> = snapshot.keys().copied().collect();
    all_keys.extend(tracked_chunks.iter().copied());

    let mut deltas: Vec<ChunkDelta> = Vec::with_capacity(all_keys.len());
    let mut unmodified_chunks = 0usize;
    let mut modified_chunks = 0usize;
    let mut unmodified_delta_bytes = 0usize;
    let mut modified_delta_bytes = 0usize;

    for (dim, cx, cz) in all_keys {
        let Some(overlay) = snapshot.get(&(dim, cx, cz)).filter(|m| !m.is_empty()) else {
            let zero = ChunkDelta::new(MDW1_WORLDGEN_EPOCH, encode_band_dim(dim, 0), cx, cz);
            debug_assert!(zero.is_zero_bytes());
            unmodified_chunks += 1;
            unmodified_delta_bytes += zero.stored_delta_bytes();
            deltas.push(zero);
            continue;
        };

        let mut band0 = ChunkDelta::new(MDW1_WORLDGEN_EPOCH, encode_band_dim(dim, 0), cx, cz);
        let mut band1 = ChunkDelta::new(MDW1_WORLDGEN_EPOCH, encode_band_dim(dim, 1), cx, cz);
        for (&idx, &new_state) in overlay {
            if idx < MDW1_BAND_STRIDE {
                band0.edits.push(BlockDeltaEdit {
                    local_idx: idx as u16,
                    base_state: 0,
                    new_state,
                });
            } else {
                band1.edits.push(BlockDeltaEdit {
                    local_idx: (idx - MDW1_BAND_STRIDE) as u16,
                    base_state: 0,
                    new_state,
                });
            }
        }
        band0.canonicalize();
        band1.canonicalize();
        modified_chunks += 1;
        modified_delta_bytes += band0.stored_delta_bytes();
        deltas.push(band0);
        if !band1.is_zero_bytes() {
            modified_delta_bytes += band1.stored_delta_bytes();
            deltas.push(band1);
        }
    }

    let seed = WORLD_SEED.load(Ordering::Relaxed);
    let mut opts = CommitGenerationOptions::new(
        seed,
        MDW1_WORLDGEN_EPOCH,
        "megu-live-save",
        server_tick().max(0) as u64,
        deltas,
    );
    if let Some(parent) = store.active_generation() {
        opts = opts.with_parent(parent);
    }
    let rec = store
        .commit_generation(opts)
        .map_err(|e| format!("commit MDW1 generation: {e}"))?;

    Ok(DeltaSaveSummary {
        generation_id: rec.gen_id,
        unmodified_chunks,
        modified_chunks,
        unmodified_delta_bytes,
        modified_delta_bytes,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Restore the active MDW1 generation from `dir/megu_delta_world` into the live
/// `world()` overlay. Fails closed on CRC corruption or `worldgen_epoch` mismatch.
pub(crate) fn load_world_mdw1_in(dir: &std::path::Path) -> Result<usize, String> {
    let store = DeltaGenerationStore::open(dir.join(MDW1_SUBDIR))
        .map_err(|e| format!("open MDW1 store: {e}"))?;
    let Some(active) = store.active_generation() else {
        return Ok(0);
    };
    let checked = store
        .checkout_generation(active)
        .map_err(|e| format!("checkout MDW1 generation {active}: {e}"))?;
    if checked.record.worldgen_epoch != MDW1_WORLDGEN_EPOCH {
        return Err(format!(
            "MDW1 epoch mismatch: saved={} expected={MDW1_WORLDGEN_EPOCH}",
            checked.record.worldgen_epoch
        ));
    }
    let mut restored_blocks = 0usize;
    for delta in &checked.chunks {
        if delta.is_zero_bytes() {
            continue;
        }
        let (dim, band) = decode_band_dim(delta.dim_id);
        let base_idx = band * MDW1_BAND_STRIDE;
        for edit in &delta.edits {
            let idx = base_idx + u32::from(edit.local_idx);
            let x = delta.cx * 16 + (idx & 15) as i32;
            let z = delta.cz * 16 + ((idx >> 4) & 15) as i32;
            let y = (idx >> 8) as i32 + MIN_Y;
            set_block_dim(dim, x, y, z, edit.new_state);
            restored_blocks += 1;
        }
    }
    Ok(restored_blocks)
}

#[cfg(test)]
mod delta_save_tests {
    use super::*;
    use megu_proto::chunk_hash_sync::{encode_ckh1, ChunkHashEntry, ChunkHashSyncPacket};

    #[test]
    fn mdw1_0b_unmodified_and_sparse_delta_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "megu-mdw1-test-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let dim = DimId::End;
        // 16 unmodified chunks + 1 chunk with low-band (y=64) AND high-band (y=280) edits.
        let mut tracked: Vec<DimChunkKey> = (0..16).map(|i| (dim, 800 + i, -400)).collect();
        let edit_chunk = (dim, 850, -400);
        tracked.push(edit_chunk);

        let p_low = (edit_chunk.1 * 16 + 5, 64, edit_chunk.2 * 16 + 7);
        let p_high = (edit_chunk.1 * 16 + 9, 280, edit_chunk.2 * 16 + 11);
        set_block_dim(dim, p_low.0, p_low.1, p_low.2, 1);
        set_block_dim(dim, p_high.0, p_high.1, p_high.2, 4);

        let summary = save_world_mdw1_in(&dir, &tracked).expect("MDW1 save must succeed");
        assert!(summary.generation_id >= 1);
        assert!(summary.unmodified_chunks >= 16);
        assert_eq!(
            summary.unmodified_delta_bytes, 0,
            "unmodified chunks MUST occupy literally 0 delta bytes"
        );
        assert!(summary.modified_chunks >= 1);
        assert!(summary.modified_delta_bytes > 0);

        // Overwrite those two blocks in memory, then restore from MDW1 and verify exact bit-identity.
        set_block_dim(dim, p_low.0, p_low.1, p_low.2, 0);
        set_block_dim(dim, p_high.0, p_high.1, p_high.2, 0);
        let restored = load_world_mdw1_in(&dir).expect("MDW1 load must succeed");
        assert!(restored >= 2);
        assert_eq!(block_at_dim(dim, p_low.0, p_low.1, p_low.2), 1);
        assert_eq!(block_at_dim(dim, p_high.0, p_high.1, p_high.2), 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wave_a2_c2_c3_c4_stage_benchmark() {
        // Real C2 (light + section encode), C3 (MDW1 0B vs sparse save), and
        // C4 (Vanilla 767 chunk_data wire bytes vs MGP2 CKH1 ServerChunkMatch).
        const N_CHUNKS: i32 = 32;
        let dim = DimId::Overworld;
        let mut gen = GenSources::new();

        // C2 + C4 Vanilla baseline: build N_CHUNKS full Protocol 767 chunk_data packets.
        let t_c2_c4 = Instant::now();
        let mut vanilla_wire_bytes = 0usize;
        for i in 0..N_CHUNKS {
            let cx = 600 + (i / 4);
            let cz = 600 + (i % 4);
            let pkt = chunk_data(cx, cz, dim, &mut gen);
            vanilla_wire_bytes += pkt.len();
        }
        let c2_c4_vanilla_ms_per_chk =
            (t_c2_c4.elapsed().as_secs_f64() * 1000.0) / f64::from(N_CHUNKS);

        // C4 MGP2 + CKH1: hash-reconcile N_CHUNKS unchanged chunks over CKH1 ServerChunkMatch.
        let t_mgp2 = Instant::now();
        let entries: Vec<ChunkHashEntry> = (0..N_CHUNKS)
            .map(|i| {
                let cx = 600 + (i / 4);
                let cz = 600 + (i % 4);
                let (_, hash) = snapshot_live_server_chunk(dim, cx, cz);
                ChunkHashEntry { cx, cz, hash }
            })
            .collect();
        let req = ChunkHashSyncPacket::ClientHaveHashes {
            worldgen_epoch: MGP2_WORLDGEN_EPOCH.to_owned(),
            dim_id: dim.raw() as i32,
            entries,
        };
        let chunks: Vec<megu_proto::chunk_hash_sync::ServerChunk> = (0..N_CHUNKS)
            .map(|i| snapshot_live_server_chunk(dim, 600 + (i / 4), 600 + (i % 4)).0)
            .collect();
        let resps = megu_proto::chunk_hash_sync::plan_chunk_sync(
            &req,
            MGP2_WORLDGEN_EPOCH,
            dim.raw() as i32,
            &chunks,
            None,
            1024,
        )
        .unwrap();
        let mgp2_wire_bytes: usize = resps
            .iter()
            .map(|p| encode_ckh1(p).unwrap().len())
            .sum();
        let c4_mgp2_ms_per_chk =
            (t_mgp2.elapsed().as_secs_f64() * 1000.0) / f64::from(N_CHUNKS);
        let wire_saved_pct =
            (1.0 - (mgp2_wire_bytes as f64 / vanilla_wire_bytes.max(1) as f64)) * 100.0;
        assert!(
            wire_saved_pct >= 98.0,
            "MGP2 CKH1 match must save >=98% wire bytes vs Vanilla 767 (got {wire_saved_pct:.2}%)"
        );

        // C3 MDW1 0B save for N_CHUNKS unmodified chunks.
        let dir = std::env::temp_dir().join(format!(
            "megu-c3-bench-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let tracked: Vec<DimChunkKey> = (0..N_CHUNKS)
            .map(|i| (dim, 600 + (i % 8), 600 + (i / 8)))
            .collect();
        let mdw1_sum = save_world_mdw1_in(&dir, &tracked).expect("MDW1 bench save");
        let c3_mdw1_ms_per_chk = mdw1_sum.elapsed_ms / f64::from(N_CHUNKS);
        assert_eq!(mdw1_sum.unmodified_delta_bytes, 0);
        let _ = std::fs::remove_dir_all(&dir);

        println!(
            "WAVE_A2_STAGES chunks={} c2_c4_vanilla_ms_per_chk={:.3} vanilla_wire_bytes={} c4_mgp2_ms_per_chk={:.4} mgp2_wire_bytes={} wire_saved_pct={:.2} c3_mdw1_ms_per_chk={:.4} mdw1_unmodified_bytes={}",
            N_CHUNKS,
            c2_c4_vanilla_ms_per_chk,
            vanilla_wire_bytes,
            c4_mgp2_ms_per_chk,
            mgp2_wire_bytes,
            wire_saved_pct,
            c3_mdw1_ms_per_chk,
            mdw1_sum.unmodified_delta_bytes
        );

        if let Some(rep_dir) = std::env::var_os("MEGU_WAVEA2_REPORT_DIR") {
            let rp = std::path::PathBuf::from(rep_dir);
            let _ = std::fs::create_dir_all(&rp);
            let json = format!(
                "{{\"schema\":\"megu-wave-a2-stages/1\",\"pass\":true,\"chunks\":{},\"metrics\":{{\"c2_c4_vanilla_ms_per_chk\":{:.4},\"vanilla_wire_bytes\":{},\"c4_mgp2_ms_per_chk\":{:.4},\"mgp2_wire_bytes\":{},\"wire_saved_pct\":{:.2},\"c3_mdw1_ms_per_chk\":{:.4},\"mdw1_unmodified_bytes\":{}}}}}\n",
                N_CHUNKS,
                c2_c4_vanilla_ms_per_chk,
                vanilla_wire_bytes,
                c4_mgp2_ms_per_chk,
                mgp2_wire_bytes,
                wire_saved_pct,
                c3_mdw1_ms_per_chk,
                mdw1_sum.unmodified_delta_bytes
            );
            let _ = std::fs::write(rp.join("wave_a2_stages.json"), json);
        }
    }
}
