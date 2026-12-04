// SPDX-License-Identifier: LGPL-3.0-or-later
//! Bounded, path-traversal-safe reader for vanilla client JARs and
//! resource-pack `.zip` files — the launcher `--gameDir` asset path.
//!
//! A client JAR (`<gameDir>/versions/<ver>/<ver>.jar`) is an ordinary ZIP
//! archive. This module walks its central directory, extracts only the
//! asset paths a [`ResourcePackLayer`] understands, and fails closed at
//! [`MAX_ARCHIVE_BYTES`] compressed input, [`MAX_ARCHIVE_ENTRIES`] entries,
//! [`MAX_UNPACKED_BYTES`] total output and [`MAX_ENTRY_BYTES`] per file —
//! far above any real 1.21.x client JAR, far below anything that can hold
//! the event loop hostage. Entry names are validated before use, Stored
//! and Deflate methods are supported, and encrypted/ZIP64/multi-disk
//! archives are rejected outright.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use megu_client_mesh::asset_pipeline::{animation_from_mcmeta, ResourcePackLayer};
use megu_client_mesh::atlas::SpriteAnimation;
use megu_client_mesh::atlas_definition::{
    resolve_atlas_document, AtlasAssetProvider, AtlasResolveReport, AtlasSprite,
};
use megu_client_mesh::png_decode;
use megu_core::hash::crc32_ieee;
use megu_core::zip_archive::{inflate_raw_rfc1951_with_consumed, ZipError};

use crate::world_facts;

/// Total on-disk bytes the archive itself may occupy.
pub const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// Central-directory entry count bound.
pub const MAX_ARCHIVE_ENTRIES: usize = 50_000;
/// Sum of uncompressed bytes the reader will materialize.
pub const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
/// Per-entry uncompressed cap (matches the asset pipeline's pack-file cap).
pub const MAX_ENTRY_BYTES: u64 = 8 * 1024 * 1024;
/// Cap the number of JARs and their aggregate materialized asset bytes.
pub const MAX_MOD_JARS: usize = 256;
pub const MAX_MOD_ASSET_BYTES: u64 = MAX_UNPACKED_BYTES;
/// Deepest Jar-in-Jar level scanned for assets: the outer `mods/*.jar` is
/// depth 0, its `META-INF/jarjar/*.jar` / `META-INF/jars/*.jar` children are
/// depth 1, and nesting inside those is followed once more (depth 2) before
/// any deeper `jarjar`/`jars` entries are ignored.
pub const MAX_JIJ_DEPTH: usize = 2;
/// Nested JARs opened per outer mod JAR.
pub const MAX_JIJ_JARS_PER_MOD: usize = 64;
/// Uncompressed byte cap for one nested JAR payload.
pub const MAX_JIJ_JAR_BYTES: u64 = 64 * 1024 * 1024;

/// Why a JAR/pack read failed — every variant is a fail-closed stop, never
/// a silent partial load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JarError {
    /// Filesystem or archive-size violation before parsing began.
    Io { reason: String },
    /// The ZIP structure is corrupt or inconsistent.
    Malformed { reason: String },
    /// A valid-but-unsupported feature (ZIP64, multi-disk, encryption,
    /// non-Stored/Deflate method).
    Unsupported { reason: String },
    /// An entry name fails the traversal rules.
    UnsafePath { path: String },
    /// A budget bound was exceeded.
    BudgetExceeded { reason: String },
}

impl fmt::Display for JarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { reason } => write!(f, "{reason}"),
            Self::Malformed { reason } => write!(f, "malformed archive: {reason}"),
            Self::Unsupported { reason } => write!(f, "unsupported archive feature: {reason}"),
            Self::UnsafePath { path } => write!(f, "archive entry path {path:?} is unsafe"),
            Self::BudgetExceeded { reason } => write!(f, "archive budget exceeded: {reason}"),
        }
    }
}

impl std::error::Error for JarError {}

/// What one archive read produced — load count plus every skip, so a
/// dropped entry can never look like a clean negative result.
#[derive(Clone, Debug, Default)]
pub struct JarReadReport {
    /// Central-directory entries inspected.
    pub entries_seen: usize,
    /// Entries selected, decompressed and handed to the layer builder.
    pub entries_loaded: usize,
    /// `(entry, reason)` for every selected entry that was rejected —
    /// path, size or decode failure.
    pub skipped: Vec<(String, String)>,
}

/// Per-JAR success/failure ledger for deterministic mod asset discovery.
#[derive(Debug, Default)]
pub struct ModJarLoadReport {
    pub loaded: Vec<PathBuf>,
    pub rejected: Vec<(PathBuf, JarError)>,
    pub entries_seen: usize,
    /// Formatted notes for nested Jar-in-Jar members that were skipped
    /// without failing the outer mod JAR (corrupt nested archive, depth cap,
    /// per-nested-JAR byte cap, ...).
    pub skipped: Vec<String>,
}

/// One decompressed archive member selected by the caller's filter.
#[derive(Clone, Debug)]
pub struct JarEntry {
    /// Archive-internal path (`assets/minecraft/textures/block/stone.png`).
    pub name: String,
    /// Uncompressed contents.
    pub bytes: Vec<u8>,
}

/// Entry-name validation shared by JAR and pack reads: no absolute paths,
/// no parent traversal, no backslash/drive-letter smuggling.
fn validate_entry_name(name: &str) -> Result<(), JarError> {
    let bad = || JarError::UnsafePath {
        path: name.to_owned(),
    };
    if name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
    {
        return Err(bad());
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(bad());
        }
    }
    Ok(())
}

/// Read selected entries from the top-level client JAR.
pub fn read_selected_entries(
    path: &Path,
    select: impl Fn(&str) -> bool,
) -> Result<(Vec<JarEntry>, JarReadReport), JarError> {
    AssetLayer::open(path, false, select)?.collect(MAX_UNPACKED_BYTES)
}

pub(crate) const MAX_PACK_LAYERS: usize = 64;
/// The input order is Vanilla's low-to-high order. Keep the top of a
/// stack that exceeds the admission limit.
pub(crate) fn prioritized_packs<T>(packs: &[T]) -> &[T] {
    &packs[packs.len().saturating_sub(MAX_PACK_LAYERS)..]
}

pub(crate) const MAX_DECODED_RGBA_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const MAX_VISUAL_ATLAS_DIM: u32 = 8192;

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

enum LayerSource<'a> {
    Archive {
        reader: Box<dyn ReadSeek + 'a>,
        archive_len: u64,
        members: BTreeMap<String, ZipMember>,
    },
    Directory(PathBuf),
}

/// Canonical asset names are independent of whether a pack is a directory,
/// a ZIP rooted at assets/, or a ZIP with one enclosing pack directory.
pub(crate) struct AssetLayer<'a> {
    source: LayerSource<'a>,
    names: Vec<String>,
    entries_seen: usize,
}

impl<'a> AssetLayer<'a> {
    pub(crate) fn open(
        path: &Path,
        pack: bool,
        select: impl Fn(&str) -> bool,
    ) -> Result<Self, JarError> {
        if pack && path.is_dir() {
            return Self::directory(path, select);
        }
        // Check the opened file in archive() before reading its index.
        if !std::fs::metadata(path).map_err(io_reason)?.is_file() {
            return Err(JarError::Malformed {
                reason: "not a regular archive file".into(),
            });
        }
        let file = File::open(path).map_err(io_reason)?;
        if !file.metadata().map_err(io_reason)?.is_file() {
            return Err(JarError::Malformed {
                reason: "not a regular archive file".into(),
            });
        }
        Self::archive(Box::new(file), pack, select)
    }

    pub(crate) fn from_bytes(
        bytes: &'a [u8],
        pack: bool,
        select: impl Fn(&str) -> bool,
    ) -> Result<Self, JarError> {
        Self::archive(Box::new(Cursor::new(bytes)), pack, select)
    }

    fn archive(
        mut reader: Box<dyn ReadSeek + 'a>,
        pack: bool,
        select: impl Fn(&str) -> bool,
    ) -> Result<Self, JarError> {
        let (archive_len, indexed) = index_zip(&mut reader, true)?;
        let entries_seen = indexed.len();
        let wrapper = if pack
            && !indexed
                .iter()
                .any(|m| m.name.starts_with("assets/") || m.name.starts_with("data/"))
        {
            indexed
                .iter()
                .filter_map(|m| {
                    let (root, rest) = m.name.split_once('/')?;
                    (rest.starts_with("assets/") || rest.starts_with("data/")).then_some(root)
                })
                .min()
                .unwrap_or("")
                .to_owned()
        } else {
            String::new()
        };
        let prefix = if wrapper.is_empty() {
            wrapper
        } else {
            format!("{wrapper}/")
        };
        let mut members = BTreeMap::new();
        for member in indexed {
            if let Some(name) = member
                .name
                .strip_prefix(&prefix)
                .filter(|name| select(name))
            {
                members.entry(name.to_owned()).or_insert(member);
            }
        }
        let names = members.keys().cloned().collect();
        Ok(Self {
            source: LayerSource::Archive {
                reader,
                archive_len,
                members,
            },
            names,
            entries_seen,
        })
    }

    fn directory(path: &Path, select: impl Fn(&str) -> bool) -> Result<Self, JarError> {
        let root = std::fs::canonicalize(path).map_err(io_reason)?;
        let mut names = Vec::new();
        let mut entries_seen = 0;
        let mut dirs = vec![(root.clone(), 0)];
        while let Some((dir, depth)) = dirs.pop() {
            for entry in std::fs::read_dir(dir).map_err(io_reason)? {
                let entry = entry.map_err(io_reason)?;
                entries_seen += 1;
                if entries_seen > MAX_ARCHIVE_ENTRIES {
                    return Err(JarError::BudgetExceeded {
                        reason: "directory entry limit exceeded".into(),
                    });
                }
                let ty = entry.file_type().map_err(io_reason)?;
                let path = entry.path();
                if ty.is_dir() && depth < 32 {
                    dirs.push((path, depth + 1));
                } else if ty.is_file() {
                    let name = path
                        .strip_prefix(&root)
                        .expect("directory walk stays under root");
                    let name = name
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/");
                    if validate_entry_name(&name).is_ok() && select(&name) {
                        names.push(name);
                    }
                }
            }
        }
        names.sort_unstable();
        Ok(Self {
            source: LayerSource::Directory(root),
            names,
            entries_seen,
        })
    }

    pub(crate) fn names(&self) -> &[String] {
        &self.names
    }

    pub(crate) fn read(&mut self, name: &str, cap: usize) -> Result<Vec<u8>, JarError> {
        match &mut self.source {
            LayerSource::Archive {
                reader,
                archive_len,
                members,
            } => {
                let member = members.get(name).ok_or_else(|| JarError::Malformed {
                    reason: format!("asset not indexed: {name}"),
                })?;
                read_zip_member(reader, *archive_len, member, cap as u64)
            }
            LayerSource::Directory(root) => {
                if self
                    .names
                    .binary_search_by(|key| key.as_str().cmp(name))
                    .is_err()
                {
                    return Err(JarError::Malformed {
                        reason: format!("asset not indexed: {name}"),
                    });
                }
                let path = root.join(name);
                if std::fs::canonicalize(&path).map_err(io_reason)? != path {
                    return Err(JarError::UnsafePath {
                        path: name.to_owned(),
                    });
                }
                read_bounded_file(&path, cap).map_err(io_reason)
            }
        }
    }

    pub(crate) fn collect(mut self, cap: u64) -> Result<(Vec<JarEntry>, JarReadReport), JarError> {
        let mut report = JarReadReport {
            entries_seen: self.entries_seen,
            ..JarReadReport::default()
        };
        let mut remaining = cap;
        let mut entries = Vec::new();
        for name in self.names.clone() {
            match self.read(&name, MAX_ENTRY_BYTES.min(remaining) as usize) {
                Ok(bytes) => {
                    remaining -= bytes.len() as u64;
                    entries.push(JarEntry { name, bytes });
                }
                Err(error) => report.skipped.push((name, error.to_string())),
            }
        }
        report.entries_loaded = entries.len();
        Ok((entries, report))
    }
}

pub(crate) fn read_bounded_file(path: &Path, cap: usize) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > cap as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds input limit or is not regular",
        ));
    }
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > cap as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds input limit or is not regular",
        ));
    }
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds input limit",
        ));
    }
    Ok(bytes)
}

pub(crate) fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..16)? != b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    (width != 0 && height != 0).then_some((width, height))
}

pub(crate) fn check_rgba_budget(width: u32, height: u32, remaining: usize) -> Result<(), String> {
    let size = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(height as usize))
        .and_then(|pixels| pixels.checked_mul(4));
    if size.is_some_and(|size| size <= remaining) {
        Ok(())
    } else {
        Err("decoded RGBA budget exceeded".into())
    }
}

pub(crate) fn check_png_budget(bytes: &[u8], remaining: usize) -> Result<(u32, u32), String> {
    let (width, height) = png_dimensions(bytes).ok_or("invalid PNG header")?;
    check_rgba_budget(width, height, remaining)?;
    Ok((width, height))
}

pub(crate) fn decode_asset_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = grayscale_palette(bytes).ok_or("invalid packed grayscale PNG")?;
    png_decode::decode_png_rgba(&bytes).map_err(|error| error.to_string())
}

/// Packed grayscale samples use the same scanlines as indexed PNG. Supply
/// the equivalent palette to the shared decoder, including optional tRNS.
fn grayscale_palette(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    let depth = *bytes.get(24)?;
    if !matches!(depth, 1 | 2 | 4) || bytes.get(25) != Some(&0) {
        return Some(Cow::Borrowed(bytes));
    }
    let ihdr = bytes.get(12..29)?;
    if crc32_ieee(ihdr).to_be_bytes() != bytes.get(29..33)? {
        return None;
    }
    let mut converted = bytes.get(..29)?.to_vec();
    converted[25] = 3;
    converted.extend(crc32_ieee(&converted[12..]).to_be_bytes());
    let write_chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        out.extend(crc32_ieee(&out[start..]).to_be_bytes());
    };
    let levels = 1u16 << depth;
    let palette: Vec<_> = (0..levels)
        .flat_map(|i| [(i * 255 / (levels - 1)) as u8; 3])
        .collect();
    write_chunk(&mut converted, b"PLTE", &palette);
    let mut rest = bytes.get(33..)?;
    while !rest.is_empty() {
        let length = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let chunk = rest.get(..length.checked_add(12)?)?;
        match chunk.get(4..8)? {
            b"tRNS" => {
                if length != 2 || crc32_ieee(&chunk[4..10]).to_be_bytes() != chunk[10..] {
                    return None;
                }
                let transparent = u16::from_be_bytes(chunk[8..10].try_into().ok()?);
                if transparent >= levels {
                    return None;
                }
                let alpha: Vec<_> = (0..levels)
                    .map(|i| if i == transparent { 0 } else { 255 })
                    .collect();
                write_chunk(&mut converted, b"tRNS", &alpha);
            }
            _ => converted.extend(chunk),
        }
        rest = &rest[chunk.len()..];
    }
    Some(Cow::Owned(converted))
}

pub(crate) fn validate_client_zip(file: &mut File) -> bool {
    let mut magic = [0; 4];
    file.read_exact(&mut magic).is_ok()
        && magic == b"PK\x03\x04"[..]
        && index_zip(file, true).is_ok_and(|(_, entries)| !entries.is_empty())
}

/// `assets/<ns>/<category>/<sub>` -> (`ns`, `category`, `sub`).
fn asset_subpath(name: &str) -> Option<(String, String, String)> {
    let rest = name.strip_prefix("assets/")?;
    let (ns, tail) = rest.split_once('/')?;
    let (category, sub) = tail.split_once('/')?;
    if ns.is_empty() || category.is_empty() || sub.is_empty() {
        return None;
    }
    Some((ns.to_owned(), category.to_owned(), sub.to_owned()))
}

fn valid_mod_namespace(ns: &str) -> bool {
    !ns.is_empty()
        && ns != "."
        && ns != ".."
        && ns
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn is_mod_asset(name: &str) -> bool {
    let Some((ns, category, sub)) = asset_subpath(name) else {
        return false;
    };
    if !valid_mod_namespace(&ns) {
        return false;
    }
    match category.as_str() {
        "blockstates" => sub.ends_with(".json"),
        "models" => {
            (sub.starts_with("block/") || sub.starts_with("item/")) && sub.ends_with(".json")
        }
        "textures" => {
            (sub.starts_with("block/") || sub.starts_with("item/"))
                && (sub.ends_with(".png") || sub.ends_with(".png.mcmeta"))
        }
        "lang" => sub.ends_with(".json"),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Recursive Jar-in-Jar extraction
//
// `LazyZipIndex` only opens archives from a `Path` and flattens one level of
// `META-INF/jarjar`/`META-INF/jars` nesting without keeping per-JAR
// provenance, so nested JARs could not be ordered or isolated. The reader
// below is the same bounded contract over any `Read + Seek` source — the
// outer `mods/*.jar` `File` at depth 0 and an in-memory `Cursor` for every
// nested JAR — reusing `megu_core::zip_archive`'s RFC 1951 inflater instead
// of duplicating DEFLATE. EOCD + Central Directory are streamed record by
// record (never the whole archive), every member name passes
// [`validate_entry_name`] fail-closed, ZIP64/multi-disk/encrypted archives
// are rejected, and nested JARs recurse only to [`MAX_JIJ_DEPTH`].
// ---------------------------------------------------------------------------

/// EOCD tail window: 22-byte record plus the maximum 65 535-byte comment.
const JIJ_EOCD_WINDOW: u64 = 65_557;
const JIJ_EOCD_MIN: usize = 22;
const JIJ_CDE_FIXED: usize = 46;
const JIJ_LFH_FIXED: usize = 30;
const JIJ_SIG_LFH: u32 = 0x0403_4b50;
const JIJ_SIG_CDE: u32 = 0x0201_4b50;
const JIJ_SIG_EOCD: u32 = 0x0605_4b50;
const JIJ_METHOD_STORED: u16 = 0;
const JIJ_METHOD_DEFLATE: u16 = 8;

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("fixed ZIP field"),
    )
}

fn zip64_extra(mut extra: &[u8]) -> Option<&[u8]> {
    while extra.len() >= 4 {
        let end = usize::from(u16_at(extra, 2)) + 4;
        let field = extra.get(4..end)?;
        if u16_at(extra, 0) == 1 {
            return Some(field);
        }
        extra = &extra[end..];
    }
    None
}

fn io_reason(err: std::io::Error) -> JarError {
    JarError::Io {
        reason: err.to_string(),
    }
}

fn read_at<R: Read + Seek>(reader: &mut R, offset: u64, buf: &mut [u8]) -> Result<(), JarError> {
    reader
        .seek(SeekFrom::Start(offset))
        .and_then(|_| reader.read_exact(buf))
        .map_err(io_reason)
}

/// One Central Directory member (directory records already dropped).
struct ZipMember {
    name: String,
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_offset: u64,
}

/// `META-INF/jarjar/*.jar` (NeoForge) or `META-INF/jars/*.jar` (Fabric),
/// case-insensitive like the loader's own convention. The prefix check is
/// length-exact so `jarjar/` can never alias `jars/`.
fn is_jar_in_jar_entry(name: &str) -> bool {
    const JAR_JAR: &str = "META-INF/jarjar/";
    const JARS: &str = "META-INF/jars/";
    if name.len() <= JAR_JAR.len()
        || !name
            .get(name.len() - 4..)
            .is_some_and(|s| s.eq_ignore_ascii_case(".jar"))
    {
        return false;
    }
    name.get(..JAR_JAR.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(JAR_JAR))
        || name
            .get(..JARS.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(JARS))
}

/// Locate the EOCD record in the assembled tail window: the record's
/// comment length must land exactly on the end of the archive.
fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < JIJ_EOCD_MIN {
        return None;
    }
    let mut pos = tail.len() - JIJ_EOCD_MIN;
    loop {
        if u32_at(tail, pos) == JIJ_SIG_EOCD
            && pos + JIJ_EOCD_MIN + u16_at(tail, pos + 20) as usize == tail.len()
        {
            return Some(pos);
        }
        if pos == 0 {
            return None;
        }
        pos -= 1;
    }
}

/// Index every file member of the ZIP stream behind `reader`: scan the EOCD
/// tail window, then stream the Central Directory record by record. Returns
/// the archive length and the validated member list. Fails closed on
/// traversal/unsafe names (whole archive, matching `LazyZipIndex`), ZIP64,
/// multi-disk, encryption, non-UTF-8 names and structural corruption.
fn index_zip<R: Read + Seek>(
    reader: &mut R,
    allow_zip64: bool,
) -> Result<(u64, Vec<ZipMember>), JarError> {
    let len = reader.seek(SeekFrom::End(0)).map_err(io_reason)?;
    if len > MAX_ARCHIVE_BYTES {
        return Err(JarError::BudgetExceeded {
            reason: format!("archive size {len} exceeds {MAX_ARCHIVE_BYTES}"),
        });
    }
    if len < JIJ_EOCD_MIN as u64 {
        return Err(JarError::Malformed {
            reason: "not a ZIP archive".to_owned(),
        });
    }
    let window = len.min(JIJ_EOCD_WINDOW);
    let mut tail = vec![0u8; window as usize];
    read_at(reader, len - window, &mut tail)?;
    let Some(eocd) = find_eocd(&tail) else {
        return Err(JarError::Malformed {
            reason: "no end-of-central-directory record".to_owned(),
        });
    };
    let rec = &tail[eocd..];
    if u16_at(rec, 4) != 0 || u16_at(rec, 6) != 0 || u16_at(rec, 8) != u16_at(rec, 10) {
        return Err(JarError::Unsupported {
            reason: "multi-disk archive".to_owned(),
        });
    }
    let central_record = len - window + eocd as u64;
    let mut total = u64::from(u16_at(rec, 10));
    let mut cd_size = u64::from(u32_at(rec, 12));
    let mut cd_offset = u64::from(u32_at(rec, 16));
    let mut cd_limit = central_record;
    if total == u64::from(u16::MAX)
        || cd_size == u64::from(u32::MAX)
        || cd_offset == u64::from(u32::MAX)
    {
        if !allow_zip64 {
            return Err(JarError::Unsupported {
                reason: "ZIP64 archive".into(),
            });
        }
        let locator_offset = central_record
            .checked_sub(20)
            .ok_or_else(|| JarError::Malformed {
                reason: "missing ZIP64 locator".into(),
            })?;
        let mut locator = [0; 20];
        read_at(reader, locator_offset, &mut locator)?;
        cd_limit = u64_at(&locator, 8);
        if u32_at(&locator, 0) != 0x0706_4b50
            || u32_at(&locator, 4) != 0
            || u32_at(&locator, 16) != 1
            || cd_limit > locator_offset.saturating_sub(56)
        {
            return Err(JarError::Malformed {
                reason: "invalid ZIP64 locator".into(),
            });
        }
        let mut zip64 = [0; 56];
        read_at(reader, cd_limit, &mut zip64)?;
        if u32_at(&zip64, 0) != 0x0606_4b50
            || u32_at(&zip64, 16) != 0
            || u32_at(&zip64, 20) != 0
            || u64_at(&zip64, 24) != u64_at(&zip64, 32)
            || u64_at(&zip64, 4) < 44
            || cd_limit
                .checked_add(12)
                .and_then(|end| end.checked_add(u64_at(&zip64, 4)))
                != Some(locator_offset)
        {
            return Err(JarError::Malformed {
                reason: "invalid ZIP64 central directory record".into(),
            });
        }
        total = u64_at(&zip64, 32);
        cd_size = u64_at(&zip64, 40);
        cd_offset = u64_at(&zip64, 48);
    }
    const MAX_CENTRAL_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;
    if cd_size > MAX_CENTRAL_DIRECTORY_BYTES {
        return Err(JarError::BudgetExceeded {
            reason: "central directory byte limit exceeded".into(),
        });
    }
    if total > MAX_ARCHIVE_ENTRIES as u64 {
        return Err(JarError::BudgetExceeded {
            reason: format!("archive has {total} entries (cap {MAX_ARCHIVE_ENTRIES})"),
        });
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= cd_limit)
        .ok_or_else(|| JarError::Malformed {
            reason: "central directory outside archive".to_owned(),
        })?;

    let mut members = Vec::with_capacity(total.min(256) as usize);
    let mut cursor = cd_offset;
    for _ in 0..total {
        if cursor + JIJ_CDE_FIXED as u64 > cd_end {
            return Err(JarError::Malformed {
                reason: "central directory truncated".to_owned(),
            });
        }
        let mut fixed = [0u8; JIJ_CDE_FIXED];
        read_at(reader, cursor, &mut fixed)?;
        cursor += JIJ_CDE_FIXED as u64;
        if u32_at(&fixed, 0) != JIJ_SIG_CDE {
            return Err(JarError::Malformed {
                reason: "bad central directory signature".to_owned(),
            });
        }
        let flags = u16_at(&fixed, 8);
        if flags & 1 != 0 {
            return Err(JarError::Unsupported {
                reason: "encrypted entry".to_owned(),
            });
        }
        let method = u16_at(&fixed, 10);
        let crc32 = u32_at(&fixed, 16);
        let mut compressed_size = u64::from(u32_at(&fixed, 20));
        let mut uncompressed_size = u64::from(u32_at(&fixed, 24));
        let name_len = u64::from(u16_at(&fixed, 28));
        let extra_len = u64::from(u16_at(&fixed, 30));
        let comment_len = u64::from(u16_at(&fixed, 32));
        let mut disk_start = u32::from(u16_at(&fixed, 34));
        let mut local_offset = u64::from(u32_at(&fixed, 42));
        let record_end = cursor
            .checked_add(name_len + extra_len + comment_len)
            .filter(|&end| end <= cd_end)
            .ok_or_else(|| JarError::Malformed {
                reason: "entry record overruns central directory".to_owned(),
            })?;
        let mut name_bytes = vec![0u8; name_len as usize];
        read_at(reader, cursor, &mut name_bytes)?;
        if [uncompressed_size, compressed_size, local_offset].contains(&u64::from(u32::MAX))
            || disk_start == u32::from(u16::MAX)
        {
            if !allow_zip64 {
                return Err(JarError::Unsupported {
                    reason: "ZIP64 entry".into(),
                });
            }
            let mut extra = vec![0; extra_len as usize];
            read_at(reader, cursor + name_len, &mut extra)?;
            let extra = zip64_extra(&extra).ok_or_else(|| JarError::Malformed {
                reason: "missing ZIP64 entry fields".into(),
            })?;
            let mut fields = Cursor::new(extra);
            for field in [
                &mut uncompressed_size,
                &mut compressed_size,
                &mut local_offset,
            ] {
                if *field == u64::from(u32::MAX) {
                    let mut bytes = [0; 8];
                    fields.read_exact(&mut bytes).map_err(io_reason)?;
                    *field = u64::from_le_bytes(bytes);
                }
            }
            if disk_start == u32::from(u16::MAX) {
                let mut bytes = [0; 4];
                fields.read_exact(&mut bytes).map_err(io_reason)?;
                disk_start = u32::from_le_bytes(bytes);
            }
        }
        if disk_start != 0 {
            return Err(JarError::Unsupported {
                reason: "multi-disk archive".into(),
            });
        }
        if local_offset
            .checked_add(JIJ_LFH_FIXED as u64)
            .and_then(|off| off.checked_add(compressed_size))
            .is_none_or(|end| end > cd_offset)
        {
            return Err(JarError::Malformed {
                reason: "member outside archive data".into(),
            });
        }
        cursor = record_end;
        let name = String::from_utf8(name_bytes).map_err(|_| JarError::Malformed {
            reason: "entry name is not UTF-8".to_owned(),
        })?;
        if name.ends_with('/') {
            continue;
        }
        validate_entry_name(&name)?;
        members.push(ZipMember {
            name,
            method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_offset,
        });
    }
    if cursor != cd_end {
        return Err(JarError::Malformed {
            reason: "central directory size or entry count mismatch".into(),
        });
    }
    Ok((cd_offset, members))
}

/// Decompress one indexed member, bounded by `max_bytes` on both the
/// declared uncompressed size and the actual inflated output. The compressed
/// read is capped at a generous multiple of the output cap so a tiny
/// declared output cannot smuggle a huge payload through.
fn read_zip_member<R: Read + Seek>(
    reader: &mut R,
    archive_len: u64,
    member: &ZipMember,
    max_bytes: u64,
) -> Result<Vec<u8>, JarError> {
    match member.method {
        JIJ_METHOD_STORED | JIJ_METHOD_DEFLATE => {}
        other => {
            return Err(JarError::Unsupported {
                reason: format!("compression method {other}"),
            });
        }
    }
    if member.uncompressed_size > max_bytes {
        return Err(JarError::BudgetExceeded {
            reason: format!(
                "entry is {} bytes (cap {max_bytes})",
                member.uncompressed_size
            ),
        });
    }
    if member.compressed_size > max_bytes.saturating_mul(2).saturating_add(1024 * 1024) {
        return Err(JarError::BudgetExceeded {
            reason: format!(
                "entry compressed size {} exceeds sane bound",
                member.compressed_size
            ),
        });
    }
    let mut header = [0u8; JIJ_LFH_FIXED];
    read_at(reader, member.local_offset, &mut header)?;
    if u32_at(&header, 0) != JIJ_SIG_LFH {
        return Err(JarError::Malformed {
            reason: "bad local file header signature".to_owned(),
        });
    }
    if u16_at(&header, 8) != member.method {
        return Err(JarError::Malformed {
            reason: "local/central compression method mismatch".to_owned(),
        });
    }
    let local_name_len = u16_at(&header, 26) as u64;
    let local_extra_len = u16_at(&header, 28) as u64;
    if local_name_len > 4096 {
        return Err(JarError::Malformed {
            reason: "local entry name is unreasonably long".to_owned(),
        });
    }
    let local_name_offset = member
        .local_offset
        .checked_add(JIJ_LFH_FIXED as u64)
        .ok_or_else(|| JarError::Malformed {
            reason: "local data offset overflow".to_owned(),
        })?;
    let mut local_name = vec![0u8; local_name_len as usize];
    read_at(reader, local_name_offset, &mut local_name)?;
    if local_name != member.name.as_bytes() {
        return Err(JarError::Malformed {
            reason: "local/central entry name mismatch".to_owned(),
        });
    }
    let data_offset = local_name_offset
        .checked_add(local_name_len + local_extra_len)
        .ok_or_else(|| JarError::Malformed {
            reason: "local data offset overflow".to_owned(),
        })?;
    data_offset
        .checked_add(member.compressed_size)
        .filter(|&end| end <= archive_len)
        .ok_or_else(|| JarError::Malformed {
            reason: "entry data outside archive".to_owned(),
        })?;
    let mut compressed = vec![0u8; member.compressed_size as usize];
    read_at(reader, data_offset, &mut compressed)?;
    match member.method {
        JIJ_METHOD_STORED => {
            if compressed.len() as u64 != member.uncompressed_size {
                return Err(JarError::Malformed {
                    reason: "stored entry size mismatch".to_owned(),
                });
            }
            check_member_crc(member, compressed)
        }
        _ => {
            let (out, consumed) =
                inflate_raw_rfc1951_with_consumed(&compressed, member.uncompressed_size as usize)
                    .map_err(|err| match err {
                    ZipError::OutputCapExceeded | ZipError::EntryTooLarge { .. } => {
                        JarError::BudgetExceeded {
                            reason: "inflated entry exceeds output cap".to_owned(),
                        }
                    }
                    other => JarError::Malformed {
                        reason: format!("deflate: {other}"),
                    },
                })?;
            if out.len() as u64 != member.uncompressed_size || consumed != compressed.len() {
                return Err(JarError::Malformed {
                    reason: "inflated size mismatch".to_owned(),
                });
            }
            check_member_crc(member, out)
        }
    }
}

fn check_member_crc(member: &ZipMember, bytes: Vec<u8>) -> Result<Vec<u8>, JarError> {
    if crc32_ieee(&bytes) != member.crc32 {
        return Err(JarError::Malformed {
            reason: format!("CRC-32 mismatch in {}", member.name),
        });
    }
    Ok(bytes)
}

/// Per-outer-JAR collection state: budget left, deterministic layer order
/// (inner JARs before the JAR that nests them), nested-JAR count and every
/// non-fatal skip note.
struct JarCollect {
    layers: Vec<ResourcePackLayer>,
    entries_seen: usize,
    jars_opened: usize,
    remaining: u64,
    skipped: Vec<String>,
}

/// Charge `amount` bytes against the aggregate mod-asset budget. Budget
/// violations are always fatal for the whole outer JAR — matching the
/// pre-Jar-in-Jar aggregate accounting — while structural problems inside a
/// nested JAR only skip that nested JAR.
fn charge_budget(ctx: &mut JarCollect, amount: u64) -> Result<(), JarError> {
    if amount > ctx.remaining {
        return Err(JarError::BudgetExceeded {
            reason: "aggregate mod assets exceed budget".to_owned(),
        });
    }
    ctx.remaining -= amount;
    Ok(())
}

/// Index `reader`'s archive, then emit [`ResourcePackLayer`]s for its
/// `is_mod_asset` members and recurse into its sorted Jar-in-Jar members
/// first so inner layers sit earlier (lower priority) than this level's.
/// `strict` preserves the historical outer-JAR contract: any skipped asset
/// entry fails the whole mod JAR. Nested levels record skips instead.
fn collect_zip_assets<R: Read + Seek>(
    reader: &mut R,
    depth: usize,
    label: &str,
    strict: bool,
    ctx: &mut JarCollect,
) -> Result<(), JarError> {
    let (archive_len, members) = index_zip(reader, false)?;
    ctx.entries_seen += members.len();

    let mut nested: Vec<&ZipMember> = members
        .iter()
        .filter(|member| is_jar_in_jar_entry(&member.name))
        .collect();
    let assets: Vec<&ZipMember> = members
        .iter()
        .filter(|member| is_mod_asset(&member.name))
        .collect();
    nested.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then(a.local_offset.cmp(&b.local_offset))
    });

    for member in nested {
        if depth >= MAX_JIJ_DEPTH {
            ctx.skipped.push(format!(
                "{label}: {}: jar-in-jar depth exceeds {MAX_JIJ_DEPTH}",
                member.name
            ));
            continue;
        }
        if ctx.jars_opened >= MAX_JIJ_JARS_PER_MOD {
            ctx.skipped.push(format!(
                "{label}: {}: more than {MAX_JIJ_JARS_PER_MOD} nested JARs",
                member.name
            ));
            continue;
        }
        if member.uncompressed_size > MAX_JIJ_JAR_BYTES {
            ctx.skipped.push(format!(
                "{label}: {}: nested JAR exceeds {MAX_JIJ_JAR_BYTES}-byte cap",
                member.name
            ));
            continue;
        }
        // The nested JAR's own bytes are materialized in memory, so they
        // count against the same aggregate budget as the assets inside.
        charge_budget(ctx, member.uncompressed_size)?;
        ctx.jars_opened += 1;
        match read_zip_member(reader, archive_len, member, MAX_JIJ_JAR_BYTES) {
            Ok(bytes) => {
                let mut cursor = Cursor::new(bytes);
                match collect_zip_assets(&mut cursor, depth + 1, &member.name, false, ctx) {
                    Ok(()) => {}
                    Err(err @ JarError::BudgetExceeded { .. }) => return Err(err),
                    Err(err) => ctx.skipped.push(format!("{}: {err}", member.name)),
                }
            }
            Err(err @ JarError::BudgetExceeded { .. }) => return Err(err),
            Err(err) => ctx.skipped.push(format!("{}: {err}", member.name)),
        }
    }

    let mut entries = Vec::new();
    let mut read_report = JarReadReport::default();
    for member in assets {
        if member.uncompressed_size > MAX_ENTRY_BYTES {
            let reason = format!(
                "entry exceeds {MAX_ENTRY_BYTES}-byte cap ({})",
                member.uncompressed_size
            );
            if strict {
                read_report.skipped.push((member.name.clone(), reason));
            } else {
                ctx.skipped
                    .push(format!("{label}: {}: {reason}", member.name));
            }
            continue;
        }
        // Charge the declared size before materializing so a JAR full of
        // asset entries cannot allocate past the aggregate budget. The
        // reader verifies the inflated length equals this declaration.
        charge_budget(ctx, member.uncompressed_size)?;
        match read_zip_member(reader, archive_len, member, MAX_ENTRY_BYTES) {
            Ok(bytes) => entries.push(JarEntry {
                name: member.name.clone(),
                bytes,
            }),
            Err(err) => {
                let reason = err.to_string();
                if strict {
                    read_report.skipped.push((member.name.clone(), reason));
                } else {
                    ctx.skipped
                        .push(format!("{label}: {}: {reason}", member.name));
                }
            }
        }
    }
    let layer = layer_from_entries(
        label.to_owned(),
        &entries,
        &mut read_report,
        ctx.remaining as usize,
    );
    if strict {
        if let Some((name, reason)) = read_report.skipped.first() {
            return Err(JarError::Malformed {
                reason: format!("{name}: {reason}"),
            });
        }
    } else {
        for (name, reason) in read_report.skipped {
            ctx.skipped.push(format!("{label}: {name}: {reason}"));
        }
    }
    // Unpacked asset bytes were charged per entry above; only the decoded
    // sprite payloads still need accounting.
    let decoded = layer
        .sprites
        .values()
        .map(|(_, _, rgba)| rgba.len() as u64)
        .sum::<u64>();
    charge_budget(ctx, decoded)?;
    let has_content = !layer.blockstates.is_empty()
        || !layer.models.is_empty()
        || !layer.sprites.is_empty()
        || !layer.animations.is_empty();
    if has_content {
        ctx.layers.push(layer);
    }
    Ok(())
}

/// Read one `mods/*.jar` including every reachable Jar-in-Jar level. Returns
/// the layers in priority order (deepest/inner JARs first, outer JAR last so
/// its assets win key collisions), the inspected entry count, the nested-JAR
/// skip notes, and the aggregate bytes charged against `MAX_MOD_ASSET_BYTES`.
fn load_single_mod_jar(
    jar: &Path,
    budget: u64,
) -> Result<(Vec<ResourcePackLayer>, usize, Vec<String>, u64), JarError> {
    let size = std::fs::metadata(jar)
        .map_err(|err| JarError::Io {
            reason: format!("cannot stat {}: {err}", jar.display()),
        })?
        .len();
    if size > MAX_ARCHIVE_BYTES {
        return Err(JarError::BudgetExceeded {
            reason: format!("archive size {size} exceeds {MAX_ARCHIVE_BYTES}"),
        });
    }
    let mut file = File::open(jar).map_err(|err| JarError::Io {
        reason: format!("cannot read {}: {err}", jar.display()),
    })?;
    let label = jar
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut ctx = JarCollect {
        layers: Vec::new(),
        entries_seen: 0,
        jars_opened: 0,
        remaining: budget,
        skipped: Vec::new(),
    };
    collect_zip_assets(&mut file, 0, &label, true, &mut ctx)?;
    Ok((
        ctx.layers,
        ctx.entries_seen,
        ctx.skipped,
        budget - ctx.remaining,
    ))
}

/// Load regular `mods/*.jar` entries by filename, isolating corrupt JARs.
/// Later JARs override earlier JARs, and user packs override all mod layers.
/// Bundled mods nest their real content under `META-INF/jarjar/*.jar`
/// (NeoForge) or `META-INF/jars/*.jar` (Fabric); those nested JARs are
/// scanned recursively to [`MAX_JIJ_DEPTH`] and emit their own layers in
/// sorted entry-name order, so an asset-less wrapper JAR like
/// `create-aeronautics-bundled-*.jar` still contributes every nested
/// namespace's blockstates, models, textures and animations.
pub fn load_mod_jar_layers(mods_dir: &Path) -> (Vec<ResourcePackLayer>, ModJarLoadReport) {
    let mut layers = Vec::new();
    let mut report = ModJarLoadReport::default();
    let dir = match std::fs::read_dir(mods_dir) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (layers, report),
        Err(err) => {
            report.rejected.push((
                mods_dir.to_path_buf(),
                JarError::Io {
                    reason: err.to_string(),
                },
            ));
            return (layers, report);
        }
    };
    let mut jars = Vec::new();
    for entry in dir {
        match entry {
            Ok(entry) if entry.path().extension().is_some_and(|e| e == "jar") => {
                match entry.file_type() {
                    Ok(ty) if ty.is_file() => jars.push(entry.path()),
                    Ok(_) => report.rejected.push((
                        entry.path(),
                        JarError::Unsupported {
                            reason: "mod JAR must be a regular file".to_owned(),
                        },
                    )),
                    Err(err) => report.rejected.push((
                        entry.path(),
                        JarError::Io {
                            reason: err.to_string(),
                        },
                    )),
                }
            }
            Ok(_) => {}
            Err(err) => report.rejected.push((
                mods_dir.to_path_buf(),
                JarError::Io {
                    reason: err.to_string(),
                },
            )),
        }
    }
    jars.sort();
    let mut total_assets = 0u64;
    for (index, jar) in jars.into_iter().enumerate() {
        if index >= MAX_MOD_JARS {
            report.rejected.push((
                jar,
                JarError::BudgetExceeded {
                    reason: format!("more than {MAX_MOD_JARS} mod JARs"),
                },
            ));
            continue;
        }
        match load_single_mod_jar(&jar, MAX_MOD_ASSET_BYTES.saturating_sub(total_assets)) {
            Ok((mut jar_layers, seen, skipped, spent)) => {
                total_assets += spent;
                report.entries_seen += seen;
                report.skipped.extend(skipped);
                report.loaded.push(jar);
                layers.append(&mut jar_layers);
            }
            Err(err) => report.rejected.push((jar, err)),
        }
    }
    (layers, report)
}

/// Decode the `.rgba` sprite format (`u32le width`, `u32le height`,
/// `width*height*4` RGBA bytes) — the same on-disk contract
/// `client-port`'s `decode_rgba_sprite` enforces.
fn decode_rgba_sprite(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() < 8 {
        return Err("sprite header truncated (need 8 bytes)".to_owned());
    }
    let width = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let height = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err(format!("implausible sprite dimensions {width}x{height}"));
    }
    let need = u64::from(width) * u64::from(height) * 4;
    if bytes[8..].len() as u64 != need {
        return Err(format!(
            "sprite payload is {} bytes, expected {need}",
            bytes[8..].len()
        ));
    }
    Ok((width, height, bytes[8..].to_vec()))
}

/// Fold decompressed `assets/`-shaped entries into a [`ResourcePackLayer`]
/// under the same key rules `ResourcePackLayer::from_dir` uses:
/// `blockstates/*.json` and `models/**/*.json` stay raw text,
/// `textures/**/*.png|*.rgba` decode into `sprites` within the byte budget.
/// Invalid textures are skipped so other layers can still supply them.
fn layer_from_entries(
    name: String,
    entries: &[JarEntry],
    report: &mut JarReadReport,
    mut remaining: usize,
) -> ResourcePackLayer {
    let mut layer = ResourcePackLayer {
        name,
        ..ResourcePackLayer::default()
    };
    // `.png.mcmeta` texts resolved once every sprite is decoded — an
    // animation's frame size is validated against the sprite's geometry.
    let mut pending_meta: Vec<(String, String, String)> = Vec::new();
    for entry in entries {
        let Some((ns, category, sub)) = asset_subpath(&entry.name) else {
            continue;
        };
        match category.as_str() {
            "blockstates" | "models" => {
                let Some(stem) = sub.strip_suffix(".json") else {
                    continue;
                };
                match String::from_utf8(entry.bytes.clone()) {
                    Ok(text) => {
                        let key = format!("{ns}:{stem}");
                        if category == "blockstates" {
                            layer.blockstates.insert(key, text);
                        } else {
                            layer.models.insert(key, text);
                        }
                    }
                    Err(_) => report
                        .skipped
                        .push((entry.name.clone(), "not valid UTF-8".to_owned())),
                }
            }
            "textures" => {
                if let Some(stem) = sub.strip_suffix(".png") {
                    let key = format!("{ns}:{stem}");
                    if let Err(reason) = check_png_budget(&entry.bytes, remaining) {
                        report.skipped.push((entry.name.clone(), reason));
                        continue;
                    }
                    match decode_asset_png(&entry.bytes) {
                        Ok((width, height, rgba)) => {
                            remaining -= rgba.len();
                            layer.sprites.insert(key, (width, height, rgba));
                        }
                        Err(error) => report.skipped.push((entry.name.clone(), error.to_string())),
                    }
                } else if let Some(stem) = sub.strip_suffix(".rgba") {
                    if entry.bytes.len().saturating_sub(8) > remaining {
                        report
                            .skipped
                            .push((entry.name.clone(), "decoded RGBA budget exceeded".into()));
                        continue;
                    }
                    match decode_rgba_sprite(&entry.bytes) {
                        Ok((width, height, rgba)) => {
                            remaining -= rgba.len();
                            layer
                                .sprites
                                .insert(format!("{ns}:{stem}"), (width, height, rgba));
                        }
                        Err(reason) => report.skipped.push((entry.name.clone(), reason)),
                    }
                } else if let Some(stem) = sub
                    .strip_suffix(".mcmeta")
                    .and_then(|s| s.strip_suffix(".png").or_else(|| s.strip_suffix(".rgba")))
                {
                    match String::from_utf8(entry.bytes.clone()) {
                        Ok(text) => {
                            pending_meta.push((format!("{ns}:{stem}"), entry.name.clone(), text))
                        }
                        Err(_) => report
                            .skipped
                            .push((entry.name.clone(), "mcmeta not valid UTF-8".to_owned())),
                    }
                }
            }
            _ => {}
        }
    }
    for (sprite_key, display, text) in pending_meta {
        let Some(&(width, height, _)) = layer.sprites.get(&sprite_key) else {
            report.skipped.push((
                display,
                format!("animation has no sibling sprite {sprite_key:?}"),
            ));
            continue;
        };
        match animation_from_mcmeta(&text, width, height) {
            Ok(Some(animation)) => {
                layer.animations.insert(sprite_key, animation);
            }
            Ok(None) => {}
            Err(reason) => report.skipped.push((display, reason)),
        }
    }
    layer
}

/// Read the vanilla client JAR at `jar_path` and build its blockstates,
/// block/item models and sprites. Mod models frequently inherit a vanilla
/// parent such as `minecraft:block/cube_all`, which must be available in
/// the same model stack for their texture references to resolve.
pub fn vanilla_jar_texture_layer(
    jar_path: &Path,
) -> Result<(ResourcePackLayer, JarReadReport), JarError> {
    let (entries, mut report) = read_selected_entries(jar_path, is_mod_asset)?;
    let name = jar_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("client.jar")
        .to_owned();
    Ok((
        layer_from_entries(name, &entries, &mut report, MAX_DECODED_RGBA_BYTES),
        report,
    ))
}

/// Read a resource-pack `.zip` the way `<gameDir>/resourcepacks/*.zip`
/// stores one: `assets/<ns>/{blockstates,models,textures}` into a
/// [`ResourcePackLayer`]. A `foo/` top-level wrapper directory is unwrapped
/// the same way the shaderpack loader tolerates packed roots.
pub fn zip_pack_layer(zip_path: &Path) -> Result<(ResourcePackLayer, JarReadReport), JarError> {
    let (entries, mut report) =
        AssetLayer::open(zip_path, true, is_mod_asset)?.collect(MAX_UNPACKED_BYTES)?;
    let name = zip_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("resource-pack.zip")
        .to_owned();
    Ok((
        layer_from_entries(name, &entries, &mut report, MAX_DECODED_RGBA_BYTES),
        report,
    ))
}

/// Merge several reports into one: entries/counts sum, skips concatenate.
pub fn merge_reports(into: &mut JarReadReport, other: JarReadReport) {
    into.entries_seen += other.entries_seen;
    into.entries_loaded += other.entries_loaded;
    into.skipped.extend(other.skipped);
}

/// One `resourcePacks` entry parsed from `options.txt`. Vanilla writes the
/// enabled stack bottom-to-top; entries not present in the file are disabled
/// and must contribute nothing. `file/…` entries are simple pack-root-relative
/// file names — anything containing path separators, drive syntax, NULs or
/// traversal components is rejected rather than normalized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfiguredResourcePackEntry {
    /// A safe enabled `file/<name>` entry (a zip or directory name).
    File(String),
    /// A non-filesystem built-in id such as `vanilla` or `mod_resources`.
    Builtin(String),
    /// A hostile or malformed filesystem entry, preserved for diagnostics.
    Rejected(String),
}

fn parse_resource_pack_entry(value: &str) -> ConfiguredResourcePackEntry {
    let Some(file) = value.strip_prefix("file/") else {
        return ConfiguredResourcePackEntry::Builtin(value.to_owned());
    };
    let hostile = file.is_empty()
        || file.len() > 255
        || file.contains('/')
        || validate_entry_name(file).is_err();
    if hostile {
        ConfiguredResourcePackEntry::Rejected(value.to_owned())
    } else {
        ConfiguredResourcePackEntry::File(file.to_owned())
    }
}

/// Parse the `resourcePacks` JSON array in an `options.txt` document. The
/// returned order is exactly the file order — Vanilla's bottom-to-top
/// (lowest-to-highest priority) enabled pack stack.
pub fn parse_configured_resource_pack_entries(text: &str) -> Vec<ConfiguredResourcePackEntry> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("resourcePacks:"))
        .and_then(|value| megu_core::json::parse_json(value).ok())
        .and_then(|value| match value {
            megu_core::json::JsonValue::Array(values) => Some(values),
            _ => None,
        })
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(parse_resource_pack_entry))
        .collect()
}

/// Read `<gameDir>/options.txt` and return the configured resource-pack
/// file names (`resourcePacks:["file/a.zip","file/b"]`), in the order the
/// file lists them — lowest priority first, exactly like vanilla's
/// bottom-to-top pack stack. Missing/invalid fields yield an empty list;
/// a missing file is not an error.
pub fn configured_resource_packs(game_dir: &Path) -> Vec<String> {
    let Some(text) = read_bounded_file(&game_dir.join("options.txt"), 1024 * 1024)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
    else {
        return Vec::new();
    };
    parse_configured_resource_pack_entries(&text)
        .into_iter()
        .filter_map(|entry| match entry {
            ConfiguredResourcePackEntry::File(file) => Some(file),
            ConfiguredResourcePackEntry::Builtin(_) | ConfiguredResourcePackEntry::Rejected(_) => {
                None
            }
        })
        .collect()
}

/// Archive path prefix every `textures/`-relative member is resolved under.
const TEXTURE_ROOT: &str = "assets/minecraft/textures/";

/// Atlas representative for a renderer whose vanilla `getTextureLocation`
/// answers from entity state: the painting sheet, the player skin, primed TNT,
/// the thrown-item model, the tropical-fish shape, the mushroom-cow variant.
///
/// `assets/vanilla_world_facts_1211.json` carries a row for every renderer and
/// marks these nine `state` — the pinned bytecode has no constant to hand a
/// caller that only knows an entity type. So this is the **no-state path only**:
/// [`entity_texture_fact_member`] answers first and
/// [`resolve_entity_texture_member`] never reaches it for a `constant` row.
/// `entity_texture_tables_only_cover_state_rows` fails the moment the extractor
/// starts carrying a constant for one of these names (the four rows the
/// artifact already covers — `giant`, `leash_knot`, `fishing_bobber`,
/// `shulker_bullet` — were retired that way), so a stale row cannot shadow a
/// fact.
///
/// What follows is not a table of paths: [`state_gap_sheet_member`] builds each
/// sheet from the texture *family* the pack files it under and the one
/// default-state token vanilla's own renderer defaults to. Those tokens are the
/// facts no extractor emits yet — `PaintingRenderer` reads `PaintingVariant`'s
/// registry default, `ThrownItemRenderer` the item the projectile carries,
/// `TntRenderer` the `tnt` model's side texture, `MushroomCowRenderer` the
/// `red` variant its `DATA_TYPE` default names, `PlayerRenderer` the wide
/// `steve` sheet, and `TropicalFishRenderer` shape `a` (`cge.a.a`, ordinal 0).
/// A `state_sheets` section in `tools/vanilla_world_facts.py` would retire them
/// exactly the way `entity_default_textures` retired the four constant rows.
const PAINTING_DEFAULT_VARIANT: &str = "kebab";
const PLAYER_DEFAULT_SKIN: &str = "steve";
const MOOSHROOM_SHEET_DIRECTORY: &str = "entity/cow";
const MOOSHROOM_DEFAULT_VARIANT: &str = "red";
const FIREBALL_SHEET_ITEM: &str = "fire_charge";
const EYE_OF_ENDER_SHEET_ITEM: &str = "ender_eye";
const TROPICAL_FISH_DEFAULT_SHAPE: char = 'a';

/// Entities whose vanilla renderer binds no entity sheet at all: dropped and
/// displayed items draw their item model, the display/marker/interaction
/// entities are logical only, lightning and the area-effect cloud are
/// procedural, and the falling block renders its block state.
///
/// This is a renderer-architecture fact (which `EntityRenderer` never binds a
/// texture), not a texture-path table — and the artifact cannot express it yet:
/// these rows are `state` with no texture, exactly like a state-driven sheet
/// (`axolotl`, `player`), so `entity_default_textures` alone cannot tell "no
/// sheet" from "sheet chosen by state". DEBT: `tools/vanilla_world_facts.py`
/// must emit that distinction (whether the resolved `getTextureLocation`
/// returns a texture at all) and this list must then be deleted.
const ENTITY_NAMES_WITHOUT_FIXED_TEXTURE: &[&str] = &[
    "area_effect_cloud",
    "block_display",
    "falling_block",
    "interaction",
    "item",
    "item_display",
    "lightning_bolt",
    "marker",
    "ominous_item_spawner",
    "text_display",
];

/// Vanilla's default variant file stem inside an entity's own texture
/// directory, consulted only when the directory fallback would otherwise
/// pick an arbitrary variant sheet (alphabetical first). These are the same
/// defaults `entity_appearance::variant_base_key` uses for an empty variant
/// query.
///
/// Every entity here is a `state` row: `mob_variants` says which variant
/// sheets exist, but not the directory/stem convention a renderer joins a
/// variant name with (`axolotl_<variant>`, `horse_<color>`, `<variant>_frog`),
/// and `entity_default_textures` carries no candidates for them. Consistent
/// with [`state_gap_sheet_member`],
/// `entity_texture_tables_only_cover_state_rows` retires a row the artifact
/// starts covering.
const ENTITY_TEXTURE_DEFAULT_STEM: &[(&str, &str)] = &[
    ("axolotl", "axolotl_lucy"),
    ("boat", "oak"),
    ("chest_boat", "oak"),
    ("cat", "tabby"),
    ("frog", "temperate_frog"),
    ("horse", "horse_chestnut"),
    ("llama", "creamy"),
    ("parrot", "parrot_red_blue"),
    ("trader_llama", "creamy"),
];

/// Directory segments under `textures/entity/` that hold accessories and
/// per-variant sheets, never a mob's base texture. Only the state-driven
/// fallback scan reads these — an `entity_default_textures` constant is
/// returned before any scan runs.
const ENTITY_TEXTURE_SKIP_DIRS: &[&str] =
    &["decor", "armor", "profession", "profession_level", "type"];

/// Stem substrings marking accessory/overlay sheets inside a mob directory —
/// collars, armor, eyes, markings, state variants. Excluded only from the
/// directory fallback pick; exact stem matches still see every file.
const ENTITY_TEXTURE_ACCESSORY_MARKERS: &[&str] = &[
    "_collar",
    "_overlay",
    "_eyes",
    "_fur",
    "_saddle",
    "_stinger",
    "_armor",
    "_beam",
    "_layer",
    "_angry",
    "_tame",
    "_crackiness",
    "_markings",
    "_pattern",
    "_charging",
    "_nectar",
    "_shooting",
    "_sleep",
    "_riptide",
    "_invulnerable",
    "_exploding",
    "_bioluminescent",
    "_heart",
    "_spots",
    "_vertical",
    "_outer",
];

/// Per-protocol-id entity texture resolutions written by [`load_entity_atlas`]
/// — the only place the pack/JAR member index exists. Values are interned
/// `&'static str` so [`entity_texture_path_for_id`] keeps its signature.
fn entity_texture_path_registry() -> &'static std::sync::Mutex<BTreeMap<u16, Option<&'static str>>>
{
    use std::sync::{Mutex, OnceLock};
    static REGISTRY: OnceLock<Mutex<BTreeMap<u16, Option<&'static str>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Bounded interner for resolved member paths — same leak-once pattern as
/// `entity_rig::intern_entity_name`, keeping the `&'static str` contract the
/// texture-path accessors hand out.
fn intern_texture_path(path: &str) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static PATHS: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();
    let paths = PATHS.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = paths
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&interned) = guard.iter().find(|&&entry| entry == path) {
        return interned;
    }
    let interned: &'static str = Box::leak(path.to_owned().into_boxed_str());
    guard.push(interned);
    interned
}

/// The atlas member the artifact's `entity_default_textures` row fixes for
/// `name`, when the renderer's `getTextureLocation` returns one constant.
///
/// This is the vanilla authority for a fixed entity sheet: the row's `texture`
/// is `textures/`-relative without the extension (`entity/armorstand/wood`), so
/// the member is that path under `assets/minecraft/textures/`. Only `constant`
/// rows answer. A `choice` row is the ordered set a stateful renderer selects
/// from — the artifact records the order the method reaches the candidates in,
/// not which one a default entity gets — and a `state` row carries no constant
/// at all; both continue to the state-gap table and the convention resolution,
/// which are the documented no-fact path, never a second opinion about vanilla.
fn entity_texture_fact_member(name: &str) -> Option<&'static str> {
    match world_facts::active()?.entity_default_texture(name)? {
        world_facts::EntityDefaultTexture::Constant(member) => Some(intern_texture_path(&format!(
            "assets/minecraft/textures/{member}.png"
        ))),
        world_facts::EntityDefaultTexture::Candidates(_)
        | world_facts::EntityDefaultTexture::StateDriven => None,
    }
}

/// The `textures/`-relative member of the sheet a state-driven renderer binds
/// when the caller carries no entity state — the family the pack files it under
/// plus the default-state token documented above, never a retyped path.
fn state_gap_sheet_member(name: &str) -> Option<String> {
    Some(match name {
        "painting" => format!("painting/{}", PAINTING_DEFAULT_VARIANT),
        "player" => format!("entity/player/wide/{}", PLAYER_DEFAULT_SKIN),
        // `TntRenderer` draws the `tnt` block model; a block model's vertical
        // faces are its `side` texture.
        "tnt" => format!("block/{name}_side"),
        // `ThrownPotion` renders the splash potion item model of `potion`.
        "potion" => format!("item/splash_{name}"),
        "fireball" | "small_fireball" => format!("item/{}", FIREBALL_SHEET_ITEM),
        "eye_of_ender" => format!("item/{}", EYE_OF_ENDER_SHEET_ITEM),
        "tropical_fish" => format!("entity/fish/tropical_{}", TROPICAL_FISH_DEFAULT_SHAPE),
        "mooshroom" => format!(
            "{}/{}_mooshroom",
            MOOSHROOM_SHEET_DIRECTORY, MOOSHROOM_DEFAULT_VARIANT
        ),
        _ => return None,
    })
}

/// The atlas representative for an entity the artifact marks `state`-driven, as
/// an archive path (see [`state_gap_sheet_member`]). Unconditional: the fact
/// lookup runs first and this never shadows a `constant` row.
fn state_gap_alias_member(name: &str) -> Option<&'static str> {
    let member = state_gap_sheet_member(name)?;
    Some(intern_texture_path(&format!("{TEXTURE_ROOT}{member}.png")))
}

/// Whether vanilla binds no entity sheet for this type at all — the
/// renderer-architecture exception list, not a texture path (see
/// [`ENTITY_NAMES_WITHOUT_FIXED_TEXTURE`]).
fn entity_binds_no_entity_texture(name: &str) -> bool {
    ENTITY_NAMES_WITHOUT_FIXED_TEXTURE.contains(&name)
}

/// Last-resort member name when the index has not been scanned yet or no
/// member matched: the conventional `entity/<name>/<name>.png` layout. The
/// loader records this provisional path for texture-bearing entities so an
/// empty/partial pack still yields a stable atlas slot; only the
/// [`ENTITY_NAMES_WITHOUT_FIXED_TEXTURE`] set records `None`.
fn provisional_entity_texture_member(name: &str) -> String {
    format!("assets/minecraft/textures/entity/{name}/{name}.png")
}

/// Representative source texture for a protocol-767 entity.
///
/// The answer is, in order: the member-verified resolution [`load_entity_atlas`]
/// wrote into the registry after scanning the pack/JAR
/// `assets/minecraft/textures/` index ([`resolve_entity_texture_member`]); the
/// artifact's `entity_default_textures` constant for the entity (available
/// before any atlas load); the state-gap alias; the conventional
/// `entity/<name>/<name>.png` layout, so an empty or partial pack still yields
/// a stable slot. `None` is reserved for the entities with no fixed vanilla
/// texture (item, displays, marker, lightning, ...) — see
/// [`ENTITY_NAMES_WITHOUT_FIXED_TEXTURE`].
pub fn entity_texture_path_for_id(entity_type_id: u16) -> Option<&'static str> {
    use megu_client_mesh::entity_rig::classify_entity_rig;
    let name = classify_entity_rig(entity_type_id)?
        .name
        .strip_prefix("minecraft:")?;
    let registry = entity_texture_path_registry();
    let mut guard = registry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&resolved) = guard.get(&entity_type_id) {
        return resolved;
    }
    if entity_binds_no_entity_texture(name) {
        guard.insert(entity_type_id, None);
        return None;
    }
    let member = match entity_texture_fact_member(name).or_else(|| state_gap_alias_member(name)) {
        Some(member) => member,
        None => intern_texture_path(&provisional_entity_texture_member(name)),
    };
    guard.insert(entity_type_id, Some(member));
    Some(member)
}

/// Resolve one `minecraft:<entity>` name against the pack stack's
/// `assets/minecraft/textures/` member index: the artifact's
/// `entity_default_textures` constant first, then the state-gap alias, then the
/// vanilla layout conventions, then a scored scan of `textures/entity/`
/// (exact stem, flattened stem, token-set, suffix/subset matches, directory
/// fallback), then the item/block/painting/map families. `None` means no member
/// can be the entity's fixed texture.
///
/// Everything below the fact lookup (the state-gap alias, the layout
/// conventions and the scored scan) is the no-fact path: the artifact calls
/// those entities `state`-driven, so the caller only knows the entity type and
/// the pick is a convention, not a vanilla constant.
/// [`report_entity_texture_coverage`] says so once per process.
fn resolve_entity_texture_member(name: &str, members: &BTreeSet<String>) -> Option<String> {
    if let Some(member) = entity_texture_fact_member(name) {
        return Some(member.to_owned());
    }
    if let Some(member) = state_gap_alias_member(name) {
        return Some(member.to_owned());
    }
    for candidate in [
        format!("assets/minecraft/textures/entity/{name}/{name}.png"),
        format!("assets/minecraft/textures/entity/{name}.png"),
    ] {
        if members.contains(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(hit) = scan_entity_texture_tree(name, members) {
        return Some(hit);
    }
    for family in ["block", "item", "painting", "map"] {
        let candidate = format!("assets/minecraft/textures/{family}/{name}.png");
        if members.contains(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// One line, once per process: how much of the entity atlas the artifact fixes
/// outright and which entities took the state-driven convention fallback, so an
/// approximate sheet is visible in the log instead of looking like a fact.
fn report_entity_texture_coverage(from_facts: usize, state_driven: &[&str]) {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        eprintln!(
            "megu-client: world facts: {from_facts}/130 entity textures carry an \
             entity_default_textures constant; {} state-driven entities use the state-gap \
             table or directory convention: {}",
            state_driven.len(),
            state_driven.join(", ")
        );
    });
}

/// Scored scan of `assets/minecraft/textures/entity/**` for `name`. Tiers, in
/// order: stem == name, stem == flattened name, equal token sets, stem ending
/// `_<name>`/`_<flat>` (variant-suffixed sheets like `big_sea_turtle`), then
/// the largest proper token subset (minecart-family, `wither_skull`,
/// `breeze_wind_charge`), then a related-directory fallback that prefers a
/// `<dir>_`-prefixed sheet and skips accessory/overlay files.
fn scan_entity_texture_tree(name: &str, members: &BTreeSet<String>) -> Option<String> {
    const ENTITY_PREFIX: &str = "assets/minecraft/textures/entity/";
    let flat = name.replace('_', "");
    let name_tokens: Vec<&str> = name.split('_').collect();
    let multi = name_tokens.len() > 1;

    let mut stem_name: Option<&String> = None;
    let mut stem_flat: Option<&String> = None;
    let mut stem_tokens: Option<&String> = None;
    let mut stem_suffix: Option<&String> = None;
    // Token-subset candidates: (token count, is-another-entity's-name,
    // stem contains the final name token, member).
    let mut subsets: Vec<(usize, bool, bool, &String)> = Vec::new();
    let mut dirs: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    // Stems equal to another entity's own name belong to that entity's
    // resolution (`cat/ocelot.png` is the ocelot's sheet, not a cat variant).
    let entity_names: BTreeSet<String> = (0..130u16)
        .filter_map(|id| {
            megu_client_mesh::entity_rig::classify_entity_rig(id)
                .and_then(|spec| spec.name.strip_prefix("minecraft:"))
                .map(str::to_owned)
        })
        .collect();

    for member in members {
        let Some(rel) = member.strip_prefix(ENTITY_PREFIX) else {
            continue;
        };
        let Some(rel) = rel.strip_suffix(".png") else {
            continue;
        };
        let mut segments = rel.split('/');
        let file = segments.next_back().unwrap_or(rel);
        let dir_segments: Vec<&str> = segments.collect();
        if dir_segments
            .iter()
            .any(|dir| ENTITY_TEXTURE_SKIP_DIRS.contains(dir))
        {
            continue;
        }
        let file_tokens: Vec<&str> = file.split('_').collect();
        let same_tokens = file_tokens.len() == name_tokens.len()
            && file_tokens.iter().all(|token| name_tokens.contains(token));
        if file == name {
            stem_name.get_or_insert(member);
        } else if file == flat {
            stem_flat.get_or_insert(member);
        } else if same_tokens {
            stem_tokens.get_or_insert(member);
        } else if file.ends_with(&format!("_{name}")) || file.ends_with(&format!("_{flat}")) {
            stem_suffix.get_or_insert(member);
        } else if multi
            && file_tokens.len() < name_tokens.len()
            && file_tokens.iter().all(|token| name_tokens.contains(token))
        {
            // A subset sheet only counts when it plausibly belongs to this
            // entity: either its stem IS another entity's own texture name
            // (`breeze_wind_charge` -> `wind_charge`), or it sits in a
            // directory related to the name — this keeps object sheets like
            // `chest/ender.png` or `banner/skull.png` out of mob resolution.
            let is_entity_name = entity_names.contains(file);
            let dir_related = dir_segments.first().is_none_or(|dir| {
                *dir == name || *dir == flat || name_tokens.contains(dir)
            });
            if is_entity_name || dir_related {
                subsets.push((
                    file_tokens.len(),
                    is_entity_name,
                    file_tokens.contains(name_tokens.last().unwrap_or(&"")),
                    member,
                ));
            }
        }
        if let Some(first) = dir_segments.first() {
            dirs.entry(first).or_default().push(member);
        }
    }

    // Directory fallback: exact dir, flattened dir, then `_dir` suffix
    // relations (`trader_llama` -> `llama`, `armor_stand` -> `armorstand`).
    let mut related: Vec<&str> = Vec::new();
    for dir in dirs.keys() {
        if *dir == name {
            related.push(*dir);
        }
    }
    if related.is_empty() {
        for dir in dirs.keys() {
            if *dir == flat {
                related.push(*dir);
            }
        }
    }
    if related.is_empty() {
        for dir in dirs.keys() {
            if name.ends_with(&format!("_{dir}")) {
                related.push(*dir);
            }
        }
    }
    related.sort_unstable();

    if let Some(hit) = stem_name.or(stem_flat).or(stem_tokens) {
        return Some(hit.clone());
    }
    // Vanilla's default variant sheet beats the suffix tier: variant files
    // like `cold_frog`/`temperate_frog` are structurally identical to a
    // `<sheet>_<entity>` suffix match, so only the pinned default can tell
    // them apart.
    if let Some(stem) = ENTITY_TEXTURE_DEFAULT_STEM
        .iter()
        .find(|&&(entity, _)| entity == name)
        .map(|&(_, stem)| stem)
    {
        for dir in &related {
            let preferred = format!("{ENTITY_PREFIX}{dir}/{stem}.png");
            if members.contains(&preferred) {
                return Some(preferred);
            }
        }
    }
    if let Some(hit) = stem_suffix {
        return Some(hit.clone());
    }
    if !subsets.is_empty() {
        // Entity-name stems first, then the largest token subset, preferring
        // stems containing the final name token; the stable sort keeps
        // sorted-member order on full ties.
        subsets.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| b.2.cmp(&a.2))
        });
        return Some(subsets[0].3.clone());
    }
    for dir in related {
        if let Some(hit) = pick_dir_member(&dirs[dir], dir, &entity_names) {
            return Some(hit.clone());
        }
    }
    None
}

/// Pick the base sheet inside one entity directory: accessory/overlay files
/// are skipped, a `<dir>_`-prefixed stem wins (horse colours, parrot and
/// axolotl variants), otherwise the first sorted remaining file.
fn pick_dir_member<'a>(
    candidates: &[&'a String],
    dir: &str,
    entity_names: &BTreeSet<String>,
) -> Option<&'a String> {
    let prefix = format!("{dir}_");
    let usable: Vec<&&String> = candidates
        .iter()
        .filter(|member| {
            let stem = member
                .rsplit('/')
                .next()
                .and_then(|file| file.strip_suffix(".png"))
                .unwrap_or("");
            !entity_names.contains(stem)
                && !ENTITY_TEXTURE_ACCESSORY_MARKERS
                    .iter()
                    .any(|marker| stem.contains(marker))
        })
        .collect();
    if let Some(hit) = usable.iter().find(|member| {
        member
            .rsplit('/')
            .next()
            .and_then(|file| file.strip_suffix(".png"))
            .is_some_and(|stem| stem.starts_with(&prefix))
    }) {
        return Some(**hit);
    }
    usable.first().map(|member| **member)
}

/// Every `assets/minecraft/textures/**` member name visible across the base
/// JAR and the pack stack — the index [`resolve_entity_texture_member`]
/// scans. Only central directories are read.
fn entity_texture_member_index(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
) -> BTreeSet<String> {
    let mut members = BTreeSet::new();
    for (input, pack) in packs
        .iter()
        .rev()
        .map(|&input| (input, true))
        .chain(base.into_iter().map(|input| (input, false)))
    {
        let Ok(layer) = input.open(pack, |name| name.starts_with("assets/minecraft/textures/"))
        else {
            continue;
        };
        members.extend(layer.names().iter().cloned());
    }
    members
}

/// Canonical entity-texture entry for a `namespace:path` reference.
///
/// [`entity_texture_path_for_id`] answers the fixed protocol-767 entity ids
/// from the member-verified atlas resolution. A Mod registers entity types
/// this client's protocol table cannot name, and those are addressed by
/// resource location instead — `"mymod:alpaca"`,
/// `"mymod:textures/entity/alpaca.png"` and
/// `"minecraft:entity/cow/cow"` all normalize to their
/// `assets/<namespace>/textures/entity/<path>.png` entry, exactly the layout
/// vanilla resource packs and Mod JARs use. A bare path defaults to the
/// `minecraft` namespace, matching vanilla's implicit-namespace rule.
///
/// Fail-closed: an invalid namespace, an empty path, or any segment that could
/// escape the asset root (`..`, `.`, leading `/`, `\\`, NUL, a second `:`) is
/// refused rather than passed to a pack reader.
pub fn namespace_entity_texture_path(reference: &str) -> Option<String> {
    let (namespace, path) = match reference.split_once(':') {
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", reference),
    };
    if !valid_mod_namespace(namespace) {
        return None;
    }
    let path = path.strip_prefix("textures/entity/").unwrap_or(path);
    let path = path.strip_suffix(".png").unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains('\\')
            || segment.contains('\0')
            || segment.contains(':')
        {
            return None;
        }
    }
    let full = format!("assets/{namespace}/textures/entity/{path}.png");
    // The shared validator enforces the same traversal contract every other
    // archive reader applies to an entry name.
    validate_entry_name(&full).ok()?;
    Some(full)
}

/// `true` for `assets/<namespace>/textures/entity/**/*.png` entries — the
/// scan predicate behind [`scan_namespace_entity_textures`].
fn is_namespace_entity_texture(namespace: &str, name: &str) -> bool {
    name.strip_prefix("assets/")
        .and_then(|rest| rest.strip_prefix(namespace))
        .and_then(|rest| rest.strip_prefix("/textures/entity/"))
        .is_some_and(|path| !path.is_empty() && path.ends_with(".png"))
}

/// Namespace-generic entity-texture scan of one pack/JAR — every
/// `assets/<namespace>/textures/entity/**/*.png` entry, sorted, so a Mod's
/// entity renderer can resolve its own textures instead of falling through
/// the vanilla entity-texture resolution.
///
/// Only the central directory is read (no member is decompressed), and every
/// path is subject to the same [`MAX_ARCHIVE_BYTES`] /
/// [`MAX_ARCHIVE_ENTRIES`] bounds as any other archive read.
pub fn scan_namespace_entity_textures(
    pack: &Path,
    namespace: &str,
) -> Result<Vec<String>, JarError> {
    if !valid_mod_namespace(namespace) {
        return Err(JarError::UnsafePath {
            path: namespace.to_owned(),
        });
    }
    let layer = AssetLayer::open(pack, true, |name| {
        is_namespace_entity_texture(namespace, name)
    })?;
    Ok(layer.names().to_vec())
}

/// Byte-input form of [`scan_namespace_entity_textures`] for a Mod JAR held in
/// memory (the `mods/*.jar` path already reads archives as bytes).
pub fn scan_namespace_entity_textures_from_bytes(
    pack: &[u8],
    namespace: &str,
) -> Result<Vec<String>, JarError> {
    if !valid_mod_namespace(namespace) {
        return Err(JarError::UnsafePath {
            path: namespace.to_owned(),
        });
    }
    let layer = AssetLayer::from_bytes(pack, true, |name| {
        is_namespace_entity_texture(namespace, name)
    })?;
    Ok(layer.names().to_vec())
}

/// Resolve a `namespace:path` entity reference against a pack stack held as
/// bytes (lowest priority first, vanilla's pack order). Highest priority wins,
/// and `Some` names the canonical `assets/<ns>/textures/entity/<path>.png`
/// entry so the caller can hand it to the existing texture decoder.
pub fn mod_entity_texture_path(packs: &[&[u8]], reference: &str) -> Option<String> {
    let wanted = namespace_entity_texture_path(reference)?;
    prioritized_packs(packs).iter().rev().find_map(|pack| {
        AssetLayer::from_bytes(pack, true, |name| name == wanted)
            .ok()?
            .names()
            .first()
            .cloned()
    })
}

/// Sprite stems naming the *default* material of a texture family: the sheet a
/// renderer binds when the block entity carries no variant
/// (`entity/chest/normal`, `entity/conduit/base`, `entity/bell/bell_body`).
/// Model-part words, not vanilla content ids.
const BER_DEFAULT_STEMS: &[&str] = &["base", "normal", "single", "main", "body", "book", "beam"];
/// Stem suffixes naming one half or face of a multi-part model, never a
/// material of its own.
const BER_PART_SUFFIXES: &[&str] = &[
    "_left",
    "_right",
    "_top",
    "_bottom",
    "_side",
    "_front",
    "_back",
    "_inner",
    "_outer",
    "_vertical",
    "_horizontal",
];
/// Renderers whose material is a standalone texture no atlas publishes, with the
/// stem suffix each binds: `BeaconRenderer` and `EndGatewayRenderer` sample
/// `<name>_beam`, `EndPortalRenderer` a bare `<name>` sheet.
const BER_STANDALONE_MATERIALS: &[(&str, &str)] = &[
    ("beacon", "beam"),
    ("end_gateway", "beam"),
    ("end_portal", ""),
];
/// The dye a dye-parameterised family's representative carries when the block
/// entity holds no colour: `BedBlockEntity.getColor` answers `RED`.
const ENTITY_SHEET_DEFAULT_DYE: &str = "red";
/// `textures/`-relative sprite ids the pinned 1.21.1 graphics artifact resolves
/// for the block-entity atlases, and the artifact-less fallback for
/// [`ber_palette`].
///
/// A host with no generated artifact — the crate's unit fixtures, a clean-room
/// checkout — has no `atlas_sources` to derive materials from, yet
/// [`VanillaEntityTextureAtlas::ber_uv`] must still answer a rectangle for the
/// packed palette. This is that palette as sprite ids, not as renderer names or
/// finished paths: the same [`derive_ber_palette`] rules name each entry and
/// pick its material, and an installed artifact contributes these ids anyway
/// plus every family it grows, so the pin cannot shadow a fact.
const BER_PINNED_SPRITES: &[&str] = &[
    "entity/banner_base",
    "entity/bed/red",
    "entity/bell/bell_body",
    "entity/chest/ender",
    "entity/chest/normal",
    // The chest model's two halves: the palette packs the single-block
    // materials, and these halves are how the derivation recognises a family
    // whose materials are more than its default sheet.
    "entity/chest/normal_left",
    "entity/chest/normal_right",
    "entity/chest/trapped",
    "entity/conduit/base",
    "entity/decorated_pot/decorated_pot_base",
    "entity/enchanting_table_book",
    "entity/shulker/shulker",
    "entity/signs/hanging/oak",
    "entity/signs/oak",
];
/// Highest wire id any `mob_variants` registry declares; the loader records
/// out-of-order ids (`Rabbit.Variant.EVIL`'s `99`) as that entry's `wire_id`.
pub(crate) const MAX_MOB_VARIANT_WIRE_ID: i32 = 255;

/// `(sub-directory, stem)` -> `textures/`-relative member of one texture family.
type BerFamilyStems = BTreeMap<(String, String), String>;

/// One texture family as the graphics artifact publishes it: the family's own
/// one-off sheets (`entity/banner_base`, keyed by stem) and the sheets filed in
/// its directories (`entity/chest/normal`, `entity/signs/hanging/oak`).
#[derive(Default)]
struct BerFamily {
    singles: BTreeMap<String, String>,
    dirs: BerFamilyStems,
}

/// Renderer materials the crate packs: renderer name -> archive path, plus the
/// names in order.
struct BerPalette {
    paths: BTreeMap<&'static str, &'static str>,
    names: Vec<&'static str>,
}

/// Every `entity/**` sprite the graphics artifact resolved, across the atlases
/// it declares, plus [`BER_PINNED_SPRITES`] — the member index the block-entity
/// palette is derived from.
fn ber_entity_catalogue() -> BTreeSet<String> {
    let mut catalogue: BTreeSet<String> =
        BER_PINNED_SPRITES.iter().map(|sprite| (*sprite).to_owned()).collect();
    for (_, members) in world_facts::atlases() {
        for member in members {
            if member.starts_with("entity/") {
                catalogue.insert(member.clone());
            }
        }
    }
    catalogue
}

/// `DyeColor` names in registry order, from `assets/vanilla_graphics_facts_1211.json`.
fn entity_sheet_dyes() -> Vec<String> {
    megu_client::visual_facts::active()
        .map(|facts| facts.dyes().iter().map(|dye| dye.name.clone()).collect())
        .unwrap_or_default()
}

/// The wood family in registration order (`Boat.Type`), which is the order
/// vanilla declares planks, signs and their default `oak`.
fn entity_sheet_woods() -> Vec<String> {
    let Some(facts) = world_facts::active() else {
        return Vec::new();
    };
    (0..=MAX_MOB_VARIANT_WIRE_ID)
        .filter_map(|wire_id| facts.mob_variant_name("boat", wire_id))
        .map(str::to_owned)
        .collect()
}

/// The family a one-off `entity/<stem>` sheet belongs to, with the `(family,
/// sub-directory, stem)` split the derivation works on.
///
/// A sheet prefixed by a family directory (`entity/decorated_pot_side` filed
/// beside `entity/decorated_pot/`) belongs to that family; otherwise a trailing
/// default-part token names it (`entity/enchanting_table_book`); otherwise the
/// sheet is its own family (`entity/banner`).
fn ber_singleton_family(stem: &str, dir_families: &[String]) -> (String, String, String) {
    let mut ordered: Vec<&String> = dir_families.iter().collect();
    ordered.sort_by_key(|family| std::cmp::Reverse(family.len()));
    for family in ordered {
        if stem
            .strip_prefix(family.as_str())
            .is_some_and(|tail| tail.starts_with('_'))
        {
            return (family.clone(), String::new(), stem.to_owned());
        }
    }
    if let Some((prefix, token)) = stem.rsplit_once('_') {
        if BER_DEFAULT_STEMS.contains(&token) && !prefix.is_empty() {
            return (prefix.to_owned(), String::new(), stem.to_owned());
        }
    }
    (stem.to_owned(), String::new(), stem.to_owned())
}

/// Group the `entity/**` catalogue by texture family.
fn ber_families(catalogue: &BTreeSet<String>) -> BTreeMap<String, BerFamily> {
    let dir_families: Vec<String> = catalogue
        .iter()
        .filter_map(|member| member.strip_prefix("entity/"))
        .filter_map(|rest| rest.split_once('/').map(|(family, _)| family.to_owned()))
        .collect();
    let mut families: BTreeMap<String, BerFamily> = BTreeMap::new();
    for member in catalogue {
        let Some(rest) = member.strip_prefix("entity/") else {
            continue;
        };
        let (family, subdir, stem) = match rest.split_once('/') {
            Some((family, tail)) => match tail.rsplit_once('/') {
                Some((subdir, stem)) => (family.to_owned(), subdir.to_owned(), stem.to_owned()),
                None => (family.to_owned(), String::new(), tail.to_owned()),
            },
            None => ber_singleton_family(rest, &dir_families),
        };
        let entry = families.entry(family).or_default();
        if rest.contains('/') {
            entry.dirs.insert((subdir, stem), member.clone());
        } else {
            entry.singles.insert(stem, member.clone());
        }
    }
    families
}

/// The renderer name one family answers to: the directory, singularized
/// (`entity/signs/` -> `sign`, `entity/chest/` -> `chest`).
fn ber_family_name(family: &str) -> String {
    match family.strip_suffix('s') {
        Some(name) if name.len() > 2 => name.to_owned(),
        _ => family.to_owned(),
    }
}

/// A family's stems keyed without the repeated family prefix, for one
/// sub-directory (`entity/decorated_pot/decorated_pot_base` -> `base`).
fn ber_family_stems(family: &str, dirs: &BerFamilyStems, subdir: &str) -> BTreeMap<String, String> {
    dirs.iter()
        .filter(|((entry_subdir, _), _)| entry_subdir == subdir)
        .map(|((_, stem), member)| {
            let stem = stem
                .strip_prefix(family)
                .and_then(|tail| tail.strip_prefix('_'))
                .unwrap_or(stem.as_str());
            (stem.to_owned(), member.clone())
        })
        .collect()
}

fn ber_is_part(stem: &str) -> bool {
    BER_PART_SUFFIXES
        .iter()
        .any(|suffix| stem.ends_with(suffix))
}

/// The default material of one family directory, by the ordering vanilla's
/// renderers follow: the family's own stem, then a default-part stem, then the
/// family default dye, then the first wood in registration order, then the first
/// sheet that is not a model part.
fn ber_default_member(
    family: &str,
    dirs: &BerFamilyStems,
    subdir: &str,
    dyes: &[String],
    woods: &[String],
) -> Option<String> {
    let stems = ber_family_stems(family, dirs, subdir);
    if stems.is_empty() {
        return None;
    }
    let local = family.rsplit('/').next().unwrap_or(family);
    if let Some(member) = stems.get(local) {
        return Some(member.clone());
    }
    for token in BER_DEFAULT_STEMS {
        if let Some(member) = stems.get(*token) {
            return Some(member.clone());
        }
    }
    if stems.keys().any(|stem| dyes.contains(stem)) {
        if let Some(member) = stems.get(ENTITY_SHEET_DEFAULT_DYE) {
            return Some(member.clone());
        }
        for dye in dyes {
            if let Some(member) = stems.get(dye) {
                return Some(member.clone());
            }
        }
    }
    if stems.keys().any(|stem| woods.contains(stem)) {
        for wood in woods {
            if let Some(member) = stems.get(wood) {
                return Some(member.clone());
            }
        }
    }
    stems
        .iter()
        .find(|(stem, _)| !ber_is_part(stem.as_str()))
        .map(|(_, member)| member.clone())
        .or_else(|| stems.values().next().cloned())
}

/// Renderer name -> `textures/`-relative member, derived from the sprite index
/// alone: every family the artifact publishes contributes its default material,
/// a family whose materials are modelled as left/right halves also contributes
/// those materials (the chest renderer's `trapped`, `ender` and `christmas`
/// sheets), a sub-directory contributes its own default (`hanging` signs), and
/// the renderers with no atlas sprite contribute their standalone sheet.
///
/// `dyes` and `woods` are the artifact's registry orders, so a family whose
/// stems are dye names (`entity/bed/`) or wood names (`entity/signs/`) answers
/// with the default dye / first wood instead of an alphabetical accident.
fn derive_ber_palette(
    catalogue: &BTreeSet<String>,
    dyes: &[String],
    woods: &[String],
) -> Vec<(String, String)> {
    let families = ber_families(catalogue);
    let mut palette: Vec<(String, String)> = Vec::new();
    for (family, entry) in &families {
        let name = ber_family_name(family);
        let mut default = None;
        for token in std::iter::once("").chain(BER_DEFAULT_STEMS.iter().copied()) {
            let wanted = if token.is_empty() {
                family.clone()
            } else {
                format!("{family}_{token}")
            };
            if let Some(member) = entry.singles.get(&wanted) {
                default = Some(member.clone());
                break;
            }
        }
        let from_dir = default.is_none();
        if from_dir {
            default = ber_default_member(family, &entry.dirs, "", dyes, woods);
        }
        if let Some(default) = default.as_deref() {
            palette.push((name.clone(), default.to_owned()));
            if from_dir {
                let stems = ber_family_stems(family, &entry.dirs, "");
                let tiled = stems.keys().any(|stem| {
                    stems.contains_key(&format!("{stem}_left"))
                        || stems.contains_key(&format!("{stem}_right"))
                });
                for (stem, member) in &stems {
                    if !tiled
                        || member.as_str() == default
                        || ber_is_part(stem)
                        || stem.ends_with("_pattern")
                        || dyes.contains(stem)
                        || woods.contains(stem)
                    {
                        continue;
                    }
                    palette.push((format!("{stem}_{name}"), member.clone()));
                }
            }
        }
        // Sub-directories answer whether or not the family root resolved its own
        // default: `entity/signs/hanging/` is a material family on its own.
        let mut subdirs: Vec<&String> = entry
            .dirs
            .keys()
            .map(|(subdir, _)| subdir)
            .filter(|subdir| !subdir.is_empty())
            .collect();
        subdirs.sort();
        subdirs.dedup();
        for subdir in subdirs {
            if let Some(member) =
                ber_default_member(family, &entry.dirs, subdir.as_str(), dyes, woods)
            {
                palette.push((format!("{subdir}_{name}"), member));
            }
        }
    }
    for &(renderer, suffix) in BER_STANDALONE_MATERIALS {
        let member = if suffix.is_empty() {
            format!("entity/{renderer}")
        } else {
            format!("entity/{renderer}_{suffix}")
        };
        palette.push((renderer.to_owned(), member));
    }
    palette
}

/// The packed block-entity palette: renderer name -> archive path, resolved once
/// from the graphics artifact's sprite index (plus [`BER_PINNED_SPRITES`] for a
/// host that carries no artifact).
fn ber_palette() -> &'static BerPalette {
    use std::sync::OnceLock;
    static PALETTE: OnceLock<BerPalette> = OnceLock::new();
    PALETTE.get_or_init(|| {
        let catalogue = ber_entity_catalogue();
        let dyes = entity_sheet_dyes();
        let woods = entity_sheet_woods();
        let mut paths: BTreeMap<&'static str, &'static str> = BTreeMap::new();
        for (name, member) in derive_ber_palette(&catalogue, &dyes, &woods) {
            let path = intern_texture_path(&format!("{TEXTURE_ROOT}{member}.png"));
            paths.insert(intern_texture_path(&name), path);
        }
        let names = paths.keys().copied().collect();
        BerPalette { paths, names }
    })
}

/// Renderer names the packed block-entity palette serves, in name order — the
/// alternative to a hand-written list of the renderers this crate packs.
pub(crate) fn ber_palette_names() -> &'static [&'static str] {
    ber_palette().names.as_slice()
}

/// Texture path for a vanilla block-entity renderer (BER) by normalized
/// renderer name. Names may be supplied with or without `minecraft:`.
///
/// The answer comes from [`ber_palette`]: the sprite ids
/// `assets/vanilla_graphics_facts_1211.json` records for every atlas, grouped by
/// the texture family a renderer's `Material` lives in with the family's default
/// material selected. Nothing here retypes a path, so a family the artifact
/// grows and the dye/wood orders the defaults follow come from data. `None`
/// means neither the artifact nor the pinned sprite ids resolve a material for
/// that name — the no-fact path, never a guess.
pub fn ber_texture_path_for_name(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    ber_palette().paths.get(name).copied()
}

/// Highest protocol-767 particle id. `PROTOCOL767_PARTICLE_KINDS` ends here,
/// so the fallback index and the atlas loader enumerate the same range.
const MAX_PROTOCOL_PARTICLE_ID: u8 = 108;
/// The atlas `atlas_sources` files the particle sprites under.
const PARTICLE_ATLAS: &str = "particles";
/// `textures/`-relative directory the particle sprites live in.
const PARTICLE_SPRITE_DIRECTORY: &str = "particle/";
/// `ParticleTypes`' simple particles all share vanilla's `generic` sprite set,
/// so it is the answer for a kind the atlas does not name.
const GENERIC_PARTICLE_FAMILY: &str = "generic";

/// Sprite paths the protocol-767 particle palette names for `particle_id`.
///
/// Vanilla's authority for a particle's sprite sequence is its definition in
/// the pack stack — `assets/<ns>/particles/<id>.json`, whose `textures` array
/// [`parse_particle_frames`] reads and [`load_particle_atlas`] lays over this
/// answer. What is left here is the no-definition fallback: the sprite family
/// `vanilla_graphics_facts_1211.json`'s `atlas_sources/particles` carries under
/// the particle's own name (`explosion` -> `explosion_0..15`, `flame` ->
/// `flame`), in frame order, else the `generic` set vanilla registers for its
/// simple particles, else — with no atlas facts at all — the one sprite the
/// kind is named after. The frame sets are the jar's, so a particle the atlas
/// grows needs no edit here.
///
/// DEBT: the sprite-set *name* per `ParticleTypes` entry is a bytecode fact
/// (`ParticleTypes.<clinit>`'s `spriteSet` argument, which `particles/*.json`
/// mirrors) and no extracted section carries it yet, so the kinds whose set
/// name is not their registry name — `enchant` (`sga`), `explosion_emitter`
/// (`explosion`), `gust_emitter_*` (`gust`), `wax_on`/`wax_off` (`glitter`),
/// `crit`/`damage_indicator` (`critical_hit`), `electric_spark`/`enchanted_hit`/
/// `end_rod` (`spark`), `firework` (`spark`, reversed), `small_flame` (`flame`),
/// `bubble_column_up` (`bubble`), `instant_effect`/`entity_effect` (`effect`),
/// `cherry_leaves` (`cherry`), `glow` (`glitter`) and the
/// `dripping_*`/`falling_*`/`landing_*` groups (`drip_hang`/`drip_fall`/
/// `drip_land`) — answer the `generic` set or their own sprite here until
/// `tools/vanilla_graphics_facts.py` emits that section. A jar that ships
/// definitions — vanilla's and every modded pack's — overrides this answer, so
/// the gap only shows in the no-JAR placeholder atlas.
pub fn particle_texture_paths_for_id(particle_id: u16) -> &'static [&'static str] {
    particle_fallback_frames()
        .get(usize::from(particle_id))
        .copied()
        .unwrap_or(&[])
}

/// One fallback frame sequence per protocol particle id, resolved once.
fn particle_fallback_frames() -> &'static [&'static [&'static str]] {
    use std::sync::OnceLock;
    static FRAMES: OnceLock<Vec<&'static [&'static str]>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let members = world_facts::atlas_texture_members(PARTICLE_ATLAS);
        (0..=u16::from(MAX_PROTOCOL_PARTICLE_ID))
            .map(|particle_id| particle_fallback_frame(members, particle_id))
            .collect()
    })
}

/// The fallback sequence for one kind; see [`particle_texture_paths_for_id`].
fn particle_fallback_frame(members: &[String], particle_id: u16) -> &'static [&'static str] {
    use megu_client_mesh::ber_instancing::VanillaParticleKind;
    let Ok(id) = u8::try_from(particle_id) else {
        return &[];
    };
    let Some(kind) = VanillaParticleKind::from_protocol_id(id) else {
        return &[];
    };
    // The kind's own name first, then the name its definition is filed under:
    // `trial_spawner_detected_player`'s sheets are `trial_spawner_detection_*`.
    for family in [Some(kind.registry_name()), particle_definition_name(id)] {
        let Some(family) = family else { continue };
        let frames = particle_sprite_family(members, family);
        if !frames.is_empty() {
            return intern_particle_frames(&frames);
        }
    }
    let generic = particle_sprite_family(members, GENERIC_PARTICLE_FAMILY);
    if !generic.is_empty() {
        return intern_particle_frames(&generic);
    }
    // No atlas facts: name the sprite the kind is called, one placeholder.
    intern_particle_frames(&[format!(
        "assets/minecraft/textures/{PARTICLE_SPRITE_DIRECTORY}{}.png",
        kind.registry_name()
    )])
}

/// Member paths for one sprite family: the family sprite itself when the atlas
/// carries one, then its numbered frames in frame order (`explosion_0..15`).
fn particle_sprite_family(members: &[String], family: &str) -> Vec<String> {
    let frame_prefix = format!("{family}_");
    let mut exact: Vec<&str> = Vec::new();
    let mut numbered: Vec<(u32, &str)> = Vec::new();
    for member in members {
        let Some(sprite) = member.strip_prefix(PARTICLE_SPRITE_DIRECTORY) else {
            continue;
        };
        if sprite == family {
            exact.push(sprite);
        } else if let Some(frame) = sprite.strip_prefix(frame_prefix.as_str()) {
            if let Ok(number) = frame.parse::<u32>() {
                numbered.push((number, sprite));
            }
        }
    }
    numbered.sort_unstable();
    exact
        .into_iter()
        .chain(numbered.into_iter().map(|(_, sprite)| sprite))
        .map(|sprite| format!("assets/minecraft/textures/{PARTICLE_SPRITE_DIRECTORY}{sprite}.png"))
        .collect()
}

/// Interns one frame sequence, keeping the `&'static [&'static str]` contract
/// [`particle_texture_paths_for_id`] hands the atlas loader and its callers.
fn intern_particle_frames(paths: &[String]) -> &'static [&'static str] {
    let frames: Vec<&'static str> = paths.iter().map(|path| intern_texture_path(path)).collect();
    &*Box::leak(frames.into_boxed_slice())
}

/// CPU-side tightly packed atlas pixels and normalized UV rectangles.
///
/// Unlike the particle atlas this carries no `.mcmeta` tables: nothing
/// animated lands here in vanilla (`entity/conduit/wind`, the only animated
/// entity sheet, is not a `conduit` material — the palette resolves
/// `conduit/base`),
/// and the UVs are baked into a retained vertex staging pass, so adding a
/// frame window would need a tick threaded through `entity_appearance` first.
/// `mcmeta_animations_from_stack` is the helper a pack-driven follow-up would
/// reuse.
#[derive(Clone, Debug)]
pub struct VanillaEntityTextureAtlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    entity_uvs: Vec<Option<[f32; 4]>>,
    ber_uvs: BTreeMap<String, [f32; 4]>,
    /// Jar paths no layer decoded, filled with `procedural_pixels` instead —
    /// the observable record of the placeholder path (empty when the client
    /// JAR or a pack supplied every catalogued sprite).
    procedural_paths: Vec<String>,
}

impl VanillaEntityTextureAtlas {
    pub fn entity_uv(&self, entity_type_id: u16) -> Option<[f32; 4]> {
        self.entity_uvs
            .get(entity_type_id as usize)
            .copied()
            .flatten()
    }
    pub fn ber_uv(&self, name: &str) -> Option<[f32; 4]> {
        let path = ber_texture_path_for_name(name)?;
        self.ber_uvs.get(path).copied()
    }
    /// Sprite paths rendering procedural placeholder pixels.
    pub fn procedural_paths(&self) -> &[String] {
        &self.procedural_paths
    }
}

/// CPU-side particle atlas. `normalized_age` selects a frame across the
/// particle's authored sequence, clamped to `[0, 1]`.
///
/// A variant's PNG is packed whole (`pack_texture_map` keeps one rect per
/// file), so a `.mcmeta`-animated variant keeps its whole sheet in
/// [`frame_animations`](Self::frame_animations) and the per-tick frame window
/// is cut by [`particle_uv`](Self::particle_uv) — the same whole-sheet
/// narrowing the block atlas does with `SpriteAnimation::slot_rect_in`.
#[derive(Clone, Debug)]
pub struct VanillaParticleTextureAtlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    frames: Vec<Vec<[f32; 4]>>,
    /// Per particle id, per authored variant: the variant PNG's `.mcmeta`
    /// table. `None` for the usual single-frame sprite.
    frame_animations: Vec<Vec<Option<SpriteAnimation>>>,
    /// Sprite paths no layer decoded, filled with `procedural_pixels`.
    procedural_paths: Vec<String>,
}

impl VanillaParticleTextureAtlas {
    /// Sprite paths rendering procedural placeholder pixels.
    pub fn procedural_paths(&self) -> &[String] {
        &self.procedural_paths
    }

    /// The sprite rect for `particle_id` at `normalized_age`, narrowed to the
    /// frame the `.mcmeta` clock `anim_tick` selects when the variant
    /// animates. Without a table this is the whole PNG's rect.
    pub fn particle_uv(
        &self,
        particle_id: u16,
        normalized_age: f32,
        anim_tick: u64,
    ) -> Option<[f32; 4]> {
        let frames = self.frames.get(particle_id as usize)?;
        if frames.is_empty() {
            return None;
        }
        let t = if normalized_age.is_finite() {
            normalized_age.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let frame = ((t * frames.len() as f32).floor() as usize).min(frames.len() - 1);
        let rect = frames[frame];
        match self
            .frame_animations
            .get(particle_id as usize)
            .and_then(|variants| variants.get(frame))
            .and_then(Option::as_ref)
        {
            Some(animation) => {
                let (current, _, _) = animation.active_frame_at_tick(anim_tick);
                animation.slot_rect_in(rect, animation.frames()[current].index)
            }
            None => Some(rect),
        }
    }
}

fn procedural_pixels(path: &str, particle: bool) -> (u32, u32, Vec<u8>) {
    let mut hash = 0x811c9dc5u32;
    for b in path.bytes() {
        hash = (hash ^ u32::from(b)).wrapping_mul(0x01000193);
    }
    let color = [(hash >> 16) as u8, (hash >> 8) as u8, hash as u8];
    let (w, h) = (16, 16);
    let mut pixels = vec![0; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let d = (dx * dx + dy * dy).sqrt();
            let spark = particle
                && (path.contains("spark")
                    || path.contains("critical_hit")
                    || path.contains("explosion")
                    || path.contains("sonic_boom"));
            let spark_mask =
                dx.abs() <= 1.25 || dy.abs() <= 1.25 || (dx.abs() - dy.abs()).abs() <= 1.1;
            let alpha = if particle && spark {
                if spark_mask && d <= 8.0 {
                    255
                } else {
                    0
                }
            } else if particle {
                ((8.0 - d).clamp(0.0, 1.0) * 255.0) as u8
            } else {
                255
            };
            let i = (y * w + x) * 4;
            let shade = if particle {
                255
            } else if (x + y).is_multiple_of(5) {
                160
            } else {
                255
            };
            pixels[i] = (u16::from(color[0]) * shade / 255) as u8;
            pixels[i + 1] = (u16::from(color[1]) * shade / 255) as u8;
            pixels[i + 2] = (u16::from(color[2]) * shade / 255) as u8;
            pixels[i + 3] = alpha;
        }
    }
    (w as u32, h as u32, pixels)
}

/// `(width, height, RGBA8)` sprite texels — the decoded shape every visual
/// atlas consumer packs into a texture atlas.
pub type DecodedTexture = (u32, u32, Vec<u8>);

type DecodedSprite = DecodedTexture;
type VisualAtlas = (u32, u32, Vec<u8>, BTreeMap<String, [f32; 4]>);

const MAX_TEXTURE_ATLAS_BYTES: usize = 64 * 1024 * 1024;

fn pack_texture_map(sprites: BTreeMap<String, DecodedSprite>) -> VisualAtlas {
    let width = sprites
        .values()
        .map(|(w, _, _)| w + 2)
        .max()
        .unwrap_or(1)
        .max(2048)
        .next_power_of_two()
        .min(MAX_VISUAL_ATLAS_DIM);
    let height_limit =
        MAX_VISUAL_ATLAS_DIM.min((MAX_TEXTURE_ATLAS_BYTES / (width as usize * 4)) as u32);
    let mut sprites: Vec<_> = sprites.into_iter().collect();
    // Taller cells first keep shelves dense. The map's order breaks ties.
    sprites.sort_by_key(|(_, (_, h, _))| std::cmp::Reverse(*h));
    let mut placed = Vec::new();
    let (mut x, mut y, mut shelf) = (0, 0, 0);
    for (key, (w, h, pixels)) in sprites {
        let (cw, ch) = (w + 2, h + 2);
        if cw > width || ch > height_limit {
            continue;
        }
        let (next_x, next_y, next_shelf) = if x + cw > width {
            (0, y + shelf, 0)
        } else {
            (x, y, shelf)
        };
        if next_y + next_shelf.max(ch) > height_limit {
            continue;
        }
        placed.push((key, w, h, pixels, next_x, next_y));
        (x, y, shelf) = (next_x + cw, next_y, next_shelf.max(ch));
    }
    let height = (y + shelf).max(1);
    let mut rgba = vec![0; (width * height * 4) as usize];
    let mut rects = BTreeMap::new();
    for (key, w, h, pixels, x, y) in placed {
        let stride = width as usize * 4;
        let row_bytes = w as usize * 4;
        for row in 0..h + 2 {
            let source = row.saturating_sub(1).min(h - 1) as usize * row_bytes;
            let dst = (y + row) as usize * stride + (x + 1) as usize * 4;
            rgba[dst..dst + row_bytes].copy_from_slice(&pixels[source..source + row_bytes]);
            rgba.copy_within(dst..dst + 4, dst - 4);
            rgba.copy_within(dst + row_bytes - 4..dst + row_bytes, dst + row_bytes);
        }
        rects.insert(
            key,
            [
                (x + 1) as f32 / width as f32,
                (y + 1) as f32 / height as f32,
                (x + w + 1) as f32 / width as f32,
                (y + h + 1) as f32 / height as f32,
            ],
        );
    }
    (width, height, rgba, rects)
}

#[derive(Clone, Copy)]
pub(crate) enum AssetInput<'a> {
    Path(&'a Path),
    Bytes(&'a [u8]),
}

impl<'a> AssetInput<'a> {
    fn open(self, pack: bool, select: impl Fn(&str) -> bool) -> Result<AssetLayer<'a>, JarError> {
        match self {
            Self::Path(path) => AssetLayer::open(path, pack, select),
            Self::Bytes(bytes) => AssetLayer::from_bytes(bytes, pack, select),
        }
    }
}

/// Decode every requested sprite path from the pack stack, falling back to
/// [`procedural_pixels`] for paths no layer supplies. Returns the sprite map
/// plus the sorted list of paths that took the procedural fallback — the
/// observable record of the placeholder path AGENTS.md requires, so a missing
/// or unreadable client JAR can never pass as a clean negative result.
fn textures_from_stack(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
    paths: BTreeSet<String>,
    particle: bool,
) -> (BTreeMap<String, DecodedSprite>, Vec<String>) {
    let mut sprites = BTreeMap::new();
    let mut remaining = MAX_TEXTURE_ATLAS_BYTES;
    for (input, pack) in packs
        .iter()
        .rev()
        .map(|&input| (input, true))
        .chain(base.into_iter().map(|input| (input, false)))
    {
        let Ok(mut layer) = input.open(pack, |name| {
            paths.contains(name) && !sprites.contains_key(name)
        }) else {
            continue;
        };
        for name in layer.names().to_vec() {
            let Ok(bytes) = layer.read(&name, MAX_ENTRY_BYTES as usize) else {
                continue;
            };
            let Ok((w, h)) = check_png_budget(&bytes, remaining) else {
                continue;
            };
            // Allow room for both gutters inside an atlas with the same byte budget.
            if w > MAX_VISUAL_ATLAS_DIM - 2
                || h > MAX_VISUAL_ATLAS_DIM - 2
                || check_rgba_budget(
                    (w + 2).max(2048).next_power_of_two(),
                    h + 2,
                    MAX_TEXTURE_ATLAS_BYTES,
                )
                .is_err()
            {
                continue;
            }
            if let Ok(decoded) = decode_asset_png(&bytes) {
                remaining -= decoded.2.len();
                sprites.insert(name, decoded);
            }
        }
    }
    let mut procedural_paths = Vec::new();
    for path in paths {
        if !sprites.contains_key(&path) {
            sprites.insert(path.clone(), procedural_pixels(&path, particle));
            procedural_paths.push(path);
        }
    }
    (sprites, procedural_paths)
}

/// Decode fixed entity and BER textures, then apply packs in priority order.
pub fn load_vanilla_entity_atlas_from_jar_bytes(
    jar: &[u8],
    packs: &[&[u8]],
) -> VanillaEntityTextureAtlas {
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|p| AssetInput::Bytes(p))
        .collect();
    load_entity_atlas(Some(AssetInput::Bytes(jar)), &packs)
}

fn load_entity_atlas(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
) -> VanillaEntityTextureAtlas {
    let model_textures = representative_block_textures(base, packs);
    let members = entity_texture_member_index(base, packs);
    let mut sprite_paths: BTreeSet<String> = BTreeSet::new();
    for path in ber_palette_names()
        .iter()
        .filter_map(|name| ber_texture_path_for_name(name))
    {
        sprite_paths.insert(path.to_owned());
    }
    // Resolved member per protocol id, before the block-model remap: the
    // registry (and therefore `entity_texture_path_for_id`) records this
    // canonical member while the sprite itself may come from a model slot.
    // `None` — the no-fixed-texture entities — is recorded as `None`.
    let mut sprite_members: Vec<Option<String>> = Vec::with_capacity(130);
    let mut fact_members = 0usize;
    let mut state_driven: Vec<&'static str> = Vec::new();
    {
        let mut registry = entity_texture_path_registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in 0..130u16 {
            let name = megu_client_mesh::entity_rig::classify_entity_rig(id)
                .and_then(|spec| spec.name.strip_prefix("minecraft:"));
            let member = name
                .filter(|name| !entity_binds_no_entity_texture(name))
                .map(|name| {
                    if entity_texture_fact_member(name).is_some() {
                        fact_members += 1;
                    } else {
                        state_driven.push(name);
                    }
                    resolve_entity_texture_member(name, &members)
                        .unwrap_or_else(|| provisional_entity_texture_member(name))
                });
            registry.insert(
                id,
                member.as_ref().map(|member| intern_texture_path(member)),
            );
            let sprite = member.map(|member| {
                model_textures
                    .get(member.as_str())
                    .map_or_else(|| member.clone(), |path| path.clone())
            });
            if let Some(sprite) = &sprite {
                sprite_paths.insert(sprite.clone());
            }
            sprite_members.push(sprite);
        }
    }
    report_entity_texture_coverage(fact_members, &state_driven);
    let (sprites, procedural_paths) = textures_from_stack(base, packs, sprite_paths, false);
    let (width, height, rgba, rects) = pack_texture_map(sprites);
    let entity_uvs = sprite_members
        .iter()
        .map(|member| member.as_deref().and_then(|path| rects.get(path).copied()))
        .collect();
    let ber_uvs = ber_palette_names()
        .iter()
        .filter_map(|name| {
            let path = ber_texture_path_for_name(name)?;
            Some((path.to_owned(), *rects.get(path)?))
        })
        .collect();
    VanillaEntityTextureAtlas {
        width,
        height,
        rgba,
        entity_uvs,
        ber_uvs,
        procedural_paths,
    }
}

/// The fixed-size entity atlas supports a single representative texture.
/// Read the TNT side and no-map frame backs from the block model's textures.
fn representative_block_textures(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
) -> BTreeMap<&'static str, String> {
    use megu_client_mesh::model_baker::RawModelJson;
    let models = [
        (
            "assets/minecraft/models/block/tnt.json",
            "side",
            "assets/minecraft/textures/block/tnt_side.png",
        ),
        (
            "assets/minecraft/models/block/item_frame.json",
            "back",
            "assets/minecraft/textures/block/item_frame.png",
        ),
        (
            "assets/minecraft/models/block/glow_item_frame.json",
            "back",
            "assets/minecraft/textures/block/glow_item_frame.png",
        ),
    ];
    let mut paths = BTreeMap::new();
    for (input, pack) in packs
        .iter()
        .rev()
        .map(|&input| (input, true))
        .chain(base.into_iter().map(|input| (input, false)))
    {
        let Ok(mut layer) = input.open(pack, |name| {
            models.iter().any(|&(model, _, _)| model == name)
        }) else {
            continue;
        };
        for (name, slot, fallback) in models {
            if paths.contains_key(fallback)
                || layer
                    .names()
                    .binary_search_by(|key| key.as_str().cmp(name))
                    .is_err()
            {
                continue;
            }
            let model = layer
                .read(name, 64 * 1024)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|text| RawModelJson::parse(&text).ok());
            if let Some(path) = model
                .as_ref()
                .and_then(|model| model_texture_path(&model.textures, slot))
            {
                paths.insert(fallback, path);
            }
        }
        if paths.len() == models.len() {
            break;
        }
    }
    paths
}

fn model_texture_path<'a>(
    textures: &'a BTreeMap<String, String>,
    mut slot: &'a str,
) -> Option<String> {
    // A texture alias can have at most one edge per map entry.
    for _ in 0..textures.len() {
        let value = textures.get(slot)?;
        if let Some(alias) = value.strip_prefix('#') {
            slot = alias;
        } else {
            return texture_resource_path(value, "");
        }
    }
    None
}

/// Decode particle frames in the order specified by the winning particle definition.
pub fn load_vanilla_particle_atlas_from_jar_bytes(
    jar: &[u8],
    packs: &[&[u8]],
) -> VanillaParticleTextureAtlas {
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|p| AssetInput::Bytes(p))
        .collect();
    load_particle_atlas(Some(AssetInput::Bytes(jar)), &packs)
}

pub(crate) fn load_visual_atlases_from_paths(
    jar: Option<&Path>,
    packs: &[PathBuf],
) -> (VanillaEntityTextureAtlas, VanillaParticleTextureAtlas) {
    let base = jar.map(AssetInput::Path);
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|path| AssetInput::Path(path))
        .collect();
    (
        load_entity_atlas(base, &packs),
        load_particle_atlas(base, &packs),
    )
}

/// The name a particle's definition is filed under: its registry name, except
/// where the sprite sheets it names are filed under a shorter one.
fn particle_definition_name(id: u8) -> Option<&'static str> {
    use megu_client_mesh::ber_instancing::VanillaParticleKind;
    Some(
        match VanillaParticleKind::from_protocol_id(id)?.registry_name() {
            "trial_spawner_detected_player" => "trial_spawner_detection",
            "trial_spawner_detected_player_ominous" => "trial_spawner_detection_ominous",
            name => name,
        },
    )
}

fn particle_definition_path(id: u8) -> Option<String> {
    Some(format!(
        "assets/minecraft/particles/{}.json",
        particle_definition_name(id)?
    ))
}

fn parse_particle_frames(bytes: &[u8]) -> Option<Vec<String>> {
    let json = megu_core::json::parse_json(std::str::from_utf8(bytes).ok()?).ok()?;
    let frames = json.get("textures")?.as_array()?;
    if frames.is_empty() || frames.len() > 64 {
        return None;
    }
    frames
        .iter()
        .map(|frame| texture_resource_path(frame.as_str()?, "particle/"))
        .collect()
}

fn texture_resource_path(id: &str, family: &str) -> Option<String> {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    if !valid_mod_namespace(namespace)
        || path.len() > 256
        || validate_entry_name(path).is_err()
        || !path
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"/_.-".contains(&b))
    {
        return None;
    }
    Some(format!("assets/{namespace}/textures/{family}{path}.png"))
}

fn load_particle_atlas(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
) -> VanillaParticleTextureAtlas {
    let mut frames: Vec<Vec<String>> = (0..=u16::from(MAX_PROTOCOL_PARTICLE_ID))
        .map(|id| {
            particle_texture_paths_for_id(id)
                .iter()
                .map(|p| (*p).to_owned())
                .collect()
        })
        .collect();
    let definitions: BTreeMap<_, _> = (0..=MAX_PROTOCOL_PARTICLE_ID)
        .filter_map(|id| Some((particle_definition_path(id)?, usize::from(id))))
        .collect();
    for (input, pack) in base
        .into_iter()
        .map(|input| (input, false))
        .chain(packs.iter().map(|&input| (input, true)))
    {
        let Ok(mut layer) = input.open(pack, |name| definitions.contains_key(name)) else {
            continue;
        };
        for name in layer.names().to_vec() {
            if let Some(sequence) = layer
                .read(&name, 64 * 1024)
                .ok()
                .and_then(|bytes| parse_particle_frames(&bytes))
            {
                frames[definitions[&name]] = sequence;
            }
        }
    }
    let paths = frames.iter().flatten().cloned().collect();
    let (sprites, procedural_paths) = textures_from_stack(base, packs, paths, true);
    // Whole-PNG packing means an animated variant has to keep its `.mcmeta`
    // table so the consumer can cut the frame window itself
    // (`particle/vibration` is 18x126, seven 18x18 frames).
    let animations = mcmeta_animations_from_stack(base, packs, &sprites);
    let (width, height, rgba, rects) = pack_texture_map(sprites);
    let mut frame_rects = Vec::with_capacity(frames.len());
    let mut frame_animations = Vec::with_capacity(frames.len());
    for sequence in frames {
        let mut rects_out = Vec::new();
        let mut animations_out = Vec::new();
        for path in sequence {
            if let Some(rect) = rects.get(&path).copied() {
                rects_out.push(rect);
                animations_out.push(animations.get(&path).cloned());
            }
        }
        frame_rects.push(rects_out);
        frame_animations.push(animations_out);
    }
    VanillaParticleTextureAtlas {
        width,
        height,
        rgba,
        frames: frame_rects,
        frame_animations,
        procedural_paths,
    }
}

/// Sprite file a `.mcmeta` belongs to: `<path>.png.mcmeta` and
/// `<path>.rgba.mcmeta` both resolve to their `<path>.png` / `<path>.rgba`
/// sibling, which is the key `textures_from_stack` decodes under.
fn mcmeta_sprite_stem(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".mcmeta")?;
    (stem.ends_with(".png") || stem.ends_with(".rgba")).then_some(stem)
}

/// `.mcmeta` animation tables for the decoded `sprites`, highest-priority
/// pack first — the whole-sheet sibling of the block atlas's per-sprite
/// tables. Sprites without a section are absent from the result (their
/// consumer keeps the whole rect), and a malformed document is ignored
/// rather than failing the atlas load.
fn mcmeta_animations_from_stack(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
    sprites: &BTreeMap<String, (u32, u32, Vec<u8>)>,
) -> BTreeMap<String, SpriteAnimation> {
    let mut animations: BTreeMap<String, SpriteAnimation> = BTreeMap::new();
    for (input, pack) in packs
        .iter()
        .rev()
        .map(|&input| (input, true))
        .chain(base.into_iter().map(|input| (input, false)))
    {
        let Ok(mut layer) = input.open(pack, |name| {
            mcmeta_sprite_stem(name)
                .is_some_and(|stem| sprites.contains_key(stem) && !animations.contains_key(stem))
        }) else {
            continue;
        };
        for name in layer.names().to_vec() {
            let Some(stem) = mcmeta_sprite_stem(&name) else {
                continue;
            };
            let Some((width, height, _)) = sprites.get(stem) else {
                continue;
            };
            if animations.contains_key(stem) {
                continue;
            }
            let Ok(bytes) = layer.read(&name, MAX_ENTRY_BYTES as usize) else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            if let Ok(Some(animation)) = animation_from_mcmeta(text, *width, *height) {
                animations.insert(stem.to_owned(), animation);
            }
        }
    }
    animations
}

// ---------------------------------------------------------------------------
// Vanilla atlas documents (`assets/<ns>/atlases/*.json`)
//
// The data-driven replacement for hand-maintained sprite lists: the atlas
// *document* is itself a layered resource, so the highest-priority pack
// containing `atlases/<name>.json` supplies it, and every sprite source
// inside (`directory`, `single`, `filter`, `unstitch`,
// `paletted_permutations`) resolves against the same high-to-low pack stack
// — exactly vanilla's `ResourceManager` semantics. `paletted_permutations`
// is how every Armor Trim pattern × material sprite (`coast_iron`,
// `sentry_gold`, `silence_amethyst`, ...) is synthesized from the JAR's own
// palette documents; no trim colours or pattern lists are compiled in.
// ---------------------------------------------------------------------------

/// Per-member read cap for atlas resolution — the same 8 MiB bound the
/// `ZipSliceIndex` provider in `atlas_definition` applies.
const MAX_ATLAS_MEMBER_BYTES: usize = 8 * 1024 * 1024;

/// [`AtlasAssetProvider`] over the same base-JAR + resource-pack stack the
/// other visual loaders walk: packs highest-priority-first, the base JAR
/// last. Member reads resolve highest-priority-wins like vanilla's layered
/// `ResourceManager`; [`Self::for_each_member`] exposes the deduplicated
/// union of every layer's `assets/` names so `directory` sources enumerate
/// exactly like vanilla's resource listing.
struct StackAtlasProvider<'a> {
    /// High-to-low priority order. `RefCell` because [`AssetLayer::read`]
    /// seeks through the archive handle; resolution is single-threaded.
    layers: Vec<RefCell<AssetLayer<'a>>>,
}

impl<'a> StackAtlasProvider<'a> {
    /// Open every layer; a layer that fails to index is recorded in
    /// `skipped` and dropped — the same fail-observable skip
    /// `textures_from_stack` applies, never a silent fallback.
    fn open(
        base: Option<AssetInput<'a>>,
        packs: &[AssetInput<'a>],
        skipped: &mut Vec<(String, String)>,
    ) -> Self {
        let mut layers = Vec::new();
        for (index, (input, pack)) in packs
            .iter()
            .rev()
            .map(|&input| (input, true))
            .chain(base.into_iter().map(|input| (input, false)))
            .enumerate()
        {
            match input.open(pack, |name| name.starts_with("assets/")) {
                Ok(layer) => layers.push(RefCell::new(layer)),
                Err(error) => skipped.push((format!("atlas layer {index}"), error.to_string())),
            }
        }
        Self { layers }
    }
}

impl AtlasAssetProvider for StackAtlasProvider<'_> {
    fn for_each_member(&self, visit: &mut dyn FnMut(&str)) {
        let names: BTreeSet<String> = self
            .layers
            .iter()
            .flat_map(|layer| layer.borrow().names().to_vec())
            .collect();
        for name in names {
            visit(&name);
        }
    }

    fn read_member(&self, name: &str) -> Result<Vec<u8>, String> {
        for layer in &self.layers {
            let mut layer = layer.borrow_mut();
            if layer
                .names()
                .binary_search_by(|key| key.as_str().cmp(name))
                .is_ok()
            {
                return layer
                    .read(name, MAX_ATLAS_MEMBER_BYTES)
                    .map_err(|error| error.to_string());
            }
        }
        Err(format!("member not present: {name}"))
    }
}

/// Canonical `assets/<ns>/atlases/<path>.json` member for an atlas
/// reference. Accepts the bare stem (`armor_trims`), a namespaced id
/// (`mymod:custom`), an `atlases/`-relative path (`atlases/custom.json`)
/// or a full member path (`assets/mymod/atlases/custom.json`).
fn atlas_document_member(atlas: &str) -> Option<String> {
    let atlas = atlas.trim();
    if atlas.is_empty() || atlas.len() > 512 {
        return None;
    }
    if let Some(rest) = atlas.strip_prefix("assets/") {
        let ok = rest.ends_with(".json")
            && rest
                .split('/')
                .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
            && !rest.contains('\\');
        return ok.then(|| format!("assets/{rest}"));
    }
    if let Some(rest) = atlas.strip_prefix("atlases/") {
        let stem = rest.strip_suffix(".json").unwrap_or(rest);
        return (!stem.is_empty() && !stem.contains('/'))
            .then(|| format!("assets/minecraft/atlases/{stem}.json"));
    }
    let (namespace, path) = atlas.split_once(':').unwrap_or(("minecraft", atlas));
    let path = path.strip_suffix(".json").unwrap_or(path);
    let ns_ok = !namespace.is_empty()
        && namespace.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        });
    let path_ok = !path.is_empty()
        && path.len() <= 256
        && path
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
        && path.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.' | b'/')
        });
    (ns_ok && path_ok).then(|| format!("assets/{namespace}/atlases/{path}.json"))
}

/// Decode one `Texture` sprite member back through the layered provider
/// under the shared [`MAX_TEXTURE_ATLAS_BYTES`] budget. Every failure lands
/// in the report — a corrupt sprite is observable, never a silent blank.
fn decode_atlas_member(
    provider: &StackAtlasProvider<'_>,
    member: &str,
    remaining: &mut usize,
    report: &mut AtlasResolveReport,
    sprite: &str,
) -> Option<DecodedTexture> {
    let bytes = provider
        .read_member(member)
        .map_err(|reason| report.skipped.push((member.to_owned(), reason)))
        .ok()?;
    check_png_budget(&bytes, *remaining)
        .map_err(|reason| report.skipped.push((sprite.to_owned(), reason)))
        .ok()?;
    let (width, height, rgba) = decode_asset_png(&bytes)
        .map_err(|reason| report.skipped.push((sprite.to_owned(), reason)))
        .ok()?;
    *remaining = remaining.saturating_sub(rgba.len());
    Some((width, height, rgba))
}

/// Materialize [`AtlasSprite`]s into decoded texels: synthesized `Pixels`
/// sprites pass through; `Texture` sprites are read back through the same
/// layered provider and PNG-decoded. A sprite that cannot be decoded
/// becomes the canonical missingno checkerboard with a report entry.
fn decode_atlas_sprites(
    provider: &StackAtlasProvider<'_>,
    resolved: BTreeMap<String, AtlasSprite>,
    report: &mut AtlasResolveReport,
) -> BTreeMap<String, DecodedTexture> {
    let missingno = megu_client_mesh::atlas_definition::missingno_rgba_16x16();
    let mut remaining = MAX_TEXTURE_ATLAS_BYTES;
    let mut sprites = BTreeMap::new();
    for (id, sprite) in resolved {
        let decoded = match sprite {
            AtlasSprite::Pixels {
                width,
                height,
                rgba,
            } => Some((width, height, rgba)),
            AtlasSprite::Texture { member } => {
                decode_atlas_member(provider, &member, &mut remaining, report, &id)
            }
        };
        match decoded {
            Some((width, height, rgba)) => {
                sprites.insert(id, (width, height, rgba));
            }
            None => {
                report
                    .missingno
                    .push((id.clone(), "sprite decode failed".to_owned()));
                sprites.insert(id, (16, 16, missingno.to_vec()));
            }
        }
    }
    sprites
}

/// Resolve one `atlases/*.json` document across the base JAR and pack
/// stack and decode every produced sprite. The document itself is a
/// layered resource: the highest-priority layer containing it wins, and
/// each sprite source inside resolves against the same stack. Returns the
/// decoded sprite map plus the [`AtlasResolveReport`] ledger — missingno
/// fallbacks, skipped sources and layer failures are always observable.
/// `packs` must be in vanilla low-to-high priority order and already
/// truncated by [`prioritized_packs`].
pub(crate) fn resolve_vanilla_atlas_with_report(
    atlas: &str,
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
) -> (BTreeMap<String, DecodedTexture>, AtlasResolveReport) {
    let mut report = AtlasResolveReport::default();
    let provider = StackAtlasProvider::open(base, packs, &mut report.skipped);
    let sprites = BTreeMap::new();
    let Some(member) = atlas_document_member(atlas) else {
        report
            .skipped
            .push((atlas.to_owned(), "invalid atlas reference".to_owned()));
        return (sprites, report);
    };
    let bytes = match provider.read_member(&member) {
        Ok(bytes) => bytes,
        Err(reason) => {
            report.skipped.push((member, reason));
            return (sprites, report);
        }
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(_) => {
            report
                .skipped
                .push((member, "atlas document is not UTF-8".to_owned()));
            return (sprites, report);
        }
    };
    let resolved = match resolve_atlas_document(atlas, text, &provider, &mut report) {
        Ok(resolved) => resolved,
        Err(error) => {
            report.skipped.push((atlas.to_owned(), error.to_string()));
            return (sprites, report);
        }
    };
    (decode_atlas_sprites(&provider, resolved, &mut report), report)
}

/// Armor Trim atlas (`assets/minecraft/atlases/armor_trims.json`) decoded
/// from `jar` with `packs` layered over it — `packs` is in vanilla
/// low-to-high input order, the same convention
/// [`load_vanilla_entity_atlas_from_jar_bytes`] uses. Every
/// `paletted_permutations` pattern × material sprite is synthesized from
/// the archive's own palette documents.
pub fn load_armor_trim_atlas_from_jar_bytes(
    jar: &[u8],
    packs: &[&[u8]],
) -> (BTreeMap<String, DecodedTexture>, AtlasResolveReport) {
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|&p| AssetInput::Bytes(p))
        .collect();
    load_armor_trim_atlas_from_jar_and_packs(Some(AssetInput::Bytes(jar)), &packs)
}

/// Path-based sibling of [`load_armor_trim_atlas_from_jar_bytes`].
pub fn load_armor_trim_atlas_from_paths(
    jar: Option<&Path>,
    packs: &[PathBuf],
) -> (BTreeMap<String, DecodedTexture>, AtlasResolveReport) {
    let base = jar.map(AssetInput::Path);
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|path| AssetInput::Path(path.as_path()))
        .collect();
    load_armor_trim_atlas_from_jar_and_packs(base, &packs)
}

/// `armor_trims` entry point over already-opened [`AssetInput`] layers.
pub(crate) fn load_armor_trim_atlas_from_jar_and_packs(
    base: Option<AssetInput<'_>>,
    packs: &[AssetInput<'_>],
) -> (BTreeMap<String, DecodedTexture>, AtlasResolveReport) {
    resolve_vanilla_atlas_with_report("armor_trims", base, packs)
}

/// Resolve any `atlases/*.json` (`blocks`, `items`, `armor_trims`,
/// `decorated_pot`, `banner_patterns`, `shield_patterns`, ...) through the
/// same layered document + sprite-source path, decoding every produced
/// sprite. `packs` is in vanilla low-to-high input order.
pub fn resolve_vanilla_atlas_from_jar_bytes(
    atlas: &str,
    jar: &[u8],
    packs: &[&[u8]],
) -> (BTreeMap<String, DecodedTexture>, AtlasResolveReport) {
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|&p| AssetInput::Bytes(p))
        .collect();
    resolve_vanilla_atlas_with_report(atlas, Some(AssetInput::Bytes(jar)), &packs)
}

/// Path-based sibling of [`resolve_vanilla_atlas_from_jar_bytes`].
pub fn resolve_vanilla_atlas_from_paths(
    atlas: &str,
    jar: Option<&Path>,
    packs: &[PathBuf],
) -> (BTreeMap<String, DecodedTexture>, AtlasResolveReport) {
    let base = jar.map(AssetInput::Path);
    let packs: Vec<_> = prioritized_packs(packs)
        .iter()
        .map(|path| AssetInput::Path(path.as_path()))
        .collect();
    resolve_vanilla_atlas_with_report(atlas, base, &packs)
}

// ---------------------------------------------------------------------------
// Clean-room RFC 1951 inflate (shared shape with client-port's shaderpack
// reader; private there, so this lane keeps its own copy)
// ---------------------------------------------------------------------------

/// Inflate `input` (raw DEFLATE) into at most `limit` bytes. Output is
/// capped at `limit` so a hostile stream cannot expand unboundedly.
#[cfg(test)]
mod tests {
    use super::*;
    use megu_client_mesh::asset_pipeline::CompiledAssetBundle;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

    fn test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "megu-mod-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&dir).expect("test directory created");
        dir
    }

    // One valid 1x1 RGBA PNG with the non-fallback pixel [66,160,208,255].
    const CREATE_PNG: [u8; 70] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 112, 90, 112, 225,
        63, 0, 5, 140, 2, 178, 39, 213, 187, 120, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    /// Every `entity_default_textures` constant is exactly the member
    /// production resolves, even when the pack index also holds the
    /// convention-shaped sheet the retired scan would have preferred. This
    /// fails against the hand-table path for every row whose fact is not
    /// `entity/<name>/<name>.png` (`armor_stand`, `giant`, `shulker_bullet`,
    /// the minecart family, ...).
    #[test]
    #[cfg(megu_vanilla_data)]
    fn entity_texture_facts_beat_the_directory_convention() {
        let facts = world_facts::active()
            .expect("assets/vanilla_world_facts_1211.json must be generated for the wave build");
        let mut checked = 0usize;
        for id in 0..130u16 {
            let name = megu_client_mesh::entity_rig::classify_entity_rig(id)
                .and_then(|spec| spec.name.strip_prefix("minecraft:"))
                .expect("ids 0..130 classify");
            let Some(world_facts::EntityDefaultTexture::Constant(member)) =
                facts.entity_default_texture(name)
            else {
                continue;
            };
            checked += 1;
            let expected = format!("assets/minecraft/textures/{member}.png");
            // Traps: every convention-shaped member the fallback would try
            // before the artifact's own answer.
            let members: BTreeSet<String> = [
                expected.clone(),
                format!("assets/minecraft/textures/entity/{name}/{name}.png"),
                format!("assets/minecraft/textures/entity/{name}.png"),
                format!("assets/minecraft/textures/block/{name}.png"),
                format!("assets/minecraft/textures/item/{name}.png"),
                format!("assets/minecraft/textures/painting/{name}.png"),
                format!("assets/minecraft/textures/map/{name}.png"),
            ]
            .into_iter()
            .collect();
            assert_eq!(
                resolve_entity_texture_member(name, &members).as_deref(),
                Some(expected.as_str()),
                "entity {name} (id {id}) must resolve to its entity_default_textures constant"
            );
            // No pack index at all: the fact still answers, which is what
            // `entity_texture_path_for_id` needs before the atlas is built.
            assert_eq!(
                resolve_entity_texture_member(name, &BTreeSet::new()).as_deref(),
                Some(expected.as_str()),
                "entity {name} (id {id}) needs no member index for a fixed sheet"
            );
        }
        assert!(
            checked >= 70,
            "the artifact carried only {checked} constant entity textures"
        );
        assert_eq!(entity_texture_path_for_id(130), None);
        assert_eq!(entity_texture_path_for_id(u16::MAX), None);
    }

    /// Small oracle rows: the four state-sheet rows the artifact already covers
    /// (retired from the state-gap set), the armor-stand sheet whose directory
    /// is not its entity name, and the allay constant. Each answer comes from
    /// `entity_default_textures`, not from a scan.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn fact_covered_sheets_are_the_pinned_vanilla_members() {
        for (name, expected) in [
            (
                "armor_stand",
                "assets/minecraft/textures/entity/armorstand/wood.png",
            ),
            (
                "giant",
                "assets/minecraft/textures/entity/zombie/zombie.png",
            ),
            (
                "leash_knot",
                "assets/minecraft/textures/entity/lead_knot.png",
            ),
            (
                "fishing_bobber",
                "assets/minecraft/textures/entity/fishing_hook.png",
            ),
            (
                "shulker_bullet",
                "assets/minecraft/textures/entity/shulker/spark.png",
            ),
            (
                "mooshroom",
                "assets/minecraft/textures/entity/cow/red_mooshroom.png",
            ),
            ("allay", "assets/minecraft/textures/entity/allay/allay.png"),
        ] {
            assert_eq!(
                resolve_entity_texture_member(name, &BTreeSet::new()).as_deref(),
                Some(expected),
                "entity {name}"
            );
        }
    }

    /// Where the artifact says `state`/`choice`, vanilla resolves the sheet
    /// from entity state and the load-time caller has none: resolution keeps
    /// the artifact's ordered candidates intact but never guesses one as the
    /// default, and the rabbit row (a fixed sheet contradicted by
    /// `mob_variants.rabbit`) is never taken as the killer-bunny sheet.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn state_driven_entities_do_not_guess_among_candidates() {
        let facts = world_facts::active()
            .expect("assets/vanilla_world_facts_1211.json must be generated for the wave build");
        let Some(world_facts::EntityDefaultTexture::Candidates(candidates)) =
            facts.entity_default_texture("arrow")
        else {
            panic!("arrow must stay a choice row with its ordered candidates");
        };
        assert_eq!(
            candidates.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "entity/projectiles/tipped_arrow",
                "entity/projectiles/arrow"
            ],
            "candidate order is the artifact's, untouched"
        );
        let arrow_members: BTreeSet<String> = [
            "assets/minecraft/textures/entity/projectiles/tipped_arrow.png",
            "assets/minecraft/textures/entity/projectiles/arrow.png",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            resolve_entity_texture_member("arrow", &arrow_members).as_deref(),
            Some("assets/minecraft/textures/entity/projectiles/arrow.png"),
            "the first candidate is not a default; the convention finds the plain arrow sheet"
        );

        assert_eq!(
            facts.entity_default_texture("rabbit"),
            Some(world_facts::EntityDefaultTexture::StateDriven),
            "a constant row contradicted by mob_variants.rabbit is downgraded"
        );
        let rabbit_members: BTreeSet<String> = ["black", "brown", "toast", "white"]
            .into_iter()
            .map(|stem| format!("assets/minecraft/textures/entity/rabbit/{stem}.png"))
            .collect();
        assert_ne!(
            resolve_entity_texture_member("rabbit", &rabbit_members).as_deref(),
            Some("assets/minecraft/textures/entity/rabbit/toast.png"),
            "the killer-bunny sheet is not every rabbit's texture"
        );
    }

    /// Entities whose sheet vanilla resolves from state (see
    /// [`state_gap_sheet_member`]); the artifact marks each row `state`, so the
    /// oracle row test is the only reader.
    #[cfg(megu_vanilla_data)]
    const STATE_GAP_ENTITIES: &[&str] = &[
        "eye_of_ender",
        "fireball",
        "mooshroom",
        "painting",
        "player",
        "potion",
        "small_fireball",
        "tnt",
        "tropical_fish",
    ];

    /// The hand tables may only name entities the artifact leaves
    /// state-driven. A row the artifact starts covering must be deleted from
    /// the table, so the two can never disagree about vanilla.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn entity_texture_tables_only_cover_state_rows() {
        let facts = world_facts::active()
            .expect("assets/vanilla_world_facts_1211.json must be generated for the wave build");
        for name in STATE_GAP_ENTITIES
            .iter()
            .chain(ENTITY_TEXTURE_DEFAULT_STEM.iter().map(|(name, _)| name))
        {
            match facts.entity_default_texture(name) {
                Some(world_facts::EntityDefaultTexture::Constant(member)) => panic!(
                    "{name} is covered by entity_default_textures ({member}); delete the hand row"
                ),
                Some(_) => {}
                None => panic!("{name} has no entity_default_textures row"),
            }
        }
    }

    /// The nine state rows are the pinned 1.21.1 sheets: each one is built from
    /// its texture family plus the renderer's own default-state token, and the
    /// answer is the member the old path table carried.
    #[test]
    fn state_gap_sheets_are_the_pinned_vanilla_members() {
        for (name, expected) in [
            ("painting", "painting/kebab"),
            ("player", "entity/player/wide/steve"),
            ("tnt", "block/tnt_side"),
            ("potion", "item/splash_potion"),
            ("fireball", "item/fire_charge"),
            ("small_fireball", "item/fire_charge"),
            ("eye_of_ender", "item/ender_eye"),
            ("tropical_fish", "entity/fish/tropical_a"),
            ("mooshroom", "entity/cow/red_mooshroom"),
        ] {
            assert_eq!(
                state_gap_sheet_member(name),
                Some(expected.to_owned()),
                "state-gap sheet for {name}"
            );
            assert_eq!(
                state_gap_alias_member(name).map(str::to_owned),
                Some(format!("{}{}.png", TEXTURE_ROOT, expected)),
                "state-gap archive path for {name}"
            );
        }
        assert_eq!(state_gap_sheet_member("allay"), None);
        assert_eq!(state_gap_alias_member("allay"), None);
    }

    /// The packed block-entity palette is the artifact's, not a retyped list:
    /// every renderer the crate packs resolves to the material vanilla's own
    /// loader files that family's default under, and the names come out of the
    /// same derivation.
    #[test]
    fn ber_palette_resolves_the_pinned_vanilla_materials() {
        for (name, expected) in [
            ("chest", "entity/chest/normal"),
            ("trapped_chest", "entity/chest/trapped"),
            ("ender_chest", "entity/chest/ender"),
            ("shulker", "entity/shulker/shulker"),
            ("bed", "entity/bed/red"),
            ("sign", "entity/signs/oak"),
            ("hanging_sign", "entity/signs/hanging/oak"),
            ("banner", "entity/banner_base"),
            ("bell", "entity/bell/bell_body"),
            ("enchanting_table", "entity/enchanting_table_book"),
            ("beacon", "entity/beacon_beam"),
            ("conduit", "entity/conduit/base"),
            ("decorated_pot", "entity/decorated_pot/decorated_pot_base"),
            ("end_portal", "entity/end_portal"),
            ("end_gateway", "entity/end_gateway_beam"),
        ] {
            let path = format!("{}{}.png", TEXTURE_ROOT, expected);
            assert_eq!(
                ber_texture_path_for_name(name).map(str::to_owned),
                Some(path.clone()),
                "renderer {name} material"
            );
            assert_eq!(
                ber_texture_path_for_name(&format!("minecraft:{name}")).map(str::to_owned),
                Some(path),
                "renderer {name} accepts the namespaced spelling"
            );
            assert!(
                ber_palette_names().contains(&name),
                "renderer {name} is in the packed palette"
            );
        }
        assert_eq!(ber_texture_path_for_name("no_such_renderer"), None);
    }

    /// The palette is derived from the sprite index, so a catalogue the vanilla
    /// artifact does not carry still resolves: an extra family, its left/right
    /// materials, a dye-parameterised family and a wood-parameterised one with
    /// sub-directories all come out of the same rules.
    #[test]
    fn ber_palette_derives_unlisted_families_from_a_synthetic_catalogue() {
        let catalogue: BTreeSet<String> = [
            "entity/kiln/kiln_base",
            "entity/kiln/kiln_base_left",
            "entity/kiln/kiln_base_right",
            "entity/kiln/kiln_lit",
            "entity/kiln/kiln_lit_left",
            "entity/kiln/kiln_lit_right",
            "entity/bed/black",
            "entity/bed/red",
            "entity/signs/crimson",
            "entity/signs/hanging/crimson",
            "entity/signs/hanging/oak",
            "entity/signs/oak",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let dyes = vec!["black".to_owned(), "red".to_owned()];
        let woods = vec!["oak".to_owned(), "crimson".to_owned()];
        let palette: BTreeMap<String, String> =
            derive_ber_palette(&catalogue, &dyes, &woods)
                .into_iter()
                .collect();
        assert_eq!(
            palette.get("kiln").map(String::as_str),
            Some("entity/kiln/kiln_base"),
            "a family the artifact never listed still resolves its default stem"
        );
        assert_eq!(
            palette.get("lit_kiln").map(String::as_str),
            Some("entity/kiln/kiln_lit"),
            "a left/right-tiled family contributes its other materials"
        );
        assert_eq!(
            palette.get("bed").map(String::as_str),
            Some("entity/bed/red"),
            "the default dye wins over the alphabetically first one"
        );
        assert_eq!(
            palette.get("sign").map(String::as_str),
            Some("entity/signs/oak"),
            "the first wood in registration order is the sign default"
        );
        assert_eq!(
            palette.get("hanging_sign").map(String::as_str),
            Some("entity/signs/hanging/oak"),
            "a sub-directory contributes its own default"
        );
    }

    #[test]
    fn modded_entity_texture_outside_the_vanilla_table_resolves() {
        let jar = stored_zip(&[
            ("assets/mymod/textures/entity/alpaca.png", &CREATE_PNG),
            (
                "assets/mymod/textures/entity/alpaca/saddle.png",
                &CREATE_PNG,
            ),
            ("assets/mymod/textures/block/alpaca_wool.png", &CREATE_PNG),
            ("assets/mymod/models/entity/alpaca.json", b"{}"),
        ]);

        // Only `textures/entity/**/*.png` in the requested namespace scans;
        // a Mod's block textures and models stay out of the entity set.
        assert_eq!(
            scan_namespace_entity_textures_from_bytes(&jar, "mymod").unwrap(),
            vec![
                "assets/mymod/textures/entity/alpaca.png".to_owned(),
                "assets/mymod/textures/entity/alpaca/saddle.png".to_owned(),
            ]
        );
        assert!(scan_namespace_entity_textures_from_bytes(&jar, "othermod")
            .unwrap()
            .is_empty());

        // The reference forms a Mod resource location takes all resolve to
        // the same entry, and the vanilla table is untouched.
        let expected = "assets/mymod/textures/entity/alpaca.png";
        for reference in [
            "mymod:alpaca",
            "mymod:textures/entity/alpaca.png",
            "mymod:alpaca.png",
        ] {
            assert_eq!(
                namespace_entity_texture_path(reference).as_deref(),
                Some(expected),
                "{reference}"
            );
            assert_eq!(
                mod_entity_texture_path(&[&jar[..]], reference).as_deref(),
                Some(expected),
                "{reference}"
            );
        }
        assert_eq!(
            namespace_entity_texture_path("alpaca").as_deref(),
            Some("assets/minecraft/textures/entity/alpaca.png")
        );
        assert_eq!(
            mod_entity_texture_path(&[&jar[..]], "mymod:alpaca/missing"),
            None
        );
        // The resolver derives the same member the loaded atlas records.
        let members: BTreeSet<String> = ["assets/minecraft/textures/entity/armadillo.png"]
            .iter()
            .map(|path| path.to_string())
            .collect();
        assert_eq!(
            resolve_entity_texture_member("armadillo", &members).as_deref(),
            Some("assets/minecraft/textures/entity/armadillo.png")
        );

        // Fail-closed references: traversal, an empty path, a second colon,
        // an invalid namespace or a backslash never reach a pack reader.
        for bad in [
            "mymod:",
            "mymod:..",
            "mymod:../alpaca",
            "mymod:alpaca/../../secret",
            "mymod:textures/entity/../alpaca.png",
            "mymod:a\\b",
            "mymod:a:b",
            "",
            ":alpaca",
            "bad namespace:alpaca",
        ] {
            assert_eq!(namespace_entity_texture_path(bad), None, "{bad:?}");
        }
        assert!(scan_namespace_entity_textures_from_bytes(&jar, "../mymod").is_err());
    }

    fn create_jar(model: &[u8]) -> Vec<u8> {
        stored_zip(&[
            (
                "assets/create/blockstates/andesite_casing.json",
                br#"{"variants":{"":{"model":"create:block/andesite_casing"}}}"#,
            ),
            ("assets/create/models/block/andesite_casing.json", model),
            (
                "assets/create/textures/block/andesite_casing.png",
                &CREATE_PNG,
            ),
            (
                "assets/create/lang/en_us.json",
                br#"{"block.create.andesite_casing":"Andesite Casing"}"#,
            ),
            ("META-INF/MANIFEST.MF", b"mod metadata"),
        ])
    }

    #[test]
    fn mod_jars_layer_in_filename_order_and_render_create_texture() {
        let root = test_dir("create");
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        let model = br##"{"loader":"create:kinetic","render_type":"cutout","textures":{"particle":"create:block/andesite_casing"}}"##;
        std::fs::write(mods.join("z-create-test.jar"), create_jar(model)).unwrap();
        std::fs::write(mods.join("a-create-test.jar"), create_jar(model)).unwrap();
        let vanilla_path = root.join("vanilla.jar");
        std::fs::write(
            &vanilla_path,
            stored_zip(&[("assets/minecraft/textures/block/stone.png", &CREATE_PNG)]),
        )
        .unwrap();
        let (vanilla, _) = vanilla_jar_texture_layer(&vanilla_path).unwrap();
        let (layers, report) = load_mod_jar_layers(&mods);
        assert_eq!(report.loaded.len(), 2);
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        assert_eq!(report.loaded[0].file_name().unwrap(), "a-create-test.jar");
        assert_eq!(report.loaded[1].file_name().unwrap(), "z-create-test.jar");
        assert_eq!(layers[0].blockstates.len(), 1);
        assert_eq!(layers[0].models.len(), 1);
        assert_eq!(layers[0].sprites.len(), 1);
        let bundle = CompiledAssetBundle::build(&[vanilla, layers[0].clone(), layers[1].clone()])
            .expect("mod and vanilla bundle");
        assert!(bundle.atlas.placement("minecraft:block/stone").is_some());
        let quads = bundle
            .bake_block_with_uvs("create:andesite_casing", &[], [0, 0, 0])
            .expect("Create loader fallback geometry");
        assert_eq!(quads.len(), 6);
        assert!(quads
            .iter()
            .all(|quad| quad.texture == "create:block/andesite_casing"));
        let p = bundle
            .atlas
            .placement("create:block/andesite_casing")
            .unwrap();
        let offset = ((p.y * bundle.atlas.width + p.x) * 4) as usize;
        assert_eq!(&bundle.atlas.rgba[offset..offset + 4], &[66, 160, 208, 255]);
        // Later user resource packs retain priority over the mod's texture.
        let mut override_layer = ResourcePackLayer::default();
        override_layer.sprites.insert(
            "create:block/andesite_casing".into(),
            (1, 1, vec![10, 20, 30, 255]),
        );
        let overridden = CompiledAssetBundle::build(&[layers[1].clone(), override_layer]).unwrap();
        let p = overridden
            .atlas
            .placement("create:block/andesite_casing")
            .unwrap();
        let offset = ((p.y * overridden.atlas.width + p.x) * 4) as usize;
        assert_eq!(
            &overridden.atlas.rgba[offset..offset + 4],
            &[10, 20, 30, 255]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mod_model_inherits_geometry_from_vanilla_client_jar() {
        let root = test_dir("parent");
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("create-test.jar"), create_jar(
            br##"{"parent":"minecraft:block/cube_all","textures":{"all":"create:block/andesite_casing"}}"##,
        )).unwrap();
        let vanilla_path = root.join("vanilla.jar");
        std::fs::write(&vanilla_path, stored_zip(&[
            ("assets/minecraft/models/block/cube_all.json", br##"{"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"down":{"texture":"#all"},"up":{"texture":"#all"},"north":{"texture":"#all"},"south":{"texture":"#all"},"west":{"texture":"#all"},"east":{"texture":"#all"}}}]}"##),
        ])).unwrap();
        let (vanilla, _) = vanilla_jar_texture_layer(&vanilla_path).unwrap();
        assert!(vanilla.models.contains_key("minecraft:block/cube_all"));
        let (mods, report) = load_mod_jar_layers(&mods);
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        let bundle = CompiledAssetBundle::build(&[vanilla, mods[0].clone()]).unwrap();
        let quads = bundle
            .bake_block_with_uvs("create:andesite_casing", &[], [0, 0, 0])
            .unwrap();
        assert_eq!(quads.len(), 6);
        assert!(quads
            .iter()
            .all(|quad| quad.texture == "create:block/andesite_casing"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_unsafe_and_oversized_mod_jars_do_not_break_vanilla() {
        let root = test_dir("hostile");
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("a-corrupt.jar"), b"not a zip").unwrap();
        std::fs::write(
            mods.join("b-traversal.jar"),
            stored_zip(&[("assets/create/models/../block/bad.json", b"{}")]),
        )
        .unwrap();
        let mut huge = stored_zip(&[("assets/create/textures/block/bad.png", b"x")]);
        let cd_offset = huge
            .windows(4)
            .position(|window| window == b"PK\x01\x02")
            .unwrap();
        huge[cd_offset + 24..cd_offset + 28]
            .copy_from_slice(&((MAX_ENTRY_BYTES + 1) as u32).to_le_bytes());
        std::fs::write(mods.join("c-oversized.jar"), huge).unwrap();
        std::fs::write(mods.join("z-good.jar"), create_jar(
            br##"{"textures":{"all":"create:block/andesite_casing"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"north":{"texture":"#all"}}}]}"##,
        )).unwrap();
        let (layers, report) = load_mod_jar_layers(&mods);
        assert_eq!(report.rejected.len(), 3, "{:?}", report.rejected);
        assert_eq!(report.loaded.len(), 1);
        assert_eq!(layers.len(), 1);
        let mut vanilla = ResourcePackLayer::default();
        vanilla.sprites.insert(
            "minecraft:block/stone".into(),
            (1, 1, vec![100, 120, 140, 255]),
        );
        let bundle = CompiledAssetBundle::build(&[vanilla, layers[0].clone()]).unwrap();
        assert!(bundle.atlas.placement("minecraft:block/stone").is_some());
        assert!(bundle
            .atlas
            .placement("create:block/andesite_casing")
            .is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Minimal stored-ZIP writer for unit tests (no compression needed to
    /// prove the reader's structure handling).
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let owned: Vec<(String, Vec<u8>, bool)> = entries
            .iter()
            .map(|(name, data)| ((*name).to_owned(), data.to_vec(), false))
            .collect();
        test_zip(&owned)
    }

    /// Raw RFC 1951 stream made only of stored blocks — the DEFLATE method a
    /// `test_zip` entry marked `deflate` carries inside the archive.
    fn raw_deflate_stored(data: &[u8]) -> Vec<u8> {
        let blocks: Vec<&[u8]> = if data.is_empty() {
            vec![&[][..]]
        } else {
            data.chunks(65_535).collect()
        };
        let mut out = Vec::with_capacity(data.len() + blocks.len() * 5);
        for (index, chunk) in blocks.iter().enumerate() {
            out.push(if index + 1 == blocks.len() {
                0x01
            } else {
                0x00
            });
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        out
    }

    /// ZIP writer for unit tests: `(name, contents, deflate)` per entry.
    /// `deflate` entries carry a raw stored-block RFC 1951 stream so the
    /// reader's inflate path is exercised without a compressor dependency.
    fn test_zip(entries: &[(String, Vec<u8>, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in entries {
            let deflated;
            let (method, payload): (u16, &[u8]) = if *deflate {
                deflated = raw_deflate_stored(data);
                (8, &deflated)
            } else {
                (0, data.as_slice())
            };
            let lh_off = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            let crc = crc32_ieee(data);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(payload);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&lh_off.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// Minimal valid 1x1 RGBA PNG with a caller-chosen texel — CRCs are
    /// computed for real so `decode_png_rgba` accepts it.
    fn solid_png(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
        fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let crc = megu_core::hash::crc32_ieee_update(
                megu_core::hash::crc32_ieee_update(0, kind),
                data,
            );
            out.extend_from_slice(&crc.to_be_bytes());
            out
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let idat = megu_core::zip_archive::zlib_compress_stored(&[0, r, g, b, a]);
        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IDAT", &idat));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    /// A self-contained mod JAR for namespace `ns` exposing one block
    /// `ns:<block>` (blockstate + model + texture + lang), the same shape a
    /// real NeoForge/Fabric library JAR carries.
    fn namespace_jar(ns: &str, block: &str, png: &[u8]) -> Vec<u8> {
        let blockstate = format!("{{\"variants\":{{\"\":{{\"model\":\"{ns}:block/{block}\"}}}}}}");
        let model = format!(
            "{{\"textures\":{{\"all\":\"{ns}:block/{block}\"}},\"elements\":[{{\"from\":[0,0,0],\"to\":[16,16,16],\"faces\":{{\"down\":{{\"texture\":\"#all\"}},\"up\":{{\"texture\":\"#all\"}},\"north\":{{\"texture\":\"#all\"}},\"south\":{{\"texture\":\"#all\"}},\"west\":{{\"texture\":\"#all\"}},\"east\":{{\"texture\":\"#all\"}}}}}}]}}"
        );
        let lang = format!("{{\"block.{ns}.{block}\":\"{block}\"}}");
        test_zip(&[
            (
                format!("assets/{ns}/blockstates/{block}.json"),
                blockstate.into_bytes(),
                false,
            ),
            (
                format!("assets/{ns}/models/block/{block}.json"),
                model.into_bytes(),
                false,
            ),
            (
                format!("assets/{ns}/textures/block/{block}.png"),
                png.to_vec(),
                false,
            ),
            (
                format!("assets/{ns}/lang/en_us.json"),
                lang.into_bytes(),
                false,
            ),
            (
                "META-INF/MANIFEST.MF".to_owned(),
                b"nested mod".to_vec(),
                false,
            ),
        ])
    }

    /// Sprite texel at the atlas placement of `key`, for override assertions.
    fn atlas_texel(bundle: &CompiledAssetBundle, key: &str) -> [u8; 4] {
        let placement = bundle.atlas.placement(key).expect("sprite placed");
        let offset = ((placement.y * bundle.atlas.width + placement.x) * 4) as usize;
        bundle.atlas.rgba[offset..offset + 4].try_into().unwrap()
    }

    #[test]
    fn wrapped_pack_and_quoted_options_names_resolve_to_assets() {
        let dir = std::env::temp_dir().join(format!("megu-ziptest-wrapped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("options.txt"),
            "resourcePacks:[\"vanilla\",\"file/one,two.zip\",\"file/last.zip\"]",
        )
        .unwrap();
        assert_eq!(configured_resource_packs(&dir), ["one,two.zip", "last.zip"]);
        let zip = dir.join("one,two.zip");
        std::fs::write(
            &zip,
            stored_zip(&[("root/assets/example/models/block/one.json", b"{}")]),
        )
        .unwrap();
        let (layer, report) = zip_pack_layer(&zip).unwrap();
        assert_eq!(
            layer.models.get("example:block/one").map(String::as_str),
            Some("{}")
        );
        assert_eq!(report.entries_loaded, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn central_directory_extracts_selected_stored_entries() {
        let zip = stored_zip(&[
            (
                "assets/minecraft/textures/block/stone.png",
                b"PNG".as_slice(),
            ),
            (
                "assets/minecraft/textures/item/apple.png",
                b"APP".as_slice(),
            ),
            ("META-INF/MANIFEST.MF", b"MF".as_slice()),
        ]);
        let dir = std::env::temp_dir().join(format!("megu-ziptest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("test.jar");
        std::fs::write(&jar, &zip).unwrap();
        let (entries, report) = read_selected_entries(&jar, |name| name.ends_with(".png")).unwrap();
        assert_eq!(report.entries_seen, 3);
        assert_eq!(report.entries_loaded, 2);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "assets/minecraft/textures/block/stone.png");
        assert_eq!(entries[0].bytes, b"PNG");
        std::fs::remove_file(&jar).ok();
    }

    #[test]
    fn traversal_entry_is_recorded_not_followed() {
        let zip = stored_zip(&[
            ("../evil.png", b"E".as_slice()),
            ("assets/minecraft/textures/block/ok.png", b"K".as_slice()),
        ]);
        let dir = std::env::temp_dir().join(format!("megu-ziptest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("evil.jar");
        std::fs::write(&jar, &zip).unwrap();
        let res = read_selected_entries(&jar, |name| name.ends_with(".png"));
        match res {
            Err(err) => {
                let msg = format!("{err:?}");
                assert!(
                    msg.contains("UnsafePath") || msg.contains("evil.png"),
                    "expected fail-closed traversal error, got: {msg}"
                );
            }
            Ok((entries, report)) => {
                assert_eq!(entries.len(), 1);
                assert_eq!(report.skipped.len(), 1);
            }
        }
        std::fs::remove_file(&jar).ok();
    }

    /// Mirrors `create-aeronautics-bundled-1.21.1-1.3.3.jar`: an outer JAR
    /// with zero top-level assets nesting `aeronautics`, `offroad` and
    /// `simulated` under `META-INF/jarjar/*.jar` (NeoForge). All three
    /// namespaces' blockstates, models and textures must reach the bundle.
    #[test]
    fn bundled_neoforge_jarjar_loads_all_nested_namespaces() {
        let root = test_dir("jarjar");
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        let outer = test_zip(&[
            (
                "META-INF/MANIFEST.MF".to_owned(),
                b"Create Aeronautics bundled".to_vec(),
                false,
            ),
            (
                "META-INF/jarjar/aeronautics.jar".to_owned(),
                namespace_jar("aeronautics", "rotor", &CREATE_PNG),
                false,
            ),
            (
                "META-INF/jarjar/offroad.jar".to_owned(),
                namespace_jar("offroad", "wheel", &solid_png(200, 30, 30, 255)),
                true, // Deflate-compressed nested JAR, like real jarjar output.
            ),
            (
                "META-INF/jarjar/simulated.jar".to_owned(),
                namespace_jar("simulated", "engine", &solid_png(30, 200, 30, 255)),
                false,
            ),
        ]);
        std::fs::write(
            mods.join("create-aeronautics-bundled-1.21.1-1.3.3.jar"),
            outer,
        )
        .unwrap();

        let (layers, report) = load_mod_jar_layers(&mods);
        assert_eq!(report.loaded.len(), 1, "{:?}", report.rejected);
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        // Sorted nested-JAR order; the asset-less wrapper emits no layer.
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[0].name, "META-INF/jarjar/aeronautics.jar");
        assert_eq!(layers[1].name, "META-INF/jarjar/offroad.jar");
        assert_eq!(layers[2].name, "META-INF/jarjar/simulated.jar");
        for layer in &layers {
            assert_eq!(layer.blockstates.len(), 1, "{}", layer.name);
            assert_eq!(layer.models.len(), 1, "{}", layer.name);
            assert_eq!(layer.sprites.len(), 1, "{}", layer.name);
        }

        let bundle = CompiledAssetBundle::build(&layers).expect("bundled jarjar bundle");
        for (ns, block) in [
            ("aeronautics", "rotor"),
            ("offroad", "wheel"),
            ("simulated", "engine"),
        ] {
            let id = format!("{ns}:{block}");
            let quads = bundle
                .bake_block_with_uvs(&id, &[], [0, 0, 0])
                .unwrap_or_else(|err| panic!("{id} should bake: {err}"));
            assert!(!quads.is_empty(), "{id} produced no quads");
            assert!(bundle
                .atlas
                .placement(&format!("{ns}:block/{block}"))
                .is_some());
        }
        // The deflated `offroad` nested JAR decoded to its own texel.
        assert_eq!(
            atlas_texel(&bundle, "offroad:block/wheel"),
            [200, 30, 30, 255]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Fabric nests libraries under `META-INF/jars/*.jar`. The nested JAR's
    /// assets load alongside the wrapper's own top-level assets, and the
    /// wrapper layer — pushed last — wins shared-key collisions.
    #[test]
    fn fabric_jars_dir_nested_assets_load_with_outer_override() {
        let root = test_dir("fabric-jars");
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();

        let inner_png = solid_png(10, 20, 30, 255);
        let outer_png = solid_png(90, 80, 70, 255);
        let inner = namespace_jar("fibers", "strand", &inner_png);
        // Same texture key in both JARs; the outer wrapper must win.
        let mut outer_entries: Vec<(String, Vec<u8>, bool)> = vec![
            ("META-INF/jars/fibers-lib.jar".to_owned(), inner, false),
            (
                "assets/fibers/blockstates/strand.json".to_owned(),
                br#"{"variants":{"":{"model":"fibers:block/strand"}}}"#.to_vec(),
                false,
            ),
            (
                "assets/fibers/textures/block/strand.png".to_owned(),
                outer_png,
                false,
            ),
        ];
        // Give the wrapper its own distinct block too, proving merge.
        outer_entries.extend(namespace_jar_entries(
            "fibers",
            "bolt",
            &solid_png(1, 2, 3, 255),
        ));
        let outer = test_zip(&outer_entries);
        std::fs::write(mods.join("fibers-bundled.jar"), outer).unwrap();

        let (layers, report) = load_mod_jar_layers(&mods);
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        assert_eq!(report.loaded.len(), 1);
        assert_eq!(
            layers.len(),
            2,
            "{:?}",
            layers.iter().map(|l| &l.name).collect::<Vec<_>>()
        );
        assert_eq!(layers[0].name, "META-INF/jars/fibers-lib.jar");
        assert_eq!(layers[1].name, "fibers-bundled.jar");

        let bundle = CompiledAssetBundle::build(&layers).expect("fabric bundle");
        // Inner-JAR block bakes; the shared texture resolves to the OUTER
        // wrapper's texel because its layer is later in the stack.
        let quads = bundle
            .bake_block_with_uvs("fibers:strand", &[], [0, 0, 0])
            .expect("inner strand bakes");
        assert!(!quads.is_empty());
        assert_eq!(
            atlas_texel(&bundle, "fibers:block/strand"),
            [90, 80, 70, 255]
        );
        let bolt = bundle
            .bake_block_with_uvs("fibers:bolt", &[], [0, 0, 0])
            .expect("outer bolt bakes");
        assert!(!bolt.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// `(name, contents, deflate)` entries of [`namespace_jar`] without the
    /// trailing manifest, for merging into a hand-built wrapper JAR.
    fn namespace_jar_entries(ns: &str, block: &str, png: &[u8]) -> Vec<(String, Vec<u8>, bool)> {
        let blockstate = format!("{{\"variants\":{{\"\":{{\"model\":\"{ns}:block/{block}\"}}}}}}");
        let model = format!(
            "{{\"textures\":{{\"all\":\"{ns}:block/{block}\"}},\"elements\":[{{\"from\":[0,0,0],\"to\":[16,16,16],\"faces\":{{\"down\":{{\"texture\":\"#all\"}},\"up\":{{\"texture\":\"#all\"}},\"north\":{{\"texture\":\"#all\"}},\"south\":{{\"texture\":\"#all\"}},\"west\":{{\"texture\":\"#all\"}},\"east\":{{\"texture\":\"#all\"}}}}}}]}}"
        );
        vec![
            (
                format!("assets/{ns}/blockstates/{block}.json"),
                blockstate.into_bytes(),
                false,
            ),
            (
                format!("assets/{ns}/models/block/{block}.json"),
                model.into_bytes(),
                false,
            ),
            (
                format!("assets/{ns}/textures/block/{block}.png"),
                png.to_vec(),
                false,
            ),
        ]
    }

    /// Nesting deeper than [`MAX_JIJ_DEPTH`] stops cleanly, and a corrupt or
    /// traversal-carrying nested JAR is skipped without breaking the valid
    /// siblings inside the same wrapper or other mod JARs.
    #[test]
    fn jarjar_depth_cap_and_hostile_nested_jars_are_isolated() {
        let root = test_dir("jarjar-hostile");
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();

        // level3 -> level2 -> level1 -> outer: only depths 1 and 2 load.
        let level3 = namespace_jar("deep3", "core", &CREATE_PNG);
        let level2 = test_zip(
            &[("META-INF/jarjar/level3.jar".to_owned(), level3, false)]
                .into_iter()
                .chain(namespace_jar_entries("deep2", "gear", &CREATE_PNG))
                .collect::<Vec<_>>(),
        );
        let level1 = test_zip(
            &[("META-INF/jarjar/level2.jar".to_owned(), level2, false)]
                .into_iter()
                .chain(namespace_jar_entries("deep1", "shaft", &CREATE_PNG))
                .collect::<Vec<_>>(),
        );

        let traversal = stored_zip(&[("assets/evil/../block/bad.json", b"{}")]);
        let broken = b"this is not a zip archive at all".to_vec();
        let outer = test_zip(&[
            ("META-INF/jarjar/level1.jar".to_owned(), level1, false),
            ("META-INF/jarjar/traversal.jar".to_owned(), traversal, false),
            ("META-INF/jarjar/broken.jar".to_owned(), broken, false),
            (
                "META-INF/jarjar/valid.jar".to_owned(),
                namespace_jar("good", "part", &CREATE_PNG),
                false,
            ),
        ]);
        std::fs::write(mods.join("nested-hostile.jar"), outer).unwrap();
        // A plain sibling mod JAR must be unaffected either way.
        std::fs::write(
            mods.join("zzz-sibling.jar"),
            create_jar(
                br##"{"textures":{"all":"create:block/andesite_casing"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"north":{"texture":"#all"}}}]}"##,
            ),
        )
        .unwrap();

        let (layers, report) = load_mod_jar_layers(&mods);
        assert_eq!(report.loaded.len(), 2, "{:?}", report.rejected);
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        // Depth-3 JAR ignored, traversal + corrupt nested JARs recorded.
        assert!(
            report
                .skipped
                .iter()
                .any(|note| note.contains("level3.jar") && note.contains("depth")),
            "{:?}",
            report.skipped
        );
        assert!(
            report
                .skipped
                .iter()
                .any(|note| note.contains("traversal.jar")),
            "{:?}",
            report.skipped
        );
        assert!(
            report
                .skipped
                .iter()
                .any(|note| note.contains("broken.jar")),
            "{:?}",
            report.skipped
        );

        let bundle = CompiledAssetBundle::build(&layers).expect("hostile bundle");
        for id in [
            "deep1:shaft",
            "deep2:gear",
            "good:part",
            "create:andesite_casing",
        ] {
            assert!(
                bundle
                    .bake_block_with_uvs(id, &[], [0, 0, 0])
                    .is_ok_and(|quads| !quads.is_empty()),
                "{id} should bake"
            );
        }
        assert!(bundle.atlas.placement("deep3:block/core").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    // -------------------------------------------------------------------
    // Vanilla atlas documents (`assets/<ns>/atlases/*.json`)
    // -------------------------------------------------------------------

    /// Multi-pixel RGBA8 PNG (filter-0 scanlines, zlib stored blocks) with
    /// real CRCs so `decode_png_rgba` accepts it — the [`solid_png`] shape
    /// generalized past 1x1.
    fn rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let crc = megu_core::hash::crc32_ieee_update(
                megu_core::hash::crc32_ieee_update(0, kind),
                data,
            );
            out.extend_from_slice(&crc.to_be_bytes());
            out
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let stride = width as usize * 4;
        let mut raw = Vec::with_capacity((stride + 1) * height as usize);
        for row in rgba.chunks_exact(stride) {
            raw.push(0);
            raw.extend_from_slice(row);
        }
        let idat = megu_core::zip_archive::zlib_compress_stored(&raw);
        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IDAT", &idat));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    /// 3x1 row of texels for the paletted-permutation fixtures: two pixels
    /// whose RGB the palette key claims, one unmatched colour that must
    /// pass through verbatim.
    fn trim_row() -> Vec<u8> {
        [
            [200, 10, 10, 255],
            [10, 200, 10, 255],
            [9, 9, 9, 255],
        ]
        .concat()
    }

    /// `assets/minecraft/textures/trims/*` members plus the
    /// `armor_trims.json` document, shaped like the vanilla 1.21.1 atlas:
    /// one `paletted_permutations` source over two trim textures with two
    /// material palettes, plus one `single` sprite.
    fn armor_trims_jar(doc: &str, iron: &[u8], gold: &[u8]) -> Vec<u8> {
        test_zip(&[
            (
                "assets/minecraft/atlases/armor_trims.json".to_owned(),
                doc.as_bytes().to_vec(),
                false,
            ),
            (
                "assets/minecraft/textures/trims/color_palette.png".to_owned(),
                rgba_png(2, 1, &trim_row()[..8]),
                false,
            ),
            (
                "assets/minecraft/textures/trims/models/armor/helmet_trim.png".to_owned(),
                rgba_png(3, 1, &trim_row()),
                false,
            ),
            (
                "assets/minecraft/textures/trims/models/armor/chestplate_trim.png".to_owned(),
                rgba_png(3, 1, &trim_row()),
                false,
            ),
            (
                "assets/minecraft/textures/trims/items/leggings_trim.png".to_owned(),
                solid_png(7, 8, 9, 255),
                false,
            ),
            (
                "assets/minecraft/textures/trims/iron.png".to_owned(),
                iron.to_vec(),
                false,
            ),
            (
                "assets/minecraft/textures/trims/gold.png".to_owned(),
                gold.to_vec(),
                false,
            ),
        ])
    }

    const ARMOR_TRIMS_DOC: &str = r#"{"sources":[
        {"type":"paletted_permutations","palette_key":"trims/color_palette",
         "permutations":{"iron":"trims/iron","gold":"trims/gold"},
         "textures":["trims/models/armor/helmet_trim","trims/models/armor/chestplate_trim"]},
        {"type":"single","resource":"minecraft:trims/items/leggings_trim"}
    ]}"#;

    #[test]
    fn armor_trim_atlas_synthesizes_paletted_sprites_from_jar() {
        let iron = rgba_png(
            2,
            1,
            &[[10, 10, 200, 255], [200, 200, 10, 255]].concat(),
        );
        let gold = rgba_png(
            2,
            1,
            &[[250, 250, 0, 255], [0, 250, 250, 255]].concat(),
        );
        let jar = armor_trims_jar(ARMOR_TRIMS_DOC, &iron, &gold);

        let (sprites, report) = load_armor_trim_atlas_from_jar_bytes(&jar, &[]);

        // Every pattern × material combination the document enumerates is
        // synthesized — nothing is hand-listed.
        for pattern in ["helmet_trim", "chestplate_trim"] {
            for material in ["iron", "gold"] {
                let id = format!("minecraft:trims/models/armor/{pattern}_{material}");
                let (width, height, rgba) = sprites
                    .get(&id)
                    .unwrap_or_else(|| panic!("{id} must be synthesized"));
                assert_eq!((*width, *height), (3, 1), "{id}");
                // The unmatched third texel passes through verbatim.
                assert_eq!(&rgba[8..12], &[9, 9, 9, 255], "{id} px2 unmatched");
            }
        }
        // Palette hits take the palette RGB; iron and gold differ only
        // through the palette documents.
        let iron_px = &sprites["minecraft:trims/models/armor/helmet_trim_iron"].2;
        let gold_px = &sprites["minecraft:trims/models/armor/helmet_trim_gold"].2;
        assert_eq!(&iron_px[0..4], &[10, 10, 200, 255]);
        assert_eq!(&iron_px[4..8], &[200, 200, 10, 255]);
        assert_eq!(&gold_px[0..4], &[250, 250, 0, 255]);
        assert_eq!(&gold_px[4..8], &[0, 250, 250, 255]);
        // The `single` source decodes its backing PNG member.
        assert_eq!(
            sprites["minecraft:trims/items/leggings_trim"],
            (1, 1, vec![7, 8, 9, 255])
        );

        assert_eq!(report.sprites, sprites.len());
        assert!(
            report.missingno.is_empty(),
            "real-document resolution must not fall back: {:?}",
            report.missingno
        );
        assert!(
            report.skipped.is_empty(),
            "clean JAR must not skip sources: {:?}",
            report.skipped
        );
    }

    #[test]
    fn armor_trim_atlas_pack_document_and_members_win() {
        // The pack's armor_trims.json replaces the base document wholesale
        // (highest-priority pack wins), and its `trims/iron.png` palette
        // overrides the base palette for the surviving permutation.
        let pack_doc = r#"{"sources":[{"type":"paletted_permutations",
            "palette_key":"trims/color_palette",
            "permutations":{"iron":"trims/iron"},
            "textures":["trims/models/armor/helmet_trim"]}]}"#;
        let pack_iron = rgba_png(
            2,
            1,
            &[[1, 2, 3, 255], [4, 5, 6, 255]].concat(),
        );
        let pack = armor_trims_jar(pack_doc, &pack_iron, &solid_png(0, 0, 0, 255));
        let base_iron = rgba_png(
            2,
            1,
            &[[10, 10, 200, 255], [200, 200, 10, 255]].concat(),
        );
        let base_gold = rgba_png(
            2,
            1,
            &[[250, 250, 0, 255], [0, 250, 250, 255]].concat(),
        );
        let jar = armor_trims_jar(ARMOR_TRIMS_DOC, &base_iron, &base_gold);

        let (sprites, report) =
            load_armor_trim_atlas_from_jar_bytes(&jar, &[&pack[..]]);

        assert!(
            sprites.contains_key("minecraft:trims/models/armor/helmet_trim_iron"),
            "pack document must still synthesize its own permutations"
        );
        assert!(
            !sprites.contains_key("minecraft:trims/models/armor/helmet_trim_gold")
                && !sprites.contains_key("minecraft:trims/models/armor/chestplate_trim_iron"),
            "the base document's permutations must not leak through the override"
        );
        // The pack's palette member wins over the base JAR's.
        let px = &sprites["minecraft:trims/models/armor/helmet_trim_iron"].2;
        assert_eq!(&px[0..3], &[1, 2, 3], "pack palette must win");
        assert_eq!(&px[8..11], &[9, 9, 9], "unmatched texel passes through");
        assert!(report.missingno.is_empty(), "{:?}", report.missingno);
    }

    #[test]
    fn resolve_vanilla_atlas_with_report_handles_generic_atlas() {
        let jar = test_zip(&[
            (
                "assets/minecraft/atlases/blocks.json".to_owned(),
                br#"{"sources":[
                    {"type":"single","resource":"block/missing","sprite":"minecraft:block/custom"},
                    {"type":"directory","source":"block/atlas_dir","prefix":"dir/"}
                ]}"#
                .to_vec(),
                false,
            ),
            (
                "assets/minecraft/textures/block/atlas_dir/one.png".to_owned(),
                solid_png(11, 22, 33, 255),
                false,
            ),
            (
                "assets/minecraft/textures/block/atlas_dir/nested/two.png".to_owned(),
                solid_png(44, 55, 66, 255),
                false,
            ),
        ]);

        let (sprites, report) =
            resolve_vanilla_atlas_from_jar_bytes("blocks", &jar, &[]);

        // `directory` enumerates the union across layers with the prefix.
        assert_eq!(
            sprites["minecraft:dir/one"],
            (1, 1, vec![11, 22, 33, 255])
        );
        assert_eq!(
            sprites["minecraft:dir/nested/two"],
            (1, 1, vec![44, 55, 66, 255])
        );
        // The absent `single` texture resolves to the canonical missingno
        // checkerboard AND lands in the report — never a silent blank.
        let (width, height, rgba) = &sprites["minecraft:block/custom"];
        assert_eq!((*width, *height), (16, 16));
        assert_eq!(&rgba[8 * 4..8 * 4 + 4], &[0xF8, 0x00, 0xF8, 0xFF]);
        assert!(
            report
                .missingno
                .iter()
                .any(|(id, _)| id == "minecraft:block/custom"),
            "missingno fallback must be reported: {:?}",
            report.missingno
        );

        // An atlas no layer ships resolves empty with an observable skip.
        let (sprites, report) =
            resolve_vanilla_atlas_from_jar_bytes("nonexistent_atlas", &jar, &[]);
        assert!(sprites.is_empty());
        assert!(!report.skipped.is_empty(), "absent document must be reported");
    }
}
