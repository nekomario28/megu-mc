// SPDX-License-Identifier: LGPL-3.0-or-later

//! Generic content-addressed custom painting/photo media registry and
//! chunked `MDIA` sync — a clean-room foundation for immersive-painting,
//! camera, and custom-canvas mods with strict fail-closed security limits.
//!
//! Design invariants:
//! - **Raster-only.** [`inspect_image_header`] accepts exactly two container
//!   formats: PNG (signature + parsed `IHDR` width/height) and JPEG
//!   (`\xFF\xD8` + parsed baseline `SOF0`/`SOF2` width/height). SVG, HTML,
//!   scripts, executables, and arbitrary bytes are rejected before any byte
//!   is stored.
//! - **Hard bounds.** Width/height `<= 1024`, pixel count
//!   `<= 1_048_576`, raw payload `<= 512 KiB`. Per-player quotas
//!   ([`DEFAULT_MAX_ASSETS_PER_PLAYER`], [`DEFAULT_MAX_BYTES_PER_PLAYER`])
//!   prevent storage-exhaustion griefing.
//! - **Content addressing.** Assets are keyed by their pure-`std` FIPS 180-4
//!   SHA-256 ([`crate::mod_sync::sha256`]); re-uploading identical bytes
//!   deduplicates to a single stored blob and [`CustomMediaRegistry::
//!   missing_for_client`] lets servers skip re-transfer to clients that
//!   already advertise holding a digest.
//! - **Chunked wire.** [`encode_media_chunks`] splits an asset into
//!   `<= 16 KiB` `MDIA` frames and [`MediaChunkReassembler`] reassembles
//!   them out-of-order, enforcing index/hash/total consistency and verifying
//!   the full SHA-256 *and* the image header before accepting.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::mod_sync::{digest_hex, sha256};

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Maximum accepted raw image payload: 512 KiB.
pub const MAX_MEDIA_BYTES: usize = 512 * 1024;
/// Maximum accepted width or height in pixels.
pub const MAX_MEDIA_DIMENSION: u32 = 1024;
/// Maximum accepted `width * height` pixel count.
pub const MAX_MEDIA_PIXELS: u64 = 1_048_576;
/// Default per-player cap on distinct newly-stored assets.
pub const DEFAULT_MAX_ASSETS_PER_PLAYER: usize = 32;
/// Default per-player cap on newly-stored asset bytes (4 MiB).
pub const DEFAULT_MAX_BYTES_PER_PLAYER: u64 = 4 * 1024 * 1024;
/// Maximum canvas extent in blocks per axis.
pub const MAX_CANVAS_BLOCKS: u16 = 64;
/// `MDIA` chunk magic.
pub const MDIA_MAGIC: &[u8; 4] = b"MDIA";
/// Maximum payload bytes carried by one `MDIA` chunk (16 KiB).
pub const MDIA_CHUNK_PAYLOAD: usize = 16 * 1024;
/// Fixed `MDIA` frame header size: magic(4) + sha256(32) +
/// chunk_idx(2) + total_chunks(2) + payload_len(2).
pub const MDIA_HEADER_LEN: usize = 4 + 32 + 2 + 2 + 2;
/// Maximum `total_chunks` a reassembler will accept. 32 chunks of 16 KiB
/// exactly cover [`MAX_MEDIA_BYTES`].
pub const MAX_TOTAL_CHUNKS: u16 = 32;
/// Maximum characters in an uploader or dimension name.
pub const MAX_NAME_CHARS: usize = 64;
/// Maximum characters in an asset title.
pub const MAX_TITLE_CHARS: usize = 64;
/// World-coordinate sanity bound applied to canvas positions.
pub const MAX_WORLD_COORD: i32 = 30_000_000;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
const JPEG_SOI: [u8; 2] = [0xFF, 0xD8];

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Classification of a [`MediaError`] so callers and tests can match on the
/// failure mode without parsing message text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaErrorKind {
    /// Bytes are not a recognized PNG/JPEG container or the header is
    /// truncated/malformed (includes SVG/HTML/script/executable payloads).
    UnsupportedFormat,
    /// Parsed dimensions are zero or exceed the hard pixel/dimension bounds.
    InvalidDimensions,
    /// Raw payload exceeds [`MAX_MEDIA_BYTES`].
    PayloadTooLarge,
    /// Uploader/title/dimension string failed validation.
    InvalidName,
    /// A jar/datapack painting declaration is not valid UTF-8, not a JSON
    /// object, or is missing the fields its shape requires.
    InvalidDefinition,
    /// Per-player asset-count or byte quota exceeded.
    QuotaExceeded,
    /// Canvas placement references an unknown asset digest.
    UnknownAsset,
    /// Canvas id already in use, or removal of a missing canvas.
    CanvasConflict,
    /// `MDIA` frame failed structural validation (magic, length, bounds).
    MalformedChunk,
    /// `MMV1` frame failed structural validation (tag, kind, length, trailing
    /// bytes, unknown tier or facing code).
    MalformedWire,
    /// Chunk hash/index disagrees with chunks already received.
    ChunkMismatch,
    /// Chunk index was already filled.
    DuplicateChunk,
    /// Reassembled bytes failed SHA-256 or image-header verification.
    DigestMismatch,
    /// On-disk media-store failure: I/O error, symlink, oversize file, or
    /// integrity violation. Corrupt blobs are never served.
    Storage,
}

/// Fail-closed error for every custom-media check. Carries a
/// [`MediaErrorKind`] plus a human-readable reason for operator logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaError {
    kind: MediaErrorKind,
    reason: String,
}

impl MediaError {
    pub fn kind(&self) -> MediaErrorKind {
        self.kind
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for MediaError {}

fn err(kind: MediaErrorKind, msg: impl Into<String>) -> MediaError {
    MediaError {
        kind,
        reason: msg.into(),
    }
}

// ---------------------------------------------------------------------------
// Image header inspection
// ---------------------------------------------------------------------------

/// Raster container formats accepted by the registry. Anything else —
/// SVG, HTML, scripts, executables, arbitrary bytes — is rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaFormat {
    Png,
    Jpeg,
}

/// Validate parsed pixel dimensions against the hard bounds. Fail-closed:
/// zero, oversized, and over-pixel-count images are all rejected.
fn validate_dimensions(width: u32, height: u32) -> Result<(u16, u16), MediaError> {
    if width == 0 || height == 0 {
        return Err(err(
            MediaErrorKind::InvalidDimensions,
            format!("image has zero dimension ({width}x{height})"),
        ));
    }
    if width > MAX_MEDIA_DIMENSION || height > MAX_MEDIA_DIMENSION {
        return Err(err(
            MediaErrorKind::InvalidDimensions,
            format!(
                "image dimension {width}x{height} exceeds {MAX_MEDIA_DIMENSION}px limit"
            ),
        ));
    }
    let pixels = width as u64 * height as u64;
    if pixels > MAX_MEDIA_PIXELS {
        return Err(err(
            MediaErrorKind::InvalidDimensions,
            format!("image {width}x{height} exceeds {MAX_MEDIA_PIXELS} pixel limit"),
        ));
    }
    Ok((width as u16, height as u16))
}

fn be_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn be_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Parse a PNG `IHDR`: 8-byte signature, then chunk length(4) == 13,
/// chunk type `IHDR`, width(4), height(4). CRC is not verified — the
/// registry stores opaque raster bytes, it does not decode pixels.
fn inspect_png(bytes: &[u8]) -> Result<(u16, u16), MediaError> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIGNATURE {
        return Err(err(
            MediaErrorKind::UnsupportedFormat,
            "not a PNG signature",
        ));
    }
    // Need signature + length + type + 13-byte IHDR data + CRC.
    if bytes.len() < 8 + 4 + 4 + 13 + 4 {
        return Err(err(
            MediaErrorKind::UnsupportedFormat,
            "truncated PNG IHDR",
        ));
    }
    if be_u32(bytes, 8) != 13 || &bytes[12..16] != b"IHDR" {
        return Err(err(
            MediaErrorKind::UnsupportedFormat,
            "first PNG chunk is not a 13-byte IHDR",
        ));
    }
    let width = be_u32(bytes, 16);
    let height = be_u32(bytes, 20);
    validate_dimensions(width, height)
}

/// Parse a JPEG header: `\xFF\xD8` SOI, then walk marker segments until a
/// baseline `SOF0` (`0xC0`) or progressive `SOF2` (`0xC2`) segment yields
/// width/height. Every other marker is skipped by its declared segment
/// length; any structural anomaly fails closed.
fn inspect_jpeg(bytes: &[u8]) -> Result<(u16, u16), MediaError> {
    if bytes.len() < 4 || bytes[..2] != JPEG_SOI {
        return Err(err(
            MediaErrorKind::UnsupportedFormat,
            "not a JPEG SOI marker",
        ));
    }
    let mut i = 2usize;
    loop {
        // Expect a marker prefix: one or more 0xFF fill bytes then the
        // marker code.
        if i >= bytes.len() || bytes[i] != 0xFF {
            return Err(err(
                MediaErrorKind::UnsupportedFormat,
                "truncated or malformed JPEG marker stream",
            ));
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(err(
                MediaErrorKind::UnsupportedFormat,
                "truncated JPEG marker",
            ));
        }
        let marker = bytes[i];
        i += 1;
        match marker {
            // Standalone markers carrying no length field.
            0x01 | 0xD0..=0xD9 => {
                if marker == 0xD9 {
                    // EOI reached without ever seeing SOF0/SOF2.
                    return Err(err(
                        MediaErrorKind::UnsupportedFormat,
                        "JPEG has no baseline/progressive SOF segment",
                    ));
                }
                continue;
            }
            0xC0 | 0xC2 => {
                // SOF: length(2) precision(1) height(2) width(2) ...
                if i + 2 > bytes.len() {
                    return Err(err(
                        MediaErrorKind::UnsupportedFormat,
                        "truncated JPEG SOF length",
                    ));
                }
                let seg_len = be_u16(bytes, i) as usize;
                // length counts itself; need >= 7 for length+precision+
                // height+width, and the segment must fit in the buffer.
                if seg_len < 7 || i + seg_len > bytes.len() {
                    return Err(err(
                        MediaErrorKind::UnsupportedFormat,
                        "truncated or malformed JPEG SOF segment",
                    ));
                }
                let height = be_u16(bytes, i + 3) as u32;
                let width = be_u16(bytes, i + 5) as u32;
                return validate_dimensions(width, height);
            }
            _ => {
                // All other markers carry a 2-byte big-endian length that
                // includes itself; skip the whole segment.
                if i + 2 > bytes.len() {
                    return Err(err(
                        MediaErrorKind::UnsupportedFormat,
                        "truncated JPEG segment length",
                    ));
                }
                let seg_len = be_u16(bytes, i) as usize;
                if seg_len < 2 || i + seg_len > bytes.len() {
                    return Err(err(
                        MediaErrorKind::UnsupportedFormat,
                        "truncated or malformed JPEG segment",
                    ));
                }
                i += seg_len;
            }
        }
    }
}

/// Inspect a raw image payload and return `(format, width, height)`.
///
/// Fail-closed: only PNG and JPEG (SOF0/SOF2) containers with sane,
/// in-bounds dimensions are accepted. Callers must separately enforce
/// [`MAX_MEDIA_BYTES`] on `bytes.len()`.
pub fn inspect_image_header(bytes: &[u8]) -> Result<(MediaFormat, u16, u16), MediaError> {
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(err(
            MediaErrorKind::PayloadTooLarge,
            format!("image payload {} bytes exceeds {MAX_MEDIA_BYTES}", bytes.len()),
        ));
    }
    if bytes.starts_with(&PNG_SIGNATURE) {
        let (w, h) = inspect_png(bytes)?;
        return Ok((MediaFormat::Png, w, h));
    }
    if bytes.len() >= 2 && bytes[..2] == JPEG_SOI {
        let (w, h) = inspect_jpeg(bytes)?;
        return Ok((MediaFormat::Jpeg, w, h));
    }
    Err(err(
        MediaErrorKind::UnsupportedFormat,
        "payload is neither PNG nor JPEG",
    ))
}

// ---------------------------------------------------------------------------
// Name validation
// ---------------------------------------------------------------------------

/// Validate a name-like field (uploader, dimension): non-empty, bounded, and
/// free of control characters.
fn validate_name(field: &str, value: &str, max_chars: usize) -> Result<(), MediaError> {
    if value.is_empty() || value.chars().count() > max_chars {
        return Err(err(
            MediaErrorKind::InvalidName,
            format!("{field} must be 1..={max_chars} characters"),
        ));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(err(
            MediaErrorKind::InvalidName,
            format!("{field} contains control characters"),
        ));
    }
    Ok(())
}

/// Validate an asset title: same rules as names plus rejection of the `..`
/// path-traversal fragment.
fn validate_title(title: &str) -> Result<(), MediaError> {
    validate_name("title", title, MAX_TITLE_CHARS)?;
    if title.contains("..") {
        return Err(err(
            MediaErrorKind::InvalidName,
            "title must not contain '..'",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// Immutable metadata for one stored media asset, keyed by content hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaAssetMeta {
    /// SHA-256 of the exact stored bytes — the content address.
    pub sha256: [u8; 32],
    pub format: MediaFormat,
    pub width: u16,
    pub height: u16,
    pub byte_len: u32,
    pub title: String,
    /// Uploader that first stored these bytes.
    pub uploader: String,
}

/// Block-space anchor for a placed canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MediaPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl MediaPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
}

/// Which way a placed canvas faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanvasFacing {
    North,
    South,
    East,
    West,
    Up,
    Down,
}

/// A placed custom canvas binding a world position to a stored asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasPlacement {
    /// Registry-unique canvas id.
    pub id: u64,
    /// Dimension identifier (e.g. `minecraft:overworld`).
    pub dim: String,
    pub pos: MediaPos,
    pub facing: CanvasFacing,
    pub width_blocks: u16,
    pub height_blocks: u16,
    /// SHA-256 of the asset this canvas displays; must be registered.
    pub media_sha256: [u8; 32],
}

#[derive(Debug)]
struct StoredAsset {
    meta: MediaAssetMeta,
    bytes: Vec<u8>,
}

/// Content-addressed registry of custom painting/photo assets plus the
/// canvas placements that reference them. All validation is fail-closed.
#[derive(Debug)]
pub struct CustomMediaRegistry {
    assets: BTreeMap<[u8; 32], StoredAsset>,
    canvases: BTreeMap<u64, CanvasPlacement>,
    /// Per-uploader `(asset_count, byte_total)` charged only for assets the
    /// uploader *newly introduced* — deduplicated re-uploads store nothing
    /// and are not charged.
    uploader_usage: HashMap<String, (usize, u64)>,
    max_assets_per_player: usize,
    max_bytes_per_player: u64,
}

impl Default for CustomMediaRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CustomMediaRegistry {
    /// Registry with the default per-player quotas.
    pub fn new() -> Self {
        Self::with_quotas(
            DEFAULT_MAX_ASSETS_PER_PLAYER,
            DEFAULT_MAX_BYTES_PER_PLAYER,
        )
    }

    /// Registry with explicit per-player quotas (for tests and operators).
    pub fn with_quotas(max_assets_per_player: usize, max_bytes_per_player: u64) -> Self {
        Self {
            assets: BTreeMap::new(),
            canvases: BTreeMap::new(),
            uploader_usage: HashMap::new(),
            max_assets_per_player,
            max_bytes_per_player,
        }
    }

    /// Number of distinct stored asset blobs.
    pub fn asset_count(&self) -> usize {
        self.assets.len()
    }

    /// Look up stored asset bytes by content hash.
    pub fn asset_bytes(&self, sha256: &[u8; 32]) -> Option<&[u8]> {
        self.assets.get(sha256).map(|a| a.bytes.as_slice())
    }

    /// Look up asset metadata by content hash.
    pub fn asset_meta(&self, sha256: &[u8; 32]) -> Option<&MediaAssetMeta> {
        self.assets.get(sha256).map(|a| &a.meta)
    }

    /// Iterate all stored asset metadata in digest order.
    pub fn assets(&self) -> impl Iterator<Item = &MediaAssetMeta> {
        self.assets.values().map(|a| &a.meta)
    }

    /// Iterate all placed canvases in id order.
    pub fn canvases(&self) -> impl Iterator<Item = &CanvasPlacement> {
        self.canvases.values()
    }

    /// Register an image payload under `uploader`/`title`.
    ///
    /// Fail-closed pipeline: name validation → size bound → PNG/JPEG header
    /// parse → dimension bounds → SHA-256 dedup → per-player quota. On a
    /// dedup hit the existing metadata is returned and no quota is charged.
    /// Returns the stored [`MediaAssetMeta`].
    pub fn register_asset(
        &mut self,
        uploader: &str,
        title: &str,
        bytes: &[u8],
    ) -> Result<MediaAssetMeta, MediaError> {
        validate_name("uploader", uploader, MAX_NAME_CHARS)?;
        validate_title(title)?;
        if bytes.is_empty() {
            return Err(err(
                MediaErrorKind::UnsupportedFormat,
                "empty image payload",
            ));
        }
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(err(
                MediaErrorKind::PayloadTooLarge,
                format!("image payload {} bytes exceeds {MAX_MEDIA_BYTES}", bytes.len()),
            ));
        }
        let (format, width, height) = inspect_image_header(bytes)?;

        let digest = sha256(bytes);
        if let Some(existing) = self.assets.get(&digest) {
            return Ok(existing.meta.clone());
        }

        let usage = self.uploader_usage.entry(uploader.to_string()).or_default();
        if usage.0 + 1 > self.max_assets_per_player {
            return Err(err(
                MediaErrorKind::QuotaExceeded,
                format!(
                    "uploader '{uploader}' exceeds {max} asset quota",
                    max = self.max_assets_per_player
                ),
            ));
        }
        let byte_len = bytes.len() as u64;
        if usage.1 + byte_len > self.max_bytes_per_player {
            return Err(err(
                MediaErrorKind::QuotaExceeded,
                format!(
                    "uploader '{uploader}' exceeds {} byte quota",
                    self.max_bytes_per_player
                ),
            ));
        }
        usage.0 += 1;
        usage.1 += byte_len;

        let meta = MediaAssetMeta {
            sha256: digest,
            format,
            width,
            height,
            byte_len: bytes.len() as u32,
            title: title.to_string(),
            uploader: uploader.to_string(),
        };
        self.assets.insert(
            digest,
            StoredAsset {
                meta: meta.clone(),
                bytes: bytes.to_vec(),
            },
        );
        Ok(meta)
    }

    /// Place a canvas binding `placement.id` in `placement.dim`/`pos` to a
    /// registered asset. Fails closed on unknown digest, duplicate id,
    /// out-of-range extent, or invalid name/coordinate fields.
    pub fn place_canvas(&mut self, placement: CanvasPlacement) -> Result<(), MediaError> {
        if self.canvases.contains_key(&placement.id) {
            return Err(err(
                MediaErrorKind::CanvasConflict,
                format!("canvas id {} already placed", placement.id),
            ));
        }
        if !self.assets.contains_key(&placement.media_sha256) {
            return Err(err(
                MediaErrorKind::UnknownAsset,
                "canvas references unregistered media sha256",
            ));
        }
        validate_name("dim", &placement.dim, MAX_NAME_CHARS)?;
        if placement.width_blocks == 0
            || placement.height_blocks == 0
            || placement.width_blocks > MAX_CANVAS_BLOCKS
            || placement.height_blocks > MAX_CANVAS_BLOCKS
        {
            return Err(err(
                MediaErrorKind::InvalidDimensions,
                format!(
                    "canvas extent {}x{} blocks outside 1..={MAX_CANVAS_BLOCKS}",
                    placement.width_blocks, placement.height_blocks
                ),
            ));
        }
        for (axis, v) in [
            ("x", placement.pos.x),
            ("y", placement.pos.y),
            ("z", placement.pos.z),
        ] {
            if !(-MAX_WORLD_COORD..=MAX_WORLD_COORD).contains(&v) {
                return Err(err(
                    MediaErrorKind::InvalidDimensions,
                    format!("canvas pos {axis}={v} outside world bounds"),
                ));
            }
        }
        self.canvases.insert(placement.id, placement);
        Ok(())
    }

    /// Remove a placed canvas by id. Returns `true` when one was removed.
    pub fn remove_canvas(&mut self, id: u64) -> bool {
        self.canvases.remove(&id).is_some()
    }

    /// Look up a placed canvas by id.
    pub fn canvas(&self, id: u64) -> Option<&CanvasPlacement> {
        self.canvases.get(&id)
    }

    /// Assets referenced by at least one placed canvas that the client has
    /// *not* already advertised holding — i.e. the digest set the server
    /// still needs to transfer. Returned in digest order for deterministic
    /// sync plans.
    pub fn missing_for_client(
        &self,
        client_known_hashes: &HashSet<[u8; 32]>,
    ) -> Vec<MediaAssetMeta> {
        let referenced: BTreeSet<[u8; 32]> = self
            .canvases
            .values()
            .map(|c| c.media_sha256)
            .collect();
        referenced
            .into_iter()
            .filter(|sha| !client_known_hashes.contains(sha))
            .filter_map(|sha| self.assets.get(&sha).map(|a| a.meta.clone()))
            .collect()
    }

    /// View-scoped variant of [`Self::missing_for_client`]: only canvases in
    /// `dim` whose chunk lies within Chebyshev distance
    /// `view_distance_chunks` of the client's chunk contribute their asset
    /// digest. `client_cx`/`client_cz` are chunk coordinates; canvas block
    /// positions are converted with `div_euclid(16)`. Paintings outside the
    /// player's view — or placed in another dimension — cost zero wire
    /// bytes.
    pub fn missing_for_client_in_view(
        &self,
        dim: &str,
        client_cx: i32,
        client_cz: i32,
        view_distance_chunks: i32,
        client_known_hashes: &HashSet<[u8; 32]>,
    ) -> Vec<MediaAssetMeta> {
        let view = i64::from(view_distance_chunks.max(0));
        let client_cx = i64::from(client_cx);
        let client_cz = i64::from(client_cz);
        let mut referenced: BTreeSet<[u8; 32]> = BTreeSet::new();
        for canvas in self.canvases.values() {
            if canvas.dim != dim {
                continue;
            }
            let cx = i64::from(canvas.pos.x).div_euclid(16);
            let cz = i64::from(canvas.pos.z).div_euclid(16);
            if (cx - client_cx).abs() <= view && (cz - client_cz).abs() <= view {
                referenced.insert(canvas.media_sha256);
            }
        }
        referenced
            .into_iter()
            .filter(|sha| !client_known_hashes.contains(sha))
            .filter_map(|sha| self.assets.get(&sha).map(|a| a.meta.clone()))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Disk-backed blob store with bounded hot-RAM LRU
// ---------------------------------------------------------------------------

/// Default hot-RAM budget for [`DiskBackedMediaStore`]: 32 MiB.
pub const DEFAULT_HOT_RAM_BYTES: usize = 32 * 1024 * 1024;

/// One hot-cached blob plus its LRU stamp.
#[derive(Debug)]
struct HotBlob {
    bytes: Vec<u8>,
    /// Last-use stamp; the smallest stamp is evicted first.
    stamp: u64,
}

fn store_io(context: &str, e: io::Error) -> MediaError {
    err(MediaErrorKind::Storage, format!("{context}: {e}"))
}

/// Content-addressed image blob store backed by an on-disk directory.
///
/// Every verified image is published atomically to
/// `<root>/<hex_sha256>.bin` and may additionally live in a bounded hot-RAM
/// LRU cache ([`Self::with_ram_cap`], default
/// [`DEFAULT_HOT_RAM_BYTES`]). Evicting from RAM never deletes the blob —
/// [`Self::get_bytes`] transparently reloads it from disk, re-verifying the
/// SHA-256 before serving. Disk reads fail closed on symlinks, oversize
/// files, and digest mismatches: corrupt bytes are never returned.
#[derive(Debug)]
pub struct DiskBackedMediaStore {
    root: PathBuf,
    max_ram_bytes: usize,
    hot: HashMap<[u8; 32], HotBlob>,
    /// `stamp -> sha256` giving O(log n) LRU eviction; exactly one live
    /// entry per hot blob.
    order: BTreeMap<u64, [u8; 32]>,
    clock: u64,
    cached_ram_bytes: usize,
}

impl DiskBackedMediaStore {
    /// Store rooted at `root` with the default 32 MiB hot-RAM budget.
    pub fn new<P: AsRef<Path>>(root: P) -> Result<Self, MediaError> {
        Self::with_ram_cap(root, DEFAULT_HOT_RAM_BYTES)
    }

    /// Store rooted at `root` with an explicit hot-RAM byte budget.
    /// `max_ram_bytes == 0` is clamped to 1 byte, which in practice keeps
    /// the cache empty (every blob is larger) — a disk-only mode.
    /// Fails closed when `root` already exists as a symlink.
    pub fn with_ram_cap<P: AsRef<Path>>(root: P, max_ram_bytes: usize) -> Result<Self, MediaError> {
        let root = root.as_ref().to_path_buf();
        if let Ok(meta) = fs::symlink_metadata(&root) {
            if meta.file_type().is_symlink() {
                return Err(err(
                    MediaErrorKind::Storage,
                    "media store root is a symlink; refusing to follow",
                ));
            }
        }
        fs::create_dir_all(&root).map_err(|e| store_io("create media store root", e))?;
        Ok(Self {
            root,
            max_ram_bytes: max_ram_bytes.max(1),
            hot: HashMap::new(),
            order: BTreeMap::new(),
            clock: 0,
            cached_ram_bytes: 0,
        })
    }

    /// Bytes currently held in the hot-RAM LRU; always
    /// `<= max_ram_bytes`.
    pub fn cached_ram_bytes(&self) -> usize {
        self.cached_ram_bytes
    }

    /// Number of blobs currently resident in hot RAM.
    pub fn cached_count(&self) -> usize {
        self.hot.len()
    }

    /// Configured hot-RAM budget in bytes.
    pub fn max_ram_bytes(&self) -> usize {
        self.max_ram_bytes
    }

    fn blob_path(&self, sha256: &[u8; 32]) -> PathBuf {
        self.root.join(format!("{}.bin", digest_hex(sha256)))
    }

    /// Store `bytes` durably under their SHA-256 content address. The same
    /// fail-closed validation as the registry applies (non-empty, size
    /// bound, PNG/JPEG header with in-bounds dimensions). The blob is
    /// published atomically — temp file in the same directory, then rename
    /// — and admitted to the hot-RAM LRU, evicting older blobs as needed.
    /// Returns the digest; re-storing identical bytes is idempotent.
    pub fn put_bytes(&mut self, bytes: &[u8]) -> Result<[u8; 32], MediaError> {
        if bytes.is_empty() {
            return Err(err(
                MediaErrorKind::UnsupportedFormat,
                "empty image payload",
            ));
        }
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(err(
                MediaErrorKind::PayloadTooLarge,
                format!("image payload {} bytes exceeds {MAX_MEDIA_BYTES}", bytes.len()),
            ));
        }
        inspect_image_header(bytes)?;
        let digest = sha256(bytes);
        let path = self.blob_path(&digest);
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                return Err(err(
                    MediaErrorKind::Storage,
                    "refusing to write through a symlinked blob path",
                ));
            }
        }
        let tmp = self
            .root
            .join(format!(".{}.tmp.{}", digest_hex(&digest), std::process::id()));
        fs::write(&tmp, bytes).map_err(|e| store_io("write media blob temp file", e))?;
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(store_io("publish media blob", e));
        }
        self.hot_insert(digest, bytes.to_vec());
        Ok(digest)
    }

    /// Fetch blob bytes by digest: served from hot RAM on a hit, otherwise
    /// transparently reloaded from disk — SHA-256 re-verified — and
    /// promoted into the LRU while `cached_ram_bytes` stays within budget.
    /// `Ok(None)` when nothing is stored under `sha256`. I/O failures,
    /// symlinks, oversize files, and digest mismatches are fail-closed
    /// `Err`s; corrupt bytes are never served.
    pub fn get_bytes(&mut self, sha256: &[u8; 32]) -> Result<Option<Vec<u8>>, MediaError> {
        if self.hot.contains_key(sha256) {
            self.touch(*sha256);
            let blob = self.hot.get(sha256).expect("hot entry checked above");
            return Ok(Some(blob.bytes.clone()));
        }
        let path = self.blob_path(sha256);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(store_io("stat media blob", e)),
        };
        if meta.file_type().is_symlink() {
            return Err(err(
                MediaErrorKind::Storage,
                "blob path is a symlink; refusing to follow",
            ));
        }
        if !meta.is_file() {
            return Err(err(
                MediaErrorKind::Storage,
                "blob path is not a regular file",
            ));
        }
        if meta.len() > MAX_MEDIA_BYTES as u64 {
            return Err(err(
                MediaErrorKind::Storage,
                format!(
                    "on-disk blob {} bytes exceeds {MAX_MEDIA_BYTES}",
                    meta.len()
                ),
            ));
        }
        let bytes = fs::read(&path).map_err(|e| store_io("read media blob", e))?;
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err(err(
                MediaErrorKind::Storage,
                format!(
                    "on-disk blob {} bytes exceeds {MAX_MEDIA_BYTES}",
                    bytes.len()
                ),
            ));
        }
        if crate::mod_sync::sha256(&bytes) != *sha256 {
            return Err(err(
                MediaErrorKind::DigestMismatch,
                "on-disk blob fails SHA-256 verification",
            ));
        }
        self.hot_insert(*sha256, bytes.clone());
        Ok(Some(bytes))
    }

    /// Whether a blob is retrievable — hot or a regular file on disk.
    /// Symlinked paths do not count: [`Self::get_bytes`] refuses them.
    pub fn contains(&self, sha256: &[u8; 32]) -> bool {
        self.hot.contains_key(sha256)
            || fs::symlink_metadata(self.blob_path(sha256))
                .map(|m| m.is_file())
                .unwrap_or(false)
    }

    /// Insert `bytes` into the hot LRU as most-recently-used, then evict
    /// least-recently-used blobs until `cached_ram_bytes <= max_ram_bytes`.
    /// Blobs larger than the whole budget are never cached — disk remains
    /// authoritative for them.
    fn hot_insert(&mut self, sha256: [u8; 32], bytes: Vec<u8>) {
        if bytes.is_empty() || bytes.len() > self.max_ram_bytes {
            return;
        }
        if let Some(old) = self.hot.remove(&sha256) {
            self.cached_ram_bytes = self.cached_ram_bytes.saturating_sub(old.bytes.len());
            self.order.remove(&old.stamp);
        }
        self.clock += 1;
        let len = bytes.len();
        self.hot
            .insert(sha256, HotBlob { bytes, stamp: self.clock });
        self.order.insert(self.clock, sha256);
        self.cached_ram_bytes += len;
        self.evict_lru();
    }

    /// Mark `sha256` most-recently-used. Caller guarantees a hot entry.
    fn touch(&mut self, sha256: [u8; 32]) {
        self.clock += 1;
        if let Some(blob) = self.hot.get_mut(&sha256) {
            let old_stamp = blob.stamp;
            blob.stamp = self.clock;
            self.order.remove(&old_stamp);
            self.order.insert(self.clock, sha256);
        }
    }

    /// Drop least-recently-used hot blobs until the byte budget holds.
    /// Evicted blobs stay durable on disk.
    fn evict_lru(&mut self) {
        while self.cached_ram_bytes > self.max_ram_bytes {
            let Some((&stamp, &sha256)) = self.order.iter().next() else {
                break;
            };
            self.order.remove(&stamp);
            if let Some(blob) = self.hot.remove(&sha256) {
                self.cached_ram_bytes = self.cached_ram_bytes.saturating_sub(blob.bytes.len());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Chunked MDIA wire framing
// ---------------------------------------------------------------------------

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Split `bytes` into `MDIA` wire frames.
///
/// Frame layout: `MDIA` magic(4) ‖ sha256(32) ‖ chunk_idx u16 BE ‖
/// total_chunks u16 BE ‖ payload_len u16 BE ‖ payload (<=16 KiB).
/// `sha256` must be the SHA-256 of `bytes` (see [`crate::mod_sync::sha256`]).
/// Fails closed on empty/oversized payloads or a chunk count above
/// [`MAX_TOTAL_CHUNKS`].
pub fn encode_media_chunks(sha256: &[u8; 32], bytes: &[u8]) -> Result<Vec<Vec<u8>>, MediaError> {
    if bytes.is_empty() || bytes.len() > MAX_MEDIA_BYTES {
        return Err(err(
            MediaErrorKind::PayloadTooLarge,
            format!("cannot chunk {}-byte payload", bytes.len()),
        ));
    }
    let total = bytes.len().div_ceil(MDIA_CHUNK_PAYLOAD) as u16;
    if total > MAX_TOTAL_CHUNKS {
        return Err(err(
            MediaErrorKind::PayloadTooLarge,
            format!("{total} chunks exceeds {MAX_TOTAL_CHUNKS} limit"),
        ));
    }
    let mut frames = Vec::with_capacity(total as usize);
    for (idx, chunk) in bytes.chunks(MDIA_CHUNK_PAYLOAD).enumerate() {
        let mut frame = Vec::with_capacity(MDIA_HEADER_LEN + chunk.len());
        frame.extend_from_slice(MDIA_MAGIC);
        frame.extend_from_slice(sha256);
        put_u16(&mut frame, idx as u16);
        put_u16(&mut frame, total);
        put_u16(&mut frame, chunk.len() as u16);
        frame.extend_from_slice(chunk);
        frames.push(frame);
    }
    Ok(frames)
}

/// Parsed `MDIA` frame header fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MdiaFrameHeader {
    sha256: [u8; 32],
    chunk_idx: u16,
    total_chunks: u16,
}

/// Validate one `MDIA` frame's structure and return its header fields.
///
/// Enforces: minimum length, `MDIA` magic, `payload_len <= 16 KiB`, exact
/// frame length, `total_chunks` in `1..=32`, `chunk_idx < total_chunks`, a
/// full-size payload on every non-final chunk, and a non-empty final payload.
/// Content (SHA-256 and image header) is verified separately by
/// [`MediaChunkReassembler`] once every chunk of a stream has arrived.
fn parse_mdia_frame(frame: &[u8]) -> Result<MdiaFrameHeader, MediaError> {
    if frame.len() < MDIA_HEADER_LEN {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            format!("MDIA frame {} bytes shorter than header", frame.len()),
        ));
    }
    if &frame[..4] != MDIA_MAGIC {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            "MDIA frame missing magic",
        ));
    }
    let mut sha = [0u8; 32];
    sha.copy_from_slice(&frame[4..36]);
    let idx = be_u16(frame, 36);
    let total = be_u16(frame, 38);
    let payload_len = be_u16(frame, 40) as usize;
    if payload_len > MDIA_CHUNK_PAYLOAD {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            format!("MDIA payload_len {payload_len} exceeds {MDIA_CHUNK_PAYLOAD}"),
        ));
    }
    if frame.len() != MDIA_HEADER_LEN + payload_len {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            format!(
                "MDIA frame length {} != header+payload_len {}",
                frame.len(),
                MDIA_HEADER_LEN + payload_len
            ),
        ));
    }
    if total == 0 || total > MAX_TOTAL_CHUNKS {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            format!("MDIA total_chunks {total} outside 1..={MAX_TOTAL_CHUNKS}"),
        ));
    }
    if idx >= total {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            format!("MDIA chunk_idx {idx} >= total_chunks {total}"),
        ));
    }
    // Every chunk except the last must carry a full 16 KiB payload so a
    // truncated mid-stream payload cannot masquerade as complete.
    let is_last = idx + 1 == total;
    if !is_last && payload_len != MDIA_CHUNK_PAYLOAD {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            format!("non-final MDIA chunk {idx} payload_len {payload_len} != {MDIA_CHUNK_PAYLOAD}"),
        ));
    }
    if is_last && payload_len == 0 {
        return Err(err(
            MediaErrorKind::MalformedChunk,
            "final MDIA chunk has empty payload",
        ));
    }
    Ok(MdiaFrameHeader {
        sha256: sha,
        chunk_idx: idx,
        total_chunks: total,
    })
}

/// Stateful out-of-order reassembler for `MDIA` frames.
///
/// Enforces: exact frame length, `MDIA` magic, `total_chunks` in
/// `1..=32`, index in range, consistent hash/total across frames, no
/// duplicate indices, full-size payloads on every non-final chunk, and —
/// once all chunks arrive — SHA-256 equality plus a valid in-bounds image
/// header before the payload is accepted.
#[derive(Debug, Default)]
pub struct MediaChunkReassembler {
    expected_sha256: Option<[u8; 32]>,
    sha256: Option<[u8; 32]>,
    total_chunks: Option<u16>,
    chunks: Vec<Option<Vec<u8>>>,
    received: usize,
    assembled: Option<Vec<u8>>,
}

impl MediaChunkReassembler {
    /// Reassembler that accepts whichever asset digest the stream carries.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reassembler pinned to an expected asset digest; the first chunk's
    /// hash (and the final digest) must match it.
    pub fn with_expected_sha256(expected: [u8; 32]) -> Self {
        Self {
            expected_sha256: Some(expected),
            ..Self::default()
        }
    }

    /// Feed one raw `MDIA` frame. Returns `Ok(true)` exactly once, when the
    /// final chunk completes a verified reassembly; the accepted bytes are
    /// then available via [`Self::assembled_bytes`]. Any failure leaves the
    /// reassembler unusable for that stream (fail-closed).
    pub fn push(&mut self, frame: &[u8]) -> Result<bool, MediaError> {
        if self.assembled.is_some() {
            return Err(err(
                MediaErrorKind::MalformedChunk,
                "reassembler already completed",
            ));
        }
        let header = parse_mdia_frame(frame)?;
        let sha = header.sha256;
        let idx = header.chunk_idx;
        let total = header.total_chunks;

        if let Some(expected) = self.expected_sha256 {
            if sha != expected {
                return Err(err(
                    MediaErrorKind::ChunkMismatch,
                    "MDIA chunk sha256 disagrees with expected digest",
                ));
            }
        }
        match self.sha256 {
            None => {
                self.sha256 = Some(sha);
                self.total_chunks = Some(total);
                self.chunks = vec![None; total as usize];
            }
            Some(seen_sha) => {
                if seen_sha != sha {
                    return Err(err(
                        MediaErrorKind::ChunkMismatch,
                        "MDIA chunk sha256 disagrees with earlier chunks",
                    ));
                }
            }
        }
        if self.total_chunks != Some(total) {
            return Err(err(
                MediaErrorKind::ChunkMismatch,
                format!(
                    "MDIA total_chunks {total} disagrees with earlier {}",
                    self.total_chunks.unwrap_or(0)
                ),
            ));
        }
        let slot = &mut self.chunks[idx as usize];
        if slot.is_some() {
            return Err(err(
                MediaErrorKind::DuplicateChunk,
                format!("MDIA chunk_idx {idx} received twice"),
            ));
        }
        *slot = Some(frame[MDIA_HEADER_LEN..].to_vec());
        self.received += 1;

        if self.received < total as usize {
            return Ok(false);
        }

        // All chunks present: concatenate and verify content address +
        // image header before accepting.
        let mut assembled = Vec::new();
        let total_len_estimate = self
            .chunks
            .iter()
            .map(|c| c.as_ref().map_or(0, |p| p.len()))
            .sum::<usize>();
        assembled.reserve(total_len_estimate);
        for slot in self.chunks.iter() {
            let payload = slot.as_ref().expect("all slots filled");
            assembled.extend_from_slice(payload);
        }
        if assembled.len() > MAX_MEDIA_BYTES {
            return Err(err(
                MediaErrorKind::PayloadTooLarge,
                format!("reassembled {} bytes exceeds {MAX_MEDIA_BYTES}", assembled.len()),
            ));
        }
        let digest = sha256(&assembled);
        let header_sha = self.sha256.expect("sha pinned on first chunk");
        if digest != header_sha {
            return Err(err(
                MediaErrorKind::DigestMismatch,
                "reassembled bytes fail SHA-256 verification",
            ));
        }
        inspect_image_header(&assembled).map_err(|e| {
            err(
                MediaErrorKind::DigestMismatch,
                format!("reassembled bytes fail image validation: {}", e.reason()),
            )
        })?;
        self.assembled = Some(assembled);
        Ok(true)
    }

    /// `true` once a fully verified payload has been accepted.
    pub fn is_complete(&self) -> bool {
        self.assembled.is_some()
    }

    /// Number of distinct chunk indices received so far.
    pub fn received_chunks(&self) -> usize {
        self.received
    }

    /// The verified reassembled payload, available after `push` returned
    /// `Ok(true)`.
    pub fn assembled_bytes(&self) -> Option<&[u8]> {
        self.assembled.as_deref()
    }
}

// ---------------------------------------------------------------------------
// Distance tiers shared by the scheduler and the `megu:media_v1` codec
// ---------------------------------------------------------------------------

/// Distance, in blocks, up to which a canvas is streamed at
/// [`MediaLodTier::Full`].
pub const LOD_FULL_MAX_BLOCKS: f64 = 16.0;
/// Distance, in blocks, up to which a canvas is streamed at
/// [`MediaLodTier::Medium256`].
pub const LOD_MEDIUM_MAX_BLOCKS: f64 = 48.0;
/// Default radius, in blocks, beyond which a canvas is not streamed at all.
pub const DEFAULT_MAX_VIEW_BLOCKS: f64 = 96.0;
/// Default hard per-tick byte budget for [`MediaStreamScheduler`] (32 KiB).
pub const DEFAULT_MAX_BYTES_PER_TICK: usize = 32 * 1024;

/// Resolution tier a canvas is streamed and cached at.
///
/// The tier is chosen from camera distance so a wall of paintings 90 blocks
/// away never costs native-resolution bandwidth or VRAM. The tier travels on
/// the wire ([`MediaWireMessage::RequestAsset`]) so the client caches under
/// exactly the tier the server scheduled, and it is the same ordering key the
/// client LRU uses (`client-port::media_canvas_cache`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MediaLodTier {
    /// 64×64 — distant canvases.
    #[default]
    Thumbnail64 = 0,
    /// 256×256 — mid-range canvases.
    Medium256 = 1,
    /// Native resolution, up to [`MAX_MEDIA_DIMENSION`] — near canvases.
    Full = 2,
}

impl MediaLodTier {
    /// Every tier, cheapest first.
    pub const ALL: [Self; 3] = [Self::Thumbnail64, Self::Medium256, Self::Full];

    /// Stable `megu:media_v1` code for this tier.
    pub const fn wire_code(self) -> u8 {
        self as u8
    }

    /// Inverse of [`Self::wire_code`]; `None` for an unknown code, so a
    /// malformed frame fails closed instead of silently defaulting.
    pub const fn from_wire_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Thumbnail64),
            1 => Some(Self::Medium256),
            2 => Some(Self::Full),
            _ => None,
        }
    }

    /// Longest edge a canvas may occupy at this tier, in texels.
    pub const fn max_dim(self) -> u32 {
        match self {
            Self::Thumbnail64 => 64,
            Self::Medium256 => 256,
            Self::Full => MAX_MEDIA_DIMENSION,
        }
    }

    /// Tier for a camera distance in blocks: `<= 16` → [`Self::Full`],
    /// `<= 48` → [`Self::Medium256`], anything else → [`Self::Thumbnail64`].
    /// A `NaN`/infinite distance takes the cheapest tier rather than a
    /// native-resolution transfer.
    pub fn from_distance_blocks(distance: f64) -> Self {
        if distance <= LOD_FULL_MAX_BLOCKS {
            Self::Full
        } else if distance <= LOD_MEDIUM_MAX_BLOCKS {
            Self::Medium256
        } else {
            Self::Thumbnail64
        }
    }

    /// Next cheaper tier, or `None` at [`Self::Thumbnail64`]. This is the
    /// fallback chain a client walks when the requested tier is not resident.
    pub const fn lower(self) -> Option<Self> {
        match self {
            Self::Thumbnail64 => None,
            Self::Medium256 => Some(Self::Thumbnail64),
            Self::Full => Some(Self::Medium256),
        }
    }
}

/// Euclidean distance in blocks between a player position and a canvas
/// anchor. `NaN` inputs stay `NaN`, which every caller treats as "not
/// visible" (fail closed).
fn distance_blocks(player_pos: [f64; 3], pos: MediaPos) -> f64 {
    let dx = player_pos[0] - f64::from(pos.x);
    let dy = player_pos[1] - f64::from(pos.y);
    let dz = player_pos[2] - f64::from(pos.z);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

// ---------------------------------------------------------------------------
// Generic jar/datapack painting ingestion
// ---------------------------------------------------------------------------

/// Uploader recorded for assets shipped inside a mod jar or datapack instead
/// of uploaded by a player. Shipped content is never charged against a
/// player's upload quota.
pub const SHIPPED_ASSET_UPLOADER: &str = "jar";

/// Datapack directory holding vanilla 1.21.1 `painting_variant` definitions.
const PAINTING_VARIANT_DIR: &str = "painting_variant";
/// Asset directory mods keep raw painting images in.
const PAINTING_IMAGE_DIR: &str = "paintings";
/// Vanilla directory painting variants resolve their texture through.
const PAINTING_TEXTURE_DIR: &str = "textures/painting";
/// Largest accepted painting definition JSON (definitions are tiny).
const MAX_PAINTING_JSON_BYTES: usize = 64 * 1024;

/// One painting variant stored by [`CustomMediaRegistry::ingest_jar_painting_assets`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarPaintingVariant {
    /// Canonical variant id, `<namespace>:<path>`.
    pub variant_id: String,
    /// Texture resource id the variant paints, `<namespace>:<path>`.
    pub asset_id: String,
    /// Content address of the stored image bytes.
    pub sha256: [u8; 32],
    /// Canvas extent in blocks.
    pub width_blocks: u16,
    pub height_blocks: u16,
    /// Jar entry the image bytes came from.
    pub source_path: String,
    /// Pixel dimensions of the stored image.
    pub pixel_width: u16,
    pub pixel_height: u16,
}

/// One variant whose image bytes were byte-identical to an asset the registry
/// already held — stored once, referenced twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarPaintingDedup {
    pub variant_id: String,
    pub sha256: [u8; 32],
}

/// One entry that looked like a painting candidate but could not be
/// registered. Never silent: `path` plus the exact `reason`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JarPaintingRejection {
    /// Jar entry path, or the variant definition that referenced it.
    pub path: String,
    pub reason: String,
}

/// Outcome of one [`CustomMediaRegistry::ingest_jar_painting_assets`] call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JarPaintingIngestReport {
    /// Variants whose bytes were newly stored, ordered by variant id.
    pub registered: Vec<JarPaintingVariant>,
    /// Variants that deduplicated onto bytes already stored, by variant id.
    pub deduplicated: Vec<JarPaintingDedup>,
    /// Entries rejected with a reason, ordered by path.
    pub rejected: Vec<JarPaintingRejection>,
    /// Entries that are not painting candidates at all (mod icons, lang
    /// files, models, ...). Counted so a jar that yielded nothing is
    /// diagnosable.
    pub ignored_entries: usize,
}

impl JarPaintingIngestReport {
    /// Number of variants whose bytes were newly stored.
    pub fn registered_count(&self) -> usize {
        self.registered.len()
    }

    /// Number of variants that deduplicated onto already-stored bytes.
    pub fn deduplicated_count(&self) -> usize {
        self.deduplicated.len()
    }

    /// Number of rejected entries.
    pub fn rejected_count(&self) -> usize {
        self.rejected.len()
    }
}

/// A painting candidate discovered while scanning jar entries.
struct PaintingCandidate<'a> {
    variant_id: String,
    asset_id: String,
    source_path: String,
    bytes: &'a [u8],
    /// Block extent the source declaration carried, when it carried one.
    declared_blocks: Option<(u16, u16)>,
}

/// Parsed painting declaration: the vanilla `painting_variant` body, or the
/// optional sibling `<name>.json` a mod keeps next to a raw painting image.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PaintingJsonDef {
    /// `asset_id` — present in vanilla `painting_variant` definitions.
    asset_id: Option<String>,
    width: u16,
    height: u16,
}

/// `<namespace>:<path>` split with both halves validated as resource names.
fn split_resource_id(id: &str) -> Result<(&str, &str), MediaError> {
    let (namespace, path) = id.split_once(':').ok_or_else(|| {
        err(
            MediaErrorKind::InvalidDefinition,
            format!("resource id '{id}' is missing its namespace"),
        )
    })?;
    if !is_legal_namespace(namespace) {
        return Err(err(
            MediaErrorKind::InvalidDefinition,
            format!("resource id '{id}' has an illegal namespace"),
        ));
    }
    if !is_legal_resource_path(path) {
        return Err(err(
            MediaErrorKind::InvalidDefinition,
            format!("resource id '{id}' has an illegal path"),
        ));
    }
    Ok((namespace, path))
}

/// Whether `namespace` is a legal Minecraft resource namespace.
fn is_legal_namespace(namespace: &str) -> bool {
    !namespace.is_empty()
        && !namespace.contains("..")
        && namespace
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.'))
}

/// Whether `path` is a legal resource path: `/`-separated, no empty, `.`, or
/// `..` segments, and every character from the resource-name alphabet.
fn is_legal_resource_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.chars().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.')
                })
        })
}

/// Lower-cased extension of `path`, or `""` when it has none.
fn path_extension(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension,
        _ => "",
    }
}

/// Path with its final extension replaced by `extension`.
fn with_extension(path: &str, extension: &str) -> String {
    match path.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => format!("{stem}.{extension}"),
        _ => format!("{path}.{extension}"),
    }
}

/// Path with its final extension removed.
fn path_without_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => path,
    }
}

fn is_painting_image_extension(extension: &str) -> bool {
    extension.eq_ignore_ascii_case("png")
        || extension.eq_ignore_ascii_case("jpg")
        || extension.eq_ignore_ascii_case("jpeg")
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let next = a % b;
        a = b;
        b = next;
    }
    a.max(1)
}

/// Block extent for a painting image that declares no extent: the pixel
/// aspect ratio reduced to the smallest integer block rectangle that stays
/// inside `1..=MAX_CANVAS_BLOCKS`. A square 1024×1024 painting is `1×1`, a
/// 128×64 one is `2×1`, and a 1000×750 one is `4×3`.
fn blocks_from_pixel_aspect(width: u32, height: u32) -> (u16, u16) {
    let max = u32::from(MAX_CANVAS_BLOCKS);
    let divisor = gcd_u32(width.max(1), height.max(1));
    let mut w = (width.max(1) / divisor).max(1);
    let mut h = (height.max(1) / divisor).max(1);
    if w > max || h > max {
        let scale = w.max(h).div_ceil(max);
        w = w.div_ceil(scale).clamp(1, max);
        h = h.div_ceil(scale).clamp(1, max);
    }
    (w as u16, h as u16)
}

fn painting_json_limits() -> megu_core::json::JsonLimits {
    megu_core::json::JsonLimits {
        max_depth: 8,
        max_nodes: 256,
        max_bytes: MAX_PAINTING_JSON_BYTES,
    }
}

/// Parse a painting declaration body.
///
/// `asset_id` is optional here — vanilla `painting_variant` files require it,
/// a mod's sibling `<name>.json` may omit it — while `width`/`height` are
/// required and must be integral block extents inside `1..=MAX_CANVAS_BLOCKS`.
fn parse_painting_json(bytes: &[u8]) -> Result<PaintingJsonDef, MediaError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        err(
            MediaErrorKind::InvalidDefinition,
            "painting definition is not valid UTF-8",
        )
    })?;
    let value = megu_core::json::parse_json_with_limits(text, painting_json_limits(), true)
        .map_err(|e| {
            err(
                MediaErrorKind::InvalidDefinition,
                format!("painting definition is not valid JSON: {}", e.message),
            )
        })?;
    let megu_core::json::JsonValue::Object(members) = value else {
        return Err(err(
            MediaErrorKind::InvalidDefinition,
            "painting definition is not a JSON object",
        ));
    };
    let mut asset_id = None;
    let mut width = None;
    let mut height = None;
    for (key, value) in members {
        match (key.as_str(), value) {
            ("asset_id", megu_core::json::JsonValue::String(id)) => asset_id = Some(id),
            ("width", megu_core::json::JsonValue::Number(number)) => width = Some(number),
            ("height", megu_core::json::JsonValue::Number(number)) => height = Some(number),
            _ => {}
        }
    }
    let width = block_extent_field("width", width)?;
    let height = block_extent_field("height", height)?;
    if let Some(id) = asset_id.as_deref() {
        split_resource_id(id)?;
    }
    Ok(PaintingJsonDef {
        asset_id,
        width,
        height,
    })
}

/// Validate one `width`/`height` field: present, integral, and
/// `1..=MAX_CANVAS_BLOCKS`.
fn block_extent_field(field: &str, value: Option<f64>) -> Result<u16, MediaError> {
    let number = value.ok_or_else(|| {
        err(
            MediaErrorKind::InvalidDefinition,
            format!("painting definition has no numeric '{field}'"),
        )
    })?;
    if !number.is_finite() || number.fract() != 0.0 {
        return Err(err(
            MediaErrorKind::InvalidDefinition,
            format!("painting '{field}' {number} is not an integral block extent"),
        ));
    }
    if number < 1.0 || number > f64::from(MAX_CANVAS_BLOCKS) {
        return Err(err(
            MediaErrorKind::InvalidDimensions,
            format!("painting '{field}' {number} outside 1..={MAX_CANVAS_BLOCKS}"),
        ));
    }
    Ok(number as u16)
}

/// Jar entry path a painting variant's `asset_id` resolves its texture to:
/// `assets/<ns>/<textures/painting>/<path>.png`.
fn painting_texture_entry_path(asset_id: &str) -> Result<String, MediaError> {
    let (namespace, path) = split_resource_id(asset_id)?;
    Ok(format!(
        "assets/{namespace}/{PAINTING_TEXTURE_DIR}/{path}.png"
    ))
}

impl CustomMediaRegistry {
    /// Ingest every painting asset a mod jar or datapack ships.
    ///
    /// Two namespace-generic entry shapes are recognized — nothing here names
    /// a specific mod, so any painting/media mod lands on the same path:
    ///
    /// * `data/<namespace>/painting_variant/<id>.json` — the vanilla 1.21.1
    ///   declarative painting, paired with the
    ///   `assets/<asset_ns>/textures/painting/<path>.png` its `asset_id`
    ///   names. `width`/`height` are the block extent.
    /// * `assets/<namespace>/paintings/**/*.{png,jpg,jpeg}` — a mod's own
    ///   painting directory. The block extent comes from a sibling
    ///   `<name>.json` (`width`/`height`) when present, otherwise from the
    ///   image's pixel aspect ratio.
    ///
    /// Every image goes through [`inspect_image_header`] — PNG/JPEG only,
    /// in-bounds dimensions, bounded payload — and is stored content-addressed,
    /// so identical bytes shipped under two paths cost one blob. Shipped
    /// assets are recorded as [`SHIPPED_ASSET_UPLOADER`] and are not charged
    /// against a player's upload quota.
    ///
    /// Nothing fails silently: every entry that looked like a painting
    /// candidate but could not be registered lands in
    /// [`JarPaintingIngestReport::rejected`] with its exact reason, and every
    /// entry that is simply not a painting is counted in
    /// [`JarPaintingIngestReport::ignored_entries`]. Returns the full report
    /// rather than failing the whole jar on one bad file.
    pub fn ingest_jar_painting_assets<'a, I>(&mut self, entries: I) -> JarPaintingIngestReport
    where
        I: IntoIterator<Item = (&'a str, &'a [u8])>,
    {
        let entries: Vec<(&'a str, &'a [u8])> = entries.into_iter().collect();
        let mut by_path: HashMap<&'a str, &'a [u8]> = HashMap::new();
        for (path, bytes) in &entries {
            by_path.entry(*path).or_insert(*bytes);
        }

        let mut report = JarPaintingIngestReport::default();
        let mut candidates: Vec<PaintingCandidate<'a>> = Vec::with_capacity(entries.len());

        for (path, bytes) in &entries {
            let (namespace, rest) = match path.split_once('/') {
                Some(("data", tail)) | Some(("assets", tail)) => match tail.split_once('/') {
                    Some((namespace, rest)) => (namespace, rest),
                    None => {
                        report.ignored_entries += 1;
                        continue;
                    }
                },
                _ => {
                    report.ignored_entries += 1;
                    continue;
                }
            };
            if !is_legal_namespace(namespace) {
                report.rejected.push(JarPaintingRejection {
                    path: (*path).to_string(),
                    reason: format!("'{namespace}' is not a legal resource namespace"),
                });
                continue;
            }
            let is_data = path.starts_with("data/");
            if is_data {
                let Some(variant_path) = rest
                    .strip_prefix(PAINTING_VARIANT_DIR)
                    .and_then(|tail| tail.strip_prefix('/'))
                    .and_then(|tail| tail.strip_suffix(".json"))
                else {
                    report.ignored_entries += 1;
                    continue;
                };
                let variant_id = format!("{namespace}:{variant_path}");
                let definition = match parse_painting_json(bytes) {
                    Ok(definition) => definition,
                    Err(e) => {
                        report.rejected.push(JarPaintingRejection {
                            path: (*path).to_string(),
                            reason: e.reason().to_string(),
                        });
                        continue;
                    }
                };
                let Some(asset_id) = definition.asset_id.clone() else {
                    report.rejected.push(JarPaintingRejection {
                        path: (*path).to_string(),
                        reason: format!(
                            "painting_variant '{variant_id}' declares no 'asset_id' texture"
                        ),
                    });
                    continue;
                };
                let texture_path = match painting_texture_entry_path(&asset_id) {
                    Ok(texture_path) => texture_path,
                    Err(e) => {
                        report.rejected.push(JarPaintingRejection {
                            path: (*path).to_string(),
                            reason: e.reason().to_string(),
                        });
                        continue;
                    }
                };
                let Some(texture_bytes) = by_path.get(texture_path.as_str()) else {
                    report.rejected.push(JarPaintingRejection {
                        path: (*path).to_string(),
                        reason: format!(
                            "painting_variant '{variant_id}' references missing texture entry '{texture_path}'"
                        ),
                    });
                    continue;
                };
                candidates.push(PaintingCandidate {
                    variant_id,
                    asset_id,
                    source_path: texture_path,
                    bytes: texture_bytes,
                    declared_blocks: Some((definition.width, definition.height)),
                });
                continue;
            }

            let Some(relative) = rest
                .strip_prefix(PAINTING_IMAGE_DIR)
                .and_then(|tail| tail.strip_prefix('/'))
            else {
                report.ignored_entries += 1;
                continue;
            };
            let extension = path_extension(path);
            if extension.eq_ignore_ascii_case("json") {
                // Sibling declaration for a painting image: consumed by the
                // image it belongs to, never an asset on its own.
                report.ignored_entries += 1;
                continue;
            }
            if !is_painting_image_extension(extension) {
                report.rejected.push(JarPaintingRejection {
                    path: (*path).to_string(),
                    reason: format!(
                        "unsupported painting image format '{extension}' (PNG and JPEG only)"
                    ),
                });
                continue;
            }
            let declared_blocks = match by_path.get(with_extension(path, "json").as_str()) {
                Some(companion) => match parse_painting_json(companion) {
                    Ok(definition) => Some((definition.width, definition.height)),
                    Err(e) => {
                        report.rejected.push(JarPaintingRejection {
                            path: (*path).to_string(),
                            reason: format!("sibling definition rejected: {}", e.reason()),
                        });
                        continue;
                    }
                },
                None => None,
            };
            candidates.push(PaintingCandidate {
                variant_id: format!("{namespace}:{}", path_without_extension(relative)),
                asset_id: format!("{namespace}:{}", path_without_extension(relative)),
                source_path: (*path).to_string(),
                bytes,
                declared_blocks,
            });
        }

        // Deterministic order, and a declared extent wins over an inferred
        // one: when the same bytes arrive both as a vanilla variant texture
        // and as a raw `paintings/` image, the declared variant registers and
        // the raw copy reports as the duplicate.
        candidates.sort_by(|a, b| {
            a.variant_id
                .cmp(&b.variant_id)
                .then_with(|| a.declared_blocks.is_none().cmp(&b.declared_blocks.is_none()))
                .then_with(|| a.source_path.cmp(&b.source_path))
        });
        for candidate in candidates {
            match self.register_shipped_painting(&candidate) {
                Ok(JarPaintingOutcome::Registered(variant)) => report.registered.push(variant),
                Ok(JarPaintingOutcome::Deduplicated(dedup)) => report.deduplicated.push(dedup),
                Err(rejection) => report.rejected.push(rejection),
            }
        }
        report
            .rejected
            .sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.reason.cmp(&b.reason)));
        report
    }

    /// Validate and store one painting candidate without charging a player
    /// upload quota. Every failure becomes a [`JarPaintingRejection`] so the
    /// caller reports it instead of dropping it.
    fn register_shipped_painting(
        &mut self,
        candidate: &PaintingCandidate<'_>,
    ) -> Result<JarPaintingOutcome, JarPaintingRejection> {
        let rejection = |reason: String| JarPaintingRejection {
            path: candidate.source_path.clone(),
            reason,
        };
        let (format, pixel_width, pixel_height) =
            inspect_image_header(candidate.bytes).map_err(|e| rejection(e.reason().to_string()))?;
        if let Err(e) = validate_title(&candidate.variant_id) {
            return Err(rejection(format!(
                "variant id '{}' is not a usable asset title: {}",
                candidate.variant_id,
                e.reason()
            )));
        }
        let (width_blocks, height_blocks) = match candidate.declared_blocks {
            Some(blocks) => blocks,
            None => blocks_from_pixel_aspect(u32::from(pixel_width), u32::from(pixel_height)),
        };
        let digest = sha256(candidate.bytes);
        if self.assets.contains_key(&digest) {
            return Ok(JarPaintingOutcome::Deduplicated(JarPaintingDedup {
                variant_id: candidate.variant_id.clone(),
                sha256: digest,
            }));
        }
        let meta = MediaAssetMeta {
            sha256: digest,
            format,
            width: pixel_width,
            height: pixel_height,
            byte_len: candidate.bytes.len() as u32,
            title: candidate.variant_id.clone(),
            uploader: SHIPPED_ASSET_UPLOADER.to_string(),
        };
        self.assets.insert(
            digest,
            StoredAsset {
                meta,
                bytes: candidate.bytes.to_vec(),
            },
        );
        Ok(JarPaintingOutcome::Registered(JarPaintingVariant {
            variant_id: candidate.variant_id.clone(),
            asset_id: candidate.asset_id.clone(),
            sha256: digest,
            width_blocks,
            height_blocks,
            source_path: candidate.source_path.clone(),
            pixel_width,
            pixel_height,
        }))
    }
}

/// How one painting candidate was resolved during ingestion.
enum JarPaintingOutcome {
    Registered(JarPaintingVariant),
    Deduplicated(JarPaintingDedup),
}

// ---------------------------------------------------------------------------
// Per-tick visibility, LOD and byte-budget stream scheduler
// ---------------------------------------------------------------------------

/// One `MDIA` chunk queued for the current tick, tagged with the LOD tier the
/// client must cache it under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaTickChunk {
    /// Asset the chunk belongs to.
    pub digest: [u8; 32],
    /// Tier the client should store this canvas at.
    pub lod: MediaLodTier,
    /// The complete `MDIA` frame, ready for [`MediaWireMessage::Chunk`].
    pub frame: Vec<u8>,
}

impl MediaTickChunk {
    /// Exact `megu:media_v1` wire size of this chunk message.
    pub fn wire_len(&self) -> usize {
        MMV1_HEADER_LEN + self.frame.len()
    }
}

/// What one [`MediaStreamScheduler::poll_tick_chunks`] call decided to send.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaTickPlan {
    /// Chunks to send this tick, nearest canvas first.
    pub chunks: Vec<MediaTickChunk>,
    /// Exact wire bytes in `chunks`; always `<=` the tick budget.
    pub bytes: usize,
    /// Canvases the plan skipped: another dimension, outside
    /// [`MediaStreamScheduler::max_view_blocks`], or already advertised in the
    /// client's `HAVE` set.
    pub culled: usize,
    /// Canvases skipped because their asset bytes are missing or cannot be
    /// framed. A non-zero value here is an integrity bug, not normal traffic.
    pub skipped_unavailable: usize,
    /// Chunk frames still queued across every in-flight stream after this
    /// tick.
    pub remaining_chunks: usize,
}

/// Per-stream chunk cursor. A stream whose every chunk has been emitted keeps
/// its entry with `frames` cleared so the next tick cannot restart it — the
/// client's `HAVE` advertisement or an explicit re-request clears the entry.
#[derive(Debug, Default)]
struct StreamCursor {
    frames: Vec<Vec<u8>>,
    next: usize,
    delivered: bool,
}

/// Distance- and budget-aware scheduler for `megu:media_v1`.
///
/// This is what makes a wall of custom paintings cheap: instead of pushing
/// every asset to every client (the eager full-resolution sync heavy Java
/// painting mods do), one scheduler per player decides each tick
///
/// * **what is visible** — canvases in the player's dimension within
///   [`Self::max_view_blocks`] (default [`DEFAULT_MAX_VIEW_BLOCKS`]),
/// * **at which tier** — [`MediaLodTier`] from distance, so a painting 90
///   blocks away is cached as a 64×64 thumbnail,
/// * **what the client already has** — digests advertised in `HaveDigests`
///   are never queued again,
/// * **how much wire traffic one tick may cost** — a hard byte ceiling
///   (default [`DEFAULT_MAX_BYTES_PER_TICK`]) spent nearest-canvas-first, so
///   the transfer spreads across ticks instead of bursting on chunk load.
///
/// Ordering and accounting are deterministic: equal distances break ties by
/// asset digest then tier, so the same world state yields the same plan.
#[derive(Debug)]
pub struct MediaStreamScheduler {
    max_view_blocks: f64,
    max_bytes_per_tick: usize,
    client_have: BTreeSet<[u8; 32]>,
    cursors: BTreeMap<([u8; 32], MediaLodTier), StreamCursor>,
}

impl Default for MediaStreamScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaStreamScheduler {
    /// Scheduler with [`DEFAULT_MAX_VIEW_BLOCKS`] and
    /// [`DEFAULT_MAX_BYTES_PER_TICK`].
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_VIEW_BLOCKS, DEFAULT_MAX_BYTES_PER_TICK)
    }

    /// Scheduler with explicit limits. A non-finite or non-positive
    /// `max_view_blocks` culls every canvas rather than streaming
    /// unboundedly (fail closed).
    pub fn with_limits(max_view_blocks: f64, max_bytes_per_tick: usize) -> Self {
        Self {
            max_view_blocks,
            max_bytes_per_tick,
            client_have: BTreeSet::new(),
            cursors: BTreeMap::new(),
        }
    }

    /// Visibility radius in blocks.
    pub fn max_view_blocks(&self) -> f64 {
        self.max_view_blocks
    }

    /// Configured per-tick wire byte ceiling.
    pub fn max_bytes_per_tick(&self) -> usize {
        self.max_bytes_per_tick
    }

    /// Streams that still have chunks to emit.
    pub fn in_flight_streams(&self) -> usize {
        self.cursors.values().filter(|c| !c.delivered).count()
    }

    /// Streams whose chunks have all been emitted at least once.
    pub fn delivered_streams(&self) -> usize {
        self.cursors.values().filter(|c| c.delivered).count()
    }

    /// Whether `digest` was advertised by the client.
    pub fn has_client_digest(&self, digest: &[u8; 32]) -> bool {
        self.client_have.contains(digest)
    }

    /// Record one client `HAVE` digest. Returns `true` when it was new.
    /// Any queued stream for that digest is dropped: the client already holds
    /// the bytes.
    pub fn note_client_have(&mut self, digest: [u8; 32]) -> bool {
        let newly_advertised = self.client_have.insert(digest);
        self.cursors.retain(|key, _| key.0 != digest);
        newly_advertised
    }

    /// Record a whole `HaveDigests` frame. Returns how many were new.
    pub fn apply_have_digests(&mut self, digests: &[[u8; 32]]) -> usize {
        digests
            .iter()
            .filter(|digest| self.note_client_have(**digest))
            .count()
    }

    /// Drop the client-`HAVE` record and every queued stream for `digest`, so
    /// the next tick restarts its transfer — the remedy after the client
    /// evicted the canvas from its VRAM cache.
    pub fn forget_digest(&mut self, digest: &[u8; 32]) {
        self.client_have.remove(digest);
        self.cursors.retain(|key, _| key.0 != *digest);
    }

    /// Re-arm every stream for `digest` (client `RequestAsset` handling).
    pub fn request_asset(&mut self, digest: &[u8; 32]) {
        self.forget_digest(digest);
    }

    /// Forget all streams and everything the client advertised.
    pub fn reset(&mut self) {
        self.client_have.clear();
        self.cursors.clear();
    }

    /// One tick with the configured [`Self::max_bytes_per_tick`] ceiling.
    ///
    /// DEBT(media-server-tick): nothing in the workspace drives a media tick
    /// yet — no server-side [`MediaStreamScheduler`] owner exists, so the only
    /// call sites are this module's tests. The live caller is the server player
    /// tick, which should call [`Self::poll_tick_chunks`] with its own wire
    /// budget once that owner lands.
    pub fn poll_tick(
        &mut self,
        registry: &CustomMediaRegistry,
        dim: &str,
        player_pos: [f64; 3],
    ) -> MediaTickPlan {
        self.poll_tick_chunks(registry, dim, player_pos, self.max_bytes_per_tick)
    }

    /// One tick with an explicit wire byte budget.
    ///
    /// Emits at most `budget_bytes` of [`MediaTickChunk`]s — the exact
    /// `megu:media_v1` size of every emitted message, framed `MDIA` header
    /// included — visiting visible canvases nearest-first. A stream whose next
    /// chunk does not fit is skipped (not truncated, not partially framed) and
    /// keeps its position for the next tick, so the transfer costs at most one
    /// tick budget per tick no matter how many paintings are in view.
    pub fn poll_tick_chunks(
        &mut self,
        registry: &CustomMediaRegistry,
        dim: &str,
        player_pos: [f64; 3],
        budget_bytes: usize,
    ) -> MediaTickPlan {
        if registry.canvases.is_empty() {
            return MediaTickPlan::default();
        }
        let mut plan = MediaTickPlan::default();
        let mut nearest: BTreeMap<([u8; 32], MediaLodTier), f64> = BTreeMap::new();
        for canvas in registry.canvases() {
            if canvas.dim != dim {
                plan.culled += 1;
                continue;
            }
            let distance = distance_blocks(player_pos, canvas.pos);
            // `NaN` and out-of-radius distances both fail this test, so a
            // corrupt player position culls instead of streaming blindly.
            if distance.is_nan() || distance > self.max_view_blocks {
                plan.culled += 1;
                continue;
            }
            if self.client_have.contains(&canvas.media_sha256) {
                plan.culled += 1;
                continue;
            }
            if registry.asset_bytes(&canvas.media_sha256).is_none() {
                plan.skipped_unavailable += 1;
                continue;
            }
            let tier = MediaLodTier::from_distance_blocks(distance);
            nearest
                .entry((canvas.media_sha256, tier))
                .and_modify(|seen| {
                    if distance < *seen {
                        *seen = distance;
                    }
                })
                .or_insert(distance);
        }

        let mut order: Vec<(([u8; 32], MediaLodTier), f64)> = nearest.into_iter().collect();
        order.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        for (key, _) in order {
            if budget_bytes.saturating_sub(plan.bytes) == 0 {
                break;
            }
            let (digest, lod) = key;
            if let std::collections::btree_map::Entry::Vacant(slot) = self.cursors.entry(key) {
                match Self::build_cursor(registry, &key) {
                    Ok(cursor) => {
                        slot.insert(cursor);
                    }
                    Err(_) => {
                        plan.skipped_unavailable += 1;
                        continue;
                    }
                }
            }
            let Some(cursor) = self.cursors.get_mut(&key) else {
                continue;
            };
            while let Some(frame_len) = cursor.frames.get(cursor.next).map(Vec::len) {
                let cost = MMV1_HEADER_LEN + frame_len;
                if cost > budget_bytes.saturating_sub(plan.bytes) {
                    break;
                }
                plan.chunks.push(MediaTickChunk {
                    digest,
                    lod,
                    frame: cursor.frames[cursor.next].clone(),
                });
                plan.bytes += cost;
                cursor.next += 1;
            }
            if cursor.next >= cursor.frames.len() {
                cursor.frames.clear();
                cursor.next = 0;
                cursor.delivered = true;
            }
        }

        plan.remaining_chunks = self
            .cursors
            .values()
            .filter(|cursor| !cursor.delivered)
            .map(|cursor| cursor.frames.len() - cursor.next)
            .sum();
        plan
    }

    /// Frame every chunk of one stream, fail-closed.
    fn build_cursor(
        registry: &CustomMediaRegistry,
        key: &([u8; 32], MediaLodTier),
    ) -> Result<StreamCursor, MediaError> {
        let Some(bytes) = registry.asset_bytes(&key.0) else {
            return Err(err(
                MediaErrorKind::UnknownAsset,
                "stream references an unregistered media sha256",
            ));
        };
        Ok(StreamCursor {
            frames: encode_media_chunks(&key.0, bytes)?,
            next: 0,
            delivered: false,
        })
    }
}

// ---------------------------------------------------------------------------
// `megu:media_v1` wire codec
// ---------------------------------------------------------------------------

/// `MMV1` frame tag.
pub const MMV1_TAG: &[u8; 4] = b"MMV1";
/// Fixed `MMV1` header: tag(4) + kind(1) + payload_len u32 BE(4).
pub const MMV1_HEADER_LEN: usize = 4 + 1 + 4;
/// Largest accepted `MMV1` payload in bytes.
pub const MMV1_MAX_PAYLOAD: usize = 64 * 1024;
/// Maximum digests one `HaveDigests` frame may carry.
pub const MAX_HAVE_DIGESTS_PER_FRAME: usize = 512;

/// One `megu:media_v1` message.
///
/// Framing is `MMV1` ‖ kind u8 ‖ payload_len u32 BE ‖ payload, with
/// `payload_len` counting the payload only. [`MediaWireMessage::decode`] is
/// strict: a wrong tag, unknown kind, or a length that does not exactly
/// consume the frame (truncated *or* trailing bytes) fails closed as
/// [`MediaErrorKind::MalformedWire`]; an invalid LOD tier code, facing code,
/// or canvas extent fails closed as well; and an embedded chunk is re-checked
/// as a real `MDIA` frame, so [`MediaErrorKind::MalformedChunk`] surfaces
/// before a byte reaches the reassembler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaWireMessage {
    /// client → server: digests the client already holds.
    HaveDigests { digests: Vec<[u8; 32]> },
    /// client → server: send `digest` for the given tier.
    RequestAsset { digest: [u8; 32], lod: MediaLodTier },
    /// server → client: one validated `MDIA` chunk.
    Chunk { frame: Vec<u8> },
    /// server → client: a wall canvas placement.
    CanvasPlace(CanvasPlacement),
    /// server → client: remove a canvas.
    CanvasRemove { canvas_id: u64 },
}

impl MediaWireMessage {
    /// Wire code for [`Self::HaveDigests`].
    pub const KIND_HAVE_DIGESTS: u8 = 1;
    /// Wire code for [`Self::RequestAsset`].
    pub const KIND_REQUEST_ASSET: u8 = 2;
    /// Wire code for [`Self::Chunk`].
    pub const KIND_CHUNK: u8 = 3;
    /// Wire code for [`Self::CanvasPlace`].
    pub const KIND_CANVAS_PLACE: u8 = 4;
    /// Wire code for [`Self::CanvasRemove`].
    pub const KIND_CANVAS_REMOVE: u8 = 5;

    /// Wire code for this message.
    pub fn kind(&self) -> u8 {
        match self {
            Self::HaveDigests { .. } => Self::KIND_HAVE_DIGESTS,
            Self::RequestAsset { .. } => Self::KIND_REQUEST_ASSET,
            Self::Chunk { .. } => Self::KIND_CHUNK,
            Self::CanvasPlace(_) => Self::KIND_CANVAS_PLACE,
            Self::CanvasRemove { .. } => Self::KIND_CANVAS_REMOVE,
        }
    }

    /// Encode to one `MMV1` frame, validating every field on the way out so a
    /// server can never emit a frame its own decoder would reject.
    pub fn encode(&self) -> Result<Vec<u8>, MediaError> {
        let mut payload: Vec<u8> = Vec::new();
        match self {
            Self::HaveDigests { digests } => {
                if digests.len() > MAX_HAVE_DIGESTS_PER_FRAME {
                    return Err(err(
                        MediaErrorKind::MalformedWire,
                        format!(
                            "HAVE frame carries {} digests, limit {MAX_HAVE_DIGESTS_PER_FRAME}",
                            digests.len()
                        ),
                    ));
                }
                put_u16(&mut payload, digests.len() as u16);
                for digest in digests {
                    payload.extend_from_slice(digest);
                }
            }
            Self::RequestAsset { digest, lod } => {
                payload.extend_from_slice(digest);
                payload.push(lod.wire_code());
            }
            Self::Chunk { frame } => {
                parse_mdia_frame(frame)?;
                payload.extend_from_slice(frame);
            }
            Self::CanvasPlace(placement) => encode_canvas_placement(&mut payload, placement)?,
            Self::CanvasRemove { canvas_id } => payload.extend_from_slice(&canvas_id.to_be_bytes()),
        }
        if payload.len() > MMV1_MAX_PAYLOAD {
            return Err(err(
                MediaErrorKind::MalformedWire,
                format!("MMV1 payload {} exceeds {MMV1_MAX_PAYLOAD}", payload.len()),
            ));
        }
        let mut out = Vec::with_capacity(MMV1_HEADER_LEN + payload.len());
        out.extend_from_slice(MMV1_TAG);
        out.push(self.kind());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Decode one `MMV1` frame, fail-closed on every structural anomaly.
    pub fn decode(frame: &[u8]) -> Result<Self, MediaError> {
        if frame.len() < MMV1_HEADER_LEN {
            return Err(err(
                MediaErrorKind::MalformedWire,
                format!(
                    "MMV1 frame {} bytes shorter than the {MMV1_HEADER_LEN}-byte header",
                    frame.len()
                ),
            ));
        }
        if &frame[..4] != MMV1_TAG {
            return Err(err(
                MediaErrorKind::MalformedWire,
                "MMV1 frame missing its tag",
            ));
        }
        let kind = frame[4];
        let declared = be_u32(frame, 5) as usize;
        let payload = &frame[MMV1_HEADER_LEN..];
        if declared != payload.len() {
            return Err(err(
                MediaErrorKind::MalformedWire,
                format!(
                    "MMV1 payload_len {declared} does not consume the {} trailing bytes",
                    payload.len()
                ),
            ));
        }
        if declared > MMV1_MAX_PAYLOAD {
            return Err(err(
                MediaErrorKind::MalformedWire,
                format!("MMV1 payload {declared} exceeds {MMV1_MAX_PAYLOAD}"),
            ));
        }
        match kind {
            Self::KIND_HAVE_DIGESTS => {
                if payload.len() < 2 {
                    return Err(err(
                        MediaErrorKind::MalformedWire,
                        "HAVE frame has no digest count",
                    ));
                }
                let count = be_u16(payload, 0) as usize;
                if count > MAX_HAVE_DIGESTS_PER_FRAME {
                    return Err(err(
                        MediaErrorKind::MalformedWire,
                        format!("HAVE frame count {count} exceeds {MAX_HAVE_DIGESTS_PER_FRAME}"),
                    ));
                }
                if payload.len() != 2 + count * 32 {
                    return Err(err(
                        MediaErrorKind::MalformedWire,
                        format!(
                            "HAVE frame is {} bytes for {count} digests",
                            payload.len()
                        ),
                    ));
                }
                let mut digests = Vec::with_capacity(count);
                for index in 0..count {
                    let start = 2 + index * 32;
                    let mut digest = [0u8; 32];
                    digest.copy_from_slice(&payload[start..start + 32]);
                    digests.push(digest);
                }
                Ok(Self::HaveDigests { digests })
            }
            Self::KIND_REQUEST_ASSET => {
                if payload.len() != 33 {
                    return Err(err(
                        MediaErrorKind::MalformedWire,
                        format!("REQUEST_ASSET payload is {} bytes, expected 33", payload.len()),
                    ));
                }
                let mut digest = [0u8; 32];
                digest.copy_from_slice(&payload[..32]);
                let code = payload[32];
                let lod = MediaLodTier::from_wire_code(code).ok_or_else(|| {
                    err(
                        MediaErrorKind::MalformedWire,
                        format!("REQUEST_ASSET carries unknown LOD tier code {code}"),
                    )
                })?;
                Ok(Self::RequestAsset { digest, lod })
            }
            Self::KIND_CHUNK => {
                parse_mdia_frame(payload)?;
                Ok(Self::Chunk {
                    frame: payload.to_vec(),
                })
            }
            Self::KIND_CANVAS_PLACE => Ok(Self::CanvasPlace(decode_canvas_placement(payload)?)),
            Self::KIND_CANVAS_REMOVE => {
                if payload.len() != 8 {
                    return Err(err(
                        MediaErrorKind::MalformedWire,
                        format!("CANVAS_REMOVE payload is {} bytes, expected 8", payload.len()),
                    ));
                }
                let mut id = [0u8; 8];
                id.copy_from_slice(payload);
                Ok(Self::CanvasRemove {
                    canvas_id: u64::from_be_bytes(id),
                })
            }
            other => Err(err(
                MediaErrorKind::MalformedWire,
                format!("unknown MMV1 message kind {other}"),
            )),
        }
    }
}

fn be_i32(bytes: &[u8], at: usize) -> i32 {
    i32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Wire code for a canvas facing: the four horizontal directions first, then
/// the two vertical axes, so a wall canvas has a compact code.
fn facing_wire_code(facing: CanvasFacing) -> u8 {
    match facing {
        CanvasFacing::North => 0,
        CanvasFacing::South => 1,
        CanvasFacing::East => 2,
        CanvasFacing::West => 3,
        CanvasFacing::Up => 4,
        CanvasFacing::Down => 5,
    }
}

fn facing_from_wire_code(code: u8) -> Result<CanvasFacing, MediaError> {
    match code {
        0 => Ok(CanvasFacing::North),
        1 => Ok(CanvasFacing::South),
        2 => Ok(CanvasFacing::East),
        3 => Ok(CanvasFacing::West),
        4 => Ok(CanvasFacing::Up),
        5 => Ok(CanvasFacing::Down),
        other => Err(err(
            MediaErrorKind::MalformedWire,
            format!("canvas placement carries unknown facing code {other}"),
        )),
    }
}

fn encode_canvas_placement(
    out: &mut Vec<u8>,
    placement: &CanvasPlacement,
) -> Result<(), MediaError> {
    validate_name("dim", &placement.dim, MAX_NAME_CHARS)?;
    out.extend_from_slice(&placement.id.to_be_bytes());
    put_u16(out, placement.dim.len() as u16);
    out.extend_from_slice(placement.dim.as_bytes());
    out.extend_from_slice(&placement.pos.x.to_be_bytes());
    out.extend_from_slice(&placement.pos.y.to_be_bytes());
    out.extend_from_slice(&placement.pos.z.to_be_bytes());
    out.push(facing_wire_code(placement.facing));
    put_u16(out, placement.width_blocks);
    put_u16(out, placement.height_blocks);
    out.extend_from_slice(&placement.media_sha256);
    Ok(())
}

fn decode_canvas_placement(payload: &[u8]) -> Result<CanvasPlacement, MediaError> {
    if payload.len() < 10 {
        return Err(err(
            MediaErrorKind::MalformedWire,
            "CANVAS_PLACE payload shorter than its id and dim length",
        ));
    }
    let mut id = [0u8; 8];
    id.copy_from_slice(&payload[..8]);
    let dim_len = be_u16(payload, 8) as usize;
    let dim_start = 10;
    let dim_end = dim_start + dim_len;
    // id(8) + dim_len(2) + dim + pos(12) + facing(1) + width(2) + height(2)
    // + sha256(32).
    if payload.len() != dim_end + 49 {
        return Err(err(
            MediaErrorKind::MalformedWire,
            format!(
                "CANVAS_PLACE payload is {} bytes, expected {}",
                payload.len(),
                dim_end + 49
            ),
        ));
    }
    let dim = std::str::from_utf8(&payload[dim_start..dim_end]).map_err(|_| {
        err(
            MediaErrorKind::InvalidName,
            "canvas placement dim is not valid UTF-8",
        )
    })?;
    validate_name("dim", dim, MAX_NAME_CHARS)?;
    let x = be_i32(payload, dim_end);
    let y = be_i32(payload, dim_end + 4);
    let z = be_i32(payload, dim_end + 8);
    let facing = facing_from_wire_code(payload[dim_end + 12])?;
    let width_blocks = be_u16(payload, dim_end + 13);
    let height_blocks = be_u16(payload, dim_end + 15);
    let mut media_sha256 = [0u8; 32];
    media_sha256.copy_from_slice(&payload[dim_end + 17..dim_end + 17 + 32]);
    if width_blocks == 0
        || height_blocks == 0
        || width_blocks > MAX_CANVAS_BLOCKS
        || height_blocks > MAX_CANVAS_BLOCKS
    {
        return Err(err(
            MediaErrorKind::InvalidDimensions,
            format!("canvas extent {width_blocks}x{height_blocks} blocks outside 1..={MAX_CANVAS_BLOCKS}"),
        ));
    }
    for (axis, v) in [("x", x), ("y", y), ("z", z)] {
        if !(-MAX_WORLD_COORD..=MAX_WORLD_COORD).contains(&v) {
            return Err(err(
                MediaErrorKind::InvalidDimensions,
                format!("canvas pos {axis}={v} outside world bounds"),
            ));
        }
    }
    Ok(CanvasPlacement {
        id: u64::from_be_bytes(id),
        dim: dim.to_string(),
        pos: MediaPos::new(x, y, z),
        facing,
        width_blocks,
        height_blocks,
        media_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn be_helpers_roundtrip() {
        assert_eq!(be_u16(&[0x12, 0x34], 0), 0x1234);
        assert_eq!(be_u32(&[0x12, 0x34, 0x56, 0x78], 0), 0x12345678);
    }

    /// Minimal structurally-valid PNG of the given geometry: signature,
    /// 13-byte `IHDR`, `IEND`, plus `pad` inert trailing bytes so two images
    /// with the same dimensions still get distinct content addresses.
    fn ingest_png(width: u32, height: u32, pad: usize) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&width.to_be_bytes());
        v.extend_from_slice(&height.to_be_bytes());
        v.extend_from_slice(&[8, 2, 0, 0, 0]);
        v.extend_from_slice(&[0, 0, 0, 0]);
        v.extend_from_slice(&0u32.to_be_bytes());
        v.extend_from_slice(b"IEND");
        v.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        v.resize(v.len() + pad, 0x5A);
        v
    }

    fn register_painting_canvas(
        registry: &mut CustomMediaRegistry,
        id: u64,
        dim: &str,
        pos: MediaPos,
        bytes: &[u8],
    ) -> [u8; 32] {
        let meta = registry
            .register_asset("painter", "painting", bytes)
            .expect("register painting");
        registry
            .place_canvas(CanvasPlacement {
                id,
                dim: dim.to_string(),
                pos,
                facing: CanvasFacing::North,
                width_blocks: 1,
                height_blocks: 1,
                media_sha256: meta.sha256,
            })
            .expect("place canvas");
        meta.sha256
    }

    #[test]
    fn jar_ingest_registers_variants_dedups_and_rejects_observably() {
        // One PNG is shipped twice: once as the vanilla variant's texture and
        // once inside the mod's own paintings/ directory.
        let sunset_png = ingest_png(64, 32, 0);
        let portrait_png = ingest_png(128, 64, 0);
        let landscape_png = ingest_png(128, 64, 1);
        let corrupt_png = b"\x89PNG\r\n\x1a\ntruncated".to_vec();
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec();
        let variant_json = br#"{"asset_id":"zzzpaint:sunset","width":4,"height":2}"#.to_vec();
        let portrait_json = br#"{"width":3,"height":2}"#.to_vec();
        let lang_json = br#"{"paintings.zzzpaint.sunset":"Sunset"}"#.to_vec();

        let entries: Vec<(&str, &[u8])> = vec![
            (
                "data/zzzpaint/painting_variant/sunset.json",
                variant_json.as_slice(),
            ),
            (
                "assets/zzzpaint/textures/painting/sunset.png",
                sunset_png.as_slice(),
            ),
            (
                "assets/zzzpaint/paintings/sunset.png",
                sunset_png.as_slice(),
            ),
            (
                "assets/zzzpaint/paintings/portrait.png",
                portrait_png.as_slice(),
            ),
            (
                "assets/zzzpaint/paintings/portrait.json",
                portrait_json.as_slice(),
            ),
            (
                "assets/zzzpaint/paintings/landscape.png",
                landscape_png.as_slice(),
            ),
            ("assets/zzzpaint/paintings/broken.svg", svg.as_slice()),
            ("assets/zzzpaint/paintings/corrupt.png", corrupt_png.as_slice()),
            ("assets/zzzpaint/lang/en_us.json", lang_json.as_slice()),
        ];

        let mut registry = CustomMediaRegistry::new();
        let report = registry.ingest_jar_painting_assets(entries);

        assert_eq!(
            report.ignored_entries, 3,
            "the texture entry, the sibling declaration, and the lang file are not candidates"
        );
        assert_eq!(
            report.registered_count(),
            3,
            "vanilla variant + two distinct mod paintings: {:?}",
            report.registered
        );
        assert_eq!(
            report.deduplicated_count(),
            1,
            "identical PNG bytes store one blob: {:?}",
            report.deduplicated
        );
        assert_eq!(registry.asset_count(), 3);
        assert_eq!(report.rejected_count(), 2, "{:?}", report.rejected);

        // Registered variants are ordered by variant id and keep the block
        // extent their declaration carried.
        let ids: Vec<&str> = report
            .registered
            .iter()
            .map(|v| v.variant_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "zzzpaint:landscape",
                "zzzpaint:portrait",
                "zzzpaint:sunset"
            ]
        );
        let sunset = &report.registered[2];
        assert_eq!(sunset.asset_id, "zzzpaint:sunset");
        assert_eq!((sunset.width_blocks, sunset.height_blocks), (4, 2));
        assert_eq!(
            sunset.source_path,
            "assets/zzzpaint/textures/painting/sunset.png"
        );
        // A sibling `<name>.json` wins over the pixel aspect ratio (128x64
        // would otherwise be 2x1).
        let portrait = &report.registered[1];
        assert_eq!((portrait.width_blocks, portrait.height_blocks), (3, 2));
        // No declaration: the extent comes from the pixel aspect ratio.
        let landscape = &report.registered[0];
        assert_eq!((landscape.width_blocks, landscape.height_blocks), (2, 1));
        assert_eq!((landscape.pixel_width, landscape.pixel_height), (128, 64));

        assert_eq!(
            report.deduplicated[0].variant_id, "zzzpaint:sunset",
            "the raw paintings/ copy deduplicated onto the declared texture"
        );
        assert_eq!(report.deduplicated[0].sha256, sunset.sha256);
        assert_eq!(
            report.rejected[0].path,
            "assets/zzzpaint/paintings/broken.svg"
        );
        assert!(
            report.rejected[0].reason.contains("unsupported painting image format"),
            "{}",
            report.rejected[0].reason
        );
        assert_eq!(
            report.rejected[1].path,
            "assets/zzzpaint/paintings/corrupt.png"
        );

        // Every registered digest is retrievable and recorded as shipped
        // content, never as a player upload.
        for variant in &report.registered {
            assert!(registry.asset_bytes(&variant.sha256).is_some());
            assert_eq!(
                registry.asset_meta(&variant.sha256).map(|m| m.uploader.as_str()),
                Some(SHIPPED_ASSET_UPLOADER)
            );
        }
    }

    #[test]
    fn jar_ingest_reports_missing_texture_and_bad_definitions() {
        let png = ingest_png(64, 64, 0);
        let missing = br#"{"asset_id":"zzzpaint:absent","width":1,"height":1}"#.to_vec();
        let no_asset = br#"{"width":1,"height":1}"#.to_vec();
        let bad_json = br#"{"asset_id":"zzzpaint:sunset","width":1"#.to_vec();
        let over_blocks = br#"{"asset_id":"zzzpaint:sunset","width":1,"height":99}"#.to_vec();
        let entries: Vec<(&str, &[u8])> = vec![
            (
                "data/zzzpaint/painting_variant/missing.json",
                missing.as_slice(),
            ),
            (
                "data/zzzpaint/painting_variant/no_asset.json",
                no_asset.as_slice(),
            ),
            (
                "data/zzzpaint/painting_variant/bad.json",
                bad_json.as_slice(),
            ),
            (
                "data/zzzpaint/painting_variant/oversize.json",
                over_blocks.as_slice(),
            ),
            ("assets/zzzpaint/textures/painting/present.png", png.as_slice()),
        ];
        let mut registry = CustomMediaRegistry::new();
        let report = registry.ingest_jar_painting_assets(entries);
        assert_eq!(report.registered_count(), 0);
        assert_eq!(report.rejected_count(), 4, "{:?}", report.rejected);
        assert_eq!(registry.asset_count(), 0);
        assert!(
            report
                .rejected
                .iter()
                .any(|r| r.reason.contains("missing texture entry")),
            "{:?}",
            report.rejected
        );
        assert!(
            report
                .rejected
                .iter()
                .any(|r| r.reason.contains("no 'asset_id'")),
            "{:?}",
            report.rejected
        );
        assert!(
            report
                .rejected
                .iter()
                .any(|r| r.reason.contains("not valid JSON")),
            "{:?}",
            report.rejected
        );
        assert!(
            report
                .rejected
                .iter()
                .any(|r| r.reason.contains("outside 1..=64")),
            "{:?}",
            report.rejected
        );
    }

    #[test]
    fn stream_scheduler_culls_have_and_picks_lod_by_distance() {
        let mut registry = CustomMediaRegistry::new();
        let near = register_painting_canvas(
            &mut registry,
            1,
            "minecraft:overworld",
            MediaPos::new(8, 64, 0),
            &ingest_png(64, 64, 0),
        );
        let mid = register_painting_canvas(
            &mut registry,
            2,
            "minecraft:overworld",
            MediaPos::new(40, 64, 0),
            &ingest_png(64, 64, 1),
        );
        let far = register_painting_canvas(
            &mut registry,
            3,
            "minecraft:overworld",
            MediaPos::new(200, 64, 0),
            &ingest_png(64, 64, 2),
        );
        let other_dim = register_painting_canvas(
            &mut registry,
            4,
            "minecraft:the_nether",
            MediaPos::new(4, 64, 0),
            &ingest_png(64, 64, 3),
        );
        let have = register_painting_canvas(
            &mut registry,
            5,
            "minecraft:overworld",
            MediaPos::new(30, 64, 0),
            &ingest_png(64, 64, 4),
        );

        let player = [0.0, 64.0, 0.0];
        let mut scheduler = MediaStreamScheduler::new();
        assert_eq!(scheduler.max_view_blocks(), DEFAULT_MAX_VIEW_BLOCKS);
        assert_eq!(scheduler.max_bytes_per_tick(), DEFAULT_MAX_BYTES_PER_TICK);
        assert!(scheduler.note_client_have(have));
        assert!(!scheduler.note_client_have(have), "already advertised");
        assert_eq!(scheduler.apply_have_digests(&[have]), 0);
        assert!(scheduler.has_client_digest(&have));

        let plan = scheduler.poll_tick(&registry, "minecraft:overworld", player);
        // Culled: 200 blocks away, another dimension, and the HAVE digest.
        assert_eq!(plan.culled, 3, "{plan:?}");
        assert_eq!(plan.chunks.len(), 2, "two visible digests, one frame each");
        assert_eq!(plan.chunks[0].digest, near);
        assert_eq!(
            plan.chunks[0].lod,
            MediaLodTier::Full,
            "8 blocks is native detail"
        );
        assert_eq!(plan.chunks[1].digest, mid);
        assert_eq!(plan.chunks[1].lod, MediaLodTier::Medium256);
        assert_eq!(plan.bytes, plan.chunks[0].wire_len() + plan.chunks[1].wire_len());
        assert!(plan.bytes <= DEFAULT_MAX_BYTES_PER_TICK);
        assert_eq!(plan.remaining_chunks, 0);
        assert_eq!(scheduler.delivered_streams(), 2);
        assert_eq!(scheduler.in_flight_streams(), 0);

        // Nothing is re-sent while the client has not advertised the bytes.
        let again = scheduler.poll_tick(&registry, "minecraft:overworld", player);
        assert!(again.chunks.is_empty());
        assert_eq!(again.bytes, 0);

        // A client HAVE advertisement for the delivered assets ends the
        // streams entirely; a fresh re-request restarts one.
        assert_eq!(scheduler.apply_have_digests(&[near, mid]), 2);
        assert_eq!(scheduler.delivered_streams(), 0);
        assert!(registry.canvas(5).is_some() && registry.canvas(3).is_some());
        assert_eq!(far, registry.canvas(3).expect("canvas 3").media_sha256);
        assert_eq!(other_dim, registry.canvas(4).expect("canvas 4").media_sha256);

        // Forgotten digest + re-request: frame 0 is queued again, at the tier
        // the next tick chooses for that distance.
        scheduler.request_asset(&near);
        let restarted = scheduler.poll_tick(&registry, "minecraft:overworld", player);
        assert_eq!(restarted.chunks.len(), 1);
        assert_eq!(restarted.chunks[0].digest, near);
    }

    #[test]
    fn stream_scheduler_enforces_tick_budget_nearest_first() {
        let mut registry = CustomMediaRegistry::new();
        // One asset spans two `MDIA` chunks; the other fits in one.
        let big = register_painting_canvas(
            &mut registry,
            11,
            "minecraft:overworld",
            MediaPos::new(10, 64, 0),
            &ingest_png(64, 64, MDIA_CHUNK_PAYLOAD * 2 - 45),
        );
        let small = register_painting_canvas(
            &mut registry,
            12,
            "minecraft:overworld",
            MediaPos::new(60, 64, 0),
            &ingest_png(64, 64, 0),
        );
        let player = [0.0, 64.0, 0.0];
        let mut scheduler = MediaStreamScheduler::new();
        // Exactly one full-size chunk message, no more.
        let budget = MMV1_HEADER_LEN + MDIA_HEADER_LEN + MDIA_CHUNK_PAYLOAD;

        let first = scheduler.poll_tick_chunks(&registry, "minecraft:overworld", player, budget);
        assert_eq!(first.chunks.len(), 1, "one chunk per tick budget");
        assert_eq!(first.chunks[0].digest, big, "nearest canvas first");
        assert_eq!(first.chunks[0].lod, MediaLodTier::Full);
        assert_eq!(first.bytes, budget);
        assert_eq!(first.remaining_chunks, 1, "the second chunk stays queued");
        assert_eq!(scheduler.in_flight_streams(), 1);

        let second = scheduler.poll_tick_chunks(&registry, "minecraft:overworld", player, budget);
        assert_eq!(second.chunks.len(), 1);
        assert_eq!(second.chunks[0].digest, big, "finish the nearest asset");
        assert_eq!(second.remaining_chunks, 0);

        let third = scheduler.poll_tick_chunks(&registry, "minecraft:overworld", player, budget);
        assert_eq!(third.chunks.len(), 1);
        assert_eq!(third.chunks[0].digest, small);
        assert_eq!(
            third.chunks[0].lod,
            MediaLodTier::Thumbnail64,
            "60 blocks streams a thumbnail"
        );

        // Every frame is a structurally valid `MDIA` chunk and the tier ride
        // along in the `megu:media_v1` envelope.
        for chunk in [&first, &second, &third] {
            for emitted in &chunk.chunks {
                assert_eq!(&emitted.frame[..4], MDIA_MAGIC);
                let message = MediaWireMessage::Chunk {
                    frame: emitted.frame.clone(),
                };
                let encoded = message.encode().expect("encode chunk");
                assert_eq!(encoded.len(), emitted.wire_len());
                assert_eq!(MediaWireMessage::decode(&encoded).expect("decode"), message);
            }
        }

        // A budget smaller than one chunk emits nothing instead of a partial
        // frame.
        let mut tight = MediaStreamScheduler::with_limits(DEFAULT_MAX_VIEW_BLOCKS, 32);
        let starved = tight.poll_tick(&registry, "minecraft:overworld", player);
        assert!(starved.chunks.is_empty());
        assert_eq!(starved.bytes, 0);
        assert_eq!(starved.remaining_chunks, 3, "every chunk stays queued");

        // A non-finite player position culls instead of streaming blind.
        let mut nan = MediaStreamScheduler::new();
        let culled = nan.poll_tick(&registry, "minecraft:overworld", [f64::NAN, 64.0, 0.0]);
        assert!(culled.chunks.is_empty());
        assert_eq!(culled.culled, 2);
    }

    #[test]
    fn media_wire_roundtrips_every_variant() {
        let bytes = ingest_png(64, 64, 0);
        let digest = sha256(&bytes);
        let frames = encode_media_chunks(&digest, &bytes).expect("encode chunks");
        let messages = vec![
            MediaWireMessage::HaveDigests {
                digests: vec![[1u8; 32], [2u8; 32]],
            },
            MediaWireMessage::RequestAsset {
                digest,
                lod: MediaLodTier::Medium256,
            },
            MediaWireMessage::Chunk {
                frame: frames[0].clone(),
            },
            MediaWireMessage::CanvasPlace(CanvasPlacement {
                id: 7,
                dim: "minecraft:overworld".to_string(),
                pos: MediaPos::new(-12, 64, 300),
                facing: CanvasFacing::West,
                width_blocks: 4,
                height_blocks: 2,
                media_sha256: digest,
            }),
            MediaWireMessage::CanvasRemove { canvas_id: 7 },
        ];
        for message in messages {
            let encoded = message.encode().expect("encode");
            assert_eq!(&encoded[..4], MMV1_TAG);
            assert_eq!(encoded[4], message.kind());
            assert_eq!(
                be_u32(&encoded, 5) as usize,
                encoded.len() - MMV1_HEADER_LEN
            );
            assert_eq!(MediaWireMessage::decode(&encoded).expect("decode"), message);
        }
    }

    #[test]
    fn media_wire_fails_closed_on_every_malformed_shape() {
        let message = MediaWireMessage::CanvasRemove { canvas_id: 9 };
        let encoded = message.encode().expect("encode");

        // Truncated frame.
        let truncated = &encoded[..encoded.len() - 1];
        assert_eq!(
            MediaWireMessage::decode(truncated).unwrap_err().kind(),
            MediaErrorKind::MalformedWire
        );
        // Trailing byte the declared payload_len does not cover.
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert_eq!(
            MediaWireMessage::decode(&trailing).unwrap_err().kind(),
            MediaErrorKind::MalformedWire
        );
        // Declared payload_len larger than the frame.
        let mut oversized = encoded.clone();
        let bigger = (encoded.len() - MMV1_HEADER_LEN) as u32 + 8;
        oversized[5..9].copy_from_slice(&bigger.to_be_bytes());
        assert_eq!(
            MediaWireMessage::decode(&oversized).unwrap_err().kind(),
            MediaErrorKind::MalformedWire
        );
        // Wrong tag, unknown kind, short frame.
        let mut bad_tag = encoded.clone();
        bad_tag[0] = b'X';
        assert!(MediaWireMessage::decode(&bad_tag).is_err());
        let mut bad_kind = encoded.clone();
        bad_kind[4] = 0x7F;
        assert!(MediaWireMessage::decode(&bad_kind).is_err());
        assert!(MediaWireMessage::decode(b"MMV1").is_err());

        // HAVE frame above the per-frame digest cap, both on encode and on a
        // hand-built decode.
        let over = MediaWireMessage::HaveDigests {
            digests: vec![[0u8; 32]; MAX_HAVE_DIGESTS_PER_FRAME + 1],
        };
        assert_eq!(
            over.encode().unwrap_err().kind(),
            MediaErrorKind::MalformedWire
        );
        let mut lying_have = MediaWireMessage::HaveDigests {
            digests: vec![[3u8; 32]],
        }
        .encode()
        .expect("encode");
        lying_have[MMV1_HEADER_LEN..MMV1_HEADER_LEN + 2]
            .copy_from_slice(&(MAX_HAVE_DIGESTS_PER_FRAME as u16 + 1).to_be_bytes());
        assert_eq!(
            MediaWireMessage::decode(&lying_have).unwrap_err().kind(),
            MediaErrorKind::MalformedWire
        );

        // Unknown LOD tier code and a malformed embedded `MDIA` chunk.
        let mut bad_lod = MediaWireMessage::RequestAsset {
            digest: [4u8; 32],
            lod: MediaLodTier::Full,
        }
        .encode()
        .expect("encode");
        bad_lod[MMV1_HEADER_LEN + 32] = 9;
        assert_eq!(
            MediaWireMessage::decode(&bad_lod).unwrap_err().kind(),
            MediaErrorKind::MalformedWire
        );
        let mut bad_chunk = encode_media_chunks(&[7u8; 32], &ingest_png(64, 64, 0))
            .expect("encode chunks")
            .remove(0);
        bad_chunk[0] = b'X';
        assert_eq!(
            MediaWireMessage::Chunk { frame: bad_chunk }
                .encode()
                .unwrap_err()
                .kind(),
            MediaErrorKind::MalformedChunk
        );
    }
}
