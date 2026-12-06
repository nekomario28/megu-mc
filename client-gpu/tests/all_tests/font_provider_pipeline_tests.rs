// SPDX-License-Identifier: LGPL-3.0-or-later
//! Structural coverage for the `bitmap` provider leg of the font pipeline.
//!
//! A synthetic client JAR carries the same provider shape the shipped
//! `assets/minecraft/font/default.json` chain has — a `space` provider, three
//! `bitmap` providers with different `height`/`ascent`, and a `unihex` provider
//! — and the assertions read back what the production loader produced:
//!
//! * provider order decides the art, so a codepoint two `bitmap` providers
//!   declare keeps the first one's cell;
//! * a `9×12` accented cell keeps its own size and `ascent: 10` (box top `-3`,
//!   box height `12`) instead of being decimated to 8×8;
//! * every installed advance comes from the provider data — the `space`
//!   provider's floats, the `bitmap` ink formula and the Unihex `width/2 + 1`.

use std::path::{Path, PathBuf};

use megu_client_gpu::live_session::SessionPaths;
use megu_client_gpu::vanilla_font::try_load_local_minecraft_fonts_detailed;
use megu_ui::draw::{TextMetrics, build_font_atlas, install_text_metrics};
use megu_ui::font_cjk::ProviderCell;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("megu-font-pipe-{tag}-{}", std::process::id()));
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

fn w16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn w32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Minimal stored-entry ZIP writer (real CRC32s, no compression).
fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let crc = megu_core::hash::crc32_ieee(data);
        let lh_off = out.len() as u32;
        w32(&mut out, 0x0403_4b50);
        w16(&mut out, 20);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w32(&mut out, crc);
        w32(&mut out, data.len() as u32);
        w32(&mut out, data.len() as u32);
        w16(&mut out, name.len() as u16);
        w16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        w32(&mut central, 0x0201_4b50);
        w16(&mut central, 20);
        w16(&mut central, 20);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w32(&mut central, crc);
        w32(&mut central, data.len() as u32);
        w32(&mut central, data.len() as u32);
        w16(&mut central, name.len() as u16);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w32(&mut central, 0);
        w32(&mut central, lh_off);
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    w32(&mut out, 0x0605_4b50);
    w16(&mut out, 0);
    w16(&mut out, 0);
    w16(&mut out, entries.len() as u16);
    w16(&mut out, entries.len() as u16);
    w32(&mut out, central.len() as u32);
    w32(&mut out, cd_offset);
    w16(&mut out, 0);
    out
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = megu_core::hash::crc32_ieee_update(megu_core::hash::crc32_ieee_update(0, kind), data);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

fn raw_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0);
        raw.extend_from_slice(&rgba[(y * w * 4) as usize..((y + 1) * w * 4) as usize]);
    }
    let idat = megu_core::zip_archive::zlib_compress_stored(&raw);
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend(png_chunk(b"IHDR", &ihdr));
    png.extend(png_chunk(b"IDAT", &idat));
    png.extend(png_chunk(b"IEND", &[]));
    png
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

/// `cols × rows` grid of `cell_w × cell_h` cells; `ink` lists the lit pixels
/// of one cell, painted into every cell so the test can compare a decoded cell
/// against its own source mask.
fn provider_png(cols: u32, rows: u32, cell_w: u32, cell_h: u32, inks: &[&[(u32, u32)]]) -> Vec<u8> {
    let (w, h) = (cols * cell_w, rows * cell_h);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for row in 0..rows {
        for col in 0..cols {
            let ink = inks[col as usize % inks.len().max(1)];
            for &(dx, dy) in ink {
                let px = col * cell_w + dx;
                let py = row * cell_h + dy;
                let offset = ((py * w + px) * 4) as usize;
                rgba[offset..offset + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
        }
    }
    raw_rgba_png(w, h, &rgba)
}

/// `narrow.png` column 0: `é` — a cap-height bar and one row of dots.
const NARROW_INK_E: &[(u32, u32)] = &[(0, 0), (7, 0), (3, 7)];
/// `narrow.png` column 1: `A` — different ink, so a wrong-column sample fails.
const NARROW_INK_A: &[(u32, u32)] = &[(1, 1), (6, 1), (2, 5)];
/// `accented.png` column 0: `ñ` on a 9×12 cell, accent on row 0 and ink on the
/// last row plus an odd ninth column.
const ACCENTED_INK_N: &[(u32, u32)] = &[(4, 0), (5, 0), (0, 11), (8, 11), (4, 5)];
/// `accented.png` column 1: `X`.
const ACCENTED_INK_X: &[(u32, u32)] = &[(2, 2), (6, 9)];
/// `ascii.png` column 0: `A` (loses to `narrow.png`).
const ASCII_INK_A: &[(u32, u32)] = &[(0, 0)];
/// `ascii.png` column 1: `B`.
const ASCII_INK_B: &[(u32, u32)] = &[(1, 1), (6, 6)];

fn write_provider_install(root: &Path) {
    let narrow = provider_png(2, 1, 8, 8, &[NARROW_INK_E, NARROW_INK_A]);
    let accented = provider_png(2, 1, 9, 12, &[ACCENTED_INK_N, ACCENTED_INK_X]);
    let ascii = provider_png(2, 1, 8, 8, &[ASCII_INK_A, ASCII_INK_B]);
    let hex = "3042:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF\n";
    let hex_zip = stored_zip(&[("synthetic.hex", hex.as_bytes())]);
    let jar = stored_zip(&[
        (
            "assets/minecraft/font/default.json",
            br#"{"providers":[
                {"type":"reference","id":"minecraft:include/space"},
                {"type":"reference","id":"minecraft:include/default"},
                {"type":"reference","id":"minecraft:include/unifont"}
            ]}"#,
        ),
        (
            "assets/minecraft/font/include/space.json",
            br#"{"providers":[{"type":"space","advances":{" ":4,"\u200c":0}}]}"#,
        ),
        (
            "assets/minecraft/font/include/default.json",
            br#"{"providers":[
                {"type":"bitmap","file":"minecraft:font/narrow.png","ascent":7,"chars":["\u00e9A"]},
                {"type":"bitmap","file":"minecraft:font/accented.png","height":12,"ascent":10,"chars":["\u00f1X"]},
                {"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"chars":["AB"]}
            ]}"#,
        ),
        (
            "assets/minecraft/font/include/unifont.json",
            br#"{"providers":[{"type":"unihex","hex_file":"minecraft:font/unifont.zip"}]}"#,
        ),
        ("assets/minecraft/font/unifont.zip", &hex_zip),
        ("assets/minecraft/textures/font/narrow.png", &narrow),
        ("assets/minecraft/textures/font/accented.png", &accented),
        ("assets/minecraft/textures/font/ascii.png", &ascii),
    ]);
    let dir = root.join("versions").join("1.21.1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("1.21.1.jar"), jar).unwrap();
}

/// Expected `bitmap` advance: `int(0.5 + ink_width * scale) + 1`, with
/// `scale = height / cell_h`.
fn bitmap_advance(ink: &[(u32, u32)], cell_h: u32, height: u32) -> u32 {
    let ink_width = ink.iter().map(|&(x, _)| x + 1).max().unwrap_or(0);
    let scale = height as f32 / cell_h as f32;
    ((0.5f32 + ink_width as f32 * scale) as i32 + 1) as u32
}

fn cell_matches_source(cell: &ProviderCell, ink: &[(u32, u32)]) {
    for dy in 0..u32::from(cell.cell_h) {
        for dx in 0..u32::from(cell.cell_w) {
            let expected = ink.contains(&(dx, dy));
            assert_eq!(
                cell.lit(dx, dy),
                expected,
                "cell pixel ({dx}, {dy}) must come from the provider PNG"
            );
        }
    }
}

#[test]
fn bitmap_provider_cells_keep_their_native_geometry_and_provider_order() {
    let tmp = TempDir::new("cells");
    write_provider_install(&tmp.0);
    let paths = fake_paths(&tmp.0);
    let load = try_load_local_minecraft_fonts_detailed(&paths).expect("provider chain loads");
    let atlas = &load.atlas;

    // Provider 0 (`narrow.png`, 8×8, ascent 7) wins `é` and `A`.
    let e_acute = atlas.provider_cell('é').expect("`é` resolves to a provider cell");
    assert_eq!((e_acute.cell_w, e_acute.cell_h), (8, 8));
    assert_eq!((e_acute.height, e_acute.ascent), (8, 7));
    assert_eq!(e_acute.provider, 1, "the first provider that declares `é` owns it");
    assert_eq!((e_acute.up(), e_acute.box_w(), e_acute.box_h()), (0, 8, 8));
    cell_matches_source(&e_acute, NARROW_INK_E);

    // Provider 1 (`accented.png`, 9×12, ascent 10) keeps its real box.
    let n_tilde = atlas.provider_cell('ñ').expect("`ñ` resolves to a provider cell");
    assert_eq!((n_tilde.cell_w, n_tilde.cell_h), (9, 12));
    assert_eq!((n_tilde.height, n_tilde.ascent), (12, 10));
    assert_eq!(n_tilde.provider, 2);
    assert_eq!(
        (n_tilde.up(), n_tilde.box_w(), n_tilde.box_h()),
        (-3, 9, 12),
        "Vanilla's `getUp() = 7 - ascent` puts the 12-px box 3 px below the baseline"
    );
    cell_matches_source(&n_tilde, ACCENTED_INK_N);

    // Provider 2 (`ascii.png`) loses every codepoint an earlier provider
    // declares and keeps the rest.
    let a = atlas.provider_cell('A').expect("`A` keeps provider 0's cell");
    assert_eq!(a.provider, 1);
    cell_matches_source(&a, NARROW_INK_A);
    let b = atlas.provider_cell('B').expect("`B` resolves through `ascii.png`");
    assert_eq!(b.provider, 3);
    cell_matches_source(&b, ASCII_INK_B);

    // The `space` provider owns its codepoints outright: no transparent cell
    // is baked over them.
    assert!(atlas.provider_cell(' ').is_none());
    assert!(atlas.provider_cell('\u{200c}').is_none());

    // The sheet the renderer samples carries the same geometry.
    megu_ui::font_cjk::install_external_font(atlas.clone());
    let sheet = build_font_atlas();
    assert_eq!(sheet.cell_count(), 5, "é+A from provider 1, ñ+X from 2, B from 3");
    megu_ui::draw::install_font_atlas(sheet);
    let baked = megu_ui::draw::font_atlas();
    let baked_cell = baked.cell('ñ').expect("`ñ` baked into the sheet");
    assert_eq!((baked_cell.box_w, baked_cell.box_h, baked_cell.up), (9, 12, -3));
    assert_eq!(baked_cell.provider, 2);
    let (ox, oy) = baked.cell_origin('ñ').expect("baked origin");
    for &(dx, dy) in ACCENTED_INK_N {
        assert_eq!(
            baked.alpha_at(ox + dx, oy + dy),
            0xff,
            "accented ink ({dx}, {dy}) must reach the sheet"
        );
    }
    assert_eq!(baked.alpha_at(ox + 3, oy), 0, "the accent row is not a solid band");
    megu_ui::draw::clear_font_atlas();
    megu_ui::font_cjk::clear_external_font();
}

#[test]
fn installed_advances_come_from_the_provider_data() {
    let tmp = TempDir::new("advances");
    write_provider_install(&tmp.0);
    let paths = fake_paths(&tmp.0);
    // `try_load_local_minecraft_fonts_detailed` installs the table itself.
    try_load_local_minecraft_fonts_detailed(&paths).expect("provider chain loads");
    assert_eq!(megu_ui::draw::installed_advance(' '), Some(4), "space provider verbatim");
    assert_eq!(megu_ui::draw::installed_advance('\u{200c}'), Some(0));
    assert_eq!(
        megu_ui::draw::installed_advance('あ'),
        Some(9),
        "16-px Unihex glyph advances `width / 2 + 1`"
    );
    assert_eq!(
        megu_ui::draw::installed_advance('ñ'),
        Some(bitmap_advance(ACCENTED_INK_N, 12, 12)),
        "a 9×12 bitmap cell advances its ink width plus one at scale 1"
    );
    assert_eq!(
        megu_ui::draw::installed_advance('B'),
        Some(bitmap_advance(ASCII_INK_B, 8, 8))
    );
    assert_eq!(megu_ui::draw::line_height(), 9);
    // Measured through the production pen, not just the table.
    assert_eq!(megu_ui::draw::text_width("あ", 1), 9);
    assert_eq!(megu_ui::draw::text_width(" \u{200c}", 1), 4);
    assert_eq!(megu_ui::draw::text_height("あ\nい", 1), 18);

    // Leave the process-wide table in a known state for other tests.
    install_text_metrics(TextMetrics::vanilla());
    megu_ui::draw::clear_text_metrics();
}

#[test]
fn real_jar_accented_cell_matches_the_shipped_bitmap() {
    // Cross-check against a locally installed client JAR when one exists: the
    // synthetic fixture above proves the pipeline, this proves the shipped
    // `accented.png` cell decodes to the box the audit measured.
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let jar = PathBuf::from(home).join(".minecraft/versions/megu-1.21.1/megu-1.21.1.jar");
    if !jar.is_file() {
        return;
    }
    let root = jar.parent().unwrap().to_path_buf();
    let paths = SessionPaths {
        game_dir: Some(root.clone()),
        assets_dir: None,
        asset_index: None,
        version_id: Some("megu-1.21.1".to_owned()),
        resource_pack_dir: None,
        server_mods_dir: None,
    };
    let Some(load) = try_load_local_minecraft_fonts_detailed(&paths) else {
        return;
    };
    let atlas = &load.atlas;
    // `é` (U+00E9) lives only in `accented.png` at row 15, column 13.
    let cell = atlas.provider_cell('é').expect("shipped `é` cell");
    assert_eq!((cell.cell_w, cell.cell_h), (9, 12));
    assert_eq!((cell.height, cell.ascent), (12, 10));
    assert_eq!((cell.up(), cell.box_w(), cell.box_h()), (-3, 9, 12));
    assert_eq!(cell.provider, 2, "`accented.png` is the third flattened provider");
    // The shipped cell's ink, read straight off `accented.png` (cell origin
    // 117,180): a two-pixel acute accent on rows 2–3 and the `e` bowl below.
    for (x, y) in [(3, 2), (2, 3), (1, 5), (2, 5), (3, 5), (0, 6), (4, 6), (0, 7), (4, 7)] {
        assert!(cell.lit(x, y), "shipped `é` ink at ({x}, {y})");
    }
    for (x, y) in [(0, 0), (8, 0), (8, 11), (0, 1)] {
        assert!(!cell.lit(x, y), "shipped `é` has no ink at ({x}, {y})");
    }
    assert!(
        !cell.lit(0, 0) && (0..9).any(|x| cell.lit(x, 2)),
        "the accent row sits above the base letter, not on the cell's first row"
    );
    assert_eq!(
        megu_ui::draw::installed_advance('é'),
        Some(bitmap_advance(
            &(0..u32::from(cell.cell_w))
                .flat_map(|x| (0..u32::from(cell.cell_h)).map(move |y| (x, y)))
                .filter(|&(x, y)| cell.lit(x, y))
                .collect::<Vec<_>>(),
            12,
            12
        )),
        "shipped `é` advance is the bitmap ink formula on the real cell"
    );

    // The whole shipped chain bakes into one sheet without spilling.
    megu_ui::font_cjk::install_external_font(atlas.clone());
    let sheet = build_font_atlas();
    assert_eq!(
        sheet.cell_count(),
        atlas.cell_count(),
        "every resolved provider cell reaches the sheet"
    );
    assert!(
        sheet.cell_count() > 2000,
        "the shipped chain resolves thousands of cells, got {}",
        sheet.cell_count()
    );
    assert_eq!(sheet.width, 1024);
    assert!(
        sheet.height > megu_ui::draw::FONT_ATLAS_HEIGHT,
        "provider cells are appended below the built-in tiles"
    );
    assert!(
        sheet.height <= megu_ui::draw::FONT_ATLAS_HEIGHT + 320,
        "the shipped chain packs into a few hundred extra rows, got {}",
        sheet.height - megu_ui::draw::FONT_ATLAS_HEIGHT
    );
    let baked = sheet.cell('é').expect("`é` on the baked sheet");
    assert_eq!((baked.box_w, baked.box_h, baked.up), (9, 12, -3));

    megu_ui::draw::clear_font_atlas();
    megu_ui::font_cjk::clear_external_font();
    megu_ui::draw::clear_text_metrics();
}
