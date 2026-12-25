// SPDX-License-Identifier: LGPL-3.0-or-later
// ----- Vanilla Anvil (.mca region + level.dat) import/export, 1.21.1 + 26.3 -----
//
// P3-A: a second persistence codec next to the Save v2 format (src/save_v2.rs).
// This reads a vanilla world directory (level.dat + region/*.mca, plus the
// DIM-1/DIM1 companions) into this server's overlay world state, and writes the
// same directory shape back out so a vanilla client/server can open the result.
// Both first-class targets share the layout: 1.21.1 (`DataVersion` 3955, the
// native write format) and latest vanilla 26.3 (`DataVersion` 5023).
// All binary NBT goes through the shared Java codec (src/nbt.rs) and flate2 — no
// new dependencies, no new modules (this file is `include!`d into main).

// The NBT model this codec needs is the shared one (src/nbt.rs covers all 13
// vanilla tag types): kept under a local name so the file reads self-contained.
type AnvilNbt = crate::nbt::Tag;

// One entity record's identity: the dimension it lives in and its UUID. Both
// entity registries (`ANVIL_ENTITIES`, `ANVIL_ENTITY_SPAWNS`) are keyed by it —
// a UUID alone would fold a Nether passenger into its Overworld twin.
type AnvilEntityKey = (DimId, [u8; 16]);
// The spawn ledger's storage shape: one locked set of spawned record identities.
// Not a `Registry` because entity identity is a set membership question, not a
// lookup to a stored value.
type AnvilSpawnLedger = OnceLock<Mutex<HashSet<AnvilEntityKey>>>;

// A region file's slot: `(dimension, region x, region z)`, i.e. the chunk
// coordinates in 32-chunk region units (`RegionFileStorage`'s `RegionPos`).
type AnvilRegionSlot = (DimId, i32, i32);
// One chunk column inside a region file.
type AnvilChunkColumn = (i32, i32);
// POI records per section Y inside one chunk column: the shape of one slot's
// `Sections` compound, grouped exactly as the writer files it.
type AnvilPoiSections = std::collections::BTreeMap<i32, Vec<AnvilPoiRecord>>;
// Every region file a POI save must touch: slot -> chunk column -> sections.
type AnvilPoiRegions = std::collections::BTreeMap<
    AnvilRegionSlot,
    std::collections::BTreeMap<AnvilChunkColumn, AnvilPoiSections>,
>;
// Every region file an entity save must touch: slot -> chunk column -> the
// compounds that column writes.
type AnvilEntityRegions = std::collections::BTreeMap<
    AnvilRegionSlot,
    std::collections::BTreeMap<AnvilChunkColumn, Vec<AnvilNbt>>,
>;

// The `version` field vanilla writes for this release, the DataVersion integer,
// and one sector's size in bytes.
const ANVIL_LEVEL_VERSION: i32 = 19133;
const ANVIL_DATA_VERSION: i32 = megu_core::version::TargetVersion::V1_21_1.data_version();
const ANVIL_SECTOR: usize = 4096;
// Decompression budgets: one chunk payload is at most 255 sectors (~1 MiB) on
// disk but can inflate far past that; level.dat is unbounded on disk. Both are
// far above anything a legitimate 1.21.1 file contains.
const ANVIL_CHUNK_NBT_BUDGET: usize = 64 << 20;
const ANVIL_LEVEL_NBT_BUDGET: usize = 256 << 20;

// Vanilla's `RegionFileVersion` type 4 wraps a slot in `lz4-java`'s
// `LZ4BlockOutputStream` / `LZ4BlockInputStream` (`RegionFileVersion.<clinit>`
// registers id 4 with those two wrappers). The stream is a *sequence* of
// self-delimiting blocks: every one carries its own 21-byte header — the
// 8-byte `LZ4Block` magic, a 1-byte `method | block-size-exponent` token, the
// LE compressed length, the LE original length and the LE XXH32 of the
// *uncompressed* block (lz4-java's `DEFAULT_SEED`) — and the whole stream ends
// with one empty header (both lengths zero, checksum zero) that
// `LZ4BlockOutputStream.finish()` appends. A chunk under 64 KiB is one block;
// a larger one is several. The block codec is `megu_core::lz4`; only this
// framing lives here.
const ANVIL_LZ4_MAGIC: [u8; 8] = *b"LZ4Block";
const ANVIL_LZ4_HEADER_LEN: usize = 21;
/// lz4-java's default block size: `LZ4BlockOutputStream(OutputStream)` uses
/// `1 << 16`, so one header covers at most 64 KiB of uncompressed input.
const ANVIL_LZ4_BLOCK_SIZE: usize = 64 << 10;
/// The token's low nibble is the block-size exponent (`10 + nibble`); 6 is
/// `1 << 16`, which is what every slot a 1.21.1 server writes carries.
const ANVIL_LZ4_TOKEN_LEVEL: u8 = 6;
/// The token's high nibble: the block is stored verbatim (it did not shrink).
const ANVIL_LZ4_METHOD_RAW: u8 = 0x10;
/// The token's high nibble: the block is LZ4 compressed.
const ANVIL_LZ4_METHOD_LZ4: u8 = 0x20;
/// lz4-java's `DEFAULT_SEED`, the seed of the per-block XXH32 trailer that
/// `LZ4BlockInputStream` verifies (`XXHashFactory.newStreamingHash32(...)`).
const ANVIL_LZ4_CHECK_SEED: u32 = 0x9747_b28c;

// The Anvil writers use fixed sibling staging names (`.tmp`, `_new`, `_old`).
// Keep each read/merge/write and level.dat rotation indivisible within this
// process so concurrent autosaves cannot reuse those names or merge against a
// stale region image. A single lock is deliberately conservative: region I/O
// is infrequent and the on-disk transaction must be correct first.
static ANVIL_SAVE_TRANSACTION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static ANVIL_ATOMIC_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn anvil_save_transaction_lock() -> std::sync::MutexGuard<'static, ()> {
    anvil_lock(&ANVIL_SAVE_TRANSACTION_LOCK)
}

/// Capture the on-disk Anvil world before importing or migrating it. The
/// caller supplies the timestamp so snapshot identities are deterministic.
fn anvil_take_world_snapshot(
    world_root: &std::path::Path,
    backup_root: &std::path::Path,
    label: &str,
    timestamp_secs: u64,
) -> Result<String, String> {
    use megu_state_store::world_snapshot::{SnapshotReason, WorldSnapshotStore};

    let store = WorldSnapshotStore::new(world_root, backup_root).map_err(|e| e.to_string())?;
    // A damaged or incomplete world must still be recoverable from a snapshot.
    // Record an unknown version instead of attributing it to this server's
    // default Anvil release when level.dat cannot be read.
    let mc_version = read_level_dat_path(&world_root.join("level.dat"))
        .map(|level| {
            AnvilSchemaVersion::from_data_version(level.data_version())
                .release_name()
                .to_string()
        })
        .unwrap_or_else(|_| "unknown".to_string());
    let manifest = store
        .create_snapshot(
            SnapshotReason::PreModChange {
                summary: label.to_string(),
            },
            &mc_version,
            timestamp_secs,
        )
        .map_err(|e| e.to_string())?;
    Ok(manifest.snapshot_id)
}

/// Validate the stored content hashes before restoring the complete world.
#[cfg(all(test, feature = "mod-suite", megu_vanilla_data))]
fn anvil_verify_and_restore_world_snapshot(
    world_root: &std::path::Path,
    backup_root: &std::path::Path,
    snapshot_id: &str,
    timestamp_secs: u64,
) -> Result<(), String> {
    use megu_state_store::world_snapshot::WorldSnapshotStore;

    let store = WorldSnapshotStore::new(world_root, backup_root).map_err(|e| e.to_string())?;
    store
        .verify_snapshot(snapshot_id)
        .map_err(|e| e.to_string())?;
    store
        .restore_snapshot(snapshot_id, timestamp_secs)
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------- DataVersion schema table ----------
//
// Vanilla stamps every `level.dat` and chunk record with a `DataVersion`
// integer that names the release's save schema. The codec writes 1.21.1
// natively and reads the releases whose section layout is identical — the
// 1.20.4-1.21.5 line plus latest vanilla 26.3, the second first-class
// target: all store `sections[].Y`, `block_states`/`biomes` palettes and the
// same packed `data` arrays. The table below maps each known milestone and
// classifies everything around it.

/// A Minecraft Java release line the anvil codec can name, keyed by the
/// `DataVersion` integer vanilla writes for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnvilSchemaVersion {
    V1_20_4,
    V1_20_6,
    V1_21,
    /// 1.21.1 (`DataVersion` 3955): the codec's native format.
    V1_21_1,
    V1_21_3,
    V1_21_4,
    V1_21_5,
    /// 26.3 (`DataVersion` 5023): the latest-vanilla release line, a
    /// supported target next to native 1.21.1.
    V26_3,
    /// A `DataVersion` this table does not list — a snapshot between
    /// milestones, an older save, or a release newer than the table.
    Unknown(i32),
}

impl AnvilSchemaVersion {
    fn data_version(self) -> i32 {
        match self {
            Self::V1_20_4 => 3700,
            Self::V1_20_6 => 3839,
            Self::V1_21 => 3953,
            Self::V1_21_1 => 3955,
            Self::V1_21_3 => 4082,
            Self::V1_21_4 => 4189,
            Self::V1_21_5 => 4325,
            Self::V26_3 => 5023,
            Self::Unknown(dv) => dv,
        }
    }

    /// The `Version.Name` vanilla writes for the milestone; a custom target
    /// has no release name to claim.
    fn release_name(self) -> &'static str {
        match self {
            Self::V1_20_4 => "1.20.4",
            Self::V1_20_6 => "1.20.6",
            Self::V1_21 => "1.21",
            Self::V1_21_1 => "1.21.1",
            Self::V1_21_3 => "1.21.3",
            Self::V1_21_4 => "1.21.4",
            Self::V1_21_5 => "1.21.5",
            Self::V26_3 => "26.3",
            Self::Unknown(_) => "custom",
        }
    }

    fn from_data_version(dv: i32) -> AnvilSchemaVersion {
        match dv {
            3700 => Self::V1_20_4,
            3839 => Self::V1_20_6,
            3953 => Self::V1_21,
            3955 => Self::V1_21_1,
            4082 => Self::V1_21_3,
            4189 => Self::V1_21_4,
            4325 => Self::V1_21_5,
            5023 => Self::V26_3,
            other => Self::Unknown(other),
        }
    }
}

/// How one observed `DataVersion` relates to what this codec reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnvilVersionSupport {
    /// `ANVIL_DATA_VERSION` itself: the codec's native 1.21.1 format.
    Native,
    /// A known milestone or a snapshot `DataVersion` between milestones: the
    /// section/palette schema this codec implements has not changed across the
    /// table, so decode is meaningful.
    Compatible,
    /// Older than the table's first milestone (or a missing/corrupt value):
    /// the save predates the section schema this codec assumes.
    LegacyUnsupported,
    /// Newer than the table's last milestone: an unlisted release whose schema
    /// cannot be assumed.
    FutureUnknown,
}

/// Classify an observed chunk or level.dat `DataVersion` against the schema
/// table. A value that is absent or corrupt decodes as 0 upstream and lands in
/// `LegacyUnsupported` here — recorded, never silently upgraded to a known one.
fn classify_anvil_data_version(dv: i32) -> AnvilVersionSupport {
    match AnvilSchemaVersion::from_data_version(dv) {
        AnvilSchemaVersion::V1_21_1 => AnvilVersionSupport::Native,
        AnvilSchemaVersion::Unknown(d)
            if d <= 0 || d < AnvilSchemaVersion::V1_20_4.data_version() =>
        {
            AnvilVersionSupport::LegacyUnsupported
        }
        AnvilSchemaVersion::Unknown(d) if d > AnvilSchemaVersion::V26_3.data_version() => {
            AnvilVersionSupport::FutureUnknown
        }
        _ => AnvilVersionSupport::Compatible,
    }
}

// ---------- small NBT accessors (AnvilNbt covers all 13 vanilla tags) ----------

fn anvil_str_of(t: &AnvilNbt) -> Option<String> {
    t.string().map(|s| String::from_utf16_lossy(&s.0))
}
fn anvil_i8(t: &AnvilNbt, key: &str) -> Option<i8> {
    match t.get(key) {
        Some(AnvilNbt::Byte(v)) => Some(*v),
        _ => None,
    }
}
fn anvil_i32(t: &AnvilNbt, key: &str) -> Option<i32> {
    t.get(key).and_then(AnvilNbt::int)
}
fn anvil_i64(t: &AnvilNbt, key: &str) -> Option<i64> {
    match t.get(key) {
        Some(AnvilNbt::Long(v)) => Some(*v),
        Some(AnvilNbt::Int(v)) => Some(i64::from(*v)),
        _ => None,
    }
}
fn anvil_f64(t: &AnvilNbt, key: &str) -> Option<f64> {
    match t.get(key) {
        Some(AnvilNbt::Double(v)) => Some(f64::from_bits(*v)),
        Some(AnvilNbt::Float(v)) => Some(f64::from(f32::from_bits(*v))),
        _ => None,
    }
}
fn anvil_f32(t: &AnvilNbt, key: &str) -> Option<f32> {
    match t.get(key) {
        Some(AnvilNbt::Float(v)) => Some(f32::from_bits(*v)),
        Some(AnvilNbt::Double(v)) => Some(f64::from_bits(*v) as f32),
        _ => None,
    }
}
fn anvil_str(t: &AnvilNbt, key: &str) -> Option<String> {
    t.get(key).and_then(anvil_str_of)
}
/// A numeric field coerced from any integer tag (Byte/Short/Int/Long), with
/// `fallback` for a missing or non-numeric entry.
fn anvil_num(t: &AnvilNbt, key: &str, fallback: i64) -> i64 {
    t.get(key).and_then(nbt_int_val).unwrap_or(fallback)
}
/// Write one compound entry keyed by a `&str`; the `NbtString` wrapper is pure
/// noise at every call site.
fn anvil_put(
    fields: &mut std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
    key: &str,
    value: AnvilNbt,
) {
    fields.insert(crate::nbt::NbtString::text(key), value);
}
/// Poison-tolerant guard for the module's global stores: a panic while a store
/// is held must never take the codec down.
fn anvil_lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn anvil_s(v: &str) -> AnvilNbt {
    AnvilNbt::String(crate::nbt::NbtString::text(v))
}
fn anvil_obj(pairs: &[(&str, AnvilNbt)]) -> AnvilNbt {
    AnvilNbt::Compound(
        pairs
            .iter()
            .map(|(k, v)| (crate::nbt::NbtString::text(k), v.clone()))
            .collect(),
    )
}
fn anvil_list(kind_items: Vec<AnvilNbt>) -> AnvilNbt {
    let kind = kind_items.first().map_or(0, AnvilNbt::id);
    AnvilNbt::List(kind, kind_items)
}

/// Lower one NBT subtree into the shared [`crate::json::J`] value shape so a
/// `level.dat` `WorldGenSettings` generator parses through the same code a
/// `world_preset` JSON does. Numeric tags become `J::Num`; compounds/arrays
/// recurse; tags with no JSON analogue (`End`, byte/int/long arrays) yield
/// `J::Null`.
fn anvil_nbt_to_j(t: &AnvilNbt) -> Option<crate::json::J> {
    use crate::json::J;
    Some(match t {
        AnvilNbt::End => J::Null,
        AnvilNbt::Byte(v) => J::Num(f64::from(*v)),
        AnvilNbt::Short(v) => J::Num(f64::from(*v)),
        AnvilNbt::Int(v) => J::Num(f64::from(*v)),
        AnvilNbt::Long(v) => J::Num(*v as f64),
        AnvilNbt::Float(v) => J::Num(f64::from(f32::from_bits(*v))),
        AnvilNbt::Double(v) => J::Num(f64::from_bits(*v)),
        AnvilNbt::ByteArray(_) | AnvilNbt::IntArray(_) | AnvilNbt::LongArray(_) => J::Null,
        AnvilNbt::String(s) => J::Str(s.to_utf8().unwrap_or_default()),
        AnvilNbt::List(_, items) => J::Arr(
            items
                .iter()
                .map(anvil_nbt_to_j)
                .collect::<Option<Vec<_>>>()?,
        ),
        AnvilNbt::Compound(map) => J::Obj(
            map.iter()
                .map(|(k, v)| Some((k.to_utf8().ok()?, anvil_nbt_to_j(v)?)))
                .collect::<Option<Vec<_>>>()?,
        ),
    })
}

// ---------- bit-packed LongArray (1.16+ non-spanning layout) ----------
//
// Vanilla's SimpleBitStorage: `values_per_long = 64 / bits`, entries never cross
// a 64-bit boundary, so a width that does not divide 64 wastes the tail bits of
// every long (bits=9 -> 7 entries, 1 wasted bit). The palette-size -> width rule
// is `max(min_bits, ceillog2(len))`: 4 for blockstates, 1 for biomes.
fn anvil_bits_for(len: usize, min_bits: u8) -> u8 {
    let len = len.max(2);
    let bits = (usize::BITS - (len - 1).leading_zeros()) as u8;
    bits.max(min_bits)
}
fn anvil_pack_longs(values: &[u64], bits: u8) -> Vec<i64> {
    debug_assert!((1..=32).contains(&bits));
    if bits <= 16 {
        // Canonical non-straddling pack: entries under 17 bits feed through
        // the shared u16 implementation without loss.
        let mask = (1u64 << bits) - 1;
        let values: Vec<u16> = values.iter().map(|&v| (v & mask) as u16).collect();
        return megu_core::bits::pack_from_u16(&values, bits)
            .into_iter()
            .map(|w| w as i64)
            .collect();
    }
    let bits = bits as usize;
    let per = 64 / bits;
    let mask = (1u64 << bits) - 1;
    let mut words = vec![0u64; values.len().div_ceil(per)];
    for (i, &v) in values.iter().enumerate() {
        words[i / per] |= (v & mask) << ((i % per) * bits);
    }
    words.into_iter().map(|w| w as i64).collect()
}
fn anvil_unpack_longs(data: &[i64], bits: u8, count: usize) -> Result<Vec<u64>, String> {
    if !(1..=32).contains(&bits) {
        return Err(format!("invalid packed-array width {bits}"));
    }
    let per = 64 / bits as usize;
    if data.len() < count.div_ceil(per) {
        return Err(format!(
            "packed array truncated: {} longs for {count} {bits}-bit entries",
            data.len()
        ));
    }
    if bits <= 16 {
        // Canonical non-straddling unpack (the 4-bit arm reaches the SIMD
        // nibble expander); entries under 17 bits read back losslessly.
        let words: Vec<u64> = data.iter().map(|&w| w as u64).collect();
        let mut out = vec![0u16; count];
        megu_core::bits::unpack_to_u16(&words, bits, count, &mut out);
        return Ok(out.into_iter().map(u64::from).collect());
    }
    let bits = bits as usize;
    let mask = (1u64 << bits) - 1;
    Ok((0..count)
        .map(|i| ((data[i / per] as u64) >> ((i % per) * bits)) & mask)
        .collect())
}

// ---------- blockstate <-> breg() state ids ----------

/// One palette entry -> this registry's state id. Unknown blocks, properties or
/// values (mods, newer saves) count toward `unknown` and decode as air — the
// chunk still imports; only the unresolvable cells are lost.
fn anvil_state_id(entry: &AnvilNbt, unknown: &mut usize) -> u32 {
    let Some(name) = anvil_str(entry, "Name") else {
        *unknown += 1;
        return 0;
    };
    let mut props = Vec::new();
    if let Some(AnvilNbt::Compound(fields)) = entry.get("Properties") {
        for (k, v) in fields {
            if let Some(v) = anvil_str_of(v) {
                props.push((String::from_utf16_lossy(&k.0), v));
            }
        }
    }
    match breg().and_then(|reg| reg.checked_state(&name, &props)) {
        Some(st) => st,
        None => {
            *unknown += 1;
            0
        }
    }
}

/// This registry's state id -> the `{Name, Properties?}` palette entry vanilla
/// writes. `Properties` is omitted for blocks with none, matching vanilla.
fn anvil_state_entry(st: u32) -> AnvilNbt {
    let (name, props) = match breg() {
        Some(reg) => (
            reg.name_of(st).to_string(),
            reg.properties_of(st).unwrap_or_default(),
        ),
        None => ("minecraft:air".to_string(), Vec::new()),
    };
    let mut entry = vec![("Name", anvil_s(&name))];
    if !props.is_empty() {
        entry.push((
            "Properties",
            anvil_obj(
                &props
                    .iter()
                    .map(|(k, v)| (k.as_str(), anvil_s(v)))
                    .collect::<Vec<_>>(),
            ),
        ));
    }
    anvil_obj(&entry)
}

// ---------- .mca region file ----------

/// One stored chunk: the NBT root exactly as decoded (minus decompression), the
/// timestamp table entry, and the compression flavour to write it back with.
/// Keeping the raw compound is what makes the region round-trip lossless for
/// fields this reader does not interpret (heightmaps, entities, tick queues).
#[derive(Clone, Debug, PartialEq)]
struct AnvilChunkRecord {
    timestamp: u32,
    compression: u8, // 1 = Gzip, 2 = Zlib, 3 = uncompressed, 4 = LZ4 (read-only)
    nbt: AnvilNbt,
}

/// The chunk slots of one `r.<rx>.<rz>.mca` file, keyed by world chunk coords.
#[derive(Clone, Debug, Default, PartialEq)]
struct AnvilRegion {
    chunks: std::collections::BTreeMap<(i32, i32), AnvilChunkRecord>,
}

/// `r.<rx>.<rz>.mca` -> (rx, rz); negative coords parse as written.
fn anvil_region_coords(path: &std::path::Path) -> Result<(i32, i32), String> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("region path has no file name: {}", path.display()))?;
    let parts: Vec<&str> = stem.split('.').collect();
    if parts.len() != 3 || parts[0] != "r" {
        return Err(format!("not a region file name: {}", path.display()));
    }
    let rx = parts[1]
        .parse::<i32>()
        .map_err(|_| format!("bad region x in {}", path.display()))?;
    let rz = parts[2]
        .parse::<i32>()
        .map_err(|_| format!("bad region z in {}", path.display()))?;
    Ok((rx, rz))
}

/// `RegionFile.getTimestamp()`: the unix epoch second a 1.21.1 server stamps into
/// a slot's timestamp entry — on a write and on `RegionFile.clear` alike.
///
/// `border_now_ms` is the *world-border* clock: milliseconds elapsed since a
/// process-local `Instant` epoch. Dividing it by 1000 gives 0 for the first
/// second of uptime and process-relative seconds after that, so as a region
/// timestamp it was both non-vanilla and indistinguishable from an empty slot
/// (whose timestamp entry is all zeroes) whenever a save ran early.
fn anvil_region_timestamp() -> u32 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => since.as_secs().min(u64::from(u32::MAX)) as u32,
        // A clock set before 1970 cannot reproduce vanilla's counter; 1 still
        // keeps `clear`'s stamp distinguishable from the empty-slot encoding.
        Err(_) => 1,
    }
}

fn anvil_decompress(compression: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    let limit = (ANVIL_CHUNK_NBT_BUDGET as u64) + 1;
    let mut out = Vec::new();
    match compression {
        1 => {
            flate2::read::GzDecoder::new(payload)
                .take(limit)
                .read_to_end(&mut out)
                .map_err(|e| format!("invalid gzip chunk payload: {e}"))?;
        }
        2 => {
            flate2::read::ZlibDecoder::new(payload)
                .take(limit)
                .read_to_end(&mut out)
                .map_err(|e| format!("invalid zlib chunk payload: {e}"))?;
        }
        3 => out.extend_from_slice(payload),
        4 => out = anvil_lz4_decompress(payload)?,
        127 => {
            return Err(
                "chunk uses custom compression (type 127), which this codec cannot decode"
                    .to_string(),
            )
        }
        other => return Err(format!("unknown chunk compression type {other}")),
    }
    if out.len() > ANVIL_CHUNK_NBT_BUDGET {
        return Err("chunk NBT exceeds size budget".to_string());
    }
    Ok(out)
}

/// Decompress one `LZ4Block`-framed (type 4) chunk payload, failing closed.
///
/// Walks the stream one 21-byte header at a time, so a chunk that spans several
/// 64 KiB blocks decodes block by block and stops at the empty terminator
/// header `LZ4BlockOutputStream.finish()` appends — exactly what
/// `LZ4BlockInputStream.refill` does. Every declared length is checked against
/// the remaining budget and against the bytes actually present *before*
/// allocation, and each block's XXH32 trailer must match the block it guards:
/// vanilla's reader verifies the same value and fails the chunk on a mismatch,
/// so a slot this codec accepts is a slot vanilla accepts.
fn anvil_lz4_decompress(payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = payload;
    while !rest.is_empty() {
        let header = rest
            .get(..ANVIL_LZ4_HEADER_LEN)
            .ok_or_else(|| format!("truncated LZ4 block header: {} bytes left", rest.len()))?;
        if header.get(..8) != Some(ANVIL_LZ4_MAGIC.as_slice()) {
            return Err("LZ4 chunk payload lacks the LZ4Block magic".to_string());
        }
        let method = header[8] & 0xf0;
        let compressed_len =
            u32::from_le_bytes([header[9], header[10], header[11], header[12]]) as usize;
        let original_len =
            u32::from_le_bytes([header[13], header[14], header[15], header[16]]) as usize;
        let check = u32::from_le_bytes([header[17], header[18], header[19], header[20]]);
        // The terminator: `finish()` writes zero lengths and a zero checksum.
        if original_len == 0 && compressed_len == 0 {
            if check != 0 {
                return Err("LZ4 stream terminator carries a checksum".to_string());
            }
            return Ok(out);
        }
        if !matches!(method, ANVIL_LZ4_METHOD_RAW | ANVIL_LZ4_METHOD_LZ4) {
            return Err(format!(
                "LZ4 block declares unknown compression method {method:#04x}"
            ));
        }
        if original_len > ANVIL_LZ4_BLOCK_SIZE {
            return Err(format!(
                "LZ4 block declares {original_len} bytes, over the {ANVIL_LZ4_BLOCK_SIZE}-byte block size"
            ));
        }
        if out.len().saturating_add(original_len) > ANVIL_CHUNK_NBT_BUDGET {
            return Err("chunk NBT exceeds size budget".to_string());
        }
        let body = &rest[ANVIL_LZ4_HEADER_LEN..];
        let block = body.get(..compressed_len).ok_or_else(|| {
            format!(
                "LZ4 block declares {compressed_len} compressed bytes, {} present",
                body.len()
            )
        })?;
        let block_out = if method == ANVIL_LZ4_METHOD_RAW {
            // A raw block is stored verbatim, so its lengths must agree.
            if compressed_len != original_len {
                return Err("raw LZ4 block lengths disagree".to_string());
            }
            block.to_vec()
        } else {
            megu_core::lz4::decompress_block_exact(block, original_len)
                .map_err(|e| format!("invalid LZ4 chunk block: {e}"))?
        };
        if anvil_lz4_check(&block_out) != check {
            return Err("LZ4 block checksum mismatch".to_string());
        }
        out.extend_from_slice(&block_out);
        rest = &body[compressed_len..];
    }
    // `LZ4BlockInputStream` is built with `stopOnEmptyBlock`, so a payload that
    // stops between blocks is a truncated stream, never a clean end.
    Err(format!(
        "LZ4 stream ends without its empty terminator block ({} bytes decoded)",
        out.len()
    ))
}

/// Encode one chunk payload as an `LZ4Block` stream: one 21-byte header per
/// 64 KiB of uncompressed input, then the empty terminator header. The write
/// lane re-encodes a read slot as deflate (`anvil_writable_compression`), but
/// decoding and encoding have to agree byte for byte or a round-trip through
/// an LZ4 slot is impossible.
fn anvil_lz4_compress(nbt: &[u8]) -> Vec<u8> {
    let blocks = nbt.len().div_ceil(ANVIL_LZ4_BLOCK_SIZE);
    let mut out = Vec::with_capacity(nbt.len() + (blocks + 1) * ANVIL_LZ4_HEADER_LEN);
    for block in nbt.chunks(ANVIL_LZ4_BLOCK_SIZE) {
        let packed = megu_core::lz4::compress_block(block);
        // lz4-java stores a block raw whenever compressing it did not shrink
        // it, so the decoder's `compressed_len != original_len` rule holds.
        let (method, body) = if packed.len() < block.len() {
            (ANVIL_LZ4_METHOD_LZ4, packed.as_slice())
        } else {
            (ANVIL_LZ4_METHOD_RAW, block)
        };
        out.extend_from_slice(&ANVIL_LZ4_MAGIC);
        out.push(method | ANVIL_LZ4_TOKEN_LEVEL);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(block.len() as u32).to_le_bytes());
        out.extend_from_slice(&anvil_lz4_check(block).to_le_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&ANVIL_LZ4_MAGIC);
    out.push(ANVIL_LZ4_METHOD_RAW | ANVIL_LZ4_TOKEN_LEVEL);
    out.extend_from_slice(&[0u8; 12]);
    out
}

/// The per-block XXH32 trailer: lz4-java hashes the *uncompressed* block with
/// `DEFAULT_SEED`, and `LZ4BlockInputStream` rejects a block whose trailer
/// disagrees with what it inflated.
///
/// The trailer is the hash through lz4-java's `StreamingXXHash32.asChecksum()`
/// adapter, whose `getValue()` returns `getValue() & 0x0FFFFFFF` — the writer and
/// the reader both go through it, so the top four bits of the hash never reach
/// the file and masking here is what makes a written slot readable by vanilla.
fn anvil_lz4_check(block: &[u8]) -> u32 {
    anvil_xxh32(block, ANVIL_LZ4_CHECK_SEED) & 0x0fff_ffff
}

/// XXH32 (32-bit XXHash), the checksum lz4-java's block stream carries per
/// block. Kept local because this framing is its only consumer in the tree:
/// [`anvil_lz4_check`] is the trailer, `megu_core` owns the block codec itself.
fn anvil_xxh32(bytes: &[u8], seed: u32) -> u32 {
    const P1: u32 = 0x9E37_79B1;
    const P2: u32 = 0x85EB_CA77;
    const P3: u32 = 0xC2B2_AE3D;
    const P4: u32 = 0x27D4_EB2F;
    const P5: u32 = 0x1656_67B1;
    let lane =
        |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let mut at = 0usize;
    let mut hash = if bytes.len() >= 16 {
        let mut acc = [
            seed.wrapping_add(P1).wrapping_add(P2),
            seed.wrapping_add(P2),
            seed,
            seed.wrapping_sub(P1),
        ];
        while at + 16 <= bytes.len() {
            for (nth, a) in acc.iter_mut().enumerate() {
                *a = a
                    .wrapping_add(lane(at + nth * 4).wrapping_mul(P2))
                    .rotate_left(13)
                    .wrapping_mul(P1);
            }
            at += 16;
        }
        acc[0]
            .rotate_left(1)
            .wrapping_add(acc[1].rotate_left(7))
            .wrapping_add(acc[2].rotate_left(12))
            .wrapping_add(acc[3].rotate_left(18))
    } else {
        seed.wrapping_add(P5)
    };
    hash = hash.wrapping_add(bytes.len() as u32);
    while at + 4 <= bytes.len() {
        hash = hash
            .wrapping_add(lane(at).wrapping_mul(P3))
            .rotate_left(17)
            .wrapping_mul(P4);
        at += 4;
    }
    while at < bytes.len() {
        hash = hash
            .wrapping_add(u32::from(bytes[at]).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
        at += 1;
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(P2);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(P3);
    hash ^= hash >> 16;
    hash
}

fn anvil_compress(compression: u8, nbt: &[u8]) -> Result<Vec<u8>, String> {
    match compression {
        1 => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(nbt)
                .and_then(|_| e.finish())
                .map_err(|e| format!("gzip chunk encode failed: {e}"))
        }
        2 => {
            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(nbt)
                .and_then(|_| e.finish())
                .map_err(|e| format!("zlib chunk encode failed: {e}"))
        }
        3 => Ok(nbt.to_vec()),
        4 => Ok(anvil_lz4_compress(nbt)),
        127 => Err(
            "chunk uses custom compression (type 127), which this codec cannot encode".to_string(),
        ),
        other => Err(format!("unknown chunk compression type {other}")),
    }
}

/// The compression flavour a region record is *written* with: a chunk read from
/// an LZ4 slot is re-encoded as deflate.
///
/// Vanilla never carries a slot's previous flavour forward — `RegionFile`'s
/// `ChunkBuffer` ctor writes `RegionFileVersion.getSelected().getId()` as the
/// version byte of every slot it stores — so the written flavour is the
/// configured one, and this codec's configuration is deflate. Deflate also
/// keeps the external-chunk path (`> 255` sectors) available, whose stub
/// carries the same selected id. `anvil_compress` still encodes a faithful
/// type-4 stream, so an LZ4 round-trip is available to the codec.
#[cfg(test)]
fn anvil_writable_compression(compression: u8) -> u8 {
    if compression == 4 {
        2
    } else {
        compression
    }
}

/// Read one `r.<rx>.<rz>.mca`: the 4 KiB location table, the 4 KiB timestamp
/// table, then each live slot's `len | compression | payload` record. Strict:
/// the first corrupt slot aborts the read — the merge-write path depends on
/// never rewriting a file it could not fully parse. The slot loop lives in
/// `src/region.rs` (`read_region_file_impl`), shared with the tolerant import
/// reader.
#[cfg(test)]
fn read_region_file(path: &std::path::Path) -> Result<AnvilRegion, String> {
    read_region_file_impl(path, false).map(|(region, _)| region)
}

/// Drop a staged sibling file, reporting instead of swallowing a failure: a
/// stranded `*.tmp`/`*_new` is recoverable on its own, but only if the operator
/// can see that the cleanup failed.
fn anvil_discard_staged(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("anvil: cannot remove staged {}: {e}", path.display()),
    }
}

/// `path.tmp` -> `path`, fsynced before the rename — the same discipline
/// `write_world_file` uses for the v2 save, minus its backup generations.
fn anvil_atomic_write(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let _write = anvil_lock(&ANVIL_ATOMIC_WRITE_LOCK);
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp_name);
    {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
            drop(f);
            anvil_discard_staged(&tmp);
            return Err(format!("cannot write {}: {e}", tmp.display()));
        }
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        anvil_discard_staged(&tmp);
        format!(
            "cannot rename {} over {}: {e}",
            tmp.display(),
            path.display()
        )
    })?;
    // Pin the directory entry too: without it a crash can roll the rename back
    // even though every staged byte was fsynced first.
    anvil_sync_parent_dir(path);
    Ok(())
}

/// Append one `len | compression | payload` record to a region body, padded to
/// the next sector; returns its start sector.
#[cfg(test)]
fn anvil_region_record(body: &mut Vec<u8>, len: u32, compression: u8, payload: &[u8]) -> usize {
    let offset = 2 + body.len() / ANVIL_SECTOR;
    body.extend_from_slice(&len.to_be_bytes());
    body.push(compression);
    body.extend_from_slice(payload);
    body.resize(body.len().div_ceil(ANVIL_SECTOR) * ANVIL_SECTOR, 0);
    offset
}

/// Point one chunk slot at `offset`/`sectors` and stamp its record time.
#[cfg(test)]
fn anvil_region_locate(
    locations: &mut [u8; ANVIL_SECTOR],
    timestamps: &mut [u8; ANVIL_SECTOR],
    cx: i32,
    cz: i32,
    offset: usize,
    sectors: u8,
    timestamp: u32,
) {
    let slot = ((cx & 31) + (cz & 31) * 32) as usize;
    let offset = (offset as u32).to_be_bytes();
    locations[slot * 4..slot * 4 + 3].copy_from_slice(&offset[1..]);
    locations[slot * 4 + 3] = sectors;
    timestamps[slot * 4..slot * 4 + 4].copy_from_slice(&timestamp.to_be_bytes());
}

/// Write `region` to `path`, which must be named `r.<rx>.<rz>.mca` for the chunk
/// coordinates it holds. Sectors are packed back to back from sector 2 and every
/// payload is zero-padded to a 4 KiB boundary; timestamps come from the records.
/// Test-only: every writer that faces a real world goes through
/// `update_region_file_raw_with_existing`, which merges with what is already on
/// disk instead of replacing it.
#[cfg(test)]
fn write_region_file(path: &std::path::Path, region: &AnvilRegion) -> Result<(), String> {
    let (rx, rz) = anvil_region_coords(path)?;
    let mut locations = [0u8; ANVIL_SECTOR];
    let mut timestamps = [0u8; ANVIL_SECTOR];
    let mut body = Vec::new();
    for (&(cx, cz), record) in &region.chunks {
        if cx.div_euclid(32) != rx || cz.div_euclid(32) != rz {
            return Err(format!(
                "chunk ({cx}, {cz}) does not belong in {}",
                path.display()
            ));
        }
        let nbt = crate::nbt::write_named(&crate::nbt::NbtString(Vec::new()), &record.nbt)
            .map_err(|e| format!("cannot encode chunk NBT for {path:?}: {e}"))?;
        let compression = anvil_writable_compression(record.compression);
        let compressed = anvil_compress(compression, &nbt)?;
        let len = compressed.len() + 1;
        let sectors = (4 + len).div_ceil(ANVIL_SECTOR);
        if sectors > 255 {
            let external = match compression {
                1..=3 => compression | 0x80,
                other => return Err(format!("unknown chunk compression type {other}")),
            };
            anvil_write_external_chunk(path, cx, cz, &compressed)?;
            let offset = anvil_region_record(&mut body, 1, external, &[]);
            anvil_region_locate(
                &mut locations,
                &mut timestamps,
                cx,
                cz,
                offset,
                1,
                record.timestamp,
            );
            continue;
        }
        let offset = anvil_region_record(&mut body, len as u32, compression, &compressed);
        anvil_region_locate(
            &mut locations,
            &mut timestamps,
            cx,
            cz,
            offset,
            sectors as u8,
            record.timestamp,
        );
    }
    let mut file = Vec::with_capacity(2 * ANVIL_SECTOR + body.len());
    file.extend_from_slice(&locations);
    file.extend_from_slice(&timestamps);
    file.extend_from_slice(&body);
    anvil_atomic_write(path, &file)
}

// PERF-DISK-SAVE: the content-hash skip, incremental save queue, dir-sync and
// staging-recovery machinery, and the shared strict/tolerant region-slot
// reader live in the sibling file (same translation unit as this one).
include!("region.rs");

// ---------- chunk NBT <-> megu section/state model ----------

/// One 16x16x16 section decoded to this registry's state ids. `biomes` keeps the
/// canonical names (import does not apply them; `anvil_remember_chunk` files them
/// in `anvil_section_biomes` and an export re-emits them for the same section).
/// `tombstones` maps a cell index whose palette entry the block registry could
/// not resolve (a mod block like `mekanism:metallurgic_infuser`) to that entry's
/// verbatim compound — decoding mapped the cell to air, but the original
/// `{Name, Properties}` is kept so a re-encode restores it instead of erasing
/// the block.
#[derive(Clone, Debug, PartialEq)]
struct AnvilSection {
    y: i8,
    blocks: Box<[u32; 4096]>,
    /// Cell index -> original palette-entry compound for cells the registry
    /// does not know. Empty for sections whose palette fully resolved.
    tombstones: HashMap<u16, AnvilNbt>,
    biomes: Option<Box<[String; 64]>>,
    block_light: Option<Box<[u8; 2048]>>,
    sky_light: Option<Box<[u8; 2048]>>,
}

/// A decoded vanilla chunk: everything `world()` needs plus the fields this
/// server preserves but does not consume.
#[derive(Clone, Debug, PartialEq)]
struct AnvilChunk {
    cx: i32,
    cz: i32,
    data_version: i32,
    status: String,
    sections: Vec<AnvilSection>,
    block_entities: Vec<AnvilNbt>,
    /// Palette entries that resolved to no known state — informational only.
    unknown_states: usize,
    /// Section entries dropped because they carried no `Y` index at all.
    dropped_sections: usize,
}

fn anvil_light(sec: &AnvilNbt, key: &str) -> Option<Box<[u8; 2048]>> {
    match sec.get(key) {
        Some(AnvilNbt::ByteArray(v)) if v.len() == 2048 => {
            let mut light = Box::new([0u8; 2048]);
            light.copy_from_slice(v);
            Some(light)
        }
        _ => None,
    }
}

/// One section entry -> `Some(section)`, or `None` when the entry carries no
/// section index (`Y` — or the lowercase `y` spelling some 1.21.2+ toolchains
/// emit) and so cannot be placed. An unplaceable entry is dropped and counted,
/// not a chunk-wide decode failure; the fields below stay optional exactly as
/// they are on the wire (`block_states`, `biomes`, both light arrays), and any
/// real structural error inside them still fails the chunk.
fn anvil_section_from_nbt(
    sec: &AnvilNbt,
    unknown: &mut usize,
) -> Result<Option<AnvilSection>, String> {
    let Some(y) = anvil_i8(sec, "Y").or_else(|| anvil_i8(sec, "y")) else {
        return Ok(None);
    };
    let mut blocks = Box::new([0u32; 4096]);
    let mut tombstones: HashMap<u16, AnvilNbt> = HashMap::new();
    if let Some(bs) = sec.get("block_states") {
        let palette_tag = bs
            .get("palette")
            .and_then(AnvilNbt::list)
            .ok_or("block_states palette missing")?;
        let mut palette = Vec::with_capacity(palette_tag.len());
        // Palette positions whose entry resolved to no known state: those
        // decode as air but keep their original compound so a re-encode can
        // restore them instead of writing air over a mod block.
        let mut unresolved: HashMap<usize, AnvilNbt> = HashMap::new();
        for (pi, entry) in palette_tag.iter().enumerate() {
            let before = *unknown;
            palette.push(anvil_state_id(entry, unknown));
            if *unknown != before {
                unresolved.insert(pi, entry.clone());
            }
        }
        match bs.get("data") {
            Some(AnvilNbt::LongArray(data)) => {
                let bits = anvil_bits_for(palette.len(), 4);
                for (i, p) in anvil_unpack_longs(data, bits, 4096)?.iter().enumerate() {
                    let pi = *p as usize;
                    blocks[i] = *palette
                        .get(pi)
                        .ok_or("block_states palette index out of range")?;
                    if let Some(entry) = unresolved.get(&pi) {
                        tombstones.insert(i as u16, entry.clone());
                    }
                }
            }
            Some(_) => return Err("block_states data is not a long array".to_string()),
            None => {
                if palette.len() != 1 {
                    return Err("block_states data missing".to_string());
                }
                blocks.fill(palette[0]);
                if let Some(entry) = unresolved.get(&0) {
                    for i in 0..4096u16 {
                        tombstones.insert(i, entry.clone());
                    }
                }
            }
        }
    }
    let mut biomes = None;
    if let Some(bi) = sec.get("biomes") {
        let palette_tag = bi
            .get("palette")
            .and_then(AnvilNbt::list)
            .ok_or("biomes palette missing")?;
        let mut names = Vec::with_capacity(palette_tag.len());
        for entry in palette_tag {
            names.push(anvil_str_of(entry).ok_or("biome palette entry is not a string")?);
        }
        let mut cells = Box::new(std::array::from_fn::<String, 64, _>(|_| String::new()));
        match bi.get("data") {
            Some(AnvilNbt::LongArray(data)) => {
                let bits = anvil_bits_for(names.len(), 1);
                for (i, p) in anvil_unpack_longs(data, bits, 64)?.iter().enumerate() {
                    cells[i] = names
                        .get(*p as usize)
                        .ok_or("biomes palette index out of range")?
                        .clone();
                }
            }
            Some(_) => return Err("biomes data is not a long array".to_string()),
            None => {
                if names.len() != 1 {
                    return Err("biomes data missing".to_string());
                }
                cells.fill(names[0].clone());
            }
        }
        biomes = Some(cells);
    }
    Ok(Some(AnvilSection {
        y,
        blocks,
        tombstones,
        biomes,
        block_light: anvil_light(sec, "BlockLight"),
        sky_light: anvil_light(sec, "SkyLight"),
    }))
}

/// Decode one chunk record's root compound. `fallback` supplies the position
/// when the (optional) `xPos`/`zPos` fields are absent.
fn anvil_chunk_from_nbt(nbt: &AnvilNbt, fallback: (i32, i32)) -> Result<AnvilChunk, String> {
    if !matches!(nbt, AnvilNbt::Compound(_)) {
        return Err("chunk root is not a compound".to_string());
    }
    let mut unknown = 0usize;
    let mut sections = Vec::new();
    let mut dropped_sections = 0usize;
    if let Some(list) = nbt.get("sections").and_then(AnvilNbt::list) {
        for sec in list {
            match anvil_section_from_nbt(sec, &mut unknown)? {
                Some(section) => sections.push(section),
                None => dropped_sections += 1,
            }
        }
    }
    let mut block_entities = Vec::new();
    if let Some(list) = nbt.get("block_entities").and_then(AnvilNbt::list) {
        for entity in list {
            if matches!(entity, AnvilNbt::Compound(_)) {
                block_entities.push(entity.clone());
            }
        }
    }
    Ok(AnvilChunk {
        cx: anvil_i32(nbt, "xPos").unwrap_or(fallback.0),
        cz: anvil_i32(nbt, "zPos").unwrap_or(fallback.1),
        data_version: anvil_i32(nbt, "DataVersion").unwrap_or(0),
        status: anvil_str(nbt, "Status").unwrap_or_default(),
        sections,
        block_entities,
        unknown_states: unknown,
        dropped_sections,
    })
}

// ---------- lossless round-trip preservation ----------
//
// A real Vanilla/NeoForge/Fabric save carries fields this codec never
// interprets — `Heightmaps`, `structures`, `neoforge:attachments`,
// `ForgeData`, `ForgeCaps`, `fabric:attachments`, `cardinal_components`,
// `InhabitedTime`, `LastUpdate`, `blending_data`, `below_zero_retrogen`,
// `CarvingMasks`, `entities`, `block_ticks`, `fluid_ticks` on chunk roots;
// `recipeBook`, `warden_spawn_tracker`, `ShoulderEntityLeft`/`Right`,
// `RootVehicle` on playerdata — plus palette entries the block registry
// cannot resolve (mod blocks). Dropping any of them on a load -> save cycle
// silently destroys a player's world, so each is captured at decode into a
// bounded per-record map and merged back when that record re-encodes.

/// Root-compound keys `anvil_chunk_to_nbt` emits itself. Every other root
/// entry a loaded chunk carries — including `block_ticks`/`fluid_ticks`,
/// which pass straight back through — is preserved and merged on re-encode.
const ANVIL_CHUNK_EMITTED_KEYS: &[&str] = &[
    "DataVersion",
    "xPos",
    "zPos",
    "yPos",
    "Status",
    "sections",
    "block_entities",
];

/// Root-compound keys `playerdata_nbt_root` emits itself (the `PlayerSave`
/// schema plus the `UUID` int array); every other root entry a player file
/// carries is preserved and merged on re-encode.
const ANVIL_PLAYER_EMITTED_KEYS: &[&str] = &[
    "DataVersion",
    "Dimension",
    "Pos",
    "Rotation",
    "Health",
    "AbsorptionAmount",
    "foodLevel",
    "foodSaturationLevel",
    "foodExhaustionLevel",
    "foodTickTimer",
    "XpLevel",
    "XpP",
    "XpTotal",
    "playerGameType",
    "previousPlayerGameType",
    "SelectedItemSlot",
    "Inventory",
    "EnderItems",
    "ActiveEffects",
    "active_effects",
    "SpawnDimension",
    "SpawnX",
    "SpawnY",
    "SpawnZ",
    "SpawnAngle",
    "SpawnForced",
    // Read on the way in (that is how a file this build wrote before 1.21.1's
    // block position is stepped back onto the block), never written: vanilla has
    // no such key, so listing it here is also what drops a legacy byte from a
    // file instead of carrying it forward as a preserved extra.
    "SpawnKind",
    "UUID",
];

/// Per-record bound on preserved root fields. A legitimate 1.21.1 chunk or
/// player file carries well under a hundred root entries; the cap keeps a
/// hostile file from growing the preservation maps without bound.
const ANVIL_PRESERVE_MAX_FIELDS: usize = 128;

/// The root-compound entries of `root` whose keys are not in `emitted`,
/// sorted by the compound's own key order and bounded by `max` — the caller's
/// per-record ceiling, since a chunk root and a `level.dat` root do not carry
/// the same number of fields. A non-compound root preserves nothing.
fn anvil_preserved_root_fields(
    root: &AnvilNbt,
    emitted: &[&str],
    max: usize,
) -> std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt> {
    let mut kept = std::collections::BTreeMap::new();
    let AnvilNbt::Compound(fields) = root else {
        return kept;
    };
    for (key, value) in fields {
        if kept.len() >= max {
            break;
        }
        if emitted
            .iter()
            .any(|k| String::from_utf16_lossy(&key.0) == *k)
        {
            continue;
        }
        kept.insert(key.clone(), value.clone());
    }
    kept
}

/// Unknown root-NBT entries of decoded chunks, keyed `(dim, cx, cz)`: what
/// `anvil_chunk_to_nbt` merges back so a modified chunk keeps its mod and
/// vanilla fields the codec does not own.
static ANVIL_CHUNK_PRESERVED: Registry<
    DimChunkKey,
    std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
> = OnceLock::new();
fn anvil_chunk_preserved(
) -> &'static LockedMap<DimChunkKey, std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>> {
    ANVIL_CHUNK_PRESERVED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The mod-block tombstone overlay: `(dim, cx, cz)` -> section `Y` -> cell
/// index -> the unresolved palette-entry compound. Captured at decode; an
/// export restores the entry verbatim for any cell that still decodes to
/// air, so a modded base never silently re-saves as air.
static ANVIL_BLOCK_TOMBSTONES: Registry<DimChunkKey, HashMap<i8, HashMap<u16, AnvilNbt>>> =
    OnceLock::new();
fn anvil_block_tombstones() -> &'static LockedMap<DimChunkKey, HashMap<i8, HashMap<u16, AnvilNbt>>>
{
    ANVIL_BLOCK_TOMBSTONES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// One imported section's 4x4x4 biome cells, kept in the palette form the
/// section itself stores them in: the source's names deduped in first-seen order
/// plus one palette index per cell. Biome cells are data — the live world never
/// edits them (`anvil_chunk_edits` applies blocks only), so a section an import
/// decoded still holds exactly the source's cells when that chunk saves. The
/// palette form costs one name plus 64 bytes for the common single-biome
/// section, instead of 64 owned strings per section for every imported chunk.
#[derive(Clone, Debug, PartialEq)]
struct AnvilSectionBiomes {
    palette: Vec<String>,
    cells: [u8; 64],
}

impl AnvilSectionBiomes {
    /// A decoded section's 64 cell names as a palette. `None` when the section
    /// carries a name the encoder could not place — an empty string, which
    /// vanilla never writes, so the section falls back to the generator answer
    /// instead of inheriting a broken palette.
    fn from_names(names: &[String; 64]) -> Option<AnvilSectionBiomes> {
        if names.iter().any(|name| name.is_empty()) {
            return None;
        }
        let mut palette: Vec<String> = Vec::new();
        let mut cells = [0u8; 64];
        for (cell, name) in names.iter().enumerate() {
            cells[cell] = match palette.iter().position(|kept| kept == name) {
                Some(index) => index as u8,
                None => {
                    palette.push(name.clone());
                    (palette.len() - 1) as u8
                }
            };
        }
        Some(AnvilSectionBiomes { palette, cells })
    }

    /// The section's 64 cell names, the shape `anvil_section_to_nbt` writes.
    fn to_names(&self) -> Box<[String; 64]> {
        Box::new(std::array::from_fn(|cell| {
            self.palette[self.cells[cell] as usize].clone()
        }))
    }
}

/// Bound on the sections one chunk's source biomes are retained for: vanilla's
/// tallest dimension has 24, and a 1.21.1 section list is otherwise bounded only
/// by the chunk NBT budget, so the cap only trims hostile input.
const ANVIL_SOURCE_SECTIONS_PER_CHUNK: usize = 64;

/// The imported biome overlay: `(dim, cx, cz)` -> section `Y` -> the source's
/// cells. Captured at decode; an export re-emits them for the same section, so a
/// Vanilla world's biome map survives Megu's save. Without it every section of
/// every written chunk is answered by `anvil_export_biomes` — this build's
/// generator, or `minecraft:plains` where no generator covers the dimension — and
/// the source's biome cells are silently rewritten on the first save.
static ANVIL_SECTION_BIOMES: Registry<DimChunkKey, HashMap<i8, AnvilSectionBiomes>> =
    OnceLock::new();
fn anvil_section_biomes() -> &'static LockedMap<DimChunkKey, HashMap<i8, AnvilSectionBiomes>> {
    ANVIL_SECTION_BIOMES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Resolve a block position's biome from imported Anvil chunk section palettes
/// using Vanilla `BiomeManager.getBiome` Voronoi quart lookup. Returns `None`
/// when no imported biome section exists for that quart, allowing the caller
/// to fall back to the generator's paletted section biome store.
fn anvil_section_biome_at(dim: DimId, x: i32, y: i32, z: i32) -> Option<String> {
    let map = ANVIL_SECTION_BIOMES.get()?;
    let guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_empty() {
        return None;
    }
    let zoom = crate::generation_math::biome_zoom_seed(WORLD_SEED.load(Ordering::Relaxed));
    let (x, y, z) = (x - 2, y - 2, z - 2);
    let (bx, by, bz) = (x >> 2, y >> 2, z >> 2);
    let (fx, fy, fz) = (
        (x & 3) as f64 / 4.0,
        (y & 3) as f64 / 4.0,
        (z & 3) as f64 / 4.0,
    );
    let mut best = (0usize, f64::INFINITY);
    for i in 0..8usize {
        let (px, py, pz) = ((i & 4) == 0, (i & 2) == 0, (i & 1) == 0);
        let (qx, qy, qz) = (
            if px { bx } else { bx + 1 },
            if py { by } else { by + 1 },
            if pz { bz } else { bz + 1 },
        );
        let (ox, oy, oz) = (
            if px { fx } else { fx - 1.0 },
            if py { fy } else { fy - 1.0 },
            if pz { fz } else { fz - 1.0 },
        );
        let d = crate::generation_math::fiddled_distance(zoom, qx, qy, qz, ox, oy, oz);
        if d < best.1 {
            best = (i, d);
        }
    }
    let i = best.0;
    let (qx, qy, qz) = (
        bx + i32::from((i & 4) != 0),
        by + i32::from((i & 2) != 0),
        bz + i32::from((i & 1) != 0),
    );
    let sy = i8::try_from(qy >> 2).ok()?;
    let sec = guard.get(&(dim, qx >> 2, qz >> 2))?.get(&sy)?;
    let cell = (((qy & 3) << 4) | ((qz & 3) << 2) | (qx & 3)) as usize;
    sec.palette.get(sec.cells[cell] as usize).cloned()
}

/// Unknown root-NBT entries of `playerdata/<uuid>.dat` records, keyed by the
/// player's uuid: `neoforge:attachments`, `ForgeData`, `recipeBook`,
/// `fabric:attachments` and friends merge back on write.
static ANVIL_PLAYER_PRESERVED: Registry<
    [u8; 16],
    std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
> = OnceLock::new();
fn anvil_playerdata_preserved(
) -> &'static LockedMap<[u8; 16], std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>> {
    ANVIL_PLAYER_PRESERVED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `Data`-compound keys `anvil_level_dat_from_state` emits itself. Every other
/// root entry a loaded `level.dat` carries — `Player`, `DataPacks`,
/// `enabled_features`, `ServerBrands`, `initialized`, the newer
/// `WorldGenSettings` shape, a mod's own world keys — is preserved and merged
/// back on the next write, because a save that only emits the fields this
/// codec models silently deletes them.
const ANVIL_LEVEL_EMITTED_KEYS: &[&str] = &[
    "DataVersion",
    "version",
    "Version",
    "LevelName",
    "WorldGenSettings",
    "SpawnX",
    "SpawnY",
    "SpawnZ",
    "SpawnAngle",
    "Time",
    "DayTime",
    "Difficulty",
    "DifficultyLocked",
    "GameType",
    "allowCommands",
    "hardcore",
    "raining",
    "rainTime",
    "thundering",
    "thunderTime",
    "clearWeatherTime",
    "BorderCenterX",
    "BorderCenterZ",
    "BorderSize",
    "BorderSizeLerpTarget",
    "BorderSizeLerpTime",
    "BorderWarningBlocks",
    "BorderWarningTime",
    "BorderDamagePerBlock",
    "BorderSafeZone",
    "GameRules",
];

/// Bound on the preserved `level.dat` root entries. One world per process and a
/// legitimate file carries a few dozen, so the cap only trims hostile input.
const ANVIL_LEVEL_PRESERVED_MAX_FIELDS: usize = ANVIL_PRESERVE_MAX_FIELDS;

/// Unknown root-`Data` entries of the loaded `level.dat`. One world per process,
/// so this is a single bounded slot rather than a keyed registry; the newest
/// applied load wins, exactly as `anvil_chunk_preserved` does per chunk.
static ANVIL_LEVEL_PRESERVED: OnceLock<
    Mutex<std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>>,
> = OnceLock::new();
fn anvil_level_preserved(
) -> &'static Mutex<std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>> {
    ANVIL_LEVEL_PRESERVED.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

/// Capture the `level.dat` root entries this codec does not model, bounded by
/// `ANVIL_LEVEL_PRESERVED_MAX_FIELDS`. An empty capture clears the slot so a
/// world swapped in without extras cannot inherit the previous world's keys.
fn anvil_remember_level_dat(level: &AnvilLevelDat) {
    let extras = anvil_preserved_root_fields(
        level.data(),
        ANVIL_LEVEL_EMITTED_KEYS,
        ANVIL_LEVEL_PRESERVED_MAX_FIELDS,
    );
    let mut map = anvil_lock(anvil_level_preserved());
    map.clear();
    map.extend(extras);
}

/// Capture what a decoded chunk carries that the export rewrite would drop:
/// every root-compound entry outside `ANVIL_CHUNK_EMITTED_KEYS` into
/// `anvil_chunk_preserved`, every section's unresolved-palette tombstones into
/// `anvil_block_tombstones`, and every section's biome cells into
/// `anvil_section_biomes`. Called once per decoded record — import and live
/// reload — so a modified chunk re-encodes with its mod data intact. An empty
/// capture clears any stale entry for the slot: the newest read wins.
fn anvil_remember_chunk(dim: DimId, chunk: &AnvilChunk, root: &AnvilNbt) {
    let extras =
        anvil_preserved_root_fields(root, ANVIL_CHUNK_EMITTED_KEYS, ANVIL_PRESERVE_MAX_FIELDS);
    {
        let mut map = anvil_lock(anvil_chunk_preserved());
        if extras.is_empty() {
            map.remove(&(dim, chunk.cx, chunk.cz));
        } else {
            map.insert((dim, chunk.cx, chunk.cz), extras);
        }
    }
    let mut tombstones: HashMap<i8, HashMap<u16, AnvilNbt>> = HashMap::new();
    for section in &chunk.sections {
        if !section.tombstones.is_empty() {
            tombstones.insert(section.y, section.tombstones.clone());
        }
    }
    let mut map = anvil_lock(anvil_block_tombstones());
    if tombstones.is_empty() {
        map.remove(&(dim, chunk.cx, chunk.cz));
    } else {
        map.insert((dim, chunk.cx, chunk.cz), tombstones);
    }
    drop(map);
    // Biome cells: the source's own palette per section, so the export pass
    // re-emits the imported map instead of this build's generator answer.
    let mut biomes: HashMap<i8, AnvilSectionBiomes> = HashMap::new();
    for section in &chunk.sections {
        if biomes.len() >= ANVIL_SOURCE_SECTIONS_PER_CHUNK {
            break;
        }
        if let Some(cells) = section
            .biomes
            .as_deref()
            .and_then(AnvilSectionBiomes::from_names)
        {
            biomes.insert(section.y, cells);
        }
    }
    let mut biome_map = anvil_lock(anvil_section_biomes());
    if biomes.is_empty() {
        biome_map.remove(&(dim, chunk.cx, chunk.cz));
    } else {
        biome_map.insert((dim, chunk.cx, chunk.cz), biomes);
    }
}

/// The `data` long array for one section's 4096 palette indices, or `None`
/// when a single-entry palette makes it implicit (the exact 1.21.1 omission).
fn anvil_pack_section(cells: &[u32; 4096], palette: &mut Vec<u32>) -> Option<Vec<i64>> {
    let mut index_of = HashMap::with_capacity(64);
    let mut indices = Vec::with_capacity(4096);
    for &st in cells {
        let next = palette.len();
        let idx = *index_of.entry(st).or_insert_with(|| {
            palette.push(st);
            next
        });
        indices.push(idx as u64);
    }
    if palette.len() == 1 {
        return None;
    }
    Some(anvil_pack_longs(&indices, anvil_bits_for(palette.len(), 4)))
}

/// One cell's encode-time value: a live registry state id, or the verbatim
/// palette-entry compound a mod block kept in the source file.
#[derive(Clone, Debug, PartialEq)]
enum AnvilSectionCell {
    State(u32),
    Tombstone(AnvilNbt),
}

/// Assemble one chunk's `sections` list entry: `Y`, `block_states`, `biomes`,
/// and the two light arrays when they exist. Cells whose tombstone marks an
/// unresolved mod-block palette entry contribute that entry verbatim — a
/// cell that still decodes to air (its tombstone state) restores the mod
/// block; a cell gameplay overwrote with a real state keeps the new state.
fn anvil_section_to_nbt(sec: &AnvilSection) -> AnvilNbt {
    let mut palette: Vec<AnvilSectionCell> = Vec::new();
    let data = if sec.tombstones.is_empty() {
        let mut ids = Vec::new();
        let data = anvil_pack_section(&sec.blocks, &mut ids);
        palette = ids.into_iter().map(AnvilSectionCell::State).collect();
        data
    } else {
        // Tombstone-aware packing: palette entries are full compounds, so a
        // mod block's `Properties` ride along byte-for-byte. A cell still at
        // state 0 (the id a mod block decoded as) rewrites its tombstone;
        // any other state wins over the tombstone.
        let mut indices = Vec::with_capacity(4096);
        for (i, &st) in sec.blocks.iter().enumerate() {
            let cell = match (st == 0, sec.tombstones.get(&(i as u16))) {
                (true, Some(entry)) => AnvilSectionCell::Tombstone(entry.clone()),
                _ => AnvilSectionCell::State(st),
            };
            let idx = match palette.iter().position(|p| *p == cell) {
                Some(p) => p,
                None => {
                    palette.push(cell);
                    palette.len() - 1
                }
            };
            indices.push(idx as u64);
        }
        if palette.len() <= 1 {
            None
        } else {
            Some(anvil_pack_longs(&indices, anvil_bits_for(palette.len(), 4)))
        }
    };
    let mut block_states = vec![(
        "palette",
        anvil_list(
            palette
                .iter()
                .map(|cell| match cell {
                    AnvilSectionCell::State(st) => anvil_state_entry(*st),
                    AnvilSectionCell::Tombstone(entry) => entry.clone(),
                })
                .collect(),
        ),
    )];
    if let Some(data) = data {
        block_states.push(("data", AnvilNbt::LongArray(data)));
    }
    let mut fields = vec![
        ("Y", AnvilNbt::Byte(sec.y)),
        ("block_states", anvil_obj(&block_states)),
    ];
    let names: &[String] = sec.biomes.as_deref().map(|b| b.as_slice()).unwrap_or(&[]);
    let mut bpal: Vec<&str> = Vec::new();
    let mut bindices = Vec::with_capacity(64);
    for name in names.iter().map(String::as_str) {
        let idx = match bpal.iter().position(|&n| n == name) {
            Some(i) => i,
            None => {
                bpal.push(name);
                bpal.len() - 1
            }
        };
        bindices.push(idx as u64);
    }
    if bpal.is_empty() {
        bpal.push("minecraft:plains");
        bindices = vec![0; 64];
    }
    let mut biomes = vec![(
        "palette",
        anvil_list(bpal.iter().map(|n| anvil_s(n)).collect()),
    )];
    if bpal.len() != 1 {
        biomes.push((
            "data",
            AnvilNbt::LongArray(anvil_pack_longs(&bindices, anvil_bits_for(bpal.len(), 1))),
        ));
    }
    fields.push(("biomes", anvil_obj(&biomes)));
    if let Some(light) = &sec.block_light {
        fields.push(("BlockLight", AnvilNbt::ByteArray(light.to_vec())));
    }
    if let Some(light) = &sec.sky_light {
        fields.push(("SkyLight", AnvilNbt::ByteArray(light.to_vec())));
    }
    anvil_obj(&fields)
}

// ---------- Heightmaps recomputed from the cells being written ----------
//
// Vanilla recomputes a chunk's `Heightmaps` on every `setBlock`
// (`Heightmap.update`), and `ChunkSerializer` persists the four types
// `Heightmap.Types.isAfter(ChunkStatus.FEATURES)` tracks, one packed LongArray
// each. This codec preserved the source chunk's arrays verbatim, which is right
// for an untouched chunk and wrong for every edited one: a shaft a player dug, or
// a structure the generator placed, left the saved skyline at the pre-edit
// height. The predicates are the registry's pinned `Heightmap.Types` bits
// (`heightmap_counts`), the same question vanilla's `Types.isOpaque` and
// `Types.isOpaqueAfterLeaves` answer.

/// The four persisted heightmap types, keyed by vanilla's compound entry name.
/// `WORLD_SURFACE_WG`/`OCEAN_FLOOR_WG` are generation scratch and never saved.
const ANVIL_HEIGHTMAP_TYPES: [(&str, crate::block_registry::HeightmapKind); 4] = [
    (
        "WORLD_SURFACE",
        crate::block_registry::HeightmapKind::WorldSurface,
    ),
    (
        "OCEAN_FLOOR",
        crate::block_registry::HeightmapKind::OceanFloor,
    ),
    (
        "MOTION_BLOCKING",
        crate::block_registry::HeightmapKind::MotionBlocking,
    ),
    (
        "MOTION_BLOCKING_NO_LEAVES",
        crate::block_registry::HeightmapKind::MotionBlockingNoLeaves,
    ),
];

/// `Heightmaps` for the sections a chunk record is about to carry, or `None`
/// when no block registry is loaded — a build without the vanilla data cannot ask
/// the predicates, so the preserved source arrays stay authoritative there.
///
/// Each array is indexed `(z << 4) | x` and holds the first free `y` *relative to
/// the dimension floor*: vanilla's `Heightmap.getFirstAvailable` adds `minY`
/// back, which is what makes nine bits enough for a 384-block world
/// (`tools/heightmap_diff.py` decodes a real chunk the same way). A column whose
/// cells match no predicate keeps `0` — floor-relative `minY`, the answer
/// `GenerationContext::heightmap_above` gives for an empty column.
fn anvil_heightmaps(dim: DimId, sections: &[AnvilSection]) -> Option<AnvilNbt> {
    use crate::block_registry::HeightmapKind;
    let reg = breg()?;
    let min_y = dim.min_y();
    let height = dim.height();
    let bits = anvil_bits_for(height as usize + 1, 4);
    // Sections are encoded in ascending `y` order by every caller, but a decoded
    // record need not be: sort before scanning so "the highest matching cell"
    // really is the first one the reverse walk meets.
    let mut by_y: Vec<&AnvilSection> = sections.iter().collect();
    by_y.sort_by_key(|sec| sec.y);
    let mut types: Vec<(&str, AnvilNbt)> = Vec::with_capacity(ANVIL_HEIGHTMAP_TYPES.len());
    for (name, kind) in ANVIL_HEIGHTMAP_TYPES {
        let mut values = vec![0u64; 256];
        for lz in 0..16i32 {
            for lx in 0..16i32 {
                let mut first_free = None;
                for sec in by_y.iter().rev() {
                    let base = i32::from(sec.y) * 16;
                    for ly in (0..16i32).rev() {
                        let y = base + ly;
                        if y < min_y || y >= min_y + height {
                            continue;
                        }
                        let cell = ((ly << 8) | (lz << 4) | lx) as usize;
                        let state = sec.blocks[cell];
                        // A tombstoned cell re-encodes the mod block it was only
                        // while it still holds the air state the decode left in it
                        // (`anvil_section_to_nbt` applies the same rule). No
                        // predicate can be asked about that block, so count it for
                        // the three maps every block satisfies and never for the
                        // leaf variant: that reading cannot hide terrain from the
                        // client's skylight. A cell gameplay overwrote keeps its
                        // real state and is asked the real predicate.
                        let counts = if state == 0 && sec.tombstones.contains_key(&(cell as u16)) {
                            !matches!(kind, HeightmapKind::MotionBlockingNoLeaves)
                        } else {
                            reg.heightmap_counts(state, kind)
                        };
                        if counts {
                            first_free = Some((y + 1 - min_y) as u64);
                            break;
                        }
                    }
                    if first_free.is_some() {
                        break;
                    }
                }
                values[((lz << 4) | lx) as usize] = first_free.unwrap_or(0);
            }
        }
        types.push((name, AnvilNbt::LongArray(anvil_pack_longs(&values, bits))));
    }
    Some(anvil_obj(&types))
}

/// Encode a decoded chunk to the 1.21.1 root compound: `DataVersion`,
/// `xPos`/`zPos`/`yPos`, `Status`, `sections`, `block_entities`, `Heightmaps` —
/// plus every preserved root entry this chunk's source record carried
/// (`structures`, `neoforge:attachments`, `ForgeData`, `fabric:attachments`,
/// `entities`, `block_ticks`, ...). Preserved entries never overwrite a key
/// the codec emits itself, and the heightmaps this pass computes replace the
/// source chunk's preserved ones.
fn anvil_chunk_to_nbt(dim: DimId, chunk: &AnvilChunk, y_pos: i32) -> AnvilNbt {
    let sections: Vec<AnvilNbt> = chunk.sections.iter().map(anvil_section_to_nbt).collect();
    let mut root = anvil_obj(&[
        ("DataVersion", AnvilNbt::Int(chunk.data_version)),
        ("xPos", AnvilNbt::Int(chunk.cx)),
        ("zPos", AnvilNbt::Int(chunk.cz)),
        ("yPos", AnvilNbt::Int(y_pos)),
        (
            "Status",
            anvil_s(if chunk.status.is_empty() {
                "minecraft:full"
            } else {
                &chunk.status
            }),
        ),
        ("sections", anvil_list(sections)),
        ("block_entities", anvil_list(chunk.block_entities.clone())),
    ]);
    if let AnvilNbt::Compound(fields) = &mut root {
        let preserved = anvil_lock(anvil_chunk_preserved())
            .get(&(dim, chunk.cx, chunk.cz))
            .cloned();
        if let Some(extras) = preserved {
            for (key, value) in extras {
                fields.entry(key).or_insert(value);
            }
        }
        // Over the preserved copy, deliberately: the source chunk's arrays
        // describe its blocks, and the sections above are the ones being written
        // now. Keeping the stale pair is what let a save report the pre-edit
        // skyline to vanilla's own light, weather and spawn checks.
        if let Some(heightmaps) = anvil_heightmaps(dim, &chunk.sections) {
            anvil_put(fields, "Heightmaps", heightmaps);
        }
    }
    root
}

/// A decoded chunk's blocks as `world()` overlay cells for `dim`. Cells outside
/// the dimension's y window (a corrupt or foreign section list) are skipped.
fn anvil_chunk_edits(chunk: &AnvilChunk, dim: DimId) -> HashMap<u32, u32> {
    let mut edits = HashMap::new();
    let min_y = dim.min_y();
    let top_y = min_y + dim.height();
    for sec in &chunk.sections {
        let sy = i32::from(sec.y) * 16;
        if sy + 16 <= min_y || sy >= top_y {
            continue;
        }
        for lz in 0..16i32 {
            for ly in 0..16i32 {
                for lx in 0..16i32 {
                    let y = sy + ly;
                    if y < min_y || y >= top_y {
                        continue;
                    }
                    let st = sec.blocks[((ly << 8) | (lz << 4) | lx) as usize];
                    edits.insert(local_idx(chunk.cx * 16 + lx, y, chunk.cz * 16 + lz), st);
                }
            }
        }
    }
    edits
}

// ---------- level.dat (Gzip NBT, root { Data: {...} }) ----------

/// A parsed `level.dat`: the whole `Data` compound is kept verbatim, so fields
/// this server does not model (Player, DataPacks, enabled feature flags, custom
/// generator settings) survive an import -> export cycle byte-for-byte.
#[derive(Clone, Debug, PartialEq)]
struct AnvilLevelDat {
    data: AnvilNbt,
}

impl AnvilLevelDat {
    fn data(&self) -> &AnvilNbt {
        &self.data
    }
    fn data_mut(&mut self) -> &mut AnvilNbt {
        &mut self.data
    }

    fn data_version(&self) -> i32 {
        anvil_i32(self.data(), "DataVersion").unwrap_or(0)
    }
    #[cfg(all(test, megu_vanilla_data))]
    fn version_id(&self) -> i32 {
        anvil_i32(self.data(), "version").unwrap_or(0)
    }
    #[cfg(all(test, megu_vanilla_data))]
    fn level_name(&self) -> String {
        anvil_str(self.data(), "LevelName").unwrap_or_default()
    }
    fn seed(&self) -> i64 {
        self.data()
            .get("WorldGenSettings")
            .and_then(|w| anvil_i64(w, "seed"))
            .unwrap_or(0)
    }
    /// `WorldGenSettings.dimensions."minecraft:overworld".generator` lowered to
    /// the shared [`crate::json::J`] shape — the same object a world preset's
    /// `generator` field carries, so `worldgen::parse_overworld_generator`
    /// reads an imported world's persisted generator verbatim.
    pub(crate) fn worldgen_overworld_generator(&self) -> Option<crate::json::J> {
        let generator = self
            .data()
            .get("WorldGenSettings")?
            .get("dimensions")?
            .get("minecraft:overworld")?
            .get("generator")?;
        anvil_nbt_to_j(generator)
    }
    /// (SpawnX, SpawnY, SpawnZ, SpawnAngle).
    fn spawn(&self) -> (i32, i32, i32, f32) {
        (
            anvil_i32(self.data(), "SpawnX").unwrap_or(0),
            anvil_i32(self.data(), "SpawnY").unwrap_or(0),
            anvil_i32(self.data(), "SpawnZ").unwrap_or(0),
            anvil_f32(self.data(), "SpawnAngle").unwrap_or(0.0),
        )
    }
    fn time(&self) -> i64 {
        anvil_i64(self.data(), "Time").unwrap_or(0)
    }
    fn day_time(&self) -> i64 {
        anvil_i64(self.data(), "DayTime").unwrap_or(0)
    }
    fn difficulty(&self) -> i8 {
        anvil_i8(self.data(), "Difficulty").unwrap_or(2)
    }
    /// Vanilla's `DifficultyLocked`: the difficulty may not be changed again.
    fn difficulty_locked(&self) -> bool {
        anvil_i8(self.data(), "DifficultyLocked").unwrap_or(0) != 0
    }
    /// Vanilla's `hardcore`: difficulty is fixed at hard and the world is marked
    /// hardcore. A world that says so must keep saying so — the value is world
    /// state, not a creation-time hint.
    fn hardcore(&self) -> bool {
        anvil_i8(self.data(), "hardcore").unwrap_or(0) != 0
    }
    /// Vanilla's `allowCommands` ("cheats"): absent means off, as
    /// `PrimaryLevelData` reads the field. Only a world this server creates gets
    /// the on default, and that lives in the save's world config record.
    fn allow_commands(&self) -> bool {
        anvil_i8(self.data(), "allowCommands").unwrap_or(0) != 0
    }
    #[cfg(all(test, megu_vanilla_data))]
    fn game_type(&self) -> i32 {
        anvil_i32(self.data(), "GameType").unwrap_or(0)
    }
    /// (raining, rainTime, thundering, thunderTime).
    fn weather(&self) -> (bool, i32, bool, i32) {
        (
            anvil_i8(self.data(), "raining").unwrap_or(0) != 0,
            anvil_i32(self.data(), "rainTime").unwrap_or(0),
            anvil_i8(self.data(), "thundering").unwrap_or(0) != 0,
            anvil_i32(self.data(), "thunderTime").unwrap_or(0),
        )
    }
    /// (center_x, center_z, size, warning_blocks, warning_time, damage/block, safe_zone).
    fn border(&self) -> (f64, f64, f64, f64, f64, f64, f64) {
        (
            anvil_f64(self.data(), "BorderCenterX").unwrap_or(0.0),
            anvil_f64(self.data(), "BorderCenterZ").unwrap_or(0.0),
            anvil_f64(self.data(), "BorderSize").unwrap_or(WORLD_BORDER_MAX_SIZE),
            anvil_f64(self.data(), "BorderWarningBlocks").unwrap_or(5.0),
            anvil_f64(self.data(), "BorderWarningTime").unwrap_or(15.0),
            anvil_f64(self.data(), "BorderDamagePerBlock").unwrap_or(0.2),
            anvil_f64(self.data(), "BorderSafeZone").unwrap_or(5.0),
        )
    }
    /// `(BorderSizeLerpTarget, BorderSizeLerpTime)`: the size the border is
    /// heading for and the level ticks left to get there. `(0, 0)` — or a file
    /// without the pair — means the border is not moving.
    fn border_lerp(&self) -> (f64, i64) {
        (
            anvil_f64(self.data(), "BorderSizeLerpTarget").unwrap_or(0.0),
            anvil_i64(self.data(), "BorderSizeLerpTime").unwrap_or(0),
        )
    }
    /// Vanilla's `clearWeatherTime`: ticks left of a `/weather clear` countdown,
    /// absent (or a stored negative) reads as no countdown.
    fn clear_weather_time(&self) -> i32 {
        anvil_i32(self.data(), "clearWeatherTime")
            .unwrap_or(0)
            .max(0)
    }
    /// name -> the string-encoded value vanilla stores ("true"/"false"/digits).
    fn game_rules(&self) -> std::collections::BTreeMap<String, String> {
        let mut rules = std::collections::BTreeMap::new();
        if let Some(AnvilNbt::Compound(values)) = self.data().get("GameRules") {
            for (k, v) in values {
                if let Some(v) = anvil_str_of(v) {
                    rules.insert(String::from_utf16_lossy(&k.0), v);
                }
            }
        }
        rules
    }

    /// One field write into the `Data` compound.
    fn set(&mut self, key: &str, value: AnvilNbt) {
        if let AnvilNbt::Compound(values) = self.data_mut() {
            anvil_put(values, key, value);
        }
    }
}

fn read_level_dat(bytes: &[u8]) -> Result<AnvilLevelDat, String> {
    let (_, root) = crate::nbt::read_gzip(bytes, ANVIL_LEVEL_NBT_BUDGET)
        .map_err(|e| format!("invalid level.dat NBT: {e}"))?;
    match root.get("Data") {
        Some(data @ AnvilNbt::Compound(_)) => Ok(AnvilLevelDat { data: data.clone() }),
        _ => Err("level.dat has no Data compound".to_string()),
    }
}

fn write_level_dat(level: &AnvilLevelDat) -> Result<Vec<u8>, String> {
    let root = anvil_obj(&[("Data", level.data().clone())]);
    let nbt = crate::nbt::write_named(&crate::nbt::NbtString(Vec::new()), &root)
        .map_err(|e| format!("cannot encode level.dat: {e}"))?;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(&nbt)
        .and_then(|_| e.finish())
        .map_err(|e| format!("cannot gzip level.dat: {e}"))
}

fn read_level_dat_path(path: &std::path::Path) -> Result<AnvilLevelDat, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    read_level_dat(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_level_dat_path(path: &std::path::Path, level: &AnvilLevelDat) -> Result<(), String> {
    let bytes = write_level_dat(level)?;
    anvil_atomic_write(path, &bytes)
}

/// Every gamerule value as vanilla's `GameRules` compound stores it: booleans as
/// "true"/"false", integers as decimal strings.
fn anvil_gamerule_string(is_bool: bool, value: i32) -> String {
    if is_bool {
        if value != 0 { "true" } else { "false" }.to_string()
    } else {
        value.to_string()
    }
}

/// Live `GameRules` compound from `command_gamerules()` + the eight atomic rules
/// `gamerule_value` treats as authoritative.
fn anvil_gamerules_nbt() -> AnvilNbt {
    let rules = anvil_lock(command_gamerules());
    anvil_obj(
        &COMMAND_GAMERULE_DEFAULTS
            .iter()
            .map(|&(name, is_bool, _)| {
                (
                    name,
                    anvil_s(&anvil_gamerule_string(
                        is_bool,
                        gamerule_value(name, &rules),
                    )),
                )
            })
            .collect::<Vec<_>>(),
    )
}

/// Apply a parsed `GameRules` compound: known rules update both the command
/// registry and the eight live atomics; unknown names are ignored.
fn anvil_apply_gamerules(rules: &std::collections::BTreeMap<String, String>) {
    let mut map = anvil_lock(command_gamerules());
    for &(name, is_bool, _) in COMMAND_GAMERULE_DEFAULTS {
        let Some(text) = rules.get(name) else {
            continue;
        };
        let value = if is_bool {
            match text.as_str() {
                "true" => 1,
                "false" => 0,
                _ => continue,
            }
        } else {
            match text.parse::<i32>() {
                Ok(v) => v,
                Err(_) => continue,
            }
        };
        map.insert(name, value);
        gamerule_atomic_store(name, value);
    }
}

/// The `WorldGenSettings.dimensions` entries for the three vanilla dims. `type`
/// is a dimension-type file reference resolved against the always-on vanilla
/// datapack; `generator` names the vanilla noise-settings/preset files the same
/// way, so the written level.dat is loadable without any datapack in the world.
fn anvil_level_dimensions() -> AnvilNbt {
    let noise = |settings: &str, biome_source: AnvilNbt| {
        anvil_obj(&[
            ("type", anvil_s("minecraft:noise")),
            ("settings", anvil_s(settings)),
            ("biome_source", biome_source),
        ])
    };
    let multi_noise = |preset: &str| {
        anvil_obj(&[
            ("type", anvil_s("minecraft:multi_noise")),
            ("preset", anvil_s(preset)),
        ])
    };
    // The overworld generator is the world preset's resolved choice — flat and
    // debug presets persist their effective settings exactly like vanilla's
    // `WorldGenSettings`; `None` (pre-init diagnostics) keeps the normal noise
    // generator this function always wrote.
    let overworld_generator = anvil_overworld_generator_nbt()
        .unwrap_or_else(|| noise("minecraft:overworld", multi_noise("minecraft:overworld")));
    let mut dims = anvil_obj(&[
        (
            "minecraft:overworld",
            anvil_obj(&[
                ("type", anvil_s("minecraft:overworld")),
                ("generator", overworld_generator),
            ]),
        ),
        (
            "minecraft:the_nether",
            anvil_obj(&[
                ("type", anvil_s("minecraft:the_nether")),
                (
                    "generator",
                    noise("minecraft:nether", multi_noise("minecraft:nether")),
                ),
            ]),
        ),
        (
            "minecraft:the_end",
            anvil_obj(&[
                ("type", anvil_s("minecraft:the_end")),
                (
                    "generator",
                    noise(
                        "minecraft:end",
                        anvil_obj(&[
                            ("type", anvil_s("minecraft:the_end")),
                            ("seed", AnvilNbt::Long(0)),
                        ]),
                    ),
                ),
            ]),
        ),
    ]);
    // Registered custom dimensions ride along the same way vanilla writes
    // them: `<ns>:<path>` -> {type, generator}. The type is emitted as a full
    // inline compound — a holder accepts a direct value, and carrying every
    // field means an import of this exact level.dat restores the dimension's
    // real window instead of the fallback's.
    if let AnvilNbt::Compound(fields) = &mut dims {
        for spec in worldgen::custom_dimension_specs() {
            anvil_put(
                fields,
                spec.key,
                anvil_obj(&[
                    ("type", anvil_dimension_type_nbt(&spec)),
                    ("generator", anvil_custom_dim_generator_nbt(&spec)),
                ]),
            );
        }
    }
    dims
}

/// A registered custom dimension's `dimension_type` as a full inline
/// compound — the same fields `parse_dimension_type` reads, so importing
/// this level.dat reproduces the spec field-for-field.
fn anvil_dimension_type_nbt(spec: &worldgen::DimensionSpec) -> AnvilNbt {
    let byte = |b: bool| AnvilNbt::Byte(i8::from(b));
    let mut fields = vec![
        ("min_y", AnvilNbt::Int(spec.min_y)),
        ("height", AnvilNbt::Int(spec.height)),
        ("logical_height", AnvilNbt::Int(spec.logical_height)),
        ("has_skylight", byte(spec.has_skylight)),
        ("has_ceiling", byte(spec.has_ceiling)),
        ("ultrawarm", byte(spec.ultrawarm)),
        ("natural", byte(spec.natural)),
        (
            "coordinate_scale",
            AnvilNbt::Double(spec.coordinate_scale.to_bits()),
        ),
        (
            "ambient_light",
            AnvilNbt::Float(spec.ambient_light.to_bits()),
        ),
        ("piglin_safe", byte(spec.piglin_safe)),
        ("has_raids", byte(spec.has_raids)),
        ("bed_works", byte(spec.bed_works)),
        ("respawn_anchor_works", byte(spec.respawn_anchor_works)),
        ("effects", anvil_s(&spec.effects)),
        ("infiniburn", anvil_s(&spec.infiniburn)),
        (
            "monster_spawn_light_level",
            AnvilNbt::Int(spec.monster_spawn_light_level),
        ),
        (
            "monster_spawn_block_light_limit",
            AnvilNbt::Int(spec.monster_spawn_block_light_limit),
        ),
    ];
    if let Some(fixed) = spec.fixed_time {
        fields.push(("fixed_time", AnvilNbt::Long(fixed)));
    }
    anvil_obj(&fields)
}

/// A registered custom dimension's `generator` compound, reconstructed from
/// its `CustomGeneratorKind`: noise presets name their settings + biome
/// preset, flat worlds name their layers and biome, void worlds keep their
/// declared biome. Everything else a level.dat reader needs lives in the
/// inline type next to it.
fn anvil_custom_dim_generator_nbt(spec: &worldgen::DimensionSpec) -> AnvilNbt {
    let biome = spec.default_biome.as_deref().unwrap_or("minecraft:plains");
    match &spec.generator {
        worldgen::CustomGeneratorKind::Noise { preset } => anvil_obj(&[
            ("type", anvil_s("minecraft:noise")),
            ("settings", anvil_s(&format!("minecraft:{}", preset.name()))),
            (
                "biome_source",
                anvil_obj(&[
                    ("type", anvil_s("minecraft:multi_noise")),
                    ("preset", anvil_s(&format!("minecraft:{}", preset.name()))),
                ]),
            ),
        ]),
        worldgen::CustomGeneratorKind::Flat { layers, .. } => {
            let layer_nbt: Vec<AnvilNbt> = layers
                .iter()
                .map(|&(state, height)| {
                    let name = breg()
                        .map(|r| r.name_of(u32::from(state)).to_string())
                        .unwrap_or_else(|| "minecraft:air".to_string());
                    anvil_obj(&[
                        ("block", anvil_s(&name)),
                        ("height", AnvilNbt::Int(height as i32)),
                    ])
                })
                .collect();
            anvil_obj(&[
                ("type", anvil_s("minecraft:flat")),
                (
                    "settings",
                    anvil_obj(&[("layers", anvil_list(layer_nbt)), ("biome", anvil_s(biome))]),
                ),
            ])
        }
        worldgen::CustomGeneratorKind::Void { .. } => anvil_obj(&[
            ("type", anvil_s("minecraft:debug")),
            ("biome", anvil_s(biome)),
        ]),
    }
}

/// The resolved overworld world preset as a level.dat `generator` compound —
/// `worldgen::OverworldGenerator` in the same shape `parse_overworld_generator`
/// reads back, so an export -> import round-trip restores flat layers, the
/// fixed biome source and the debug generator verbatim. `None` before
/// `worldgen::init_overworld` has run.
fn anvil_overworld_generator_nbt() -> Option<AnvilNbt> {
    use worldgen::{OverworldBiomeSource, OverworldGenerator};
    match worldgen::overworld_generator()? {
        OverworldGenerator::Noise {
            settings,
            biome_source,
        } => {
            let biome_source = match biome_source {
                OverworldBiomeSource::MultiNoise(tree) => anvil_obj(&[
                    ("type", anvil_s("minecraft:multi_noise")),
                    ("preset", anvil_s(&format!("minecraft:{tree}"))),
                ]),
                OverworldBiomeSource::Fixed(biome) => anvil_obj(&[
                    ("type", anvil_s("minecraft:fixed")),
                    ("biome", anvil_s(&biome)),
                ]),
            };
            Some(anvil_obj(&[
                ("type", anvil_s("minecraft:noise")),
                ("settings", anvil_s(&settings)),
                ("biome_source", biome_source),
            ]))
        }
        OverworldGenerator::Flat(flat) => {
            let layer_nbt: Vec<AnvilNbt> = flat
                .layers
                .iter()
                .enumerate()
                .map(|(i, &(state, height))| {
                    let name = flat
                        .layer_blocks
                        .get(i)
                        .cloned()
                        .or_else(|| breg().map(|r| r.name_of(u32::from(state)).to_string()))
                        .unwrap_or_else(|| "minecraft:air".to_string());
                    anvil_obj(&[
                        ("block", anvil_s(&name)),
                        ("height", AnvilNbt::Int(height as i32)),
                    ])
                })
                .collect();
            let mut settings = vec![
                ("layers", anvil_list(layer_nbt)),
                ("biome", anvil_s(&flat.biome)),
                ("lakes", AnvilNbt::Byte(i8::from(flat.lakes))),
                ("features", AnvilNbt::Byte(i8::from(flat.features))),
            ];
            if !flat.structure_overrides.is_empty() {
                settings.push((
                    "structure_overrides",
                    anvil_list(
                        flat.structure_overrides
                            .iter()
                            .map(|name| anvil_s(name))
                            .collect(),
                    ),
                ));
            }
            Some(anvil_obj(&[
                ("type", anvil_s("minecraft:flat")),
                ("settings", anvil_obj(&settings)),
            ]))
        }
        OverworldGenerator::Debug { biome, .. } => Some(anvil_obj(&[
            ("type", anvil_s("minecraft:debug")),
            ("biome", anvil_s(&biome)),
        ])),
    }
}

/// Total world age (`level.dat` `Time`) carried over from the loaded world.
/// Vanilla keeps the age apart from `DayTime`, the time of day `WORLD_TIME`
/// tracks; stamping one counter into both fields reset a world's age on every
/// save, so the two are persisted distinctly.
static ANVIL_WORLD_AGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One level tick in milliseconds, from the server's own tick length rather than a
/// second copy of the number: `level.dat` counts border lerp time in ticks while
/// the border state interpolates in milliseconds.
fn anvil_ms_per_tick() -> i64 {
    i64::try_from(TICK_MS).unwrap_or(1).max(1)
}

/// `ServerLevelData.getClearWeatherTime`: the ticks left of a `/weather clear`
/// countdown, read from the state machine the environment tick advances and
/// clamped at zero because the field is a countdown, not a signed timer.
fn anvil_clear_weather_time() -> i32 {
    weather_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_weather_time()
        .max(0)
}

/// Snapshot the live world state into a `Data` compound: identity fields, spawn,
/// time, difficulty and whether it is locked, `hardcore`/`allowCommands`,
/// weather, border, gamemode, and all 51 gamerules. The `DataVersion` stamp
/// follows `data_version`, so `Version.Name` reports the release that version
/// names. Root entries the loaded `level.dat` carried that this codec does not
/// model merge back at the end, so nothing vanilla or a mod wrote is dropped by
/// a save.
fn anvil_level_dat_from_state(level_name: &str, data_version: i32) -> AnvilLevelDat {
    let schema = AnvilSchemaVersion::from_data_version(data_version);
    // One store per statement: each guard is dropped at its own block, so the
    // snapshot never holds the spawn point, the border and the preserved root
    // entries at the same time.
    let spawn = {
        let store = anvil_lock(&WORLD_SPAWN);
        *store
    };
    let now_ms = border_now_ms();
    let border = {
        let store = anvil_lock(world_border());
        *store
    };
    let raining = RAINING.load(Ordering::Relaxed);
    let thundering = THUNDERING.load(Ordering::Relaxed);
    let seed = WORLD_SEED.load(Ordering::Relaxed) as i64;
    let mut level = AnvilLevelDat {
        data: anvil_obj(&[]),
    };
    let mut put = |key: &str, value: AnvilNbt| level.set(key, value);
    put("DataVersion", AnvilNbt::Int(schema.data_version()));
    put("version", AnvilNbt::Int(ANVIL_LEVEL_VERSION));
    put(
        "Version",
        anvil_obj(&[
            ("Id", AnvilNbt::Int(schema.data_version())),
            ("Name", anvil_s(schema.release_name())),
            ("Series", anvil_s("main")),
            ("Snapshot", AnvilNbt::Byte(0)),
        ]),
    );
    put("LevelName", anvil_s(level_name));
    put(
        "WorldGenSettings",
        anvil_obj(&[
            ("seed", AnvilNbt::Long(seed)),
            ("generate_features", AnvilNbt::Byte(1)),
            ("bonus_chest", AnvilNbt::Byte(0)),
            ("dimensions", anvil_level_dimensions()),
        ]),
    );
    put("SpawnX", AnvilNbt::Int(spawn.0.floor() as i32));
    put("SpawnY", AnvilNbt::Int(spawn.1.floor() as i32));
    put("SpawnZ", AnvilNbt::Int(spawn.2.floor() as i32));
    put("SpawnAngle", AnvilNbt::Float(spawn.3.to_bits()));
    // `DayTime` is the time of day this server ticks; `Time` is the world age,
    // which vanilla never lets fall below it. Persisting one counter in both
    // fields would reset the age of a world every time it is saved.
    let day_time = WORLD_TIME.load(Ordering::Relaxed) as i64;
    let world_age = (ANVIL_WORLD_AGE.load(Ordering::Relaxed) as i64).max(day_time);
    put("Time", AnvilNbt::Long(world_age));
    put("DayTime", AnvilNbt::Long(day_time));
    put(
        "Difficulty",
        AnvilNbt::Byte(DIFFICULTY.load(Ordering::Relaxed).min(3) as i8),
    );
    // The three world settings vanilla keeps beside `Difficulty` are live state,
    // not constants: writing a fresh world's values here demotes a hardcore
    // world and forgets that its difficulty was locked.
    put(
        "DifficultyLocked",
        AnvilNbt::Byte(i8::from(DIFFICULTY_LOCKED.load(Ordering::Relaxed) != 0)),
    );
    put(
        "GameType",
        AnvilNbt::Int(i32::from(DEFAULT_GAME_MODE.load(Ordering::Relaxed))),
    );
    put(
        "allowCommands",
        AnvilNbt::Byte(i8::from(ALLOW_COMMANDS.load(Ordering::Relaxed))),
    );
    put(
        "hardcore",
        AnvilNbt::Byte(i8::from(HARDCORE.load(Ordering::Relaxed))),
    );
    put("raining", AnvilNbt::Byte((raining > 0) as i8));
    put(
        "rainTime",
        AnvilNbt::Int(raining.min(i32::MAX as u64) as i32),
    );
    put("thundering", AnvilNbt::Byte((thundering > 0) as i8));
    put(
        "thunderTime",
        AnvilNbt::Int(thundering.min(i32::MAX as u64) as i32),
    );
    // `clearWeatherTime` is `/weather clear <duration>`'s countdown: vanilla
    // decrements it once per level tick and pins both flags clear while it holds.
    // It lives in the ticked state machine, which is where the decay happens;
    // the field here is that counter, so a save taken mid-countdown resumes the
    // clear sky instead of raining 600 ticks early.
    put(
        "clearWeatherTime",
        AnvilNbt::Int(anvil_clear_weather_time()),
    );
    put("BorderCenterX", AnvilNbt::Double(border.center_x.to_bits()));
    put("BorderCenterZ", AnvilNbt::Double(border.center_z.to_bits()));
    put(
        "BorderSize",
        AnvilNbt::Double(border.current_size(now_ms).to_bits()),
    );
    put(
        "BorderSizeLerpTarget",
        AnvilNbt::Double(border.new_size.to_bits()),
    );
    put(
        "BorderSizeLerpTime",
        // Vanilla's `BorderSizeLerpTime` is the remaining *level ticks*
        // (`WorldBorder$Settings` writes `getLerpTime()`), while the border state
        // here interpolates in milliseconds. Writing milliseconds made a border
        // mid-shrink resume twenty times too slowly after a reload.
        AnvilNbt::Long(border.lerp_remaining_ms(now_ms).max(0) / anvil_ms_per_tick()),
    );
    put(
        "BorderWarningBlocks",
        AnvilNbt::Double(f64::from(border.warning_blocks).to_bits()),
    );
    put(
        "BorderWarningTime",
        AnvilNbt::Double(f64::from(border.warning_time_secs).to_bits()),
    );
    put(
        "BorderDamagePerBlock",
        AnvilNbt::Double(border.damage_per_block.to_bits()),
    );
    put(
        "BorderSafeZone",
        AnvilNbt::Double(border.damage_safe_zone.to_bits()),
    );
    put("GameRules", anvil_gamerules_nbt());
    // Everything the loaded `level.dat` carried that this snapshot does not
    // emit (`Player`, `DataPacks`, `enabled_features`, `initialized`, a newer
    // `WorldGenSettings` shape) merges back verbatim — never over an emitted
    // key, so the live state above always wins.
    let preserved = {
        let store = anvil_lock(anvil_level_preserved());
        store.clone()
    };
    if let AnvilNbt::Compound(map) = level.data_mut() {
        for (key, value) in preserved {
            map.entry(key).or_insert(value);
        }
    }
    level
}

/// The `(world age, time of day)` a `level.dat` carries. `Time` is the total
/// age and `DayTime` the time of day; vanilla's fallback when `DayTime` is
/// absent or zero is the age itself, so a save written without it still moves
/// the clock forward.
fn anvil_level_times(level: &AnvilLevelDat) -> (u64, u64) {
    let age = level.time().max(0) as u64;
    let day = level.day_time().max(0) as u64;
    (age, if day == 0 { age } else { day })
}

/// Apply a parsed `Data` compound to the live world state.
fn anvil_apply_level_dat(level: &AnvilLevelDat) {
    anvil_remember_level_dat(level);
    WORLD_SEED.store(level.seed() as u64, Ordering::Relaxed);
    let (sx, sy, sz, angle) = level.spawn();
    *anvil_lock(&WORLD_SPAWN) = (
        f64::from(sx) + 0.5,
        f64::from(sy),
        f64::from(sz) + 0.5,
        angle,
    );
    let (time, day_time) = anvil_level_times(level);
    WORLD_TIME.store(day_time, Ordering::Relaxed);
    // `Time` is the world age and never sits below the time of day; keeping the
    // larger of the two means a save this server writes still reports an age
    // that only grows.
    ANVIL_WORLD_AGE.store(time.max(day_time), Ordering::Relaxed);
    DIFFICULTY.store(level.difficulty().clamp(0, 3) as u8, Ordering::Relaxed);
    // The three settings `anvil_level_dat_from_state` writes back: vanilla keeps
    // them in level.dat, so an import that dropped them would demote the world on
    // the very next export. They land in the same state the save codec persists.
    HARDCORE.store(level.hardcore(), Ordering::Relaxed);
    DIFFICULTY_LOCKED.store(u8::from(level.difficulty_locked()), Ordering::Relaxed);
    ALLOW_COMMANDS.store(level.allow_commands(), Ordering::Relaxed);
    let (raining, rain_time, thundering, thunder_time) = level.weather();
    RAINING.store(
        if raining { rain_time.max(0) as u64 } else { 0 },
        Ordering::Relaxed,
    );
    THUNDERING.store(
        if thundering {
            thunder_time.max(0) as u64
        } else {
            0
        },
        Ordering::Relaxed,
    );
    // The five weather fields vanilla's `ServerLevelData` carries go into the
    // ticked state machine, not just the two timers: `clearWeatherTime` is a
    // countdown the tick decrements, so seeding only the timers silently ended a
    // `/weather clear` at every reload. The mirror is stamped in the same pass so
    // `weather_import_external` reads these as the state's own values instead of
    // an external write it has to rebuild (which would drop the countdown).
    {
        let mut w = weather_state().lock().unwrap_or_else(|e| e.into_inner());
        *w = megu_core::world_cycle::VanillaWeatherState::from_saved(
            level.clear_weather_time(),
            rain_time,
            thunder_time,
            raining,
            thundering,
        );
    }
    MIRROR_RAIN.store(RAINING.load(Ordering::Relaxed), Ordering::Relaxed);
    MIRROR_THUNDER.store(THUNDERING.load(Ordering::Relaxed), Ordering::Relaxed);
    let (cx, cz, size, warn_blocks, warn_time, damage, safe) = level.border();
    {
        let mut border = anvil_lock(world_border());
        border.center_x = cx;
        border.center_z = cz;
        border.old_size = size.clamp(1.0, WORLD_BORDER_MAX_SIZE);
        border.new_size = border.old_size;
        border.lerp_start_ms = 0;
        border.lerp_duration_ms = 0;
        border.damage_per_block = damage;
        border.damage_safe_zone = safe;
        border.warning_blocks = warn_blocks as i32;
        border.warning_time_secs = warn_time as i32;
        // A border caught mid-move keeps moving: `BorderSizeLerpTarget` is where it
        // is heading and `BorderSizeLerpTime` the level ticks left, so a reload
        // resumes the interpolation from the size the file recorded instead of
        // freezing the border at it.
        let (lerp_target, lerp_ticks) = level.border_lerp();
        if lerp_ticks > 0 && lerp_target > 0.0 {
            border.new_size = lerp_target.clamp(1.0, WORLD_BORDER_MAX_SIZE);
            border.lerp_start_ms = border_now_ms();
            border.lerp_duration_ms = lerp_ticks.saturating_mul(anvil_ms_per_tick());
        }
    }
    let rules = level.game_rules();
    if !rules.is_empty() {
        anvil_apply_gamerules(&rules);
    }
}

// ---------- world import / export ----------

/// One chunk's parsed contents, ready to apply: `edits` is in `world()`'s
/// `(idx -> state)` shape; block entities stay as raw compounds.
#[derive(Clone, Debug)]
struct AnvilImportedChunk {
    dim: DimId,
    cx: i32,
    cz: i32,
    edits: HashMap<u32, u32>,
    block_entities: Vec<AnvilNbt>,
    /// Palette entries that resolved to no known state — reported, not applied.
    unknown_states: usize,
    /// Section entries dropped for carrying no `Y` index at all.
    dropped_sections: usize,
}

/// What `import_anvil_world` parsed out of a vanilla world directory.
#[derive(Clone, Debug, Default)]
struct AnvilImportReport {
    level: Option<AnvilLevelDat>,
    chunks: Vec<AnvilImportedChunk>,
    region_files: usize,
    /// Region files that read but had chunks which did not decode.
    chunk_errors: Vec<String>,
    /// Observed chunk `DataVersion` -> decoded chunk count. The multi-version
    /// intake diagnostic: which releases a directory actually contains.
    data_version_counts: std::collections::BTreeMap<i32, usize>,
    /// Chunks whose `DataVersion` classified outside `Native`/`Compatible` —
    /// corrupt (missing) values land here beside unlisted future releases.
    unsupported_chunks: usize,
    /// Section entries dropped for carrying no `Y` index at all.
    dropped_sections: usize,
    /// `(dimension, decoded projection, verbatim NBT)` from vanilla entity region files.
    /// The projection resolves UUID/equipment/passenger identity; the verbatim tag is kept
    /// so unsupported mob-specific fields survive the round trip.
    entities: Vec<(DimId, EntityPersistRecord, AnvilNbt)>,
    /// `(dimension, cx, cz)` of every entity chunk slot the import read, with or
    /// without a decodable entity. The export pass clears a slot in this set once
    /// its entity list has emptied, which is what stops a dead mob's record from
    /// being copied through and resurrected.
    entity_chunks: Vec<(DimId, i32, i32)>,
    /// One `data/` lane per dimension, keyed by the canonical dimension id: the
    /// documents that passed the strict `SavedData` envelope plus the ones this
    /// codec refused, whose bytes are kept verbatim. Vanilla keeps one
    /// `DimensionDataStorage` per `ServerLevel`, so a document is identified by
    /// `(dimension, name)` — two dimensions can hold a document of the same name.
    saved_data: std::collections::BTreeMap<String, AnvilSavedDataLane>,
    /// Accepted `SavedData` documents per dimension: the intake diagnostic for
    /// `data/` directories, mirroring `data_version_counts` for chunks.
    saved_data_files: std::collections::BTreeMap<String, usize>,
    /// `data/scoreboard.dat` decoded into the live registries' shape, when the
    /// world carried one. The document is modelled rather than passed through like
    /// every other `data/` file, because the live scoreboard and team registries
    /// are what a save re-encodes.
    scoreboard: Option<ScoreboardDatSnapshot>,
    /// Every decoded `poi/r.<rx>.<rz>.mca` slot: the dimension it belongs to, its
    /// chunk column, and the `Sections`/`Records` tree the village registry is
    /// installed from.
    poi: Vec<(DimId, i32, i32, AnvilPoiChunk)>,
    /// `(dimension, cx, cz)` of every `poi` slot the import read, so the export
    /// pass can clear a slot whose records have all gone.
    poi_chunks: Vec<(DimId, i32, i32)>,
    /// `poi/r.<rx>.<rz>.mca` files read, and the records they carried: the
    /// intake diagnostic for the POI store, mirroring `region_files`.
    poi_files: usize,
    poi_records: usize,
}

#[derive(Clone, Debug, Default)]
struct AnvilExportReport {
    level_written: bool,
    region_files: usize,
    chunks_written: usize,
    /// `playerdata/<uuid>.dat` records written for the live players. Diagnostic:
    /// `--export-anvil`'s summary line reports how many live player records
    /// reached `playerdata/`.
    players_written: usize,
    /// `poi/r.<rx>.<rz>.mca` files written and POI records they carried.
    poi_files: usize,
    poi_records: usize,
}

/// Every `.mca` in `dir`, parsed and decoded. Region files are read in sorted
/// order so the report is deterministic.
fn anvil_import_region_dir(
    dir: &std::path::Path,
    dim: DimId,
    report: &mut AnvilImportReport,
) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(()); // no region dir: that dimension simply has no save data
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();
    files.sort();
    for file in files {
        // Tolerant read: one corrupt slot degrades to a chunk error and its
        // valid neighbors still import — a single torn record must not take a
        // whole 1024-chunk file's good data down with it. The merge-write
        // paths keep the strict reader for the opposite reason.
        let (region, slot_errors) =
            read_region_file_tolerant(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        report.chunk_errors.extend(
            slot_errors
                .iter()
                .map(|e| format!("{}: {e}", file.display())),
        );
        report.region_files += 1;
        for (&slot, record) in &region.chunks {
            match anvil_chunk_from_nbt(&record.nbt, slot) {
                Ok(chunk) => {
                    anvil_remember_chunk(dim, &chunk, &record.nbt);
                    *report
                        .data_version_counts
                        .entry(chunk.data_version)
                        .or_insert(0) += 1;
                    if !matches!(
                        classify_anvil_data_version(chunk.data_version),
                        AnvilVersionSupport::Native | AnvilVersionSupport::Compatible
                    ) {
                        report.unsupported_chunks += 1;
                    }
                    report.dropped_sections += chunk.dropped_sections;
                    report.chunks.push(AnvilImportedChunk {
                        dim,
                        cx: chunk.cx,
                        cz: chunk.cz,
                        edits: anvil_chunk_edits(&chunk, dim),
                        block_entities: chunk.block_entities.clone(),
                        unknown_states: chunk.unknown_states,
                        dropped_sections: chunk.dropped_sections,
                    });
                }
                Err(e) => report.chunk_errors.push(format!(
                    "{} ({},{}): {e}",
                    file.display(),
                    slot.0,
                    slot.1
                )),
            }
        }
    }
    Ok(())
}

/// Import every entity chunk in one vanilla `entities` region directory. Entity chunks
/// use the ordinary Anvil region envelope but carry a `Position`, an `Entities` list and
/// no chunk sections. Unsupported entity-specific keys stay in the raw tag next to the
/// projection, and each present slot is remembered so the export pass can clear it once
/// its last entity goes.
fn anvil_import_entity_dir(
    dir: &std::path::Path,
    dim: DimId,
    report: &mut AnvilImportReport,
) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();
    files.sort();
    for file in files {
        let (region, slot_errors) =
            read_region_file_tolerant(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        report.chunk_errors.extend(
            slot_errors
                .iter()
                .map(|e| format!("{}: {e}", file.display())),
        );
        for (&slot, record) in &region.chunks {
            report.entity_chunks.push((dim, slot.0, slot.1));
            // Vanilla's `EntityStorage.readChunkPos` cross-checks the slot against
            // the chunk it names and reports a save that mis-filed it. Both
            // outcomes are diagnostics there (`Failed to parse chunk {} position
            // info`, `Chunk file at {} is in the wrong location`), and the
            // entities still load, so neither costs this import a mob.
            match anvil_entity_chunk_position(&record.nbt) {
                Some(pos) if pos == slot => {}
                Some(pos) => report.chunk_errors.push(format!(
                    "{} ({},{}): entity chunk is in the wrong location: slot holds ({},{}), Position says ({},{})",
                    file.display(),
                    slot.0,
                    slot.1,
                    slot.0,
                    slot.1,
                    pos.0,
                    pos.1
                )),
                None => report.chunk_errors.push(format!(
                    "{} ({},{}): entity chunk carries no usable Position int array",
                    file.display(),
                    slot.0,
                    slot.1
                )),
            }
            let Some(AnvilNbt::List(_, entities)) = record.nbt.get("Entities") else {
                continue;
            };
            for entity in entities {
                match EntityPersistRecord::from_vanilla_nbt(entity) {
                    Ok(mut decoded) => {
                        decoded.dimension = dim.dimension_id().to_owned();
                        report.entities.push((dim, decoded, entity.clone()));
                    }
                    Err(e) => report.chunk_errors.push(format!(
                        "{} ({},{}): entity NBT did not decode: {e}",
                        file.display(),
                        slot.0,
                        slot.1
                    )),
                }
            }
        }
    }
    Ok(())
}

// ---------- `poi/r.<rx>.<rz>.mca`: vanilla's point-of-interest store ----------
//
// Vanilla owner: `net.minecraft.world.entity.ai.village.poi.PoiManager`, a
// `SectionStorage<PoiSection>` subclass. `SectionStorage.readChunk`/`writeChunk`
// (javap of the mapped class, obf `dwt`) build the chunk payload as
// `{Sections: {"<sectionY>": <PoiSection>}, DataVersion: <int>}`, where the
// section key is `Integer.toString(sectionY)` over the level's absolute section
// range and the `Sections` map is written through `DynamicOps.createMap`.
// `PoiSection`'s own codec (`PoiSection.a(Runnable)`, obf `ceu`) is
// `{Valid: Codec.BOOL.lenientOptionalFieldOf("Valid", false),
//   Records: PoiRecord.CODEC.listOf().fieldOf("Records")}`,
// and `PoiRecord`'s codec (`ceu`'s `cet`) is
// `{pos: BlockPos.CODEC.fieldOf("pos"),
//   type: RegistryFixedCodec.create(Registries.POINT_OF_INTEREST_TYPE).fieldOf("type"),
//   free_tickets: Codec.INT.fieldOf("free_tickets").orElse(0)}`.
// `BlockPos.CODEC` is an int stream, so `pos` is an `[I; x, y, z]`; `type` is a
// resource-location string (a *fixed* codec, not a registry id).
//
// Megu owner: this section. The region envelope itself is the shared one —
// `region/` and `entities/` use the same location/timestamp tables and 4 KiB
// sectors — so the reader, the merge writer and the atomic staging are reused
// verbatim; only the payload is modeled here.

/// One `Records` entry: vanilla's `PoiRecord`.
#[derive(Clone, Debug, PartialEq)]
struct AnvilPoiRecord {
    pos: (i32, i32, i32),
    /// The `type` resource location, kept verbatim: a modded POI type has no
    /// entry in this build's registry and must round-trip unchanged.
    poi_type: String,
    /// `free_tickets`: the tickets nobody holds. Vanilla defaults a missing
    /// field to 0, so a record without it decodes as fully claimed.
    free_tickets: i32,
    /// `Records` keys this codec does not model, written back beside the rest.
    extra: Vec<(String, AnvilNbt)>,
}

/// One `Sections["<sectionY>"]` entry: vanilla's `PoiSection`.
#[derive(Clone, Debug, PartialEq)]
struct AnvilPoiSection {
    /// `Valid`: whether this section holds the complete POI set for its chunk.
    valid: bool,
    records: Vec<AnvilPoiRecord>,
    /// The section tag as it read when any field of it did not decode. A
    /// partially decoded section would re-encode as the surviving subset —
    /// silently dropping records — so it is written back verbatim instead and
    /// never offered to the village registry.
    raw: Option<AnvilNbt>,
}

/// One `poi` region chunk slot.
#[derive(Clone, Debug, PartialEq)]
struct AnvilPoiChunk {
    data_version: i32,
    /// `Sections`, keyed exactly as the file keys it (`"<sectionY>"`, or a key
    /// that does not parse as an integer, preserved as written).
    sections: std::collections::BTreeMap<String, AnvilPoiSection>,
    /// Root keys beyond `DataVersion`/`Sections`, preserved verbatim.
    extra: Vec<(String, AnvilNbt)>,
    /// Whether any part of the slot failed to decode. A degraded slot is copied
    /// through on the next save instead of being rewritten from a partial read.
    degraded: bool,
}

impl AnvilPoiChunk {
    /// Every `(sectionY, record)` the village registry should be given.
    fn records(&self) -> Vec<(i32, AnvilPoiRecord)> {
        let mut out = Vec::new();
        for (key, section) in &self.sections {
            let Some(section_y) = key.parse::<i32>().ok() else {
                continue;
            };
            for record in &section.records {
                out.push((section_y, record.clone()));
            }
        }
        out
    }

    /// `Sections` entries whose key is not a section index. Vanilla parses the
    /// key with `Integer.toString(y)` in reverse (`Integer.parseInt`), so a
    /// non-numeric key is a section no chunk section owns; it stays verbatim.
    fn unparsed_section_keys(&self) -> Vec<&str> {
        self.sections
            .keys()
            .filter(|key| key.parse::<i32>().is_err())
            .map(String::as_str)
            .collect()
    }
}

/// `BlockPos.CODEC`: an int stream, which `NbtOps` writes as an `IntArray` and
/// accepts from a `ByteArray`/`LongArray` too (its int-stream cast). Extra
/// entries past the third are ignored, as the codec's consumer only reads x/y/z.
fn anvil_poi_pos(tag: &AnvilNbt) -> Option<(i32, i32, i32)> {
    match tag {
        AnvilNbt::IntArray(values) if values.len() >= 3 => {
            Some((values[0], values[1], values[2]))
        }
        AnvilNbt::ByteArray(values) if values.len() >= 3 => Some((
            i32::from(values[0]),
            i32::from(values[1]),
            i32::from(values[2]),
        )),
        AnvilNbt::LongArray(values) if values.len() >= 3 => {
            let at = |index: usize| i32::try_from(values[index]).ok();
            Some((at(0)?, at(1)?, at(2)?))
        }
        _ => None,
    }
}

/// Decode one `PoiRecord` compound. `Ok` keeps the keys this codec does not
/// model so a re-encode is lossless for them.
fn anvil_poi_record_from_nbt(tag: &AnvilNbt) -> Result<AnvilPoiRecord, String> {
    let AnvilNbt::Compound(fields) = tag else {
        return Err("record is not a compound".to_owned());
    };
    let pos = tag
        .get("pos")
        .and_then(anvil_poi_pos)
        .ok_or_else(|| "record carries no usable `pos` int array".to_owned())?;
    let poi_type = tag
        .get("type")
        .and_then(anvil_str_of)
        .ok_or_else(|| "record carries no `type` string".to_owned())?;
    // `PoiRecord.CODEC` defaults a missing `free_tickets` to 0.
    let free_tickets = match tag.get("free_tickets") {
        Some(AnvilNbt::Int(value)) => *value,
        Some(other) => return Err(format!("`free_tickets` is not an Int: {other:?}")),
        None => 0,
    };
    let mut extra = Vec::new();
    for (key, value) in fields {
        let key = key.to_utf8().unwrap_or_default();
        if matches!(key.as_str(), "pos" | "type" | "free_tickets") {
            continue;
        }
        extra.push((key, value.clone()));
    }
    Ok(AnvilPoiRecord {
        pos,
        poi_type,
        free_tickets,
        extra,
    })
}

/// Decode one `PoiSection` compound. Any unreadable field turns the whole
/// section into its verbatim tag: a section is one unit, and half of one is not
/// a section.
fn anvil_poi_section_from_nbt(tag: &AnvilNbt) -> AnvilPoiSection {
    let torn = || AnvilPoiSection {
        valid: false,
        records: Vec::new(),
        raw: Some(tag.clone()),
    };
    let AnvilNbt::Compound(_) = tag else {
        return torn();
    };
    // `lenientOptionalFieldOf("Valid", false)`: absent means invalid.
    let valid = match tag.get("Valid") {
        None => false,
        Some(AnvilNbt::Byte(value)) => *value != 0,
        Some(AnvilNbt::Int(value)) => *value != 0,
        Some(_) => return torn(),
    };
    let Some(records_tag) = tag.get("Records") else {
        // `Records` is a required `fieldOf`, so a section without it is not a
        // section vanilla could have written.
        return torn();
    };
    let AnvilNbt::List(_, entries) = records_tag else {
        return torn();
    };
    let mut records = Vec::with_capacity(entries.len());
    for entry in entries {
        match anvil_poi_record_from_nbt(entry) {
            Ok(record) => records.push(record),
            Err(_) => return torn(),
        }
    }
    AnvilPoiSection {
        valid,
        records,
        raw: None,
    }
}

/// Decode one `poi` chunk slot. Problems are collected rather than returned:
/// a world import keeps every record it can read and reports the rest, and the
/// `degraded` flag keeps a partially read slot from being rewritten.
fn anvil_poi_chunk_from_nbt(nbt: &AnvilNbt, errors: &mut Vec<String>) -> AnvilPoiChunk {
    let mut chunk = AnvilPoiChunk {
        data_version: anvil_i32(nbt, "DataVersion").unwrap_or(0),
        sections: std::collections::BTreeMap::new(),
        extra: Vec::new(),
        degraded: false,
    };
    if anvil_i32(nbt, "DataVersion").is_none() {
        chunk.degraded = true;
        errors.push("poi chunk carries no `DataVersion` int".to_owned());
    }
    if let AnvilNbt::Compound(root) = nbt {
        for (key, value) in root {
            let key = key.to_utf8().unwrap_or_default();
            if matches!(key.as_str(), "DataVersion" | "Sections") {
                continue;
            }
            chunk.extra.push((key, value.clone()));
        }
    }
    let Some(AnvilNbt::Compound(fields)) = nbt.get("Sections") else {
        chunk.degraded = true;
        errors.push("poi chunk carries no `Sections` compound".to_owned());
        return chunk;
    };
    for (key, value) in fields {
        let key = key.to_utf8().unwrap_or_default();
        let section = anvil_poi_section_from_nbt(value);
        if section.raw.is_some() {
            chunk.degraded = true;
            errors.push(format!("poi section {key:?} did not decode; kept verbatim"));
        }
        chunk.sections.insert(key, section);
    }
    chunk
}

/// Encode one `PoiRecord`, the exact key set the codec writes.
fn anvil_poi_record_nbt(record: &AnvilPoiRecord) -> AnvilNbt {
    let mut pairs: Vec<(&str, AnvilNbt)> = vec![
        (
            "pos",
            AnvilNbt::IntArray(vec![record.pos.0, record.pos.1, record.pos.2]),
        ),
        ("type", anvil_s(&record.poi_type)),
        ("free_tickets", AnvilNbt::Int(record.free_tickets)),
    ];
    for (key, value) in &record.extra {
        pairs.push((key.as_str(), value.clone()));
    }
    anvil_obj(&pairs)
}

/// Encode one `PoiSection`: `{Valid: 1b, Records: [...]}` with any unmodeled
/// section keys beside them.
fn anvil_poi_section_nbt(section: &AnvilPoiSection) -> AnvilNbt {
    if let Some(raw) = &section.raw {
        return raw.clone();
    }
    let records = section
        .records
        .iter()
        .map(anvil_poi_record_nbt)
        .collect::<Vec<_>>();
    anvil_obj(&[
        ("Valid", AnvilNbt::Byte(i8::from(section.valid))),
        ("Records", anvil_list(records)),
    ])
}

/// Encode one `poi` chunk slot: `{DataVersion: Int, Sections: {...}}` plus any
/// root keys this codec does not model.
fn anvil_poi_chunk_nbt(chunk: &AnvilPoiChunk) -> AnvilNbt {
    let sections = chunk
        .sections
        .iter()
        .map(|(key, section)| (key.as_str(), anvil_poi_section_nbt(section)))
        .collect::<Vec<_>>();
    let mut pairs: Vec<(&str, AnvilNbt)> = vec![
        ("DataVersion", AnvilNbt::Int(chunk.data_version)),
        ("Sections", anvil_obj(&sections)),
    ];
    for (key, value) in &chunk.extra {
        pairs.push((key.as_str(), value.clone()));
    }
    anvil_obj(&pairs)
}

/// `<dim>/poi` for one dimension: the region path with its trailing `region`
/// segment swapped, exactly like `anvil_dim_entity_dir`.
fn anvil_dim_poi_dir(dim: DimId) -> Option<String> {
    let region = anvil_dim_region_dir(dim)?;
    let stem = region.strip_suffix("region")?;
    Some(format!("{stem}poi"))
}

/// Every `(dim, cx, cz)` `poi` slot this process has read or written, so the
/// export pass can clear a slot whose sections have all emptied and never touch
/// a slot no pass of ours ever opened.
fn anvil_poi_chunks() -> &'static Mutex<HashSet<(DimId, i32, i32)>> {
    static ANVIL_POI_CHUNKS: OnceLock<Mutex<HashSet<(DimId, i32, i32)>>> = OnceLock::new();
    ANVIL_POI_CHUNKS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Bound on remembered `poi` chunks, for the same reason as the entity cap: a
/// long-lived process must not grow a per-chunk set without a ceiling.
const ANVIL_MAX_POI_CHUNKS: usize = 1 << 16;

/// Import every chunk of one vanilla `poi` region directory. Records reach the
/// report with their `free_tickets` and their `type` intact; a section this
/// codec could not decode is reported and never reaches the registry, so the
/// export pass writes it back verbatim instead of a subset.
fn anvil_import_poi_dir(
    dir: &std::path::Path,
    dim: DimId,
    report: &mut AnvilImportReport,
) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();
    files.sort();
    for file in files {
        let (region, slot_errors) =
            read_region_file_tolerant(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        report.chunk_errors.extend(
            slot_errors
                .iter()
                .map(|e| format!("{}: {e}", file.display())),
        );
        report.poi_files += 1;
        for (&slot, record) in &region.chunks {
            let mut errors = Vec::new();
            let chunk = anvil_poi_chunk_from_nbt(&record.nbt, &mut errors);
            // A `Sections` key that is not a section index is a section no chunk
            // section owns; it stays in the tree verbatim, and the diagnostic
            // says why nothing was registered from it.
            for key in chunk.unparsed_section_keys() {
                errors.push(format!(
                    "poi section key {key:?} is not a section index; kept verbatim"
                ));
            }
            report.chunk_errors.extend(
                errors
                    .into_iter()
                    .map(|e| format!("{} ({},{}): {e}", file.display(), slot.0, slot.1)),
            );
            report.poi_chunks.push((dim, slot.0, slot.1));
            report.poi_records += chunk
                .sections
                .values()
                .map(|section| section.records.len())
                .sum::<usize>();
            report.poi.push((dim, slot.0, slot.1, chunk));
        }
    }
    Ok(())
}

/// Write `poi/r.<rx>.<rz>.mca` for every section the live village registry
/// holds, merging into whatever the target directory already has: a slot this
/// save has no record for is copied through as its original sector run, and a
/// slot whose records have all gone is cleared (`RegionFile.clear`).
///
/// A slot that did not decode is never rewritten from a partial read — its
/// original NBT is re-encoded as-is, or when even that is unsafe (a degraded
/// section) the slot is skipped with a diagnostic.
fn anvil_write_poi_regions(
    out_dir: &std::path::Path,
    data_version: i32,
) -> Result<(usize, usize), String> {
    let timestamp = anvil_region_timestamp();
    // slot -> chunk column -> section Y -> records
    let mut by_region: AnvilPoiRegions = Default::default();
    let mut records = 0usize;
    // The export key is `(dimension, chunk x, chunk z, section Y)`: a vanilla
    // `Sections` map belongs to one chunk column, so the writer files the section
    // under exactly the slot and band the registry named.
    for (dim, cx, cz, section_y, section) in village_poi_export() {
        if anvil_dim_poi_dir(dim).is_none() || section.is_empty() {
            continue;
        }
        let mut entries = Vec::with_capacity(section.len());
        for record in section {
            if record.pos.0 >> 4 != cx || record.pos.2 >> 4 != cz {
                // The key and the position disagree, which the export grouping
                // cannot produce: report it instead of filing the record under a
                // chunk it is not in.
                eprintln!(
                    "anvil: poi record ({}, {}, {}) is not in chunk ({cx}, _, {cz}); skipped",
                    record.pos.0, record.pos.1, record.pos.2
                );
                continue;
            }
            records += 1;
            entries.push(AnvilPoiRecord {
                pos: record.pos,
                poi_type: record.poi_type,
                free_tickets: record.free_tickets,
                extra: Vec::new(),
            });
        }
        if entries.is_empty() {
            continue;
        }
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .entry((cx, cz))
            .or_default()
            .insert(section_y, entries);
    }
    // Every chunk this process has seen is a candidate for the clear half.
    let known: Vec<(DimId, i32, i32)> = anvil_lock(anvil_poi_chunks()).iter().copied().collect();
    let mut known_by_region: std::collections::BTreeMap<(DimId, i32, i32), HashSet<(i32, i32)>> =
        Default::default();
    for (dim, cx, cz) in known {
        if anvil_dim_poi_dir(dim).is_none() {
            continue;
        }
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default();
        known_by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .insert((cx, cz));
    }
    let mut files = 0usize;
    let mut stored: HashSet<(DimId, i32, i32)> = HashSet::new();
    for ((dim, rx, rz), chunks) in by_region {
        let Some(rel) = anvil_dim_poi_dir(dim) else {
            continue;
        };
        let dir = out_dir.join(rel);
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        // Decode the slots this save rewrites so their sections, root keys and
        // timestamps survive: a chunk of a `poi` file carries sections this
        // registry may know nothing about (a dimension-wide store, a mod's own
        // type) and rewriting it from scratch would erase them.
        let wanted: HashSet<(i32, i32)> = chunks.keys().copied().collect();
        let (existing, decoded) = read_region_file_selected(&path, &wanted)?;
        let mut updates: HashMap<(i32, i32), AnvilChunkRecord> = HashMap::new();
        let mut present: HashSet<(i32, i32)> = HashSet::new();
        for ((cx, cz), sections) in chunks {
            present.insert((cx, cz));
            stored.insert((dim, cx, cz));
            // Start from what the directory already holds so sections and keys
            // this save has no live data for are preserved, not erased.
            let mut chunk = decoded
                .get(&(cx, cz))
                .map(|record| anvil_poi_chunk_from_nbt(&record.nbt, &mut Vec::new()))
                .unwrap_or(AnvilPoiChunk {
                    data_version,
                    sections: std::collections::BTreeMap::new(),
                    extra: Vec::new(),
                    degraded: false,
                });
            if chunk.degraded {
                eprintln!(
                    "anvil: poi chunk ({}, {}) did not decode; leaving its slot untouched",
                    cx, cz
                );
                continue;
            }
            chunk.data_version = data_version;
            for (section_y, section_records) in sections {
                // `PoiTypes` writes `Valid: 1b` for a section a server fully
                // enumerated; the registry this save reads is the whole POI set
                // this build knows for the position, so the section is complete.
                chunk.sections.insert(
                    section_y.to_string(),
                    AnvilPoiSection {
                        valid: true,
                        records: section_records,
                        raw: None,
                    },
                );
            }
            updates.insert(
                (cx, cz),
                AnvilChunkRecord {
                    timestamp,
                    compression: 2,
                    nbt: anvil_poi_chunk_nbt(&chunk),
                },
            );
        }
        let cleared: HashSet<(i32, i32)> = known_by_region
            .get(&(dim, rx, rz))
            .map(|known| known.difference(&present).copied().collect())
            .unwrap_or_default();
        if updates.is_empty()
            && !anvil_region_clears_disk_slot(existing.as_deref(), &cleared, &path)?
        {
            continue;
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        anvil_merge_region(&path, &updates, &cleared, timestamp, existing.as_deref())?;
        files += 1;
    }
    {
        let mut chunks = anvil_lock(anvil_poi_chunks());
        for key in stored {
            if chunks.len() >= ANVIL_MAX_POI_CHUNKS {
                break;
            }
            chunks.insert(key);
        }
    }
    Ok((files, records))
}

// ---------- `data/*.dat` (`SavedData`): one `DimensionDataStorage` per dimension ----------
//
// Vanilla creates one `DimensionDataStorage` per `ServerLevel`, so `SavedData` is
// per dimension: `<world>/data` for the overworld, `<world>/DIM-1/data` and
// `<world>/DIM1/data` for the nether and the end, and
// `<world>/dimensions/<namespace>/<path>/data` for every other dimension. This
// lane keeps one store per dimension, keyed by the canonical dimension id, and
// hands every document to the state-store leaf: the directory resolution, the
// strict vanilla envelope, the caps and the writer are
// `megu_state_store::saved_data`'s, so this codec models no envelope of its own.

/// One `data/<name>.dat` envelope as the leaf crate models it.
type AnvilSavedDataEnvelope = megu_state_store::saved_data::SavedDataEnvelope;
/// One dimension's envelopes: `data` + `DataVersion`, unknown root keys preserved.
type AnvilSavedDataStore = megu_state_store::saved_data::SavedDataStore;
/// The count/size budgets one dimension's store enforces.
type AnvilSavedDataLimits = megu_state_store::saved_data::SavedDataLimits;

/// The budgets an anvil import/export runs under by default: the leaf's
/// `ANVIL_IMPORT_COMPAT` preset, i.e. the 256-document / 8 MiB-per-document /
/// 64 MiB-per-store budgets this lane enforced before it adopted
/// `SavedDataLimits`, so adopting the leaf changed no cap. A world that needs more
/// passes `SavedDataLimits::MODDED` to `import_anvil_world_with_limits` or through
/// `AnvilExportOptions::saved_data_limits`.
fn anvil_saved_data_limits() -> AnvilSavedDataLimits {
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
struct AnvilSavedDataLane {
    store: AnvilSavedDataStore,
    verbatim: std::collections::BTreeMap<String, Vec<u8>>,
}

impl AnvilSavedDataLane {
    /// An empty lane whose store enforces `limits`; an over-ceiling budget is
    /// refused rather than silently clamped.
    fn new(limits: AnvilSavedDataLimits) -> Result<AnvilSavedDataLane, String> {
        Ok(AnvilSavedDataLane {
            store: AnvilSavedDataStore::with_limits(limits)
                .map_err(|error| format!("invalid SavedData limits: {error}"))?,
            verbatim: std::collections::BTreeMap::new(),
        })
    }

    fn is_empty(&self) -> bool {
        self.store.is_empty() && self.verbatim.is_empty()
    }

    /// Aggregate bytes the refused documents occupy.
    fn verbatim_bytes(&self) -> usize {
        self.verbatim.values().map(Vec::len).sum()
    }
}

/// The retained `(dimension, name)` documents. Vanilla's per-`ServerLevel`
/// `DimensionDataStorage` is the key's first half, so a document in one dimension
/// never hides, replaces or tombstones another dimension's document of the same
/// name — and each dimension's `data/` directory is written back on its own.
static ANVIL_SAVED_DATA: OnceLock<Mutex<std::collections::BTreeMap<String, AnvilSavedDataLane>>> =
    OnceLock::new();
fn anvil_saved_data() -> &'static Mutex<std::collections::BTreeMap<String, AnvilSavedDataLane>> {
    ANVIL_SAVED_DATA.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

/// Read one `data/<name>.dat` under a per-document budget. A file over the budget
/// is refused from its metadata, before any of it is read.
fn anvil_saved_data_read(path: &std::path::Path, cap: usize) -> Result<Vec<u8>, String> {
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
fn anvil_saved_data_preserve(
    lane: &mut AnvilSavedDataLane,
    limits: AnvilSavedDataLimits,
    name: &str,
    bytes: &[u8],
    path: &std::path::Path,
    report: &mut AnvilImportReport,
) {
    if lane.verbatim.len() >= limits.max_files
        || lane.verbatim_bytes() + bytes.len() > limits.max_store_bytes
    {
        report.chunk_errors.push(format!(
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
fn anvil_import_saved_data_dimension(
    world_root: &std::path::Path,
    dimension: &str,
    limits: AnvilSavedDataLimits,
    report: &mut AnvilImportReport,
) -> Result<AnvilSavedDataLane, String> {
    let mut lane = AnvilSavedDataLane::new(limits)?;
    let resolved =
        megu_state_store::saved_data::saved_data_dir_for_dimension(world_root, dimension);
    let dir = match resolved {
        Ok(dir) => dir,
        Err(error) => {
            report.chunk_errors.push(format!(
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
            report.chunk_errors.push(format!(
                "{}: SavedData name is not a safe file name; skipping",
                path.display()
            ));
            continue;
        }
        let bytes = match anvil_saved_data_read(&path, limits.max_envelope_bytes) {
            Ok(bytes) => bytes,
            Err(error) => {
                report
                    .chunk_errors
                    .push(format!("{}: {error}; skipping", path.display()));
                continue;
            }
        };
        let envelope = match AnvilSavedDataEnvelope::from_vanilla_document(name, &bytes) {
            Ok(envelope) => envelope,
            Err(error) => {
                report.chunk_errors.push(format!(
                    "{}: not a vanilla SavedData envelope ({error}); \
                     preserving the document unchanged",
                    path.display()
                ));
                anvil_saved_data_preserve(&mut lane, limits, name, &bytes, &path, report);
                continue;
            }
        };
        // The `DataVersion` decides whether the payload is a schema this codec knows.
        // An unknown release's document stays verbatim and unstamped.
        if !matches!(
            classify_anvil_data_version(envelope.data_version()),
            AnvilVersionSupport::Native | AnvilVersionSupport::Compatible
        ) {
            report.chunk_errors.push(format!(
                "{}: SavedData DataVersion {} is outside the releases this codec models; \
                 preserving the document unchanged",
                path.display(),
                envelope.data_version()
            ));
            anvil_saved_data_preserve(&mut lane, limits, name, &bytes, &path, report);
            continue;
        }
        match lane.store.insert(envelope) {
            Ok(()) => {
                *report.saved_data_files.entry(dimension.to_owned()).or_insert(0) += 1;
            }
            Err(error) => {
                report.chunk_errors.push(format!(
                    "{}: {error}; preserving the document unchanged",
                    path.display()
                ));
                anvil_saved_data_preserve(&mut lane, limits, name, &bytes, &path, report);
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
fn anvil_saved_data_stamped(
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
fn anvil_saved_data_dir_stale(
    dir: &std::path::Path,
    store: &AnvilSavedDataStore,
) -> Result<bool, String> {
    if !dir
        .join(megu_state_store::saved_data::SAVED_DATA_MANIFEST_FILE)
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
fn anvil_write_saved_data(
    out_root: &std::path::Path,
    options: &AnvilExportOptions,
) -> Result<usize, String> {
    let lanes: Vec<(String, AnvilSavedDataLane)> = anvil_lock(anvil_saved_data())
        .iter()
        .map(|(dimension, lane)| (dimension.clone(), lane.clone()))
        .collect();
    let mut written = 0;
    for (dimension, lane) in lanes {
        if lane.is_empty() {
            continue;
        }
        let dir = megu_state_store::saved_data::saved_data_dir_for_dimension(out_root, &dimension)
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
        let mut stamped = anvil_saved_data_stamped(&lane.store, options.target_data_version)?;
        stamped
            .set_limits(options.saved_data_limits)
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

/// The `data/scoreboard.dat` document stem.
const ANVIL_SCOREBOARD_DAT_NAME: &str = "scoreboard";
/// `ScoreboardDisplaySlot`'s 19 entries.
const ANVIL_SCOREBOARD_SLOT_COUNT: usize = 19;
/// `ScoreboardDisplaySlot`'s serialised names in declaration order, which is the
/// protocol display slot id, `DisplaySlot.values()` order, and the order
/// `ScoreboardSaveData` walks when it loads `DisplaySlots`.
const ANVIL_SCOREBOARD_SLOTS: [&str; ANVIL_SCOREBOARD_SLOT_COUNT] = [
    "list",
    "sidebar",
    "below_name",
    "sidebar.team.black",
    "sidebar.team.dark_blue",
    "sidebar.team.dark_green",
    "sidebar.team.dark_aqua",
    "sidebar.team.dark_red",
    "sidebar.team.dark_purple",
    "sidebar.team.gold",
    "sidebar.team.gray",
    "sidebar.team.dark_gray",
    "sidebar.team.blue",
    "sidebar.team.green",
    "sidebar.team.aqua",
    "sidebar.team.red",
    "sidebar.team.light_purple",
    "sidebar.team.yellow",
    "sidebar.team.white",
];

/// One `data/scoreboard.dat` document in the live registries' shape.
#[derive(Clone, Debug, Default)]
struct ScoreboardDatSnapshot {
    objectives: Vec<ScoreboardObjective>,
    /// `(objective, owner, value, locked)` in the document's order; `locked` is
    /// vanilla's `Locked`, so the score's trigger is enabled when it is `false`.
    scores: Vec<(String, String, i32, bool)>,
    slots: [Option<String>; ANVIL_SCOREBOARD_SLOT_COUNT],
    /// `(team, death_message_visibility)`: vanilla keeps
    /// `DeathMessageVisibility` on the team record while this runtime keeps it in a
    /// side map keyed by team name, so the two travel together here.
    teams: Vec<(Team, String)>,
}

/// One compound boolean as vanilla writes it — `CompoundTag.putBoolean`, a `Byte`
/// holding 0 or 1.
fn anvil_bool_byte(value: bool) -> AnvilNbt {
    AnvilNbt::Byte(if value { 1 } else { 0 })
}

/// `CompoundTag.getBoolean`: a `Byte`-only read, so an absent key or another tag
/// type is `None` rather than a guess. Vanilla's own readers fall back to `false`.
fn anvil_flag(tag: &AnvilNbt, key: &str) -> Option<bool> {
    match tag.get(key) {
        Some(AnvilNbt::Byte(value)) => Some(*value != 0),
        _ => None,
    }
}

/// One component in the form `wz$a.a` writes: the JSON object `{"text": "..."}`
/// with the text escaped, or the empty string for the empty component.
fn anvil_component_json(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len() + 12);
    out.push_str("{\"text\": \"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push_str("\"}");
    out
}

/// The plain text one serialised component carries.
///
/// Vanilla writes components as JSON, so `DisplayName` is `{"text": "..."}` — `""`
/// for the empty component, and a component tree may add `extra` runs. Every `text`
/// value is concatenated in order. A payload that is not a JSON object at all (a
/// hand-written document, or one an older toolchain wrote as bare text) is returned
/// verbatim. The scan is deliberately shallow: a component this codec cannot read
/// costs the display text, never the objective or team it belongs to, and no key of
/// the document is re-encoded from it.
fn anvil_component_text(value: &str) -> String {
    let trimmed = value.trim();
    if !trimmed.starts_with('{') {
        return value.to_owned();
    }
    let mut text = String::new();
    let mut rest = trimmed;
    while let Some(found) = rest.find("\"text\"") {
        rest = &rest[found + 6..];
        let Some(colon) = rest.find(':') else { break };
        let Some(open) = rest[colon + 1..].find('"') else {
            break;
        };
        rest = &rest[colon + 2 + open..];
        let mut chars = rest.char_indices();
        let mut end = rest.len();
        while let Some((index, c)) = chars.next() {
            match c {
                '"' => {
                    end = index;
                    break;
                }
                '\\' => match chars.next() {
                    Some((_, 'n')) => text.push('\n'),
                    Some((_, 'r')) => text.push('\r'),
                    Some((_, 't')) => text.push('\t'),
                    Some((_, 'u')) => {
                        let unit: String = (0..4)
                            .filter_map(|_| chars.next().map(|(_, digit)| digit))
                            .collect();
                        if let Some(c) =
                            u32::from_str_radix(&unit, 16).ok().and_then(char::from_u32)
                        {
                            text.push(c);
                        }
                    }
                    Some((_, other)) => text.push(other),
                    None => break,
                },
                c => text.push(c),
            }
        }
        rest = &rest[end..];
    }
    text
}

/// One `Team.Visibility`/`Team.CollisionRule` field: a name from the vanilla table,
/// or `always` when the key is absent or names nothing this release knows —
/// vanilla's own default for every one of the four settings.
fn anvil_team_option(tag: &AnvilNbt, key: &str, allowed: &[&str]) -> String {
    anvil_str(tag, key)
        .filter(|value| allowed.contains(&value.as_str()))
        .unwrap_or_else(|| "always".to_owned())
}

/// Read one `data/scoreboard.dat` (`ScoreboardSaveData`) document.
fn read_scoreboard_dat(path: &std::path::Path) -> Result<ScoreboardDatSnapshot, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    read_scoreboard_dat_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// [`read_scoreboard_dat`] over an already-read payload.
fn read_scoreboard_dat_bytes(bytes: &[u8]) -> Result<ScoreboardDatSnapshot, String> {
    let (_, root) = crate::nbt::read_gzip(bytes, ANVIL_LEVEL_NBT_BUDGET)
        .map_err(|e| format!("invalid scoreboard.dat NBT: {e}"))?;
    // The `SavedData` envelope: a `data` compound beside `DataVersion`.
    let Some(data) = root.get("data") else {
        return Err("scoreboard.dat has no `data` compound".to_owned());
    };
    let mut snapshot = ScoreboardDatSnapshot::default();
    // Objectives first: the sections after it are validated against them, the same
    // order vanilla writes and loads them in.
    if let Some(AnvilNbt::List(_, objectives)) = data.get("Objectives") {
        for tag in objectives {
            let Some(name) = anvil_str(tag, "Name").filter(|name| !name.is_empty()) else {
                continue;
            };
            // `eyj.a(String).orElseGet(<dummy>)`: a criterion this release does not
            // know becomes `dummy`, as vanilla does, rather than costing the
            // objective and every score under it.
            let criteria = anvil_str(tag, "CriteriaName")
                .as_deref()
                .and_then(ScoreboardCriteria::parse)
                .unwrap_or(ScoreboardCriteria::Dummy);
            let display_name = anvil_str(tag, "DisplayName")
                .map(|value| anvil_component_text(&value))
                .unwrap_or_else(|| name.clone());
            // `RenderType` names one of the two `RenderType` enum values; a missing
            // or unknown name reads as the criterion's own default.
            let render_type = match anvil_str(tag, "RenderType").as_deref() {
                Some("hearts") => ScoreboardRenderType::Hearts,
                Some("integer") => ScoreboardRenderType::Integer,
                _ => criteria.render_type(),
            };
            snapshot.objectives.push(ScoreboardObjective {
                name,
                criteria,
                display_name,
                render_type,
            });
        }
    }
    if let Some(AnvilNbt::List(_, scores)) = data.get("PlayerScores") {
        for tag in scores {
            let (Some(owner), Some(objective)) =
                (anvil_str(tag, "Name"), anvil_str(tag, "Objective"))
            else {
                continue;
            };
            // `Scoreboard.loadPlayerScores`: a score naming an objective the
            // document does not carry is dropped, never invented.
            if !snapshot.objectives.iter().any(|o| o.name == objective) {
                continue;
            }
            let value = anvil_i32(tag, "Score").unwrap_or(0);
            // `ScoreboardScore.locked` initialises to `true`, so an absent key is a
            // locked trigger rather than an unlocked one.
            let locked = anvil_flag(tag, "Locked").unwrap_or(true);
            snapshot.scores.push((objective, owner, value, locked));
        }
    }
    if let Some(display_slots @ AnvilNbt::Compound(_)) = data.get("DisplaySlots") {
        for (index, slot) in ANVIL_SCOREBOARD_SLOTS.iter().enumerate() {
            let Some(objective) = anvil_str(display_slots, slot) else {
                continue;
            };
            // `Scoreboard.loadDisplaySlots`: a slot naming an unknown objective is
            // skipped, so the live board keeps that slot empty.
            if snapshot.objectives.iter().any(|o| o.name == objective) {
                snapshot.slots[index] = Some(objective);
            }
        }
    }
    if let Some(AnvilNbt::List(_, teams)) = data.get("Teams") {
        for tag in teams {
            let Some(name) = anvil_str(tag, "Name").filter(|name| !name.is_empty()) else {
                continue;
            };
            // `scoreboard.getOrCreatePlayerTeam`: a team is looked up by name, so a
            // duplicate record merges into the first one instead of replacing it.
            if snapshot.teams.iter().any(|(team, _)| team.name == name) {
                continue;
            }
            let mut team = Team::new(&name, None);
            if let Some(display_name) = anvil_str(tag, "DisplayName") {
                team.display_name = anvil_component_text(&display_name);
            }
            // `ScoreboardSaveData` writes `TeamColor` only for a non-negative
            // `ChatFormatting.getId()`, and `ChatFormatting.getByName(null)` is
            // `reset` on load.
            if let Some(color) = anvil_str(tag, "TeamColor").as_deref().and_then(team_color_id) {
                team.color = color;
            }
            team.friendly_fire = anvil_flag(tag, "AllowFriendlyFire").unwrap_or(false);
            team.see_friendly_invisibles =
                anvil_flag(tag, "SeeFriendlyInvisibles").unwrap_or(false);
            team.prefix = anvil_str(tag, "MemberNamePrefix")
                .map(|value| anvil_component_text(&value))
                .unwrap_or_default();
            team.suffix = anvil_str(tag, "MemberNameSuffix")
                .map(|value| anvil_component_text(&value))
                .unwrap_or_default();
            team.nametag_visibility =
                anvil_team_option(tag, "NameTagVisibility", &TEAM_NAMETAG_VISIBILITIES);
            team.collision_rule = anvil_team_option(tag, "CollisionRule", &TEAM_COLLISION_RULES);
            let death_message_visibility =
                anvil_team_option(tag, "DeathMessageVisibility", &TEAM_DEATH_MESSAGE_VISIBILITIES);
            if let Some(AnvilNbt::List(_, players)) = tag.get("Players") {
                for player in players {
                    if let Some(member) = anvil_str_of(player).filter(|member| !member.is_empty()) {
                        team.members.insert(member);
                    }
                }
            }
            snapshot.teams.push((team, death_message_visibility));
        }
    }
    Ok(snapshot)
}

/// The overworld `data/` path a world keeps `scoreboard.dat` in. Vanilla's
/// scoreboard is not per dimension: `ScoreboardSaveData` is attached to the
/// server-wide `Scoreboard`, which `MinecraftServer` saves through the overworld's
/// `DimensionDataStorage`.
fn anvil_scoreboard_dat_path(world_root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let dir = megu_state_store::saved_data::saved_data_dir_for_dimension(
        world_root,
        DimId::Overworld.dimension_id(),
    )
    .map_err(|error| error.to_string())?;
    Ok(dir.join(format!("{ANVIL_SCOREBOARD_DAT_NAME}.dat")))
}

/// Whether the imported `data/` lanes carry one document, by dimension and stem.
fn anvil_saved_data_has_document(dimension: &str, name: &str) -> bool {
    anvil_lock(anvil_saved_data())
        .get(dimension)
        .is_some_and(|lane| lane.store.get(name).is_some() || lane.verbatim.contains_key(name))
}

/// The objective, score and display-slot half of the document from one board.
fn scoreboard_dat_objectives(board: &ScoreboardEngine) -> ScoreboardDatSnapshot {
    let mut snapshot = ScoreboardDatSnapshot::default();
    let mut names: Vec<&String> = board.objectives.keys().collect();
    names.sort();
    for name in names {
        snapshot.objectives.push(board.objectives[name].clone());
    }
    let mut scores: Vec<(&String, &String, &ScoreboardScore)> = board
        .scores
        .iter()
        .filter(|(objective, _)| board.objectives.contains_key(*objective))
        .flat_map(|(objective, rows)| {
            rows.iter()
                .map(move |(owner, score)| (objective, owner, score))
        })
        .collect();
    scores.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    for (objective, owner, score) in scores {
        // `Locked` is the old name for "this trigger has not been unlocked".
        snapshot
            .scores
            .push((objective.clone(), owner.clone(), score.value, !score.trigger_enabled));
    }
    for (index, _slot) in ANVIL_SCOREBOARD_SLOTS.iter().enumerate() {
        snapshot.slots[index] = board.display_slots[index]
            .as_deref()
            .filter(|name| board.objectives.contains_key(*name))
            .map(str::to_owned);
    }
    snapshot
}

/// The team half of the document from one registry, with each team's
/// `DeathMessageVisibility` copied out of `visibilities` (this runtime keeps it
/// beside the team rather than on it).
fn scoreboard_dat_teams(
    registry: &TeamRegistry,
    visibilities: &HashMap<String, String>,
) -> Vec<(Team, String)> {
    let mut names: Vec<&String> = registry.teams.keys().collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let visibility = visibilities
                .get(name)
                .cloned()
                .unwrap_or_else(|| "always".to_owned());
            (registry.teams[name].clone(), visibility)
        })
        .collect()
}

/// One document from two registries a caller already holds. Unreachable in a
/// release build for the same reason as [`write_scoreboard_dat`]: the live save path
/// builds the two halves in separate lock scopes instead.
#[cfg(all(test, megu_vanilla_data))]
fn scoreboard_dat_from_state(
    board: &ScoreboardEngine,
    teams: &TeamRegistry,
) -> ScoreboardDatSnapshot {
    let mut snapshot = scoreboard_dat_objectives(board);
    let visibilities = anvil_lock(team_death_message_visibilities()).clone();
    snapshot.teams = scoreboard_dat_teams(teams, &visibilities);
    snapshot
}

/// Encode one document as a real `data/scoreboard.dat`: the gzipped NBT root
/// `{DataVersion, data}` vanilla's `NbtIo`/`GZIPInputStream` pair reads.
fn write_scoreboard_dat_bytes(snapshot: &ScoreboardDatSnapshot) -> Result<Vec<u8>, String> {
    let mut objectives = Vec::with_capacity(snapshot.objectives.len());
    for objective in &snapshot.objectives {
        objectives.push(anvil_obj(&[
            ("Name", anvil_s(&objective.name)),
            ("CriteriaName", anvil_s(objective.criteria.name())),
            (
                "DisplayName",
                anvil_s(&anvil_component_json(&objective.display_name)),
            ),
            (
                "RenderType",
                anvil_s(match objective.render_type {
                    ScoreboardRenderType::Integer => "integer",
                    ScoreboardRenderType::Hearts => "hearts",
                }),
            ),
            // `Objective.displayAutoUpdate`: this runtime models no auto-update flag,
            // and vanilla's field default is `false`.
            ("display_auto_update", anvil_bool_byte(false)),
        ]));
    }
    let mut scores = Vec::with_capacity(snapshot.scores.len());
    for (objective, owner, value, locked) in &snapshot.scores {
        scores.push(anvil_obj(&[
            ("Name", anvil_s(owner)),
            ("Objective", anvil_s(objective)),
            ("Score", AnvilNbt::Int(*value)),
            ("Locked", anvil_bool_byte(*locked)),
        ]));
    }
    let mut slots = Vec::new();
    for (index, slot) in ANVIL_SCOREBOARD_SLOTS.iter().enumerate() {
        if let Some(objective) = &snapshot.slots[index] {
            slots.push((*slot, anvil_s(objective)));
        }
    }
    let mut teams = Vec::with_capacity(snapshot.teams.len());
    for (team, death_message_visibility) in &snapshot.teams {
        // Key order follows `ScoreboardSaveData.save`; NBT is order-insensitive, but
        // keeping the jar's order is what makes a diff against a vanilla file read.
        let mut pairs: Vec<(&str, AnvilNbt)> = vec![
            ("Name", anvil_s(&team.name)),
            (
                "DisplayName",
                anvil_s(&anvil_component_json(&team.display_name)),
            ),
        ];
        if let Some(color) = team_formatting_name(team.color as usize) {
            pairs.push(("TeamColor", anvil_s(color)));
        }
        pairs.push(("AllowFriendlyFire", anvil_bool_byte(team.friendly_fire)));
        pairs.push((
            "SeeFriendlyInvisibles",
            anvil_bool_byte(team.see_friendly_invisibles),
        ));
        pairs.push((
            "MemberNamePrefix",
            anvil_s(&anvil_component_json(&team.prefix)),
        ));
        pairs.push((
            "MemberNameSuffix",
            anvil_s(&anvil_component_json(&team.suffix)),
        ));
        pairs.push(("NameTagVisibility", anvil_s(&team.nametag_visibility)));
        pairs.push(("DeathMessageVisibility", anvil_s(death_message_visibility)));
        pairs.push(("CollisionRule", anvil_s(&team.collision_rule)));
        pairs.push((
            "Players",
            anvil_list(team.members.iter().map(|member| anvil_s(member)).collect()),
        ));
        teams.push(anvil_obj(&pairs));
    }
    let mut payload: Vec<(&str, AnvilNbt)> = vec![
        ("Objectives", anvil_list(objectives)),
        ("PlayerScores", anvil_list(scores)),
        ("Teams", anvil_list(teams)),
    ];
    // `DisplaySlots` is a compound of objective *names* and is written only when at
    // least one slot is set, which is what vanilla's `isEmpty` guard does.
    if !slots.is_empty() {
        payload.push(("DisplaySlots", anvil_obj(&slots)));
    }
    let root = anvil_obj(&[
        ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
        ("data", anvil_obj(&payload)),
    ]);
    let nbt = crate::nbt::write_named(&crate::nbt::NbtString(Vec::new()), &root)
        .map_err(|e| format!("cannot encode scoreboard.dat: {e}"))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&nbt)
        .and_then(|_| encoder.finish())
        .map_err(|e| format!("cannot gzip scoreboard.dat: {e}"))
}

/// Write one `data/scoreboard.dat` from two registries a caller already holds.
///
/// The live save path builds the same snapshot in one lock scope per registry and
/// publishes it through [`anvil_write_scoreboard_dat`], because this runtime's lock
/// discipline forbids holding two globals at once; this form is the seam the
/// round-trip fixtures use.
#[cfg(all(test, megu_vanilla_data))]
fn write_scoreboard_dat(
    path: &std::path::Path,
    board: &ScoreboardEngine,
    teams: &TeamRegistry,
) -> Result<(), String> {
    let snapshot = scoreboard_dat_from_state(board, teams);
    anvil_atomic_write(path, &write_scoreboard_dat_bytes(&snapshot)?)
}

/// Install one decoded `scoreboard.dat` into the live scoreboard and team
/// registries, replacing what they held: the document is the world's whole
/// scoreboard, so a merge would keep objectives the file does not carry.
///
/// Each global is taken in its own scope; no two are ever held together.
fn anvil_apply_scoreboard_dat(snapshot: &ScoreboardDatSnapshot) {
    {
        let mut board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
        *board = ScoreboardEngine::default();
        for objective in &snapshot.objectives {
            board
                .objectives
                .insert(objective.name.clone(), objective.clone());
        }
        for (objective, owner, value, locked) in &snapshot.scores {
            if !board.objectives.contains_key(objective) {
                continue;
            }
            if let Ok(score) = board.score_mut(owner, objective) {
                score.value = *value;
                // `Locked` is the inverse of this runtime's `trigger_enabled`.
                score.trigger_enabled = !*locked;
            }
        }
        board.display_slots = snapshot.slots.clone();
        let known: HashSet<String> = board.objectives.keys().cloned().collect();
        for slot in board.display_slots.iter_mut() {
            if slot
                .as_ref()
                .is_some_and(|objective| !known.contains(objective))
            {
                *slot = None;
            }
        }
    }
    {
        let mut registry = teams().lock().unwrap_or_else(|e| e.into_inner());
        *registry = TeamRegistry::default();
        for (team, _) in &snapshot.teams {
            registry.teams.insert(team.name.clone(), team.clone());
            for member in &team.members {
                registry.member_team.insert(member.clone(), team.name.clone());
            }
        }
    }
    {
        let mut visibilities = anvil_lock(team_death_message_visibilities());
        visibilities.clear();
        for (team, visibility) in &snapshot.teams {
            visibilities.insert(team.name.clone(), visibility.clone());
        }
    }
}

/// Publish the live scoreboard as `<world>/data/scoreboard.dat`.
///
/// `Ok(false)` means nothing was written: the live registries are empty and the
/// world this codec imported carried no scoreboard either. A world that *did* carry
/// one always gets its document rewritten, even when gameplay emptied the board —
/// otherwise deleting every objective and saving would restore them, exactly as a
/// dead mob's entity record used to come back.
fn anvil_write_scoreboard_dat(world_root: &std::path::Path) -> Result<bool, String> {
    let owned =
        anvil_saved_data_has_document(DimId::Overworld.dimension_id(), ANVIL_SCOREBOARD_DAT_NAME);
    let mut snapshot = {
        let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
        scoreboard_dat_objectives(&board)
    };
    let visibilities = anvil_lock(team_death_message_visibilities()).clone();
    snapshot.teams = {
        let registry = teams().lock().unwrap_or_else(|e| e.into_inner());
        scoreboard_dat_teams(&registry, &visibilities)
    };
    let has_state = !snapshot.objectives.is_empty()
        || !snapshot.scores.is_empty()
        || snapshot.slots.iter().any(Option::is_some)
        || !snapshot.teams.is_empty();
    if !has_state && !owned {
        return Ok(false);
    }
    let path = anvil_scoreboard_dat_path(world_root)?;
    let bytes = write_scoreboard_dat_bytes(&snapshot)?;
    // The same staleness rule the `data/` lane uses: an autosave that changed nothing
    // must not rewrite the document.
    if std::fs::read(&path).is_ok_and(|existing| existing == bytes) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    anvil_atomic_write(&path, &bytes)?;
    Ok(true)
}

/// Read `level.dat` + `region/*.mca` (+ `DIM-1/region`, `DIM1/region`) from a
/// vanilla world directory. The report carries the parsed level.dat and every
/// chunk as overlay edits; nothing is applied yet — see `apply_anvil_import`.
fn import_anvil_world(vanilla_world_dir: &std::path::Path) -> Result<AnvilImportReport, String> {
    import_anvil_world_with_limits(vanilla_world_dir, anvil_saved_data_limits())
}

/// `import_anvil_world` under explicit `data/` budgets: the world's `SavedData`
/// directories are read against `limits` (document count, per-document and
/// aggregate bytes), so a modded world can raise them without losing the
/// fail-closed refusal of an over-budget document.
fn import_anvil_world_with_limits(
    vanilla_world_dir: &std::path::Path,
    saved_data_limits: AnvilSavedDataLimits,
) -> Result<AnvilImportReport, String> {
    let mut report = AnvilImportReport::default();
    let level_path = vanilla_world_dir.join("level.dat");
    if level_path.is_file() {
        report.level = Some(read_level_dat_path(&level_path)?);
    }
    anvil_import_region_dir(
        &vanilla_world_dir.join("region"),
        DimId::Overworld,
        &mut report,
    )?;
    anvil_import_region_dir(
        &vanilla_world_dir.join("DIM-1").join("region"),
        DimId::Nether,
        &mut report,
    )?;
    anvil_import_region_dir(
        &vanilla_world_dir.join("DIM1").join("region"),
        DimId::End,
        &mut report,
    )?;
    anvil_import_entity_dir(
        &vanilla_world_dir.join("entities"),
        DimId::Overworld,
        &mut report,
    )?;
    anvil_import_entity_dir(
        &vanilla_world_dir.join("DIM-1").join("entities"),
        DimId::Nether,
        &mut report,
    )?;
    anvil_import_entity_dir(
        &vanilla_world_dir.join("DIM1").join("entities"),
        DimId::End,
        &mut report,
    )?;
    // `poi/` beside each dimension's region tree: vanilla's point-of-interest
    // store. Reading it is what keeps a world's beds, job sites and their
    // `free_tickets` instead of re-deriving a village from block names on every
    // restart.
    anvil_import_poi_dir(&vanilla_world_dir.join("poi"), DimId::Overworld, &mut report)?;
    anvil_import_poi_dir(
        &vanilla_world_dir.join("DIM-1").join("poi"),
        DimId::Nether,
        &mut report,
    )?;
    anvil_import_poi_dir(
        &vanilla_world_dir.join("DIM1").join("poi"),
        DimId::End,
        &mut report,
    )?;
    // Custom dimensions keep their POI store in the same tree as their region
    // files (`dimensions/<ns>/<path>/poi`). A key that can never register skips
    // its directory with the diagnostic the region walk already emitted.
    for (key, poi_dir) in
        anvil_custom_dim_leaf_dirs(vanilla_world_dir, "poi", &mut Vec::new())
    {
        match anvil_register_dimension_for_import(&key, report.level.as_ref()) {
            Some(dim) => anvil_import_poi_dir(&poi_dir, dim, &mut report)?,
            None => report.chunk_errors.push(format!(
                "{}: dimension '{key}' is not registered and level.dat cannot supply it",
                poi_dir.display()
            )),
        }
    }
    // Custom dimensions: `dimensions/<ns>/<path>/region/*.mca`, each importing
    // under the `DimId` its key registers (level.dat supplies the real
    // dimension_type when it carries one). A key that can never register
    // skips its directory with a diagnostic rather than dropping it silently.
    for (key, region_dir) in
        anvil_custom_dim_leaf_dirs(vanilla_world_dir, "region", &mut report.chunk_errors)
    {
        match anvil_register_dimension_for_import(&key, report.level.as_ref()) {
            Some(dim) => anvil_import_region_dir(&region_dir, dim, &mut report)?,
            None => report.chunk_errors.push(format!(
                "{}: dimension '{key}' is not registered and level.dat cannot supply it",
                region_dir.display()
            )),
        }
    }
    // `data/*.dat`: vanilla keeps one `DimensionDataStorage` per `ServerLevel`, so
    // every dimension's aux data lives beside its region tree — `<world>/data` for
    // the overworld, `DIM-1`/`DIM1/data` for the nether and the end, and
    // `dimensions/<ns>/<path>/data` for everything else. The dimension id is the
    // lane key, so these import even when the dimension itself never registers.
    for dim in [DimId::Overworld, DimId::Nether, DimId::End] {
        let dimension = dim.dimension_id();
        let lane = anvil_import_saved_data_dimension(
            vanilla_world_dir,
            dimension,
            saved_data_limits,
            &mut report,
        )?;
        if !lane.is_empty() {
            report.saved_data.insert(dimension.to_owned(), lane);
        }
    }
    let mut data_scan_errors = Vec::new();
    for (dimension, _data_dir) in
        anvil_custom_dim_leaf_dirs(vanilla_world_dir, "data", &mut data_scan_errors)
    {
        let lane = anvil_import_saved_data_dimension(
            vanilla_world_dir,
            &dimension,
            saved_data_limits,
            &mut report,
        )?;
        if !lane.is_empty() {
            report.saved_data.insert(dimension, lane);
        }
    }
    // The `region` walk above already reported an unsafe segment once: only the
    // diagnostics this second pass adds are appended.
    for error in data_scan_errors {
        if !report.chunk_errors.contains(&error) {
            report.chunk_errors.push(error);
        }
    }
    // Palette entries this install cannot resolve and sections carrying no `Y`
    // index cost no mob and fail no chunk, so the walk is only observable
    // through this one line. The per-chunk rows carry the detail the fixtures
    // assert on.
    let unknown_states: usize = report.chunks.iter().map(|chunk| chunk.unknown_states).sum();
    let dropped_sections: usize = report.chunks.iter().map(|chunk| chunk.dropped_sections).sum();
    if unknown_states > 0 || dropped_sections > 0 {
        eprintln!(
            "[anvil] import: {unknown_states} palette entries without a known state, {dropped_sections} sections without a Y index"
        );
    }
    // `data/scoreboard.dat`: the one document this codec models instead of passing
    // through, because the live scoreboard and team registries are what a save
    // re-encodes. A document this reader cannot decode is reported and left to the
    // `data/` lane above, which keeps its bytes verbatim.
    if let Ok(path) = anvil_scoreboard_dat_path(vanilla_world_dir) {
        if path.is_file() {
            match read_scoreboard_dat(&path) {
                Ok(snapshot) => report.scoreboard = Some(snapshot),
                Err(error) => report.chunk_errors.push(error),
            }
        }
    }
    Ok(report)
}

/// Block entities an import read but no live registry owns. Export re-emits
/// them at their recorded positions, so an import -> export cycle keeps them.
static ANVIL_BLOCK_ENTITIES: Registry<DimBlockPos, AnvilNbt> = OnceLock::new();
fn anvil_block_entities() -> &'static LockedMap<DimBlockPos, AnvilNbt> {
    ANVIL_BLOCK_ENTITIES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Root entries `anvil_export_block_entities` writes when it rebuilds a sign record.
const ANVIL_SIGN_EMITTED_KEYS: [&str; 7] =
    ["id", "x", "y", "z", "front_text", "back_text", "is_waxed"];
/// Entries `anvil_sign_side` writes for one side of a sign.
const ANVIL_SIGN_SIDE_EMITTED_KEYS: [&str; 3] = ["color", "has_glowing_text", "messages"];
/// Bound on the positions whose unknown block-entity NBT is retained.
const ANVIL_MAX_BLOCK_ENTITY_EXTRA_RECORDS: usize = 4096;
/// Bound on the unknown entries kept per compound (root, and each sign side).
const ANVIL_MAX_BLOCK_ENTITY_EXTRA_FIELDS: usize = 64;

/// What one sign record carries that the exporter rebuilds rather than copies: the
/// root entries outside `ANVIL_SIGN_EMITTED_KEYS` (`filtered_messages` on the root, a
/// mod's own `mymod:*` payload, `item` on a sign the game never filled) and the same
/// per side. Export merges them back under the modeled values.
#[derive(Clone, Debug, Default)]
struct AnvilBlockEntityExtras {
    root: std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
    front: std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
    back: std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
}

impl AnvilBlockEntityExtras {
    fn is_empty(&self) -> bool {
        self.root.is_empty() && self.front.is_empty() && self.back.is_empty()
    }
}

static ANVIL_BLOCK_ENTITY_EXTRAS: Registry<DimBlockPos, AnvilBlockEntityExtras> = OnceLock::new();
fn anvil_block_entity_extras() -> &'static LockedMap<DimBlockPos, AnvilBlockEntityExtras> {
    ANVIL_BLOCK_ENTITY_EXTRAS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Capture what an export rewrite would drop from one sign record, bounded by
/// `ANVIL_MAX_BLOCK_ENTITY_EXTRA_RECORDS` and `ANVIL_MAX_BLOCK_ENTITY_EXTRA_FIELDS`.
/// An empty capture clears the slot, so a rewritten sign cannot inherit the previous
/// record's keys.
fn anvil_remember_block_entity_extras(key: DimBlockPos, entity: &AnvilNbt) {
    let side = |name: &str| {
        entity
            .get(name)
            .map(|side| {
                anvil_preserved_root_fields(
                    side,
                    &ANVIL_SIGN_SIDE_EMITTED_KEYS,
                    ANVIL_MAX_BLOCK_ENTITY_EXTRA_FIELDS,
                )
            })
            .unwrap_or_default()
    };
    let extras = AnvilBlockEntityExtras {
        root: anvil_preserved_root_fields(
            entity,
            &ANVIL_SIGN_EMITTED_KEYS,
            ANVIL_MAX_BLOCK_ENTITY_EXTRA_FIELDS,
        ),
        front: side("front_text"),
        back: side("back_text"),
    };
    let mut map = anvil_lock(anvil_block_entity_extras());
    if extras.is_empty() {
        map.remove(&key);
    } else if map.contains_key(&key) || map.len() < ANVIL_MAX_BLOCK_ENTITY_EXTRA_RECORDS {
        map.insert(key, extras);
    }
}

/// Merge one record's retained entries back under the modeled ones. `or_insert` never
/// overwrites a key the exporter just wrote, so live state always wins and an unknown
/// key survives — the contract `anvil_level_preserved` gives `level.dat`, applied per
/// block entity.
fn anvil_merge_block_entity_extras(key: DimBlockPos, tag: AnvilNbt) -> AnvilNbt {
    let extras = anvil_lock(anvil_block_entity_extras()).get(&key).cloned();
    match (tag, extras) {
        (AnvilNbt::Compound(mut fields), Some(extras)) => {
            for (name, value) in extras.root {
                fields.entry(name).or_insert(value);
            }
            for (side_name, kept) in [
                ("front_text", extras.front),
                ("back_text", extras.back),
            ] {
                let Some(AnvilNbt::Compound(side)) =
                    fields.get_mut(&crate::nbt::NbtString::text(side_name))
                else {
                    continue;
                };
                for (name, value) in kept {
                    side.entry(name).or_insert(value);
                }
            }
            AnvilNbt::Compound(fields)
        }
        (tag, _) => tag,
    }
}

/// The sign entity's `id` for the block at a position (hanging signs share the
/// front/back text schema but carry their own id).
fn anvil_sign_id(dim: DimId, x: i32, y: i32, z: i32) -> &'static str {
    let hanging = breg().is_some_and(|reg| {
        reg.name_of(block_at_dim(dim, x, y, z))
            .ends_with("hanging_sign")
    });
    if hanging {
        "minecraft:hanging_sign"
    } else {
        "minecraft:sign"
    }
}

/// `SignText`-shaped compound for one side of a sign, matching the shape
/// `sign_side_nbt` writes for the wire: color, glow flag, and the message list —
/// each message a JSON string component. `filtered_messages` is omitted the way
/// the game omits it for a sign that was never chat-filtered.
fn anvil_sign_side(lines: &[String; 4], filled: bool, color: &str, glow: bool) -> AnvilNbt {
    let to_list =
        |values: Vec<String>| AnvilNbt::List(8, values.iter().map(|v| anvil_s(v)).collect());
    anvil_obj(&[
        ("color", anvil_s(color)),
        ("has_glowing_text", AnvilNbt::Byte(i8::from(glow))),
        (
            "messages",
            to_list(if filled {
                lines
                    .iter()
                    .map(|l| {
                        let mut s = String::from("\"");
                        for c in l.chars() {
                            match c {
                                '"' => s.push_str("\\\""),
                                '\\' => s.push_str("\\\\"),
                                c if (c as u32) < 0x20 => {
                                    s.push_str(&format!("\\u{:04x}", c as u32))
                                }
                                c => s.push(c),
                            }
                        }
                        s.push('"');
                        s
                    })
                    .collect()
            } else {
                vec![String::new(), String::new(), String::new(), String::new()]
            }),
        ),
    ])
}

/// The four raw text lines on one side of a stored sign entity, best-effort:
/// vanilla stores each message as a JSON string component, so a quoted payload
/// unescapes; anything else is taken verbatim.
fn anvil_sign_lines(side: Option<&AnvilNbt>) -> SignLines {
    let mut lines: SignLines = [String::new(), String::new(), String::new(), String::new()];
    let Some(AnvilNbt::List(_, messages)) = side.and_then(|s| s.get("messages")) else {
        return lines;
    };
    for (i, m) in messages.iter().take(4).enumerate() {
        if let Some(raw) = anvil_str_of(m) {
            lines[i] = match crate::json::jparse(raw.as_bytes()) {
                Some(crate::json::J::Str(s)) => s,
                _ => raw,
            };
        }
    }
    lines
}

/// Apply a parsed report: level.dat fields to their statics, chunk blocks into
/// `world()`, block entities into `ANVIL_BLOCK_ENTITIES` (and sign text into
/// `signs()` where the entity parses).
fn apply_anvil_import(report: &AnvilImportReport) {
    if let Some(level) = &report.level {
        anvil_apply_level_dat(level);
    }
    {
        let mut w = world().write_all();
        for chunk in &report.chunks {
            w.entry((chunk.dim, chunk.cx, chunk.cz))
                .or_default()
                .extend(chunk.edits.iter().map(|(&k, &v)| (k, v)));
        }
    }
    {
        let mut entities = anvil_lock(anvil_block_entities());
        let mut sign_map = anvil_lock(signs());
        for chunk in &report.chunks {
            for entity in &chunk.block_entities {
                let (Some(x), Some(y), Some(z)) = (
                    anvil_i32(entity, "x"),
                    anvil_i32(entity, "y"),
                    anvil_i32(entity, "z"),
                ) else {
                    continue;
                };
                entities.insert((chunk.dim, x, y, z), entity.clone());
                if anvil_str(entity, "id")
                    .is_some_and(|id| id.ends_with(":sign") || id.ends_with(":hanging_sign"))
                {
                    let front = anvil_sign_lines(entity.get("front_text"));
                    if front.iter().any(|l| !l.is_empty()) {
                        sign_map.insert((chunk.dim, x, y, z, 1), front);
                    }
                    let back = anvil_sign_lines(entity.get("back_text"));
                    if back.iter().any(|l| !l.is_empty()) {
                        sign_map.insert((chunk.dim, x, y, z, 0), back);
                    }
                }
            }
        }
    }
    // Signs are the one block entity the export pass rebuilds instead of copying, so
    // their unmodeled keys are captured here — outside the store locks — and merged
    // back when the chunk is written.
    for chunk in &report.chunks {
        for entity in &chunk.block_entities {
            if !anvil_str(entity, "id")
                .is_some_and(|id| id.ends_with(":sign") || id.ends_with(":hanging_sign"))
            {
                continue;
            }
            let (Some(x), Some(y), Some(z)) = (
                anvil_i32(entity, "x"),
                anvil_i32(entity, "y"),
                anvil_i32(entity, "z"),
            ) else {
                continue;
            };
            anvil_remember_block_entity_extras((chunk.dim, x, y, z), entity);
        }
    }
    // `data/*.dat`: one lane per dimension, holding the strictly-validated envelopes
    // plus whatever the strict reader refused (kept verbatim, so the export pass
    // writes back exactly what the world directory carried).
    {
        let mut saved = anvil_lock(anvil_saved_data());
        saved.clear();
        for (dimension, lane) in &report.saved_data {
            saved.insert(dimension.clone(), lane.clone());
        }
    }
    // Entity regions: the verbatim compound per UUID, so the export pass can write
    // `entities/*.mca` back instead of dropping every mob the world carried. The
    // raw tag is what keeps mob-specific and modded keys the `EntityPersistRecord`
    // projection does not model.
    {
        let mut entities = anvil_lock(anvil_entities());
        entities.clear();
        for (dim, record, tag) in &report.entities {
            if entities.len() >= ANVIL_MAX_ENTITY_RECORDS {
                break;
            }
            entities.insert((*dim, record.uuid), tag.clone());
        }
    }
    // The chunk positions those records came from, so the export pass can tell an
    // emptied entity chunk (clear its slot) from a chunk it never read (copy
    // through).
    {
        let mut chunks = anvil_lock(anvil_entity_chunks());
        chunks.clear();
        for &key in &report.entity_chunks {
            if chunks.len() >= ANVIL_MAX_ENTITY_CHUNKS {
                break;
            }
            chunks.insert(key);
        }
    }
    // A fresh import is a fresh snapshot: a death recorded against the previous
    // world says nothing about a UUID in this one, so the tombstones and the spawn
    // ledger both start empty and only gameplay against *this* world fills them.
    anvil_lock(anvil_entity_tombstones()).clear();
    anvil_lock(anvil_entity_spawns()).clear();
    // `poi/r.<rx>.<rz>.mca`: vanilla's point-of-interest store, installed into the
    // village registry with every record's `free_tickets` and `type` intact. The
    // registry is reset first, so a session's scans cannot outlive the world they
    // were taken in. A record whose type this build does not register is carried
    // as `Unregistered` and written back unchanged.
    village_poi_reset();
    for (dim, _, _, chunk) in &report.poi {
        let mut by_section: std::collections::BTreeMap<i32, Vec<PoiStoredRecord>> = Default::default();
        for (section_y, record) in chunk.records() {
            by_section.entry(section_y).or_default().push(PoiStoredRecord {
                pos: record.pos,
                poi_type: record.poi_type,
                free_tickets: record.free_tickets,
            });
        }
        for records in by_section.into_values() {
            village_poi_import(*dim, &records);
        }
    }
    {
        let mut chunks = anvil_lock(anvil_poi_chunks());
        chunks.clear();
        for &key in &report.poi_chunks {
            if chunks.len() >= ANVIL_MAX_POI_CHUNKS {
                break;
            }
            chunks.insert(key);
        }
    }
    // `data/scoreboard.dat`: installed rather than kept as a passthrough lane,
    // because the live scoreboard and team registries are the canonical form. A
    // world that carried no such document leaves the live board alone — an import
    // with no scoreboard must not wipe one gameplay built.
    if let Some(snapshot) = &report.scoreboard {
        anvil_apply_scoreboard_dat(snapshot);
    }
}

/// One path segment safe to splice into a world-relative export path: no
/// separators, no `.`/`..` components, nothing outside the ResourceLocation
/// character set — a crafted dimension key must never steer a region write
/// outside the world directory.
fn anvil_safe_path_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// The region subdirectory a custom dimension exports to, relative to the
/// world root: vanilla 1.21.1 stores non-`DIM±1` dimensions under
/// `dimensions/<namespace>/<path>/region`.
fn anvil_custom_dim_region_dir(key: &str) -> Option<String> {
    let (ns, path) = key.split_once(':')?;
    if !anvil_safe_path_segment(ns) {
        return None;
    }
    let mut rel = String::with_capacity(key.len() + "dimensions//region".len());
    rel.push_str("dimensions/");
    rel.push_str(ns);
    rel.push('/');
    for seg in path.split('/') {
        if !anvil_safe_path_segment(seg) {
            return None;
        }
        rel.push_str(seg);
        rel.push('/');
    }
    rel.push_str("region");
    Some(rel)
}

/// The region subdirectory a dimension exports to, relative to the world root.
/// Vanilla dimensions keep their historical paths; a registered custom
/// dimension maps onto the vanilla `dimensions/<namespace>/<path>/region`
/// layout. `None` only for an unregistered slot or a key that fails path
/// sanitization.
fn anvil_dim_region_dir(dim: DimId) -> Option<String> {
    match dim {
        DimId::Overworld => Some("region".to_string()),
        DimId::Nether => Some("DIM-1/region".to_string()),
        DimId::End => Some("DIM1/region".to_string()),
        _ => worldgen::dimension_spec(dim).and_then(|spec| anvil_custom_dim_region_dir(spec.key)),
    }
}

/// A path segment legal inside a vanilla `dimensions/` tree: the lowercase
/// ResourceLocation character set, never empty, never `.`/`..`. Anything else
/// is not a dimension directory and is never descended into — the inverse of
/// `anvil_safe_path_segment`'s export-side check.
fn anvil_mc_path_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
}

/// Depth bound on the `dimensions/<ns>/<path>/...` walk — a real save nests
/// one segment deep; the bound keeps a pathological tree cheap to reject.
const ANVIL_DIM_SCAN_MAX_DEPTH: usize = 8;

/// `dimensions/<ns>/<path>/<leaf>` directories inside `world_root`, as
/// `(canonical "ns:path", leaf_dir)` pairs in canonical order. `leaf` is the
/// per-dimension directory vanilla keeps beside the region tree: `region` for the
/// chunks and `data` for the `SavedData` documents. A symlinked `dimensions` root or
/// any symlinked/invalid namespace or path segment skips that branch with a
/// diagnostic, so a crafted tree can never steer the scan outside the world or into
/// a name that fails ResourceLocation rules. A `<leaf>` directory directly under a
/// namespace (`dimensions/<ns>/<leaf>`) has no dimension path to name and is
/// ignored.
fn anvil_custom_dim_leaf_dirs(
    world_root: &std::path::Path,
    leaf: &str,
    errors: &mut Vec<String>,
) -> Vec<(String, std::path::PathBuf)> {
    let root = world_root.join("dimensions");
    if root
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink() || !m.is_dir())
    {
        return Vec::new();
    }
    let mut found: Vec<(String, std::path::PathBuf)> = Vec::new();
    // (directory, namespace, path-so-far, depth)
    let mut stack: Vec<(std::path::PathBuf, String, String, usize)> = Vec::new();
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&root)
        .map(|read| read.flatten().collect())
        .unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue; // file_type() never follows: a symlinked dir fails is_dir
        }
        let Some(ns) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if anvil_mc_path_segment(&ns) {
            stack.push((entry.path(), ns, String::new(), 0));
        } else {
            errors.push(format!(
                "{}: unsafe dimension namespace segment",
                entry.path().display()
            ));
        }
    }
    while let Some((dir, ns, path, depth)) = stack.pop() {
        let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&dir)
            .map(|read| read.flatten().collect())
            .unwrap_or_default();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let Some(seg) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if seg == leaf && !path.is_empty() {
                found.push((format!("{ns}:{path}"), entry.path()));
            }
            if depth + 1 >= ANVIL_DIM_SCAN_MAX_DEPTH {
                continue;
            }
            if !anvil_mc_path_segment(&seg) {
                errors.push(format!(
                    "{}: unsafe dimension path segment",
                    entry.path().display()
                ));
                continue;
            }
            let child = if path.is_empty() {
                seg
            } else {
                format!("{path}/{seg}")
            };
            stack.push((entry.path(), ns.clone(), child, depth + 1));
        }
    }
    found.sort();
    found
}

/// One JSON string literal — `level.dat` NBT values become `dimension/*.json`
/// bodies through this and `anvil_nbt_to_json_into`.
fn anvil_json_string(value: &str, out: &mut String) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// One JSON number for a float NBT tag: exact integers stay integers, a
/// non-finite value degrades to 0 rather than emitting invalid JSON.
fn anvil_json_f64(v: f64, out: &mut String) {
    if v.is_finite() && v.fract() == 0.0 && v.abs() <= 9_007_199_254_740_992.0 {
        out.push_str(&(v as i64).to_string());
    } else if v.is_finite() {
        out.push_str(&v.to_string());
    } else {
        out.push('0');
    }
}

/// An NBT tag as a JSON literal, appended — how a `level.dat` dimension entry
/// becomes the `dimension/*.json` body `register_datapack_dimensions` reads.
/// Numbers keep their values; strings/compound keys escape the JSON minimum.
fn anvil_nbt_to_json(tag: &AnvilNbt) -> String {
    let mut out = String::new();
    anvil_nbt_to_json_into(tag, &mut out);
    out
}

/// Append one JSON array from already-stringifiable items.
fn anvil_json_array<T: std::fmt::Display>(out: &mut String, items: impl IntoIterator<Item = T>) {
    out.push('[');
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&item.to_string());
    }
    out.push(']');
}

fn anvil_nbt_to_json_into(tag: &AnvilNbt, out: &mut String) {
    match tag {
        AnvilNbt::End => out.push_str("null"),
        AnvilNbt::Byte(v) => out.push_str(&v.to_string()),
        AnvilNbt::Short(v) => out.push_str(&v.to_string()),
        AnvilNbt::Int(v) => out.push_str(&v.to_string()),
        AnvilNbt::Long(v) => out.push_str(&v.to_string()),
        AnvilNbt::Float(v) => anvil_json_f64(f64::from(f32::from_bits(*v)), out),
        AnvilNbt::Double(v) => anvil_json_f64(f64::from_bits(*v), out),
        AnvilNbt::ByteArray(v) => anvil_json_array(out, v.iter()),
        AnvilNbt::String(s) => anvil_json_string(&String::from_utf16_lossy(&s.0), out),
        AnvilNbt::List(_, items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                anvil_nbt_to_json_into(item, out);
            }
            out.push(']');
        }
        AnvilNbt::Compound(fields) => {
            out.push('{');
            for (i, (key, value)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                anvil_json_string(&String::from_utf16_lossy(&key.0), out);
                out.push(':');
                anvil_nbt_to_json_into(value, out);
            }
            out.push('}');
        }
        AnvilNbt::IntArray(v) => anvil_json_array(out, v.iter()),
        AnvilNbt::LongArray(v) => anvil_json_array(out, v.iter()),
    }
}

/// The `dimension_type/*.json` body `anvil_register_dimension_for_import`
/// falls back to when `level.dat` cannot supply a usable window: the vanilla
/// `min_y -64` / `height 384` window. The imported terrain lives in the
/// region files themselves — the window only bounds which sections apply.
const ANVIL_FALLBACK_DIMENSION_TYPE_JSON: &str = "{\"min_y\":-64,\"height\":384}";

/// The `generator` body used when `level.dat` names none this server can
/// build: `debug` — an all-air void.
const ANVIL_FALLBACK_GENERATOR_JSON: &str = "{\"type\":\"minecraft:debug\"}";

/// Resolve or register the `DimId` a discovered `dimensions/<ns>/<path>`
/// directory imports under. An already-registered key resolves directly;
/// otherwise the entry `level.dat`'s `WorldGenSettings.dimensions` carries is
/// converted into `dimension/` + `dimension_type/` JSON bodies and run
/// through the datapack registrar. The registrar takes the dimension's
/// `type` as a name, so an inline level.dat type object becomes the
/// `dimension_type` file the name resolves to — the real `min_y`/`height`
/// window survives. Retries degrade gracefully: the declared window with a
/// `debug` generator, then the fallback window — a `type` naming a
/// dimension_type this server does not carry never drops the dimension's
/// chunks. `None` only when the key can never parse.
fn anvil_register_dimension_for_import(key: &str, level: Option<&AnvilLevelDat>) -> Option<DimId> {
    let (ns, path) = key.split_once(':')?;
    if !anvil_mc_path_segment(ns) || path.is_empty() || !path.split('/').all(anvil_mc_path_segment)
    {
        return None;
    }
    if let Some(dim) = DimId::parse_dimension_id(key) {
        return Some(dim);
    }
    let dim_file = format!("data/{ns}/dimension/{path}.json");
    let type_file = format!("data/{ns}/dimension_type/{path}.json");
    // The `type` name the dimension file uses when it owns its own
    // dimension_type: the dimension's key itself.
    let mut self_type = String::new();
    anvil_json_string(key, &mut self_type);
    let entry = level
        .map(|l| l.data())
        .and_then(|d| d.get("WorldGenSettings"))
        .and_then(|w| w.get("dimensions"))
        .and_then(|dims| dims.get(key));
    let (type_body, type_json) = match entry.and_then(|e| e.get("type")) {
        // An inline type object becomes the dimension_type file the
        // dimension names — `min_y`/`height` and every flag ride along.
        Some(ty @ AnvilNbt::Compound(_)) => (Some(anvil_nbt_to_json(ty)), self_type.clone()),
        // A type name resolves directly: `minecraft:*` through
        // `vanilla_dimension_type`, a datapack key only if it is already
        // registered.
        Some(AnvilNbt::String(s)) => {
            let mut lit = String::new();
            anvil_json_string(&String::from_utf16_lossy(&s.0), &mut lit);
            (None, lit)
        }
        _ => (
            Some(ANVIL_FALLBACK_DIMENSION_TYPE_JSON.to_string()),
            self_type.clone(),
        ),
    };
    let generator = entry
        .and_then(|e| e.get("generator"))
        .map(anvil_nbt_to_json)
        .unwrap_or_else(|| ANVIL_FALLBACK_GENERATOR_JSON.to_string());
    // (dimension_type body, `type` name, generator body) — as declared, then
    // the declared window over the fallback generator, then pure fallback.
    let attempts: [(Option<String>, String, String); 3] = [
        (type_body.clone(), type_json, generator),
        (
            Some(type_body.unwrap_or_else(|| ANVIL_FALLBACK_DIMENSION_TYPE_JSON.to_string())),
            self_type.clone(),
            ANVIL_FALLBACK_GENERATOR_JSON.to_string(),
        ),
        (
            Some(ANVIL_FALLBACK_DIMENSION_TYPE_JSON.to_string()),
            self_type,
            ANVIL_FALLBACK_GENERATOR_JSON.to_string(),
        ),
    ];
    for (ty_body, ty_json, gen_json) in attempts {
        let mut files = Vec::new();
        if let Some(body) = ty_body {
            files.push((type_file.clone(), body));
        }
        files.push((
            dim_file.clone(),
            format!("{{\"type\":{ty_json},\"generator\":{gen_json}}}"),
        ));
        let sources = [worldgen::DatapackDimensionSource::Entries(files)];
        if let Err(e) = worldgen::register_datapack_dimensions(&sources, name_to_state) {
            eprintln!("[spine] dimension {key}: datapack registration failed: {e}");
        }
        if let Some(dim) = DimId::parse_dimension_id(key) {
            return Some(dim);
        }
    }
    None
}

/// One chunk's sections as generated terrain plus its overlay edits. With no
/// generator installed (tests, `MEGU_WG=old`, custom dims) the base is air;
/// the overlay still lands on top. A section an import decoded takes its biome
/// cells back from `anvil_section_biomes`; only a section the source world never
/// carried falls through to the generator answer.
fn anvil_export_sections(
    dim: DimId,
    cx: i32,
    cz: i32,
    overlay: &HashMap<u32, u32>,
) -> Vec<AnvilSection> {
    let min_y = worldgen::min_y_dim(dim);
    let tombstones = anvil_lock(anvil_block_tombstones())
        .get(&(dim, cx, cz))
        .cloned()
        .unwrap_or_default();
    let source_biomes = anvil_lock(anvil_section_biomes())
        .get(&(dim, cx, cz))
        .cloned()
        .unwrap_or_default();
    let mut sections = Vec::new();
    for sec in 0..worldgen::height_dim(dim) / 16 {
        let sy = min_y + sec * 16;
        // The overlay edits below are the only writer, and `AnvilSection` owns its cells,
        // so this is the one seam that takes a shared generator section by value.
        let mut cells =
            match worldgen::terrain_section_dim(dim, cx, sy, cz, crate::feature::populate) {
                Some(base) => base.into_box(),
                None => Box::new([0u32; 4096]),
            };
        for ly in 0..16i32 {
            for lz in 0..16i32 {
                for lx in 0..16i32 {
                    let idx = local_idx(cx * 16 + lx, sy + ly, cz * 16 + lz);
                    if let Some(&st) = overlay.get(&idx) {
                        cells[((ly << 8) | (lz << 4) | lx) as usize] = st;
                    }
                }
            }
        }
        sections.push(AnvilSection {
            y: (sy >> 4) as i8,
            blocks: cells,
            tombstones: tombstones
                .get(&((sy >> 4) as i8))
                .cloned()
                .unwrap_or_default(),
            biomes: source_biomes
                .get(&((sy >> 4) as i8))
                .map(AnvilSectionBiomes::to_names)
                .or_else(|| anvil_export_biomes(dim, cx, sy, cz)),
            block_light: None,
            sky_light: None,
        });
    }
    sections
}

/// The 4x4x4 biome names for one section from the chunk's `fillBiomesFromNoise`
/// container (`biome_container_quart` + `biome_name_of_leaf`), or a per-dimension
/// default when no generator is installed. This is the answer for a section no
/// import decoded; an imported section keeps the source world's own cells
/// (`anvil_section_biomes`), because a biome map is save data this build's
/// generator cannot reconstruct.
fn anvil_export_biomes(dim: DimId, cx: i32, sy: i32, cz: i32) -> Option<Box<[String; 64]>> {
    // A custom dimension's fallback is the biome its generator declares for
    // flat/void fills; a noise custom dimension or a spec-less slot falls back
    // to the plains default every biome-less reader already uses.
    let fallback: String = match dim {
        DimId::Overworld => "minecraft:plains".to_string(),
        DimId::Nether => "minecraft:nether_wastes".to_string(),
        DimId::End => "minecraft:the_end".to_string(),
        _ => {
            worldgen::dimension_default_biome(dim).unwrap_or_else(|| "minecraft:plains".to_string())
        }
    };
    let names = worldgen::with_gen_dim(dim, |g| {
        let mut out = Box::new(std::array::from_fn::<String, 64, _>(|_| String::new()));
        let (qx0, qy0, qz0) = (cx * 4, sy >> 2, cz * 4);
        for lx in 0..4 {
            for ly in 0..4 {
                for lz in 0..4 {
                    let name = g
                        .biome_container_quart(qx0 + lx, qy0 + ly, qz0 + lz)
                        .and_then(|(_, leaf)| g.biome_name_of_leaf(leaf))
                        .unwrap_or_else(|| fallback.to_string());
                    out[((ly << 4) | (lz << 2) | lx) as usize] = name;
                }
            }
        }
        out
    });
    Some(names.unwrap_or_else(|| Box::new(std::array::from_fn(|_| fallback.to_string()))))
}

/// The `block_entities` for one exported chunk: imported entities that no live
/// registry owns, the sign text registries, and generated spawners. Position
/// dedup prefers the live registry over an imported record.
fn anvil_export_block_entities(dim: DimId, cx: i32, cz: i32) -> Vec<AnvilNbt> {
    let mut by_pos: std::collections::BTreeMap<(i32, i32, i32), AnvilNbt> = Default::default();
    for (&(d, x, y, z), tag) in anvil_lock(anvil_block_entities()).iter() {
        if d == dim && anvil_in_chunk(cx, cz, x, z) {
            by_pos.insert((x, y, z), tag.clone());
        }
    }
    // Generated spawners are keyed by dimension and carry full entity NBT.
    for (&(spawner_dim, (x, y, z)), tag) in anvil_lock(generated_content()).spawners.iter() {
        if spawner_dim == dim && anvil_in_chunk(cx, cz, x, z) {
            by_pos.insert((x, y, z), tag.clone());
        }
    }
    for ((sdim, x, y, z, front), lines) in signs_in_chunk(dim, cx, cz) {
        debug_assert_eq!(sdim, dim);
        let empty = || [String::new(), String::new(), String::new(), String::new()];
        let (fl, bl) = if front != 0 {
            (lines, empty())
        } else {
            (empty(), lines)
        };
        let meta = sign_meta_at(dim, x, y, z);
        by_pos.insert(
            (x, y, z),
            anvil_obj(&[
                ("id", anvil_s(anvil_sign_id(dim, x, y, z))),
                ("x", AnvilNbt::Int(x)),
                ("y", AnvilNbt::Int(y)),
                ("z", AnvilNbt::Int(z)),
                (
                    "front_text",
                    anvil_sign_side(&fl, true, &meta.front.color, meta.front.has_glowing_text),
                ),
                (
                    "back_text",
                    anvil_sign_side(&bl, true, &meta.back.color, meta.back.has_glowing_text),
                ),
                ("is_waxed", AnvilNbt::Byte(i8::from(meta.is_waxed))),
            ]),
        );
    }
    // The sign branch above rebuilds a record from the live text registries, which
    // would drop every key this codec does not model (`filtered_messages`, a mod's own
    // payload). Merging the captured extras back under the modeled values keeps them.
    by_pos
        .into_iter()
        .map(|((x, y, z), tag)| anvil_merge_block_entity_extras((dim, x, y, z), tag))
        .collect()
}

// ---------- entities/<rx>.<rz>.mca (vanilla entity regions) ----------
//
// Vanilla keeps entities out of the chunk records: every mob, item and vehicle
// lives in its own region tree (`<world>/entities`, `DIM-1/entities`,
// `DIM1/entities`, `dimensions/<ns>/<path>/entities`) as chunk-shaped slots of
// `{DataVersion, Entities, Position}` where each list entry is a whole
// `Entity#save` compound. `anvil_import_entity_dir` already decodes those slots,
// but nothing wrote them back, so a save produced a directory whose terrain and
// block entities were current and whose mobs were simply gone.
//
// The store keeps the *verbatim* compound an import read, keyed by dimension and
// UUID. `EntityPersistRecord` models the fields the simulator consumes; a
// mob-specific or modded key it does not model (`variant` on a wolf, `Offers` on
// a trader, a mod's own payload) only survives because the raw tag is what
// re-encodes. Live mobs are projected at export time onto the same shape.

/// Imported entity compounds, keyed by `(dimension, uuid)`.
static ANVIL_ENTITIES: Registry<AnvilEntityKey, AnvilNbt> = OnceLock::new();
fn anvil_entities() -> &'static LockedMap<AnvilEntityKey, AnvilNbt> {
    ANVIL_ENTITIES.get_or_init(|| Mutex::new(HashMap::new()))
}
/// Bound on retained entity records: a real world carries one per entity and the
/// cap only trims repeated hostile imports from growing the map without limit.
const ANVIL_MAX_ENTITY_RECORDS: usize = 65_536;

/// Entity chunk positions this process has loaded or stored, keyed by dimension:
/// the mirror of vanilla's `EntityStorage.emptyChunks`. It is what lets a save
/// distinguish "this chunk holds no entity any more, clear its slot" from "this
/// directory holds a chunk no pass of ours ever read, copy it through".
static ANVIL_ENTITY_CHUNKS: OnceLock<Mutex<HashSet<(DimId, i32, i32)>>> = OnceLock::new();
fn anvil_entity_chunks() -> &'static Mutex<HashSet<(DimId, i32, i32)>> {
    ANVIL_ENTITY_CHUNKS.get_or_init(|| Mutex::new(HashSet::new()))
}
/// Bound on remembered entity chunks, for the same reason as the record cap.
const ANVIL_MAX_ENTITY_CHUNKS: usize = 1 << 16;

/// Imported entity UUIDs live gameplay has retired.
///
/// `ANVIL_ENTITIES` keeps the *verbatim* compound an import read so mob-specific
/// and modded keys survive a round trip, but that raw record outlives the mob it
/// describes: an imported pig that is killed leaves its tag in the store, and the
/// next save writes the tag back — the mob resurrects on every export. Vanilla has
/// no analogue, because `EntityStorage` only ever writes what a level currently
/// holds; the tombstone is the stand-in for the level's own liveness.
///
/// Keyed by UUID alone: a vanilla entity UUID is unique per world rather than per
/// dimension (`Entity.createEntityUUID`), so one set covers every record. A live
/// mob always wins — `anvil_export_entities` merges `mobs()` after the imported
/// records, so a UUID that is both tombstoned and alive still reaches disk.
static ANVIL_ENTITY_TOMBSTONES: OnceLock<Mutex<HashSet<[u8; 16]>>> = OnceLock::new();
fn anvil_entity_tombstones() -> &'static Mutex<HashSet<[u8; 16]>> {
    ANVIL_ENTITY_TOMBSTONES.get_or_init(|| Mutex::new(HashSet::new()))
}

/// `ANVIL_ENTITIES` records materialised into live `mobs()`, keyed by dimension
/// and UUID.
///
/// The import keeps unloaded passive mobs and entity types this build does not
/// simulate as raw records only, so "not in `mobs()`" on its own means nothing: it
/// is equally true of a mob that died and of a mob no pass of ours ever spawned. A
/// UUID in this ledger was spawned, so its absence *is* a death — that is what lets
/// an export drop a mob that despawned or burned without any kill path calling
/// `anvil_record_entity_death`.
static ANVIL_ENTITY_SPAWNS: AnvilSpawnLedger = OnceLock::new();
fn anvil_entity_spawns() -> &'static Mutex<HashSet<AnvilEntityKey>> {
    ANVIL_ENTITY_SPAWNS.get_or_init(|| Mutex::new(HashSet::new()))
}
/// Bound on retained spawn records, for the same reason as the record cap.
const ANVIL_MAX_ENTITY_SPAWNS: usize = 65_536;

/// The chunk an entity compound's `Pos` places it in — `ChunkPos.containing`:
/// `Mth.floor(coord) >> 4`, so a negative coordinate floors into its own chunk
/// instead of folding into the neighbour a truncating cast would pick.
fn anvil_entity_chunk(tag: &AnvilNbt) -> Option<(i32, i32)> {
    let AnvilNbt::List(_, pos) = tag.get("Pos")? else {
        return None;
    };
    let x = anvil_position_component(pos.first()?)?;
    let z = anvil_position_component(pos.get(2)?)?;
    Some(((x.floor() as i32) >> 4, (z.floor() as i32) >> 4))
}

/// One `Pos`/`Motion` component: a Double on the wire, accepted as a Float too
/// because a hand-written or older-toolchain record writes the narrower tag.
fn anvil_position_component(t: &AnvilNbt) -> Option<f64> {
    match t {
        AnvilNbt::Double(v) => Some(f64::from_bits(*v)),
        AnvilNbt::Float(v) => Some(f64::from(f32::from_bits(*v))),
        _ => None,
    }
}

/// The chunk an entity region slot *claims* to hold: vanilla's
/// `EntityStorage.readChunkPos` reads the root `Position` IntArray as
/// `new ChunkPos(arr[0], arr[1])`. A missing key, a wrong tag type or a short
/// array all fail there (empty array -> the index read throws), so `None` is the
/// same "no usable position" answer; extra entries are ignored.
fn anvil_entity_chunk_position(tag: &AnvilNbt) -> Option<(i32, i32)> {
    match tag.get("Position")? {
        AnvilNbt::IntArray(values) if values.len() >= 2 => Some((values[0], values[1])),
        _ => None,
    }
}

/// `<dim>/entities` for one dimension: the region path with its trailing `region`
/// segment swapped, so a custom dimension keeps its `dimensions/<ns>/<path>/`
/// prefix and the Overworld walks nothing.
fn anvil_dim_entity_dir(dim: DimId) -> Option<String> {
    let region = anvil_dim_region_dir(dim)?;
    let stem = region.strip_suffix("region")?;
    Some(format!("{stem}entities"))
}

/// One live mob as a vanilla `Entity#save` compound. Only the fields this runtime
/// models are written: identity (`id`, `UUID`), placement (`Pos`, `Motion`,
/// `Rotation`), `Health` and the two counters a reload re-derives (`Fire`,
/// `Air`). Every other key vanilla would write is a default its own loader
/// restores, and inventing one here would assert state this snapshot lacks.
fn anvil_live_entity_tag(mob: &Mob) -> Option<AnvilNbt> {
    let spec = entity_spec_by_id(mob.etype)?;
    let (x, y, z, yaw, pitch) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    let health = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
    let motion = *mob.vel.lock().unwrap_or_else(|e| e.into_inner());
    let fire = *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner());
    let air = *mob.air.lock().unwrap_or_else(|e| e.into_inner());
    let short = |v: i32| i16::try_from(v).unwrap_or(i16::MAX);
    Some(anvil_obj(&[
        ("id", anvil_s(spec.name)),
        ("UUID", AnvilNbt::IntArray(uuid_to_int_array(&mob.uuid))),
        (
            "Pos",
            anvil_list(vec![
                AnvilNbt::Double(x.to_bits()),
                AnvilNbt::Double(y.to_bits()),
                AnvilNbt::Double(z.to_bits()),
            ]),
        ),
        (
            "Motion",
            anvil_list(vec![
                AnvilNbt::Double(motion[0].to_bits()),
                AnvilNbt::Double(motion[1].to_bits()),
                AnvilNbt::Double(motion[2].to_bits()),
            ]),
        ),
        (
            "Rotation",
            anvil_list(vec![
                AnvilNbt::Float(yaw.to_bits()),
                AnvilNbt::Float(pitch.to_bits()),
            ]),
        ),
        ("Health", AnvilNbt::Float(health.max(0.0).to_bits())),
        ("Fire", AnvilNbt::Short(short(fire))),
        ("Air", AnvilNbt::Short(short(air))),
    ]))
}

/// Every entity compound a save has to write: the imported records gameplay has
/// not retired, plus the live mobs, which win on a shared UUID because the runtime
/// owns that entity now. Each store is copied out under its own guard, released
/// before the next is taken, so no two global locks are ever held at the same time.
fn anvil_export_entities() -> Vec<(DimId, AnvilNbt)> {
    let live = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let imported: std::collections::BTreeMap<(DimId, [u8; 16]), AnvilNbt> =
        anvil_lock(anvil_entities())
            .iter()
            .map(|(&(dim, uuid), tag)| ((dim, uuid), tag.clone()))
            .collect();
    // Every live mob whose UUID the import recorded was spawned from that record,
    // so the ledger learns it here even when no spawn path reported it.
    {
        let mut spawns = anvil_lock(anvil_entity_spawns());
        for mob in &live {
            if imported.contains_key(&(mob.dim, mob.uuid))
                && spawns.len() < ANVIL_MAX_ENTITY_SPAWNS
            {
                spawns.insert((mob.dim, mob.uuid));
            }
        }
    }
    let tombstones = anvil_lock(anvil_entity_tombstones()).clone();
    let spawns = anvil_lock(anvil_entity_spawns()).clone();
    let alive: HashSet<(DimId, [u8; 16])> = live.iter().map(|mob| (mob.dim, mob.uuid)).collect();
    // A record is written unless gameplay retired its entity: either a death was
    // reported for it, or it was spawned into `mobs()` and is gone from there now.
    // A record that was never spawned has no liveness evidence either way — an
    // unloaded passive mob, or an entity type this build does not simulate — and is
    // preserved, which is what keeps an import -> export cycle from emptying the
    // world's passive population.
    let mut by_id: std::collections::BTreeMap<(DimId, [u8; 16]), AnvilNbt> = imported
        .into_iter()
        .filter(|((dim, uuid), _)| {
            !tombstones.contains(uuid)
                && !(spawns.contains(&(*dim, *uuid)) && !alive.contains(&(*dim, *uuid)))
        })
        .collect();
    for mob in live {
        if let Some(tag) = anvil_live_entity_tag(mob.as_ref()) {
            by_id.insert((mob.dim, mob.uuid), tag);
        }
    }
    by_id
        .into_iter()
        .map(|((dim, _), tag)| (dim, tag))
        .collect()
}

/// Write the `entities/` tree for a world directory: one `r.<rx>.<rz>.mca` per
/// touched region, every slot `{DataVersion, Entities, Position}` — the record
/// shape vanilla's `EntityStorage.storeEntities` writes and `loadEntities` reads.
///
/// Two mutations happen per region, exactly as vanilla's save does them. A chunk
/// with entities is re-encoded with its `Position` (`writeChunkPos`), and a chunk
/// this process knows (an import read it, or a previous save wrote it) that has
/// no entity left is *cleared*: `storeEntities` writes `null` for an empty
/// `ChunkEntities`, `RegionFileStorage.write(pos, null)` calls
/// `RegionFile.clear(pos)`, and the slot's location entry is zeroed. Leaving the
/// old payload in place resurrects every mob the world already lost. A slot in
/// neither set is copied through as its raw sector run, so entity chunks the
/// codec never decoded (a mod's, a future release's) survive a save, and an
/// export aimed at a directory that already holds a world never deletes what is
/// in it.
///
/// The caller must already hold `anvil_save_transaction_lock`: the write reuses
/// the fixed `.tmp`/`_new`/`_old` staging names every region writer in this file
/// uses, and taking the lock here would deadlock a full save that holds it.
fn anvil_write_entity_regions(
    out_dir: &std::path::Path,
    data_version: i32,
) -> Result<(usize, usize), String> {
    let mut by_region: AnvilEntityRegions = Default::default();
    for (dim, tag) in anvil_export_entities() {
        // A dimension with no `entities/` path in vanilla's tree (an unregistered
        // custom dimension) and a record whose `Pos` cannot be read are both
        // skipped rather than failing the save: the terrain write already
        // reported the dimension, and one unplaceable entity must not cost the
        // rest of the world's mobs.
        if anvil_dim_entity_dir(dim).is_none() {
            continue;
        }
        let Some((cx, cz)) = anvil_entity_chunk(&tag) else {
            continue;
        };
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .entry((cx, cz))
            .or_default()
            .push(tag);
    }
    // Every chunk this process has seen is a candidate for the clear half: one
    // that took part above writes its entities, one that did not is empty now.
    // Only the known positions are ever cleared — a slot belonging to a chunk no
    // pass of ours read is not ours to delete.
    let known: Vec<(DimId, i32, i32)> = anvil_lock(anvil_entity_chunks()).iter().copied().collect();
    let mut known_by_region: std::collections::BTreeMap<(DimId, i32, i32), HashSet<(i32, i32)>> =
        Default::default();
    for (dim, cx, cz) in known {
        if anvil_dim_entity_dir(dim).is_none() {
            continue;
        }
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default();
        known_by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .insert((cx, cz));
    }
    let timestamp = anvil_region_timestamp();
    let mut files = 0usize;
    let mut records = 0usize;
    let mut stored: HashSet<(DimId, i32, i32)> = HashSet::new();
    for ((dim, rx, rz), chunks) in by_region {
        let Some(rel) = anvil_dim_entity_dir(dim) else {
            continue;
        };
        let dir = out_dir.join(rel);
        let mut updates: HashMap<(i32, i32), AnvilChunkRecord> = HashMap::new();
        let mut present: HashSet<(i32, i32)> = HashSet::new();
        for ((cx, cz), entities) in chunks {
            present.insert((cx, cz));
            records += entities.len();
            stored.insert((dim, cx, cz));
            updates.insert(
                (cx, cz),
                AnvilChunkRecord {
                    timestamp,
                    compression: 2,
                    nbt: anvil_obj(&[
                        ("DataVersion", AnvilNbt::Int(data_version)),
                        ("Entities", anvil_list(entities)),
                        // `EntityStorage.writeChunkPos`: the slot names the chunk
                        // it holds, so a reader can reject a mis-filed save.
                        ("Position", AnvilNbt::IntArray(vec![cx, cz])),
                    ]),
                },
            );
        }
        let cleared: HashSet<(i32, i32)> = known_by_region
            .get(&(dim, rx, rz))
            .map(|known| known.difference(&present).copied().collect())
            .unwrap_or_default();
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        let (existing, _on_disk) = read_region_file_selected(&path, &HashSet::new())?;
        // A region with nothing to write and nothing to clear on disk stays
        // untouched, so a save never materializes an `entities/` file for a
        // region whose chunks are all already absent.
        if updates.is_empty()
            && !anvil_region_clears_disk_slot(existing.as_deref(), &cleared, &path)?
        {
            continue;
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        anvil_merge_region(&path, &updates, &cleared, timestamp, existing.as_deref())?;
        files += 1;
    }
    // A chunk that was written with entities is worth clearing once its last one
    // goes, so the set keeps it; a chunk that was cleared stays known for the
    // same reason. The cap is the only bound a long-lived process needs.
    {
        let mut chunks = anvil_lock(anvil_entity_chunks());
        for key in stored {
            if chunks.len() >= ANVIL_MAX_ENTITY_CHUNKS {
                break;
            }
            chunks.insert(key);
        }
    }
    Ok((files, records))
}

/// Whether any chunk in `clear` still holds a populated slot on disk. The slot
/// index is `(cx & 31) + (cz & 31) * 32`, the same `ChunkPos` packing
/// `anvil_merge_region` walks, and the bitmask is the euclidean modulo
/// for a negative coordinate too.
fn anvil_region_clears_disk_slot(
    existing: Option<&[u8]>,
    clear: &HashSet<(i32, i32)>,
    path: &std::path::Path,
) -> Result<bool, String> {
    let Some(file) = existing else {
        return Ok(false);
    };
    for &(cx, cz) in clear {
        let slot = ((cx & 31) + (cz & 31) * 32) as usize;
        if anvil_region_run(file, slot, path)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Merge one region file (`entities/` or `poi/`): `updates` are re-encoded
/// records, `clear` are the chunks that hold no record any more, and every other
/// populated slot is copied through as its original sector run.
///
/// The clear half is `RegionFile.clear` in file form — the location entry goes
/// back to zero so nothing can read the old payload again, the timestamp entry
/// is stamped exactly as `clear` stamps it, and the payload's sectors are simply
/// not copied. A slot that is already empty keeps its timestamp: `clear` returns
/// before it writes anything when the offset is zero.
fn anvil_merge_region(
    path: &std::path::Path,
    updates: &HashMap<(i32, i32), AnvilChunkRecord>,
    clear: &HashSet<(i32, i32)>,
    timestamp: u32,
    existing: Option<&[u8]>,
) -> Result<(), String> {
    let (rx, rz) = anvil_region_coords(path)?;
    let mut locations = [0u8; ANVIL_SECTOR];
    let mut timestamps = [0u8; ANVIL_SECTOR];
    let mut body = Vec::new();
    let source_timestamps = existing.map(|file| &file[ANVIL_SECTOR..2 * ANVIL_SECTOR]);
    for slot in 0..1024usize {
        let cx = rx * 32 + (slot % 32) as i32;
        let cz = rz * 32 + (slot / 32) as i32;
        let pos = (cx, cz);
        if let Some(record) = updates.get(&pos) {
            anvil_write_region_record(
                &mut body,
                &mut locations,
                &mut timestamps,
                slot,
                record,
                path,
            )?;
            continue;
        }
        let Some(file) = existing else { continue };
        let Some((_offset, sectors, start)) = anvil_region_run(file, slot, path)? else {
            continue;
        };
        if clear.contains(&pos) {
            // `RegionFile.clear`: the offset is zeroed and the timestamp stamped;
            // the payload's sectors are dropped from the body entirely.
            timestamps[slot * 4..slot * 4 + 4].copy_from_slice(&timestamp.to_be_bytes());
            continue;
        }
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

/// Export-time knobs: which `DataVersion` the written world claims. Everything
/// else (section layout, palettes, region-file shape) stays the codec's own —
/// the option stamps a target version onto the schema this codec writes.
#[derive(Clone, Copy, Debug)]
struct AnvilExportOptions {
    /// The `DataVersion` integer stamped into `level.dat`, every chunk and every
    /// `SavedData` envelope this codec models.
    target_data_version: i32,
    /// Budgets the `data/<name>.dat` lanes are written under. The default is the
    /// legacy 256-document / 8 MiB-per-document anvil budget
    /// (`SavedDataLimits::ANVIL_IMPORT_COMPAT`); a heavily modded world passes
    /// `SavedDataLimits::MODDED`.
    saved_data_limits: AnvilSavedDataLimits,
}

impl Default for AnvilExportOptions {
    fn default() -> AnvilExportOptions {
        AnvilExportOptions {
            target_data_version: ANVIL_DATA_VERSION,
            saved_data_limits: anvil_saved_data_limits(),
        }
    }
}

/// Write a complete vanilla 1.21.1 world directory for the live world state:
/// `level.dat`, `playerdata/*.dat` per live player, `data/*.dat` for the SavedData
/// documents a mod or vanilla owns, then `region/r.<rx>.<rz>.mca` per dimension
/// that has overlay chunks (`DIM-1`/`DIM1` only when those dimensions have edits).
fn export_anvil_world(out_dir: &std::path::Path) -> Result<AnvilExportReport, String> {
    export_anvil_world_with_options(out_dir, &AnvilExportOptions::default())
}

/// `export_anvil_world` with an explicit `DataVersion` target, so a future
/// release can be written by re-stamping rather than by forking the codec.
///
/// Every chunk's block entities come from `snapshot_chunk_block_entities` — the
/// same snapshot `/save-all` writes: imported records, sign text, generated
/// spawners *and* every live container. Encoding only the imported half is what
/// leaves a chest a player has filled in the process heap and nowhere else.
/// Region files are merged, not replaced: a chunk the overlay has no edit for is
/// copied through as its original sector run, so aiming an export at a directory
/// that already holds a world never deletes the chunks already in it.
fn export_anvil_world_with_options(
    out_dir: &std::path::Path,
    options: &AnvilExportOptions,
) -> Result<AnvilExportReport, String> {
    let mut report = AnvilExportReport::default();
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let level_name = out_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("world");
    write_level_dat_path(
        &out_dir.join("level.dat"),
        &anvil_level_dat_from_state(level_name, options.target_data_version),
    )?;
    report.level_written = true;
    // The live players' inventories, ender chests, XP and respawn points: a world
    // directory without `playerdata/` hands every returning player an empty
    // inventory, however complete its terrain is.
    report.players_written = write_all_playerdata_dat(out_dir)?.0;
    // `data/*.dat` next to `level.dat`: one directory per dimension, each holding the
    // SavedData documents it carried, stamped to the release this export writes.
    anvil_write_saved_data(out_dir, options)?;
    let timestamp = anvil_region_timestamp();
    // Snapshot the overlay once: no `world()` borrow crosses a worldgen call.
    let snapshot: HashMap<DimChunkKey, HashMap<u32, u32>> = world().snapshot();
    let by_region = anvil_overlay_regions(&snapshot);
    // The same lock order the live save takes, so an export running beside an
    // autosave cannot interleave the fixed `.tmp` staging names.
    let _transaction = anvil_save_transaction_lock();
    for ((dim, rx, rz), chunks) in by_region {
        // A dimension this build never registered (an unloaded mod, a datapack
        // removed mid-session) can still hold overlay data. Skip it with a
        // diagnostic: no path exists for it in vanilla's tree, and panicking
        // here would cost every other dimension in the save.
        let Some(rel) = anvil_dim_region_dir(dim) else {
            eprintln!("[spine] dimension {dim:?} has no anvil region directory; skipping it");
            continue;
        };
        let region_dir = out_dir.join(rel);
        std::fs::create_dir_all(&region_dir)
            .map_err(|e| format!("cannot create {}: {e}", region_dir.display()))?;
        let mut updates: HashMap<(i32, i32), AnvilChunkRecord> = HashMap::new();
        for (cx, cz) in chunks {
            let overlay = snapshot.get(&(dim, cx, cz)).cloned().unwrap_or_default();
            let chunk = anvil_live_chunk(
                dim,
                cx,
                cz,
                options.target_data_version,
                &overlay,
                snapshot_chunk_block_entities(dim, cx, cz),
            );
            updates.insert(
                (cx, cz),
                AnvilChunkRecord {
                    timestamp,
                    compression: 2,
                    nbt: anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4),
                },
            );
            report.chunks_written += 1;
        }
        // Merge over the on-disk image. The exporter never decodes the untouched
        // slots it copies through, so the cost of an export tracks its own chunk
        // count; a file that cannot be read fails the export outright rather than
        // being replaced by a partial one.
        let region_path = region_dir.join(format!("r.{rx}.{rz}.mca"));
        let (existing, _on_disk) = read_region_file_selected(&region_path, &HashSet::new())?;
        update_region_file_raw_with_existing(&region_path, &updates, existing.as_deref())?;
        report.region_files += 1;
    }
    // Entity regions last, still under the transaction: a world whose terrain is
    // current and whose `entities/` tree is missing hands the next load no mobs at
    // all. The writer merges into whatever the target directory already holds.
    anvil_write_entity_regions(out_dir, options.target_data_version)?;
    // `poi/r.<rx>.<rz>.mca` after the entity tree, under the same transaction:
    // the village registry's beds, job sites and their remaining tickets are
    // what a vanilla server reads back instead of re-deriving them.
    let (poi_files, poi_records) =
        anvil_write_poi_regions(out_dir, options.target_data_version)?;
    report.poi_files = poi_files;
    report.poi_records = poi_records;
    drop(_transaction);
    // `data/scoreboard.dat` after the generic `SavedData` pass, which is told to
    // leave that document alone: the live board is the canonical form, so this is
    // the write that decides what the world's next load sees.
    anvil_write_scoreboard_dat(out_dir)?;
    Ok(report)
}

// ---------- the block entities generation creates ----------
//
// A generated chunk's `block_entities` list is not only the payloads worldgen
// authored content for (container items, a `LootTable` and its seed, a trial
// spawner's or vault's configuration): vanilla saves one record for **every**
// block whose `BlockEntityType.validBlocks` lists it, because placing the block
// created the entity. The measured native window is exactly that — one record at
// every such position, none at any other, each `id` equal to the block's own
// `blockEntityType` — and `snapshot_chunk_block_entities` alone sees only the
// authored half, which is why a freshly exported window carried no sculk sensor,
// bed or empty container record at all.
//
// Both halves of the rule are read from pinned artifacts, never from a list of
// block names: `assets/block_behaviour_facts_1211.json`'s `blockEntityType`
// column answers "does this block create one, and under which id" (through
// `block_entity_type_of`, the fact's existing owner), and
// `assets/block_entity_facts_1211.json`'s per-state `saveWithFullMetadata`
// payload answers which fields a freshly created entity saves.

/// The fields a freshly created block entity at `state` saves, without its
/// coordinates: the `BlockEntityType` id of the block plus everything the pinned
/// full-save payload carries. `None` for a block that creates no block entity.
///
/// The payload is `BlockEntity.saveWithFullMetadata`, which is what
/// `ChunkSerializer` writes for every block entity in a chunk: `saveAdditional`
/// plus the `x`/`y`/`z` and `id` this record fills from its own position and
/// type. It is the only place the defaults of a type that syncs nothing exist —
/// `sculk_sensor`'s `last_vibration_frequency` and idle `listener`,
/// `sculk_shrieker`'s `warning_level`, `sculk_catalyst`'s `cursors`, a chest's
/// empty `Items` — which is why the `getUpdateTag` column alone left those 53 M2
/// block entities saving nothing but `id` and their coordinates.
fn anvil_fresh_block_entity_fields(state: u32) -> Option<AnvilNbt> {
    let reg = breg()?;
    let id = block_entity_type_of(reg.name_of(state))?;
    // The pinned bytes are a nameless `TAG_Compound` root (`NbtIo.writeTag`), so
    // the codec's network reader is the one that decodes them.
    let payload = crate::block_registry::block_entity_facts()
        .and_then(|facts| facts.save_tag_for_state(state));
    let mut fields = match payload.map(|bytes| {
        let mut input = bytes;
        crate::nbt::read_network_nbt(&mut input)
    }) {
        Some(Ok(AnvilNbt::Compound(values))) => values,
        // A payload this codec cannot decode leaves the canonical `id`+coordinates
        // record below, which is the same shape vanilla loads when it has no saved
        // tag for the block.
        _ => Default::default(),
    };
    // `x`/`y`/`z` are the caller's, and `keepPacked` describes a source slot this
    // record is not being copied from.
    for key in ["id", "x", "y", "z", "keepPacked"] {
        fields.remove(&crate::nbt::NbtString::text(key));
    }
    anvil_put(&mut fields, "id", anvil_s(id));
    Some(AnvilNbt::Compound(fields))
}

/// Append the vanilla record for every block in `sections` that creates a block
/// entity and has none recorded yet.
///
/// A position an authored payload already owns — a staged container, an imported
/// tag, a live store — keeps that payload: the fresh record is the default, so it
/// must never overwrite state somebody else materialized.
fn anvil_append_fresh_block_entities(
    cx: i32,
    cz: i32,
    sections: &[AnvilSection],
    records: &mut Vec<AnvilNbt>,
) {
    let mut claimed: HashSet<(i32, i32, i32)> = records
        .iter()
        .filter_map(anvil_block_entity_pos)
        .collect();
    // One resolution per distinct state: a chunk's palette is small and the two
    // artifact lookups behind it are not.
    let mut by_state: HashMap<u32, Option<AnvilNbt>> = HashMap::new();
    let mut fresh: std::collections::BTreeMap<(i32, i32, i32), AnvilNbt> = Default::default();
    for section in sections {
        let base_y = i32::from(section.y) * 16;
        for (cell, &state) in section.blocks.iter().enumerate() {
            let resolved = by_state
                .entry(state)
                .or_insert_with(|| anvil_fresh_block_entity_fields(state));
            let Some(template) = resolved.as_ref() else {
                continue;
            };
            let pos = (
                cx * 16 + (cell & 15) as i32,
                base_y + (cell >> 8) as i32,
                cz * 16 + ((cell >> 4) & 15) as i32,
            );
            if claimed.contains(&pos) {
                continue;
            }
            let AnvilNbt::Compound(mut fields) = template.clone() else {
                continue;
            };
            anvil_put(&mut fields, "x", AnvilNbt::Int(pos.0));
            anvil_put(&mut fields, "y", AnvilNbt::Int(pos.1));
            anvil_put(&mut fields, "z", AnvilNbt::Int(pos.2));
            fresh.insert(pos, AnvilNbt::Compound(fields));
            claimed.insert(pos);
        }
    }
    records.extend(fresh.into_values());
}

// ---------- the ticks and payloads a generated window still owes ----------
//
// A generated chunk is not finished when its feature pass returns. `TreeFeature
// .updateLeaves` schedules a one-tick `LeavesBlock.updateShape` for the leaves its
// placement changed at a tree's edge (`tree::schedule_leaf_edge_fast`), and every
// structure-authored container, spawner, trial spawner and vault is *staged* as a
// payload (`worldgen::take_generation_payloads_for_dim`) rather than written. A
// native server has run those ticks and materialized those payloads by the time it
// saves, so its chunk carries the updated `distance` field and the authored block
// entity; a window serialized straight out of the generator carries neither — the
// M2 `*_leaves[distance=...]` delta and the missing authored block entities.
//
// The export drains both. The leaf half runs the live tick's own rule
// (`leaf_distance_update`, then the `LeavesBlock.updateShape` re-schedule
// `schedule_leaf_neighbors` performs) over the window's generated sections, which
// are held for the length of the drain so the chunk that gets serialized is the
// chunk the ticks ran on — native's own order: generate, tick, save. The
// block-entity half converts each staged payload into the record vanilla's
// `saveAdditional` writes and lands it at the position worldgen staged it.

/// One chunk's block cells per section index (`0` is `min_y`'s section): what a leaf
/// tick reads a neighbouring cell out of. The rows stay [`worldgen::TerrainSectionRows`],
/// so a chunk generated only to answer that read borrows the generator's cached section
/// instead of copying every one of its 16 KiB.
type AnvilLeafChunk = Vec<Option<worldgen::TerrainSectionRows>>;

/// The block cells one chunk outside the exported window answers, generated on the
/// dimension's own window.
///
/// A drained tick reads its six neighbours, so the leaves at a window edge look
/// into the next chunk. Native answers that read by loading it
/// (`Level.getBlockState` -> `getChunk(x, z, ChunkStatus.FULL, true)`), so the same
/// generation runs here; these chunks are read-only and never serialized.
fn anvil_leaf_border_chunk(dim: DimId, cx: i32, cz: i32) -> AnvilLeafChunk {
    let min_y = worldgen::min_y_dim(dim);
    (0..worldgen::height_dim(dim) / 16)
        .map(|sec| {
            worldgen::terrain_section_dim(dim, cx, min_y + sec * 16, cz, crate::feature::populate)
        })
        .collect()
}

/// One exported window held while its scheduled leaf ticks run: the window's own
/// generated sections, the cells outside it a neighbour read reaches, and the writes
/// the drain lands on top.
struct AnvilWindowLeafState {
    dim: DimId,
    /// `(ox, oz, n)`: the chunk window this export writes.
    window: (i32, i32, i32),
    min_y: i32,
    height: i32,
    /// The window's generated sections, keyed by chunk.
    sections: std::collections::BTreeMap<(i32, i32), Vec<AnvilSection>>,
    /// Chunks outside the window, generated only to answer a neighbour read.
    border: HashMap<(i32, i32), AnvilLeafChunk>,
    /// The cells the drain rewrote, applied over the generated section.
    writes: HashMap<(i32, i32, i32), u32>,
}

impl AnvilWindowLeafState {
    fn new(
        dim: DimId,
        window: (i32, i32, i32),
        sections: std::collections::BTreeMap<(i32, i32), Vec<AnvilSection>>,
    ) -> Self {
        Self {
            dim,
            window,
            min_y: worldgen::min_y_dim(dim),
            height: worldgen::height_dim(dim),
            sections,
            border: HashMap::new(),
            writes: HashMap::new(),
        }
    }

    /// Does this window write the chunk a cell belongs to? A tick scheduled for any
    /// other chunk never runs: native's scheduled-tick queue skips unloaded chunks,
    /// and a capture keeps only the planned window.
    fn owns(&self, x: i32, z: i32) -> bool {
        let (ox, oz, n) = self.window;
        (ox..ox + n).contains(&(x >> 4)) && (oz..oz + n).contains(&(z >> 4))
    }

    /// The state at one cell, or `None` outside the dimension's build height, where
    /// `Level.getBlockState` answers void air — a state no leaf reads as a source.
    fn state_at(&mut self, x: i32, y: i32, z: i32) -> Option<u32> {
        if let Some(&state) = self.writes.get(&(x, y, z)) {
            return Some(state);
        }
        let offset = y.checked_sub(self.min_y)?;
        if offset < 0 || offset >= self.height {
            return None;
        }
        let cell = (((offset & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize;
        let index = (offset >> 4) as usize;
        let key = (x >> 4, z >> 4);
        if let Some(sections) = self.sections.get(&key) {
            return sections.get(index).map(|section| section.blocks[cell]);
        }
        let dim = self.dim;
        self.border
            .entry(key)
            .or_insert_with(|| anvil_leaf_border_chunk(dim, key.0, key.1))
            .get(index)
            .and_then(|cells| cells.as_ref())
            .map(|cells| cells[cell])
    }

    /// Land every drained write in the section it belongs to, so the serialized chunk
    /// is the generated one plus the ticks that fired on it.
    fn apply_writes(&mut self) {
        for (&(x, y, z), &state) in &self.writes {
            let Some(offset) = y.checked_sub(self.min_y) else {
                continue;
            };
            let Some(sections) = self.sections.get_mut(&(x >> 4, z >> 4)) else {
                continue;
            };
            let Some(section) = sections.get_mut((offset >> 4) as usize) else {
                continue;
            };
            let cell = (((offset & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize;
            section.blocks[cell] = state;
        }
    }
}

/// What the leaf drain did, so the export reports it instead of approximating
/// quietly: a cascade that hits the round bound and ticks this window cannot run are
/// both facts worth seeing.
#[derive(Default)]
struct AnvilLeafDrain {
    /// Ticks that fired: the cell was still a leaf of the scheduled block.
    ticks: usize,
    /// Distance writes that changed a leaf.
    writes: usize,
    /// Tick rounds the cascade took; one round is one game tick.
    rounds: usize,
    /// Ticks scheduled for a chunk this window does not write.
    outside: usize,
    /// Ticks the drain's own border generation scheduled, which no window chunk owns.
    border: usize,
    /// Ticks the cascade still held when the round bound ran out.
    unfinished: usize,
}

/// Vanilla's leaf cascade is one tick per step: a `LeavesBlock` whose `distance`
/// changed re-schedules its leaf neighbours, which fire on the next tick. Each round
/// here is one game tick, and a generated leaf's distance only ever falls, so the
/// cascade cannot outlast the field's own 1..=7 range.
const ANVIL_LEAF_TICK_ROUNDS: usize = 7;

/// Drain the scheduled `LeavesBlock` ticks worldgen queued for this window into the
/// window's own block states.
fn anvil_drain_leaf_ticks(
    state: &mut AnvilWindowLeafState,
    reg: &crate::block_registry::BReg,
    pending: Vec<worldgen::GeneratedTick>,
) -> AnvilLeafDrain {
    // A cell outside the build height is void air to vanilla: no `distance` property
    // and not a log, so `leaf_distance_update` reads it as the 7 floor.
    let air = reg.state_of("minecraft:air", None);
    let mut drain = AnvilLeafDrain::default();
    let mut pending = pending;
    let mut scheduled: HashSet<(i32, i32, i32)> = HashSet::new();
    for round in 0..ANVIL_LEAF_TICK_ROUNDS {
        if pending.is_empty() {
            break;
        }
        drain.rounds = round + 1;
        let mut next: Vec<worldgen::GeneratedTick> = Vec::new();
        // One round is one tick, so the dedup set is per round: a position re-armed on
        // a later tick must still run.
        scheduled.clear();
        for (pos, block) in std::mem::take(&mut pending) {
            let (x, y, z) = pos;
            if !state.owns(x, z) {
                drain.outside += 1;
                continue;
            }
            // The scheduled tick holds a `Block` identity, not a state: replacing the
            // block cancels the callback, exactly as the live pass checks it.
            let Some(current) = state.state_at(x, y, z) else {
                continue;
            };
            if leaf_block(reg, current) != Some(block) {
                continue;
            }
            drain.ticks += 1;
            let neighbors: [u32; 6] = std::array::from_fn(|i| {
                let (dx, dy, dz) = LEAF_NEIGHBORS[i];
                state.state_at(x + dx, y + dy, z + dz).unwrap_or(air)
            });
            let updated = leaf_distance_update(reg, current, neighbors);
            if updated == current {
                continue;
            }
            state.writes.insert(pos, updated);
            drain.writes += 1;
            // `LeavesBlock.updateShape`, the neighbour half: the leaf whose distance
            // changed re-schedules its own leaf neighbours for the next tick.
            let distance = reg.distance_from_log(updated).unwrap_or(7) + 1;
            for (dx, dy, dz) in LEAF_NEIGHBORS {
                let neighbor = (x + dx, y + dy, z + dz);
                if !state.owns(neighbor.0, neighbor.2) {
                    continue;
                }
                let Some(neighbor_state) = state.state_at(neighbor.0, neighbor.1, neighbor.2) else {
                    continue;
                };
                let Some(neighbor_block) = leaf_block(reg, neighbor_state) else {
                    continue;
                };
                // The live pass' own guard: a neighbour already at distance 1 under a
                // distance-1 leaf has nothing to update.
                let at_floor = reg.get_prop(neighbor_state, "distance").as_deref() == Some("1");
                if distance == 1 && at_floor {
                    continue;
                }
                if scheduled.insert(neighbor) {
                    next.push((neighbor, neighbor_block));
                }
            }
        }
        pending = next;
    }
    drain.unfinished = pending.len();
    drain
}

/// One cell of an exported section list, or `None` outside its window.
fn anvil_exported_state(
    sections: &[AnvilSection],
    min_y: i32,
    pos: (i32, i32, i32),
) -> Option<u32> {
    let offset = pos.1.checked_sub(min_y)?;
    if offset < 0 {
        return None;
    }
    let cell = (((offset & 15) << 8) | ((pos.2 & 15) << 4) | (pos.0 & 15)) as usize;
    sections
        .get((offset >> 4) as usize)
        .map(|section| section.blocks[cell])
}

/// The `id`+coordinates fields vanilla saves for a block entity, ready for more.
fn anvil_block_entity_record(
    id: &str,
    pos: (i32, i32, i32),
) -> std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt> {
    let mut fields = std::collections::BTreeMap::new();
    anvil_put(&mut fields, "id", anvil_s(id));
    anvil_put(&mut fields, "x", AnvilNbt::Int(pos.0));
    anvil_put(&mut fields, "y", AnvilNbt::Int(pos.1));
    anvil_put(&mut fields, "z", AnvilNbt::Int(pos.2));
    fields
}

/// The `id` a container block at `pos` saves: the block's own registry name while the
/// crate's container kinds still own it there (`minecraft:dispenser`,
/// `minecraft:trapped_chest`). `None` once the block is no longer a container — the
/// payload then describes a block this chunk does not hold.
fn anvil_authored_container_id(
    sections: &[AnvilSection],
    min_y: i32,
    pos: (i32, i32, i32),
) -> Option<String> {
    let state = anvil_exported_state(sections, min_y, pos)?;
    let name = breg()?.name_of(state);
    crate::generation_payload::ContainerKind::for_block(name).map(|_| name.to_string())
}

/// The `BlockEntityType` id the block at `pos` saves, read from the pinned behaviour
/// facts — the same owner `anvil_fresh_block_entity_fields` asks.
fn anvil_exported_block_entity_id(
    sections: &[AnvilSection],
    min_y: i32,
    pos: (i32, i32, i32),
) -> Option<&'static str> {
    let state = anvil_exported_state(sections, min_y, pos)?;
    block_entity_type_of(breg()?.name_of(state))
}

/// `RandomizableContainer.saveLootTable` (`bqz.c_`) and the copy a brushable carries for
/// itself (`dql.d(ub)`): `LootTableSeed` is written only for a non-zero draw, because a
/// zero seed is vanilla's "roll on first open" and the absent key is the same statement.
fn anvil_put_loot_seed(
    fields: &mut std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
    loot_seed: Option<i64>,
) {
    if let Some(seed) = loot_seed.filter(|seed| *seed != 0) {
        anvil_put(fields, "LootTableSeed", AnvilNbt::Long(seed));
    }
}

/// Merge the template record a payload carries into the record being authored.
///
/// The payload's `record` holds exactly the keys its own fields do not model — a
/// furnace's `BurnTime`/`CookTime`/`CookTimeTotal`/`RecipesUsed`, a decorated pot's
/// `sherds` — so the merge is the insert of what the export would otherwise drop, in the
/// tag types the template stored (a furnace's clock is a `short`, not an `int`).
fn anvil_merge_saved_record(
    fields: &mut std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
    record: Option<&Vec<u8>>,
) {
    let Some(bytes) = record else {
        return;
    };
    let Ok((_, AnvilNbt::Compound(saved))) = crate::nbt::read_named(bytes) else {
        return;
    };
    for (key, value) in saved {
        fields.insert(key, value);
    }
}

/// The record one staged generation payload authors at `pos`, or `None` when the
/// payload is not block-entity state.
///
/// The shapes are vanilla's own `saveAdditional` for each type; which block owns the
/// record is read back from the exported section rather than from a list of names.
fn anvil_authored_block_entity(
    sections: &[AnvilSection],
    min_y: i32,
    pos: (i32, i32, i32),
    payload: &crate::generation_payload::GenerationPayload,
) -> Option<AnvilNbt> {
    use crate::generation_payload::GenerationPayload;
    let (x, y, z) = pos;
    match payload {
        // `RandomizableContainerBlockEntity.saveAdditional`: the table stays until the
        // container is first opened, with the seed that drives its roll.
        GenerationPayload::LootContainer {
            loot_table,
            loot_seed,
            record,
            ..
        } => {
            let id = anvil_authored_container_id(sections, min_y, pos)?;
            let mut fields = anvil_block_entity_record(&id, pos);
            anvil_merge_saved_record(&mut fields, record.as_ref());
            anvil_put(&mut fields, "LootTable", anvil_s(loot_table));
            anvil_put_loot_seed(&mut fields, *loot_seed);
            Some(AnvilNbt::Compound(fields))
        }
        // The template's authored contents: `Items` in slot order, through the same
        // encoder every live container save uses, plus the record's own non-item keys
        // (a furnace's clock and `RecipesUsed`).
        GenerationPayload::Container { slots, record, .. } => {
            let id = anvil_authored_container_id(sections, min_y, pos)?;
            let mut fields = anvil_block_entity_record(&id, pos);
            anvil_merge_saved_record(&mut fields, record.as_ref());
            let stacks: HashMap<i16, Stack> = slots
                .iter()
                .map(|&(slot, item, count)| (slot, (item, count, Vec::new())))
                .collect();
            anvil_put(&mut fields, "Items", stacks_to_items_nbt(&stacks));
            Some(AnvilNbt::Compound(fields))
        }
        // `BrushableBlockEntity.saveAdditional` (`dql.b`) writes the table it holds and,
        // only when it holds none, the buried `item`; a suspicious sand/gravel the ocean
        // ruins and trail ruins bury is exactly the table case.
        GenerationPayload::Brushable {
            loot_table,
            loot_seed,
        } => {
            let state = anvil_exported_state(sections, min_y, pos)?;
            let id = block_entity_type_of(breg()?.name_of(state))?;
            let mut fields = anvil_block_entity_record(id, pos);
            anvil_put(&mut fields, "LootTable", anvil_s(loot_table));
            anvil_put_loot_seed(&mut fields, *loot_seed);
            Some(AnvilNbt::Compound(fields))
        }
        // A configured spawner is the record the live store already saves.
        GenerationPayload::Spawner => Some(crate::generated_content::spawner_nbt(pos)),
        GenerationPayload::SpawnerEntity(entity) => {
            Some(crate::generated_content::spawner_nbt_for(pos, entity))
        }
        // A trial spawner or a vault carries its whole configuration as the template's
        // verbatim compound, so those bytes are the authored state native loads and
        // saves back; only the position is this chunk's.
        GenerationPayload::BlockEntityNbt(bytes) => {
            let Ok((_, AnvilNbt::Compound(mut fields))) = crate::nbt::read_named(bytes) else {
                return None;
            };
            for key in ["x", "y", "z"] {
                fields.remove(&crate::nbt::NbtString::text(key));
            }
            // An authored compound names its own type; the block's own
            // `BlockEntityType` answers for one that does not.
            let names_itself = fields.contains_key(&crate::nbt::NbtString::text("id"));
            let fallback = if names_itself {
                None
            } else {
                anvil_exported_block_entity_id(sections, min_y, pos)
            };
            if let Some(id) = fallback {
                anvil_put(&mut fields, "id", anvil_s(id));
            }
            anvil_put(&mut fields, "x", AnvilNbt::Int(x));
            anvil_put(&mut fields, "y", AnvilNbt::Int(y));
            anvil_put(&mut fields, "z", AnvilNbt::Int(z));
            Some(AnvilNbt::Compound(fields))
        }
        // A template sign's four front lines. The record's own shape stays the pinned
        // `getUpdateTag` payload a fresh sign saves — the same
        // `front_text`/`back_text`/`is_waxed` triple `saveAdditional` writes — so only
        // the authored messages replace its defaults.
        GenerationPayload::Sign(lines) => {
            let state = anvil_exported_state(sections, min_y, pos)?;
            let AnvilNbt::Compound(mut fields) = anvil_fresh_block_entity_fields(state)? else {
                return None;
            };
            let side = anvil_sign_side(lines, true, "", false);
            let messages = side.get("messages").cloned()?;
            match fields.get_mut(&crate::nbt::NbtString::text("front_text")) {
                Some(AnvilNbt::Compound(front)) => anvil_put(front, "messages", messages),
                _ => return None,
            }
            anvil_put(&mut fields, "x", AnvilNbt::Int(x));
            anvil_put(&mut fields, "y", AnvilNbt::Int(y));
            anvil_put(&mut fields, "z", AnvilNbt::Int(z));
            Some(AnvilNbt::Compound(fields))
        }
        // Not block-entity state: a living entity, a hanging frame and a chest minecart
        // describe something other than this chunk's `block_entities` list.
        GenerationPayload::Entity { .. }
        | GenerationPayload::ItemFrame { .. }
        | GenerationPayload::ChestMinecart { .. } => None,
    }
}

/// What a window export drained before it serialized the window.
struct AnvilWindowDrain {
    leaf: AnvilLeafDrain,
    /// The authored block-entity records this window writes, keyed by chunk.
    authored: HashMap<(i32, i32), Vec<AnvilNbt>>,
    /// Staged payloads for a position this window does not write.
    payloads_outside: usize,
}

/// Drain the ticks and payloads worldgen staged while this window's chunks were
/// generated.
///
/// Authored generation payloads (loot containers, spawners, trial spawners, vaults,
/// brushables, and the template records banners/brewing stands/comparators carry) are
/// always landed into the exported `block_entities`. Scheduled leaf distance
/// ticks are always drained from the queue so nothing leaks into a later export,
/// but are only executed into `section.blocks` when `MEGU_EXPORT_DRAIN_LEAF_TICKS`
/// is set: native 1.21.1 saves freshly generated `InhabitedTime: 0` chunks with
/// those `LeavesBlock` ticks still pending in `block_ticks`, not yet applied to
/// the section palette.
fn anvil_window_drain(
    dim: DimId,
    window: (i32, i32, i32),
    sections: &mut std::collections::BTreeMap<(i32, i32), Vec<AnvilSection>>,
) -> AnvilWindowDrain {
    let mut state = AnvilWindowLeafState::new(dim, window, std::mem::take(sections));
    let ticks = worldgen::take_generated_leaf_ticks();
    let mut staged = worldgen::take_generation_payloads_for_dim(dim);
    let mut leaf = AnvilLeafDrain::default();
    if std::env::var_os("MEGU_EXPORT_DRAIN_LEAF_TICKS").is_some() {
        if let Some(reg) = crate::block_registry::breg() {
            leaf = anvil_drain_leaf_ticks(&mut state, reg, ticks);
        } else {
            // Without the registry no leaf state resolves and no tick can run. Drain them
            // anyway so a later export in this process does not inherit the backlog.
            leaf.outside = ticks.len();
        }
        state.apply_writes();
        // Answering a neighbour read generated a border chunk, and generation stages that
        // chunk's own effects: drain them too so both queues end empty. They belong to a
        // chunk this capture drops, so they are counted, not run.
        leaf.border = worldgen::take_generated_leaf_ticks().len();
        staged.extend(worldgen::take_generation_payloads_for_dim(dim));
    }
    let min_y = worldgen::min_y_dim(dim);
    let mut authored: HashMap<(i32, i32), Vec<AnvilNbt>> = HashMap::new();
    let mut payloads_outside = 0;
    for (pos, payload) in &staged {
        let key = (pos.0 >> 4, pos.2 >> 4);
        let Some(chunk_sections) = state.sections.get(&key) else {
            payloads_outside += 1;
            continue;
        };
        if let Some(record) = anvil_authored_block_entity(chunk_sections, min_y, *pos, payload) {
            authored.entry(key).or_default().push(record);
        }
    }
    *sections = state.sections;
    AnvilWindowDrain {
        leaf,
        authored,
        payloads_outside,
    }
}

/// A block-entity record's own `x`/`y`/`z`: the position the codec files it under.
fn anvil_block_entity_pos(record: &AnvilNbt) -> Option<(i32, i32, i32)> {
    Some((
        anvil_i32(record, "x")?,
        anvil_i32(record, "y")?,
        anvil_i32(record, "z")?,
    ))
}

/// Land this window's authored block-entity records in one chunk's list.
///
/// A staged payload is what worldgen authored for that position, so it shadows the
/// record the snapshot would write there and keeps the fresh default off the same
/// position — the precedence a staged container's `LootTable` needs.
fn anvil_merge_authored_block_entities(authored: &[AnvilNbt], records: &mut Vec<AnvilNbt>) {
    for record in authored {
        let Some(pos) = anvil_block_entity_pos(record) else {
            continue;
        };
        records.retain(|existing| anvil_block_entity_pos(existing) != Some(pos));
        records.push(record.clone());
    }
}

/// Deterministic `(dz, dx)` chunk enumeration for an `n x n` export window
/// `[ox..ox+n) x [oz..oz+n)`. Kept independent of `.mca` region boundaries
/// (`div_euclid(32)`) so generation order never shifts when a window straddles
/// `cx = -1 | 0` or `cz = -1 | 0`.
fn anvil_window_chunks(ox: i32, oz: i32, n: i32) -> Vec<(i32, i32)> {
    let cap = usize::try_from(n).map_or(0, |s| s.saturating_mul(s));
    let mut chunks = Vec::with_capacity(cap);
    for dz in 0..n {
        for dx in 0..n {
            chunks.push((ox + dx, oz + dz));
        }
    }
    chunks
}

/// Generate and export an explicit `n x n` chunk window (`[ox..ox+n) x [oz..oz+n)`)
/// in `dim` into a vanilla Anvil world directory (`level.dat` + region `.mca`),
/// merging into any existing region files at `out_dir` so multi-window captures
/// (e.g. M2 worldgen parity proof) accumulate cleanly in one world directory.
///
/// The window is generated in full before anything is serialized, because a chunk's
/// feature pass is what queues the leaf ticks and stages the authored block-entity
/// payloads `anvil_window_drain` then drains: a captured chunk is the generated one
/// after its queued ticks ran and its payloads materialized, exactly as a native
/// server saves it.
fn export_anvil_world_window(
    out_dir: &std::path::Path,
    dim: DimId,
    ox: i32,
    oz: i32,
    n: i32,
) -> Result<AnvilExportReport, String> {
    if n <= 0 {
        return Err(format!("window size must be positive, got {n}"));
    }
    let Some(rel) = anvil_dim_region_dir(dim) else {
        return Err(format!("dimension {dim:?} has no anvil region directory"));
    };
    let mut report = AnvilExportReport::default();
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let level_name = out_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("world");
    write_level_dat_path(
        &out_dir.join("level.dat"),
        &anvil_level_dat_from_state(level_name, ANVIL_DATA_VERSION),
    )?;
    report.level_written = true;
    let region_dir = out_dir.join(rel);
    std::fs::create_dir_all(&region_dir)
        .map_err(|e| format!("cannot create {}: {e}", region_dir.display()))?;
    let window_chunks = anvil_window_chunks(ox, oz, n);
    let timestamp = anvil_region_timestamp();
    let empty_overlay: HashMap<u32, u32> = HashMap::new();
    let _transaction = anvil_save_transaction_lock();
    // Populate the whole request box under vanilla's population discipline before
    // extracting sections, then iterate in deterministic `(dz, dx)` order rather
    // than grouping by `.mca` region first (which split windows straddling
    // region boundaries such as `cx = -1 | 0` and shifted cross-chunk tree order).
    if let Ok(order_path) = std::env::var("MEGU_POP_ORDER") {
        let text = std::fs::read_to_string(&order_path)
            .map_err(|e| format!("cannot read MEGU_POP_ORDER {order_path}: {e}"))?;
        let allow_extra = match std::env::var("MEGU_POP_ORDER_SCOPE").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("exact") => false,
            Ok("recorded") => true,
            Ok(other) => {
                return Err(format!(
                    "invalid MEGU_POP_ORDER_SCOPE {other:?}; expected exact or recorded"
                ));
            }
            Err(std::env::VarError::NotUnicode(other)) => {
                return Err(format!(
                    "invalid MEGU_POP_ORDER_SCOPE {other:?}; expected exact or recorded"
                ));
            }
        };
        let plan = worldgen::parse_population_order(&text, ox, oz, n, allow_extra)?;
        worldgen::with_gen_dim(dim, |g| {
            g.populate_plan(plan, crate::feature::populate, worldgen::PopulateMode::Parallel);
        });
    } else {
        worldgen::with_gen_dim(dim, |g| {
            for &(cx, cz) in &window_chunks {
                g.populate_request_box(cx, cz, cx, cz, crate::feature::populate, worldgen::PopulateMode::Parallel);
            }
        });
    }
    // Every window chunk's sections, generated first and serialized below: the drain
    // between the two passes reads and rewrites exactly the sections that get
    // written, so a chunk is never exported from a state its ticks did not see.
    let mut generated: std::collections::BTreeMap<(i32, i32), Vec<AnvilSection>> =
        std::collections::BTreeMap::new();
    for &(cx, cz) in &window_chunks {
        generated.insert((cx, cz), anvil_export_sections(dim, cx, cz, &empty_overlay));
    }
    let drain = anvil_window_drain(dim, (ox, oz, n), &mut generated);
    if drain.leaf.ticks > 0
        || drain.leaf.outside > 0
        || drain.leaf.unfinished > 0
        || drain.leaf.writes > 0
    {
        eprintln!(
            "anvil: window leaf drain: {} tick(s) over {} round(s) -> {} distance write(s), \
             {} outside the window, {} from border generation, {} unfinished",
            drain.leaf.ticks,
            drain.leaf.rounds,
            drain.leaf.writes,
            drain.leaf.outside,
            drain.leaf.border,
            drain.leaf.unfinished
        );
    }
    if !drain.authored.is_empty() || drain.payloads_outside > 0 {
        eprintln!(
            "anvil: window payload drain: {} authored block entity record(s), \
             {} payload(s) outside the window",
            drain.authored.values().map(Vec::len).sum::<usize>(),
            drain.payloads_outside
        );
    }
    let mut by_region: std::collections::BTreeMap<(i32, i32), Vec<(i32, i32)>> =
        std::collections::BTreeMap::new();
    for (cx, cz) in window_chunks {
        by_region
            .entry((cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .push((cx, cz));
    }
    for ((rx, rz), chunks) in by_region {
        let mut updates: HashMap<(i32, i32), AnvilChunkRecord> = HashMap::new();
        for (cx, cz) in chunks {
            let Some(sections) = generated.remove(&(cx, cz)) else {
                // Unreachable: the generation pass above covers exactly this window.
                eprintln!("anvil: window chunk ({cx},{cz}) was never generated; skipping it");
                continue;
            };
            let mut block_entities = snapshot_chunk_block_entities(dim, cx, cz);
            // A staged payload is authored state for its position: it replaces the
            // snapshot's record there and keeps the fresh default off that position.
            if let Some(authored) = drain.authored.get(&(cx, cz)) {
                anvil_merge_authored_block_entities(authored, &mut block_entities);
            }
            // The authored payloads above are only half of a generated chunk's
            // records: every other block that creates a block entity carries the
            // fresh vanilla one, which nothing in this build materializes.
            anvil_append_fresh_block_entities(cx, cz, &sections, &mut block_entities);
            let chunk = AnvilChunk {
                cx,
                cz,
                data_version: ANVIL_DATA_VERSION,
                status: "minecraft:full".to_string(),
                sections,
                block_entities,
                unknown_states: 0,
                dropped_sections: 0,
            };
            updates.insert(
                (cx, cz),
                AnvilChunkRecord {
                    timestamp,
                    compression: 2,
                    nbt: anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4),
                },
            );
            report.chunks_written += 1;
        }
        let region_path = region_dir.join(format!("r.{rx}.{rz}.mca"));
        let (existing, _on_disk) = read_region_file_selected(&region_path, &HashSet::new())?;
        update_region_file_raw_with_existing(&region_path, &updates, existing.as_deref())?;
        report.region_files += 1;
    }
    Ok(report)
}

// ---------- live persistence bridge ----------
//
// `--import-anvil`/`--export-anvil` are one-shot helpers; this bridge aims the
// same codec at a directory the running server owns. `live_anvil_load_dir`
// opens it at startup (or stamps a fresh world into an empty one) and
// `live_anvil_save_dir` is the autosave target: `level.dat` rotates to
// `level.dat_old` exactly as vanilla rotates it, every `.mca` write is staged
// in its own directory and renamed over the live file so a crash never leaves
// a half-written region, and region files merge with the on-disk contents so
// chunks with no edits are never rewritten — or lost.

/// `MEGU_ANVIL_WORLD_DIR`: when set to a non-empty path the runtime treats
/// it as the live world store — loaded at startup, flushed on every autosave.
fn anvil_world_dir_from_env() -> Option<std::path::PathBuf> {
    let raw = std::env::var("MEGU_ANVIL_WORLD_DIR").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(trimmed))
    }
}

/// The tombstone hook and the storage-mode reading the Anvil fixtures drive.
/// Nothing in production reads either: a kill lane would report through the
/// tombstone hook, and the storage mode is only observable through the
/// `MEGU_ANVIL_WORLD_DIR` parse the live loader already acts on.
#[cfg(all(test, megu_vanilla_data))]
mod anvil_vanilla_data_test_support {
    use super::*;

    /// Whether native Anvil storage is armed for this run.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum AnvilStorageMode {
        /// No `MEGU_ANVIL_WORLD_DIR`: saves stay on the v2 overlay files.
        Disabled,
        /// A world directory is configured: load it at startup, flush to it on
        /// every save.
        Live,
    }

    /// The storage mode the environment selects.
    pub(super) fn anvil_storage_mode() -> AnvilStorageMode {
        if anvil_world_dir_from_env().is_some() {
            AnvilStorageMode::Live
        } else {
            AnvilStorageMode::Disabled
        }
    }

    /// Retire one imported entity: its `ANVIL_ENTITIES` record is skipped by
    /// every later export instead of being written back as a resurrected mob.
    ///
    /// A death that reaches this store is authoritative, so it is also the hook
    /// a kill path calls; the spawn ledger is the second, self-deriving signal
    /// for the deaths nobody reports. The tombstone fixtures are its only caller
    /// until a kill lane reports here.
    pub(super) fn anvil_record_entity_death(uuid: [u8; 16]) {
        /// Bound on retained tombstones, for the same reason as the record cap.
        const ANVIL_MAX_ENTITY_TOMBSTONES: usize = 65_536;
        let mut tombstones = anvil_lock(anvil_entity_tombstones());
        if tombstones.len() >= ANVIL_MAX_ENTITY_TOMBSTONES || tombstones.contains(&uuid) {
            return;
        }
        tombstones.insert(uuid);
    }
}

/// What `live_anvil_load_dir` did with a world directory.
///
/// The record *is* the report: `live_anvil_load_if_armed` logs it as `{summary:?}`
/// and the tests assert on the individual counts, so the renderer is written out
/// rather than derived — a derived impl is invisible to dead-code analysis, which
/// would read every one of these fields as write-only.
#[derive(Clone, Default)]
struct AnvilLoadSummary {
    /// The directory held no Anvil data: a fresh `level.dat` was stamped into
    /// it so even a crash before the first autosave leaves a valid world.
    initialized: bool,
    /// `level.dat` existed and parsed.
    level_loaded: bool,
    region_files: usize,
    chunks_loaded: usize,
    /// Chunks that failed to decode, in words — the rest still loaded.
    chunk_errors: Vec<String>,
    /// Chunks whose `DataVersion` sits outside the readable schema range.
    unsupported_chunks: usize,
    /// Section entries dropped for carrying no `Y` index at all.
    dropped_sections: usize,
    /// `playerdata/*.dat` records restored into `saved_players`.
    players_loaded: usize,
    /// POI records `poi/r.<rx>.<rz>.mca` handed to the village registry.
    poi_records: usize,
}

impl std::fmt::Debug for AnvilLoadSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnvilLoadSummary")
            .field("initialized", &self.initialized)
            .field("level_loaded", &self.level_loaded)
            .field("region_files", &self.region_files)
            .field("chunks_loaded", &self.chunks_loaded)
            .field("chunk_errors", &self.chunk_errors)
            .field("unsupported_chunks", &self.unsupported_chunks)
            .field("dropped_sections", &self.dropped_sections)
            .field("players_loaded", &self.players_loaded)
            .field("poi_records", &self.poi_records)
            .finish()
    }
}

/// What `live_anvil_save_dir` wrote.
#[derive(Clone, Debug, Default)]
struct AnvilSaveSummary {
    level_written: bool,
    /// A prior `level.dat` was rotated to `level.dat_old` before the new one
    /// took the live name — vanilla's crash-recovery backup.
    backup_rotated: bool,
    region_files: usize,
    chunks_written: usize,
    /// Dirty chunks and playerdata records whose serialized payload matched
    /// `anvil_persisted_hashes`/`anvil_playerdata_hashes` exactly: no zlib
    /// re-encode, no sector rewrite, no `.tmp` staging — the whole point of
    /// the content-hash skip.
    skipped_unchanged_writes: usize,
    /// Total `.mca` bytes committed through `anvil_atomic_write` this save.
    region_bytes_written: u64,
    /// `playerdata/<uuid>.dat` files written under the world directory.
    players_written: usize,
    /// `poi/r.<rx>.<rz>.mca` files written and the POI records they carried.
    poi_files: usize,
    poi_records: usize,
}

/// Does `dir` hold anything shaped like an Anvil world — a `level.dat` or at
/// least one `.mca` in any of the three vanilla region directories.
fn anvil_dir_has_data(dir: &std::path::Path) -> bool {
    if dir.join("level.dat").is_file() {
        return true;
    }
    let has_mca = |dir: &std::path::Path| {
        std::fs::read_dir(dir).is_ok_and(|mut entries| {
            entries.any(|e| e.is_ok_and(|e| e.path().extension().is_some_and(|x| x == "mca")))
        })
    };
    ["region", "DIM-1/region", "DIM1/region"]
        .iter()
        .any(|rel| has_mca(&dir.join(rel)))
        || {
            let mut ignored = Vec::new();
            anvil_custom_dim_leaf_dirs(dir, "region", &mut ignored)
                .iter()
                .any(|(_, region_dir)| has_mca(region_dir))
        }
}

/// `level.dat` with vanilla's own rotation: the new contents are staged as
/// `level.dat_new` (fsynced), any existing `level.dat` becomes `level.dat_old`,
/// then the staged file takes the live name. A crash at any step leaves a
/// complete file under one of the three names; a failed final rename tries to
/// put the previous file back. Returns whether a backup was rotated.
fn write_level_dat_rotating(path: &std::path::Path, level: &AnvilLevelDat) -> Result<bool, String> {
    let _transaction = anvil_save_transaction_lock();
    let bytes = write_level_dat(level)?;
    let mut new_name = path.as_os_str().to_owned();
    new_name.push("_new");
    let staged = std::path::PathBuf::from(new_name);
    {
        let mut f = std::fs::File::create(&staged)
            .map_err(|e| format!("cannot create {}: {e}", staged.display()))?;
        if let Err(e) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
            drop(f);
            anvil_discard_staged(&staged);
            return Err(format!("cannot write {}: {e}", staged.display()));
        }
    }
    let mut old_name = path.as_os_str().to_owned();
    old_name.push("_old");
    let backup = std::path::PathBuf::from(old_name);
    let mut rotated = false;
    if path.exists() {
        std::fs::rename(path, &backup).map_err(|e| {
            anvil_discard_staged(&staged);
            format!(
                "cannot rotate {} to {}: {e}",
                path.display(),
                backup.display()
            )
        })?;
        rotated = true;
    }
    match std::fs::rename(&staged, path) {
        Ok(()) => {
            anvil_sync_parent_dir(path);
            Ok(rotated)
        }
        Err(e) => {
            anvil_discard_staged(&staged);
            // The rotation already moved the old file aside; put it back so a
            // failed save leaves the world it found rather than none at all. A
            // rollback that fails as well is reported, never swallowed: that
            // leaves the only copy of `level.dat` under `level.dat_old`.
            let rollback = if rotated {
                std::fs::rename(&backup, path).err()
            } else {
                None
            };
            if let Some(rollback) = rollback {
                let message = format!(
                    "cannot rename {} over {}: {e}; rollback of {} failed too: {rollback}",
                    staged.display(),
                    path.display(),
                    backup.display()
                );
                eprintln!("anvil: {message}");
                return Err(message);
            }
            Err(format!(
                "cannot rename {} over {}: {e}",
                staged.display(),
                path.display()
            ))
        }
    }
}

// ---------- playerdata/<uuid>.dat (vanilla per-player NBT) ----------
//
// Vanilla keeps one gzipped NBT file per player under
// `<world>/playerdata/<dashed-uuid>.dat`. These records round-trip a
// `PlayerSave` verbatim: `Dimension` + `Pos`/`Rotation`, `Health`,
// `AbsorptionAmount`, `foodLevel`/`foodSaturationLevel`/`foodExhaustionLevel`,
// `XpLevel`/`XpP`/`XpTotal`, `playerGameType`, `SelectedItemSlot`,
// `Inventory`/`EnderItems`, the 1.21 `active_effects` list (read back from the
// legacy numeric `ActiveEffects` too), and vanilla's `Spawn*` record — the bed
// head or anchor *block* position, with a private `SpawnKind` byte so the
// bed/anchor target the live server tracks survives too.
// `PlayerSave` inventory keys are window-0 slot ids; vanilla `Slot` keys are
// 0..=8 hotbar, 9..=35 main, 100..=103 feet..head and signed -106
// (unsigned bit pattern 150) offhand.

const PLAYER_HOTBAR_SLOT_COUNT: u8 = 9;
const PLAYER_MAIN_SLOT_COUNT: u8 = 27;
const PLAYER_ARMOR_SLOT_COUNT: u8 = 4;
const PLAYER_MENU_HOTBAR_BASE: i16 = 36;
const PLAYER_MENU_MAIN_BASE: i16 = 9;
const PLAYER_MENU_ARMOR_FEET: i16 = 8;
const PLAYER_MENU_OFFHAND: i16 = 45;
const PLAYER_NBT_MAIN_BASE: u8 = 9;
const PLAYER_NBT_ARMOR_BASE: u8 = 100;
/// Vanilla writes the offhand as signed byte -106; keeping the raw bit pattern
/// as 150 makes the checked domain conversion lossless in both signed and
/// unsigned i16 representations.
const PLAYER_NBT_OFFHAND_BITS: u8 = 150;
/// Bound on one `active_effects` list: no vanilla effect set comes near it, and
/// the cap keeps a hostile file from growing the decoded record without bound.
const ANVIL_MAX_ACTIVE_EFFECTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PlayerArmorSlot {
    Feet,
    Legs,
    Chest,
    Head,
}

impl PlayerArmorSlot {
    fn index(self) -> u8 {
        match self {
            Self::Feet => 0,
            Self::Legs => 1,
            Self::Chest => 2,
            Self::Head => 3,
        }
    }

    fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::Feet),
            1 => Some(Self::Legs),
            2 => Some(Self::Chest),
            3 => Some(Self::Head),
            _ => None,
        }
    }
}

/// The one canonical player-inventory identity shared by the menu and NBT
/// slot domains. Indices are semantic inventory indices: hotbar/main both
/// count upward from zero, while armor is explicitly ordered feet to head.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PlayerInventorySlot {
    Hotbar(u8),
    Main(u8),
    Armor(PlayerArmorSlot),
    Offhand,
}

/// A window-0 player inventory slot after boundary validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PlayerMenuSlot(PlayerInventorySlot);

/// A vanilla playerdata `Slot` byte after boundary validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PlayerNbtSlot(PlayerInventorySlot);

fn checked_slot_index(raw: i16, base: i16, count: u8) -> Option<u8> {
    u8::try_from(raw.checked_sub(base)?)
        .ok()
        .filter(|index| *index < count)
}

fn checked_inverse_slot_index(raw: i16, top: i16, count: u8) -> Option<u8> {
    u8::try_from(top.checked_sub(raw)?)
        .ok()
        .filter(|index| *index < count)
}

impl PlayerInventorySlot {
    fn from_menu_raw(raw: i16) -> Option<Self> {
        if raw == PLAYER_MENU_OFFHAND {
            return Some(Self::Offhand);
        }
        if let Some(index) =
            checked_inverse_slot_index(raw, PLAYER_MENU_ARMOR_FEET, PLAYER_ARMOR_SLOT_COUNT)
        {
            return PlayerArmorSlot::from_index(index).map(Self::Armor);
        }
        if let Some(index) =
            checked_slot_index(raw, PLAYER_MENU_HOTBAR_BASE, PLAYER_HOTBAR_SLOT_COUNT)
        {
            return Some(Self::Hotbar(index));
        }
        checked_slot_index(raw, PLAYER_MENU_MAIN_BASE, PLAYER_MAIN_SLOT_COUNT).map(Self::Main)
    }

    fn menu_raw(self) -> i16 {
        match self {
            Self::Hotbar(index) => PLAYER_MENU_HOTBAR_BASE + i16::from(index),
            Self::Main(index) => PLAYER_MENU_MAIN_BASE + i16::from(index),
            Self::Armor(slot) => PLAYER_MENU_ARMOR_FEET - i16::from(slot.index()),
            Self::Offhand => PLAYER_MENU_OFFHAND,
        }
    }

    fn from_nbt_bits(bits: u8) -> Option<Self> {
        if bits == PLAYER_NBT_OFFHAND_BITS {
            return Some(Self::Offhand);
        }
        let raw = i16::from(bits);
        if bits < PLAYER_NBT_MAIN_BASE {
            return Some(Self::Hotbar(bits));
        }
        if let Some(index) =
            checked_slot_index(raw, i16::from(PLAYER_NBT_MAIN_BASE), PLAYER_MAIN_SLOT_COUNT)
        {
            return Some(Self::Main(index));
        }
        if let Some(index) = checked_slot_index(
            raw,
            i16::from(PLAYER_NBT_ARMOR_BASE),
            PLAYER_ARMOR_SLOT_COUNT,
        ) {
            return PlayerArmorSlot::from_index(index).map(Self::Armor);
        }
        None
    }

    fn nbt_bits(self) -> u8 {
        match self {
            Self::Hotbar(index) => index,
            Self::Main(index) => PLAYER_NBT_MAIN_BASE + index,
            Self::Armor(slot) => PLAYER_NBT_ARMOR_BASE + slot.index(),
            Self::Offhand => PLAYER_NBT_OFFHAND_BITS,
        }
    }
}

impl PlayerMenuSlot {
    fn from_raw(raw: i16) -> Option<Self> {
        PlayerInventorySlot::from_menu_raw(raw).map(Self)
    }

    fn raw(self) -> i16 {
        self.0.menu_raw()
    }

    fn nbt_slot(self) -> PlayerNbtSlot {
        PlayerNbtSlot(self.0)
    }
}

impl PlayerNbtSlot {
    /// Accept both the signed byte value NBT decoding produces (-106) and the
    /// same byte's unsigned bit pattern (150); outside one byte is rejected.
    fn from_raw(raw: i16) -> Option<Self> {
        let bits = if raw >= 0 {
            u8::try_from(raw).ok()?
        } else {
            i8::try_from(raw).ok()? as u8
        };
        PlayerInventorySlot::from_nbt_bits(bits).map(Self)
    }

    fn raw(self) -> i16 {
        i16::from(self.0.nbt_bits())
    }

    fn menu_slot(self) -> PlayerMenuSlot {
        PlayerMenuSlot(self.0)
    }
}

/// A window-0 slot `PlayerSave` carries -> the `Slot` key vanilla writes.
fn playerdata_slot_to_vanilla(slot: i16) -> Option<i16> {
    PlayerMenuSlot::from_raw(slot).map(|slot| slot.nbt_slot().raw())
}

/// A `Slot` key read back from NBT -> the window-0 slot `PlayerSave` uses.
fn playerdata_slot_from_vanilla(slot: i16) -> Option<i16> {
    PlayerNbtSlot::from_raw(slot).map(|slot| slot.menu_slot().raw())
}

fn playerdata_slots_to_vanilla(slots: &HashMap<i16, Stack>) -> HashMap<i16, Stack> {
    slots
        .iter()
        .filter_map(|(&slot, stack)| {
            playerdata_slot_to_vanilla(slot).map(|key| (key, stack.clone()))
        })
        .collect()
}

fn playerdata_slots_from_vanilla(slots: HashMap<i16, Stack>) -> HashMap<i16, Stack> {
    slots
        .into_iter()
        .filter_map(|(slot, stack)| playerdata_slot_from_vanilla(slot).map(|key| (key, stack)))
        .collect()
}

#[cfg(test)]
mod anvil_slot_conversion_tests {
    use super::*;

    fn all_player_inventory_slots() -> Vec<PlayerInventorySlot> {
        (0..PLAYER_HOTBAR_SLOT_COUNT)
            .map(PlayerInventorySlot::Hotbar)
            .chain((0..PLAYER_MAIN_SLOT_COUNT).map(PlayerInventorySlot::Main))
            .chain(
                [
                    PlayerArmorSlot::Feet,
                    PlayerArmorSlot::Legs,
                    PlayerArmorSlot::Chest,
                    PlayerArmorSlot::Head,
                ]
                .into_iter()
                .map(PlayerInventorySlot::Armor),
            )
            .chain(std::iter::once(PlayerInventorySlot::Offhand))
            .collect()
    }

    #[test]
    fn anvil_slot_nbt_slot_roundtrip_covers_all_41_player_slots() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let slots = all_player_inventory_slots();
        assert_eq!(slots.len(), 41);
        let mut menu_raws = std::collections::HashSet::new();
        let mut nbt_raws = std::collections::HashSet::new();
        for inventory_slot in slots {
            let menu = PlayerMenuSlot(inventory_slot);
            let nbt = menu.nbt_slot();
            assert!(menu_raws.insert(menu.raw()), "duplicate menu slot");
            assert!(nbt_raws.insert(nbt.raw()), "duplicate NBT slot");
            assert_eq!(nbt.menu_slot(), menu);
            assert_eq!(PlayerMenuSlot::from_raw(menu.raw()), Some(menu));
            assert_eq!(PlayerNbtSlot::from_raw(nbt.raw()), Some(nbt));
            assert_eq!(
                playerdata_slot_from_vanilla(playerdata_slot_to_vanilla(menu.raw()).unwrap()),
                Some(menu.raw())
            );

            // The NBT codec exposes `Slot` as a signed byte. The offhand's
            // unsigned 150 bit pattern must decode identically as -106.
            let signed_raw = if nbt.raw() > i16::from(i8::MAX) {
                i16::from(nbt.raw() as u8 as i8)
            } else {
                nbt.raw()
            };
            assert_eq!(playerdata_slot_from_vanilla(signed_raw), Some(menu.raw()));
        }
    }

    #[test]
    fn anvil_slot_domain_mapping_matches_vanilla_coordinates() {
        for (menu, nbt) in [
            (36, 0),
            (44, 8),
            (9, 9),
            (35, 35),
            (8, 100),
            (7, 101),
            (6, 102),
            (5, 103),
            (45, 150),
        ] {
            assert_eq!(playerdata_slot_to_vanilla(menu), Some(nbt), "menu {menu}");
            assert_eq!(playerdata_slot_from_vanilla(nbt), Some(menu), "nbt {nbt}");
        }
        assert_eq!(playerdata_slot_from_vanilla(-106), Some(45));
    }

    #[test]
    fn anvil_slot_nbt_slot_rejects_out_of_range_values() {
        for menu in [i16::MIN, -1, 0, 4, 46, 100, i16::MAX] {
            assert_eq!(playerdata_slot_to_vanilla(menu), None, "menu {menu}");
            assert_eq!(PlayerMenuSlot::from_raw(menu), None, "menu {menu}");
        }
        for nbt in [
            i16::MIN,
            -107,
            -105,
            -1,
            36,
            99,
            104,
            149,
            151,
            255,
            256,
            i16::MAX,
        ] {
            assert_eq!(playerdata_slot_from_vanilla(nbt), None, "nbt {nbt}");
            assert_eq!(PlayerNbtSlot::from_raw(nbt), None, "nbt {nbt}");
        }
    }
}

/// The lowercase dashed `<8-4-4-4-12>.dat` name vanilla gives a player file.
fn playerdata_file_name(uuid: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut name = String::with_capacity(40);
    for (index, byte) in uuid.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            name.push('-');
        }
        name.push(HEX[usize::from(byte >> 4)] as char);
        name.push(HEX[usize::from(byte & 0xF)] as char);
    }
    name.push_str(".dat");
    name
}

/// The 16 bytes a `<8-4-4-4-12>` file stem stands for: strict — exactly 36
/// chars, hyphens only in the four canonical slots, hex elsewhere — so a `..`
/// or otherwise odd name never resolves to a path the loader would touch.
fn playerdata_uuid_of(stem: &str) -> Option<[u8; 16]> {
    let b = stem.as_bytes();
    if b.len() != 36 {
        return None;
    }
    let mut uuid = [0u8; 16];
    let mut nibble = true;
    let mut out = 0usize;
    for (index, &c) in b.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return None;
            }
            continue;
        }
        let digit = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return None,
        };
        if nibble {
            uuid[out] = digit << 4;
        } else {
            uuid[out] |= digit;
            out += 1;
        }
        nibble = !nibble;
    }
    Some(uuid)
}

/// `Tag::Float`/`Tag::Double` hold raw bits; this is the same coercion the
/// `anvil_f*` key accessors apply, for list elements.
fn playerdata_f64(t: &AnvilNbt) -> Option<f64> {
    match t {
        AnvilNbt::Double(v) => Some(f64::from_bits(*v)),
        AnvilNbt::Float(v) => Some(f64::from(f32::from_bits(*v))),
        _ => None,
    }
}

/// The private `SpawnKind` byte this codec's *earlier* files carried beside
/// vanilla's `Spawn*` record. It is read, never written.
///
/// Vanilla has no such key: `PlayerList.save`/`ServerPlayer.addAdditionalSaveData`
/// write `SpawnX`/`SpawnY`/`SpawnZ`/`SpawnDimension`/`SpawnAngle`/`SpawnForced`
/// and nothing else, and `ServerPlayer.findRespawnAndUseSpawnBlock` resolves the
/// bed/anchor role from the block under those coordinates at respawn time. This
/// codec decides the role the same way (`playerdata_respawn` asks the block
/// layer), so the byte is only needed to read files the older writer produced:
/// codes 1/2 put the *stand* y into `SpawnY`, one block above the bed head or
/// anchor, and the reader steps it back down. Codes 3/4 are this codec's own
/// block-position form. A save now writes the canonical record alone, and the
/// byte is dropped on the next write — see `ANVIL_PLAYER_EMITTED_KEYS`.
const ANVIL_SPAWN_KIND_LEGACY_BED: i8 = 1;
const ANVIL_SPAWN_KIND_LEGACY_ANCHOR: i8 = 2;
const ANVIL_SPAWN_KIND_BED: i8 = 3;
const ANVIL_SPAWN_KIND_ANCHOR: i8 = 4;

/// The compound one `PlayerSave` serializes to — the vanilla schema, with the
/// private `SpawnKind` byte carrying the bed/anchor kind the classic `Spawn*`
/// fields cannot express.
///
/// `SpawnX`/`SpawnY`/`SpawnZ` are vanilla's *block* position, not the stand
/// position the live point tracks: a vanilla server resolves the stand position
/// itself when the player respawns, so `PlayerSave`'s position has to be reduced
/// to the block it stands on (see `SpawnTarget::block_pos`).
fn playerdata_nbt_of(save: &PlayerSave) -> AnvilNbt {
    let (dim, x, y, z, yaw, pitch) = save.position;
    let fields: Vec<(&str, AnvilNbt)> = vec![
        ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
        ("Dimension", anvil_s(&dim_key(dim))),
        (
            "Pos",
            anvil_list(vec![
                AnvilNbt::Double(x.to_bits()),
                AnvilNbt::Double(y.to_bits()),
                AnvilNbt::Double(z.to_bits()),
            ]),
        ),
        (
            "Rotation",
            anvil_list(vec![
                AnvilNbt::Float(yaw.to_bits()),
                AnvilNbt::Float(pitch.to_bits()),
            ]),
        ),
        ("Health", AnvilNbt::Float(save.health.to_bits())),
        (
            "AbsorptionAmount",
            AnvilNbt::Float(save.absorption.to_bits()),
        ),
        ("foodLevel", AnvilNbt::Int(save.food)),
        (
            "foodSaturationLevel",
            AnvilNbt::Float(save.saturation.to_bits()),
        ),
        (
            "foodExhaustionLevel",
            AnvilNbt::Float((save.exhaustion as f32).to_bits()),
        ),
        ("foodTickTimer", AnvilNbt::Int(0)),
        ("XpLevel", AnvilNbt::Int(save.xp_level)),
        ("XpP", AnvilNbt::Float(save.xp_progress.to_bits())),
        (
            "XpTotal",
            AnvilNbt::Int(save.xp_total.clamp(0, i64::from(i32::MAX)) as i32),
        ),
        ("playerGameType", AnvilNbt::Int(i32::from(save.gamemode))),
        ("previousPlayerGameType", AnvilNbt::Int(-1)),
        ("SelectedItemSlot", AnvilNbt::Int(i32::from(save.held))),
        (
            "Inventory",
            stacks_to_items_nbt(&playerdata_slots_to_vanilla(&save.inventory)),
        ),
        ("EnderItems", stacks_to_items_nbt(&save.ender_chest)),
    ];
    let mut root = anvil_obj(&fields);
    // 1.21 `active_effects`: the namespaced string `id` with lowercase fields.
    // The legacy numeric `Id` byte names the registry slot only implicitly, so
    // an effect whose id resolves to no `MobEffects` entry is dropped rather
    // than written with a name vanilla would reject.
    let effects: Vec<AnvilNbt> = save
        .effects
        .iter()
        .filter_map(|&(id, amp, left)| {
            let name = anvil_effect_name(id)?;
            Some(anvil_obj(&[
                ("id", anvil_s(&name)),
                ("amplifier", AnvilNbt::Byte(amp.clamp(0, 127) as i8)),
                ("duration", AnvilNbt::Int(left)),
                ("ambient", AnvilNbt::Byte(0)),
                ("show_particles", AnvilNbt::Byte(1)),
                ("show_icon", AnvilNbt::Byte(1)),
            ]))
        })
        .collect();
    if let AnvilNbt::Compound(map) = &mut root {
        anvil_put(map, "active_effects", anvil_list(effects));
        if let Some(point) = save.respawn {
            let (bx, by, bz) = point.block_pos();
            anvil_put(map, "SpawnDimension", anvil_s(&dim_key(point.dim)));
            anvil_put(map, "SpawnX", AnvilNbt::Int(bx));
            anvil_put(map, "SpawnY", AnvilNbt::Int(by));
            anvil_put(map, "SpawnZ", AnvilNbt::Int(bz));
            anvil_put(map, "SpawnAngle", AnvilNbt::Float(point.angle.to_bits()));
            anvil_put(map, "SpawnForced", AnvilNbt::Byte(i8::from(point.forced)));
        }
    }
    root
}

fn uuid_to_int_array(uuid: &[u8; 16]) -> Vec<i32> {
    (0..4)
        .map(|i| {
            i32::from_be_bytes([
                uuid[4 * i],
                uuid[4 * i + 1],
                uuid[4 * i + 2],
                uuid[4 * i + 3],
            ])
        })
        .collect()
}

fn uuid_from_int_array(values: &[i32]) -> Option<[u8; 16]> {
    if values.len() != 4 {
        return None;
    }
    let mut uuid = [0u8; 16];
    for (i, v) in values.iter().enumerate() {
        uuid[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    Some(uuid)
}

/// Read one player file's NBT back into a `PlayerSave`. Required fields that
/// are missing or misshapen abort the file; vanilla extras the record does not
// model are ignored.
fn playerdata_from_nbt(tag: &AnvilNbt) -> Result<PlayerSave, String> {
    let AnvilNbt::Compound(_) = tag else {
        return Err("playerdata root is not a compound".to_string());
    };
    let dimension =
        anvil_str(tag, "Dimension").unwrap_or_else(|| "minecraft:overworld".to_string());
    let dim = DimId::parse_dimension_id(&dimension)
        .ok_or_else(|| format!("playerdata dimension {dimension} is unregistered"))?;
    let pos = playerdata_pos(tag)?;
    let rotation = playerdata_rotation(tag)?;
    let inventory = playerdata_items(tag, "Inventory")?
        .map(playerdata_slots_from_vanilla)
        .unwrap_or_default();
    let ender_chest = playerdata_items(tag, "EnderItems")?.unwrap_or_default();
    Ok(PlayerSave {
        position: (dim, pos[0], pos[1], pos[2], rotation[0], rotation[1]),
        inventory,
        ender_chest,
        held: anvil_i32(tag, "SelectedItemSlot").unwrap_or(0).clamp(0, 8) as i16,
        health: anvil_f32(tag, "Health").unwrap_or(20.0),
        absorption: anvil_f32(tag, "AbsorptionAmount").unwrap_or(0.0),
        food: anvil_i32(tag, "foodLevel").unwrap_or(20),
        saturation: anvil_f32(tag, "foodSaturationLevel").unwrap_or(5.0),
        exhaustion: f64::from(anvil_f32(tag, "foodExhaustionLevel").unwrap_or(0.0)),
        xp_level: anvil_i32(tag, "XpLevel").unwrap_or(0),
        xp_progress: anvil_f32(tag, "XpP").unwrap_or(0.0),
        xp_total: anvil_i64(tag, "XpTotal").unwrap_or(0),
        gamemode: anvil_i32(tag, "playerGameType").unwrap_or(0).clamp(0, 3) as u8,
        effects: playerdata_effects(tag)?,
        respawn: playerdata_respawn(tag)?,
    })
}

/// The `Pos` triple, required: a player file without a well-formed position is
/// unroutable.
fn playerdata_pos(tag: &AnvilNbt) -> Result<[f64; 3], String> {
    tag.get("Pos")
        .and_then(AnvilNbt::list)
        .filter(|p| p.len() == 3)
        .and_then(|p| {
            Some([
                playerdata_f64(&p[0])?,
                playerdata_f64(&p[1])?,
                playerdata_f64(&p[2])?,
            ])
        })
        .ok_or_else(|| "playerdata has no Pos list".to_string())
}

/// The required `Rotation` pair.
fn playerdata_rotation(tag: &AnvilNbt) -> Result<[f32; 2], String> {
    tag.get("Rotation")
        .and_then(AnvilNbt::list)
        .filter(|r| r.len() == 2)
        .and_then(|r| Some([playerdata_f64(&r[0])? as f32, playerdata_f64(&r[1])? as f32]))
        .ok_or_else(|| "playerdata has no Rotation list".to_string())
}

/// One inventory-style `Items` list, `None` when the field is absent.
fn playerdata_items(tag: &AnvilNbt, key: &str) -> Result<Option<HashMap<i16, Stack>>, String> {
    tag.get(key)
        .map(items_nbt_to_stacks)
        .transpose()
        .map_err(|e| format!("playerdata {key}: {e}"))
}

/// The 1-based `MobEffects` registry id a live zero-based `Eff.id` names. The
/// Hunger effect rides the `HUNGER_EFFECT` sentinel instead of its own index
/// slot, so it is mapped through the name rather than the arithmetic.
fn anvil_effect_registry_id(internal: i32) -> Option<i32> {
    if internal == HUNGER_EFFECT {
        return crate::effects::effect_registry_id("hunger");
    }
    let registry = internal.checked_add(1)?;
    crate::effects::effect_registry_name(registry)?;
    Some(registry)
}

/// The namespaced 1.21 `active_effects[].id` for a live effect id, `None` for an
/// id no registry entry names.
fn anvil_effect_name(internal: i32) -> Option<String> {
    let registry = anvil_effect_registry_id(internal)?;
    let name = crate::effects::effect_registry_name(registry)?;
    Some(format!("minecraft:{name}"))
}

/// The `active_effects` list in either save shape, dropping entries whose id
/// names no `MobEffects` entry. 1.21 (and 26.3) store the namespaced string
/// `id` with lowercase fields; 1.20.4 and earlier store the numeric `Id` byte,
/// which this codec keeps in its own zero-based domain so records it already
/// wrote upgrade without shifting their effects.
fn playerdata_effects(tag: &AnvilNbt) -> Result<Vec<(i32, i32, i32)>, String> {
    let (list, lowercase) = match (
        tag.get("active_effects").and_then(AnvilNbt::list),
        tag.get("ActiveEffects").and_then(AnvilNbt::list),
    ) {
        (Some(list), _) => (list, true),
        (None, Some(list)) => (list, false),
        (None, None) => return Ok(Vec::new()),
    };
    if list.len() > ANVIL_MAX_ACTIVE_EFFECTS {
        return Err("playerdata has too many active_effects".to_string());
    }
    let mut effects = Vec::new();
    for effect in list {
        let id = if lowercase {
            let Some(name) = anvil_str(effect, "id") else {
                continue;
            };
            let Some(registry) = crate::effects::effect_registry_id(&name) else {
                continue;
            };
            let Some(internal) = crate::effects::effect_internal_id(registry) else {
                continue;
            };
            internal
        } else {
            anvil_num(effect, "Id", -1) as i32
        };
        if id < 0 && id != HUNGER_EFFECT {
            continue;
        }
        let (amp, duration) = if lowercase {
            (
                anvil_num(effect, "amplifier", 0),
                anvil_num(effect, "duration", 0),
            )
        } else {
            (
                anvil_num(effect, "Amplifier", 0),
                anvil_num(effect, "Duration", 0),
            )
        };
        effects.push((id, amp as i32, duration as i32));
    }
    Ok(effects)
}

/// A vanilla `Spawn*` coordinate. 1.21.1 reads these through
/// `OptionalDynamic.asInt`, which coerces any numeric tag, so a file a mod
/// rewrote with a `Short` still names its spawn block.
fn anvil_spawn_coord(tag: &AnvilNbt, key: &str) -> Option<i32> {
    tag.get(key)
        .and_then(nbt_int_val)
        .map(|v| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

/// The respawn role the block under a `Spawn*` record holds, resolved the way
/// `ServerPlayer.findRespawnAndUseSpawnBlock` resolves it: the block at the
/// coordinates itself, and — for a stand position the older writer stored — the
/// block below. `None` is "no role recorded, and nothing in the world says
/// otherwise", which is exactly what a vanilla file carries.
fn anvil_respawn_role_at(dim: DimId, pos: (i32, i32, i32)) -> Option<SpawnBlockRole> {
    if is_respawn_anchor_state(block_at_dim(dim, pos.0, pos.1, pos.2)) {
        return Some(SpawnBlockRole::Anchor);
    }
    if is_bed_state(block_at_dim(dim, pos.0, pos.1, pos.2)) {
        return Some(SpawnBlockRole::Bed);
    }
    None
}

/// The optional respawn target. `SpawnX`/`SpawnY`/`SpawnZ` are vanilla's *block*
/// position, `SpawnDimension` defaults to the Overworld exactly as vanilla's
/// reader does, and a set naming an unregistered dimension aborts the file.
///
/// The block position is what goes on disk; the returned target carries both that
/// position and the stand position the live server teleports to. Vanilla records
/// no bed/anchor role: it reads the block under the coordinates when the player
/// respawns, and so does this reader (`anvil_respawn_role_at`). The private
/// `SpawnKind` byte of an older Megu file is still honoured — see
/// `ANVIL_SPAWN_KIND_*` — so a file written before the block position was tracked
/// keeps its bed instead of drifting a block per save, but it is never written.
fn playerdata_respawn(tag: &AnvilNbt) -> Result<Option<SpawnTarget>, String> {
    let (Some(x), Some(y), Some(z)) = (
        anvil_spawn_coord(tag, "SpawnX"),
        anvil_spawn_coord(tag, "SpawnY"),
        anvil_spawn_coord(tag, "SpawnZ"),
    ) else {
        return Ok(None);
    };
    // Vanilla: `SpawnDimension` absent means the Overworld, not "no respawn
    // point" — the three coordinates alone are the record.
    let dim = match anvil_str(tag, "SpawnDimension") {
        Some(key) => DimId::parse_dimension_id(&key)
            .ok_or_else(|| format!("playerdata respawn dimension {key} is unregistered"))?,
        None => DimId::Overworld,
    };
    // A legacy file's byte says whether `SpawnY` is already the block y; when it
    // does not, the role comes from the block itself.
    let (role, y) = match anvil_i8(tag, "SpawnKind") {
        // The stand y of the older form sits one block above the block.
        Some(ANVIL_SPAWN_KIND_LEGACY_BED) => (Some(SpawnBlockRole::Bed), y.saturating_sub(1)),
        Some(ANVIL_SPAWN_KIND_LEGACY_ANCHOR) => (Some(SpawnBlockRole::Anchor), y.saturating_sub(1)),
        Some(ANVIL_SPAWN_KIND_BED) => (Some(SpawnBlockRole::Bed), y),
        Some(ANVIL_SPAWN_KIND_ANCHOR) => (Some(SpawnBlockRole::Anchor), y),
        // A vanilla or modded file, or this codec's canonical write: the role is
        // whatever block is actually there.
        _ => (anvil_respawn_role_at(dim, (x, y, z)), y),
    };
    Ok(Some(SpawnTarget::from_block(
        role,
        (x, y, z),
        dim,
        anvil_f32(tag, "SpawnAngle").unwrap_or(0.0),
        anvil_i8(tag, "SpawnForced").unwrap_or(0) != 0,
    )))
}

/// The complete playerdata root compound (`PlayerSave` fields + `UUID` int
/// array) — what `playerdata_to_bytes` serializes, and what the content
/// fingerprint skips re-gzipping and rewriting when unchanged.
fn playerdata_nbt_root(uuid: &[u8; 16], save: &PlayerSave) -> AnvilNbt {
    let mut root = playerdata_nbt_of(save);
    if let AnvilNbt::Compound(map) = &mut root {
        anvil_put(map, "UUID", AnvilNbt::IntArray(uuid_to_int_array(uuid)));
        // Everything this record carried that `PlayerSave` does not own
        // (`neoforge:attachments`, `ForgeData`, `recipeBook`,
        // `fabric:attachments`, `warden_spawn_tracker`,
        // `ShoulderEntityLeft`/`Right`, `RootVehicle`, ...) merges back
        // verbatim — never over an emitted key.
        let preserved = anvil_lock(anvil_playerdata_preserved()).get(uuid).cloned();
        if let Some(extras) = preserved {
            for (key, value) in extras {
                map.entry(key).or_insert(value);
            }
        }
    }
    root
}

/// The gzip wrapper every `playerdata/*.dat` carries; same encode level.dat
/// uses.
fn playerdata_to_bytes(uuid: &[u8; 16], save: &PlayerSave) -> Result<Vec<u8>, String> {
    let nbt = crate::nbt::write_named(
        &crate::nbt::NbtString(Vec::new()),
        &playerdata_nbt_root(uuid, save),
    )
    .map_err(|e| format!("cannot encode playerdata: {e}"))?;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(&nbt)
        .and_then(|_| e.finish())
        .map_err(|e| format!("cannot gzip playerdata: {e}"))
}

/// One `.dat`'s decoded record: the `UUID` int array it stamped (for the
/// file-name cross-check the loader does), the `PlayerSave`, and every
/// root-compound entry the schema does not own — the mod attachments and
/// vanilla metadata `playerdata_nbt_root` merges back on write.
type AnvilPlayerdataRecord = (
    Option<[u8; 16]>,
    PlayerSave,
    std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
);

/// Decode one gzipped `playerdata/*.dat` record into its
/// `AnvilPlayerdataRecord` triple.
fn playerdata_from_bytes(bytes: &[u8]) -> Result<AnvilPlayerdataRecord, String> {
    let (_, root) = crate::nbt::read_gzip(bytes, ANVIL_LEVEL_NBT_BUDGET)
        .map_err(|e| format!("invalid playerdata NBT: {e}"))?;
    let recorded = match root.get("UUID") {
        Some(AnvilNbt::IntArray(values)) => uuid_from_int_array(values),
        _ => None,
    };
    let extras =
        anvil_preserved_root_fields(&root, ANVIL_PLAYER_EMITTED_KEYS, ANVIL_PRESERVE_MAX_FIELDS);
    Ok((recorded, playerdata_from_nbt(&root)?, extras))
}

/// The sibling generation names one `playerdata/<uuid>.dat` owns: `<uuid>.dat`
/// is live, `<uuid>.dat_old` is the previous committed write (vanilla's
/// `level.dat_old` convention applied per player), `<uuid>.dat.corrupt` is a
/// file the loader refused to parse, and `<uuid>.dat.tmp` is the staging name
/// `anvil_recover_world_staging` sweeps after a crash.
const PLAYERDATA_BACKUP_SUFFIX: &str = "_old";
const PLAYERDATA_CORRUPT_SUFFIX: &str = ".corrupt";
/// Bound on the quarantine suffix search; a directory that already holds this
/// many copies of one player's rejects is not a state worth renaming into.
const PLAYERDATA_CORRUPT_ATTEMPTS: u32 = 256;

/// `<uuid>.dat` -> `<uuid>.dat_old`.
fn playerdata_backup_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PLAYERDATA_BACKUP_SUFFIX);
    std::path::PathBuf::from(name)
}

/// The file name one generation of a player's record carries, for diagnostics.
fn playerdata_generation_name(uuid: &[u8; 16], backup: bool) -> String {
    let live = playerdata_file_name(uuid);
    if backup {
        format!("{live}{PLAYERDATA_BACKUP_SUFFIX}")
    } else {
        live
    }
}

/// Move one unparseable playerdata file aside instead of dropping it: the bytes
/// are the only evidence of what went wrong, and leaving them under the live
/// name would let the next save rotate the bad file over a good `.dat_old`.
fn playerdata_quarantine(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    for attempt in 0..PLAYERDATA_CORRUPT_ATTEMPTS {
        let mut name = path.as_os_str().to_owned();
        name.push(PLAYERDATA_CORRUPT_SUFFIX);
        if attempt > 0 {
            name.push(format!(".{attempt}"));
        }
        let target = std::path::PathBuf::from(name);
        if target.exists() {
            continue;
        }
        std::fs::rename(path, &target).map_err(|e| {
            format!(
                "cannot quarantine {} as {}: {e}",
                path.display(),
                target.display()
            )
        })?;
        return Ok(target);
    }
    Err(format!(
        "cannot quarantine {}: every {PLAYERDATA_CORRUPT_SUFFIX} name is taken",
        path.display()
    ))
}

/// Write one player's `.dat` with the rotation `write_level_dat_rotating` gives
/// `level.dat`: the new bytes are staged as `<uuid>.dat.tmp` (fsynced), an
/// existing `<uuid>.dat` becomes `<uuid>.dat_old`, then the staged file takes
/// the live name. A crash at any step leaves a complete file under one of the
/// three names, and a failed final rename puts the rotated file back rather than
/// leaving the player with nothing.
fn write_playerdata_dat(
    world_dir: &std::path::Path,
    uuid: &[u8; 16],
    save: &PlayerSave,
) -> Result<(), String> {
    let dir = world_dir.join("playerdata");
    if dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(format!(
            "{} is a symlink; refusing to write playerdata into it",
            dir.display()
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    playerdata_write_rotating(
        &dir.join(playerdata_file_name(uuid)),
        &playerdata_to_bytes(uuid, save)?,
    )
}

/// Rotate then stage-and-rename, the two halves of
/// `write_level_dat_rotating`'s discipline applied to one player file: the
/// previous `<path>` moves to `<path>_old`, the new bytes go through
/// `anvil_atomic_write` (fsynced `.tmp` staging, rename, parent fsync). A crash
/// at any step leaves a complete file under one of the three names; a failed
/// write puts the rotated file back rather than leaving the player with none,
/// and a rollback that fails as well is reported instead of swallowed.
fn playerdata_write_rotating(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if !path.exists() {
        return anvil_atomic_write(path, bytes);
    }
    let backup = playerdata_backup_path(path);
    std::fs::rename(path, &backup).map_err(|e| {
        format!(
            "cannot rotate {} to {}: {e}",
            path.display(),
            backup.display()
        )
    })?;
    match anvil_atomic_write(path, bytes) {
        Ok(()) => Ok(()),
        Err(e) => {
            let rollback = std::fs::rename(&backup, path).err();
            match rollback {
                None => Err(e),
                Some(rollback) => {
                    let message = format!(
                        "{e}; rollback of {} to {} failed too: {rollback}",
                        backup.display(),
                        path.display()
                    );
                    eprintln!("anvil: {message}");
                    Err(message)
                }
            }
        }
    }
}

/// Every record a save should write: the persisted `saved_players` snapshots
/// with each *online* player's live state merged over its own stale snapshot.
///
/// `saved_players` only receives a live capture on disconnect (`save_live_player_snapshot`),
/// so a save that read it alone wrote whatever the player looked like when they
/// last left — a `/save-all` during play persisted a position, health, food,
/// inventory and XP the player had already outgrown. Vanilla's
/// `PlayerList.saveAll` saves the live `ServerPlayer`, so the live `Client` is
/// the owner here: position/dimension, health, food, saturation, exhaustion,
/// inventory, ender chest, XP, absorption and gamemode all come from it.
fn anvil_playerdata_records() -> Vec<([u8; 16], PlayerSave)> {
    let mut players: std::collections::BTreeMap<[u8; 16], PlayerSave> = anvil_lock(saved_players())
        .iter()
        .map(|(uuid, save)| (*uuid, save.clone()))
        .collect();
    // Snapshot the client list before touching any per-client lock, so no
    // other holder of `clients()` waits on `saved_players` behind us.
    for client in client_snapshot() {
        let inventory = anvil_lock(&client.inv).clone();
        let mut live = PlayerSave::capture(&client, client_dim_pos(&client), &inventory);
        // A typed bed/anchor record only exists in the persisted snapshot: the
        // live client tracks the stand point alone, so an equal point keeps the
        // typed target instead of flattening it to `Legacy` — the same rule
        // `save_live_player_snapshot` applies when it stores a disconnect.
        if let (Some(old), Some(current)) = (
            players.get(&client.uuid).and_then(|save| save.respawn),
            live.respawn,
        ) {
            if old.dim == current.dim
                && old.position == current.position
                && old.angle == current.angle
            {
                live.respawn = Some(old);
            }
        }
        players.insert(client.uuid, live);
    }
    players.into_iter().collect()
}

/// Every live `saved_players` record flushed to `playerdata/`, returning
/// `(written, skipped_unchanged)`. Files left from players who no longer
/// exist stay on disk, as vanilla keeps them. A record whose NBT fingerprint
/// still matches what the last save committed is skipped outright — no gzip
/// re-encode, no staging write — as long as its file is still on disk. Online
/// players are written from their live state (see `anvil_playerdata_records`).
fn write_all_playerdata_dat(world_dir: &std::path::Path) -> Result<(usize, usize), String> {
    let players: Vec<([u8; 16], PlayerSave)> = anvil_playerdata_records();
    let dir = world_dir.join("playerdata");
    let mut hashes = anvil_lock(anvil_playerdata_hashes());
    let mut written = 0;
    let mut skipped = 0;
    for (uuid, save) in &players {
        let fresh_hash = anvil_nbt_fingerprint(&playerdata_nbt_root(uuid, save));
        let key = (world_dir.to_path_buf(), *uuid);
        if hashes.get(&key) == Some(&fresh_hash) && dir.join(playerdata_file_name(uuid)).is_file() {
            skipped += 1;
            continue;
        }
        write_playerdata_dat(world_dir, uuid, save)?;
        hashes.insert(key, fresh_hash);
        written += 1;
    }
    Ok((written, skipped))
}

/// Read and decode one playerdata generation. `Err` is a file that is present
/// but cannot be turned into a `PlayerSave` — a torn gzip stream, a truncated
/// NBT body or a record this schema refuses.
fn playerdata_read_generation(path: &std::path::Path) -> Result<AnvilPlayerdataRecord, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    playerdata_from_bytes(&bytes)
}

/// Load every `playerdata/<uuid>.dat` into `saved_players`, falling back to the
/// `<uuid>.dat_old` generation `playerdata_write_rotating` keeps. Symlinked or
/// non-file entries and odd names are skipped with a diagnostic.
///
/// A `.dat` that will not parse is quarantined (`<uuid>.dat.corrupt`) instead of
/// aborting the whole load, and the loader then reads that player's `.dat_old`.
/// The rename is load-bearing rather than tidy: leaving the corrupt file under
/// the live name would make the next save rotate it over the good `.dat_old` it
/// is standing in for. A missing `.dat` reads `.dat_old` directly — that is
/// exactly the state a crash between the two renames leaves behind, and unlike
/// `level.dat_old` this file is the only copy of that player.
fn load_all_playerdata_dat(world_dir: &std::path::Path) -> Result<usize, String> {
    let dir = world_dir.join("playerdata");
    if dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(format!(
            "{} is a symlink; refusing to load playerdata from it",
            dir.display()
        ));
    }
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    // Both generations per UUID: the live `.dat` and the previous `.dat_old`.
    // Every other sibling name (`.dat.tmp`, `.dat.corrupt`, a mod's own file)
    // is deliberately not a candidate — those are staging or evidence, never a
    // record to restore.
    let mut live: std::collections::BTreeMap<[u8; 16], std::path::PathBuf> = Default::default();
    let mut previous: std::collections::BTreeMap<[u8; 16], std::path::PathBuf> = Default::default();
    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
        if file_type.is_symlink() {
            eprintln!(
                "[spine] {} is a symlink; skipping it",
                entry.path().display()
            );
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".dat") {
            let Some(uuid) = playerdata_uuid_of(stem) else {
                eprintln!("[spine] skipping malformed playerdata name {name}");
                continue;
            };
            live.insert(uuid, entry.path());
        } else if let Some(stem) = name.strip_suffix(PLAYERDATA_BACKUP_SUFFIX) {
            let Some(stem) = stem.strip_suffix(".dat") else {
                continue;
            };
            if let Some(uuid) = playerdata_uuid_of(stem) {
                previous.insert(uuid, entry.path());
            }
        }
    }
    let candidates: std::collections::BTreeSet<[u8; 16]> =
        live.keys().chain(previous.keys()).copied().collect();
    let mut loaded = 0;
    for uuid in candidates {
        // The live generation first, then the one a save rotated aside. A first
        // mismatch is quarantined on the way past, so the second is only skipped
        // when the first one really did produce a record.
        let live_path = live.get(&uuid);
        let backup_path = previous.get(&uuid);
        let mut found: Option<(AnvilPlayerdataRecord, String)> = None;
        for use_backup in [false, true] {
            if found.is_some() {
                continue;
            }
            let path = if use_backup { backup_path } else { live_path };
            let Some(path) = path else {
                continue;
            };
            let name = playerdata_generation_name(&uuid, use_backup);
            match playerdata_read_generation(path) {
                Ok(record) => found = Some((record, name)),
                Err(e) if !use_backup => {
                    let quarantined = playerdata_quarantine(path)?;
                    eprintln!(
                        "[spine] {name}: {e}; quarantined as {} and falling back to the previous generation",
                        quarantined.display()
                    );
                }
                Err(e) => {
                    eprintln!("[spine] {name}: {e}; no usable generation for this player")
                }
            }
        }
        let Some(((recorded, save, extras), name)) = found else {
            continue;
        };
        if recorded.is_some_and(|recorded| recorded != uuid) {
            eprintln!("[spine] {name}: NBT UUID does not match file name; keeping the file name");
        }
        {
            let mut preserved = anvil_lock(anvil_playerdata_preserved());
            if extras.is_empty() {
                preserved.remove(&uuid);
            } else {
                preserved.insert(uuid, extras);
            }
        }
        anvil_lock(saved_players()).insert(uuid, save);
        loaded += 1;
    }
    Ok(loaded)
}

/// Open `dir` as the live world: an Anvil directory with data is imported and
/// applied exactly as `import_anvil_world` + `apply_anvil_import` do; an empty
/// or missing directory is created and stamped with a fresh `level.dat` so the
/// world is valid before the first autosave ever runs. Its `playerdata/*.dat`
/// records are then folded into `saved_players`, a record that will not parse
/// quarantined and read from its `.dat_old` generation instead of dropping the
/// player or failing every other player's restore.
fn live_anvil_load_dir(dir: &std::path::Path) -> Result<AnvilLoadSummary, String> {
    // Fold any interrupted rotation/staging back into a clean tree first: a
    // crash that left `level.dat_new` or a `*.tmp` orphan is repaired before
    // the shape check, so a recovered `level.dat` still counts as world data.
    anvil_recover_world_staging(dir)?;
    if !anvil_dir_has_data(dir) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let level_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("world");
        write_level_dat_rotating(
            &dir.join("level.dat"),
            &anvil_level_dat_from_state(level_name, ANVIL_DATA_VERSION),
        )?;
        return Ok(AnvilLoadSummary {
            initialized: true,
            ..AnvilLoadSummary::default()
        });
    }
    let report = import_anvil_world(dir)?;
    let mut summary = AnvilLoadSummary {
        initialized: false,
        level_loaded: report.level.is_some(),
        region_files: report.region_files,
        chunks_loaded: report.chunks.len(),
        chunk_errors: report.chunk_errors.clone(),
        unsupported_chunks: report.unsupported_chunks,
        dropped_sections: report.dropped_sections,
        players_loaded: 0,
        poi_records: report.poi_records,
    };
    apply_anvil_import(&report);
    summary.players_loaded = load_all_playerdata_dat(dir)?;
    Ok(summary)
}

/// Flush the live overlay into `dir` as a native Anvil world: `level.dat` is
/// rotated (`level.dat` -> `level.dat_old`, vanilla's crash backup) and each
/// dirty chunk is merged into its region file — chunks already on disk with no
/// overlay edits stay byte-for-byte as they were, so a live save never drops
/// imported content the runtime has not touched. Every chunk carries the same
/// block-entity snapshot an incremental flush writes, so a materialized chest,
/// furnace or brewing stand reaches disk here instead of living only in memory.
fn live_anvil_save_dir(dir: &std::path::Path) -> Result<AnvilSaveSummary, String> {
    let mut summary = AnvilSaveSummary::default();
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let level_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("world");
    summary.backup_rotated = write_level_dat_rotating(
        &dir.join("level.dat"),
        &anvil_level_dat_from_state(level_name, ANVIL_DATA_VERSION),
    )?;
    summary.level_written = true;
    let timestamp = anvil_region_timestamp();
    // Snapshot the overlay once: no `world()` borrow crosses a worldgen call.
    let snapshot: HashMap<DimChunkKey, HashMap<u32, u32>> = world().snapshot();
    let by_region = anvil_overlay_regions(&snapshot);
    // Full-save and incremental paths take the transaction lock before the
    // persisted-hash lock, keeping one lock order across both writers.
    let _transaction = anvil_save_transaction_lock();
    let mut hashes = anvil_lock(anvil_persisted_hashes());
    for ((dim, rx, rz), chunks) in by_region {
        let region = LiveSaveRegion {
            dir,
            dim,
            rx,
            rz,
            chunks,
            snapshot: &snapshot,
        };
        live_anvil_save_region(region, timestamp, &mut hashes, &mut summary)?;
    }
    // Entity regions under the same transaction as the chunk writes: the same
    // merge discipline (a slot this save holds no record for is copied through)
    // and the same staging names, so the two writes cannot interleave.
    anvil_write_entity_regions(dir, ANVIL_DATA_VERSION)?;
    // The POI store under the same transaction, with the same merge discipline:
    // a `poi` slot this save has no record for is copied through, and every
    // `free_tickets` value written is the registry's own counter.
    let (poi_files, poi_records) = anvil_write_poi_regions(dir, ANVIL_DATA_VERSION)?;
    summary.poi_files = poi_files;
    summary.poi_records = poi_records;
    drop(hashes);
    drop(_transaction);
    let (players_written, players_skipped) = write_all_playerdata_dat(dir)?;
    summary.players_written = players_written;
    summary.skipped_unchanged_writes += players_skipped;
    // SavedData (`data/*.dat`) goes out per dimension, only when a document or the
    // generation manifest actually changed, so an autosave that touched no aux data
    // rewrites nothing.
    anvil_write_saved_data(dir, &AnvilExportOptions::default())?;
    // `data/scoreboard.dat` last, and unconditionally when the live board holds
    // anything: an objective added or removed since the import has to reach disk,
    // and the generic lane above is told to leave the document alone.
    anvil_write_scoreboard_dat(dir)?;
    // A merged full save persists everything the incremental queue tracked:
    // the queued entries are durable now, so the queue starts the next tick
    // empty rather than re-checking what was just written.
    anvil_lock(anvil_incremental_saves()).drain_pending();
    Ok(summary)
}

/// Group every overlay chunk by the region file that holds it, skipping
/// dimensions with no vanilla region path.
fn anvil_overlay_regions(
    snapshot: &HashMap<DimChunkKey, HashMap<u32, u32>>,
) -> std::collections::BTreeMap<(DimId, i32, i32), Vec<(i32, i32)>> {
    let mut by_region: std::collections::BTreeMap<(DimId, i32, i32), Vec<(i32, i32)>> =
        std::collections::BTreeMap::new();
    for &(dim, cx, cz) in snapshot.keys() {
        if anvil_dim_region_dir(dim).is_some() {
            by_region
                .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
                .or_default()
                .push((cx, cz));
        }
    }
    by_region
}

/// The chunk record one live overlay flush encodes: generated base sections
/// plus the caller's block-entity records.
fn anvil_live_chunk(
    dim: DimId,
    cx: i32,
    cz: i32,
    data_version: i32,
    overlay: &HashMap<u32, u32>,
    block_entities: Vec<AnvilNbt>,
) -> AnvilChunk {
    AnvilChunk {
        cx,
        cz,
        data_version,
        status: "minecraft:full".to_string(),
        sections: anvil_export_sections(dim, cx, cz, overlay),
        block_entities,
        unknown_states: 0,
        dropped_sections: 0,
    }
}

/// One region file's share of a full save: where it lives and which overlay
/// chunks it owns.
struct LiveSaveRegion<'a> {
    dir: &'a std::path::Path,
    dim: DimId,
    rx: i32,
    rz: i32,
    chunks: Vec<(i32, i32)>,
    snapshot: &'a HashMap<DimChunkKey, HashMap<u32, u32>>,
}

/// Merge one region file's dirty overlay chunks, counting what the write
/// committed and skipping payloads whose hash already matches the record on
/// disk.
fn live_anvil_save_region(
    region: LiveSaveRegion<'_>,
    timestamp: u32,
    hashes: &mut HashMap<AnvilPersistedKey, u64>,
    summary: &mut AnvilSaveSummary,
) -> Result<(), String> {
    let LiveSaveRegion {
        dir,
        dim,
        rx,
        rz,
        chunks,
        snapshot,
    } = region;
    // Same guard as the exporter: an unregistered dimension's overlay data has
    // nowhere to go in vanilla's tree. Skipping that region with a diagnostic
    // keeps every other dimension's edits durable, which is the point of a
    // save — panicking here, or failing the save, would trade the whole world
    // for one dimension that cannot be written at all.
    let Some(rel) = anvil_dim_region_dir(dim) else {
        eprintln!("[spine] dimension {dim:?} has no anvil region directory; skipping it");
        return Ok(());
    };
    let region_dir = dir.join(rel);
    std::fs::create_dir_all(&region_dir)
        .map_err(|e| format!("cannot create {}: {e}", region_dir.display()))?;
    let region_path = region_dir.join(format!("r.{rx}.{rz}.mca"));
    // Merge, never blindly overwrite: an existing region file keeps its
    // untouched chunks; one that fails to read aborts the save outright — a
    // partial file must never replace a good one. Only the dirty slots are
    // decoded for the hash compare; every other slot is copied as its raw
    // sector run by the updater, so a one-chunk edit no longer pays the
    // 1,024-slot inflate/NBT/deflate cost.
    let wanted: HashSet<(i32, i32)> = chunks.iter().copied().collect();
    let (existing, on_disk) = read_region_file_selected(&region_path, &wanted)?;
    let mut updates: HashMap<(i32, i32), AnvilChunkRecord> = HashMap::new();
    let mut committed_hashes: Vec<(AnvilPersistedKey, u64)> = Vec::new();
    for (cx, cz) in chunks {
        let overlay = snapshot.get(&(dim, cx, cz)).cloned().unwrap_or_default();
        let chunk = anvil_live_chunk(
            dim,
            cx,
            cz,
            ANVIL_DATA_VERSION,
            &overlay,
            // The same records an incremental flush writes: imported tags, signs
            // and spawners plus every live container. Encoding only the imported
            // half here is what dropped materialized chests on `/save-all`.
            snapshot_chunk_block_entities(dim, cx, cz),
        );
        let fresh_nbt = anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4);
        let fresh_hash = anvil_nbt_fingerprint(&fresh_nbt);
        // Dirty-but-identical: the payload on disk already holds exactly this
        // content, so re-encoding and rewriting it would be pure SSD wear. The
        // on-disk record (its timestamp, its compression flavour, every
        // preserved field) stays untouched.
        let key: AnvilPersistedKey = (dir.to_path_buf(), dim, cx, cz);
        if anvil_payload_unchanged(
            key.clone(),
            fresh_hash,
            on_disk.get(&(cx, cz)).map(|record| &record.nbt),
            hashes,
        ) {
            summary.skipped_unchanged_writes += 1;
            continue;
        }
        updates.insert(
            (cx, cz),
            AnvilChunkRecord {
                timestamp,
                compression: 2,
                nbt: fresh_nbt,
            },
        );
        committed_hashes.push((key, fresh_hash));
        summary.chunks_written += 1;
    }
    if !updates.is_empty() {
        update_region_file_raw_with_existing(&region_path, &updates, existing.as_deref())?;
        summary.region_files += 1;
        summary.region_bytes_written = summary
            .region_bytes_written
            .saturating_add(anvil_file_len(&region_path));
        // The new payload is only "persisted" once the rename landed.
        for (key, hash) in committed_hashes {
            hashes.insert(key, hash);
        }
    }
    Ok(())
}

/// File length for `region_bytes_written` accounting; `0` when the file is
/// missing (first write) or unreadable (the subsequent error path reports
/// the real problem).
fn anvil_file_len(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// What one incremental autosave tick did: how many dirty chunks were newly
/// enqueued and what the budgeted drain spent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AnvilIncrementalSaveSummary {
    newly_queued: usize,
    drain: IncrementalDrainStats,
}

/// One incremental autosave step: every dirty overlay chunk is enqueued
/// (idempotent, oldest-first), then the oldest pending chunks flush through
/// `flush_single_chunk_to_anvil_dir` until the `IncrementalSaveBudget` caps
/// trip. This is the autosave path that replaces the classic every-5-minutes
/// 100-400ms world-save stall with bounded per-tick work; `/save-all` and
/// shutdown keep calling `live_anvil_save_dir`, which drains everything.
fn live_anvil_save_tick(dir: &std::path::Path) -> Result<AnvilIncrementalSaveSummary, String> {
    let snapshot: HashMap<DimChunkKey, usize> = world()
        .read_all()
        .iter()
        .filter(|(&(dim, _, _), _)| anvil_dim_region_dir(dim).is_some())
        .map(|(key, edits)| (*key, edits.len()))
        .collect();
    let mut summary = AnvilIncrementalSaveSummary::default();
    {
        let mut queue = anvil_lock(anvil_incremental_saves());
        for (&(dim, cx, cz), cells) in &snapshot {
            // Pacing estimate only: ~8 bytes per overlay cell plus one sector
            // of header/NBT slack bounds the tick's byte leg within an order
            // of magnitude of the true payload.
            let est_bytes = cells.saturating_mul(8).saturating_add(4096);
            if queue.mark_dirty(dim, cx, cz, est_bytes) {
                summary.newly_queued += 1;
            }
        }
        summary.drain = queue.drain_budgeted(|item| {
            flush_single_chunk_to_anvil_dir_outcome(dir, item.dim, item.cx, item.cz)
        })?;
    }
    Ok(summary)
}

// ---------- single-chunk flush / reload (live region-scoped unloader) ----------

/// The `{id, x, y, z}` compound fields at `(x, y, z)` in `by_pos`, inserting a
/// fresh record when the position has none yet. A record this same position
/// already carried survives — under the live values, so a save never loses a key
/// the codec does not model — unless it names another block entity. Every tag
/// the block-entity writers produce is a compound, so a non-compound here can
/// only be a foreign record and is replaced rather than patched.
fn anvil_be_fields<'a>(
    by_pos: &'a mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
    x: i32,
    y: i32,
    z: i32,
    id: &str,
) -> Option<&'a mut std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>> {
    // A tag an import parked here is kept only while it names the block entity
    // the live store writes: its unmodeled keys (`CustomName`, a mod's own
    // payload) then still belong to this block, while a tag for a block the
    // runtime replaced would relabel the live contents (`chest` -> `hopper`) or
    // resurrect dead state.
    let same_entity = by_pos
        .get(&(x, y, z))
        .is_some_and(|entity| anvil_str(entity, "id").as_deref() == Some(id));
    if !same_entity {
        by_pos.remove(&(x, y, z));
    }
    let entity = by_pos.entry((x, y, z)).or_insert_with(|| {
        anvil_obj(&[
            ("id", anvil_s(id)),
            ("x", AnvilNbt::Int(x)),
            ("y", AnvilNbt::Int(y)),
            ("z", AnvilNbt::Int(z)),
        ])
    });
    match entity {
        AnvilNbt::Compound(fields) => Some(fields),
        _ => None,
    }
}

/// The block-entity `id` a live store writes for the block at `(x, y, z)`: the
/// block's own registry name when a store kind owns it (a hopper keeps
/// `minecraft:hopper`, a trapped chest keeps `minecraft:trapped_chest`), else
/// the store's fallback id so the record still re-hydrates to the right store.
fn live_chunk_be_id(dim: DimId, x: i32, y: i32, z: i32, fallback: &str) -> String {
    breg()
        .and_then(|reg| {
            let name = reg.name_of(block_at_dim(dim, x, y, z));
            crate::generation_payload::ContainerKind::for_block(name).map(|_| name.to_string())
        })
        .unwrap_or_else(|| fallback.to_string())
}

/// Every block-entity record one chunk's save has to carry: what
/// `anvil_export_block_entities` already answers (imported tags, generated
/// spawners, sign text) plus the live stores that pass cannot see — the
/// `live_block_entities` payloads (beacon, lectern, decorated pot, …) and the
/// container stores' `Items` (chests/barrels/hoppers in `chests()`, the
/// three-stack furnace records, the five-stack brewing stands) — with a pending
/// `LootTable` merged into the same position's compound.
///
/// Read-only: no store is evicted, cleared or consumed, so a `/save-all` full
/// save and an incremental chunk flush encode the same records from the same
/// state and every live container stays in memory afterwards. Positions dedup
/// live-over-imported, so a container the runtime has touched wins over the tag
/// an earlier import parked. Each store is copied into a local `Vec` and its
/// guard dropped before the next one is taken, so no two global locks are ever
/// held at the same time.
fn snapshot_chunk_block_entities(dim: DimId, cx: i32, cz: i32) -> Vec<AnvilNbt> {
    let mut by_pos: std::collections::BTreeMap<(i32, i32, i32), AnvilNbt> = Default::default();
    for entity in anvil_export_block_entities(dim, cx, cz) {
        if let (Some(x), Some(y), Some(z)) = (
            anvil_i32(&entity, "x"),
            anvil_i32(&entity, "y"),
            anvil_i32(&entity, "z"),
        ) {
            by_pos.insert((x, y, z), entity);
        }
    }
    snapshot_live_entity_records(dim, cx, cz, &mut by_pos);
    // Positions whose contents already materialized: a `LootTable` must not be
    // written next to live `Items`, or a reload would roll the table over the
    // real contents.
    let mut items_at = HashSet::new();
    snapshot_chest_records(dim, cx, cz, &mut by_pos, &mut items_at);
    snapshot_furnace_records(dim, cx, cz, &mut by_pos, &mut items_at);
    snapshot_brewing_stand_records(dim, cx, cz, &mut by_pos, &mut items_at);
    snapshot_command_block_records(dim, cx, cz, &mut by_pos);
    // The pending pass skips those positions, so an imported tag that still
    // named a table loses it here instead of shipping both.
    for pos in &items_at {
        if let Some(AnvilNbt::Compound(fields)) = by_pos.get_mut(pos) {
            fields.remove(&crate::nbt::NbtString::text("LootTable"));
            fields.remove(&crate::nbt::NbtString::text("LootTableSeed"));
        }
    }
    snapshot_pending_loot_records(dim, cx, cz, &mut by_pos, &items_at);
    by_pos.into_values().collect()
}

fn anvil_in_chunk(cx: i32, cz: i32, x: i32, z: i32) -> bool {
    x >> 4 == cx && z >> 4 == cz
}

/// Merge the live block-entity payloads (`beacon`, `lectern`, …) the export pass
/// cannot see for one chunk into the position map.
fn snapshot_live_entity_records(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
) {
    // The keys are taken before any payload: `live_block_entity_snapshot` locks
    // the store itself, and no guard may be held across that call.
    let keys: Vec<DimBlockPos> = anvil_lock(live_block_entities())
        .entries
        .keys()
        .copied()
        .filter(|&(d, x, _, z)| d == dim && anvil_in_chunk(cx, cz, x, z))
        .collect();
    for key @ (_, x, y, z) in keys {
        if let Some((_, tag)) = live_block_entity_snapshot(key) {
            snapshot_put_live_record(by_pos, (x, y, z), tag);
        }
    }
}

/// Put one live record at its position, keeping the keys an imported tag carried
/// for the same block entity. A tag naming a different entity describes a block
/// the runtime replaced, so it is dropped whole rather than merged into state it
/// no longer describes.
fn snapshot_put_live_record(
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
    pos: (i32, i32, i32),
    live: AnvilNbt,
) {
    let live_id = live.get("id").and_then(anvil_str_of);
    let same_entity = live_id.is_some()
        && by_pos
            .get(&pos)
            .and_then(|imported| imported.get("id").and_then(anvil_str_of))
            == live_id;
    let live = match (same_entity, by_pos.remove(&pos), live) {
        (true, Some(AnvilNbt::Compound(imported)), AnvilNbt::Compound(mut fields)) => {
            for (name, value) in imported {
                fields.entry(name).or_insert(value);
            }
            AnvilNbt::Compound(fields)
        }
        (_, _, live) => live,
    };
    by_pos.insert(pos, live);
}

/// Merge the chest/barrel/hopper stores' `Items` for one chunk, recording the
/// positions whose contents are real.
fn snapshot_chest_records(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
    items_at: &mut HashSet<(i32, i32, i32)>,
) {
    let entries: Vec<(DimBlockPos, HashMap<i16, Stack>)> = anvil_lock(chests())
        .iter()
        .filter_map(|(key, slots)| match key {
            ContainerKey::Block(pos) if pos.0 == dim && anvil_in_chunk(cx, cz, pos.1, pos.3) => {
                Some((*pos, slots.clone()))
            }
            _ => None,
        })
        .collect();
    for ((_, x, y, z), slots) in entries {
        let id = live_chunk_be_id(dim, x, y, z, "minecraft:chest");
        if let Some(fields) = anvil_be_fields(by_pos, x, y, z, &id) {
            anvil_put(fields, "Items", stacks_to_items_nbt(&slots));
            items_at.insert((x, y, z));
        }
    }
}

/// Merge the three-slot furnace stores, including their burn/cook progress.
fn snapshot_furnace_records(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
    items_at: &mut HashSet<(i32, i32, i32)>,
) {
    let entries: Vec<(DimBlockPos, Furnace)> = anvil_lock(furnaces())
        .iter()
        .filter(|&(&(d, x, _, z), _)| d == dim && anvil_in_chunk(cx, cz, x, z))
        .map(|(key, fr)| (*key, clone_furnace_for_footer(fr)))
        .collect();
    for ((_, x, y, z), fr) in entries {
        let id = live_chunk_be_id(dim, x, y, z, "minecraft:furnace");
        let Some(fields) = anvil_be_fields(by_pos, x, y, z, &id) else {
            continue;
        };
        let mut slots = HashMap::new();
        for (slot, stack) in [(0i16, &fr.input), (1, &fr.fuel), (2, &fr.output)] {
            if stack.1 > 0 {
                slots.insert(slot, stack.clone());
            }
        }
        anvil_put(fields, "Items", stacks_to_items_nbt(&slots));
        anvil_put(
            fields,
            "BurnTime",
            AnvilNbt::Short(fr.burn_left.clamp(0, i32::from(i16::MAX)) as i16),
        );
        anvil_put(
            fields,
            "CookTime",
            AnvilNbt::Short(fr.progress.clamp(0, i32::from(i16::MAX)) as i16),
        );
        // Vanilla `saveAdditional` keys: `CookTimeTotal`, `Xp`, and the
        // per-recipe smelt ledger. `RecipesUsed` itself is keyed by recipe id
        // strings the u64 ledger keys cannot reproduce, so the ledger rides
        // under a Megu key vanilla ignores rather than writing malformed ids.
        anvil_put(fields, "CookTimeTotal", AnvilNbt::Int(fr.cook_total));
        if fr.xp > 0.0 {
            anvil_put(fields, "Xp", AnvilNbt::Float(fr.xp.to_bits()));
        }
        let ledger = furnace_xp_ledger((dim, x, y, z));
        if !ledger.is_empty() {
            anvil_put(
                fields,
                "MeguXpUsed",
                anvil_list(
                    ledger
                        .iter()
                        .map(|&(key, count, xp)| {
                            anvil_obj(&[
                                ("k", AnvilNbt::Long(key as i64)),
                                ("count", AnvilNbt::Int(count as i32)),
                                ("xp", AnvilNbt::Float(xp.to_bits())),
                            ])
                        })
                        .collect(),
                ),
            );
        }
        items_at.insert((x, y, z));
    }
}

/// Merge live command-block records as `minecraft:command_block` entities with
/// the `CommandBlockEntity` NBT fields vanilla writes (`Command`,
/// `SuccessCount`, `TrackOutput`, `LastOutput`, `conditionMet`, `auto`,
/// `UpdateLastExecution`). Mode/facing/conditional stay on the block state.
fn snapshot_command_block_records(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
) {
    let records = command_block_save_records();
    for ((d, x, y, z), save) in records {
        if d != dim || !anvil_in_chunk(cx, cz, x, z) {
            continue;
        }
        let Some(fields) = anvil_be_fields(by_pos, x, y, z, "minecraft:command_block") else {
            continue;
        };
        anvil_put(fields, "Command", anvil_s(&save.command));
        anvil_put(fields, "SuccessCount", AnvilNbt::Int(save.success_count));
        anvil_put(fields, "TrackOutput", AnvilNbt::Byte(i8::from(save.track_output)));
        anvil_put(fields, "LastOutput", anvil_s(&save.last_output));
        anvil_put(fields, "conditionMet", AnvilNbt::Byte(i8::from(save.condition_met)));
        anvil_put(fields, "auto", AnvilNbt::Byte(i8::from(save.automatic)));
        anvil_put(
            fields,
            "UpdateLastExecution",
            AnvilNbt::Byte(i8::from(save.update_last_execution)),
        );
    }
}

/// Merge the five-slot brewing-stand stores with their brew/fuel counters.
fn snapshot_brewing_stand_records(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
    items_at: &mut HashSet<(i32, i32, i32)>,
) {
    let entries: Vec<(DimBlockPos, HashMap<i16, Stack>, u16, u8)> =
        anvil_lock(live_brewing_stands())
            .iter()
            .filter(|&(&(d, x, _, z), _)| d == dim && anvil_in_chunk(cx, cz, x, z))
            .map(|(key, live)| {
                let slots = live
                    .menu
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, stack)| stack.1 > 0)
                    .map(|(slot, stack)| (slot as i16, stack.clone()))
                    .collect();
                (*key, slots, live.stand.brew_time, live.stand.fuel)
            })
            .collect();
    for ((_, x, y, z), slots, brew_time, fuel) in entries {
        let Some(fields) = anvil_be_fields(by_pos, x, y, z, "minecraft:brewing_stand") else {
            continue;
        };
        anvil_put(fields, "Items", stacks_to_items_nbt(&slots));
        anvil_put(
            fields,
            "BrewTime",
            AnvilNbt::Short(i32::from(brew_time).clamp(0, i32::from(i16::MAX)) as i16),
        );
        anvil_put(
            fields,
            "Fuel",
            AnvilNbt::Byte(i8::try_from(fuel).unwrap_or(i8::MAX)),
        );
        items_at.insert((x, y, z));
    }
}

/// Merge pending `LootTable`s for positions whose contents never materialized:
/// writing one beside live `Items` would roll the table over real contents.
fn snapshot_pending_loot_records(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_pos: &mut std::collections::BTreeMap<(i32, i32, i32), AnvilNbt>,
    items_at: &HashSet<(i32, i32, i32)>,
) {
    let entries: Vec<(DimBlockPos, PendingBlockLoot)> = anvil_lock(pending_block_loot())
        .iter()
        .filter(|&(&(d, x, _, z), _)| d == dim && anvil_in_chunk(cx, cz, x, z))
        .map(|(key, loot)| (*key, loot.clone()))
        .collect();
    for ((_, x, y, z), loot) in entries {
        if items_at.contains(&(x, y, z)) {
            continue;
        }
        let id = live_chunk_be_id(dim, x, y, z, "minecraft:chest");
        let Some(fields) = anvil_be_fields(by_pos, x, y, z, &id) else {
            continue;
        };
        anvil_put(fields, "LootTable", anvil_s(&loot.loot_table));
        if let Some(seed) = loot.loot_seed {
            anvil_put(fields, "LootTableSeed", AnvilNbt::Long(seed));
        }
    }
}

/// Flush exactly one chunk's live state into `dir`'s vanilla region file: the
/// overlay edits land on the generated base (`anvil_export_sections`) and the
/// merged live block entities ride in `block_entities`, merged into the
/// existing `r.<rx>.<rz>.mca` so every other chunk already on disk stays
/// untouched — a clean chunk in the same region keeps its record byte-for-byte.
/// The write goes through `anvil_atomic_write`'s fsync-then-rename, so a crash
/// leaves either the old file or the new one, never a partial. Returns the
/// number of overlay cells flushed.
fn flush_single_chunk_to_anvil_dir(
    dir: &std::path::Path,
    dim: DimId,
    cx: i32,
    cz: i32,
) -> Result<usize, String> {
    Ok(flush_single_chunk_to_anvil_dir_outcome(dir, dim, cx, cz)?.blocks_flushed)
}

/// `flush_single_chunk_to_anvil_dir` plus the persistence counters the
/// incremental save queue needs: bytes committed and whether the flush was a
/// content-hash skip (`blocks_flushed` still reports the preserved overlay
/// cells either way — they are durable, the write was just unnecessary).
fn flush_single_chunk_to_anvil_dir_outcome(
    dir: &std::path::Path,
    dim: DimId,
    cx: i32,
    cz: i32,
) -> Result<AnvilChunkFlushOutcome, String> {
    // Keep the selected read and raw merge/write in the same transaction.
    let _transaction = anvil_save_transaction_lock();
    let rel = anvil_dim_region_dir(dim)
        .ok_or_else(|| format!("dimension {dim:?} has no anvil region directory"))?;
    let region_dir = dir.join(rel);
    std::fs::create_dir_all(&region_dir)
        .map_err(|e| format!("cannot create {}: {e}", region_dir.display()))?;
    let region_path = region_dir.join(format!("r.{}.{}.mca", cx.div_euclid(32), cz.div_euclid(32)));
    // Merge, never blindly overwrite: an existing region file keeps its other
    // chunks; one that fails to read aborts the flush outright — a partial file
    // must never replace a good one. Only this chunk's slot is decoded for the
    // hash compare; every other slot is copied as its raw sector run.
    let wanted = HashSet::from([(cx, cz)]);
    let (existing, on_disk) = read_region_file_selected(&region_path, &wanted)?;
    let overlay = world().get_cloned(&(dim, cx, cz)).unwrap_or_default();
    let flushed = overlay.len();
    let chunk = anvil_live_chunk(
        dim,
        cx,
        cz,
        ANVIL_DATA_VERSION,
        &overlay,
        snapshot_chunk_block_entities(dim, cx, cz),
    );
    let fresh_nbt = anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4);
    let fresh_hash = anvil_nbt_fingerprint(&fresh_nbt);
    let key: AnvilPersistedKey = (dir.to_path_buf(), dim, cx, cz);
    let mut outcome = AnvilChunkFlushOutcome {
        blocks_flushed: flushed,
        bytes_written: 0,
        skipped_unchanged: false,
    };
    {
        let mut hashes = anvil_lock(anvil_persisted_hashes());
        if anvil_payload_unchanged(
            key.clone(),
            fresh_hash,
            on_disk.get(&(cx, cz)).map(|record| &record.nbt),
            &mut hashes,
        ) {
            outcome.skipped_unchanged = true;
            return Ok(outcome);
        }
        let timestamp = anvil_region_timestamp();
        let mut updates = HashMap::new();
        updates.insert(
            (cx, cz),
            AnvilChunkRecord {
                timestamp,
                compression: 2,
                nbt: fresh_nbt,
            },
        );
        update_region_file_raw_with_existing(&region_path, &updates, existing.as_deref())?;
        outcome.bytes_written = anvil_file_len(&region_path);
        hashes.insert(key, fresh_hash);
    }
    Ok(outcome)
}

#[cfg(test)]
mod anvil_chunk_reload_testsupport {
    use super::*;

    /// A live brewing stand rebuilt from its vanilla `Items`/`BrewTime`/`Fuel`
    /// record: the menu keeps the raw stacks and the stand state is re-derived
    /// from them exactly the way `LiveBrewingStand::tick` derives it each pass.
    fn live_brewing_stand_from_nbt(entity: &AnvilNbt, slots: &HashMap<i16, Stack>) -> LiveBrewingStand {
        let mut menu_slots: [Stack; 5] = Default::default();
        for (&slot, stack) in slots {
            if let Ok(index) = usize::try_from(slot) {
                if let Some(target) = menu_slots.get_mut(index) {
                    *target = stack.clone();
                }
            }
        }
        let ingredient = item_to_name(menu_slots[3].0)
            .and_then(BrewingIngredient::from_item)
            .filter(|_| menu_slots[3].1 > 0)
            .map(|item| (item, menu_slots[3].1));
        LiveBrewingStand {
            stand: BrewingStand {
                bottles: [
                    live_potion_stack(&menu_slots[0]),
                    live_potion_stack(&menu_slots[1]),
                    live_potion_stack(&menu_slots[2]),
                ],
                ingredient,
                blaze_powder: menu_slots[4].1,
                fuel: anvil_num(entity, "Fuel", 0).clamp(0, i64::from(u8::MAX)) as u8,
                brew_time: anvil_num(entity, "BrewTime", 0).clamp(0, i64::from(u16::MAX)) as u16,
                active_ingredient: None,
            },
            menu: BrewingMenu { slots: menu_slots },
        }
    }


    /// Re-home one flushed chunk's `block_entities` into the live stores: `Items`
    /// records go to `chests()`/`furnaces()`/`live_brewing_stands()` by the
    /// record's container kind, sign text to `signs()`, an unspent `LootTable` back
    /// to `pending_block_loot()`, and store-owned kinds (beacon, decorated pot, …)
    /// to `live_block_entities()`. Every record also lands in
    /// `anvil_block_entities()`: what no live store owns is still re-exported
    /// verbatim, so a flush -> reload -> flush cycle loses no tag — the same
    /// treatment `apply_anvil_import` gives an imported chunk.
    fn apply_chunk_block_entities(dim: DimId, entities: &[AnvilNbt]) {
        for entity in entities {
            let (Some(x), Some(y), Some(z)) = (
                anvil_i32(entity, "x"),
                anvil_i32(entity, "y"),
                anvil_i32(entity, "z"),
            ) else {
                continue;
            };
            let key: DimBlockPos = (dim, x, y, z);
            let id = anvil_str(entity, "id").unwrap_or_default();
            anvil_lock(anvil_block_entities()).insert(key, entity.clone());
            if id.ends_with(":sign") || id.ends_with(":hanging_sign") {
                apply_chunk_sign(key, entity);
            }
            if id == "minecraft:command_block" {
                apply_chunk_command_block(key, entity);
            }
            let _ = restore_live_block_entity(key, entity);
            // A `LootTable` next to materialized `Items` was already rolled: the
            // live container owns the cell, so only an Items-less record restores
            // a pending roll.
            if !apply_chunk_container(key, &id, entity) {
                apply_chunk_loot(key, &id, entity);
            }
        }
    }

    /// Re-home one sign/hanging-sign record's front/back text and flags.
    fn apply_chunk_sign(key: DimBlockPos, entity: &AnvilNbt) {
        let (dim, x, y, z) = key;
        // Captured before any store guard is taken, so the extras lock is never held
        // beside the sign-text or meta locks.
        anvil_remember_block_entity_extras(key, entity);
        let mut sign_map = anvil_lock(signs());
        let front = anvil_sign_lines(entity.get("front_text"));
        if front.iter().any(|line| !line.is_empty()) {
            sign_map.insert((dim, x, y, z, 1), front);
        }
        let back = anvil_sign_lines(entity.get("back_text"));
        if back.iter().any(|line| !line.is_empty()) {
            sign_map.insert((dim, x, y, z, 0), back);
        }
        drop(sign_map);
        let side_meta = |side: Option<&AnvilNbt>| SignSideMeta {
            color: side
                .and_then(|s| anvil_str(s, "color"))
                .unwrap_or_else(|| "black".to_string()),
            has_glowing_text: side
                .map(|s| anvil_num(s, "has_glowing_text", 0))
                .unwrap_or(0)
                != 0,
        };
        let meta = SignBlockMeta {
            front: side_meta(entity.get("front_text")),
            back: side_meta(entity.get("back_text")),
            is_waxed: anvil_num(entity, "is_waxed", 0) != 0,
        };
        anvil_lock(sign_meta()).insert((dim, x, y, z), meta);
    }

    /// Re-home one `minecraft:command_block` record's `CommandBlockEntity`
    /// fields; mode/facing/conditional re-derive from the block state inside
    /// `command_block_save_apply`, and a position that no longer holds a
    /// command block keeps no record.
    fn apply_chunk_command_block(key: DimBlockPos, entity: &AnvilNbt) {
        let (dim, x, y, z) = key;
        let save = CommandBlockSave {
            command: anvil_str(entity, "Command").unwrap_or_default(),
            track_output: anvil_num(entity, "TrackOutput", 0) != 0,
            last_output: anvil_str(entity, "LastOutput").unwrap_or_default(),
            automatic: anvil_num(entity, "auto", 0) != 0,
            success_count: anvil_num(entity, "SuccessCount", 0) as i32,
            condition_met: anvil_num(entity, "conditionMet", 0) != 0,
            update_last_execution: anvil_num(entity, "UpdateLastExecution", 1) != 0,
        };
        command_block_save_apply(dim, (x, y, z), &save);
    }

    /// Hand one record's `Items` to the store its container kind owns; `false` when
    /// no store took them (an unknown kind or no parseable `Items`).
    fn apply_chunk_container(key: DimBlockPos, id: &str, entity: &AnvilNbt) -> bool {
        use crate::generation_payload::ContainerKind;
        let Some(items) = entity.get("Items") else {
            return false;
        };
        let Ok(slots) = items_nbt_to_stacks(items) else {
            return false;
        };
        match ContainerKind::for_block(id) {
            Some(ContainerKind::Furnace) => {
                anvil_lock(furnaces()).insert(
                    key,
                    Furnace {
                        input: slots.get(&0).cloned().unwrap_or_default(),
                        fuel: slots.get(&1).cloned().unwrap_or_default(),
                        output: slots.get(&2).cloned().unwrap_or_default(),
                        burn_left: anvil_num(entity, "BurnTime", 0) as i32,
                        lit_duration: fuel_ticks(slots.get(&1).map_or(0, |s| s.0)),
                        cook_total: 0,
                        progress: anvil_num(entity, "CookTime", 0) as i32,
                        dirty: false,
                        xp: 0.0,
                        recipe_cache: CachedLookup::default(),
                        fuel_cache: CachedLookup::default(),
                    },
                );
                // `CookTimeTotal`, `Xp`, and the `MeguXpUsed` ledger land on the
                // record just placed; absent keys restore the zero defaults.
                let ledger = match entity.get("MeguXpUsed") {
                    Some(AnvilNbt::List(_, items)) => items
                        .iter()
                        .filter_map(|item| {
                            Some((
                                anvil_i64(item, "k")? as u64,
                                anvil_num(item, "count", 0) as u32,
                                anvil_f32(item, "xp")?,
                            ))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                restore_furnace_extras(
                    key,
                    anvil_i32(entity, "CookTimeTotal").unwrap_or(0),
                    anvil_f32(entity, "Xp").unwrap_or(0.0),
                    ledger,
                );
                wake_furnace_at(key.0, key.1, key.2, key.3);
                true
            }
            Some(_) => {
                anvil_lock(chests()).insert(ContainerKey::Block(key), slots);
                true
            }
            None if id == "minecraft:brewing_stand" => {
                anvil_lock(live_brewing_stands())
                    .insert(key, live_brewing_stand_from_nbt(entity, &slots));
                true
            }
            None => false,
        }
    }

    /// Restore one unspent `LootTable` for a position no live container owns.
    fn apply_chunk_loot(key: DimBlockPos, id: &str, entity: &AnvilNbt) {
        use crate::generation_payload::ContainerKind;
        let Some(table) = anvil_str(entity, "LootTable") else {
            return;
        };
        anvil_lock(pending_block_loot()).insert(
            key,
            PendingBlockLoot {
                kind: ContainerKind::for_block(id).unwrap_or(ContainerKind::Chest),
                loot_table: table,
                loot_seed: anvil_i64(entity, "LootTableSeed"),
            },
        );
    }

    /// Re-hydrate one chunk from `dir`'s vanilla region file: the stored sections
    /// become the live overlay (generated terrain included, which is what a flush
    /// wrote) and the block entities return to the stores that own them via
    /// `apply_chunk_block_entities`. `Ok(false)` when the region file or the chunk
    /// record does not exist — a chunk that was never flushed is a miss, not an
    /// error.
    pub(super) fn reload_single_chunk_from_anvil_dir(
        dir: &std::path::Path,
        dim: DimId,
        cx: i32,
        cz: i32,
    ) -> Result<bool, String> {
        let Some(rel) = anvil_dim_region_dir(dim) else {
            return Err(format!("dimension {dim:?} has no anvil region directory"));
        };
        let region_path =
            dir.join(rel)
                .join(format!("r.{}.{}.mca", cx.div_euclid(32), cz.div_euclid(32)));
        if !region_path.is_file() {
            return Ok(false);
        }
        let region = read_region_file(&region_path)?;
        let Some(record) = region.chunks.get(&(cx, cz)) else {
            return Ok(false);
        };
        let chunk = anvil_chunk_from_nbt(&record.nbt, (cx, cz))?;
        anvil_remember_chunk(dim, &chunk, &record.nbt);
        let edits = anvil_chunk_edits(&chunk, dim);
        let mut w = world().write(&(dim, cx, cz));
        if edits.is_empty() {
            w.remove(&(dim, cx, cz));
        } else {
            w.insert((dim, cx, cz), edits);
        }
        drop(w);
        apply_chunk_block_entities(dim, &chunk.block_entities);
        Ok(true)
    }

}

#[cfg(test)]
mod anvil_io_transaction_tests {
    use super::*;

    fn anvil_tmp_dir(tag: &str) -> std::path::PathBuf {
        static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("megu-anvil-{tag}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a04_concurrent_chunk_flushes_preserve_both_region_updates() {
        let _guard = crate::world_guard();
        world().write_all().clear();
        let dir = anvil_tmp_dir("a04-region-race");
        let start = std::sync::Arc::new(std::sync::Barrier::new(3));
        let mut workers = Vec::new();
        for cx in [0i32, 1] {
            let worker_dir = dir.clone();
            let worker_start = start.clone();
            workers.push(std::thread::spawn(move || {
                worker_start.wait();
                flush_single_chunk_to_anvil_dir(&worker_dir, DimId::Overworld, cx, 0)
                    .expect("concurrent chunk flush succeeds")
            }));
        }
        start.wait();
        for worker in workers {
            assert_eq!(worker.join().unwrap(), 0);
        }
        let region = read_region_file(&dir.join("region/r.0.0.mca")).unwrap();
        assert!(region.chunks.contains_key(&(0, 0)));
        assert!(region.chunks.contains_key(&(1, 0)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a04_concurrent_level_rotations_leave_valid_live_and_backup_files() {
                // Touches shared world-time or dimension-registry state.
        let _guard = crate::world_guard();
let dir = anvil_tmp_dir("a04-level-race");
        let path = dir.join("level.dat");
        let initial = anvil_level_dat_from_state("initial", ANVIL_DATA_VERSION);
        write_level_dat_rotating(&path, &initial).unwrap();

        let start = std::sync::Arc::new(std::sync::Barrier::new(5));
        let mut workers = Vec::new();
        for i in 0..4 {
            let worker_path = path.clone();
            let worker_start = start.clone();
            workers.push(std::thread::spawn(move || {
                let level = anvil_level_dat_from_state(&format!("writer-{i}"), ANVIL_DATA_VERSION);
                worker_start.wait();
                for _ in 0..8 {
                    write_level_dat_rotating(&worker_path, &level)
                        .expect("serialized level rotation succeeds");
                }
            }));
        }
        start.wait();
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(read_level_dat_path(&path).is_ok());
        assert!(read_level_dat_path(&dir.join("level.dat_old")).is_ok());
        assert!(!dir.join("level.dat_new").exists());

        // A backup-path failure must leave the live file usable and discard
        // the staged copy instead of losing the original during rollback.
        let before = std::fs::read(&path).unwrap();
        std::fs::remove_file(dir.join("level.dat_old")).unwrap();
        std::fs::create_dir(dir.join("level.dat_old")).unwrap();
        let replacement = anvil_level_dat_from_state("replacement", ANVIL_DATA_VERSION);
        assert!(write_level_dat_rotating(&path, &replacement).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!dir.join("level.dat_new").exists());
        assert!(read_level_dat_path(&path).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod anvil_io_tests {
    use super::anvil_vanilla_data_test_support::{anvil_storage_mode, AnvilStorageMode};
    use super::*;

    fn anvil_tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("megu-anvil-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_chunk_nbt(cx: i32, cz: i32) -> AnvilNbt {
        anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("xPos", AnvilNbt::Int(cx)),
            ("zPos", AnvilNbt::Int(cz)),
            ("yPos", AnvilNbt::Int(-4)),
            ("Status", anvil_s("minecraft:full")),
            (
                "sections",
                anvil_list(vec![anvil_obj(&[
                    ("Y", AnvilNbt::Byte(0)),
                    (
                        "block_states",
                        anvil_obj(&[(
                            "palette",
                            anvil_list(vec![anvil_obj(&[("Name", anvil_s("minecraft:stone"))])]),
                        )]),
                    ),
                    (
                        "biomes",
                        anvil_obj(&[("palette", anvil_list(vec![anvil_s("minecraft:plains")]))]),
                    ),
                ])]),
            ),
            (
                "block_entities",
                anvil_list(vec![anvil_obj(&[
                    ("id", anvil_s("minecraft:chest")),
                    ("x", AnvilNbt::Int(3)),
                    ("y", AnvilNbt::Int(70)),
                    ("z", AnvilNbt::Int(-2)),
                    ("LootTable", anvil_s("minecraft:chests/simple_dungeon")),
                ])]),
            ),
        ])
    }

    #[cfg(feature = "mod-suite")]
    #[test]
    fn anvil_take_world_snapshot_roundtrip() {
                // Touches shared world-time or dimension-registry state.
        let _guard = crate::world_guard();
let scratch = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/tmp")
            .join(format!("anvil-world-snapshot-{}", std::process::id()));
        let world_root = scratch.join("world");
        let backup_root = scratch.join("backups");
        let region_path = world_root.join("region/r.0.0.mca");
        std::fs::create_dir_all(region_path.parent().unwrap()).unwrap();
        write_level_dat_path(
            &world_root.join("level.dat"),
            &anvil_level_dat_from_state("snapshot-test", ANVIL_DATA_VERSION),
        )
        .unwrap();
        let mut region = AnvilRegion::default();
        region.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 17,
                compression: 2,
                nbt: sample_chunk_nbt(0, 0),
            },
        );
        write_region_file(&region_path, &region).unwrap();
        let initial_region = std::fs::read(&region_path).unwrap();

        let snapshot_id =
            anvil_take_world_snapshot(&world_root, &backup_root, "pre-import", 100).unwrap();
        let store =
            megu_state_store::world_snapshot::WorldSnapshotStore::new(&world_root, &backup_root)
                .unwrap();
        assert_eq!(
            store.verify_snapshot(&snapshot_id).unwrap().files_verified,
            2
        );
        assert_eq!(
            store.load_manifest(&snapshot_id).unwrap().mc_version,
            "1.21.1"
        );

        std::fs::write(&region_path, b"modified region").unwrap();
        std::fs::write(world_root.join("post-snapshot.dat"), b"new file").unwrap();
        anvil_verify_and_restore_world_snapshot(&world_root, &backup_root, &snapshot_id, 101)
            .unwrap();
        assert_eq!(std::fs::read(&region_path).unwrap(), initial_region);
        assert_eq!(read_region_file(&region_path).unwrap(), region);
        assert!(!world_root.join("post-snapshot.dat").exists());
        assert_eq!(
            store.verify_snapshot(&snapshot_id).unwrap().files_verified,
            2
        );

        write_level_dat_path(
            &world_root.join("level.dat"),
            &anvil_level_dat_from_state("snapshot-test", 5023),
        )
        .unwrap();
        let latest_snapshot_id =
            anvil_take_world_snapshot(&world_root, &backup_root, "pre-migration", 102).unwrap();
        assert_eq!(
            store.load_manifest(&latest_snapshot_id).unwrap().mc_version,
            "26.3"
        );
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn anvil_nbt_roundtrip_all_13_tag_types_and_rejects_truncation() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let empty_name = crate::nbt::NbtString(Vec::new());
        // TAG_End as a bare root: id byte 0, no name, no payload.
        let end_bytes = crate::nbt::write_named(&empty_name, &AnvilNbt::End).unwrap();
        assert_eq!(end_bytes, [0]);
        let (_, end) = crate::nbt::read_named(&end_bytes).unwrap();
        assert_eq!(end, AnvilNbt::End);

        // The other twelve inside one compound, with a nested compound+list to
        // exercise the recursive bounds checks.
        let all = anvil_obj(&[
            ("b", AnvilNbt::Byte(-8)),
            ("s", AnvilNbt::Short(-3000)),
            ("i", AnvilNbt::Int(-200_000)),
            ("l", AnvilNbt::Long(-9_000_000_000)),
            ("f", AnvilNbt::Float(1.5f32.to_bits())),
            ("d", AnvilNbt::Double((-0.25f64).to_bits())),
            ("ba", AnvilNbt::ByteArray(vec![0, 1, 250, 255])),
            ("str", anvil_s("héllo wörld")),
            (
                "list",
                AnvilNbt::List(3, vec![AnvilNbt::Int(1), AnvilNbt::Int(-7)]),
            ),
            (
                "compound",
                anvil_obj(&[
                    ("nested", anvil_s("x")),
                    ("empty_list", AnvilNbt::List(0, vec![])),
                ]),
            ),
            ("ia", AnvilNbt::IntArray(vec![1, -1, i32::MAX, i32::MIN])),
            ("la", AnvilNbt::LongArray(vec![1, -1, i64::MAX, i64::MIN])),
        ]);
        let bytes = crate::nbt::write_named(&crate::nbt::NbtString::text("root"), &all).unwrap();
        let (name, decoded) = crate::nbt::read_named(&bytes).unwrap();
        assert_eq!(name.to_utf8().unwrap(), "root");
        assert_eq!(decoded, all);
        // Every proper prefix must fail cleanly (no panic, no partial read).
        for cut in 0..bytes.len() {
            assert!(
                crate::nbt::read_named(&bytes[..cut]).is_err(),
                "prefix of {cut} bytes must not parse"
            );
        }
        // A declared collection length beyond the input must fail, not wrap.
        let mut bad = bytes.clone();
        let last = bad.len() - 1;
        bad[last] = 0x7f;
        assert!(crate::nbt::read_named(&bad[..bytes.len() - 3]).is_err());
        // Unknown tag id rejected.
        assert!(crate::nbt::read_named(&[99, 0, 0]).is_err());
        // Trailing bytes after a complete document rejected.
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(crate::nbt::read_named(&trailing).is_err());
    }

    #[test]
    fn anvil_bitpack_matches_vanilla_1_16_non_spanning_layout() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Width rule: max(4, ceillog2(len)) for blockstates, max(1, ...) for biomes.
        assert_eq!(anvil_bits_for(1, 4), 4);
        assert_eq!(anvil_bits_for(2, 4), 4);
        assert_eq!(anvil_bits_for(16, 4), 4);
        assert_eq!(anvil_bits_for(17, 4), 5);
        assert_eq!(anvil_bits_for(33, 4), 6);
        assert_eq!(anvil_bits_for(64, 4), 6);
        assert_eq!(anvil_bits_for(65, 4), 7);
        assert_eq!(anvil_bits_for(300, 4), 9);
        assert_eq!(anvil_bits_for(2, 1), 1);
        assert_eq!(anvil_bits_for(5, 1), 3);

        // 4-bit: 16 entries per long, 256 longs for 4096 cells.
        let values: Vec<u64> = (0..4096).map(|i| i as u64 % 16).collect();
        let packed = anvil_pack_longs(&values, 4);
        assert_eq!(packed.len(), 256);
        assert_eq!(
            packed[0] as u64,
            (0..16).fold(0u64, |w, j| w | (j as u64) << (j * 4))
        );
        assert_eq!(anvil_unpack_longs(&packed, 4, 4096).unwrap(), values);

        // 5-bit: 12 entries per long. Entry 11 is the last slot of word 0; entry
        // 12 starts word 1 at bit 0 — a spanning layout would put it at bit 55.
        let mut values = vec![0u64; 4096];
        values[11] = 31;
        values[12] = 31;
        let packed = anvil_pack_longs(&values, 5);
        assert_eq!(packed.len(), (4096usize.div_ceil(12)));
        assert_eq!(packed[0] as u64, 31u64 << 55);
        assert_eq!(packed[1] as u64 & 31, 31);
        assert_eq!(
            (packed[0] as u64) >> 60,
            0,
            "the 4 tail bits of a 5-bit word are unused"
        );
        assert_eq!(anvil_unpack_longs(&packed, 5, 4096).unwrap(), values);

        // 6-bit: 10 per long; boundary at index 10.
        let mut values = vec![0u64; 4096];
        values[9] = 63;
        values[10] = 63;
        let packed = anvil_pack_longs(&values, 6);
        assert_eq!(packed[0] as u64, 63u64 << 54);
        assert_eq!(packed[1] as u64 & 63, 63);
        assert_eq!(anvil_unpack_longs(&packed, 6, 4096).unwrap(), values);

        // 9-bit: 7 per long, one wasted tail bit; boundary at index 7.
        let mut values = vec![0u64; 4096];
        values[6] = 511;
        values[7] = 511;
        let packed = anvil_pack_longs(&values, 9);
        assert_eq!(packed.len(), 4096usize.div_ceil(7));
        assert_eq!(packed[0] as u64, 511u64 << 54);
        assert_eq!(
            (packed[0] as u64) >> 63,
            0,
            "the 64th bit of a 9-bit word is unused"
        );
        assert_eq!(packed[1] as u64 & 511, 511);
        assert_eq!(anvil_unpack_longs(&packed, 9, 4096).unwrap(), values);

        // Biome-scale arrays (64 cells) at small widths.
        for bits in [1u8, 2, 3, 4] {
            let values: Vec<u64> = (0..64).map(|i| i as u64 % (1 << bits)).collect();
            let packed = anvil_pack_longs(&values, bits);
            assert_eq!(anvil_unpack_longs(&packed, bits, 64).unwrap(), values);
        }
        // A short data array is an error, never a silent zero read.
        assert!(anvil_unpack_longs(&[0], 4, 4096).is_err());
        assert!(anvil_unpack_longs(&[0, 0], 0, 8).is_err());
        // A single-entry palette needs no data array at all (checked at the
        // section level: `anvil_pack_section` returns None for it).
        let mut palette = Vec::new();
        assert_eq!(anvil_pack_section(&[7u32; 4096], &mut palette), None);
        assert_eq!(palette, vec![7]);
        let mut palette = Vec::new();
        let mut cells = [7u32; 4096];
        cells[100] = 9;
        assert!(anvil_pack_section(&cells, &mut palette).is_some());
        assert_eq!(palette, vec![7, 9]);
    }

    #[test]
    fn anvil_mca_region_roundtrips_positive_and_negative_chunks_zlib_gzip_raw() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dir = anvil_tmp_dir("region");
        // r.-1.-1.mca: only chunk (-1,-1) belongs; r.0.0.mca: (0,0) and (31,31).
        assert_eq!(
            anvil_region_coords(&dir.join("r.-1.-1.mca")).unwrap(),
            (-1, -1)
        );
        assert_eq!((-1i32).div_euclid(32), -1);
        let negative_chunk = anvil_region_coords(&dir.join("r.-1.-1.mca")).unwrap().0;
        assert_eq!((negative_chunk & 31) + (negative_chunk & 31) * 32, 1023);

        let mut region_neg = AnvilRegion::default();
        region_neg.chunks.insert(
            (-1, -1),
            AnvilChunkRecord {
                timestamp: 0xdead_beef,
                compression: 2,
                nbt: sample_chunk_nbt(-1, -1),
            },
        );
        write_region_file(&dir.join("r.-1.-1.mca"), &region_neg).unwrap();

        let mut region_pos = AnvilRegion::default();
        region_pos.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 1,
                compression: 1,
                nbt: sample_chunk_nbt(0, 0),
            },
        );
        region_pos.chunks.insert(
            (31, 31),
            AnvilChunkRecord {
                timestamp: 0xffff_ffff,
                compression: 3,
                nbt: sample_chunk_nbt(31, 31),
            },
        );
        write_region_file(&dir.join("r.0.0.mca"), &region_pos).unwrap();

        // File shape: two 4 KiB tables then sector-aligned payload runs.
        let file = std::fs::read(dir.join("r.0.0.mca")).unwrap();
        assert_eq!(file.len() % ANVIL_SECTOR, 0);
        assert!(file.len() > 2 * ANVIL_SECTOR);
        // Slot 0 (chunk 0,0) is first: offset must be 2, gzip payload.
        let offset0 =
            (usize::from(file[0]) << 16) | (usize::from(file[1]) << 8) | usize::from(file[2]);
        assert_eq!(offset0, 2);
        assert_eq!(file[2 * ANVIL_SECTOR + 4], 1); // gzip compression byte
        assert_eq!(
            u32::from_be_bytes(file[ANVIL_SECTOR..ANVIL_SECTOR + 4].try_into().unwrap()),
            1
        ); // timestamp of chunk (0,0)
           // Slot 1023 (chunk 31,31): uncompressed marker byte.
        let slot1023 = 1023 * 4;
        let off31 = (usize::from(file[slot1023]) << 16)
            | (usize::from(file[slot1023 + 1]) << 8)
            | usize::from(file[slot1023 + 2]);
        assert!(off31 > 2);
        assert_eq!(file[off31 * ANVIL_SECTOR + 4], 3);

        let got_neg = read_region_file(&dir.join("r.-1.-1.mca")).unwrap();
        assert_eq!(got_neg, region_neg);
        let got_pos = read_region_file(&dir.join("r.0.0.mca")).unwrap();
        assert_eq!(got_pos, region_pos);
        // The stored block_entities list survived the full region round-trip.
        let entity = got_pos.chunks[&(0, 0)]
            .nbt
            .get("block_entities")
            .and_then(AnvilNbt::list)
            .and_then(|l| l.first())
            .unwrap();
        assert_eq!(anvil_str(entity, "id").as_deref(), Some("minecraft:chest"));
        assert_eq!(
            anvil_str(entity, "LootTable").as_deref(),
            Some("minecraft:chests/simple_dungeon")
        );

        // A chunk written to the wrong region name is refused before any byte.
        let mut bad = AnvilRegion::default();
        bad.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 0,
                compression: 2,
                nbt: sample_chunk_nbt(0, 0),
            },
        );
        assert!(write_region_file(&dir.join("r.-1.-1.mca"), &bad).is_err());
        // A file shorter than the two tables is truncated input, not a region.
        let tiny = dir.join("r.5.5.mca");
        std::fs::write(&tiny, [0u8; 100]).unwrap();
        assert!(read_region_file(&tiny).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anvil_level_dat_gzip_nbt_roundtrips_seed_gamerules_border_spawn_time() {
                // Touches shared world-time or dimension-registry state.
        let _guard = crate::world_guard();
let mut rules = Vec::new();
        for &(name, is_bool, default) in COMMAND_GAMERULE_DEFAULTS {
            rules.push((name, anvil_s(&anvil_gamerule_string(is_bool, default))));
        }
        let mut level = AnvilLevelDat {
            data: anvil_obj(&[
                ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
                ("version", AnvilNbt::Int(ANVIL_LEVEL_VERSION)),
                (
                    "Version",
                    anvil_obj(&[
                        ("Id", AnvilNbt::Int(ANVIL_DATA_VERSION)),
                        ("Name", anvil_s("1.21.1")),
                        ("Series", anvil_s("main")),
                        ("Snapshot", AnvilNbt::Byte(0)),
                    ]),
                ),
                ("LevelName", anvil_s("roundtrip world")),
                (
                    "WorldGenSettings",
                    anvil_obj(&[
                        ("seed", AnvilNbt::Long(-5_000_000_000)),
                        ("generate_features", AnvilNbt::Byte(1)),
                        ("bonus_chest", AnvilNbt::Byte(0)),
                        ("dimensions", anvil_level_dimensions()),
                    ]),
                ),
                ("SpawnX", AnvilNbt::Int(-120)),
                ("SpawnY", AnvilNbt::Int(64)),
                ("SpawnZ", AnvilNbt::Int(255)),
                ("SpawnAngle", AnvilNbt::Float(2.5f32.to_bits())),
                ("Time", AnvilNbt::Long(240_000)),
                ("DayTime", AnvilNbt::Long(17_500)),
                ("Difficulty", AnvilNbt::Byte(3)),
                ("DifficultyLocked", AnvilNbt::Byte(1)),
                ("GameType", AnvilNbt::Int(1)),
                ("raining", AnvilNbt::Byte(1)),
                ("rainTime", AnvilNbt::Int(6_000)),
                ("thundering", AnvilNbt::Byte(1)),
                ("thunderTime", AnvilNbt::Int(400)),
                ("BorderCenterX", AnvilNbt::Double(12.75f64.to_bits())),
                ("BorderCenterZ", AnvilNbt::Double((-40.5f64).to_bits())),
                ("BorderSize", AnvilNbt::Double(9_999.5f64.to_bits())),
                ("BorderWarningBlocks", AnvilNbt::Double(11.0f64.to_bits())),
                ("BorderWarningTime", AnvilNbt::Double(9.0f64.to_bits())),
                ("BorderDamagePerBlock", AnvilNbt::Double(0.4f64.to_bits())),
                ("BorderSafeZone", AnvilNbt::Double(7.5f64.to_bits())),
                ("GameRules", anvil_obj(&rules)),
            ]),
        };
        // A field the reader does not model still survives, verbatim.
        level.set("customField", anvil_s("kept"));

        let bytes = write_level_dat(&level).unwrap();
        assert_eq!(&bytes[..2], &[0x1f, 0x8b], "level.dat must be gzip");
        let got = read_level_dat(&bytes).unwrap();
        assert_eq!(got.data_version(), ANVIL_DATA_VERSION);
        assert_eq!(got.version_id(), ANVIL_LEVEL_VERSION);
        assert_eq!(got.level_name(), "roundtrip world");
        assert_eq!(got.seed(), -5_000_000_000);
        assert_eq!(got.spawn(), (-120, 64, 255, 2.5));
        assert_eq!(got.time(), 240_000);
        assert_eq!(got.day_time(), 17_500);
        assert_eq!(got.difficulty(), 3);
        assert!(got.difficulty_locked());
        assert_eq!(got.game_type(), 1);
        assert_eq!(got.weather(), (true, 6_000, true, 400));
        let (cx, cz, size, wb, wt, dmg, safe) = got.border();
        assert_eq!(
            (cx, cz, size, wb, wt, dmg, safe),
            (12.75, -40.5, 9_999.5, 11.0, 9.0, 0.4, 7.5)
        );
        let rules = got.game_rules();
        assert_eq!(rules.len(), COMMAND_GAMERULE_DEFAULTS.len());
        for &(name, is_bool, default) in COMMAND_GAMERULE_DEFAULTS {
            assert_eq!(
                rules[name].as_str(),
                anvil_gamerule_string(is_bool, default).as_str(),
                "rule {name}"
            );
        }
        assert_eq!(
            anvil_str(got.data(), "customField").as_deref(),
            Some("kept")
        );

        // Not gzip / not a Data compound / truncated input: all refused.
        assert!(read_level_dat(b"not gzip").is_err());
        assert!(read_level_dat(&bytes[..bytes.len() / 2]).is_err());
        let dir = anvil_tmp_dir("leveldat");
        write_level_dat_path(&dir.join("level.dat"), &level).unwrap();
        assert_eq!(read_level_dat_path(&dir.join("level.dat")).unwrap(), got);
        assert!(
            !dir.join("level.dat.tmp").exists(),
            "tmp file must be renamed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Snapshot-and-restore for every shared state export/import touches, so the
    /// test leaves the process the way it found it (the suite shares these).
    struct AnvilWorldFixture {
        seed: u64,
        spawn: (f64, f64, f64, f32),
        time: u64,
        difficulty: u8,
        raining: u64,
        thundering: u64,
        game_mode: u8,
        border: WorldBorderState,
        rules: HashMap<&'static str, i32>,
        rule_keep: u8,
        rule_day: u8,
        rule_weather: u8,
        rule_spawn: u8,
        rule_grief: u8,
        rule_regen: u8,
        rule_loot: u8,
        rule_cram: i32,
        world_snapshot: HashMap<DimChunkKey, HashMap<u32, u32>>,
        entities: HashMap<DimBlockPos, AnvilNbt>,
        sign_entries: Vec<(SignKey, Option<SignLines>)>,
    }

    impl AnvilWorldFixture {
        fn capture(sign_keys: &[SignKey]) -> Self {
            // One store per statement: a guard temporary inside the struct
            // literal would live until the whole fixture is built, holding the
            // spawn point, border, gamerules and block entities together.
            let w = world().read_all();
            let spawn = {
                let store = anvil_lock(&WORLD_SPAWN);
                *store
            };
            let border = {
                let store = anvil_lock(world_border());
                *store
            };
            let rules = {
                let store = anvil_lock(command_gamerules());
                store.clone()
            };
            let entities = {
                let store = anvil_lock(anvil_block_entities());
                store.clone()
            };
            let sign_entries: Vec<(SignKey, Option<SignLines>)> = {
                let store = anvil_lock(signs());
                sign_keys.iter().map(|&k| (k, store.get(&k).cloned())).collect()
            };
            Self {
                seed: WORLD_SEED.load(Ordering::Relaxed),
                spawn,
                time: WORLD_TIME.load(Ordering::Relaxed),
                difficulty: DIFFICULTY.load(Ordering::Relaxed),
                raining: RAINING.load(Ordering::Relaxed),
                thundering: THUNDERING.load(Ordering::Relaxed),
                game_mode: DEFAULT_GAME_MODE.load(Ordering::Relaxed),
                border,
                rules,
                rule_keep: GR_KEEP_INVENTORY.load(Ordering::Relaxed),
                rule_day: GR_DAYLIGHT_CYCLE.load(Ordering::Relaxed),
                rule_weather: GR_WEATHER_CYCLE.load(Ordering::Relaxed),
                rule_spawn: GR_MOB_SPAWNING.load(Ordering::Relaxed),
                rule_grief: GR_MOB_GRIEFING.load(Ordering::Relaxed),
                rule_regen: GR_NATURAL_REGEN.load(Ordering::Relaxed),
                rule_loot: GR_MOB_LOOT.load(Ordering::Relaxed),
                rule_cram: GR_MAX_ENTITY_CRAMMING.load(Ordering::Relaxed),
                world_snapshot: w.to_map(),
                entities,
                sign_entries,
            }
        }
    }

    impl std::ops::Drop for AnvilWorldFixture {
        fn drop(&mut self) {
            WORLD_SEED.store(self.seed, Ordering::Relaxed);
            *anvil_lock(&WORLD_SPAWN) = self.spawn;
            WORLD_TIME.store(self.time, Ordering::Relaxed);
            DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
            RAINING.store(self.raining, Ordering::Relaxed);
            THUNDERING.store(self.thundering, Ordering::Relaxed);
            DEFAULT_GAME_MODE.store(self.game_mode, Ordering::Relaxed);
            *anvil_lock(world_border()) = self.border;
            let restored = std::mem::take(&mut self.rules);
            for (&name, &val) in &restored {
                gamerule_atomic_store(name, val);
            }
            *anvil_lock(command_gamerules()) = restored;
            GR_KEEP_INVENTORY.store(self.rule_keep, Ordering::Relaxed);
            GR_DAYLIGHT_CYCLE.store(self.rule_day, Ordering::Relaxed);
            GR_WEATHER_CYCLE.store(self.rule_weather, Ordering::Relaxed);
            GR_MOB_SPAWNING.store(self.rule_spawn, Ordering::Relaxed);
            GR_MOB_GRIEFING.store(self.rule_grief, Ordering::Relaxed);
            GR_NATURAL_REGEN.store(self.rule_regen, Ordering::Relaxed);
            GR_MOB_LOOT.store(self.rule_loot, Ordering::Relaxed);
            GR_MAX_ENTITY_CRAMMING.store(self.rule_cram, Ordering::Relaxed);
            world().restore_all(std::mem::take(&mut self.world_snapshot));
            *anvil_lock(anvil_block_entities()) = std::mem::take(&mut self.entities);
            let mut s = anvil_lock(signs());
            for (key, entry) in self.sign_entries.drain(..) {
                match entry {
                    Some(lines) => {
                        s.insert(key, lines);
                    }
                    None => {
                        s.remove(&key);
                    }
                }
            }
        }
    }

    #[test]
    fn anvil_world_export_and_reimport_preserves_blocks_and_metadata() {
        let _guard = world_guard();
        let ow = (DimId::Overworld, 0i32, 0i32);
        let nether = (DimId::Nether, 0i32, 0i32);
        let end = (DimId::End, 0i32, 0i32);
        let sign_key: SignKey = (DimId::Overworld, 3, 80, 3, 1);
        let _fixture = AnvilWorldFixture::capture(&[sign_key]);

        // Distinctive edits across all three dims: (pos -> vanilla state).
        let grass = name_to_state("grass_block").expect("grass_block state");
        let stone = name_to_state("stone").expect("stone state");
        let netherrack = name_to_state("netherrack").expect("netherrack state");
        let end_stone = name_to_state("end_stone").expect("end_stone state");
        {
            // Replace the whole overlay (restored by the fixture) so the export
            // reports exactly the chunks this test planted.
            let mut w = world().write_all();
            w.clear();
            let mut ow_chunk = HashMap::new();
            ow_chunk.insert(local_idx(1, 70, 2), grass);
            ow_chunk.insert(local_idx(15, -64, 15), stone);
            w.insert(ow, ow_chunk);
            w.insert(nether, HashMap::from([(local_idx(2, 40, 3), netherrack)]));
            w.insert(end, HashMap::from([(local_idx(4, 50, 5), end_stone)]));
        }
        anvil_lock(anvil_block_entities()).clear();
        anvil_lock(signs()).insert(
            sign_key,
            [
                "first".into(),
                "second".into(),
                String::new(),
                "fourth".into(),
            ],
        );
        WORLD_SEED.store(0x1234_5678_9abc_def0, Ordering::Relaxed);
        *anvil_lock(&WORLD_SPAWN) = (12.5, 72.0, -34.5, 45.0);
        WORLD_TIME.store(131_000, Ordering::Relaxed);
        DIFFICULTY.store(3, Ordering::Relaxed);
        RAINING.store(5_000, Ordering::Relaxed);
        THUNDERING.store(300, Ordering::Relaxed);
        {
            let mut rules = anvil_lock(command_gamerules());
            rules.insert("keepInventory", 1);
            rules.insert("randomTickSpeed", 9);
        }
        GR_KEEP_INVENTORY.store(1, Ordering::Relaxed);
        gamerule_atomic_store("randomTickSpeed", 9);
        {
            let mut border = anvil_lock(world_border());
            border.center_x = 100.5;
            border.center_z = -20.25;
            border.old_size = 8_000.0;
            border.new_size = 8_000.0;
            border.lerp_duration_ms = 0;
            border.warning_blocks = 10;
            border.warning_time_secs = 20;
            border.damage_per_block = 0.5;
            border.damage_safe_zone = 7.0;
        }

        let out = anvil_tmp_dir("world");
        let report = export_anvil_world(&out).unwrap();
        assert!(report.level_written);
        assert_eq!(report.chunks_written, 3);
        assert_eq!(report.region_files, 3);
        for path in [
            out.join("level.dat"),
            out.join("region").join("r.0.0.mca"),
            out.join("DIM-1").join("region").join("r.0.0.mca"),
            out.join("DIM1").join("region").join("r.0.0.mca"),
        ] {
            assert!(path.is_file(), "missing {}", path.display());
        }

        // First import pass: metadata and per-dimension blocks.
        let imported = import_anvil_world(&out).unwrap();
        assert_eq!(imported.region_files, 3);
        assert!(
            imported.chunk_errors.is_empty(),
            "{:?}",
            imported.chunk_errors
        );
        let level = imported.level.as_ref().expect("level.dat imported");
        assert_eq!(level.data_version(), ANVIL_DATA_VERSION);
        assert_eq!(level.version_id(), ANVIL_LEVEL_VERSION);
        assert_eq!(level.seed(), 0x1234_5678_9abc_def0u64 as i64);
        assert_eq!(level.spawn(), (12, 72, -35, 45.0));
        assert_eq!(level.day_time(), 131_000);
        assert_eq!(level.difficulty(), 3);
        assert_eq!(level.weather(), (true, 5_000, true, 300));
        assert_eq!(level.game_rules()["keepInventory"], "true");
        assert_eq!(level.game_rules()["randomTickSpeed"], "9");
        let (bcx, bcz, bsz, wb, wt, dmg, safe) = level.border();
        assert_eq!(
            (bcx, bcz, bsz, wb, wt, dmg, safe),
            (100.5, -20.25, 8_000.0, 10.0, 20.0, 0.5, 7.0)
        );

        let find = |dim: DimId, cx: i32, cz: i32| {
            imported
                .chunks
                .iter()
                .find(|c| c.dim == dim && c.cx == cx && c.cz == cz)
                .unwrap_or_else(|| panic!("chunk ({dim:?}, {cx}, {cz}) not imported"))
        };
        let ow_chunk = find(DimId::Overworld, 0, 0);
        assert_eq!(ow_chunk.edits[&local_idx(1, 70, 2)], grass);
        assert_eq!(ow_chunk.edits[&local_idx(15, -64, 15)], stone);
        assert_eq!(ow_chunk.unknown_states, 0);
        assert_eq!(
            find(DimId::Nether, 0, 0).edits[&local_idx(2, 40, 3)],
            netherrack
        );
        assert_eq!(
            find(DimId::End, 0, 0).edits[&local_idx(4, 50, 5)],
            end_stone
        );
        // The exported chunk's NBT structure is vanilla-shaped.
        let section = read_region_file(&out.join("region").join("r.0.0.mca"))
            .unwrap()
            .chunks
            .remove(&(0, 0))
            .unwrap()
            .nbt;
        assert_eq!(anvil_i32(&section, "DataVersion"), Some(ANVIL_DATA_VERSION));
        assert_eq!(
            anvil_str(&section, "Status").as_deref(),
            Some("minecraft:full")
        );
        assert_eq!(anvil_i32(&section, "xPos"), Some(0));
        assert_eq!(anvil_i32(&section, "yPos"), Some(-4));
        let sign_entity = section
            .get("block_entities")
            .and_then(AnvilNbt::list)
            .unwrap()
            .iter()
            .find(|e| {
                anvil_str(e, "id").is_some_and(|id| id.ends_with("sign"))
                    && anvil_i32(e, "x") == Some(3)
                    && anvil_i32(e, "y") == Some(80)
                    && anvil_i32(e, "z") == Some(3)
            })
            .expect("sign block entity exported");
        let first_line = sign_entity
            .get("front_text")
            .and_then(|t| t.get("messages"))
            .and_then(AnvilNbt::list)
            .and_then(|m| m.first())
            .and_then(anvil_str_of)
            .unwrap();
        assert_eq!(first_line, "\"first\"");

        // Apply: the overlay answers for the imported cells, the sign text lands
        // in the live sign registry, and the entity is kept for re-export.
        apply_anvil_import(&imported);
        assert_eq!(overlay_block_dim(DimId::Overworld, 1, 70, 2), Some(grass));
        assert_eq!(overlay_block_dim(DimId::Nether, 2, 40, 3), Some(netherrack));
        assert_eq!(overlay_block_dim(DimId::End, 4, 50, 5), Some(end_stone));
        assert_eq!(WORLD_SEED.load(Ordering::Relaxed), 0x1234_5678_9abc_def0);
        assert_eq!(*anvil_lock(&WORLD_SPAWN), (12.5, 72.0, -34.5, 45.0));
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 131_000);
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 3);
        assert_eq!(RAINING.load(Ordering::Relaxed), 5_000);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 300);
        {
            let rules = anvil_lock(command_gamerules());
            assert_eq!(rules["keepInventory"], 1);
            assert_eq!(rules["randomTickSpeed"], 9);
        }
        assert_eq!(GR_KEEP_INVENTORY.load(Ordering::Relaxed), 1);
        {
            let b = *anvil_lock(world_border());
            assert_eq!(
                (b.center_x, b.center_z, b.new_size),
                (100.5, -20.25, 8_000.0)
            );
            assert_eq!((b.warning_blocks, b.warning_time_secs), (10, 20));
        }
        assert_eq!(
            anvil_lock(signs())[&sign_key][..2],
            ["first".to_string(), "second".to_string()]
        );
        assert!(anvil_lock(anvil_block_entities()).contains_key(&(DimId::Overworld, 3, 80, 3)));

        // Second cycle: export the now-applied world and re-import it; both the
        // blocks and the sign entity survive a full export -> import -> export
        // -> import pass.
        let out2 = anvil_tmp_dir("world2");
        let report2 = export_anvil_world(&out2).unwrap();
        assert!(report2.chunks_written >= 3);
        let imported2 = import_anvil_world(&out2).unwrap();
        let find2 = |dim: DimId, cx: i32, cz: i32| {
            imported2
                .chunks
                .iter()
                .find(|c| c.dim == dim && c.cx == cx && c.cz == cz)
                .unwrap_or_else(|| panic!("chunk ({dim:?}, {cx}, {cz}) not reimported"))
        };
        assert_eq!(
            find2(DimId::Overworld, 0, 0).edits[&local_idx(1, 70, 2)],
            grass
        );
        assert_eq!(
            find2(DimId::Nether, 0, 0).edits[&local_idx(2, 40, 3)],
            netherrack
        );
        assert_eq!(
            find2(DimId::End, 0, 0).edits[&local_idx(4, 50, 5)],
            end_stone
        );
        let level2 = imported2.level.as_ref().unwrap();
        assert_eq!(level2.seed(), 0x1234_5678_9abc_def0u64 as i64);
        assert_eq!(level2.day_time(), 131_000);
        find2(DimId::Overworld, 0, 0)
            .block_entities
            .iter()
            .find(|e| {
                anvil_str(e, "id").is_some_and(|id| id.ends_with("sign"))
                    && anvil_i32(e, "x") == Some(3)
                    && anvil_i32(e, "y") == Some(80)
                    && anvil_i32(e, "z") == Some(3)
            })
            .expect("sign entity survives re-export");

        let _ = std::fs::remove_dir_all(&out);
        let _ = std::fs::remove_dir_all(&out2);
    }

    #[test]
    fn anvil_data_version_table_classifies_every_known_milestone() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use AnvilSchemaVersion as V;
        for (schema, dv, name) in [
            (V::V1_20_4, 3700, "1.20.4"),
            (V::V1_20_6, 3839, "1.20.6"),
            (V::V1_21, 3953, "1.21"),
            (V::V1_21_1, 3955, "1.21.1"),
            (V::V1_21_3, 4082, "1.21.3"),
            (V::V1_21_4, 4189, "1.21.4"),
            (V::V1_21_5, 4325, "1.21.5"),
            (V::V26_3, 5023, "26.3"),
        ] {
            assert_eq!(schema.data_version(), dv);
            assert_eq!(schema.release_name(), name);
            assert_eq!(V::from_data_version(dv), schema);
        }
        use AnvilVersionSupport as S;
        // The codec's native format is exactly 1.21.1; 26.3 is the known
        // supported latest-vanilla target, not a second native format.
        assert_eq!(classify_anvil_data_version(ANVIL_DATA_VERSION), S::Native);
        // Every other milestone shares this codec's section schema.
        for dv in [3700, 3839, 3953, 4082, 4189, 4325, 5023] {
            assert_eq!(
                classify_anvil_data_version(dv),
                S::Compatible,
                "milestone {dv}"
            );
        }
        // Snapshot DataVersions between milestones classify the same way.
        for dv in [3701, 3838, 3954, 4000, 4188, 4190, 4324, 4326, 4400, 5022] {
            assert_eq!(
                classify_anvil_data_version(dv),
                S::Compatible,
                "snapshot {dv}"
            );
        }
        // Older than the table or a corrupt/absent value: legacy, not native.
        for dv in [0, -1, 1343, 2566, 3465, 3699] {
            assert_eq!(
                classify_anvil_data_version(dv),
                S::LegacyUnsupported,
                "legacy {dv}"
            );
        }
        // Newer than the table: an unlisted release, never assumed readable.
        for dv in [5024, 5100, i32::MAX] {
            assert_eq!(
                classify_anvil_data_version(dv),
                S::FutureUnknown,
                "future {dv}"
            );
        }
    }

    #[test]
    fn anvil_chunk_decode_tolerates_optional_fields_and_records_diagnostics() {
        // A 1.21.4-stamped chunk: one ordinary section, one carrying only the
        // lowercase `y` spelling, one with no index at all (dropped + counted),
        // and no DataVersion sibling problems — the field list is optional.
        let sections = anvil_list(vec![
            anvil_obj(&[
                ("Y", AnvilNbt::Byte(0)),
                (
                    "block_states",
                    anvil_obj(&[(
                        "palette",
                        anvil_list(vec![anvil_obj(&[("Name", anvil_s("minecraft:stone"))])]),
                    )]),
                ),
            ]),
            // Lowercase `y`: placed like `Y`; no block_states/biomes at all.
            anvil_obj(&[("y", AnvilNbt::Byte(-1))]),
            // No index of either spelling: unplaceable, dropped + counted.
            anvil_obj(&[("block_states", anvil_obj(&[]))]),
        ]);
        let nbt = anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(4189)),
            ("xPos", AnvilNbt::Int(0)),
            ("zPos", AnvilNbt::Int(0)),
            ("sections", sections),
        ]);
        let chunk = anvil_chunk_from_nbt(&nbt, (0, 0)).unwrap();
        assert_eq!(chunk.data_version, 4189);
        assert_eq!(
            classify_anvil_data_version(chunk.data_version),
            AnvilVersionSupport::Compatible
        );
        assert_eq!(chunk.sections.len(), 2);
        assert_eq!((chunk.sections[0].y, chunk.sections[1].y), (0, -1));
        assert_eq!(chunk.dropped_sections, 1);

        // A missing/corrupt DataVersion decodes as 0 and classifies as legacy —
        // recorded, never treated as the native version.
        let nbt = anvil_obj(&[
            ("xPos", AnvilNbt::Int(1)),
            ("zPos", AnvilNbt::Int(1)),
            ("sections", anvil_list(vec![])),
        ]);
        let chunk = anvil_chunk_from_nbt(&nbt, (1, 1)).unwrap();
        assert_eq!(chunk.data_version, 0);
        assert_eq!(
            classify_anvil_data_version(chunk.data_version),
            AnvilVersionSupport::LegacyUnsupported
        );
        // A non-Byte `Y` is absent as far as the index is concerned: dropped.
        let nbt = anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            (
                "sections",
                anvil_list(vec![anvil_obj(&[("Y", anvil_s("7"))])]),
            ),
        ]);
        let chunk = anvil_chunk_from_nbt(&nbt, (0, 0)).unwrap();
        assert_eq!(chunk.sections.len(), 0);
        assert_eq!(chunk.dropped_sections, 1);
        // Structural errors inside a real section still fail the chunk.
        let nbt = anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            (
                "sections",
                anvil_list(vec![anvil_obj(&[
                    ("Y", AnvilNbt::Byte(0)),
                    ("block_states", anvil_obj(&[])),
                ])]),
            ),
        ]);
        assert!(anvil_chunk_from_nbt(&nbt, (0, 0)).is_err());
    }

    #[test]
    fn anvil_export_with_options_stamps_the_target_data_version() {
        let _guard = world_guard();
        let key = (DimId::Overworld, 0i32, 0i32);
        let _fixture = AnvilWorldFixture::capture(&[]);
        let stone = name_to_state("stone").expect("stone state");
        {
            let mut w = world().write_all();
            w.clear();
            w.insert(key, HashMap::from([(local_idx(1, 70, 2), stone)]));
        }
        let out = anvil_tmp_dir("world4189");
        let report = export_anvil_world_with_options(
            &out,
            &AnvilExportOptions {
                target_data_version: 4189,
                ..AnvilExportOptions::default()
            },
        )
        .unwrap();
        assert!(report.level_written);
        assert_eq!(report.chunks_written, 1);
        // level.dat carries the target version in both stamps plus its name.
        let level = read_level_dat_path(&out.join("level.dat")).unwrap();
        assert_eq!(level.data_version(), 4189);
        let version = level.data().get("Version").unwrap();
        assert_eq!(anvil_i32(version, "Id"), Some(4189));
        assert_eq!(anvil_str(version, "Name").as_deref(), Some("1.21.4"));
        // So does every chunk record.
        let region = read_region_file(&out.join("region").join("r.0.0.mca")).unwrap();
        let record = region.chunks.get(&(0, 0)).unwrap();
        assert_eq!(anvil_i32(&record.nbt, "DataVersion"), Some(4189));
        // Reimport: the foreign version is recorded in the diagnostics, the
        // blocks still decode, and nothing is counted unsupported.
        let imported = import_anvil_world(&out).unwrap();
        assert_eq!(imported.data_version_counts.get(&4189), Some(&1));
        assert_eq!(imported.unsupported_chunks, 0);
        assert_eq!(imported.dropped_sections, 0);
        assert!(
            imported.chunk_errors.is_empty(),
            "{:?}",
            imported.chunk_errors
        );
        let chunk = imported
            .chunks
            .iter()
            .find(|c| c.dim == DimId::Overworld)
            .expect("overworld chunk reimported");
        assert_eq!(chunk.edits[&local_idx(1, 70, 2)], stone);
        assert_eq!(chunk.dropped_sections, 0);
        assert_eq!(chunk.unknown_states, 0);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn anvil_export_26_3_stamps_data_version_5023_and_reimports() {
        let _guard = world_guard();
        let key = (DimId::Overworld, 0i32, 0i32);
        let _fixture = AnvilWorldFixture::capture(&[]);
        let stone = name_to_state("stone").expect("stone state");
        {
            let mut w = world().write_all();
            w.clear();
            w.insert(key, HashMap::from([(local_idx(1, 70, 2), stone)]));
        }
        let out = anvil_tmp_dir("world5023");
        let report = export_anvil_world_with_options(
            &out,
            &AnvilExportOptions {
                target_data_version: 5023,
                ..AnvilExportOptions::default()
            },
        )
        .unwrap();
        assert!(report.level_written);
        assert_eq!(report.chunks_written, 1);
        // level.dat stamps the 26.3 DataVersion and release name.
        let level = read_level_dat_path(&out.join("level.dat")).unwrap();
        assert_eq!(level.data_version(), 5023);
        let version = level.data().get("Version").unwrap();
        assert_eq!(anvil_i32(version, "Id"), Some(5023));
        assert_eq!(anvil_str(version, "Name").as_deref(), Some("26.3"));
        // So does every chunk record.
        let region = read_region_file(&out.join("region").join("r.0.0.mca")).unwrap();
        let record = region.chunks.get(&(0, 0)).unwrap();
        assert_eq!(anvil_i32(&record.nbt, "DataVersion"), Some(5023));
        // Reimport: 5023 classifies Compatible (a known supported target, not
        // future-unknown), the blocks decode, nothing counts as unsupported.
        assert_eq!(
            classify_anvil_data_version(5023),
            AnvilVersionSupport::Compatible
        );
        let imported = import_anvil_world(&out).unwrap();
        assert_eq!(imported.data_version_counts.get(&5023), Some(&1));
        assert_eq!(imported.unsupported_chunks, 0);
        assert!(
            imported.chunk_errors.is_empty(),
            "{:?}",
            imported.chunk_errors
        );
        let chunk = imported
            .chunks
            .iter()
            .find(|c| c.dim == DimId::Overworld)
            .expect("overworld chunk reimported");
        assert_eq!(chunk.edits[&local_idx(1, 70, 2)], stone);
        let _ = std::fs::remove_dir_all(&out);
    }

    // ------------------------------------------ live persistence bridge ----

    /// Every regular file under `dir`, recursively — used to prove a save
    /// leaves no staged bytes behind.
    fn p4a_files_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(path);
                }
            }
        }
        out
    }

    #[test]
    fn p4a_anvil_world_dir_from_env_arms_live_storage_mode() {
        let _guard = crate::world_guard();
        std::env::remove_var("MEGU_ANVIL_WORLD_DIR");
        assert_eq!(anvil_world_dir_from_env(), None);
        assert_eq!(anvil_storage_mode(), AnvilStorageMode::Disabled);
        std::env::set_var("MEGU_ANVIL_WORLD_DIR", "   ");
        assert_eq!(anvil_world_dir_from_env(), None, "blank is unset");
        std::env::set_var("MEGU_ANVIL_WORLD_DIR", " /data/tmp/p4a-live-world ");
        assert_eq!(
            anvil_world_dir_from_env(),
            Some(std::path::PathBuf::from("/data/tmp/p4a-live-world")),
            "surrounding whitespace is trimmed"
        );
        assert_eq!(anvil_storage_mode(), AnvilStorageMode::Live);
        std::env::remove_var("MEGU_ANVIL_WORLD_DIR");
        assert_eq!(anvil_storage_mode(), AnvilStorageMode::Disabled);
    }

    #[test]
    fn p4a_live_anvil_save_then_load_roundtrips_three_dimensions() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let grass = name_to_state("grass_block").expect("grass_block state");
        let netherrack = name_to_state("netherrack").expect("netherrack state");
        let end_stone = name_to_state("end_stone").expect("end_stone state");
        {
            let mut w = world().write_all();
            w.clear();
            // Negative chunk coords exercise the r.-1.0 / r.0.-1 naming too.
            w.insert(
                (DimId::Overworld, 0i32, 0i32),
                HashMap::from([(local_idx(1, 70, 2), grass)]),
            );
            w.insert(
                (DimId::Nether, -1i32, 0i32),
                HashMap::from([(local_idx(-2, 40, 3), netherrack)]),
            );
            w.insert(
                (DimId::End, 0i32, -1i32),
                HashMap::from([(local_idx(4, 50, -5), end_stone)]),
            );
        }
        WORLD_SEED.store(0x0123_4567_89ab_cdef, Ordering::Relaxed);
        *anvil_lock(&WORLD_SPAWN) = (8.5, 65.0, -3.5, 90.0);
        WORLD_TIME.store(77_000, Ordering::Relaxed);

        let dir = anvil_tmp_dir("live-rt");
        let save = live_anvil_save_dir(&dir).unwrap();
        assert!(save.level_written);
        assert!(!save.backup_rotated, "first save has nothing to rotate");
        assert_eq!(save.chunks_written, 3);
        assert_eq!(save.region_files, 3);
        for path in [
            dir.join("level.dat"),
            dir.join("region").join("r.0.0.mca"),
            dir.join("DIM-1").join("region").join("r.-1.0.mca"),
            dir.join("DIM1").join("region").join("r.0.-1.mca"),
        ] {
            assert!(path.is_file(), "missing {}", path.display());
        }

        // Wipe live state, then the load must bring it all back.
        world().clear();
        WORLD_SEED.store(0, Ordering::Relaxed);
        *anvil_lock(&WORLD_SPAWN) = (0.5, 0.0, 0.5, 0.0);
        WORLD_TIME.store(0, Ordering::Relaxed);
        let load = live_anvil_load_dir(&dir).unwrap();
        assert!(!load.initialized);
        assert!(load.level_loaded);
        assert_eq!(load.region_files, 3);
        assert_eq!(load.chunks_loaded, 3);
        assert!(load.chunk_errors.is_empty(), "{:?}", load.chunk_errors);
        assert_eq!(load.unsupported_chunks, 0);
        assert_eq!(load.dropped_sections, 0);
        assert_eq!(overlay_block_dim(DimId::Overworld, 1, 70, 2), Some(grass));
        assert_eq!(
            overlay_block_dim(DimId::Nether, -2, 40, 3),
            Some(netherrack)
        );
        assert_eq!(overlay_block_dim(DimId::End, 4, 50, -5), Some(end_stone));
        assert_eq!(WORLD_SEED.load(Ordering::Relaxed), 0x0123_4567_89ab_cdef);
        assert_eq!(*anvil_lock(&WORLD_SPAWN), (8.5, 65.0, -3.5, 90.0));
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), 77_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p4a_live_anvil_load_initializes_empty_dir_then_reloads() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let dir = anvil_tmp_dir("live-init").join("fresh-world");
        // The directory does not exist yet: open_or_init stamps a level.dat.
        let first = live_anvil_load_dir(&dir).unwrap();
        assert!(first.initialized);
        assert!(!first.level_loaded);
        assert_eq!(first.chunks_loaded, 0);
        let level = read_level_dat_path(&dir.join("level.dat")).unwrap();
        assert_eq!(level.data_version(), ANVIL_DATA_VERSION);
        assert_eq!(level.level_name(), "fresh-world");
        // A level.dat alone also counts as data: a second open is a real load.
        let second = live_anvil_load_dir(&dir).unwrap();
        assert!(!second.initialized);
        assert!(second.level_loaded);
        assert_eq!(second.chunks_loaded, 0);
        let _ = std::fs::remove_dir_all(anvil_tmp_dir("live-init").as_path());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p4a_live_anvil_save_rotates_level_dat_old_and_leaves_no_staging_files() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let stone = name_to_state("stone").expect("stone state");
        {
            let mut w = world().write_all();
            w.clear();
            w.insert(
                (DimId::Overworld, 0i32, 0i32),
                HashMap::from([(local_idx(3, 64, 3), stone)]),
            );
        }
        let dir = anvil_tmp_dir("live-rot");
        let first = live_anvil_save_dir(&dir).unwrap();
        assert!(first.level_written && !first.backup_rotated);
        assert!(dir.join("level.dat").is_file());
        assert!(
            !dir.join("level.dat_old").exists(),
            "no backup on first save"
        );

        let second = live_anvil_save_dir(&dir).unwrap();
        assert!(second.backup_rotated, "second save must rotate");
        // level.dat_old holds a complete prior level.dat: it parses.
        assert!(read_level_dat_path(&dir.join("level.dat_old")).is_ok());
        let third = live_anvil_save_dir(&dir).unwrap();
        assert!(third.backup_rotated, "every later save rotates too");

        // No staged bytes survive anywhere under the world directory.
        for file in p4a_files_under(&dir) {
            let name = file.file_name().unwrap().to_string_lossy();
            assert!(
                !name.ends_with(".tmp") && !name.ends_with("_new"),
                "stray staging file {}",
                file.display()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p4a_live_anvil_save_merges_into_region_preserving_clean_chunks() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let stone = name_to_state("stone").expect("stone state");
        let dirt = name_to_state("dirt").expect("dirt state");
        {
            let mut w = world().write_all();
            w.clear();
            w.insert(
                (DimId::Overworld, 0i32, 0i32),
                HashMap::from([(local_idx(1, 70, 1), stone)]),
            );
            w.insert(
                (DimId::Overworld, 1i32, 0i32),
                HashMap::from([(local_idx(17, 65, 1), dirt)]),
            );
        }
        let dir = anvil_tmp_dir("live-merge");
        live_anvil_save_dir(&dir).unwrap();

        // Chunk (1,0) is clean this cycle — dropped from the overlay — while
        // chunk (0,0) gains a new edit. The merge must keep (1,0)'s record.
        {
            let mut w = world().write_all();
            w.remove(&(DimId::Overworld, 1, 0));
            w.get_mut(&(DimId::Overworld, 0, 0))
                .unwrap()
                .insert(local_idx(2, 71, 2), dirt);
        }
        let save = live_anvil_save_dir(&dir).unwrap();
        assert_eq!(save.chunks_written, 1, "only the dirty chunk re-encodes");

        let region = read_region_file(&dir.join("region").join("r.0.0.mca")).unwrap();
        assert!(region.chunks.contains_key(&(0, 0)));
        assert!(region.chunks.contains_key(&(1, 0)), "clean chunk preserved");
        let clean = anvil_chunk_from_nbt(&region.chunks[&(1, 0)].nbt, (1, 0)).unwrap();
        assert_eq!(
            anvil_chunk_edits(&clean, DimId::Overworld)[&local_idx(17, 65, 1)],
            dirt,
            "untouched chunk keeps its first-save contents"
        );
        let dirty = anvil_chunk_from_nbt(&region.chunks[&(0, 0)].nbt, (0, 0)).unwrap();
        let edits = anvil_chunk_edits(&dirty, DimId::Overworld);
        assert_eq!(edits[&local_idx(1, 70, 1)], stone);
        assert_eq!(edits[&local_idx(2, 71, 2)], dirt, "new edit lands");

        // An mca-bearing directory without level.dat is still world data: a
        // load imports the chunks instead of reinitializing over them.
        std::fs::remove_file(dir.join("level.dat")).unwrap();
        world().clear();
        let load = live_anvil_load_dir(&dir).unwrap();
        assert!(
            !load.initialized,
            "region data alone means this is not fresh"
        );
        assert!(!load.level_loaded);
        assert_eq!(load.chunks_loaded, 2);
        assert_eq!(overlay_block_dim(DimId::Overworld, 17, 65, 1), Some(dirt));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fix_save_playerdata_anvil_roundtrip_restores_every_field() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        test_support::require_vanilla_data();
        let dir = anvil_tmp_dir("playerdata");
        let uuid = [0xABu8; 16];
        let sword = name_to_item("minecraft:iron_sword").expect("iron_sword item");
        let apple = name_to_item("minecraft:apple").expect("apple item");
        let mut inventory = HashMap::new();
        inventory.insert(36i16, (sword, 1u8, Vec::new()));
        inventory.insert(10i16, (apple, 7u8, Vec::new()));
        let save = PlayerSave {
            position: (DimId::Nether, 128.5, 70.25, -256.5, 90.0, -10.0),
            inventory,
            ender_chest: HashMap::from([(0i16, (sword, 2u8, Vec::new()))]),
            held: 0,
            health: 13.5,
            absorption: 4.0,
            food: 14,
            saturation: 2.5,
            exhaustion: 1.25,
            xp_level: 7,
            xp_progress: 0.4,
            xp_total: 77,
            gamemode: 0,
            effects: vec![(1, 0, 400)],
            respawn: Some(SpawnTarget {
                kind: SpawnTargetKind::Bed,
                dim: DimId::Overworld,
                position: (10.5, 65.0, 10.5),
                angle: 45.0,
                forced: true,
            }),
        };
        anvil_lock(saved_players()).insert(uuid, save.clone());

        let written = live_anvil_save_dir(&dir).unwrap();
        assert_eq!(written.players_written, 1);
        let file = dir.join("playerdata").join(playerdata_file_name(&uuid));
        assert_eq!(
            playerdata_file_name(&uuid),
            "abababab-abab-abab-abab-abababababab.dat"
        );
        assert!(file.is_file(), "playerdata/<uuid>.dat exists");
        assert!(!file.with_extension("tmp").exists());

        // Fresh state: the reload must restore every field from disk alone.
        anvil_lock(saved_players()).clear();
        let loaded = live_anvil_load_dir(&dir).unwrap();
        assert_eq!(loaded.players_loaded, 1);
        let restored = anvil_lock(saved_players())
            .get(&uuid)
            .cloned()
            .expect("player restored");
        assert_eq!(restored.position.0, DimId::Nether);
        assert_eq!(restored.position.1, 128.5);
        assert_eq!(restored.position.2, 70.25);
        assert_eq!(restored.position.3, -256.5);
        assert_eq!(restored.position.4, 90.0);
        assert_eq!(restored.position.5, -10.0);
        assert_eq!(restored.gamemode, 0, "survival gamemode");
        assert_eq!(restored.health, 13.5);
        assert_eq!(restored.absorption, 4.0);
        assert_eq!(restored.food, 14);
        assert_eq!(restored.saturation, 2.5);
        assert_eq!(restored.exhaustion, 1.25);
        assert_eq!(restored.xp_level, 7);
        assert_eq!(restored.xp_progress, 0.4);
        assert_eq!(restored.xp_total, 77);
        assert_eq!(restored.held, 0);
        assert_eq!(
            restored.inventory.get(&36),
            Some(&(sword, 1, Vec::new())),
            "sword in slot 36"
        );
        assert_eq!(restored.inventory.get(&10), Some(&(apple, 7, Vec::new())));
        assert_eq!(restored.ender_chest.get(&0), Some(&(sword, 2, Vec::new())));
        assert_eq!(restored.effects, vec![(1, 0, 400)], "speed effect");
        let Some(respawn) = restored.respawn else {
            panic!("respawn target restored");
        };
        // Vanilla 1.21.1 playerdata stores only `SpawnX/Y/Z`, `SpawnDimension`,
        // `SpawnAngle`, and `SpawnForced` (no non-vanilla `SpawnKind` tag), so
        // the round-trip restores `SpawnTargetKind::Block { role: None, pos }`.
        assert!(matches!(
            respawn.kind,
            SpawnTargetKind::Block {
                role: None,
                pos: (10, 64, 10)
            }
        ));
        assert_eq!(respawn.kind.role(), None);
        assert_eq!(respawn.block_pos(), (10, 64, 10), "the bed head block");
        assert_eq!(respawn.dim, DimId::Overworld);
        assert_eq!(respawn.position, (10.5, 65.0, 10.5));
        assert_eq!(respawn.angle, 45.0);
        assert!(respawn.forced);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `PlayerSave` with only the required fields set, for the tests that care
    /// about one field.
    fn bare_player_save() -> PlayerSave {
        PlayerSave {
            position: (DimId::Overworld, 0.5, 64.0, 0.5, 0.0, 0.0),
            inventory: HashMap::new(),
            ender_chest: HashMap::new(),
            held: 0,
            health: 20.0,
            absorption: 0.0,
            food: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            gamemode: 0,
            effects: Vec::new(),
            respawn: None,
        }
    }

    /// 1.21.1's `ServerPlayer.addAdditionalSaveData` writes `SpawnX`/`SpawnY`/
    /// `SpawnZ` from `this.spawnPos`, a `BlockPos` — the bed head or anchor block
    /// itself, not the stand position the live point tracks. Writing the stand
    /// position put a vanilla reader one block off.
    #[test]
    fn playerdata_spawn_writes_the_vanilla_block_position() {
        let uuid = [0x5Au8; 16];
        let target = SpawnTarget {
            kind: SpawnTargetKind::Block {
                role: Some(SpawnBlockRole::Bed),
                pos: (-42, 70, 13),
            },
            dim: DimId::Overworld,
            position: (-41.5, 71.0, 13.5),
            angle: -90.0,
            forced: true,
        };
        let mut save = bare_player_save();
        save.respawn = Some(target);

        let root = playerdata_nbt_root(&uuid, &save);
        assert_eq!(anvil_i32(&root, "SpawnX"), Some(-42));
        assert_eq!(
            anvil_i32(&root, "SpawnY"),
            Some(70),
            "the bed block's own y"
        );
        assert_eq!(anvil_i32(&root, "SpawnZ"), Some(13));
        // Vanilla writes no role key: `SpawnKind` belongs to this codec's older
        // files only, and a save never emits it.
        assert_eq!(
            anvil_i8(&root, "SpawnKind"),
            None,
            "a saved player file is canonical: no private SpawnKind"
        );
        assert_eq!(
            anvil_str(&root, "SpawnDimension").as_deref(),
            Some("minecraft:overworld")
        );
        assert_eq!(anvil_f32(&root, "SpawnAngle"), Some(-90.0));
        assert_eq!(anvil_i8(&root, "SpawnForced"), Some(1));

        let restored = playerdata_from_nbt(&root).unwrap().respawn.unwrap();
        assert_eq!(restored.block_pos(), (-42, 70, 13));
        assert_eq!(restored.position, (-41.5, 71.0, 13.5));
        assert_eq!(restored.angle, -90.0);
        assert!(restored.forced);
        // Nothing records the role any more, so it comes from the block under the
        // position — and a test world with no bed there has no role to report.
        assert_eq!(
            restored.kind.role(),
            None,
            "the role is the block's, not a saved field"
        );
    }

    /// Before the block position was tracked, `SpawnY` held the *stand* y — one
    /// block above the bed — under `SpawnKind` 1/2. Reading that as a block y would
    /// drop the bed a block per save/load cycle, so the legacy codes step it back
    /// down and the next write stores the vanilla form.
    #[test]
    fn playerdata_spawn_migrates_the_legacy_stand_y_without_drifting() {
        let legacy = anvil_obj(&[
            ("SpawnDimension", anvil_s("minecraft:overworld")),
            ("SpawnX", AnvilNbt::Int(-42)),
            ("SpawnY", AnvilNbt::Int(71)),
            ("SpawnZ", AnvilNbt::Int(13)),
            ("SpawnAngle", AnvilNbt::Float(90.0f32.to_bits())),
            ("SpawnForced", AnvilNbt::Byte(1)),
            ("SpawnKind", AnvilNbt::Byte(ANVIL_SPAWN_KIND_LEGACY_BED)),
        ]);
        let decoded = playerdata_respawn(&legacy).unwrap().expect("legacy bed");
        assert_eq!(decoded.kind.role(), Some(SpawnBlockRole::Bed));
        assert_eq!(decoded.block_pos(), (-42, 70, 13), "the stand y steps down");
        assert_eq!(
            decoded.position,
            (-41.5, 71.0, 13.5),
            "the live point keeps it"
        );
        assert_eq!(decoded.angle, 90.0);
        assert!(decoded.forced);

        let mut save = bare_player_save();
        save.respawn = Some(decoded);
        let rewritten = playerdata_nbt_root(&[7u8; 16], &save);
        assert_eq!(anvil_i32(&rewritten, "SpawnY"), Some(70));
        assert_eq!(
            anvil_i8(&rewritten, "SpawnKind"),
            None,
            "the legacy byte is dropped, not carried forward"
        );
        let reread = playerdata_respawn(&rewritten).unwrap().unwrap();
        assert_eq!(
            reread.block_pos(),
            (-42, 70, 13),
            "a second save must not step the y down again"
        );
        assert_eq!(reread.position, (-41.5, 71.0, 13.5));

        // The anchor form migrates the same way.
        let legacy_anchor = anvil_obj(&[
            ("SpawnDimension", anvil_s("minecraft:the_nether")),
            ("SpawnX", AnvilNbt::Int(3)),
            ("SpawnY", AnvilNbt::Int(64)),
            ("SpawnZ", AnvilNbt::Int(-9)),
            ("SpawnKind", AnvilNbt::Byte(ANVIL_SPAWN_KIND_LEGACY_ANCHOR)),
        ]);
        let decoded = playerdata_respawn(&legacy_anchor).unwrap().unwrap();
        assert_eq!(decoded.kind.role(), Some(SpawnBlockRole::Anchor));
        assert_eq!(decoded.block_pos(), (3, 63, -9));
    }

    /// A file vanilla or a mod wrote carries no `SpawnKind`, and `SpawnDimension`
    /// absent means the Overworld — `ServerPlayer.readAdditionalSaveData` defaults
    /// to `Level.OVERWORLD`, so the three coordinates alone are the record.
    #[test]
    fn playerdata_spawn_defaults_to_the_overworld_and_coerces_coordinates() {
        let vanilla = anvil_obj(&[
            ("SpawnX", AnvilNbt::Int(8)),
            ("SpawnY", AnvilNbt::Int(63)),
            ("SpawnZ", AnvilNbt::Int(-19)),
        ]);
        let decoded = playerdata_respawn(&vanilla)
            .unwrap()
            .expect("vanilla spawn");
        assert_eq!(decoded.dim, DimId::Overworld);
        assert_eq!(decoded.kind.role(), None, "vanilla records no role");
        assert_eq!(decoded.kind, SpawnTargetKind::Legacy);
        assert_eq!(decoded.block_pos(), (8, 63, -19));
        assert_eq!(decoded.position, (8.5, 64.0, -18.5));

        // `asInt` coerces any numeric tag, so a coordinate a tool rewrote as a
        // Short or Byte still resolves.
        let coerced = anvil_obj(&[
            ("SpawnX", AnvilNbt::Short(8)),
            ("SpawnY", AnvilNbt::Int(63)),
            ("SpawnZ", AnvilNbt::Byte(-19)),
        ]);
        assert_eq!(
            playerdata_respawn(&coerced).unwrap().map(|t| t.block_pos()),
            Some((8, 63, -19))
        );

        // An unregistered dimension still aborts the file: relocating the target
        // into the Overworld would silently move a player's bed.
        let unregistered = anvil_obj(&[
            ("SpawnX", AnvilNbt::Int(0)),
            ("SpawnY", AnvilNbt::Int(64)),
            ("SpawnZ", AnvilNbt::Int(0)),
            ("SpawnDimension", anvil_s("mymod:gone")),
        ]);
        assert!(playerdata_respawn(&unregistered).is_err());

        // No coordinates at all is no respawn point, whatever else is present.
        let none = anvil_obj(&[("SpawnDimension", anvil_s("minecraft:overworld"))]);
        assert_eq!(playerdata_respawn(&none).unwrap(), None);
    }

    /// A world directory without `playerdata/` hands every returning player an
    /// empty inventory: the export wrote terrain, block entities and `level.dat`
    /// but no player records at all.
    #[test]
    fn anvil_world_export_writes_playerdata_for_every_live_player() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let dir = anvil_tmp_dir("export-playerdata");
        let uuid = [0x3Cu8; 16];
        let sword = name_to_item("minecraft:iron_sword").expect("iron sword item");
        let saved_before = std::mem::take(&mut *anvil_lock(saved_players()));
        anvil_lock(saved_players()).clear();
        let mut save = bare_player_save();
        save.inventory.insert(36i16, (sword, 1u8, Vec::new()));
        save.ender_chest.insert(0i16, (sword, 2u8, Vec::new()));
        save.respawn = Some(SpawnTarget {
            kind: SpawnTargetKind::Anchor,
            dim: DimId::Nether,
            position: (-3.5, 70.0, 12.5),
            angle: -45.0,
            forced: false,
        });
        anvil_lock(saved_players()).insert(uuid, save.clone());

        let report = export_anvil_world(&dir).unwrap();
        assert_eq!(report.players_written, 1);

        let file = dir.join("playerdata").join(playerdata_file_name(&uuid));
        assert!(file.is_file(), "playerdata/<uuid>.dat exists");
        let bytes = std::fs::read(&file).unwrap();
        let (recorded, restored, _extras) = playerdata_from_bytes(&bytes).unwrap();
        assert_eq!(recorded, Some(uuid));
        assert_eq!(restored.inventory.get(&36), save.inventory.get(&36));
        assert_eq!(restored.ender_chest.get(&0), save.ender_chest.get(&0));
        let restored_respawn = restored.respawn.expect("respawn restored");
        let saved_respawn = save.respawn.unwrap();
        assert!(matches!(
            restored_respawn.kind,
            SpawnTargetKind::Block {
                role: None,
                pos: (-4, 69, 12)
            }
        ));
        assert_eq!(restored_respawn.dim, saved_respawn.dim);
        assert_eq!(restored_respawn.position, saved_respawn.position);
        assert_eq!(restored_respawn.angle, saved_respawn.angle);
        assert_eq!(restored_respawn.forced, saved_respawn.forced);
        assert_eq!(
            restored_respawn.block_pos(),
            (-4, 69, 12),
            "the anchor block, one below the stand point"
        );

        *anvil_lock(saved_players()) = saved_before;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The export used to write a fresh region file per region it touched, so
    /// aiming it at a directory that already held a world deleted every chunk the
    /// live overlay had no edit for. It now merges, exactly as the autosave does.
    #[test]
    fn anvil_world_export_merges_the_existing_region_file_instead_of_replacing_it() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let dir = anvil_tmp_dir("export-merge");
        let region_dir = dir.join(anvil_dim_region_dir(DimId::Overworld).unwrap());
        std::fs::create_dir_all(&region_dir).unwrap();

        // A world already on disk: chunk (0,0) the export will rewrite, and chunk
        // (5,5) it has no overlay edit for.
        let untouched = anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("xPos", AnvilNbt::Int(5)),
            ("zPos", AnvilNbt::Int(5)),
            ("kept", anvil_s("untouched")),
        ]);
        let mut region = AnvilRegion::default();
        for ((cx, cz), nbt) in [((0i32, 0i32), sample_chunk_nbt(0, 0)), ((5, 5), untouched)] {
            region.chunks.insert(
                (cx, cz),
                AnvilChunkRecord {
                    timestamp: 7,
                    compression: 2,
                    nbt,
                },
            );
        }
        write_region_file(&region_dir.join("r.0.0.mca"), &region).unwrap();

        let stone = name_to_state("stone").expect("stone state");
        {
            let mut w = world().write_all();
            w.clear();
            w.insert(
                (DimId::Overworld, 0, 0),
                HashMap::from([(local_idx(0, 70, 0), stone)]),
            );
        }
        let report = export_anvil_world(&dir).unwrap();
        assert_eq!(report.chunks_written, 1);

        let merged = read_region_file(&region_dir.join("r.0.0.mca")).unwrap();
        assert!(
            merged.chunks.contains_key(&(0, 0)),
            "the exported chunk landed"
        );
        let kept = merged
            .chunks
            .get(&(5, 5))
            .expect("a chunk with no overlay edit survives the export");
        assert_eq!(anvil_str(&kept.nbt, "kept").as_deref(), Some("untouched"));
        assert_eq!(
            kept.timestamp, 7,
            "an untouched record keeps its own timestamp"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fix_save_playerdata_rejects_corrupt_symlinked_and_traversal_entries() {
        if test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        let dir = anvil_tmp_dir("playerdata-bad");
        let playerdata = dir.join("playerdata");
        std::fs::create_dir_all(&playerdata).unwrap();
        // Corrupt gzip in a well-named file is quarantined, not adopted and not
        // fatal: the bytes stay on disk and the load keeps going.
        let corrupt = playerdata.join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.dat");
        std::fs::write(&corrupt, b"not gzip at all").unwrap();
        // A traversal-shaped name is skipped outright.
        std::fs::write(playerdata.join("..%2f..%2fetc%2fpasswd.dat"), b"x").unwrap();
        assert_eq!(
            load_all_playerdata_dat(&dir).unwrap(),
            0,
            "a corrupt .dat restores nobody and fails nobody else"
        );
        assert!(anvil_lock(saved_players()).is_empty());
        assert!(
            !corrupt.exists(),
            "the corrupt file no longer holds the live name"
        );
        assert!(
            playerdata
                .join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.dat.corrupt")
                .is_file(),
            "the corrupt bytes are kept as evidence"
        );
        // Remove the quarantined copy; the malformed name stays and is skipped.
        std::fs::remove_file(
            playerdata.join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.dat.corrupt"),
        )
        .unwrap();
        // A malformed uuid name is skipped rather than misfiled.
        std::fs::write(playerdata.join("not-a-uuid.dat"), b"x").unwrap();
        assert_eq!(load_all_playerdata_dat(&dir).unwrap(), 0);
        // A symlinked .dat is skipped rather than followed.
        #[cfg(unix)]
        {
            let outside = dir.join("outside.dat");
            let save = PlayerSave {
                position: (DimId::Overworld, 0.0, 64.0, 0.0, 0.0, 0.0),
                inventory: HashMap::new(),
                ender_chest: HashMap::new(),
                held: 0,
                health: 20.0,
                absorption: 0.0,
                food: 20,
                saturation: 5.0,
                exhaustion: 0.0,
                xp_level: 0,
                xp_progress: 0.0,
                xp_total: 0,
                gamemode: 0,
                effects: Vec::new(),
                respawn: None,
            };
            std::fs::write(&outside, playerdata_to_bytes(&[9; 16], &save).unwrap()).unwrap();
            std::os::unix::fs::symlink(
                &outside,
                playerdata.join("99999999-9999-9999-9999-999999999999.dat"),
            )
            .unwrap();
            assert_eq!(load_all_playerdata_dat(&dir).unwrap(), 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -------------------------- PERF-DISK-SAVE lane tests -----------------

    /// The fingerprint machinery itself: deterministic, tag-shape-sensitive.
    #[test]
    fn perf_disk_save_nbt_fingerprint_is_deterministic_and_sensitive() {
        let a = sample_chunk_nbt(0, 0);
        let b = sample_chunk_nbt(0, 0);
        let c = sample_chunk_nbt(0, 1);
        assert_eq!(anvil_nbt_fingerprint(&a), anvil_nbt_fingerprint(&b));
        assert_ne!(anvil_nbt_fingerprint(&a), anvil_nbt_fingerprint(&c));
        // One changed leaf deep in the tree changes the whole fingerprint.
        let mut d = sample_chunk_nbt(0, 0);
        if let AnvilNbt::Compound(fields) = &mut d {
            fields.insert(crate::nbt::NbtString::text("yPos"), AnvilNbt::Int(-3));
        }
        assert_ne!(anvil_nbt_fingerprint(&a), anvil_nbt_fingerprint(&d));
        // Byte fingerprints agree across calls and differ on one flipped bit.
        assert_eq!(
            anvil_bytes_fingerprint(b"payload"),
            anvil_bytes_fingerprint(b"payload")
        );
        assert_ne!(
            anvil_bytes_fingerprint(b"payload"),
            anvil_bytes_fingerprint(b"payloae")
        );
    }

    /// Goal 1: a re-save whose serialized payload is unchanged skips zlib +
    /// disk entirely; one block edit invalidates the hash and persists.
    #[test]
    fn perf_disk_save_unchanged_chunk_resave_skips_disk_write() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let stone = name_to_state("stone").expect("stone state");
        let dirt = name_to_state("dirt").expect("dirt state");
        let key = (DimId::Overworld, 0i32, 0i32);
        {
            let mut w = world().write_all();
            w.clear();
            w.insert(key, HashMap::from([(local_idx(1, 70, 2), stone)]));
        }
        let dir = anvil_tmp_dir("perf-skip");
        let first = live_anvil_save_dir(&dir).unwrap();
        assert_eq!(first.chunks_written, 1);
        assert_eq!(first.region_files, 1);
        let mca = dir.join("region").join("r.0.0.mca");
        let committed = std::fs::read(&mca).unwrap();

        // Second save, identical world: zero chunks re-encoded, zero region
        // bytes committed, and the file is byte-identical afterwards.
        let second = live_anvil_save_dir(&dir).unwrap();
        assert_eq!(
            second.chunks_written, 0,
            "unchanged payload must not re-encode"
        );
        assert!(
            second.skipped_unchanged_writes >= 1,
            "the dirty-but-identical chunk counts as a skipped write"
        );
        assert_eq!(
            second.region_bytes_written, 0,
            "a fully skipped region commits no bytes"
        );
        assert_eq!(std::fs::read(&mca).unwrap(), committed);

        // A single changed block breaks the fingerprint and persists cleanly.
        {
            let mut w = world().write(&key);
            w.get_mut(&key).unwrap().insert(local_idx(5, 71, 5), dirt);
        }
        let third = live_anvil_save_dir(&dir).unwrap();
        assert_eq!(third.chunks_written, 1);
        assert!(third.region_bytes_written > 0);
        let region = read_region_file(&mca).unwrap();
        let chunk = anvil_chunk_from_nbt(&region.chunks[&(0, 0)].nbt, (0, 0)).unwrap();
        let edits = anvil_chunk_edits(&chunk, DimId::Overworld);
        assert_eq!(edits[&local_idx(1, 70, 2)], stone);
        assert_eq!(edits[&local_idx(5, 71, 5)], dirt, "the edit persisted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Goal 2: the bounded FIFO drain spreads work across ticks; flush_all
    /// guarantees the full synchronous drain.
    #[test]
    fn perf_disk_save_incremental_queue_bounded_slices_and_flush_all() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut queue = IncrementalSaveQueue::new(IncrementalSaveBudget {
            max_chunks_per_tick: 7,
            max_bytes_per_tick: usize::MAX,
        });
        for i in 0..100i32 {
            assert!(queue.mark_dirty(DimId::Overworld, i % 10, i / 10, 128));
        }
        assert_eq!(queue.len(), 100);
        // Re-marking a queued chunk keeps its oldest position: no duplicates.
        assert!(!queue.mark_dirty(DimId::Overworld, 0, 0, 256));
        assert_eq!(queue.len(), 100);

        let mut order = Vec::new();
        let mut total = 0usize;
        loop {
            let stats = queue
                .drain_budgeted(|item| {
                    order.push((item.cx, item.cz));
                    Ok::<_, String>(AnvilChunkFlushOutcome {
                        blocks_flushed: 1,
                        bytes_written: 128,
                        skipped_unchanged: false,
                    })
                })
                .unwrap();
            assert!(
                stats.chunks_flushed <= 7,
                "one tick never exceeds max_chunks_per_tick"
            );
            total += stats.chunks_flushed;
            if stats.remaining == 0 {
                break;
            }
        }
        assert_eq!(total, 100);
        // FIFO / oldest-dirty: the first mark flushes first.
        assert_eq!(order.first().copied(), Some((0, 0)));
        assert_eq!(order.len(), 100);

        // Byte budget leg: 300-byte cap admits exactly two 150-byte items.
        let mut queue = IncrementalSaveQueue::new(IncrementalSaveBudget {
            max_chunks_per_tick: usize::MAX,
            max_bytes_per_tick: 300,
        });
        for i in 0..10i32 {
            queue.mark_dirty(DimId::Overworld, i, 0, 150);
        }
        let stats = queue
            .drain_budgeted(|_| {
                Ok::<_, String>(AnvilChunkFlushOutcome {
                    blocks_flushed: 1,
                    bytes_written: 150,
                    skipped_unchanged: false,
                })
            })
            .unwrap();
        assert_eq!(stats.chunks_flushed, 2);
        assert_eq!(stats.bytes_charged, 300);
        assert_eq!(stats.remaining, 8);
        // flush_all drains every queued chunk in one synchronous pass.
        let stats = queue
            .flush_all(|_| {
                Ok::<_, String>(AnvilChunkFlushOutcome {
                    blocks_flushed: 1,
                    bytes_written: 150,
                    skipped_unchanged: false,
                })
            })
            .unwrap();
        assert_eq!(stats.chunks_flushed, 8);
        assert_eq!(stats.remaining, 0);
        assert!(queue.is_empty());
    }

    /// Goal 2 live path: `live_anvil_save_tick` enqueues the dirty set once
    /// and flushes the oldest chunks under the budget; the second tick's
    /// identical payloads all skip.
    #[test]
    fn perf_disk_save_live_tick_drains_queue_and_skips_unchanged() {
        let _guard = world_guard();
        let _fixture = AnvilWorldFixture::capture(&[]);
        let stone = name_to_state("stone").expect("stone state");
        {
            let mut w = world().write_all();
            w.clear();
            for cx in 0..2i32 {
                w.insert(
                    (DimId::Overworld, cx, 0i32),
                    HashMap::from([(local_idx(cx * 16 + 1, 70, 2), stone)]),
                );
            }
        }
        // A tight budget forces multi-tick drainage.
        anvil_lock(anvil_incremental_saves()).budget = IncrementalSaveBudget {
            max_chunks_per_tick: 1,
            max_bytes_per_tick: usize::MAX,
        };
        let dir = anvil_tmp_dir("perf-tick");
        let t1 = live_anvil_save_tick(&dir).unwrap();
        assert_eq!(t1.newly_queued, 2);
        assert_eq!(t1.drain.chunks_flushed, 1);
        assert_eq!(t1.drain.remaining, 1);
        // The still-queued chunk is not re-marked; the chunk flushed last
        // tick re-enters because its overlay edits are still dirty.
        let t2 = live_anvil_save_tick(&dir).unwrap();
        assert_eq!(t2.newly_queued, 1);
        assert_eq!(t2.drain.chunks_flushed, 1);
        // Both chunks are now persisted on disk. Every further drain hits the
        // unchanged-payload fast path: zero bytes committed.
        let mut skipped = 0usize;
        let mut flushed = 0usize;
        let mut bytes = 0u64;
        for _ in 0..4 {
            let t = live_anvil_save_tick(&dir).unwrap();
            assert!(t.drain.chunks_flushed <= 1, "tick respects the budget");
            skipped += t.drain.chunks_skipped_unchanged;
            flushed += t.drain.chunks_flushed;
            bytes += t.drain.bytes_flushed;
        }
        assert!(
            flushed >= 2,
            "the queue keeps rotating through dirty chunks"
        );
        assert_eq!(skipped, flushed, "every drain of an unchanged chunk skips");
        assert_eq!(bytes, 0, "skipped chunks commit zero bytes");
        // Restore the default budget for other tests sharing the process.
        anvil_lock(anvil_incremental_saves()).budget = IncrementalSaveBudget::default();
        // A full save after partial queue work drains everything and clears
        // the queue.
        let save = live_anvil_save_dir(&dir).unwrap();
        assert!(save.chunks_written <= 2);
        assert_eq!(anvil_lock(anvil_incremental_saves()).len(), 0);
        let region = read_region_file(&dir.join("region").join("r.0.0.mca")).unwrap();
        assert!(region.chunks.contains_key(&(0, 0)));
        assert!(region.chunks.contains_key(&(1, 0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Goal 3: torn `.tmp` staging and interrupted `level.dat` rotation are
    /// folded back on reopen without clobbering the committed file.
    #[test]
    fn perf_disk_save_corrupt_tmp_staging_never_clobbers_committed_file() {
                // Touches shared world-time or dimension-registry state.
        let _guard = crate::world_guard();
let dir = anvil_tmp_dir("perf-staging");
        let mut region = AnvilRegion::default();
        region.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 0xbeef,
                compression: 2,
                nbt: sample_chunk_nbt(0, 0),
            },
        );
        let mca = dir.join("r.0.0.mca");
        write_region_file(&mca, &region).unwrap();
        let committed = std::fs::read(&mca).unwrap();

        // A crash that died mid-`write_all` leaves a torn `.tmp` sibling.
        let tmp = dir.join("r.0.0.mca.tmp");
        std::fs::write(&tmp, b"torn-partial-write-not-a-region").unwrap();
        let swept = anvil_recover_world_staging(&dir).unwrap();
        assert!(swept >= 1, "the orphan tmp is swept");
        assert!(!tmp.exists());
        assert_eq!(
            std::fs::read(&mca).unwrap(),
            committed,
            "the committed region file is never clobbered by staging debris"
        );
        assert_eq!(read_region_file(&mca).unwrap(), region);

        // Interrupted level.dat rotation: `level.dat` + `level.dat_new`
        // means the staged copy never took the name — it is deleted.
        let level = anvil_level_dat_from_state("world", ANVIL_DATA_VERSION);
        write_level_dat_path(&dir.join("level.dat"), &level).unwrap();
        let staged = dir.join("level.dat_new");
        std::fs::write(&staged, b"interrupted rotation").unwrap();
        anvil_recover_world_staging(&dir).unwrap();
        assert!(!staged.exists());
        assert!(read_level_dat_path(&dir.join("level.dat")).is_ok());

        // Crash between the two renames: staged fsynced bytes adopt the live
        // name (they were fully written before the rename began).
        std::fs::rename(dir.join("level.dat"), &staged).unwrap();
        anvil_recover_world_staging(&dir).unwrap();
        assert!(read_level_dat_path(&dir.join("level.dat")).is_ok());
        assert!(!staged.exists());

        // A lone `level.dat_old` is a normal post-save artifact — recovery
        // leaves it untouched and does not resurrect a live `level.dat`.
        std::fs::rename(dir.join("level.dat"), dir.join("level.dat_old")).unwrap();
        let old_bytes = std::fs::read(dir.join("level.dat_old")).unwrap();
        anvil_recover_world_staging(&dir).unwrap();
        assert!(!dir.join("level.dat").exists());
        assert_eq!(std::fs::read(dir.join("level.dat_old")).unwrap(), old_bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Goal 3 read-side: one corrupt slot degrades to a diagnostic while its
    /// valid neighbor still decodes; the strict reader stays fatal.
    #[test]
    fn perf_disk_save_tolerant_region_read_keeps_neighbors_of_corrupt_slot() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dir = anvil_tmp_dir("perf-tolerant");
        let mut region = AnvilRegion::default();
        for slot in [(0i32, 0i32), (1, 0)] {
            region.chunks.insert(
                slot,
                AnvilChunkRecord {
                    timestamp: 7,
                    compression: 2,
                    nbt: sample_chunk_nbt(slot.0, slot.1),
                },
            );
        }
        let mca = dir.join("r.0.0.mca");
        write_region_file(&mca, &region).unwrap();
        // Corrupt chunk (0,0)'s location entry: point it inside the header.
        let mut file = std::fs::read(&mca).unwrap();
        file[0] = 0;
        file[1] = 0;
        file[2] = 0; // offset 0
        file[3] = 4; // sectors 4 -> "offset < 2" corruption
        std::fs::write(&mca, &file).unwrap();

        assert!(read_region_file(&mca).is_err(), "strict read fails closed");
        let (recovered, errors) = read_region_file_tolerant(&mca).unwrap();
        assert_eq!(errors.len(), 1, "exactly the corrupt slot is reported");
        assert!(errors[0].contains("slot 0"));
        assert!(!recovered.chunks.contains_key(&(0, 0)));
        assert_eq!(
            recovered.chunks.get(&(1, 0)).unwrap(),
            &region.chunks[&(1, 0)],
            "the corrupt slot's valid neighbor still decodes"
        );
        // Header-level corruption is still fatal in both modes.
        std::fs::write(dir.join("r.9.9.mca"), [0u8; 100]).unwrap();
        assert!(read_region_file_tolerant(&dir.join("r.9.9.mca")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod anvil_bit_packing_tests {
    use super::*;

    /// The pre-migration non-straddling loop, kept as the reference that
    /// pins `anvil_pack_longs`/`anvil_unpack_longs` to identical words on
    /// every supported width — including the >16 fallback path.
    fn ref_pack(values: &[u64], bits: u8) -> Vec<i64> {
        let per = 64 / bits as usize;
        let mask = (1u64 << bits) - 1;
        let mut words = vec![0u64; values.len().div_ceil(per)];
        for (i, &v) in values.iter().enumerate() {
            words[i / per] |= (v & mask) << ((i % per) * bits as usize);
        }
        words.into_iter().map(|w| w as i64).collect()
    }

    #[test]
    fn anvil_canonical_pack_unpack_matches_reference_all_widths() {
        let mut values = vec![0u64; 4096];
        let mut s = 0x243f_6a88_85a3_08d3u64;
        for bits in 1u8..=32 {
            for v in &mut values {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                *v = s % (1u64 << bits);
            }
            let words = anvil_pack_longs(&values, bits);
            assert_eq!(
                words,
                ref_pack(&values, bits),
                "bits={bits} packed words differ"
            );
            let round = anvil_unpack_longs(&words, bits, 4096).expect("unpack");
            assert_eq!(round, values, "bits={bits} unpack mismatch");
            // Spare cells in the last word read back zero, matching the
            // reference: 4100 values leave room for extras in the tail word.
            let mut padded = values.clone();
            padded.extend_from_slice(&[0, 0, 0, 0]);
            let padded_words = anvil_pack_longs(&padded, bits);
            let extra = anvil_unpack_longs(&padded_words, bits, 4100).expect("unpack spare");
            assert_eq!(extra, padded);
        }
    }

    #[test]
    fn anvil_canonical_unpack_still_rejects_bad_widths_and_truncation() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let words = vec![0i64; 64];
        assert!(anvil_unpack_longs(&words, 0, 8).is_err());
        assert!(anvil_unpack_longs(&words, 33, 8).is_err());
        assert!(anvil_unpack_longs(&words[..1], 15, 4096).is_err());
        assert!(anvil_unpack_longs(&words[..1], 20, 4096).is_err());
        let empty: Vec<i64> = Vec::new();
        assert!(anvil_unpack_longs(&empty, 4, 1).is_err());
    }

    /// The pre-migration FNV-1a-64 loop — the canonical `Fnv1a64`/`fnv1a64`
    /// calls must agree with it on every byte.
    fn ref_fnv1a(bytes: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    #[test]
    fn anvil_fingerprints_match_fnv1a_reference_stream() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for payload in [&b""[..], b"a", b"level.dat", &[0xffu8; 257][..]] {
            assert_eq!(
                anvil_bytes_fingerprint(payload),
                anvil_fingerprint_final(ref_fnv1a(payload)),
                "byte fingerprint for {payload:?}"
            );
        }
        // A small compound: tag id 10, one field "abc" -> Int(7). The byte
        // stream below is exactly what the pre-migration traversal fed the
        // hash — tag ids, big-endian lengths, UTF-16 key units, then values.
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(crate::nbt::NbtString::text("abc"), AnvilNbt::Int(7));
        let tag = AnvilNbt::Compound(fields);
        let mut stream = vec![10u8];
        stream.extend_from_slice(&1u32.to_be_bytes());
        stream.extend_from_slice(&3u32.to_be_bytes());
        for unit in "abc".encode_utf16() {
            stream.extend_from_slice(&unit.to_be_bytes());
        }
        stream.push(3);
        stream.extend_from_slice(&7i32.to_be_bytes());
        assert_eq!(
            anvil_nbt_fingerprint(&tag),
            anvil_fingerprint_final(ref_fnv1a(&stream)),
        );
        // A list feeds element kind, big-endian length, then each tag.
        let tag = AnvilNbt::List(3, vec![AnvilNbt::Int(-1), AnvilNbt::Int(2)]);
        let mut stream = vec![9u8, 3];
        stream.extend_from_slice(&2u32.to_be_bytes());
        stream.push(3);
        stream.extend_from_slice(&(-1i32).to_be_bytes());
        stream.push(3);
        stream.extend_from_slice(&2i32.to_be_bytes());
        assert_eq!(
            anvil_nbt_fingerprint(&tag),
            anvil_fingerprint_final(ref_fnv1a(&stream)),
        );
    }
}

#[cfg(test)]
mod anvil_raw_region_tests {
    use super::*;

    fn raw_tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-raw-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn raw_chunk_nbt(marker: i32) -> AnvilNbt {
        anvil_obj(&[("marker", AnvilNbt::Int(marker))])
    }

    #[test]
    fn raw_region_update_copies_untouched_chunk_sectors_verbatim() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dir = raw_tmp_dir("update");
        let region_path = dir.join("r.0.0.mca");
        let mut region = AnvilRegion::default();
        for (cx, timestamp) in [(0, 11), (1, 22), (2, 33)] {
            region.chunks.insert(
                (cx, 0),
                AnvilChunkRecord {
                    timestamp,
                    compression: 2,
                    nbt: raw_chunk_nbt(cx * 10),
                },
            );
        }
        write_region_file(&region_path, &region).unwrap();
        let before = std::fs::read(&region_path).unwrap();
        let run = |bytes: &[u8], cx: i32| {
            let slot = (cx & 31) as usize;
            let (_offset, sectors, start) = anvil_region_run(bytes, slot, &region_path)
                .unwrap()
                .expect("populated slot");
            bytes[start..start + sectors * ANVIL_SECTOR].to_vec()
        };
        let untouched = [(0, run(&before, 0)), (2, run(&before, 2))];

        let updates = HashMap::from([(
            (1, 0),
            AnvilChunkRecord {
                timestamp: 44,
                compression: 2,
                nbt: raw_chunk_nbt(70),
            },
        )]);
        let (existing, on_disk) =
            read_region_file_selected(&region_path, &HashSet::from([(1, 0)])).unwrap();
        assert!(on_disk.contains_key(&(1, 0)));
        update_region_file_raw_with_existing(&region_path, &updates, existing.as_deref()).unwrap();

        let after = std::fs::read(&region_path).unwrap();
        for (cx, expected) in untouched {
            assert_eq!(run(&after, cx), expected, "chunk ({cx}, 0) raw run changed");
        }
        let decoded = read_region_file(&region_path).unwrap();
        let updated = decoded.chunks.get(&(1, 0)).unwrap();
        assert_eq!(updated.timestamp, 44);
        assert_eq!(updated.nbt.get("marker"), Some(&AnvilNbt::Int(70)));
        assert_eq!(decoded.chunks[&(0, 0)].timestamp, 11);
        assert_eq!(decoded.chunks[&(2, 0)].timestamp, 33);
        assert!(!dir.join("r.0.0.mca.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod anvil_dim_tests {
    use super::*;

    /// The dimension registry is process-global; serialize the
    /// register/assert/reset sequence the way the other dynamic-dimension
    /// fixtures do.
    static ANVIL_DIM_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn custom_dimension_maps_to_the_vanilla_dimensions_path() {
        let _world = crate::world_guard();
        let _gen = worldgen::lock_gen_for_tests();
        let _guard = anvil_lock(&ANVIL_DIM_LOCK);
        worldgen::reset_dimension_registry();
        let sources = vec![worldgen::DatapackDimensionSource::Entries(vec![
            (
                "data/mymod/dimension_type/sky.json".to_string(),
                r#"{"min_y": 0, "height": 128}"#.to_string(),
            ),
            (
                "data/mymod/dimension/sky_realm.json".to_string(),
                r#"{"type": "mymod:sky", "generator": {"type": "minecraft:flat",
                    "settings": {"biome": "mymod:sky_biome", "layers": [
                        {"block": "minecraft:stone", "height": 16}]}}}"#
                    .to_string(),
            ),
        ])];
        assert_eq!(
            worldgen::register_datapack_dimensions(&sources, |_| Some(1)).unwrap(),
            1
        );
        let dim = DimId::parse_dimension_id("mymod:sky_realm").unwrap();
        assert_eq!(
            anvil_dim_region_dir(dim).as_deref(),
            Some("dimensions/mymod/sky_realm/region")
        );
        // The vanilla paths are untouched.
        assert_eq!(
            anvil_dim_region_dir(DimId::Overworld).as_deref(),
            Some("region")
        );
        assert_eq!(
            anvil_dim_region_dir(DimId::Nether).as_deref(),
            Some("DIM-1/region")
        );
        assert_eq!(
            anvil_dim_region_dir(DimId::End).as_deref(),
            Some("DIM1/region")
        );
        // An unregistered slot still has no directory.
        assert_eq!(anvil_dim_region_dir(DimId::from_raw(200)), None);
        worldgen::reset_dimension_registry();
    }

    #[test]
    fn custom_dimension_region_dir_rejects_traversal() {
        for key in [
            "mymod:../evil",
            "mymod:a/../../b",
            "mymod:a//b",
            "mymod:a/./b",
            "mymod:a b",
            "mymod:a\\b",
            "mymod:",
            ":path",
            "mymod",
        ] {
            assert_eq!(anvil_custom_dim_region_dir(key), None, "{key}");
        }
        // A multi-segment dimension path keeps its structure under `dimensions/`.
        assert_eq!(
            anvil_custom_dim_region_dir("mymod:deep/sky_realm").as_deref(),
            Some("dimensions/mymod/deep/sky_realm/region")
        );
    }

    fn save_safety_tmp_dir(tag: &str) -> std::path::PathBuf {
        static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("megu-anvil-{tag}-{}-{nonce}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Overlay data outlives the registration that gave its dimension a path:
    /// a mod dimension unloads, a datapack disappears under a running server.
    /// Saving that dimension used to `expect` the path and panic, which aborts
    /// the whole autosave and costs every other dimension its edits. The
    /// region writer must skip it instead.
    #[test]
    fn live_save_region_skips_unregistered_dimension_without_panicking() {
        let _world = crate::world_guard();
        let _gen = worldgen::lock_gen_for_tests();
        let _guard = anvil_lock(&ANVIL_DIM_LOCK);
        worldgen::reset_dimension_registry();
        let unregistered = DimId::from_raw(200);
        assert_eq!(
            anvil_dim_region_dir(unregistered),
            None,
            "this test needs a dimension the process never registered"
        );
        let dir = save_safety_tmp_dir("save-safety-region");
        let snapshot: HashMap<DimChunkKey, HashMap<u32, u32>> =
            HashMap::from([((unregistered, 3, 4), HashMap::from([(7u32, 1u32)]))]);
        let region = LiveSaveRegion {
            dir: &dir,
            dim: unregistered,
            rx: 0,
            rz: 0,
            chunks: vec![(3, 4)],
            snapshot: &snapshot,
        };
        let mut hashes: HashMap<AnvilPersistedKey, u64> = HashMap::new();
        let mut summary = AnvilSaveSummary::default();
        live_anvil_save_region(region, 1, &mut hashes, &mut summary)
            .expect("an unregistered dimension is skipped, not a save error");
        assert_eq!(summary.chunks_written, 0);
        assert_eq!(summary.region_files, 0);
        assert!(
            hashes.is_empty(),
            "nothing was persisted for the unregistered dimension"
        );
        assert!(
            !dir.join("dimensions").exists(),
            "an unregistered dimension has no directory to write"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The same guarantee through the two entry points a player's save takes:
    /// full save and export both succeed with overlay data stranded in an
    /// unregistered dimension, skip that dimension, and keep the cells in
    /// memory rather than dropping them on the floor.
    #[test]
    fn live_save_and_export_skip_unregistered_dimension_overlay() {
        let _world = crate::world_guard();
        let _gen = worldgen::lock_gen_for_tests();
        let _guard = anvil_lock(&ANVIL_DIM_LOCK);
        worldgen::reset_dimension_registry();
        let unregistered = DimId::from_raw(200);
        let prior = world().snapshot();
        world().clear();
        let _ = world().insert((unregistered, 0i32, 0i32), [(0u32, 1u32)].into());

        let save_dir = save_safety_tmp_dir("save-safety-save-all");
        let save = live_anvil_save_dir(&save_dir).expect("save survives an unregistered dimension");
        assert!(save.level_written);
        assert_eq!(save.chunks_written, 0);
        assert_eq!(save.region_files, 0);
        assert!(!save_dir.join("dimensions").exists());
        assert_eq!(
            world()
                .get_cloned(&(unregistered, 0, 0))
                .map(|cells| cells.len()),
            Some(1),
            "only the write is skipped; the overlay stays live"
        );

        let export_dir = save_safety_tmp_dir("save-safety-export");
        let export =
            export_anvil_world(&export_dir).expect("export survives an unregistered dimension");
        assert!(export.level_written);
        assert_eq!(export.chunks_written, 0);
        assert_eq!(export.region_files, 0);
        assert!(!export_dir.join("dimensions").exists());

        world().restore_all(prior);
        std::fs::remove_dir_all(&save_dir).unwrap();
        std::fs::remove_dir_all(&export_dir).unwrap();
    }
}

#[cfg(test)]
mod anvil_lossless_tests {
    use super::*;

    /// The dimension registry is process-global; serialize the
    /// register/import/reset sequence the way `anvil_dim_tests` does.
    static ANVIL_LOSSLESS_DIM_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-lossless-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Snapshot every process-global these paths touch, cleared on entry and
    /// restored on drop — the same discipline `AnvilWorldFixture` gives the
    /// gated suite, minus its vanilla-data requirement.
    struct LosslessFixture {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        block_entities: HashMap<DimBlockPos, AnvilNbt>,
        chunk_preserved:
            HashMap<DimChunkKey, std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>>,
        tombstones: HashMap<DimChunkKey, HashMap<i8, HashMap<u16, AnvilNbt>>>,
        section_biomes: HashMap<DimChunkKey, HashMap<i8, AnvilSectionBiomes>>,
        player_preserved:
            HashMap<[u8; 16], std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>>,
        saved: HashMap<[u8; 16], PlayerSave>,
        persisted: HashMap<AnvilPersistedKey, u64>,
        playerdata_hashes: HashMap<(std::path::PathBuf, [u8; 16]), u64>,
        _world: std::sync::MutexGuard<'static, ()>,
        _gen: std::sync::MutexGuard<'static, ()>,
        _dim: std::sync::MutexGuard<'static, ()>,
    }

    impl LosslessFixture {
        fn new() -> Self {
            let _world = crate::world_guard();
            let _gen = worldgen::lock_gen_for_tests();
            let _dim = anvil_lock(&ANVIL_LOSSLESS_DIM_LOCK);
            worldgen::reset_dimension_registry();
            let fixture = LosslessFixture {
                world: world().snapshot(),
                block_entities: anvil_lock(anvil_block_entities()).clone(),
                chunk_preserved: anvil_lock(anvil_chunk_preserved()).clone(),
                tombstones: anvil_lock(anvil_block_tombstones()).clone(),
                section_biomes: anvil_lock(anvil_section_biomes()).clone(),
                player_preserved: anvil_lock(anvil_playerdata_preserved()).clone(),
                saved: anvil_lock(saved_players()).clone(),
                persisted: anvil_lock(anvil_persisted_hashes()).clone(),
                playerdata_hashes: anvil_lock(anvil_playerdata_hashes()).clone(),
                _world,
                _gen,
                _dim,
            };
            world().clear();
            anvil_lock(anvil_block_entities()).clear();
            anvil_lock(anvil_chunk_preserved()).clear();
            anvil_lock(anvil_block_tombstones()).clear();
            anvil_lock(anvil_section_biomes()).clear();
            anvil_lock(anvil_playerdata_preserved()).clear();
            anvil_lock(saved_players()).clear();
            anvil_lock(anvil_persisted_hashes()).clear();
            anvil_lock(anvil_playerdata_hashes()).clear();
            fixture
        }
    }

    impl std::ops::Drop for LosslessFixture {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *anvil_lock(anvil_block_entities()) = std::mem::take(&mut self.block_entities);
            *anvil_lock(anvil_chunk_preserved()) = std::mem::take(&mut self.chunk_preserved);
            *anvil_lock(anvil_block_tombstones()) = std::mem::take(&mut self.tombstones);
            *anvil_lock(anvil_section_biomes()) = std::mem::take(&mut self.section_biomes);
            *anvil_lock(anvil_playerdata_preserved()) = std::mem::take(&mut self.player_preserved);
            *anvil_lock(saved_players()) = std::mem::take(&mut self.saved);
            *anvil_lock(anvil_persisted_hashes()) = std::mem::take(&mut self.persisted);
            *anvil_lock(anvil_playerdata_hashes()) = std::mem::take(&mut self.playerdata_hashes);
            worldgen::reset_dimension_registry();
        }
    }

    /// A single-section chunk record: every cell of section `sec_y` is
    /// `palette[0]` (no `data`), the way an all-one-block section stores.
    fn one_palette_chunk_nbt(cx: i32, cz: i32, sec_y: i8, palette: Vec<AnvilNbt>) -> AnvilNbt {
        anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("xPos", AnvilNbt::Int(cx)),
            ("zPos", AnvilNbt::Int(cz)),
            ("yPos", AnvilNbt::Int(-4)),
            ("Status", anvil_s("minecraft:full")),
            (
                "sections",
                anvil_list(vec![anvil_obj(&[
                    ("Y", AnvilNbt::Byte(sec_y)),
                    (
                        "block_states",
                        anvil_obj(&[("palette", anvil_list(palette))]),
                    ),
                ])]),
            ),
            ("block_entities", anvil_list(Vec::new())),
        ])
    }

    fn write_one_chunk_region(dir: &std::path::Path, nbt: AnvilNbt) {
        std::fs::create_dir_all(dir).unwrap();
        let mut region = AnvilRegion::default();
        region.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 1,
                compression: 2,
                nbt,
            },
        );
        write_region_file(&dir.join("r.0.0.mca"), &region).unwrap();
    }

    /// The palette compound `cell` indexes into inside one section NBT's
    /// `block_states`.
    #[cfg(megu_vanilla_data)]
    fn cell_palette_entry(section: &AnvilNbt, cell: usize) -> AnvilNbt {
        let bs = section.get("block_states").unwrap();
        let palette = bs.get("palette").and_then(AnvilNbt::list).unwrap();
        let idx = match bs.get("data") {
            Some(AnvilNbt::LongArray(data)) => {
                let bits = anvil_bits_for(palette.len(), 4);
                anvil_unpack_longs(data, bits, 4096).unwrap()[cell] as usize
            }
            _ => 0,
        };
        palette[idx].clone()
    }

    /// A section entry carrying only `Y` and a `biomes` block: the biome half of a
    /// vanilla section, without the `block_states` these tests do not need.
    fn biome_section_nbt(y: i8, palette: &[&str], cells: &[u8; 64]) -> AnvilNbt {
        let mut biomes = vec![(
            "palette",
            anvil_list(palette.iter().map(|name| anvil_s(name)).collect()),
        )];
        if palette.len() != 1 {
            let indices: Vec<u64> = cells.iter().map(|&cell| u64::from(cell)).collect();
            biomes.push((
                "data",
                AnvilNbt::LongArray(anvil_pack_longs(&indices, anvil_bits_for(palette.len(), 1))),
            ));
        }
        anvil_obj(&[("Y", AnvilNbt::Byte(y)), ("biomes", anvil_obj(&biomes))])
    }

    /// The 64 biome names one section record's `biomes` block decodes to, read the
    /// way `anvil_section_from_nbt` reads it.
    fn section_biome_names(section: &AnvilNbt) -> [String; 64] {
        let biomes = section.get("biomes").expect("section carries biomes");
        let palette = biomes
            .get("palette")
            .and_then(AnvilNbt::list)
            .expect("biomes palette");
        let names: Vec<String> = palette.iter().filter_map(anvil_str_of).collect();
        let mut cells: [String; 64] = std::array::from_fn(|_| String::new());
        match biomes.get("data") {
            Some(AnvilNbt::LongArray(data)) => {
                let bits = anvil_bits_for(names.len(), 1);
                let indices = anvil_unpack_longs(data, bits, 64).unwrap();
                for (cell, index) in indices.iter().enumerate() {
                    cells[cell] = names[*index as usize].clone();
                }
            }
            _ => {
                assert_eq!(names.len(), 1, "a data-less biome palette names one biome");
                cells.fill(names[0].clone());
            }
        }
        cells
    }

    /// The cell pattern the biome tests plant in section `Y=-4`:
    /// `minecraft:snowy_taiga` on even cells, `minecraft:ice_spikes` on odd.
    fn mixed_biome_cells() -> [u8; 64] {
        std::array::from_fn(|cell| u8::from(cell % 2 == 1))
    }

    /// The two-section source chunk both biome tests import: a mixed two-name
    /// palette below y=0 and a single-name one above it, the two shapes a vanilla
    /// section stores.
    fn biome_source_chunk(cx: i32, cz: i32) -> AnvilNbt {
        anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("xPos", AnvilNbt::Int(cx)),
            ("zPos", AnvilNbt::Int(cz)),
            ("yPos", AnvilNbt::Int(-4)),
            ("Status", anvil_s("minecraft:full")),
            (
                "sections",
                anvil_list(vec![
                    biome_section_nbt(
                        -4,
                        &["minecraft:snowy_taiga", "minecraft:ice_spikes"],
                        &mixed_biome_cells(),
                    ),
                    biome_section_nbt(3, &["minecraft:mushroom_fields"], &[0u8; 64]),
                ]),
            ),
            ("block_entities", anvil_list(Vec::new())),
        ])
    }

    /// One chunk record into `dir`, keeping any sibling slot the file already has.
    fn write_chunk_at(dir: &std::path::Path, cx: i32, cz: i32, nbt: AnvilNbt) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(format!("r.{}.{}.mca", cx.div_euclid(32), cz.div_euclid(32)));
        let mut region = read_region_file(&path).unwrap_or_default();
        region.chunks.insert(
            (cx, cz),
            AnvilChunkRecord {
                timestamp: 1,
                compression: 2,
                nbt,
            },
        );
        write_region_file(&path, &region).unwrap();
    }

    /// Assert an exported chunk still carries exactly the source's biome cells.
    fn assert_source_biomes(nbt: &AnvilNbt, pass: &str) {
        let sections = nbt
            .get("sections")
            .and_then(AnvilNbt::list)
            .unwrap_or_else(|| panic!("{pass}: exported chunk carries sections"));
        let section_at = |y: i8| {
            sections
                .iter()
                .find(|section| anvil_i8(section, "Y") == Some(y))
                .unwrap_or_else(|| panic!("{pass}: exported chunk carries section Y={y}"))
        };
        let low = section_biome_names(section_at(-4));
        for (cell, name) in low.iter().enumerate() {
            let want = if cell % 2 == 1 {
                "minecraft:ice_spikes"
            } else {
                "minecraft:snowy_taiga"
            };
            assert_eq!(
                name.as_str(),
                want,
                "{pass}: cell {cell} of section Y=-4 is {name}, not the source biome"
            );
        }
        let high = section_biome_names(section_at(3));
        assert!(
            high.iter().all(|name| name == "minecraft:mushroom_fields"),
            "{pass}: section Y=3 biomes {high:?} lost the source's single-name palette"
        );
    }

    /// Every unknown root entry a modded chunk carries survives an
    /// import -> edit -> save cycle, and the codec's own keys are emitted
    /// exactly once, with the codec's values.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn chunk_roundtrip_preserves_unknown_root_nbt_and_block_entities() {
        let _f = LosslessFixture::new();
        let dir = tmp_dir("chunk-extras");
        let mod_be = anvil_obj(&[
            ("id", anvil_s("mekanism:metallurgic_infuser")),
            ("x", AnvilNbt::Int(3)),
            ("y", AnvilNbt::Int(65)),
            ("z", AnvilNbt::Int(4)),
            ("stored_energy", AnvilNbt::Long(987654)),
        ]);
        // `Heightmaps` is deliberately absent: the writer recomputes it from the cells
        // it emits (`heightmaps_are_recomputed_from_the_written_sections` pins that), so
        // it is the one root entry a round trip does not copy.
        let extras: Vec<(&str, AnvilNbt)> = vec![
            (
                "structures",
                anvil_obj(&[("References", anvil_obj(&[])), ("starts", anvil_obj(&[]))]),
            ),
            (
                "neoforge:attachments",
                anvil_obj(&[("mekanism:heat", AnvilNbt::Double(1.5f64.to_bits()))]),
            ),
            ("ForgeData", anvil_obj(&[("flag", AnvilNbt::Byte(1))])),
            (
                "ForgeCaps",
                anvil_obj(&[("parent", anvil_s("forge:energy"))]),
            ),
            ("fabric:attachments", anvil_list(vec![anvil_s("fabric:x")])),
            ("cardinal_components", anvil_obj(&[("c", AnvilNbt::Int(3))])),
            ("InhabitedTime", AnvilNbt::Long(4321)),
            ("LastUpdate", AnvilNbt::Long(9999)),
            ("blending_data", anvil_obj(&[("status", AnvilNbt::Byte(2))])),
            (
                "below_zero_retrogen",
                anvil_obj(&[("target_status", anvil_s("minecraft:full"))]),
            ),
            (
                "entities",
                anvil_list(vec![anvil_obj(&[("id", anvil_s("minecraft:zombie"))])]),
            ),
            (
                "block_ticks",
                anvil_list(vec![anvil_obj(&[("i", anvil_s("minecraft:water"))])]),
            ),
            ("fluid_ticks", anvil_list(Vec::new())),
            (
                "CarvingMasks",
                anvil_obj(&[("air", AnvilNbt::ByteArray(vec![1, 2, 3]))]),
            ),
        ];
        let mut root_fields: Vec<(&str, AnvilNbt)> = vec![
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("xPos", AnvilNbt::Int(0)),
            ("zPos", AnvilNbt::Int(0)),
            ("yPos", AnvilNbt::Int(-4)),
            ("Status", anvil_s("minecraft:full")),
            (
                "sections",
                anvil_list(vec![anvil_obj(&[
                    ("Y", AnvilNbt::Byte(0)),
                    (
                        "block_states",
                        anvil_obj(&[(
                            "palette",
                            anvil_list(vec![anvil_obj(&[("Name", anvil_s("minecraft:stone"))])]),
                        )]),
                    ),
                ])]),
            ),
            ("block_entities", anvil_list(vec![mod_be.clone()])),
        ];
        root_fields.extend(extras.iter().cloned());
        write_one_chunk_region(&dir.join("region"), anvil_obj(&root_fields));

        let report = import_anvil_world(&dir).unwrap();
        assert_eq!(report.chunks.len(), 1);
        apply_anvil_import(&report);
        // One real edit makes the chunk dirty so it re-encodes; a different
        // state than anything the source palette carried keeps the write
        // forced in every registry environment.
        let dirt = name_to_state("minecraft:dirt").unwrap();
        world()
            .write(&(DimId::Overworld, 0, 0))
            .entry((DimId::Overworld, 0, 0))
            .or_default()
            .insert(local_idx(1, 5, 2), dirt);

        let summary = live_anvil_save_dir(&dir).unwrap();
        assert!(summary.chunks_written >= 1);

        let saved = read_region_file(&dir.join("region/r.0.0.mca")).unwrap();
        let nbt = &saved.chunks[&(0, 0)].nbt;
        for (key, value) in &extras {
            assert_eq!(
                nbt.get(key),
                Some(value),
                "preserved root entry {key} round-trips"
            );
        }
        // Emitted keys carry the codec's own values, not a stale duplicate.
        assert_eq!(anvil_i32(nbt, "xPos"), Some(0));
        assert_eq!(anvil_i32(nbt, "DataVersion"), Some(ANVIL_DATA_VERSION));
        assert_eq!(anvil_str(nbt, "Status").as_deref(), Some("minecraft:full"));
        // The mod block entity comes back out verbatim.
        let entities = nbt.get("block_entities").and_then(AnvilNbt::list).unwrap();
        assert!(
            entities.contains(&mod_be),
            "modded block entity survives: {entities:?}"
        );

        // A second save finds the merged payload already on disk and skips.
        let again = live_anvil_save_dir(&dir).unwrap();
        assert!(again.skipped_unchanged_writes >= 1);
    }

    /// `playerdata/<uuid>.dat` round-trips every root field the `PlayerSave`
    /// schema does not own — mod attachments and vanilla metadata alike.
    #[test]
    fn playerdata_roundtrip_preserves_unknown_root_nbt() {
        // The save merges every live `clients()` record over `saved_players`, so
        // an exact `(written, skipped)` count needs the isolated child: a client
        // another test in this process has registered would add its own record.
        if test_support::isolated_world_test() {
            return;
        }
        let _f = LosslessFixture::new();
        let dir = tmp_dir("player-extras");
        let uuid = [0x42u8; 16];
        let save = PlayerSave {
            position: (DimId::Overworld, 1.5, 65.0, -2.5, 45.0, -5.0),
            inventory: HashMap::new(),
            ender_chest: HashMap::new(),
            held: 4,
            health: 18.0,
            absorption: 2.0,
            food: 17,
            saturation: 3.5,
            exhaustion: 0.75,
            xp_level: 9,
            xp_progress: 0.25,
            xp_total: 120,
            gamemode: 1,
            effects: vec![],
            respawn: None,
        };
        let extras: Vec<(&str, AnvilNbt)> = vec![
            (
                "neoforge:attachments",
                anvil_obj(&[("mekanism:skills", AnvilNbt::Int(7))]),
            ),
            ("ForgeData", anvil_obj(&[("seen", AnvilNbt::Byte(1))])),
            ("ForgeCaps", anvil_obj(&[("mana", AnvilNbt::Int(50))])),
            (
                "recipeBook",
                anvil_obj(&[("isFilteringCraftable", AnvilNbt::Byte(1))]),
            ),
            (
                "warden_spawn_tracker",
                anvil_obj(&[("warning_level", AnvilNbt::Int(2))]),
            ),
            ("fabric:attachments", anvil_list(vec![anvil_s("fabric:y")])),
            ("cardinal_components", anvil_obj(&[("c", AnvilNbt::Int(9))])),
            (
                "ShoulderEntityLeft",
                anvil_obj(&[("id", anvil_s("minecraft:parrot"))]),
            ),
            (
                "ShoulderEntityRight",
                anvil_obj(&[("id", anvil_s("minecraft:parrot"))]),
            ),
            ("RootVehicle", anvil_obj(&[("attach", AnvilNbt::Int(1))])),
        ];
        let mut root = playerdata_nbt_root(&uuid, &save);
        if let AnvilNbt::Compound(map) = &mut root {
            for (key, value) in &extras {
                map.insert(crate::nbt::NbtString::text(key), value.clone());
            }
        }
        let nbt = crate::nbt::write_named(&crate::nbt::NbtString(Vec::new()), &root).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write as _;
        encoder.write_all(&nbt).unwrap();
        let bytes = encoder.finish().unwrap();
        let player_dir = dir.join("playerdata");
        std::fs::create_dir_all(&player_dir).unwrap();
        std::fs::write(player_dir.join(playerdata_file_name(&uuid)), bytes).unwrap();

        assert_eq!(load_all_playerdata_dat(&dir).unwrap(), 1);
        let (written, skipped) = write_all_playerdata_dat(&dir).unwrap();
        assert_eq!((written, skipped), (1, 0));

        let back = std::fs::read(player_dir.join(playerdata_file_name(&uuid))).unwrap();
        let (_, root) = crate::nbt::read_gzip(&back, ANVIL_LEVEL_NBT_BUDGET).unwrap();
        for (key, value) in &extras {
            assert_eq!(
                root.get(key),
                Some(value),
                "preserved playerdata entry {key} round-trips"
            );
        }
        assert_eq!(
            root.get("UUID"),
            Some(&AnvilNbt::IntArray(uuid_to_int_array(&uuid)))
        );
        // The `PlayerSave` fields still decode to the same record.
        let (_, parsed, _) = playerdata_from_bytes(&back).unwrap();
        assert_eq!(parsed.health, 18.0);
        assert_eq!(parsed.xp_level, 9);
    }

    /// An unresolvable palette entry is never rewritten as air: every cell a
    /// mod block filled restores its `{Name, Properties}` verbatim, while a
    /// cell gameplay genuinely edited keeps the edit.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn mod_block_palette_entry_survives_chunk_roundtrip() {
        let _f = LosslessFixture::new();
        let dir = tmp_dir("mod-block");
        let mod_entry = anvil_obj(&[
            ("Name", anvil_s("othermod:quantum_quarry")),
            (
                "Properties",
                anvil_obj(&[("facing", anvil_s("north")), ("active", anvil_s("true"))]),
            ),
        ]);
        write_one_chunk_region(
            &dir.join("region"),
            one_palette_chunk_nbt(0, 0, 0, vec![mod_entry.clone()]),
        );

        let report = import_anvil_world(&dir).unwrap();
        assert_eq!(report.chunks.len(), 1);
        assert_eq!(report.chunks[0].unknown_states, 1);
        apply_anvil_import(&report);
        // The decode mapped the mod block to air everywhere.
        let edits = world()
            .get_cloned(&(DimId::Overworld, 0, 0))
            .expect("chunk imported");
        assert!(edits.values().all(|&st| st == 0));

        // A genuine gameplay edit in the same section: dirt at (1, 5, 2).
        let dirt = name_to_state("minecraft:dirt").unwrap();
        world()
            .write(&(DimId::Overworld, 0, 0))
            .entry((DimId::Overworld, 0, 0))
            .or_default()
            .insert(local_idx(1, 5, 2), dirt);
        let summary = live_anvil_save_dir(&dir).unwrap();
        assert!(summary.chunks_written >= 1);

        let saved = read_region_file(&dir.join("region/r.0.0.mca")).unwrap();
        let nbt = &saved.chunks[&(0, 0)].nbt;
        let sections = nbt.get("sections").and_then(AnvilNbt::list).unwrap();
        let section = sections
            .iter()
            .find(|s| anvil_i8(s, "Y") == Some(0))
            .unwrap();
        // Untouched cell: the original palette entry, Properties included.
        assert_eq!(cell_palette_entry(section, 0), mod_entry);
        // The edited cell carries the edit, not the tombstone. ly=5, lz=2,
        // lx=1 -> (5<<8)|(2<<4)|1.
        assert_eq!(
            cell_palette_entry(section, (5 << 8) | (2 << 4) | 1),
            anvil_state_entry(dirt)
        );
        // And the palette holds a real block somewhere the tombstone does
        // not explain: only one untouched cell is enough to prove it.
        let palette = section
            .get("block_states")
            .and_then(|bs| bs.get("palette"))
            .and_then(AnvilNbt::list)
            .unwrap();
        assert!(palette.contains(&mod_entry));
    }

    /// A Vanilla world's biome map is save data, not something this build's
    /// generator can reproduce: every 4x4x4 cell of every imported section has to
    /// come back out of a save unchanged. The old export answered every section from
    /// `anvil_export_biomes` — `minecraft:plains` for a world no generator covers —
    /// so a snowy taiga was rewritten to plains the first time Megu saved it, which
    /// is what a Vanilla reload then saw.
    #[test]
    fn imported_biome_cells_survive_the_save_rewrite() {
        let _f = LosslessFixture::new();
        let dir = tmp_dir("biomes-save-in");
        write_chunk_at(&dir.join("region"), 7, 9, biome_source_chunk(7, 9));

        let report = import_anvil_world(&dir).unwrap();
        assert_eq!(report.chunks.len(), 1);
        assert!(report.chunk_errors.is_empty(), "{:?}", report.chunk_errors);
        apply_anvil_import(&report);
        // A neighbouring chunk this process never imported: it must keep answering
        // from the generator, so preservation stays per imported section instead of
        // becoming a global "write whatever was loaded first" switch.
        world()
            .write(&(DimId::Overworld, 8, 9))
            .entry((DimId::Overworld, 8, 9))
            .or_default()
            .insert(local_idx(1, 70, 2), 0);

        let out = tmp_dir("biomes-save-out");
        let exported = export_anvil_world(&out).unwrap();
        assert_eq!(exported.chunks_written, 2);
        let region = read_region_file(&out.join("region/r.0.0.mca")).unwrap();
        assert_source_biomes(&region.chunks[&(7, 9)].nbt, "first save");

        let fresh_sections = region.chunks[&(8, 9)]
            .nbt
            .get("sections")
            .and_then(AnvilNbt::list)
            .unwrap();
        let fresh = section_biome_names(
            fresh_sections
                .iter()
                .find(|section| anvil_i8(section, "Y") == Some(-4))
                .expect("generated chunk carries section Y=-4"),
        );
        let default = anvil_export_biomes(DimId::Overworld, 8, -4, 9)
            .expect("the generator default is always available");
        assert_eq!(
            fresh.as_slice(),
            default.as_slice(),
            "a chunk the source world never carried keeps the generator answer"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// The exported palette has to decode back to the same cells, so a world Megu
    /// touches twice does not drift: import -> save -> import -> save is idempotent
    /// on the biome map.
    #[test]
    fn biome_cells_survive_a_second_import_save_cycle() {
        let _f = LosslessFixture::new();
        let dir = tmp_dir("biomes-cycle-in");
        write_chunk_at(&dir.join("region"), 7, 9, biome_source_chunk(7, 9));
        apply_anvil_import(&import_anvil_world(&dir).unwrap());

        let first = tmp_dir("biomes-cycle-1");
        export_anvil_world(&first).unwrap();
        let saved = read_region_file(&first.join("region/r.0.0.mca")).unwrap();
        assert_source_biomes(&saved.chunks[&(7, 9)].nbt, "first save");
        let reread = import_anvil_world(&first).unwrap();
        assert_eq!(reread.chunks.len(), 1);
        assert!(reread.chunk_errors.is_empty(), "{:?}", reread.chunk_errors);
        apply_anvil_import(&reread);

        let second = tmp_dir("biomes-cycle-2");
        export_anvil_world(&second).unwrap();
        let region = read_region_file(&second.join("region/r.0.0.mca")).unwrap();
        assert_source_biomes(&region.chunks[&(7, 9)].nbt, "second save");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    /// `dimensions/<ns>/<path>/region` imports under a registered `DimId`,
    /// keeps the level.dat window, and exports back to the same layout —
    /// while symlinked and invalid directory names never import.
    #[test]
    fn custom_dimension_import_and_export_roundtrip() {
let _f = LosslessFixture::new();
        let dir = tmp_dir("custom-dim");
        let level = AnvilLevelDat {
            data: anvil_obj(&[(
                "WorldGenSettings",
                anvil_obj(&[(
                    "dimensions",
                    anvil_obj(&[(
                        "mymod:sky_realm",
                        anvil_obj(&[
                            (
                                "type",
                                anvil_obj(&[
                                    ("min_y", AnvilNbt::Int(0)),
                                    ("height", AnvilNbt::Int(128)),
                                ]),
                            ),
                            (
                                "generator",
                                anvil_obj(&[("type", anvil_s("minecraft:debug"))]),
                            ),
                        ]),
                    )]),
                )]),
            )]),
        };
        write_level_dat_path(&dir.join("level.dat"), &level).unwrap();
        write_one_chunk_region(
            &dir.join("dimensions/mymod/sky_realm/region"),
            one_palette_chunk_nbt(
                0,
                0,
                0,
                vec![anvil_obj(&[("Name", anvil_s("minecraft:stone"))])],
            ),
        );
        // Decoys that must never import: a symlinked namespace pointing
        // outside the world, an invalid segment, and a bare
        // `dimensions/<ns>/region` with no dimension path.
        let outside = tmp_dir("custom-dim-outside");
        write_one_chunk_region(
            &outside.join("region"),
            one_palette_chunk_nbt(
                5,
                5,
                0,
                vec![anvil_obj(&[("Name", anvil_s("minecraft:dirt"))])],
            ),
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, dir.join("dimensions/evil")).unwrap();
        write_one_chunk_region(
            &dir.join("dimensions/BadNS/deep/region"),
            one_palette_chunk_nbt(
                7,
                7,
                0,
                vec![anvil_obj(&[("Name", anvil_s("minecraft:dirt"))])],
            ),
        );
        write_one_chunk_region(
            &dir.join("dimensions/mymod/region"),
            one_palette_chunk_nbt(
                9,
                9,
                0,
                vec![anvil_obj(&[("Name", anvil_s("minecraft:dirt"))])],
            ),
        );

        let report = import_anvil_world(&dir).unwrap();
        let dim = DimId::parse_dimension_id("mymod:sky_realm").expect("dimension registered");
        // The level.dat `type` supplied the real window, not the fallback's.
        assert_eq!(dim.min_y(), 0);
        assert_eq!(dim.height(), 128);
        let imported: Vec<_> = report.chunks.iter().filter(|c| c.dim == dim).collect();
        assert_eq!(imported.len(), 1);
        assert_eq!((imported[0].cx, imported[0].cz), (0, 0));
        // None of the decoys imported a chunk.
        assert!(!report.chunks.iter().any(|c| (c.cx, c.cz) == (5, 5)));
        assert!(!report.chunks.iter().any(|c| (c.cx, c.cz) == (7, 7)));
        assert!(!report.chunks.iter().any(|c| (c.cx, c.cz) == (9, 9)));

        apply_anvil_import(&report);
        let out = tmp_dir("custom-dim-out");
        export_anvil_world(&out).unwrap();
        assert!(
            out.join("dimensions/mymod/sky_realm/region/r.0.0.mca")
                .is_file(),
            "custom dimension exports back to the same vanilla layout"
        );
        // The exported level.dat keeps the dimension entry so a re-import
        // recovers the real window rather than the fallback's.
        let exported = read_level_dat_path(&out.join("level.dat")).unwrap();
        let entry = exported
            .data()
            .get("WorldGenSettings")
            .and_then(|w| w.get("dimensions"))
            .and_then(|dims| dims.get("mymod:sky_realm"))
            .expect("exported level.dat keeps the custom dimension");
        let ty = entry.get("type").unwrap();
        assert_eq!(anvil_i32(ty, "min_y"), Some(0));
        assert_eq!(anvil_i32(ty, "height"), Some(128));
    }

    /// `dimensions/<ns>/<path>/region` alone counts as world data for the
    /// live loader's shape check.
    #[test]
    fn anvil_dir_has_data_sees_custom_dimension_regions() {
        let _f = LosslessFixture::new();
        let dir = tmp_dir("has-data");
        assert!(!anvil_dir_has_data(&dir));
        write_one_chunk_region(
            &dir.join("dimensions/mymod/sky_realm/region"),
            one_palette_chunk_nbt(
                0,
                0,
                0,
                vec![anvil_obj(&[("Name", anvil_s("minecraft:stone"))])],
            ),
        );
        assert!(anvil_dir_has_data(&dir));
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod anvil_container_save_tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-containers-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Snapshot every process-global a full save reads, cleared on entry and
    /// restored on drop — the suite shares these stores, and a container left
    /// behind by one test would ride into the next one's exported chunk.
    struct ContainerSaveFixture {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        block_entities: HashMap<DimBlockPos, AnvilNbt>,
        chests: HashMap<ContainerKey, HashMap<i16, Stack>>,
        furnaces: Vec<(DimBlockPos, Furnace)>,
        pending_loot: HashMap<DimBlockPos, PendingBlockLoot>,
        persisted: HashMap<AnvilPersistedKey, u64>,
        _world: std::sync::MutexGuard<'static, ()>,
        _gen: std::sync::MutexGuard<'static, ()>,
    }

    impl ContainerSaveFixture {
        fn new() -> Self {
            let _world = crate::world_guard();
            let _gen = worldgen::lock_gen_for_tests();
            // One statement per store: a guard captured inside a struct literal
            // would live until the end of the enclosing statement, holding every
            // store at once.
            let world_cells = world().snapshot();
            let block_entities = anvil_lock(anvil_block_entities()).clone();
            let saved_chests = anvil_lock(chests()).clone();
            // `Furnace` carries memo tables, not state: rebuild the record
            // around the three stacks and the two counters on the way back.
            let saved_furnaces: Vec<(DimBlockPos, Furnace)> = anvil_lock(furnaces())
                .iter()
                .map(|(&key, furnace)| (key, clone_furnace_for_footer(furnace)))
                .collect();
            let pending_loot = anvil_lock(pending_block_loot()).clone();
            let persisted = anvil_lock(anvil_persisted_hashes()).clone();
            let fixture = ContainerSaveFixture {
                world: world_cells,
                block_entities,
                chests: saved_chests,
                furnaces: saved_furnaces,
                pending_loot,
                persisted,
                _world,
                _gen,
            };
            world().clear();
            anvil_lock(anvil_block_entities()).clear();
            anvil_lock(chests()).clear();
            anvil_lock(furnaces()).clear();
            anvil_lock(pending_block_loot()).clear();
            anvil_lock(anvil_persisted_hashes()).clear();
            fixture
        }
    }

    impl std::ops::Drop for ContainerSaveFixture {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *anvil_lock(anvil_block_entities()) = std::mem::take(&mut self.block_entities);
            *anvil_lock(chests()) = std::mem::take(&mut self.chests);
            {
                // Scoped so the furnace guard is gone before the next store.
                let mut store = anvil_lock(furnaces());
                store.clear();
                store.extend(std::mem::take(&mut self.furnaces));
            }
            *anvil_lock(pending_block_loot()) = std::mem::take(&mut self.pending_loot);
            *anvil_lock(anvil_persisted_hashes()) = std::mem::take(&mut self.persisted);
        }
    }

    /// Plant one block in the overlay: it makes the chunk dirty and lets a live
    /// container's `id` resolve to the block it actually lives in.
    fn plant_block(dim: DimId, (_, x, y, z): DimBlockPos, name: &str) {
        let Some(state) = name_to_state(name) else {
            return;
        };
        world()
            .write(&(dim, x >> 4, z >> 4))
            .entry((dim, x >> 4, z >> 4))
            .or_default()
            .insert(local_idx(x, y, z), state);
    }

    /// A chunk with one overlay edit, so the full save has something to write.
    fn dirty_chunk(dim: DimId, cx: i32, cz: i32) {
        plant_block(dim, (dim, cx * 16 + 1, 62, cz * 16 + 1), "stone");
        assert!(
            world()
                .get_cloned(&(dim, cx, cz))
                .is_some_and(|cells| !cells.is_empty()),
            "the chunk carries an overlay edit to flush"
        );
    }

    /// The `block_entities` list one saved region file holds for `(cx, cz)`.
    fn saved_block_entities(dir: &std::path::Path, cx: i32, cz: i32) -> Vec<AnvilNbt> {
        let region_dir = anvil_dim_region_dir(DimId::Overworld).expect("overworld region dir");
        let region = read_region_file(
            &dir.join(region_dir)
                .join(format!("r.{}.{}.mca", cx.div_euclid(32), cz.div_euclid(32))),
        )
        .expect("full save wrote the region file");
        region.chunks[&(cx, cz)]
            .nbt
            .get("block_entities")
            .and_then(AnvilNbt::list)
            .expect("the saved chunk carries block_entities")
            .to_vec()
    }

    /// Every record the saved chunk carries for one position.
    fn records_at(entities: &[AnvilNbt], (_, x, y, z): DimBlockPos) -> Vec<AnvilNbt> {
        entities
            .iter()
            .filter(|entity| {
                anvil_i32(entity, "x") == Some(x)
                    && anvil_i32(entity, "y") == Some(y)
                    && anvil_i32(entity, "z") == Some(z)
            })
            .cloned()
            .collect()
    }

    /// `/save-all` writes what the live stores hold and leaves them in memory. The
    /// full-save path used to encode only the imported tags, so every chest a
    /// player had filled lived in the process heap and nowhere else — the next
    /// load handed back an empty one.
    #[test]
    fn full_anvil_save_preserves_live_containers_without_evicting_them() {
        let _fixture = ContainerSaveFixture::new();
        let dir = tmp_dir("full-save");
        let (cx, cz) = (37i32, -23i32);
        dirty_chunk(DimId::Overworld, cx, cz);
        let chest_pos: DimBlockPos = (DimId::Overworld, cx * 16 + 1, 70, cz * 16 + 2);
        let furnace_pos: DimBlockPos = (DimId::Overworld, cx * 16 + 2, 71, cz * 16 + 2);
        let shulker_pos: DimBlockPos = (DimId::Overworld, cx * 16 + 3, 72, cz * 16 + 2);
        plant_block(DimId::Overworld, chest_pos, "chest");
        plant_block(DimId::Overworld, furnace_pos, "furnace");
        plant_block(DimId::Overworld, shulker_pos, "shulker_box");

        let diamond = name_to_item("minecraft:diamond").expect("diamond item");
        let sword = name_to_item("minecraft:iron_sword").expect("iron sword item");
        let mut chest_slots: HashMap<i16, Stack> = HashMap::new();
        chest_slots.insert(0, (diamond, 5, Vec::new()));
        // A data component rides the same record: dropping it would hand the
        // player a repaired sword back.
        chest_slots.insert(3, (sword, 1, vec![(COMP_DAMAGE, vec![7])]));
        let mut shulker_slots: HashMap<i16, Stack> = HashMap::new();
        shulker_slots.insert(0, (diamond, 64, Vec::new()));
        let raw_iron_id: Stack = (
            name_to_item("minecraft:raw_iron").expect("raw iron item"),
            3,
            Vec::new(),
        );
        let coal_id: Stack = (
            name_to_item("minecraft:coal").expect("coal item"),
            7,
            Vec::new(),
        );
        let ingot_id: Stack = (
            name_to_item("minecraft:iron_ingot").expect("iron ingot item"),
            2,
            Vec::new(),
        );
        let mut furnace = Furnace::empty();
        furnace.input = raw_iron_id.clone();
        furnace.fuel = coal_id.clone();
        furnace.output = ingot_id.clone();
        furnace.burn_left = 120;
        furnace.progress = 45;
        let furnace_slots: HashMap<i16, Stack> = HashMap::from([
            (0i16, raw_iron_id.clone()),
            (1, coal_id.clone()),
            (2, ingot_id.clone()),
        ]);
        anvil_lock(chests()).insert(ContainerKey::Block(chest_pos), chest_slots.clone());
        anvil_lock(chests()).insert(ContainerKey::Block(shulker_pos), shulker_slots.clone());
        anvil_lock(furnaces()).insert(furnace_pos, furnace);

        let summary = live_anvil_save_dir(&dir).expect("full save succeeds");
        assert!(summary.chunks_written >= 1, "the dirty chunk reached disk");

        // Non-evicting: every live container is still in its own store.
        assert_eq!(
            anvil_lock(chests()).get(&ContainerKey::Block(chest_pos)),
            Some(&chest_slots),
            "a save must not consume the live chest"
        );
        assert_eq!(
            anvil_lock(chests()).get(&ContainerKey::Block(shulker_pos)),
            Some(&shulker_slots),
            "a save must not consume the live shulker box"
        );
        let kept = clone_furnace_for_footer(
            anvil_lock(furnaces())
                .get(&furnace_pos)
                .expect("a save must not consume the live furnace"),
        );
        assert_eq!((kept.input, kept.fuel, kept.output), (raw_iron_id, coal_id, ingot_id));
        assert_eq!((kept.burn_left, kept.progress), (120, 45));

        // And all three reach the region file with their exact contents.
        let entities = saved_block_entities(&dir, cx, cz);
        for (pos, slots) in [
            (chest_pos, &chest_slots),
            (shulker_pos, &shulker_slots),
            (furnace_pos, &furnace_slots),
        ] {
            let records = records_at(&entities, pos);
            assert_eq!(records.len(), 1, "one block entity at {pos:?}: {records:?}");
            assert_eq!(
                records[0].get("Items"),
                Some(&stacks_to_items_nbt(slots)),
                "item stacks and components round-trip at {pos:?}"
            );
        }
        let furnace_record = records_at(&entities, furnace_pos);
        assert_eq!(
            furnace_record[0].get("BurnTime"),
            Some(&AnvilNbt::Short(120))
        );
        assert_eq!(
            furnace_record[0].get("CookTime"),
            Some(&AnvilNbt::Short(45))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A container the runtime materialized over an imported record writes one
    /// record, not two: the live `Items` win, the keys this codec does not model
    /// survive, and the `LootTable` the import parked is gone — a reload beside
    /// live `Items` would roll the table over the real contents.
    #[test]
    fn full_anvil_save_deduplicates_live_container_over_imported_record() {
        let _fixture = ContainerSaveFixture::new();
        let dir = tmp_dir("dedupe");
        let (cx, cz) = (11i32, 4i32);
        dirty_chunk(DimId::Overworld, cx, cz);
        let chest_pos: DimBlockPos = (DimId::Overworld, cx * 16 + 4, 66, cz * 16 + 5);
        plant_block(DimId::Overworld, chest_pos, "chest");
        anvil_lock(anvil_block_entities()).insert(
            chest_pos,
            anvil_obj(&[
                ("id", anvil_s("minecraft:chest")),
                ("x", AnvilNbt::Int(chest_pos.1)),
                ("y", AnvilNbt::Int(chest_pos.2)),
                ("z", AnvilNbt::Int(chest_pos.3)),
                ("LootTable", anvil_s("minecraft:chests/simple_dungeon")),
                ("LootTableSeed", AnvilNbt::Long(41)),
                ("CustomName", anvil_s("{\"text\":\"Loot\"}")),
                ("mymod:payload", AnvilNbt::Int(9)),
            ]),
        );
        let apple = name_to_item("minecraft:golden_apple").expect("golden apple item");
        let mut slots: HashMap<i16, Stack> = HashMap::new();
        slots.insert(0, (apple, 2, Vec::new()));
        anvil_lock(chests()).insert(ContainerKey::Block(chest_pos), slots.clone());

        live_anvil_save_dir(&dir).expect("full save succeeds");

        let entities = saved_block_entities(&dir, cx, cz);
        let records = records_at(&entities, chest_pos);
        assert_eq!(
            records.len(),
            1,
            "one block entity per coordinate: {records:?}"
        );
        let record = &records[0];
        assert_eq!(
            record.get("Items"),
            Some(&stacks_to_items_nbt(&slots)),
            "the live contents win over the imported tag"
        );
        assert_eq!(anvil_str(record, "LootTable"), None);
        assert_eq!(record.get("LootTableSeed"), None);
        // Keys the codec does not model still round-trip.
        assert_eq!(
            anvil_str(record, "CustomName").as_deref(),
            Some("{\"text\":\"Loot\"}")
        );
        assert_eq!(record.get("mymod:payload"), Some(&AnvilNbt::Int(9)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The export pass encoded only the imported half of the block-entity
    /// overlay, so `--export-anvil` wrote a chest a player had filled with an
    /// empty inventory while `/save-all` wrote it correctly. Both now take the
    /// same snapshot.
    #[test]
    fn anvil_world_export_preserves_live_container_contents() {
        let _fixture = ContainerSaveFixture::new();
        let dir = tmp_dir("export-containers");
        let (cx, cz) = (12i32, -7i32);
        dirty_chunk(DimId::Overworld, cx, cz);
        let chest_pos: DimBlockPos = (DimId::Overworld, cx * 16 + 4, 66, cz * 16 + 5);
        let furnace_pos: DimBlockPos = (DimId::Overworld, cx * 16 + 5, 66, cz * 16 + 5);
        plant_block(DimId::Overworld, chest_pos, "chest");
        plant_block(DimId::Overworld, furnace_pos, "furnace");

        let diamond = name_to_item("minecraft:diamond").expect("diamond item");
        let coal = name_to_item("minecraft:coal").expect("coal item");
        let mut chest_slots: HashMap<i16, Stack> = HashMap::new();
        chest_slots.insert(0, (diamond, 5, Vec::new()));
        anvil_lock(chests()).insert(ContainerKey::Block(chest_pos), chest_slots.clone());
        let mut furnace = Furnace::empty();
        furnace.input = (diamond, 3, Vec::new());
        furnace.fuel = (coal, 2, Vec::new());
        furnace.burn_left = 90;
        furnace.progress = 12;
        anvil_lock(furnaces()).insert(furnace_pos, furnace);

        let report = export_anvil_world(&dir).expect("export succeeds");
        assert_eq!(report.chunks_written, 1);

        let entities = saved_block_entities(&dir, cx, cz);
        let records = records_at(&entities, chest_pos);
        assert_eq!(
            records.len(),
            1,
            "one block entity at {chest_pos:?}: {records:?}"
        );
        assert_eq!(
            records[0].get("Items"),
            Some(&stacks_to_items_nbt(&chest_slots))
        );
        let furnace_records = records_at(&entities, furnace_pos);
        assert_eq!(furnace_records.len(), 1);
        assert_eq!(
            furnace_records[0].get("BurnTime"),
            Some(&AnvilNbt::Short(90))
        );
        assert_eq!(
            furnace_records[0].get("CookTime"),
            Some(&AnvilNbt::Short(12))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod audit1_anvil_tests {
    use super::*;

    #[test]
    fn audit1_external_chunk_roundtrip() {
        let root = std::env::temp_dir().join(format!("megu-audit1-mcc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("r.0.0.mca");
        let big = vec![7u8; 1_100_000];
        let chunk = anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            (
                "Status",
                AnvilNbt::String(crate::nbt::NbtString::text("full")),
            ),
            ("big", AnvilNbt::ByteArray(big)),
        ]);
        let record = AnvilChunkRecord {
            timestamp: 42,
            compression: 3,
            nbt: chunk.clone(),
        };
        let mut region = AnvilRegion::default();
        region.chunks.insert((0, 0), record);
        write_region_file(&path, &region).unwrap();
        assert!(root.join("c.0.0.mcc").is_file());
        let got = read_region_file(&path).unwrap();
        assert_eq!(got.chunks.get(&(0, 0)).map(|r| &r.nbt), Some(&chunk));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod anvil_save_interop_tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-interop-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The `LZ4Block` framing a `RegionFileVersion` type-4 slot carries: magic,
    /// token, LE compressed/original lengths, LE XXH32 trailer, then the block.
    fn lz4_frame(nbt: &[u8]) -> Vec<u8> {
        anvil_compress(4, nbt).expect("lz4 compress")
    }

    /// One region image holding slot 0: two 4 KiB tables, then the slot's
    /// `len | compression | payload` record padded to a sector boundary.
    fn mca_with_slot(compression: u8, payload: &[u8]) -> Vec<u8> {
        let len = payload.len() + 1;
        let sectors = (4 + len).div_ceil(ANVIL_SECTOR);
        let mut file = vec![0u8; (2 + sectors) * ANVIL_SECTOR];
        file[2] = 2; // slot 0 starts at sector 2
        file[3] = sectors as u8;
        file[ANVIL_SECTOR..ANVIL_SECTOR + 4].copy_from_slice(&7u32.to_be_bytes());
        let base = 2 * ANVIL_SECTOR;
        file[base..base + 4].copy_from_slice(&(len as u32).to_be_bytes());
        file[base + 4] = compression;
        file[base + 5..base + 5 + payload.len()].copy_from_slice(payload);
        file
    }

    fn sample_chunk_nbt() -> AnvilNbt {
        anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("xPos", AnvilNbt::Int(0)),
            ("zPos", AnvilNbt::Int(0)),
            ("Status", anvil_s("minecraft:full")),
            (
                "sections",
                anvil_list(vec![anvil_obj(&[
                    ("Y", AnvilNbt::Byte(0)),
                    (
                        "block_states",
                        anvil_obj(&[(
                            "palette",
                            anvil_list(vec![anvil_obj(&[("Name", anvil_s("minecraft:stone"))])]),
                        )]),
                    ),
                ])]),
            ),
        ])
    }

    fn gzip_nbt(root: &AnvilNbt) -> Vec<u8> {
        let nbt = crate::nbt::write_named(&crate::nbt::NbtString(Vec::new()), root).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&nbt).unwrap();
        encoder.finish().unwrap()
    }

    /// Restores the two `level.dat` globals this module's tests touch, so a
    /// panic mid-test cannot leave the shared process state skewed.
    struct LevelWriteGuard {
        preserved: std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
        world_age: u64,
    }

    impl LevelWriteGuard {
        fn new() -> Self {
            LevelWriteGuard {
                preserved: std::mem::take(&mut *anvil_lock(anvil_level_preserved())),
                world_age: ANVIL_WORLD_AGE.load(Ordering::Relaxed),
            }
        }
    }

    impl std::ops::Drop for LevelWriteGuard {
        fn drop(&mut self) {
            *anvil_lock(anvil_level_preserved()) = std::mem::take(&mut self.preserved);
            ANVIL_WORLD_AGE.store(self.world_age, Ordering::Relaxed);
        }
    }

    /// `RegionFileVersion` type 4 (LZ4): a chunk written by a 1.21.1 server with
    /// `region-file-compression=lz4` decompresses into the same NBT, is
    /// re-encoded as deflate on the next write (`RegionFile` stamps the selected
    /// version on every slot), and every oversized or malformed framing is
    /// refused instead of trusted.
    #[test]
    fn lz4_type4_chunk_decompresses_reencodes_and_rejects_bombs() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let dir = tmp_dir("lz4");
        let nbt = sample_chunk_nbt();
        let raw = crate::nbt::write_named(&crate::nbt::NbtString(Vec::new()), &nbt).unwrap();
        let framed = lz4_frame(&raw);
        assert_eq!(anvil_decompress(4, &framed).unwrap(), raw);

        // A whole region file whose slot carries the LZ4 compression byte reads
        // back as the original chunk record.
        let path = dir.join("r.0.0.mca");
        std::fs::write(&path, mca_with_slot(4, &framed)).unwrap();
        let region = read_region_file(&path).unwrap();
        assert_eq!(region.chunks[&(0, 0)].compression, 4);
        assert_eq!(region.chunks[&(0, 0)].nbt, nbt);

        // Writing that record back normalizes the flavour to deflate: vanilla
        // stamps its configured version on every slot, and deflate is this
        // codec's configuration.
        write_region_file(&path, &region).unwrap();
        let file = std::fs::read(&path).unwrap();
        assert_eq!(file[2 * ANVIL_SECTOR + 4], 2);
        assert_eq!(read_region_file(&path).unwrap().chunks[&(0, 0)].nbt, nbt);

        // Declared output past the budget is refused before any allocation.
        let mut oversized = framed.clone();
        oversized[13..17].copy_from_slice(&((ANVIL_CHUNK_NBT_BUDGET as u32) + 1).to_le_bytes());
        assert!(anvil_decompress(4, &oversized).is_err());

        // A block that inflates past its own declared length is refused too:
        // one literal 'a', then a distance-1 match with a 40-byte length run.
        let mut bomb_block = vec![0x1f, b'a', 0x01, 0x00];
        bomb_block.extend_from_slice(&[0xff; 40]);
        bomb_block.push(0x00);
        let mut bomb = Vec::new();
        bomb.extend_from_slice(&ANVIL_LZ4_MAGIC);
        bomb.push(ANVIL_LZ4_METHOD_LZ4 | ANVIL_LZ4_TOKEN_LEVEL);
        bomb.extend_from_slice(&(bomb_block.len() as u32).to_le_bytes());
        bomb.extend_from_slice(&64u32.to_le_bytes());
        bomb.extend_from_slice(&0u32.to_le_bytes());
        bomb.extend_from_slice(&bomb_block);
        assert!(anvil_decompress(4, &bomb).is_err());
        // The same framing one block over the 64 KiB window is refused, and an
        // unknown method nibble is not a licence to guess.
        let mut over_block = framed.clone();
        over_block[13..17].copy_from_slice(&((ANVIL_LZ4_BLOCK_SIZE as u32) + 1).to_le_bytes());
        assert!(anvil_decompress(4, &over_block).is_err());
        let mut bad_method = framed.clone();
        bad_method[8] = 0x60;
        assert!(anvil_decompress(4, &bad_method).is_err());

        // Malformed framings and the custom type vanilla reserves are errors,
        // never a silent fallback to raw bytes.
        let mut bad_magic = framed.clone();
        bad_magic[0] = b'X';
        assert!(anvil_decompress(4, &bad_magic).is_err());
        assert!(anvil_decompress(4, &framed[..8]).is_err());
        let custom = anvil_decompress(127, &framed).unwrap_err();
        assert!(custom.contains("custom"), "{custom}");
        assert!(anvil_compress(127, &raw).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The 1.21 player schema writes the lowercase `active_effects` list with a
    /// namespaced string id, and a 1.20-era `ActiveEffects` record still reloads
    /// its effects instead of losing them on the upgrade.
    #[test]
    fn playerdata_active_effects_1211_roundtrips_and_upgrades_legacy_ids() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let uuid = [0x5au8; 16];
        let save = PlayerSave {
            position: (DimId::Overworld, 0.5, 64.0, 0.5, 90.0, 0.0),
            inventory: HashMap::new(),
            ender_chest: HashMap::new(),
            held: 0,
            health: 20.0,
            absorption: 0.0,
            food: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            gamemode: 0,
            effects: vec![(0, 1, 600), (HUNGER_EFFECT, 0, 200), (9_000, 0, 5)],
            respawn: None,
        };
        let root = playerdata_nbt_root(&uuid, &save);
        let list = root
            .get("active_effects")
            .and_then(AnvilNbt::list)
            .expect("1.21 active_effects list");
        assert_eq!(list.len(), 2, "an id no registry entry names is dropped");
        assert_eq!(
            anvil_str(&list[0], "id").as_deref(),
            Some("minecraft:speed")
        );
        assert_eq!(anvil_i8(&list[0], "amplifier"), Some(1));
        assert_eq!(anvil_i32(&list[0], "duration"), Some(600));
        assert_eq!(anvil_i8(&list[0], "ambient"), Some(0));
        assert_eq!(anvil_i8(&list[0], "show_particles"), Some(1));
        assert_eq!(anvil_i8(&list[0], "show_icon"), Some(1));
        assert_eq!(
            anvil_str(&list[1], "id").as_deref(),
            Some("minecraft:hunger")
        );
        assert!(
            root.get("ActiveEffects").is_none(),
            "1.21 writes the lowercase list only"
        );

        // The gzipped file reads back into the same live effect ids.
        let bytes = playerdata_to_bytes(&uuid, &save).unwrap();
        let (_, back, _) = playerdata_from_bytes(&bytes).unwrap();
        assert_eq!(back.effects, vec![(0, 1, 600), (HUNGER_EFFECT, 0, 200)]);

        // A legacy 1.20 record — numeric `Id`/`Amplifier`/`Duration` under the
        // old mixed-case key — upgrades in place.
        let mut legacy_root = root.clone();
        if let AnvilNbt::Compound(map) = &mut legacy_root {
            map.remove(&crate::nbt::NbtString::text("active_effects"));
            anvil_put(
                map,
                "ActiveEffects",
                anvil_list(vec![anvil_obj(&[
                    ("Id", AnvilNbt::Byte(0)),
                    ("Amplifier", AnvilNbt::Byte(3)),
                    ("Duration", AnvilNbt::Int(1_200)),
                ])]),
            );
        }
        let (_, upgraded, _) = playerdata_from_bytes(&gzip_nbt(&legacy_root)).unwrap();
        assert_eq!(upgraded.effects, vec![(0, 3, 1_200)]);
        // And the upgraded record re-encodes in the 1.21 shape.
        let reencoded = playerdata_nbt_root(&uuid, &upgraded);
        let list = reencoded
            .get("active_effects")
            .and_then(AnvilNbt::list)
            .expect("re-encoded as active_effects");
        assert_eq!(
            anvil_str(&list[0], "id").as_deref(),
            Some("minecraft:speed")
        );
        assert_eq!(anvil_i32(&list[0], "duration"), Some(1_200));
    }

    /// A loaded `level.dat` keeps every root key this codec does not model, and
    /// the world age (`Time`) is persisted apart from the time of day
    /// (`DayTime`) instead of one counter standing in for both.
    #[test]
    fn level_dat_unknown_root_keys_survive_and_time_stays_apart_from_day_time() {
                // Reads and writes shared world-time state through the level.dat round trip.
        let _guard = crate::world_guard();
let _guard = LevelWriteGuard::new();
        let loaded = AnvilLevelDat {
            data: anvil_obj(&[
                ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
                ("LevelName", anvil_s("imported world")),
                ("Time", AnvilNbt::Long(131_000)),
                ("DayTime", AnvilNbt::Long(17_500)),
                ("initialized", AnvilNbt::Byte(1)),
                (
                    "custommod:worldgen",
                    anvil_obj(&[("seed", AnvilNbt::Long(42))]),
                ),
                (
                    "DataPacks",
                    anvil_obj(&[("Enabled", anvil_list(vec![anvil_s("vanilla")]))]),
                ),
                (
                    "enabled_features",
                    anvil_list(vec![anvil_s("minecraft:vanilla")]),
                ),
            ]),
        };
        // The two clocks stay distinct on the way in; only a missing `DayTime`
        // falls back to the age, which is what a pre-1.6 file carries.
        assert_eq!(anvil_level_times(&loaded), (131_000, 17_500));
        let ancient = AnvilLevelDat {
            data: anvil_obj(&[("Time", AnvilNbt::Long(24_000))]),
        };
        assert_eq!(anvil_level_times(&ancient), (24_000, 24_000));

        anvil_remember_level_dat(&loaded);
        // `Time` outruns the live clock by 5 000 ticks here, which is exactly the
        // case one shared counter could not express. The expectation is spelled
        // as the same formula the snapshot applies, so a world ticking in another
        // test thread cannot turn this assertion into a race.
        let day_time = WORLD_TIME.load(Ordering::Relaxed);
        ANVIL_WORLD_AGE.store(day_time + 5_000, Ordering::Relaxed);
        let written = anvil_level_dat_from_state("live world", ANVIL_DATA_VERSION);

        // Fields the snapshot owns come from live state, not from the file.
        assert_eq!(
            anvil_str(written.data(), "LevelName").as_deref(),
            Some("live world")
        );
        let written_day = written.day_time();
        assert_eq!(
            written.time(),
            (day_time + 5_000).max(written_day as u64) as i64
        );
        assert!(
            written_day <= written.time(),
            "the age never trails with the day"
        );
        // Everything it does not own survives the save.
        for (key, value) in [
            ("initialized", AnvilNbt::Byte(1)),
            (
                "custommod:worldgen",
                anvil_obj(&[("seed", AnvilNbt::Long(42))]),
            ),
            (
                "DataPacks",
                anvil_obj(&[("Enabled", anvil_list(vec![anvil_s("vanilla")]))]),
            ),
            (
                "enabled_features",
                anvil_list(vec![anvil_s("minecraft:vanilla")]),
            ),
        ] {
            assert_eq!(
                written.data().get(key),
                Some(&value),
                "preserved level.dat entry {key} round-trips"
            );
        }
        // A key the snapshot emits still wins over the preserved copy.
        assert_eq!(
            anvil_i32(written.data(), "DataVersion"),
            Some(ANVIL_DATA_VERSION)
        );

        // The gzip file round-trip keeps every preserved key and both clocks.
        let reread = read_level_dat(&write_level_dat(&written).unwrap()).unwrap();
        assert_eq!(reread.data(), written.data());
        assert_eq!(
            (reread.time(), reread.day_time()),
            (written.time(), written.day_time())
        );
    }
}

/// `data/*.dat` (`SavedData`) and the unmodeled block-entity keys: both exist so a
/// world export returns what a world import read, mod data included.
#[cfg(test)]
mod anvil_mod_extras_tests {
    use super::*;
    use megu_state_store::datafix::DataValue;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-mod-extras-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A gzip-compressed named NBT document, the shape `<world>/data/<name>.dat` uses.
    fn gzip_named(name: &str, tag: &AnvilNbt) -> Vec<u8> {
        let bytes = crate::nbt::write_named(&crate::nbt::NbtString::text(name), tag)
            .expect("encode SavedData NBT");
        let mut encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &bytes).expect("gzip the document");
        encoder.finish().expect("finish the gzip stream")
    }

    /// A vanilla `SavedData` document: the subclass `data` compound plus the
    /// `DataVersion` envelope key, gzip-compressed exactly as
    /// `SavedData::save(CompoundTag)` writes `<world>/data/<name>.dat`.
    /// `root_extras` are the document's own root-level keys, the ones a Mod's
    /// subclass adds next to the envelope.
    fn saved_data_document(
        name: &str,
        data_version: i32,
        payload: &[(&str, AnvilNbt)],
        root_extras: &[(&str, AnvilNbt)],
    ) -> Vec<u8> {
        let mut pairs: Vec<(&str, AnvilNbt)> = vec![
            ("data", anvil_obj(payload)),
            ("DataVersion", AnvilNbt::Int(data_version)),
        ];
        pairs.extend(root_extras.iter().cloned());
        gzip_named(name, &anvil_obj(&pairs))
    }

    /// A mod's own `data` compound: keys this codec has no model for at all.
    fn mod_payload() -> Vec<(&'static str, AnvilNbt)> {
        vec![
            ("mymod:crusher_uses", AnvilNbt::Int(37)),
            ("mymod:last_recipe", anvil_s("mymod:crushing/iron_dust")),
        ]
    }

    #[test]
    fn saved_data_round_trips_through_scan_and_write() {
        // The import/export pass runs over the process-global saved-data store;
        // a concurrent test mutating it would dirty the rewrite accounting.
        let _guard = crate::world_guard();
        let dir = tmp_dir("round-trip");
        let world = dir.join("world");
        let data = world.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("mymod_state.dat"),
            saved_data_document("mymod_state", ANVIL_DATA_VERSION, &mod_payload(), &[]),
        )
        .unwrap();
        std::fs::write(
            data.join("idcounts.dat"),
            saved_data_document(
                "idcounts",
                ANVIL_DATA_VERSION,
                &[("map", AnvilNbt::Int(3))],
                &[],
            ),
        )
        .unwrap();

        let mut report = AnvilImportReport::default();
        let lane = anvil_import_saved_data_dimension(
            &world,
            "minecraft:overworld",
            anvil_saved_data_limits(),
            &mut report,
        )
        .expect("scan one dimension");
        assert_eq!(lane.store.len(), 2);
        assert!(lane.verbatim.is_empty(), "{:?}", report.chunk_errors);
        assert_eq!(
            lane.store.get("mymod_state").unwrap().data_version(),
            ANVIL_DATA_VERSION
        );
        assert!(report.chunk_errors.is_empty(), "{:?}", report.chunk_errors);
        assert_eq!(report.saved_data_files["minecraft:overworld"], 2);

        // The write pass publishes both documents under that dimension's `data/`.
        anvil_lock(anvil_saved_data()).insert("minecraft:overworld".to_owned(), lane);
        let out = dir.join("out");
        assert_eq!(
            anvil_write_saved_data(&out, &AnvilExportOptions::default()).unwrap(),
            2
        );
        let written = std::fs::read(out.join("data").join("mymod_state.dat")).unwrap();
        let reread = AnvilSavedDataEnvelope::from_vanilla_document("mymod_state", &written)
            .expect("the export writes a vanilla envelope");
        assert_eq!(reread.data_version(), ANVIL_DATA_VERSION);
        assert_eq!(
            reread.field("mymod:crusher_uses"),
            Some(&DataValue::Int(37)),
            "the mod's payload survives the store round trip"
        );
        // Nothing changed, so the next pass rewrites nothing.
        assert_eq!(
            anvil_write_saved_data(&out, &AnvilExportOptions::default()).unwrap(),
            0
        );
        anvil_lock(anvil_saved_data()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_data_scan_preserves_what_it_cannot_model() {
                // Shares the process-global saved-data store with sibling tests.
        let _guard = crate::world_guard();
let dir = tmp_dir("preserve");
        let world = dir.join("world");
        let data = world.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // Not an envelope at all: raw bytes, and gzip NBT with neither `data` nor
        // `DataVersion`.
        std::fs::write(data.join("garbage.dat"), b"not gzip at all").unwrap();
        std::fs::write(
            data.join("no_envelope.dat"),
            gzip_named(
                "no_envelope",
                &anvil_obj(&[("mymod:uses", AnvilNbt::Int(1))]),
            ),
        )
        .unwrap();
        // A stem that cannot name a document inside `data/`.
        std::fs::write(
            data.join("bad name.dat"),
            saved_data_document("bad name", ANVIL_DATA_VERSION, &mod_payload(), &[]),
        )
        .unwrap();
        std::fs::write(
            data.join("quiet.dat"),
            saved_data_document("quiet", ANVIL_DATA_VERSION, &mod_payload(), &[]),
        )
        .unwrap();

        let mut report = AnvilImportReport::default();
        let lane = anvil_import_saved_data_dimension(
            &world,
            "minecraft:overworld",
            anvil_saved_data_limits(),
            &mut report,
        )
        .unwrap();
        assert_eq!(
            lane.store.len(),
            1,
            "only the well-formed document is modelled"
        );
        assert_eq!(
            lane.verbatim.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["garbage", "no_envelope"]
        );
        assert_eq!(report.chunk_errors.len(), 3, "{:?}", report.chunk_errors);

        // The refused documents go back out byte-for-byte instead of being dropped.
        anvil_lock(anvil_saved_data()).insert("minecraft:overworld".to_owned(), lane);
        let out = dir.join("out");
        assert_eq!(
            anvil_write_saved_data(&out, &AnvilExportOptions::default()).unwrap(),
            3
        );
        assert_eq!(
            std::fs::read(out.join("data").join("garbage.dat")).unwrap(),
            b"not gzip at all"
        );
        assert!(out.join("data").join("no_envelope.dat").is_file());
        assert!(!out.join("data").join("bad name.dat").exists());
        anvil_lock(anvil_saved_data()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_data_is_per_dimension() {
                // Shares the process-global saved-data store with sibling tests.
        let _guard = crate::world_guard();
let dir = tmp_dir("per-dimension");
        let world = dir.join("world");
        // The same file stem in two dimensions, with different payloads.
        for (rel, uses) in [("data", 1), ("DIM-1/data", 2)] {
            let data = world.join(rel);
            std::fs::create_dir_all(&data).unwrap();
            std::fs::write(
                data.join("mymod_state.dat"),
                saved_data_document(
                    "mymod_state",
                    ANVIL_DATA_VERSION,
                    &[("mymod:uses", AnvilNbt::Int(uses))],
                    &[],
                ),
            )
            .unwrap();
        }
        let limits = anvil_saved_data_limits();
        let mut report = AnvilImportReport::default();
        let mut lanes: std::collections::BTreeMap<String, AnvilSavedDataLane> =
            std::collections::BTreeMap::new();
        for dimension in ["minecraft:overworld", "minecraft:the_nether"] {
            let lane =
                anvil_import_saved_data_dimension(&world, dimension, limits, &mut report).unwrap();
            assert_eq!(lane.store.len(), 1, "{dimension} keeps its own document");
            lanes.insert(dimension.to_owned(), lane);
        }
        assert!(report.chunk_errors.is_empty(), "{:?}", report.chunk_errors);
        let uses = |dimension: &str| {
            lanes[dimension]
                .store
                .get("mymod_state")
                .and_then(|envelope| envelope.field("mymod:uses").cloned())
        };
        assert_eq!(uses("minecraft:overworld"), Some(DataValue::Int(1)));
        assert_eq!(uses("minecraft:the_nether"), Some(DataValue::Int(2)));

        {
            let mut global = anvil_lock(anvil_saved_data());
            global.clear();
            global.extend(lanes);
        }
        let out = dir.join("out");
        assert_eq!(
            anvil_write_saved_data(&out, &AnvilExportOptions::default()).unwrap(),
            2
        );
        assert!(out.join("data").join("mymod_state.dat").is_file());
        assert!(out.join("DIM-1").join("data").join("mymod_state.dat").is_file());
        assert!(
            !out.join("DIM1").exists(),
            "a dimension with no aux data creates no directory"
        );
        anvil_lock(anvil_saved_data()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_data_stamps_the_export_data_version() {
                // Shares the process-global saved-data store with sibling tests.
        let _guard = crate::world_guard();
let dir = tmp_dir("stamp");
        let world = dir.join("world");
        let data = world.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // Read at 1.20.4 and exported as 26.3: the payload and the Mod's own root
        // key survive, and the envelope claims the release the export writes.
        std::fs::write(
            data.join("raids.dat"),
            saved_data_document(
                "raids",
                3700,
                &[("mymod:raid_seed", AnvilNbt::Long(7))],
                &[("mymod:owner", anvil_s("Apollo"))],
            ),
        )
        .unwrap();
        let mut report = AnvilImportReport::default();
        let lane = anvil_import_saved_data_dimension(
            &world,
            "minecraft:overworld",
            anvil_saved_data_limits(),
            &mut report,
        )
        .unwrap();
        assert_eq!(lane.store.len(), 1, "{:?}", report.chunk_errors);
        anvil_lock(anvil_saved_data()).insert("minecraft:overworld".to_owned(), lane);

        let out = dir.join("out");
        let options = AnvilExportOptions {
            target_data_version: 5023,
            ..AnvilExportOptions::default()
        };
        assert_eq!(anvil_write_saved_data(&out, &options).unwrap(), 1);
        let reread = AnvilSavedDataEnvelope::from_vanilla_document(
            "raids",
            &std::fs::read(out.join("data").join("raids.dat")).unwrap(),
        )
        .unwrap();
        assert_eq!(reread.data_version(), 5023, "stamped to the export target");
        assert_eq!(reread.field("mymod:raid_seed"), Some(&DataValue::Int(7)));
        assert_eq!(
            reread.preserved().len(),
            1,
            "a Mod's own envelope key survives the stamp"
        );
        anvil_lock(anvil_saved_data()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_data_preserves_documents_from_other_releases() {
                // Shares the process-global saved-data store with sibling tests.
        let _guard = crate::world_guard();
let dir = tmp_dir("mismatched");
        let world = dir.join("world");
        let data = world.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // Newer than every release the schema table names: the payload's schema is
        // unknown, so the document is carried through and never re-stamped.
        let future = saved_data_document("future_state", 9999, &mod_payload(), &[]);
        std::fs::write(data.join("future_state.dat"), &future).unwrap();
        let mut report = AnvilImportReport::default();
        let lane = anvil_import_saved_data_dimension(
            &world,
            "minecraft:overworld",
            anvil_saved_data_limits(),
            &mut report,
        )
        .unwrap();
        assert!(lane.store.is_empty(), "an unknown release is not modelled");
        assert_eq!(lane.verbatim.get("future_state"), Some(&future));
        assert_eq!(report.chunk_errors.len(), 1, "{:?}", report.chunk_errors);

        anvil_lock(anvil_saved_data()).insert("minecraft:overworld".to_owned(), lane);
        let out = dir.join("out");
        assert_eq!(
            anvil_write_saved_data(&out, &AnvilExportOptions::default()).unwrap(),
            1
        );
        assert_eq!(
            std::fs::read(out.join("data").join("future_state.dat")).unwrap(),
            future,
            "the export must not claim a datafix it never ran"
        );
        anvil_lock(anvil_saved_data()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_data_limits_are_configurable() {
                // Shares the process-global saved-data store with sibling tests.
        let _guard = crate::world_guard();
let dir = tmp_dir("limits");
        let world = dir.join("world");
        let data = world.join("data");
        std::fs::create_dir_all(&data).unwrap();
        for name in ["first", "second"] {
            std::fs::write(
                data.join(format!("{name}.dat")),
                saved_data_document(name, ANVIL_DATA_VERSION, &mod_payload(), &[]),
            )
            .unwrap();
        }
        let limits = AnvilSavedDataLimits::DEFAULT.with_max_files(1);
        limits.validate().expect("a one-document budget is legal");
        let mut report = AnvilImportReport::default();
        let lane =
            anvil_import_saved_data_dimension(&world, "minecraft:overworld", limits, &mut report)
                .unwrap();
        assert_eq!(
            lane.store.len(),
            1,
            "the configured document cap refuses the second"
        );
        assert_eq!(
            lane.verbatim.len(),
            1,
            "and the refused document is preserved, not dropped"
        );
        assert_eq!(report.chunk_errors.len(), 1, "{:?}", report.chunk_errors);

        anvil_lock(anvil_saved_data()).insert("minecraft:overworld".to_owned(), lane);
        let out = dir.join("out");
        assert_eq!(
            anvil_write_saved_data(&out, &AnvilExportOptions::default()).unwrap(),
            2
        );
        assert!(out.join("data").join("first.dat").is_file());
        assert!(out.join("data").join("second.dat").is_file());
        anvil_lock(anvil_saved_data()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_extras_survive_the_export_rewrite() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let key: DimBlockPos = (DimId::Overworld, 12, 64, -5);
        let imported = anvil_obj(&[
            ("id", anvil_s("minecraft:sign")),
            ("x", AnvilNbt::Int(12)),
            ("y", AnvilNbt::Int(64)),
            ("z", AnvilNbt::Int(-5)),
            ("is_waxed", AnvilNbt::Byte(0)),
            ("mymod:owner", anvil_s("Apollo")),
            (
                "front_text",
                anvil_obj(&[
                    ("color", anvil_s("black")),
                    ("has_glowing_text", AnvilNbt::Byte(0)),
                    ("messages", AnvilNbt::List(8, Vec::new())),
                    ("filtered_messages", AnvilNbt::List(8, Vec::new())),
                ]),
            ),
            (
                "back_text",
                anvil_obj(&[("color", anvil_s("black"))]),
            ),
        ]);
        anvil_remember_block_entity_extras(key, &imported);

        // What `anvil_export_block_entities` rebuilds from the live sign registries:
        // the modeled keys only, with the live values winning.
        let rebuilt = anvil_obj(&[
            ("id", anvil_s("minecraft:sign")),
            ("x", AnvilNbt::Int(12)),
            ("y", AnvilNbt::Int(64)),
            ("z", AnvilNbt::Int(-5)),
            ("front_text", anvil_obj(&[("color", anvil_s("red"))])),
            ("back_text", anvil_obj(&[("color", anvil_s("blue"))])),
            ("is_waxed", AnvilNbt::Byte(1)),
        ]);
        let merged = anvil_merge_block_entity_extras(key, rebuilt);
        assert_eq!(anvil_str(&merged, "mymod:owner").as_deref(), Some("Apollo"));
        assert_eq!(
            anvil_num(&merged, "is_waxed", -1),
            1,
            "the modeled value wins over the preserved one"
        );
        let front = merged.get("front_text").expect("front side survives");
        assert_eq!(anvil_str(front, "color").as_deref(), Some("red"));
        assert!(
            front.get("filtered_messages").is_some(),
            "an unmodeled side entry survives the rewrite"
        );
        let back = merged.get("back_text").expect("back side survives");
        assert_eq!(anvil_str(back, "color").as_deref(), Some("blue"));

        // A record with nothing unmodeled clears its slot, so a rewritten entity never
        // inherits the previous keys.
        let plain = anvil_obj(&[
            ("id", anvil_s("minecraft:sign")),
            ("x", AnvilNbt::Int(12)),
            ("y", AnvilNbt::Int(64)),
            ("z", AnvilNbt::Int(-5)),
            ("front_text", anvil_obj(&[("color", anvil_s("red"))])),
            ("back_text", anvil_obj(&[("color", anvil_s("blue"))])),
            ("is_waxed", AnvilNbt::Byte(1)),
        ]);
        anvil_remember_block_entity_extras(key, &plain);
        let merged = anvil_merge_block_entity_extras(key, plain.clone());
        assert_eq!(merged, plain);
        anvil_lock(anvil_block_entity_extras()).clear();
    }
}

#[cfg(test)]
mod a1_p0_level_dat_world_settings_tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-a1p0-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A vanilla hardcore `level.dat`: hard difficulty, locked, and cheats off.
    fn vanilla_hardcore_level_dat() -> AnvilLevelDat {
        AnvilLevelDat {
            data: anvil_obj(&[
                ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
                ("version", AnvilNbt::Int(ANVIL_LEVEL_VERSION)),
                ("LevelName", anvil_s("hardcore world")),
                ("Time", AnvilNbt::Long(9_000)),
                ("DayTime", AnvilNbt::Long(4_000)),
                ("Difficulty", AnvilNbt::Byte(3)),
                ("DifficultyLocked", AnvilNbt::Byte(1)),
                ("hardcore", AnvilNbt::Byte(1)),
                ("allowCommands", AnvilNbt::Byte(0)),
            ]),
        }
    }

    fn settings(level: &AnvilLevelDat) -> (bool, bool, bool) {
        (
            level.hardcore(),
            level.difficulty_locked(),
            level.allow_commands(),
        )
    }

    /// Every process-global `anvil_apply_level_dat` writes and the export path
    /// reads, plus the three world settings no other fixture knows about. The
    /// world guard is the last field so it is released after the restores.
    struct WorldSettingsFixture {
        seed: u64,
        spawn: (f64, f64, f64, f32),
        time: u64,
        world_age: u64,
        difficulty: u8,
        difficulty_locked: u8,
        hardcore: bool,
        allow_commands: bool,
        raining: u64,
        thundering: u64,
        border: WorldBorderState,
        preserved: std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
        _world: std::sync::MutexGuard<'static, ()>,
    }

    impl WorldSettingsFixture {
        fn take() -> Self {
            let world = crate::world_guard();
            WorldSettingsFixture {
                seed: WORLD_SEED.load(Ordering::Relaxed),
                spawn: *anvil_lock(&WORLD_SPAWN),
                time: WORLD_TIME.load(Ordering::Relaxed),
                world_age: ANVIL_WORLD_AGE.load(Ordering::Relaxed),
                difficulty: DIFFICULTY.load(Ordering::Relaxed),
                difficulty_locked: DIFFICULTY_LOCKED.load(Ordering::Relaxed),
                hardcore: HARDCORE.load(Ordering::Relaxed),
                allow_commands: ALLOW_COMMANDS.load(Ordering::Relaxed),
                raining: RAINING.load(Ordering::Relaxed),
                thundering: THUNDERING.load(Ordering::Relaxed),
                border: *anvil_lock(world_border()),
                preserved: anvil_lock(anvil_level_preserved()).clone(),
                _world: world,
            }
        }

        /// Put a world's settings on the live state without a `level.dat`, the
        /// way a save load or a fresh process leaves them.
        fn store(&self, hardcore: bool, locked: bool, allow_commands: bool) {
            HARDCORE.store(hardcore, Ordering::Relaxed);
            DIFFICULTY_LOCKED.store(u8::from(locked), Ordering::Relaxed);
            ALLOW_COMMANDS.store(allow_commands, Ordering::Relaxed);
        }
    }

    impl std::ops::Drop for WorldSettingsFixture {
        fn drop(&mut self) {
            WORLD_SEED.store(self.seed, Ordering::Relaxed);
            *anvil_lock(&WORLD_SPAWN) = self.spawn;
            WORLD_TIME.store(self.time, Ordering::Relaxed);
            ANVIL_WORLD_AGE.store(self.world_age, Ordering::Relaxed);
            DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
            DIFFICULTY_LOCKED.store(self.difficulty_locked, Ordering::Relaxed);
            HARDCORE.store(self.hardcore, Ordering::Relaxed);
            ALLOW_COMMANDS.store(self.allow_commands, Ordering::Relaxed);
            RAINING.store(self.raining, Ordering::Relaxed);
            THUNDERING.store(self.thundering, Ordering::Relaxed);
            *anvil_lock(world_border()) = self.border;
            *anvil_lock(anvil_level_preserved()) = std::mem::take(&mut self.preserved);
        }
    }

    /// The P0 bug: `level.dat` export stamped `hardcore`, `DifficultyLocked` and
    /// `allowCommands` from constants, so importing a vanilla hardcore world and
    /// exporting it quietly produced a normal world with cheats on.
    #[test]
    fn a1_p0_vanilla_hardcore_world_survives_import_export_roundtrip() {
        if test_support::isolated_world_test() {
            return;
        }
        let fixture = WorldSettingsFixture::take();
        fixture.store(false, false, true);
        let source = tmp_dir("hardcore-source");
        write_level_dat_path(&source.join("level.dat"), &vanilla_hardcore_level_dat()).unwrap();

        // A stripped vanilla directory: level.dat only, no region files.
        let report = import_anvil_world(&source).expect("import reads level.dat");
        let imported = report.level.as_ref().expect("level.dat imported");
        assert_eq!(
            settings(imported),
            (true, true, false),
            "the reader sees the world the file describes"
        );

        apply_anvil_import(&report);
        assert!(HARDCORE.load(Ordering::Relaxed));
        assert_eq!(DIFFICULTY_LOCKED.load(Ordering::Relaxed), 1);
        assert!(!ALLOW_COMMANDS.load(Ordering::Relaxed));
        assert_eq!(DIFFICULTY.load(Ordering::Relaxed), 3);

        let out = tmp_dir("hardcore-export");
        export_anvil_world(&out).expect("export writes level.dat");
        let exported = read_level_dat_path(&out.join("level.dat")).expect("level.dat parses");
        assert_eq!(
            settings(&exported),
            (true, true, false),
            "an import -> export cycle must not demote a hardcore world"
        );
        assert_eq!(exported.difficulty(), 3);
        assert_eq!(anvil_i8(exported.data(), "hardcore"), Some(1));
        assert_eq!(anvil_i8(exported.data(), "DifficultyLocked"), Some(1));
        assert_eq!(anvil_i8(exported.data(), "allowCommands"), Some(0));

        // Re-importing the export answers exactly the same settings, so the
        // roundtrip is stable rather than merely non-destructive once.
        let again = import_anvil_world(&out).expect("reimport");
        assert_eq!(
            settings(again.level.as_ref().expect("level.dat reimported")),
            (true, true, false)
        );

        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// A world this server creates keeps the values it always wrote: a normal,
    /// unlocked world with cheats on.
    #[test]
    fn a1_p0_new_world_export_keeps_the_megu_defaults() {
        if test_support::isolated_world_test() {
            return;
        }
        let fixture = WorldSettingsFixture::take();
        fixture.store(false, false, true);
        let level = anvil_level_dat_from_state("fresh", ANVIL_DATA_VERSION);
        assert_eq!(anvil_i8(level.data(), "hardcore"), Some(0));
        assert_eq!(anvil_i8(level.data(), "DifficultyLocked"), Some(0));
        assert_eq!(anvil_i8(level.data(), "allowCommands"), Some(1));
    }

    /// Vanilla reads each field with `getBoolean`: an absent entry is off, not a
    /// default-on. Only a world this server creates starts with cheats on.
    #[test]
    fn a1_p0_level_dat_without_the_world_settings_reads_vanilla_defaults() {
        let level = AnvilLevelDat {
            data: anvil_obj(&[("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION))]),
        };
        assert_eq!(settings(&level), (false, false, false));
    }

    /// The settings must survive the native save a restart reads, not just the
    /// in-process flags: the export that follows a load still writes them.
    #[test]
    fn a1_p0_world_settings_ride_the_native_save_between_import_and_export() {
        if test_support::isolated_world_test() {
            return;
        }
        let fixture = WorldSettingsFixture::take();
        fixture.store(false, false, true);
        let source = tmp_dir("native-source");
        write_level_dat_path(&source.join("level.dat"), &vanilla_hardcore_level_dat()).unwrap();
        let report = import_anvil_world(&source).expect("import reads level.dat");
        apply_anvil_import(&report);

        let mut payload = Vec::new();
        save_world_into(&mut payload);
        // A restart starts from the new-world defaults; only the record can
        // bring the imported settings back.
        fixture.store(false, false, true);
        load_world_from(&payload).expect("native save loads");
        assert!(HARDCORE.load(Ordering::Relaxed));
        assert_eq!(DIFFICULTY_LOCKED.load(Ordering::Relaxed), 1);
        assert!(!ALLOW_COMMANDS.load(Ordering::Relaxed));

        let out = tmp_dir("native-export");
        export_anvil_world(&out).expect("export writes level.dat");
        let exported = read_level_dat_path(&out.join("level.dat")).expect("level.dat parses");
        assert_eq!(settings(&exported), (true, true, false));

        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&out);
    }
}

/// A8 persistence follow-ups: the entity region writer, the recomputed
/// heightmaps, and the two `level.dat` fields an import used to drop
/// (`clearWeatherTime`, the border lerp).
#[cfg(test)]
mod anvil_persistence_followup_tests {
    use super::*;

    /// The entity store and the `level.dat` globals are process-wide; serialize the
    /// tests that replace them the way the other anvil modules do.
    static FOLLOWUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-anvil-followup-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entity_tag(uuid: [u8; 16], x: f64, y: f64, z: f64) -> AnvilNbt {
        anvil_obj(&[
            ("id", anvil_s("minecraft:pig")),
            ("UUID", AnvilNbt::IntArray(uuid_to_int_array(&uuid))),
            (
                "Pos",
                anvil_list(vec![
                    AnvilNbt::Double(x.to_bits()),
                    AnvilNbt::Double(y.to_bits()),
                    AnvilNbt::Double(z.to_bits()),
                ]),
            ),
            // A key the `EntityPersistRecord` projection does not model: it has to
            // survive because the verbatim tag is what re-encodes.
            ("CustomMobPayload", anvil_s("kept")),
        ])
    }

    /// `ChunkPos.containing`: floor, not a truncating cast, so a negative
    /// coordinate lands in its own chunk.
    #[test]
    fn entity_chunk_uses_floor_division() {
        assert_eq!(
            anvil_entity_chunk(&entity_tag([1; 16], 8.0, 70.0, 8.0)),
            Some((0, 0))
        );
        assert_eq!(
            anvil_entity_chunk(&entity_tag([1; 16], -1.5, 70.0, -0.5)),
            Some((-1, -1))
        );
        // No `Pos` means no chunk: the writer skips rather than guessing (0, 0).
        assert_eq!(
            anvil_entity_chunk(&anvil_obj(&[("id", anvil_s("minecraft:pig"))])),
            None
        );
    }

    /// The importer keeps mobs in `report.entities` and the export pass used to
    /// drop them. A save now writes `entities/r.<rx>.<rz>.mca` with
    /// `{DataVersion, Entities, Position}` slots, and a chunk whose last entity
    /// goes has its slot cleared instead of being carried forward.
    #[test]
    fn entity_regions_round_trip_and_clear_the_emptied_chunk_slot() {
        let _guard = anvil_lock(&FOLLOWUP_LOCK);
        // The live mob store is written by this path too, so hold the world guard
        // the other fixtures use: a mob a neighbouring test spawned in these chunks
        // would otherwise join the file and make the counts a race.
        let _world = crate::world_guard();
        let dir = tmp_dir("entities");
        anvil_lock(anvil_entity_chunks()).clear();
        {
            let mut store = anvil_lock(anvil_entities());
            store.clear();
            store.insert(
                (DimId::Overworld, [1; 16]),
                entity_tag([1; 16], 8.0, 70.0, 8.0),
            );
            // A second entity in a different chunk of the same region file.
            store.insert(
                (DimId::Overworld, [2; 16]),
                entity_tag([2; 16], 8.0 + 16.0 * 5.0, 70.0, 8.0),
            );
        }
        let path = dir.join("entities").join("r.0.0.mca");
        let (files, records) = {
            let _transaction = anvil_save_transaction_lock();
            anvil_write_entity_regions(&dir, ANVIL_DATA_VERSION).expect("entity regions write")
        };
        assert!(files >= 1, "the Overworld entity region was written");
        assert!(
            records >= 2,
            "both recorded entities were written: {records}"
        );
        let (region, errors) = read_region_file_tolerant(&path).expect("region file parses");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            anvil_i32(&region.chunks[&(0, 0)].nbt, "DataVersion"),
            Some(ANVIL_DATA_VERSION)
        );
        // `EntityStorage.writeChunkPos`: the slot names the chunk it holds.
        assert_eq!(
            region.chunks[&(0, 0)].nbt.get("Position"),
            Some(&AnvilNbt::IntArray(vec![0, 0]))
        );
        assert_eq!(
            region.chunks[&(5, 0)].nbt.get("Position"),
            Some(&AnvilNbt::IntArray(vec![5, 0]))
        );
        let entities = match region.chunks[&(0, 0)].nbt.get("Entities") {
            Some(AnvilNbt::List(_, list)) => list.clone(),
            other => panic!("chunk (0,0) carries no Entities list: {other:?}"),
        };
        assert!(
            entities
                .iter()
                .any(|entity| anvil_str(entity, "CustomMobPayload").as_deref() == Some("kept")),
            "the verbatim compound reached the entity region: {entities:?}"
        );
        assert!(region.chunks.contains_key(&(5, 0)), "chunk (5,0) slot");

        // Forget chunk (0,0)'s entity and write again: `storeEntities` writes
        // `null` for an empty chunk and `RegionFile.clear` drops the slot, so the
        // record is gone instead of being copied through and resurrected, while
        // chunk (5,0)'s record is unaffected.
        {
            let mut store = anvil_lock(anvil_entities());
            store.remove(&(DimId::Overworld, [1; 16]));
        }
        {
            let _transaction = anvil_save_transaction_lock();
            let (files, records) =
                anvil_write_entity_regions(&dir, ANVIL_DATA_VERSION).expect("second write");
            assert!(files >= 1);
            assert!(records >= 1, "chunk (5,0)'s entity was written: {records}");
        }
        let (region, _) = read_region_file_tolerant(&path).expect("merged region parses");
        assert!(
            !region.chunks.contains_key(&(0, 0)),
            "the emptied entity chunk slot is cleared, not carried forward"
        );
        assert!(region.chunks.contains_key(&(5, 0)));

        anvil_lock(anvil_entities()).clear();
        anvil_lock(anvil_entity_chunks()).clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Snapshot every global `anvil_apply_level_dat` and `anvil_level_dat_from_state`
    /// touch, including the weather state machine and its mirror, so a test can
    /// import a `level.dat` and leave the process as it found it.
    struct LevelFixture {
        seed: u64,
        spawn: (f64, f64, f64, f32),
        time: u64,
        world_age: u64,
        difficulty: u8,
        difficulty_locked: u8,
        hardcore: bool,
        allow_commands: bool,
        raining: u64,
        thundering: u64,
        mirror_rain: u64,
        mirror_thunder: u64,
        weather: megu_core::world_cycle::VanillaWeatherState,
        border: WorldBorderState,
        preserved: std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
        _world: std::sync::MutexGuard<'static, ()>,
    }

    /// The live weather state, the border and the preserved `level.dat` entries,
    /// each read under its own guard and released before the next one is taken.
    /// Keeping them out of `LevelFixture::take` is what keeps that function from
    /// holding four global locks at once — the rule `tools/lock_order_audit.py`
    /// enforces for every function in the tree, test fixtures included.
    fn live_weather_snapshot() -> megu_core::world_cycle::VanillaWeatherState {
        *weather_state().lock().unwrap_or_else(|e| e.into_inner())
    }

    fn live_border_snapshot() -> WorldBorderState {
        *anvil_lock(world_border())
    }

    fn level_preserved_snapshot() -> std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt> {
        anvil_lock(anvil_level_preserved()).clone()
    }

    impl LevelFixture {
        fn take() -> Self {
            let world = crate::world_guard();
            LevelFixture {
                seed: WORLD_SEED.load(Ordering::Relaxed),
                spawn: *anvil_lock(&WORLD_SPAWN),
                time: WORLD_TIME.load(Ordering::Relaxed),
                world_age: ANVIL_WORLD_AGE.load(Ordering::Relaxed),
                difficulty: DIFFICULTY.load(Ordering::Relaxed),
                difficulty_locked: DIFFICULTY_LOCKED.load(Ordering::Relaxed),
                hardcore: HARDCORE.load(Ordering::Relaxed),
                allow_commands: ALLOW_COMMANDS.load(Ordering::Relaxed),
                raining: RAINING.load(Ordering::Relaxed),
                thundering: THUNDERING.load(Ordering::Relaxed),
                mirror_rain: MIRROR_RAIN.load(Ordering::Relaxed),
                mirror_thunder: MIRROR_THUNDER.load(Ordering::Relaxed),
                weather: live_weather_snapshot(),
                border: live_border_snapshot(),
                preserved: level_preserved_snapshot(),
                _world: world,
            }
        }
    }

    impl std::ops::Drop for LevelFixture {
        fn drop(&mut self) {
            WORLD_SEED.store(self.seed, Ordering::Relaxed);
            *anvil_lock(&WORLD_SPAWN) = self.spawn;
            WORLD_TIME.store(self.time, Ordering::Relaxed);
            ANVIL_WORLD_AGE.store(self.world_age, Ordering::Relaxed);
            DIFFICULTY.store(self.difficulty, Ordering::Relaxed);
            DIFFICULTY_LOCKED.store(self.difficulty_locked, Ordering::Relaxed);
            HARDCORE.store(self.hardcore, Ordering::Relaxed);
            ALLOW_COMMANDS.store(self.allow_commands, Ordering::Relaxed);
            RAINING.store(self.raining, Ordering::Relaxed);
            THUNDERING.store(self.thundering, Ordering::Relaxed);
            MIRROR_RAIN.store(self.mirror_rain, Ordering::Relaxed);
            MIRROR_THUNDER.store(self.mirror_thunder, Ordering::Relaxed);
            *weather_state().lock().unwrap_or_else(|e| e.into_inner()) = self.weather;
            *anvil_lock(world_border()) = self.border;
            *anvil_lock(anvil_level_preserved()) = std::mem::take(&mut self.preserved);
        }
    }

    /// `/weather clear <duration>` is a persisted countdown: vanilla stores it as
    /// `clearWeatherTime`, spends one tick per level tick, and resumes after a
    /// reload. An import that ignored the field ended every countdown at the next
    /// load and a save that never wrote it lost the rest of the pause.
    #[test]
    fn clear_weather_time_survives_import_and_decays_with_the_weather_tick() {
        let _guard = anvil_lock(&FOLLOWUP_LOCK);
        let _fixture = LevelFixture::take();
        let stored = anvil_obj(&[
            ("raining", AnvilNbt::Byte(0)),
            ("rainTime", AnvilNbt::Int(0)),
            ("thundering", AnvilNbt::Byte(0)),
            ("thunderTime", AnvilNbt::Int(0)),
            ("clearWeatherTime", AnvilNbt::Int(600)),
        ]);
        anvil_apply_level_dat(&AnvilLevelDat { data: stored });
        assert_eq!(anvil_clear_weather_time(), 600);
        // The import left the mirror stamped, so the tick's external-write
        // reconciliation cannot mistake the loaded state for a command's write.
        assert_eq!(RAINING.load(Ordering::Relaxed), 0);
        assert_eq!(MIRROR_RAIN.load(Ordering::Relaxed), 0);
        // One `advanceWeatherCycle`.
        {
            let mut state = weather_state().lock().unwrap_or_else(|e| e.into_inner());
            let mut sampler = |_bound: i32| 0;
            let _events = state.tick(true, true, &mut sampler);
        }
        assert_eq!(anvil_clear_weather_time(), 599);
        let emitted = anvil_level_dat_from_state("followup", ANVIL_DATA_VERSION);
        assert_eq!(anvil_i32(emitted.data(), "clearWeatherTime"), Some(599));
    }

    /// A border caught mid-move keeps moving: `BorderSizeLerpTarget` is where it is
    /// heading, `BorderSizeLerpTime` the level ticks left, and the emitted unit is
    /// ticks — vanilla's `WorldBorder$Settings` field, not milliseconds.
    #[test]
    fn border_lerp_resumes_after_import_and_emits_ticks() {
        let _guard = anvil_lock(&FOLLOWUP_LOCK);
        let _fixture = LevelFixture::take();
        let stored = anvil_obj(&[
            ("BorderCenterX", AnvilNbt::Double(0.0f64.to_bits())),
            ("BorderCenterZ", AnvilNbt::Double(0.0f64.to_bits())),
            ("BorderSize", AnvilNbt::Double(100.0f64.to_bits())),
            ("BorderSizeLerpTarget", AnvilNbt::Double(50.0f64.to_bits())),
            ("BorderSizeLerpTime", AnvilNbt::Long(200)),
        ]);
        anvil_apply_level_dat(&AnvilLevelDat { data: stored });
        let border = *anvil_lock(world_border());
        assert_eq!(border.old_size, 100.0);
        assert_eq!(border.new_size, 50.0);
        assert_eq!(border.lerp_duration_ms, 200 * anvil_ms_per_tick());
        let remaining = border.lerp_remaining_ms(border_now_ms());
        assert!(
            remaining > 200 * anvil_ms_per_tick() - 1_000,
            "a resumed lerp keeps almost all of its time: {remaining}ms"
        );
        let emitted = anvil_level_dat_from_state("followup", ANVIL_DATA_VERSION);
        let ticks = anvil_i64(emitted.data(), "BorderSizeLerpTime").expect("lerp ticks");
        // Ticks, not milliseconds: a millisecond stamp of the same deadline is
        // ~10_000, so the bound separates the two units even on a slow runner.
        assert!(
            (190..=200).contains(&ticks),
            "remaining ticks, not milliseconds: {ticks}"
        );
        assert_eq!(
            anvil_f64(emitted.data(), "BorderSizeLerpTarget"),
            Some(50.0)
        );
    }

    /// A section list with a single block at one cell, every other cell air.
    #[cfg(all(test, megu_vanilla_data))]
    fn flat_sections(dim: DimId, solid: u32, at: (i32, i32, i32)) -> Vec<AnvilSection> {
        let min_y = dim.min_y();
        let mut sections = Vec::new();
        for sec in 0..dim.height() / 16 {
            let base = min_y + sec * 16;
            let mut blocks = Box::new([0u32; 4096]);
            let (bx, by, bz) = at;
            if by >= base && by < base + 16 {
                let cell = (((by - base) << 8) | (bz << 4) | bx) as usize;
                blocks[cell] = solid;
            }
            sections.push(AnvilSection {
                y: (base >> 4) as i8,
                blocks,
                tombstones: HashMap::new(),
                biomes: None,
                block_light: None,
                sky_light: None,
            });
        }
        sections
    }

    /// `Heightmaps` follow the cells being written, not the source chunk's arrays:
    /// an edited chunk used to be saved with the pre-edit skyline, which vanilla's
    /// own light, weather and spawn checks read.
    #[cfg(all(test, megu_vanilla_data))]
    #[test]
    fn heightmaps_are_recomputed_from_the_written_sections() {
        let _guard = anvil_lock(&FOLLOWUP_LOCK);
        // `anvil_chunk_preserved` is one of the maps every fixture clears, so hold
        // the same guard they do for the preserved-copy leg of this test.
        let _world = crate::world_guard();
        let Some(reg) = breg() else {
            panic!("vanilla block data is required for the heightmap predicates");
        };
        let stone = reg.state_of("minecraft:stone", None);
        assert_ne!(stone, 0, "minecraft:stone resolves to a real state");
        let dim = DimId::Overworld;
        let sections = flat_sections(dim, stone, (3, 100, 5));
        let bits = anvil_bits_for(dim.height() as usize + 1, 4);
        assert_eq!(
            bits, 9,
            "a 384-block world packs heightmap entries in 9 bits"
        );
        let heightmaps = anvil_heightmaps(dim, &sections).expect("registry loaded");
        let Some(AnvilNbt::LongArray(surface)) = heightmaps.get("WORLD_SURFACE") else {
            panic!("WORLD_SURFACE missing: {heightmaps:?}");
        };
        let values = anvil_unpack_longs(surface, bits, 256).expect("packed values decode");
        // A solid block at y=100 makes y=101 the first free cell: 101 - (-64).
        assert_eq!(values[(5 << 4) | 3], 165);
        assert_eq!(
            values[(5 << 4) | 4],
            0,
            "an empty column stays at the floor"
        );
        for name in [
            "OCEAN_FLOOR",
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES",
        ] {
            assert!(
                matches!(heightmaps.get(name), Some(AnvilNbt::LongArray(_))),
                "{name} is one of the four persisted types"
            );
        }

        // A stale copy the import preserved must not win over the recomputation.
        let chunk = AnvilChunk {
            cx: 0,
            cz: 0,
            data_version: ANVIL_DATA_VERSION,
            status: "minecraft:full".to_string(),
            sections,
            block_entities: Vec::new(),
            unknown_states: 0,
            dropped_sections: 0,
        };
        {
            let mut preserved = anvil_lock(anvil_chunk_preserved());
            preserved.insert(
                (dim, 0, 0),
                [(
                    crate::nbt::NbtString::text("Heightmaps"),
                    anvil_obj(&[(
                        "WORLD_SURFACE",
                        AnvilNbt::LongArray(vec![-1; 37]),
                    )]),
                )]
                .into_iter()
                .collect(),
            );
        }
        let encoded = anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4);
        anvil_lock(anvil_chunk_preserved()).remove(&(dim, 0, 0));
        let fresh = encoded.get("Heightmaps").expect("Heightmaps emitted");
        let Some(AnvilNbt::LongArray(fresh_surface)) = fresh.get("WORLD_SURFACE") else {
            panic!("WORLD_SURFACE missing after the encode: {fresh:?}");
        };
        let fresh_values = anvil_unpack_longs(fresh_surface, bits, 256).expect("decode");
        assert_eq!(
            fresh_values[(5 << 4) | 3],
            165,
            "the emitted array is the recomputed one, not the preserved all-ones copy"
        );
    }
}

/// The `poi/r.<rx>.<rz>.mca` codec and its region plumbing: the vanilla
/// `PoiSection`/`PoiRecord` schema, the merge writer, and the bridge into the
/// village registry.
#[cfg(test)]
mod anvil_poi_region_tests {
    use super::*;

    fn poi_tmp_dir(tag: &str) -> std::path::PathBuf {
        static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("megu-poi-{tag}-{}-{nonce}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn record(pos: (i32, i32, i32), poi_type: &str, free_tickets: i32) -> AnvilPoiRecord {
        AnvilPoiRecord {
            pos,
            poi_type: poi_type.to_owned(),
            free_tickets,
            extra: Vec::new(),
        }
    }

    fn section(valid: bool, records: Vec<AnvilPoiRecord>) -> AnvilPoiSection {
        AnvilPoiSection {
            valid,
            records,
            raw: None,
        }
    }

    /// The village registry and the remembered `poi` slots are process
    /// globals: snapshot them so a parallel suite never sees this test's
    /// records, and hand them back on drop.
    struct PoiStoreFixture {
        registries: HashMap<DimId, PoiRegistry>,
        chunks: HashSet<(DimId, i32, i32)>,
    }

    impl PoiStoreFixture {
        fn new() -> Self {
            let registries = std::mem::take(&mut *village_lock(live_pois()));
            let chunks = std::mem::take(&mut *anvil_lock(anvil_poi_chunks()));
            Self { registries, chunks }
        }
    }

    impl std::ops::Drop for PoiStoreFixture {
        fn drop(&mut self) {
            *village_lock(live_pois()) = std::mem::take(&mut self.registries);
            *anvil_lock(anvil_poi_chunks()) = std::mem::take(&mut self.chunks);
        }
    }

    fn chunk_of(sections: Vec<(&str, AnvilPoiSection)>) -> AnvilPoiChunk {
        AnvilPoiChunk {
            data_version: ANVIL_DATA_VERSION,
            sections: sections
                .into_iter()
                .map(|(key, section)| (key.to_owned(), section))
                .collect(),
            extra: Vec::new(),
            degraded: false,
        }
    }

    /// The encoded tree is the vanilla one, key for key: `DataVersion` int,
    /// `Sections` keyed by the section index, `Valid` as a byte and `Records`
    /// entries of `{pos IntArray, type String, free_tickets Int}`. The shape is
    /// the contract — a reader that accepts anything is how a save silently
    /// rewrites itself into something vanilla cannot load.
    #[test]
    fn poi_chunk_encodes_the_vanilla_schema() {
        let chunk = chunk_of(vec![(
            "4",
            section(
                true,
                vec![
                    record((10, 70, -3), "minecraft:home", 0),
                    record((11, 70, -3), "minecraft:farmer", 1),
                ],
            ),
        )]);
        let nbt = anvil_poi_chunk_nbt(&chunk);
        assert_eq!(anvil_i32(&nbt, "DataVersion"), Some(ANVIL_DATA_VERSION));
        let sections = nbt.get("Sections").expect("Sections compound");
        let entry = sections.get("4").expect("section 4");
        assert_eq!(
            entry.get("Valid"),
            Some(&AnvilNbt::Byte(1)),
            "Valid is a byte, not a bool tag"
        );
        let records = entry.get("Records").and_then(AnvilNbt::list).expect("Records list");
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].get("pos"),
            Some(&AnvilNbt::IntArray(vec![10, 70, -3])),
            "BlockPos.CODEC writes an int array"
        );
        assert_eq!(anvil_str(&records[0], "type").as_deref(), Some("minecraft:home"));
        assert_eq!(anvil_i32(&records[0], "free_tickets"), Some(0));
        assert_eq!(anvil_i32(&records[1], "free_tickets"), Some(1));

        let mut errors = Vec::new();
        let decoded = anvil_poi_chunk_from_nbt(&nbt, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded, chunk, "the vanilla tree round-trips");
    }

    /// A whole `poi/r.0.0.mca` through the shared region writer and reader: the
    /// envelope is `region/`'s and `entities/`'s, so only the payload differs.
    #[test]
    fn poi_region_file_round_trips() {
        let dir = poi_tmp_dir("roundtrip");
        let path = dir.join("r.0.0.mca");
        let chunk = chunk_of(vec![(
            "4",
            section(false, vec![record((0, 64, 0), "minecraft:meeting", 30)]),
        )]);
        let mut region = AnvilRegion::default();
        region.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 1_700_000_000,
                compression: 2,
                nbt: anvil_poi_chunk_nbt(&chunk),
            },
        );
        write_region_file(&path, &region).expect("poi region write");

        let (back, slot_errors) = read_region_file_tolerant(&path).expect("poi region read");
        assert!(slot_errors.is_empty(), "{slot_errors:?}");
        let stored_chunk = back.chunks.get(&(0, 0)).expect("slot (0,0)");
        assert_eq!(
            stored_chunk.timestamp, 1_700_000_000,
            "the timestamp table is the shared one"
        );
        let mut errors = Vec::new();
        let decoded = anvil_poi_chunk_from_nbt(&stored_chunk.nbt, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        let section = decoded.sections.get("4").expect("section 4");
        assert!(!section.valid, "Valid: 0b survives the round trip");
        assert_eq!(section.records.len(), 1);
        assert_eq!(section.records[0].free_tickets, 30);
        assert_eq!(section.records[0].poi_type, "minecraft:meeting");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A world's own modded POI type is not this build's to interpret, but it is
    /// this build's to preserve: the id and the count come back byte-identical.
    #[test]
    fn poi_unknown_type_and_tickets_round_trip() {
        let chunk = chunk_of(vec![(
            "-1",
            section(true, vec![record((7, 40, 7), "mymod:altar", 3)]),
        )]);
        let nbt = anvil_poi_chunk_nbt(&chunk);
        let mut errors = Vec::new();
        let decoded = anvil_poi_chunk_from_nbt(&nbt, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded, chunk);
        let entry = &decoded.sections["-1"].records[0];
        assert_eq!(entry.poi_type, "mymod:altar");
        assert_eq!(entry.free_tickets, 3);
    }

    /// A `Records` entry the codec cannot read takes its whole section with it:
    /// the section is kept verbatim and flagged, so the writer neither drops the
    /// records it failed to parse nor mixes them into a decoded subset.
    #[test]
    fn poi_torn_section_is_kept_verbatim() {
        let torn = anvil_obj(&[
            ("Valid", AnvilNbt::Byte(1)),
            (
                "Records",
                anvil_list(vec![
                    anvil_obj(&[("type", anvil_s("minecraft:home"))]),
                ]),
            ),
        ]);
        let nbt = anvil_obj(&[
            ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
            ("Sections", anvil_obj(&[("4", torn.clone())])),
        ]);
        let mut errors = Vec::new();
        let decoded = anvil_poi_chunk_from_nbt(&nbt, &mut errors);
        assert!(decoded.degraded, "a torn record degrades the slot");
        assert!(!errors.is_empty());
        let section = decoded.sections.get("4").expect("section kept");
        assert_eq!(section.raw.as_ref(), Some(&torn), "kept verbatim");
        assert!(section.records.is_empty());
        assert_eq!(
            anvil_poi_chunk_nbt(&decoded),
            nbt,
            "the original tree is written back, not a subset"
        );

        // `free_tickets` absent is the codec's `orElse(0)`, and `pos` absent is
        // an error rather than a guessed coordinate.
        assert_eq!(
            anvil_poi_record_from_nbt(&anvil_obj(&[
                ("pos", AnvilNbt::IntArray(vec![1, 2, 3])),
                ("type", anvil_s("minecraft:home")),
            ]))
            .expect("record without free_tickets")
            .free_tickets,
            0
        );
        assert!(anvil_poi_record_from_nbt(&anvil_obj(&[
            ("type", anvil_s("minecraft:home")),
            ("free_tickets", AnvilNbt::Int(2)),
        ]))
        .is_err());
    }

    /// `anvil_import_poi_dir` reads a real `poi/` tree into the report and hands
    /// every record to the village registry with its file tickets.
    #[test]
    fn poi_import_reads_a_vanilla_poi_dir() {
        let dir = poi_tmp_dir("import");
        let poi_dir = dir.join("poi");
        std::fs::create_dir_all(&poi_dir).unwrap();
        let chunk = chunk_of(vec![(
            "4",
            section(
                true,
                vec![
                    record((0, 64, 0), "minecraft:home", 0),
                    record((3, 64, 1), "minecraft:farmer", 1),
                ],
            ),
        )]);
        let mut region = AnvilRegion::default();
        region.chunks.insert(
            (0, 0),
            AnvilChunkRecord {
                timestamp: 7,
                compression: 2,
                nbt: anvil_poi_chunk_nbt(&chunk),
            },
        );
        write_region_file(&poi_dir.join("r.0.0.mca"), &region).expect("poi write");

        let mut report = AnvilImportReport::default();
        anvil_import_poi_dir(&poi_dir, DimId::Overworld, &mut report).expect("poi import");
        assert_eq!(report.poi_files, 1);
        assert_eq!(report.poi_records, 2);
        assert_eq!(report.poi_chunks, vec![(DimId::Overworld, 0, 0)]);
        assert_eq!(report.poi.len(), 1);
        assert!(
            report.chunk_errors.is_empty(),
            "{:?}",
            report.chunk_errors
        );

        // A directory that carries no `poi` tree is not an error.
        let mut empty = AnvilImportReport::default();
        anvil_import_poi_dir(&dir.join("missing"), DimId::Overworld, &mut empty).unwrap();
        assert_eq!(empty.poi_files, 0);
        assert!(empty.poi.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The writer is a merge, not a replacement: a slot the registry knows
    /// nothing about keeps its original sector run, and a slot whose records all
    /// went is cleared the way `RegionFile.clear` clears it.
    #[test]
    fn poi_export_merges_and_clears_slots() {
        let _fixture = PoiStoreFixture::new();
        let dir = poi_tmp_dir("export");
        let poi_dir = dir.join("poi");
        std::fs::create_dir_all(&poi_dir).unwrap();
        // A foreign slot in the same region file: chunk (5,5) holds a modded POI
        // this registry never saw.
        let foreign = chunk_of(vec![(
            "4",
            section(true, vec![record((80, 64, 80), "mymod:altar", 2)]),
        )]);
        let mut region = AnvilRegion::default();
        region.chunks.insert(
            (5, 5),
            AnvilChunkRecord {
                timestamp: 11,
                compression: 2,
                nbt: anvil_poi_chunk_nbt(&foreign),
            },
        );
        write_region_file(&poi_dir.join("r.0.0.mca"), &region).expect("foreign slot");

        // A claimed bed in chunk (0,0), and a farmer's site the villager claims.
        village_poi_import(
            DimId::Overworld,
            &[PoiStoredRecord {
                pos: (0, 64, 0),
                poi_type: "minecraft:home".to_owned(),
                free_tickets: 1,
            }],
        );
        {
            let mut registries = village_lock(live_pois());
            let pois = registries.entry(DimId::Overworld).or_default();
            assert!(pois.claim((0, 64, 0), [0x44; 16]));
        }
        let (files, records) =
            anvil_write_poi_regions(&dir, ANVIL_DATA_VERSION).expect("poi export");
        assert_eq!(files, 1, "one region file written");
        assert_eq!(records, 1);

        let (written, _) = read_region_file_tolerant(&poi_dir.join("r.0.0.mca")).unwrap();
        // The foreign slot is bit-for-bit what it was.
        let foreign_back = written.chunks.get(&(5, 5)).expect("foreign slot kept");
        assert_eq!(foreign_back.timestamp, 11);
        let mut errors = Vec::new();
        assert_eq!(
            anvil_poi_chunk_from_nbt(&foreign_back.nbt, &mut errors),
            foreign,
            "a slot the registry does not own is copied through"
        );
        // The claimed bed is on disk with `free_tickets` 0 and `Valid: 1b`.
        let home_back = written.chunks.get(&(0, 0)).expect("home slot written");
        let mut errors = Vec::new();
        let home = anvil_poi_chunk_from_nbt(&home_back.nbt, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        let section = home.sections.get("4").expect("section 4");
        assert!(section.valid);
        assert_eq!(section.records.len(), 1);
        assert_eq!(section.records[0].free_tickets, 0, "the claim is persisted");

        // Drop the record: the slot it lived in is cleared, and the foreign slot
        // still survives.
        village_poi_reset();
        let (files, records) =
            anvil_write_poi_regions(&dir, ANVIL_DATA_VERSION).expect("poi clear");
        assert_eq!(files, 1);
        assert_eq!(records, 0);
        let (cleared, _) = read_region_file_tolerant(&poi_dir.join("r.0.0.mca")).unwrap();
        assert!(!cleared.chunks.contains_key(&(0, 0)), "emptied slot cleared");
        assert!(cleared.chunks.contains_key(&(5, 5)), "foreign slot kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod anvil_fresh_block_entity_tests {
    use super::*;

    /// One dimension's section list with `placements` written into it; every other
    /// cell is air.
    fn sections_with(dim: DimId, placements: &[((i32, i32, i32), u32)]) -> Vec<AnvilSection> {
        let min_y = dim.min_y();
        let mut sections: Vec<AnvilSection> = (0..dim.height() / 16)
            .map(|sec| AnvilSection {
                y: ((min_y + sec * 16) >> 4) as i8,
                blocks: Box::new([0u32; 4096]),
                tombstones: HashMap::new(),
                biomes: None,
                block_light: None,
                sky_light: None,
            })
            .collect();
        for &((x, y, z), state) in placements {
            let section = ((y - min_y) >> 4) as usize;
            let cell = (((y - min_y) & 15) << 8 | ((z & 15) << 4) | (x & 15)) as usize;
            sections[section].blocks[cell] = state;
        }
        sections
    }

    fn record_at(records: &[AnvilNbt], pos: (i32, i32, i32)) -> Option<&AnvilNbt> {
        records.iter().find(|entity| {
            (
                anvil_i32(entity, "x"),
                anvil_i32(entity, "y"),
                anvil_i32(entity, "z"),
            ) == (Some(pos.0), Some(pos.1), Some(pos.2))
        })
    }

    /// The membership answer is the block's own `BlockEntityType`, not a list of
    /// names: a beacon gets a record, stone gets none.
    #[test]
    fn a_block_that_declares_a_block_entity_gets_one_fresh_record() {
        let reg = breg().expect("vanilla block data");
        let beacon = reg.state_of("minecraft:beacon", None);
        let stone = reg.state_of("minecraft:stone", None);
        assert_ne!(beacon, stone, "the two states resolve");
        let dim = DimId::Overworld;
        let (cx, cz) = (7, -9);
        let sections = sections_with(
            dim,
            &[
                ((1, 70, 2), beacon),
                ((3, 70, 4), stone),
                ((5, -60, 6), stone),
            ],
        );
        let mut records = Vec::new();
        anvil_append_fresh_block_entities(cx, cz, &sections, &mut records);
        assert_eq!(records.len(), 1, "one record, for the beacon only");
        let beacon = record_at(&records, (cx * 16 + 1, 70, cz * 16 + 2))
            .expect("the beacon is recorded at its own cell");
        assert_eq!(anvil_str(beacon, "id").as_deref(), Some("minecraft:beacon"));
        assert!(
            anvil_fresh_block_entity_fields(stone).is_none(),
            "a block with no BlockEntityType creates nothing"
        );
    }

    /// Worldgen's authored payload wins: a fresh record is a default, so it must
    /// never overwrite the contents, loot table or configuration of a position
    /// another pass materialized.
    #[test]
    fn an_authored_payload_keeps_the_position_it_owns() {
        let reg = breg().expect("vanilla block data");
        let beacon = reg.state_of("minecraft:beacon", None);
        let chest = reg
            .checked_state("minecraft:chest", &[])
            .expect("chest resolves");
        let dim = DimId::Overworld;
        let (cx, cz) = (2, 3);
        let sections = sections_with(dim, &[((1, 70, 1), beacon), ((2, 70, 2), chest)]);
        let mut records = vec![anvil_obj(&[
            ("id", anvil_s("minecraft:chest")),
            ("x", AnvilNbt::Int(cx * 16 + 2)),
            ("y", AnvilNbt::Int(70)),
            ("z", AnvilNbt::Int(cz * 16 + 2)),
            ("LootTable", anvil_s("minecraft:chests/simple_dungeon")),
        ])];
        anvil_append_fresh_block_entities(cx, cz, &sections, &mut records);
        assert_eq!(records.len(), 2, "the beacon is added, the chest is not");
        let staged = record_at(&records, (cx * 16 + 2, 70, cz * 16 + 2))
            .expect("the staged chest record survives");
        assert_eq!(
            anvil_str(staged, "LootTable").as_deref(),
            Some("minecraft:chests/simple_dungeon")
        );
    }

    /// A type whose `getUpdateTag` syncs fields keeps them, so a fresh sign is
    /// saved with the text shape vanilla loads back instead of a bare `id`.
    #[test]
    fn a_synced_payload_keeps_its_fields() {
        let reg = breg().expect("vanilla block data");
        if crate::block_registry::block_entity_facts().is_none() {
            eprintln!("skipping the payload assertion: no block_entity_facts artifact");
            return;
        }
        let sign = reg
            .checked_state("minecraft:oak_sign", &[])
            .expect("sign resolves");
        let fields = anvil_fresh_block_entity_fields(sign).expect("a sign creates a block entity");
        assert_eq!(anvil_str(&fields, "id").as_deref(), Some("minecraft:sign"));
        for key in ["front_text", "back_text", "is_waxed"] {
            assert!(
                fields.get(key).is_some(),
                "the pinned payload carries {key}"
            );
        }
    }

    /// The M2 sculk set: the sensor, shrieker and catalyst sync nothing, so their
    /// `getUpdateTag` is the empty compound and the full-save column is the only
    /// place the defaults their `saveAdditional` writes exist. Vanilla's own
    /// window carries `last_vibration_frequency` and an idle listener on every
    /// fresh sensor, `warning_level` and the listener on every shrieker, and
    /// `cursors` on every catalyst.
    #[test]
    fn a_type_that_syncs_nothing_still_saves_its_defaults() {
        let reg = breg().expect("vanilla block data");
        if crate::block_registry::block_entity_facts().is_none() {
            eprintln!("skipping the save assertion: no block_entity_facts artifact");
            return;
        }
        for (name, keys) in [
            (
                "minecraft:sculk_sensor",
                &["last_vibration_frequency", "listener"][..],
            ),
            ("minecraft:sculk_shrieker", &["warning_level", "listener"][..]),
            ("minecraft:sculk_catalyst", &["cursors"][..]),
        ] {
            let state = reg.state_of(name, None);
            let fields = anvil_fresh_block_entity_fields(state)
                .expect("a sculk block creates a block entity");
            assert_eq!(anvil_str(&fields, "id").as_deref(), Some(name));
            for key in keys {
                assert!(fields.get(key).is_some(), "{name} saves {key}");
            }
        }
        // The listener a fresh sensor and shrieker carry is the idle one:
        // `{selector: {tick: -1L}, event_delay: 0}`.
        for name in ["minecraft:sculk_sensor", "minecraft:sculk_shrieker"] {
            let fields = anvil_fresh_block_entity_fields(reg.state_of(name, None))
                .expect("the sculk block creates a block entity");
            let listener = fields.get("listener").expect("listener");
            assert_eq!(anvil_i32(listener, "event_delay"), Some(0), "{name}");
            let selector = listener.get("selector").expect("listener.selector");
            assert_eq!(anvil_i64(selector, "tick"), Some(-1), "{name}");
        }
        // The position and the type id stay the caller's: the record carries one
        // of each, from the chunk writer rather than from the payload.
        let sensor = anvil_fresh_block_entity_fields(reg.state_of("minecraft:sculk_sensor", None))
            .expect("the sensor creates a block entity");
        assert_eq!(
            anvil_str(&sensor, "id").as_deref(),
            Some("minecraft:sculk_sensor")
        );
        for key in ["x", "y", "z"] {
            assert!(sensor.get(key).is_none(), "the caller owns {key}");
        }
    }

    /// The exporter writes them into the chunk's `block_entities` list, which the
    /// codec decodes back at the same positions.
    #[test]
    fn the_exported_chunk_carries_the_fresh_block_entities() {
        let reg = breg().expect("vanilla block data");
        let beacon = reg.state_of("minecraft:beacon", None);
        let chest = reg
            .checked_state("minecraft:chest", &[])
            .expect("chest resolves");
        let dim = DimId::Overworld;
        let (cx, cz) = (-4, 6);
        let sections = sections_with(dim, &[((0, 8, 0), beacon), ((15, 8, 15), chest)]);
        let mut block_entities = Vec::new();
        anvil_append_fresh_block_entities(cx, cz, &sections, &mut block_entities);
        let chunk = AnvilChunk {
            cx,
            cz,
            data_version: ANVIL_DATA_VERSION,
            status: "minecraft:full".to_string(),
            sections,
            block_entities,
            unknown_states: 0,
            dropped_sections: 0,
        };
        let nbt = anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4);
        let decoded = anvil_chunk_from_nbt(&nbt, (cx, cz)).expect("the exported chunk decodes");
        assert_eq!(decoded.block_entities.len(), 2);
        let ids: Vec<Option<String>> = decoded
            .block_entities
            .iter()
            .map(|entity| anvil_str(entity, "id"))
            .collect();
        assert_eq!(
            ids,
            vec![
                Some("minecraft:beacon".to_string()),
                Some("minecraft:chest".to_string())
            ],
            "both records survive the round trip, in cell order"
        );
        assert_eq!(
            anvil_i32(&decoded.block_entities[1], "x"),
            Some(cx * 16 + 15)
        );
        assert_eq!(
            anvil_i32(&decoded.block_entities[1], "z"),
            Some(cz * 16 + 15)
        );
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod anvil_window_drain_tests {
    use super::*;

    /// One chunk's section list for `dim` with `placements` written into it, given in
    /// world coordinates; every other cell is air.
    fn sections_with(dim: DimId, placements: &[((i32, i32, i32), u32)]) -> Vec<AnvilSection> {
        let min_y = dim.min_y();
        let mut sections: Vec<AnvilSection> = (0..dim.height() / 16)
            .map(|sec| AnvilSection {
                y: ((min_y + sec * 16) >> 4) as i8,
                blocks: Box::new([0u32; 4096]),
                tombstones: HashMap::new(),
                biomes: None,
                block_light: None,
                sky_light: None,
            })
            .collect();
        for &((x, y, z), state) in placements {
            let section = ((y - min_y) >> 4) as usize;
            let cell = (((y - min_y) & 15) << 8 | ((z & 15) << 4) | (x & 15)) as usize;
            sections[section].blocks[cell] = state;
        }
        sections
    }

    fn one_chunk_window(
        cx: i32,
        cz: i32,
        sections: Vec<AnvilSection>,
    ) -> std::collections::BTreeMap<(i32, i32), Vec<AnvilSection>> {
        let mut window = std::collections::BTreeMap::new();
        window.insert((cx, cz), sections);
        window
    }

    /// The chunk this export writes, decoded back through the codec: the records a
    /// vanilla server would read out of the region file.
    fn saved_state(
        dim: DimId,
        sections: Vec<AnvilSection>,
        block_entities: Vec<AnvilNbt>,
        cx: i32,
        cz: i32,
    ) -> AnvilChunk {
        let chunk = AnvilChunk {
            cx,
            cz,
            data_version: ANVIL_DATA_VERSION,
            status: "minecraft:full".to_string(),
            sections,
            block_entities,
            unknown_states: 0,
            dropped_sections: 0,
        };
        let nbt = anvil_chunk_to_nbt(dim, &chunk, dim.min_y() >> 4);
        anvil_chunk_from_nbt(&nbt, (cx, cz)).expect("the exported chunk decodes")
    }

    fn cell_state(decoded: &AnvilChunk, dim: DimId, pos: (i32, i32, i32)) -> u32 {
        anvil_exported_state(&decoded.sections, worldgen::min_y_dim(dim), pos)
            .expect("the cell is inside the exported chunk")
    }

    /// The one-tick `LeavesBlock.updateShape` a tree's edge placement scheduled is what
    /// closes the M2 `*_leaves[distance=...]` delta, so the drain has to land in the
    /// serialized chunk: the ticked leaf takes its new `distance`, and the leaf that
    /// change re-arms ticks on the next game tick with its own.
    #[test]
    fn a_drained_leaf_tick_updates_the_exported_distance() {
        let reg = breg().expect("vanilla block data");
        let log = reg.state_of("minecraft:oak_log", None);
        let leaves = reg.state_of("minecraft:oak_leaves", None);
        assert_eq!(
            reg.get_prop(leaves, "distance").as_deref(),
            Some("7"),
            "a placed leaf starts at the vanilla 7 floor"
        );
        let dim = DimId::Overworld;
        let (cx, cz) = (5, -6);
        // A log, the leaf beside it and one more leaf one cell further out: the first
        // ticks now, the second on the next game tick.
        let near = (cx * 16 + 2, 70, cz * 16 + 1);
        let far = (cx * 16 + 3, 70, cz * 16 + 1);
        let sections = sections_with(
            dim,
            &[((cx * 16 + 1, 70, cz * 16 + 1), log), (near, leaves), (far, leaves)],
        );
        let window = one_chunk_window(cx, cz, sections);
        let mut state = AnvilWindowLeafState::new(dim, (cx, cz, 1), window);
        let block = leaf_block(reg, leaves).expect("a leaf schedules as its block");
        let ticks = vec![
            (near, block),
            // A tick for a chunk this window does not write: the capture drops that
            // chunk, so neither its tick nor its result belongs to this window.
            (((cx + 1) * 16 + 2, 70, cz * 16 + 1), block),
        ];
        let drain = anvil_drain_leaf_ticks(&mut state, reg, ticks);
        assert_eq!(
            drain.ticks, 3,
            "near -> far -> near settle without running the out-of-window tick"
        );
        assert_eq!(drain.outside, 1, "the other chunk's tick never runs");
        assert_eq!(drain.writes, 2, "the changed leaf re-armed its neighbour");
        assert!(
            drain.rounds >= 2,
            "the cascade needs one game tick per step, got {}",
            drain.rounds
        );
        assert_eq!(drain.unfinished, 0, "the cascade settled inside the bound");
        state.apply_writes();
        let sections = state.sections.remove(&(cx, cz)).expect("the window chunk");
        let decoded = saved_state(dim, sections, Vec::new(), cx, cz);
        assert_eq!(
            reg.get_prop(cell_state(&decoded, dim, near), "distance")
                .as_deref(),
            Some("1"),
            "a leaf beside a log saves at distance 1, not the placed 7"
        );
        assert_eq!(
            reg.get_prop(cell_state(&decoded, dim, far), "distance")
                .as_deref(),
            Some("2"),
            "the second round lands on the next cell out"
        );
    }

    /// A staged loot container reaches the exported `block_entities` as vanilla's own
    /// record, and it keeps its position against the fresh default record the same
    /// block would otherwise get.
    #[test]
    fn a_staged_loot_container_reaches_the_exported_block_entities() {
        let reg = breg().expect("vanilla block data");
        let chest = reg
            .checked_state("minecraft:chest", &[])
            .expect("chest resolves");
        let dim = DimId::Overworld;
        let (cx, cz) = (2, 3);
        let pos = (cx * 16 + 4, 40, cz * 16 + 5);
        let sections = sections_with(dim, &[(pos, chest)]);
        let payload = crate::generation_payload::GenerationPayload::LootContainer {
            kind: crate::generation_payload::ContainerKind::Chest,
            loot_table: "minecraft:chests/simple_dungeon".to_string(),
            loot_seed: Some(0x51ED),
            record: None,
        };
        let record = anvil_authored_block_entity(&sections, dim.min_y(), pos, &payload)
            .expect("a chest payload authors a record");
        assert_eq!(anvil_str(&record, "id").as_deref(), Some("minecraft:chest"));
        assert_eq!(
            anvil_str(&record, "LootTable").as_deref(),
            Some("minecraft:chests/simple_dungeon")
        );
        assert_eq!(anvil_i64(&record, "LootTableSeed"), Some(0x51ED));
        // The fresh default is what the position would carry without the payload...
        let mut defaults = Vec::new();
        anvil_append_fresh_block_entities(cx, cz, &sections, &mut defaults);
        assert_eq!(defaults.len(), 1);
        assert_eq!(
            anvil_str(&defaults[0], "LootTable"),
            None,
            "the default record carries no table"
        );
        // ...and the authored payload wins once the drain feeds it in.
        let mut records = Vec::new();
        anvil_merge_authored_block_entities(&[record], &mut records);
        anvil_append_fresh_block_entities(cx, cz, &sections, &mut records);
        assert_eq!(records.len(), 1, "one record for the position, not two");
        let decoded = saved_state(dim, sections, records, cx, cz);
        assert_eq!(decoded.block_entities.len(), 1);
        let staged = &decoded.block_entities[0];
        assert_eq!(
            anvil_block_entity_pos(staged),
            Some(pos),
            "the record keeps its own position"
        );
        assert_eq!(
            anvil_str(staged, "LootTable").as_deref(),
            Some("minecraft:chests/simple_dungeon"),
            "the table survives the chunk round trip"
        );
        assert_eq!(anvil_i64(staged, "LootTableSeed"), Some(0x51ED));
    }

    /// The configured-spawner and verbatim-compound payloads: a spawner keeps its
    /// entity id, and a trial spawner or vault's own compound is carried through with
    /// only the position replaced.
    #[test]
    fn staged_spawners_keep_their_authored_configuration() {
        let reg = breg().expect("vanilla block data");
        let spawner = reg.state_of("minecraft:spawner", None);
        let vault = reg.state_of("minecraft:vault", None);
        let dim = DimId::Overworld;
        let (cx, cz) = (-1, -2);
        let spawner_pos = (cx * 16 + 6, 30, cz * 16 + 7);
        let vault_pos = (cx * 16 + 8, 30, cz * 16 + 9);
        let sections = sections_with(dim, &[(spawner_pos, spawner), (vault_pos, vault)]);
        let spawner_record = anvil_authored_block_entity(
            &sections,
            dim.min_y(),
            spawner_pos,
            &crate::generation_payload::GenerationPayload::SpawnerEntity(
                "minecraft:blaze".to_string(),
            ),
        )
        .expect("a configured spawner authors a record");
        assert_eq!(
            anvil_str(&spawner_record, "id").as_deref(),
            Some("minecraft:mob_spawner")
        );
        let spawn_data = spawner_record.get("SpawnData").expect("SpawnData");
        let entity = spawn_data.get("entity").expect("SpawnData.entity");
        assert_eq!(
            anvil_str(entity, "id").as_deref(),
            Some("minecraft:blaze"),
            "the spawner keeps the entity it was configured for"
        );
        // A trial spawner/vault payload is the template's whole compound: the authored
        // keys survive and the position becomes this chunk's.
        let authored = anvil_obj(&[
            ("id", anvil_s("minecraft:vault")),
            ("x", AnvilNbt::Int(0)),
            ("y", AnvilNbt::Int(0)),
            ("z", AnvilNbt::Int(0)),
            (
                "config",
                anvil_obj(&[(
                    "loot_table",
                    anvil_s("minecraft:chests/trial_chambers/reward"),
                )]),
            ),
        ]);
        let bytes = crate::nbt::write_named(&crate::nbt::NbtString::text(""), &authored)
            .expect("serialize the payload");
        let vault_record = anvil_authored_block_entity(
            &sections,
            dim.min_y(),
            vault_pos,
            &crate::generation_payload::GenerationPayload::BlockEntityNbt(bytes),
        )
        .expect("a vault payload authors a record");
        assert_eq!(
            anvil_str(&vault_record, "id").as_deref(),
            Some("minecraft:vault")
        );
        assert_eq!(anvil_block_entity_pos(&vault_record), Some(vault_pos));
        let config = vault_record.get("config").expect("config");
        assert_eq!(
            anvil_str(config, "loot_table").as_deref(),
            Some("minecraft:chests/trial_chambers/reward"),
            "the configuration is carried verbatim"
        );
    }

    /// A suspicious sand the ocean ruins bury: `BrushableBlockEntity.saveAdditional`
    /// (`dql.b`) writes the table it holds (`dql.d(ub)`) and only writes the buried
    /// `item` when it holds none. The payload described that record and the export threw
    /// it away, which is the 162-block `minecraft:brushable_block` half of the pinned
    /// 646-chunk M2 comparison — every one of them saved as `{id, x, y, z}`.
    #[test]
    fn a_staged_brushable_saves_the_table_it_holds() {
        let reg = breg().expect("vanilla block data");
        let sand = reg.state_of("minecraft:suspicious_sand", None);
        let dim = DimId::Overworld;
        let (cx, cz) = (-39, -37);
        let pos = (cx * 16 + 2, 32, cz * 16 + 7);
        let sections = sections_with(dim, &[(pos, sand)]);
        let payload = crate::generation_payload::GenerationPayload::Brushable {
            loot_table: "minecraft:archaeology/ocean_ruin_cold".to_string(),
            loot_seed: Some(7_979_362_503_606_234_769),
        };
        let record = anvil_authored_block_entity(&sections, dim.min_y(), pos, &payload)
            .expect("a brushable payload authors a record");
        assert_eq!(
            anvil_str(&record, "id").as_deref(),
            Some("minecraft:brushable_block"),
            "the record names the block entity type, not the block"
        );
        assert_eq!(
            anvil_str(&record, "LootTable").as_deref(),
            Some("minecraft:archaeology/ocean_ruin_cold")
        );
        assert_eq!(
            anvil_i64(&record, "LootTableSeed"),
            Some(7_979_362_503_606_234_769)
        );
        assert!(
            record.get("item").is_none(),
            "a brushable holding a table writes no item"
        );
        assert_eq!(anvil_block_entity_pos(&record), Some(pos));

        // The absent key is vanilla's "roll on first open": `dql.d(ub)` writes
        // `LootTableSeed` only for a non-zero draw.
        let no_seed = anvil_authored_block_entity(
            &sections,
            dim.min_y(),
            pos,
            &crate::generation_payload::GenerationPayload::Brushable {
                loot_table: "minecraft:archaeology/ocean_ruin_cold".to_string(),
                loot_seed: Some(0),
            },
        )
        .expect("a brushable payload authors a record");
        assert_eq!(anvil_i64(&no_seed, "LootTableSeed"), None);
    }

    /// A village/tavern furnace's saved record carries its cook clock and its recipe
    /// tally next to `Items` (`dpv.b`): `BurnTime`/`CookTime`/`CookTimeTotal` are
    /// `short`s and `RecipesUsed` maps a recipe id to an `int`. The payload's `slots`
    /// feed the furnace store, and the record supplies the keys no slot can express.
    #[test]
    fn a_furnace_payload_keeps_its_cook_clock_and_items() {
        let reg = breg().expect("vanilla block data");
        let furnace = reg.state_of("minecraft:furnace", None);
        let dim = DimId::Overworld;
        let (cx, cz) = (49, 78);
        let pos = (cx * 16 + 12, -49, cz * 16 + 10);
        let sections = sections_with(dim, &[(pos, furnace)]);
        let residual = anvil_obj(&[
            ("BurnTime", AnvilNbt::Short(0)),
            ("CookTime", AnvilNbt::Short(0)),
            ("CookTimeTotal", AnvilNbt::Short(200)),
            (
                "RecipesUsed",
                anvil_obj(&[("minecraft:deepslate", AnvilNbt::Int(24))]),
            ),
        ]);
        let record_bytes =
            crate::nbt::write_named(&crate::nbt::NbtString::text(""), &residual)
                .expect("serialize the residual");
        let payload = crate::generation_payload::GenerationPayload::Container {
            kind: crate::generation_payload::ContainerKind::Furnace,
            slots: vec![
                (1, crate::name_to_item("minecraft:wooden_shovel").unwrap(), 1),
                (2, crate::name_to_item("minecraft:deepslate").unwrap(), 24),
            ],
            record: Some(record_bytes),
        };
        let record = anvil_authored_block_entity(&sections, dim.min_y(), pos, &payload)
            .expect("a furnace payload authors a record");
        assert_eq!(anvil_str(&record, "id").as_deref(), Some("minecraft:furnace"));
        assert_eq!(record.get("BurnTime"), Some(&AnvilNbt::Short(0)));
        assert_eq!(record.get("CookTime"), Some(&AnvilNbt::Short(0)));
        assert_eq!(
            record.get("CookTimeTotal"),
            Some(&AnvilNbt::Short(200)),
            "the clock is a short, as `ub.a(String, short)` writes it"
        );
        let recipes = record.get("RecipesUsed").expect("RecipesUsed");
        assert_eq!(
            recipes.get("minecraft:deepslate"),
            Some(&AnvilNbt::Int(24)),
            "the recipe tally survives"
        );
        let items = record
            .get("Items")
            .and_then(AnvilNbt::list)
            .expect("the container Items list");
        assert_eq!(items.len(), 2, "both authored stacks save");
        assert_eq!(items[0].get("Slot"), Some(&AnvilNbt::Byte(1)));
        assert_eq!(
            items[0].get("id").and_then(anvil_str_of).as_deref(),
            Some("minecraft:wooden_shovel")
        );
        assert_eq!(items[1].get("count"), Some(&AnvilNbt::Int(24)));
        assert_eq!(anvil_block_entity_pos(&record), Some(pos));
    }

    /// A pillager outpost's ominous banner keeps its `patterns` and its `components`
    /// through the export: the payload is the template's own compound, so the record
    /// only takes this chunk's position and the block's own type id.
    #[test]
    fn a_staged_banner_keeps_its_patterns_through_the_export() {
        let reg = breg().expect("vanilla block data");
        let banner = reg.state_of("minecraft:black_wall_banner", None);
        let dim = DimId::Overworld;
        let (cx, cz) = (35, 103);
        let pos = (cx * 16 + 2, 83, cz * 16 + 4);
        let sections = sections_with(dim, &[(pos, banner)]);
        let authored = anvil_obj(&[
            ("id", anvil_s("minecraft:banner")),
            (
                "components",
                anvil_obj(&[
                    ("minecraft:hide_additional_tooltip", anvil_obj(&[])),
                    (
                        "minecraft:item_name",
                        anvil_s(
                            "{\"color\":\"gold\",\"translate\":\"block.minecraft.ominous_banner\"}",
                        ),
                    ),
                ]),
            ),
            (
                "patterns",
                AnvilNbt::List(
                    10,
                    vec![anvil_obj(&[
                        ("pattern", anvil_s("minecraft:rhombus")),
                        ("color", anvil_s("cyan")),
                    ])],
                ),
            ),
        ]);
        let bytes =
            crate::nbt::write_named(&crate::nbt::NbtString::text(""), &authored)
                .expect("serialize the payload");
        let record = anvil_authored_block_entity(
            &sections,
            dim.min_y(),
            pos,
            &crate::generation_payload::GenerationPayload::BlockEntityNbt(bytes),
        )
        .expect("a banner payload authors a record");
        assert_eq!(anvil_str(&record, "id").as_deref(), Some("minecraft:banner"));
        assert_eq!(
            record.get("patterns").and_then(AnvilNbt::list).map(<[AnvilNbt]>::len),
            Some(1),
            "the banner keeps its pattern list"
        );
        let components = record.get("components").expect("the banner's components");
        assert_eq!(
            components.get("minecraft:hide_additional_tooltip"),
            Some(&anvil_obj(&[])),
            "the tooltip component survives with its empty payload"
        );
        assert_eq!(anvil_block_entity_pos(&record), Some(pos));
    }

    #[test]
    fn anvil_window_chunks_preserves_dz_dx_order_across_region_boundaries() {
        // Window straddling both cx = -1 | 0 and cz = -1 | 0 region boundaries
        // (4 distinct `.mca` regions) must stay in strict row-major (dz, dx) order.
        let order = anvil_window_chunks(-1, -1, 3);
        assert_eq!(
            order,
            vec![
                (-1, -1),
                (0, -1),
                (1, -1),
                (-1, 0),
                (0, 0),
                (1, 0),
                (-1, 1),
                (0, 1),
                (1, 1),
            ]
        );
        // Relative ordering must be invariant to region boundaries: shifting
        // the window by +32 in X (single region) produces the exact same
        // relative (dx, dz) sequence.
        let shifted = anvil_window_chunks(31, -1, 3);
        let rel_boundary: Vec<(i32, i32)> = order.iter().map(|&(x, z)| (x + 1, z + 1)).collect();
        let rel_single: Vec<(i32, i32)> = shifted.iter().map(|&(x, z)| (x - 31, z + 1)).collect();
        assert_eq!(rel_boundary, rel_single);
    }
}
