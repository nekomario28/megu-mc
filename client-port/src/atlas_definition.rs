// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla `assets/<namespace>/atlases/*.json` sprite-source documents and
//! their resolver — the data-driven replacement for hand-maintained sprite
//! lists.
//!
//! Vanilla ships one atlas document per stitched texture set (`blocks`,
//! `armor_trims`, `gui`, `particles`, `paintings`, `beds`, `chests`,
//! `signs`, `shulker_boxes`, `banner_patterns`, `shield_patterns`,
//! `map_decorations`, `mob_effects`, `decorated_pot`). Each document's
//! `sources` list runs in order and contributes or removes sprite ids; the
//! five source kinds are:
//!
//! * `directory` — every `assets/<ns>/textures/<source>/**/*.png` member,
//!   sprite id `<ns>:<prefix><relative path>`.
//! * `single` — one `textures/<resource>.png` member under sprite id
//!   `sprite` (default: `resource`).
//! * `filter` — removes already-collected sprites whose id namespace/path
//!   fully matches the given regular expressions.
//! * `unstitch` — crops `regions` rectangles out of one source image. Region
//!   coordinates are in units of `image_size / divisor`, matching vanilla's
//!   `Unstitcher` (`floor(coord * size / divisor)`).
//! * `paletted_permutations` — vanilla's dynamic Armor Trim synthesis: every
//!   `textures` entry is re-emitted once per `permutations` entry as
//!   `<texture>_<suffix>`, remapping pixels whose RGB matches the
//!   `palette_key` image onto the permutation palette. This is the exact
//!   `PalettedPermutations` bytecode contract (ARGB ints, alpha ignored for
//!   key matching, result alpha = `src_alpha * palette_alpha / 255`,
//!   unmatched pixels copied verbatim) — no trim colours or pattern lists
//!   are compiled in anywhere.
//!
//! Resolution is fail-observable: a sprite that cannot be produced lands in
//! [`AtlasResolveReport::missingno`] with its reason and resolves to the
//! canonical [`missingno_rgba_16x16`] checkerboard, never to a silent blank.

use std::collections::{BTreeMap, HashMap, HashSet};

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

use crate::png_decode::decode_png_rgba;

/// Sprite id vanilla binds the 16x16 purple/black checkerboard to when a
/// texture cannot be resolved (`MissingTextureAtlasSprite`).
pub const MISSINGNO_SPRITE_ID: &str = "minecraft:missingno";

/// The canonical missing-texture sprite: four 8x8 quadrants, top-left and
/// bottom-right opaque black (`#000000`), top-right and bottom-left opaque
/// `#F800F8` — byte-for-byte vanilla `MissingTextureAtlasSprite.create()`.
pub fn missingno_rgba_16x16() -> [u8; 16 * 16 * 4] {
    let mut rgba = [0u8; 16 * 16 * 4];
    for y in 0..16usize {
        for x in 0..16usize {
            let magenta = (y < 8) != (x < 8);
            let i = (y * 16 + x) * 4;
            if magenta {
                rgba[i..i + 4].copy_from_slice(&[0xF8, 0x00, 0xF8, 0xFF]);
            } else {
                rgba[i..i + 4].copy_from_slice(&[0x00, 0x00, 0x00, 0xFF]);
            }
        }
    }
    rgba
}

// ---------------------------------------------------------------------------
// Document model
// ---------------------------------------------------------------------------

/// One `unstitch` region: sprite id plus a rectangle in divisor units.
#[derive(Clone, Debug, PartialEq)]
pub struct UnstitchRegion {
    pub sprite: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One parsed `sources[]` entry of an atlas document.
#[derive(Clone, Debug, PartialEq)]
pub enum AtlasSpriteSource {
    /// `directory`: list every PNG under `assets/*/textures/<source>/`,
    /// sprite id `<ns>:<prefix><path relative to source>`.
    Directory { source: String, prefix: String },
    /// `single`: one texture; `sprite` overrides the emitted sprite id.
    Single {
        resource: String,
        sprite: Option<String>,
    },
    /// `filter`: remove collected sprites whose id namespace/path fully
    /// matches the regexes (`None` matches everything).
    Filter {
        namespace: Option<String>,
        path: Option<String>,
    },
    /// `unstitch`: crop named rectangles out of one texture.
    Unstitch {
        resource: String,
        regions: Vec<UnstitchRegion>,
        divisor_x: f64,
        divisor_y: f64,
    },
    /// `paletted_permutations`: re-emit each texture once per palette.
    PalettedPermutations {
        textures: Vec<String>,
        palette_key: String,
        permutations: Vec<(String, String)>,
        separator: String,
    },
}

/// A parsed `assets/<ns>/atlases/<name>.json` document.
#[derive(Clone, Debug, PartialEq)]
pub struct AtlasDefinition {
    /// Atlas file stem (`blocks`, `armor_trims`, ...).
    pub atlas: String,
    pub sources: Vec<AtlasSpriteSource>,
}

/// A refused atlas document — malformed JSON or a source missing a required
/// field. Parse failures are fail-closed: the document contributes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtlasDefinitionError {
    pub atlas: String,
    pub reason: String,
}

impl std::fmt::Display for AtlasDefinitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "atlas {}: {}", self.atlas, self.reason)
    }
}

impl std::error::Error for AtlasDefinitionError {}

const MAX_ATLAS_JSON_BYTES: usize = 1024 * 1024;
const JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: 16,
    max_nodes: 100_000,
    max_bytes: MAX_ATLAS_JSON_BYTES,
};

fn err(atlas: &str, reason: impl Into<String>) -> AtlasDefinitionError {
    AtlasDefinitionError {
        atlas: atlas.to_owned(),
        reason: reason.into(),
    }
}

/// `namespace:path` resource id validation, mirroring vanilla's
/// `ResourceLocation` rules closely enough for atlas documents: a
/// `[a-z0-9_.-]` namespace, a `[a-z0-9_./-]` path with no empty, `.` or `..`
/// segments. A bare path defaults to `minecraft`, vanilla's implicit
/// namespace rule.
fn parse_resource_id(raw: &str) -> Option<(String, String)> {
    let (namespace, path) = match raw.split_once(':') {
        Some((ns, path)) => (ns, path),
        None => ("minecraft", raw),
    };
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
    (ns_ok && path_ok).then(|| (namespace.to_owned(), path.to_owned()))
}

fn resource_id_str(namespace: &str, path: &str) -> String {
    format!("{namespace}:{path}")
}

/// `textures/<path>.png` member name for a `namespace:path` texture id —
/// the same implied-`.png`, `textures/`-rooted resolution vanilla applies.
fn texture_member(namespace: &str, path: &str) -> String {
    format!("assets/{namespace}/textures/{path}.png")
}

fn json_string<'a>(
    atlas: &str,
    value: &'a JsonValue,
    field: &str,
) -> Result<&'a str, AtlasDefinitionError> {
    value
        .as_str()
        .ok_or_else(|| err(atlas, format!("{field} must be a string")))
}

fn parse_single(atlas: &str, obj: &JsonValue) -> Result<AtlasSpriteSource, AtlasDefinitionError> {
    let resource_raw = json_string(
        atlas,
        obj.get("resource")
            .ok_or_else(|| err(atlas, "single missing resource"))?,
        "resource",
    )?;
    let (resource_ns, resource_path) = parse_resource_id(resource_raw)
        .ok_or_else(|| err(atlas, "single resource is not a valid id"))?;
    let resource = resource_id_str(&resource_ns, &resource_path);
    let sprite = match obj.get("sprite") {
        Some(v) => {
            let raw = json_string(atlas, v, "sprite")?;
            let (ns, path) = parse_resource_id(raw)
                .ok_or_else(|| err(atlas, "single sprite is not a valid id"))?;
            Some(resource_id_str(&ns, &path))
        }
        None => None,
    };
    Ok(AtlasSpriteSource::Single { resource, sprite })
}

fn parse_directory(
    atlas: &str,
    obj: &JsonValue,
) -> Result<AtlasSpriteSource, AtlasDefinitionError> {
    let source_raw = json_string(
        atlas,
        obj.get("source")
            .ok_or_else(|| err(atlas, "directory missing source"))?,
        "source",
    )?;
    // `source` is a directory below `textures/`, not a resource id: allow the
    // same character set but permit it to be empty-checked as a path.
    if source_raw.is_empty()
        || source_raw
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
        || !source_raw.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.' | b'/')
        })
    {
        return Err(err(atlas, "directory source is not a valid path"));
    }
    let prefix = obj
        .get("prefix")
        .map(|v| json_string(atlas, v, "prefix").map(str::to_owned))
        .transpose()?
        .unwrap_or_default();
    Ok(AtlasSpriteSource::Directory {
        source: source_raw.to_owned(),
        prefix,
    })
}

fn parse_filter(atlas: &str, obj: &JsonValue) -> Result<AtlasSpriteSource, AtlasDefinitionError> {
    let namespace = obj
        .get("namespace")
        .map(|v| json_string(atlas, v, "namespace").map(str::to_owned))
        .transpose()?;
    let path = obj
        .get("path")
        .map(|v| json_string(atlas, v, "path").map(str::to_owned))
        .transpose()?;
    if namespace.is_none() && path.is_none() {
        return Err(err(atlas, "filter needs a namespace or path pattern"));
    }
    Ok(AtlasSpriteSource::Filter { namespace, path })
}

fn parse_unstitch(atlas: &str, obj: &JsonValue) -> Result<AtlasSpriteSource, AtlasDefinitionError> {
    let resource_raw = json_string(
        atlas,
        obj.get("resource")
            .ok_or_else(|| err(atlas, "unstitch missing resource"))?,
        "resource",
    )?;
    let (resource_ns, resource_path) = parse_resource_id(resource_raw)
        .ok_or_else(|| err(atlas, "unstitch resource is not a valid id"))?;
    let regions_json = obj
        .get("regions")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| err(atlas, "unstitch regions must be an array"))?;
    if regions_json.len() > 4096 {
        return Err(err(atlas, "unstitch has too many regions"));
    }
    let mut regions = Vec::with_capacity(regions_json.len());
    for region in regions_json {
        let sprite_raw = region
            .get("sprite")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| err(atlas, "unstitch region missing sprite"))?;
        let (sns, spath) = parse_resource_id(sprite_raw)
            .ok_or_else(|| err(atlas, "unstitch region sprite is not a valid id"))?;
        let num = |field: &str| -> Result<f64, AtlasDefinitionError> {
            region
                .get(field)
                .and_then(JsonValue::as_f64)
                .filter(|v| v.is_finite())
                .ok_or_else(|| {
                    err(
                        atlas,
                        format!("unstitch region {field} must be a finite number"),
                    )
                })
        };
        regions.push(UnstitchRegion {
            sprite: resource_id_str(&sns, &spath),
            x: num("x")?,
            y: num("y")?,
            width: num("width")?,
            height: num("height")?,
        });
    }
    let divisor = |field: &str| -> Result<f64, AtlasDefinitionError> {
        Ok(obj
            .get(field)
            .map(|v| {
                v.as_f64()
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .ok_or_else(|| {
                        err(atlas, format!("unstitch {field} must be a positive number"))
                    })
            })
            .transpose()?
            .unwrap_or(1.0))
    };
    Ok(AtlasSpriteSource::Unstitch {
        resource: resource_id_str(&resource_ns, &resource_path),
        regions,
        divisor_x: divisor("divisor_x")?,
        divisor_y: divisor("divisor_y")?,
    })
}

fn parse_paletted(atlas: &str, obj: &JsonValue) -> Result<AtlasSpriteSource, AtlasDefinitionError> {
    let textures_json = obj
        .get("textures")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| err(atlas, "paletted_permutations textures must be an array"))?;
    if textures_json.is_empty() || textures_json.len() > 4096 {
        return Err(err(
            atlas,
            "paletted_permutations textures must be a non-empty bounded array",
        ));
    }
    let mut textures = Vec::with_capacity(textures_json.len());
    for value in textures_json {
        let raw = json_string(atlas, value, "textures[]")?;
        let (ns, path) = parse_resource_id(raw)
            .ok_or_else(|| err(atlas, "paletted_permutations texture is not a valid id"))?;
        textures.push(resource_id_str(&ns, &path));
    }
    let palette_key_raw = json_string(
        atlas,
        obj.get("palette_key")
            .ok_or_else(|| err(atlas, "paletted_permutations missing palette_key"))?,
        "palette_key",
    )?;
    let (pns, ppath) = parse_resource_id(palette_key_raw)
        .ok_or_else(|| err(atlas, "paletted_permutations palette_key is not a valid id"))?;
    let permutations_json = obj
        .get("permutations")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| {
            err(
                atlas,
                "paletted_permutations permutations must be an object",
            )
        })?;
    if permutations_json.is_empty() || permutations_json.len() > 4096 {
        return Err(err(
            atlas,
            "paletted_permutations permutations must be a non-empty bounded map",
        ));
    }
    let mut permutations = Vec::with_capacity(permutations_json.len());
    for (suffix, value) in permutations_json {
        let raw = json_string(atlas, value, "permutations[]")?;
        let (ns, path) = parse_resource_id(raw)
            .ok_or_else(|| err(atlas, "paletted_permutations palette is not a valid id"))?;
        permutations.push((suffix.clone(), resource_id_str(&ns, &path)));
    }
    let separator = obj
        .get("separator")
        .map(|v| json_string(atlas, v, "separator").map(str::to_owned))
        .transpose()?
        .unwrap_or_else(|| "_".to_owned());
    Ok(AtlasSpriteSource::PalettedPermutations {
        textures,
        palette_key: resource_id_str(&pns, &ppath),
        permutations,
        separator,
    })
}

fn parse_source(atlas: &str, value: &JsonValue) -> Result<AtlasSpriteSource, AtlasDefinitionError> {
    let kind = value
        .get("type")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| err(atlas, "source missing type"))?;
    // Vanilla registers sources under `minecraft:`-namespaced type ids; the
    // documents ship the bare name, but tolerate the qualified form.
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    match kind {
        "directory" => parse_directory(atlas, value),
        "single" => parse_single(atlas, value),
        "filter" => parse_filter(atlas, value),
        "unstitch" => parse_unstitch(atlas, value),
        "paletted_permutations" => parse_paletted(atlas, value),
        other => Err(err(atlas, format!("unknown sprite source type {other:?}"))),
    }
}

/// Parse one `assets/<ns>/atlases/<name>.json` document. `name` is the atlas
/// stem used in diagnostics; `text` is the raw JSON.
pub fn parse_atlas_definition(
    atlas: &str,
    text: &str,
) -> Result<AtlasDefinition, AtlasDefinitionError> {
    if text.len() > MAX_ATLAS_JSON_BYTES {
        return Err(err(atlas, "atlas document exceeds size limit"));
    }
    let json = parse_json_with_limits(text, JSON_LIMITS, false)
        .map_err(|e| err(atlas, format!("invalid JSON: {e}")))?;
    let sources_json = json
        .get("sources")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| err(atlas, "sources must be an array"))?;
    if sources_json.len() > 1024 {
        return Err(err(atlas, "too many sources"));
    }
    let mut sources = Vec::with_capacity(sources_json.len());
    for value in sources_json {
        sources.push(parse_source(atlas, value)?);
    }
    Ok(AtlasDefinition {
        atlas: atlas.to_owned(),
        sources,
    })
}

// ---------------------------------------------------------------------------
// Asset provider
// ---------------------------------------------------------------------------

/// Read-only view over the `assets/` members of one pack/JAR layer, in the
/// canonical `assets/<ns>/...` naming every archive reader in this workspace
/// already uses. Implementations must expose every member name (no content
/// filtering) so `directory` sources enumerate exactly like vanilla's
/// resource-manager listing.
pub trait AtlasAssetProvider {
    /// Visit every canonical member name exactly once.
    fn for_each_member(&self, visit: &mut dyn FnMut(&str));
    /// Read one member's bytes; `Err` on absence or decode failure.
    fn read_member(&self, name: &str) -> Result<Vec<u8>, String>;
}

/// In-memory provider for tests and synthesized packs.
#[derive(Clone, Debug, Default)]
pub struct MemoryAtlasAssets {
    members: BTreeMap<String, Vec<u8>>,
}

impl MemoryAtlasAssets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        self.members.insert(name.into(), bytes.into());
    }

    pub fn contains(&self, name: &str) -> bool {
        self.members.contains_key(name)
    }
}

impl AtlasAssetProvider for MemoryAtlasAssets {
    fn for_each_member(&self, visit: &mut dyn FnMut(&str)) {
        for name in self.members.keys() {
            visit(name);
        }
    }

    fn read_member(&self, name: &str) -> Result<Vec<u8>, String> {
        self.members
            .get(name)
            .cloned()
            .ok_or_else(|| format!("member not present: {name}"))
    }
}

impl AtlasAssetProvider for megu_core::zip_archive::ZipSliceIndex<'_> {
    fn for_each_member(&self, visit: &mut dyn FnMut(&str)) {
        for entry in self.entries() {
            visit(&entry.name);
        }
    }

    fn read_member(&self, name: &str) -> Result<Vec<u8>, String> {
        const MAX_MEMBER: usize = 8 * 1024 * 1024;
        self.read_entry(name, MAX_MEMBER)
            .map_err(|e| format!("{name}: {e}"))
    }
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// One resolved sprite: either a reference to a pack member the consumer
/// decodes itself, or fully synthesized RGBA8 pixels (unstitch crops and
/// paletted permutations).
#[derive(Clone, Debug, PartialEq)]
pub enum AtlasSprite {
    /// `assets/<ns>/textures/<path>.png` member backing this sprite.
    Texture { member: String },
    /// Synthesized `width * height * 4` row-major RGBA8 texels.
    Pixels {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

/// Observable resolution ledger: every sprite that fell back to
/// [`missingno_rgba_16x16`] and every source element skipped with its
/// reason, so a dropped entry can never look like a clean negative result.
#[derive(Clone, Debug, Default)]
pub struct AtlasResolveReport {
    /// Sprites written into the result map.
    pub sprites: usize,
    /// `(sprite id, reason)` for every missingno fallback.
    pub missingno: Vec<(String, String)>,
    /// `(subject, reason)` for sources skipped without a sprite (a missing
    /// paletted base texture warns-and-skips exactly like vanilla).
    pub skipped: Vec<(String, String)>,
}

impl AtlasResolveReport {
    fn missing(&mut self, sprite: &str, reason: impl Into<String>) -> AtlasSprite {
        self.missingno.push((sprite.to_owned(), reason.into()));
        let rgba = missingno_rgba_16x16();
        AtlasSprite::Pixels {
            width: 16,
            height: 16,
            rgba: rgba.to_vec(),
        }
    }
}

/// Split a `namespace:path` id into parts; bare paths default to `minecraft`.
fn split_id(id: &str) -> (&str, &str) {
    match id.split_once(':') {
        Some((ns, path)) => (ns, path),
        None => ("minecraft", id),
    }
}

fn decode_member_png(
    provider: &dyn AtlasAssetProvider,
    member: &str,
    report: &mut AtlasResolveReport,
    subject: &str,
) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = provider
        .read_member(member)
        .map_err(|e| report.skipped.push((subject.to_owned(), e)))
        .ok()?;
    match decode_png_rgba(&bytes) {
        Ok(decoded) => Some(decoded),
        Err(e) => {
            report
                .skipped
                .push((subject.to_owned(), format!("{member}: {e}")));
            None
        }
    }
}

/// Exact vanilla `PalettedPermutations` remap over RGBA8 texels.
///
/// `key` is the decoded `palette_key` image, `to` the decoded permutation
/// palette; both are `width * height * 4` RGBA8. For every source pixel with
/// non-zero alpha, its RGB is looked up among key pixels (alpha ignored for
/// matching, later duplicates win); a hit replaces RGB with the palette
/// texel's RGB and multiplies alpha as `src_a * pal_a / 255`. Misses and
/// fully transparent texels pass through unchanged.
pub fn paletted_permute_rgba(
    source: &(u32, u32, Vec<u8>),
    key: &(u32, u32, Vec<u8>),
    to: &(u32, u32, Vec<u8>),
) -> Result<(u32, u32, Vec<u8>), String> {
    if key.2.len() != to.2.len() {
        return Err(format!(
            "palette mapping has different sizes: {} and {}",
            key.2.len() / 4,
            to.2.len() / 4
        ));
    }
    let mut map: HashMap<[u8; 3], [u8; 4]> = HashMap::with_capacity(key.2.len() / 4);
    for i in 0..key.2.len() / 4 {
        let ka = key.2[i * 4 + 3];
        if ka != 0 {
            map.insert(
                [key.2[i * 4], key.2[i * 4 + 1], key.2[i * 4 + 2]],
                [
                    to.2[i * 4],
                    to.2[i * 4 + 1],
                    to.2[i * 4 + 2],
                    to.2[i * 4 + 3],
                ],
            );
        }
    }
    let mut out = source.2.clone();
    for px in out.as_chunks_mut::<4>().0 {
        let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
        if a == 0 {
            continue;
        }
        if let Some(pal) = map.get(&[r, g, b]) {
            px[0] = pal[0];
            px[1] = pal[1];
            px[2] = pal[2];
            px[3] = (u16::from(a) * u16::from(pal[3]) / 255) as u8;
        }
    }
    Ok((source.0, source.1, out))
}

/// Crop `region` out of a decoded image using vanilla `Unstitcher`'s
/// `floor(coord * image_size / divisor)` rectangle math. Returns `None`
/// when the rectangle is empty or outside the source — vanilla's copy
/// throws there and the sprite becomes missingno.
fn unstitch_crop(
    image: &(u32, u32, Vec<u8>),
    region: &UnstitchRegion,
    divisor_x: f64,
    divisor_y: f64,
) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (image.0 as f64, image.1 as f64);
    // Vanilla's `ImageSize` division keeps infinities, so only NaN and
    // non-positive divisors are rejected here; an empty rectangle falls out of
    // the floor math below.
    if divisor_x.is_nan() || divisor_y.is_nan() || divisor_x <= 0.0 || divisor_y <= 0.0 {
        return None;
    }
    let unit_x = w / divisor_x;
    let unit_y = h / divisor_y;
    let x0 = (region.x * unit_x).floor();
    let y0 = (region.y * unit_y).floor();
    let rw = (region.width * unit_x).floor();
    let rh = (region.height * unit_y).floor();
    if !(x0 >= 0.0 && y0 >= 0.0 && rw > 0.0 && rh > 0.0) {
        return None;
    }
    let (x0, y0, rw, rh) = (x0 as u64, y0 as u64, rw as u64, rh as u64);
    let (img_w, img_h) = (u64::from(image.0), u64::from(image.1));
    if x0.checked_add(rw)? > img_w || y0.checked_add(rh)? > img_h {
        return None;
    }
    let (cw, ch) = (rw as usize, rh as usize);
    let mut out = vec![0u8; cw * ch * 4];
    let stride = image.0 as usize * 4;
    for row in 0..ch {
        let src = ((y0 as usize + row) * stride) + x0 as usize * 4;
        let dst = row * cw * 4;
        out[dst..dst + cw * 4].copy_from_slice(&image.2[src..src + cw * 4]);
    }
    Some((rw as u32, rh as u32, out))
}

/// Resolve every sprite an [`AtlasDefinition`] produces against one asset
/// provider, in document order. `directory` enumerates the provider's
/// `assets/*/textures/<source>/` members; `filter` edits the accumulated map
/// exactly where it appears; synthesized sources (`unstitch`,
/// `paletted_permutations`) decode PNG members through the provider.
pub fn resolve_atlas(
    definition: &AtlasDefinition,
    provider: &dyn AtlasAssetProvider,
    report: &mut AtlasResolveReport,
) -> BTreeMap<String, AtlasSprite> {
    let mut names: Vec<String> = Vec::new();
    provider.for_each_member(&mut |name| names.push(name.to_owned()));
    let name_set: HashSet<&str> = names.iter().map(String::as_str).collect();
    let mut sprites: BTreeMap<String, AtlasSprite> = BTreeMap::new();

    for source in &definition.sources {
        match source {
            AtlasSpriteSource::Directory { source, prefix } => {
                let dir_prefix = "assets/";
                for member in &names {
                    let Some(rest) = member.strip_prefix(dir_prefix) else {
                        continue;
                    };
                    let Some((ns, tail)) = rest.split_once('/') else {
                        continue;
                    };
                    let Some(rel) = tail
                        .strip_prefix("textures/")
                        .and_then(|t| t.strip_prefix(source))
                        .and_then(|t| t.strip_prefix('/'))
                    else {
                        continue;
                    };
                    let Some(rel) = rel.strip_suffix(".png") else {
                        continue;
                    };
                    if rel.is_empty() {
                        continue;
                    }
                    sprites.insert(
                        resource_id_str(ns, &format!("{prefix}{rel}")),
                        AtlasSprite::Texture {
                            member: member.clone(),
                        },
                    );
                }
            }
            AtlasSpriteSource::Single { resource, sprite } => {
                let (ns, path) = split_id(resource);
                let sprite_id = sprite.clone().unwrap_or_else(|| resource.clone());
                let member = texture_member(ns, path);
                if name_set.contains(member.as_str()) {
                    sprites.insert(sprite_id, AtlasSprite::Texture { member });
                } else {
                    sprites.insert(
                        sprite_id.clone(),
                        report.missing(&sprite_id, format!("texture member absent: {member}")),
                    );
                }
            }
            AtlasSpriteSource::Filter { namespace, path } => {
                let compile = |pat: &Option<String>| -> Result<Option<CompiledRegex>, String> {
                    pat.as_deref().map(compile_regex).transpose()
                };
                let (ns_re, path_re) = match (compile(namespace), compile(path)) {
                    (Ok(ns_re), Ok(path_re)) => (ns_re, path_re),
                    (Err(reason), _) | (_, Err(reason)) => {
                        report.skipped.push(("filter".to_owned(), reason));
                        continue;
                    }
                };
                sprites.retain(|id, _| {
                    let (ns, p) = split_id(id);
                    let ns_ok = match &ns_re {
                        Some(re) => re.full_match(ns.as_bytes()),
                        None => true,
                    };
                    let path_ok = match &path_re {
                        Some(re) => re.full_match(p.as_bytes()),
                        None => true,
                    };
                    !(ns_ok && path_ok)
                });
            }
            AtlasSpriteSource::Unstitch {
                resource,
                regions,
                divisor_x,
                divisor_y,
            } => {
                let (ns, path) = split_id(resource);
                let member = texture_member(ns, path);
                let subject = resource.clone();
                let Some(image) = decode_member_png(provider, &member, report, &subject) else {
                    continue;
                };
                for region in regions {
                    match unstitch_crop(&image, region, *divisor_x, *divisor_y) {
                        Some((w, h, rgba)) => {
                            sprites.insert(
                                region.sprite.clone(),
                                AtlasSprite::Pixels {
                                    width: w,
                                    height: h,
                                    rgba,
                                },
                            );
                        }
                        None => {
                            sprites.insert(
                                region.sprite.clone(),
                                report.missing(
                                    &region.sprite,
                                    format!("unstitch region outside {member}"),
                                ),
                            );
                        }
                    }
                }
            }
            AtlasSpriteSource::PalettedPermutations {
                textures,
                palette_key,
                permutations,
                separator,
            } => {
                let (pns, ppath) = split_id(palette_key);
                let key_member = texture_member(pns, ppath);
                let Some(key_image) = decode_member_png(provider, &key_member, report, palette_key)
                else {
                    continue;
                };
                let mut palettes: HashMap<String, Option<(u32, u32, Vec<u8>)>> = HashMap::new();
                for texture in textures {
                    let (tns, tpath) = split_id(texture);
                    let base_member = texture_member(tns, tpath);
                    // Vanilla warns "Unable to find texture" and skips the
                    // base entirely — no sprites, no missingno.
                    if !name_set.contains(base_member.as_str()) {
                        report.skipped.push((
                            texture.clone(),
                            format!("unable to find texture {base_member}"),
                        ));
                        continue;
                    }
                    let Some(base_image) =
                        decode_member_png(provider, &base_member, report, texture)
                    else {
                        continue;
                    };
                    for (suffix, palette_id) in permutations {
                        let sprite_id = format!("{tns}:{tpath}{separator}{suffix}");
                        let palette_image = palettes
                            .entry(palette_id.clone())
                            .or_insert_with(|| {
                                let (pns, ppath) = split_id(palette_id);
                                decode_member_png(
                                    provider,
                                    &texture_member(pns, ppath),
                                    report,
                                    palette_id,
                                )
                            })
                            .clone();
                        let Some(palette_image) = palette_image else {
                            sprites.insert(
                                sprite_id.clone(),
                                report.missing(
                                    &sprite_id,
                                    format!("palette {palette_id} failed to load"),
                                ),
                            );
                            continue;
                        };
                        match paletted_permute_rgba(&base_image, &key_image, &palette_image) {
                            Ok((w, h, rgba)) => {
                                sprites.insert(
                                    sprite_id,
                                    AtlasSprite::Pixels {
                                        width: w,
                                        height: h,
                                        rgba,
                                    },
                                );
                            }
                            Err(reason) => {
                                sprites
                                    .insert(sprite_id.clone(), report.missing(&sprite_id, reason));
                            }
                        }
                    }
                }
            }
        }
    }
    report.sprites = sprites.len();
    sprites
}

/// Parse + resolve in one step.
pub fn resolve_atlas_document(
    atlas: &str,
    text: &str,
    provider: &dyn AtlasAssetProvider,
    report: &mut AtlasResolveReport,
) -> Result<BTreeMap<String, AtlasSprite>, AtlasDefinitionError> {
    let definition = parse_atlas_definition(atlas, text)?;
    Ok(resolve_atlas(&definition, provider, report))
}

// ---------------------------------------------------------------------------
// Minimal regular expressions (filter sources)
//
// Java's `Pattern` semantics reduced to what atlas filters actually use:
// literals, `.`, `* + ? {m,n}`, `|`, `()`, `[...]` classes with ranges,
// negation and the `\d \D \w \W \s \S` shorthands, `^`/`$` anchors.
// Matching is always a FULL match, mirroring vanilla's `Matcher.matches()`.
// The engine is a small recursive-descent parser producing an AST, compiled
// to an NFA (pike VM, no backtracking) — allocation-light and total.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    Byte(u8),
    Any,
    Class {
        negate: bool,
        ranges: Vec<(u8, u8)>,
    },
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Rep {
        node: Box<Ast>,
        min: u32,
        max: Option<u32>,
    },
}

const MAX_REGEX_PATTERN: usize = 512;
const MAX_REGEX_REPEAT: u32 = 64;
const MAX_REGEX_STATES: usize = 20_000;
const MAX_REGEX_INPUT: usize = 4096;

struct RegexParser<'a> {
    pat: &'a [u8],
    pos: usize,
}

impl<'a> RegexParser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            pat: pattern.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.pat.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.pat.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse(&mut self) -> Result<Ast, String> {
        let ast = self.parse_alt()?;
        if self.pos != self.pat.len() {
            return Err("unbalanced ')'".into());
        }
        Ok(ast)
    }

    fn parse_alt(&mut self) -> Result<Ast, String> {
        let mut branches = vec![self.parse_concat()?];
        while self.peek() == Some(b'|') {
            self.pos += 1;
            branches.push(self.parse_concat()?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().unwrap_or(Ast::Empty)
        } else {
            Ast::Alt(branches)
        })
    }

    fn parse_concat(&mut self) -> Result<Ast, String> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == b')' || c == b'|' {
                break;
            }
            items.push(self.parse_rep()?);
        }
        Ok(match items.len() {
            0 => Ast::Empty,
            1 => items.pop().unwrap_or(Ast::Empty),
            _ => Ast::Seq(items),
        })
    }

    fn parse_rep(&mut self) -> Result<Ast, String> {
        let mut node = self.parse_atom()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    node = rep(node, 0, None)?;
                }
                Some(b'+') => {
                    self.pos += 1;
                    node = rep(node, 1, None)?;
                }
                Some(b'?') => {
                    self.pos += 1;
                    node = rep(node, 0, Some(1))?;
                }
                Some(b'{') => match self.try_parse_bounds() {
                    Some((min, max)) => node = rep(node, min, max)?,
                    // Malformed `{` is a literal, not a quantifier.
                    None => break,
                },
                _ => break,
            }
            // Reluctant `?` suffix keeps the same language for
            // full-match existence; possessive `+` changes it.
            match self.peek() {
                Some(b'?') => self.pos += 1,
                Some(b'+') => return Err("possessive quantifier unsupported".into()),
                _ => {}
            }
        }
        Ok(node)
    }

    fn try_parse_bounds(&mut self) -> Option<(u32, Option<u32>)> {
        let save = self.pos;
        self.pos += 1; // '{'
        let min = self.parse_uint()?;
        match self.peek() {
            Some(b'}') => {
                self.pos += 1;
                Some((min, Some(min)))
            }
            Some(b',') => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    Some((min, None))
                } else {
                    let max = self.parse_uint()?;
                    if self.peek() != Some(b'}') || max < min {
                        self.pos = save;
                        return None;
                    }
                    self.pos += 1;
                    Some((min, Some(max)))
                }
            }
            _ => {
                self.pos = save;
                None
            }
        }
    }

    fn parse_uint(&mut self) -> Option<u32> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.pat[start..self.pos])
            .ok()?
            .parse()
            .ok()
    }

    fn parse_atom(&mut self) -> Result<Ast, String> {
        let c = self
            .bump()
            .ok_or_else(|| "unexpected end of pattern".to_string())?;
        match c {
            b'(' => {
                let inner = self.parse_alt()?;
                if self.bump() != Some(b')') {
                    return Err("unclosed group".into());
                }
                Ok(inner)
            }
            b'[' => self.parse_class(),
            b'.' => Ok(Ast::Any),
            b'^' | b'$' => Ok(Ast::Empty),
            b'\\' => self.parse_escape_atom(),
            // Quantifier metacharacters in atom position and stray braces
            // are literals — lenient superset of Java's Pattern.
            _ => Ok(Ast::Byte(c)),
        }
    }

    fn parse_escape_atom(&mut self) -> Result<Ast, String> {
        let c = self.bump().ok_or_else(|| "trailing escape".to_string())?;
        match c {
            b'd' => Ok(class_ast(false, digit_ranges())),
            b'D' => Ok(class_ast(true, digit_ranges())),
            b'w' => Ok(class_ast(false, word_ranges())),
            b'W' => Ok(class_ast(true, word_ranges())),
            b's' => Ok(class_ast(false, space_ranges())),
            b'S' => Ok(class_ast(true, space_ranges())),
            b'n' => Ok(Ast::Byte(b'\n')),
            b't' => Ok(Ast::Byte(b'\t')),
            b'r' => Ok(Ast::Byte(b'\r')),
            b'f' => Ok(Ast::Byte(0x0C)),
            _ => Ok(Ast::Byte(c)),
        }
    }

    /// One class item: either a single byte or an explicit range set
    /// (from `\d`-style escapes inside brackets).
    fn parse_class_atom(&mut self) -> Result<ClassAtom, String> {
        let c = self
            .bump()
            .ok_or_else(|| "unclosed character class".to_string())?;
        if c != b'\\' {
            return Ok(ClassAtom::One(c));
        }
        let e = self
            .bump()
            .ok_or_else(|| "trailing escape in class".to_string())?;
        match e {
            b'd' => Ok(ClassAtom::Set(digit_ranges())),
            b'D' => Ok(ClassAtom::Set(complement_ranges(&digit_ranges()))),
            b'w' => Ok(ClassAtom::Set(word_ranges())),
            b'W' => Ok(ClassAtom::Set(complement_ranges(&word_ranges()))),
            b's' => Ok(ClassAtom::Set(space_ranges())),
            b'S' => Ok(ClassAtom::Set(complement_ranges(&space_ranges()))),
            b'n' => Ok(ClassAtom::One(b'\n')),
            b't' => Ok(ClassAtom::One(b'\t')),
            b'r' => Ok(ClassAtom::One(b'\r')),
            b'f' => Ok(ClassAtom::One(0x0C)),
            _ => Ok(ClassAtom::One(e)),
        }
    }

    fn parse_class(&mut self) -> Result<Ast, String> {
        let mut negate = false;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            negate = true;
        }
        let mut ranges: Vec<(u8, u8)> = Vec::new();
        let mut first = true;
        loop {
            match self.peek() {
                None => return Err("unclosed character class".into()),
                Some(b']') if !first => {
                    self.pos += 1;
                    break;
                }
                _ => {}
            }
            first = false;
            let lo = self.parse_class_atom()?;
            // `x-y` range only when the left side is a single byte and `-`
            // is not the last character before `]`.
            if matches!(lo, ClassAtom::One(_))
                && self.peek() == Some(b'-')
                && self.peek_at(1).is_some_and(|c| c != b']')
            {
                self.pos += 1;
                let hi = self.parse_class_atom()?;
                let ClassAtom::One(hi) = hi else {
                    return Err("bad character class range".into());
                };
                let ClassAtom::One(lo) = lo else {
                    return Err("bad character class range".into());
                };
                if lo > hi {
                    return Err("bad character class range".into());
                }
                ranges.push((lo, hi));
            } else {
                match lo {
                    ClassAtom::One(b) => ranges.push((b, b)),
                    ClassAtom::Set(set) => ranges.extend(set),
                }
            }
        }
        Ok(class_ast(negate, ranges))
    }
}

enum ClassAtom {
    One(u8),
    Set(Vec<(u8, u8)>),
}

fn class_ast(negate: bool, ranges: Vec<(u8, u8)>) -> Ast {
    Ast::Class { negate, ranges }
}

fn rep(node: Ast, min: u32, max: Option<u32>) -> Result<Ast, String> {
    if max.is_some_and(|m| m < min) {
        return Err("bad repeat bounds".into());
    }
    if min > MAX_REGEX_REPEAT || max.is_some_and(|m| m > MAX_REGEX_REPEAT) {
        return Err("repeat bound too large".into());
    }
    Ok(Ast::Rep {
        node: Box::new(node),
        min,
        max,
    })
}

fn digit_ranges() -> Vec<(u8, u8)> {
    vec![(b'0', b'9')]
}

fn word_ranges() -> Vec<(u8, u8)> {
    vec![(b'0', b'9'), (b'A', b'Z'), (b'_', b'_'), (b'a', b'z')]
}

fn space_ranges() -> Vec<(u8, u8)> {
    vec![(b'\t', b'\r'), (b' ', b' ')]
}

fn complement_ranges(ranges: &[(u8, u8)]) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    let mut next = 0u16;
    for &(lo, hi) in ranges {
        if (lo as u16) > next {
            out.push(((next) as u8, (lo as u16 - 1) as u8));
        }
        next = hi as u16 + 1;
    }
    if next <= u8::MAX as u16 {
        out.push((next as u8, u8::MAX));
    }
    out
}

// ---------------------------------------------------------------------------
// AST -> NFA (pike VM)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Inst {
    /// Consume byte == `byte`, continue at `next`.
    Byte(u8, usize),
    /// Consume any byte, continue at `next`.
    Any(usize),
    /// Consume a byte whose bit is set in `tables[table]`, continue at `next`.
    Class { table: usize, next: usize },
    /// Try `first`, then `second` (epsilon).
    Split(usize, usize),
    /// Unconditional epsilon jump.
    Jmp(usize),
    /// Accept.
    Match,
}

/// A dangling exit of a compiled fragment: instruction index plus which
/// operand slot still needs patching (0 = next/first, 1 = split second).
type Out = (usize, u8);

struct Frag {
    start: usize,
    outs: Vec<Out>,
}

#[derive(Default)]
struct Compiler {
    insts: Vec<Inst>,
    tables: Vec<[u32; 8]>,
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> usize {
        self.insts.push(inst);
        self.insts.len() - 1
    }

    fn patch(&mut self, out: Out, target: usize) {
        match &mut self.insts[out.0] {
            Inst::Byte(_, next) | Inst::Any(next) | Inst::Jmp(next) => *next = target,
            Inst::Class { next, .. } => *next = target,
            Inst::Split(a, b) => {
                if out.1 == 0 {
                    *a = target;
                } else {
                    *b = target;
                }
            }
            Inst::Match => {}
        }
    }

    fn gen(&mut self, ast: &Ast) -> Frag {
        match ast {
            Ast::Empty => {
                let i = self.emit(Inst::Jmp(usize::MAX));
                Frag {
                    start: i,
                    outs: vec![(i, 0)],
                }
            }
            Ast::Byte(b) => {
                let i = self.emit(Inst::Byte(*b, usize::MAX));
                Frag {
                    start: i,
                    outs: vec![(i, 0)],
                }
            }
            Ast::Any => {
                let i = self.emit(Inst::Any(usize::MAX));
                Frag {
                    start: i,
                    outs: vec![(i, 0)],
                }
            }
            Ast::Class { negate, ranges } => {
                let mut table = [0u32; 8];
                for b in 0..=255u16 {
                    let inside = ranges
                        .iter()
                        .any(|&(lo, hi)| (lo as u16) <= b && b <= hi as u16);
                    let inside = if *negate { !inside } else { inside };
                    if inside {
                        table[(b >> 5) as usize] |= 1 << (b & 31);
                    }
                }
                self.tables.push(table);
                let table_idx = self.tables.len() - 1;
                let i = self.emit(Inst::Class {
                    table: table_idx,
                    next: usize::MAX,
                });
                Frag {
                    start: i,
                    outs: vec![(i, 0)],
                }
            }
            Ast::Seq(parts) => {
                let mut iter = parts.iter();
                let Some(first) = iter.next() else {
                    return self.gen(&Ast::Empty);
                };
                let mut frag = self.gen(first);
                for part in iter {
                    let next = self.gen(part);
                    for out in frag.outs.drain(..) {
                        self.patch(out, next.start);
                    }
                    frag.outs = next.outs;
                }
                frag
            }
            Ast::Alt(branches) => {
                let frags: Vec<Frag> = branches.iter().map(|b| self.gen(b)).collect();
                if frags.len() == 1 {
                    return frags
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| self.gen(&Ast::Empty));
                }
                // Emit the split ladder in reverse so each Split can name its
                // already-emitted successor directly.
                let mut target = frags.last().map(|f| f.start).unwrap_or(usize::MAX);
                let mut head = usize::MAX;
                for frag in frags[..frags.len() - 1].iter().rev() {
                    let s = self.emit(Inst::Split(frag.start, target));
                    target = s;
                    head = s;
                }
                let mut outs = Vec::new();
                for frag in &frags {
                    outs.extend_from_slice(&frag.outs);
                }
                Frag { start: head, outs }
            }
            Ast::Rep { node, min, max } => self.gen_rep(node, *min, *max),
        }
    }

    fn gen_rep(&mut self, node: &Ast, min: u32, max: Option<u32>) -> Frag {
        let mut head = usize::MAX;
        let mut cur_outs: Vec<Out> = Vec::new();
        for _ in 0..min {
            let f = self.gen(node);
            if head == usize::MAX {
                head = f.start;
            }
            for out in cur_outs.drain(..) {
                self.patch(out, f.start);
            }
            cur_outs = f.outs;
        }
        match max {
            // `x*`, `x+`, `x{m,}`: loop split after the required copies.
            None => {
                let f = self.gen(node);
                let s = self.emit(Inst::Split(f.start, usize::MAX));
                for out in cur_outs.drain(..) {
                    self.patch(out, s);
                }
                for out in f.outs {
                    self.patch(out, s);
                }
                Frag {
                    start: if head == usize::MAX { s } else { head },
                    outs: vec![(s, 1)],
                }
            }
            Some(m) => {
                let optional = m.saturating_sub(min);
                if optional == 0 {
                    if head == usize::MAX {
                        // `{0,0}` — matches empty.
                        return self.gen(&Ast::Empty);
                    }
                    return Frag {
                        start: head,
                        outs: cur_outs,
                    };
                }
                // Sequential optional copies: each may be skipped, exiting
                // the repetition entirely (language is min..=m).
                let mut done: Vec<Out> = Vec::new();
                let mut cur = cur_outs;
                for _ in 0..optional {
                    let f = self.gen(node);
                    let s = self.emit(Inst::Split(f.start, usize::MAX));
                    if head == usize::MAX {
                        head = s;
                    }
                    for out in cur.drain(..) {
                        self.patch(out, s);
                    }
                    done.push((s, 1));
                    cur = f.outs;
                }
                done.extend(cur);
                Frag {
                    start: if head == usize::MAX {
                        // min == 0 and the loop ran at least once, so head
                        // was set to the first split; unreachable.
                        done.first().map(|o| o.0).unwrap_or(usize::MAX)
                    } else {
                        head
                    },
                    outs: done,
                }
            }
        }
    }
}

struct CompiledRegex {
    /// Entry instruction — alternation/repetition fragments emit their
    /// entry `Split` after branch bodies, so this is not always index 0.
    start: usize,
    insts: Vec<Inst>,
    tables: Vec<[u32; 8]>,
}

fn compile_regex(pattern: &str) -> Result<CompiledRegex, String> {
    if pattern.len() > MAX_REGEX_PATTERN {
        return Err("regex pattern too long".into());
    }
    let mut parser = RegexParser::new(pattern);
    let ast = parser.parse()?;
    let mut compiler = Compiler::default();
    let frag = compiler.gen(&ast);
    let accept = compiler.emit(Inst::Match);
    for out in frag.outs {
        compiler.patch(out, accept);
    }
    if compiler.insts.len() > MAX_REGEX_STATES {
        return Err("regex compiles too large".into());
    }
    Ok(CompiledRegex {
        start: frag.start,
        insts: compiler.insts,
        tables: compiler.tables,
    })
}

impl CompiledRegex {
    /// Full-string match, mirroring Java `Matcher.matches()`.
    fn full_match(&self, text: &[u8]) -> bool {
        if text.len() > MAX_REGEX_INPUT {
            return false;
        }
        let n = self.insts.len();
        let mut seen = vec![0u32; n];
        let mut gen = 0u32;
        let mut clist: Vec<usize> = Vec::with_capacity(64);
        let mut nlist: Vec<usize> = Vec::with_capacity(64);
        let mut stack: Vec<usize> = Vec::with_capacity(64);
        gen += 1;
        self.add_state(self.start, &mut seen, &mut gen, &mut clist, &mut stack);
        for &byte in text {
            nlist.clear();
            for &pc in &clist {
                let next = match self.insts[pc] {
                    Inst::Byte(b, out) if b == byte => Some(out),
                    Inst::Any(out) => Some(out),
                    Inst::Class { table, next } => {
                        let word = self.tables[table][(byte >> 5) as usize];
                        ((word & (1u32 << (byte & 31))) != 0).then_some(next)
                    }
                    _ => None,
                };
                if let Some(out) = next {
                    self.add_state(out, &mut seen, &mut gen, &mut nlist, &mut stack);
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
            if clist.is_empty() {
                return false;
            }
        }
        clist
            .iter()
            .any(|&pc| matches!(self.insts[pc], Inst::Match))
    }

    /// Epsilon closure: push every non-epsilon instruction reachable from
    /// `pc` onto `out`, deduplicated by the `seen` generation counter.
    fn add_state(
        &self,
        pc: usize,
        seen: &mut [u32],
        gen: &mut u32,
        out: &mut Vec<usize>,
        stack: &mut Vec<usize>,
    ) {
        *gen += 1;
        stack.clear();
        stack.push(pc);
        while let Some(p) = stack.pop() {
            if seen[p] == *gen {
                continue;
            }
            seen[p] = *gen;
            match self.insts[p] {
                Inst::Jmp(next) => stack.push(next),
                Inst::Split(a, b) => {
                    stack.push(a);
                    stack.push(b);
                }
                _ => out.push(p),
            }
        }
    }
}
