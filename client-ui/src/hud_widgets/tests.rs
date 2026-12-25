// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

/// The default debug header is the vanilla one: the parenthesised slot in
/// `DebugScreenOverlay` belongs to the game version type, so an unbranded
/// client must not print `(Megu)` there.
#[test]
fn default_debug_header_is_unbranded() {
    assert_eq!(version_line("1.21.1", false), "Minecraft 1.21.1");
    let overlay = F3DebugOverlay {
        client_version: Some("1.21.1".into()),
        ..Default::default()
    };
    let left = debug_left_lines(&overlay);
    // The production line follows the same opt-in switch, so compare
    // against it rather than assuming the ambient environment.
    assert_eq!(
        left.first(),
        Some(&version_line("1.21.1", custom_branding_enabled()))
    );
    assert!(
        left[0].ends_with('1'),
        "unbranded header keeps the version tail: {}",
        left[0]
    );
}

/// `MEGU_CUSTOM_BRANDING=1` is what fills the edition slot with Megu, and
/// the version string stays cell-clipped either way.
#[test]
fn branded_debug_header_names_megu_in_the_edition_slot() {
    assert_eq!(version_line("1.21.1", true), "Minecraft 1.21.1 (Megu)");
    let long = version_line(&"9".repeat(40), true);
    assert!(long.starts_with("Minecraft 9999"));
    assert!(long.ends_with(" (Megu)"), "{long}");
    // `Minecraft ` (10 cells) + a 16-cell clipped version + ` (Megu)`.
    assert!(crate::draw::text_cells(&long) <= 10 + 16 + 7);
}

/// Vanilla `DebugScreenOverlay` (1.21.1, `fiu`): every non-empty line is
/// backed by `0x90505050` at `(x - 1, y - 1, width + 2, 9)` and painted in
/// `0xE0E0E0` through `drawString(..., false)` — the plate first, then
/// unshadowed text.
#[test]
fn f3_lines_paint_the_vanilla_plate_before_unshadowed_text() {
    let snapshot = HudSnapshot {
        debug: F3DebugOverlay {
            enabled: true,
            client_version: Some("1.21.1".into()),
            fps: Some(144.0),
            position: Some([-36.277, 75.027_84, -12.345]),
            display: Some((1280, 720)),
            backend: Some("vulkan".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = UiDrawList::new();
    HudWidgetsRenderer::with_gui_scale(1).render(&snapshot, 854, 480, &mut out);
    let mut plates = 0usize;
    for (index, command) in out.commands.iter().enumerate() {
        let crate::draw::UiCommand::FillRect { rect, color } = command else {
            continue;
        };
        if *color != DEBUG_BACK {
            continue;
        }
        plates += 1;
        let Some(crate::draw::UiCommand::Text {
            x,
            y,
            color,
            text,
            shadow,
            ..
        }) = out.commands.get(index + 1)
        else {
            panic!("the plate at {rect:?} is not followed by its line");
        };
        assert_eq!(*color, DEBUG_TEXT, "F3 text is Vanilla 0xE0E0E0");
        assert!(!*shadow, "Vanilla draws F3 text without a drop shadow");
        assert_eq!(rect.x, *x - 1, "the plate starts one px left of the glyphs");
        assert_eq!(rect.y, *y - 1, "the plate starts one px above the glyphs");
        assert_eq!(rect.h, DEBUG_ROW_H as u32, "the plate is one line pitch");
        assert_eq!(
            rect.w as i32,
            crate::draw::text_width(text, 1) as i32 + 2,
            "the plate is the line's measured width plus two px"
        );
    }
    let drawn = out
        .commands
        .iter()
        .filter(|command| matches!(command, crate::draw::UiCommand::Text { .. }))
        .count();
    assert!(plates > 1, "no F3 plates in the frame");
    assert_eq!(plates, drawn, "every F3 line carries exactly one plate");
    // Left lines start on Vanilla's `x = 2`, the header among them.
    assert!(out.commands.iter().any(|command| matches!(
        command,
        crate::draw::UiCommand::Text { x, text, .. }
            if *x == DEBUG_EDGE && text.starts_with("Minecraft ")
    )));
}

/// Vanilla right-aligns each right-column line on its own width
/// (`x = guiWidth - 2 - lineWidth`): the plates share a right edge, not a
/// left one.
#[test]
fn f3_right_column_right_aligns_each_line_to_the_vanilla_edge() {
    let snapshot = HudSnapshot {
        debug: F3DebugOverlay {
            enabled: true,
            display: Some((1280, 720)),
            backend: Some("vulkan".into()),
            gpu: Some("AMD Radeon RX 7800 XT".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = UiDrawList::new();
    HudWidgetsRenderer::with_gui_scale(1).render(&snapshot, 854, 480, &mut out);
    let mut starts: Vec<i32> = Vec::new();
    for command in &out.commands {
        let crate::draw::UiCommand::Text { x, text, .. } = command else {
            continue;
        };
        if !(text.starts_with("GPU:") || text.starts_with("Display:")) {
            continue;
        }
        assert_eq!(
            *x + crate::draw::text_width(text, 1) as i32,
            854 - DEBUG_EDGE,
            "each right line ends on guiWidth - 2: {text}"
        );
        starts.push(*x);
    }
    assert_eq!(starts.len(), 2, "both right-column lines render");
    assert_ne!(starts[0], starts[1], "the right plates form a ragged left edge");
}

/// The overlay budgets lines in measured pixels, not in 8 px cells: an
/// over-long line is cut at a glyph boundary with no `...` ellipsis, and
/// the two columns still never touch.
#[test]
fn f3_lines_clip_by_pixel_width_without_an_ellipsis() {
    // The dispatcher stats ride the C line verbatim, so this is the one
    // input that reaches the overlay without an upstream cell clip.
    let stats = format!("pC: {}", "0".repeat(80));
    let snapshot = HudSnapshot {
        debug: F3DebugOverlay {
            enabled: true,
            client_version: Some("1.21.1".into()),
            visible_sections: Some(40),
            total_sections: Some(50),
            section_smart_cull: Some(true),
            section_dispatch_stats: Some(stats.clone()),
            render_distance: Some(12),
            gpu: Some("AMD Radeon RX 7800 XT".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = UiDrawList::new();
    let report = HudWidgetsRenderer::with_gui_scale(1).render(&snapshot, 320, 240, &mut out);
    assert!(
        report.is_disjoint(),
        "the F3 columns overlap: {:?}",
        report.overlaps()
    );
    let full_c_line = "C: 40/50 (s)D: 12, ".len() + stats.len();
    let mut clipped = false;
    for command in &out.commands {
        let crate::draw::UiCommand::Text { text, .. } = command else {
            continue;
        };
        assert!(
            !text.contains("..."),
            "F3 clipping must not fabricate an ellipsis: {text}"
        );
        if text.starts_with("C:") {
            assert!(
                text.len() < full_c_line,
                "a 100-character C line fit a 320 px viewport: {text}"
            );
            clipped = true;
        }
    }
    assert!(clipped, "no C line rendered");
}

#[test]
fn expanded_vanilla_f3_lines_include_server_light_biome_and_right_target_properties() {
    let overlay = F3DebugOverlay {
        enabled: true,
        client_version: Some("1.21.1".into()),
        fps: Some(320.0),
        frame_ms: Some(3.1),
        fps_limit_label: Some("T: inf fancy-clouds B: 2".into()),
        server_info: Some("Integrated server @ 20.0 TPS".into()),
        particle_count: Some(14),
        entity_count: Some(9),
        simulation_distance: Some(12),
        sky_light: Some(15),
        block_light: Some(4),
        biome: Some("minecraft:plains".into()),
        local_difficulty: Some("Normal (Day 3)".into()),
        sounds_info: Some("2/247".into()),
        cpu_info: Some("16x CPU (22%)".into()),
        memory_used_mb: Some(512),
        memory_total_mb: Some(8192),
        target_block: Some((10, 64, -5, "minecraft:grass_block[snowy=false]".into())),
        ..Default::default()
    };
    let left = debug_left_lines(&overlay);
    let right = debug_right_lines(&overlay);
    assert!(left.iter().any(|l| l.contains("T: inf")));
    assert!(left.iter().any(|l| l.starts_with("Integrated server @")));
    assert!(left.iter().any(|l| l == "P: 14"));
    assert!(left.iter().any(|l| l.starts_with("Client Light: 15 (15 sky, 4 block)")));
    assert!(left.iter().any(|l| l == "Biome: minecraft:plains"));
    assert!(left.iter().any(|l| l == "Local Difficulty: Normal (Day 3)"));
    assert!(left.iter().any(|l| l == "Sounds: 2/247"));
    assert!(right.iter().any(|l| l.starts_with("CPU: 16x CPU")));
    assert!(right.iter().any(|l| l == "Targeted Block: 10, 64, -5"));
    assert!(right.iter().any(|l| l == "minecraft:grass_block"));
    assert!(right.iter().any(|l| l == "snowy: false"));
}

/// Every `1 x height` text fill in `list` (the chat caret is the only one
/// the widget pack emits at `height = 6`).
fn caret_rect(list: &UiDrawList) -> Option<UiRect> {
    list.commands.iter().find_map(|command| match command {
        crate::draw::UiCommand::FillRect { rect, .. } if rect.w == 1 && rect.h == 6 => {
            Some(*rect)
        }
        _ => None,
    })
}

/// The chat input's own text run — emitted at `box_x + 3` (`EDGE + 3`) and
/// scale 1, the only text the empty default snapshot produces.
fn painted_chat_input(list: &UiDrawList) -> Option<String> {
    list.commands.iter().find_map(|command| match command {
        crate::draw::UiCommand::Text { x, text, .. } if *x == 4 + 3 => Some(text.clone()),
        _ => None,
    })
}

/// The caret sits on the *pen*. A `cursor * 8` cell guess put it eight
/// pixels past every half-width start, so Japanese input found the caret
/// two thirds of the way into the glyph it had already passed.
#[test]
fn chat_input_caret_tracks_the_measured_pen() {
    let snapshot = HudSnapshot {
        chat: ChatInputOverlay {
            open: true,
            text: "あ".into(),
            cursor: 1,
            ..ChatInputOverlay::default()
        },
        ..HudSnapshot::default()
    };
    let mut out = UiDrawList::new();
    HudWidgetsRenderer::new().render(&snapshot, 320, 240, &mut out);
    let caret = caret_rect(&out).expect("open chat must paint a caret");
    // Box at x = EDGE = 4, text inset 3, plus the glyph's 12 px advance.
    assert_eq!(
        caret.x,
        4 + 3 + crate::draw::glyph_advance('あ') as i32,
        "caret must advance by the full-width pen, not an 8 px cell"
    );
}

/// A draft wider than the box scrolls around the caret instead of showing
/// a prefix with the caret pinned to the right border: the tail the player
/// just typed must stay visible.
#[test]
fn chat_input_scrolls_to_keep_the_caret_tail_visible() {
    let draft = "あいうえおかきくけこさしすせそたちつてと";
    let snapshot = HudSnapshot {
        chat: ChatInputOverlay {
            open: true,
            text: draft.into(),
            cursor: draft.chars().count(),
            ..ChatInputOverlay::default()
        },
        ..HudSnapshot::default()
    };
    let mut out = UiDrawList::new();
    HudWidgetsRenderer::new().render(&snapshot, 320, 240, &mut out);
    let painted = painted_chat_input(&out).expect("chat input text");
    assert!(
        painted.ends_with('と'),
        "the caret tail must stay visible: {painted:?}"
    );
    assert!(
        !painted.starts_with('あ'),
        "an over-wide draft must scroll, not just clip: {painted:?}"
    );
    let caret = caret_rect(&out).expect("caret");
    // The box is `4..65`, so the caret never leaves it.
    assert!(
        caret.x >= 4 && caret.x <= 63,
        "caret escaped the input box: {caret:?}"
    );
}

/// The scoreboard sizes itself from its own measured content. A
/// `chars().count()` title width charged one cell per full-width glyph
/// while the clip budget charged two, so a Japanese objective name lost
/// half its characters inside a panel it could have filled.
#[test]
fn scoreboard_title_is_sized_for_full_width_glyphs() {
    let title = "討伐スコアボード";
    let snapshot = HudSnapshot {
        scoreboard: ScoreboardSidebar {
            title: Some(title.into()),
            entries: Vec::new(),
        },
        ..HudSnapshot::default()
    };
    let mut out = UiDrawList::new();
    HudWidgetsRenderer::new().render(&snapshot, 320, 240, &mut out);
    let painted = out
        .commands
        .iter()
        .find_map(|command| match command {
            crate::draw::UiCommand::Text { text, .. } if text.starts_with('討') => {
                Some(text.clone())
            }
            _ => None,
        })
        .expect("scoreboard title");
    assert_eq!(painted, title, "full-width title must not lose characters");
}
