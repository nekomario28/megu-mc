// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure per-dimension `data/*.dat` SavedData lane over `megu_state_store::saved_data`.
//! World import/export orchestration stays in the server crate.

use super::misc::anvil_safe_path_segment;
use super::nbt::{
    classify_anvil_data_version, AnvilVersionSupport, ANVIL_SCOREBOARD_DAT_NAME,
};
use super::region::anvil_atomic_write;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

pub type AnvilSavedDataEnvelope = crate::saved_data::SavedDataEnvelope;
/// One dimension's envelopes: `data` + `DataVersion`, unknown root keys preserved.
pub type AnvilSavedDataStore = crate::saved_data::SavedDataStore;
/// The count/size budgets one dimension's store enforces.
pub type AnvilSavedDataLimits = crate::saved_data::SavedDataLimits;

/// The budgets an anvil import/export runs under by default: the leaf's
/// `ANVIL_IMPORT_COMPAT` preset, i.e. the 256-document / 8 MiB-per-document /
/// 64 MiB-per-store budgets this lane enforced before it adopted
/// `SavedDataLimits`, so adopting the leaf changed no cap. A world that needs more
/// passes `SavedDataLimits::MODDED` to `import_anvil_world_with_limits` or through
/// `AnvilExportOptions::saved_data_limits`.
pub fn anvil_saved_data_limits() -> AnvilSavedDataLimits {
    AnvilSavedDataLimits::ANVIL_IMPORT_COMPAT
}

/// One dimension's `data/` directory between an import and the next write.
///
/// `store` holds the documents that passed the strict vanilla envelope and the
/// configured caps. `verbatim` holds the ones this codec cannot model — raw NBT, a
/// missing `data`/`DataVersion`, a `DataVersion` from a release whose `data/`
/// schema this codec does not know, or a document a configured cap refused. Their
/// exact bytes go back out unchanged and each one is reported, so a save cycle
/// never silently drops data it failed to understand.
#[derive(Clone, Debug)]
pub struct AnvilSavedDataLane {
    pub store: AnvilSavedDataStore,
    pub verbatim: BTreeMap<String, Vec<u8>>,
}

impl AnvilSavedDataLane {
    /// An empty lane whose store enforces `limits`; an over-ceiling budget is
    /// refused rather than silently clamped.
    pub fn new(limits: AnvilSavedDataLimits) -> Result<AnvilSavedDataLane, String> {
        Ok(AnvilSavedDataLane {
            store: AnvilSavedDataStore::with_limits(limits)
                .map_err(|error| format!("invalid SavedData limits: {error}"))?,
            verbatim: std::collections::BTreeMap::new(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty() && self.verbatim.is_empty()
    }

    /// Aggregate bytes the refused documents occupy.
    pub fn verbatim_bytes(&self) -> usize {
        self.verbatim.values().map(Vec::len).sum()
    }
}

/// The retained `(dimension, name)` documents. Vanilla's per-`ServerLevel`
/// `DimensionDataStorage` is the key's first half, so a document in one dimension
/// never hides, replaces or tombstones another dimension's document of the same
/// name — and each dimension's `data/` directory is written back on its own.
pub static ANVIL_SAVED_DATA: OnceLock<Mutex<std::collections::BTreeMap<String, AnvilSavedDataLane>>> =
    OnceLock::new();
pub fn anvil_saved_data() -> &'static Mutex<std::collections::BTreeMap<String, AnvilSavedDataLane>> {
    ANVIL_SAVED_DATA.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

/// Read one `data/<name>.dat` under a per-document budget. A file over the budget
/// is refused from its metadata, before any of it is read.
pub fn anvil_saved_data_read(path: &std::path::Path, cap: usize) -> Result<Vec<u8>, String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("cannot stat SavedData: {error}"))?;
    if !metadata.is_file() {
        return Err("not a regular file".to_owned());
    }
    if metadata.len() > cap as u64 {
        return Err(format!(
            "SavedData is {} bytes, over the {cap}-byte document budget",
            metadata.len()
        ));
    }
    std::fs::read(path).map_err(|error| format!("cannot read SavedData: {error}"))
}

/// Keep one document whose envelope this codec cannot model, under the same
/// count/byte budgets the envelope store runs under. A refused document that would
/// breach those budgets is reported instead of being dropped in silence.
pub fn anvil_saved_data_preserve(
    lane: &mut AnvilSavedDataLane,
    limits: AnvilSavedDataLimits,
    name: &str,
    bytes: &[u8],
    path: &std::path::Path,
    errors: &mut Vec<String>,
) {
    if lane.verbatim.len() >= limits.max_files
        || lane.verbatim_bytes() + bytes.len() > limits.max_store_bytes
    {
        errors.push(format!(
            "{}: more than {} refused SavedData documents or {} bytes in one dimension; \
             the rest is skipped",
            path.display(),
            limits.max_files,
            limits.max_store_bytes
        ));
        return;
    }
    lane.verbatim.insert(name.to_owned(), bytes.to_vec());
}

/// Scan one dimension's `data/` directory into a lane.
///
/// The directory comes from the leaf's `saved_data_dir_for_dimension`, so an unsafe
/// dimension id is refused instead of being spliced into a path, and a missing
/// directory is simply a dimension with no aux data. Each `*.dat` is read at most
/// `limits.max_envelope_bytes` and handed to the strict reader
/// ([`AnvilSavedDataEnvelope::from_vanilla_document`]: an RFC 1952 gzip member
/// whose root compound carries `data` and an integer `DataVersion`).
///
/// A document this codec cannot model is preserved, never dropped: its bytes are
/// kept verbatim and written back unchanged by the next save. That covers a raw or
/// truncated NBT document, a missing or mistyped `data`/`DataVersion`, a document a
/// configured cap refused, and a `DataVersion` from a release outside this codec's
/// schema table — the last one is never re-stamped, because this codec runs no
/// `data/` datafixer and writing the current version into it would assert a
/// conversion that never ran.
pub fn anvil_import_saved_data_dimension_core(
    world_root: &std::path::Path,
    dimension: &str,
    limits: AnvilSavedDataLimits,
    errors: &mut Vec<String>,
    saved_data_files: &mut BTreeMap<String, usize>,
) -> Result<AnvilSavedDataLane, String> {
    let mut lane = AnvilSavedDataLane::new(limits)?;
    let resolved =
        crate::saved_data::saved_data_dir_for_dimension(world_root, dimension);
    let dir = match resolved {
        Ok(dir) => dir,
        Err(error) => {
            errors.push(format!(
                "dimension '{dimension}': {error}; its SavedData is skipped"
            ));
            return Ok(lane);
        }
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(lane); // no data directory: this dimension carries no aux data
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "dat"))
        .collect();
    files.sort();
    for path in files {
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        // A stem that cannot name a document inside `data/` is not one: report it and
        // never echo it back into a path.
        if !anvil_safe_path_segment(name) {
            errors.push(format!(
                "{}: SavedData name is not a safe file name; skipping",
                path.display()
            ));
            continue;
        }
        let bytes = match anvil_saved_data_read(&path, limits.max_envelope_bytes) {
            Ok(bytes) => bytes,
            Err(error) => {
                errors.push(format!("{}: {error}; skipping", path.display()));
                continue;
            }
        };
        let envelope = match AnvilSavedDataEnvelope::from_vanilla_document(name, &bytes) {
            Ok(envelope) => envelope,
            Err(error) => {
                errors.push(format!(
                    "{}: not a vanilla SavedData envelope ({error}); \
                     preserving the document unchanged",
                    path.display()
                ));
                anvil_saved_data_preserve(&mut lane, limits, name, &bytes, &path, errors);
                continue;
            }
        };
        // The `DataVersion` decides whether the payload is a schema this codec knows.
        // An unknown release's document stays verbatim and unstamped.
        if !matches!(
            classify_anvil_data_version(envelope.data_version()),
            AnvilVersionSupport::Native | AnvilVersionSupport::Compatible
        ) {
            errors.push(format!(
                "{}: SavedData DataVersion {} is outside the releases this codec models; \
                 preserving the document unchanged",
                path.display(),
                envelope.data_version()
            ));
            anvil_saved_data_preserve(&mut lane, limits, name, &bytes, &path, errors);
            continue;
        }
        match lane.store.insert(envelope) {
            Ok(()) => {
                *saved_data_files.entry(dimension.to_owned()).or_insert(0) += 1;
            }
            Err(error) => {
                errors.push(format!(
                    "{}: {error}; preserving the document unchanged",
                    path.display()
                ));
                anvil_saved_data_preserve(&mut lane, limits, name, &bytes, &path, errors);
            }
        }
    }
    Ok(lane)
}

/// This lane's store with every envelope's `DataVersion` stamped to
/// `target_data_version`. Vanilla's own `SavedData.save` writes the running game's
/// version rather than the version the payload was read at, so a document this
/// codec models is written as the release the save claims; the subclass `data`
/// compound and every preserved root key are untouched.
pub fn anvil_saved_data_stamped(
    store: &AnvilSavedDataStore,
    target_data_version: i32,
) -> Result<AnvilSavedDataStore, String> {
    let mut stamped = store.clone();
    let names: Vec<String> = store.names().map(str::to_owned).collect();
    for name in names {
        let envelope = stamped
            .get_mut(&name)
            .ok_or_else(|| format!("{name}: envelope vanished"))?;
        envelope
            .set_data_version(target_data_version)
            .map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(stamped)
}

/// `true` when `dir` does not already hold this store's canonical documents and its
/// generation manifest, so a save has something to publish. An autosave that
/// touched no `SavedData` document therefore writes nothing at all.
pub fn anvil_saved_data_dir_stale(
    dir: &std::path::Path,
    store: &AnvilSavedDataStore,
) -> Result<bool, String> {
    if !dir
        .join(crate::saved_data::SAVED_DATA_MANIFEST_FILE)
        .is_file()
    {
        return Ok(true);
    }
    for name in store.names() {
        let envelope = store
            .get(name)
            .ok_or_else(|| format!("{name}: envelope vanished"))?;
        let canonical = envelope
            .to_nbt_bytes()
            .map_err(|error| format!("{name}: {error}"))?;
        match std::fs::read(dir.join(format!("{name}.dat"))) {
            Ok(existing) if existing == canonical => {}
            _ => return Ok(true),
        }
    }
    Ok(false)
}

/// Write every retained `(dimension, name)` document back under its own `data/`
/// directory — `<out>/data`, `<out>/DIM-1/data`, `<out>/DIM1/data` and
/// `<out>/dimensions/<namespace>/<path>/data` — and report how many files were
/// touched.
///
/// The envelopes are stamped to `options.target_data_version` and published through
/// the leaf's `SavedDataStore::save_to_dir`, which stages every document, installs
/// each with one atomic rename and publishes the sealed generation manifest last, so
/// a failed write leaves the previous generation's documents and manifest intact.
/// The refused documents go back out byte-for-byte through this codec's atomic
/// writer. A dimension with nothing to write creates no directory.
///
/// `scoreboard.dat` is the one document this pass does not publish: it is rebuilt
/// from the live scoreboard by [`anvil_write_scoreboard_dat`], so the imported copy
/// never reaches disk and cannot resurrect what gameplay deleted.
pub fn anvil_write_saved_data_core(
    out_root: &std::path::Path,
    target_data_version: i32,
    saved_data_limits: AnvilSavedDataLimits,
) -> Result<usize, String> {
    let lanes: Vec<(String, AnvilSavedDataLane)> = anvil_saved_data()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(dimension, lane)| (dimension.clone(), lane.clone()))
        .collect();
    let mut written = 0;
    for (dimension, lane) in lanes {
        if lane.is_empty() {
            continue;
        }
        let dir = crate::saved_data::saved_data_dir_for_dimension(out_root, &dimension)
            .map_err(|error| format!("{dimension}: {error}"))?;
        if !lane.verbatim.is_empty() {
            std::fs::create_dir_all(&dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        }
        for (name, bytes) in &lane.verbatim {
            // The scan rejected unsafe stems on the way in; re-check on the way out so a
            // lane seeded directly cannot escape `data/` either.
            if !anvil_safe_path_segment(name) {
                eprintln!("[spine] refusing to write SavedData with unsafe name '{name}'");
                continue;
            }
            if name == ANVIL_SCOREBOARD_DAT_NAME {
                // Owned by `anvil_write_scoreboard_dat`: the live scoreboard is the
                // canonical form, so publishing the imported bytes here would only
                // be overwritten by it — or, worse, resurrect what gameplay deleted.
                continue;
            }
            let path = dir.join(format!("{name}.dat"));
            if std::fs::read(&path).is_ok_and(|existing| existing == *bytes) {
                continue;
            }
            anvil_atomic_write(&path, bytes)?;
            written += 1;
        }
        if lane.store.is_empty() {
            continue;
        }
        // The export's configured budgets are the ones this write is held to, and a
        // lane that cannot meet them is refused instead of being truncated.
        let mut stamped = anvil_saved_data_stamped(&lane.store, target_data_version)?;
        stamped
            .set_limits(saved_data_limits)
            .map_err(|error| format!("{dimension}: {error}"))?;
        // `scoreboard.dat` leaves the lane here for the same reason: this file
        // rebuilds it from the live registries instead of passing the import through.
        stamped.remove(ANVIL_SCOREBOARD_DAT_NAME);
        if stamped.is_empty() {
            continue;
        }
        if !anvil_saved_data_dir_stale(&dir, &stamped)? {
            continue; // every document and the manifest are already on disk
        }
        stamped
            .save_to_dir(&dir)
            .map_err(|error| format!("{dimension}: {error}"))?;
        written += stamped.len();
    }
    Ok(written)
}

// ---------- `data/scoreboard.dat` (`ScoreboardSaveData`) ----------
//
// The scoreboard is a `SavedData` document, so the lane above would carry it
// through byte for byte — and a byte-for-byte copy is the defect: objectives,
// scores, display slots and teams change during gameplay, so an import that only
// preserved the file handed the next load the world's *pre-import* scoreboard, and
// an objective deleted in gameplay came back on the next save. This section models
// the document instead and re-encodes the live registries in vanilla's own layout.
//
// The shape is `ScoreboardSaveData` (obf `eyh`) `save(CompoundTag,
// HolderLookup.Provider)` as compiled in the pinned 1.21.1 jar:
//
//   { DataVersion: 3955,
//     data: { Objectives:   [ {Name, CriteriaName, DisplayName, RenderType,
//                              display_auto_update, format?} ],
//             PlayerScores: [ {Name, Objective, Score, Locked, display?,
//                              format?} ],
//             Teams:        [ {Name, DisplayName, TeamColor?,
//                              AllowFriendlyFire, SeeFriendlyInvisibles,
//                              MemberNamePrefix, MemberNameSuffix,
//                              NameTagVisibility, DeathMessageVisibility,
//                              CollisionRule, Players} ],
//             DisplaySlots: { <slot serialised name>: <objective name> } } }
//
// `DisplayName`, `MemberNamePrefix` and `MemberNameSuffix` are components that
// vanilla serialises with Gson (`wz$a.a`), so they are JSON strings on disk and
// plain text in the live registries: `anvil_component_json`/`anvil_component_text`
// are the seam. `Locked` is `ScoreboardScore.locked`, which starts `true` and is
// cleared by `ScoreAccess.unlock` — the inverse of this runtime's
// `trigger_enabled`. `format` and the per-score `display` component have no field
// here and are omitted on write, which vanilla reads back as "no override".

