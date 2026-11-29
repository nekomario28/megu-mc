// SPDX-License-Identifier: LGPL-3.0-or-later
use std::collections::BTreeMap;
use std::path::PathBuf;

use megu_client_gpu::item_visuals_3d::{
    build_winit_window_icon, discover_official_builtin_packs, merged_end_credits_lines,
    render_isometric_block_icon_rgba,
    upgrade_item_icon_atlas_with_3d_blocks, SpriteRgba,
};
use megu_client_gpu::vanilla_i18n_data::VanillaTextsAndFonts;
use megu_client_gpu::vanilla_official_extras::{
    BuiltinResourcePack, CreditDiscipline, CreditSection, VanillaOfficialExtras, WindowIconRgba,
};

fn solid_rgba(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width * height {
        out.extend_from_slice(&rgba);
    }
    out
}

fn pixel(image: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
    let index = (y as usize * size as usize + x as usize) * 4;
    image[index..index + 4].try_into().unwrap()
}

#[test]
fn isometric_cube_has_hexagonal_mask_and_directional_face_lighting() {
    let gray = solid_rgba(4, 4, [200, 200, 200, 255]);
    let sprite = SpriteRgba::new(4, 4, &gray);
    let icon = render_isometric_block_icon_rgba(&sprite, &sprite, &sprite, 32, None);

    assert_eq!(icon.len(), 32 * 32 * 4);
    for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31)] {
        assert_eq!(
            pixel(&icon, 32, x, y)[3],
            0,
            "corner {x},{y} must be transparent"
        );
    }
    assert!(pixel(&icon, 32, 16, 16)[3] != 0);
    let opaque = icon
        .iter()
        .skip(3)
        .step_by(4)
        .filter(|alpha| **alpha != 0)
        .count();
    assert!(
        opaque > 600,
        "hexagonal cube silhouette should cover most of the icon"
    );

    assert_eq!(pixel(&icon, 32, 16, 8), [200, 200, 200, 255]);
    assert_eq!(pixel(&icon, 32, 8, 19), [160, 160, 160, 255]);
    assert_eq!(pixel(&icon, 32, 24, 19), [120, 120, 120, 255]);
}

#[test]
fn isometric_cube_applies_grass_top_tint_only_to_top_face() {
    let gray = solid_rgba(4, 4, [200, 200, 200, 255]);
    let sprite = SpriteRgba::new(4, 4, &gray);
    let icon =
        render_isometric_block_icon_rgba(&sprite, &sprite, &sprite, 32, Some([100, 200, 50]));

    assert_eq!(pixel(&icon, 32, 16, 8), [78, 157, 39, 255]);
    assert_eq!(pixel(&icon, 32, 8, 19), [160, 160, 160, 255]);
    assert_eq!(pixel(&icon, 32, 24, 19), [120, 120, 120, 255]);
}

#[test]
fn atlas_upgrade_generates_icons_for_cube_block_entries() {
    let gray = solid_rgba(4, 4, [200, 200, 200, 255]);
    let sprite = SpriteRgba::new(4, 4, &gray);
    let mut blocks = BTreeMap::new();
    blocks.insert(
        "grass_block".to_string(),
        (sprite, sprite, Some([100, 200, 50])),
    );
    blocks.insert("stone".to_string(), (sprite, sprite, None));

    let upgraded = upgrade_item_icon_atlas_with_3d_blocks(&blocks, 16);
    assert_eq!(upgraded.len(), 2);
    assert_eq!(upgraded["grass_block"].len(), 16 * 16 * 4);
    assert_eq!(upgraded["stone"].len(), 16 * 16 * 4);
    assert!(upgraded["grass_block"]
        .iter()
        .skip(3)
        .step_by(4)
        .any(|alpha| *alpha != 0));
}

fn window_icon(size: u32, fill: u8) -> WindowIconRgba {
    WindowIconRgba {
        width: size,
        height: size,
        rgba: solid_rgba(size, size, [fill, fill, fill, 255]),
    }
}

#[test]
fn winit_window_icon_accepts_synthetic_32x32_rgba() {
    let mut extras = VanillaOfficialExtras::default();
    extras.window_icons.push(window_icon(48, 48));
    extras.window_icons.push(window_icon(32, 32));
    extras.window_icons.push(window_icon(128, 128));

    assert!(build_winit_window_icon(&extras).is_some());
}

#[test]
fn official_builtin_pack_discovery_is_canonical_and_complete() {
    let mut extras = VanillaOfficialExtras::default();
    extras.builtin_resource_packs.push(BuiltinResourcePack {
        id: "high_contrast".into(),
        display_name: "High Contrast".into(),
        object_path: PathBuf::from("/assets/objects/hc/hash"),
    });
    extras.builtin_resource_packs.push(BuiltinResourcePack {
        id: "programmer_art".into(),
        display_name: "Programmer Art".into(),
        object_path: PathBuf::from("/assets/objects/pa/hash"),
    });

    let packs = discover_official_builtin_packs(&extras);
    assert_eq!(
        packs,
        vec![
            (
                "programmer_art".to_string(),
                "Programmer Art".to_string(),
                PathBuf::from("/assets/objects/pa/hash")
            ),
            (
                "high_contrast".to_string(),
                "High Contrast".to_string(),
                PathBuf::from("/assets/objects/hc/hash")
            ),
        ]
    );
}

#[test]
fn merged_end_credits_combine_poem_structured_credits_and_postcredits() {
    let texts = VanillaTextsAndFonts {
        end_text: Some("end one\n\nend two\n".into()),
        postcredits_text: Some("\npostcredits\n".into()),
        ..Default::default()
    };
    let mut extras = VanillaOfficialExtras::default();
    extras.credits.push(CreditSection {
        section: "Mojang Studios".into(),
        disciplines: vec![CreditDiscipline {
            name: "Programming".into(),
            credits: vec!["Ada".into()],
        }],
    });

    assert_eq!(
        merged_end_credits_lines(&texts, &extras),
        vec![
            "end one",
            "",
            "end two",
            "",
            "Mojang Studios",
            "Programming",
            "Ada",
            "",
            "postcredits",
        ]
    );
}
