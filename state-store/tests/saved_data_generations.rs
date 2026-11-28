// SPDX-License-Identifier: LGPL-3.0-or-later
//! Saved-data generation and deletion-tombstone integration tests.
//!
//! These drive only the public `data/` store API, so they pin the contract the
//! server's save orchestration depends on: a save either publishes a new
//! generation or leaves the previous one exactly intact, a deleted document
//! stays deleted across a stale copy of it, a refused document or manifest is
//! preserved rather than silently dropped or overwritten, and concurrent
//! writers can never expose a partial document.

use megu_state_store::anvil_inspect::{encode_data_value_to_nbt, gzip_encode_stored};
use megu_state_store::datafix::{DataValue, DV_26_3};
use megu_state_store::saved_data::{
    dimension_storage_root, saved_data_dir_for_dimension, SavedDataEnvelope, SavedDataError,
    SavedDataLimits, SavedDataStore, GZIP_MAGIC, MAX_SAVED_DATA_ENVELOPE_BYTES,
    MAX_SAVED_DATA_FILES, MAX_SAVED_DATA_FILES_CEILING, MAX_SAVED_DATA_MANIFEST_BYTES,
    QUARANTINE_SUFFIX, SAVED_DATA_MANIFEST_FILE, SAVED_DATA_MANIFEST_MAGIC,
};
use megu_state_store::vanilla_schema::{unknown_keys_to_preserve, SchemaScope};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "megu-saved-data-integration-{}-{}-{tag}",
            std::process::id(),
            DIR_COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn manifest(&self) -> PathBuf {
        self.0.join(SAVED_DATA_MANIFEST_FILE)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn map(
    entries: impl IntoIterator<Item = (&'static str, DataValue)>,
) -> BTreeMap<String, DataValue> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn envelope(name: &str, value: i64) -> SavedDataEnvelope {
    SavedDataEnvelope::new(name, 3955, map([("value", DataValue::Int(value))])).unwrap()
}

/// A mod document: vanilla `data`/`DataVersion` plus an undocumented root key
/// and a namespaced payload key that must survive every save cycle verbatim.
fn mod_root() -> BTreeMap<String, DataValue> {
    let mut root = BTreeMap::new();
    root.insert(
        "data".to_owned(),
        DataValue::Map(map([(
            "mymod:state",
            DataValue::Map(map([("saved", DataValue::Int(41))])),
        )])),
    );
    root.insert("DataVersion".to_owned(), DataValue::Int(3955));
    root.insert(
        "mymod_meta".to_owned(),
        DataValue::Map(map([("owner", DataValue::Str("mymod".into()))])),
    );
    root
}

#[test]
fn one_generation_per_successful_save_and_unknown_mod_data_survives() {
    let dir = TestDir::new("generation");
    let mut store = SavedDataStore::new();
    store
        .insert(SavedDataEnvelope::from_root("mymod_state", mod_root()).unwrap())
        .unwrap();
    assert_eq!(store.generation(), 0);
    store.save_to_dir(dir.path()).unwrap();
    assert_eq!(store.generation(), 1);

    // The manifest is sealed, sits beside the documents and is not a `.dat`
    // document, so vanilla and `load_dir` both ignore it as one.
    let raw = std::fs::read(dir.manifest()).unwrap();
    assert_eq!(&raw[..4], &SAVED_DATA_MANIFEST_MAGIC);
    assert!(dir.path().join("mymod_state.dat").is_file());

    let reloaded = SavedDataStore::load_dir(dir.path()).unwrap();
    assert_eq!(reloaded, store);
    assert_eq!(reloaded.generation(), 1);
    let preserved = reloaded.get("mymod_state").unwrap();
    assert_eq!(preserved.to_root(), mod_root());
    assert_eq!(
        preserved
            .preserved()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>(),
        unknown_keys_to_preserve(
            SchemaScope::AuxMap,
            ["data", "DataVersion", "mymod_meta"].into_iter()
        )
    );
    assert!(preserved.data().contains_key("mymod:state"));
}

#[test]
fn a_deleted_document_stays_deleted_across_a_stale_copy() {
    let dir = TestDir::new("tombstone");
    let mut store = SavedDataStore::new();
    store.insert(envelope("scoreboard", 7)).unwrap();
    store.insert(envelope("map_7", 7)).unwrap();
    store.save_to_dir(dir.path()).unwrap();
    let stale = std::fs::read(dir.path().join("map_7.dat")).unwrap();

    store.remove("map_7").unwrap();
    assert!(store.is_tombstoned("map_7"));
    store.save_to_dir(dir.path()).unwrap();
    assert_eq!(store.generation(), 2);
    assert!(!dir.path().join("map_7.dat").exists());

    let mut reloaded = SavedDataStore::load_dir(dir.path()).unwrap();
    assert!(reloaded.get("map_7").is_none());
    assert_eq!(reloaded.tombstones().collect::<Vec<_>>(), vec!["map_7"]);
    assert_eq!(reloaded, store);

    // A stale copy — a restored backup or a half-applied save — cannot
    // resurrect the deleted document, and the next save removes it again.
    std::fs::write(dir.path().join("map_7.dat"), &stale).unwrap();
    reloaded = SavedDataStore::load_dir(dir.path()).unwrap();
    assert!(reloaded.get("map_7").is_none());
    reloaded.save_to_dir(dir.path()).unwrap();
    assert!(!dir.path().join("map_7.dat").exists());

    // Only an explicit resurrection brings the name back.
    assert!(reloaded.clear_tombstone("map_7"));
    reloaded.insert(envelope("map_7", 9)).unwrap();
    reloaded.save_to_dir(dir.path()).unwrap();
    let resurrected = SavedDataStore::load_dir(dir.path()).unwrap();
    assert_eq!(resurrected, reloaded);
    assert!(resurrected.get("map_7").is_some());
    assert!(!resurrected.is_tombstoned("map_7"));
}

#[test]
fn a_refused_manifest_or_document_never_poisons_a_later_save() {
    let dir = TestDir::new("recovery");
    let mut store = SavedDataStore::new();
    store.insert(envelope("scoreboard", 3)).unwrap();
    store.insert(envelope("map_7", 3)).unwrap();
    store.save_to_dir(dir.path()).unwrap();

    // A corrupt manifest is rejected fail-closed ...
    let mut corrupt = std::fs::read(dir.manifest()).unwrap();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0x01;
    std::fs::write(dir.manifest(), &corrupt).unwrap();
    assert!(matches!(
        SavedDataStore::load_dir(dir.path()).unwrap_err(),
        SavedDataError::MalformedManifest { .. }
    ));
    // ... the recovery load preserves the bytes and loads the documents ...
    let (mut recovered, quarantined) = SavedDataStore::load_dir_quarantining(dir.path()).unwrap();
    assert_eq!(quarantined, vec![dir.manifest()]);
    let preserved_manifest = dir
        .manifest()
        .with_file_name(format!("{SAVED_DATA_MANIFEST_FILE}{QUARANTINE_SUFFIX}"));
    assert_eq!(std::fs::read(&preserved_manifest).unwrap(), corrupt);
    assert_eq!(recovered.generation(), 0);
    // ... and a later save still publishes, so the world keeps saving.
    recovered.save_to_dir(dir.path()).unwrap();
    assert_eq!(recovered.generation(), 1);
    assert_eq!(SavedDataStore::load_dir(dir.path()).unwrap(), recovered);

    // The same holds for one corrupt document: refused, kept, and not able to
    // block the documents around it or a later save.
    let corrupt_document = b"not an nbt document".to_vec();
    std::fs::write(dir.path().join("map_7.dat"), &corrupt_document).unwrap();
    assert!(matches!(
        SavedDataStore::load_dir(dir.path()).unwrap_err(),
        SavedDataError::MalformedDocument { .. }
    ));
    let (mut recovered, quarantined) = SavedDataStore::load_dir_quarantining(dir.path()).unwrap();
    assert_eq!(quarantined, vec![dir.path().join("map_7.dat")]);
    assert_eq!(
        std::fs::read(dir.path().join(format!("map_7.dat{QUARANTINE_SUFFIX}"))).unwrap(),
        corrupt_document
    );
    assert!(recovered.get("scoreboard").is_some());
    assert!(recovered.get("map_7").is_none());
    recovered.insert(envelope("map_8", 1)).unwrap();
    recovered.save_to_dir(dir.path()).unwrap();
    assert_eq!(SavedDataStore::load_dir(dir.path()).unwrap(), recovered);
}

#[test]
fn a_failed_write_leaves_the_published_generation_untouched() {
    let dir = TestDir::new("storage-full");
    let mut store = SavedDataStore::new();
    store.insert(envelope("alpha", 1)).unwrap();
    store.insert(envelope("beta", 1)).unwrap();
    store.save_to_dir(dir.path()).unwrap();
    let before = store.clone();
    let published = [
        std::fs::read(dir.path().join("alpha.dat")).unwrap(),
        std::fs::read(dir.path().join("beta.dat")).unwrap(),
    ];
    let manifest_before = std::fs::read(dir.manifest()).unwrap();

    store.insert(envelope("alpha", 2)).unwrap();
    store.insert(envelope("beta", 2)).unwrap();
    let mut writes = 0usize;
    let error = store
        .save_to_dir_with(dir.path(), |path, bytes| {
            writes += 1;
            if writes == 2 {
                // What an exhausted filesystem reports mid-save.
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
            }
            megu_state_store::migrate::write_file_atomic(path, bytes)
        })
        .unwrap_err();
    assert!(matches!(error, SavedDataError::Io { .. }), "{error:?}");
    assert_eq!(writes, 2);

    // Nothing canonical moved: same generation, same documents, same manifest.
    assert_eq!(store.generation(), 1);
    assert_eq!(
        std::fs::read(dir.path().join("alpha.dat")).unwrap(),
        published[0]
    );
    assert_eq!(
        std::fs::read(dir.path().join("beta.dat")).unwrap(),
        published[1]
    );
    assert_eq!(std::fs::read(dir.manifest()).unwrap(), manifest_before);
    assert_eq!(SavedDataStore::load_dir(dir.path()).unwrap(), before);

    // A retry publishes the new generation.
    store.save_to_dir(dir.path()).unwrap();
    assert_eq!(store.generation(), 2);
    assert_eq!(SavedDataStore::load_dir(dir.path()).unwrap(), store);
}

#[test]
fn concurrent_writers_never_expose_a_partial_document() {
    let dir = TestDir::new("concurrent");
    let writers = 4usize;
    let rounds = 8usize;
    let payloads: Vec<String> = (0..writers)
        .map(|writer| char::from(b'a' + writer as u8).to_string().repeat(4096))
        .collect();
    let mut handles = Vec::with_capacity(writers);
    for payload in payloads.iter() {
        let payload = payload.clone();
        let path = dir.path().to_path_buf();
        handles.push(std::thread::spawn(move || {
            let mut store = SavedDataStore::new();
            for _ in 0..rounds {
                store
                    .insert(
                        SavedDataEnvelope::new(
                            "shared",
                            3955,
                            map([("blob", DataValue::Str(payload.clone()))]),
                        )
                        .unwrap(),
                    )
                    .unwrap();
                store.save_to_dir(&path).unwrap();
            }
        }));
    }

    // Read while the writers replace the same document: every load either has
    // no document yet or exactly one writer's payload — never a torn one.
    let mut observed = 0usize;
    let mut spins = 0usize;
    loop {
        let store = match SavedDataStore::load_dir(dir.path()) {
            Ok(store) => store,
            Err(error) => panic!("a concurrent save exposed an unreadable directory: {error}"),
        };
        if let Some(document) = store.get("shared") {
            match document.field("blob") {
                Some(DataValue::Str(text)) => assert!(
                    payloads.iter().any(|payload| payload == text),
                    "a torn or interleaved document was published"
                ),
                other => panic!("unexpected payload: {other:?}"),
            }
            observed += 1;
        }
        if handles.iter().all(|handle| handle.is_finished()) && observed > 0 {
            break;
        }
        spins += 1;
        assert!(spins < 1_000_000, "no writer ever published a document");
    }
    for handle in handles {
        handle.join().expect("writer thread");
    }

    let published = SavedDataStore::load_dir(dir.path()).unwrap();
    match published.get("shared").unwrap().field("blob") {
        Some(DataValue::Str(text)) => assert!(payloads.iter().any(|payload| payload == text)),
        other => panic!("unexpected final payload: {other:?}"),
    }
    assert!(published.generation() >= 1);
    // No staging directory or temp file survives a completed save.
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name();
        let name = name.to_string_lossy();
        assert!(!name.contains("saved-data-staging"), "{name}");
        assert!(!name.contains("migrate-tmp"), "{name}");
    }
}

#[test]
fn dimension_data_directories_match_the_vanilla_layout() {
    let root = Path::new("/world");
    // `LevelStorageSource.LevelStorage#getDimensionPath`: overworld at the world
    // root, nether/end at their historical DIM-* directories, everything else
    // under `dimensions/<namespace>/<path>`.
    for (dimension, expect) in [
        ("minecraft:overworld", "/world/data"),
        ("minecraft:the_nether", "/world/DIM-1/data"),
        ("minecraft:the_end", "/world/DIM1/data"),
        ("ad_astra:moon", "/world/dimensions/ad_astra/moon/data"),
        (
            "twilightforest:twilight_forest/deep",
            "/world/dimensions/twilightforest/twilight_forest/deep/data",
        ),
    ] {
        assert_eq!(
            saved_data_dir_for_dimension(root, dimension).unwrap(),
            Path::new(expect),
            "{dimension}"
        );
    }

    // Fail-closed: an id that cannot name a directory inside a world never
    // reaches the filesystem, so it cannot steer a save outside it.
    for bad in [
        "",
        "overworld",
        "minecraft:",
        ":moon",
        "Minecraft:overworld",
        "minecraft:../evil",
        "minecraft:the_nether/..",
        "minecraft:a b",
        "minecraft:overworld:extra",
        "a//b",
    ] {
        assert!(
            dimension_storage_root(bad).is_err(),
            "{bad:?} must not resolve"
        );
    }
    assert_eq!(
        dimension_storage_root("minecraft:overworld").unwrap(),
        Path::new("")
    );
}

#[test]
fn per_dimension_stores_do_not_share_documents_or_tombstones() {
    let world = TestDir::new("dimensions");
    let mut overworld = SavedDataStore::new();
    overworld
        .insert(
            SavedDataEnvelope::new("scoreboard", 3955, map([("value", DataValue::Int(1))]))
                .unwrap(),
        )
        .unwrap();
    let mut nether = SavedDataStore::new();
    nether
        .insert(
            SavedDataEnvelope::new("scoreboard", 3955, map([("value", DataValue::Int(2))]))
                .unwrap(),
        )
        .unwrap();
    overworld
        .save_dimension(world.path(), "minecraft:overworld")
        .unwrap();
    nether
        .save_dimension(world.path(), "minecraft:the_nether")
        .unwrap();
    assert!(world.path().join("data/scoreboard.dat").is_file());
    assert!(world.path().join("DIM-1/data/scoreboard.dat").is_file());

    // Deleting the overworld document tombstones only the overworld.
    overworld.remove("scoreboard");
    overworld
        .save_dimension(world.path(), "minecraft:overworld")
        .unwrap();
    assert!(!world.path().join("data/scoreboard.dat").exists());
    assert!(world.path().join("DIM-1/data/scoreboard.dat").is_file());

    let reloaded_overworld =
        SavedDataStore::load_dimension(world.path(), "minecraft:overworld").unwrap();
    assert!(reloaded_overworld.is_tombstoned("scoreboard"));
    assert!(reloaded_overworld.get("scoreboard").is_none());
    let reloaded_nether =
        SavedDataStore::load_dimension(world.path(), "minecraft:the_nether").unwrap();
    assert!(!reloaded_nether.is_tombstoned("scoreboard"));
    assert_eq!(
        reloaded_nether.get("scoreboard").unwrap().field("value"),
        Some(&DataValue::Int(2))
    );

    // A dimension with no directory is an empty store, and one that never
    // saved has no generation.
    let end = SavedDataStore::load_dimension(world.path(), "minecraft:the_end").unwrap();
    assert!(end.is_empty());
    assert_eq!(end.generation(), 0);
    assert!(!world.path().join("DIM1/data").exists());

    // An unsafe dimension id is refused before any path is joined.
    assert!(SavedDataStore::load_dimension(world.path(), "../escape").is_err());
    assert!(overworld
        .save_dimension(world.path(), "minecraft/overworld")
        .is_err());
}

#[test]
fn limits_raise_the_file_budget_without_unbounding_it() {
    let dir = TestDir::new("limits");
    // The default budget refuses the document past its cap ...
    let mut store = SavedDataStore::new();
    for index in 0..MAX_SAVED_DATA_FILES {
        store
            .insert(envelope(&format!("file_{index}"), index as i64))
            .unwrap();
    }
    assert!(matches!(
        store.insert(envelope("one_too_many", 0)),
        Err(SavedDataError::TooManyFiles { max, .. }) if max == MAX_SAVED_DATA_FILES
    ));

    // ... and a raised budget admits it, then refuses at *its* cap.
    let raised = SavedDataLimits::DEFAULT.with_max_files(MAX_SAVED_DATA_FILES + 2);
    let mut store = SavedDataStore::with_limits(raised).unwrap();
    for index in 0..MAX_SAVED_DATA_FILES + 2 {
        store
            .insert(envelope(&format!("file_{index}"), index as i64))
            .unwrap();
    }
    assert_eq!(store.len(), MAX_SAVED_DATA_FILES + 2);
    assert!(matches!(
        store.insert(envelope("one_too_many", 0)),
        Err(SavedDataError::TooManyFiles { max, .. }) if max == MAX_SAVED_DATA_FILES + 2
    ));

    // Lowering a budget below the current contents is refused and leaves the
    // store exactly as it was.
    let before = store.clone();
    assert!(matches!(
        store.set_limits(SavedDataLimits::DEFAULT.with_max_files(2)),
        Err(SavedDataError::TooManyFiles { .. })
    ));
    assert_eq!(store, before);
    assert_eq!(store.limits().max_files, MAX_SAVED_DATA_FILES + 2);

    // No budget may pass its absolute ceiling, so "configurable" is never
    // "unbounded"; the store is not created at all.
    for invalid in [
        SavedDataLimits::DEFAULT.with_max_files(0),
        SavedDataLimits::DEFAULT.with_max_files(MAX_SAVED_DATA_FILES_CEILING + 1),
        SavedDataLimits::default().with_max_tombstones(0),
        SavedDataLimits::default().with_max_envelope_bytes(0),
        // The aggregate budget cannot be smaller than one document.
        SavedDataLimits::DEFAULT
            .with_max_envelope_bytes(4096)
            .with_max_store_bytes(1024),
        SavedDataLimits::DEFAULT.with_max_store_bytes(usize::MAX),
    ] {
        assert!(
            matches!(
                SavedDataStore::with_limits(invalid),
                Err(SavedDataError::InvalidLimits { .. })
            ),
            "{invalid:?}"
        );
        assert!(invalid.validate().is_err());
    }

    // A raised budget survives a save/load cycle with the same fail-closed
    // manifest and tombstones.
    store.remove("file_0");
    store.save_to_dir(dir.path()).unwrap();
    let reloaded = SavedDataStore::load_dir_with_limits(dir.path(), raised).unwrap();
    assert_eq!(reloaded, store);
    assert_eq!(reloaded.limits(), raised);
    assert!(reloaded.is_tombstoned("file_0"));
    // Loading the same directory under the default budget refuses it, instead
    // of silently dropping the extra documents.
    assert!(matches!(
        SavedDataStore::load_dir(dir.path()),
        Err(SavedDataError::TooManyFiles { max, .. }) if max == MAX_SAVED_DATA_FILES
    ));
}

#[test]
fn a_tighter_document_budget_still_quarantines_rather_than_dropping_bytes() {
    let dir = TestDir::new("tight-budget");
    let mut store = SavedDataStore::new();
    store
        .insert(
            SavedDataEnvelope::new(
                "big",
                3955,
                map([("blob", DataValue::Str("x".repeat(4096)))]),
            )
            .unwrap(),
        )
        .unwrap();
    store.save_to_dir(dir.path()).unwrap();
    let original = std::fs::read(dir.path().join("big.dat")).unwrap();
    let tight = SavedDataLimits::DEFAULT.with_max_envelope_bytes(1024);
    assert!(tight.validate().is_ok());

    // The strict loader refuses the over-budget document ...
    assert!(matches!(
        SavedDataStore::load_dir_with_limits(dir.path(), tight),
        Err(SavedDataError::PayloadTooLarge { max, .. }) if max == 1024
    ));
    // ... and the recovery path preserves its exact bytes instead of deleting
    // or truncating them.
    let (recovered, quarantined) =
        SavedDataStore::load_dir_quarantining_with_limits(dir.path(), tight).unwrap();
    assert!(recovered.is_empty());
    assert_eq!(quarantined, vec![dir.path().join("big.dat")]);
    let preserved = dir.path().join(format!("big.dat{QUARANTINE_SUFFIX}"));
    assert_eq!(std::fs::read(&preserved).unwrap(), original);
    assert!(!dir.path().join("big.dat").exists());
}

#[test]
fn vanilla_documents_are_gzip_envelopes_carrying_the_current_data_version() {
    let envelope = SavedDataEnvelope::new(
        "scoreboard",
        3955,
        map([("Objectives", DataValue::List(Vec::new()))]),
    )
    .unwrap();

    // The writer emits the real vanilla carriage form: a gzip member whose
    // root has the `data` compound and one integer `DataVersion`.
    let bytes = envelope.to_nbt_bytes().unwrap();
    assert_eq!(&bytes[..2], &GZIP_MAGIC);
    let parsed = SavedDataEnvelope::from_vanilla_document("scoreboard", &bytes).unwrap();
    assert_eq!(parsed, envelope);
    assert!(matches!(
        parsed.to_root().get("data"),
        Some(DataValue::Map(_))
    ));

    // A save-time datafixer can stamp the current target version into the
    // emitted document without mutating the in-memory envelope.
    let stamped = envelope.to_nbt_bytes_with_data_version(DV_26_3).unwrap();
    let parsed = SavedDataEnvelope::from_vanilla_document("scoreboard", &stamped).unwrap();
    assert_eq!(parsed.data_version(), DV_26_3);
    assert_eq!(parsed.field("Objectives"), envelope.field("Objectives"));
    assert_eq!(envelope.data_version(), 3955);

    // Raw NBT is accepted by the tolerant loader but not by the strict
    // vanilla-shape reader (vanilla opens gzip only).
    let raw = encode_data_value_to_nbt("", &DataValue::Map(envelope.to_root())).unwrap();
    assert!(SavedDataEnvelope::from_vanilla_document("scoreboard", &raw).is_err());
    assert_eq!(
        SavedDataEnvelope::from_nbt_bytes("scoreboard", &raw).unwrap(),
        envelope
    );

    // The envelope keys are required, not merely conventional.
    let mut without_data = envelope.to_root();
    without_data.remove("data");
    let mut without_version = envelope.to_root();
    without_version.remove("DataVersion");
    for broken in [without_data, without_version] {
        let document =
            gzip_encode_stored(&encode_data_value_to_nbt("", &DataValue::Map(broken)).unwrap());
        assert!(SavedDataEnvelope::from_vanilla_document("scoreboard", &document).is_err());
    }
    // A negative stamp is refused before it can reach the bytes.
    assert_eq!(
        envelope.to_nbt_bytes_with_data_version(-1).unwrap_err(),
        SavedDataError::NegativeDataVersion(-1)
    );
}

#[test]
fn an_oversized_manifest_is_refused_and_quarantined() {
    let dir = TestDir::new("oversized-manifest");
    let mut store = SavedDataStore::new();
    store
        .insert(
            SavedDataEnvelope::new("scoreboard", 3955, map([("value", DataValue::Int(1))]))
                .unwrap(),
        )
        .unwrap();
    store.save_to_dir(dir.path()).unwrap();

    // A hostile (or half-written) manifest past the read cap is refused from
    // its metadata, before the bytes are allocated.
    let oversized = vec![0u8; MAX_SAVED_DATA_MANIFEST_BYTES + 1];
    std::fs::write(dir.manifest(), &oversized).unwrap();
    let quarantined_manifest = dir
        .path()
        .join(format!("{SAVED_DATA_MANIFEST_FILE}{QUARANTINE_SUFFIX}"));
    assert!(matches!(
        SavedDataStore::load_dir(dir.path()).unwrap_err(),
        SavedDataError::MalformedManifest { .. }
    ));

    // The recovery path preserves it verbatim and keeps loading the documents;
    // the quarantined manifest supplies no trusted generation.
    let (mut recovered, quarantined) = SavedDataStore::load_dir_quarantining(dir.path()).unwrap();
    assert_eq!(quarantined, vec![dir.manifest()]);
    assert_eq!(recovered.generation(), 0);
    assert!(recovered.get("scoreboard").is_some());
    assert_eq!(std::fs::read(&quarantined_manifest).unwrap(), oversized);

    // The next save publishes a fresh generation; the quarantined bytes stay.
    recovered.save_to_dir(dir.path()).unwrap();
    assert_eq!(recovered.generation(), 1);
    assert_eq!(SavedDataStore::load_dir(dir.path()).unwrap(), recovered);
    assert_eq!(std::fs::read(&quarantined_manifest).unwrap(), oversized);
}

#[test]
fn the_default_envelope_budget_is_still_the_vanilla_safe_cap() {
    // The default limit stays the documented constant, so a world saved before
    // this change loads with exactly the same budget.
    assert_eq!(
        SavedDataLimits::DEFAULT.max_envelope_bytes,
        MAX_SAVED_DATA_ENVELOPE_BYTES
    );
    assert_eq!(SavedDataLimits::DEFAULT.max_files, MAX_SAVED_DATA_FILES);
    assert!(SavedDataLimits::DEFAULT.validate().is_ok());
    // The legacy root-save import budget (256 files / 8 MiB per document) is a
    // named preset, so adopting the store is not also a cap change.
    assert!(SavedDataLimits::ANVIL_IMPORT_COMPAT.validate().is_ok());
    assert_eq!(
        SavedDataLimits::ANVIL_IMPORT_COMPAT.max_envelope_bytes,
        8 * 1024 * 1024
    );
    assert_eq!(SavedDataLimits::ANVIL_IMPORT_COMPAT.max_files, 256);
    // The raised preset is legal and still bounded.
    assert!(SavedDataLimits::MODDED.validate().is_ok());
    const {
        assert!(SavedDataLimits::MODDED.max_files > SavedDataLimits::DEFAULT.max_files);
        assert!(SavedDataLimits::MODDED.max_files <= MAX_SAVED_DATA_FILES_CEILING);
        assert!(
            SavedDataLimits::MODDED.max_envelope_bytes
                <= megu_state_store::saved_data::MAX_SAVED_DATA_ENVELOPE_BYTES_CEILING
        );
    }
}
