// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

/// A 16-column glyph whose ink lives only in columns 2..=13: one hex digit
/// per 4 columns, so each of the 16 rows is `3FFC` (bits 2..=13 set).
const INK_2_TO_13: &str = "4E00:3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC3FFC";

/// The shipped `include/unifont.json` override for the CJK blocks.
const CJK_OVERRIDE: UnihexInkOverride = UnihexInkOverride {
    from: 0x3200,
    to: 0x9FFF,
    left: 0,
    right: 15,
};

#[test]
fn unifont_glyph_crops_to_its_ink_and_reports_the_vanilla_advance() {
    // Without an override the glyph's own ink span rules: 12 columns of
    // ink starting at column 2.
    let atlas = GlyphAtlas::load_unifont_hex(&format!("{INK_2_TO_13}\n")).unwrap();
    let glyph = atlas.unifont_glyph('\u{4E00}').expect("packed glyph");
    assert_eq!(glyph.ink, Some(UnihexInkSpan { left: 2, right: 13 }));
    assert_eq!(glyph.ink_columns(), 12);
    // `span / 2 + 1` = 7, and the box is `span / 2` = 6 px wide.
    assert_eq!(glyph.unihex_advance(), Some(7));
    assert_eq!(atlas.unihex_advance('\u{4E00}'), Some(7));
    assert_eq!(glyph.box_w(), 6.0);
    // The crop left-aligns the ink: provider column 2 is now column 0.
    assert!(glyph.lit(0, 0), "cropped art starts at the box origin");
    assert!(glyph.lit(11, 15), "last inked column survives the crop");
    assert!(!glyph.lit(12, 0), "columns past the span stay blank");

    // A fullwidth CJK ideograph under the shipped `size_overrides` keeps
    // the forced `0..=15` span — the real `include/unifont.json` forces it
    // for every CJK/Hiragana/Katakana/Hangul block, which is why those
    // glyphs advance 9 px and paint an 8 px box no matter their own ink.
    let forced =
        GlyphAtlas::load_unifont_hex_with_overrides(&format!("{INK_2_TO_13}\n"), &[CJK_OVERRIDE])
            .unwrap();
    let wide = forced.unifont_glyph('\u{4E00}').expect("packed glyph");
    assert_eq!(wide.ink, Some(UnihexInkSpan { left: 0, right: 15 }));
    assert_eq!(wide.unihex_advance(), Some(9));
    assert_eq!(
        wide.box_w(),
        UNIHEX_BOX_H as f32,
        "16 source columns over oversample 2"
    );
    assert_eq!(forced.unihex_advance('\u{4E00}'), Some(9));
    // The override widens the box, it does not move the art: ink that was
    // at column 2 is still at column 2.
    assert!(wide.lit(2, 0));
    assert!(!wide.lit(0, 0));
}

#[test]
fn half_width_unifont_glyph_keeps_its_own_span() {
    // Unifont's canonical 8×16 'A': ink in columns 1..=6 of the high byte.
    let atlas = GlyphAtlas::load_unifont_hex("0041:0000000018242442427E424242420000\n").unwrap();
    let glyph = atlas.unifont_glyph('A').expect("packed glyph");
    assert_eq!(glyph.ink, Some(UnihexInkSpan { left: 1, right: 6 }));
    assert_eq!(glyph.unihex_advance(), Some(4), "6 / 2 + 1");
    assert_eq!(glyph.box_w(), 3.0);
    assert_eq!(glyph.cells, 1, "the source width class is unchanged");
    assert!(glyph.lit(0, 7), "column 1 of the source is column 0 now");
}

#[test]
fn blank_glyph_takes_the_zero_span_rule() {
    // Vanilla `fls$f.d()`: no ink at all ⇒ `left 0`, `right = width`, so a
    // blank 16-px glyph is 17 columns wide (advance 9) and a blank 8-px one
    // is 9 columns wide (advance 5). The ideographic space is exactly this
    // glyph, which is why it advances like any other fullwidth codepoint.
    let hex = "3000:0000000000000000000000000000000000000000000000000000000000000000\n";
    let atlas = GlyphAtlas::load_unifont_hex(hex).unwrap();
    let glyph = atlas.unifont_glyph('\u{3000}').expect("packed glyph");
    assert_eq!(glyph.ink, Some(UnihexInkSpan { left: 0, right: 16 }));
    assert_eq!(glyph.ink_columns(), 17);
    assert_eq!(glyph.unihex_advance(), Some(9));
    assert!(!(0..17u32).any(|col| glyph.lit(col, 0)), "the space has no ink");

    let half = GlyphAtlas::load_unifont_hex(
        "0020:00000000000000000000000000000000\n",
    )
    .unwrap();
    let narrow = half.unifont_glyph(' ').expect("packed glyph");
    assert_eq!(narrow.ink, Some(UnihexInkSpan { left: 0, right: 8 }));
    assert_eq!(narrow.unihex_advance(), Some(5));
}

/// Vanilla 1.21.1 `UnihexProvider.readFromStream` (`fls.a(InputStream,
/// fls$h)`) accepts exactly four hex-digit counts — 32/64/96/128, i.e.
/// 8/16/24/32-px rows, always 16 rows tall. A pack that mixes all four must
/// load whole: a 96/128-nibble line may never fail the pack and drop every
/// CJK glyph to tofu.
#[test]
fn unifont_pack_mixes_every_vanilla_row_class() {
    const {
        assert!(
            MAX_UNIFONT_LINE >= 7 + 128,
            "the widest vanilla class must fit the source-line bound"
        );
    };
    let pack: String = [
        (0x4E00u32, "FF"),
        (0x4E01, "FFFF"),
        (0x4E02, "FFFFFF"),
        (0x4E03, "FFFFFFFF"),
    ]
    .iter()
    .map(|(cp, row)| format!("{cp:04X}:{}\n", row.repeat(16)))
    .collect();
    let atlas = GlyphAtlas::load_unifont_hex(&pack).expect("every vanilla row class loads");
    assert_eq!(atlas.glyph_count(), 4, "no row class may be dropped");

    // Full-bleed ink is `left 0`, `right` = the provider's last column, so
    // the span is the whole grid: `getAdvance()` = `span / 2 + 1` gives
    // 5/9/13/17 and the box is `span / 2` px. `columns` is the container
    // width the art occupies — the span over `fold`, so a 24-px grid keeps
    // 12 folded columns and a 32-px grid fills all 16.
    for (c, pixels, fold, columns, advance, box_w) in [
        ('\u{4E00}', 8u8, 1u8, 8u32, 5u32, 4.0f32),
        ('\u{4E01}', 16, 1, 16, 9, 8.0),
        ('\u{4E02}', 24, 2, 12, 13, 12.0),
        ('\u{4E03}', 32, 2, 16, 17, 16.0),
    ] {
        let glyph = atlas.unifont_glyph(c).expect("packed glyph");
        assert_eq!(glyph.ink, Some(UnihexInkSpan { left: 0, right: pixels - 1 }));
        assert_eq!(glyph.fold_scale(), u32::from(fold), "{pixels} px grid");
        assert_eq!(glyph.ink_columns(), columns, "{pixels} px grid");
        assert_eq!(glyph.unihex_advance(), Some(advance), "{pixels} px grid");
        assert_eq!(atlas.unihex_advance(c), Some(advance));
        assert_eq!(glyph.box_w(), box_w, "{pixels} px grid");
        // The art survives the fit: the first and last container column
        // carry ink on every row, nothing is kept past the span, and the
        // painted box samples exactly `ink_columns()` columns over
        // `box_w()` destination pixels.
        assert!(glyph.lit(0, 0) && glyph.lit(columns - 1, 15), "{pixels} px ink");
        assert!(!glyph.lit(columns, 0), "{pixels} px kept columns past the span");
    }
}

/// A wide row is folded 2:1, which is exactly the max-pool the painter does
/// (`scaled_unifont_lit` samples provider columns `[2dx, 2dx+2)`), so a
/// stroke on either column of a pair must light the container column — no
/// stroke may be dropped by the fit.
#[test]
fn wide_row_fold_keeps_every_stroke_like_the_painter_pool() {
    // Ink only on provider column 17 — the odd column of the 16/17 pair — of
    // an otherwise blank 32-px glyph. One hex digit spans four provider
    // columns, so digit 4 covers columns 16..19 and its `4` bit is column 17.
    let mut row = ['0'; 128];
    row[4] = '4';
    let pack = format!("4E04:{}\n", row.iter().collect::<String>());
    let atlas = GlyphAtlas::load_unifont_hex(&pack).expect("32-px glyph loads");
    let glyph = atlas.unifont_glyph('\u{4E04}').expect("packed glyph");
    assert_eq!(glyph.ink, Some(UnihexInkSpan { left: 17, right: 17 }));
    // One provider pixel rounds up to one folded column (never zero), and
    // Vanilla's `1 / 2 + 1` advance follows the span, not the fit.
    assert_eq!(glyph.ink_columns(), 1);
    assert_eq!(glyph.unihex_advance(), Some(1));
    assert!(glyph.lit(0, 0), "the odd stroke survives the pairwise OR");
    assert!(!glyph.lit(1, 0), "the fold invents no second column");
    assert!(!glyph.lit(0, 1), "the fold moves no row");
}

/// The accepted row classes are Vanilla's closed set of four, and a length
/// outside it still fails the pack — the `IllegalArgumentException`
/// `fls.a(InputStream, fls$h)` throws at its `default:` arm.
#[test]
fn non_vanilla_hex_length_is_still_rejected() {
    assert_eq!(unihex_row_pixels(32), Some(8));
    assert_eq!(unihex_row_pixels(64), Some(16));
    assert_eq!(unihex_row_pixels(96), Some(24));
    assert_eq!(unihex_row_pixels(128), Some(32));
    for bogus in [0, 16, 48, 80, 130, 160] {
        assert_eq!(unihex_row_pixels(bogus), None, "{bogus} is no vanilla class");
    }
    let err = GlyphAtlas::load_unifont_hex(&format!("4E05:{}\n", "FF".repeat(40)))
        .expect_err("80 digits is no vanilla class");
    assert_eq!(err.line, 1);
}

/// Vanilla `fls.a(InputStream, fls$h)` requires 4, 5 or 6 codepoint digits:
/// a 1–3-digit spelling is the `IllegalArgumentException` arm, not a glyph.
/// The metric pass in `megu_client_gpu::vanilla_font` enforces the same
/// window, so a pack can never load art for a line that gets no metric.
#[test]
fn short_codepoint_spellings_are_rejected() {
    for short in ["41F", "1", "041"] {
        let err = GlyphAtlas::load_unifont_hex(&format!("{short}:{}\n", "FF".repeat(16)))
            .expect_err("short codepoint form");
        assert_eq!(err.reason, "codepoint must be 4-6 hex digits", "{short}");
    }
}

/// A supplementary-plane codepoint is an ordinary glyph: Vanilla spells
/// plane 1 (`1F600`), plane 2 (`2000B`) and plane 16 (`10FFFD`) with the
/// same 5/6-digit form it spells the BMP with, and the atlas is keyed by
/// full `u32`, so the art, the ink span and the advance are identical to
/// the same bitmap written at a BMP codepoint.
#[test]
fn supplementary_plane_glyphs_load_like_bmp_glyphs() {
    // Full-bleed 16-px art, written once at a BMP codepoint and once at
    // each supplementary-plane form.
    let row = "FFFF".repeat(16);
    let bmp = GlyphAtlas::load_unifont_hex(&format!("4E00:{row}\n")).expect("BMP glyph");
    let reference = bmp.unifont_glyph('\u{4E00}').expect("packed glyph");

    for (written, c) in [
        ("1F600", '\u{1F600}'),  // emoji, 5-digit form
        ("2000B", '\u{2000B}'),  // CJK Extension B, 5-digit form
        ("10FFFD", '\u{10FFFD}'), // plane 16 private use, 6-digit form
    ] {
        let atlas = GlyphAtlas::load_unifont_hex(&format!("{written}:{row}\n"))
            .unwrap_or_else(|e| panic!("{written} must load: {e}"));
        assert_eq!(atlas.glyph_count(), 1);
        assert!(atlas.covers(c), "{written} is addressable as a char");
        let glyph = atlas.unifont_glyph(c).expect("packed glyph");
        assert_eq!(glyph, reference, "{written} keeps the same art and span");
        assert_eq!(atlas.unihex_advance(c), bmp.unihex_advance('\u{4E00}'));
        assert_eq!(glyph.unihex_advance(), Some(9), "{written}: span / 2 + 1");
        assert!(glyph.lit(0, 0) && glyph.lit(15, 15), "{written} keeps its ink");
        // The cropped art reaches the built-in 8-row view and the pack
        // diagnostic exactly like a BMP glyph does.
        assert_eq!(atlas.glyph_bitmap(c).map(|g| g.cells), Some(2));
        let (w, h, px) = atlas.rasterize_text_px(&c.to_string(), 1);
        assert!(w > 0 && h > 0 && px.chunks(4).any(|p| p[3] != 0));
    }
}

/// A codepoint no `char` can hold — a UTF-16 surrogate or a value past
/// `10FFFF`, both spellable in a `.hex` file — fails the pack like every
/// other malformed line: nothing can ever request such a glyph, and a
/// silently kept dead entry would only hide the author's mistake.
#[test]
fn non_scalar_codepoints_fail_the_pack() {
    let row = "FFFF".repeat(16);
    for written in ["D800", "DBFF", "DC00", "DFFF", "110000", "FFFFFF"] {
        let err = GlyphAtlas::load_unifont_hex(&format!("{written}:{row}\n"))
            .expect_err("non-scalar codepoint");
        assert_eq!(
            err.reason, "codepoint is not a Unicode scalar value",
            "{written}"
        );
        assert_eq!(err.line, 1, "{written}");
    }
    // The boundary scalars on both sides of each hole still load.
    for written in ["D7FF", "E000", "10FFFF", "FFFD"] {
        let atlas = GlyphAtlas::load_unifont_hex(&format!("{written}:{row}\n"))
            .unwrap_or_else(|e| panic!("{written} is a scalar: {e}"));
        assert_eq!(atlas.glyph_count(), 1);
    }
}

/// The count bound exists so a hostile archive cannot allocate an unbounded
/// map, and it must never be the reason a real Unifont pack is dropped: the
/// BMP alone is 65,536 codepoints, so the old BMP-sized cap rejected every
/// pack that also carried plane 1/2/PUA art — which is *no* CJK art at all,
/// not a partial one.
#[test]
fn glyph_cap_holds_the_full_unifont_plane_coverage() {
    // Planes 0–2 are 3 × 65,536 codepoints; the cap keeps a third of
    // headroom over them so no real `unifont_all` pack can hit it.
    const {
        assert!(
            MAX_UNIFONT_GLYPHS >= 3 * 65_536,
            "the cap must hold the BMP plus planes 1 and 2"
        );
    };
    // Both bounds have to be real, and neither may be dead weight:
    //  * the byte bound must admit every glyph the count bound allows, in
    //    the shortest legal record, so the count bound is not unreachable;
    const {
        assert!(
            MAX_UNIFONT_HEX_BYTES >= MAX_UNIFONT_GLYPHS * MIN_UNIFONT_RECORD,
            "the byte bound must admit every glyph of the shortest legal record"
        );
    };
    //  * and it must still bite before a worst-case read of the widest
    //    legal record, so a hostile archive is rejected for its size.
    const {
        assert!(
            MAX_UNIFONT_HEX_BYTES < MAX_UNIFONT_GLYPHS * (MAX_UNIFONT_LINE + 1),
            "the byte bound must still bound a pack of widest-class records"
        );
    };
    // Boundary behaviour of the count gate itself, at its exact edge.
    assert!(!unifont_glyph_cap_reached(0));
    assert!(!unifont_glyph_cap_reached(MAX_UNIFONT_GLYPHS - 1));
    assert!(unifont_glyph_cap_reached(MAX_UNIFONT_GLYPHS));
    assert!(unifont_glyph_cap_reached(MAX_UNIFONT_GLYPHS + 1));
}

/// A pack that defines more glyphs than the old BMP-sized cap (~2.6 MB of
/// plane-1 records) loads whole, and a pack past the byte bound still fails
/// closed with a descriptive error instead of a partial atlas.
#[test]
fn pack_above_the_bmp_glyph_count_loads_whole() {
    // 65,536 plane-1 codepoints plus one BMP glyph: one glyph more than the
    // old cap, and every one of them a real scalar value.
    let mut pack = String::with_capacity(65_537 * 39);
    for cp in 0x10000u32..0x20000 {
        pack.push_str(&format!("{cp:05X}:{}\n", "FF".repeat(16)));
    }
    pack.push_str("0041:0000000018242442427E424242420000\n");
    let atlas = GlyphAtlas::load_unifont_hex(&pack)
        .expect("a full-Unifont-sized pack must load whole");
    assert_eq!(atlas.glyph_count(), 65_537, "no glyph may be dropped");
    assert!(atlas.covers('\u{10000}') && atlas.covers('\u{1FFFF}'));
    assert!(atlas.covers('A'), "the BMP glyph survives the same pack");
    assert_eq!(
        atlas.unihex_advance('\u{1FFFF}'),
        Some(5),
        "a full-bleed 8-px plane-1 row advances 5, like the same BMP row"
    );

    // Past the byte bound: Err, nothing installed, reason names the limit.
    let oversized =
        "10000:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n".repeat(MAX_UNIFONT_HEX_BYTES / 39 + 1);
    assert!(oversized.len() > MAX_UNIFONT_HEX_BYTES);
    let err = GlyphAtlas::load_unifont_hex(&oversized).expect_err("oversized pack");
    assert_eq!(err.line, 0);
    assert_eq!(err.reason, "input exceeds the 16 MiB pack bound");
}

/// The count bound fails closed: a pack that stays inside the byte bound but
/// defines one glyph past [`MAX_UNIFONT_GLYPHS`] is an `Err` with no partial
/// atlas. The cap sits far above any real Unifont coverage, so the only pack
/// it can ever reject is hostile input.
#[test]
fn pack_above_the_glyph_cap_fails_closed() {
    let mut pack = String::new();
    let mut cp = 0x20u32;
    let mut defined = 0usize;
    while defined <= MAX_UNIFONT_GLYPHS {
        if char::from_u32(cp).is_some() {
            pack.push_str(&format!("{cp:04X}:{}\n", "FF".repeat(16)));
            defined += 1;
        }
        cp += 1;
    }
    assert_eq!(defined, MAX_UNIFONT_GLYPHS + 1);
    assert!(
        pack.len() <= MAX_UNIFONT_HEX_BYTES,
        "the fixture must trip the count bound, not the byte bound"
    );
    let err = GlyphAtlas::load_unifont_hex(&pack).expect_err("one glyph past the cap");
    assert_eq!(err.line, 0, "a whole-file limit names no line");
    assert_eq!(err.reason, "glyph count exceeds the pack bound");
}

#[test]
fn missing_glyph_is_vanillas_solid_five_by_eight_box() {
    // `flj.d()` builds the MISSING face with a per-pixel predicate that
    // returns -1 for every pixel, i.e. the whole 5×8 box lit, and
    // `flj.getAdvance()` is `getWidth() + 1` = 6 — not the hollow 8×8
    // box / advance 8 the built-in fallback tile paints.
    assert_eq!((MISSING_GLYPH_WIDTH, MISSING_GLYPH_HEIGHT), (5, 8));
    assert_eq!(MISSING_GLYPH_ADVANCE, 6);
    for (row, bits) in MISSING_GLYPH_ROWS.iter().enumerate() {
        assert_eq!(*bits, 0b1111_1000, "row {row} is the leftmost 5 columns");
    }
    assert_eq!(MISSING_GLYPH_ROWS, [0xF8u8; 8]);
}

#[test]
fn decimated_bitmap_glyphs_carry_no_unihex_span() {
    // A `bitmap` provider cell travels as a `ProviderCell`; its decimated
    // 8-row view must not invent a unihex ink span (the box is the cell's).
    let mut atlas = GlyphAtlas::default();
    let mut tiles = [[0u8; 8]; 2];
    tiles[0][0] = 0b0100_0000;
    atlas.insert('A', GlyphBitmap { cells: 1, tiles });
    let glyph = atlas.unifont_glyph('A').expect("decimated glyph");
    assert_eq!(glyph.ink, None);
    assert_eq!(glyph.unihex_advance(), None);
    assert_eq!(atlas.unihex_advance('A'), None);
    assert_eq!(glyph.box_w(), 8.0, "the full source width");
    assert!(glyph.lit(1, 0));
}
