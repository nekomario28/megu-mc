// SPDX-License-Identifier: LGPL-3.0-or-later

//! Bounded client-side canvas texture cache and batched wall-quad emitter for
//! the generic custom painting/media pipeline (`megu:media_v1`).
//!
//! This is the client half of the `mod-adapter-core` `custom_media` generic
//! canvas engine, and it is deliberately mod-agnostic: any namespace that
//! ships `painting_variant` definitions, `paintings/` images, or runtime
//! player-uploaded canvases lands on exactly these two entry points.
//!
//! * [`MediaCanvasCache`] is a hard-budgeted VRAM cache. Every decoded canvas
//!   is accounted at its exact `width * height * 4` texel cost (plus
//!   [`MIP_CHAIN_OVERHEAD_PERCENT`] when a mip chain is uploaded), and
//!   insertion evicts least-recently-used entries until the budget holds — the
//!   cache never exceeds it, and a canvas too large for the whole budget is
//!   rejected observably instead of silently overflowing. Keys carry the
//!   [`MediaLodTier`] the server scheduled, so a distant painting costs a 64×64
//!   thumbnail and a near one costs native resolution.
//! * [`downscale_rgba_to_max_dim`] is a pure-`std` premultiplied box filter:
//!   a 1024×1024 painting becomes a 64×64 thumbnail in one bounded pass,
//!   replacing the Java `BufferedImage`/AWT resample stack with integer
//!   averaging.
//! * [`build_canvas_draw_batch`] turns visible canvases into one sorted
//!   `CanvasDrawBatch` of outward-facing textured wall quads grouped by
//!   texture key, so dozens of paintings cost a handful of draw calls instead
//!   of one call per painting. It never blocks the render thread: a canvas
//!   whose bytes have not arrived contributes its digest to
//!   [`CanvasDrawBatch::missing_digests`] instead of stalling, and a canvas
//!   resident only at a cheaper tier draws that tier and counts the fallback.
//!
//! Tier thresholds mirror the server's `custom_media::MediaLodTier` (16 and 48
//! blocks) — they are duplicated rather than shared because `client-port`
//! deliberately depends on `megu-core` alone, and the wire code
//! ([`MediaLodTier::from_wire_code`]) is the contract between the halves.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use crate::Direction;

/// Default VRAM budget for decoded canvas texels: 64 MiB.
pub const DEFAULT_VRAM_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Ceiling a caller may raise [`DEFAULT_VRAM_BUDGET_BYTES`] to: 256 MiB.
pub const MAX_VRAM_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// Default cap on resident canvas textures.
pub const DEFAULT_MAX_RESIDENT_CANVASES: usize = 512;
/// Ceiling a caller may raise [`DEFAULT_MAX_RESIDENT_CANVASES`] to.
pub const MAX_RESIDENT_CANVASES_CEILING: usize = 4096;
/// Mip-chain cost of one canvas, in percent of its base RGBA size:
/// `1/4 + 1/16 + ...` converges to a third.
pub const MIP_CHAIN_OVERHEAD_PERCENT: usize = 33;
/// Longest edge a cached canvas may have, mirroring the wire bound
/// (`MAX_MEDIA_DIMENSION`) so a frame the server accepted is cacheable here.
pub const MAX_CANVAS_TEXTURE_DIM: u32 = 1024;
/// Distance, in blocks, up to which a canvas draws at full detail.
pub const LOD_FULL_MAX_BLOCKS: f32 = 16.0;
/// Distance, in blocks, up to which a canvas draws at medium detail.
pub const LOD_MEDIUM_MAX_BLOCKS: f32 = 48.0;

/// Resolution tier a canvas texture is decoded and cached at.
///
/// The numeric values are the `megu:media_v1` wire codes, so a wire
/// `RequestAsset` tier decodes straight into a cache key without a
/// translation table.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MediaLodTier {
    /// 64×64 — distant canvases.
    #[default]
    Thumbnail64 = 0,
    /// 256×256 — mid-range canvases.
    Medium256 = 1,
    /// Native resolution, up to [`MAX_CANVAS_TEXTURE_DIM`] — near canvases.
    Full = 2,
}

impl MediaLodTier {
    /// Every tier, cheapest first.
    pub const ALL: [Self; 3] = [Self::Thumbnail64, Self::Medium256, Self::Full];

    /// `megu:media_v1` wire code for this tier.
    pub const fn wire_code(self) -> u8 {
        self as u8
    }

    /// Inverse of [`Self::wire_code`]; `None` for an unknown code so a
    /// malformed request fails closed instead of defaulting to full detail.
    pub const fn from_wire_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Thumbnail64),
            1 => Some(Self::Medium256),
            2 => Some(Self::Full),
            _ => None,
        }
    }

    /// Longest edge a canvas occupies at this tier, in texels.
    pub const fn max_dim(self) -> u32 {
        match self {
            Self::Thumbnail64 => 64,
            Self::Medium256 => 256,
            Self::Full => MAX_CANVAS_TEXTURE_DIM,
        }
    }

    /// Tier for a camera-to-canvas distance in blocks: `<= 16` →
    /// [`Self::Full`], `<= 48` → [`Self::Medium256`], anything else →
    /// [`Self::Thumbnail64`]. A `NaN` distance takes the cheapest tier, so a
    /// corrupt camera poisons nothing worse than detail.
    pub fn from_distance_blocks(distance: f32) -> Self {
        if distance <= LOD_FULL_MAX_BLOCKS {
            Self::Full
        } else if distance <= LOD_MEDIUM_MAX_BLOCKS {
            Self::Medium256
        } else {
            Self::Thumbnail64
        }
    }

    /// Next cheaper tier, or `None` at [`Self::Thumbnail64`]: the fallback
    /// chain used when the requested tier is not resident yet.
    pub const fn lower(self) -> Option<Self> {
        match self {
            Self::Thumbnail64 => None,
            Self::Medium256 => Some(Self::Thumbnail64),
            Self::Full => Some(Self::Medium256),
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Every way a canvas texture can be rejected by the cache or the downscaler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaCacheError {
    /// Zero width or height.
    ZeroDimension,
    /// A dimension above [`MAX_CANVAS_TEXTURE_DIM`].
    DimensionTooLarge { width: u32, height: u32 },
    /// The RGBA buffer is not exactly `width * height * 4` bytes.
    BufferLength { expected: usize, actual: usize },
    /// The canvas alone exceeds the whole VRAM budget.
    OversizeForBudget { bytes: usize, budget: usize },
    /// The payload could not be decoded into RGBA.
    Decode { reason: String },
}

impl fmt::Display for MediaCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroDimension => write!(f, "canvas texture has a zero dimension"),
            Self::DimensionTooLarge { width, height } => write!(
                f,
                "canvas texture {width}x{height} exceeds the {MAX_CANVAS_TEXTURE_DIM}px bound"
            ),
            Self::BufferLength { expected, actual } => write!(
                f,
                "canvas RGBA buffer is {actual} bytes, expected {expected}"
            ),
            Self::OversizeForBudget { bytes, budget } => write!(
                f,
                "canvas texture needs {bytes} bytes, above the whole {budget}-byte VRAM budget"
            ),
            Self::Decode { reason } => write!(f, "canvas texture decode failed: {reason}"),
        }
    }
}

impl Error for MediaCacheError {}

// ---------------------------------------------------------------------------
// Cache keys and entries
// ---------------------------------------------------------------------------

/// Identity of one resident canvas texture: content address plus tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MediaCacheKey {
    /// SHA-256 of the exact asset bytes (`CustomMediaRegistry` content
    /// address), so two canvases that share a painting share one texture.
    pub digest: [u8; 32],
    /// Tier the texture was decoded at.
    pub lod: MediaLodTier,
}

impl MediaCacheKey {
    /// Key for `digest` at `lod`.
    pub const fn new(digest: [u8; 32], lod: MediaLodTier) -> Self {
        Self { digest, lod }
    }
}

#[derive(Debug)]
struct CacheEntry {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    /// Exact VRAM bytes this entry charges, mip chain included.
    bytes: usize,
    /// LRU stamp; the smallest stamp is evicted first.
    stamp: u64,
    /// Frame that last touched the entry, for diagnostics.
    frame_id: u64,
}

/// Outcome of one successful insertion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaInsertReport {
    /// Canvases evicted so the budget held.
    pub evicted: usize,
    /// Bytes resident after the insert; always `<= max_bytes`.
    pub resident_bytes: usize,
    /// Resident canvases after the insert; always `<= max_entries`.
    pub resident_count: usize,
    /// Whether these bytes replaced an entry already cached under the key.
    pub replaced: bool,
}

/// Hard-budgeted LRU cache of decoded canvas RGBA textures.
///
/// Accounting is exact: an entry charges `width * height * 4` bytes, plus
/// [`MIP_CHAIN_OVERHEAD_PERCENT`] when `with_mips` is set. Insertion evicts
/// least-recently-used entries until both the byte budget and the residency
/// cap hold, so [`Self::resident_bytes`] can never exceed
/// [`Self::max_bytes`]. A canvas larger than the entire budget is rejected
/// (counted in [`Self::rejections`]) rather than admitted.
#[derive(Debug)]
pub struct MediaCanvasCache {
    entries: BTreeMap<MediaCacheKey, CacheEntry>,
    /// `stamp -> key`, giving O(log n) LRU eviction with one live entry per
    /// resident canvas.
    order: BTreeMap<u64, MediaCacheKey>,
    clock: u64,
    max_bytes: usize,
    max_entries: usize,
    resident_bytes: usize,
    evictions: u64,
    evicted_bytes: u64,
    rejections: u64,
    hits: u64,
    misses: u64,
}

impl Default for MediaCanvasCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaCanvasCache {
    /// Cache with [`DEFAULT_VRAM_BUDGET_BYTES`] and
    /// [`DEFAULT_MAX_RESIDENT_CANVASES`].
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_VRAM_BUDGET_BYTES, DEFAULT_MAX_RESIDENT_CANVASES)
    }

    /// Cache with an explicit byte budget and residency cap, both clamped to
    /// their hard ceilings ([`MAX_VRAM_BUDGET_BYTES`],
    /// [`MAX_RESIDENT_CANVASES_CEILING`]) and floored at one.
    pub fn with_limits(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            order: BTreeMap::new(),
            clock: 0,
            max_bytes: max_bytes.clamp(1, MAX_VRAM_BUDGET_BYTES),
            max_entries: max_entries.clamp(1, MAX_RESIDENT_CANVASES_CEILING),
            resident_bytes: 0,
            evictions: 0,
            evicted_bytes: 0,
            rejections: 0,
            hits: 0,
            misses: 0,
        }
    }

    /// Configured VRAM byte budget.
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Configured residency cap.
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Bytes currently charged to the budget; always `<= max_bytes`.
    pub fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    /// Number of resident canvas textures.
    pub fn resident_count(&self) -> usize {
        self.entries.len()
    }

    /// Canvases evicted to hold the budget since construction.
    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// Bytes freed by those evictions.
    pub fn evicted_bytes(&self) -> u64 {
        self.evicted_bytes
    }

    /// Insertions rejected because one canvas exceeded the whole budget.
    pub fn rejections(&self) -> u64 {
        self.rejections
    }

    /// Successful lookups.
    pub fn hits(&self) -> u64 {
        self.hits
    }

    /// Lookups that found no resident texture.
    pub fn misses(&self) -> u64 {
        self.misses
    }

    /// Whether a texture is resident under `key`.
    pub fn is_resident(&self, key: MediaCacheKey) -> bool {
        self.entries.contains_key(&key)
    }

    /// Texel dimensions of a resident texture.
    pub fn dimensions(&self, key: MediaCacheKey) -> Option<(u32, u32)> {
        self.entries.get(&key).map(|entry| (entry.width, entry.height))
    }

    /// Decoded RGBA texels of a resident texture (`width * height * 4` bytes).
    pub fn rgba(&self, key: MediaCacheKey) -> Option<&[u8]> {
        self.entries.get(&key).map(|entry| entry.rgba.as_slice())
    }

    /// Bytes one resident entry charges.
    pub fn entry_bytes(&self, key: MediaCacheKey) -> Option<usize> {
        self.entries.get(&key).map(|entry| entry.bytes)
    }

    /// Frame that last touched a resident texture.
    pub fn last_frame(&self, key: MediaCacheKey) -> Option<u64> {
        self.entries.get(&key).map(|entry| entry.frame_id)
    }

    /// Mark `key` most-recently-used. Returns `false` (and counts a miss) when
    /// nothing is resident under it.
    pub fn touch(&mut self, key: MediaCacheKey, frame_id: u64) -> bool {
        let Some(old_stamp) = self.entries.get(&key).map(|entry| entry.stamp) else {
            self.misses += 1;
            return false;
        };
        self.clock += 1;
        let stamp = self.clock;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.stamp = stamp;
            entry.frame_id = frame_id;
        }
        self.order.remove(&old_stamp);
        self.order.insert(stamp, key);
        self.hits += 1;
        true
    }

    /// The best resident tier for `digest`, preferring `desired` and then
    /// walking [`MediaLodTier::lower`]. `None` when no tier is resident — the
    /// caller must request the asset instead of blocking.
    pub fn resolve_resident_lod(
        &self,
        digest: &[u8; 32],
        desired: MediaLodTier,
    ) -> Option<MediaLodTier> {
        let mut tier = Some(desired);
        while let Some(candidate) = tier {
            if self.is_resident(MediaCacheKey::new(*digest, candidate)) {
                return Some(candidate);
            }
            tier = candidate.lower();
        }
        None
    }

    /// Insert decoded RGBA texels for `key`.
    ///
    /// Fails closed on a zero or oversize dimension, a buffer that is not
    /// exactly `width * height * 4` bytes, and a canvas larger than the whole
    /// budget. On success the entry becomes most-recently-used and the LRU is
    /// trimmed until both limits hold.
    pub fn insert_rgba(
        &mut self,
        key: MediaCacheKey,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        with_mips: bool,
        frame_id: u64,
    ) -> Result<MediaInsertReport, MediaCacheError> {
        let base_bytes = validate_rgba_layout(width, height, rgba.len())?;
        let bytes = texture_bytes(base_bytes, with_mips);
        if bytes > self.max_bytes {
            self.rejections += 1;
            return Err(MediaCacheError::OversizeForBudget {
                bytes,
                budget: self.max_bytes,
            });
        }
        let replaced = self.remove(key);
        self.clock += 1;
        let stamp = self.clock;
        self.entries.insert(
            key,
            CacheEntry {
                width,
                height,
                rgba,
                bytes,
                stamp,
                frame_id,
            },
        );
        self.order.insert(stamp, key);
        self.resident_bytes += bytes;
        let evicted = self.evict_to_limits();
        Ok(MediaInsertReport {
            evicted,
            resident_bytes: self.resident_bytes,
            resident_count: self.entries.len(),
            replaced,
        })
    }

    /// Decode a PNG payload, downscale it to `key.lod.max_dim()`, and cache
    /// it. The seam `client-gpu` / `src/play_protocol.rs` use: `MDIA` chunk
    /// bytes reassemble to a PNG payload, and this turns them into resident
    /// texels at the tier the server scheduled.
    pub fn insert_png_bytes(
        &mut self,
        key: MediaCacheKey,
        png: &[u8],
        with_mips: bool,
        frame_id: u64,
    ) -> Result<MediaInsertReport, MediaCacheError> {
        let decoded = crate::png_decode::decode_png_rgba(png).map_err(|e| {
            self.rejections += 1;
            MediaCacheError::Decode {
                reason: e.to_string(),
            }
        })?;
        let (width, height, rgba) =
            downscale_rgba_to_max_dim(decoded.0, decoded.1, &decoded.2, key.lod.max_dim())?;
        self.insert_rgba(key, width, height, rgba, with_mips, frame_id)
    }

    /// Drop one resident texture. Returns whether anything was removed.
    pub fn remove(&mut self, key: MediaCacheKey) -> bool {
        match self.entries.remove(&key) {
            Some(entry) => {
                self.order.remove(&entry.stamp);
                self.resident_bytes = self.resident_bytes.saturating_sub(entry.bytes);
                true
            }
            None => false,
        }
    }

    /// Drop every resident texture, keeping the counters.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.resident_bytes = 0;
    }

    /// Evict least-recently-used entries until the budget holds.
    fn evict_to_limits(&mut self) -> usize {
        let mut evicted = 0;
        while self.resident_bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let Some((&stamp, &key)) = self.order.iter().next() else {
                break;
            };
            self.order.remove(&stamp);
            if let Some(entry) = self.entries.remove(&key) {
                self.resident_bytes = self.resident_bytes.saturating_sub(entry.bytes);
                self.evicted_bytes += entry.bytes as u64;
                self.evictions += 1;
                evicted += 1;
            }
        }
        evicted
    }
}

/// Validate a canvas texture's declared geometry against its buffer length and
/// return the exact RGBA byte count.
fn validate_rgba_layout(
    width: u32,
    height: u32,
    byte_len: usize,
) -> Result<usize, MediaCacheError> {
    if width == 0 || height == 0 {
        return Err(MediaCacheError::ZeroDimension);
    }
    if width > MAX_CANVAS_TEXTURE_DIM || height > MAX_CANVAS_TEXTURE_DIM {
        return Err(MediaCacheError::DimensionTooLarge { width, height });
    }
    let expected = u64::from(width) * u64::from(height) * 4;
    if expected != byte_len as u64 {
        return Err(MediaCacheError::BufferLength {
            expected: expected as usize,
            actual: byte_len,
        });
    }
    Ok(expected as usize)
}

/// VRAM bytes a texture of `base_bytes` charges, including the mip chain when
/// one is uploaded.
fn texture_bytes(base_bytes: usize, with_mips: bool) -> usize {
    if with_mips {
        base_bytes + base_bytes * MIP_CHAIN_OVERHEAD_PERCENT / 100
    } else {
        base_bytes
    }
}

// ---------------------------------------------------------------------------
// Box-filter downscale
// ---------------------------------------------------------------------------

/// Source texel span `[start, end)` that box-filter destination texel `index`
/// averages. Every destination texel covers at least one source texel and the
/// spans tile the source exactly.
fn source_range(index: u32, source: u32, destination: u32) -> (u32, u32) {
    let start = (u64::from(index) * u64::from(source) / u64::from(destination)) as u32;
    let end = (u64::from(index) + 1)
        .saturating_mul(u64::from(source))
        .div_ceil(u64::from(destination)) as u32;
    (start, end.max(start + 1).min(source))
}

/// Downscale `rgba` so its longest edge is at most `max_dim`, preserving the
/// aspect ratio.
///
/// The filter is a premultiplied box average: each destination texel averages
/// the source rectangle it covers, weighting colour by alpha so transparent
/// texels cannot bleed dark fringes into the result, and averaging alpha over
/// the whole rectangle. An image already inside `max_dim` is returned as an
/// exact copy (no resample), so a 1×1 painting never gets blurred.
///
/// All arithmetic is integer; a 1024×1024 painting downscales to 64×64 in one
/// bounded pass with no per-pixel allocation.
pub fn downscale_rgba_to_max_dim(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_dim: u32,
) -> Result<(u32, u32, Vec<u8>), MediaCacheError> {
    validate_rgba_layout(width, height, rgba.len())?;
    let max_dim = max_dim.clamp(1, MAX_CANVAS_TEXTURE_DIM);
    if width <= max_dim && height <= max_dim {
        return Ok((width, height, rgba.to_vec()));
    }
    let longest = width.max(height);
    let dst_w = scaled_dimension(width, longest, max_dim);
    let dst_h = scaled_dimension(height, longest, max_dim);
    let mut out = vec![0u8; dst_w as usize * dst_h as usize * 4];
    for dy in 0..dst_h {
        let (y0, y1) = source_range(dy, height, dst_h);
        for dx in 0..dst_w {
            let (x0, x1) = source_range(dx, width, dst_w);
            let mut alpha_sum = 0u64;
            let mut red_sum = 0u64;
            let mut green_sum = 0u64;
            let mut blue_sum = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row = sy as usize * width as usize;
                for sx in x0..x1 {
                    let at = (row + sx as usize) * 4;
                    let alpha = u64::from(rgba[at + 3]);
                    alpha_sum += alpha;
                    red_sum += u64::from(rgba[at]) * alpha;
                    green_sum += u64::from(rgba[at + 1]) * alpha;
                    blue_sum += u64::from(rgba[at + 2]) * alpha;
                    count += 1;
                }
            }
            if count == 0 || alpha_sum == 0 {
                // Fully transparent box: leave the destination transparent
                // black instead of dividing by zero.
                continue;
            }
            let at = (dy as usize * dst_w as usize + dx as usize) * 4;
            out[at] = (red_sum / alpha_sum) as u8;
            out[at + 1] = (green_sum / alpha_sum) as u8;
            out[at + 2] = (blue_sum / alpha_sum) as u8;
            out[at + 3] = (alpha_sum / count) as u8;
        }
    }
    Ok((dst_w, dst_h, out))
}

/// One destination edge length: the source edge scaled by `max_dim /
/// longest`, rounded to nearest, at least one texel and never above
/// `max_dim`.
fn scaled_dimension(extent: u32, longest: u32, max_dim: u32) -> u32 {
    let scaled = (u64::from(extent) * u64::from(max_dim) + u64::from(longest) / 2)
        / u64::from(longest.max(1));
    (scaled as u32).clamp(1, max_dim)
}

// ---------------------------------------------------------------------------
// Batched wall-canvas quads
// ---------------------------------------------------------------------------

/// One wall canvas the client wants drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasQuadInput {
    /// Registry canvas id (`CanvasPlacement::id`).
    pub canvas_id: u64,
    /// Block-space anchor: the block corner the canvas starts at.
    pub pos: [i32; 3],
    /// Outward facing. Only the four horizontal directions are wall canvases;
    /// `Up`/`Down` are counted as skipped instead of emitting a wrong quad.
    pub facing: Direction,
    /// Canvas extent in blocks.
    pub width_blocks: u16,
    pub height_blocks: u16,
    /// Content address of the painting to draw.
    pub digest: [u8; 32],
    /// Vanilla packed light: block nibble `<< 4 | sky` nibble.
    pub packed_light: u8,
}

/// One outward-facing textured wall quad, in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasQuad {
    pub canvas_id: u64,
    /// Bottom-left, bottom-right, top-right, top-left as seen from the
    /// outward face — counter-clockwise, matching the default front-face
    /// winding.
    pub corners: [[f32; 3]; 4],
    /// UVs matching `corners`; `v` grows downward in vanilla texture space.
    pub uvs: [[f32; 2]; 4],
    /// Outward unit normal of the wall face.
    pub normal: [f32; 3],
    /// Vanilla packed light (block nibble `<< 4 | sky` nibble).
    pub light: u8,
    pub digest: [u8; 32],
    /// Tier actually drawn — the requested tier when resident, otherwise the
    /// cheaper tier that was.
    pub lod: MediaLodTier,
}

impl CanvasQuad {
    /// Quad centroid, used as the distance reference.
    pub fn center(&self) -> [f32; 3] {
        quad_center(&self.corners)
    }
}

/// Quads sharing one texture key, in `CanvasDrawBatch::quads` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasTextureGroup {
    pub digest: [u8; 32],
    pub lod: MediaLodTier,
    /// First quad index in the batch.
    pub quad_start: u32,
    /// Quads in this group.
    pub quad_count: u32,
}

/// One frame of wall canvases, ready for a single grouped draw pass.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasDrawBatch {
    /// Quads sorted by `(digest, lod, canvas_id)` so equal textures are
    /// contiguous.
    pub quads: Vec<CanvasQuad>,
    /// Sub-ranges of `quads`, one per texture key.
    pub groups: Vec<CanvasTextureGroup>,
    /// Digests with no resident tier this frame. The caller requests them
    /// (`MediaWireMessage::RequestAsset`) and draws them next frame; nothing
    /// here blocks.
    pub missing_digests: Vec<[u8; 32]>,
    /// Quads drawn at a cheaper tier than their distance asked for.
    pub lod_fallback_quads: u32,
    /// Inputs skipped: zero block extent, or a vertical facing that has no
    /// wall quad.
    pub skipped_canvases: u32,
}

/// Build the wall-canvas draw batch for one frame.
///
/// Each input's centroid distance selects the tier it wants
/// ([`MediaLodTier::from_distance_blocks`]); the resident tier is the wanted
/// one, or the nearest cheaper tier that is cached, or nothing — in which case
/// the digest joins [`CanvasDrawBatch::missing_digests`]. Resident textures are
/// touched, so LRU order tracks what the frame actually drew.
///
/// Geometry is exact: each quad lies in the canvas block plane, spans
/// `width_blocks × height_blocks`, uses the outward normal of `facing`, and
/// winds counter-clockwise seen from outside that face.
pub fn build_canvas_draw_batch(
    inputs: &[CanvasQuadInput],
    cache: &mut MediaCanvasCache,
    camera: [f32; 3],
    frame_id: u64,
) -> CanvasDrawBatch {
    let mut batch = CanvasDrawBatch::default();
    let mut missing: Vec<[u8; 32]> = Vec::new();
    for input in inputs {
        if input.width_blocks == 0 || input.height_blocks == 0 {
            batch.skipped_canvases += 1;
            continue;
        }
        let Some((normal, right)) = wall_basis(input.facing) else {
            batch.skipped_canvases += 1;
            continue;
        };
        let corners = wall_corners(input, right);
        let center = quad_center(&corners);
        let wanted = MediaLodTier::from_distance_blocks(camera_distance(camera, center));
        let Some(resident) = cache.resolve_resident_lod(&input.digest, wanted) else {
            missing.push(input.digest);
            continue;
        };
        if resident != wanted {
            batch.lod_fallback_quads += 1;
        }
        cache.touch(MediaCacheKey::new(input.digest, resident), frame_id);
        batch.quads.push(CanvasQuad {
            canvas_id: input.canvas_id,
            corners,
            uvs: CANVAS_QUAD_UVS,
            normal,
            light: input.packed_light,
            digest: input.digest,
            lod: resident,
        });
    }

    batch.quads.sort_by(|a, b| {
        a.digest
            .cmp(&b.digest)
            .then_with(|| a.lod.cmp(&b.lod))
            .then_with(|| a.canvas_id.cmp(&b.canvas_id))
    });
    let mut groups: Vec<CanvasTextureGroup> = Vec::new();
    for (index, quad) in batch.quads.iter().enumerate() {
        match groups.last_mut() {
            Some(group) if group.digest == quad.digest && group.lod == quad.lod => {
                group.quad_count += 1;
            }
            _ => groups.push(CanvasTextureGroup {
                digest: quad.digest,
                lod: quad.lod,
                quad_start: index as u32,
                quad_count: 1,
            }),
        }
    }
    batch.groups = groups;
    missing.sort_unstable();
    missing.dedup();
    batch.missing_digests = missing;
    batch
}

/// Corner UVs shared by every canvas quad: `v` grows downward, matching
/// vanilla texture space.
const CANVAS_QUAD_UVS: [[f32; 2]; 4] = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];

/// Outward normal and view-space right vector of a wall face, or `None` for a
/// vertical facing (no wall quad exists).
///
/// `right = forward × up` with `forward = -normal`, which for an axis-aligned
/// wall reduces to `(normal.z, 0, -normal.x)`.
fn wall_basis(facing: Direction) -> Option<([f32; 3], [f32; 3])> {
    let (axis, step) = match facing {
        Direction::North => (2usize, -1.0f32),
        Direction::South => (2, 1.0),
        Direction::West => (0, -1.0),
        Direction::East => (0, 1.0),
        Direction::Up | Direction::Down => return None,
    };
    let mut normal = [0.0f32; 3];
    normal[axis] = step;
    Some((normal, [normal[2], 0.0, -normal[0]]))
}

/// The quad's four corners: bottom-left, bottom-right, top-right, top-left as
/// seen from outside the face. The base corner sits on the canvas block plane
/// and shifts by the full width when `right` points negative, so the quad
/// stays inside `pos..pos + extent`.
fn wall_corners(input: &CanvasQuadInput, right: [f32; 3]) -> [[f32; 3]; 4] {
    let width = f32::from(input.width_blocks);
    let height = f32::from(input.height_blocks);
    let mut base = [
        input.pos[0] as f32,
        input.pos[1] as f32,
        input.pos[2] as f32,
    ];
    if right[0] < 0.0 {
        base[0] += width;
    }
    if right[2] < 0.0 {
        base[2] += width;
    }
    let corner = |u: f32, v: f32| {
        [
            base[0] + right[0] * width * u,
            base[1] + height * v,
            base[2] + right[2] * width * u,
        ]
    };
    [corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 1.0), corner(0.0, 1.0)]
}

fn quad_center(corners: &[[f32; 3]; 4]) -> [f32; 3] {
    let mut center = [0.0f32; 3];
    for (axis, slot) in center.iter_mut().enumerate() {
        *slot = corners.iter().map(|corner| corner[axis]).sum::<f32>() / 4.0;
    }
    center
}

fn camera_distance(camera: [f32; 3], point: [f32; 3]) -> f32 {
    let dx = camera[0] - point[0];
    let dy = camera[1] - point[1];
    let dz = camera[2] - point[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width * height) {
            out.extend_from_slice(&color);
        }
        out
    }

    fn cache_key(digest: u8, lod: MediaLodTier) -> MediaCacheKey {
        MediaCacheKey::new([digest; 32], lod)
    }

    fn quad_input(canvas_id: u64, facing: Direction, digest: [u8; 32]) -> CanvasQuadInput {
        CanvasQuadInput {
            canvas_id,
            pos: [10, 64, 20],
            facing,
            width_blocks: 2,
            height_blocks: 1,
            digest,
            packed_light: 0xF0,
        }
    }

    #[test]
    fn vram_budget_evicts_least_recently_used_and_never_overruns() {
        // Three 16x16 RGBA entries exactly fill the budget.
        let entry_bytes: usize = 16 * 16 * 4;
        let mut cache = MediaCanvasCache::with_limits(3 * entry_bytes, 8);
        assert_eq!(cache.max_bytes(), 3 * entry_bytes);
        assert_eq!(cache.max_entries(), 8);

        let a = cache_key(1, MediaLodTier::Thumbnail64);
        let b = cache_key(2, MediaLodTier::Thumbnail64);
        let c = cache_key(3, MediaLodTier::Thumbnail64);
        let d = cache_key(4, MediaLodTier::Thumbnail64);
        for (index, key) in [a, b, c].into_iter().enumerate() {
            let report = cache
                .insert_rgba(
                    key,
                    16,
                    16,
                    solid_rgba(16, 16, [index as u8, 2, 3, 255]),
                    false,
                    1,
                )
                .expect("insert");
            assert_eq!(report.evicted, 0);
            assert!(!report.replaced);
            assert_eq!(report.resident_count, index + 1);
            assert_eq!(report.resident_bytes, (index + 1) * entry_bytes);
        }
        assert_eq!(cache.resident_bytes(), 3 * entry_bytes);
        assert_eq!(cache.evictions(), 0);

        // Touch the oldest entry so `b` becomes least-recently-used.
        assert!(cache.touch(a, 2));
        assert_eq!(cache.last_frame(a), Some(2));
        let report = cache
            .insert_rgba(d, 16, 16, solid_rgba(16, 16, [4, 2, 3, 255]), false, 3)
            .expect("insert");
        assert_eq!(report.evicted, 1, "one entry makes room");
        assert_eq!(report.resident_bytes, 3 * entry_bytes);
        assert!(cache.resident_bytes() <= cache.max_bytes());
        assert!(cache.is_resident(a) && cache.is_resident(c) && cache.is_resident(d));
        assert!(!cache.is_resident(b), "least recently used entry evicted");
        assert_eq!(cache.evictions(), 1);
        assert_eq!(cache.evicted_bytes(), entry_bytes as u64);
        assert_eq!(cache.resident_count(), 3);

        // A canvas bigger than the whole budget is rejected, not admitted.
        let result = cache.insert_rgba(
            cache_key(9, MediaLodTier::Thumbnail64),
            32,
            32,
            solid_rgba(32, 32, [1, 1, 1, 255]),
            false,
            4,
        );
        assert_eq!(
            result.unwrap_err(),
            MediaCacheError::OversizeForBudget {
                bytes: 32 * 32 * 4,
                budget: 3 * entry_bytes
            }
        );
        assert_eq!(cache.rejections(), 1);
        assert_eq!(cache.resident_bytes(), 3 * entry_bytes);
        assert_eq!(cache.resident_count(), 3);

        // A buffer that is not width * height * 4 texels is refused.
        let short = cache.insert_rgba(
            cache_key(10, MediaLodTier::Thumbnail64),
            16,
            16,
            vec![0; 10],
            false,
            4,
        );
        assert_eq!(
            short.unwrap_err(),
            MediaCacheError::BufferLength {
                expected: entry_bytes,
                actual: 10
            }
        );

        // The residency cap evicts even when bytes would fit.
        let mut capped = MediaCanvasCache::with_limits(MAX_VRAM_BUDGET_BYTES * 2, 2);
        assert_eq!(capped.max_bytes(), MAX_VRAM_BUDGET_BYTES, "ceiling holds");
        for digest in 1..=3u8 {
            capped
                .insert_rgba(
                    cache_key(digest, MediaLodTier::Thumbnail64),
                    16,
                    16,
                    solid_rgba(16, 16, [digest, 0, 0, 255]),
                    false,
                    1,
                )
                .expect("insert");
        }
        assert_eq!(capped.resident_count(), 2);
        assert_eq!(capped.evictions(), 1);
        assert!(capped.is_resident(cache_key(3, MediaLodTier::Thumbnail64)));

        // A mip chain is charged on top of the base texels.
        let mut mips = MediaCanvasCache::new();
        mips.insert_rgba(
            cache_key(5, MediaLodTier::Full),
            16,
            16,
            solid_rgba(16, 16, [0, 0, 0, 255]),
            true,
            1,
        )
        .expect("insert");
        let charged = entry_bytes + entry_bytes * MIP_CHAIN_OVERHEAD_PERCENT / 100;
        assert_eq!(
            mips.entry_bytes(cache_key(5, MediaLodTier::Full)),
            Some(charged)
        );
        assert_eq!(mips.resident_bytes(), charged);
    }

    #[test]
    fn downscale_preserves_aspect_and_clamps_max_dim() {
        // A square painting becomes a square thumbnail, and a uniform image
        // averages to exactly its own colour.
        let square = solid_rgba(1024, 1024, [10, 20, 30, 255]);
        let (w, h, rgba) = downscale_rgba_to_max_dim(1024, 1024, &square, 64).expect("downscale");
        assert_eq!((w, h), (64, 64));
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(&rgba[..4], &[10, 20, 30, 255]);

        // Aspect ratio survives both orientations.
        let wide = solid_rgba(1024, 512, [200, 100, 50, 255]);
        let (w, h, _) = downscale_rgba_to_max_dim(1024, 512, &wide, 64).expect("downscale");
        assert_eq!((w, h), (64, 32));
        let tall = solid_rgba(512, 1024, [1, 2, 3, 255]);
        let (w, h, _) = downscale_rgba_to_max_dim(512, 1024, &tall, 256).expect("downscale");
        assert_eq!((w, h), (128, 256));

        // Already inside the bound: an exact copy, never resampled.
        let small = solid_rgba(100, 40, [7, 8, 9, 255]);
        let (w, h, copy) = downscale_rgba_to_max_dim(100, 40, &small, 256).expect("downscale");
        assert_eq!((w, h), (100, 40));
        assert_eq!(copy, small);

        // Rounding keeps every axis at least one texel.
        let thin = solid_rgba(3, 1, [5, 5, 5, 255]);
        let (w, h, _) = downscale_rgba_to_max_dim(3, 1, &thin, 2).expect("downscale");
        assert_eq!((w, h), (2, 1));

        // Premultiplied average: one opaque red texel in a transparent box
        // keeps its colour instead of bleeding to a dark fringe.
        let mut mixed = vec![0u8; 16];
        mixed[0] = 255;
        mixed[3] = 255;
        let (w, h, one) = downscale_rgba_to_max_dim(2, 2, &mixed, 1).expect("downscale");
        assert_eq!((w, h), (1, 1));
        assert_eq!(&one[..4], &[255, 0, 0, 63]);

        assert_eq!(
            downscale_rgba_to_max_dim(0, 4, &[], 8).unwrap_err(),
            MediaCacheError::ZeroDimension
        );
        assert_eq!(
            downscale_rgba_to_max_dim(4, 4, &[0; 8], 8).unwrap_err(),
            MediaCacheError::BufferLength {
                expected: 64,
                actual: 8
            }
        );
        assert_eq!(
            downscale_rgba_to_max_dim(MAX_CANVAS_TEXTURE_DIM * 2, 1, &vec![0; 8192], 8)
                .unwrap_err(),
            MediaCacheError::DimensionTooLarge {
                width: MAX_CANVAS_TEXTURE_DIM * 2,
                height: 1
            }
        );
    }

    #[test]
    fn canvas_draw_batch_emits_outward_wall_quads_for_every_facing() {
        let digest = [9u8; 32];
        let mut cache = MediaCanvasCache::new();
        cache
            .insert_rgba(
                MediaCacheKey::new(digest, MediaLodTier::Full),
                4,
                4,
                solid_rgba(4, 4, [255, 255, 255, 255]),
                false,
                0,
            )
            .expect("insert");

        // One block from the canvas centres, so every quad wants full detail.
        let camera = [11.0, 64.5, 21.0];
        let inputs: Vec<CanvasQuadInput> = [
            (1u64, Direction::North),
            (2, Direction::South),
            (3, Direction::East),
            (4, Direction::West),
        ]
        .into_iter()
        .map(|(canvas_id, facing)| quad_input(canvas_id, facing, digest))
        .collect();

        let batch = build_canvas_draw_batch(&inputs, &mut cache, camera, 7);
        assert_eq!(batch.skipped_canvases, 0);
        assert_eq!(batch.lod_fallback_quads, 0);
        assert!(batch.missing_digests.is_empty());
        assert_eq!(batch.quads.len(), 4);
        assert_eq!(batch.groups.len(), 1, "one texture, one group");
        assert_eq!(batch.groups[0].quad_start, 0);
        assert_eq!(batch.groups[0].quad_count, 4);
        assert_eq!(batch.groups[0].lod, MediaLodTier::Full);
        assert_eq!(cache.hits(), 4);

        // Equal texture keys sort by canvas id: N, S, E, W.
        let north = batch.quads[0];
        assert_eq!(north.canvas_id, 1);
        assert_eq!(north.normal, [0.0, 0.0, -1.0]);
        assert_eq!(
            north.corners,
            [
                [12.0, 64.0, 20.0],
                [10.0, 64.0, 20.0],
                [10.0, 65.0, 20.0],
                [12.0, 65.0, 20.0]
            ]
        );
        assert_eq!(north.uvs, CANVAS_QUAD_UVS);
        assert_eq!(north.light, 0xF0);
        assert_eq!(north.center(), [11.0, 64.5, 20.0]);

        let south = batch.quads[1];
        assert_eq!(south.normal, [0.0, 0.0, 1.0]);
        assert_eq!(
            south.corners,
            [
                [10.0, 64.0, 20.0],
                [12.0, 64.0, 20.0],
                [12.0, 65.0, 20.0],
                [10.0, 65.0, 20.0]
            ]
        );

        let east = batch.quads[2];
        assert_eq!(east.normal, [1.0, 0.0, 0.0]);
        assert_eq!(
            east.corners,
            [
                [10.0, 64.0, 22.0],
                [10.0, 64.0, 20.0],
                [10.0, 65.0, 20.0],
                [10.0, 65.0, 22.0]
            ]
        );

        let west = batch.quads[3];
        assert_eq!(west.normal, [-1.0, 0.0, 0.0]);
        assert_eq!(
            west.corners,
            [
                [10.0, 64.0, 20.0],
                [10.0, 64.0, 22.0],
                [10.0, 65.0, 22.0],
                [10.0, 65.0, 20.0]
            ]
        );

        // Every quad lies in its anchor plane, spans exactly 2x1 blocks, and
        // winds counter-clockwise about its own outward normal.
        fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
            [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
        }
        fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        }
        for quad in &batch.quads {
            let center = quad.center();
            assert_eq!(center[1], 64.5);
            if quad.normal[0] != 0.0 {
                assert_eq!(center[0], 10.0, "east/west quad lies in its anchor plane");
                assert_eq!(center[2], 21.0);
            } else {
                assert_eq!(center[2], 20.0, "north/south quad lies in its anchor plane");
                assert_eq!(center[0], 11.0);
            }
            let along = sub(quad.corners[1], quad.corners[0]);
            let across = sub(quad.corners[3], quad.corners[0]);
            assert!((along[0].abs() + along[2].abs() - 2.0).abs() < 1e-6);
            assert!((across[1] - 1.0).abs() < 1e-6);
            let outward = cross(along, across);
            let dot = outward[0] * quad.normal[0]
                + outward[1] * quad.normal[1]
                + outward[2] * quad.normal[2];
            assert!(dot > 0.0, "quad {} must wind counter-clockwise", quad.canvas_id);
        }
    }

    #[test]
    fn canvas_draw_batch_falls_back_and_queues_missing_digests() {
        let near_digest = [1u8; 32];
        let medium_digest = [2u8; 32];
        let absent_digest = [3u8; 32];
        let mut cache = MediaCanvasCache::new();
        // Only the cheapest tier is resident for the first painting, and only
        // the medium tier for the second — both want full detail at this
        // distance.
        cache
            .insert_rgba(
                MediaCacheKey::new(near_digest, MediaLodTier::Thumbnail64),
                4,
                4,
                solid_rgba(4, 4, [9, 9, 9, 255]),
                false,
                0,
            )
            .expect("insert");
        cache
            .insert_rgba(
                MediaCacheKey::new(medium_digest, MediaLodTier::Medium256),
                4,
                4,
                solid_rgba(4, 4, [8, 8, 8, 255]),
                false,
                0,
            )
            .expect("insert");

        let camera = [11.0, 64.5, 21.0];
        let inputs = [
            quad_input(1, Direction::North, near_digest),
            quad_input(2, Direction::South, medium_digest),
            quad_input(3, Direction::East, absent_digest),
            // A ceiling canvas has no wall quad.
            quad_input(4, Direction::Up, near_digest),
            // A degenerate extent is skipped instead of drawn as a sliver.
            CanvasQuadInput {
                width_blocks: 0,
                ..quad_input(5, Direction::North, near_digest)
            },
        ];

        let batch = build_canvas_draw_batch(&inputs, &mut cache, camera, 3);
        assert_eq!(batch.skipped_canvases, 2);
        assert_eq!(batch.quads.len(), 2);
        assert_eq!(batch.lod_fallback_quads, 2, "both drew a cheaper tier");
        assert_eq!(batch.missing_digests, vec![absent_digest]);
        assert!(batch.quads.iter().all(|q| q.digest != absent_digest));
        assert_eq!(
            batch
                .quads
                .iter()
                .filter(|q| q.lod == MediaLodTier::Thumbnail64)
                .count(),
            1
        );
        assert_eq!(
            batch
                .quads
                .iter()
                .filter(|q| q.lod == MediaLodTier::Medium256)
                .count(),
            1
        );
        assert_eq!(batch.groups.len(), 2);
        assert_eq!(cache.hits(), 2);

        // The full tier was never resident, so the resolved tier is the
        // cheapest cached one and stays resident.
        assert_eq!(
            cache.resolve_resident_lod(&near_digest, MediaLodTier::Full),
            Some(MediaLodTier::Thumbnail64)
        );
        assert_eq!(cache.resolve_resident_lod(&absent_digest, MediaLodTier::Full), None);
        assert!(cache.is_resident(MediaCacheKey::new(
            near_digest,
            MediaLodTier::Thumbnail64
        )));
    }
}
