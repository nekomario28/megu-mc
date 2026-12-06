// SPDX-License-Identifier: LGPL-3.0-or-later
//! Contract tests for `megu_client_mesh::atlas_definition` — the data-driven
//! vanilla `assets/minecraft/atlases/*.json` loader.

use std::path::PathBuf;

use megu_client_mesh::atlas_definition::{
    missingno_rgba_16x16, paletted_permute_rgba, parse_atlas_definition, resolve_atlas_document,
    AtlasResolveReport, AtlasSprite, AtlasSpriteSource, MemoryAtlasAssets, MISSINGNO_SPRITE_ID,
};
use megu_core::zip_archive::ZipSliceIndex;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = megu_core::hash::crc32_ieee_update(megu_core::hash::crc32_ieee_update(0, kind), data);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

/// Minimal RGBA8 PNG (filter-0 scanlines, zlib stored blocks) — real CRCs so
/// `decode_png_rgba` accepts it.
fn png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), width as usize * height as usize * 4);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in rgba.chunks_exact(stride) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let idat = megu_core::zip_archive::zlib_compress_stored(&raw);
    let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
    png.extend(chunk(b"IHDR", &ihdr));
    png.extend(chunk(b"IDAT", &idat));
    png.extend(chunk(b"IEND", &[]));
    png
}

fn solid_png(width: u32, height: u32, px: [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width * height {
        rgba.extend_from_slice(&px);
    }
    png_rgba(width, height, &rgba)
}

fn provider(entries: &[(&str, Vec<u8>)]) -> MemoryAtlasAssets {
    let mut assets = MemoryAtlasAssets::new();
    for (name, bytes) in entries {
        assets.insert(*name, bytes.clone());
    }
    assets
}

fn pixels(sprite: &AtlasSprite) -> (u32, u32, &[u8]) {
    match sprite {
        AtlasSprite::Pixels {
            width,
            height,
            rgba,
        } => (*width, *height, rgba.as_slice()),
        AtlasSprite::Texture { member } => panic!("expected synthesized pixels, got {member}"),
    }
}

// ---------------------------------------------------------------------------
// missingno
// ---------------------------------------------------------------------------

#[test]
fn missingno_checkerboard_is_the_canonical_16x16() {
    let rgba = missingno_rgba_16x16();
    assert_eq!(rgba.len(), 16 * 16 * 4);
    for y in 0..16usize {
        for x in 0..16usize {
            let i = (y * 16 + x) * 4;
            let magenta = (y < 8) != (x < 8);
            let expected: [u8; 4] = if magenta {
                [0xF8, 0x00, 0xF8, 0xFF]
            } else {
                [0x00, 0x00, 0x00, 0xFF]
            };
            assert_eq!(&rgba[i..i + 4], &expected, "texel ({x},{y})");
        }
    }
    assert_eq!(MISSINGNO_SPRITE_ID, "minecraft:missingno");
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[test]
fn parse_rejects_unknown_source_and_missing_fields() {
    assert!(parse_atlas_definition("bad", r#"{"sources":[{"type":"wat"}]}"#).is_err());
    assert!(parse_atlas_definition("bad", r#"{"sources":[{"type":"directory"}]}"#).is_err());
    assert!(parse_atlas_definition("bad", r#"{"sources":[{"type":"single"}]}"#).is_err());
    assert!(parse_atlas_definition("bad", r#"{"sources":{}}"#).is_err());
    assert!(parse_atlas_definition("bad", "not json").is_err());
    // A bare resource id defaults to the minecraft namespace.
    let def = parse_atlas_definition(
        "ok",
        r#"{"sources":[{"type":"single","resource":"foo/bar"}]}"#,
    )
    .unwrap();
    assert_eq!(
        def.sources,
        vec![AtlasSpriteSource::Single {
            resource: "minecraft:foo/bar".to_owned(),
            sprite: None,
        }]
    );
}

#[test]
fn paletted_permutations_defaults_separator_to_underscore() {
    let def = parse_atlas_definition(
        "trims",
        r#"{"sources":[{"type":"paletted_permutations",
            "textures":["a/b"],"palette_key":"k/p",
            "permutations":{"iron":"k/iron"}}]}"#,
    )
    .unwrap();
    match &def.sources[0] {
        AtlasSpriteSource::PalettedPermutations { separator, .. } => assert_eq!(separator, "_"),
        other => panic!("unexpected source {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// directory / single / filter
// ---------------------------------------------------------------------------

#[test]
fn directory_source_enumerates_textures_with_prefix_across_namespaces() {
    let assets = provider(&[
        (
            "assets/minecraft/textures/block/stone.png",
            solid_png(1, 1, [1, 2, 3, 255]),
        ),
        (
            "assets/minecraft/textures/block/deepslate/coal_ore.png",
            solid_png(1, 1, [4, 5, 6, 255]),
        ),
        (
            "assets/minecraft/textures/block/readme.txt",
            b"nope".to_vec(),
        ),
        ("assets/minecraft/models/block/stone.json", b"{}".to_vec()),
        (
            "assets/othermod/textures/block/custom.png",
            solid_png(1, 1, [7, 8, 9, 255]),
        ),
    ]);
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document(
        "blocks",
        r#"{"sources":[{"type":"directory","source":"block","prefix":"block/"}]}"#,
        &assets,
        &mut report,
    )
    .unwrap();
    for id in [
        "minecraft:block/stone",
        "minecraft:block/deepslate/coal_ore",
        "othermod:block/custom",
    ] {
        assert!(
            matches!(sprites.get(id), Some(AtlasSprite::Texture { .. })),
            "missing sprite {id}: {sprites:?}"
        );
    }
    assert_eq!(sprites.len(), 3);
    assert!(report.missingno.is_empty(), "{:?}", report.missingno);
}

#[test]
fn single_source_uses_sprite_override_and_reports_missing_members() {
    let assets = provider(&[(
        "assets/minecraft/textures/entity/bell/bell_body.png",
        solid_png(2, 2, [9, 9, 9, 255]),
    )]);
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document(
        "blocks",
        r#"{"sources":[
            {"type":"single","resource":"entity/bell/bell_body","sprite":"entity/bell"},
            {"type":"single","resource":"entity/absent"}
        ]}"#,
        &assets,
        &mut report,
    )
    .unwrap();
    assert!(matches!(
        sprites.get("minecraft:entity/bell"),
        Some(AtlasSprite::Texture { member }) if member == "assets/minecraft/textures/entity/bell/bell_body.png"
    ));
    // The absent single lands as observable missingno, never silent.
    let (w, h, rgba) = pixels(sprites.get("minecraft:entity/absent").unwrap());
    assert_eq!((w, h), (16, 16));
    assert_eq!(rgba, &missingno_rgba_16x16());
    assert_eq!(report.missingno.len(), 1);
    assert!(report.missingno[0].0 == "minecraft:entity/absent");
}

#[test]
fn filter_source_removes_sprites_by_namespace_and_path_regex() {
    let assets = provider(&[
        (
            "assets/minecraft/textures/block/stone.png",
            solid_png(1, 1, [1, 1, 1, 255]),
        ),
        (
            "assets/minecraft/textures/block/ore/coal_ore.png",
            solid_png(1, 1, [2, 2, 2, 255]),
        ),
        (
            "assets/minecraft/textures/block/ore/iron_ore.png",
            solid_png(1, 1, [3, 3, 3, 255]),
        ),
        (
            "assets/othermod/textures/block/custom_ore.png",
            solid_png(1, 1, [4, 4, 4, 255]),
        ),
    ]);
    let doc = r#"{"sources":[
        {"type":"directory","source":"block","prefix":"block/"},
        {"type":"filter","namespace":"minecraft","path":".*_ore"}
    ]}"#;
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document("blocks", doc, &assets, &mut report).unwrap();
    // `.*_ore` is a FULL match and the namespace pattern scopes removal to
    // `minecraft`: both ores go, `othermod:block/custom_ore` survives.
    assert!(sprites.contains_key("minecraft:block/stone"));
    assert!(!sprites.contains_key("minecraft:block/ore/coal_ore"));
    assert!(!sprites.contains_key("minecraft:block/ore/iron_ore"));
    assert!(sprites.contains_key("othermod:block/custom_ore"));

    // Alternation and classes exercise the regex compiler's entry point —
    // sprite paths are `block/ore/coal_ore` style, matched in full.
    let doc = r#"{"sources":[
        {"type":"directory","source":"block","prefix":"block/"},
        {"type":"filter","path":"block/ore/(coal|iron)_ore|block/custom_[a-z]+"}
    ]}"#;
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document("blocks", doc, &assets, &mut report).unwrap();
    assert!(sprites.contains_key("minecraft:block/stone"));
    assert!(!sprites.contains_key("minecraft:block/ore/coal_ore"));
    assert!(!sprites.contains_key("minecraft:block/ore/iron_ore"));
    assert!(!sprites.contains_key("othermod:block/custom_ore"));
}

// ---------------------------------------------------------------------------
// unstitch
// ---------------------------------------------------------------------------

#[test]
fn unstitch_source_crops_regions_in_divisor_units() {
    // 8x8 image: four 4x4 quadrants of distinct colours.
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for y in 0..8usize {
        for x in 0..8usize {
            let i = (y * 8 + x) * 4;
            let px = if x < 4 {
                if y < 4 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                }
            } else if y < 4 {
                [0, 0, 255, 255]
            } else {
                [255, 255, 0, 255]
            };
            rgba[i..i + 4].copy_from_slice(&px);
        }
    }
    let assets = provider(&[(
        "assets/minecraft/textures/block/sheet.png",
        png_rgba(8, 8, &rgba),
    )]);
    let doc = r#"{"sources":[{"type":"unstitch","resource":"block/sheet",
        "divisor_x":2,"divisor_y":2,"regions":[
            {"sprite":"block/tl","x":0,"y":0,"width":1,"height":1},
            {"sprite":"block/br","x":1,"y":1,"width":1,"height":1},
            {"sprite":"block/out","x":0,"y":0,"width":3,"height":1}
        ]}]}"#;
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document("blocks", doc, &assets, &mut report).unwrap();
    let (w, h, tl) = pixels(sprites.get("minecraft:block/tl").unwrap());
    assert_eq!((w, h), (4, 4));
    assert!(tl.as_chunks::<4>().0.iter().all(|p| *p == [255, 0, 0, 255]));
    let (_, _, br) = pixels(sprites.get("minecraft:block/br").unwrap());
    assert!(br
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == [255, 255, 0, 255]));
    // A region running past the image edge is missingno, not clipped.
    let (w, h, out_px) = pixels(sprites.get("minecraft:block/out").unwrap());
    assert_eq!((w, h), (16, 16));
    assert_eq!(out_px, &missingno_rgba_16x16());
    assert_eq!(report.missingno.len(), 1);
    assert!(report.missingno[0].0 == "minecraft:block/out");
}

// ---------------------------------------------------------------------------
// paletted_permutations
// ---------------------------------------------------------------------------

#[test]
fn paletted_permute_rgba_remaps_rgb_keys_and_scales_alpha() {
    // 4-entry key strip: entry 1 has alpha 0 so it never registers even
    // though its RGB is unique; key alpha itself is ignored for matching.
    let key = (
        4,
        1,
        vec![
            10, 20, 30, 200, // registers despite non-255 alpha
            40, 50, 60, 0, // alpha 0 -> skipped
            70, 80, 90, 255, 1, 1, 1, 255,
        ],
    );
    let palette_a = (
        4,
        1,
        vec![
            200, 0, 0, 255, // key0
            0, 200, 0, 128, // key1 (unreachable: key alpha was 0)
            0, 0, 200, 64, // key2
            9, 9, 9, 9, // key3
        ],
    );
    let source = (
        2,
        2,
        vec![
            // key0 hit at full alpha -> palette rgb, 255*255/255
            10, 20, 30, 255, // key1 RGB is NOT registered -> passthrough verbatim
            40, 50, 60, 200, // key2 hit -> alpha 100*64/255 = 25
            70, 80, 90, 100, // fully transparent texel never remaps
            1, 1, 1, 0,
        ],
    );
    let (w, h, out) = paletted_permute_rgba(&source, &key, &palette_a).unwrap();
    assert_eq!((w, h), (2, 2));
    assert_eq!(
        out,
        vec![200, 0, 0, 255, 40, 50, 60, 200, 0, 0, 200, 25, 1, 1, 1, 0,]
    );
    // Size mismatch is an error, not a panic.
    let small = (1, 1, vec![0, 0, 0, 255]);
    assert!(paletted_permute_rgba(&source, &key, &small).is_err());
}

#[test]
fn paletted_permutations_synthesize_every_trim_sprite() {
    // Key strip: three RGB entries. Base trim: 2x2 exercising hit, miss and
    // transparent texels. Two material palettes.
    let key_png = png_rgba(
        3,
        1,
        &[
            250, 250, 250, 255, // vanilla trim key white-ish
            128, 128, 128, 255, 0, 0, 0, 255,
        ],
    );
    let base_rgba = vec![
        250, 250, 250, 255, // hit key0
        9, 9, 9, 255, // miss -> passthrough
        128, 128, 128, 128, // hit key1, alpha 128
        0, 0, 0, 0, // transparent -> untouched even though rgb == key2
    ];
    let iron_rgba = vec![200, 200, 200, 255, 100, 100, 100, 200, 0, 0, 0, 0];
    let gold_rgba = vec![250, 200, 0, 255, 250, 200, 0, 200, 0, 0, 0, 0];
    let assets = provider(&[
        (
            "assets/minecraft/textures/trims/color_palettes/trim_palette.png",
            key_png,
        ),
        (
            "assets/minecraft/textures/trims/models/armor/test_trim.png",
            png_rgba(2, 2, &base_rgba),
        ),
        (
            "assets/minecraft/textures/trims/color_palettes/iron.png",
            png_rgba(3, 1, &iron_rgba),
        ),
        (
            "assets/minecraft/textures/trims/color_palettes/gold.png",
            png_rgba(3, 1, &gold_rgba),
        ),
    ]);
    let doc = r#"{"sources":[{"type":"paletted_permutations",
        "textures":["trims/models/armor/test_trim"],
        "palette_key":"trims/color_palettes/trim_palette",
        "permutations":{"iron":"trims/color_palettes/iron","gold":"trims/color_palettes/gold"}}]}"#;
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document("armor_trims", doc, &assets, &mut report).unwrap();
    assert_eq!(sprites.len(), 2);
    assert!(report.missingno.is_empty(), "{:?}", report.missingno);

    let (_, _, iron) = pixels(
        sprites
            .get("minecraft:trims/models/armor/test_trim_iron")
            .unwrap(),
    );
    assert_eq!(
        iron,
        &vec![
            200, 200, 200, 255, // key0 -> iron[0], alpha 255*255/255
            9, 9, 9, 255, // miss passthrough
            100, 100, 100, 100, // key1 -> iron[1]: 128*200/255 = 100
            0, 0, 0, 0, // transparent untouched
        ][..]
    );
    let (_, _, gold) = pixels(
        sprites
            .get("minecraft:trims/models/armor/test_trim_gold")
            .unwrap(),
    );
    assert_eq!(
        gold,
        &vec![
            250, 200, 0, 255, 9, 9, 9, 255, 250, 200, 0, 100, // 128*200/255 = 100
            0, 0, 0, 0,
        ][..]
    );
}

#[test]
fn paletted_permutations_skip_missing_base_but_missingno_missing_palette() {
    let assets = provider(&[(
        "assets/minecraft/textures/trims/color_palettes/trim_palette.png",
        solid_png(1, 1, [255, 255, 255, 255]),
    )]);
    let doc = r#"{"sources":[{"type":"paletted_permutations",
        "textures":["trims/models/armor/absent","trims/models/armor/also_absent"],
        "palette_key":"trims/color_palettes/trim_palette",
        "permutations":{"iron":"trims/color_palettes/absent_palette"}}]}"#;
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document("armor_trims", doc, &assets, &mut report).unwrap();
    // Absent base textures warn-and-skip entirely — no sprites at all.
    assert!(sprites.is_empty());
    assert_eq!(report.skipped.len(), 2);
    assert!(report.missingno.is_empty());

    // With a present base but absent palette, each permutation is missingno.
    let assets = provider(&[
        (
            "assets/minecraft/textures/trims/color_palettes/trim_palette.png",
            solid_png(1, 1, [255, 255, 255, 255]),
        ),
        (
            "assets/minecraft/textures/trims/models/armor/test_trim.png",
            solid_png(1, 1, [1, 2, 3, 255]),
        ),
    ]);
    let doc = r#"{"sources":[{"type":"paletted_permutations",
        "textures":["trims/models/armor/test_trim"],
        "palette_key":"trims/color_palettes/trim_palette",
        "permutations":{"iron":"trims/color_palettes/absent_palette"}}]}"#;
    let mut report = AtlasResolveReport::default();
    let sprites = resolve_atlas_document("armor_trims", doc, &assets, &mut report).unwrap();
    assert!(!sprites.is_empty());
    assert_eq!(report.missingno.len(), 1);
    assert_eq!(
        report.missingno[0].0,
        "minecraft:trims/models/armor/test_trim_iron"
    );
}

// ---------------------------------------------------------------------------
// Real 1.21.1 JAR contract
// ---------------------------------------------------------------------------

fn candidate_client_jars() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(jar) = std::env::var_os("MEGU_CLIENT_JAR") {
        out.push(PathBuf::from(jar));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        out.push(home.join(".megu-mc/versions/1.21.1/1.21.1.jar"));
        if let Ok(entries) = std::fs::read_dir(home.join(".minecraft/versions")) {
            for entry in entries.flatten() {
                let dir = entry.path();
                if let Ok(files) = std::fs::read_dir(&dir) {
                    for file in files.flatten() {
                        let path = file.path();
                        if path.extension().is_some_and(|ext| ext == "jar") {
                            out.push(path);
                        }
                    }
                }
            }
        }
    }
    out
}

#[test]
fn real_jar_atlases_parse_and_resolve_with_zero_missingno() {
    // Find a client JAR carrying the vanilla atlas documents; portable skip
    // on hosts without one (same convention as the gpu visual-parity tests).
    let mut found = None;
    for jar in candidate_client_jars() {
        if !jar.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&jar) else {
            continue;
        };
        let has_atlases = ZipSliceIndex::open(&bytes)
            .ok()
            .is_some_and(|candidate| {
                candidate
                    .entries()
                    .iter()
                    .any(|entry| entry.name == "assets/minecraft/atlases/blocks.json")
            });
        if has_atlases {
            found = Some((jar, bytes));
            break;
        }
    }
    let Some((jar, bytes)) = found else {
        eprintln!("no vanilla client JAR with atlases found; skipping contract test");
        return;
    };
    let index = ZipSliceIndex::open(&bytes).expect("open verified client JAR");
    let atlas_names: Vec<String> = index
        .entries()
        .iter()
        .filter_map(|entry| {
            entry
                .name
                .strip_prefix("assets/minecraft/atlases/")
                .and_then(|rest| rest.strip_suffix(".json"))
                .map(|stem| format!("{stem}:{}", entry.name))
        })
        .collect();
    assert!(!atlas_names.is_empty(), "{jar:?} has no atlases");

    let mut total_sprites = 0usize;
    for item in &atlas_names {
        let (stem, member) = item.split_once(':').unwrap();
        let text = index
            .read_entry(member, 1024 * 1024)
            .unwrap_or_else(|e| panic!("{member}: {e}"));
        let text = String::from_utf8(text).expect("atlas JSON is UTF-8");
        let mut report = AtlasResolveReport::default();
        let sprites = resolve_atlas_document(stem, &text, &index, &mut report)
            .unwrap_or_else(|e| panic!("{member} failed to parse: {e}"));
        assert!(!sprites.is_empty(), "{member} resolved zero sprites");
        assert!(
            report.missingno.is_empty(),
            "{member} produced missingno fallbacks: {:?}",
            report.missingno
        );
        total_sprites += sprites.len();
    }
    eprintln!(
        "{}: {} atlases, {} sprites, zero missingno",
        jar.display(),
        atlas_names.len(),
        total_sprites
    );
}
