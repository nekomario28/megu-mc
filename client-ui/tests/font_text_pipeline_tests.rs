// SPDX-License-Identifier: LGPL-3.0-or-later
//! Structural coverage for the production text path.
//!
//! Every assertion here drives the real render seams ([`tessellate_draw_list`],
//! [`rasterize_draw_list`]) or the measured pen ([`text_width`],
//! [`text_height`]) that screens consume, never an isolated helper:
//!
//! * the pen is the installed provider advance table for *every* codepoint, so
//!   a 16-px Unihex glyph advances 9 px and a zero-width joiner advances 0;
//! * a text block is `9` px per line (Vanilla's `Font.lineHeight`), so the
//!   composed second line starts one line advance below the first;
//! * a codepoint a `bitmap` provider owns paints the provider's own cell at its
//!   real size and ascent, sampled from the baked glyph sheet, even when the
//!   same codepoint also has a Unifont glyph and a decimated 8×8 fallback.
//!
//! The installed table, glyph atlas and sheet are process-wide by design, so
//! tests in this binary serialize on [`PIPELINE`].

use std::sync::{Mutex, MutexGuard};

use megu_client_ui::draw::{
    FONT_ATLAS_HEIGHT, FONT_ATLAS_WIDTH, GLYPH_SIZE, TextMetrics, UiColor, UiDrawList,
    clear_font_atlas, clear_text_metrics, build_font_atlas, font_atlas, font_atlas_rgba,
    glyph_advance, install_font_atlas, install_text_metrics, installed_advance, line_height,
    rasterize_draw_list, tessellate_draw_list, text_height, text_width,
};
use megu_client_ui::font_cjk::{
    GlyphAtlas, GlyphBitmap, ProviderCell, clear_external_font, install_external_font,
};

/// Serializes the process-wide installs the production path reads.
static PIPELINE: Mutex<()> = Mutex::new(());

fn pipeline() -> MutexGuard<'static, ()> {
    PIPELINE.lock().unwrap_or_else(|error| error.into_inner())
}

/// Drops the installed atlas, sheet and metric table so the next test starts
/// from the built-in defaults.
fn reset_installs() {
    clear_external_font();
    clear_font_atlas();
    clear_text_metrics();
}

/// Vanilla's Unihex advance for a 16-px-wide glyph: `width / 2 + 1`.
const UNIHEX_ADVANCE: u32 = 9;

/// The emitted advance table, standing in for what
/// `vanilla_font::VanillaFontMetrics::install_text_metrics` publishes from the
/// installed font chain: a 16-px Unihex cell for `あ` (9), the `space`
/// provider's `\u{200c}: 0`, and bitmap advances for Latin letters.
fn installed_table() -> TextMetrics {
    TextMetrics::vanilla()
        .with_advance('あ', UNIHEX_ADVANCE)
        .with_advance('\u{200c}', 0)
        .with_advance('A', 6)
        .with_advance('b', 6)
}

/// Sorted unique top edges of every emitted vertex — the pixel rows the
/// mesh actually paints.
fn quad_tops(scale: u32, text: &str, x: i32, y: i32) -> Vec<i32> {
    let mut list = megu_client_ui::draw::UiDrawList::new();
    list.text(x, y, scale, megu_client_ui::draw::UiColor::rgb(255, 255, 255), text);
    let mesh = tessellate_draw_list(320, 200, &list);
    let mut tops: Vec<i32> = mesh
        .vertices
        .iter()
        .map(|vertex| vertex.position[1] as i32)
        .collect();
    tops.sort_unstable();
    tops.dedup();
    tops
}

#[test]
fn installed_advances_own_the_pen_for_every_codepoint() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    // A Unihex glyph is `width / 2 + 1` = 9 px wide, not the built-in
    // full-width cell guess of `FULLWIDTH_PX` = 12.
    assert_eq!(installed_advance('あ'), Some(UNIHEX_ADVANCE));
    assert_eq!(glyph_advance('あ'), UNIHEX_ADVANCE);
    assert_eq!(text_width("あ", 1), UNIHEX_ADVANCE);
    assert_eq!(text_width("ああ", 1), 2 * UNIHEX_ADVANCE);

    // A zero-width joiner is a real provider advance of 0: it must move the
    // pen by nothing instead of a whole 8-px fallback cell.
    assert_eq!(glyph_advance('\u{200c}'), 0);
    assert_eq!(text_width("A\u{200c}b", 1), 12);

    clear_text_metrics();
}

#[test]
fn text_block_pitch_is_the_vanilla_line_advance() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    // Vanilla's `Font.lineHeight` is 9, so a one-line block is 9 px tall and
    // every extra line adds exactly one line advance.
    assert_eq!(line_height(), 9);
    assert_eq!(text_height("a", 1), 9);
    assert_eq!(text_height("a\nb", 1), 18);
    assert_eq!(text_height("a\nb\nc", 1), 27);
    assert_eq!(text_height("a\nb\nc", 2), 54);
    assert_eq!(GLYPH_SIZE, 8, "the glyph cell is still 8 px tall");

    clear_text_metrics();
}

#[test]
fn composed_lines_step_by_the_line_advance() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    let single = quad_tops(1, "b", 10, 20);
    let composed = quad_tops(1, "A\nb", 10, 20);
    let shifted: Vec<i32> = single.iter().map(|top| top + line_height() as i32).collect();
    for row in &shifted {
        assert!(
            composed.contains(row),
            "the second line must start one line advance (9 px) below the first: missing row {row}, composed rows {composed:?}"
        );
    }
    assert_eq!(
        composed.last().copied(),
        shifted.last().copied(),
        "the composed block must not paint rows past the shifted second line"
    );

    // The software rasterizer is the twin seam and steps by the same pitch:
    // a two-line block is exactly the one-line ink shifted by 9 px.
    let single_rows = raster_rows("A", 10, 20);
    let composed_rows = raster_rows("A\nA", 10, 20);
    let expected: Vec<i32> = single_rows
        .iter()
        .copied()
        .chain(single_rows.iter().map(|row| *row + line_height() as i32))
        .collect();
    assert_eq!(
        composed_rows, expected,
        "software raster rows must repeat one line advance apart"
    );

    clear_text_metrics();
}

/// Pixel rows of a 320×200 software raster of `text` that carry ink.
fn raster_rows(text: &str, x: i32, y: i32) -> Vec<i32> {
    let mut list = UiDrawList::new();
    list.text(x, y, 1, UiColor::rgb(255, 255, 255), text);
    let pixels = rasterize_draw_list(320, 200, &list);
    let rows: Vec<i32> = (0..200u32)
        .filter(|&row| (0..320u32).any(|col| pixels[((row * 320 + col) * 4 + 3) as usize] != 0))
        .map(|row| row as i32)
        .collect();
    rows
}

/// A `bitmap` provider cell built from explicit ink coordinates, with the
/// provider's declared box height matching its cell size (the shape all three
/// shipped `bitmap` providers use).
fn provider_cell(cell_w: u8, cell_h: u8, ascent: i8, provider: u8, ink: &[(u32, u32)]) -> ProviderCell {
    let mut rows = [0u16; 16];
    for &(x, y) in ink {
        rows[y as usize] |= 0x8000u16 >> x;
    }
    ProviderCell {
        cell_w,
        cell_h,
        height: cell_h,
        ascent,
        provider,
        rows,
    }
}

/// The decimated 8×8 compatibility glyph Vanilla's sizing must *not* govern:
/// a solid bottom row, unlike the 9×12 provider cell.
fn crushed_compat_glyph() -> GlyphBitmap {
    let mut tiles = [[0u8; 8]; 2];
    tiles[0][7] = 0xff;
    GlyphBitmap { cells: 1, tiles }
}

/// `é` as `accented.png` declares it: a 9×12 cell with `ascent: 10`, so the
/// box top sits 3 px below the baseline and the accent lands on cell row 0.
fn accented_e_acute() -> ProviderCell {
    let mut ink = Vec::new();
    for x in 0..9u32 {
        ink.push((x, 11));
    }
    for x in 1..8u32 {
        ink.push((x, 5));
    }
    ink.push((4, 0));
    ink.push((5, 0));
    provider_cell(9, 12, 10, 1, &ink)
}

fn single_text_mesh(text: &str, scale: u32, x: i32, y: i32) -> megu_client_ui::draw::UiMesh {
    let mut list = UiDrawList::new();
    list.text(x, y, scale, UiColor::rgb(255, 255, 255), text);
    tessellate_draw_list(320, 200, &list)
}

#[test]
fn provider_cell_paints_its_native_box_and_the_pen_follows_the_table() {
    let _guard = pipeline();
    reset_installs();
    let cell = accented_e_acute();
    let mut atlas = GlyphAtlas::default();
    // Both the decimated compatibility glyph and the native provider cell are
    // installed: the renderer must sample the cell, not the crushed tile.
    atlas.insert('é', crushed_compat_glyph());
    atlas.insert_cell('é', cell);
    install_external_font(atlas);
    let sheet = build_font_atlas();
    assert_eq!(sheet.cell_count(), 1);
    install_font_atlas(sheet);
    install_text_metrics(TextMetrics::vanilla().with_advance('é', 10));

    let (x, y) = (10, 20);
    let mesh = single_text_mesh("é", 1, x, y);
    assert_eq!(
        mesh.vertices.len(),
        4,
        "a provider glyph is one textured quad, not per-pixel decimated art"
    );
    let xs: Vec<i32> = mesh.vertices.iter().map(|v| v.position[0] as i32).collect();
    let ys: Vec<i32> = mesh.vertices.iter().map(|v| v.position[1] as i32).collect();
    assert_eq!(*xs.iter().min().unwrap(), x);
    assert_eq!(*xs.iter().max().unwrap(), x + 9, "9 px cell width");
    assert_eq!(
        *ys.iter().min().unwrap(),
        y - 3,
        "box top is `7 - ascent` = -3 px from the baseline"
    );
    assert_eq!(
        *ys.iter().max().unwrap(),
        y + 9,
        "box bottom is the box top plus the provider height of 12"
    );

    // Pixel provenance: the baked sheet cell is exactly the provider ink,
    // including the accent pixel the 8×8 decimation cannot represent.
    let sheet = font_atlas();
    let (ox, oy) = sheet.cell_origin('é').expect("baked cell origin");
    for dy in 0..u32::from(cell.cell_h) {
        for dx in 0..u32::from(cell.cell_w) {
            let alpha = sheet.alpha_at(ox + dx, oy + dy);
            assert_eq!(
                alpha,
                if cell.lit(dx, dy) { 0xff } else { 0 },
                "sheet pixel ({dx}, {dy}) must carry the provider's own ink"
            );
        }
    }
    assert_eq!(
        sheet.alpha_at(ox + 4, oy),
        0xff,
        "the accent row survives on the sheet instead of being pooled away"
    );

    // The pen is the installed advance, so two glyphs sit 10 px apart.
    let pair = single_text_mesh("éé", 1, x, y);
    let min_xs: Vec<i32> = pair.vertices.iter().map(|v| v.position[0] as i32).collect();
    assert!(min_xs.contains(&x));
    assert!(
        min_xs.contains(&(x + 10)),
        "the second glyph starts one installed advance later, got {min_xs:?}"
    );
    assert_eq!(text_width("éé", 1), 20);

    // The software rasterizer is the same cell: every lit native pixel lands
    // at the ascent-adjusted destination.
    let mut list = UiDrawList::new();
    list.text(x, y, 1, UiColor::rgb(255, 255, 255), "é");
    let pixels = rasterize_draw_list(320, 200, &list);
    let alpha_at = |px: i32, py: i32| -> u8 {
        let offset = ((py as u32 * 320 + px as u32) * 4 + 3) as usize;
        pixels[offset]
    };
    for dy in 0..u32::from(cell.cell_h) {
        for dx in 0..u32::from(cell.cell_w) {
            let expected = if cell.lit(dx, dy) { 0xff } else { 0 };
            assert_eq!(
                alpha_at(x + dx as i32, y - 3 + dy as i32),
                expected,
                "software glyph pixel ({dx}, {dy}) must match the provider ink"
            );
        }
    }

    reset_installs();
}

#[test]
fn provider_cell_wins_over_a_unifont_glyph_for_the_same_codepoint() {
    let _guard = pipeline();
    reset_installs();
    // `include/default.json`'s bitmap providers precede `include/unifont.json`
    // in Vanilla's chain, so a codepoint both declare resolves to the bitmap.
    // 8×16 Unifont row art for `あ` plus an 8×8 provider cell is exactly that
    // shape; the renderer must sample the provider cell.
    let hex = "3042:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n";
    let mut atlas = GlyphAtlas::load_unifont_hex(hex).expect("synthetic unifont pack");
    assert!(
        atlas.unifont_glyph('あ').is_some(),
        "fixture must cover the codepoint with Unifont art"
    );
    let cell = provider_cell(8, 8, 7, 1, &[(0, 0), (7, 7), (3, 4)]);
    atlas.insert_cell('あ', cell);
    install_external_font(atlas);
    install_font_atlas(build_font_atlas());
    install_text_metrics(TextMetrics::vanilla().with_advance('あ', UNIHEX_ADVANCE));

    let mesh = single_text_mesh("あ", 1, 10, 20);
    assert_eq!(
        mesh.vertices.len(),
        4,
        "the provider cell must pre-empt the per-pixel Unifont glyph"
    );
    let ys: Vec<i32> = mesh.vertices.iter().map(|v| v.position[1] as i32).collect();
    assert_eq!(*ys.iter().min().unwrap(), 20, "`ascent: 7` puts the box top on the baseline");
    assert_eq!(*ys.iter().max().unwrap(), 28, "8 px provider box");

    reset_installs();
}

/// The GPU consumes exactly what [`install_font_atlas`] publishes:
/// `GpuRenderer::upload_font_atlas` accepts a sheet only when its pixel
/// buffer covers `width * height * 4`, and every baked provider rect the
/// tessellator emits must land inside that same image — `ClampToEdge`
/// turns an out-of-range UV into solid edge texels, the white-block
/// regression class. A sheet that fails either check is *silently*
/// substituted: the renderer keeps sampling the previous texture while
/// the CPU UV space already moved. Pin the publish contract on a real
/// provider sheet so the swap can never half-land again.
#[test]
fn installed_sheet_satisfies_the_gpu_upload_contract() {
    let _guard = pipeline();
    reset_installs();
    let mut atlas = GlyphAtlas::default();
    atlas.insert_cell('é', accented_e_acute());
    install_external_font(atlas);
    let sheet = build_font_atlas();
    install_font_atlas(sheet);

    let installed = font_atlas();
    assert!(installed.width > 0 && installed.height > 0);
    assert!(
        installed.rgba.len() >= installed.width as usize * installed.height as usize * 4,
        "upload_font_atlas rejects a short rgba — the sheet must carry every texel"
    );
    // The install must actually have swapped the sheet: a provider chain
    // extends it below the built-in tile region, so the published dims can
    // no longer be the built-in ones.
    assert!(
        (installed.width, installed.height) != (FONT_ATLAS_WIDTH, FONT_ATLAS_HEIGHT),
        "install_font_atlas must publish the extended provider sheet, not the built-in one"
    );
    assert_eq!(
        font_atlas_rgba().len(),
        installed.rgba.len(),
        "font_atlas_rgba must expose the same payload the GPU upload consumes"
    );
    // Every baked provider rect stays inside the sheet it was baked into.
    let cell = installed.cell('é').expect("provider cell must be baked");
    for uv in cell.uv {
        assert!(
            (0.0..=1.0).contains(&uv),
            "provider cell uv {:?} escapes the sheet it indexes",
            cell.uv
        );
    }

    reset_installs();
}
