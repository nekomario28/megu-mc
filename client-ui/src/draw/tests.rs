// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;
// The derived glyph table owns these; the geometry tests still drive them
// directly to pin the numbers the painters read back through it.
use crate::glyph_cache::{
    ascii_glyph_from, ascii_ink_bounds, bold_step, estimated_ascii_advance, shadow_shift,
    tests_support::font_lock, AsciiGlyph,
};

fn ascii_glyph_with(c: char, metrics: Option<&TextMetrics>) -> Option<AsciiGlyph> {
    ascii_glyph_from(c, metrics, crate::font_cjk::external_ascii_glyph(c))
}

#[test]
fn vanilla_advance_replaces_the_ink_estimate_and_keeps_the_bearing() {
    // The built-in 'i' inks column 2 only, so the estimate is its 1-px ink
    // span plus one pixel of spacing and the ink paints flush at the pen.
    let estimated = ascii_glyph_with('i', None).unwrap();
    assert_eq!((estimated.left, estimated.width), (2, 1));
    assert_eq!(estimated.advance, 2);
    assert_eq!(estimated.bearing, 0);

    // Vanilla's bitmap advance measures ink from the cell origin, so the
    // same glyph advances 4 px — its 2-px leading gutter plus the ink plus
    // one pixel of spacing — with the unstuck ink keeping that 2-px bearing
    // inside the box instead of being trimmed to the pen.
    let metrics = TextMetrics::vanilla().with_advance('i', 4);
    let vanilla = ascii_glyph_with('i', Some(&metrics)).unwrap();
    assert_eq!(vanilla.advance, 4);
    assert_eq!(vanilla.bearing, 2);
    let ink_columns: Vec<u32> = vanilla.pixels().map(|(col, _)| col).collect();
    assert_eq!(ink_columns, [2u32; 6], "every stuck pixel keeps the gutter");

    // A table that does not cover the codepoint leaves the estimate alone.
    let partial = TextMetrics::vanilla().with_advance('a', 5);
    assert_eq!(ascii_glyph_with('i', Some(&partial)).unwrap().advance, 2);
    assert_eq!(ascii_glyph_with(' ', None).unwrap().advance, 4);
    assert_eq!(estimated_ascii_advance(' ', 0), 4);
    assert_eq!(estimated_ascii_advance('i', 1), 2);
}

#[test]
fn installed_table_drives_measurement_and_clears_back_to_the_estimate() {
    let _guard = font_lock();
    // 'M' inks column 0, so Vanilla's advance and the ink estimate agree:
    // installing it is invisible to the rest of this test binary while it
    // still proves the process-wide install/read/clear plumbing.
    let builtin = ascii_glyph_with('M', None).unwrap();
    assert_eq!(builtin.bearing, 0);
    install_text_metrics(TextMetrics::vanilla().with_advance('M', builtin.advance));
    assert_eq!(installed_advance('M'), Some(builtin.advance));
    assert_eq!(installed_advance('i'), None);
    assert_eq!(glyph_advance('M'), builtin.advance);
    assert_eq!(text_width("M", 1), builtin.advance);
    assert_eq!(line_height(), 9);
    clear_text_metrics();
    assert_eq!(installed_advance('M'), None);
    assert_eq!(glyph_advance('M'), builtin.advance);
}

#[test]
fn line_height_and_shadow_follow_vanilla() {
    assert_eq!(line_height(), 9);
    assert_eq!(line_height(), crate::vanilla_metrics::FONT_LINE_HEIGHT);
    // Vanilla's `Font.lineHeight` is the height of *every* line, the first
    // one included, so an `n`-line block is `9n` tall.
    assert_eq!(text_height("a\nb\nc", 1), 3 * 9);
    assert_eq!(text_height("a", 2), 2 * 9);

    assert_eq!(TEXT_SHADOW_OFFSET, [1, 1]);
    assert_eq!(text_shadow_color(palette::TEXT), palette::TEXT_SHADOW);
    assert_eq!(
        text_shadow_color(UiColor::rgba(0xff, 0xaa, 0x7f, 128)),
        UiColor::rgba(0x3f, 0x2a, 0x1f, 128),
    );
}

/// `splitLines` emits the row after a trailing `'\n'`, so the block measure
/// that stacks widgets must reserve it too — otherwise whatever follows a
/// label ending in a line break is drawn one line inside it.
#[test]
fn text_height_reserves_the_row_after_a_trailing_newline() {
    let _guard = font_lock();
    clear_text_metrics();

    assert_eq!(text_height("a\n", 1), 2 * 9, "the empty tail row counts");
    assert_eq!(text_height("a\nb", 1), 2 * 9);
    assert_eq!(text_height("a\nb\n", 1), 3 * 9);
    assert_eq!(text_height("\n", 1), 2 * 9);
    assert_eq!(text_height("", 1), 9, "empty text is one empty component");
    assert_eq!(text_height("a\nb\nc", 2), 3 * 9 * 2);
    // Only `'\n'` separates rows: `'\r'` is an ordinary glyph to the
    // splitter, so a CRLF label is still one row per line break.
    assert_eq!(text_height("a\r\nb", 1), 2 * 9);

    // The wrap and the block measure must agree row for row, or a wrapped
    // tooltip and its own height disagree about where it ends.
    for text in ["a\n", "a\nb", "a\nb\n", "\n\n", "あ\nい\n", ""] {
        let rows = split_lines(text, 10_000).len();
        let rows = rows.max(1) as u32;
        assert_eq!(
            text_height(text, 1),
            rows * 9,
            "split_lines and text_height disagree about {text:?}"
        );
    }
}

/// The `limit`-budget helpers charge a line break nothing: the same rule
/// [`text_cells`] documents and [`text_width`] applies. Charging it a cell
/// or a pixel truncated a multi-line label one glyph early.
#[test]
fn budget_helpers_do_not_charge_for_a_line_break() {
    let _guard = font_lock();
    clear_text_metrics();
    install_text_metrics(
        TextMetrics::vanilla()
            .with_advance('a', 6)
            .with_advance('b', 6)
            .with_advance('c', 6),
    );

    // Cells: one per glyph, none for the break — `text_cells` already
    // agrees, so the prefix/suffix helpers must too.
    assert_eq!(text_cells("a\nb"), text_cells("ab"));
    assert_eq!(text_cells("a\nb"), 2);
    assert_eq!(first_cells("a\nb", 2), "a\nb");
    assert_eq!(first_cells("a\nbc", 2), "a\nb");
    assert_eq!(last_cells("a\nb", 2), "a\nb");
    assert_eq!(last_cells("ab\nc", 2), "b\nc");

    // Pixels: the break costs no advance, exactly as `text_width` measures.
    assert_eq!(
        text_width("a\nb", 1),
        6,
        "text_width resets per line instead of adding one"
    );
    assert_eq!(first_px("a\nb", 12), "a\nb");
    assert_eq!(first_px("a\nb", 11), "a\n");
    assert_eq!(last_px("a\nb", 12), "a\nb");
    assert_eq!(last_px("a\nb", 11), "\nb");
    assert_eq!(first_px("a\nbc", 12), "a\nb");

    clear_text_metrics();
}

// -------------------------------------------------------------------
// Software sprite rasterization
// -------------------------------------------------------------------

use megu_core::ui_contract::SpriteId;

/// RGBA bytes for an atlas whose every texel names its own coordinate, so a
/// misplaced sample reports *which* texel it hit instead of only differing.
fn pattern_atlas(w: u32, h: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            rgba[o..o + 4].copy_from_slice(&pattern_texel(x, y));
        }
    }
    rgba
}

fn pattern_texel(x: u32, y: u32) -> [u8; 4] {
    [x as u8, y as u8, 0x40, 0xff]
}

/// One framebuffer pixel, by `stride` (frame width in px).
fn px_at(px: &[u8], x: u32, y: u32, stride: u32) -> [u8; 4] {
    let o = ((y * stride + x) * 4) as usize;
    [px[o], px[o + 1], px[o + 2], px[o + 3]]
}

#[test]
fn atlas_rasterizer_samples_the_uv_mapped_texels() {
    // A sprite entry over the whole 16×16 atlas: a one-pixel UV or origin
    // error lands on a texel whose colour names the mistake.
    let atlas = GuiSpriteAtlas::from_packed(
        16,
        16,
        pattern_atlas(16, 16),
        vec![(
            SpriteId::Button,
            GuiSpriteEntry {
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                width: 16,
                height: 16,
                nine_slice_border: [0; 4],
            },
        )],
    );
    let mut list = UiDrawList::new();
    list.sprite(UiRect::new(0, 0, 16, 16), SpriteId::Button);
    let px = rasterize_draw_list_with_atlas(16, 16, &list, &atlas);
    for y in 0..16u32 {
        for x in 0..16u32 {
            assert_eq!(px_at(&px, x, y, 16), pattern_texel(x, y), "texel {x},{y}");
        }
    }
    // The atlas-less path cannot sample these bytes, so it must not claim
    // to have produced them.
    let flat = rasterize_draw_list(16, 16, &list);
    assert_ne!(flat, px, "the atlas-less path faked sprite texels");
}

#[test]
fn atlas_rasterizer_reads_a_sprite_at_its_atlas_offset() {
    // Sprite packed at atlas rect (8, 4)..(12, 8): only a correct
    // UV→texel conversion reaches those bytes.
    let atlas = GuiSpriteAtlas::from_packed(
        16,
        16,
        pattern_atlas(16, 16),
        vec![(
            SpriteId::Slot,
            GuiSpriteEntry {
                uv_min: [8.0 / 16.0, 4.0 / 16.0],
                uv_max: [12.0 / 16.0, 8.0 / 16.0],
                width: 4,
                height: 4,
                nine_slice_border: [0; 4],
            },
        )],
    );
    let mut list = UiDrawList::new();
    list.sprite(UiRect::new(1, 2, 4, 4), SpriteId::Slot);
    let px = rasterize_draw_list_with_atlas(8, 8, &list, &atlas);
    for y in 0..4u32 {
        for x in 0..4u32 {
            assert_eq!(
                px_at(&px, 1 + x, 2 + y, 8),
                pattern_texel(8 + x, 4 + y),
                "offset texel {x},{y}"
            );
        }
    }
    // Nothing bled outside the 4×4 quad.
    assert_eq!(
        px_at(&px, 0, 0, 8),
        [0, 0, 0, 0],
        "the sprite painted outside its rect"
    );
}

#[test]
fn atlas_rasterizer_applies_the_quad_tint() {
    // A white sprite: the command tint is the only thing that can colour
    // these pixels, so an ignored tint fails instead of passing silently.
    let atlas = GuiSpriteAtlas::from_packed(4, 4, vec![0xff; 4 * 4 * 4], Vec::new());
    let uv = GuiSpriteEntry {
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        width: 4,
        height: 4,
        nine_slice_border: [0; 4],
    };
    let mut list = UiDrawList::new();
    list.push(UiDrawList::texture_uv_tinted_command(
        UiRect::new(0, 0, 4, 4),
        uv,
        UiColor::rgb(0x80, 0xff, 0x00),
    ));
    let px = rasterize_draw_list_with_atlas(4, 4, &list, &atlas);
    // `0xff * 0x80 / 255` rounds back to exactly 0x80.
    for y in 0..4u32 {
        for x in 0..4u32 {
            assert_eq!(px_at(&px, x, y, 4), [0x80, 0xff, 0x00, 0xff]);
        }
    }

    // The untinted encoding keeps the white texel.
    let mut plain = UiDrawList::new();
    plain.texture_uv(UiRect::new(0, 0, 4, 4), uv);
    let px = rasterize_draw_list_with_atlas(4, 4, &plain, &atlas);
    assert_eq!(px_at(&px, 0, 0, 4), [0xff; 4]);
}

#[test]
fn atlas_rasterizer_keeps_nine_slice_corners_and_stretches_the_centre() {
    // 8×8 sprite over the whole atlas with a 1-px border. At 1:1 every
    // slice is exactly one source texel, so the render must round-trip the
    // sprite byte for byte — the assertion a one-pixel border or UV error
    // cannot survive.
    let entry = GuiSpriteEntry {
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        width: 8,
        height: 8,
        nine_slice_border: [1, 1, 1, 1],
    };
    let atlas =
        GuiSpriteAtlas::from_packed(8, 8, pattern_atlas(8, 8), vec![(SpriteId::Panel, entry)]);
    let mut list = UiDrawList::new();
    list.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Panel);
    let px = rasterize_draw_list_with_atlas(8, 8, &list, &atlas);
    for y in 0..8u32 {
        for x in 0..8u32 {
            assert_eq!(
                px_at(&px, x, y, 8),
                pattern_texel(x, y),
                "1:1 slice {x},{y}"
            );
        }
    }

    // 16×16 target: the corners keep exactly one source texel each, the
    // edges and the middle stretch, and the centre still samples the
    // sprite's middle texel rather than a corner or a neighbour.
    let mut list = UiDrawList::new();
    list.sprite(UiRect::new(0, 0, 16, 16), SpriteId::Panel);
    let px = rasterize_draw_list_with_atlas(16, 16, &list, &atlas);
    let at = |x: u32, y: u32| px_at(&px, x, y, 16);
    assert_eq!(at(0, 0), pattern_texel(0, 0), "top-left corner");
    assert_eq!(at(15, 0), pattern_texel(7, 0), "top-right corner");
    assert_eq!(at(0, 15), pattern_texel(0, 7), "bottom-left corner");
    assert_eq!(at(15, 15), pattern_texel(7, 7), "bottom-right corner");
    assert_eq!(at(8, 8), pattern_texel(4, 4), "stretched centre");
    assert_eq!(at(8, 0), pattern_texel(4, 0), "stretched top edge");
    assert_eq!(at(0, 8), pattern_texel(0, 4), "stretched left edge");
    // The stretch never smears a corner texel into the middle cell.
    assert_ne!(at(8, 8), pattern_texel(0, 0));
}

/// A 9-slice corner is `border` source texels — one texel per *GUI* pixel,
/// not per device pixel — so at GUI scale `s` it must paint `border * s`
/// device pixels while its UVs still span exactly those `border` texels.
/// Vanilla's `GuiGraphics.blitNineSlice` scales the border by the pose, so a
/// 3-texel button corner is 3 px at scale 1, 6 at 2, 9 at 3 and 12 at 4.
/// Keeping the destination border at the unscaled texel count is what left
/// buttons, sliders, handles and text fields 3–4× paper-thin on a scaled
/// GUI, so the assertions fail against that geometry.
#[test]
fn nine_slice_corners_scale_with_the_gui_scale() {
    // A whole-atlas 16×16 sprite with a 3-texel border: a corner's UV cut is
    // `3 / 16` of the sprite's UV span and must not move with the scale.
    let entry = GuiSpriteEntry {
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        width: 16,
        height: 16,
        nine_slice_border: [3, 3, 3, 3],
    };
    let corner_uv = 3.0 / 16.0;
    for scale in 1..=4u32 {
        let mut quads: Vec<(UiRect, [f32; 4])> = Vec::new();
        for_each_gui_sprite_quad(UiRect::new(0, 0, 64, 64), &entry, scale, |quad, uv| {
            quads.push((quad, uv))
        });
        assert_eq!(
            quads.len(),
            9,
            "a bordered sprite is nine slices at {scale}"
        );

        let (top_left, uv_tl) = quads[0];
        assert_eq!(
            (top_left.x, top_left.y, top_left.w, top_left.h),
            (0, 0, 3 * scale, 3 * scale),
            "the top-left corner paints border * scale at GUI scale {scale}"
        );
        assert!(
            uv_tl[0].abs() < 1e-6 && (uv_tl[2] - corner_uv).abs() < 1e-6,
            "the corner still samples its three source texels at {scale}: {uv_tl:?}"
        );

        let (bottom_right, uv_br) = quads[8];
        let anchor = (64 - 3 * scale) as i32;
        assert_eq!(
            (bottom_right.x, bottom_right.y),
            (anchor, anchor),
            "the bottom-right corner keeps its anchor at {scale}"
        );
        assert_eq!(
            (bottom_right.w, bottom_right.h),
            (3 * scale, 3 * scale),
            "and its border * scale size at {scale}"
        );
        assert!(
            (uv_br[2] - 1.0).abs() < 1e-6 && (uv_br[0] - (1.0 - corner_uv)).abs() < 1e-6,
            "the bottom-right corner's UVs stay source texels at {scale}: {uv_br:?}"
        );
    }

    // The command path carries the scale: `sprite_scaled` at scale 4 tessels
    // the same 12-px corner the geometry owner computes.
    let atlas = GuiSpriteAtlas::from_packed(
        16,
        16,
        pattern_atlas(16, 16),
        vec![(SpriteId::Button, entry)],
    );
    let mut list = UiDrawList::new();
    list.sprite_scaled(UiRect::new(0, 0, 64, 64), SpriteId::Button, 4);
    let mesh = tessellate_draw_list_full(64, 64, &list, &ItemIconAtlas::default(), &atlas);
    assert_eq!(mesh.vertices.len(), 9 * 4, "nine slices, one quad each");
    let quad = &mesh.vertices[..4];
    assert_eq!(
        quad[2].position[0] - quad[0].position[0],
        12.0,
        "a 3-texel corner is 12 device px at GUI scale 4"
    );
    assert_eq!(
        quad[2].position[1] - quad[0].position[1],
        12.0,
        "and 12 device px tall"
    );
    // Sprite quads bias `u` by `-4.0` so the shader samples the GUI atlas.
    assert!((quad[0].uv[0] + 4.0).abs() < 1e-6, "corner U starts at 0");
    assert!(
        (quad[2].uv[0] + 4.0 - corner_uv).abs() < 1e-6,
        "corner U ends three texels in: {}",
        quad[2].uv[0] + 4.0
    );
}

/// Vanilla `UnihexProvider$Glyph.getShadowOffset()` is `0.5` where the
/// `GlyphInfo` default is `1.0`, so at GUI scale 4 a CJK shadow sits 2
/// device px off its glyph while a Latin one sits 4. A full-pixel shift
/// detaches the shadow from a half-texel-wide Unifont stroke and ghosts the
/// text, and both painters resolve the offset through the same owner.
#[test]
fn unihex_shadow_sits_half_a_scale_step_off() {
    let _guard = font_lock();
    clear_text_metrics();
    // Pin the `ascii.png` / built-in branch for the Latin half: a sheet a
    // sibling test installed would change the glyph's box, not its offset.
    clear_font_atlas();

    // `ascii.png` / the built-in face: one full logical pixel.
    let mut latin = UiDrawList::new();
    latin.text_shadowed(0, 0, 4, UiColor::rgb(255, 255, 255), "M");
    let mesh = tessellate_draw_list(128, 64, &latin);
    assert_eq!(
        (quad_lefts(&mesh), quad_tops(&mesh)),
        (vec![4, 0], vec![4, 0]),
        "a Latin shadow sits 1.0 * scale = 4 px right and down at scale 4"
    );

    // Unihex: half a logical pixel, i.e. `0.5 * scale` = 2 px at scale 4.
    let atlas = crate::font_cjk::GlyphAtlas::load_unifont_hex(UNIFONT_IDEOGRAPH)
        .expect("synthetic unifont pack");
    crate::font_cjk::install_external_font(atlas);
    let mut cjk = UiDrawList::new();
    cjk.text_shadowed(0, 0, 4, UiColor::rgb(255, 255, 255), "一");
    let mesh = tessellate_draw_list(128, 64, &cjk);
    let min_origin = |is_shadow: bool| {
        mesh.vertices.as_chunks::<4>().0.iter()
            .filter(|q| (q[0].color[0] < 0.5) == is_shadow)
            .map(|q| (q[0].position[0].round() as i32, q[0].position[1].round() as i32))
            .fold((i32::MAX, i32::MAX), |(ax, ay), (bx, by)| (ax.min(bx), ay.min(by)))
    };
    assert_eq!(
        (min_origin(true), min_origin(false)),
        ((2, 2), (0, 0)),
        "a CJK shadow sits 0.5 * scale = 2 px right and down at scale 4"
    );

    // The displacement owner itself, for the scales a GUI can resolve.
    for scale in 1..=4u32 {
        assert_eq!(
            shadow_shift(GlyphSource::Unifont, scale),
            (scale as f32 * 0.5).round().max(1.0) as i32,
            "unihex 0.5 * scale at {scale}, never below one device px"
        );
        assert_eq!(
            shadow_shift(GlyphSource::Ascii, scale),
            scale as i32,
            "bitmap 1.0 * scale at {scale}"
        );
    }

    crate::font_cjk::clear_external_font();
    clear_text_metrics();
}

#[test]
fn atlas_less_rasterizer_distinguishes_sprite_commands() {
    // Without an atlas the sprite's identity still has to reach the
    // framebuffer: two sprite keys must not rasterize alike, and a sprite
    // must not vanish into the panel face a plain fill leaves behind.
    let mut list = UiDrawList::new();
    list.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Button);
    list.sprite(UiRect::new(8, 0, 8, 8), SpriteId::Slot);
    list.fill_rect(UiRect::new(16, 0, 8, 8), palette::PANEL);
    let px = rasterize_draw_list(24, 8, &list);
    let at = |x: usize| {
        let o = x * 4;
        [px[o], px[o + 1], px[o + 2], px[o + 3]]
    };
    let (button, slot, panel) = (at(0), at(8), at(16));
    assert_ne!(button, slot, "two sprite keys rasterized identically");
    assert_ne!(button, panel, "a sprite vanished into the panel face");
    assert_ne!(slot, panel, "a sprite vanished into the panel face");
    assert_eq!(button[3], 255, "sprite chrome must stay opaque");
    assert_eq!(slot[3], 255, "sprite chrome must stay opaque");
}

#[test]
fn atlas_rasterizer_keeps_an_unbound_sprite_observable() {
    // The atlas carries `Panel` only, so `Slot` cannot be sampled: it must
    // keep the identity swatch instead of painting nothing.
    let atlas = GuiSpriteAtlas::from_packed(
        8,
        8,
        pattern_atlas(8, 8),
        vec![(
            SpriteId::Panel,
            GuiSpriteEntry {
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                width: 8,
                height: 8,
                nine_slice_border: [0; 4],
            },
        )],
    );
    let mut list = UiDrawList::new();
    list.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Slot);
    let fallback = rasterize_draw_list_with_atlas(8, 8, &list, &atlas);
    assert_eq!(fallback[3], 255, "unbound sprite is invisible");

    let mut bound = UiDrawList::new();
    bound.sprite(UiRect::new(0, 0, 8, 8), SpriteId::Panel);
    let sampled = rasterize_draw_list_with_atlas(8, 8, &bound, &atlas);
    assert_ne!(fallback, sampled, "fallback and sampled sprite must differ");
}

// -------------------------------------------------------------------
// Styled display-font painter (unihex ink box, missing glyph, §-styles)
// -------------------------------------------------------------------

/// One 16×16 Unifont ideograph (U+4E00) whose ink fills the whole grid, so
/// its provider ink span is 16 columns and Vanilla's advance is
/// `16 / 2 + 1 = 9` over an `8`-px box.
const UNIFONT_IDEOGRAPH: &str = "4E00:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n";

/// Serialized x of every emitted quad's top-left corner, in emission order.
fn quad_lefts(mesh: &UiMesh) -> Vec<i32> {
    mesh.vertices
        .chunks(4)
        .map(|quad| quad[0].position[0] as i32)
        .collect()
}

/// Serialized y of every emitted quad's top-left corner, in emission order.
fn quad_tops(mesh: &UiMesh) -> Vec<i32> {
    mesh.vertices
        .chunks(4)
        .map(|quad| quad[0].position[1] as i32)
        .collect()
}

fn styled_mesh(text: &str, scale: u32) -> UiMesh {
    let mut list = UiDrawList::new();
    list.text(0, 0, scale, UiColor::rgb(255, 255, 255), text);
    tessellate_draw_list(64, 32, &list)
}

/// The software twin's lit columns on row `row`.
fn raster_row(text: &str, row: u32, width: u32) -> Vec<u32> {
    let mut list = UiDrawList::new();
    list.text(0, 0, 1, UiColor::rgb(255, 255, 255), text);
    let px = rasterize_draw_list(width, 16, &list);
    (0..width)
        .filter(|&x| px[((row * width + x) * 4 + 3) as usize] != 0)
        .collect()
}

/// A full-width Unihex glyph advances `span / 2 + 1` = 9 px and paints its
/// cropped `span / 2` = 8 px box — the P0 pen/paint split this lane closes.
#[test]
fn fullwidth_unihex_glyph_advances_nine_and_paints_eight() {
    let _guard = font_lock();
    clear_text_metrics();
    let atlas = crate::font_cjk::GlyphAtlas::load_unifont_hex(UNIFONT_IDEOGRAPH)
        .expect("synthetic unifont pack");
    crate::font_cjk::install_external_font(atlas);

    // The pen is Vanilla's `UnihexProvider$Glyph.getAdvance()`, not the
    // crate's old `FULLWIDTH_PX` cell guess.
    assert_eq!(glyph_advance('一'), 9, "span / 2 + 1");
    assert_ne!(glyph_advance('一'), FULLWIDTH_PX, "the 12-px cell guess is gone");
    assert_eq!(text_width("一", 1), 9);
    assert_eq!(text_width("一一", 1), 18);

    // Both painters emit the 8-px ink box and step the pen 9 px, so the
    // second glyph starts one gutter later instead of overlapping.
    let mesh = styled_mesh("一一", 1);
    let mut columns = quad_lefts(&mesh);
    columns.sort_unstable();
    columns.dedup();
    let expected: Vec<i32> = (0..8).chain(9..17).collect();
    assert_eq!(columns, expected, "8-px box, 1-px gutter, twice");

    let lit = raster_row("一一", 0, 32);
    assert_eq!(
        lit,
        (0..8u32).chain(9..17).collect::<Vec<u32>>(),
        "the software rasterizer paints the same 8-px box"
    );

    crate::font_cjk::clear_external_font();
    clear_text_metrics();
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

/// A host whose chain resolved a provider cell but no `ascii.png`: the baked
/// sheet is wider than the built-in tile region, and printable ASCII still
/// paints the clean-room face — a **cropped** sub-rect of a built-in tile.
/// The crop must be divided by the active sheet width; dividing it by
/// [`FONT_ATLAS_WIDTH`] scales it by `sheet_width / FONT_ATLAS_WIDTH` and
/// samples texels outside the glyph's own tile.
#[test]
fn builtin_face_crop_uses_the_active_sheet_width() {
    let _guard = font_lock();
    clear_text_metrics();
    clear_font_atlas();
    let mut atlas = crate::font_cjk::GlyphAtlas::default();
    atlas.insert_cell('\u{e9}', provider_cell_fixture());
    crate::font_cjk::install_external_font(atlas);
    let sheet = build_font_atlas();
    assert!(
        sheet.width > FONT_ATLAS_WIDTH,
        "the provider shelf must widen the sheet, got {}",
        sheet.width
    );
    let sheet_width = sheet.width as f32;
    install_font_atlas(sheet);

    // 'a' is neither baked nor an external face: the built-in tile rules.
    let mesh = styled_mesh("a", 1);
    assert_eq!(mesh.vertices.len(), 4, "one glyph quad");
    let (left, width) = ascii_ink_bounds(&FONT_8X8['a' as usize - ' ' as usize]);
    assert!(width > 0, "the fixture glyph must have ink");
    let tile_x = (glyph_index('a') % ATLAS_COLS) * GLYPH_SIZE;
    let expected_u0 = (tile_x + left) as f32 / sheet_width;
    let expected_u1 = expected_u0 + width as f32 / sheet_width;
    assert!(
        (mesh.vertices[0].uv[0] - expected_u0).abs() < 1e-6,
        "U origin must be the ink column on the active sheet: got {} want {expected_u0}",
        mesh.vertices[0].uv[0]
    );
    assert!(
        (mesh.vertices[2].uv[0] - expected_u1).abs() < 1e-6,
        "U span must be the ink width on the active sheet: got {} want {expected_u1}",
        mesh.vertices[2].uv[0]
    );

    clear_font_atlas();
    crate::font_cjk::clear_external_font();
}

/// The painted box comes from the provider's **cropped** ink span, so a
/// glyph whose ink starts mid-grid lands flush at the pen instead of being
/// offset and stretched.
#[test]
fn unihex_box_follows_the_cropped_ink_span() {
    let _guard = font_lock();
    // U+4E01 inks only columns 4..11 of the 16-column grid and every row.
    let atlas = crate::font_cjk::GlyphAtlas::load_unifont_hex(
        "4E01:0FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF00FF0\n",
    )
    .expect("synthetic unifont pack");
    let glyph = atlas.unifont_glyph('丁').expect("fixture covers U+4E01");
    assert_eq!(glyph.ink, Some(crate::font_cjk::UnihexInkSpan { left: 4, right: 11 }));
    assert_eq!(glyph.ink_columns(), 8, "the crop is the ink span");
    assert_eq!(glyph.box_w(), 4.0, "painted box is span / 2");
    assert_eq!(glyph.unihex_advance(), Some(5), "span / 2 + 1");
    // Every inked source column is kept: the crop shifts ink to column 0
    // rather than dropping it.
    for column in 0..8u32 {
        assert!(glyph.lit(column, 0), "cropped column {column} lost its ink");
    }
    assert!(!glyph.lit(8, 0), "the crop kept columns past the span");
}

/// A codepoint a resolved provider chain answered nothing for paints
/// Vanilla's solid `5 × 8` `MissingGlyph` face and advances 6 px.
#[test]
fn uncovered_codepoint_paints_vanillas_missing_glyph_box() {
    let _guard = font_lock();
    clear_text_metrics();
    crate::font_cjk::clear_external_font();

    // The width class stays what it was: a `MissingGlyph` is 5 px wide and
    // 8 px tall but still one narrow source cell for cell-count budgets.
    assert_eq!(glyph_cells('\u{9fff}'), 2, "width class unchanged");
    assert_eq!(crate::font_cjk::MISSING_GLYPH_WIDTH, 5);

    // A resolved chain (any non-empty table) makes "uncovered" mean
    // Vanilla's `MissingGlyph`; with no chain there is no provider answer
    // to reproduce, which `client_ui_tests::fullwidth_advance_is_near_square`
    // pins from the other side.
    install_text_metrics(TextMetrics::vanilla().with_advance('a', 6));
    assert_eq!(
        glyph_advance('\u{9fff}'),
        crate::font_cjk::MISSING_GLYPH_ADVANCE,
        "MissingGlyph.getAdvance() = width + 1"
    );
    assert_eq!(text_width("\u{9fff}", 1), 6);

    let mesh = styled_mesh("\u{9fff}", 1);
    let mut columns = quad_lefts(&mesh);
    columns.sort_unstable();
    columns.dedup();
    assert_eq!(columns, (0..5).collect::<Vec<i32>>(), "5-px-wide face");
    let mut rows = quad_tops(&mesh);
    rows.sort_unstable();
    rows.dedup();
    assert_eq!(rows, (0..8).collect::<Vec<i32>>(), "8-px-tall face");
    assert_eq!(
        mesh.vertices.len(),
        4 * 5 * 8,
        "the face is solid: every one of its 40 pixels is painted"
    );

    assert_eq!(
        raster_row("\u{9fff}", 0, 16),
        (0..5u32).collect::<Vec<u32>>(),
        "the software rasterizer paints the same 5-px row"
    );

    clear_text_metrics();
}

/// `§l` paints the glyph a second time one pixel right and widens the pen by
/// Vanilla's `getBoldOffset()` — for the `1.0f` default and, ceiled, for the
/// `0.5f` unihex override.
#[test]
fn bold_paints_a_second_pass_and_widens_the_pen() {
    let _guard = font_lock();
    clear_text_metrics();
    let plain = TextStyle::default();
    let bold = TextStyle {
        bold: true,
        ..TextStyle::default()
    };

    let plain_advance = styled_advance('M', plain, 1);
    assert_eq!(
        styled_advance('M', bold, 1),
        plain_advance + 1,
        "vanilla ezl.a(boolean): advance + boldOffset, never narrower"
    );
    assert_eq!(text_width("§lMMMM", 1), (4 * (plain_advance + 1)) as u32);
    assert_eq!(
        text_width("§lMMMM", 1) - text_width("MMMM", 1),
        4,
        "one extra pixel per bold glyph"
    );

    // The second draw is an unshifted-y copy at `+boldOffset`.
    let upright = styled_mesh("M", 1);
    let heavy = styled_mesh("§lM", 1);
    assert_eq!(upright.vertices.len(), 4, "one glyph is one quad");
    assert_eq!(heavy.vertices.len(), 8, "bold draws the glyph twice");
    let (first, second) = (&heavy.vertices[..4], &heavy.vertices[4..]);
    assert_eq!(second[0].position[0] - first[0].position[0], 1.0);
    assert_eq!(second[0].position[1], first[0].position[1], "same y");

    // The `0.5f` unihex override: half a pixel per scale step.
    assert_eq!(bold_step(GlyphSource::Unifont, 1), 1, "0.5 ceils to 1");
    assert_eq!(bold_step(GlyphSource::Unifont, 2), 1, "0.5 × 2 = 1 px");
    assert_eq!(bold_step(GlyphSource::Ascii, 2), 2, "1.0 × 2 = 2 px");
    assert_eq!(
        shadow_shift(GlyphSource::Unifont, 2),
        1,
        "a CJK shadow sits half as far as a Latin one at scale 2"
    );
    assert_eq!(shadow_shift(GlyphSource::Ascii, 2), 2);
}

/// `§o` shears the glyph box: the top rows move right, the bottom rows left,
/// `0.25` px of x per px of height like `BakedGlyph.render`.
#[test]
fn italic_shears_top_rows_right_and_bottom_rows_left() {
    let _guard = font_lock();
    clear_text_metrics();
    assert_eq!(italic_shift(true, 0, 1), 1);
    assert_eq!(italic_shift(true, 1, 1), 1);
    assert_eq!(italic_shift(true, 4, 1), 0);
    assert_eq!(italic_shift(true, 6, 1), -1);
    assert_eq!(italic_shift(true, 7, 1), -1);
    assert_eq!(italic_shift(false, 0, 1), 0, "an upright glyph never shears");

    // One quad per glyph row, each carrying its own shear.
    let mesh = styled_mesh("§oM", 1);
    let lefts = quad_lefts(&mesh);
    let tops = quad_tops(&mesh);
    assert_eq!(tops, (0..8).collect::<Vec<i32>>(), "one band per row");
    let top = lefts[0];
    let bottom = lefts[7];
    assert_eq!(top - bottom, 2, "the box leans two pixels across 8 rows");
    assert!(
        lefts[..2].iter().all(|&x| x > bottom),
        "the upper rows lean right of the lower ones: {lefts:?}"
    );
    assert!(
        lefts[6..].iter().all(|&x| x < top),
        "the lower rows lean left of the upper ones: {lefts:?}"
    );
}

/// `§m` / `§n` queue Vanilla's two 1-px `BakedGlyph.Effect` bands: the
/// strike-through at `y + 3.5` and the underline at the line's bottom edge
/// `y + 8`.
#[test]
fn strikethrough_and_underline_paint_vanillas_rule_rows() {
    let _guard = font_lock();
    clear_text_metrics();
    let advance = glyph_advance('M') as i32;

    let struck = styled_mesh("§mM", 1);
    assert_eq!(struck.vertices.len(), 8, "the glyph quad plus one rule");
    let rule = &struck.vertices[4..];
    assert_eq!(rule[0].position[1], STRIKETHROUGH_EDGE.floor(), "y + 3");
    assert_eq!(rule[0].position[0], -1.0, "the band starts 1 px left of the pen");
    assert_eq!(rule[2].position[0], advance as f32, "and ends at pen + advance");
    assert_eq!(rule[2].position[1] - rule[0].position[1], 1.0, "1 px tall");

    let underlined = styled_mesh("§nM", 1);
    assert_eq!(underlined.vertices.len(), 8);
    let rule = &underlined.vertices[4..];
    assert_eq!(rule[0].position[1], UNDERLINE_EDGE, "the line's bottom edge");
    assert_eq!(rule[2].position[1] - rule[0].position[1], 1.0);

    // Both rules of a doubly-decorated span are flushed after the glyph.
    let both = styled_mesh("§m§nM", 1);
    assert_eq!(both.vertices.len(), 12);
    assert_eq!(quad_tops(&both), [0, 3, 8]);

    // The shadow pass repeats the rules, displaced like the glyph.
    let mut list = UiDrawList::new();
    list.text_shadowed_str(0, 0, 1, UiColor::rgb(255, 255, 255), "§nM");
    let mesh = tessellate_draw_list(64, 32, &list);
    assert_eq!(
        quad_tops(&mesh),
        [1, 9, 0, 8],
        "the shadow pass paints its own rule one pixel down"
    );
    clear_text_metrics();
}

/// `§k` substitutes an equal-advance glyph, so an obfuscated run measures and
/// paints exactly as wide as the plain one.
#[test]
fn obfuscation_preserves_the_line_advance() {
    let _guard = font_lock();
    clear_text_metrics();
    install_text_metrics(
        TextMetrics::vanilla()
            .with_advance('a', 6)
            .with_advance('b', 6)
            .with_advance('c', 6),
    );

    assert_eq!(text_width("§kabc", 1), text_width("abc", 1));
    assert_eq!(
        text_width("§kabc", 1),
        18,
        "the pool is keyed on the ceiled advance, so the width cannot move"
    );
    let plain = quad_lefts(&styled_mesh("abc", 1));
    let obfuscated = quad_lefts(&styled_mesh("§kabc", 1));
    assert_eq!(
        plain.len(),
        obfuscated.len(),
        "the same glyph slots are painted"
    );

    // Deterministic per `(seed, ordinal)`, and always a pool member.
    set_obfuscation_seed(7);
    let picks: Vec<char> = (0..16).map(|i| obfuscated_glyph('a', i)).collect();
    assert_eq!(
        picks,
        (0..16).map(|i| obfuscated_glyph('a', i)).collect::<Vec<char>>(),
        "the same seed and ordinal must pick the same glyph"
    );
    assert!(
        picks.iter().all(|c| "abc".contains(*c)),
        "an obfuscated glyph must come from its advance pool: {picks:?}"
    );
    let distinct: std::collections::BTreeSet<char> = picks.iter().copied().collect();
    assert!(distinct.len() > 1, "`§k` cycles instead of freezing: {picks:?}");
    // Every substituted glyph keeps the advance the pool was keyed on.
    for c in &picks {
        assert_eq!(glyph_advance(*c), 6);
    }
    set_obfuscation_seed(0);
    assert_eq!(obfuscation_seed(), 0);

    clear_text_metrics();
}

/// `§r` and every colour code clear all five flags; an unrecognized pair and
/// a lone trailing `§` stay literal text.
#[test]
fn reset_and_colour_codes_clear_every_style_flag() {
    let _guard = font_lock();
    clear_text_metrics();
    let all = TextStyle {
        bold: true,
        italic: true,
        underlined: true,
        strikethrough: true,
        obfuscated: true,
    };
    let walked: Vec<(char, TextStyle)> =
        styled_chars("§l§o§n§m§kA§rB").map(|(_, c, s)| (c, s)).collect();
    assert_eq!(walked, [('A', all), ('B', TextStyle::default())]);

    // A colour code is `isColor()`: it resets the format too.
    let coloured: Vec<(char, TextStyle)> =
        styled_chars("§lA§cB").map(|(_, c, s)| (c, s)).collect();
    assert_eq!(coloured, [('A', TextStyle { bold: true, ..TextStyle::default() }), ('B', TextStyle::default())]);
    // ... and contributes no width, no cell and no glyph.
    assert_eq!(text_cells("§cAB"), 2);
    assert_eq!(text_width("§cAB", 1), text_width("AB", 1));
    assert_eq!(
        first_px("§cAB", 100),
        "§cAB",
        "a format pair is never clipped mid-code"
    );
    assert_eq!(first_px("§cAB", glyph_advance('A') as usize), "§cA");
    assert_eq!(last_px("§cAB", glyph_advance('B') as usize), "B");

    // Unknown codes and a trailing lone `§` stay literal.
    let literal: Vec<char> = styled_chars("§z§").map(|(_, c, _)| c).collect();
    assert_eq!(literal, ['§', 'z', '§']);
    assert_eq!(
        text_width("§z", 1),
        glyph_advance('§') + glyph_advance('z'),
        "an unknown pair keeps both glyphs"
    );
}

/// `§l` reaches the wrap: a bold span fills the budget with its bold
/// advance, so a wrapped row measures what it paints.
#[test]
fn formatted_runs_wrap_on_their_own_advance() {
    let _guard = font_lock();
    clear_text_metrics();
    let plain = glyph_advance('a') as usize;
    let bold = styled_advance(
        'a',
        TextStyle {
            bold: true,
            ..TextStyle::default()
        },
        1,
    ) as usize;
    assert_eq!(bold, plain + 1);
    assert_eq!(split_lines("§laaa", 3 * bold), ["§laaa"]);
    assert_eq!(
        split_lines("§laaa", 3 * bold - 1),
        ["§laa", "a"],
        "the row budget is the bold pen, so it breaks one pixel earlier"
    );
    assert_eq!(
        split_lines("aaa", 3 * bold),
        ["aaa"],
        "an unstyled run keeps the plain pen"
    );
    clear_text_metrics();
}
