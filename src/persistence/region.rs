// SPDX-License-Identifier: LGPL-3.0-or-later
// Thin host shim over `megu_state_store::region`: keeps the process-wide
// `server_stores_root()` / `OnceLock` caches and adapts `AnvilChunkRecord` /
// `anvil_compress` / `anvil_decompress` callbacks.

pub(crate) use megu_state_store::region::{
    anvil_copy_region_run, anvil_nbt_fingerprint, anvil_payload_unchanged,
    anvil_recover_world_staging, anvil_region_run, AnvilChunkFlushOutcome, IncrementalDrainStats,
    IncrementalSaveBudget,
};
#[cfg(test)]
pub(crate) use megu_state_store::region::{
    anvil_bytes_fingerprint, anvil_fingerprint_final, anvil_write_external_chunk,
};

type AnvilPersistedKey = megu_state_store::region::AnvilPersistedKey<DimId>;
type IncrementalSaveQueue = megu_state_store::region::IncrementalSaveQueue<DimId>;
type RegionFileSelection = (Option<Vec<u8>>, HashMap<(i32, i32), AnvilChunkRecord>);

fn anvil_to_raw_record(record: &AnvilChunkRecord) -> megu_state_store::region::RawChunkRecord {
    megu_state_store::region::RawChunkRecord {
        timestamp: record.timestamp,
        compression: record.compression,
        nbt: record.nbt.clone(),
    }
}

fn raw_to_anvil_record(record: megu_state_store::region::RawChunkRecord) -> AnvilChunkRecord {
    AnvilChunkRecord {
        timestamp: record.timestamp,
        compression: record.compression,
        nbt: record.nbt,
    }
}

fn raw_to_anvil_region(region: megu_state_store::region::RawRegion) -> AnvilRegion {
    AnvilRegion {
        chunks: region
            .chunks
            .into_iter()
            .map(|(k, v)| (k, raw_to_anvil_record(v)))
            .collect(),
    }
}

fn anvil_persisted_hashes() -> &'static LockedMap<AnvilPersistedKey, u64> {
    static HASHES: OnceLock<LockedMap<AnvilPersistedKey, u64>> = OnceLock::new();
    HASHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn anvil_playerdata_hashes() -> &'static LockedMap<(std::path::PathBuf, [u8; 16]), u64> {
    static HASHES: OnceLock<LockedMap<(std::path::PathBuf, [u8; 16]), u64>> = OnceLock::new();
    HASHES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn anvil_incremental_saves() -> &'static Mutex<IncrementalSaveQueue> {
    &server_stores_root().anvil_incremental_saves
}

fn read_region_file_selected(
    path: &std::path::Path,
    wanted: &HashSet<(i32, i32)>,
) -> Result<RegionFileSelection, String> {
    megu_state_store::region::read_region_file_selected_core(path, wanted, &anvil_decompress)
        .map(|(raw, map)| {
            (
                raw,
                map.into_iter()
                    .map(|(k, v)| (k, raw_to_anvil_record(v)))
                    .collect(),
            )
        })
}

fn anvil_write_region_record(
    body: &mut Vec<u8>,
    locations: &mut [u8; ANVIL_SECTOR],
    timestamps: &mut [u8; ANVIL_SECTOR],
    slot: usize,
    record: &AnvilChunkRecord,
    path: &std::path::Path,
) -> Result<(), String> {
    megu_state_store::region::anvil_write_region_record_core(
        body,
        locations,
        timestamps,
        slot,
        &anvil_to_raw_record(record),
        path,
        &anvil_compress,
    )
}

fn update_region_file_raw_with_existing(
    path: &std::path::Path,
    updates: &HashMap<(i32, i32), AnvilChunkRecord>,
    existing: Option<&[u8]>,
) -> Result<(), String> {
    let raw_updates: HashMap<(i32, i32), megu_state_store::region::RawChunkRecord> = updates
        .iter()
        .map(|(&k, v)| (k, anvil_to_raw_record(v)))
        .collect();
    megu_state_store::region::update_region_file_raw_with_existing_core(
        path,
        &raw_updates,
        existing,
        &anvil_compress,
    )
}

fn read_region_file_tolerant(path: &std::path::Path) -> Result<(AnvilRegion, Vec<String>), String> {
    megu_state_store::region::read_region_file_tolerant_core(path, &anvil_decompress)
        .map(|(r, errs)| (raw_to_anvil_region(r), errs))
}
