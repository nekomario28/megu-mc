// SPDX-License-Identifier: LGPL-3.0-or-later

//! Texture atlas packing, alpha-weighted mipmapping, `.mcmeta` animation
//! timing tables and baked-quad UV remapping — pure `std`, deterministic and
//! fail-closed.
//!
//! [`AtlasBuilder`] packs arbitrary RGBA8 sprites (16x16 blocks, 32x32 HD
//! textures, any size a resource pack ships) into a power-of-two atlas with
//! an optional per-sprite padding border that keeps mipmapped edges from
//! bleeding neighbours into each other. Sprites are laid out by a
//! deterministic shelf packer: identical inputs always produce a
//! byte-identical atlas, which keeps texture uploads cache-stable.
//!
//! With [`AtlasBuilder::set_mip_levels`] set, every sprite's slot — its
//! pixels plus the padding border — is rounded up to a `2^mipLevel` multiple,
//! which is vanilla `Stitcher.smallestFittingMinTexel` and its `Holder`
//! record. A sprite's cell is therefore self-contained at every level of the
//! chain that follows: a `pow22` footprint at level `L` never reaches a
//! neighbour, so no sprite can bleed another's colour at distance.
//!
//! The padding border's fill is controlled by [`PaddingMode`], set builder-
//! wide with [`AtlasBuilder::set_padding_mode`] or per sprite with
//! [`AtlasBuilder::add_sprite_with_mode`]: [`PaddingMode::Transparent`] (the
//! default, the historical `(0, 0, 0, 0)` gutter), [`PaddingMode::ClampEdge`]
//! which replicates the nearest sprite edge texel outward, or
//! [`PaddingMode::WrapTile`] which wraps texels from the opposite sprite
//! edge so `fract`-wrapped shader sampling tiles seamlessly. The fill covers
//! the full `1..=padding` border on all four sides including the corners.
//! [`AtlasBuilder::for_blocks`] presets [`PaddingMode::WrapTile`] for
//! tile-safe block atlases.
//!
//! [`mip_chain_vanilla`] and [`build_mipmaps_vanilla`] are vanilla's two
//! mipmap layers, and neither exists without the other:
//!
//! * [`mip_chain_vanilla`] is `MipmapGenerator.generateMipLevels` for **one
//!   image** — a 2x2 box filter in `pow(x, 2.2)` space that always divides by
//!   four, so a partially covered cutout texel darkens by its coverage
//!   instead of keeping full brightness, and an average alpha whose
//!   gamma-encoded byte lands below [`VANILLA_MIP_ALPHA_CUTOFF`] snaps to
//!   fully transparent.
//! * [`build_mipmaps_vanilla`] is the **atlas** chain, and vanilla builds it
//!   by compositing, not by filtering: `SpriteContents.byMipLevel` is one
//!   independently generated chain per sprite, and `TextureAtlas` level `L`
//!   is those chains uploaded at `(x >> L, y >> L)`. The composite therefore
//!   never averages two sprites together, whatever the packer did.
//!
//! They are the only mip code this crate ships: the earlier alpha-weighted
//! and exact sRGB-linear kernels were retracted because neither is what the
//! reference jar generates, and a single chain over the whole atlas was
//! retracted because vanilla never builds one — and because it leaked one
//! sprite into the next until the slots were on a `2^mipLevel` grid.
//!
//! [`SpriteAnimation`] is the client-side half of the `.mcmeta` animation
//! section: it resolves a sprite holding a grid of `frame_w x frame_h` cells
//! (a vertical strip, a horizontal strip or a multi-row sheet, plus vanilla's
//! implicit table for a sprite that ships no `.mcmeta` at all) and a custom
//! index/duration table into a deterministic `(frame, next_frame,
//! blend_alpha)` answer per tick, including smooth `interpolate: true`
//! blending for lava, magma and command blocks. It also owns the frame-pixel
//! geometry the block atlas re-uploads each tick
//! ([`SpriteAnimation::frame_upload_rects`], [`extract_sprite_levels`]) so
//! animated pixels change in the texture instead of only in a UV window.
//!
//! [`remap_baked_quad_uvs`] (and its half-texel-inset variant) maps a
//! [`BakedModelQuad`]'s vanilla `0..16` UVs into the sprite's sub-rect of a
//! [`PackedAtlas`], [`PackedAtlas::tile_rect`] exposes the same sub-rect in
//! tile-safe form for shaders that wrap sprite UVs with `fract` and sample
//! with `textureSampleGrad`, and [`apply_biome_tint`] performs the cheap RGB
//! multiply biomes apply to foliage and grass without touching alpha.
//!
//! Every limit is fail-closed: bad sprite dimensions, bad RGBA lengths,
//! duplicate names, atlas overflow, mip chains that would drop below 1x1 and
//! out-of-range animation tables all return an error rather than guessing.
//! No Mojang or third-party texture data is referenced or bundled anywhere in
//! this file: sprites arrive as caller-supplied RGBA8 buffers.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use crate::model_baker::{BakedModelQuad, MODEL_UNITS_PER_BLOCK};

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Default atlas edge cap: 4096 texels per axis. Low-spec Intel iGPUs sample
/// power-of-two atlases without tiling or fallback paths, and 4096 covers
/// the full vanilla + HD texture set with headroom.
pub const DEFAULT_ATLAS_MAX_DIM: u32 = 4096;

/// Hard ceiling for [`AtlasBuilder::set_max_dim`]. A fully packed RGBA8
/// atlas at this size is ~1 GiB of texels, which is already far beyond what
/// any supported target should upload as a single texture.
pub const MAX_ATLAS_DIM: u32 = 16384;

/// Largest per-sprite padding border [`AtlasBuilder::set_padding`] accepts.
/// `0` disables padding; `1..=MAX_SPRITE_PADDING` reserves that many
/// transparent texels on every side of each sprite so mip chains cannot
/// bleed a neighbour's colours into it.
pub const MAX_SPRITE_PADDING: u32 = 8;

/// Largest [`AtlasBuilder::set_mip_levels`] value: 14 halvings, the depth at
/// which even [`MAX_ATLAS_DIM`] reaches a single texel, so no accepted request
/// can ask for a slot grid wider than the atlas itself.
pub const MAX_MIP_LEVELS: u32 = 14;

/// Cap on the playback frame table of a [`SpriteAnimation`], and on the
/// frame-cell grid of one sprite. Legitimate `.mcmeta` files use a handful of
/// frames; the cap keeps a hostile frame table — or a hostile `frame_w`/
/// `frame_h` pair that would tile a large image into millions of cells — from
/// growing the timing table without bound.
pub const MAX_ANIMATION_FRAMES: usize = 1024;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Every way atlas packing, mipmapping, animation tables and quad UV
/// remapping can fail. All variants are terminal: the caller drops the
/// atlas rather than guessing a fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AtlasError {
    /// [`AtlasBuilder::build`] ran with no sprites queued.
    EmptyAtlas,
    /// A sprite name was empty.
    EmptySpriteName,
    /// A sprite `width` or `height` was zero.
    ZeroSpriteDimension {
        /// Offending sprite name.
        name: String,
    },
    /// `rgba.len()` did not equal `width * height * 4`.
    RgbaLengthMismatch {
        /// Offending sprite name.
        name: String,
        /// Required byte count (`width * height * 4`).
        expected: u64,
        /// Supplied byte count.
        actual: usize,
    },
    /// Two sprites were queued under the same name.
    DuplicateSprite(String),
    /// `max_dim` was outside `1..=MAX_ATLAS_DIM`.
    InvalidMaxDimension(u32),
    /// `padding` was outside `0..=MAX_SPRITE_PADDING`.
    InvalidPadding(u32),
    /// A sprite plus its padding border cannot fit inside the power-of-two
    /// atlas limit on at least one axis.
    SpriteExceedsAtlas {
        /// Offending sprite name.
        name: String,
        /// Sprite width in texels.
        width: u32,
        /// Sprite height in texels.
        height: u32,
        /// Configured padding border in texels.
        padding: u32,
        /// Effective power-of-two atlas edge limit the sprite was checked
        /// against.
        limit: u32,
    },
    /// The shelf packer could not fit every sprite within the atlas limit.
    AtlasFull {
        /// Effective power-of-two atlas edge limit.
        limit: u32,
    },
    /// A hand-constructed [`PackedAtlas`] has dimensions or a pixel buffer
    /// length that disagree. [`AtlasBuilder::build`] never emits one.
    MalformedAtlas {
        /// Required byte count (`width * height * 4`).
        expected: u64,
        /// Supplied byte count.
        actual: usize,
    },
    /// More mip levels were requested than the atlas dimensions support
    /// (a dimension would drop below 1 texel).
    TooManyMipLevels {
        /// Requested level count.
        requested: u32,
        /// Maximum supported level count.
        max: u32,
    },
    /// [`AtlasBuilder::set_mip_levels`] was given a value above
    /// [`MAX_MIP_LEVELS`].
    InvalidMipLevels(u32),
    /// A [`BakedModelQuad`]'s texture id names no sprite in the atlas.
    TextureNotInAtlas(String),
}

impl fmt::Display for AtlasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyAtlas => write!(f, "cannot build an atlas with no sprites"),
            Self::EmptySpriteName => write!(f, "sprite name must not be empty"),
            Self::ZeroSpriteDimension { name } => {
                write!(f, "sprite {name:?} has a zero width or height")
            }
            Self::RgbaLengthMismatch {
                name,
                expected,
                actual,
            } => write!(
                f,
                "sprite {name:?} has {actual} RGBA bytes, expected {expected} (width * height * 4)"
            ),
            Self::DuplicateSprite(name) => write!(f, "duplicate sprite name {name:?}"),
            Self::InvalidMaxDimension(dim) => {
                write!(f, "atlas max dimension {dim} outside 1..={MAX_ATLAS_DIM}")
            }
            Self::InvalidPadding(padding) => {
                write!(f, "sprite padding {padding} outside 0..={MAX_SPRITE_PADDING}")
            }
            Self::SpriteExceedsAtlas {
                name,
                width,
                height,
                padding,
                limit,
            } => write!(
                f,
                "sprite {name:?} ({width}x{height} + {padding} padding) cannot fit in a {limit}x{limit} atlas"
            ),
            Self::AtlasFull { limit } => {
                write!(f, "sprites do not fit within a {limit}x{limit} atlas")
            }
            Self::MalformedAtlas { expected, actual } => write!(
                f,
                "atlas pixel buffer has {actual} bytes, expected {expected} (width * height * 4)"
            ),
            Self::TooManyMipLevels { requested, max } => write!(
                f,
                "{requested} mip levels requested but atlas supports at most {max}"
            ),
            Self::InvalidMipLevels(levels) => write!(
                f,
                "mip level {levels} outside 0..={MAX_MIP_LEVELS}"
            ),
            Self::TextureNotInAtlas(texture) => {
                write!(f, "texture {texture:?} is not packed in the atlas")
            }
        }
    }
}

impl Error for AtlasError {}

/// Every way a [`SpriteAnimation`] table can fail. All variants are
/// terminal: the caller drops the animation rather than guessing a
/// fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnimationError {
    /// A frame cell edge was zero.
    ZeroFrameSize,
    /// The sprite image is not a whole number of `frame_w x frame_h` cells,
    /// which vanilla treats as the missing texture (`Mth.isMultipleOf`).
    InvalidFrameGrid {
        /// Requested frame cell width in texels.
        frame_w: u32,
        /// Requested frame cell height in texels.
        frame_h: u32,
        /// Sprite image width in texels.
        sprite_w: u32,
        /// Sprite image height in texels.
        sprite_h: u32,
    },
    /// The playback table was empty.
    EmptyFrameTable,
    /// The playback table exceeded [`MAX_ANIMATION_FRAMES`] entries.
    TooManyFrames(usize),
    /// A playback entry names a frame slot that does not exist.
    FrameIndexOutOfRange {
        /// Position of the offending entry in the playback table.
        position: usize,
        /// Requested frame slot.
        index: u32,
        /// Number of slots the sprite image actually holds.
        frame_slots: u32,
    },
    /// A playback entry had a zero-tick duration.
    ZeroFrameDuration {
        /// Position of the offending entry in the playback table.
        position: usize,
    },
}

impl fmt::Display for AnimationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroFrameSize => write!(f, "animation frame size must be non-zero"),
            Self::InvalidFrameGrid {
                frame_w,
                frame_h,
                sprite_w,
                sprite_h,
            } => write!(
                f,
                "sprite image {sprite_w}x{sprite_h} is not a whole number of {frame_w}x{frame_h} frame cells"
            ),
            Self::EmptyFrameTable => write!(f, "animation frame table is empty"),
            Self::TooManyFrames(count) => {
                write!(f, "{count} animation frames exceeds limit of {MAX_ANIMATION_FRAMES}")
            }
            Self::FrameIndexOutOfRange {
                position,
                index,
                frame_slots,
            } => write!(
                f,
                "animation frame {position} references slot {index}, but the sprite holds {frame_slots}"
            ),
            Self::ZeroFrameDuration { position } => {
                write!(f, "animation frame {position} has a zero-tick duration")
            }
        }
    }
}

impl Error for AnimationError {}

// ---------------------------------------------------------------------------
// Atlas packing
// ---------------------------------------------------------------------------

/// Largest power of two `<= dim`. `dim` must be non-zero; the builder only
/// ever passes validated `max_dim` values in `1..=MAX_ATLAS_DIM`.
fn pow2_floor(dim: u32) -> u32 {
    debug_assert!(dim >= 1);
    let next = dim.next_power_of_two();
    if next == dim {
        dim
    } else {
        next / 2
    }
}

/// Vanilla `Mth.log2(int)`: `31 - Integer.numberOfLeadingZeros(value)`, i.e.
/// the floor of the base-2 logarithm, and `0` for `1`.
fn log2_floor(value: u32) -> u32 {
    31 - value.max(1).leading_zeros()
}

/// Vanilla `Stitcher.smallestFittingMinTexel(int, int)` (`fxv.a(II)I`):
/// `(dim >> mipLevel) + (low bits of dim set ? 1 : 0) << mipLevel`, which is
/// `dim` rounded up to the next multiple of `2^mipLevel`. `Stitcher$Holder`'s
/// constructor applies it to a sprite's width and height, and every region
/// origin the stitcher then hands out is a sum of those rounded sizes, so a
/// slot is always `2^mipLevel`-aligned in both dimensions.
///
/// `mip_level` is clamped to [`MAX_MIP_LEVELS`] and the result saturates:
/// [`PackedAtlas`] fields are public, so a hand-built atlas can carry values
/// the shift and the multiply would otherwise overflow on.
fn smallest_fitting_min_texel(dim: u32, mip_level: u32) -> u32 {
    let mip_level = mip_level.min(MAX_MIP_LEVELS);
    let low_bits = dim & ((1u32 << mip_level) - 1);
    (dim >> mip_level)
        .saturating_add(u32::from(low_bits != 0))
        .saturating_mul(1u32 << mip_level)
}

/// The `2^mip_levels`-aligned cell one sprite occupies: its pixels plus the
/// `padding` border on every side, rounded up like a vanilla `Stitcher` slot.
/// With `mip_levels == 0` the cell is the sprite's padded rect unchanged.
///
/// Saturating: [`PackedAtlas`] fields are public, so a hand-built atlas can
/// carry a dimension the shift would overflow.
fn mip_aligned_cell(dim: u32, padding: u32, mip_levels: u32) -> u32 {
    smallest_fitting_min_texel(dim.saturating_add(2 * padding), mip_levels)
}

#[derive(Clone, Debug)]
struct SpriteData {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    mode: PaddingMode,
}

/// How the padding border reserved around a packed sprite is filled.
///
/// The border carries the sprite's own edge outward so a sample just outside
/// the sprite rect still reads that sprite — which is what `fract`-wrapped
/// (tiled) UVs and cutout edges need. Vanilla's `Stitcher` slots make the
/// mip chain self-contained on their own (see
/// [`AtlasBuilder::set_mip_levels`]), so the border is not the mip-bleed
/// mechanism; it exists for sampling at the sprite's own edge. The fill
/// covers the full `1..=padding` border on all four sides including the four
/// corners. See [`AtlasBuilder::set_padding_mode`] and
/// [`AtlasBuilder::add_sprite_with_mode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PaddingMode {
    /// Fully transparent `(0, 0, 0, 0)` gutter — the historical default.
    #[default]
    Transparent,
    /// Replicates the nearest sprite edge texel outward on every side and
    /// corner, so the border continues the sprite's edge colours and alpha.
    ClampEdge,
    /// Wraps texels from the opposite sprite edge (wrapping both axes at
    /// the corners), so `fract`-wrapped shader sampling tiles seamlessly
    /// across the sprite boundary.
    WrapTile,
}

/// Queues RGBA8 sprites and packs them into a deterministic power-of-two
/// atlas. See the [module docs](self) for the packing and fail-closed
/// contract.
#[derive(Clone, Debug)]
pub struct AtlasBuilder {
    sprites: BTreeMap<String, SpriteData>,
    max_dim: u32,
    padding: u32,
    padding_mode: PaddingMode,
    mip_levels: u32,
}

impl AtlasBuilder {
    /// A builder with [`DEFAULT_ATLAS_MAX_DIM`], no padding and
    /// [`PaddingMode::Transparent`] gutters. No mip levels are reserved:
    /// call [`set_mip_levels`](Self::set_mip_levels) with the chain depth the
    /// consumer will upload, exactly as vanilla passes its `mipmapLevels`
    /// option to the `Stitcher`.
    pub fn new() -> Self {
        Self {
            sprites: BTreeMap::new(),
            max_dim: DEFAULT_ATLAS_MAX_DIM,
            padding: 0,
            padding_mode: PaddingMode::Transparent,
            mip_levels: 0,
        }
    }

    /// A builder preset for block atlases: [`DEFAULT_ATLAS_MAX_DIM`], no
    /// padding, and [`PaddingMode::WrapTile`] gutter fills so tiled
    /// (`fract`-wrapped) UV sampling continues seamlessly across sprite
    /// edges. Call [`set_padding`](Self::set_padding) to reserve the border
    /// the mode fills, and [`set_mip_levels`](Self::set_mip_levels) for the
    /// block atlas's chain depth.
    pub fn for_blocks() -> Self {
        Self {
            padding_mode: PaddingMode::WrapTile,
            ..Self::new()
        }
    }

    /// Configured atlas edge cap (not yet rounded to a power of two).
    pub fn max_dim(&self) -> u32 {
        self.max_dim
    }

    /// Sets the atlas edge cap. Must be in `1..=MAX_ATLAS_DIM`; the
    /// effective packing limit is the largest power of two not exceeding it.
    pub fn set_max_dim(&mut self, dim: u32) -> Result<(), AtlasError> {
        if !(1..=MAX_ATLAS_DIM).contains(&dim) {
            return Err(AtlasError::InvalidMaxDimension(dim));
        }
        self.max_dim = dim;
        Ok(())
    }

    /// Configured per-sprite padding border in texels.
    pub fn padding(&self) -> u32 {
        self.padding
    }

    /// Sets the per-sprite padding border: `0` disables it, `1..=8` reserves
    /// that many texels on every side of each sprite.
    pub fn set_padding(&mut self, padding: u32) -> Result<(), AtlasError> {
        if padding > MAX_SPRITE_PADDING {
            return Err(AtlasError::InvalidPadding(padding));
        }
        self.padding = padding;
        Ok(())
    }

    /// The [`PaddingMode`] applied to sprites queued with
    /// [`add`](Self::add).
    pub fn padding_mode(&self) -> PaddingMode {
        self.padding_mode
    }

    /// Sets the default [`PaddingMode`] for subsequently queued sprites.
    /// [`add_sprite_with_mode`](Self::add_sprite_with_mode) overrides it
    /// per sprite. Has no visible effect while `padding` is 0.
    pub fn set_padding_mode(&mut self, mode: PaddingMode) {
        self.padding_mode = mode;
    }

    /// Configured mip level: vanilla's `mipmapLevels` option as the
    /// `Stitcher` receives it.
    pub fn mip_levels(&self) -> u32 {
        self.mip_levels
    }

    /// Sets the mip level every sprite's slot is aligned to: each cell — the
    /// sprite's pixels plus its padding border — is rounded up to a
    /// `2^mip_levels` multiple, vanilla `Stitcher.smallestFittingMinTexel`,
    /// so the cell is self-contained at every level of a chain that deep.
    ///
    /// This must be called **before** the sprites are queued or packed; it
    /// changes the packer's cell sizes, so it cannot be inferred afterwards.
    /// `0` reserves nothing and leaves the historical tight packing. Must be
    /// in `0..=MAX_MIP_LEVELS`.
    pub fn set_mip_levels(&mut self, mip_levels: u32) -> Result<(), AtlasError> {
        if mip_levels > MAX_MIP_LEVELS {
            return Err(AtlasError::InvalidMipLevels(mip_levels));
        }
        self.mip_levels = mip_levels;
        Ok(())
    }

    /// Number of queued sprites.
    pub fn len(&self) -> usize {
        self.sprites.len()
    }

    /// Whether no sprites are queued.
    pub fn is_empty(&self) -> bool {
        self.sprites.is_empty()
    }

    /// Queues one RGBA8 sprite with the builder's current
    /// [`PaddingMode`]. `rgba` must be exactly `width * height * 4`
    /// bytes in row-major order. Fails closed on an empty name, zero
    /// dimensions, a length mismatch, a duplicate name, or a sprite whose
    /// padded cell can never fit inside the atlas limit.
    pub fn add(
        &mut self,
        name: impl Into<String>,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), AtlasError> {
        let mode = self.padding_mode;
        self.add_sprite_with_mode(name, width, height, rgba, mode)
    }

    /// [`add`](Self::add) with an explicit [`PaddingMode`] for this
    /// sprite's padding border, overriding the builder default.
    pub fn add_sprite_with_mode(
        &mut self,
        name: impl Into<String>,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        mode: PaddingMode,
    ) -> Result<(), AtlasError> {
        let name = name.into();
        if name.is_empty() {
            return Err(AtlasError::EmptySpriteName);
        }
        if self.sprites.contains_key(&name) {
            return Err(AtlasError::DuplicateSprite(name));
        }
        if width == 0 || height == 0 {
            return Err(AtlasError::ZeroSpriteDimension { name });
        }
        // Reject sprites that can never fit before touching their payload.
        // The padded rect is checked in u64 (which also bounds width/height to
        // <= MAX_ATLAS_DIM, so the aligned-cell math below cannot overflow),
        // and the short circuit keeps the second half off the huge values.
        // The slot grid only rounds the cell up, so a sprite that fits tightly
        // but not once aligned is rejected here rather than at pack time.
        let limit = self.atlas_limit();
        let pad = u64::from(self.padding);
        if u64::from(width) + 2 * pad > u64::from(limit)
            || u64::from(height) + 2 * pad > u64::from(limit)
            || mip_aligned_cell(width, self.padding, self.mip_levels) > limit
            || mip_aligned_cell(height, self.padding, self.mip_levels) > limit
        {
            return Err(AtlasError::SpriteExceedsAtlas {
                name,
                width,
                height,
                padding: self.padding,
                limit,
            });
        }
        let expected = u64::from(width) * u64::from(height) * 4;
        if rgba.len() as u64 != expected {
            return Err(AtlasError::RgbaLengthMismatch {
                name,
                expected,
                actual: rgba.len(),
            });
        }
        self.sprites.insert(
            name,
            SpriteData {
                width,
                height,
                rgba,
                mode,
            },
        );
        Ok(())
    }

    /// The effective power-of-two edge limit sprites pack into.
    fn atlas_limit(&self) -> u32 {
        pow2_floor(self.max_dim)
    }

    /// Packs every queued sprite and returns the finished atlas.
    ///
    /// Sprites are sorted by `(height desc, width desc, name asc)` and placed
    /// by a first-fit shelf packer, so identical input sets always produce a
    /// byte-identical atlas regardless of insertion order. Each placement is
    /// the sprite's pixels inside its `2^mip_levels`-aligned cell; the cell's
    /// uncovered texels stay `(0, 0, 0, 0)` and its covered border follows the
    /// sprite's [`PaddingMode`]. Fails closed with
    /// [`AtlasError::EmptyAtlas`], [`AtlasError::SpriteExceedsAtlas`] or
    /// [`AtlasError::AtlasFull`].
    pub fn build(self) -> Result<PackedAtlas, AtlasError> {
        if self.sprites.is_empty() {
            return Err(AtlasError::EmptyAtlas);
        }
        let limit = self.atlas_limit();
        let padding = self.padding;
        let mip_levels = self.mip_levels;

        let mut order: Vec<(&String, &SpriteData)> = self.sprites.iter().collect();
        order.sort_by(|a, b| {
            b.1.height
                .cmp(&a.1.height)
                .then_with(|| b.1.width.cmp(&a.1.width))
                .then_with(|| a.0.cmp(b.0))
        });

        struct Shelf {
            /// Top edge of the shelf row in cell coordinates.
            y: u32,
            /// Tallest cell height admitted into this shelf.
            height: u32,
            /// Right edge of the used cell space in this shelf.
            x_used: u32,
        }

        let mut shelves: Vec<Shelf> = Vec::new();
        let mut bottom = 0u32;
        // (name, sprite, atlas pixel x, atlas pixel y) in pack order.
        let mut placed: Vec<(&String, &SpriteData, u32, u32)> = Vec::with_capacity(order.len());

        for (name, sprite) in order {
            let cell_w = mip_aligned_cell(sprite.width, padding, mip_levels);
            let cell_h = mip_aligned_cell(sprite.height, padding, mip_levels);
            if cell_w > limit || cell_h > limit {
                return Err(AtlasError::SpriteExceedsAtlas {
                    name: name.clone(),
                    width: sprite.width,
                    height: sprite.height,
                    padding,
                    limit,
                });
            }
            // First-fit: earliest shelf whose height admits the cell and
            // whose remaining width fits it.
            let existing = shelves
                .iter_mut()
                .find(|shelf| cell_h <= shelf.height && shelf.x_used + cell_w <= limit);
            let (cell_x, cell_y) = match existing {
                Some(shelf) => {
                    let pos = (shelf.x_used, shelf.y);
                    shelf.x_used += cell_w;
                    pos
                }
                None => {
                    if bottom + cell_h > limit {
                        return Err(AtlasError::AtlasFull { limit });
                    }
                    let pos = (0, bottom);
                    shelves.push(Shelf {
                        y: bottom,
                        height: cell_h,
                        x_used: cell_w,
                    });
                    bottom += cell_h;
                    pos
                }
            };
            placed.push((name, sprite, cell_x + padding, cell_y + padding));
        }

        let used_w = shelves.iter().map(|shelf| shelf.x_used).max().unwrap_or(0);
        // `used_w`/`bottom` are <= limit (a power of two), so rounding up
        // stays inside the limit.
        let atlas_w = used_w.next_power_of_two();
        let atlas_h = bottom.next_power_of_two();

        let row_len = |width: u32| width as usize * 4;
        let mut rgba = vec![0u8; atlas_w as usize * atlas_h as usize * 4];
        let mut placements = BTreeMap::new();
        for (name, sprite, x, y) in placed {
            placements.insert(
                name.clone(),
                SpritePlacement {
                    x,
                    y,
                    width: sprite.width,
                    height: sprite.height,
                },
            );
            let src_row = row_len(sprite.width);
            for (row, src) in sprite.rgba.chunks_exact(src_row).enumerate() {
                let dst = ((y as usize + row) * atlas_w as usize + x as usize) * 4;
                rgba[dst..dst + src_row].copy_from_slice(src);
            }
            fill_padding_gutter(&mut rgba, atlas_w, sprite, x, y, padding);
        }

        Ok(PackedAtlas {
            width: atlas_w,
            height: atlas_h,
            padding,
            mip_levels,
            rgba,
            placements,
        })
    }
}

impl Default for AtlasBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Fills the `padding`-texel gutter around `sprite` — placed at atlas pixel
/// `x, y` — according to `sprite.mode`, covering the full `1..=padding`
/// border on all four sides including the four corners.
///
/// The cell `[x - padding, x + width + padding)` ×
/// `[y - padding, y + height + padding)` is exclusively owned by this
/// sprite: the shelf packer never overlaps cells, so the fill cannot touch
/// a neighbour's texels. No-op for [`PaddingMode::Transparent`] (the
/// buffer is already zeroed) and for `padding == 0`.
fn fill_padding_gutter(
    rgba: &mut [u8],
    atlas_w: u32,
    sprite: &SpriteData,
    x: u32,
    y: u32,
    padding: u32,
) {
    if padding == 0 || sprite.mode == PaddingMode::Transparent {
        return;
    }
    let cell_x = x - padding;
    let cell_y = y - padding;
    let cell_right = x + sprite.width + padding;
    let cell_bottom = y + sprite.height + padding;
    for cy in cell_y..cell_bottom {
        for cx in cell_x..cell_right {
            // Skip the sprite's own texels.
            if cx >= x && cx < x + sprite.width && cy >= y && cy < y + sprite.height {
                continue;
            }
            // Offset from the sprite's top-left, in
            // `-padding..width + padding` on each axis.
            let sx = i64::from(cx) - i64::from(x);
            let sy = i64::from(cy) - i64::from(y);
            let (tx, ty) = match sprite.mode {
                PaddingMode::ClampEdge => (
                    sx.clamp(0, i64::from(sprite.width) - 1) as u32,
                    sy.clamp(0, i64::from(sprite.height) - 1) as u32,
                ),
                PaddingMode::WrapTile => (
                    sx.rem_euclid(i64::from(sprite.width)) as u32,
                    sy.rem_euclid(i64::from(sprite.height)) as u32,
                ),
                PaddingMode::Transparent => continue,
            };
            let src = (ty as usize * sprite.width as usize + tx as usize) * 4;
            let dst = (cy as usize * atlas_w as usize + cx as usize) * 4;
            rgba[dst..dst + 4].copy_from_slice(&sprite.rgba[src..src + 4]);
        }
    }
}

/// Where one sprite's pixels landed inside a [`PackedAtlas`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpritePlacement {
    /// Left edge in atlas texels.
    pub x: u32,
    /// Top edge in atlas texels.
    pub y: u32,
    /// Sprite width in texels.
    pub width: u32,
    /// Sprite height in texels.
    pub height: u32,
}

/// The mip-aligned cell one sprite occupies in a [`PackedAtlas`]: its pixels
/// plus the padding border, on the builder's `2^mip_levels` slot grid. See
/// [`PackedAtlas::mip_cell`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteMipCell {
    /// Left edge in atlas texels; a multiple of `2^mip_levels`.
    pub x: u32,
    /// Top edge in atlas texels; a multiple of `2^mip_levels`.
    pub y: u32,
    /// Cell width in texels; a multiple of `2^mip_levels`.
    pub width: u32,
    /// Cell height in texels; a multiple of `2^mip_levels`.
    pub height: u32,
}

/// Tile-safe sampling sub-rect of one packed sprite, for shaders that wrap
/// sprite UVs with `fract` (`uv - floor(uv)`) and sample with
/// `textureSampleGrad`.
///
/// The sprite's `[0, 1)` UV domain maps onto
/// `[u0, u0 + u_scale)` × `[v0, v0 + v_scale)` in normalized atlas space, so
/// every wrapped sample — including UVs far outside `0..1` — lands on this
/// sprite's texels and nowhere else. `texel_u`/`texel_v` are one atlas
/// texel in normalized UV units (`1 / width`, `1 / height`), for scaling
/// explicit sample gradients. See [`PackedAtlas::tile_rect`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtlasTileRect {
    /// Left edge of the sprite rect in normalized atlas U.
    pub u0: f32,
    /// Top edge of the sprite rect in normalized atlas V.
    pub v0: f32,
    /// Sprite rect width in normalized atlas U (right edge minus `u0`).
    pub u_scale: f32,
    /// Sprite rect height in normalized atlas V (bottom edge minus `v0`).
    pub v_scale: f32,
    /// One atlas texel in normalized U (`1 / atlas.width`).
    pub texel_u: f32,
    /// One atlas texel in normalized V (`1 / atlas.height`).
    pub texel_v: f32,
}

/// A finished atlas: power-of-two RGBA8 pixels plus every sprite's pixel
/// rect. `padding` records the border the builder reserved around each
/// sprite (0 when disabled) and `mip_levels` the slot alignment the builder
/// packed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedAtlas {
    /// Atlas width in texels; always a power of two, `<= MAX_ATLAS_DIM`.
    pub width: u32,
    /// Atlas height in texels; always a power of two, `<= MAX_ATLAS_DIM`.
    pub height: u32,
    /// Per-sprite padding border the atlas was built with.
    pub padding: u32,
    /// The mip level every sprite's cell was aligned to — vanilla's
    /// `mipmapLevels` as the `Stitcher` received it. `0` means the slots were
    /// packed tightly with no `2^mipLevel` grid, which also means no chain
    /// can be composited over them.
    pub mip_levels: u32,
    /// Row-major RGBA8 texels, `width * height * 4` bytes. Uncovered texels
    /// are `(0, 0, 0, 0)`.
    pub rgba: Vec<u8>,
    /// Sprite name -> pixel rect inside the atlas.
    pub placements: BTreeMap<String, SpritePlacement>,
}

impl PackedAtlas {
    /// The pixel rect `name` was packed into, if present.
    pub fn placement(&self, name: &str) -> Option<&SpritePlacement> {
        self.placements.get(name)
    }

    /// The `2^mip_levels`-aligned cell `name`'s sprite sits in, or `None` when
    /// it is not packed. This is the region vanilla's `Stitcher` reserves for
    /// one sprite: the pixels plus the padding border, rounded up to the slot
    /// grid. Its origin and both dimensions are multiples of
    /// `2^mip_levels`, which is what makes level `L` of the sprite's chain
    /// land at `(x >> L, y >> L)` with size `(width >> L, height >> L)` and
    /// never touch a neighbour.
    pub fn mip_cell(&self, name: &str) -> Option<SpriteMipCell> {
        let placement = self.placement(name)?;
        Some(PackedAtlas::mip_cell_of(placement, self.padding, self.mip_levels))
    }

    /// [`mip_cell`](Self::mip_cell) for a placement already in hand.
    fn mip_cell_of(placement: &SpritePlacement, padding: u32, mip_levels: u32) -> SpriteMipCell {
        SpriteMipCell {
            x: placement.x.saturating_sub(padding),
            y: placement.y.saturating_sub(padding),
            width: mip_aligned_cell(placement.width, padding, mip_levels),
            height: mip_aligned_cell(placement.height, padding, mip_levels),
        }
    }

    /// Normalized `[u0, v0, u1, v1]` atlas UV rect covering `name`'s sprite,
    /// or `None` when the sprite is not packed.
    pub fn uv_rect(&self, name: &str) -> Option<[f32; 4]> {
        self.placement(name)
            .map(|placement| self.placement_uv_rect(placement))
    }

    /// Tile-safe sampling rect for `name`, or `None` when the sprite is not
    /// packed. Resolves `name` like the baked-quad remappers: exact sprite
    /// name, then the path part of a `namespace:path` id, then a
    /// `minecraft:`-prefixed guess for namespace-less ids.
    ///
    /// The shader contract is `fract`-wrapped UVs: with
    /// `f = uv - floor(uv)` (GLSL `fract`), the atlas coordinate
    /// `u0 + f_u * u_scale`, `v0 + f_v * v_scale` always lands inside
    /// `[u0, u0 + u_scale)` × `[v0, v0 + v_scale)` — the sprite's own
    /// texels — for any input UV, so tiled block faces never sample a
    /// neighbour. `texel_u`/`texel_v` carry the atlas texel size for
    /// `textureSampleGrad` derivative scaling.
    pub fn tile_rect(&self, name: &str) -> Option<AtlasTileRect> {
        let placement = find_placement(self, name)?;
        let rect = self.placement_uv_rect(placement);
        Some(AtlasTileRect {
            u0: rect[0],
            v0: rect[1],
            u_scale: rect[2] - rect[0],
            v_scale: rect[3] - rect[1],
            texel_u: 1.0 / self.width as f32,
            texel_v: 1.0 / self.height as f32,
        })
    }

    /// Maximum mip chain depth of this atlas, and the value to pass to
    /// [`build_mipmaps_vanilla`].
    ///
    /// Vanilla `SpriteLoader.stitch` drops the requested level to the
    /// smallest it can honour: `Mth.log2` of `min(smallest sprite edge,
    /// min over sprites of min(lowestOneBit(w), lowestOneBit(h)))`, with the
    /// shared term seeded at `1 << mipLevel`. That is why a 10x28 sprite in the
    /// set caps the whole atlas at one level, and it is why this is a property
    /// of the packed sprites and not only of the atlas dimensions. The result
    /// is additionally bounded by the atlas dimensions (a dimension cannot
    /// halve below 1 texel) and by [`mip_levels`](Self::mip_levels) — an atlas
    /// packed with no alignment supports no chain at all.
    pub fn max_mip_levels(&self) -> u32 {
        let requested = self.mip_levels.min(MAX_MIP_LEVELS);
        let dims = self
            .width
            .trailing_zeros()
            .min(self.height.trailing_zeros());
        if self.placements.is_empty() {
            return dims.min(requested);
        }
        // `$$6` in `stitch`: `1 << mipLevel`, reduced by every sprite whose
        // own edge carries fewer low zero bits, and never below what the
        // smallest sprite edge allows.
        let mut shared = 1u32 << requested;
        let mut smallest_edge = u32::MAX;
        for placement in self.placements.values() {
            smallest_edge = smallest_edge.min(placement.width.min(placement.height));
            shared = shared.min(
                (1u32 << placement.width.trailing_zeros().min(31))
                    .min(1u32 << placement.height.trailing_zeros().min(31)),
            );
        }
        log2_floor(smallest_edge.min(shared))
            .min(requested)
            .min(dims)
    }

    /// Normalized `[u0, v0, u1, v1]` rect of one placement inside the atlas.
    fn placement_uv_rect(&self, placement: &SpritePlacement) -> [f32; 4] {
        [
            placement.x as f32 / self.width as f32,
            placement.y as f32 / self.height as f32,
            (placement.x + placement.width) as f32 / self.width as f32,
            (placement.y + placement.height) as f32 / self.height as f32,
        ]
    }
}

// ---------------------------------------------------------------------------
// Vanilla mipmap generation
// ---------------------------------------------------------------------------

/// One downsampled level of a mip chain: an atlas level from
/// [`build_mipmaps_vanilla`] or a single image's level from
/// [`mip_chain_vanilla`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtlasMip {
    /// Mip level index: `1` is half resolution, `levels` is the last.
    pub level: u32,
    /// Level width in texels.
    pub width: u32,
    /// Level height in texels.
    pub height: u32,
    /// Row-major RGBA8 texels, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Vanilla `MipmapGenerator.ALPHA_CUTOUT_CUTOFF` (`gqa.a`): in the
/// alpha-aware blend branch a gamma-encoded average alpha below this becomes
/// fully transparent, so a cutout texel whose coverage falls under ~14 % dies
/// instead of surviving as a grey ghost at distance.
pub const VANILLA_MIP_ALPHA_CUTOFF: u8 = 96;

/// Vanilla `MipmapGenerator`'s decode exponent: `POW22[i] = pow(i / 255, 2.2)`.
const MIP_GAMMA: f64 = 2.2;

/// Vanilla `MipmapGenerator`'s encode exponent — the jar's constant-pool
/// double `0.45454545454545453d`, which is exactly one rounded `1 / 2.2`.
const MIP_GAMMA_INVERSE: f64 = 1.0 / MIP_GAMMA;

/// Vanilla `MipmapGenerator`'s `POW22` table, computed from the jar's own
/// single-precision expression `(float) Math.pow(i / 255f, 2.2)` rather than
/// transcribed. Vanilla builds the same 256 entries in a static initializer.
fn pow22_table() -> [f32; 256] {
    let mut table = [0f32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let srgb = (i as f32) / 255.0;
        // `f2d`, `Math.pow`, `d2f`: the power is taken in double precision
        // and stored back as a float, exactly like the jar.
        *entry = f64::from(srgb).powf(MIP_GAMMA) as f32;
    }
    table
}

/// The gamma-encoded average of one channel's four `pow22` samples — the tail
/// both of vanilla's blend branches share: divide by four, encode with
/// `pow(1 / 2.2)`, scale to 255 in double precision and truncate.
///
/// Vanilla reaches it two ways, `sum / 4.0f` in `alphaBlend` and
/// `(double) sum * 0.25` in `gammaBlend`. The two are the same value:
/// dividing by four is a pure exponent shift, and widening an `f32` sum to
/// `f64` is exact.
fn gamma_mean(sum: f32) -> u8 {
    let mean = sum / 4.0f32;
    let encoded = f64::from(mean).powf(MIP_GAMMA_INVERSE) as f32;
    (f64::from(encoded) * 255.0) as u8
}

/// One 2x2 footprint in vanilla `MipmapGenerator`'s read order: top-left,
/// top-right, bottom-left, bottom-right. The order is observable — the four
/// contributions accumulate in single precision.
type MipFootprint = [[u8; 4]; 4];

/// Vanilla `MipmapGenerator`'s texel blend for one 2x2 footprint.
///
/// `alpha_blend` is vanilla's `bl` flag — `hasTransparentPixel` on the *base*
/// image — and it selects between the two branches verbatim:
///
/// * `true` (`alphaBlend`): a texel whose alpha is 0 contributes neither
///   colour nor alpha, **but the divisor stays 4**, so partial coverage
///   darkens the result (two opaque white texels average to
///   `pow(0.5, 1/2.2) * 255 = 186`, not 255). The alpha channel then snaps to
///   0 below [`VANILLA_MIP_ALPHA_CUTOFF`].
/// * `false` (`gammaBlend`): all four texels contribute to every channel and
///   there is no cutoff. This is reachable only for a base image that is
///   opaque everywhere, where it is numerically identical to the branch above
///   (nothing is skipped, and a full 4.0 sum encodes back to the input).
fn blend_mip_texel(footprint: MipFootprint, pow22: &[f32; 256], alpha_blend: bool) -> [u8; 4] {
    let mut out = [0u8; 4];
    if alpha_blend {
        let mut alpha_sum = 0f32;
        let mut colour = [0f32; 3];
        for texel in footprint {
            if texel[3] == 0 {
                continue;
            }
            alpha_sum += pow22[usize::from(texel[3])];
            for (sum, channel) in colour.iter_mut().zip(&texel[..3]) {
                *sum += pow22[usize::from(*channel)];
            }
        }
        for (slot, sum) in out[..3].iter_mut().zip(colour) {
            *slot = gamma_mean(sum);
        }
        let alpha = gamma_mean(alpha_sum);
        out[3] = if alpha < VANILLA_MIP_ALPHA_CUTOFF {
            0
        } else {
            alpha
        };
        return out;
    }
    for (channel, slot) in out.iter_mut().enumerate() {
        let mut sum = 0f32;
        for texel in footprint {
            sum += pow22[usize::from(texel[channel])];
        }
        *slot = gamma_mean(sum);
    }
    out
}

/// One 2x2 -> 1x1 downsample step in vanilla's kernel.
///
/// Both source dimensions are even at every level of a chain
/// ([`mip_chain_vanilla`] only accepts a depth the image's trailing zeros
/// allow, so an odd axis supports no level at all), which is the same
/// precondition vanilla's generator has: it reads its four texels through
/// `NativeImage.getPixelRGBA`, which throws outside the image instead of
/// clamping.
fn mip_half_vanilla(
    src_w: u32,
    src_h: u32,
    src: &[u8],
    pow22: &[f32; 256],
    alpha_blend: bool,
) -> (u32, u32, Vec<u8>) {
    debug_assert!(
        src_w.is_multiple_of(2) && src_h.is_multiple_of(2),
        "a mip source level must be even"
    );
    let dst_w = src_w / 2;
    let dst_h = src_h / 2;
    let texel = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * src_w + x) * 4) as usize;
        [src[i], src[i + 1], src[i + 2], src[i + 3]]
    };
    let mut dst = vec![0u8; dst_w as usize * dst_h as usize * 4];
    for dy in 0..dst_h {
        for dx in 0..dst_w {
            let (x, y) = (dx * 2, dy * 2);
            let footprint = [
                texel(x, y),
                texel(x + 1, y),
                texel(x, y + 1),
                texel(x + 1, y + 1),
            ];
            let out = ((dy * dst_w + dx) * 4) as usize;
            dst[out..out + 4].copy_from_slice(&blend_mip_texel(footprint, pow22, alpha_blend));
        }
    }
    (dst_w, dst_h, dst)
}

/// One image's own mip chain: vanilla `SpriteContents.increaseMipLevel` →
/// `MipmapGenerator.generateMipLevels` (`gqa.a(NativeImage[], int)`), which is
/// what every `SpriteContents.byMipLevel` holds. `levels` downsampled levels
/// come back below `width x height` (level 1 is half resolution; the base
/// image itself is not returned): level k halves level k-1, and the blend
/// branch is chosen once from the **base** image's `hasTransparentPixel`, then
/// reused for every level.
///
/// This is the kernel half of the pair — one image, no neighbours. The atlas
/// half is [`build_mipmaps_vanilla`], and vanilla's atlas is a composite of
/// these chains, never a filter across them. Vanilla's precondition carries
/// over unchanged: every source dimension must be even at every step, because
/// the generator reads its four texels through `NativeImage.getPixelRGBA`,
/// which throws outside the image instead of clamping.
///
/// Fails closed with [`AtlasError::MalformedAtlas`] when `rgba` is not
/// `width * height * 4` bytes, and [`AtlasError::TooManyMipLevels`] when a
/// dimension would shrink below 1 texel — an odd dimension supports no level
/// at all, which is why a mip-aligned [`PackedAtlas`] cell is always even.
pub fn mip_chain_vanilla(
    width: u32,
    height: u32,
    rgba: &[u8],
    levels: u32,
) -> Result<Vec<AtlasMip>, AtlasError> {
    validate_mip_chain(width, height, rgba.len(), levels)?;
    let pow22 = pow22_table();
    // `bl` in the jar is read once from `images[0]` — this image's base — and
    // reused for every level of this image only, which is the scope a
    // per-`SpriteContents` chain gives it.
    let alpha_blend = has_transparent_pixel(rgba);
    Ok(chain_levels(
        width,
        height,
        rgba,
        levels,
        alpha_blend,
        &pow22,
    ))
}

/// The two fail-closed gates [`mip_chain_vanilla`] applies before any texel is
/// read, split out so an atlas cell can be checked against its *declared* size
/// while its pixels come from a reused scratch buffer.
fn validate_mip_chain(width: u32, height: u32, len: usize, levels: u32) -> Result<(), AtlasError> {
    let expected = u128::from(width) * u128::from(height) * 4;
    if width == 0 || height == 0 || len as u128 != expected {
        return Err(AtlasError::MalformedAtlas {
            expected: u64::try_from(expected).unwrap_or(u64::MAX),
            actual: len,
        });
    }
    let max = width.trailing_zeros().min(height.trailing_zeros());
    if levels > max {
        return Err(AtlasError::TooManyMipLevels {
            requested: levels,
            max,
        });
    }
    Ok(())
}

/// Vanilla `SpriteContents.hasTransparentPixel`: `true` when any texel is
/// fully transparent, which is what selects `MipmapGenerator`'s alpha-aware
/// blend branch for a whole chain.
fn has_transparent_pixel(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 0)
}

/// Downsamples one already-validated image into its chain. `alpha_blend` is
/// [`has_transparent_pixel`] of the **base** image, decided once and reused for
/// every level; [`mip_chain_vanilla`] is the validating public entry point and
/// the atlas path resolves it from the fused crop instead.
fn chain_levels(
    width: u32,
    height: u32,
    rgba: &[u8],
    levels: u32,
    alpha_blend: bool,
    pow22: &[f32; 256],
) -> Vec<AtlasMip> {
    let mut mips: Vec<AtlasMip> = Vec::with_capacity(levels as usize);
    for level in 1..=levels {
        let (src_w, src_h, src) = if level == 1 {
            (width, height, rgba)
        } else {
            let prev = &mips[(level - 2) as usize];
            (prev.width, prev.height, prev.rgba.as_slice())
        };
        let (level_w, level_h, level_rgba) =
            mip_half_vanilla(src_w, src_h, src, pow22, alpha_blend);
        mips.push(AtlasMip {
            level,
            width: level_w,
            height: level_h,
            rgba: level_rgba,
        });
    }
    mips
}

/// Validates an atlas's pixel buffer and the requested mip depth for
/// [`build_mipmaps_vanilla`].
fn validate_mip_request(atlas: &PackedAtlas, levels: u32) -> Result<(), AtlasError> {
    // u128 math: `PackedAtlas` fields are public, so a hand-built atlas may
    // carry dimensions whose byte count overflows u64; the comparison must
    // never wrap or panic.
    let expected = u128::from(atlas.width) * u128::from(atlas.height) * 4;
    if atlas.width == 0 || atlas.height == 0 || atlas.rgba.len() as u128 != expected {
        return Err(AtlasError::MalformedAtlas {
            expected: u64::try_from(expected).unwrap_or(u64::MAX),
            actual: atlas.rgba.len(),
        });
    }
    let max = atlas.max_mip_levels();
    if levels > max {
        return Err(AtlasError::TooManyMipLevels {
            requested: levels,
            max,
        });
    }
    Ok(())
}

/// Builds the atlas mip chain the way vanilla's `TextureAtlas` gets one: each
/// packed sprite's [`mip_cell`](PackedAtlas::mip_cell) is cropped out of the
/// base image, [`mip_chain_vanilla`] builds that cell's chain on its own, and
/// level `L` of the atlas is every cell's level-`L` chain written at
/// `(x >> L, y >> L)`.
///
/// The bleed this closes is a *packing* defect: a whole-atlas filter hands one
/// `pow22` footprint two different sprites whenever the footprint sits on a
/// border, and truncates a sprite packed at an odd offset in `x >> L`. Mip
/// alignment ([`AtlasBuilder::set_mip_levels`]) is what removes both, so with
/// aligned cells a single chain over the atlas would already agree with this
/// composite — level `L` only ever reads level `L-1` texels from the same
/// cell, and `SpriteContents.byMipLevel`'s per-sprite `hasTransparentPixel`
/// flag cannot change a footprint that is entirely inside one sprite.
///
/// The composite is still the form that ships, for two reasons. It is what the
/// jar does (`SpriteContents` owns a chain; `TextureAtlas` is a composite of
/// uploads at `x >> L`, `y >> L`), and it makes the guarantee a property of
/// this function rather than of the packer's arithmetic: a `PackedAtlas`
/// whose cells are not on the slot grid — hand-built, or a future tighter
/// packer — fails closed instead of quietly averaging two sprites. The region
/// outside the cells stays `(0, 0, 0, 0)`, as it does in vanilla's atlas
/// (`SpriteContents.upload` writes `width >> L` texels and nothing else).
///
/// Fails closed with [`AtlasError::MalformedAtlas`] on a hand-damaged atlas
/// and [`AtlasError::TooManyMipLevels`] for a depth the atlas cannot carry.
pub fn build_mipmaps_vanilla(
    atlas: &PackedAtlas,
    levels: u32,
) -> Result<Vec<AtlasMip>, AtlasError> {
    validate_mip_request(atlas, levels)?;
    // Per-cell chains first, one per sprite: the set vanilla keeps in
    // `SpriteContents.byMipLevel`. `placements` is a `BTreeMap`, so the cell
    // order — and with it every chain and the composite below — is stable.
    let align = 1u32 << atlas.mip_levels.min(MAX_MIP_LEVELS);
    let cells: Vec<SpriteMipCell> = atlas
        .placements
        .values()
        .map(|placement| {
            let cell = PackedAtlas::mip_cell_of(placement, atlas.padding, atlas.mip_levels);
            debug_assert!(
                atlas.mip_levels == 0
                    || (cell.x.is_multiple_of(align)
                        && cell.y.is_multiple_of(align)
                        && cell.width.is_multiple_of(align)
                        && cell.height.is_multiple_of(align)),
                "cell {cell:?} is off the {align}-texel slot grid"
            );
            cell
        })
        .collect();
    let chains = build_sprite_chains(atlas, &cells, levels)?;
    let mut mips: Vec<AtlasMip> = Vec::with_capacity(levels as usize);
    for level in 1..=levels {
        let width = atlas.width >> level;
        let height = atlas.height >> level;
        let mut rgba = vec![0u8; width as usize * height as usize * 4];
        for (cell_x, cell_y, chain) in &chains {
            let mip = &chain[(level - 1) as usize];
            // `x >> L`, not a scaled float: the chain itself was halved `L`
            // times, and the aligned cell origin makes the shift exact.
            let dst_x = cell_x >> level;
            let dst_y = cell_y >> level;
            let copy_w = mip.width.min(width.saturating_sub(dst_x)) as usize;
            let copy_h = mip.height.min(height.saturating_sub(dst_y)) as usize;
            if copy_w == 0 || copy_h == 0 {
                continue;
            }
            for row in 0..copy_h {
                let src = row * mip.width as usize * 4;
                let dst = ((dst_y as usize + row) * width as usize + dst_x as usize) * 4;
                rgba[dst..dst + copy_w * 4].copy_from_slice(&mip.rgba[src..src + copy_w * 4]);
            }
        }
        mips.push(AtlasMip {
            level,
            width,
            height,
            rgba,
        });
    }
    Ok(mips)
}

/// One sprite's own chain plus the cell origin it composites at.
type SpriteMipChain = (u32, u32, Vec<AtlasMip>);

/// Below this many sprites an atlas builds its chains on the calling thread:
/// a small atlas has too little work to pay for a thread spawn, and unit-test
/// atlases never take the threaded path at all.
const MIP_PARALLEL_MIN_SPRITES: usize = 16;

/// Upper bound on mip workers. The kernel is memory-bound (each level is a
/// quarter of the level above), so more workers than this stop paying for
/// their own scheduling.
const MIP_PARALLEL_MAX_WORKERS: usize = 8;

/// Worker count for one atlas build: `available_parallelism` clamped to
/// [`MIP_PARALLEL_MAX_WORKERS`] and to the sprite count, and `1` — the
/// sequential path — below [`MIP_PARALLEL_MIN_SPRITES`].
fn mip_worker_count(sprites: usize) -> usize {
    if sprites < MIP_PARALLEL_MIN_SPRITES {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(MIP_PARALLEL_MAX_WORKERS)
        .min(sprites)
        .max(1)
}

/// One cell's crop + chain, with the crop landing in a reused `scratch`
/// buffer instead of a fresh `Vec` per sprite.
///
/// The chain is requested for the cell's **declared** size, not for the crop
/// that `crop_rgba_into` clamped to the image: a hand-built cell that runs off
/// the atlas edge therefore still fails closed with
/// [`AtlasError::MalformedAtlas`] exactly as it did when the crop and the
/// chain were two calls.
fn mip_chain_for_cell(
    atlas: &PackedAtlas,
    cell: SpriteMipCell,
    levels: u32,
    pow22: &[f32; 256],
    scratch: &mut Vec<u8>,
) -> Result<SpriteMipChain, AtlasError> {
    let alpha_blend = crop_rgba_into(
        atlas.width,
        atlas.height,
        &atlas.rgba,
        cell.x,
        cell.y,
        cell.width,
        cell.height,
        scratch,
    );
    validate_mip_chain(cell.width, cell.height, scratch.len(), levels)?;
    Ok((
        cell.x,
        cell.y,
        chain_levels(
            cell.width,
            cell.height,
            scratch.as_slice(),
            levels,
            alpha_blend,
            pow22,
        ),
    ))
}

/// Every cell's own mip chain, in `cells` order.
///
/// A chain is strictly independent — `MipmapGenerator.generateMipLevels` reads
/// one image and `SpriteContents.byMipLevel` never sees a neighbour — so this
/// is pure fan-out with no cross-sprite state, and the split is invisible in
/// the result. Above [`MIP_PARALLEL_MIN_SPRITES`] sprites the cells are cut
/// into contiguous chunks, one per worker, and each worker reuses a single
/// crop scratch buffer across its chunk. Chunks stay contiguous and are
/// consumed in order, so the first error a caller sees is the one the
/// sequential path would have hit first, and every chain lands at its own
/// index: the threaded result is the sequential result, byte for byte.
fn build_sprite_chains(
    atlas: &PackedAtlas,
    cells: &[SpriteMipCell],
    levels: u32,
) -> Result<Vec<SpriteMipChain>, AtlasError> {
    // One table for the whole build: vanilla's `POW22` is a static
    // initializer, so no worker recomputes it.
    let pow22 = pow22_table();
    let table = &pow22;
    let workers = mip_worker_count(cells.len());
    let mut chains: Vec<SpriteMipChain> = Vec::with_capacity(cells.len());
    if workers <= 1 {
        let mut scratch = Vec::new();
        for &cell in cells {
            chains.push(mip_chain_for_cell(
                atlas,
                cell,
                levels,
                table,
                &mut scratch,
            )?);
        }
        return Ok(chains);
    }
    let chunk_len = cells.len().div_ceil(workers);
    let mut results: Vec<Result<Vec<SpriteMipChain>, AtlasError>> = Vec::with_capacity(workers);
    std::thread::scope(|scope| {
        let handles: Vec<_> = cells
            .chunks(chunk_len)
            .map(|slice| {
                scope.spawn(move || -> Result<Vec<SpriteMipChain>, AtlasError> {
                    let mut scratch = Vec::new();
                    let mut out = Vec::with_capacity(slice.len());
                    for &cell in slice {
                        out.push(mip_chain_for_cell(
                            atlas,
                            cell,
                            levels,
                            table,
                            &mut scratch,
                        )?);
                    }
                    Ok(out)
                })
            })
            .collect();
        for handle in handles {
            // A worker can only panic on a broken `debug_assert` over a
            // hand-built atlas; surface it to the caller rather than
            // swallowing it into a partial chain list.
            match handle.join() {
                Ok(result) => results.push(result),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    for chunk in results {
        chains.extend(chunk?);
    }
    Ok(chains)
}

// ---------------------------------------------------------------------------
// `.mcmeta` animation tables
// ---------------------------------------------------------------------------

/// One entry of a [`SpriteAnimation`] playback table: which frame slot to
/// sample and for how long. This is the resolved form of a `.mcmeta`
/// `frames` entry — an integer frame index plus its `time` in ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimFrame {
    /// Frame slot to sample: `index % row_size` is the grid column,
    /// `index / row_size` the row (0-based, must be `< frame_slots`).
    pub index: u32,
    /// How many ticks this step stays active. Must be >= 1.
    pub ticks: u32,
}

/// A resolved `.mcmeta` animation: a sprite image holding a grid of
/// `frame_w x frame_h` cells plus a playback table of [`AnimFrame`]s. See
/// [`SpriteAnimation::active_frame_at_tick`] for the per-tick query contract.
///
/// Vanilla `SpriteContents` lays the frames out row-major over the whole
/// image (`index % frameRowSize`, `index / frameRowSize`), so a vertical
/// strip (`row_size == 1`), a horizontal strip and a multi-row sheet are all
/// legal. Shipped examples of the three shapes: `block/water_still` (16x512,
/// 32 cells in one column), `entity/conduit/wind` (64x704, 22 cells of
/// 64x32 in one column) and `gui/sprites/realm_status/expires_soon` (10x56,
/// 2 cells of 10x28).
///
/// Two ways to consume a table, mirroring vanilla's own split:
///
/// * an atlas that keeps the whole sheet (particles, GUI sprites, entity)
///   narrows its UV rect with [`frame_window`](Self::frame_window) or
///   [`slot_rect_in`](Self::slot_rect_in), and
/// * an atlas that re-uploads the active frame's pixels (the block atlas,
///   vanilla `SpriteContents.upload`) samples the fixed
///   [`uploaded_window`](Self::uploaded_window) cell and writes the pixels
///   with [`frame_upload_rects`](Self::frame_upload_rects).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpriteAnimation {
    /// Frame cell width in texels.
    frame_w: u32,
    /// Frame cell height in texels.
    frame_h: u32,
    /// Sprite image width in texels; a positive multiple of `frame_w`.
    sprite_w: u32,
    /// Sprite image height in texels; a positive multiple of `frame_h`.
    sprite_h: u32,
    /// Cells per row (`sprite_w / frame_w`, vanilla `frameRowSize`).
    row_size: u32,
    /// Total frame cells (`row_size * sprite_h / frame_h`).
    frame_slots: u32,
    /// Playback table: which slot each step samples and its duration.
    frames: Vec<AnimFrame>,
    /// Whether consecutive frames blend smoothly (`interpolate: true`).
    interpolate: bool,
    /// Sum of all frame durations; the animation loops every this many
    /// ticks.
    total_ticks: u64,
}

/// One mip level's sub-rect of an animated frame re-upload: where the frame
/// cell's pixels are read from, and where they land in the atlas.
///
/// `src_*` is relative to the sprite's own image at `level` (what
/// [`SpritePixelLevels`] holds); `dst_*` is absolute in the atlas at
/// `level`. See [`SpriteAnimation::frame_upload_rects`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameUploadRect {
    /// Mip level (`0` is the atlas base image).
    pub level: u32,
    /// Destination left edge in level-`level` atlas texels.
    pub dst_x: u32,
    /// Destination top edge in level-`level` atlas texels.
    pub dst_y: u32,
    /// Source left edge in level-`level` sprite texels.
    pub src_x: u32,
    /// Source top edge in level-`level` sprite texels.
    pub src_y: u32,
    /// Copy width in level-`level` texels (always >= 1).
    pub width: u32,
    /// Copy height in level-`level` texels (always >= 1).
    pub height: u32,
}

/// Validates the frame grid shared by both constructors and returns
/// `(row_size, frame_slots)`. Vanilla requires the image to be a whole
/// number of cells in both axes (`Mth.isMultipleOf`) and substitutes the
/// missing texture otherwise, so a bad grid is a hard error here too.
fn frame_grid(
    sprite_w: u32,
    sprite_h: u32,
    frame_w: u32,
    frame_h: u32,
) -> Result<(u32, u32), AnimationError> {
    if frame_w == 0 || frame_h == 0 {
        return Err(AnimationError::ZeroFrameSize);
    }
    if sprite_w == 0
        || sprite_h == 0
        || !sprite_w.is_multiple_of(frame_w)
        || !sprite_h.is_multiple_of(frame_h)
    {
        return Err(AnimationError::InvalidFrameGrid {
            frame_w,
            frame_h,
            sprite_w,
            sprite_h,
        });
    }
    let row_size = sprite_w / frame_w;
    let frame_slots = row_size.saturating_mul(sprite_h / frame_h);
    if frame_slots as usize > MAX_ANIMATION_FRAMES {
        return Err(AnimationError::TooManyFrames(frame_slots as usize));
    }
    Ok((row_size, frame_slots))
}

impl SpriteAnimation {
    /// Vanilla `AnimationMetadataSection.getFrameSize(w, h)`: an explicit
    /// `width`/`height` pair wins, a single declared axis keeps the sprite's
    /// other axis, and an undeclared pair is the square `min(w, h)`.
    pub fn resolve_frame_size(
        sprite_w: u32,
        sprite_h: u32,
        width: Option<u32>,
        height: Option<u32>,
    ) -> (u32, u32) {
        match (width, height) {
            (Some(width), Some(height)) => (width, height),
            (Some(width), None) => (width, sprite_h),
            (None, Some(height)) => (sprite_w, height),
            (None, None) => {
                let edge = sprite_w.min(sprite_h);
                (edge, edge)
            }
        }
    }

    /// The default `.mcmeta` table, i.e. a section with no `frames` array:
    /// every frame cell in grid order, each shown for `frametime` ticks.
    /// `frame_w`/`frame_h` come from
    /// [`resolve_frame_size`](Self::resolve_frame_size).
    pub fn grid(
        sprite_w: u32,
        sprite_h: u32,
        frame_w: u32,
        frame_h: u32,
        frametime: u32,
        interpolate: bool,
    ) -> Result<Self, AnimationError> {
        let grid = frame_grid(sprite_w, sprite_h, frame_w, frame_h)?;
        if frametime == 0 {
            return Err(AnimationError::ZeroFrameDuration { position: 0 });
        }
        // Build the implicit table only after the slot count is known to be
        // inside the frame cap, so a hostile strip height cannot allocate
        // first and fail later.
        let frames = (0..grid.1)
            .map(|index| AnimFrame {
                index,
                ticks: frametime,
            })
            .collect();
        Self::from_parts((sprite_w, sprite_h, frame_w, frame_h), grid, frames, interpolate)
    }

    /// Square-cell shorthand for [`grid`](Self::grid): the undeclared
    /// `min(w, h)` frame size most vanilla block sprites use.
    pub fn strip(
        sprite_w: u32,
        sprite_h: u32,
        frametime: u32,
        interpolate: bool,
    ) -> Result<Self, AnimationError> {
        let (frame_w, frame_h) = Self::resolve_frame_size(sprite_w, sprite_h, None, None);
        Self::grid(sprite_w, sprite_h, frame_w, frame_h, frametime, interpolate)
    }

    /// The table vanilla builds when a sprite ships **no** `.mcmeta` at all.
    /// `SpriteResourceLoader.loadSprite` passes
    /// `AnimationMetadataSection.EMPTY` (`frametime` 1, no `frames`) into
    /// `SpriteContents`, which calls `createAnimatedTexture` regardless, so
    /// any image its `min(w, h)` cell tiles more than once animates at 1
    /// tick per frame. `None` when the image is a single cell (or is not a
    /// whole number of cells, which vanilla treats as the missing texture).
    pub fn implicit(sprite_w: u32, sprite_h: u32) -> Option<Self> {
        let animation = Self::strip(sprite_w, sprite_h, 1, false).ok()?;
        (animation.frame_slots > 1).then_some(animation)
    }

    /// A custom `.mcmeta` `frames` table: explicit frame slots with
    /// per-frame tick durations (vanilla `{"index": n, "time": t}` entries;
    /// plain integer entries become `time = frametime`, which callers
    /// resolve before calling this).
    pub fn with_frames(
        sprite_w: u32,
        sprite_h: u32,
        frame_w: u32,
        frame_h: u32,
        frames: Vec<AnimFrame>,
        interpolate: bool,
    ) -> Result<Self, AnimationError> {
        let grid = frame_grid(sprite_w, sprite_h, frame_w, frame_h)?;
        Self::from_parts((sprite_w, sprite_h, frame_w, frame_h), grid, frames, interpolate)
    }

    fn from_parts(
        geometry: (u32, u32, u32, u32),
        grid: (u32, u32),
        frames: Vec<AnimFrame>,
        interpolate: bool,
    ) -> Result<Self, AnimationError> {
        let (sprite_w, sprite_h, frame_w, frame_h) = geometry;
        let (row_size, frame_slots) = grid;
        // Both constructors share this one fail-closed validation path.
        Self::validate_table(&frames, frame_slots)?;
        let total_ticks = frames.iter().map(|frame| u64::from(frame.ticks)).sum();
        Ok(Self {
            frame_w,
            frame_h,
            sprite_w,
            sprite_h,
            row_size,
            frame_slots,
            frames,
            interpolate,
            total_ticks,
        })
    }

    fn validate_table(frames: &[AnimFrame], frame_slots: u32) -> Result<(), AnimationError> {
        if frames.is_empty() {
            return Err(AnimationError::EmptyFrameTable);
        }
        if frames.len() > MAX_ANIMATION_FRAMES {
            return Err(AnimationError::TooManyFrames(frames.len()));
        }
        for (position, frame) in frames.iter().enumerate() {
            if frame.ticks == 0 {
                return Err(AnimationError::ZeroFrameDuration { position });
            }
            if frame.index >= frame_slots {
                return Err(AnimationError::FrameIndexOutOfRange {
                    position,
                    index: frame.index,
                    frame_slots,
                });
            }
        }
        Ok(())
    }

    /// Frame cell edge in texels (width).
    pub fn frame_width(&self) -> u32 {
        self.frame_w
    }

    /// Frame cell edge in texels (height).
    pub fn frame_height(&self) -> u32 {
        self.frame_h
    }

    /// Sprite image width in texels.
    pub fn sprite_width(&self) -> u32 {
        self.sprite_w
    }

    /// Sprite image height in texels.
    pub fn sprite_height(&self) -> u32 {
        self.sprite_h
    }

    /// Cells per row in the frame grid.
    pub fn row_size(&self) -> u32 {
        self.row_size
    }

    /// Total frame cells the image holds.
    pub fn frame_slots(&self) -> u32 {
        self.frame_slots
    }

    /// The playback table: frame slot + duration per step.
    pub fn frames(&self) -> &[AnimFrame] {
        &self.frames
    }

    /// Whether consecutive frames blend (`interpolate: true`).
    pub fn interpolate(&self) -> bool {
        self.interpolate
    }

    /// Playback steps in the loop.
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Loop length in ticks.
    pub fn total_ticks(&self) -> u64 {
        self.total_ticks
    }

    /// `(column, row)` of `slot` in the frame grid; `None` past the last
    /// cell.
    pub fn slot_cell(&self, slot: u32) -> Option<(u32, u32)> {
        if slot >= self.frame_slots {
            return None;
        }
        Some((slot % self.row_size, slot / self.row_size))
    }

    /// Normalized `[u0, v0, u1, v1]` rect of `slot` inside the sprite image,
    /// frames laid out row-major. `None` for an out-of-range slot.
    pub fn slot_rect(&self, slot: u32) -> Option<[f32; 4]> {
        let (column, row) = self.slot_cell(slot)?;
        let sprite_w = self.sprite_w as f32;
        let sprite_h = self.sprite_h as f32;
        let frame_w = self.frame_w as f32;
        let frame_h = self.frame_h as f32;
        Some([
            column as f32 * frame_w / sprite_w,
            row as f32 * frame_h / sprite_h,
            (column + 1) as f32 * frame_w / sprite_w,
            (row + 1) as f32 * frame_h / sprite_h,
        ])
    }

    /// `[u0, v0, u1, v1]` window of `slot` inside `rect`, the sprite's
    /// whole-image rect in some atlas. This is the sprite-sheet consumers'
    /// entry point: vanilla's `TextureAtlasSprite` only ever exposes one
    /// frame, so an atlas that keeps the whole sheet has to narrow the rect
    /// itself.
    pub fn slot_rect_in(&self, rect: [f32; 4], slot: u32) -> Option<[f32; 4]> {
        let local = self.slot_rect(slot)?;
        let [u0, v0, u1, v1] = rect;
        Some([
            u0 + (u1 - u0) * local[0],
            v0 + (v1 - v0) * local[1],
            u0 + (u1 - u0) * local[2],
            v0 + (v1 - v0) * local[3],
        ])
    }

    /// The `(u0, v0, u_scale, v_scale)` window of `slot` inside `tile`, the
    /// packed sprite's whole-image [`AtlasTileRect`]. Same contract as
    /// [`slot_rect_in`](Self::slot_rect_in) in the shader-friendly form.
    pub fn frame_window(&self, tile: &AtlasTileRect, slot: u32) -> Option<[f32; 4]> {
        let local = self.slot_rect(slot)?;
        Some([
            tile.u0 + tile.u_scale * local[0],
            tile.v0 + tile.v_scale * local[1],
            tile.u_scale * (local[2] - local[0]),
            tile.v_scale * (local[3] - local[1]),
        ])
    }

    /// The fixed window a pixel-re-uploading consumer samples: the tile's
    /// top-left frame cell, where [`frame_upload_rects`](Self::frame_upload_rects)
    /// writes the active frame. Constant across ticks, unlike
    /// [`frame_window`](Self::frame_window) — the pixels move, not the UVs,
    /// which is exactly what vanilla `TextureAtlasSprite` does.
    pub fn uploaded_window(&self, tile: &AtlasTileRect) -> [f32; 4] {
        [
            tile.u0,
            tile.v0,
            tile.u_scale * self.frame_w as f32 / self.sprite_w as f32,
            tile.v_scale * self.frame_h as f32 / self.sprite_h as f32,
        ]
    }

    /// The sub-rects vanilla `SpriteContents.upload` copies for `slot`: one
    /// per mip level `0..=mip_levels`, `(x >> L, y >> L, w >> L, h >> L)`.
    ///
    /// `origin` is the sprite's level-0 origin in the atlas. `dst_*` is that
    /// origin shifted down, because the re-uploading consumer keeps the
    /// active frame in the sprite's *top-left* cell; `src_*` is the cell's
    /// origin inside the sprite's own image, so a consumer holding
    /// [`SpritePixelLevels`] copies straight out of it. Extents are clamped
    /// to at least one texel, which is what keeps a 16-texel frame's last
    /// mip levels addressable.
    pub fn frame_upload_rects(
        &self,
        origin: (u32, u32),
        slot: u32,
        mip_levels: u32,
    ) -> Vec<FrameUploadRect> {
        debug_assert!(mip_levels < 32, "mip level count must fit a u32 shift");
        let Some((column, row)) = self.slot_cell(slot) else {
            return Vec::new();
        };
        let (x, y) = origin;
        let shift = |value: u32, level: u32| if level >= 32 { 0 } else { value >> level };
        (0..=mip_levels.min(31))
            .map(|level| {
                let level_w = shift(self.sprite_w, level).max(1);
                let level_h = shift(self.sprite_h, level).max(1);
                let src_x = shift(column * self.frame_w, level).min(level_w - 1);
                let src_y = shift(row * self.frame_h, level).min(level_h - 1);
                FrameUploadRect {
                    level,
                    dst_x: shift(x, level),
                    dst_y: shift(y, level),
                    src_x,
                    src_y,
                    width: shift(self.frame_w, level)
                        .max(1)
                        .min(level_w.saturating_sub(src_x).max(1)),
                    height: shift(self.frame_h, level)
                        .max(1)
                        .min(level_h.saturating_sub(src_y).max(1)),
                }
            })
            .collect()
    }

    /// Resolves `tick` (wrapping every [`total_ticks`](Self::total_ticks))
    /// to `(current, next, blend_alpha)`:
    ///
    /// * `current`/`next` are indices into [`frames`](Self::frames); the
    ///   frame slot each samples is `frames[i].index`.
    /// * `next` is the cyclic successor, so interpolated loops blend the
    ///   last frame back into the first.
    /// * `blend_alpha` is the fraction of the current frame's duration
    ///   already elapsed, in `[0, 1)`. It is always `0.0` when the
    ///   animation was built without `interpolate`.
    ///
    /// The function is a pure function of `tick`: identical ticks always
    /// produce identical results.
    pub fn active_frame_at_tick(&self, tick: u64) -> (usize, usize, f32) {
        let t = tick % self.total_ticks;
        let mut elapsed_base = 0u64;
        for (i, frame) in self.frames.iter().enumerate() {
            let duration = u64::from(frame.ticks);
            if t < elapsed_base + duration {
                let next = (i + 1) % self.frames.len();
                let alpha = if self.interpolate {
                    ((t - elapsed_base) as f64 / duration as f64) as f32
                } else {
                    0.0
                };
                return (i, next, alpha);
            }
            elapsed_base += duration;
        }
        // Unreachable: `t < total_ticks` by construction and the durations
        // sum to `total_ticks`. Return the last frame rather than panicking.
        let last = self.frames.len() - 1;
        (last, 0, 0.0)
    }

    /// The frame-pixel upload key at `tick`: `(current slot, next slot,
    /// blend in 1/256)`.
    ///
    /// Two ticks with the same key need no second upload, which is what
    /// makes a `time = n` frame cost one texture write instead of `n`;
    /// vanilla `Ticker.tickAndUpload` reaches the same result by comparing
    /// the previous and next slot before calling `uploadFrame`. The blend
    /// quantisation matches [`blend_frame_pixels`].
    pub fn upload_key_at(&self, tick: u64) -> (u32, u32, u32) {
        let (current, next, blend) = self.active_frame_at_tick(tick);
        (
            self.frames[current].index,
            self.frames[next].index,
            blend_weight(blend),
        )
    }
}

/// `blend` as a 1/256 weight on the next frame, the quantisation
/// [`blend_frame_pixels`] mixes with.
fn blend_weight(blend: f32) -> u32 {
    if !blend.is_finite() {
        return 0;
    }
    (blend.clamp(0.0, 1.0) * 256.0).round() as u32
}

/// One sprite's pixels at one mip level — vanilla
/// `SpriteContents.byMipLevel[level]` for a single level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpriteLevelPixels {
    /// Mip level (`0` is the sprite's decoded image).
    pub level: u32,
    /// Level width in texels.
    pub width: u32,
    /// Level height in texels.
    pub height: u32,
    /// Row-major RGBA8 texels, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// One sprite's pixels across the atlas mip chain, copied out of a
/// [`PackedAtlas`] so an animated sprite can re-upload its frames without
/// the whole atlas staying RAM-resident. Vanilla keeps the same per-sprite
/// shape in `SpriteContents.byMipLevel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpritePixelLevels {
    /// Level-0 sprite left edge in atlas texels.
    pub x: u32,
    /// Level-0 sprite top edge in atlas texels.
    pub y: u32,
    /// Level-0 sprite width in texels.
    pub width: u32,
    /// Level-0 sprite height in texels.
    pub height: u32,
    /// Level 0 first, then one entry per atlas mip level, in level order.
    pub levels: Vec<SpriteLevelPixels>,
}

impl SpritePixelLevels {
    /// The pixels of `level`; `None` past the end of the chain.
    pub fn level(&self, level: u32) -> Option<&SpriteLevelPixels> {
        self.levels.get(level as usize)
    }

    /// Copies `rect`'s source window out of this sprite: the frame cell's
    /// pixels at `rect.level`, ready to be written at `rect.dst_x/dst_y`.
    /// `None` when `rect.level` is past the chain or the window does not fit
    /// inside the level (which a mismatched `.mcmeta` can produce).
    pub fn frame_pixels(&self, rect: &FrameUploadRect) -> Option<Vec<u8>> {
        let level = self.level(rect.level)?;
        let stride = level.width as usize * 4;
        let row_bytes = rect.width as usize * 4;
        let start_x = rect.src_x as usize * 4;
        let start_y = rect.src_y as usize;
        if start_y + rect.height as usize > level.height as usize
            || start_x + row_bytes > stride
            || level.rgba.len() < stride * level.height as usize
        {
            return None;
        }
        let mut out = Vec::with_capacity(row_bytes * rect.height as usize);
        for row in 0..rect.height as usize {
            let start = (start_y + row) * stride + start_x;
            out.extend_from_slice(&level.rgba[start..start + row_bytes]);
        }
        Some(out)
    }
}

/// Copies `name`'s pixels out of `atlas` and its mip chain: level 0 from
/// `atlas.rgba`, then one crop per [`AtlasMip`] at `(x >> L, y >> L)`, which
/// is where [`build_mipmaps_vanilla`] composited this sprite's own level `L`
/// — so the result is vanilla `SpriteContents.byMipLevel` for this sprite.
/// `None` when the sprite is not packed.
pub fn extract_sprite_levels(
    atlas: &PackedAtlas,
    mips: &[AtlasMip],
    name: &str,
) -> Option<SpritePixelLevels> {
    let placement = atlas.placement(name)?;
    let mut levels = Vec::with_capacity(mips.len() + 1);
    levels.push(SpriteLevelPixels {
        level: 0,
        width: placement.width,
        height: placement.height,
        rgba: crop_rgba(
            atlas.width,
            atlas.height,
            &atlas.rgba,
            placement.x,
            placement.y,
            placement.width,
            placement.height,
        ),
    });
    for mip in mips {
        let x = placement.x >> mip.level;
        let y = placement.y >> mip.level;
        let width = (placement.width >> mip.level).max(1);
        let height = (placement.height >> mip.level).max(1);
        levels.push(SpriteLevelPixels {
            level: mip.level,
            width: width.min(mip.width.max(1)),
            height: height.min(mip.height.max(1)),
            rgba: crop_rgba(mip.width, mip.height, &mip.rgba, x, y, width, height),
        });
    }
    Some(SpritePixelLevels {
        x: placement.x,
        y: placement.y,
        width: placement.width,
        height: placement.height,
        levels,
    })
}

/// Copies the `width x height` rect at `(x, y)` out of a row-major RGBA8
/// image, clamping both the origin and the extent to the image so a sprite
/// flush against the edge cannot slice out of bounds.
fn crop_rgba(
    image_w: u32,
    image_h: u32,
    rgba: &[u8],
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let mut out = Vec::new();
    crop_rgba_into(image_w, image_h, rgba, x, y, width, height, &mut out);
    out
}

/// [`crop_rgba`] into a caller-owned buffer, reporting vanilla
/// `SpriteContents.hasTransparentPixel` for the copied texels — the flag that
/// picks [`mip_chain_vanilla`]'s blend branch — so vanilla's crop and its
/// alpha scan cost one pass over the source rows instead of two.
///
/// `out` is cleared first and keeps its capacity, which is what lets a mip
/// worker crop every sprite in its chunk without a fresh `Vec` per sprite.
#[allow(clippy::too_many_arguments)]
fn crop_rgba_into(
    image_w: u32,
    image_h: u32,
    rgba: &[u8],
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    out: &mut Vec<u8>,
) -> bool {
    out.clear();
    if image_w == 0 || image_h == 0 || width == 0 || height == 0 {
        return false;
    }
    let width = width.min(image_w);
    let height = height.min(image_h);
    let x = x.min(image_w - width);
    let y = y.min(image_h - height);
    let row_bytes = width as usize * 4;
    out.reserve_exact(row_bytes * height as usize);
    let mut transparent = false;
    for row in 0..height {
        let start = (((y + row) * image_w + x) * 4) as usize;
        let row_pixels = &rgba[start..start + row_bytes];
        if !transparent {
            transparent = row_pixels.as_chunks::<4>().0.iter().any(|px| px[3] == 0);
        }
        out.extend_from_slice(row_pixels);
    }
    transparent
}

/// Vanilla `InterpolationData.uploadInterpolatedFrame`'s texel mix:
/// `out = cur * (1 - blend) + next * blend`, truncated like vanilla's
/// `(int)` cast and quantised to 1/256 so the result is bit-stable.
///
/// `blend` is the weight on `next` — the third element of
/// [`SpriteAnimation::active_frame_at_tick`] — so an `interpolate: true`
/// animation blends into its successor exactly as vanilla uploads it.
/// `out` is replaced; `cur`/`next` are read in lockstep, and a shorter
/// `next` leaves the tail of `cur` untouched (the two frames of one sprite
/// always match, so this only guards a caller bug).
pub fn blend_frame_pixels(cur: &[u8], next: &[u8], blend: f32, out: &mut Vec<u8>) {
    let weight = blend_weight(blend);
    out.clear();
    out.reserve(cur.len());
    for (index, &current) in cur.iter().enumerate() {
        let successor = next.get(index).copied().unwrap_or(current);
        let mixed = (u32::from(current) * (256 - weight) + u32::from(successor) * weight) >> 8;
        out.push(mixed as u8);
    }
}

// ---------------------------------------------------------------------------
// Baked-quad UV remapping + biome tint
// ---------------------------------------------------------------------------

/// Finds the atlas placement for a baked quad's texture id. Exact sprite
/// name first, then the path part of a `namespace:path` id (so a sprite
/// registered as `block/stone` still resolves a quad textured
/// `minecraft:block/stone`), then a `minecraft:`-prefixed guess for
/// namespace-less ids.
fn find_placement<'a>(atlas: &'a PackedAtlas, texture: &str) -> Option<&'a SpritePlacement> {
    if let Some(placement) = atlas.placement(texture) {
        return Some(placement);
    }
    // Only `minecraft:<path>` may fall back to a bare `<path>` sprite key;
    // foreign mod namespaces must never silently resolve to a Vanilla sprite.
    if let Some((ns, path)) = texture.split_once(':') {
        if ns == "minecraft" {
            if let Some(placement) = atlas.placement(path) {
                return Some(placement);
            }
        }
    }
    if !texture.contains(':') {
        return atlas.placement(&format!("minecraft:{texture}"));
    }
    None
}

fn remap_quad_uvs(
    atlas: &PackedAtlas,
    quad: &BakedModelQuad,
    half_texel_inset: bool,
) -> Result<[[f32; 2]; 4], AtlasError> {
    let placement = find_placement(atlas, &quad.texture)
        .ok_or_else(|| AtlasError::TextureNotInAtlas(quad.texture.to_string()))?;
    let mut rect = atlas.placement_uv_rect(placement);
    if half_texel_inset {
        // Pull each edge in by half a texel so bilinear samples land on
        // texel centres instead of straddling the sprite border.
        let w = atlas.width as f32;
        let h = atlas.height as f32;
        rect[0] = (placement.x as f32 + 0.5) / w;
        rect[1] = (placement.y as f32 + 0.5) / h;
        rect[2] = ((placement.x + placement.width) as f32 - 0.5) / w;
        rect[3] = ((placement.y + placement.height) as f32 - 0.5) / h;
    }
    let mut out = [[0.0f32; 2]; 4];
    for (i, uv) in quad.uv.iter().enumerate() {
        // Baked quads carry vanilla 0..16 texture units; normalise to
        // 0..1 before mapping into the sprite sub-rect. Values outside
        // 0..16 (Vanilla wrap UVs) pass through linearly, matching the
        // bake contract.
        let u = uv[0] / MODEL_UNITS_PER_BLOCK;
        let v = uv[1] / MODEL_UNITS_PER_BLOCK;
        out[i] = [
            rect[0] + u * (rect[2] - rect[0]),
            rect[1] + v * (rect[3] - rect[1]),
        ];
    }
    Ok(out)
}

/// Maps a [`BakedModelQuad`]'s UVs into the exact sub-rect its texture
/// occupies inside `atlas`. Quad UVs are vanilla `0..16` texture units
/// (see [`BakedModelQuad::uv`]); each vertex maps linearly onto the sprite
/// rect, so a full-sprite quad lands exactly on the rect corners.
///
/// Fails closed with [`AtlasError::TextureNotInAtlas`] when the quad's
/// texture id (or its namespace-stripped path) names no packed sprite.
/// For seam-safe sampling use [`remap_baked_quad_uvs_inset`].
pub fn remap_baked_quad_uvs(
    atlas: &PackedAtlas,
    quad: &BakedModelQuad,
) -> Result<[[f32; 2]; 4], AtlasError> {
    remap_quad_uvs(atlas, quad, false)
}

/// [`remap_baked_quad_uvs`] with a half-texel inset: the sprite rect is
/// shrunk by half a texel on every side first, so bilinear filtering at the
/// quad's UV extremes samples texel centres and cannot bleed neighbouring
/// atlas sprites through the seam.
pub fn remap_baked_quad_uvs_inset(
    atlas: &PackedAtlas,
    quad: &BakedModelQuad,
) -> Result<[[f32; 2]; 4], AtlasError> {
    remap_quad_uvs(atlas, quad, true)
}

/// Multiplies `rgba`'s RGB channels by `tint_rgb` (a biome colour such as
/// foliage or grass green) with round-to-nearest scaling, preserving alpha
/// exactly. `[255, 255, 255]` is the identity tint.
#[must_use]
pub fn apply_biome_tint(rgba: [u8; 4], tint_rgb: [u8; 3]) -> [u8; 4] {
    let mut out = rgba;
    for (channel, tint) in out.iter_mut().zip(tint_rgb.iter()) {
        *channel = ((u16::from(*channel) * u16::from(*tint) + 127) / 255) as u8;
    }
    out
}

#[cfg(test)]
mod mip_parallel_tests {
    use super::*;

    /// `MIP_PARALLEL_MIN_SPRITES + 8` even-sized sprites, above the threaded
    /// threshold: even indices are fully opaque, odd ones carry a fully
    /// transparent texel so one atlas covers both `MipmapGenerator` blend
    /// branches, and every alpha is distinct enough that a wrong branch shows
    /// up as a byte difference.
    fn mixed_sprite_atlas() -> PackedAtlas {
        let mut builder = AtlasBuilder::new();
        builder.set_mip_levels(2).expect("two mip levels are legal");
        builder.set_padding(0).expect("no padding is legal");
        for index in 0..(MIP_PARALLEL_MIN_SPRITES as u32 + 8) {
            let mut rgba = Vec::with_capacity(8 * 8 * 4);
            let red = (index * 9) as u8;
            let opaque_alpha = 255 - (index % 4) as u8 * 20;
            for y in 0..8u32 {
                for x in 0..8u32 {
                    let cutout = index % 2 == 1 && x == 0 && y == 0;
                    let alpha = if cutout { 0 } else { opaque_alpha };
                    rgba.extend_from_slice(&[red, 64, 96, alpha]);
                }
            }
            builder
                .add(format!("sprite_{index}"), 8, 8, rgba)
                .expect("8x8 cell fits the atlas limit");
        }
        builder.build().expect("mixed atlas packs")
    }

    /// The threaded path must be a pure fan-out: for a multi-sprite atlas with
    /// both opaque and cutout sprites, `build_mipmaps_vanilla` has to reproduce
    /// the composite of every cell's own single-threaded [`mip_chain_vanilla`]
    /// byte for byte, at every level.
    #[test]
    fn parallel_build_mipmaps_is_byte_identical_to_single_threaded_chains() {
        // Small atlases — every unit-test atlas below the threshold — build
        // in one pass and never spawn a worker thread.
        assert_eq!(mip_worker_count(MIP_PARALLEL_MIN_SPRITES - 1), 1);

        let atlas = mixed_sprite_atlas();
        let levels = atlas.max_mip_levels();
        assert_eq!(levels, 2, "the fixture carries a two-level chain");
        assert!(
            atlas.placements.len() >= MIP_PARALLEL_MIN_SPRITES,
            "the fixture must reach the threaded path on a multi-core host"
        );
        let parallel = build_mipmaps_vanilla(&atlas, levels).expect("atlas mip chain");

        // Reference: vanilla's `TextureAtlas` level `L` as the upload of every
        // sprite's own chain at `(x >> L, y >> L)`, each chain built one image
        // at a time.
        let mut expected: Vec<Vec<u8>> = (1..=levels)
            .map(|level| vec![0u8; ((atlas.width >> level) * (atlas.height >> level) * 4) as usize])
            .collect();
        let mut saw_opaque = false;
        let mut saw_cutout = false;
        for name in atlas.placements.keys() {
            let cell = atlas.mip_cell(name).expect("packed sprite owns a cell");
            let base = crop_rgba(
                atlas.width,
                atlas.height,
                &atlas.rgba,
                cell.x,
                cell.y,
                cell.width,
                cell.height,
            );
            if has_transparent_pixel(&base) {
                saw_cutout = true;
            } else {
                saw_opaque = true;
            }
            let chain = mip_chain_vanilla(cell.width, cell.height, &base, levels)
                .expect("an aligned cell supports the atlas depth");
            for mip in &chain {
                let level = mip.level;
                let width = atlas.width >> level;
                let height = atlas.height >> level;
                let dst_x = cell.x >> level;
                let dst_y = cell.y >> level;
                let copy_w = mip.width.min(width.saturating_sub(dst_x)) as usize * 4;
                let copy_h = mip.height.min(height.saturating_sub(dst_y)) as usize;
                assert!(copy_w > 0 && copy_h > 0, "cell fits level {level}");
                let rgba = &mut expected[(level - 1) as usize];
                for row in 0..copy_h {
                    let src = row * mip.width as usize * 4;
                    let dst = ((dst_y as usize + row) * width as usize + dst_x as usize) * 4;
                    rgba[dst..dst + copy_w].copy_from_slice(&mip.rgba[src..src + copy_w]);
                }
            }
        }
        assert!(
            saw_opaque && saw_cutout,
            "the fixture must exercise both blend branches"
        );

        assert_eq!(parallel.len(), levels as usize);
        for (offset, level) in parallel.iter().enumerate() {
            let level_index = offset as u32 + 1;
            assert_eq!(level.level, level_index);
            assert_eq!(
                (level.width, level.height),
                (atlas.width >> level_index, atlas.height >> level_index)
            );
            assert_eq!(
                level.rgba, expected[offset],
                "level {level_index} differs from the single-threaded composite"
            );
        }
    }
}
