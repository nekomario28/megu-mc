// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Revision-keyed glyph resolution: one lock per string, not per glyph.
//!
//! Every painter in [`crate::draw`] decides, per codepoint, which provider
//! branch owns a glyph ([`GlyphSource`]), what it advances, and what art it
//! paints. Doing that from the process-wide installs costs one
//! [`TextMetrics`] read, one [`crate::draw::FontAtlas`] read and up to four
//! [`crate::font_cjk`] pack reads **per glyph per pass** — for a shadowed,
//! bold Japanese label that is a dozen lock acquisitions for a dozen glyphs,
//! and every one of them contends with the host's one-shot installer.
//!
//! [`ResolvedGlyphTable`] replaces that with a single derived snapshot:
//!
//! * **Snapshot, not probes.** The table owns `Arc`s of the installed
//!   [`TextMetrics`] table, the baked [`crate::draw::FontAtlas`] sheet and the
//!   [`crate::font_cjk::GlyphAtlas`] pack, so a resolved glyph needs no global
//!   lock at all. [`snapshot`] takes the install lock once per *string* and
//!   hands the caller `Arc<ResolvedGlyphTable>`.
//! * **Derived, never listed.** Every entry is computed from those installs at
//!   resolution time ([`ResolvedGlyphTable::resolve`]); this module carries no
//!   vanilla codepoint, advance or sprite table of its own. The only constant
//!   is [`DIRECT_LIMIT`], a cache-layout bound (ASCII through kana), not
//!   content.
//! * **Revision-keyed.** [`note_font_change`] bumps the font revision from
//!   every install/clear path; [`snapshot`] rebuilds when the stamp no longer
//!   matches, so a test (or a host) that mutates providers in any order always
//!   reads fresh answers. Entries are memoised lazily per codepoint
//!   ([`std::sync::OnceLock`]), so a rebuild only pays for glyphs actually
//!   drawn.
//!
//! Resolution order is Vanilla's first-provider-wins chain and is unchanged by
//! the cache: a baked `bitmap` cell, then the `ascii.png` face, then a `unihex`
//! glyph, then Vanilla's `MissingGlyph`, then the built-in clean-room tiles.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use crate::draw::{
    FontAtlas, SheetCell, TextMetrics, TextStyle, FONT_8X8, FULLWIDTH_PX, GLYPH_SIZE,
    TEXT_SHADOW_OFFSET,
};
use crate::font_cjk::{external_font_snapshot, GlyphAtlas, GlyphRows16, MISSING_GLYPH_ADVANCE};

/// Highest codepoint the direct-indexed tier memoises: `0x3200`, i.e. printable
/// ASCII, the Latin/Greek/Cyrillic/punctuation blocks and the kana blocks a
/// bilingual label is made of. Above it [`ResolvedGlyphTable::glyph`] derives
/// the glyph per call from the snapshot providers — still lock-free, just not
/// memoised. A cache-layout bound, not a content table.
const DIRECT_LIMIT: u32 = 0x3200;

/// Retry budget for [`ResolvedGlyphTable::capture`] when an installer lands
/// mid-capture. Three retries is already far past the one-shot host sequence;
/// the loop is bounded so a pathological installer cannot spin here.
const CAPTURE_ATTEMPTS: u32 = 3;

static FONT_REVISION: AtomicU64 = AtomicU64::new(0);

/// Record that a font provider changed, invalidating every derived table.
/// Called by [`crate::draw::install_text_metrics`] / `clear_text_metrics` /
/// `install_font_atlas` / `clear_font_atlas` and
/// [`crate::font_cjk::install_external_font`] / `clear_external_font`.
pub(crate) fn note_font_change() {
    FONT_REVISION.fetch_add(1, Ordering::Release);
}

/// Monotonic revision of everything [`snapshot`] derives from.
pub(crate) fn font_revision() -> u64 {
    FONT_REVISION.load(Ordering::Acquire)
}

/// Diagnostic probe for parity testing: returns `(source_name, advance_px, missing)`
/// for a single codepoint through the exact production [`ResolvedGlyphTable`] path.
pub fn probe_glyph_resolution(c: char) -> (&'static str, u32, bool) {
    if c == ' ' {
        return ("space", 4, false);
    }
    let table = snapshot();
    let g = table.glyph(c);
    match g.source {
        GlyphSource::Baked => ("bitmap", g.advance, false),
        GlyphSource::Ascii => ("bitmap", g.advance, false),
        GlyphSource::Unifont => ("unihex", g.advance, false),
        GlyphSource::Missing => ("missing", g.advance, true),
        GlyphSource::Builtin => {
            if c.is_ascii() && (0x20..=0x7E).contains(&(c as u32)) {
                ("builtin", g.advance, false)
            } else if crate::font_cjk::lookup_extra(c).is_some() {
                ("builtin_cjk", g.advance, false)
            } else {
                ("missing", g.advance, true)
            }
        }
    }
}

/// `splitmix64` — the deterministic mixer standing in for Vanilla's
/// `RandomSource` in [`ResolvedGlyphTable::obfuscated`]. Chosen for being
/// allocation-free, stateless and platform-stable, so a `§k` test can pin its
/// output.
pub(crate) fn splitmix64(mut state: u64) -> u64 {
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

// ---------------------------------------------------------------------------
// One resolved glyph
// ---------------------------------------------------------------------------

/// Which provider branch owns one codepoint's art — the single decision point
/// the pen, the quad tessellator and the software rasterizer all read, so
/// measure and paint can never disagree about a glyph's advance, its box or its
/// bold/shadow offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlyphSource {
    /// A `bitmap` provider cell baked onto the glyph sheet.
    Baked,
    /// A printable-ASCII cell owned by the built-in face or an installed
    /// `ascii.png` table.
    Ascii,
    /// A `unihex` provider glyph from the installed Unifont pack.
    Unifont,
    /// The built-in clean-room table's own art
    /// ([`crate::font_cjk::EXTRA_GLYPHS`], [`crate::draw::FALLBACK_GLYPH`]).
    Builtin,
    /// No provider answered: Vanilla's `MissingGlyph` `5 × 8` face.
    Missing,
}

/// One codepoint's resolved glyph: the branch that owns it, its scale-1 pen
/// advance, the atlas/`ascii.png`/Unifont payload that branch paints, and the
/// built-in tile geometry the clean-room arms need.
///
/// `Copy` and small enough to return by value, so the painters read it out of
/// the memo table (`OnceLock::get_or_init`) without touching a lock or an
/// allocation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedGlyph {
    /// Provider branch that owns this codepoint.
    pub(crate) source: GlyphSource,
    /// Logical advance at `scale = 1`, in pixels.
    pub(crate) advance: u32,
    /// Baked sheet cell, when [`GlyphSource::Baked`] owns the codepoint.
    pub(crate) sheet: Option<SheetCell>,
    /// `ascii.png`/built-in face cell, when the codepoint is printable ASCII.
    pub(crate) ascii: Option<AsciiGlyph>,
    /// Unifont source glyph, when the pack covers the codepoint.
    pub(crate) unifont: Option<GlyphRows16>,
    /// First built-in atlas tile of the glyph ([`crate::draw::glyph_index`]).
    pub(crate) tile: u32,
    /// Width class: `true` for a full-width (two-cell) clean-room glyph.
    pub(crate) wide: bool,
}

impl ResolvedGlyph {
    /// Device-pixel drop-shadow displacement at `scale`, quantized to the
    /// nearest whole pixel — see [`shadow_shift`].
    pub(crate) fn shadow_shift(&self, scale: u32) -> i32 {
        shadow_shift(self.source, scale)
    }

    /// Device-pixel bold step at `scale` — the amount the pen grows for a `§l`
    /// glyph — see [`bold_step`].
    pub(crate) fn bold_step(&self, scale: u32) -> i32 {
        bold_step(self.source, scale)
    }

    /// Vanilla `fhx.a`'s second-draw x offset at `scale`: the float
    /// `getBoldOffset()` rounded to whole device pixels.
    pub(crate) fn bold_draw_offset(&self, scale: u32) -> i32 {
        (bold_offset_of(self.source) * scale as f32).round() as i32
    }

    /// Pen advance of this glyph in device px for `style` at `scale`: the
    /// resolved advance scaled, plus Vanilla's bold offset for a `§l` span.
    pub(crate) fn styled_advance(&self, style: TextStyle, scale: u32) -> i32 {
        let plain = self.advance as i32 * scale as i32;
        if style.bold {
            plain + self.bold_step(scale)
        } else {
            plain
        }
    }
}

/// One printable-ASCII cell: the eight row bytes actually painted plus the
/// advances and bearings the pen and the quads are derived from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AsciiGlyph {
    pub(crate) bitmap: [u8; 8],
    pub(crate) external: bool,
    pub(crate) left: u32,
    pub(crate) width: u32,
    pub(crate) advance: u32,
    /// Left bearing of the painted ink in scale-1 pixels: the installed
    /// Vanilla metric's leading gutter when one drives `c`, otherwise 0 —
    /// the clean-room estimate is ink-derived, so its ink starts at the pen.
    pub(crate) bearing: u32,
}

impl AsciiGlyph {
    pub(crate) fn pixels(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.bitmap.iter().enumerate().flat_map(move |(row, bits)| {
            (0..self.width)
                .filter(move |col| bits & (0x80 >> (self.left + col)) != 0)
                .map(move |col| (col + self.bearing, row as u32))
        })
    }
}

// ---------------------------------------------------------------------------
// The published table
// ---------------------------------------------------------------------------

/// One immutable, revision-stamped snapshot of every glyph provider plus the
/// memo table derived from it. See the module docs.
pub(crate) struct ResolvedGlyphTable {
    /// [`font_revision`] this table was captured at.
    revision: u64,
    /// Installed advance table (Vanilla `font/*.json` providers).
    metrics: Option<Arc<TextMetrics>>,
    /// Baked glyph sheet ([`crate::draw::install_font_atlas`]).
    sheet: Option<Arc<FontAtlas>>,
    /// Installed `bitmap`/`unihex`/`ascii.png` pack.
    atlas: Option<Arc<GlyphAtlas>>,
    /// A provider chain published advances, so "uncovered" means Vanilla's
    /// `MissingGlyph` rather than "no font data at all".
    metrics_resolved: bool,
    /// Memoised glyphs for `0..DIRECT_LIMIT`, filled on first use.
    direct: Vec<OnceLock<ResolvedGlyph>>,
}

/// The published table, replaced whenever [`font_revision`] moves.
static TABLE: RwLock<Option<Arc<ResolvedGlyphTable>>> = RwLock::new(None);

/// The current [`ResolvedGlyphTable`] — the one lock a painter takes per
/// string. Rebuilds on a revision mismatch, so any install order is observed.
pub(crate) fn snapshot() -> Arc<ResolvedGlyphTable> {
    if let Some(table) = TABLE
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
    {
        if table.revision() == font_revision() {
            return Arc::clone(table);
        }
    }
    let mut published = TABLE.write().unwrap_or_else(|error| error.into_inner());
    if let Some(table) = published.as_ref() {
        if table.revision() == font_revision() {
            return Arc::clone(table);
        }
    }
    let fresh = ResolvedGlyphTable::capture();
    *published = Some(Arc::clone(&fresh));
    fresh
}

impl ResolvedGlyphTable {
    /// Capture the installed providers into a fresh table.
    ///
    /// An install that lands between the snapshots and the revision stamp would
    /// leave a table whose contents are older than its stamp — and therefore
    /// served as fresh. The capture is therefore retried while the revision
    /// moves, bounded by [`CAPTURE_ATTEMPTS`]; the last attempt's stamp is
    /// always at least as new as its contents, so the next [`snapshot`] call
    /// observes any later install.
    fn capture() -> Arc<Self> {
        let mut attempts = 0;
        loop {
            let before = font_revision();
            let metrics = crate::draw::text_metrics_snapshot();
            let metrics_resolved = metrics.as_ref().is_some_and(|metrics| !metrics.is_empty());
            let table = Self {
                revision: before,
                metrics,
                sheet: crate::draw::font_atlas_snapshot(),
                atlas: external_font_snapshot(),
                metrics_resolved,
                direct: std::iter::repeat_with(OnceLock::new)
                    .take(DIRECT_LIMIT as usize)
                    .collect(),
            };
            if font_revision() == before || attempts >= CAPTURE_ATTEMPTS {
                return Arc::new(table);
            }
            attempts += 1;
        }
    }

    /// Revision this table was captured at.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Resolved glyph for `c`: memoised inside the direct tier, derived per call
    /// above it. Neither path takes a lock.
    pub(crate) fn glyph(&self, c: char) -> ResolvedGlyph {
        if let Some(slot) = self.direct.get(c as usize) {
            return *slot.get_or_init(|| self.resolve(c));
        }
        self.resolve(c)
    }

    /// Advance between consecutive text lines in scale-1 pixels, from this
    /// snapshot's advance table.
    pub(crate) fn line_height(&self) -> u32 {
        self.metrics.as_ref().map_or(
            crate::vanilla_metrics::FONT_LINE_HEIGHT,
            |metrics| metrics.line_height(),
        )
    }

    /// Vanilla `FontSet.getRandomGlyph` for `c`: pick a codepoint from the
    /// installed pool whose ceiled advance equals `c`'s, so an obfuscated glyph
    /// never changes the run's width. `None`/empty pool keeps `c`, which is
    /// Vanilla's "fall back to the glyph itself" branch.
    pub(crate) fn obfuscated(&self, c: char, ordinal: usize, seed: u64) -> char {
        let advance = self.glyph(c).advance;
        let pool = self
            .metrics
            .as_ref()
            .map(|metrics| metrics.obfuscation_pool(advance))
            .filter(|pool| !pool.is_empty());
        let Some(pool) = pool else {
            return c;
        };
        let pick = splitmix64(seed ^ ordinal as u64) % pool.len() as u64;
        pool.get(pick as usize)
            .and_then(|&codepoint| char::from_u32(codepoint))
            .unwrap_or(c)
    }

    /// Derive `c`'s glyph from the snapshot providers — the uncached resolution
    /// every memo entry is a faithful copy of.
    fn resolve(&self, c: char) -> ResolvedGlyph {
        let sheet = self.sheet_cell(c);
        let ascii = self.ascii_glyph(c);
        let unifont = self.unifont(c);
        let missing = self.is_missing(c);
        let source = if sheet.is_some() {
            GlyphSource::Baked
        } else if ascii.is_some() {
            GlyphSource::Ascii
        } else if unifont.is_some() {
            GlyphSource::Unifont
        } else if missing {
            GlyphSource::Missing
        } else {
            GlyphSource::Builtin
        };
        let cells = self.cells(c, ascii.is_some());
        ResolvedGlyph {
            source,
            advance: self.advance_of(c, ascii.as_ref(), unifont.as_ref(), missing, cells),
            sheet,
            ascii,
            unifont,
            tile: crate::draw::glyph_index(c),
            wide: cells >= 2,
        }
    }

    /// Baked provider cell for `c` on this snapshot's sheet.
    fn sheet_cell(&self, c: char) -> Option<SheetCell> {
        self.sheet.as_deref().and_then(|sheet| sheet.cell(c))
    }

    /// `ascii.png`/built-in face cell for `c`, when the codepoint is printable
    /// ASCII.
    fn ascii_glyph(&self, c: char) -> Option<AsciiGlyph> {
        let external = self
            .atlas
            .as_deref()
            .and_then(|atlas| atlas.ascii_glyph(c));
        ascii_glyph_from(c, self.metrics.as_deref(), external)
    }

    /// Unifont source glyph for `c` on this snapshot's pack.
    fn unifont(&self, c: char) -> Option<GlyphRows16> {
        self.atlas
            .as_deref()
            .and_then(|atlas| atlas.unifont_glyph(c))
    }

    /// `true` when `c` is a codepoint a resolved provider chain answered
    /// nothing for — Vanilla's `MissingGlyph` fallback.
    ///
    /// Gated on the chain having published advances: "uncovered" only means
    /// `MissingGlyph` once a chain exists, so a host with no local assets keeps
    /// its clean-room width classes.
    fn is_missing(&self, c: char) -> bool {
        self.metrics_resolved && !self.covers(c)
    }

    /// `true` when `c` has a real glyph: printable ASCII, the built-in extended
    /// table, or a cell the installed pack carries.
    fn covers(&self, c: char) -> bool {
        if (0x20..=0x7e).contains(&(c as u32)) {
            return true;
        }
        if crate::font_cjk::lookup_extra(c).is_some() {
            return true;
        }
        self.atlas
            .as_deref()
            .is_some_and(|atlas| atlas.covers(c))
    }

    /// Width class of `c` in 8-px source cells, the cell-budget measure
    /// ([`crate::draw::glyph_cells`]) — not the rendered pen advance.
    fn cells(&self, c: char, ascii: bool) -> u32 {
        if ascii {
            return 1;
        }
        if let Some(bitmap) = self
            .atlas
            .as_deref()
            .and_then(|atlas| atlas.glyph_bitmap(c))
        {
            return u32::from(bitmap.cells.max(1));
        }
        if let Some((_, bitmap)) = crate::font_cjk::lookup_extra(c) {
            return u32::from(bitmap.cells.max(1));
        }
        if crate::font_cjk::is_fullwidth_codepoint(c as u32) {
            return 2;
        }
        1
    }

    /// Logical pixel advance of `c` at scale 1 — the installed table's own
    /// number when it covers the codepoint, else the painted art's, else
    /// Vanilla's `MissingGlyph`/width-class fallback.
    fn advance_of(
        &self,
        c: char,
        ascii: Option<&AsciiGlyph>,
        unifont: Option<&GlyphRows16>,
        missing: bool,
        cells: u32,
    ) -> u32 {
        if let Some(advance) = self.metrics.as_ref().and_then(|metrics| metrics.advance(c)) {
            return advance;
        }
        if let Some(glyph) = ascii {
            return glyph.advance;
        }
        if let Some(advance) = unifont.and_then(|glyph| glyph.unihex_advance()) {
            return advance;
        }
        if missing {
            return MISSING_GLYPH_ADVANCE;
        }
        if cells >= 2 {
            FULLWIDTH_PX
        } else {
            GLYPH_SIZE
        }
    }
}

// ---------------------------------------------------------------------------
// Per-codepoint derivation shared by the table and the diagnostics below
// ---------------------------------------------------------------------------

/// Build one printable-ASCII cell from `c`, the installed advance table and the
/// `ascii.png` bitmap the pack supplied (if any).
pub(crate) fn ascii_glyph_from(
    c: char,
    metrics: Option<&TextMetrics>,
    external: Option<[u8; 8]>,
) -> Option<AsciiGlyph> {
    if !(' '..='~').contains(&c) {
        return None;
    }
    let bitmap = external.unwrap_or(FONT_8X8[c as usize - ' ' as usize]);
    let (left, width) = ascii_ink_bounds(&bitmap);
    // Keep leading gutter only when `left + width <= adv` so a narrower
    // external Vanilla metric (e.g. `2` for col-0 `'i'`/`.`) cannot push
    // built-in `FONT_8X8` ink (col 2) on top of the following glyph.
    let metric = metrics.and_then(|metrics| metrics.advance(c));
    Some(AsciiGlyph {
        bitmap,
        external: external.is_some(),
        left,
        width,
        advance: metric.unwrap_or_else(|| estimated_ascii_advance(c, width)),
        bearing: if metric.is_some_and(|advance| left + width <= advance) {
            left
        } else {
            0
        },
    })
}

/// Horizontal ink bounds in an 8×8 cell, with MSB at the left edge.
pub(crate) fn ascii_ink_bounds(bitmap: &[u8; 8]) -> (u32, u32) {
    let columns = bitmap.iter().fold(0, |columns, row| columns | row);
    if columns == 0 {
        return (0, 0);
    }
    let left = columns.leading_zeros();
    (left, GLYPH_SIZE - left - columns.trailing_zeros())
}

/// Clean-room ASCII advance at scale 1: the glyph's ink width plus one pixel of
/// spacing. It is the only advance source for a host without local Minecraft
/// assets, and the reference an installed [`TextMetrics`] table replaces.
pub(crate) fn estimated_ascii_advance(c: char, ink_span: u32) -> u32 {
    if c == ' ' {
        4
    } else {
        ink_span + 1
    }
}

/// Vanilla `GlyphInfo.getBoldOffset()` for one provider branch: the `1.0f`
/// default of `ezl.a()`, or the `0.5f` `UnihexProvider$Glyph` override
/// (`fls$d.a()` → `ldc 0.5f`). The bold second draw sits this far right of the
/// first, and the advance grows by the same amount (`ezl.a(boolean)`).
fn bold_offset_of(source: GlyphSource) -> f32 {
    match source {
        GlyphSource::Unifont => 0.5,
        _ => 1.0,
    }
}

/// Vanilla `GlyphInfo.getShadowOffset()` for one provider branch: the `1.0f`
/// default of `ezl.b()` — the same pair [`TEXT_SHADOW_OFFSET`] publishes as
/// `VanillaThemeTokens::TEXT_SHADOW_OFFSET_PX` — or `UnihexProvider$Glyph`'s
/// `0.5f` (`fls$d.b()`). `Font$TextRenderOutput.accept` adds it to both x and y
/// of the drop-shadow pass, so a CJK shadow sits half a pixel closer than a
/// Latin one.
fn shadow_offset_of(source: GlyphSource) -> f32 {
    match source {
        GlyphSource::Unifont => 0.5,
        _ => TEXT_SHADOW_OFFSET[0] as f32,
    }
}

/// Device-pixel bold step of one glyph at `scale`.
///
/// Vanilla adds the unrounded `getBoldOffset()` to the float advance and ceils
/// only the string total; this integer pen ceils per glyph, so the step is
/// `ceil(offset × scale)` — never narrower than Vanilla, so a bold glyph cannot
/// collide with the one after it.
pub(crate) fn bold_step(source: GlyphSource, scale: u32) -> i32 {
    (bold_offset_of(source) * scale as f32).ceil() as i32
}

/// Device-pixel drop-shadow displacement of one glyph at `scale`, quantized to
/// the nearest whole pixel: Vanilla's fractional `getShadowOffset()` shifts a
/// floated quad and lets the GPU cover the fractional pixels, while these
/// painters emit whole-pixel quads, so `round` is the closest reproducible
/// placement.
pub(crate) fn shadow_shift(source: GlyphSource, scale: u32) -> i32 {
    (shadow_offset_of(source) * scale as f32).round() as i32
}

#[cfg(test)]
pub(crate) mod tests_support {
    /// Serializes the process-wide font installs the glyph tests drive: the
    /// advance table, the baked sheet and the external pack are global, exactly
    /// like the host's one-shot installer.
    static FONT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn font_lock() -> std::sync::MutexGuard<'static, ()> {
        FONT_LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::font_lock;
    use super::*;
    use crate::draw::{
        clear_font_atlas, clear_text_metrics, install_font_atlas, install_text_metrics,
        tessellate_draw_list_full_into, GuiSpriteAtlas, ItemIconAtlas, UiColor, UiDrawList, UiRect,
    };
    use crate::font_cjk::{clear_external_font, install_external_font, GlyphAtlas};

    /// A 16-px Unifont ideograph (U+4E00) whose ink fills the whole grid, so its
    /// provider ink span is 16 columns and Vanilla's advance is
    /// `16 / 2 + 1 = 9` over an 8-px box.
    const FULL_IDEOGRAPH: &str =
        "4E00:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n";

    fn reset_installs() {
        clear_text_metrics();
        clear_font_atlas();
        clear_external_font();
    }

    /// One `bitmap` provider cell: 8×8 at the `ascii.png` height/ascent, ink in
    /// the top-left pixel only.
    fn provider_cell_fixture() -> crate::font_cjk::ProviderCell {
        let mut rows = [0u16; 16];
        rows[0] = 0x8000;
        crate::font_cjk::ProviderCell {
            cell_w: 8,
            cell_h: 8,
            height: 8,
            ascent: 7,
            provider: 0,
            rows,
        }
    }

    /// The codepoints every resolution assertion walks: printable ASCII, a
    /// space, kana, an ideograph, the full-width fallback and an astral
    /// codepoint that no provider covers.
    const PROBE_CODEPOINTS: [char; 9] = [' ', 'A', 'i', '~', 'あ', 'ア', '一', '\u{3000}', '\u{1f600}'];

    #[test]
    fn memoised_entries_match_a_fresh_derivation() {
        let _guard = font_lock();
        reset_installs();
        let atlas = GlyphAtlas::load_unifont_hex(FULL_IDEOGRAPH).expect("synthetic pack");
        install_external_font(atlas);
        install_text_metrics(
            TextMetrics::vanilla()
                .with_advance('A', 6)
                .with_advance('i', 2)
                .with_advance('あ', 9),
        );
        let table = snapshot();
        // `capture` derives a second table whose memo tier is untouched, so
        // every entry below is a cached value compared against the uncached
        // derivation of the same providers.
        let uncached = ResolvedGlyphTable::capture();
        for c in PROBE_CODEPOINTS {
            let cached = table.glyph(c);
            assert_eq!(
                cached,
                uncached.resolve(c),
                "memoised glyph for {c:?} must equal a fresh derivation"
            );
            // Reading it twice proves the memo tier answers the same value.
            assert_eq!(cached, table.glyph(c), "memo entry for {c:?} is stable");
        }
        // The installed advances are the memoised ones, not the estimates.
        assert_eq!(table.glyph('A').advance, 6);
        assert_eq!(table.glyph('i').advance, 2);
        assert_eq!(table.glyph('あ').advance, 9);
        // The pack's own advance for an ideograph is `span / 2 + 1`.
        assert_eq!(table.glyph('一').advance, 9);
        assert_eq!(table.glyph('一').source, GlyphSource::Unifont);
        assert_eq!(table.glyph('A').source, GlyphSource::Ascii);
        reset_installs();
    }

    #[test]
    fn bold_and_shadow_offsets_follow_the_resolved_branch() {
        let _guard = font_lock();
        reset_installs();
        let atlas = GlyphAtlas::load_unifont_hex(FULL_IDEOGRAPH).expect("synthetic pack");
        install_external_font(atlas);
        let table = snapshot();
        let unlatin = table.glyph('一');
        let latin = table.glyph('A');
        assert_eq!(unlatin.source, GlyphSource::Unifont);
        assert_eq!(latin.source, GlyphSource::Ascii);
        for scale in 1..=4u32 {
            // Unihex overrides both offsets to `0.5f`; everything else keeps
            // Vanilla's `1.0f` default.
            assert_eq!(unlatin.shadow_shift(scale), (scale as f32 * 0.5).round() as i32);
            assert_eq!(unlatin.bold_step(scale), (scale as f32 * 0.5).ceil() as i32);
            assert_eq!(latin.shadow_shift(scale), scale as i32);
            assert_eq!(latin.bold_step(scale), scale as i32);
            assert_eq!(latin.bold_draw_offset(scale), scale as i32);
        }
        let bold = TextStyle {
            bold: true,
            ..TextStyle::default()
        };
        assert_eq!(
            latin.styled_advance(bold, 2),
            latin.advance as i32 * 2 + 2,
            "a bold span adds the branch's own step"
        );
        reset_installs();
    }

    #[test]
    fn installing_advances_invalidates_the_table() {
        let _guard = font_lock();
        reset_installs();
        // Use a Private Use Area codepoint so parallel layout tests measuring
        // ASCII strings never observe a mutated advance while this test runs.
        const PROBE: char = '\u{E101}';
        let before = snapshot();
        let revision = before.revision();
        assert_eq!(before.glyph(PROBE).advance, snapshot().glyph(PROBE).advance);
        install_text_metrics(TextMetrics::vanilla().with_advance(PROBE, 9));
        let after = snapshot();
        assert_ne!(after.revision(), revision, "an install must bump the revision");
        assert_eq!(after.glyph(PROBE).advance, 9);
        install_text_metrics(TextMetrics::vanilla().with_advance(PROBE, 5));
        assert_eq!(snapshot().glyph(PROBE).advance, 5, "replace-on-install");
        clear_text_metrics();
        assert_eq!(
            snapshot().glyph(PROBE).advance,
            crate::draw::glyph_advance(PROBE),
            "clearing hands the pen back to the same answer the table derives"
        );
        reset_installs();
    }

    #[test]
    fn installing_a_sheet_invalidates_the_table() {
        let _guard = font_lock();
        reset_installs();
        let atlas = GlyphAtlas::load_unifont_hex(FULL_IDEOGRAPH).expect("synthetic pack");
        install_external_font(atlas);
        let mut pack = GlyphAtlas::default();
        pack.insert_cell('\u{e9}', provider_cell_fixture());
        install_external_font(pack);
        let sheet = crate::draw::build_font_atlas();
        assert!(sheet.cell_count() > 0, "the fixture bakes a provider cell");
        let before = snapshot();
        assert_ne!(before.glyph('\u{e9}').source, GlyphSource::Baked);
        let revision = before.revision();
        install_font_atlas(sheet);
        let after = snapshot();
        assert_ne!(after.revision(), revision, "a sheet install bumps the revision");
        assert_eq!(after.glyph('\u{e9}').source, GlyphSource::Baked);
        clear_font_atlas();
        assert_ne!(snapshot().glyph('\u{e9}').source, GlyphSource::Baked);
        reset_installs();
    }

    #[test]
    fn installing_a_pack_invalidates_the_table() {
        let _guard = font_lock();
        reset_installs();
        assert_eq!(snapshot().glyph('一').source, GlyphSource::Builtin);
        let revision = snapshot().revision();
        let atlas = GlyphAtlas::load_unifont_hex(FULL_IDEOGRAPH).expect("synthetic pack");
        install_external_font(atlas);
        let after = snapshot();
        assert_ne!(after.revision(), revision, "a pack install bumps the revision");
        assert_eq!(after.glyph('一').source, GlyphSource::Unifont);
        assert_eq!(after.glyph('一').advance, 9);
        clear_external_font();
        assert_eq!(snapshot().glyph('一').source, GlyphSource::Builtin);
        reset_installs();
    }

    #[test]
    fn tessellation_is_bit_identical_across_table_rebuilds() {
        let _guard = font_lock();
        reset_installs();
        let atlas = GlyphAtlas::load_unifont_hex(FULL_IDEOGRAPH).expect("synthetic pack");
        install_external_font(atlas);
        install_text_metrics(TextMetrics::vanilla().with_advance('A', 6).with_advance('あ', 9));

        let mut list = UiDrawList::new();
        list.text_shadowed(4, 3, 2, UiColor::rgb(255, 255, 255), "A㍿あ一");

        let mut first = Vec::new();
        let mut first_indices = Vec::new();
        tessellate_draw_list_full_into(
            &list,
            64,
            64,
            &ItemIconAtlas::default(),
            &GuiSpriteAtlas::default(),
            &mut first,
            &mut first_indices,
        );
        // A rebuild — same providers, new table — must reproduce the quads
        // byte for byte, so the cache cannot color a pixel differently.
        let _ = snapshot();
        install_text_metrics(TextMetrics::vanilla().with_advance('A', 6).with_advance('あ', 9));
        let mut second = Vec::new();
        let mut second_indices = Vec::new();
        tessellate_draw_list_full_into(
            &list,
            64,
            64,
            &ItemIconAtlas::default(),
            &GuiSpriteAtlas::default(),
            &mut second,
            &mut second_indices,
        );
        assert!(!first.is_empty() && !first_indices.is_empty());
        assert_eq!(first.len(), second.len(), "same quad count after a rebuild");
        assert_eq!(first_indices, second_indices, "same index stream after a rebuild");
        for (a, b) in first.iter().zip(second.iter()) {
            assert_eq!(a.position.map(f32::to_bits), b.position.map(f32::to_bits));
            assert_eq!(a.uv.map(f32::to_bits), b.uv.map(f32::to_bits));
            assert_eq!(a.color.map(f32::to_bits), b.color.map(f32::to_bits));
        }
        // A mixed-width run advances by the pen the table reports, so the
        // measured width and the painted quads cannot disagree.
        let table = snapshot();
        let expected: i32 = "A㍿あ一".chars().map(|c| table.glyph(c).advance as i32 * 2).sum();
        assert_eq!(
            crate::draw::text_width("A㍿あ一", 2) as i32,
            expected,
            "text_width is the sum of the resolved advances"
        );
        reset_installs();
    }

    #[test]
    fn styled_text_geometry_matches_the_uncached_pen() {
        let _guard = font_lock();
        reset_installs();
        install_text_metrics(TextMetrics::vanilla().with_advance('A', 6));
        let mut list = UiDrawList::new();
        list.fill_rect(UiRect::new(0, 0, 4, 4), UiColor::rgb(1, 2, 3));
        list.text(0, 0, 1, UiColor::rgb(255, 255, 255), "A");
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        tessellate_draw_list_full_into(
            &list,
            64,
            64,
            &ItemIconAtlas::default(),
            &GuiSpriteAtlas::default(),
            &mut vertices,
            &mut indices,
        );
        let uncached = ResolvedGlyphTable::capture();
        let pen = uncached.resolve('A').styled_advance(TextStyle::default(), 1);
        assert_eq!(pen, 6);
        // The fill quad plus the glyph's quads: the pen the table reports is the
        // pen the tessellator stepped by.
        assert!(vertices.len() >= 8, "a fill and one glyph tile");
        let glyph_right = vertices
            .iter()
            .map(|v| v.position[0])
            .fold(f32::MIN, f32::max);
        assert!(
            glyph_right <= pen as f32,
            "no quad is painted past the resolved pen: {glyph_right} > {pen}"
        );
        reset_installs();
    }
}
