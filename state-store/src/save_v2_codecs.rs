// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Save v2 footer and record binary codecs.
//!
//! Every codec in this module is a self-contained byte framing/codec over
//! `std` and `megu_core` only: the version header, world border record, world
//! config record, world generator framing, seed trailer, drop-owner records and
//! XP-orb model records. Live loader state and process-global registries stay
//! in the server crate; this module owns only the on-disk records and their
//! fail-closed readers.

// Fixed-width signed values and IEEE floats are always big endian.
macro_rules! save_numbers {
    ($out:expr, $($value:expr),+ $(,)?) => {
        $($out.extend_from_slice(&$value.to_be_bytes());)+
    };
}

/// Split a framed `[body][body size u64][magic]` footer off the tail of a
/// payload, returning the remaining payload and the framed body when present.
pub fn split_save_footer<'a>(
    payload: &'a [u8],
    magic: &[u8; 4],
) -> Result<(&'a [u8], Option<&'a [u8]>), &'static str> {
    if !payload.ends_with(magic) {
        return Ok((payload, None));
    }
    let end = payload
        .len()
        .checked_sub(12)
        .ok_or("truncated save footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid save footer size")?;
    let start = end.checked_sub(size).ok_or("invalid save footer size")?;
    Ok((&payload[..start], Some(&payload[start..end])))
}

/// The subset of the save record reader these codecs need.
struct CodecReader<'a>(&'a [u8]);

impl<'a> CodecReader<'a> {
    fn bytes(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let (value, rest) = self.0.split_at_checked(len).ok_or("truncated save data")?;
        self.0 = rest;
        Ok(value)
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], &'static str> {
        self.bytes(N)?.try_into().map_err(|_| "truncated save data")
    }

    fn byte(&mut self) -> Result<u8, &'static str> {
        Ok(self.take::<1>()?[0])
    }

    fn varint(&mut self) -> Result<i64, &'static str> {
        let (value, len) = megu_core::varint::read_varlong_i64(self.0)
            .map_err(|_| "invalid save VarInt")?;
        self.0 = &self.0[len..];
        Ok(value)
    }

    fn f64(&mut self) -> Result<f64, &'static str> {
        let value = f64::from_be_bytes(self.take()?);
        value
            .is_finite()
            .then_some(value)
            .ok_or("non-finite save double")
    }
}

// ---------- save version header ----------
//
// Which Minecraft release a snapshot describes: its release name, the vanilla
// `DataVersion` integer and the network protocol version. Written as a VER1
// footer tucked just beneath the SED1 seed trailer — `read_world_seed_footer`
// peels both, so callers stripping the tail by hand (and every snapshot a
// pre-header build wrote) see the exact same bytes as before. Like the other
// additive footers, nothing is emitted for a native 1.21.1 save: the loader
// infers the same header from the record's absence.

pub const SAVE_VERSION_MAGIC: &[u8; 4] = b"VER1";

/// `(release name, vanilla DataVersion, network protocol)` for each milestone
/// the version table knows. The DataVersion column mirrors
/// `AnvilSchemaVersion`; the protocol column is the release's handshake number.
pub const SAVE_VERSION_TABLE: &[(&str, i32, i32)] = &[
    ("1.20.4", 3700, 765),
    ("1.20.6", 3839, 766),
    ("1.21", 3953, 767),
    ("1.21.1", 3955, 767),
    ("1.21.3", 4082, 768),
    ("1.21.4", 4189, 769),
    ("1.21.5", 4325, 770),
    ("26.3", 5023, 777),
];

/// The releases this build runs as: the two first-class targets of
/// `specs/multi-version-architecture.md` (`1.21.1` and `26.3`). The table
/// above can *describe* more milestones for diagnostics, but a running target
/// is only ever one of these — anything else fails closed to the 1.21.1
/// default.
pub const SAVE_TARGET_VERSIONS: &[&str] = &["1.21.1", "26.3"];

/// The save schema this build writes natively. The version header records it so
/// a future build can tell a save's vintage before parsing a byte of content.
/// Both numbers come from the canonical `megu_core::version` registry, so this
/// pair follows the 1.21.1 target instead of pinning a second copy of it.
pub const SAVE_DATA_VERSION_RUNNING: i32 =
    megu_core::version::TargetVersion::V1_21_1.data_version();
pub const SAVE_PROTOCOL_VERSION_RUNNING: i32 =
    megu_core::version::TargetVersion::V1_21_1.protocol();

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveVersionHeader {
    pub mc_version: String,
    pub data_version: i32,
    pub protocol_version: i32,
    /// The file carried no VER1 record and the defaults were inferred rather
    /// than read. Diagnostic only — never on the wire.
    pub inferred_legacy_header: bool,
}

impl SaveVersionHeader {
    /// The header a snapshot written before VER1 existed gets: the only save
    /// schema this codebase had at the time.
    pub fn v1_21_1() -> Self {
        SaveVersionHeader {
            mc_version: "1.21.1".to_owned(),
            data_version: SAVE_DATA_VERSION_RUNNING,
            protocol_version: SAVE_PROTOCOL_VERSION_RUNNING,
            inferred_legacy_header: false,
        }
    }

    /// `v1_21_1()` marked as inferred, for a file with no VER1 record.
    pub fn legacy() -> Self {
        SaveVersionHeader {
            inferred_legacy_header: true,
            ..Self::v1_21_1()
        }
    }

    /// The header for a named release, or `None` when the version table does
    /// not know the name: nobody may guess a DataVersion pair for a release
    /// the table cannot describe.
    pub fn for_mc_version(mc_version: &str) -> Option<Self> {
        let name = mc_version.trim();
        SAVE_VERSION_TABLE
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|&(_, data_version, protocol_version)| SaveVersionHeader {
                mc_version: name.to_owned(),
                data_version,
                protocol_version,
                inferred_legacy_header: false,
            })
    }
}

/// The MC release this process writes and loads natively:
/// `MEGU_TARGET_VERSION`, then the legacy `MEGU_MC_VERSION`, each
/// expected to name one of the two first-class targets
/// (`SAVE_TARGET_VERSIONS`). An unset, empty or unrecognized variable is
/// skipped with a warning — the 1.21.1 default is the only silent choice.
pub fn running_save_version() -> SaveVersionHeader {
    for var in ["MEGU_TARGET_VERSION", "MEGU_MC_VERSION"] {
        let Ok(name) = std::env::var(var) else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        match SaveVersionHeader::for_mc_version(name) {
            Some(header) if SAVE_TARGET_VERSIONS.contains(&name) => return header,
            _ => eprintln!(
                "[save] {var}=`{name}` is not a supported target (1.21.1 or 26.3); ignoring"
            ),
        }
    }
    SaveVersionHeader::v1_21_1()
}

/// The record new snapshots carry: `Some` when the running target is not the
/// native 1.21.1 schema, else `None`. Like every other additive footer here, a
/// record that would only restate the native defaults is never emitted — a
/// 1.21.1 save keeps the exact pre-header byte layout and its loader infers
/// the same values instead.
pub fn save_version_header() -> Option<SaveVersionHeader> {
    let running = running_save_version();
    (running != SaveVersionHeader::v1_21_1()).then_some(running)
}

/// How a snapshot's DataVersion relates to this build's save schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveVersionCompat {
    /// Same DataVersion as the running build.
    Exact,
    /// The file predates the running schema; the migration lanes own the
    /// upgrade. `delta` is how many DataVersions behind the file is.
    OlderUpgradeable { delta: i32 },
    /// The file names a DataVersion newer than this build knows — reported so
    /// a downgrade can never pass for a native save and silently drop content.
    NewerUnknown { file_dv: i32, running_dv: i32 },
}

pub fn classify_save_v2_version(
    header: &SaveVersionHeader,
    running_data_version: i32,
) -> SaveVersionCompat {
    let file_dv = header.data_version;
    match file_dv.cmp(&running_data_version) {
        std::cmp::Ordering::Equal => SaveVersionCompat::Exact,
        std::cmp::Ordering::Less => SaveVersionCompat::OlderUpgradeable {
            delta: running_data_version - file_dv,
        },
        std::cmp::Ordering::Greater => SaveVersionCompat::NewerUnknown {
            file_dv,
            running_dv: running_data_version,
        },
    }
}

/// `[schema u8][varint name len][name utf8][data_version i32][protocol i32]`,
/// framed `[body][body size u64][VER1]` like the other save-state footers.
pub fn append_save_version_footer(out: &mut Vec<u8>, header: &SaveVersionHeader) {
    let start = out.len();
    out.push(1); // VER1 schema version
    megu_core::varint::write_varlong_i64(header.mc_version.len() as i64, out);
    out.extend_from_slice(header.mc_version.as_bytes());
    save_numbers!(out, header.data_version, header.protocol_version);
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(SAVE_VERSION_MAGIC);
}

/// Peel just the seed trailer, leaving any VER1 record in place for a caller
/// that reads it. `read_world_seed_footer` is the full strip every existing
/// caller expects.
pub fn strip_world_seed_footer(payload: &[u8]) -> Result<(&[u8], Option<u64>), &'static str> {
    if !payload.ends_with(WORLD_SEED_MAGIC) {
        return Ok((payload, None));
    }
    let end = payload
        .len()
        .checked_sub(12)
        .ok_or("truncated world seed footer")?;
    let seed = u64::from_be_bytes(
        payload[end..end + 8]
            .try_into()
            .map_err(|_| "truncated world seed footer")?,
    );
    Ok((&payload[..end], Some(seed)))
}

/// The VER1 record in `payload`, if present. The record sits just beneath the
/// seed trailer, so the trailer is lifted to reach it — this only reads, it
/// does not shorten `payload` for the caller: `read_world_seed_footer` is the
/// strip that hides VER1 exactly like a pre-header save does.
pub fn read_save_version_header(
    payload: &[u8],
) -> Result<Option<SaveVersionHeader>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (_, body) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = CodecReader(body);
    if input.byte()? != 1 {
        return Err("unsupported save version header");
    }
    let name_len =
        usize::try_from(input.varint()?).map_err(|_| "invalid save version name")?;
    let mc_version = std::str::from_utf8(input.bytes(name_len)?)
        .map_err(|_| "invalid save version name")?
        .to_owned();
    let data_version = i32::from_be_bytes(input.take()?);
    let protocol_version = i32::from_be_bytes(input.take()?);
    if !input.0.is_empty() {
        return Err("trailing bytes in save version header");
    }
    Ok(Some(SaveVersionHeader {
        mc_version,
        data_version,
        protocol_version,
        inferred_legacy_header: false,
    }))
}

// ---------- world border record ----------
//
// The static world-border settings a snapshot carries alongside VER1: the
// vanilla `level.dat` `Border*` fields minus the in-flight lerp, which BRD1
// keeps owning. Written as a WBD1 footer beneath SED1 — `read_world_seed_footer`
// peels all three records — and emitted only when the live border differs from
// the vanilla defaults, so a default save keeps the exact pre-record layout.

pub const WORLD_BORDER_MAGIC: &[u8; 4] = b"WBD1";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBorderSave {
    pub center_x: f64,
    pub center_z: f64,
    pub diameter: f64,
    pub damage_per_block: f64,
    pub damage_safe_zone: f64,
    pub warning_blocks: i32,
    pub warning_time: i32,
}

/// `[schema u8][center_x f64][center_z f64][diameter f64][damage f64]
/// [safe zone f64][warning blocks i32][warning time i32]`, framed
/// `[body][body size u64][WBD1]` like the other save-state footers.
pub fn append_world_border_footer(out: &mut Vec<u8>, border: &WorldBorderSave) {
    let start = out.len();
    out.push(1); // WBD1 schema version
    save_numbers!(
        out,
        border.center_x,
        border.center_z,
        border.diameter,
        border.damage_per_block,
        border.damage_safe_zone,
        border.warning_blocks,
        border.warning_time
    );
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(WORLD_BORDER_MAGIC);
}

/// The WBD1 record in `payload`, if present. The record sits just beneath the
/// WCF1 record, which sits beneath VER1, which itself sits beneath the seed
/// trailer; this only reads — `read_world_seed_footer` is the strip that hides
/// WBD1 exactly like a pre-record save does.
pub fn read_world_border_footer(
    payload: &[u8],
) -> Result<Option<WorldBorderSave>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let (_, body) = split_save_footer(payload, WORLD_BORDER_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = CodecReader(body);
    if input.byte()? != 1 {
        return Err("unsupported world border footer");
    }
    let border = WorldBorderSave {
        center_x: input.f64()?,
        center_z: input.f64()?,
        diameter: input.f64()?,
        damage_per_block: input.f64()?,
        damage_safe_zone: input.f64()?,
        warning_blocks: i32::from_be_bytes(input.take()?),
        warning_time: i32::from_be_bytes(input.take()?),
    };
    if !input.0.is_empty() {
        return Err("trailing bytes in world border footer");
    }
    Ok(Some(border))
}

// ---------- world config record ----------
//
// The `level.dat` world settings that are neither a live gameplay counter nor a
// gamerule: `hardcore`, `DifficultyLocked`, `allowCommands` and `Difficulty`.
// Vanilla keeps them in level.dat, so a server hosting a vanilla world must
// write the same values back — exporting a fresh world's constants instead
// silently demotes a hardcore world to a normal one with cheats on, and
// dropping `Difficulty` silently re-resolves it from the host's
// `difficulty=` on the next boot. Written as a schema-2 WCF1 footer above
// WBD1 on every save; schema-1 records (no difficulty byte) still read.

pub const WORLD_CONFIG_MAGIC: &[u8; 4] = b"WCF1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldConfigSave {
    pub hardcore: bool,
    pub difficulty_locked: bool,
    pub allow_commands: bool,
    /// Vanilla `level.dat` `Difficulty`: travels with the world, so a
    /// `/difficulty` change survives restarts and the value follows the world
    /// to whatever host opens it. `None` only for schema-1 records written
    /// before difficulty was persisted — those fall back to the boot-time
    /// `difficulty=` resolution, the best a legacy save can do.
    pub difficulty: Option<u8>,
}

/// The values a world that never imported a `level.dat` carried before the
/// record existed: normal flags and no persisted difficulty.
pub const WORLD_CONFIG_SAVE_DEFAULT: WorldConfigSave = WorldConfigSave {
    hardcore: false,
    difficulty_locked: false,
    allow_commands: true,
    difficulty: None,
};

/// Schema 2: `[schema u8][hardcore u8][difficulty locked u8][allow commands u8][difficulty u8]`,
/// framed `[body][body size u64][WCF1]` like the other save-state footers.
/// Schema 1 lacked the difficulty byte.
pub fn append_world_config_footer(out: &mut Vec<u8>, config: &WorldConfigSave) {
    let start = out.len();
    out.push(2); // WCF1 schema version
    out.push(u8::from(config.hardcore));
    out.push(u8::from(config.difficulty_locked));
    out.push(u8::from(config.allow_commands));
    out.push(config.difficulty.unwrap_or(1).min(3));
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(WORLD_CONFIG_MAGIC);
}

/// The WCF1 record in `payload`, if present. The record sits just beneath the
/// VER1 record, which itself sits beneath the seed trailer; this only reads —
/// `read_world_seed_footer` is the strip that hides WCF1 exactly like a
/// pre-record save does.
pub fn read_world_config_footer(
    payload: &[u8],
) -> Result<Option<WorldConfigSave>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (_, body) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = CodecReader(body);
    let schema = input.byte()?;
    if schema != 1 && schema != 2 {
        return Err("unsupported world config footer");
    }
    // Vanilla writes each field as a 0/1 byte; anything else is a corrupt
    // record rather than a truthy flag.
    let flag = |raw: u8| -> Result<bool, &'static str> {
        match raw {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid world config footer flag"),
        }
    };
    let hardcore = flag(input.byte()?)?;
    let difficulty_locked = flag(input.byte()?)?;
    let allow_commands = flag(input.byte()?)?;
    let difficulty = if schema == 2 {
        let raw = input.byte()?;
        if raw > 3 {
            return Err("invalid world config footer difficulty");
        }
        Some(raw)
    } else {
        None
    };
    if !input.0.is_empty() {
        return Err("trailing bytes in world config footer");
    }
    Ok(Some(WorldConfigSave {
        hardcore,
        difficulty_locked,
        allow_commands,
        difficulty,
    }))
}

// ---------- world generator record ----------
//
// The overworld world preset — vanilla level.dat's `WorldGenSettings` generator
// choice (`level-type`/`generator-settings`, or an imported world's persisted
// settings): flat layers, the fixed biome source, the debug generator and
// non-default noise settings all persist here so a restart regenerates the
// same world. The body is produced by `worldgen::overworld_save_record`;
// worldgen owns the semantics and this footer only frames them. WGS1 tucks
// beneath WBD1 — appended before it, so it sits deeper in the tail — and is
// emitted only for a non-default preset, keeping a normal save's tail
// byte-for-byte the pre-record layout.

pub const WORLDGEN_MAGIC: &[u8; 4] = b"WGS1";

/// `[schema u8][worldgen record]`, framed `[body][body size u64][WGS1]` like
/// the other save-state footers.
pub fn append_worldgen_footer(out: &mut Vec<u8>, record: &[u8]) {
    let start = out.len();
    out.push(1); // WGS1 schema version
    out.extend_from_slice(record);
    let size = (out.len() - start) as u64;
    save_numbers!(out, size);
    out.extend_from_slice(WORLDGEN_MAGIC);
}

/// The WGS1 record body in `payload`, if present — the worldgen-owned bytes
/// after the schema byte. Sits beneath WBD1/WCF1/VER1 and the seed trailer.
pub fn read_worldgen_footer(payload: &[u8]) -> Result<Option<&[u8]>, &'static str> {
    let (payload, _) = strip_world_seed_footer(payload)?;
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_BORDER_MAGIC)?;
    let (_, body) = split_save_footer(payload, WORLDGEN_MAGIC)?;
    let Some(body) = body else { return Ok(None) };
    let mut input = CodecReader(body);
    if input.byte()? != 1 {
        return Err("unsupported world generator footer");
    }
    // Everything after the schema byte is the worldgen-owned record; its own
    // decoder validates the shape.
    Ok(Some(input.0))
}

// ---------- world seed trailer ----------

pub const WORLD_SEED_MAGIC: &[u8; 4] = b"SED1";

pub fn append_world_seed_footer(out: &mut Vec<u8>, seed: u64) {
    out.extend_from_slice(&seed.to_be_bytes());
    out.extend_from_slice(WORLD_SEED_MAGIC);
}

pub fn read_world_seed_footer(payload: &[u8]) -> Result<(&[u8], Option<u64>), &'static str> {
    let (payload, seed) = strip_world_seed_footer(payload)?;
    // The VER1 record rides just beneath the seed trailer, WCF1 beneath VER1,
    // WBD1 beneath WCF1 and WGS1 beneath WBD1: peel all four too, so callers
    // that strip the tail by hand see the same boundary a pre-record save had.
    let (payload, _) = split_save_footer(payload, SAVE_VERSION_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_CONFIG_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLD_BORDER_MAGIC)?;
    let (payload, _) = split_save_footer(payload, WORLDGEN_MAGIC)?;
    Ok((payload, seed))
}

// ---------- drop-owner records (DRO1) ----------

pub const DROP_OWNERS_FOOTER_LEN: usize = 12;
pub const DROP_OWNERS_MAGIC: &[u8; 4] = b"DRO1";
/// `(index, target owner, thrower)` as written: the `u32` is the drop's
/// position in the entity record order.
pub type DropOwnerRecord = (u32, Option<[u8; 16]>, Option<[u8; 16]>);
/// The same record with the index widened to `usize` on the read path.
pub type DropOwnerIndex = (usize, Option<[u8; 16]>, Option<[u8; 16]>);

pub fn append_drop_owners_footer(out: &mut Vec<u8>, owners: &[DropOwnerRecord]) {
    let start = out.len();
    out.extend_from_slice(&(owners.len() as u32).to_be_bytes());
    for &(idx, target, thrower) in owners {
        out.extend_from_slice(&idx.to_be_bytes());
        let flags = u8::from(target.is_some()) | (u8::from(thrower.is_some()) << 1);
        out.push(flags);
        if let Some(t) = target {
            out.extend_from_slice(&t);
        }
        if let Some(th) = thrower {
            out.extend_from_slice(&th);
        }
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(DROP_OWNERS_MAGIC);
}

pub fn read_drop_owners_footer(
    payload: &[u8],
) -> Result<(&[u8], Vec<DropOwnerIndex>), &'static str> {
    if !payload.ends_with(DROP_OWNERS_MAGIC) {
        return Ok((payload, Vec::new()));
    }
    let end = payload
        .len()
        .checked_sub(DROP_OWNERS_FOOTER_LEN)
        .ok_or("truncated drop owners footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid drop owners size")?;
    if size == 0 {
        return Err("invalid drop owners size");
    }
    let start = end.checked_sub(size).ok_or("invalid drop owners size")?;
    let mut input = &payload[start..end];
    if input.len() < 4 {
        return Err("truncated drop owners count");
    }
    let count = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
    input = &input[4..];
    if count > input.len() / 5 {
        return Err("invalid drop owners count");
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if input.len() < 5 {
            return Err("truncated drop owner entry");
        }
        let idx = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
        let flags = input[4];
        input = &input[5..];
        if flags == 0 || (flags & !0b11) != 0 {
            return Err("invalid drop owner flags");
        }
        let target = if flags & 1 != 0 {
            if input.len() < 16 {
                return Err("truncated drop target uuid");
            }
            let u: [u8; 16] = input[..16].try_into().unwrap_or_default();
            input = &input[16..];
            Some(u)
        } else {
            None
        };
        let thrower = if flags & 2 != 0 {
            if input.len() < 16 {
                return Err("truncated drop thrower uuid");
            }
            let u: [u8; 16] = input[..16].try_into().unwrap_or_default();
            input = &input[16..];
            Some(u)
        } else {
            None
        };
        out.push((idx, target, thrower));
    }
    if !input.is_empty() {
        return Err("invalid drop owners tail");
    }
    Ok((&payload[..start], out))
}

// ---------- xp orb model records (XPO1) ----------

pub const XP_ORB_MODEL_FOOTER_LEN: usize = 12;
pub const XP_ORB_MODEL_MAGIC: &[u8; 4] = b"XPO1";

/// `XPO1`: the `ExperienceOrb` fields the 34-byte orb row cannot carry —
/// `Value`, `Count` and `Health` — one record per orb that needs them. A world
/// with no merges writes no footer, so its bytes stay what they always were,
/// and a save without the footer loads every orb as one unit of its value.
pub fn append_xp_orb_model_footer(out: &mut Vec<u8>, records: &[(i32, i32, i32, i32)]) {
    let start = out.len();
    out.extend_from_slice(&(records.len() as u32).to_be_bytes());
    for &(eid, value, count, health) in records {
        out.extend_from_slice(&eid.to_be_bytes());
        out.extend_from_slice(&value.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&health.to_be_bytes());
    }
    let size = (out.len() - start) as u64;
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(XP_ORB_MODEL_MAGIC);
}

pub fn read_xp_orb_model_footer(
    payload: &[u8],
) -> Result<(&[u8], Vec<(i32, i32, i32, i32)>), &'static str> {
    if !payload.ends_with(XP_ORB_MODEL_MAGIC) {
        return Ok((payload, Vec::new()));
    }
    let end = payload
        .len()
        .checked_sub(XP_ORB_MODEL_FOOTER_LEN)
        .ok_or("truncated xp orb model footer")?;
    let size = usize::try_from(u64::from_be_bytes(
        payload[end..end + 8].try_into().unwrap_or_default(),
    ))
    .map_err(|_| "invalid xp orb model size")?;
    if size == 0 {
        return Err("invalid xp orb model size");
    }
    let start = end.checked_sub(size).ok_or("invalid xp orb model size")?;
    let mut input = &payload[start..end];
    if input.len() < 4 {
        return Err("truncated xp orb model count");
    }
    let count = u32::from_be_bytes(input[..4].try_into().unwrap_or_default()) as usize;
    input = &input[4..];
    if count > input.len() / 16 {
        return Err("invalid xp orb model count");
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if input.len() < 16 {
            return Err("truncated xp orb model entry");
        }
        let eid = i32::from_be_bytes(input[0..4].try_into().unwrap_or_default());
        let value = i32::from_be_bytes(input[4..8].try_into().unwrap_or_default());
        let held = i32::from_be_bytes(input[8..12].try_into().unwrap_or_default());
        let health = i32::from_be_bytes(input[12..16].try_into().unwrap_or_default());
        input = &input[16..];
        if value <= 0 || held <= 0 || health <= 0 {
            return Err("invalid xp orb model row");
        }
        out.push((eid, value, held, health));
    }
    if !input.is_empty() {
        return Err("invalid xp orb model tail");
    }
    Ok((&payload[..start], out))
}
