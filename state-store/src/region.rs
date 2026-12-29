// SPDX-License-Identifier: LGPL-3.0-or-later
//! Anvil region persistence core: deterministic NBT content fingerprints,
//! incremental save budget/queue, crash-recovery staging sweep, external
//! `.mcc` chunk sidecars, and strict/tolerant/selected `.mca` slot codecs.
//!
//! Pure `std` + `megu_core` + `crate::anvil_codecs::region`: compression
//! callbacks are supplied by the caller so `megu-state-store` stays free of
//! external crates.io dependencies.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::io::Read;
use std::path::{Path, PathBuf};

use megu_core::nbt::{self, NbtString, Tag};

use crate::anvil_codecs::region::{
    anvil_atomic_write, anvil_region_coords, ANVIL_CHUNK_NBT_BUDGET, ANVIL_SECTOR,
};

// ---------- deterministic 64-bit content fingerprints ----------

/// Splitmix64 avalanche: decorrelates the FNV state into every output bit.
pub fn anvil_fingerprint_final(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub fn anvil_nbt_fingerprint_into(tag: &Tag, h: &mut megu_core::hash::Fnv1a64) {
    // Lengths and integers feed in big-endian order, the same order the NBT
    // wire itself carries; `Fnv1a64::update_*` helpers are little-endian, so
    // every integer goes through `update` on `to_be_bytes` explicitly.
    h.update_u8(tag.id());
    match tag {
        Tag::End => {}
        Tag::Byte(v) => h.update_u8(*v as u8),
        Tag::Short(v) => h.update(&v.to_be_bytes()),
        Tag::Int(v) => h.update(&v.to_be_bytes()),
        Tag::Long(v) => h.update(&v.to_be_bytes()),
        Tag::Float(v) => h.update(&v.to_be_bytes()),
        Tag::Double(v) => h.update(&v.to_be_bytes()),
        Tag::ByteArray(v) => {
            h.update(&(v.len() as u32).to_be_bytes());
            h.update(v);
        }
        Tag::String(s) => {
            h.update(&(s.0.len() as u32).to_be_bytes());
            for &unit in &s.0 {
                h.update(&unit.to_be_bytes());
            }
        }
        Tag::List(kind, items) => {
            h.update_u8(*kind);
            h.update(&(items.len() as u32).to_be_bytes());
            for item in items {
                anvil_nbt_fingerprint_into(item, h);
            }
        }
        Tag::Compound(fields) => {
            h.update(&(fields.len() as u32).to_be_bytes());
            for (key, value) in fields {
                h.update(&(key.0.len() as u32).to_be_bytes());
                for &unit in &key.0 {
                    h.update(&unit.to_be_bytes());
                }
                anvil_nbt_fingerprint_into(value, h);
            }
        }
        Tag::IntArray(v) => {
            h.update(&(v.len() as u32).to_be_bytes());
            for &x in v {
                h.update(&x.to_be_bytes());
            }
        }
        Tag::LongArray(v) => {
            h.update(&(v.len() as u32).to_be_bytes());
            for &x in v {
                h.update(&x.to_be_bytes());
            }
        }
    }
}

/// The content fingerprint of one chunk/playerdata NBT payload.
pub fn anvil_nbt_fingerprint(tag: &Tag) -> u64 {
    let mut h = megu_core::hash::Fnv1a64::new();
    anvil_nbt_fingerprint_into(tag, &mut h);
    anvil_fingerprint_final(h.finish())
}

/// The same fingerprint over an already-serialized byte payload.
pub fn anvil_bytes_fingerprint(bytes: &[u8]) -> u64 {
    anvil_fingerprint_final(megu_core::hash::fnv1a64(bytes))
}

/// The identity of one persisted chunk record: world directory + dimension +
/// chunk coords.
pub type AnvilPersistedKey<D> = (PathBuf, D, i32, i32);

/// Whether `fresh` is provably identical to the payload already committed
/// for `key`. `None` for `on_disk` means the region file holds no record for
/// this chunk — a write is always required.
pub fn anvil_payload_unchanged<K: Eq + Hash>(
    key: K,
    fresh_hash: u64,
    on_disk: Option<&Tag>,
    hashes: &mut HashMap<K, u64>,
) -> bool {
    let Some(on_disk) = on_disk else {
        return false;
    };
    let disk_hash = *hashes
        .entry(key)
        .or_insert_with(|| anvil_nbt_fingerprint(on_disk));
    disk_hash == fresh_hash
}

// ---------- incremental autosave budget (IncrementalSaveQueue) ----------

/// Per-tick flush caps: at most `max_chunks_per_tick` queued chunks and
/// `max_bytes_per_tick` estimated payload bytes per incremental pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IncrementalSaveBudget {
    pub max_chunks_per_tick: usize,
    pub max_bytes_per_tick: usize,
}

impl IncrementalSaveBudget {
    /// No caps: the `/save-all` / shutdown drain.
    pub const UNLIMITED: IncrementalSaveBudget = IncrementalSaveBudget {
        max_chunks_per_tick: usize::MAX,
        max_bytes_per_tick: usize::MAX,
    };
}

impl Default for IncrementalSaveBudget {
    fn default() -> IncrementalSaveBudget {
        IncrementalSaveBudget {
            max_chunks_per_tick: 8,
            max_bytes_per_tick: 8 << 20,
        }
    }
}

/// One queued dirty-chunk flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedChunkSave<D> {
    pub dim: D,
    pub cx: i32,
    pub cz: i32,
    pub est_bytes: usize,
}

impl<D: Copy> QueuedChunkSave<D> {
    pub fn key(self) -> (D, i32, i32) {
        (self.dim, self.cx, self.cz)
    }
}

/// What the flush closure reports for one drained chunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnvilChunkFlushOutcome {
    pub blocks_flushed: usize,
    pub bytes_written: u64,
    pub skipped_unchanged: bool,
}

/// What one drain pass spent and left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IncrementalDrainStats {
    pub chunks_flushed: usize,
    pub chunks_skipped_unchanged: usize,
    pub bytes_flushed: u64,
    pub bytes_charged: u64,
    pub remaining: usize,
}

/// A deterministic FIFO/oldest-dirty queue of pending chunk flushes under a
/// per-tick budget.
pub struct IncrementalSaveQueue<D> {
    pub budget: IncrementalSaveBudget,
    pending: VecDeque<QueuedChunkSave<D>>,
    queued: HashSet<(D, i32, i32)>,
}

impl<D: Copy + Eq + Hash> IncrementalSaveQueue<D> {
    pub fn new(budget: IncrementalSaveBudget) -> IncrementalSaveQueue<D> {
        IncrementalSaveQueue {
            budget,
            pending: VecDeque::new(),
            queued: HashSet::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Enqueue `(dim, cx, cz)` for a later flush. Returns `true` when the
    /// chunk was not already pending; a re-mark keeps the oldest position.
    pub fn mark_dirty(&mut self, dim: D, cx: i32, cz: i32, est_bytes: usize) -> bool {
        if !self.queued.insert((dim, cx, cz)) {
            return false;
        }
        self.pending.push_back(QueuedChunkSave {
            dim,
            cx,
            cz,
            est_bytes,
        });
        true
    }

    /// Forget every pending entry without flushing.
    pub fn drain_pending(&mut self) -> usize {
        let n = self.pending.len();
        self.pending.clear();
        self.queued.clear();
        n
    }

    /// Flush the oldest pending chunks until a budget leg trips. A failed
    /// flush keeps the chunk at the head of the queue so the next pass retries it.
    pub fn drain_budgeted(
        &mut self,
        mut flush: impl FnMut(&QueuedChunkSave<D>) -> Result<AnvilChunkFlushOutcome, String>,
    ) -> Result<IncrementalDrainStats, String> {
        let mut stats = IncrementalDrainStats::default();
        while let Some(front) = self.pending.front() {
            if stats.chunks_flushed >= self.budget.max_chunks_per_tick {
                break;
            }
            let est = front.est_bytes as u64;
            if stats.chunks_flushed > 0
                && stats.bytes_charged.saturating_add(est) > self.budget.max_bytes_per_tick as u64
            {
                break;
            }
            let Some(item) = self.pending.pop_front() else {
                break;
            };
            match flush(&item) {
                Ok(outcome) => {
                    self.queued.remove(&item.key());
                    stats.chunks_flushed += 1;
                    stats.chunks_skipped_unchanged += usize::from(outcome.skipped_unchanged);
                    stats.bytes_charged = stats.bytes_charged.saturating_add(est);
                    stats.bytes_flushed = stats.bytes_flushed.saturating_add(outcome.bytes_written);
                }
                Err(e) => {
                    self.pending.push_front(item);
                    return Err(e);
                }
            }
        }
        stats.remaining = self.pending.len();
        Ok(stats)
    }

    /// The guaranteed synchronous drain: `/save-all`, graceful shutdown.
    pub fn flush_all(
        &mut self,
        flush: impl FnMut(&QueuedChunkSave<D>) -> Result<AnvilChunkFlushOutcome, String>,
    ) -> Result<IncrementalDrainStats, String> {
        let held = self.budget;
        self.budget = IncrementalSaveBudget::UNLIMITED;
        let stats = self.drain_budgeted(flush);
        self.budget = held;
        stats
    }
}

// ---------- crash-recovery: reopen staging sweep ----------

/// Fold an interrupted `level.dat` rotation back into one live file and sweep
/// orphaned `.tmp` staging files out of the world directory and its region /
/// playerdata subdirectories. Returns how many stray entries were folded or
/// removed.
pub fn anvil_recover_world_staging(dir: &Path) -> Result<usize, String> {
    let mut recovered = 0usize;
    if !dir.is_dir() {
        return Ok(0);
    }
    let live = dir.join("level.dat");
    let staged = dir.join("level.dat_new");
    if staged.is_file() {
        if live.is_file() {
            std::fs::remove_file(&staged)
                .map_err(|e| format!("cannot remove stale {}: {e}", staged.display()))?;
        } else {
            std::fs::rename(&staged, &live).map_err(|e| {
                format!(
                    "cannot restore {} over {}: {e}",
                    staged.display(),
                    live.display()
                )
            })?;
        }
        recovered += 1;
    }
    for rel in ["", "region", "DIM-1/region", "DIM1/region", "playerdata"] {
        let scan = if rel.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(rel)
        };
        let Ok(entries) = std::fs::read_dir(&scan) else {
            continue;
        };
        for entry in entries.flatten() {
            let is_tmp = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(".tmp"));
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            if is_tmp && is_file {
                std::fs::remove_file(entry.path())
                    .map_err(|e| format!("cannot remove stale {}: {e}", entry.path().display()))?;
                recovered += 1;
            }
        }
    }
    Ok(recovered)
}

// ---------- region records & tolerant/selected slot codecs ----------

/// One stored chunk record detached from the host crate's `AnvilChunkRecord`.
#[derive(Clone, Debug, PartialEq)]
pub struct RawChunkRecord {
    pub timestamp: u32,
    pub compression: u8,
    pub nbt: Tag,
}

/// The chunk slots of one `r.<rx>.<rz>.mca` file, keyed by world chunk coords.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawRegion {
    pub chunks: BTreeMap<(i32, i32), RawChunkRecord>,
}

pub type RawRegionChunkRecord = ((i32, i32), RawChunkRecord);
pub type RawRegionFileSelection = (Option<Vec<u8>>, HashMap<(i32, i32), RawChunkRecord>);

/// The bounded sidecar path vanilla uses for one oversized chunk.
pub fn anvil_external_chunk_path(region_path: &Path, cx: i32, cz: i32) -> PathBuf {
    region_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("c.{cx}.{cz}.mcc"))
}

pub fn anvil_read_external_chunk(
    region_path: &Path,
    cx: i32,
    cz: i32,
) -> Result<Vec<u8>, String> {
    let path = anvil_external_chunk_path(region_path, cx, cz);
    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("cannot open external chunk {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot inspect external chunk {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "external chunk {} is not a regular file",
            path.display()
        ));
    }
    if meta.len() > ANVIL_CHUNK_NBT_BUDGET as u64 {
        return Err(format!(
            "external chunk {} exceeds the compressed-size budget",
            path.display()
        ));
    }
    let mut out = Vec::new();
    Read::take(&mut file, ANVIL_CHUNK_NBT_BUDGET as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("cannot read external chunk {}: {e}", path.display()))?;
    if out.len() > ANVIL_CHUNK_NBT_BUDGET {
        return Err(format!(
            "external chunk {} exceeds the compressed-size budget",
            path.display()
        ));
    }
    Ok(out)
}

pub fn anvil_write_external_chunk(
    region_path: &Path,
    cx: i32,
    cz: i32,
    compressed: &[u8],
) -> Result<(), String> {
    if compressed.len() > ANVIL_CHUNK_NBT_BUDGET {
        return Err(format!(
            "external chunk ({cx}, {cz}) exceeds the compressed-size budget"
        ));
    }
    anvil_atomic_write(&anvil_external_chunk_path(region_path, cx, cz), compressed)
}

/// The location-table bounds of one populated slot: `(offset, sectors, byte start)`.
pub fn anvil_region_run(
    file: &[u8],
    slot: usize,
    path: &Path,
) -> Result<Option<(usize, usize, usize)>, String> {
    let le = &file[slot * 4..slot * 4 + 4];
    let offset = (usize::from(le[0]) << 16) | (usize::from(le[1]) << 8) | usize::from(le[2]);
    let sectors = usize::from(le[3]);
    if offset == 0 && sectors == 0 {
        return Ok(None);
    }
    if offset < 2 || sectors == 0 {
        return Err(format!(
            "invalid location entry {offset}+{sectors} in {}",
            path.display()
        ));
    }
    let start = offset
        .checked_mul(ANVIL_SECTOR)
        .filter(|&s| (offset + sectors) * ANVIL_SECTOR <= file.len() && s + 4 <= file.len())
        .ok_or_else(|| format!("chunk sector run outside {}", path.display()))?;
    Ok(Some((offset, sectors, start)))
}

pub fn anvil_region_slot_core(
    file: &[u8],
    timestamps: &[u8],
    slot: usize,
    rx: i32,
    rz: i32,
    path: &Path,
    decompress: &impl Fn(u8, &[u8]) -> Result<Vec<u8>, String>,
) -> Result<Option<RawRegionChunkRecord>, String> {
    let Some((_offset, sectors, start)) = anvil_region_run(file, slot, path)? else {
        return Ok(None);
    };
    let len_bytes: [u8; 4] = file
        .get(start..start + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| format!("truncated chunk header in {}", path.display()))?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len < 1 || 4 + len > sectors * ANVIL_SECTOR {
        return Err(format!(
            "invalid chunk payload length {len} in {}",
            path.display()
        ));
    }
    let compression = file[start + 4];
    let cx = rx * 32 + (slot % 32) as i32;
    let cz = rz * 32 + (slot / 32) as i32;
    let raw = if compression & 0x80 != 0 {
        let base = compression & 0x7f;
        if len != 1 || !matches!(base, 1..=3) {
            return Err(format!(
                "invalid external chunk stub length {len} or compression {compression} in {}",
                path.display()
            ));
        }
        let payload = anvil_read_external_chunk(path, cx, cz)?;
        decompress(base, &payload)?
    } else {
        decompress(compression, &file[start + 5..start + 4 + len])?
    };
    let (_, nbt_tag) = nbt::read_named(&raw)
        .map_err(|e| format!("invalid chunk NBT in {}: {e}", path.display()))?;
    let timestamp_bytes: [u8; 4] = timestamps
        .get(slot * 4..slot * 4 + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| format!("truncated timestamp table in {}", path.display()))?;
    let timestamp = u32::from_be_bytes(timestamp_bytes);
    Ok(Some((
        (cx, cz),
        RawChunkRecord {
            timestamp,
            compression,
            nbt: nbt_tag,
        },
    )))
}

pub fn read_region_file_impl_core(
    path: &Path,
    tolerate: bool,
    decompress: &impl Fn(u8, &[u8]) -> Result<Vec<u8>, String>,
) -> Result<(RawRegion, Vec<String>), String> {
    let (rx, rz) = anvil_region_coords(path)?;
    let file = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if file.len() < 2 * ANVIL_SECTOR {
        return Err(format!("region file too small: {}", path.display()));
    }
    let (_, timestamps) = file.split_at(ANVIL_SECTOR);
    let mut region = RawRegion::default();
    let mut errors = Vec::new();
    for slot in 0..1024usize {
        match anvil_region_slot_core(&file, timestamps, slot, rx, rz, path, decompress) {
            Ok(Some(((cx, cz), record))) => {
                region.chunks.insert((cx, cz), record);
            }
            Ok(None) => {}
            Err(e) => {
                if !tolerate {
                    return Err(e);
                }
                errors.push(format!("slot {slot}: {e}"));
            }
        }
    }
    Ok((region, errors))
}

pub fn read_region_file_selected_core(
    path: &Path,
    wanted: &HashSet<(i32, i32)>,
    decompress: &impl Fn(u8, &[u8]) -> Result<Vec<u8>, String>,
) -> Result<RawRegionFileSelection, String> {
    let (rx, rz) = anvil_region_coords(path)?;
    if !path.is_file() {
        return Ok((None, HashMap::new()));
    }
    let file = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if file.len() < 2 * ANVIL_SECTOR {
        return Err(format!("region file too small: {}", path.display()));
    }
    let (_, timestamps) = file.split_at(ANVIL_SECTOR);
    let mut records = HashMap::new();
    for &(cx, cz) in wanted {
        if cx.div_euclid(32) != rx || cz.div_euclid(32) != rz {
            continue;
        }
        let slot = ((cx & 31) + (cz & 31) * 32) as usize;
        if let Some(((want_cx, want_cz), record)) =
            anvil_region_slot_core(&file, timestamps, slot, rx, rz, path, decompress)?
        {
            debug_assert_eq!((want_cx, want_cz), (cx, cz));
            records.insert((cx, cz), record);
        }
    }
    Ok((Some(file), records))
}

fn rx_chunk_for_slot(path: &Path, slot: usize) -> Option<(i32, i32)> {
    let (rx, rz) = anvil_region_coords(path).ok()?;
    Some((rx * 32 + (slot % 32) as i32, rz * 32 + (slot / 32) as i32))
}

#[allow(clippy::too_many_arguments)]
pub fn anvil_write_external_region_record_core(
    body: &mut Vec<u8>,
    locations: &mut [u8; ANVIL_SECTOR],
    timestamps: &mut [u8; ANVIL_SECTOR],
    slot: usize,
    record: &RawChunkRecord,
    compressed: &[u8],
    cx: i32,
    cz: i32,
    path: &Path,
) -> Result<(), String> {
    let compression = match record.compression {
        1..=3 => record.compression | 0x80,
        other => return Err(format!("unknown chunk compression type {other}")),
    };
    anvil_write_external_chunk(path, cx, cz, compressed)?;
    let offset = 2 + body.len() / ANVIL_SECTOR;
    body.extend_from_slice(&1u32.to_be_bytes());
    body.push(compression);
    body.resize(body.len().div_ceil(ANVIL_SECTOR) * ANVIL_SECTOR, 0);
    locations[slot * 4] = ((offset >> 16) & 0xff) as u8;
    locations[slot * 4 + 1] = ((offset >> 8) & 0xff) as u8;
    locations[slot * 4 + 2] = (offset & 0xff) as u8;
    locations[slot * 4 + 3] = 1;
    timestamps[slot * 4..slot * 4 + 4].copy_from_slice(&record.timestamp.to_be_bytes());
    Ok(())
}

/// Write one fresh chunk record into the packed body and point its slot at it.
pub fn anvil_write_region_record_core(
    body: &mut Vec<u8>,
    locations: &mut [u8; ANVIL_SECTOR],
    timestamps: &mut [u8; ANVIL_SECTOR],
    slot: usize,
    record: &RawChunkRecord,
    path: &Path,
    compress: &impl Fn(u8, &[u8]) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let encoded = nbt::write_named(&NbtString(Vec::new()), &record.nbt)
        .map_err(|e| format!("cannot encode chunk NBT for {path:?}: {e}"))?;
    let compressed = compress(record.compression, &encoded)?;
    let len = compressed.len() + 1;
    let sectors = (4 + len).div_ceil(ANVIL_SECTOR);
    if sectors > 255 {
        let cx = rx_chunk_for_slot(path, slot).unwrap_or((0, 0)).0;
        let cz = rx_chunk_for_slot(path, slot).unwrap_or((0, 0)).1;
        return anvil_write_external_region_record_core(
            body,
            locations,
            timestamps,
            slot,
            record,
            &compressed,
            cx,
            cz,
            path,
        );
    }
    let offset = 2 + body.len() / ANVIL_SECTOR;
    body.extend_from_slice(&(len as u32).to_be_bytes());
    body.push(record.compression);
    body.extend_from_slice(&compressed);
    body.resize(body.len().div_ceil(ANVIL_SECTOR) * ANVIL_SECTOR, 0);
    locations[slot * 4] = ((offset >> 16) & 0xff) as u8;
    locations[slot * 4 + 1] = ((offset >> 8) & 0xff) as u8;
    locations[slot * 4 + 2] = (offset & 0xff) as u8;
    locations[slot * 4 + 3] = sectors as u8;
    timestamps[slot * 4..slot * 4 + 4].copy_from_slice(&record.timestamp.to_be_bytes());
    Ok(())
}

/// Copy one populated sector run byte-for-byte.
pub fn anvil_copy_region_run(
    file: &[u8],
    body: &mut Vec<u8>,
    locations: &mut [u8; ANVIL_SECTOR],
    slot: usize,
    sectors: usize,
    start: usize,
    path: &Path,
) -> Result<(), String> {
    let len_bytes: [u8; 4] = file
        .get(start..start + 4)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| format!("truncated chunk header in {}", path.display()))?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len < 1 || 4 + len > sectors * ANVIL_SECTOR {
        return Err(format!(
            "invalid chunk payload length {len} in {}",
            path.display()
        ));
    }
    let offset = 2 + body.len() / ANVIL_SECTOR;
    body.extend_from_slice(&file[start..start + sectors * ANVIL_SECTOR]);
    locations[slot * 4] = ((offset >> 16) & 0xff) as u8;
    locations[slot * 4 + 1] = ((offset >> 8) & 0xff) as u8;
    locations[slot * 4 + 2] = (offset & 0xff) as u8;
    locations[slot * 4 + 3] = sectors as u8;
    Ok(())
}

/// Merge `updates` into `path` without decoding or recompressing untouched chunks.
pub fn update_region_file_raw_with_existing_core(
    path: &Path,
    updates: &HashMap<(i32, i32), RawChunkRecord>,
    existing: Option<&[u8]>,
    compress: &impl Fn(u8, &[u8]) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let (rx, rz) = anvil_region_coords(path)?;
    if let Some(file) = existing {
        if file.len() < 2 * ANVIL_SECTOR {
            return Err(format!("region file too small: {}", path.display()));
        }
    }
    for &(cx, cz) in updates.keys() {
        if cx.div_euclid(32) != rx || cz.div_euclid(32) != rz {
            return Err(format!(
                "chunk ({cx}, {cz}) does not belong in {}",
                path.display()
            ));
        }
    }
    let mut locations = [0u8; ANVIL_SECTOR];
    let mut timestamps = [0u8; ANVIL_SECTOR];
    let mut body = Vec::new();
    let source_timestamps = existing.map(|file| {
        debug_assert!(file.len() >= 2 * ANVIL_SECTOR);
        &file[ANVIL_SECTOR..2 * ANVIL_SECTOR]
    });
    for slot in 0..1024usize {
        let cx = rx * 32 + (slot % 32) as i32;
        let cz = rz * 32 + (slot / 32) as i32;
        if let Some(record) = updates.get(&(cx, cz)) {
            anvil_write_region_record_core(
                &mut body,
                &mut locations,
                &mut timestamps,
                slot,
                record,
                path,
                compress,
            )?;
            continue;
        }
        let Some(file) = existing else { continue };
        let Some((_offset, sectors, start)) = anvil_region_run(file, slot, path)? else {
            continue;
        };
        let Some(ts) = source_timestamps else {
            continue;
        };
        anvil_copy_region_run(file, &mut body, &mut locations, slot, sectors, start, path)?;
        timestamps[slot * 4..slot * 4 + 4].copy_from_slice(&ts[slot * 4..slot * 4 + 4]);
    }
    let mut out = Vec::with_capacity(2 * ANVIL_SECTOR + body.len());
    out.extend_from_slice(&locations);
    out.extend_from_slice(&timestamps);
    out.extend_from_slice(&body);
    anvil_atomic_write(path, &out)
}

/// Lenient region read: every decodable chunk returns, every corrupt slot
/// reports into `errors` instead of aborting the file.
pub fn read_region_file_tolerant_core(
    path: &Path,
    decompress: &impl Fn(u8, &[u8]) -> Result<Vec<u8>, String>,
) -> Result<(RawRegion, Vec<String>), String> {
    read_region_file_impl_core(path, true, decompress)
}

#[cfg(test)]
mod region_tests {
    use super::*;

    fn raw_decompress(compression: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
        match compression {
            3 => Ok(payload.to_vec()),
            other => Err(format!("unsupported test compression {other}")),
        }
    }

    fn raw_compress(compression: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
        match compression {
            3 => Ok(payload.to_vec()),
            other => Err(format!("unsupported test compression {other}")),
        }
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("megu-region-ss-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn anvil_s(s: &str) -> Tag {
        Tag::String(NbtString::text(s))
    }

    fn anvil_obj(pairs: &[(&str, Tag)]) -> Tag {
        Tag::Compound(
            pairs
                .iter()
                .map(|(k, v)| (NbtString::text(k), v.clone()))
                .collect(),
        )
    }

    fn anvil_list(items: Vec<Tag>) -> Tag {
        let kind = items.first().map_or(0, Tag::id);
        Tag::List(kind, items)
    }

    fn chunk_nbt(cx: i32, cz: i32) -> Tag {
        anvil_obj(&[
            ("xPos", Tag::Int(cx)),
            ("zPos", Tag::Int(cz)),
            ("Status", anvil_s("minecraft:full")),
        ])
    }

    fn record(cx: i32, cz: i32, timestamp: u32, compression: u8) -> RawChunkRecord {
        RawChunkRecord {
            timestamp,
            compression,
            nbt: chunk_nbt(cx, cz),
        }
    }

    fn stored_payload(compression: u8, tag: &Tag) -> Vec<u8> {
        let raw = nbt::write_named(&NbtString(Vec::new()), tag).unwrap();
        raw_compress(compression, &raw).unwrap()
    }

    fn write_raw_region(path: &Path, region: &RawRegion) -> Result<(), String> {
        let updates: HashMap<(i32, i32), RawChunkRecord> = region
            .chunks
            .iter()
            .map(|(&k, v)| (k, v.clone()))
            .collect();
        update_region_file_raw_with_existing_core(path, &updates, None, &raw_compress)
    }

    fn craft_mca(
        entries: &[(usize, u32, u8, u8, &[u8])],
        file_sectors: usize,
    ) -> Vec<u8> {
        let mut file = vec![0u8; file_sectors * ANVIL_SECTOR];
        for sector in 2..file_sectors {
            let base = sector * ANVIL_SECTOR;
            for (i, b) in file[base..base + ANVIL_SECTOR].iter_mut().enumerate() {
                *b = (sector as u8).wrapping_add(i as u8);
            }
        }
        for &(slot, offset, sectors, compression, payload) in entries {
            let le = &mut file[slot * 4..slot * 4 + 4];
            le[0] = ((offset >> 16) & 0xff) as u8;
            le[1] = ((offset >> 8) & 0xff) as u8;
            le[2] = (offset & 0xff) as u8;
            le[3] = sectors;
            let start = offset as usize * ANVIL_SECTOR;
            let len = payload.len() + 1;
            file[start..start + 4].copy_from_slice(&(len as u32).to_be_bytes());
            file[start + 4] = compression;
            file[start + 5..start + 5 + payload.len()].copy_from_slice(payload);
        }
        file
    }

    fn slot_of(
        file: &[u8],
        timestamps: &[u8],
        slot: usize,
        rx: i32,
        rz: i32,
    ) -> Result<Option<RawRegionChunkRecord>, String> {
        anvil_region_slot_core(
            file,
            timestamps,
            slot,
            rx,
            rz,
            Path::new("r.0.0.mca"),
            &raw_decompress,
        )
    }

    #[test]
    fn nbt_fingerprint_is_deterministic_and_covers_every_tag_variant() {
        let mut fields = BTreeMap::new();
        fields.insert(NbtString::text("a"), Tag::Int(1));
        fields.insert(
            NbtString::text("b"),
            Tag::List(3, vec![Tag::Int(-1), Tag::Int(2)]),
        );
        let tag = Tag::Compound(fields);
        assert_eq!(anvil_nbt_fingerprint(&tag), anvil_nbt_fingerprint(&tag));
        let full = anvil_obj(&[
            ("end", Tag::End),
            ("byte", Tag::Byte(-5)),
            ("short", Tag::Short(-300)),
            ("int", Tag::Int(-70000)),
            ("long", Tag::Long(-5_000_000_000)),
            ("float", Tag::Float(1.5f32.to_bits())),
            ("double", Tag::Double((-2.25f64).to_bits())),
            ("bytes", Tag::ByteArray(vec![1, 2, 3])),
            ("string", anvil_s("héllo")),
            ("list", anvil_list(vec![anvil_s("x"), anvil_s("y")])),
            ("intarray", Tag::IntArray(vec![i32::MIN, i32::MAX])),
            ("longarray", Tag::LongArray(vec![i64::MIN, i64::MAX])),
        ]);
        let base = anvil_nbt_fingerprint(&full);
        for (key, alt) in [
            ("byte", Tag::Byte(6)),
            ("short", Tag::Short(-301)),
            ("long", Tag::Long(5_000_000_000)),
            ("bytes", Tag::ByteArray(vec![1, 2, 4])),
            ("string", anvil_s("hello")),
            ("intarray", Tag::IntArray(vec![i32::MIN, 0])),
            ("longarray", Tag::LongArray(vec![0, i64::MAX])),
        ] {
            let mut changed = full.clone();
            if let Tag::Compound(fields) = &mut changed {
                fields.insert(NbtString::text(key), alt);
            }
            assert_ne!(
                anvil_nbt_fingerprint(&changed),
                base,
                "changing {key} must change the fingerprint"
            );
        }
        let as_int = anvil_obj(&[("v", Tag::Int(7))]);
        let as_long = anvil_obj(&[("v", Tag::Long(7))]);
        assert_ne!(
            anvil_nbt_fingerprint(&as_int),
            anvil_nbt_fingerprint(&as_long)
        );
        let f0 = anvil_bytes_fingerprint(&[0u8; 8]);
        let f1 = anvil_bytes_fingerprint(&[1u8; 8]);
        assert_ne!(f0, f1);
        assert_ne!(f0 ^ f1, 1);
    }

    #[test]
    fn payload_unchanged_gates_writes_on_cached_disk_hash() {
        let key: AnvilPersistedKey<u8> = (PathBuf::from("/world"), 0, 1, 2);
        let mut hashes = HashMap::new();
        let on_disk = chunk_nbt(1, 2);
        let disk_hash = anvil_nbt_fingerprint(&on_disk);
        assert!(!anvil_payload_unchanged(
            key.clone(),
            disk_hash,
            None,
            &mut hashes
        ));
        assert!(hashes.is_empty());
        assert!(anvil_payload_unchanged(
            key.clone(),
            disk_hash,
            Some(&on_disk),
            &mut hashes
        ));
        let other = chunk_nbt(9, 9);
        assert!(anvil_payload_unchanged(
            key.clone(),
            disk_hash,
            Some(&other),
            &mut hashes
        ));
        let fresh_other = anvil_nbt_fingerprint(&other);
        assert!(!anvil_payload_unchanged(
            key.clone(),
            fresh_other,
            Some(&on_disk),
            &mut hashes
        ));
        let key2: AnvilPersistedKey<u8> = (PathBuf::from("/world"), 0, 3, 4);
        assert!(!anvil_payload_unchanged(
            key2,
            fresh_other,
            Some(&on_disk),
            &mut hashes
        ));
        let key3: AnvilPersistedKey<u8> = (PathBuf::from("/world"), 1, 0, 0);
        assert!(anvil_payload_unchanged(
            key3,
            disk_hash,
            Some(&on_disk),
            &mut hashes
        ));
    }

    #[test]
    fn incremental_queue_drain_pending_error_requeue_and_stats() {
        let mut queue = IncrementalSaveQueue::new(IncrementalSaveBudget::UNLIMITED);
        assert!(queue.mark_dirty(0u8, 0, 0, 10));
        assert!(queue.mark_dirty(1u8, 5, 5, 20));
        assert!(!queue.mark_dirty(0u8, 0, 0, 99));
        assert_eq!(queue.drain_pending(), 2);
        assert!(queue.is_empty());

        let mut queue = IncrementalSaveQueue::new(IncrementalSaveBudget {
            max_chunks_per_tick: usize::MAX,
            max_bytes_per_tick: 1,
        });
        queue.mark_dirty(0u8, 0, 0, usize::MAX / 2);
        queue.mark_dirty(0u8, 1, 0, 10);
        let stats = queue
            .drain_budgeted(|_| {
                Ok(AnvilChunkFlushOutcome {
                    blocks_flushed: 3,
                    bytes_written: 4096,
                    skipped_unchanged: true,
                })
            })
            .unwrap();
        assert_eq!(stats.chunks_flushed, 1);
        assert_eq!(stats.chunks_skipped_unchanged, 1);
        assert_eq!(stats.bytes_flushed, 4096);
        assert_eq!(stats.remaining, 1);

        let mut queue = IncrementalSaveQueue::new(IncrementalSaveBudget::UNLIMITED);
        for cx in 0..4 {
            queue.mark_dirty(0u8, cx, 0, 8);
        }
        let mut seen = Vec::new();
        let err = queue
            .drain_budgeted(|item| {
                seen.push(item.cx);
                if item.cx == 2 {
                    Err("boom".to_string())
                } else {
                    Ok(AnvilChunkFlushOutcome::default())
                }
            })
            .unwrap_err();
        assert_eq!(err, "boom");
        assert_eq!(seen, vec![0, 1, 2]);
        assert_eq!(queue.len(), 2);
        let stats = queue
            .flush_all(|item| {
                seen.push(item.cx);
                Ok(AnvilChunkFlushOutcome {
                    blocks_flushed: 1,
                    bytes_written: 0,
                    skipped_unchanged: false,
                })
            })
            .unwrap();
        assert_eq!(stats.chunks_flushed, 2);
        assert_eq!(&seen[3..], &[2, 3]);
        assert!(queue.is_empty());
    }

    #[test]
    fn region_slot_rejects_every_malformed_location_entry() {
        let payload = stored_payload(3, &chunk_nbt(0, 0));
        let good = |slot: usize, offset: u32, sectors: u8, payload: &[u8]| {
            craft_mca(&[(slot, offset, sectors, 3, payload)], 8)
        };
        for file in [good(0, 0, 4, &payload), good(0, 5, 0, &payload)] {
            let (_, timestamps) = file.split_at(ANVIL_SECTOR);
            assert!(slot_of(&file, timestamps, 0, 0, 0).is_err());
        }
        let file = good(0, 7, 2, &payload);
        let (_, timestamps) = file.split_at(ANVIL_SECTOR);
        assert!(slot_of(&file, timestamps, 0, 0, 0).is_err());
        let mut file = craft_mca(&[(0, 2, 1, 3, &[])], 4);
        file[2 * ANVIL_SECTOR..2 * ANVIL_SECTOR + 4].copy_from_slice(&1u32.to_be_bytes());
        let (_, timestamps) = file.split_at(ANVIL_SECTOR);
        assert!(slot_of(&file, timestamps, 0, 0, 0).is_err());
        let mut file = craft_mca(&[(0, 2, 1, 3, &payload)], 4);
        file[2 * ANVIL_SECTOR..2 * ANVIL_SECTOR + 4].copy_from_slice(&4093u32.to_be_bytes());
        let (_, timestamps) = file.split_at(ANVIL_SECTOR);
        assert!(slot_of(&file, timestamps, 0, 0, 0).is_err());
        let file = craft_mca(&[(0, 2, 1, 9, &payload)], 4);
        let (_, timestamps) = file.split_at(ANVIL_SECTOR);
        assert!(slot_of(&file, timestamps, 0, 0, 0).is_err());
        let file = craft_mca(&[(0, 2, 1, 3, &payload[..payload.len() / 2])], 4);
        let (_, timestamps) = file.split_at(ANVIL_SECTOR);
        assert!(slot_of(&file, timestamps, 0, 0, 0).is_err());
    }

    #[test]
    fn region_slot_decodes_coords_timestamp_and_skips_foreign_sectors() {
        let payload = stored_payload(3, &chunk_nbt(-32, -32));
        let mut file = craft_mca(&[(0, 5, 2, 3, &payload)], 8);
        file[ANVIL_SECTOR..ANVIL_SECTOR + 4].copy_from_slice(&0x1234_5678u32.to_be_bytes());
        let (_, ts) = file.split_at(ANVIL_SECTOR);
        let result = slot_of(&file, ts, 0, -1, -1).unwrap().unwrap();
        assert_eq!(result.0, (-32, -32));
        assert_eq!(result.1.timestamp, 0x1234_5678);
        assert_eq!(result.1.compression, 3);
        assert!(slot_of(&file, ts, 1, -1, -1).unwrap().is_none());
        let file2 = craft_mca(&[(1023, 2, 1, 3, &payload)], 4);
        let (_, ts2) = file2.split_at(ANVIL_SECTOR);
        let result2 = slot_of(&file2, ts2, 1023, -1, -1).unwrap().unwrap();
        assert_eq!(result2.0, (-1, -1));
    }

    #[test]
    fn strict_and_tolerant_reads_disagree_only_on_slot_level_corruption() {
        let dir = tmp_dir("strict-tolerant");
        let mca = dir.join("r.0.0.mca");
        let mut region = RawRegion::default();
        region.chunks.insert((0, 0), record(0, 0, 11, 3));
        region.chunks.insert((1, 0), record(1, 0, 22, 3));
        write_raw_region(&mca, &region).unwrap();
        let mut file = std::fs::read(&mca).unwrap();
        let start = 2 * ANVIL_SECTOR;
        for b in &mut file[start + 5..start + 40] {
            *b ^= 0xff;
        }
        std::fs::write(&mca, &file).unwrap();
        assert!(read_region_file_impl_core(&mca, false, &raw_decompress).is_err());
        let (recovered, errors) = read_region_file_tolerant_core(&mca, &raw_decompress).unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("slot 0"));
        assert!(!recovered.chunks.contains_key(&(0, 0)));
        assert_eq!(recovered.chunks.get(&(1, 0)), Some(&record(1, 0, 22, 3)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_rewrite_deletes_chunks_and_reuses_sectors_deterministically() {
        let dir = tmp_dir("rewrite");
        let mca = dir.join("r.0.0.mca");
        let mut full = RawRegion::default();
        for (cx, ts) in [(0, 100u32), (1, 200), (2, 300)] {
            full.chunks.insert((cx, 0), record(cx, 0, ts, 3));
        }
        write_raw_region(&mca, &full).unwrap();
        let first_bytes = std::fs::read(&mca).unwrap();
        let mut shrunk = RawRegion::default();
        shrunk.chunks.insert((1, 0), record(1, 0, 200, 3));
        write_raw_region(&mca, &shrunk).unwrap();
        let (got, _) = read_region_file_impl_core(&mca, false, &raw_decompress).unwrap();
        assert_eq!(got, shrunk);
        let shrunk_bytes = std::fs::read(&mca).unwrap();
        assert!(shrunk_bytes.len() < first_bytes.len());
        let off = (usize::from(shrunk_bytes[4]) << 16)
            | (usize::from(shrunk_bytes[5]) << 8)
            | usize::from(shrunk_bytes[6]);
        assert_eq!(off, 2);
        write_raw_region(&mca, &full).unwrap();
        assert_eq!(std::fs::read(&mca).unwrap(), first_bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_read_ignores_unreferenced_sectors_and_rewrite_compacts() {
        let dir = tmp_dir("foreign-sectors");
        let mca = dir.join("r.3.4.mca");
        let payload = stored_payload(3, &chunk_nbt(96, 128));
        let file = craft_mca(&[(0, 5, 2, 3, &payload)], 8);
        std::fs::write(&mca, &file).unwrap();
        let (region, _) = read_region_file_impl_core(&mca, false, &raw_decompress).unwrap();
        assert_eq!(region.chunks.len(), 1);
        let rec = &region.chunks[&(96, 128)];
        assert_eq!(rec.timestamp, 0);
        assert_eq!(rec.compression, 3);
        let (tolerant, errors) = read_region_file_tolerant_core(&mca, &raw_decompress).unwrap();
        assert!(errors.is_empty());
        assert_eq!(tolerant, region);
        write_raw_region(&mca, &region).unwrap();
        let rewritten = std::fs::read(&mca).unwrap();
        assert_eq!(rewritten.len(), 3 * ANVIL_SECTOR);
        let off = (usize::from(rewritten[0]) << 16)
            | (usize::from(rewritten[1]) << 8)
            | usize::from(rewritten[2]);
        assert_eq!(off, 2);
        let (reread, _) = read_region_file_impl_core(&mca, false, &raw_decompress).unwrap();
        assert_eq!(reread, region);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn staging_recovery_handles_missing_dir_and_nested_tmp_sweep() {
        let missing = tmp_dir("staging").join("does-not-exist");
        assert_eq!(anvil_recover_world_staging(&missing).unwrap(), 0);
        let dir = tmp_dir("staging2");
        for rel in ["region", "DIM-1/region", "DIM1/region", "playerdata"] {
            let d = dir.join(rel);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("r.0.0.mca.tmp"), b"torn").unwrap();
        }
        let nested_tmp_dir = dir.join("region").join("keep.tmp");
        std::fs::create_dir_all(&nested_tmp_dir).unwrap();
        let swept = anvil_recover_world_staging(&dir).unwrap();
        assert_eq!(swept, 4);
        assert!(!dir.join("region/r.0.0.mca.tmp").exists());
        assert!(nested_tmp_dir.is_dir());
        crate::anvil_codecs::region::anvil_sync_parent_dir_core(&dir.join("level.dat"));
        crate::anvil_codecs::region::anvil_sync_parent_dir_core(Path::new("relative-name-only"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
