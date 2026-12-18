// SPDX-License-Identifier: LGPL-3.0-or-later

use std::collections::BTreeMap;

use megu_client_mesh::asset_pipeline::{animation_from_mcmeta, CompiledAssetBundle, ResourcePackLayer};
use megu_client_mesh::atlas::*;
use megu_client_mesh::model_baker::BakedModelQuad;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A solid-colour RGBA8 sprite buffer, `width * height * 4` bytes.
fn solid_rgba(width: u32, height: u32, px: [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width * height {
        rgba.extend_from_slice(&px);
    }
    rgba
}

/// `(x, y, w, h)` rectangle overlap test.
fn overlaps(a: (u32, u32, u32, u32), b: (u32, u32, u32, u32)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

fn placement_rect(p: &SpritePlacement) -> (u32, u32, u32, u32) {
    (p.x, p.y, p.width, p.height)
}

fn atlas_px(atlas: &PackedAtlas, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * atlas.width + x) * 4) as usize;
    atlas.rgba[i..i + 4].try_into().unwrap()
}

fn assert_f32_eq(actual: f32, expected: f32) {
    assert!((actual - expected).abs() <= 1e-6, "{actual} != {expected}");
}

fn assert_rect_eq(actual: [f32; 4], expected: [f32; 4]) {
    for (a, e) in actual.iter().zip(expected.iter()) {
        assert_f32_eq(*a, *e);
    }
}

fn assert_uv_eq(actual: [f32; 2], expected: [f32; 2]) {
    assert_f32_eq(actual[0], expected[0]);
    assert_f32_eq(actual[1], expected[1]);
}

// ---------------------------------------------------------------------------
// Atlas packing
// ---------------------------------------------------------------------------

#[test]
fn packs_mixed_sizes_with_padding_deterministically() {
    let sprites: [(&str, u32, u32, [u8; 4]); 5] = [
        ("tiny_8", 8, 8, [10, 20, 30, 255]),
        ("block_16", 16, 16, [40, 50, 60, 255]),
        ("wide_32x16", 32, 16, [70, 80, 90, 128]),
        ("big_64", 64, 64, [200, 210, 220, 255]),
        ("tall_16x32", 16, 32, [1, 2, 3, 4]),
    ];

    let mut forward = AtlasBuilder::new();
    forward.set_padding(2).unwrap();
    for (name, w, h, px) in sprites {
        forward.add(name, w, h, solid_rgba(w, h, px)).unwrap();
    }
    let atlas_a = forward.build().unwrap();

    // Same sprites, different insertion order: the deterministic sort must
    // produce a byte-identical atlas.
    let mut reverse = AtlasBuilder::new();
    reverse.set_padding(2).unwrap();
    for &(name, w, h, px) in sprites.iter().rev() {
        reverse.add(name, w, h, solid_rgba(w, h, px)).unwrap();
    }
    let atlas_b = reverse.build().unwrap();

    assert_eq!(atlas_a.width, atlas_b.width);
    assert_eq!(atlas_a.height, atlas_b.height);
    assert_eq!(atlas_a.rgba, atlas_b.rgba);
    assert_eq!(atlas_a.placements, atlas_b.placements);

    // Power-of-two bounds within the configured cap.
    assert!(atlas_a.width.is_power_of_two());
    assert!(atlas_a.height.is_power_of_two());
    assert!(atlas_a.width <= DEFAULT_ATLAS_MAX_DIM);
    assert!(atlas_a.height <= DEFAULT_ATLAS_MAX_DIM);
    assert_eq!(
        atlas_a.rgba.len(),
        atlas_a.width as usize * atlas_a.height as usize * 4
    );
    assert_eq!(atlas_a.padding, 2);

    // Every placement inside bounds; zero pairwise pixel-rect overlaps.
    let placements: Vec<&SpritePlacement> = atlas_a.placements.values().collect();
    assert_eq!(placements.len(), sprites.len());
    let pixel_rects: Vec<_> = placements.iter().map(|p| placement_rect(p)).collect();
    for (i, a) in pixel_rects.iter().enumerate() {
        assert!(a.0 + a.2 <= atlas_a.width && a.1 + a.3 <= atlas_a.height);
        for b in &pixel_rects[i + 1..] {
            assert!(!overlaps(*a, *b), "placements {a:?} and {b:?} overlap");
        }
    }

    // The packer's cells are the placements inflated by `padding`; those
    // must be disjoint too, which is what stops mipmap bleed.
    let pad = atlas_a.padding;
    let cells: Vec<_> = pixel_rects
        .iter()
        .map(|&(x, y, w, h)| (x - pad, y - pad, w + 2 * pad, h + 2 * pad))
        .collect();
    for (i, a) in cells.iter().enumerate() {
        for b in &cells[i + 1..] {
            assert!(!overlaps(*a, *b), "padded cells {a:?} and {b:?} overlap");
        }
    }

    // Pixel-exact copy checks.
    let big = atlas_a.placement("big_64").unwrap();
    assert_eq!(atlas_px(&atlas_a, big.x, big.y), [200, 210, 220, 255]);
    assert_eq!(
        atlas_px(&atlas_a, big.x + 63, big.y + 63),
        [200, 210, 220, 255]
    );
    // The texel inside the sprite's padding border stays transparent.
    assert_eq!(atlas_px(&atlas_a, big.x, big.y - 1), [0, 0, 0, 0]);
    // Atlas corner is uncovered padding/background.
    assert_eq!(atlas_px(&atlas_a, 0, 0), [0, 0, 0, 0]);

    let tall = atlas_a.placement("tall_16x32").unwrap();
    assert_eq!(atlas_px(&atlas_a, tall.x + 5, tall.y + 17), [1, 2, 3, 4]);

    // uv_rect matches the placement in normalized atlas space.
    let rect = atlas_a.uv_rect("block_16").unwrap();
    let p = atlas_a.placement("block_16").unwrap();
    assert_f32_eq(rect[0], p.x as f32 / atlas_a.width as f32);
    assert_f32_eq(rect[2], (p.x + p.width) as f32 / atlas_a.width as f32);
}

// ---------------------------------------------------------------------------
// Vanilla mipmaps
// ---------------------------------------------------------------------------

/// Audit TF-4's two-value oracle: vanilla `MipmapGenerator` averages a 2x2
/// footprint in `pow(x, 2.2)` space and **always divides by four**, so two
/// opaque white texels plus two fully transparent ones are half coverage, not
/// full white: `pow22(1) * 2 / 4 = 0.5`, `pow(0.5, 1 / 2.2) * 255 = 186`.
///
/// The retracted kernels are the negative half of the oracle: exact
/// sRGB-linear plus alpha weighting kept the colour at 255, and the naive
/// alpha-weighted mean kept it too, with alpha 128.
///
/// Driven through [`mip_chain_vanilla`], which is the kernel's only entry
/// point: `MipmapGenerator.generateMipLevels` filters one image, and an atlas
/// is a composite of such chains ([`build_mipmaps_vanilla`]), never a single
/// filter over the packed pixels.
#[test]
fn vanilla_mipmaps_divide_by_four_in_pow22_space() {
    let rgba = [
        [255u8, 255, 255, 255],
        [255, 255, 255, 255],
        [0, 0, 0, 0],
        [0, 0, 0, 0],
    ]
    .concat();
    let mips = mip_chain_vanilla(2, 2, &rgba, 1).unwrap();
    assert_eq!((mips[0].level, mips[0].width, mips[0].height), (1, 1, 1));
    let half_covered = &mips[0].rgba;
    assert_eq!(half_covered, &[186, 186, 186, 186]);
    assert_ne!(
        half_covered,
        &[255, 255, 255, 128],
        "the retracted alpha-weighted kernel's output"
    );

    // An opaque footprint takes vanilla's other branch (`gammaBlend`, no
    // cutoff because the base image has no transparent texel) and lands on
    // the same 186: a gamma-2.2 box filter of sRGB 0 and 255, not the
    // exact-sRGB-linear 188 the retracted kernel produced.
    let rgba = [
        [0u8, 0, 0, 255],
        [255, 255, 255, 255],
        [0, 0, 0, 255],
        [255, 255, 255, 255],
    ]
    .concat();
    let mips = mip_chain_vanilla(2, 2, &rgba, 1).unwrap();
    assert_eq!(mips[0].rgba, [186, 186, 186, 255]);
}

/// Vanilla `MipmapGenerator.ALPHA_CUTOUT_CUTOFF`: inside the alpha-aware
/// branch the gamma-encoded average alpha snaps to 0 below 96. One non-zero
/// texel in the footprint is a quarter of the weight, so the raw alpha byte
/// that lands on 95 dies while 96 survives — the boundary is alpha 180
/// versus 181 on the single contributing texel.
#[test]
fn vanilla_mipmaps_snap_average_alpha_below_96_to_zero() {
    let single = |alpha: u8| {
        [
            [255u8, 255, 255, alpha],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
        ]
        .concat()
    };

    // pow22(180) / 4 encodes to 95 -> snapped away; the colour the texel
    // contributed survives untouched, as it does in the jar.
    let snapped = mip_chain_vanilla(2, 2, &single(180), 1).unwrap();
    assert_eq!(snapped[0].rgba, [135, 135, 135, 0]);
    // One step up encodes to 96 and is kept.
    let kept = mip_chain_vanilla(2, 2, &single(181), 1).unwrap();
    assert_eq!(kept[0].rgba, [135, 135, 135, 96]);
    // A fully opaque contributor keeps the half-coverage value instead.
    let opaque = mip_chain_vanilla(2, 2, &single(255), 1).unwrap();
    assert_eq!(opaque[0].rgba, [135, 135, 135, 135]);
}

#[test]
fn mip_chain_vanilla_rejects_overlong_chains_and_malformed_images() {
    // 4x4 supports exactly two halvings (4 -> 2 -> 1).
    assert!(matches!(
        mip_chain_vanilla(4, 4, &[0u8; 4 * 4 * 4], 3),
        Err(AtlasError::TooManyMipLevels {
            requested: 3,
            max: 2
        })
    ));
    assert!(mip_chain_vanilla(4, 4, &[0u8; 4 * 4 * 4], 2).is_ok());
    assert!(mip_chain_vanilla(4, 4, &[0u8; 4 * 4 * 4], 0)
        .unwrap()
        .is_empty());
    // An odd edge is a single level: the jar's generator would read outside
    // the image instead of clamping.
    assert!(matches!(
        mip_chain_vanilla(3, 4, &[0u8; 3 * 4 * 4], 1),
        Err(AtlasError::TooManyMipLevels { requested: 1, max: 0 })
    ));

    assert!(matches!(
        mip_chain_vanilla(4, 4, &[0u8; 10], 0),
        Err(AtlasError::MalformedAtlas { .. })
    ));
    // Absurd dimensions must fail closed, never overflow.
    assert!(matches!(
        mip_chain_vanilla(u32::MAX, u32::MAX, &[], 0),
        Err(AtlasError::MalformedAtlas { .. })
    ));
}

#[test]
fn build_mipmaps_vanilla_rejects_hand_damaged_atlases() {
    let malformed = PackedAtlas {
        width: 4,
        height: 4,
        padding: 0,
        mip_levels: 2,
        rgba: vec![0u8; 10],
        placements: BTreeMap::new(),
    };
    assert!(matches!(
        build_mipmaps_vanilla(&malformed, 0),
        Err(AtlasError::MalformedAtlas { .. })
    ));

    // Absurd hand-built dimensions must fail closed, never overflow.
    let absurd = PackedAtlas {
        width: u32::MAX,
        height: u32::MAX,
        padding: 0,
        mip_levels: 0,
        rgba: Vec::new(),
        placements: BTreeMap::new(),
    };
    assert!(matches!(
        build_mipmaps_vanilla(&absurd, 0),
        Err(AtlasError::MalformedAtlas { .. })
    ));

    // An atlas packed with no alignment has no chain to composite over, and
    // says so instead of filtering across sprite borders.
    let mut unaligned = AtlasBuilder::new();
    unaligned.add("sprite", 4, 4, solid_rgba(4, 4, [1, 2, 3, 255])).unwrap();
    let unaligned = unaligned.build().unwrap();
    assert_eq!(unaligned.max_mip_levels(), 0);
    assert!(matches!(
        build_mipmaps_vanilla(&unaligned, 1),
        Err(AtlasError::TooManyMipLevels { requested: 1, max: 0 })
    ));
    assert!(build_mipmaps_vanilla(&unaligned, 0).unwrap().is_empty());

    // The public geometry accessors stay total on the same hand-built atlas:
    // an out-of-range level and a dimension the slot grid cannot hold
    // saturate instead of panicking or wrapping.
    let wild = PackedAtlas {
        width: 4,
        height: 4,
        padding: 8,
        mip_levels: 40,
        rgba: vec![0u8; 4 * 4 * 4],
        placements: BTreeMap::from([(
            "s".to_string(),
            SpritePlacement {
                x: 0,
                y: 0,
                width: u32::MAX,
                height: 4,
            },
        )]),
    };
    let cell = wild.mip_cell("s").expect("placement present");
    assert_eq!((cell.x, cell.y, cell.width), (0, 0, u32::MAX));
    assert_eq!(wild.max_mip_levels(), 0);
    assert!(wild.mip_cell("missing").is_none());
}

// ---------------------------------------------------------------------------
// `.mcmeta` animation tables
// ---------------------------------------------------------------------------

#[test]
fn animation_strip_resolves_frames_and_blends_across_ticks() {
    // 16px square frames, four-high strip, 2 ticks per frame, interpolated.
    let anim = SpriteAnimation::strip(16, 64, 2, true).unwrap();
    assert_eq!(anim.frame_count(), 4);
    assert_eq!(anim.frame_slots(), 4);
    assert_eq!(anim.row_size(), 1);
    assert_eq!(anim.frame_width(), 16);
    assert_eq!(anim.frame_height(), 16);
    assert_eq!((anim.sprite_width(), anim.sprite_height()), (16, 64));
    assert_eq!(anim.total_ticks(), 8);
    assert!(anim.interpolate());

    let cases: [(u64, usize, usize, f32); 7] = [
        (0, 0, 1, 0.0),
        (1, 0, 1, 0.5),
        (2, 1, 2, 0.0),
        (3, 1, 2, 0.5),
        (7, 3, 0, 0.5), // last frame blends cyclically back into the first
        (8, 0, 1, 0.0), // wraps
        (15, 3, 0, 0.5),
    ];
    for (tick, cur, next, alpha) in cases {
        let (c, n, a) = anim.active_frame_at_tick(tick);
        assert_eq!((c, n), (cur, next), "tick {tick}");
        assert_f32_eq(a, alpha);
    }

    // Non-interpolated animations always report zero blend.
    let still = SpriteAnimation::strip(16, 32, 5, false).unwrap();
    let (c, n, a) = still.active_frame_at_tick(6);
    assert_eq!((c, n), (1, 0));
    assert_f32_eq(a, 0.0);
}

#[test]
fn animation_custom_frame_table_and_slot_rects() {
    let custom = SpriteAnimation::with_frames(
        16,
        64,
        16,
        16,
        vec![
            AnimFrame { index: 2, ticks: 3 },
            AnimFrame { index: 0, ticks: 1 },
            AnimFrame { index: 2, ticks: 2 },
        ],
        true,
    )
    .unwrap();
    assert_eq!(custom.total_ticks(), 6);
    assert_eq!(custom.frame_slots(), 4);

    // Sequence indices resolve the playback table; `.index` names the slot.
    let (c, n, a) = custom.active_frame_at_tick(3);
    assert_eq!((c, n), (1, 2));
    assert_f32_eq(a, 0.0);
    assert_eq!(custom.frames()[c].index, 0);

    let (c, _, a) = custom.active_frame_at_tick(5);
    assert_eq!(c, 2);
    assert_f32_eq(a, 0.5);
    assert_eq!(custom.frames()[c].index, 2);

    // Frame cell UV rects inside the sprite image.
    assert_rect_eq(custom.slot_rect(0).unwrap(), [0.0, 0.0, 1.0, 0.25]);
    assert_rect_eq(custom.slot_rect(3).unwrap(), [0.0, 0.75, 1.0, 1.0]);
    assert!(custom.slot_rect(4).is_none());
    assert!(custom.slot_cell(4).is_none());
    assert_eq!(custom.slot_cell(3), Some((0, 3)));
}

#[test]
fn animation_tables_fail_closed() {
    assert!(matches!(
        SpriteAnimation::grid(16, 16, 0, 16, 1, false),
        Err(AnimationError::ZeroFrameSize)
    ));
    assert!(matches!(
        SpriteAnimation::strip(16, 20, 1, false),
        Err(AnimationError::InvalidFrameGrid { .. })
    ));
    assert!(matches!(
        SpriteAnimation::strip(16, 16, 0, false),
        Err(AnimationError::ZeroFrameDuration { .. })
    ));
    assert!(matches!(
        SpriteAnimation::with_frames(16, 16, 16, 16, Vec::new(), false),
        Err(AnimationError::EmptyFrameTable)
    ));
    // A 16x16 image holds exactly one slot; index 1 is out of range.
    assert!(matches!(
        SpriteAnimation::with_frames(
            16,
            16,
            16,
            16,
            vec![AnimFrame { index: 1, ticks: 1 }],
            false
        ),
        Err(AnimationError::FrameIndexOutOfRange { .. })
    ));
    assert!(matches!(
        SpriteAnimation::with_frames(
            16,
            32,
            16,
            16,
            vec![AnimFrame { index: 0, ticks: 0 }],
            false
        ),
        Err(AnimationError::ZeroFrameDuration { .. })
    ));
    // Overlong implicit table from a huge sheet.
    assert!(matches!(
        SpriteAnimation::grid(
            1,
            (MAX_ANIMATION_FRAMES as u32) + 2,
            1,
            1,
            1,
            false
        ),
        Err(AnimationError::TooManyFrames(_))
    ));
    // Explicit table over the cap.
    assert!(matches!(
        SpriteAnimation::with_frames(
            16,
            16,
            16,
            16,
            vec![AnimFrame { index: 0, ticks: 1 }; MAX_ANIMATION_FRAMES + 1],
            false
        ),
        Err(AnimationError::TooManyFrames(_))
    ));
}

/// Vanilla frames do not have to be square and do not have to stack
/// vertically: `AnimationMetadataSection.getFrameSize` keeps a single
/// declared axis and `createAnimatedTexture` lays frames out on a
/// `w/frameW x h/frameH` grid. All three shipped shapes must resolve.
#[test]
fn non_square_and_grid_strips_are_valid_frame_geometry() {
    // `entity/conduit/wind`: 64x704, `"height": 32` -> 64x32 cells, 22 of
    // them stacked.
    let wind = SpriteAnimation::grid(64, 704, 64, 32, 3, false).unwrap();
    assert_eq!((wind.frame_width(), wind.frame_height()), (64, 32));
    assert_eq!(wind.row_size(), 1);
    assert_eq!(wind.frame_slots(), 22);
    assert_eq!(wind.total_ticks(), 66);
    assert_rect_eq(wind.slot_rect(21).unwrap(), [0.0, 672.0 / 704.0, 1.0, 1.0]);

    // `gui/sprites/realm_status/expires_soon`: 10x56, `"height": 28`.
    let expires = SpriteAnimation::grid(10, 56, 10, 28, 1, false).unwrap();
    assert_eq!(expires.frame_slots(), 2);
    assert_rect_eq(expires.slot_rect(1).unwrap(), [0.0, 0.5, 1.0, 1.0]);

    // A horizontal grid strip: 16x16 cells over a 64x16 sheet.
    let grid = SpriteAnimation::grid(64, 16, 16, 16, 1, false).unwrap();
    assert_eq!((grid.row_size(), grid.frame_slots()), (4, 4));
    for (slot, u0) in [(0u32, 0.0f32), (1, 0.25), (2, 0.5), (3, 0.75)] {
        assert_eq!(grid.slot_cell(slot), Some((slot, 0)));
        assert_rect_eq(grid.slot_rect(slot).unwrap(), [u0, 0.0, u0 + 0.25, 1.0]);
    }

    // Undeclared cells are the square `min(w, h)`.
    assert_eq!(
        SpriteAnimation::resolve_frame_size(64, 704, None, None),
        (64, 64)
    );
    assert_eq!(
        SpriteAnimation::resolve_frame_size(64, 704, Some(64), Some(32)),
        (64, 32)
    );
    // A single declared axis keeps the sprite's other axis.
    assert_eq!(
        SpriteAnimation::resolve_frame_size(64, 704, Some(32), None),
        (32, 704)
    );
    assert_eq!(
        SpriteAnimation::resolve_frame_size(64, 704, None, Some(32)),
        (64, 32)
    );
}

/// Vanilla animates a sprite with no `.mcmeta` at all: `SpriteResourceLoader`
/// hands `SpriteContents` an `AnimationMetadataSection.EMPTY`, so any image
/// the `min(w, h)` cell tiles more than once cycles at 1 tick/frame. The
/// three 16x32 `painting/*` sheets are the shipped cases.
#[test]
fn animation_without_mcmeta_animates_multi_cell_sheets() {
    let sheet = SpriteAnimation::implicit(16, 32).expect("two 16x16 cells animate");
    assert_eq!(sheet.frame_slots(), 2);
    assert_eq!(sheet.row_size(), 1);
    assert_eq!(sheet.total_ticks(), 2);
    assert!(!sheet.interpolate());
    assert_eq!(sheet.frames(), &[
        AnimFrame { index: 0, ticks: 1 },
        AnimFrame { index: 1, ticks: 1 },
    ]);

    // A horizontally tiled sheet animates across columns.
    let wide = SpriteAnimation::implicit(64, 32).expect("two 32x32 cells animate");
    assert_eq!((wide.row_size(), wide.frame_slots()), (2, 2));
    assert_rect_eq(wide.slot_rect(1).unwrap(), [0.5, 0.0, 1.0, 1.0]);

    // A single-cell image stays static, and so does one that is not a whole
    // number of cells (vanilla substitutes the missing texture).
    assert!(SpriteAnimation::implicit(16, 16).is_none());
    assert!(SpriteAnimation::implicit(32, 32).is_none());
    assert!(SpriteAnimation::implicit(0, 0).is_none());
}

/// The two consumer shapes: a sprite-sheet atlas narrows its rect per tick
/// ([`SpriteAnimation::frame_window`]), a pixel-re-uploading atlas keeps a
/// constant window ([`SpriteAnimation::uploaded_window`]).
#[test]
fn frame_window_and_uploaded_window_select_consumer_cells() {
    // 16x32 sheet packed at u = [0.25, 0.375), v = [0.5, 1.0).
    let tile = AtlasTileRect {
        u0: 0.25,
        v0: 0.5,
        u_scale: 0.125,
        v_scale: 0.5,
        texel_u: 1.0 / 128.0,
        texel_v: 1.0 / 64.0,
    };
    let anim = SpriteAnimation::strip(16, 32, 2, true).unwrap();
    assert_rect_eq(anim.frame_window(&tile, 0).unwrap(), [0.25, 0.5, 0.125, 0.25]);
    assert_rect_eq(anim.frame_window(&tile, 1).unwrap(), [0.25, 0.75, 0.125, 0.25]);
    assert!(anim.frame_window(&tile, 2).is_none());
    // The re-uploading consumer samples the top-left cell whatever plays.
    assert_rect_eq(anim.uploaded_window(&tile), [0.25, 0.5, 0.125, 0.25]);

    // Sheet-space consumers narrow a whole-image rect in place: a 2x2 grid
    // of 32x32 cells over a 128x128 atlas rect.
    let grid = SpriteAnimation::grid(64, 64, 32, 32, 1, false).unwrap();
    assert_eq!(grid.row_size(), 2);
    assert_rect_eq(
        grid.slot_rect_in([0.0, 0.0, 0.5, 0.5], 3).unwrap(),
        [0.25, 0.25, 0.5, 0.5],
    );
    assert!(grid.slot_rect_in([0.0, 0.0, 0.5, 0.5], 4).is_none());
}

/// Frame pixels are re-uploaded per mip level, always into the tile's
/// top-left cell (`dst_*`), always from the playing slot's own cell at that
/// level (`src_*`) — vanilla `SpriteContents.upload`'s `(x >> L, y >> L,
/// w >> L, h >> L)` from the sprite's `byMipLevel[L]`.
#[test]
fn frame_upload_rects_cover_every_mip_level_from_the_slot_cell() {
    let anim = SpriteAnimation::strip(16, 32, 1, false).unwrap();
    assert_eq!(
        anim.frame_upload_rects((32, 48), 0, 3),
        vec![
            FrameUploadRect { level: 0, dst_x: 32, dst_y: 48, src_x: 0, src_y: 0, width: 16, height: 16 },
            FrameUploadRect { level: 1, dst_x: 16, dst_y: 24, src_x: 0, src_y: 0, width: 8, height: 8 },
            FrameUploadRect { level: 2, dst_x: 8, dst_y: 12, src_x: 0, src_y: 0, width: 4, height: 4 },
            FrameUploadRect { level: 3, dst_x: 4, dst_y: 6, src_x: 0, src_y: 0, width: 2, height: 2 },
        ]
    );

    // Slot 1 sits one cell down: only the source moves.
    let rects = anim.frame_upload_rects((32, 48), 1, 3);
    assert_eq!(
        rects
            .iter()
            .map(|rect| (rect.level, rect.dst_x, rect.dst_y, rect.src_x, rect.src_y, rect.width, rect.height))
            .collect::<Vec<_>>(),
        vec![
            (0, 32, 48, 0, 16, 16, 16),
            (1, 16, 24, 0, 8, 8, 8),
            (2, 8, 12, 0, 4, 4, 4),
            (3, 4, 6, 0, 2, 2, 2),
        ]
    );

    // A grid cell also moves in x.
    let grid = SpriteAnimation::grid(64, 16, 16, 16, 1, false).unwrap();
    let rects = grid.frame_upload_rects((8, 8), 3, 1);
    assert_eq!(rects[0].src_x, 48);
    assert_eq!(rects[1].src_x, 24);
    assert_eq!(rects.iter().map(|rect| rect.dst_x).collect::<Vec<_>>(), vec![8, 4]);

    // Out-of-range slots plan nothing, so a stale registration cannot write.
    assert!(anim.frame_upload_rects((32, 48), 2, 3).is_empty());
}

/// Upload scheduling: the key is what the atlas texture currently holds, so
/// a `time = n` frame costs one write and `n - 1` compares (vanilla
/// `Ticker.tickAndUpload`'s `prev != next` check), and an interpolated frame
/// re-uploads as its blend weight moves.
#[test]
fn upload_key_collapses_repeat_ticks_and_tracks_blend() {
    let table = SpriteAnimation::with_frames(
        16,
        32,
        16,
        16,
        vec![
            AnimFrame { index: 0, ticks: 10 },
            AnimFrame { index: 1, ticks: 2 },
        ],
        false,
    )
    .unwrap();
    let keys: Vec<_> = (0..12).map(|tick| table.upload_key_at(tick)).collect();
    assert_eq!(keys[0], (0, 1, 0));
    assert_eq!(keys[9], (0, 1, 0));
    assert_eq!(keys[10], (1, 0, 0));
    assert_eq!(keys[11], (1, 0, 0));
    assert_eq!(table.upload_key_at(12), (0, 1, 0), "loops to the first step");
    let uploads = 1 + keys.windows(2).filter(|pair| pair[0] != pair[1]).count();
    assert_eq!(uploads, 2, "10 ticks of slot 0 collapse to one upload");

    // Interpolated: the key carries the 1/256 weight on the next cell.
    let blend = SpriteAnimation::strip(16, 32, 2, true).unwrap();
    assert_eq!(blend.upload_key_at(0), (0, 1, 0));
    assert_eq!(blend.upload_key_at(1), (0, 1, 128));
    assert_eq!(blend.upload_key_at(2), (1, 0, 0));
    assert_eq!(blend.upload_key_at(3), (1, 0, 128));
    assert_eq!(blend.upload_key_at(4), (0, 1, 0));
}

#[test]
fn blend_frame_pixels_mixes_current_and_next_cells() {
    let cur = [0u8, 100, 255, 200, 10];
    let next = [255u8, 0, 0, 0, 20];
    let mut out = Vec::new();
    blend_frame_pixels(&cur, &next, 0.0, &mut out);
    assert_eq!(out, cur.to_vec(), "weight 0 keeps the current cell");
    blend_frame_pixels(&cur, &next, 1.0, &mut out);
    assert_eq!(out, next.to_vec(), "weight 1 is the next cell");
    blend_frame_pixels(&cur, &next, 0.5, &mut out);
    assert_eq!(out, vec![127, 50, 127, 100, 15]);
    // Out-of-range weights clamp instead of producing garbage.
    blend_frame_pixels(&cur, &next, 4.0, &mut out);
    assert_eq!(out, next.to_vec());
}

/// The pixel half of the re-upload: a sprite's own image is copied out of
/// the atlas at every mip level, and a frame cell addressed by
/// [`FrameUploadRect`] yields exactly that cell's texels.
#[test]
fn extract_sprite_levels_crops_frames_at_every_mip_level() {
    let mut builder = AtlasBuilder::new();
    builder.set_mip_levels(4).unwrap();
    builder.set_padding(0).unwrap();
    let mut strip = Vec::with_capacity(16 * 32 * 4);
    for y in 0..32u32 {
        let px = if y < 16 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        for _ in 0..16 {
            strip.extend_from_slice(&px);
        }
    }
    builder.add("strip", 16, 32, strip).unwrap();
    builder
        .add("static", 16, 16, solid_rgba(16, 16, [9, 9, 9, 255]))
        .unwrap();
    let atlas = builder.build().unwrap();
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();

    let source = extract_sprite_levels(&atlas, &mips, "strip").expect("packed sprite");
    assert_eq!((source.width, source.height), (16, 32));
    assert_eq!(source.levels.len(), mips.len() + 1);
    assert_eq!(
        placement_rect(atlas.placement("strip").unwrap()),
        (source.x, source.y, 16, 32)
    );
    assert!(extract_sprite_levels(&atlas, &mips, "missing").is_none());

    // Slot 0 is the red cell, slot 1 the blue one, at every level.
    let anim = SpriteAnimation::strip(16, 32, 1, false).unwrap();
    for slot in 0..2u32 {
        let rects = anim.frame_upload_rects((source.x, source.y), slot, mips.len() as u32);
        let expected = if slot == 0 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        for rect in &rects {
            let pixels = source.frame_pixels(rect).expect("frame cell fits its level");
            assert_eq!(
                pixels.len(),
                rect.width as usize * rect.height as usize * 4,
                "level {} size",
                rect.level
            );
            if rect.level == 0 {
                assert_eq!(pixels, solid_rgba(16, 16, expected));
            }
        }
    }

    // A window past the end of the chain has no pixels to copy.
    let past = FrameUploadRect {
        level: u32::try_from(source.levels.len()).unwrap(),
        dst_x: 0,
        dst_y: 0,
        src_x: 0,
        src_y: 0,
        width: 1,
        height: 1,
    };
    assert!(source.frame_pixels(&past).is_none());
}

/// Vanilla owns an animated frame's mip content through the sprite, not the
/// atlas: `SpriteContents.byMipLevel` is the chain of the sprite's whole
/// image, and each tick's upload windows that chain at `(0, frameY >> L)`.
/// With a gutter-free, mip-grid-aligned placement the two coincide, so the
/// frame's level-L pixels are vanilla's `pow22` box filter of that frame —
/// the alpha-weighted "keep the colour at 255" mean is not what it writes.
#[test]
fn animated_frame_mip_levels_carry_vanilla_pow22_content() {
    // 16x32 two-slot strip: slot 0 is a half-covered cutout (left half
    // opaque white, right half fully transparent), slot 1 solid blue. One
    // sprite and no padding keeps the origin at (0, 0) on the mip grid.
    let mut strip = Vec::with_capacity(16 * 32 * 4);
    for y in 0..32u32 {
        for x in 0..16u32 {
            let px = match (y < 16, x < 8) {
                (true, true) => [255, 255, 255, 255],
                (true, false) => [0, 0, 0, 0],
                (false, _) => [0, 0, 255, 255],
            };
            strip.extend_from_slice(&px);
        }
    }
    let mut builder = AtlasBuilder::new();
    builder.set_mip_levels(4).unwrap();
    builder.set_padding(0).unwrap();
    builder.add("strip", 16, 32, strip).unwrap();
    let atlas = builder.build().unwrap();
    assert_eq!((atlas.width, atlas.height), (16, 32));
    assert_eq!(
        placement_rect(atlas.placement("strip").unwrap()),
        (0, 0, 16, 32)
    );
    // 16 and 32 both carry four low zero bits, so vanilla's `stitch` clamp
    // keeps the requested depth.
    assert_eq!(atlas.mip_levels, 4);
    assert_eq!(atlas.max_mip_levels(), 4);

    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();
    let source = extract_sprite_levels(&atlas, &mips, "strip").expect("packed sprite");
    let anim = SpriteAnimation::strip(16, 32, 1, false).unwrap();
    let upload = |slot: u32, level: u32| -> Vec<u8> {
        let rects = anim.frame_upload_rects((source.x, source.y), slot, mips.len() as u32);
        let rect = rects
            .iter()
            .find(|rect| rect.level == level)
            .expect("level has an upload rect");
        source
            .frame_pixels(rect)
            .expect("frame cell fits its level")
    };

    // Level 1, slot 0 is 8x8: columns 0..3 sit inside the opaque half, so
    // all four contributors are white; columns 4..7 saw only transparency
    // and stay zero. Coverage only bites where a footprint straddles the
    // boundary.
    let level1 = upload(0, 1);
    assert_eq!(level1.len(), 8 * 8 * 4);
    assert_eq!(&level1[0..4], &[255, 255, 255, 255]);
    assert_eq!(&level1[4 * 4..4 * 4 + 4], &[0, 0, 0, 0]);
    // Level 3, slot 0 is 2x4: one lit column, one empty one.
    let level3 = upload(0, 3);
    assert_eq!(level3.len(), 2 * 2 * 4);
    assert_eq!(&level3[0..4], &[255, 255, 255, 255]);
    assert_eq!(&level3[4..8], &[0, 0, 0, 0]);
    // Level 4 is exactly one texel per frame cell. Slot 0's footprint is two
    // lit leaves of four, and vanilla divides by four regardless: 186, not
    // the retracted alpha-weighted (255, 255, 255, 128). Slot 1 is untouched
    // solid blue because nothing wrote over its cell.
    assert_eq!(upload(0, 4), vec![186, 186, 186, 186]);
    assert_eq!(upload(1, 4), vec![0, 0, 255, 255]);
}

// ---------------------------------------------------------------------------
// Mip-aligned slots + per-sprite atlas chain
// ---------------------------------------------------------------------------

fn buffer_px(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    rgba[i..i + 4].try_into().unwrap()
}

/// Vanilla `Stitcher$Holder`: every sprite's slot is its width and height
/// rounded up to the next `2^mipLevel` multiple (`smallestFittingMinTexel`),
/// and every region origin is a sum of those sizes — so both the origin and
/// the extent of a cell are on the slot grid, which is what keeps a level-`L`
/// window a pure shift of itself.
#[test]
fn mip_cells_are_vanilla_stitcher_slots() {
    let sprites: [(&str, u32, u32); 5] = [
        ("block_16", 16, 16),
        ("wide_32x16", 32, 16),
        ("odd_10x28", 10, 28),
        ("tall_16x40", 16, 40),
        ("tiny_4", 4, 4),
    ];
    for mip_levels in [0u32, 1, 3, 4] {
        let mut builder = AtlasBuilder::new();
        builder.set_mip_levels(mip_levels).unwrap();
        builder.set_padding(2).unwrap();
        for (name, w, h) in sprites {
            builder
                .add(name, w, h, solid_rgba(w, h, [7, 8, 9, 255]))
                .unwrap();
        }
        let atlas = builder.build().unwrap();
        let grid = 1u32 << mip_levels;
        let mut cells = Vec::new();
        for (name, w, h) in sprites {
            let cell = atlas.mip_cell(name).unwrap();
            // `smallestFittingMinTexel(w + 2 * padding, mip_levels)`.
            let expect = |dim: u32| {
                let padded = dim + 4;
                let low = padded % grid;
                (padded / grid + u32::from(low != 0)) * grid
            };
            assert_eq!(
                (cell.width, cell.height),
                (expect(w), expect(h)),
                "{name} at mip {mip_levels}"
            );
            assert_eq!(cell.x % grid, 0, "{name} x off the slot grid");
            assert_eq!(cell.y % grid, 0, "{name} y off the slot grid");
            assert_eq!(cell.width % grid, 0, "{name} width off the slot grid");
            assert_eq!(cell.height % grid, 0, "{name} height off the slot grid");
            // The placement is the cell inset by the padding border.
            let p = atlas.placement(name).unwrap();
            assert_eq!((p.x, p.y), (cell.x + 2, cell.y + 2));
            assert_eq!((p.width, p.height), (w, h));
            cells.push((name, cell));
        }
        // Cells are disjoint: the packer owns them exclusively.
        for (i, (name_a, a)) in cells.iter().enumerate() {
            for (name_b, b) in &cells[i + 1..] {
                assert!(
                    !overlaps(
                        (a.x, a.y, a.width, a.height),
                        (b.x, b.y, b.width, b.height)
                    ),
                    "{name_a} cell {a:?} overlaps {name_b} cell {b:?}"
                );
            }
        }
    }

    // The alignment setting itself is fail-closed and readable back.
    let mut builder = AtlasBuilder::new();
    assert_eq!(builder.mip_levels(), 0);
    builder.set_mip_levels(MAX_MIP_LEVELS).unwrap();
    assert_eq!(builder.mip_levels(), MAX_MIP_LEVELS);
    assert_eq!(
        builder.set_mip_levels(MAX_MIP_LEVELS + 1),
        Err(AtlasError::InvalidMipLevels(MAX_MIP_LEVELS + 1))
    );
}

/// The defect this pins: with the fixed 2-texel gutter and one chain over the
/// whole atlas, a level-3 footprint straddles the gap between two sprites, so
/// the level is an average of both. Red and blue are pure, so any texel that
/// saw both has a non-zero red *and* a non-zero blue channel — no blend maths
/// needed to detect it.
///
/// Two 16x16 sprites with the production 2-texel gutter is the reachable
/// shape of the defect: the old cell is 20 texels, which is not a multiple of
/// the 16-texel slot grid, so the second sprite starts at 22 and its level-3
/// window overlaps the first's. Gutter-free packing cannot misalign at all,
/// because vanilla's `stitch` clamp already limits the depth to the grid the
/// raw dimensions sit on — the gutter is what pushed a cell off it.
///
/// With per-sprite chains composited onto `2^mipLevel`-aligned cells the same
/// atlas (identical dimensions) stays single-sprite at every level, and each
/// sprite's non-zero texels stay inside its own cell rect.
#[test]
fn adjacent_sprites_never_bleed_into_each_other_at_coarse_mips() {
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const MIP_LEVELS: u32 = 4;

    // (label, padding, sprites). Case A is the production shape; case B shows
    // the same defect is the gutter's, not one padding value's — a 1-texel
    // border puts the second sprite at 17 and breaks the grid the same way.
    type Case<'a> = (&'a str, u32, &'a [(&'a str, u32, [u8; 4])]);
    let cases: [Case; 2] = [
        (
            "equal 16x16 with a 2-texel gutter",
            2,
            &[("red", 16, RED), ("blue", 16, BLUE)],
        ),
        (
            "equal 16x16 with a 1-texel gutter",
            1,
            &[("red", 16, RED), ("blue", 16, BLUE)],
        ),
    ];

    for (label, padding, sprites) in cases {
        let mut builder = AtlasBuilder::new();
        builder.set_mip_levels(MIP_LEVELS).unwrap();
        builder.set_padding(padding).unwrap();
        for (name, width, px) in sprites {
            builder
                .add(*name, *width, 16, solid_rgba(*width, 16, *px))
                .unwrap();
        }
        let atlas = builder.build().unwrap();
        let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();
        assert_eq!(mips.len(), MIP_LEVELS as usize, "{label}: chain depth");

        // Level 3 and up is where the 2-texel gutter stops covering the
        // footprint; assert every level anyway, because the composite must
        // never mix two sprites at any depth.
        for mip in &mips {
            for y in 0..mip.height {
                for x in 0..mip.width {
                    let px = buffer_px(&mip.rgba, mip.width, x, y);
                    assert!(
                        !(px[0] > 0 && px[2] > 0),
                        "{label}: level {} texel ({x}, {y}) is {px:?}, a red/blue blend",
                        mip.level
                    );
                }
            }
        }

        // Self-containment: every lit texel of a colour sits inside that
        // sprite's own cell rect at that level.
        for (name, _width, px) in sprites {
            let cell = atlas.mip_cell(name).unwrap();
            let channel = if px[0] > 0 { 0 } else { 2 };
            for mip in &mips {
                let left = cell.x >> mip.level;
                let top = cell.y >> mip.level;
                let right = (cell.x + cell.width) >> mip.level;
                let bottom = (cell.y + cell.height) >> mip.level;
                for y in 0..mip.height {
                    for x in 0..mip.width {
                        if buffer_px(&mip.rgba, mip.width, x, y)[channel] == 0 {
                            continue;
                        }
                        assert!(
                            x >= left && x < right && y >= top && y < bottom,
                            "{label}: {name} texel ({x}, {y}) at level {} escaped \
                             its cell {left}..{right} x {top}..{bottom}",
                            mip.level
                        );
                    }
                }
            }
        }
    }
}

/// The aligned grid must not cost the packer its determinism: same input set
/// in any insertion order, same bytes, same placements, same mip chain.
#[test]
fn mip_aligned_packing_and_chain_are_deterministic() {
    let sprites: [(&str, u32, u32, [u8; 4]); 4] = [
        ("a_16", 16, 16, [1, 2, 3, 255]),
        ("b_32x16", 32, 16, [4, 5, 6, 128]),
        ("c_8", 8, 8, [7, 8, 9, 255]),
        ("d_16x24", 16, 24, [10, 11, 12, 200]),
    ];
    let build = |reversed: bool| {
        let mut builder = AtlasBuilder::new();
        builder.set_mip_levels(4).unwrap();
        builder.set_padding(2).unwrap();
        let order: Vec<_> = if reversed {
            sprites.iter().rev().copied().collect()
        } else {
            sprites.to_vec()
        };
        for (name, w, h, px) in order {
            builder.add(name, w, h, solid_rgba(w, h, px)).unwrap();
        }
        let atlas = builder.build().unwrap();
        let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();
        (atlas, mips)
    };
    let (forward_atlas, forward_mips) = build(false);
    let (reverse_atlas, reverse_mips) = build(true);
    assert_eq!(forward_atlas, reverse_atlas);
    assert_eq!(forward_mips, reverse_mips);
    // Byte-identical rebuilds, not just equal-by-luck.
    let (again_atlas, again_mips) = build(false);
    assert_eq!(forward_atlas.rgba, again_atlas.rgba);
    assert_eq!(forward_mips, again_mips);
    assert_eq!(
        forward_atlas.width * forward_atlas.height,
        again_atlas.width * again_atlas.height
    );
}

/// Vanilla `SpriteLoader.stitch` drops the requested mip level to what the
/// sprite set can honour: `Mth.log2` of `min(smallest sprite edge, min of
/// lowestOneBit over the edges)`. A 10x28 sprite in the set caps the whole
/// atlas at one level, and the atlas reports that instead of handing back a
/// deeper chain.
#[test]
fn mip_depth_clamps_to_the_sprites_shared_lowest_set_bit() {
    let mut builder = AtlasBuilder::new();
    builder.set_mip_levels(4).unwrap();
    builder
        .add("block_16", 16, 16, solid_rgba(16, 16, [1, 1, 1, 255]))
        .unwrap();
    let atlas = builder.clone().build().unwrap();
    assert_eq!((atlas.mip_levels, atlas.max_mip_levels()), (4, 4));

    // `lowestOneBit(10) == 2`, so `log2(2) == 1`.
    builder
        .add("odd_10x28", 10, 28, solid_rgba(10, 28, [2, 2, 2, 255]))
        .unwrap();
    let atlas = builder.build().unwrap();
    assert_eq!(atlas.mip_levels, 4, "alignment stays on the requested grid");
    assert_eq!(atlas.max_mip_levels(), 1);
    assert_eq!(build_mipmaps_vanilla(&atlas, 1).unwrap().len(), 1);
    assert!(matches!(
        build_mipmaps_vanilla(&atlas, 2),
        Err(AtlasError::TooManyMipLevels {
            requested: 2,
            max: 1
        })
    ));
}

/// Capacity guard for the slot grid: a full block-atlas-sized sprite set at
/// the production shape (16x16 sprites, 2-texel gutter, `ATLAS_MIP_LEVELS` 4)
/// still packs inside the default cap and still builds its whole chain.
///
/// It also records the cost. 16 + 2 * 2 = 20 texels only fits a 16-texel slot
/// grid at 32, so each sprite's slot doubles on each axis: the block atlas
/// spends four times the level-0 area it did under the fixed gutter. That is
/// the price of "gutter on every side" plus "every cell on the mip grid";
/// dropping the gutter would return a 16x16 sprite to a 16x16 slot, and is a
/// separate decision because the terrain shader's `fract` tiling reads it.
#[test]
fn full_block_sprite_set_still_packs_within_the_default_cap() {
    const SPRITES: u32 = 1200;
    let mut builder = AtlasBuilder::for_blocks();
    builder.set_mip_levels(4).unwrap();
    builder.set_padding(2).unwrap();
    for index in 0..SPRITES {
        builder
            .add(
                format!("block/sprite_{index:04}"),
                16,
                16,
                solid_rgba(16, 16, [index as u8, 32, 64, 255]),
            )
            .unwrap();
    }
    let atlas = builder.build().unwrap();
    assert!(atlas.width <= DEFAULT_ATLAS_MAX_DIM);
    assert!(atlas.height <= DEFAULT_ATLAS_MAX_DIM);
    assert_eq!(atlas.placements.len(), SPRITES as usize);
    // 20 texels rounded up to the 16-texel grid.
    assert_eq!(atlas.mip_cell("block/sprite_0000").unwrap().width, 32);
    assert_eq!(atlas.max_mip_levels(), 4);
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();
    assert_eq!(mips.len(), 4);
    assert_eq!(
        (mips[0].width, mips[0].height),
        (atlas.width / 2, atlas.height / 2)
    );
}

/// A sprite whose cell cannot fit the atlas limit fails at `add` time, before
/// its payload is copied — the aligned cell, not the raw padded rect, is the
/// thing that has to fit.
#[test]
fn mip_aligned_cells_are_checked_against_the_atlas_limit() {
    // 14 + 2 * 2 = 18 > 16 even before alignment.
    let mut builder = AtlasBuilder::new();
    builder.set_max_dim(16).unwrap();
    builder.set_padding(2).unwrap();
    assert!(matches!(
        builder.add("too_wide", 14, 4, solid_rgba(14, 4, [0; 4])),
        Err(AtlasError::SpriteExceedsAtlas { .. })
    ));

    // 12 + 2 * 2 = 16 fits exactly and rounds to 16 on the slot grid.
    let mut builder = AtlasBuilder::new();
    builder.set_max_dim(16).unwrap();
    builder.set_padding(2).unwrap();
    builder.set_mip_levels(4).unwrap();
    builder
        .add("fits_16", 12, 12, solid_rgba(12, 12, [0; 4]))
        .unwrap();
    assert!(builder.build().is_ok());

    // 13 + 2 * 2 = 17, which rounds up to 32 and cannot fit a 16-texel atlas.
    let mut builder = AtlasBuilder::new();
    builder.set_max_dim(16).unwrap();
    builder.set_padding(2).unwrap();
    builder.set_mip_levels(4).unwrap();
    assert!(matches!(
        builder.add("rounds_past", 13, 12, solid_rgba(13, 12, [0; 4])),
        Err(AtlasError::SpriteExceedsAtlas { .. })
    ));
}

/// A `.mcmeta` document is resolved against the sprite's real geometry, so
/// non-square frames, horizontal grids and bare `{}` sections all become
/// usable tables.
#[test]
fn mcmeta_declares_non_square_and_grid_frame_geometry() {
    // `entity/conduit/wind`: 64x704 with `"height": 32`.
    let wind = animation_from_mcmeta(r#"{"animation":{"frametime":3,"height":32}}"#, 64, 704)
        .unwrap()
        .expect("wind animates");
    assert_eq!((wind.frame_width(), wind.frame_height()), (64, 32));
    assert_eq!(wind.frame_slots(), 22);
    assert_eq!(wind.total_ticks(), 66);

    // `gui/sprites/realm_status/expires_soon`: 10x56 with `"height": 28`.
    let expires = animation_from_mcmeta(r#"{"animation":{"height":28}}"#, 10, 56)
        .unwrap()
        .expect("expires_soon animates");
    assert_eq!((expires.frame_width(), expires.frame_height()), (10, 28));
    assert_eq!(expires.frame_slots(), 2);

    // A declared 16x16 grid over a 64x16 sheet is legal.
    let grid = animation_from_mcmeta(r#"{"animation":{"width":16,"height":16}}"#, 64, 16)
        .unwrap()
        .expect("grid strip animates");
    assert_eq!((grid.row_size(), grid.frame_slots()), (4, 4));
    assert_rect_eq(grid.slot_rect(3).unwrap(), [0.75, 0.0, 1.0, 1.0]);

    // A bare section is the whole-sheet table at 1 tick/frame.
    let bare = animation_from_mcmeta(r#"{"animation":{}}"#, 16, 512)
        .unwrap()
        .expect("bare section animates");
    assert_eq!(bare.frame_slots(), 32);
    assert_eq!(bare.total_ticks(), 32);

    // A `.mcmeta` with no `animation` section is *not* an animation table —
    // the caller falls back to `SpriteAnimation::implicit`.
    assert!(
        animation_from_mcmeta(r#"{"gui":{"scaling":{}}}"#, 16, 32)
            .unwrap()
            .is_none()
    );

    // A declared cell that does not tile the image fails closed; vanilla logs
    // the size mismatch and substitutes the missing texture.
    assert!(animation_from_mcmeta(r#"{"animation":{"width":17}}"#, 16, 16).is_err());
}

/// The bundle fills in the implicit table for every packed multi-cell sheet,
/// and an explicit `.mcmeta` always wins over it.
#[test]
fn compiled_bundle_animates_every_sheet_without_mcmeta() {
    let mut layer = ResourcePackLayer {
        name: "test".to_owned(),
        ..ResourcePackLayer::default()
    };
    layer.sprites.insert(
        "minecraft:painting/graham".to_owned(),
        (16, 32, solid_rgba(16, 32, [1, 2, 3, 255])),
    );
    layer.sprites.insert(
        "minecraft:block/stone".to_owned(),
        (16, 16, solid_rgba(16, 16, [4, 5, 6, 255])),
    );
    layer.animations.insert(
        "minecraft:painting/graham".to_owned(),
        SpriteAnimation::strip(16, 32, 5, false).unwrap(),
    );
    let bundle = CompiledAssetBundle::build(&[layer]).unwrap();
    let graham = bundle
        .animations
        .get("minecraft:painting/graham")
        .expect("explicit table kept");
    assert_eq!(graham.total_ticks(), 10, "explicit .mcmeta wins over implicit");
    assert!(
        !bundle.animations.contains_key("minecraft:block/stone"),
        "single-cell sprites stay static"
    );

    // Drop the explicit table: the same sheet animates implicitly at
    // 1 tick/frame.
    let mut implicit_only = ResourcePackLayer {
        name: "test".to_owned(),
        ..ResourcePackLayer::default()
    };
    implicit_only.sprites.insert(
        "minecraft:painting/graham".to_owned(),
        (16, 32, solid_rgba(16, 32, [1, 2, 3, 255])),
    );
    let bundle = CompiledAssetBundle::build(&[implicit_only]).unwrap();
    let graham = bundle
        .animations
        .get("minecraft:painting/graham")
        .expect("implicit table installed");
    assert_eq!(graham.frame_slots(), 2);
    assert_eq!(graham.total_ticks(), 2);
    assert!(!graham.interpolate());
}

// ---------------------------------------------------------------------------
// Baked-quad UV remapping + biome tint
// ---------------------------------------------------------------------------

fn stone_atlas() -> PackedAtlas {
    let mut builder = AtlasBuilder::new();
    builder
        .add("block/stone", 16, 16, solid_rgba(16, 16, [90, 90, 90, 255]))
        .unwrap();
    builder
        .add("block/dirt", 16, 16, solid_rgba(16, 16, [120, 85, 60, 255]))
        .unwrap();
    builder.build().unwrap()
}

fn full_uv_quad(texture: &str) -> BakedModelQuad {
    BakedModelQuad {
        positions: [[0.0; 3]; 4],
        normal: [0.0, 1.0, 0.0],
        texture: std::sync::Arc::from(texture),
        texture_id: 0,
        uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
        cullface: None,
        tintindex: -1,
        shade: true,
    }
}

#[test]
fn remaps_baked_quad_uvs_into_atlas_sub_rect() {
    let atlas = stone_atlas();
    // Sorted by name: dirt packs first at x=0, stone second at x=16.
    let stone = atlas.placement("block/stone").unwrap();
    assert_eq!((stone.x, stone.y), (16, 0));
    let rect = atlas.uv_rect("block/stone").unwrap();
    assert_rect_eq(rect, [0.5, 0.0, 1.0, 1.0]);

    // The quad uses a namespaced texture id while the sprite is registered
    // by path only — the remapper must fall back to the path part.
    let quad = full_uv_quad("minecraft:block/stone");
    let uvs = remap_baked_quad_uvs(&atlas, &quad).unwrap();
    assert_uv_eq(uvs[0], [rect[0], rect[1]]);
    assert_uv_eq(uvs[1], [rect[2], rect[1]]);
    assert_uv_eq(uvs[2], [rect[2], rect[3]]);
    assert_uv_eq(uvs[3], [rect[0], rect[3]]);

    // Partial UVs (4..12 of 16) map to the matching fraction of the rect.
    let mut partial = quad.clone();
    partial.uv = [[4.0, 4.0], [12.0, 4.0], [12.0, 12.0], [4.0, 12.0]];
    let puv = remap_baked_quad_uvs(&atlas, &partial).unwrap();
    let eu0 = rect[0] + 0.25 * (rect[2] - rect[0]);
    let ev0 = rect[1] + 0.25 * (rect[3] - rect[1]);
    let eu1 = rect[0] + 0.75 * (rect[2] - rect[0]);
    let ev1 = rect[1] + 0.75 * (rect[3] - rect[1]);
    assert_uv_eq(puv[0], [eu0, ev0]);
    assert_uv_eq(puv[2], [eu1, ev1]);

    // Half-texel inset lands strictly inside the sub-rect on every corner.
    let inset = remap_baked_quad_uvs_inset(&atlas, &quad).unwrap();
    for uv in inset {
        assert!(uv[0] > rect[0] && uv[0] < rect[2]);
        assert!(uv[1] > rect[1] && uv[1] < rect[3]);
    }

    // Unknown texture fails closed.
    let missing = full_uv_quad("minecraft:block/missing");
    assert!(matches!(
        remap_baked_quad_uvs(&atlas, &missing),
        Err(AtlasError::TextureNotInAtlas(_))
    ));
}

#[test]
fn biome_tint_multiplies_rgb_and_preserves_alpha() {
    // Identity tint.
    assert_eq!(
        apply_biome_tint([100, 150, 200, 77], [255, 255, 255]),
        [100, 150, 200, 77]
    );
    // channel = round(c * t / 255), alpha untouched.
    assert_eq!(
        apply_biome_tint([200, 100, 50, 33], [128, 64, 255]),
        [100, 25, 50, 33]
    );
    // Black stays black; alpha survives even a zero tint.
    assert_eq!(
        apply_biome_tint([0, 0, 0, 200], [255, 0, 0]),
        [0, 0, 0, 200]
    );
}
