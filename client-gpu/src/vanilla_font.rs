//! Local-Minecraft font discovery for the authentic look: reads
//! `assets/minecraft/textures/font/ascii.png` (the vanilla 8×8 pixel
//! font) and the Unifont `.hex` packs (`unifont_all_no_pua`,
//! `unifont_jp_patch`) out of an installed 1.21.1 — entirely in memory,
//! nothing extracted to disk, nothing Mojang-copyrighted bundled with
//! Megu. Every failure degrades to "no external font", so offline hosts
//! and CI never notice the path exists.

use std::collections::{btree_map::Entry, BTreeMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use megu_client_mesh::png_decode::decode_png_rgba;
use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};
use megu_ui::font_cjk::{GlyphAtlas, GlyphBitmap, ProviderCell};

use crate::live_session::SessionPaths;
use crate::vanilla_bootstrap::{
    default_vanilla_cache_dir, read_asset_object_store, AssetPackChain, AssetPackSource,
    VanillaAssetResolver,
};
use crate::vanilla_jar::{read_bounded_file, read_selected_entries, AssetLayer};

const FONT_READY_ASCII: u8 = 1;
const FONT_READY_UNIFONT: u8 = 2;
static FONT_READY: AtomicU8 = AtomicU8::new(0);
static FONT_REVISION_COUNTER: AtomicU64 = AtomicU64::new(0);

fn record_font_component(component: u8) {
    FONT_READY.fetch_or(component, Ordering::AcqRel);
    FONT_REVISION_COUNTER.fetch_add(1, Ordering::AcqRel);
}

/// Monotonic revision of the external font set. Every completed ASCII or
/// Unifont load/update advances this counter, so mesh caches can compare one
/// integer instead of hashing glyph data.
pub fn font_revision() -> u64 {
    FONT_REVISION_COUNTER.load(Ordering::Acquire)
}

/// Whether any vanilla `ascii.png` table has completed loading in this process.
pub fn ascii_loaded() -> bool {
    FONT_READY.load(Ordering::Acquire) & FONT_READY_ASCII != 0
}

/// Whether any Unifont pack has completed loading in this process.
pub fn unifont_loaded() -> bool {
    FONT_READY.load(Ordering::Acquire) & FONT_READY_UNIFONT != 0
}

/// Detailed result of one local-font probe. ASCII and Unifont readiness are
/// deliberately independent: a JAR may provide `ascii.png` before the assets
/// index/objects for Unifont have finished downloading, and that partial load
/// must not masquerade as CJK readiness.
#[derive(Clone, Debug)]
pub struct VanillaFontLoad {
    /// Merged glyphs ready for `install_external_font`.
    pub atlas: GlyphAtlas,
    /// Vanilla `ascii.png` table loaded on this probe.
    pub ascii_loaded: bool,
    /// At least one Unifont `.hex` pack loaded on this probe.
    pub unifont_loaded: bool,
    /// True when this probe fell back to the legacy index-key Unifont scan
    /// instead of loading from a readable `unihex` provider in the font chain.
    pub unifont_used_fallback: bool,
    /// Global font revision after this probe's component updates.
    pub font_revision: u64,
}

impl VanillaFontLoad {
    /// ASCII readiness for this probe (independent of Unifont).
    pub fn ascii_ready(&self) -> bool {
        self.ascii_loaded
    }

    /// Unifont/CJK readiness for this probe (independent of ASCII).
    pub fn unifont_ready(&self) -> bool {
        self.unifont_loaded
    }

    /// Revision observed after the probe recorded its component updates.
    pub fn revision(&self) -> u64 {
        self.font_revision
    }

    /// Move the merged glyph atlas out for installation.
    pub fn into_atlas(self) -> GlyphAtlas {
        self.atlas
    }
}

/// JAR member holding the vanilla 8×8 ASCII bitmap font.
const ASCII_PNG_ENTRY: &str = "assets/minecraft/textures/font/ascii.png";
/// Bound on an `indexes/*.json` asset index read — real indexes are a
/// few hundred KB; anything larger is not a font manifest.
const MAX_INDEX_JSON_BYTES: u64 = 32 * 1024 * 1024;
/// Bound on a single `.hex` object read — a full Unifont pack (BMP plus the
/// `upper` supplementary planes, several MB) sits well under this. The art
/// loader's own bound (`megu_ui::font_cjk::MAX_UNIFONT_HEX_BYTES`) is the same
/// size, so a readable pack is never rejected as too large after the read.
const MAX_HEX_OBJECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_INDEX_CANDIDATES: usize = 64;

const MAX_FONT_JSON_BYTES: usize = 256 * 1024;
const MAX_FONT_PROVIDER_DEPTH: usize = 8;
const FONT_JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: 24,
    max_nodes: 32_768,
    max_bytes: MAX_FONT_JSON_BYTES,
};

fn exact_i32(value: &JsonValue) -> Option<i32> {
    let n = value.as_f64()?;
    (n.is_finite() && n.fract() == 0.0 && n >= i32::MIN as f64 && n <= i32::MAX as f64)
        .then_some(n as i32)
}

fn exact_f32(value: &JsonValue) -> Option<f32> {
    let n = value.as_f64()?;
    (n.is_finite() && (-3.4e38..=3.4e38).contains(&n)).then_some(n as f32)
}

fn valid_resource_name(name: &str) -> bool {
    let (ns, path) = name.split_once(':').unwrap_or(("minecraft", name));
    !ns.is_empty()
        && !path.is_empty()
        && ns.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
        && path.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.' | b'/'))
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn resource_parts(name: &str) -> Option<(&str, &str)> {
    valid_resource_name(name).then(|| name.split_once(':').unwrap_or(("minecraft", name)))
}

fn texture_logical_path(file: &str) -> Option<String> {
    let (ns, path) = resource_parts(file)?;
    Some(format!("{ns}/textures/{path}"))
}

fn direct_logical_path(file: &str) -> Option<String> {
    let (ns, path) = resource_parts(file)?;
    Some(format!("{ns}/{path}"))
}

fn font_reference_logical(id: &str) -> Option<String> {
    let (ns, path) = resource_parts(id)?;
    Some(format!("{ns}/font/{path}.json"))
}

/// One parsed `size_overrides` entry from a `unihex` provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnihexSizeOverride {
    pub from: u32,
    pub to: u32,
    pub left: i32,
    pub right: i32,
}

/// Vanilla font-provider definition after JSON parsing. `Reference` is
/// retained by the raw parser and flattened by [`load_vanilla_font_definition`].
#[derive(Clone, Debug, PartialEq)]
pub enum VanillaFontProviderKind {
    Bitmap { file: String, height: i32, ascent: i32, chars: Vec<String> },
    Space { advances: BTreeMap<u32, f32> },
    Unihex { hex_file: String, size_overrides: Vec<UnihexSizeOverride> },
    Reference { id: String },
}

/// One provider plus Vanilla's font-option filter map.
#[derive(Clone, Debug, PartialEq)]
pub struct VanillaFontProvider {
    pub kind: VanillaFontProviderKind,
    pub filter: BTreeMap<String, bool>,
}

/// Parsed `assets/<ns>/font/<name>.json` document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VanillaFontDefinition {
    pub providers: Vec<VanillaFontProvider>,
}

// Vanilla accepts trailing commas in font JSON. Remove commas only when the
// next non-whitespace byte closes a container and the comma is outside quotes.
fn normalize_font_json(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut quoted = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if quoted {
            if escaped { escaped = false; }
            else if b == b'\\' { escaped = true; }
            else if b == b'"' { quoted = false; }
        } else if b == b'"' {
            quoted = true;
        } else if b == b',' && matches!(bytes[i + 1..].iter().copied().find(|b| !b.is_ascii_whitespace()), Some(b']' | b'}')) {
            continue;
        }
        out.push(b);
    }
    Some(out)
}

fn parse_font_json(bytes: &[u8]) -> Result<JsonValue, String> {
    let normalized = normalize_font_json(bytes).ok_or_else(|| "font JSON normalization failed".to_owned())?;
    let text = std::str::from_utf8(&normalized).map_err(|_| "font JSON is not UTF-8".to_owned())?;
    parse_json_with_limits(text, FONT_JSON_LIMITS, true).map_err(|e| e.to_string())
}

fn parse_codepoint(value: &JsonValue) -> Option<u32> {
    if let Some(text) = value.as_str() {
        let mut chars = text.chars();
        let cp = chars.next()?;
        return (chars.next().is_none()).then_some(cp as u32);
    }
    let n = exact_i32(value)?;
    (0..=0x10ffff).contains(&n).then_some(n as u32)
}

fn parse_filter(provider: &JsonValue) -> Option<BTreeMap<String, bool>> {
    let mut filter = BTreeMap::new();
    if let Some(object) = provider.get("filter").and_then(JsonValue::as_object) {
        for (key, value) in object {
            filter.insert(key.clone(), value.as_bool()?);
        }
    }
    Some(filter)
}

fn parse_font_provider(value: &JsonValue) -> Option<VanillaFontProvider> {
    let ty = value.get("type").and_then(JsonValue::as_str)?;
    let filter = parse_filter(value)?;
    let kind = match ty {
        "bitmap" => {
            let file = value.get("file").and_then(JsonValue::as_str)?.to_owned();
            let height = value.get("height").and_then(exact_i32).unwrap_or(8);
            let ascent = value.get("ascent").and_then(exact_i32)?;
            if ascent > height { return None; }
            let chars = value.get("chars").and_then(JsonValue::as_array)?;
            let chars: Option<Vec<String>> = chars.iter().map(|row| row.as_str().map(str::to_owned)).collect();
            let chars = chars?;
            if chars.is_empty() || chars.iter().any(|row| row.chars().count() != chars[0].chars().count()) {
                return None;
            }
            VanillaFontProviderKind::Bitmap { file, height, ascent, chars }
        }
        "space" => {
            let mut advances = BTreeMap::new();
            for (key, value) in value.get("advances").and_then(JsonValue::as_object)? {
                let mut chars = key.chars();
                let cp = chars.next()? as u32;
                if chars.next().is_some() { return None; }
                advances.insert(cp, exact_f32(value)?);
            }
            VanillaFontProviderKind::Space { advances }
        }
        "unihex" => {
            let hex_file = value.get("hex_file").and_then(JsonValue::as_str)?.to_owned();
            let mut size_overrides = Vec::new();
            if let Some(items) = value.get("size_overrides").and_then(JsonValue::as_array) {
                for item in items {
                    let from = parse_codepoint(item.get("from")?)?;
                    let to = parse_codepoint(item.get("to")?)?;
                    if from >= to { return None; }
                    size_overrides.push(UnihexSizeOverride {
                        from,
                        to,
                        left: exact_i32(item.get("left")?)?,
                        right: exact_i32(item.get("right")?)?,
                    });
                }
            }
            VanillaFontProviderKind::Unihex { hex_file, size_overrides }
        }
        "reference" => VanillaFontProviderKind::Reference {
            id: value.get("id").and_then(JsonValue::as_str)?.to_owned(),
        },
        _ => return None,
    };
    Some(VanillaFontProvider { kind, filter })
}

/// Parse a vanilla font JSON document without resolving `reference` providers.
pub fn parse_vanilla_font_definition(bytes: &[u8]) -> Result<VanillaFontDefinition, String> {
    let root = parse_font_json(bytes)?;
    let providers = root.get("providers").and_then(JsonValue::as_array).ok_or_else(|| "font JSON has no providers array".to_owned())?;
    let mut out = Vec::new();
    for provider in providers {
        if let Some(provider) = parse_font_provider(provider) {
            out.push(provider);
        }
    }
    Ok(VanillaFontDefinition { providers: out })
}

fn font_document(chain: &AssetPackChain, logical_path: &str) -> Option<Vec<u8>> {
    let primary = chain.read_asset(logical_path, MAX_FONT_JSON_BYTES)?;
    let primary_empty = parse_vanilla_font_definition(&primary).is_ok_and(|def| def.providers.is_empty());
    if !primary_empty {
        return Some(primary);
    }
    // The official JAR carries an empty include/unifont.json placeholder while
    // the large downloadable object carries the real provider list. Only an
    // empty primary falls through; non-empty JAR/pack documents always win.
    for source in chain.sources_high_to_low() {
        if let AssetPackSource::AssetObjectStore { root, index_id } = source {
            if let Some(bytes) = read_asset_object_store(root, index_id, logical_path, MAX_FONT_JSON_BYTES) {
                if parse_vanilla_font_definition(&bytes).is_ok_and(|def| !def.providers.is_empty()) {
                    return Some(bytes);
                }
            }
        }
    }
    Some(primary)
}

/// Vanilla `FontOption` state — the live `Options` set a `filter` block is
/// evaluated against.
///
/// Vanilla has exactly two options (`FontOption` = `flc`: `UNIFORM("uniform")`,
/// `JAPANESE_VARIANTS("jp")`), and `FontManager` builds the active set from the
/// live options each reload (`flb.b(Options)` offsets 0–59:
/// `options.forceUnicodeFont().get()` adds `flc.a`,
/// `options.japaneseGlyphVariants().get()` adds `flc.b`). `FontOption$Filter`
/// is then an AND over `options.contains(key) == value` (`flc$a.a`), so the
/// shipped `{"uniform": false}` on `include/default.json` drops every bitmap
/// provider when Force Unicode Font is on — that is how `uniform.json`'s
/// space+unifont provider set becomes the active font — and the shipped
/// `{"jp": true}` on `include/unifont.json`'s first provider is what makes
/// `unifont_jp.zip` (the JP ideograph forms) win over `unifont.zip`.
///
/// `Default` is the neutral both-off state; [`font_options`] resolves Vanilla's
/// locale-derived default and [`set_font_options`] overrides it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VanillaFontOptions {
    /// `options.forceUnicodeFont` — default `false`
    /// (`flb` reads `fgs.bm`, created with `iconst_0`).
    pub force_unicode_font: bool,
    /// `options.japaneseGlyphVariants` — default is
    /// `Locale.getDefault().getLanguage().equalsIgnoreCase("ja")`
    /// (`fgs.aG()`), so a Japanese host starts with the JP glyph variants on.
    pub japanese_glyph_variants: bool,
}

impl VanillaFontOptions {
    /// Vanilla's default option state for a host whose system language is
    /// `language` (an ISO-639 code such as `ja`): JP glyph variants on only
    /// for Japanese, Force Unicode Font off. This is `fgs`'s own formula, not a
    /// policy choice.
    pub fn for_language(language: &str) -> Self {
        Self {
            force_unicode_font: false,
            japanese_glyph_variants: language.eq_ignore_ascii_case("ja"),
        }
    }

    /// Vanilla default resolved from the host locale — the language part of
    /// `LC_ALL` / `LC_MESSAGES` / `LANG`, in that precedence. An unset or
    /// unparsable locale falls back to the neutral (both off) state, which the
    /// audit lists as vanilla's non-Japanese default.
    pub fn from_env() -> Self {
        let raw = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| std::env::var(key).ok())
            .unwrap_or_default();
        let language = raw
            .split(['_', '.', '@'])
            .next()
            .unwrap_or_default()
            .trim();
        Self::for_language(language)
    }

    fn flags(self) -> u8 {
        u8::from(self.force_unicode_font) | (u8::from(self.japanese_glyph_variants) << 1)
    }

    fn from_flags(flags: u8) -> Self {
        Self {
            force_unicode_font: flags & 1 != 0,
            japanese_glyph_variants: flags & 2 != 0,
        }
    }
}

/// Options not yet resolved from the host locale.
const FONT_OPTIONS_UNRESOLVED: u8 = 0x80;
static FONT_OPTION_FLAGS: AtomicU8 = AtomicU8::new(FONT_OPTIONS_UNRESOLVED);

/// Override the font-option state the loader evaluates provider filters
/// against — the seam `window.rs` calls when the Force Unicode Font or Japanese
/// glyph variants setting changes. Later probes re-resolve the chain, so a
/// change takes effect on the next [`try_load_local_minecraft_fonts_detailed`].
pub fn set_font_options(options: VanillaFontOptions) {
    FONT_OPTION_FLAGS.store(options.flags(), Ordering::Release);
}

/// The live font-option state: an explicit [`set_font_options`] value, else
/// Vanilla's locale-derived default ([`VanillaFontOptions::from_env`]).
pub fn font_options() -> VanillaFontOptions {
    let stored = FONT_OPTION_FLAGS.load(Ordering::Acquire);
    if stored & FONT_OPTIONS_UNRESOLVED != 0 {
        let resolved = VanillaFontOptions::from_env();
        FONT_OPTION_FLAGS.store(resolved.flags(), Ordering::Release);
        return resolved;
    }
    VanillaFontOptions::from_flags(stored)
}

/// Vanilla font-option filter evaluation. Only the two keys Vanilla knows
/// (`uniform` = Force Unicode Font, `jp` = Japanese glyph variants) can
/// match; a provider carrying an unknown key never activates, matching the
/// runtime option map's closed key set.
pub fn font_provider_enabled(
    filter: &BTreeMap<String, bool>,
    force_uniform: bool,
    japanese_variants: bool,
) -> bool {
    filter.iter().all(|(key, want)| match key.as_str() {
        "uniform" => force_uniform == *want,
        "jp" => japanese_variants == *want,
        _ => false,
    })
}

/// [`font_provider_enabled`] against a live [`VanillaFontOptions`] value.
fn options_allow(filter: &BTreeMap<String, bool>, options: VanillaFontOptions) -> bool {
    font_provider_enabled(
        filter,
        options.force_unicode_font,
        options.japanese_glyph_variants,
    )
}

fn flatten_font_document(
    chain: &AssetPackChain,
    logical_path: &str,
    options: VanillaFontOptions,
    visiting: &mut Vec<String>,
    out: &mut Vec<VanillaFontProvider>,
) {
    if visiting.len() >= MAX_FONT_PROVIDER_DEPTH || visiting.iter().any(|p| p == logical_path) {
        return;
    }
    let Some(bytes) = font_document(chain, logical_path) else { return; };
    let Ok(definition) = parse_vanilla_font_definition(&bytes) else { return; };
    visiting.push(logical_path.to_owned());
    for provider in definition.providers {
        match &provider.kind {
            VanillaFontProviderKind::Reference { id } => {
                // The reference's own filter gates the entire document it
                // pulls in (vanilla uses this for the force-unicode switch).
                if options_allow(&provider.filter, options) {
                    if let Some(reference) = font_reference_logical(id) {
                        flatten_font_document(chain, &reference, options, visiting, out);
                    }
                }
            }
            _ if options_allow(&provider.filter, options) => out.push(provider),
            _ => {}
        }
    }
    visiting.pop();
}

/// Load `minecraft/font/default.json` through the authoritative asset chain,
/// recursively flattening Vanilla `reference` providers with cycle/depth caps,
/// under the live font options ([`font_options`]).
pub fn load_vanilla_font_definition(chain: &AssetPackChain) -> Option<VanillaFontDefinition> {
    load_vanilla_font_definition_with_options(chain, font_options())
}

/// [`load_vanilla_font_definition`] with an explicit option state — the
/// reload path a settings toggle drives, and the deterministic form the tests
/// pin.
pub fn load_vanilla_font_definition_with_options(
    chain: &AssetPackChain,
    options: VanillaFontOptions,
) -> Option<VanillaFontDefinition> {
    let mut providers = Vec::new();
    flatten_font_document(
        chain,
        "minecraft/font/default.json",
        options,
        &mut Vec::new(),
        &mut providers,
    );
    (!providers.is_empty()).then_some(VanillaFontDefinition { providers })
}

/// Which provider family supplied one glyph metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaFontMetricProvider {
    Bitmap,
    Space,
    Unihex,
    /// No provider resolved the codepoint — Vanilla's `MissingGlyph`
    /// (`flj`), a solid `5 × 8` box advancing `6.0f`.
    Missing,
}

/// Vanilla `GlyphInfo.getBoldOffset()` default (`ezl.a()` → `fconst_1`).
pub const VANILLA_BOLD_OFFSET: f32 = 1.0;

/// Vanilla `GlyphInfo.getShadowOffset()` default (`ezl.b()` → `fconst_1`).
pub const VANILLA_SHADOW_OFFSET: f32 = 1.0;

/// Vanilla `UnihexProvider$Glyph` override of **both** offsets
/// (`fls$d.a()` and `fls$d.b()` → `ldc 0.5f`): a bold unifont glyph advances
/// `advance + 0.5` and its shadow sits half a pixel down-right.
pub const VANILLA_UNIHEX_OFFSET: f32 = 0.5;

/// Largest advance Vanilla accepts from a provider glyph
/// (`FontSet.isAdvanceInvalid` = `fld.b(ezl)` offsets 0–47: `advance < 0` or
/// `advance > 32` — checked for both the plain and the bold advance).
pub const VANILLA_MAX_GLYPH_ADVANCE: f32 = 32.0;

/// Vanilla `MissingGlyph.getAdvance()` (`flj.getAdvance()` =
/// `getWidth() + 1` over the `5 × 8` MISSING face).
pub const VANILLA_MISSING_GLYPH_ADVANCE: f32 = 6.0;

/// Vanilla `MissingGlyph` box in scale-1 pixels — `flj.d()`, the solid MISSING
/// face, not a hollow 8×8 tile.
pub const VANILLA_MISSING_GLYPH_BOX: (u32, u32) = (5, 8);

/// Vanilla-exact glyph metric. Bitmap advances implement the 1.21.1
/// `0.5 + ink_width * scale` truncation plus one pixel; unihex implements
/// `(right-left+1)/2+1`; space uses the provider's float verbatim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaGlyphMetric {
    pub codepoint: u32,
    pub advance: f32,
    pub ascent: Option<i32>,
    pub ink_box: Option<(i32, i32)>,
    pub provider: VanillaFontMetricProvider,
    /// Index of the winning provider in the flattened definition order — the
    /// provenance the glyph sheet is baked from. `u8::MAX` for a missing glyph.
    pub provider_rank: u8,
    /// Vanilla `getBoldOffset()`: the x offset of the bold second draw and the
    /// extra advance a bold glyph takes (`ezl.a(boolean)`).
    pub bold_offset: f32,
    /// Vanilla `getShadowOffset()`: the drop-shadow displacement of this
    /// glyph (`ezl.b()`); `0.5` for a unifont glyph, `1.0` otherwise.
    pub shadow_offset: f32,
}

impl VanillaGlyphMetric {
    /// Vanilla's marker for "no provider resolves this codepoint": the
    /// MISSING face, advance `6.0f`, no ink box.
    pub const fn missing(codepoint: u32) -> Self {
        Self {
            codepoint,
            advance: VANILLA_MISSING_GLYPH_ADVANCE,
            ascent: None,
            ink_box: None,
            provider: VanillaFontMetricProvider::Missing,
            provider_rank: u8::MAX,
            bold_offset: VANILLA_BOLD_OFFSET,
            shadow_offset: VANILLA_SHADOW_OFFSET,
        }
    }

    /// `true` when this glyph paints ink at all. A `space` provider glyph
    /// carries no ink box (`ezl$a.bake` returns `EmptyGlyph`, and
    /// `fhx$b.accept` skips the draw for it), so a zero-advance codepoint such
    /// as U+200C advances nothing **and** paints nothing instead of a tofu box.
    pub fn paints_ink(&self) -> bool {
        self.ink_box.is_some()
    }

    /// Vanilla `GlyphInfo.getAdvance(boolean bold)` (`ezl.a(boolean)`):
    /// `getAdvance() + (bold ? getBoldOffset() : 0.0f)`, deliberately
    /// **unrounded** — the string total is what gets ceiled.
    pub fn advance_for(&self, bold: bool) -> f32 {
        self.advance + if bold { self.bold_offset } else { 0.0 }
    }

    /// Whether Vanilla keeps this provider glyph or keeps looking
    /// (`FontSet.isAdvanceInvalid`): the plain and the bold advance must both
    /// land in `[0, 32]`.
    pub fn advance_valid(&self) -> bool {
        valid_advance(self.advance) && valid_advance(self.advance_for(true))
    }
}

/// Vanilla's `[0, 32]` glyph-advance validity window.
fn valid_advance(advance: f32) -> bool {
    advance.is_finite() && (0.0..=VANILLA_MAX_GLYPH_ADVANCE).contains(&advance)
}

/// Vanilla `Mth.ceil(float)` (`ayo.f` offsets 0–17): truncate, then add one
/// when the value had a fractional part. Positive-input equivalent of
/// `f32::ceil`, spelled the way the bytecode does it.
pub fn vanilla_ceil(value: f32) -> i32 {
    let truncated = value as i32;
    truncated + i32::from(value > truncated as f32)
}

/// Italic shear offsets of a glyph box's top and bottom edges, in pixels
/// (`BakedGlyph.render` = `flh.a(boolean italic, …)` offsets 32–68):
///
/// ```text
/// top    = italic ? 1.0f - 0.25f * up   : 0.0f
/// bottom = italic ? 1.0f - 0.25f * down : 0.0f
/// ```
///
/// so a 8-px-tall box leans 2 px over its height (0.25 px of x per px of y),
/// applied per vertex — a shear, not a matrix skew.
pub fn vanilla_italic_shear(italic: bool, up: f32, down: f32) -> (f32, f32) {
    if italic {
        (1.0 - 0.25 * up, 1.0 - 0.25 * down)
    } else {
        (0.0, 0.0)
    }
}

/// Vanilla's two 1-px horizontal text rules (`BakedGlyph.Effect` quads queued
/// by `fhx$b.accept`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaTextRule {
    /// `Style.isStrikethrough` (`xw.d()`): band `y + 3.5 .. y + 4.5`.
    Strikethrough,
    /// `Style.isUnderlined` (`xw.e()`): band `y + 8.0 .. y + 9.0`, i.e. the
    /// bottom edge of the 9-px line.
    Underline,
}

/// One rule band in text space: `y` grows downward from the line top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaRuleBand {
    /// Left edge — one pixel left of the pen (`pen - 1.0`).
    pub left: f32,
    /// Top edge (the larger `y` of the pair).
    pub top: f32,
    /// Right edge — the pen plus the glyph's **bold** advance.
    pub right: f32,
    /// Bottom edge, exactly 1 px above `top`.
    pub bottom: f32,
}

impl VanillaTextRule {
    /// Vertical offset of the band's lower edge below the line top, in px
    /// (`ldc 4.5f` / `ldc 9.0f` in `fhx$b.accept`).
    pub fn lower_edge(self) -> f32 {
        match self {
            Self::Strikethrough => 4.5,
            Self::Underline => 9.0,
        }
    }

    /// The rule quad for one glyph: `(pen - 1, line_top + 4.5|9.0)` to
    /// `(pen + advance, that − 1.0)`, displaced by `dropShadow`'s offset the
    /// same way the glyph itself is (offsets 293–373 for strikethrough,
    /// 383–442 for underline).
    pub fn band(
        self,
        pen_x: f32,
        line_top: f32,
        advance: f32,
        shadow_offset: f32,
    ) -> VanillaRuleBand {
        let top = line_top + shadow_offset + self.lower_edge();
        VanillaRuleBand {
            left: pen_x + shadow_offset - 1.0,
            top,
            right: pen_x + shadow_offset + advance,
            bottom: top - 1.0,
        }
    }
}

/// Vanilla `Font` line advance in logical pixels: 9 px per line, so stacked
/// labels never touch. The UI crate publishes the same value as
/// [`megu_ui::draw::line_height`] / [`megu_ui::vanilla_metrics::FONT_LINE_HEIGHT`].
pub const VANILLA_LINE_HEIGHT: u32 = 9;

/// First-provider-wins glyph metric table for one flattened font definition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VanillaFontMetrics {
    pub glyphs: BTreeMap<u32, VanillaGlyphMetric>,
}

impl VanillaFontMetrics {
    pub fn glyph(&self, c: char) -> Option<&VanillaGlyphMetric> { self.glyphs.get(&(c as u32)) }
    pub fn advance(&self, c: char) -> Option<f32> { self.glyph(c).map(|g| g.advance) }

    /// The metric Vanilla's `FontSet.getGlyphInfo` hands back for `c`:
    /// the resolved provider glyph, or the `MissingGlyph` metric when no
    /// provider claims the codepoint.
    pub fn resolve(&self, c: char) -> VanillaGlyphMetric {
        self.glyph(c)
            .copied()
            .unwrap_or_else(|| VanillaGlyphMetric::missing(c as u32))
    }

    /// Vanilla `GlyphInfo.getAdvance(bold)` for `c` — the unrounded float pen,
    /// missing glyph included.
    pub fn advance_of(&self, c: char, bold: bool) -> f32 {
        self.resolve(c).advance_for(bold)
    }

    /// `Font.width`'s accumulator (`StringSplitter.a(String)`): the plain sum
    /// of the float advances, **not** rounded per glyph.
    ///
    /// Every codepoint is measured through [`Self::resolve`], so an uncovered
    /// one contributes the missing glyph's `6.0f` — including `'\n'`, which
    /// Vanilla's `drawInBatch` path also looks up as a glyph (multi-line layout
    /// is the separate `Font.split` / `StringSplitter` line-break path, not
    /// this measurement).
    pub fn run_width(&self, text: &str, bold: bool) -> f32 {
        text.chars().map(|c| self.advance_of(c, bold)).sum()
    }

    /// Vanilla `Font.width(String)` (`fhx.b(String)` → `Mth.ceil` over the
    /// accumulated floats): the per-glyph advances accumulate first and only
    /// the total is ceiled, so two `4.4f`-wide glyphs measure `9`, not `8`.
    pub fn string_width(&self, text: &str, bold: bool) -> u32 {
        vanilla_ceil(self.run_width(text, bold)).max(0) as u32
    }

    /// Vanilla `Font.width(String)` for a legacy `§`-formatted string: the
    /// styled spans from [`parse_legacy_formatting`] are measured with the
    /// style's bold offset, floats accumulate, and the whole string is ceiled
    /// once.
    pub fn formatted_width(&self, text: &str) -> u32 {
        let total: f32 = parse_legacy_formatting(text)
            .iter()
            .map(|span| self.run_width(&span.text, span.style.bold))
            .sum();
        vanilla_ceil(total).max(0) as u32
    }

    /// Line advance in logical pixels — always [`VANILLA_LINE_HEIGHT`].
    pub fn line_height(&self) -> u32 {
        VANILLA_LINE_HEIGHT
    }

    /// Convert the metric machine into the UI crate's installed advance table.
    ///
    /// This is the painter's **integer** pen, and it is deliberately the
    /// narrowest faithful projection of Vanilla's float pen: a provider advance
    /// that is not already integral is published as its ceiling
    /// ([`vanilla_ceil`]), so the integer pen is never narrower than Vanilla's
    /// and consecutive glyphs cannot overlap. Vanilla itself accumulates floats
    /// and ceils only the string total ([`Self::string_width`], the
    /// authoritative measurement); the two agree for every advance the shipped
    /// providers produce, because all three `bitmap` grids run at scale 1 and
    /// unihex/space advances are integers, and they differ only for a pack that
    /// declares a fractional `space` advance.
    ///
    /// Every resolved codepoint is published, including a `bitmap` cell with no
    /// ink — Vanilla registers those too, and their advance
    /// `int(0.5 + 0 * scale) + 1 = 1` is what keeps the pen on the provider's
    /// own grid. A zero-advance `space` codepoint (U+200C) is published as `0`
    /// so the pen does not move; the painter must skip its draw entirely
    /// ([`VanillaGlyphMetric::paints_ink`] is `false`).
    pub fn text_metrics(&self) -> megu_ui::draw::TextMetrics {
        let mut out = megu_ui::draw::TextMetrics::with_line_height(self.line_height());
        for (&codepoint, metric) in &self.glyphs {
            let Some(c) = char::from_u32(codepoint) else {
                continue;
            };
            let advance = vanilla_ceil(metric.advance);
            if advance < 0 {
                continue;
            }
            out = out.with_advance(c, advance as u32);
        }
        out
    }

    /// Publish [`text_metrics`](Self::text_metrics) to
    /// [`megu_ui::draw::install_text_metrics`] and report how many glyph
    /// advances went live.
    pub fn install_text_metrics(&self) -> usize {
        let metrics = self.text_metrics();
        let installed = metrics.len();
        megu_ui::draw::install_text_metrics(metrics);
        installed
    }
}

/// One glyph of a styled run, placed in Vanilla's unrounded float pen space.
///
/// This is what `Font.drawGlyph` receives per codepoint: the pen position of
/// the glyph's box origin, the (unrounded) advance the pen moves by, and — for
/// a bold glyph — the `x` of the second, y-unshifted draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaGlyphPlacement {
    pub codepoint: u32,
    /// Pen x of the glyph box origin, one glyph into the run.
    pub x: f32,
    /// `x + getBoldOffset()` when the style is bold (`fhx.a` offsets 23–50 draw
    /// the glyph a second time at that offset, same `y`), else `None`.
    pub bold_x: Option<f32>,
    /// `getAdvance(bold)` — unrounded, so a bold unifont glyph moves the pen
    /// `advance + 0.5`.
    pub advance: f32,
    pub metric: VanillaGlyphMetric,
}

/// Lay one styled run out the way `Font.drawGlyph` walks it: each glyph starts
/// at the accumulated float pen, a bold glyph draws twice (`x` and
/// `x + getBoldOffset()`), and the pen moves by the style's unrounded advance.
/// The starting pen is the caller's (`0.0` for a run at the text origin).
pub fn vanilla_glyph_placements(
    metrics: &VanillaFontMetrics,
    text: &str,
    style: VanillaTextStyle,
    pen_start: f32,
) -> Vec<VanillaGlyphPlacement> {
    let mut pen = pen_start;
    let mut out = Vec::with_capacity(text.chars().count());
    for c in text.chars() {
        let metric = metrics.resolve(c);
        let advance = metric.advance_for(style.bold);
        out.push(VanillaGlyphPlacement {
            codepoint: c as u32,
            x: pen,
            bold_x: style.bold.then_some(pen + metric.bold_offset),
            advance,
            metric,
        });
        pen += advance;
    }
    out
}

/// Vanilla's `§k` glyph pools (`FontSet` field `k`).
///
/// Every codepoint a provider resolves is bucketed by its **ceiled** plain
/// advance (`fld.a(List, Set, int)` adds `Mth.ceil(getAdvance(false))` → `cp`),
/// and an obfuscated run draws `pool.getInt(RNG.nextInt(pool.size()))` instead
/// of the real glyph (`FontSet.getRandomGlyph` = `fld.a(ezl)`). Two glyphs can
/// therefore only swap for one another when their ceiled advances are equal, so
/// the pen never moves differently from the character it replaced. Space
/// (`codepoint != 32` in `fhx$b.accept`) is exempt, and an empty or absent
/// bucket draws the MISSING glyph (`FontSet` field `e`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VanillaObfuscationPools {
    pools: BTreeMap<u32, Vec<u32>>,
}

/// What an obfuscated (`§k`) character draws on this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaObfuscatedGlyph {
    /// The character itself — a space is never substituted.
    Literal(u32),
    /// A stand-in from the same `ceil(advance)` bucket.
    Substituted(u32),
    /// No bucket covers this advance: Vanilla draws the MISSING glyph.
    Missing,
}

/// Vanilla's space codepoint, exempt from `§k` substitution.
const VANILLA_SPACE_CODEPOINT: u32 = 32;

impl VanillaObfuscationPools {
    /// Build the buckets from a resolved metric table — the same first-provider
    /// resolution the pen uses, so a bucket can only hold glyphs that are
    /// really installed.
    pub fn from_metrics(metrics: &VanillaFontMetrics) -> Self {
        let mut pools: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (&codepoint, metric) in &metrics.glyphs {
            if !metric.advance_valid() {
                continue;
            }
            let bucket = vanilla_ceil(metric.advance).max(0) as u32;
            pools.entry(bucket).or_default().push(codepoint);
        }
        Self { pools }
    }

    /// Codepoints whose ceiled plain advance equals `advance`'s.
    pub fn bucket(&self, advance: f32) -> &[u32] {
        let key = vanilla_ceil(advance).max(0) as u32;
        self.pools.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The glyph `codepoint` draws while obfuscated: itself when it is a space,
    /// a same-width bucket member otherwise. `rng` is the caller's fresh random
    /// value per glyph per frame — Vanilla holds one `RandomSource` per
    /// `FontSet` (`FontSet` static init `RandomSource.create()`) and calls
    /// `nextInt(pool.size())`, so the caller owns the RNG and this stays
    /// deterministic for tests.
    pub fn pick(&self, codepoint: u32, advance: f32, rng: u32) -> VanillaObfuscatedGlyph {
        if codepoint == VANILLA_SPACE_CODEPOINT {
            return VanillaObfuscatedGlyph::Literal(codepoint);
        }
        let pool = self.bucket(advance);
        match pool.len() {
            0 => VanillaObfuscatedGlyph::Missing,
            len => VanillaObfuscatedGlyph::Substituted(pool[(rng as usize) % len]),
        }
    }
}

fn bitmap_ink_width(rgba: &[u8], image_w: u32, cell_w: u32, cell_h: u32, col: u32, row: u32) -> u32 {
    for x in (0..cell_w).rev() {
        for y in 0..cell_h {
            let px = col * cell_w + x;
            let py = row * cell_h + y;
            let offset = (py * image_w + px) as usize * 4 + 3;
            if rgba.get(offset).copied().unwrap_or(0) != 0 {
                return x + 1;
            }
        }
    }
    0
}

/// First **valid** provider glyph wins, like Vanilla's `FontSet.getGlyphInfo0`:
/// a provider whose advance falls outside `[0, 32]` is skipped
/// (`FontSet.isAdvanceInvalid`) and a later provider may still claim the
/// codepoint. An earlier winner is never displaced by a later valid one.
fn insert_metric(metrics: &mut VanillaFontMetrics, metric: VanillaGlyphMetric) {
    match metrics.glyphs.entry(metric.codepoint) {
        Entry::Vacant(slot) => {
            slot.insert(metric);
        }
        Entry::Occupied(mut slot) => {
            if !slot.get().advance_valid() && metric.advance_valid() {
                slot.insert(metric);
            }
        }
    }
}

fn bitmap_metrics(
    metrics: &mut VanillaFontMetrics,
    file: &str,
    height: i32,
    ascent: i32,
    chars: &[String],
    png: &[u8],
    provider_rank: u8,
) {
    let Some(logical) = texture_logical_path(file) else { return; };
    let _ = logical;
    let Ok((image_w, image_h, rgba)) = decode_png_rgba(png) else { return; };
    let rows = chars.len() as u32;
    let cols = chars[0].chars().count() as u32;
    if rows == 0 || cols == 0 { return; }
    let cell_w = image_w / cols;
    let cell_h = image_h / rows;
    if cell_w == 0 || cell_h == 0 { return; }
    let scale = height as f32 / cell_h as f32;
    for (row, text) in chars.iter().enumerate() {
        for (col, cp) in text.chars().enumerate() {
            let cp = cp as u32;
            if cp == 0 { continue; }
            let ink = bitmap_ink_width(&rgba, image_w, cell_w, cell_h, col as u32, row as u32);
            let advance = ((0.5f32 + ink as f32 * scale) as i32 + 1) as f32;
            insert_metric(metrics, VanillaGlyphMetric {
                codepoint: cp,
                advance,
                ascent: Some(ascent),
                ink_box: Some((0, ink as i32)),
                provider: VanillaFontMetricProvider::Bitmap,
                provider_rank,
                bold_offset: VANILLA_BOLD_OFFSET,
                shadow_offset: VANILLA_SHADOW_OFFSET,
            });
        }
    }
}

fn hex_nibble(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some(u32::from(b - b'0')),
        b'a'..=b'f' => Some(u32::from(b - b'a' + 10)),
        b'A'..=b'F' => Some(u32::from(b - b'A' + 10)),
        _ => None,
    }
}

fn parse_unihex_line(line: &str) -> Option<(u32, i32, i32)> {
    let (cp_text, bits) = line.trim().split_once(':')?;
    // Vanilla `fls.a(InputStream, fls$h)` spells a codepoint with exactly 4, 5
    // or 6 hex digits — the BMP, plane 1 and plane 2/16 forms — so a
    // supplementary-plane glyph measures exactly like a BMP one. A value no
    // `char` can hold (a UTF-16 surrogate or one past `10FFFF`) contributes no
    // metric: nothing in Megu can address it, and a metric is only meaningful
    // for a codepoint the pen can actually be asked to draw. The art loader
    // (`GlyphAtlas::load_unifont_hex_with_overrides`) rejects such a line as
    // malformed pack input; this pass has no error channel, so it skips it —
    // both passes agree that the codepoint never reaches a renderer.
    if !(4..=6).contains(&cp_text.len()) { return None; }
    let cp = u32::from_str_radix(cp_text, 16).ok()?;
    char::from_u32(cp)?;
    // One owner for the accepted row classes: `megu_ui::font_cjk` decides which
    // hex lengths are a Vanilla row class and how many pixels a row spans, so
    // this metric pass cannot accept a line the art loader rejects — or reject
    // one it loads. Vanilla `UnihexProvider.readFromStream` accepts exactly
    // 32/64/96/128 nibbles (8/16/24/32-px rows, always 16 rows tall).
    let pixels = usize::from(megu_ui::font_cjk::unihex_row_pixels(bits.len())?);
    let digits_per_row = pixels / 4;
    let mut combined = 0u32;
    for row in 0..16 {
        let mut bits32 = 0u32;
        for index in 0..digits_per_row {
            bits32 = (bits32 << 4) | hex_nibble(bits.as_bytes()[row * digits_per_row + index])?;
        }
        combined |= bits32 << (32 - pixels);
    }
    let (left, right) = if combined == 0 {
        (0, pixels as i32)
    } else {
        (combined.leading_zeros() as i32, (32 - combined.trailing_zeros() - 1) as i32)
    };
    Some((cp, left, right))
}

/// Vanilla `UnihexProvider$Glyph.getAdvance()` = `(right - left + 1) / 2 + 1`
/// with integer division.
///
/// The formula has exactly one owner — [`megu_ui::font_cjk::unihex_advance_span`],
/// in the crate that also owns the crop and the painted box — so the metric
/// pass and the painter cannot drift apart.
fn unihex_advance(left: i32, right: i32) -> f32 {
    megu_ui::font_cjk::unihex_advance_span((right - left + 1).max(0) as u32) as f32
}

fn unihex_metrics(
    metrics: &mut VanillaFontMetrics,
    zip_bytes: &[u8],
    overrides: &[UnihexSizeOverride],
    provider_rank: u8,
) {
    let Ok(mut layer) = AssetLayer::from_bytes(zip_bytes, false, |name| name.ends_with(".hex")) else { return; };
    let names = layer.names().to_vec();
    let mut bounds = BTreeMap::<u32, (i32, i32)>::new();
    for name in names {
        let Ok(bytes) = layer.read(&name, MAX_HEX_OBJECT_BYTES) else { continue; };
        let Ok(text) = String::from_utf8(bytes) else { continue; };
        for line in text.lines() {
            if line.trim().is_empty() { continue; }
            if let Some((cp, left, right)) = parse_unihex_line(line) {
                bounds.insert(cp, (left, right));
            }
        }
    }
    for (cp, (mut left, mut right)) in bounds {
        if let Some(override_range) = overrides.iter().find(|r| cp >= r.from && cp <= r.to) {
            left = override_range.left;
            right = override_range.right;
        }
        insert_metric(metrics, VanillaGlyphMetric {
            codepoint: cp,
            advance: unihex_advance(left, right),
            ascent: None,
            ink_box: Some((left, right)),
            provider: VanillaFontMetricProvider::Unihex,
            provider_rank,
            bold_offset: VANILLA_UNIHEX_OFFSET,
            shadow_offset: VANILLA_UNIHEX_OFFSET,
        });
    }
}

/// Compute the exact metric table for a flattened font definition through
/// the same asset chain. Earlier providers win per codepoint, like Vanilla.
///
/// This is the one resolution pass the whole font pipeline shares: the
/// installed advance table and the baked glyph sheet both read it, so the pen
/// and the art can never disagree about which provider owns a codepoint.
pub fn compute_vanilla_font_metrics(definition: &VanillaFontDefinition, chain: &AssetPackChain) -> VanillaFontMetrics {
    let mut metrics = VanillaFontMetrics::default();
    for (index, provider) in definition.providers.iter().enumerate() {
        let provider_rank = index.min(u8::MAX as usize) as u8;
        match &provider.kind {
            VanillaFontProviderKind::Bitmap { file, height, ascent, chars } => {
                if let Some(logical) = texture_logical_path(file) {
                    if let Some(bytes) = chain.read_asset(&logical, 32 * 1024 * 1024) {
                        bitmap_metrics(
                            &mut metrics,
                            file,
                            *height,
                            *ascent,
                            chars,
                            &bytes,
                            provider_rank,
                        );
                    }
                }
            }
            VanillaFontProviderKind::Space { advances } => {
                for (&cp, &advance) in advances {
                    insert_metric(&mut metrics, VanillaGlyphMetric {
                        codepoint: cp,
                        advance,
                        ascent: None,
                        ink_box: None,
                        provider: VanillaFontMetricProvider::Space,
                        provider_rank,
                        bold_offset: VANILLA_BOLD_OFFSET,
                        shadow_offset: VANILLA_SHADOW_OFFSET,
                    });
                }
            }
            VanillaFontProviderKind::Unihex { hex_file, size_overrides } => {
                if let Some(logical) = direct_logical_path(hex_file) {
                    if let Some(bytes) = chain.read_asset(&logical, MAX_HEX_OBJECT_BYTES) {
                        unihex_metrics(&mut metrics, &bytes, size_overrides, provider_rank);
                    }
                }
            }
            VanillaFontProviderKind::Reference { .. } => {}
        }
    }
    // A codepoint whose every provider declares an out-of-window advance
    // resolves to nothing usable: Vanilla wraps it in `MissingGlyph`
    // (`new fld$a(fallback, MissingGlyph.INSTANCE)`), so it must not keep the
    // rejected provider's advance here either. Dropping the entry makes
    // `resolve` hand back the MISSING metric and keeps the sheet from baking
    // the rejected cell.
    metrics.glyphs.retain(|_, metric| metric.advance_valid());
    metrics
}

/// Vanilla's default text shadow displacement at scale 1: one logical pixel
/// down and right.
pub const VANILLA_TEXT_SHADOW_OFFSET: [i32; 2] = [1, 1];

/// Vanilla's 25 % shadow colour (`Font$TextRenderOutput` ctor offsets 31–43 and
/// 46–123): each channel is normalised to `channel / 255.0f`, multiplied by
/// `0.25f`, and stored as a float — the 8-bit result is therefore
/// `floor(channel / 4)`, which is exactly `(c & 0xfc) >> 2`. The mask is the
/// integer form of the bytecode formula, not an invented one; the alpha
/// channel is **not** scaled.
pub fn vanilla_text_shadow_color(rgb: [u8; 3]) -> [u8; 3] {
    [(rgb[0] & 0xfc) >> 2, (rgb[1] & 0xfc) >> 2, (rgb[2] & 0xfc) >> 2]
}

/// Mutable legacy-formatting state produced by `§` codes. Color resets all
/// styles; `§r` resets color and styles together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VanillaTextStyle {
    pub color: Option<[u8; 3]>,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    pub obfuscated: bool,
}

/// One plain-text span and the style active while rendering it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VanillaFormattedSpan {
    pub text: String,
    pub style: VanillaTextStyle,
}

const LEGACY_COLORS: [u32; 16] = [
    0x000000, 0x0000aa, 0x00aa00, 0x00aaaa, 0xaa0000, 0xaa00aa, 0xffaa00, 0xaaaaaa,
    0x555555, 0x5555ff, 0x55ff55, 0x55ffff, 0xff5555, 0xff55ff, 0xffff55, 0xffffff,
];

fn rgb24(rgb: u32) -> [u8; 3] { [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8] }

/// Parse Vanilla legacy `§` formatting into styled spans. Recognized color
/// codes clear every active style, style codes accumulate, `§r` resets, and
/// unrecognized pairs remain literal text — the original pair, byte for byte:
/// `§Z` stays `§Z`, because the case-fold is only the *lookup* key. Lowercasing
/// the emitted character (what this did before) rewrote the payload and made
/// this parser disagree with `megu_ui::draw::styled_chars`, which keeps the
/// pair literal for both painters.
pub fn parse_legacy_formatting(text: &str) -> Vec<VanillaFormattedSpan> {
    let mut spans = Vec::new();
    let mut style = VanillaTextStyle::default();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '§' {
            current.push(c);
            continue;
        }
        let Some(emitted) = chars.next() else {
            current.push('§');
            break;
        };
        let code = emitted.to_ascii_lowercase();
        let mut next_style = style;
        let recognized = match code {
            '0'..='9' | 'a'..='f' => {
                let digit = code.to_digit(16).unwrap_or(0) as usize;
                next_style = VanillaTextStyle { color: Some(rgb24(LEGACY_COLORS[digit])), ..VanillaTextStyle::default() };
                true
            }
            'l' => { next_style.bold = true; true }
            'o' => { next_style.italic = true; true }
            'n' => { next_style.underlined = true; true }
            'm' => { next_style.strikethrough = true; true }
            'k' => { next_style.obfuscated = true; true }
            'r' => { next_style = VanillaTextStyle::default(); true }
            _ => false,
        };
        if recognized {
            if !current.is_empty() {
                spans.push(VanillaFormattedSpan { text: std::mem::take(&mut current), style });
            }
            style = next_style;
        } else {
            current.push('§');
            current.push(emitted);
        }
    }
    if !current.is_empty() {
        spans.push(VanillaFormattedSpan { text: current, style });
    }
    spans
}

fn safe_index_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.contains(['/', '\\', '\0'])
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Assets-store roots scanned for `indexes/` + `objects/`, in priority
/// order: the explicit `--assetsDir`, then the game dir's own `assets/`
/// (the `.minecraft` layout), then Megu's bootstrap cache.
fn candidate_assets_roots(paths: &SessionPaths) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = &paths.assets_dir {
        out.push(dir.clone());
    }
    if let Some(dir) = &paths.game_dir {
        out.push(dir.join("assets"));
    }
    if let Some(cache) = default_vanilla_cache_dir() {
        out.push(cache.join("assets"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        out.push(home.join(".minecraft").join("assets"));
    }
    out
}

/// Parse `(asset key, sha1 hash)` pairs for every `minecraft/font/…`
/// entry in an `indexes/*.json` blob. The index format is a flat
/// `{"objects": {"<path>": {"hash": "<sha1>", "size": n}}}` map — this
/// is a bounded substring scan, not a JSON parser, and it only accepts
/// keys that end `.hex` or `.zip` so a hostile index cannot make us
/// open arbitrary object names.
fn font_asset_hashes(json: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(off) = json[pos..]
        .windows(b"\"minecraft/font/".len())
        .position(|w| w == b"\"minecraft/font/")
    {
        let start = pos + off + 1;
        pos = start + 1;
        let Some(end) = json[start..].iter().position(|&b| b == b'"') else {
            break;
        };
        let key = &json[start..start + end];
        let Ok(key) = std::str::from_utf8(key) else {
            continue;
        };
        if !(key.starts_with("minecraft/font/") && key.contains("unifont"))
            || !(key.ends_with(".hex") || key.ends_with(".zip"))
        {
            continue;
        }
        // The `"hash"` member follows the key within its object literal;
        // bound the lookahead so a malformed index cannot skip ahead.
        let window_end = (start + end + 512).min(json.len());
        let window = &json[start + end..window_end];
        let Some(hash_off) = window
            .windows(b"\"hash\"".len())
            .position(|w| w == b"\"hash\"")
        else {
            continue;
        };
        let after = &window[hash_off + b"\"hash\"".len()..];
        let Some(colon) = after.iter().position(|&b| b == b':') else {
            continue;
        };
        let after = &after[colon + 1..];
        let Some(q0) = after.iter().position(|&b| b == b'"') else {
            continue;
        };
        let after = &after[q0 + 1..];
        let Some(q1) = after.iter().position(|&b| b == b'"') else {
            continue;
        };
        let hash = &after[..q1];
        if hash.len() == 40 && hash.iter().all(|b| b.is_ascii_hexdigit()) {
            out.push((key.to_owned(), String::from_utf8_lossy(hash).into_owned()));
        }
    }
    out
}

/// Asset indexes to scan, best first: the explicit `--assetIndex`
/// (e.g. `17` for 1.21.1), then every other `indexes/*.json` newest
/// numeric id first.
fn index_files(root: &Path, paths: &SessionPaths) -> Vec<PathBuf> {
    let dir = root.join("indexes");
    let mut out = Vec::new();
    if let Some(id) = &paths.asset_index {
        if safe_index_id(id) {
            let f = dir.join(format!("{id}.json"));
            if f.is_file() {
                out.push(f);
            }
        }
    }
    let mut rest: Vec<(u64, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let id = p
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            (id, p)
        })
        // Bound directory admission before sorting, then keep the newest
        // numeric candidates rather than whichever names readdir returned first.
        .take(MAX_INDEX_CANDIDATES * 16)
        .collect();
    rest.sort_by_key(|a| std::cmp::Reverse(a.0));
    rest.truncate(MAX_INDEX_CANDIDATES);
    for (_, p) in rest {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Read one Unifont `.hex` blob out of an `objects/<hh>/<hash>` store
/// entry — either directly (`.hex` key) or from the first `.hex` member
/// inside the pack zip, all in memory.
fn read_hex_objects(path: &Path, is_zip: bool) -> Vec<String> {
    if is_zip {
        let Ok((entries, _)) = read_selected_entries(path, |n| n.ends_with(".hex")) else {
            return Vec::new();
        };
        entries
            .into_iter()
            .filter_map(|entry| String::from_utf8(entry.bytes).ok())
            .collect()
    } else {
        read_bounded_file(path, MAX_HEX_OBJECT_BYTES)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .into_iter()
            .collect()
    }
}

/// Patch preference for `unifont_all_no_pua` (base coverage) vs
/// `unifont_jp_patch` (glyph overrides): the base absorbs first, patches
/// last, mirroring the vanilla font provider chain.
fn unifont_pack_rank(key: &str) -> u8 {
    if key.contains("all_no_pua") {
        0
    } else if key.contains("jp_patch") {
        1
    } else {
        2
    }
}

/// Count of probes that had to fall back to the legacy index-key Unifont scan
/// because the flattened default-font chain carried no readable `unihex`
/// provider. Vanilla never takes such a path, so a non-zero value means the
/// install is missing `include/unifont.json` / its pack object — visible for
/// diagnostics instead of silently substituting art.
static UNIFONT_FALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);

/// How many probes used the index-key Unifont fallback (the counter behind
/// that path). Zero on a complete vanilla install.
pub fn unifont_fallback_count() -> u64 {
    UNIFONT_FALLBACK_COUNT.load(Ordering::Acquire)
}

fn record_unifont_fallback() {
    UNIFONT_FALLBACK_COUNT.fetch_add(1, Ordering::AcqRel);
}

/// Split one `hex_file` object into `.hex` payload texts — either the payload
/// itself (a bare `.hex` asset) or every `.hex` member of the pack zip.
fn hex_payloads(bytes: &[u8]) -> Vec<String> {
    if bytes.starts_with(b"PK\x03\x04") {
        let Ok(mut layer) = AssetLayer::from_bytes(bytes, false, |name| name.ends_with(".hex"))
        else {
            return Vec::new();
        };
        let names = layer.names().to_vec();
        let mut out = Vec::new();
        for name in names {
            if let Ok(payload) = layer.read(&name, MAX_HEX_OBJECT_BYTES) {
                if let Ok(text) = String::from_utf8(payload) {
                    out.push(text);
                }
            }
        }
        out
    } else {
        String::from_utf8(bytes.to_vec())
            .map(|text| vec![text])
            .unwrap_or_default()
    }
}

/// Vanilla `unihex` `size_overrides` in the art crate's shape. The fields are
/// byte-masked exactly like `fls$c.a(left, right)` packs them
/// (`((left & 255) << 8) | (right & 255)`).
fn unihex_ink_overrides(overrides: &[UnihexSizeOverride]) -> Vec<megu_ui::font_cjk::UnihexInkOverride> {
    overrides
        .iter()
        .map(|row| megu_ui::font_cjk::UnihexInkOverride {
            from: row.from,
            to: row.to,
            left: (row.left & 0xff) as u8,
            right: (row.right & 0xff) as u8,
        })
        .collect()
}

/// Load the art of every `unihex` provider in the flattened font chain.
///
/// The provider chain is the same resolution the metric pass uses: a codepoint
/// is claimed only when `metrics` assigned it to *this* provider, so a JP pack
/// listed ahead of the base pack (the shipped `{"jp": true}` provider) wins
/// exactly where Vanilla's first-wins chain says it does, and the provider's
/// own `size_overrides` reach the ink crop. This replaces the index-key
/// substring scan as the primary art source — that scan cannot see filters or
/// overrides and produced a second, disagreeing answer to "which pack owns this
/// codepoint".
fn load_unihex_fonts(
    chain: &AssetPackChain,
    definition: Option<&VanillaFontDefinition>,
    metrics: Option<&VanillaFontMetrics>,
    atlas: &mut GlyphAtlas,
) -> bool {
    let Some(definition) = definition else {
        return false;
    };
    let mut loaded_any = false;
    for (provider_rank, provider) in definition.providers.iter().enumerate() {
        let provider_rank = provider_rank.min(u8::MAX as usize) as u8;
        let VanillaFontProviderKind::Unihex { hex_file, size_overrides } = &provider.kind else {
            continue;
        };
        let Some(logical) = direct_logical_path(hex_file) else { continue; };
        let Some(bytes) = chain.read_asset(&logical, MAX_HEX_OBJECT_BYTES) else { continue; };
        let overrides = unihex_ink_overrides(size_overrides);
        for text in hex_payloads(&bytes) {
            let Ok(pack) = GlyphAtlas::load_unifont_hex_with_overrides(&text, &overrides) else {
                continue;
            };
            for (codepoint, glyph) in pack.glyphs() {
                let owns = metrics.is_none_or(|metrics| {
                    metrics.glyphs.get(&codepoint).is_some_and(|metric| {
                        metric.provider == VanillaFontMetricProvider::Unihex
                            && metric.provider_rank == provider_rank
                    })
                });
                let Some(c) = char::from_u32(codepoint) else { continue; };
                if !owns {
                    continue;
                }
                atlas.insert_unifont(c, glyph);
                loaded_any = true;
            }
        }
    }
    loaded_any
}

/// Hydrate Unifont glyphs from the given assets object-store roots.
///
/// This is the legacy index-key scan and only runs when the flattened chain has
/// no readable `unihex` provider (see [`unifont_fallback_count`]). It cannot see
/// a provider's `filter` or `size_overrides`, so the CJK blocks keep their own
/// ink span here instead of the forced `0..=15` — the one parity difference the
/// fallback carries, which is why the primary path is the provider chain.
fn load_unifont_packs(
    paths: &SessionPaths,
    assets_roots: &[PathBuf],
    atlas: &mut GlyphAtlas,
) -> bool {
    let mut loaded_any = false;
    for root in assets_roots {
        for index in index_files(root, paths) {
            let Ok(json) = read_bounded_file(&index, MAX_INDEX_JSON_BYTES as usize) else {
                continue;
            };
            let mut entries = font_asset_hashes(&json);
            if entries.is_empty() {
                continue;
            }
            entries.sort_by_key(|(key, _)| unifont_pack_rank(key));
            entries.dedup_by(|a, b| a.1 == b.1);
            for (key, hash) in entries {
                let obj = root.join("objects").join(&hash[..2]).join(&hash);
                for hex in read_hex_objects(&obj, key.ends_with(".zip")) {
                    if let Ok(pack) = GlyphAtlas::load_unifont_hex(&hex) {
                        atlas.absorb(pack);
                        loaded_any = true;
                    }
                }
            }
            if loaded_any {
                return true;
            }
        }
    }
    loaded_any
}

/// Max-pool one bitmap-provider grid cell into the renderer's 8×8 canvas.
/// Alpha bit zero/nonzero follows Vanilla's metric scan exactly; the scalar
/// render target remains the UI crate's 8-row representation.
fn bitmap_cell_to_glyph(
    image_w: u32,
    cell_w: u32,
    cell_h: u32,
    col: u32,
    row: u32,
    rgba: &[u8],
) -> GlyphBitmap {
    let mut tile = [0u8; 8];
    for dy in 0..8u32 {
        let y0 = row * cell_h + dy * cell_h / 8;
        let y1 = (row * cell_h + (dy + 1) * cell_h / 8).max(y0 + 1);
        let mut bits = 0u8;
        for dx in 0..8u32 {
            let x0 = col * cell_w + dx * cell_w / 8;
            let x1 = (col * cell_w + (dx + 1) * cell_w / 8).max(x0 + 1);
            let lit = (y0..y1).any(|y| {
                (x0..x1).any(|x| {
                    let offset = (y * image_w + x) as usize * 4 + 3;
                    rgba.get(offset).copied().unwrap_or(0) != 0
                })
            });
            if lit {
                bits |= 0x80 >> dx;
            }
        }
        tile[dy as usize] = bits;
    }
    GlyphBitmap { cells: 1, tiles: [tile, [0; 8]] }
}

/// Read one bitmap-provider grid cell at native resolution — the
/// [`ProviderCell`] Vanilla bakes into its glyph sheet.
///
/// `height` is the provider's declared box height and `ascent` its baseline
/// distance; Vanilla scales the cell by `height / cell_h`, so the runtime cell
/// keeps the source pixels and the renderer derives the box from them. Cells
/// larger than the 16×16 transport canvas (`hdp` packs) are skipped — the
/// decimated 8×8 compatibility glyph still loads, and
/// [`PROVIDER_CELL_MAX_PX`] names the limit.
#[allow(clippy::too_many_arguments)]
fn bitmap_provider_cell(
    image_w: u32,
    cell_w: u32,
    cell_h: u32,
    col: u32,
    row: u32,
    rgba: &[u8],
    height: i32,
    ascent: i32,
    provider: u8,
) -> Option<ProviderCell> {
    if cell_w == 0 || cell_h == 0 || cell_w > PROVIDER_CELL_MAX_PX || cell_h > PROVIDER_CELL_MAX_PX {
        return None;
    }
    if !(1..=i32::from(u8::MAX)).contains(&height) || !(i32::from(i8::MIN)..=i32::from(i8::MAX)).contains(&ascent) {
        return None;
    }
    let mut rows = [0u16; 16];
    for dy in 0..cell_h {
        let mut bits = 0u16;
        for dx in 0..cell_w {
            let offset = ((row * cell_h + dy) * image_w + col * cell_w + dx) as usize * 4 + 3;
            if rgba.get(offset).copied().unwrap_or(0) != 0 {
                bits |= 0x8000u16 >> dx;
            }
        }
        rows[dy as usize] = bits;
    }
    Some(ProviderCell {
        cell_w: cell_w as u8,
        cell_h: cell_h as u8,
        height: height as u8,
        ascent: ascent as i8,
        provider,
        rows,
    })
}

/// Cell edge length beyond which a `bitmap` provider cell is not carried at
/// native resolution — the [`ProviderCell`] ink canvas is 16×16.
pub const PROVIDER_CELL_MAX_PX: u32 = 16;

/// Load every bitmap provider in the flattened vanilla default-font chain.
/// Returns `(glyphs_inserted, ascii_png_loaded)`.
///
/// A codepoint is claimed only when `metrics` resolved it to *this* provider:
/// the metric table is Vanilla's first-provider-wins resolution across every
/// provider kind, so the sheet's art and the pen's advance always name the
/// same provider — a `bitmap` grid that lists `U+0020` behind the `space`
/// provider, or a codepoint a preceding Unihex provider owns, keeps that
/// provider's glyph instead of gaining a transparent cell here.
fn load_vanilla_bitmap_fonts(
    chain: &AssetPackChain,
    definition: Option<&VanillaFontDefinition>,
    metrics: Option<&VanillaFontMetrics>,
    atlas: &mut GlyphAtlas,
) -> (usize, bool) {
    let Some(definition) = definition else {
        return (0, false);
    };
    let mut inserted = 0usize;
    let mut ascii_loaded = false;
    for (provider_rank, provider) in definition.providers.iter().enumerate() {
        let provider_rank = provider_rank.min(u8::MAX as usize) as u8;
        let VanillaFontProviderKind::Bitmap { file, height, ascent, chars } = &provider.kind else {
            continue;
        };
        let Some(logical) = texture_logical_path(file) else { continue; };
        let Some(bytes) = chain.read_asset(&logical, 32 * 1024 * 1024) else { continue; };
        let Ok((image_w, image_h, rgba)) = decode_png_rgba(&bytes) else { continue; };
        let rows = chars.len() as u32;
        let Some(cols) = chars.first().map(|row| row.chars().count() as u32) else { continue; };
        if rows == 0 || cols == 0 { continue; }
        let cell_w = image_w / cols;
        let cell_h = image_h / rows;
        if cell_w == 0 || cell_h == 0 { continue; }
        let is_ascii_png = file.ends_with("font/ascii.png");
        let mut ascii_table = is_ascii_png.then(|| Box::new([[0u8; 8]; 128]));
        let mut provider_inserted = 0usize;
        for (row, text) in chars.iter().enumerate() {
            for (col, c) in text.chars().enumerate() {
                let cp = c as u32;
                if cp == 0 { continue; }
                let owns = metrics.and_then(|m| m.glyphs.get(&cp)).is_some_and(|m| {
                    m.provider == VanillaFontMetricProvider::Bitmap && m.provider_rank == provider_rank
                });
                if !owns { continue; }
                let glyph = bitmap_cell_to_glyph(image_w, cell_w, cell_h, col as u32, row as u32, &rgba);
                if let Some(t) = ascii_table.as_deref_mut().filter(|_| (cp as usize) < 128) {
                    t[cp as usize] = glyph.tiles[0];
                }
                atlas.insert(c, glyph);
                if let Some(cell) = bitmap_provider_cell(image_w, cell_w, cell_h, col as u32, row as u32, &rgba, *height, *ascent, provider_rank) {
                    atlas.insert_cell(c, cell);
                }
                provider_inserted += 1;
            }
        }
        if let Some(table) = ascii_table.filter(|_| provider_inserted > 0) { atlas.set_ascii_bitmap(table); }
        inserted += provider_inserted;
        ascii_loaded |= provider_inserted > 0 && is_ascii_png;
    }
    (inserted, ascii_loaded)
}

/// Build the vanilla `ascii.png` cell table: a square png divided into
/// a 16×16 grid of glyph cells (vanilla ships 128×128 → 8×8 cells; HD
/// scales like 256×256 also load — each 8×8 dst pixel lights when any
/// covered source pixel is opaque).
fn ascii_cells_from_png(w: u32, h: u32, rgba: &[u8]) -> Option<Box<[[u8; 8]; 128]>> {
    if w == 0 || w != h || !w.is_multiple_of(16) {
        return None;
    }
    if rgba.len() != (w * h * 4) as usize {
        return None;
    }
    let cell = (w / 16) as usize;
    let mut out = Box::new([[0u8; 8]; 128]);
    for (cp, glyph) in out.iter_mut().enumerate() {
        let gx = (cp % 16) * cell;
        let gy = (cp / 16) * cell;
        for (dy, row) in glyph.iter_mut().enumerate() {
            let mut bits = 0u8;
            for dx in 0..8usize {
                let x0 = gx + dx * cell / 8;
                let x1 = gx + (dx + 1) * cell / 8;
                let y0 = gy + dy * cell / 8;
                let y1 = gy + (dy + 1) * cell / 8;
                let lit = (y0..y1).any(|y| {
                    (x0..x1).any(|x| {
                        let o = ((y as u32 * w + x as u32) * 4) as usize;
                        rgba[o + 3] >= 0x80
                    })
                });
                if lit {
                    bits |= 0x80 >> dx;
                }
            }
            *row = bits;
        }
    }
    Some(out)
}

/// Pull `ascii.png` out of one local 1.21.1 client JAR.
fn load_ascii_bitmap(jar: &Path) -> Option<Box<[[u8; 8]; 128]>> {
    let (entries, _) = read_selected_entries(jar, |n| n == ASCII_PNG_ENTRY).ok()?;
    let entry = entries.into_iter().find(|e| e.name == ASCII_PNG_ENTRY)?;
    let (w, h, rgba) = decode_png_rgba(&entry.bytes).ok()?;
    ascii_cells_from_png(w, h, &rgba)
}

/// Load fonts from explicit sources — the testable core of
/// [`try_load_local_minecraft_fonts_detailed`] with discovery already resolved.
fn try_load_fonts_from_detailed(
    paths: &SessionPaths,
    assets_roots: &[PathBuf],
    jar: Option<&Path>,
) -> Option<VanillaFontLoad> {
    let chain = AssetPackChain::for_session(paths);
    // One flattened default-font definition feeds the glyph atlas and the exact
    // metric table, and the metric table is the single resolution pass: it
    // decides which provider owns each codepoint, and the glyph art — `bitmap`
    // cells and `unihex` glyphs alike — is taken from that decision.
    let definition = load_vanilla_font_definition(&chain);
    let metrics = definition
        .as_ref()
        .map(|definition| compute_vanilla_font_metrics(definition, &chain));
    let mut atlas = GlyphAtlas::default();
    let mut unifont_loaded = load_unihex_fonts(&chain, definition.as_ref(), metrics.as_ref(), &mut atlas);
    let mut unifont_used_fallback = false;
    if !unifont_loaded {
        // Vanilla has no such path: this only runs when the install carries no
        // readable `unihex` provider (a stripped JAR with a bare object-store
        // pack, as the legacy synthetic fixtures build). Counted so it can
        // never become the silent normal path for a complete install.
        unifont_loaded = load_unifont_packs(paths, assets_roots, &mut atlas);
        if unifont_loaded {
            unifont_used_fallback = true;
            record_unifont_fallback();
            record_font_component(FONT_READY_UNIFONT);
        }
    } else {
        record_font_component(FONT_READY_UNIFONT);
    }
    let (bitmap_glyphs, mut ascii_loaded) = load_vanilla_bitmap_fonts(
        &chain,
        definition.as_ref(),
        metrics.as_ref(),
        &mut atlas,
    );
    if bitmap_glyphs == 0 {
        // Compatibility fallback for a partial or pre-flattened synthetic JAR:
        // direct ascii.png loading preserves the historical zero-setup path.
        if let Some(cells) = jar.and_then(load_ascii_bitmap) {
            atlas.set_ascii_bitmap(cells);
            ascii_loaded = true;
        }
    }
    if ascii_loaded {
        record_font_component(FONT_READY_ASCII);
    }
    if bitmap_glyphs == 0 && !ascii_loaded && !unifont_loaded {
        return None;
    }
    if let Some(metrics) = &metrics {
        // `megu_ui::draw::glyph_advance` consumes this table: installing the
        // same resolution pass that chose the provider cells is what keeps the
        // vanilla advances live while the pen and the art stay in sync.
        metrics.install_text_metrics();
    }
    Some(VanillaFontLoad {
        atlas,
        ascii_loaded,
        unifont_loaded,
        unifont_used_fallback,
        font_revision: font_revision(),
    })
}

/// Detailed best-effort probe: reports ASCII and Unifont readiness
/// independently and exposes the monotonic [`font_revision`] invalidation
/// counter alongside the merged atlas.
pub fn try_load_local_minecraft_fonts_detailed(paths: &SessionPaths) -> Option<VanillaFontLoad> {
    try_load_fonts_from_detailed(
        paths,
        &candidate_assets_roots(paths),
        VanillaAssetResolver::resolve_session(paths).as_deref(),
    )
}

/// Best-effort load of the local Minecraft 1.21.1 font set: the vanilla
/// `ascii.png` 8×8 ASCII table and the Unifont `.hex` packs, merged into
/// one [`GlyphAtlas`] ready for
/// [`megu_ui::font_cjk::install_external_font`]. Returns `None` when no
/// local Minecraft install yields anything — callers treat `None` as
/// "keep the built-in fonts", never an error.
pub fn try_load_local_minecraft_fonts(paths: &SessionPaths) -> Option<GlyphAtlas> {
    try_load_fonts_from_detailed(
        paths,
        &candidate_assets_roots(paths),
        VanillaAssetResolver::resolve_session(paths).as_deref(),
    )
    .map(VanillaFontLoad::into_atlas)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal ZIP writer for unit tests — stored entries only, real
    /// CRC32s so strict index readers accept the archive.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let crc = megu_core::hash::crc32_ieee_update(0, data);
            let lh_off = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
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

    /// Build a raw RGBA buffer the PNG decoder accepts via a real PNG
    /// encoder on a tiny helper: reuses `zlib_compress_stored` like the
    /// other fixtures in this crate — no Mojang bytes anywhere.
    fn raw_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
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
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut raw = Vec::with_capacity((w * h * 4 + h) as usize);
        for y in 0..h {
            raw.push(0u8); // filter: none
            let row = &rgba[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
            raw.extend_from_slice(row);
        }
        let idat = megu_core::zip_archive::zlib_compress_stored(&raw);
        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IDAT", &idat));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    /// A tempdir that cleans itself up.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "megu-vanilla-font-test-{}-{}",
                std::process::id(),
                tag
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fake_paths(root: &Path) -> SessionPaths {
        SessionPaths {
            game_dir: Some(root.to_path_buf()),
            assets_dir: Some(root.join("assets")),
            asset_index: Some("17".to_owned()),
            version_id: Some("1.21.1".to_owned()),
            resource_pack_dir: None,
            server_mods_dir: None,
        }
    }

    /// `cols` cells of 8 px × `cell_h` px on transparent black, where each
    /// entry of `ink` lists the fully opaque columns of one cell — the shape a
    /// Vanilla `bitmap` provider measures its advance from.
    fn ink_png(cols: usize, cell_h: u32, ink: &[&[u32]]) -> Vec<u8> {
        let w = cols as u32 * 8;
        let mut rgba = vec![0u8; (w * cell_h * 4) as usize];
        for (cell, columns) in ink.iter().enumerate() {
            for &col in columns.iter() {
                for y in 0..cell_h {
                    let x = cell as u32 * 8 + col;
                    rgba[((y * w + x) * 4) as usize + 3] = 0xff;
                }
            }
        }
        raw_rgba_png(w, cell_h, &rgba)
    }

    /// `default.json` with a space provider plus one bitmap provider row.
    fn bitmap_font_json(height: i32, ascent: i32, chars: &str) -> String {
        format!(
            r#"{{"providers":[
                {{"type":"space","advances":{{" ":4}}}},
                {{"type":"bitmap","file":"minecraft:font/ascii.png","height":{height},"ascent":{ascent},"chars":["{chars}"]}}
            ]}}"#
        )
    }

    /// Metric table for a synthetic JAR carrying `entries`, resolved through
    /// the same `AssetPackChain` a real install uses.
    fn metrics_from_jar(tag: &str, entries: &[(&str, &[u8])]) -> VanillaFontMetrics {
        let tmp = TempDir::new(tag);
        let version_dir = tmp.0.join("versions").join("1.21.1");
        std::fs::create_dir_all(&version_dir).unwrap();
        std::fs::write(version_dir.join("1.21.1.jar"), stored_zip(entries)).unwrap();
        let chain = AssetPackChain::for_session(&fake_paths(&tmp.0));
        let definition = load_vanilla_font_definition_with_options(&chain, VanillaFontOptions::default())
            .expect("synthetic font definition");
        compute_vanilla_font_metrics(&definition, &chain)
    }

    #[test]
    fn bitmap_metric_implements_the_vanilla_advance_formula() {
        // 'a' inks columns 0..=3 and 'i' inks column 2 only. Vanilla measures
        // the rightmost ink column from the cell origin, adds the gutter pixel
        // and one pixel of spacing: int(0.5 + (rightmost + 1) * scale) + 1.
        let png = ink_png(2, 8, &[&[0, 1, 2, 3], &[2]]);
        let font = bitmap_font_json(8, 7, "ai");
        let metrics = metrics_from_jar(
            "metrics-scale1",
            &[
                ("assets/minecraft/font/default.json", font.as_bytes()),
                ("assets/minecraft/textures/font/ascii.png", &png),
            ],
        );
        assert_eq!(metrics.advance('a'), Some(5.0));
        assert_eq!(metrics.advance('i'), Some(4.0));
        // The space provider outranks the inkless bitmap cell, like Vanilla.
        assert_eq!(metrics.advance(' '), Some(4.0));
    }

    #[test]
    fn bitmap_metric_truncates_at_provider_scale() {
        // The same 8 px cells measured by a 16 px provider run at scale 2:
        // ink 4 becomes int(0.5 + 8) + 1 = 9, so the 0.5 term truncates the
        // product instead of rounding it up to 10.
        let png = ink_png(1, 8, &[&[0, 1, 2, 3]]);
        let font = bitmap_font_json(16, 8, "a");
        let metrics = metrics_from_jar(
            "metrics-scale2",
            &[
                ("assets/minecraft/font/default.json", font.as_bytes()),
                ("assets/minecraft/textures/font/ascii.png", &png),
            ],
        );
        assert_eq!(metrics.advance('a'), Some(9.0));
    }

    #[test]
    fn draw_metrics_consume_the_vanilla_advance_table() {
        let png = ink_png(2, 8, &[&[0], &[3]]);
        let font = bitmap_font_json(8, 7, "ai");
        let metrics = metrics_from_jar(
            "metrics-bridge",
            &[
                ("assets/minecraft/font/default.json", font.as_bytes()),
                ("assets/minecraft/textures/font/ascii.png", &png),
            ],
        );
        let table = metrics.text_metrics();
        // Ink at column 0 advances 2 px; ink at column 3 advances 5 px — the
        // leading gutter stays inside the glyph's box.
        assert_eq!(table.advance('a'), Some(2));
        assert_eq!(table.advance('i'), Some(5));
        assert_eq!(table.advance(' '), Some(4));
        assert_eq!(table.line_height(), VANILLA_LINE_HEIGHT);
        assert_eq!(table.len(), 3);

        // The UI crate publishes the same line advance and shadow semantics.
        assert_eq!(megu_ui::draw::line_height(), VANILLA_LINE_HEIGHT);
        assert_eq!(
            megu_ui::draw::line_height(),
            megu_ui::vanilla_metrics::FONT_LINE_HEIGHT
        );
        assert_eq!(megu_ui::draw::line_height(), 9);
        assert_eq!(vanilla_text_shadow_color([0xff, 0xff, 0xff]), [0x3f; 3]);
        assert_eq!(
            megu_ui::draw::text_shadow_color(megu_ui::draw::UiColor::rgb(0xff, 0xff, 0xff)),
            megu_ui::draw::palette::TEXT_SHADOW
        );
        assert_eq!(
            VANILLA_TEXT_SHADOW_OFFSET,
            megu_ui::draw::TEXT_SHADOW_OFFSET
        );
    }

    fn text_metrics_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn install_publishes_the_table_to_draw_glyph_advance() {
        let _guard = text_metrics_lock();
        let png = ink_png(1, 8, &[&[0, 1]]);
        let font = bitmap_font_json(8, 7, "i");
        let metrics = metrics_from_jar("metrics-install", &[
            ("assets/minecraft/font/default.json", font.as_bytes()),
            ("assets/minecraft/textures/font/ascii.png", &png),
        ]);
        assert_eq!(metrics.install_text_metrics(), 2);
        assert_eq!(megu_ui::draw::glyph_advance('i'), 3);
        assert_eq!(megu_ui::draw::text_width("ii", 1), 6);
        assert_eq!(megu_ui::draw::line_height(), VANILLA_LINE_HEIGHT);
        megu_ui::draw::clear_text_metrics();
        assert_eq!(megu_ui::draw::glyph_advance('i'), 2);
    }

    #[test]
    fn ascii_cells_map_16x16_grid_to_codepoints() {
        // 128×128 png: paint 'A' (cp 0x41) cell's first pixel row solid.
        let w = 128u32;
        let mut rgba = vec![0u8; (w * w * 4) as usize];
        let cp = 0x41usize;
        let gx = (cp % 16) * 8;
        let gy = (cp / 16) * 8;
        for x in gx..gx + 8 {
            let o = ((gy as u32 * w + x as u32) * 4) as usize;
            rgba[o + 3] = 0xff;
        }
        let cells = ascii_cells_from_png(w, w, &rgba).unwrap();
        assert_eq!(cells[0x41][0], 0xff);
        assert_eq!(cells[0x41][1], 0);
        assert_eq!(cells[0x42][0], 0, "neighbour cell must stay empty");
    }

    #[test]
    fn ascii_cells_accept_hd_scale_multiples() {
        // 256×256 → 16×16 px cells; light 'B' everywhere.
        let w = 256u32;
        let mut rgba = vec![0u8; (w * w * 4) as usize];
        let cp = 0x42usize;
        for y in (cp / 16) * 16..(cp / 16 + 1) * 16 {
            for x in (cp % 16) * 16..(cp % 16 + 1) * 16 {
                let o = ((y as u32 * w + x as u32) * 4) as usize;
                rgba[o + 3] = 0xff;
            }
        }
        let cells = ascii_cells_from_png(w, w, &rgba).unwrap();
        assert_eq!(cells[0x42], [0xff; 8]);
        assert!(ascii_cells_from_png(100, 100, &rgba).is_none());
        assert!(ascii_cells_from_png(0, 0, &[]).is_none());
    }

    #[test]
    fn font_asset_hashes_find_unifont_entries_only() {
        let json = br#"{"objects":{
            "minecraft/font/unifont_all_no_pua-15.1.05.zip":{"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":1},
            "minecraft/font/unifont_jp_patch-15.1.05.hex":{"hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":1},
            "minecraft/font/ascii.png":{"hash":"cccccccccccccccccccccccccccccccccccccccc","size":1},
            "minecraft/sounds/x.ogg":{"hash":"dddddddddddddddddddddddddddddddddddddddd","size":1}
        }}"#;
        let found = font_asset_hashes(json);
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|(k, _)| k.contains("all_no_pua")));
        assert!(found.iter().any(|(k, _)| k.contains("jp_patch")));
    }

    #[test]
    fn loads_ascii_and_unifont_from_synthetic_install() {
        let tmp = TempDir::new("full");
        let root = &tmp.0;
        // Fake 1.21.1 client JAR with only ascii.png inside.
        let mut rgba = vec![0u8; 128 * 128 * 4];
        let cp = 0x30usize; // '0'
        let (gx, gy) = ((cp % 16) * 8, (cp / 16) * 8);
        for x in gx..gx + 8 {
            rgba[((gy * 128 + x) * 4) + 3] = 0xff;
        }
        let png = raw_rgba_png(128, 128, &rgba);
        let jar = stored_zip(&[(ASCII_PNG_ENTRY, &png)]);
        let jar_dir = root.join("versions").join("1.21.1");
        std::fs::create_dir_all(&jar_dir).unwrap();
        std::fs::write(jar_dir.join("1.21.1.jar"), &jar).unwrap();
        // Assets index + objects for one unifont .hex zip.
        let hex = "30AB:FFFF80018001800180018001800180018001800180018001800180018001FFFF\n";
        let hex_zip = stored_zip(&[("unifont_all_no_pua-0.0.hex", hex.as_bytes())]);
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let obj_dir = root.join("assets").join("objects").join(&hash[..2]);
        std::fs::create_dir_all(&obj_dir).unwrap();
        std::fs::write(obj_dir.join(hash), &hex_zip).unwrap();
        let index = format!(
            "{{\"objects\":{{\"minecraft/font/unifont_all_no_pua-0.0.zip\":{{\"hash\":\"{hash}\",\"size\":1}}}}}}"
        );
        let idx_dir = root.join("assets").join("indexes");
        std::fs::create_dir_all(&idx_dir).unwrap();
        std::fs::write(idx_dir.join("17.json"), index).unwrap();

        let _guard = text_metrics_lock();
        let atlas = try_load_fonts_from_detailed(&fake_paths(root), &[root.join("assets")], Some(&jar_dir.join("1.21.1.jar")))
            .expect("synthetic install should produce an atlas")
            .into_atlas();
        megu_ui::draw::clear_text_metrics();
        assert!(atlas.has_ascii_bitmap());
        assert_eq!(atlas.ascii_glyph('0').unwrap()[0], 0xff);
        let g = atlas.unifont_glyph('\u{30ab}').expect("katakana glyph");
        assert_eq!((g.cells, g.rows[0]), (2, 0xffff));
    }

    #[test]
    fn missing_install_never_panics() {
        let _guard = text_metrics_lock();
        let tmp = TempDir::new("empty");
        // Fail-closed silence (never panics) whether host launcher caches exist or not.
        let _ = try_load_fonts_from_detailed(&fake_paths(&tmp.0), &[tmp.0.join("assets")], None);
        megu_ui::draw::clear_text_metrics();
    }

    /// Write `entries` into a synthetic `versions/1.21.1/1.21.1.jar` under a
    /// fresh tempdir and resolve it under explicit font options.
    fn metrics_from_options(
        tag: &str,
        entries: &[(&str, &[u8])],
        options: VanillaFontOptions,
    ) -> (VanillaFontDefinition, VanillaFontMetrics) {
        let tmp = TempDir::new(tag);
        let version_dir = tmp.0.join("versions").join("1.21.1");
        std::fs::create_dir_all(&version_dir).unwrap();
        std::fs::write(version_dir.join("1.21.1.jar"), stored_zip(entries)).unwrap();
        let chain = AssetPackChain::for_session(&fake_paths(&tmp.0));
        let definition = load_vanilla_font_definition_with_options(&chain, options)
            .expect("synthetic font definition");
        let metrics = compute_vanilla_font_metrics(&definition, &chain);
        (definition, metrics)
    }

    /// One `unihex` record: `cp` with all 16 rows set to `row` (4 hex digits).
    fn hex_line(cp: u32, row: &str) -> String {
        format!("{cp:04X}:{}", row.repeat(16))
    }

    #[test]
    fn string_width_accumulates_floats_and_ceils_once() {
        // The `space` provider keeps its float advance verbatim, so 4.4 is one
        // of the few shapes that separates "accumulate, then ceil" from
        // "round each glyph": 2 × 4.4 = 8.8 → 9, while per-glyph rounding
        // gives 4 + 4 = 8.
        let font = r#"{"providers":[{"type":"space","advances":{" ":4.4}}]}"#;
        let metrics = metrics_from_jar(
            "metrics-ceil",
            &[("assets/minecraft/font/default.json", font.as_bytes())],
        );
        assert_eq!(metrics.advance(' '), Some(4.4));
        assert_eq!(metrics.run_width(" ", false), 4.4);
        assert_eq!(metrics.string_width(" ", false), 5);
        assert_eq!(
            metrics.string_width("  ", false),
            9,
            "Mth.ceil(8.8), not round(4.4) + round(4.4)"
        );
        // The integer pen both painters read never gets narrower than the float
        // pen, so glyphs cannot overlap.
        assert_eq!(metrics.text_metrics().advance(' '), Some(5));
        // `vanilla_ceil` is `Mth.ceil`'s truncate-then-bump form.
        assert_eq!(vanilla_ceil(4.0), 4);
        assert_eq!(vanilla_ceil(4.5), 5);
        assert_eq!(vanilla_ceil(0.0), 0);
    }

    #[test]
    fn missing_glyph_metrics_match_vanillas_missing_face() {
        // No provider covers 'x': Vanilla's chain returns `fld$a.c`, built from
        // `MissingGlyph` — a solid 5×8 box (`flj.d()`) advancing
        // `getWidth() + 1 = 6`, not the hollow 8×8 tile / advance 8 the
        // built-in fallback paints.
        let empty = VanillaFontMetrics::default();
        let missing = empty.resolve('x');
        assert_eq!(missing.provider, VanillaFontMetricProvider::Missing);
        assert_eq!(missing.provider_rank, u8::MAX);
        assert_eq!(missing.advance, 6.0);
        assert!(!missing.paints_ink());
        assert_eq!(missing.ink_box, None);
        assert_eq!(VANILLA_MISSING_GLYPH_BOX, (5, 8));
        assert_eq!(empty.string_width("xx", false), 12);
        // The MISSING face keeps Vanilla's default 1.0 px bold/shadow offsets.
        assert_eq!(missing.advance_for(true), 7.0);
        // ...and the art crate carries the same face, so the painter can draw
        // it without a second, hand-written table.
        assert_eq!(megu_ui::font_cjk::MISSING_GLYPH_ADVANCE, 6);
        assert_eq!(
            megu_ui::font_cjk::MISSING_GLYPH_ROWS,
            [0b1111_1000u8; 8],
            "5 lit columns, 8 rows"
        );
    }

    #[test]
    fn provider_advances_outside_the_vanilla_window_are_rejected() {
        // `FontSet.isAdvanceInvalid` (`fld.b(ezl)`): an advance outside
        // `[0, 32]` — for the plain *and* the bold advance — makes the chain
        // keep looking, and a codepoint nothing valid covers resolves to the
        // MISSING glyph.
        assert!(VanillaGlyphMetric {
            advance: 0.0,
            ..VanillaGlyphMetric::missing(0)
        }
        .advance_valid());
        assert!(
            VanillaGlyphMetric {
                advance: 31.0,
                ..VanillaGlyphMetric::missing(0)
            }
            .advance_valid(),
            "31 plus the 1 px bold offset still lands on 32"
        );
        // The window is checked twice, so a plain 32 with a 1 px bold offset
        // (33 when bold) is already invalid — exactly `fld.b(ezl)`.
        assert!(!VanillaGlyphMetric {
            advance: 32.0,
            ..VanillaGlyphMetric::missing(0)
        }
        .advance_valid());
        assert!(VanillaGlyphMetric {
            advance: 32.0,
            bold_offset: 0.0,
            ..VanillaGlyphMetric::missing(0)
        }
        .advance_valid());
        assert!(!VanillaGlyphMetric {
            advance: -1.0,
            ..VanillaGlyphMetric::missing(0)
        }
        .advance_valid());

        let font = r#"{"providers":[{"type":"space","advances":{" ":40}}]}"#;
        let metrics = metrics_from_jar(
            "metrics-invalid-advance",
            &[("assets/minecraft/font/default.json", font.as_bytes())],
        );
        assert_eq!(metrics.glyph(' '), None, "40 is outside the window");
        assert_eq!(
            metrics.resolve(' ').provider,
            VanillaFontMetricProvider::Missing
        );
        assert_eq!(metrics.advance_of(' ', false), 6.0);
    }

    #[test]
    fn font_options_gate_the_provider_chain_like_vanilla() {
        // The shipped `default.json` shape: space, the bitmap chain behind
        // `{"uniform": false}`, then unifont — whose JP pack sits *first*
        // behind `{"jp": true}`.
        let png = ink_png(2, 8, &[&[0], &[0]]); // 'A' and 'B' both advance 2
        let jp_hex = format!("{}\n", hex_line(0x4E00, "FFFF")); // span 16 → 9
        let base_hex = format!("{}\n", hex_line(0x4E00, "3F00")); // span 6 → 4
        let jp_zip = stored_zip(&[("jp.hex", jp_hex.as_bytes())]);
        let base_zip = stored_zip(&[("base.hex", base_hex.as_bytes())]);
        let default_json = r#"{"providers":[
            {"type":"reference","id":"minecraft:include/space"},
            {"type":"reference","id":"minecraft:include/default","filter":{"uniform":false}},
            {"type":"reference","id":"minecraft:include/unifont"}
        ]}"#;
        let space_json = r#"{"providers":[{"type":"space","advances":{" ":4,"\u200c":0}}]}"#;
        let bitmap_json = r#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"chars":["AB"]}]}"#;
        let unifont_json = r#"{"providers":[
            {"type":"unihex","hex_file":"minecraft:font/unifont_jp.zip","filter":{"jp":true}},
            {"type":"unihex","hex_file":"minecraft:font/unifont.zip"}
        ]}"#;
        let entries: &[(&str, &[u8])] = &[
            ("assets/minecraft/font/default.json", default_json.as_bytes()),
            ("assets/minecraft/font/include/space.json", space_json.as_bytes()),
            (
                "assets/minecraft/font/include/default.json",
                bitmap_json.as_bytes(),
            ),
            (
                "assets/minecraft/font/include/unifont.json",
                unifont_json.as_bytes(),
            ),
            ("assets/minecraft/font/unifont_jp.zip", &jp_zip),
            ("assets/minecraft/font/unifont.zip", &base_zip),
            ("assets/minecraft/textures/font/ascii.png", &png),
        ];

        // Vanilla defaults: the bitmap chain is live and the JP pack is off.
        let (default_definition, defaults) =
            metrics_from_options("font-options-default", entries, VanillaFontOptions::default());
        assert!(default_definition
            .providers
            .iter()
            .any(|provider| matches!(&provider.kind, VanillaFontProviderKind::Bitmap { .. })));
        assert_eq!(defaults.advance('A'), Some(2.0));
        assert_eq!(defaults.advance(' '), Some(4.0));
        assert_eq!(
            defaults.advance('一'),
            Some(4.0),
            "the base unifont pack owns CJK while jp is off"
        );
        // U+200C is a real zero-width provider glyph: it advances nothing and
        // paints nothing (no ink box ⇒ no tofu box).
        assert_eq!(defaults.advance_of('\u{200c}', false), 0.0);
        assert!(!defaults.resolve('\u{200c}').paints_ink());
        assert_eq!(defaults.text_metrics().advance('\u{200c}'), Some(0));

        // `{"jp": true}` becomes satisfiable: the JP pack is listed first, so
        // Vanilla's first-wins chain hands CJK to it.
        let (_, jp) = metrics_from_options(
            "font-options-jp",
            entries,
            VanillaFontOptions {
                japanese_glyph_variants: true,
                ..VanillaFontOptions::default()
            },
        );
        assert_eq!(
            jp.advance('一'),
            Some(9.0),
            "unifont_jp.zip is reachable once the option is on"
        );

        // Force Unicode Font drops the `{"uniform": false}` reference, which is
        // exactly how `uniform.json`'s space+unifont provider set becomes the
        // active font.
        let (uniform_definition, uniform) = metrics_from_options(
            "font-options-uniform",
            entries,
            VanillaFontOptions {
                force_unicode_font: true,
                ..VanillaFontOptions::default()
            },
        );
        assert!(
            !uniform_definition
                .providers
                .iter()
                .any(|provider| matches!(&provider.kind, VanillaFontProviderKind::Bitmap { .. })),
            "the bitmap reference must be filtered out"
        );
        assert_eq!(uniform.glyph('A'), None);
        assert_eq!(
            uniform.resolve('A').provider,
            VanillaFontMetricProvider::Missing
        );
        assert_eq!(uniform.advance(' '), Some(4.0), "space is unfiltered");
        assert_eq!(uniform.advance('一'), Some(4.0));

        // An unknown filter key never activates a provider: the option map is
        // Vanilla's closed set.
        let mut unknown = BTreeMap::new();
        unknown.insert("shader".to_owned(), false);
        assert!(!font_provider_enabled(&unknown, false, false));
        assert!(font_provider_enabled(&BTreeMap::new(), false, false));
    }

    #[test]
    fn unihex_art_follows_the_provider_chain_that_owns_each_codepoint() {
        // Two unihex providers, both declaring U+4E00 with different ink spans:
        // the chain that decides the advance must also decide the art, so the
        // losing pack cannot resurface in the atlas.
        let first_hex = format!("{}\n", hex_line(0x4E00, "FFFF"));
        let second_hex = format!("{}\n{}\n", hex_line(0x4E00, "3F00"), hex_line(0x4E01, "3F00"));
        let first_zip = stored_zip(&[("a.hex", first_hex.as_bytes())]);
        let second_zip = stored_zip(&[("b.hex", second_hex.as_bytes())]);
        let font = r#"{"providers":[
            {"type":"unihex","hex_file":"minecraft:font/a.zip"},
            {"type":"unihex","hex_file":"minecraft:font/b.zip"}
        ]}"#;
        let tmp = TempDir::new("unihex-ownership");
        let version_dir = tmp.0.join("versions").join("1.21.1");
        std::fs::create_dir_all(&version_dir).unwrap();
        std::fs::write(
            version_dir.join("1.21.1.jar"),
            stored_zip(&[
                ("assets/minecraft/font/default.json", font.as_bytes()),
                ("assets/minecraft/font/a.zip", &first_zip),
                ("assets/minecraft/font/b.zip", &second_zip),
            ]),
        )
        .unwrap();

        let _guard = text_metrics_lock();
        let load = try_load_fonts_from_detailed(&fake_paths(&tmp.0), &[], None)
            .expect("the provider chain supplies the art");
        assert!(load.unifont_loaded);
        assert!(
            !load.unifont_used_fallback,
            "a readable unihex provider must not fall back to the index-key scan"
        );
        let atlas = load.atlas;
        assert_eq!(
            atlas.unihex_advance('一'),
            Some(9),
            "the first provider owns U+4E00"
        );
        assert_eq!(
            atlas.unifont_glyph('一').unwrap().ink,
            Some(megu_ui::font_cjk::UnihexInkSpan { left: 0, right: 15 })
        );
        assert_eq!(
            atlas.unihex_advance('丁'),
            Some(4),
            "the second provider still owns the codepoint the first lacks"
        );
        assert_eq!(megu_ui::draw::installed_advance('一'), Some(9));
        assert_eq!(megu_ui::draw::installed_advance('丁'), Some(4));
        megu_ui::draw::clear_text_metrics();
    }

    #[test]
    fn unihex_lines_accept_every_vanilla_row_class() {
        // `fls.a(InputStream, fls$h)` lookupswitches the hex-digit count over
        // exactly 32/64/96/128 (8/16/24/32-px rows, always 16) and throws at
        // `default:`. The ink bounds are `numberOfLeadingZeros` and
        // `32 - numberOfTrailingZeros - 1` over the left-justified row word, so
        // a full-bleed glyph spans its whole grid and the advance is
        // `span / 2 + 1`.
        for (cp, row, bounds, advance) in [
            (0x4E00u32, "FF", (0, 7), 5.0f32),
            (0x4E01, "FFFF", (0, 15), 9.0),
            (0x4E02, "FFFFFF", (0, 23), 13.0),
            (0x4E03, "FFFFFFFF", (0, 31), 17.0),
        ] {
            let line = hex_line(cp, row);
            let (parsed, left, right) = parse_unihex_line(&line).expect("vanilla row class");
            assert_eq!(parsed, cp);
            assert_eq!((left, right), bounds, "{row} is full-bleed");
            assert_eq!(unihex_advance(left, right), advance, "{row}: span / 2 + 1");
        }
        // 80 digits is not one of the four classes, and `fls.a` also requires
        // 4-6 codepoint digits: neither line may contribute a glyph.
        assert_eq!(parse_unihex_line(&hex_line(0x4E04, "FF00F")), None);
        assert_eq!(parse_unihex_line("4E0:FF"), None);
        assert_eq!(parse_unihex_line("1004E:FF"), None);
    }

    /// `fls.a(InputStream, fls$h)` spells a codepoint with 4, 5 or 6 hex
    /// digits, so a supplementary-plane glyph — a plane-1 emoji, a plane-2
    /// CJK Ext-B ideograph, a plane-16 private-use codepoint — measures exactly
    /// like the same art at a BMP codepoint, and the art loader accepts the very
    /// same line.
    #[test]
    fn unihex_lines_accept_every_unicode_plane() {
        let art = "FFFF";
        for (cp, advance) in [
            (0x4E00u32, 9.0f32),
            (0x1F600, 9.0),  // emoji, 5-digit form
            (0x2000B, 9.0),  // CJK Extension B, 5-digit form
            (0x10FFFD, 9.0), // plane 16 private use, 6-digit form
        ] {
            let line = hex_line(cp, art);
            let (parsed, left, right) =
                parse_unihex_line(&line).unwrap_or_else(|| panic!("{cp:X} must parse"));
            assert_eq!(parsed, cp, "{cp:X} keeps its full value, not a truncated one");
            assert_eq!((left, right), (0, 15), "{cp:X} is full-bleed 16-px art");
            assert_eq!(unihex_advance(left, right), advance, "{cp:X}: span / 2 + 1");

            // The metric pass and the art pass must accept the same lines: a
            // codepoint one of them drops is either a metric with no glyph or a
            // glyph the pen never reaches.
            let c = char::from_u32(cp).expect("scalar codepoint");
            let atlas = megu_ui::font_cjk::GlyphAtlas::load_unifont_hex(&format!("{line}\n"))
                .unwrap_or_else(|e| panic!("the art loader must accept {cp:X}: {e}"));
            assert_eq!(atlas.unihex_advance(c), Some(advance as u32), "{cp:X} advance");
            assert_eq!(
                atlas.unifont_glyph(c).map(|g| g.ink),
                Some(Some(megu_ui::font_cjk::UnihexInkSpan { left: 0, right: 15 })),
                "{cp:X} ink span"
            );
        }
    }

    /// The `.hex` size bound is owned by two crates: this one reads an object
    /// with [`MAX_HEX_OBJECT_BYTES`], the art crate accepts
    /// `megu_ui::font_cjk::MAX_UNIFONT_HEX_BYTES`. They must stay ordered —
    /// reading a pack and then rejecting it as too large is a whole pack lost
    /// (tofu for every CJK string), not a partial font.
    #[test]
    fn hex_object_bound_never_exceeds_the_art_loader_bound() {
        // Both bounds are compile-time constants, so the ordering is checked
        // when this target is built rather than only when the test runs.
        const {
            assert!(
                megu_ui::font_cjk::MAX_UNIFONT_HEX_BYTES <= MAX_HEX_OBJECT_BYTES,
                "the art loader's .hex bound must not exceed the client object bound"
            )
        };
    }

    /// A codepoint no `char` can hold contributes no metric: a UTF-16 surrogate
    /// or a value past `10FFFF` is spellable in a `.hex` file but can never be
    /// drawn, so it never enters the table the pen measures with (the art
    /// loader fails such a pack as malformed).
    #[test]
    fn unihex_lines_reject_non_scalar_codepoints() {
        for written in ["D800", "DFFF", "110000", "FFFFFF"] {
            assert_eq!(
                parse_unihex_line(&format!("{written}:{}", "FFFF".repeat(16))),
                None,
                "{written} is no Unicode scalar value"
            );
        }
        // The scalars on both sides of each hole still measure.
        for cp in [0xD7FFu32, 0xE000, 0xFFFD, 0x10FFFF] {
            assert!(
                parse_unihex_line(&hex_line(cp, "FFFF")).is_some(),
                "{cp:X} is a scalar"
            );
        }
        // A 1-3 digit spelling is the `IllegalArgumentException` arm of
        // `fls.a`, not a codepoint form.
        assert_eq!(parse_unihex_line(&format!("4E0:{}", "FFFF".repeat(16))), None);
    }

    #[test]
    fn mixed_row_class_hex_archive_loads_in_the_metric_and_art_pass() {
        // One `.hex` object carrying all four vanilla row classes: the metric
        // pass (`parse_unihex_line`) and the art loader
        // (`GlyphAtlas::load_unifont_hex_with_overrides`) must agree on every
        // codepoint, and no class may fail the pack.
        let hex = [
            (0x4E00u32, "FF"),
            (0x4E01, "FFFF"),
            (0x4E02, "FFFFFF"),
            (0x4E03, "FFFFFFFF"),
        ]
        .iter()
        .map(|(cp, row)| hex_line(*cp, row))
        .collect::<Vec<_>>()
        .join("\n")
            + "\n";
        let zip = stored_zip(&[("unifont.hex", hex.as_bytes())]);
        let font = r#"{"providers":[
            {"type":"unihex","hex_file":"minecraft:font/mixed.zip"}
        ]}"#;
        let tmp = TempDir::new("unihex-row-classes");
        let version_dir = tmp.0.join("versions").join("1.21.1");
        std::fs::create_dir_all(&version_dir).unwrap();
        std::fs::write(
            version_dir.join("1.21.1.jar"),
            stored_zip(&[
                ("assets/minecraft/font/default.json", font.as_bytes()),
                ("assets/minecraft/font/mixed.zip", &zip),
            ]),
        )
        .unwrap();

        let _guard = text_metrics_lock();
        let load = try_load_fonts_from_detailed(&fake_paths(&tmp.0), &[], None)
            .expect("a mixed-class hex archive loads");
        assert!(load.unifont_loaded);
        assert!(
            !load.unifont_used_fallback,
            "a readable unihex provider must not fall back to the index-key scan"
        );
        let atlas = load.atlas;
        for (c, columns, advance) in [
            ('\u{4E00}', 8, 5),
            ('\u{4E01}', 16, 9),
            ('\u{4E02}', 24, 13),
            ('\u{4E03}', 32, 17),
        ] {
            let glyph = atlas.unifont_glyph(c).expect("art for every row class");
            assert_eq!(
                glyph.ink,
                Some(megu_ui::font_cjk::UnihexInkSpan {
                    left: 0,
                    right: columns - 1
                }),
                "U+{:04X}",
                c as u32
            );
            assert_eq!(atlas.unihex_advance(c), Some(advance), "art advance");
            assert_eq!(
                megu_ui::draw::installed_advance(c),
                Some(advance),
                "the metric pass publishes the same advance as the art for U+{:04X}",
                c as u32
            );
        }
        megu_ui::draw::clear_text_metrics();
    }

    #[test]
    fn bold_italic_rules_and_obfuscation_follow_the_bytecode() {
        let png = ink_png(2, 8, &[&[0], &[0]]);
        let font = bitmap_font_json(8, 7, "AB");
        let metrics = metrics_from_jar(
            "style-math",
            &[
                ("assets/minecraft/font/default.json", font.as_bytes()),
                ("assets/minecraft/textures/font/ascii.png", &png),
            ],
        );
        assert_eq!(metrics.advance('A'), Some(2.0));

        // Bold is a second draw at `x + getBoldOffset()` with an unshifted y,
        // and the pen moves by the unrounded `advance + bold_offset`.
        let bold = VanillaTextStyle {
            bold: true,
            ..VanillaTextStyle::default()
        };
        let placements = vanilla_glyph_placements(&metrics, "AB", bold, 10.0);
        assert_eq!(placements.len(), 2);
        assert_eq!((placements[0].x, placements[0].bold_x), (10.0, Some(11.0)));
        assert_eq!(placements[0].advance, 3.0);
        assert_eq!(placements[1].x, 13.0);
        let plain = vanilla_glyph_placements(&metrics, "AB", VanillaTextStyle::default(), 10.0);
        assert_eq!(plain[0].bold_x, None);
        assert_eq!(plain[1].x, 12.0);
        assert_eq!(metrics.string_width("AB", true), 6);
        assert_eq!(metrics.string_width("AB", false), 4);
        // `§l` reaches the same pen through the legacy-format parser.
        assert_eq!(metrics.formatted_width("§lAB"), 6);
        assert_eq!(metrics.formatted_width("AB"), 4);

        // A unifont glyph overrides *both* offsets to 0.5 (`fls$d.a`/`.b`).
        let unifont = VanillaGlyphMetric {
            codepoint: 0x4E00,
            advance: 9.0,
            ascent: None,
            ink_box: Some((0, 15)),
            provider: VanillaFontMetricProvider::Unihex,
            provider_rank: 0,
            bold_offset: VANILLA_UNIHEX_OFFSET,
            shadow_offset: VANILLA_UNIHEX_OFFSET,
        };
        assert_eq!(unifont.advance_for(true), 9.5);
        assert_eq!(unifont.shadow_offset, 0.5);

        // Italic shear (`flh.a`): 0.25 px of x per px of y over the box.
        assert_eq!(vanilla_italic_shear(true, 0.0, 8.0), (1.0, -1.0));
        assert_eq!(vanilla_italic_shear(false, 0.0, 8.0), (0.0, 0.0));

        // The two 1-px rules (`fhx$b.accept`): 1 px left of the pen to the
        // bold advance, strikethrough `y + 3.5 ..= y + 4.5`, underline
        // `y + 8.0 ..= y + 9.0`, both with the shadow copy offset applied.
        let strike = VanillaTextRule::Strikethrough.band(10.0, 20.0, 9.0, 0.0);
        assert_eq!(
            (strike.left, strike.top, strike.right, strike.bottom),
            (9.0, 24.5, 19.0, 23.5)
        );
        let under = VanillaTextRule::Underline.band(10.0, 20.0, 9.0, 0.0);
        assert_eq!((under.top, under.bottom), (29.0, 28.0));
        let shadowed = VanillaTextRule::Underline.band(10.0, 20.0, 9.0, 1.0);
        assert_eq!(
            (shadowed.left, shadowed.top, shadowed.right),
            (10.0, 30.0, 20.0)
        );

        // `§k` pools key on the *ceiled* advance, so a substitution can never
        // move the pen differently from the glyph it replaces.
        let pools = VanillaObfuscationPools::from_metrics(&metrics);
        assert_eq!(pools.bucket(2.0).to_vec(), vec![u32::from('A'), u32::from('B')]);
        assert_eq!(
            pools.pick(u32::from('A'), 2.0, 0),
            VanillaObfuscatedGlyph::Substituted(u32::from('A'))
        );
        assert_eq!(
            pools.pick(u32::from('A'), 2.0, 1),
            VanillaObfuscatedGlyph::Substituted(u32::from('B'))
        );
        assert_eq!(
            pools.pick(u32::from('A'), 2.0, 2),
            VanillaObfuscatedGlyph::Substituted(u32::from('A')),
            "the pick cycles, so the UI animates without a frame timer"
        );
        // Space is exempt from substitution, and an advance with no bucket
        // draws the MISSING glyph.
        assert_eq!(
            pools.pick(32, 4.0, 7),
            VanillaObfuscatedGlyph::Literal(32)
        );
        assert_eq!(
            pools.pick(u32::from('A'), 30.0, 0),
            VanillaObfuscatedGlyph::Missing
        );
        for rng in 0..8 {
            let VanillaObfuscatedGlyph::Substituted(replacement) =
                pools.pick(u32::from('A'), 2.0, rng)
            else {
                panic!("a populated bucket must substitute");
            };
            let replacement = char::from_u32(replacement).unwrap();
            assert_eq!(
                vanilla_ceil(metrics.advance_of(replacement, false)),
                vanilla_ceil(metrics.advance_of('A', false)),
                "a substituted glyph keeps the ceiled advance"
            );
        }
    }

    #[test]
    fn shadow_color_is_the_bytecode_quarter_channel() {
        // `(channel / 255.0f) * 0.25f` kept as a float and truncated is
        // `channel / 4` for every 8-bit value, which is exactly what the packed
        // mask computes.
        for channel in 0u16..=255 {
            let c = channel as u8;
            assert_eq!(vanilla_text_shadow_color([c; 3]), [c / 4; 3]);
        }
    }

    /// An unrecognized `§x` pair stays literal **as written**: the case-fold is
    /// the lookup key only, so `§Z` is not rewritten to `§z` on its way to the
    /// pen. `megu_ui::draw::styled_chars` (both painters) keeps the pair
    /// untouched, so a lowered copy here made the measure and the paint disagree
    /// about the very characters they are supposed to be measuring.
    #[test]
    fn unrecognized_formatting_pairs_survive_verbatim() {
        let spans = parse_legacy_formatting("§Zab");
        assert_eq!(spans.len(), 1, "one plain run: {:?}", spans);
        assert_eq!(spans[0].text, "§Zab");
        assert_eq!(spans[0].style, VanillaTextStyle::default());

        // A recognized code still consumes its pair and switches the style, and
        // the text around it is untouched.
        let mixed = parse_legacy_formatting("a§Lb§Qc");
        assert_eq!(
            mixed
                .iter()
                .map(|span| (span.text.as_str(), span.style.bold))
                .collect::<Vec<_>>(),
            vec![("a", false), ("b§Qc", true)]
        );

        // A trailing lone `§` is literal too, and a non-ASCII character after
        // `§` is not a code at all.
        assert_eq!(parse_legacy_formatting("a§")[0].text, "a§");
        assert_eq!(parse_legacy_formatting("§あ")[0].text, "§あ");
    }
}
