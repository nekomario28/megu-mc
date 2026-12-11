//! Datapack archive reader, `pack.mcmeta` rules (`filter.block` + `overlays`),
//! and pack-repository enable/order state.
//!
//! Leaf module below both `worldgen` and `main` (depends only on `crate::json`),
//! so terrain/dimension generation reads datapack sources and pack rules without
//! reaching upward into root `main` bindings.

use crate::json::{jparse, J};
use std::collections::HashSet;
use std::io::Read;
use std::sync::{Mutex, OnceLock};

pub(crate) const ZIP_MAX_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const ZIP_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
const ZIP_MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const ZIP_MAX_ENTRIES: usize = 4096;

fn zip_u16(bytes: &[u8], offset: usize) -> usize {
    let mut out = [0u8; 2];
    out.copy_from_slice(&bytes[offset..offset + 2]);
    u16::from_le_bytes(out) as usize
}

pub(crate) fn zip_u32(bytes: &[u8], offset: usize) -> usize {
    let mut out = [0u8; 4];
    out.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(out) as usize
}

// ZIP32, single disk. Validate the entire archive before exposing any resources.
pub(crate) fn zip_datapack_entries(bytes: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let end = bytes.len().checked_sub(22)?;
    let eocd = (end.saturating_sub(u16::MAX as usize)..=end)
        .rev()
        .find(|&pos| {
            bytes[pos..].starts_with(b"PK\x05\x06") && zip_u16(bytes, pos + 20) == end - pos
        })?;
    let footer = &bytes[eocd..];
    let count = zip_u16(footer, 10);
    let central_start = zip_u32(footer, 16);
    let mut central = bytes.get(central_start..eocd)?;
    if zip_u32(footer, 4) != 0
        || zip_u16(footer, 8) != count
        || count > ZIP_MAX_ENTRIES
        || zip_u32(footer, 12) != central.len()
    {
        return None;
    }

    let mut total = 0;
    let mut records = Vec::with_capacity(count);
    let mut ranges = Vec::with_capacity(count);
    let mut paths = HashSet::with_capacity(count);
    for _ in 0..count {
        let record = central.get(..46)?;
        if !record.starts_with(b"PK\x01\x02") || zip_u16(record, 34) != 0 {
            return None;
        }
        let flags = zip_u16(record, 8);
        let method = zip_u16(record, 10);
        let crc = zip_u32(record, 16);
        let compressed = zip_u32(record, 20);
        let size = zip_u32(record, 24);
        let name_end = 46 + zip_u16(record, 28);
        let name = central.get(46..name_end)?;
        central = central.get(name_end + zip_u16(record, 30) + zip_u16(record, 32)..)?;
        if !matches!(method, 0 | 8)
            || flags & !(0x0808 | if method == 8 { 6 } else { 0 }) != 0
            || size > ZIP_MAX_ENTRY_BYTES
            || size > ZIP_MAX_TOTAL_BYTES - total
        {
            return None;
        }
        total += size;

        let path = std::str::from_utf8(name).ok()?.replace('\\', "/");
        let plain_path = path.strip_suffix('/').unwrap_or(&path);
        let directory = plain_path.len() != path.len();
        if plain_path.contains(['\0', ':'])
            || plain_path
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
            || !paths.insert(plain_path.to_owned())
            || (directory && size != 0)
        {
            return None;
        }

        let offset = zip_u32(record, 42);
        let local = bytes.get(offset..central_start)?;
        let header = local.get(..30)?;
        let local_name_end = 30 + zip_u16(header, 26);
        let data_start = local_name_end + zip_u16(header, 28);
        if !header.starts_with(b"PK\x03\x04")
            || zip_u16(header, 6) != flags
            || zip_u16(header, 8) != method
            || local.get(30..local_name_end)? != name
        {
            return None;
        }
        let descriptor = flags & 8 != 0;
        for (field, value) in [(14, crc), (18, compressed), (22, size)] {
            let local_value = zip_u32(header, field);
            if local_value != value && !(descriptor && local_value == 0) {
                return None;
            }
        }
        let data = local.get(data_start..)?.get(..compressed)?;
        let mut record_end = offset + data_start + compressed;
        if descriptor {
            let tail = bytes.get(record_end..central_start)?;
            let matches = |fields: &[u8]| {
                fields.len() >= 12
                    && zip_u32(fields, 0) == crc
                    && zip_u32(fields, 4) == compressed
                    && zip_u32(fields, 8) == size
            };
            record_end += if tail.strip_prefix(b"PK\x07\x08").is_some_and(matches) {
                16
            } else if matches(tail) {
                12
            } else {
                return None;
            };
        }
        ranges.push((offset, record_end));
        records.push((path, directory, method, crc, size, data));
    }
    ranges.sort_unstable();
    let mut next = 0;
    for (start, end) in ranges {
        if start != next {
            return None;
        }
        next = end;
    }
    if next != central_start || !central.is_empty() {
        return None;
    }

    let mut entries = Vec::with_capacity(count);
    for (path, directory, method, crc, size, data) in records {
        let body = if method == 0 {
            if data.len() != size {
                return None;
            }
            data.to_vec()
        } else {
            let mut decoder = flate2::read::DeflateDecoder::new(data);
            let mut body = Vec::new();
            (&mut decoder)
                .take(size as u64 + 1)
                .read_to_end(&mut body)
                .ok()?;
            if body.len() != size || decoder.total_in() != data.len() as u64 {
                return None;
            }
            body
        };
        let mut checksum = flate2::Crc::new();
        checksum.update(&body);
        if checksum.sum() as usize != crc {
            return None;
        }
        if !directory {
            entries.push((path, body));
        }
    }
    entries.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    Some(entries)
}

/// Every entry under `datapacks/` in precedence order: `vanilla` first (lowest
/// priority base pack), then the rest by name. Shared by both `worldgen` and
/// `block_registry` so neither depends on the other to enumerate packs.
pub(crate) fn pack_dirs() -> Vec<std::path::PathBuf> {
    let base = std::path::Path::new(DATAPACK_DIRECTORY);
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(base)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort_by_key(|p| {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        (name != "vanilla", name)
    });
    dirs
}

pub(crate) fn datapack_sources(base: &std::path::Path) -> Vec<(String, std::path::PathBuf, bool)> {
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        let path = entry.path();
        // Follow top-level pack symlinks (e.g. integrated singleplayer and E2E
        // worlds link `datapacks/vanilla` to the shared runtime datapack);
        // per-file symlink escapes *inside* a pack remain rejected by the
        // datapack tree digest walk.
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let zip = meta.is_file() && path.extension().is_some_and(|ext| ext == "zip");
        if zip
            || (meta.is_dir() && (path.join("pack.mcmeta").is_file() || path.join("data").is_dir()))
        {
            sources.push((name, path, zip));
        }
    }
    sources.sort_unstable_by(|(a, _, _), (b, _, _)| a.cmp(b));
    sources
}

/// Read-and-validate one `.zip` datapack archive with the bounded parser.
/// `None` is the fail-closed answer for oversized, truncated, traversal or
/// otherwise malformed archives.
pub(crate) fn zip_datapack_file_entries(path: &std::path::Path) -> Option<Vec<(String, Vec<u8>)>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(ZIP_MAX_BYTES as u64 + 1).read_to_end(&mut bytes)
        })
        .ok()
        .filter(|&len| len <= ZIP_MAX_BYTES)?;
    zip_datapack_entries(&bytes)
}

/// The 1.21.1 `PackType.SERVER_DATA` release the `pack.mcmeta` compatibility
/// check targets: scalar `pack_format` 48, `(major, minor)` `(48, 0)` —
/// matching `TargetVersion::V1_21_1.data_pack_format()` in megu-core.
pub(crate) const DATAPACK_TARGET_PACK_FORMAT: u32 = 48;
pub(crate) const DATAPACK_TARGET_PACK_FORMAT_TUPLE: (u32, u32) = (48, 0);

pub(crate) const DATAPACK_DIRECTORY: &str = "datapacks";

static DISABLED_DATAPACKS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

type VanillaJarDataProvider = fn(&str) -> Vec<(&'static str, &'static [u8])>;

static VANILLA_JAR_DATA_PROVIDER: OnceLock<VanillaJarDataProvider> = OnceLock::new();

pub(crate) fn register_vanilla_jar_data_provider(provider: VanillaJarDataProvider) {
    let _ = VANILLA_JAR_DATA_PROVIDER.set(provider);
}

pub(crate) fn vanilla_jar_data_files(prefix: &str) -> Vec<(&'static str, &'static [u8])> {
    VANILLA_JAR_DATA_PROVIDER
        .get()
        .map_or_else(Vec::new, |f| f(prefix))
}

pub(crate) fn disabled_datapacks() -> &'static Mutex<HashSet<String>> {
    DISABLED_DATAPACKS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// #165 — the explicit enabled-pack order vanilla keeps in its pack
/// repository: later packs apply over earlier ones, and `/datapack list
/// enabled` reports them in this sequence.
pub(crate) fn datapack_order() -> &'static Mutex<Vec<String>> {
    static ORDER: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    ORDER.get_or_init(|| Mutex::new(Vec::new()))
}

// ---------------------------------------------------------------------------
// Lane P5g / issue #194 — pack.mcmeta `pack_format` validation.
//
// `pack.pack_format` is the declared format (Vanilla 1.21.1 datapacks: 48).
// `pack.supported_formats` widens it into an inclusive range spelled three
// ways: scalar `48`, array `[41, 48]`, or object
// `{"min_inclusive": 41, "max_inclusive": 48}`. The 26.3 scheme replaces both
// with `pack.min_format` / `pack.max_format` `[major, minor]` tuples compared
// lexicographically. Anything unreadable or missing classifies `Invalid` —
// fail closed, never panic.
// ---------------------------------------------------------------------------

/// `(major, minor)` datapack format version. A scalar `pack_format` reads as
/// `(v, 0)`; the 26.3 `min_format`/`max_format` arrays supply both halves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PackVersion(pub(crate) u32, pub(crate) u32);

/// Compatibility of a `pack.mcmeta` against the server's target format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PackFormatVerdict {
    Compatible,
    /// The newest format the pack accepts is below the target.
    TooOld { max_supported: PackVersion },
    /// The oldest format the pack accepts is above the target.
    TooNew { min_supported: PackVersion },
    /// Malformed or missing `pack` metadata — fail closed.
    Invalid,
}

/// Parsed `pack.mcmeta`: the format fields plus the `filter.block` and
/// `overlays` sections the resource layer applies.
pub(crate) struct PackMcmeta {
    pack_format: Option<u32>,
    /// Resolved inclusive `(min, max)` from `supported_formats`.
    supported: Option<(u32, u32)>,
    min_format: Option<PackVersion>,
    max_format: Option<PackVersion>,
    /// Vanilla `ResourceFilterSection.block`, in declaration order.
    pub(crate) filter: Vec<PackLocationPattern>,
    /// Vanilla `OverlayMetadataSection.entries`, in declaration order.
    pub(crate) overlays: Vec<PackOverlay>,
    /// `false` when the `pack` section is absent or a field was malformed.
    pub(crate) valid: bool,
}

/// One `filter.block` element — vanilla `ResourceLocationPattern` (`ayx`).
///
/// Both halves are Java `Pattern`s applied through `Pattern.asPredicate()`,
/// i.e. an **unanchored `Matcher.find`**, and an absent half is compiled to the
/// always-true predicate (`Optional.orElse(s -> true)`). Odd as it looks, the
/// namespace and path halves are matched independently: `ResourceFilterSection`
/// runs one `anyMatch` per side and ANDs the two answers, so the halves need
/// not come from the same rule. `filter_hides` owns that composition.
pub(crate) struct PackLocationPattern {
    /// `None` = the key is absent = vanilla's always-true predicate.
    namespace: Option<Vec<McInst>>,
    /// `None` = absent, as above.
    path: Option<Vec<McInst>>,
}

impl PackLocationPattern {
    /// Parse one element of the `block` list. `Err` names the defect, because
    /// vanilla decodes the whole list as `Codec.list` — one bad element drops
    /// the entire section — and a bounded-regex refusal must stay observable.
    pub(crate) fn parse(rule: &J) -> Result<PackLocationPattern, String> {
        if !matches!(rule, J::Obj(_)) {
            return Err("rule is not an object".to_owned());
        }
        let side = |key: &str| -> Result<Option<Vec<McInst>>, String> {
            let Some(value) = rule.get(key) else {
                return Ok(None);
            };
            let J::Str(pattern) = value else {
                return Err(format!("{key} is not a string"));
            };
            mc_re_compile(pattern)
                .map(Some)
                .ok_or_else(|| format!("{key} pattern '{pattern}' is {}", mc_re_reject_reason(pattern)))
        };
        Ok(PackLocationPattern {
            namespace: side("namespace")?,
            path: side("path")?,
        })
    }

    /// `Pattern.asPredicate()` on the namespace half.
    fn namespace_hit(&self, namespace: &str) -> bool {
        self.namespace
            .as_ref()
            .is_none_or(|prog| mc_re_prog_search(prog, namespace))
    }

    /// `Pattern.asPredicate()` on the path half.
    fn path_hit(&self, path: &str) -> bool {
        self.path
            .as_ref()
            .is_none_or(|prog| mc_re_prog_search(prog, path))
    }
}

/// Vanilla `ResourceFilterSection` (`aud`): `isNamespaceFiltered(ns) &&
/// isPathFiltered(path)`, each an independent `anyMatch` over the rules.
fn filter_hides(filter: &[PackLocationPattern], namespace: &str, path: &str) -> bool {
    filter.iter().any(|rule| rule.namespace_hit(namespace))
        && filter.iter().any(|rule| rule.path_hit(path))
}

/// One `overlays.entries` element — vanilla `OverlayMetadataSection.OverlayEntry`.
pub(crate) struct PackOverlay {
    /// `formats` inclusive range, vanilla `InclusiveRange.codec(INT)`.
    formats: (u32, u32),
    /// Pack-relative directory whose `data/` tree stacks above the pack root.
    directory: String,
}

impl PackOverlay {
    /// Parse the whole top-level `overlays` section. `entries` is mandatory
    /// (`Codec.list(...).fieldOf("entries")`), and any defect rejects the
    /// section — vanilla fails the metadata decode rather than skipping one
    /// element, so a mostly-valid section is never half-applied.
    fn parse_section(section: &J) -> Result<Vec<PackOverlay>, String> {
        let entries = section
            .get("entries")
            .ok_or("overlays has no entries list")?
            .as_arr()
            .ok_or("overlays.entries is not a list")?;
        entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                PackOverlay::parse(entry).map_err(|why| format!("overlays.entries[{i}]: {why}"))
            })
            .collect()
    }

    fn parse(entry: &J) -> Result<PackOverlay, String> {
        if !matches!(entry, J::Obj(_)) {
            return Err("entry is not an object".to_owned());
        }
        let formats = pack_format_range(entry.get("formats").ok_or("no formats")?)?;
        let directory = match entry.get("directory") {
            Some(J::Str(directory)) => directory.clone(),
            Some(_) => return Err("directory is not a string".to_owned()),
            None => return Err("no directory".to_owned()),
        };
        pack_overlay_directory(&directory)?;
        Ok(PackOverlay { formats, directory })
    }

    /// Vanilla `OverlayEntry.isApplicable(int)` / `InclusiveRange.contains`.
    fn applies_to(&self, pack_format: u32) -> bool {
        self.formats.0 <= pack_format && pack_format <= self.formats.1
    }
}

/// `overlays.entries[].formats` — vanilla `InclusiveRange.codec(INT)`: a single
/// int (`[v, v]`), a two-element `[min, max]`, or `{min_inclusive,
/// max_inclusive}`. `InclusiveRange`'s constructor throws on `min > max`, so an
/// inverted range is rejected here too.
fn pack_format_range(j: &J) -> Result<(u32, u32), String> {
    let (lo, hi) = match j {
        J::Num(_) => {
            let v = pack_u32(j).ok_or("formats is not a non-negative integer")?;
            (v, v)
        }
        J::Arr(a) => {
            let [lo, hi] = a.as_slice() else {
                return Err(format!("formats array has {} elements, expected 2", a.len()));
            };
            (
                pack_u32(lo).ok_or("formats minimum is not a non-negative integer")?,
                pack_u32(hi).ok_or("formats maximum is not a non-negative integer")?,
            )
        }
        J::Obj(_) => (
            j.get("min_inclusive")
                .and_then(pack_u32)
                .ok_or("formats has no integer min_inclusive")?,
            j.get("max_inclusive")
                .and_then(pack_u32)
                .ok_or("formats has no integer max_inclusive")?,
        ),
        _ => return Err("formats is not an integer, a [min, max] array, or a range object".to_owned()),
    };
    if lo > hi {
        return Err(format!("formats range [{lo}, {hi}] is inverted"));
    }
    Ok((lo, hi))
}

/// Vanilla `OverlayMetadataSection.DIR_VALIDATOR` = `[-_a-zA-Z0-9.]+` applied
/// with `Matcher.matches()`, so the check is a full-string match.
///
/// Megu additionally refuses `.` and `..`: that character class admits them,
/// and a `..` directory would re-root the overlay above the pack itself. The
/// refusal is a deliberate divergence (vanilla would read such a pack); the
/// charset already excludes `/` and `\`, so no other traversal path exists.
fn pack_overlay_directory(directory: &str) -> Result<(), String> {
    if directory.is_empty() {
        return Err("directory is empty".to_owned());
    }
    if matches!(directory, "." | "..") {
        return Err(format!("directory '{directory}' escapes the pack root"));
    }
    if !directory
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "directory '{directory}' has characters outside [-_a-zA-Z0-9.]"
        ));
    }
    Ok(())
}

/// A non-negative integer JSON literal, or `None` for any other shape.
fn pack_u32(j: &J) -> Option<u32> {
    match j {
        J::Num(n) if n.fract() == 0.0 && *n >= 0.0 && *n <= u32::MAX as f64 => {
            Some(*n as u32)
        }
        _ => None,
    }
}

/// A `[major, minor]` tuple (26.3 `min_format`/`max_format`) or a bare scalar
/// read as `(v, 0)`. Arrays need at least two integer elements.
fn pack_version(j: &J) -> Option<PackVersion> {
    match j {
        J::Num(_) => pack_u32(j).map(|v| PackVersion(v, 0)),
        J::Arr(a) => {
            if a.len() < 2 {
                return None;
            }
            Some(PackVersion(pack_u32(&a[0])?, pack_u32(&a[1])?))
        }
        _ => None,
    }
}

/// `supported_formats`: scalar, `[min, ...]` array, or
/// `{min_inclusive, max_inclusive}` object. Returns `Err` on any other shape
/// so the caller can flag the metadata invalid.
fn pack_supported_range(j: &J) -> Result<(u32, u32), ()> {
    match j {
        J::Num(_) => pack_u32(j).map(|v| (v, v)).ok_or(()),
        J::Arr(a) => {
            if a.is_empty() {
                return Err(());
            }
            let mut lo = u32::MAX;
            let mut hi = 0u32;
            for v in a {
                let v = pack_u32(v).ok_or(())?;
                lo = lo.min(v);
                hi = hi.max(v);
            }
            Ok((lo, hi))
        }
        J::Obj(_) => {
            let lo = j.get("min_inclusive").and_then(pack_u32).ok_or(())?;
            let hi = j.get("max_inclusive").and_then(pack_u32).ok_or(())?;
            Ok((lo, hi))
        }
        _ => Err(()),
    }
}

impl PackMcmeta {
    /// Parse `pack.mcmeta` text. `Err` only when the input is not a JSON
    /// object at all; malformed `pack`/`filter` sections surface through
    /// `valid == false` instead of panicking.
    pub(crate) fn parse(json_str: &str) -> Result<PackMcmeta, String> {
        let j = jparse(json_str.as_bytes())
            .ok_or_else(|| "pack.mcmeta is not valid JSON".to_owned())?;
        if !matches!(j, J::Obj(_)) {
            return Err("pack.mcmeta root is not an object".to_owned());
        }
        let mut m = PackMcmeta {
            pack_format: None,
            supported: None,
            min_format: None,
            max_format: None,
            filter: Vec::new(),
            overlays: Vec::new(),
            valid: true,
        };
        let Some(pack) = j.get("pack") else {
            m.valid = false;
            return Ok(m);
        };
        m.pack_format = pack.get("pack_format").and_then(pack_u32);
        if pack.get("pack_format").is_some() && m.pack_format.is_none() {
            m.valid = false;
        }
        if let Some(s) = pack.get("supported_formats") {
            match pack_supported_range(s) {
                Ok(range) => m.supported = Some(range),
                Err(()) => m.valid = false,
            }
        }
        if let Some(v) = pack.get("min_format") {
            m.min_format = pack_version(v);
            if m.min_format.is_none() {
                m.valid = false;
            }
        }
        if let Some(v) = pack.get("max_format") {
            m.max_format = pack_version(v);
            if m.max_format.is_none() {
                m.valid = false;
            }
        }
        // `filter` is a top-level sibling of `pack`, not a child of it
        // (`ResourceFilterSection` is `MetadataSectionType.fromCodec("filter")`).
        // Its `block` list decodes as `Codec.list(ResourceLocationPattern)`, so
        // one bad element drops the whole section — and the metadata decode with
        // it, which is what `valid == false` records here.
        if let Some(section) = j.get("filter") {
            let block = section.get("block").ok_or(()).and_then(|b| b.as_arr().ok_or(()));
            match block {
                Ok(rules) => {
                    let mut parsed = Vec::with_capacity(rules.len());
                    let mut defect = None;
                    for (i, rule) in rules.iter().enumerate() {
                        match PackLocationPattern::parse(rule) {
                            Ok(pattern) => parsed.push(pattern),
                            Err(why) => {
                                defect = Some(format!("filter.block[{i}]: {why}"));
                                break;
                            }
                        }
                    }
                    match defect {
                        None => m.filter = parsed,
                        Some(why) => {
                            eprintln!("[spine] pack.mcmeta filter section dropped ({why})");
                            m.valid = false;
                        }
                    }
                }
                Err(()) => {
                    eprintln!("[spine] pack.mcmeta filter section dropped (no block list)");
                    m.valid = false;
                }
            }
        }
        // `overlays` is likewise a top-level sibling of `pack`.
        if let Some(section) = j.get("overlays") {
            match PackOverlay::parse_section(section) {
                Ok(entries) => m.overlays = entries,
                Err(why) => {
                    eprintln!("[spine] pack.mcmeta overlays section dropped ({why})");
                    m.valid = false;
                }
            }
        }
        Ok(m)
    }

    /// Vanilla `OverlayMetadataSection.overlaysForVersion(int)`: the overlay
    /// directories whose `formats` range contains `pack_format`, in declaration
    /// order. A reader applies them *last-declared first*, because
    /// `CompositePackResources` searches `reverse(overlays)` before the primary.
    fn overlay_dirs(&self, pack_format: u32) -> Vec<String> {
        self.overlays
            .iter()
            .filter(|overlay| overlay.applies_to(pack_format))
            .map(|overlay| overlay.directory.clone())
            .collect()
    }
}

/// The `filter.block` reading the pack fixtures assert on: `true` when
/// `namespace:path` is hidden, vanilla `ResourceFilterSection` semantics via
/// [`filter_hides`]. Test-only, so it lives with the fixtures.
#[cfg(test)]
mod pack_source_test_support {
    use super::*;

    impl PackMcmeta {
        pub(crate) fn blocks(&self, namespace: &str, path: &str) -> bool {
            filter_hides(&self.filter, namespace, path)
        }
    }
}

/// The two `pack.mcmeta` sections a pack reader applies while resolving a
/// resource: `filter.block` (hide rules) and the `overlays` directories that
/// stack above the pack root.
///
/// Vanilla owners: `ResourceFilterSection` hides an entry of *this* pack so the
/// next-lower pack answers, and `CompositePackResources` searches
/// `reverse(overlays) + primary` — so an overlay directory wins over the pack's
/// own `data/`, and the last declared overlay wins over the earlier ones.
/// `src/worldgen.rs`'s `WgPack` is the reader that consumes this; the
/// `dpc1_snapshot_of` pack loop is the intended second caller, which is why the
/// rules are parsed from the metadata body alone.
#[derive(Default)]
pub(crate) struct PackResourceRules {
    pub(crate) filter: Vec<PackLocationPattern>,
    /// Applicable directories in *declaration* order (walk them in reverse).
    overlays: Vec<String>,
}

impl PackResourceRules {
    /// Parse one pack's rules for `pack_format`. An absent body yields no
    /// rules; a body that is not JSON is reported and ignored, because the
    /// pack's own format verdict already reports it.
    pub(crate) fn for_data_pack(mcmeta: Option<&str>, pack_format: u32) -> Self {
        let Some(body) = mcmeta else {
            return Self::default();
        };
        let meta = match PackMcmeta::parse(body) {
            Ok(meta) => meta,
            Err(why) => {
                eprintln!("[spine] pack.mcmeta rules ignored: {why}");
                return Self::default();
            }
        };
        let overlays = meta.overlay_dirs(pack_format);
        Self {
            filter: meta.filter,
            overlays,
        }
    }

    /// Overlay directories to search before the pack root, last declared first.
    pub(crate) fn overlays(&self) -> &[String] {
        &self.overlays
    }

    /// `true` when this pack's `filter.block` hides the pack-relative entry
    /// `data/<namespace>/<path>.<ext>`. Vanilla filters on the pack-relative
    /// `ResourceLocation`, whose path drops the `data/` root and the extension.
    pub(crate) fn hides_data_path(&self, rel: &str) -> bool {
        if self.filter.is_empty() {
            return false;
        }
        let Some((namespace, path)) = rel
            .strip_prefix("data/")
            .and_then(|rest| rest.split_once('/'))
        else {
            return false;
        };
        let path = path.rsplit_once('.').map_or(path, |(stem, _)| stem);
        filter_hides(&self.filter, namespace, path)
    }
}

/// Validate `pack.mcmeta` JSON against the server's target format. The 26.3
/// tuple scheme wins when the pack declares it; otherwise the scalar
/// `pack_format`/`supported_formats` range is checked. `Err` reports input
/// that is not a JSON object; `Ok(Invalid)` is the fail-closed verdict for
/// malformed or missing pack metadata.
pub(crate) fn parse_and_check_pack_mcmeta(
    json_str: &str,
    target_pack_format: u32,
    target_tuple: (u32, u32),
) -> Result<PackFormatVerdict, String> {
    let m = PackMcmeta::parse(json_str)?;
    if !m.valid {
        return Ok(PackFormatVerdict::Invalid);
    }
    // The 26.3 tuple scheme wins when the pack declares it: both halves are
    // mandatory, so one alone is malformed. Otherwise the scalar range is
    // checked, where a bare `pack_format` is its own single-version range.
    let (target, min, max) = if m.min_format.is_some() || m.max_format.is_some() {
        let (Some(min), Some(max)) = (m.min_format, m.max_format) else {
            return Ok(PackFormatVerdict::Invalid);
        };
        (PackVersion(target_tuple.0, target_tuple.1), min, max)
    } else {
        let Some(pack_format) = m.pack_format else {
            return Ok(PackFormatVerdict::Invalid);
        };
        let (lo, hi) = m.supported.unwrap_or((pack_format, pack_format));
        (
            PackVersion(target_pack_format, 0),
            PackVersion(lo, 0),
            PackVersion(hi, 0),
        )
    };
    Ok(if target > max {
        PackFormatVerdict::TooOld { max_supported: max }
    } else if target < min {
        PackFormatVerdict::TooNew { min_supported: min }
    } else {
        PackFormatVerdict::Compatible
    })
}

// ---------------------------------------------------------------------------
// Bounded regex subset for `filter.block`. Vanilla compiles each rule's
// `namespace`/`path` strings as `java.util.regex.Pattern` and applies them
// through `Pattern.asPredicate()` — an **unanchored** `Matcher.find`, so a
// pattern hits anywhere inside the resource id. `^`/`$` still bind to the text
// ends. Supported: literals, `.`, `^`, `$`, `*`, `+`, `?`, `{m}`, `{m,}`,
// `{m,n}`, `(...)` groups, `|` alternation, `[...]` classes with ranges and `^`
// negation, `\d \D \w \W \s \S` escapes and escaped literals. Compilation and
// matching are linear — a malicious pack cannot hang the matcher. A pattern
// outside the subset is rejected *and logged* by `PackLocationPattern::parse`.
// ---------------------------------------------------------------------------

/// Thompson NFA instruction for the `filter.block` matcher.
enum McInst {
    Char(char),
    Any,
    Class {
        neg: bool,
        ranges: Vec<(char, char)>,
        /// bit 0 digit, bit 1 word, bit 2 space
        predef: u8,
    },
    /// Zero-width assertion: `true` = `^`, `false` = `$`.
    Assert(bool),
    Split(usize, usize),
    Jmp(usize),
    Match,
}

#[derive(Clone)]
enum McRe {
    Lit(char),
    Any,
    Class {
        neg: bool,
        ranges: Vec<(char, char)>,
        predef: u8,
    },
    Start,
    End,
    Cat(Vec<McRe>),
    Alt(Vec<McRe>),
    Rep(Box<McRe>, u32, Option<u32>),
}

/// Bound on `{m,n}` expansion so a hostile `.{99999}` cannot blow up the
/// compiled program.
pub(crate) const MC_RE_MAX_REP: u32 = 64;
/// Bound on compiled program size (instructions) for the same reason.
const MC_RE_MAX_INSTS: usize = 4096;
const MC_RE_MAX_DEPTH: usize = 32;

struct McReParser<'a> {
    c: &'a [char],
    i: usize,
    depth: usize,
}

impl<'a> McReParser<'a> {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn alt(&mut self) -> Option<McRe> {
        let mut arms = vec![self.cat()?];
        while self.peek() == Some('|') {
            self.i += 1;
            arms.push(self.cat()?);
        }
        Some(if arms.len() == 1 {
            arms.swap_remove(0)
        } else {
            McRe::Alt(arms)
        })
    }

    fn cat(&mut self) -> Option<McRe> {
        let mut nodes = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            nodes.push(self.rep()?);
        }
        Some(if nodes.len() == 1 {
            nodes.swap_remove(0)
        } else {
            McRe::Cat(nodes)
        })
    }

    fn rep(&mut self) -> Option<McRe> {
        let atom = self.atom()?;
        let (lo, hi) = match self.peek() {
            Some('*') => {
                self.i += 1;
                (0, None)
            }
            Some('+') => {
                self.i += 1;
                (1, None)
            }
            Some('?') => {
                self.i += 1;
                (0, Some(1))
            }
            Some('{') => {
                self.i += 1;
                let mut lo = 0u32;
                let mut digits = 0;
                while let Some(c) = self.peek().filter(|c| c.is_ascii_digit()) {
                    self.i += 1;
                    digits += 1;
                    lo = lo.checked_mul(10)?.checked_add(c as u32 - '0' as u32)?;
                }
                if digits == 0 {
                    return None;
                }
                let hi = match self.peek() {
                    Some('}') => {
                        self.i += 1;
                        Some(lo)
                    }
                    Some(',') => {
                        self.i += 1;
                        if self.peek() == Some('}') {
                            self.i += 1;
                            None
                        } else {
                            let mut h = 0u32;
                            let mut hd = 0;
                            while let Some(c) =
                                self.peek().filter(|c| c.is_ascii_digit())
                            {
                                self.i += 1;
                                hd += 1;
                                h = h.checked_mul(10)?.checked_add(c as u32 - '0' as u32)?;
                            }
                            if hd == 0 || self.peek() != Some('}') {
                                return None;
                            }
                            self.i += 1;
                            Some(h)
                        }
                    }
                    _ => return None,
                };
                (lo, hi)
            }
            _ => return Some(atom),
        };
        // Greedy/reluctant `?` suffix is accepted and ignored — matching is
        // set-based so laziness cannot change the result.
        if self.peek() == Some('?') {
            self.i += 1;
        }
        if lo > MC_RE_MAX_REP || hi.is_some_and(|h| h > MC_RE_MAX_REP) {
            return None;
        }
        if hi.is_some_and(|h| h < lo) {
            return None;
        }
        Some(McRe::Rep(Box::new(atom), lo, hi))
    }

    fn class(&mut self) -> Option<McRe> {
        let mut neg = false;
        if self.peek() == Some('^') {
            neg = true;
            self.i += 1;
        }
        let mut ranges = Vec::new();
        let mut predef = 0u8;
        let mut first = true;
        loop {
            let c = self.peek()?;
            if c == ']' && !first {
                self.i += 1;
                return Some(McRe::Class { neg, ranges, predef });
            }
            first = false;
            self.i += 1;
            let lo = if c == '\\' {
                match self.class_escape()? {
                    McRe::Lit(c) => c,
                    McRe::Class {
                        neg: e_neg,
                        predef: e_predef,
                        ..
                    } => {
                        if e_neg {
                            // `\D` inside `[...]` has no clean union form; fail.
                            return None;
                        }
                        predef |= e_predef;
                        continue;
                    }
                    _ => return None,
                }
            } else {
                c
            };
            if self.peek() == Some('-')
                && self.c.get(self.i + 1).is_some_and(|&c| c != ']')
            {
                self.i += 1;
                let hc = self.peek()?;
                self.i += 1;
                let hi = if hc == '\\' {
                    match self.class_escape()? {
                        McRe::Lit(c) => c,
                        _ => return None,
                    }
                } else {
                    hc
                };
                if hi < lo {
                    return None;
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
    }

    /// `\x` at atom or class level: a predef class or an escaped literal.
    fn class_escape(&mut self) -> Option<McRe> {
        let c = self.peek()?;
        self.i += 1;
        Some(match c {
            'd' => McRe::Class {
                neg: false,
                ranges: Vec::new(),
                predef: 1,
            },
            'D' => McRe::Class {
                neg: true,
                ranges: Vec::new(),
                predef: 1,
            },
            'w' => McRe::Class {
                neg: false,
                ranges: Vec::new(),
                predef: 2,
            },
            'W' => McRe::Class {
                neg: true,
                ranges: Vec::new(),
                predef: 2,
            },
            's' => McRe::Class {
                neg: false,
                ranges: Vec::new(),
                predef: 4,
            },
            'S' => McRe::Class {
                neg: true,
                ranges: Vec::new(),
                predef: 4,
            },
            'n' => McRe::Lit('\n'),
            't' => McRe::Lit('\t'),
            'r' => McRe::Lit('\r'),
            other => McRe::Lit(other),
        })
    }

    fn atom(&mut self) -> Option<McRe> {
        let c = self.peek()?;
        self.i += 1;
        match c {
            '(' => {
                if self.depth >= MC_RE_MAX_DEPTH {
                    return None;
                }
                self.depth += 1;
                // `(?:...)` non-capturing group prefix is accepted silently.
                if self.peek() == Some('?') {
                    self.i += 1;
                    if self.peek() == Some(':') {
                        self.i += 1;
                    }
                }
                let n = self.alt();
                self.depth -= 1;
                let n = n?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.i += 1;
                Some(n)
            }
            '[' => self.class(),
            '.' => Some(McRe::Any),
            '^' => Some(McRe::Start),
            '$' => Some(McRe::End),
            '\\' => self.class_escape(),
            ')' | ']' | '}' => None,
            _ => Some(McRe::Lit(c)),
        }
    }
}

/// Append the NFA for `node` to `prog`.
fn mc_re_emit(node: &McRe, prog: &mut Vec<McInst>) -> Option<()> {
    if prog.len() > MC_RE_MAX_INSTS {
        return None;
    }
    match node {
        McRe::Lit(c) => prog.push(McInst::Char(*c)),
        McRe::Any => prog.push(McInst::Any),
        McRe::Class {
            neg,
            ranges,
            predef,
        } => prog.push(McInst::Class {
            neg: *neg,
            ranges: ranges.clone(),
            predef: *predef,
        }),
        McRe::Start => prog.push(McInst::Assert(true)),
        McRe::End => prog.push(McInst::Assert(false)),
        McRe::Cat(nodes) => {
            for n in nodes {
                mc_re_emit(n, prog)?;
            }
        }
        McRe::Alt(arms) => {
            for (idx, arm) in arms.iter().enumerate() {
                if idx + 1 == arms.len() {
                    mc_re_emit(arm, prog)?;
                } else {
                    let split = prog.len();
                    prog.push(McInst::Split(0, 0));
                    let body = prog.len();
                    mc_re_emit(arm, prog)?;
                    let jmp = prog.len();
                    prog.push(McInst::Jmp(0));
                    let next = prog.len();
                    prog[split] = McInst::Split(body, next);
                    prog[jmp] = McInst::Jmp(0); // patched after the last arm
                }
            }
            // Stitch each arm's Jmp to the join point (current end).
            let end = prog.len();
            for (idx, inst) in prog.iter_mut().enumerate().rev() {
                let _ = idx;
                if matches!(inst, McInst::Jmp(0)) {
                    *inst = McInst::Jmp(end);
                }
            }
        }
        McRe::Rep(node, lo, hi) => {
            for _ in 0..*lo {
                mc_re_emit(node, prog)?;
            }
            match hi {
                None => {
                    // `(node)*` tail: L: Split(body, end); body: node; Jmp L.
                    let split = prog.len();
                    prog.push(McInst::Split(0, 0));
                    let body = prog.len();
                    mc_re_emit(node, prog)?;
                    prog.push(McInst::Jmp(split));
                    let end = prog.len();
                    prog[split] = McInst::Split(body, end);
                }
                Some(hi) => {
                    // `(hi - lo)` optional copies, each `Split(body, end); body; end:`.
                    for _ in *lo..*hi {
                        let split = prog.len();
                        prog.push(McInst::Split(0, 0));
                        mc_re_emit(node, prog)?;
                        let end = prog.len();
                        prog[split] = McInst::Split(split + 1, end);
                    }
                }
            }
        }
    }
    Some(())
}

/// Compile a pattern into an NFA program; `None` on a malformed pattern.
fn mc_re_compile(pattern: &str) -> Option<Vec<McInst>> {
    if pattern.len() > MC_RE_MAX_INSTS {
        return None;
    }
    let chars: Vec<char> = pattern.chars().collect();
    let mut parser = McReParser {
        c: &chars,
        i: 0,
        depth: 0,
    };
    let ast = parser.alt()?;
    if parser.i != chars.len() {
        return None;
    }
    let mut prog = Vec::new();
    mc_re_emit(&ast, &mut prog)?;
    prog.push(McInst::Match);
    mc_re_program_valid(&prog).then_some(prog)
}

fn mc_re_program_valid(prog: &[McInst]) -> bool {
    !prog.is_empty()
        && matches!(prog.last(), Some(McInst::Match))
        && prog.iter().all(|inst| match inst {
            McInst::Char(c) => {
                let _ = c;
                true
            }
            McInst::Any | McInst::Match => true,
            McInst::Assert(start) => {
                let _ = start;
                true
            }
            McInst::Class {
                neg,
                ranges,
                predef,
            } => {
                let _ = neg;
                *predef <= 0b111 && ranges.iter().all(|(lo, hi)| lo <= hi)
            }
            McInst::Split(a, b) => *a < prog.len() && *b < prog.len(),
            McInst::Jmp(target) => *target < prog.len(),
        })
}

/// Why `mc_re_compile` refused a pattern. A `filter.block` rejection is a
/// fail-closed guard, so it has to say what it refused (AGENTS.md: no silent
/// approximate fallback); the message names the bound that is likelier here.
fn mc_re_reject_reason(pattern: &str) -> String {
    if pattern.len() > MC_RE_MAX_INSTS {
        format!("longer than MC_RE_MAX_INSTS ({MC_RE_MAX_INSTS} bytes)")
    } else {
        format!(
            "outside the bounded subset (unsupported syntax, or over \
             MC_RE_MAX_REP={MC_RE_MAX_REP}/MC_RE_MAX_INSTS={MC_RE_MAX_INSTS}/\
             MC_RE_MAX_DEPTH={MC_RE_MAX_DEPTH})"
        )
    }
}

fn mc_re_predef(predef: u8, c: char) -> bool {
    (predef & 1 != 0 && c.is_ascii_digit())
        || (predef & 2 != 0 && (c.is_ascii_alphanumeric() || c == '_'))
        || (predef & 4 != 0 && c.is_whitespace())
}

/// Epsilon-closure: mark every consuming state reachable from `pc` at text
/// position `pos`. `Assert` states consume nothing — they gate the path
/// through to `pc + 1`.
fn mc_re_add(prog: &[McInst], states: &mut [bool], pc: usize, pos: usize, len: usize) {
    let mut stack = vec![pc];
    while let Some(pc) = stack.pop() {
        match &prog[pc] {
            McInst::Split(a, b) => {
                stack.push(*a);
                stack.push(*b);
            }
            McInst::Jmp(t) => stack.push(*t),
            McInst::Assert(start) => {
                if (*start && pos == 0) || (!*start && pos == len) {
                    stack.push(pc + 1);
                }
            }
            _ => {
                if !states[pc] {
                    states[pc] = true;
                }
            }
        }
    }
}

/// `Pattern.asPredicate()` semantics — vanilla `Matcher.find`: `true` when the
/// pattern matches *anywhere* in `text`, so a fresh attempt is seeded at every
/// input offset. `^`/`$` stay anchored to the text ends because `Assert` is
/// position-gated. Linear in `text.len() * prog.len()`, like the anchored pass.
fn mc_re_prog_search(prog: &[McInst], text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let n = prog.len();
    let mut cur = vec![false; n];
    for pos in 0..=len {
        // A hit may start here; `Assert(^)` only survives at `pos == 0`.
        mc_re_add(prog, &mut cur, 0, pos, len);
        if cur[n - 1] {
            return true;
        }
        let Some(ch) = chars.get(pos) else {
            break;
        };
        let mut next = vec![false; n];
        for (pc, live) in cur.iter().enumerate() {
            if !*live {
                continue;
            }
            let hit = match &prog[pc] {
                McInst::Char(c) => *c == *ch,
                McInst::Any => true,
                McInst::Class {
                    neg,
                    ranges,
                    predef,
                } => {
                    let inner = mc_re_predef(*predef, *ch)
                        || ranges.iter().any(|(lo, hi)| *lo <= *ch && *ch <= *hi);
                    inner != *neg
                }
                _ => false,
            };
            if hit {
                mc_re_add(prog, &mut next, pc + 1, pos + 1, len);
            }
        }
        cur = next;
    }
    false
}

