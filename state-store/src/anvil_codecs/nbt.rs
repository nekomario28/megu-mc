// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Anvil/NBT codec primitives extracted from the server Anvil lane.
//! Self-contained over `std` and `megu_core` only.

pub(crate) use megu_core::nbt::{NbtString as CodecNbtString, Tag as CodecNbt};
use std::collections::BTreeMap;

pub const ANVIL_LEVEL_VERSION: i32 = 19133;
pub const ANVIL_DATA_VERSION: i32 = megu_core::version::TargetVersion::V1_21_1.data_version();

// ---------- core NBT accessors ----------
pub fn codec_nbt_str_of(t: &CodecNbt) -> Option<String> {
    t.string().map(|s| String::from_utf16_lossy(&s.0))
}
pub fn codec_nbt_i8(t: &CodecNbt, key: &str) -> Option<i8> {
    match t.get(key) {
        Some(CodecNbt::Byte(v)) => Some(*v),
        _ => None,
    }
}
pub fn codec_nbt_i32(t: &CodecNbt, key: &str) -> Option<i32> {
    t.get(key).and_then(CodecNbt::int)
}
pub fn codec_nbt_i64(t: &CodecNbt, key: &str) -> Option<i64> {
    match t.get(key) {
        Some(CodecNbt::Long(v)) => Some(*v),
        Some(CodecNbt::Int(v)) => Some(i64::from(*v)),
        _ => None,
    }
}
pub fn codec_nbt_f64(t: &CodecNbt, key: &str) -> Option<f64> {
    match t.get(key) {
        Some(CodecNbt::Double(v)) => Some(f64::from_bits(*v)),
        Some(CodecNbt::Float(v)) => Some(f64::from(f32::from_bits(*v))),
        _ => None,
    }
}
pub fn codec_nbt_f32(t: &CodecNbt, key: &str) -> Option<f32> {
    match t.get(key) {
        Some(CodecNbt::Float(v)) => Some(f32::from_bits(*v)),
        Some(CodecNbt::Double(v)) => Some(f64::from_bits(*v) as f32),
        _ => None,
    }
}
pub fn codec_nbt_str(t: &CodecNbt, key: &str) -> Option<String> {
    t.get(key).and_then(codec_nbt_str_of)
}
pub fn codec_nbt_put(fields: &mut BTreeMap<CodecNbtString, CodecNbt>, key: &str, value: CodecNbt) {
    fields.insert(CodecNbtString::text(key), value);
}
pub fn codec_nbt_s(v: &str) -> CodecNbt {
    CodecNbt::String(CodecNbtString::text(v))
}
pub fn codec_nbt_obj(pairs: &[(&str, CodecNbt)]) -> CodecNbt {
    CodecNbt::Compound(
        pairs
            .iter()
            .map(|(k, v)| (CodecNbtString::text(k), v.clone()))
            .collect(),
    )
}
pub fn codec_nbt_list(kind_items: Vec<CodecNbt>) -> CodecNbt {
    let kind = kind_items.first().map_or(0, CodecNbt::id);
    CodecNbt::List(kind, kind_items)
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
pub enum AnvilSchemaVersion {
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
    pub fn data_version(self) -> i32 {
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
    pub fn release_name(self) -> &'static str {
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

    pub fn from_data_version(dv: i32) -> AnvilSchemaVersion {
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
pub enum AnvilVersionSupport {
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
pub fn classify_anvil_data_version(dv: i32) -> AnvilVersionSupport {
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


// ---------- bit-packed LongArray (1.16+ non-spanning layout) ----------
//
// Vanilla's SimpleBitStorage: `values_per_long = 64 / bits`, entries never cross
// a 64-bit boundary, so a width that does not divide 64 wastes the tail bits of
// every long (bits=9 -> 7 entries, 1 wasted bit). The palette-size -> width rule
// is `max(min_bits, ceillog2(len))`: 4 for blockstates, 1 for biomes.
pub fn anvil_bits_for(len: usize, min_bits: u8) -> u8 {
    let len = len.max(2);
    let bits = (usize::BITS - (len - 1).leading_zeros()) as u8;
    bits.max(min_bits)
}
pub fn anvil_pack_longs(values: &[u64], bits: u8) -> Vec<i64> {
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
pub fn anvil_unpack_longs(data: &[i64], bits: u8, count: usize) -> Result<Vec<u64>, String> {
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

/// One component in the form `wz$a.a` writes: the JSON object `{"text": "..."}`
/// with the text escaped, or the empty string for the empty component.
pub fn anvil_component_json(text: &str) -> String {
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
pub fn anvil_component_text(value: &str) -> String {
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

/// "true"/"false", integers as decimal strings.
pub fn anvil_gamerule_string(is_bool: bool, value: i32) -> String {
    if is_bool {
        if value != 0 { "true" } else { "false" }.to_string()
    } else {
        value.to_string()
    }
}

/// Live `GameRules` compound from `command_gamerules()` + the eight atomic rules
/// `gamerule_value` treats as authoritative.

pub const ANVIL_SCOREBOARD_DAT_NAME: &str = "scoreboard";
/// `ScoreboardDisplaySlot`'s 19 entries.
pub const ANVIL_SCOREBOARD_SLOT_COUNT: usize = 19;
/// `ScoreboardDisplaySlot`'s serialised names in declaration order, which is the
/// protocol display slot id, `DisplaySlot.values()` order, and the order
/// `ScoreboardSaveData` walks when it loads `DisplaySlots`.
pub const ANVIL_SCOREBOARD_SLOTS: [&str; ANVIL_SCOREBOARD_SLOT_COUNT] = [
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

/// Deterministic `(dz, dx)` chunk enumeration for an `n x n` export window
/// `[ox..ox+n) x [oz..oz+n)`. Kept independent of `.mca` region boundaries
/// (`div_euclid(32)`) so generation order never shifts when a window straddles
/// `cx = -1 | 0` or `cz = -1 | 0`.
pub fn anvil_window_chunks(ox: i32, oz: i32, n: i32) -> Vec<(i32, i32)> {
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


/// One JSON string literal — `level.dat` NBT values become `dimension/*.json`
/// bodies through this and `anvil_nbt_to_json_into`.
pub fn anvil_json_string(value: &str, out: &mut String) {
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
pub fn anvil_json_f64(v: f64, out: &mut String) {
    if v.is_finite() && v.fract() == 0.0 && v.abs() <= 9_007_199_254_740_992.0 {
        out.push_str(&(v as i64).to_string());
    } else if v.is_finite() {
        out.push_str(&v.to_string());
    } else {
        out.push('0');
    }
}

/// Append one JSON array from already-stringifiable items.
pub fn anvil_json_array<T: std::fmt::Display>(
    out: &mut String,
    items: impl IntoIterator<Item = T>,
) {
    out.push('[');
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&item.to_string());
    }
    out.push(']');
}

/// An NBT tag as a JSON literal, appended — how a `level.dat` dimension entry
/// becomes the `dimension/*.json` body `register_datapack_dimensions` reads.
/// Numbers keep their values; strings/compound keys escape the JSON minimum.
pub fn anvil_nbt_to_json(tag: &CodecNbt) -> String {
    let mut out = String::new();
    anvil_nbt_to_json_into(tag, &mut out);
    out
}

pub fn anvil_nbt_to_json_into(tag: &CodecNbt, out: &mut String) {
    match tag {
        CodecNbt::End => out.push_str("null"),
        CodecNbt::Byte(v) => out.push_str(&v.to_string()),
        CodecNbt::Short(v) => out.push_str(&v.to_string()),
        CodecNbt::Int(v) => out.push_str(&v.to_string()),
        CodecNbt::Long(v) => out.push_str(&v.to_string()),
        CodecNbt::Float(v) => anvil_json_f64(f64::from(f32::from_bits(*v)), out),
        CodecNbt::Double(v) => anvil_json_f64(f64::from_bits(*v), out),
        CodecNbt::ByteArray(v) => anvil_json_array(out, v.iter()),
        CodecNbt::String(s) => anvil_json_string(&String::from_utf16_lossy(&s.0), out),
        CodecNbt::List(_, items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                anvil_nbt_to_json_into(item, out);
            }
            out.push(']');
        }
        CodecNbt::Compound(fields) => {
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
        CodecNbt::IntArray(v) => anvil_json_array(out, v.iter()),
        CodecNbt::LongArray(v) => anvil_json_array(out, v.iter()),
    }
}

/// Root-compound keys `anvil_chunk_to_nbt` emits itself. Every other root
/// entry a loaded chunk carries — including `block_ticks`/`fluid_ticks`,
/// which pass straight back through — is preserved and merged on re-encode.
pub const ANVIL_CHUNK_EMITTED_KEYS: &[&str] = &[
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
pub const ANVIL_PLAYER_EMITTED_KEYS: &[&str] = &[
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
pub const ANVIL_PRESERVE_MAX_FIELDS: usize = 128;

/// `Data`-compound keys `anvil_level_dat_from_state` emits itself. Every other
/// root entry a loaded `level.dat` carries — `Player`, `DataPacks`,
/// `enabled_features`, `ServerBrands`, `initialized`, the newer
/// `WorldGenSettings` shape, a mod's own world keys — is preserved and merged
/// back on the next write, because a save that only emits the fields this
/// codec models silently deletes them.
pub const ANVIL_LEVEL_EMITTED_KEYS: &[&str] = &[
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
pub const ANVIL_LEVEL_PRESERVED_MAX_FIELDS: usize = ANVIL_PRESERVE_MAX_FIELDS;

/// The `dimension_type/*.json` body `anvil_register_dimension_for_import`
/// falls back to when `level.dat` cannot supply a usable window: the vanilla
/// `min_y -64` / `height 384` window. The imported terrain lives in the
/// region files themselves — the window only bounds which sections apply.
pub const ANVIL_FALLBACK_DIMENSION_TYPE_JSON: &str = "{\"min_y\":-64,\"height\":384}";

/// The `generator` body used when `level.dat` names none this server can
/// build: `debug` — an all-air void.
pub const ANVIL_FALLBACK_GENERATOR_JSON: &str = "{\"type\":\"minecraft:debug\"}";

/// Preserved root fields of `root` whose keys are not in `emitted`, bounded by `max`.
pub fn anvil_preserved_root_fields_core(
    root: &CodecNbt,
    emitted: &[&str],
    max: usize,
) -> BTreeMap<CodecNbtString, CodecNbt> {
    let mut kept = BTreeMap::new();
    let CodecNbt::Compound(fields) = root else {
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

/// The chunk an entity compound's `Pos` places it in (`ChunkPos.containing`).
pub fn anvil_entity_chunk_core(tag: &CodecNbt) -> Option<(i32, i32)> {
    let CodecNbt::List(_, pos) = tag.get("Pos")? else {
        return None;
    };
    let x = anvil_position_component_core(pos.first()?)?;
    let z = anvil_position_component_core(pos.get(2)?)?;
    Some(((x.floor() as i32) >> 4, (z.floor() as i32) >> 4))
}

/// One `Pos`/`Motion` component: Double on the wire, Float accepted too.
pub fn anvil_position_component_core(t: &CodecNbt) -> Option<f64> {
    match t {
        CodecNbt::Double(v) => Some(f64::from_bits(*v)),
        CodecNbt::Float(v) => Some(f64::from(f32::from_bits(*v))),
        _ => None,
    }
}

/// The chunk an entity region slot claims to hold (`EntityStorage.readChunkPos`).
pub fn anvil_entity_chunk_position_core(tag: &CodecNbt) -> Option<(i32, i32)> {
    match tag.get("Position")? {
        CodecNbt::IntArray(values) if values.len() >= 2 => Some((values[0], values[1])),
        _ => None,
    }
}

/// One NBT axis coordinate as an integer block coordinate.
pub fn anvil_spawn_coord_core(tag: &CodecNbt, key: &str) -> Option<i32> {
    let value = match tag.get(key)? {
        CodecNbt::Byte(v) => i64::from(*v),
        CodecNbt::Short(v) => i64::from(*v),
        CodecNbt::Int(v) => i64::from(*v),
        CodecNbt::Long(v) => *v,
        _ => return None,
    };
    Some(value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}


/// One compound boolean as vanilla writes it (a Byte holding 0 or 1).
pub fn anvil_bool_byte_core(value: bool) -> CodecNbt {
    CodecNbt::Byte(if value { 1 } else { 0 })
}

/// `CompoundTag.getBoolean`: a Byte-only read.
pub fn anvil_flag_core(tag: &CodecNbt, key: &str) -> Option<bool> {
    match tag.get(key) {
        Some(CodecNbt::Byte(value)) => Some(*value != 0),
        _ => None,
    }
}

/// A string tag value lowered to Rust text.
pub fn codec_nbt_str_of_opt(t: &CodecNbt) -> Option<String> {
    codec_nbt_str_of(t)
}

#[cfg(test)]
mod anvil_bit_packing_tests {
    use super::*;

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

        let words = vec![0i64; 64];
        assert!(anvil_unpack_longs(&words, 0, 8).is_err());
        assert!(anvil_unpack_longs(&words, 33, 8).is_err());
        assert!(anvil_unpack_longs(&words[..1], 15, 4096).is_err());
        assert!(anvil_unpack_longs(&words[..1], 20, 4096).is_err());
        let empty: Vec<i64> = Vec::new();
        assert!(anvil_unpack_longs(&empty, 4, 1).is_err());
    }

}

/// `SignText`-shaped compound for one side of a sign.
pub fn anvil_sign_side_core(
    lines: &[String; 4],
    filled: bool,
    color: &str,
    glow: bool,
) -> CodecNbt {
    let to_list = |values: Vec<String>| {
        CodecNbt::List(8, values.iter().map(|v| codec_nbt_s(v)).collect())
    };
    codec_nbt_obj(&[
        ("color", codec_nbt_s(color)),
        ("has_glowing_text", CodecNbt::Byte(i8::from(glow))),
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

/// A block-entity record's own `x`/`y`/`z` position.
pub fn anvil_block_entity_pos_core(record: &CodecNbt) -> Option<(i32, i32, i32)> {
    Some((
        codec_nbt_i32(record, "x")?,
        codec_nbt_i32(record, "y")?,
        codec_nbt_i32(record, "z")?,
    ))
}
