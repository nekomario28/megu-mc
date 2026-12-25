// SPDX-License-Identifier: LGPL-3.0-or-later
//! Title, singleplayer and multiplayer screen regressions.

use crate::state::{
    create_form_top, Screen, UiLang, UiState, WidgetId, CREATE_BLOCK_H,
};
use crate::draw::{UiColor, UiRect, palette as pal, UiCommand};
use super::*;
use crate::layout::menu_worlds::{MenuListLayout, WORLD_ROW_W};

#[test]
fn world_rows_match_vanilla_1211_list_geometry() {
    // WorldSelectionList: 270-px rows on a 36-px pitch, centered with
    // the 2-px getRowLeft offset, 4 px below the list top.
    let list = MenuListLayout::new(640, 48, 208, WORLD_ROW_W);
    assert_eq!(list.visible(), 4);
    assert_eq!(list.row_rect(0), UiRect::new(187, 52, 270, 36));
    assert_eq!(list.row_rect(3), UiRect::new(187, 160, 270, 36));
    // Narrow viewports keep an 8-px gutter instead of overflowing.
    let narrow = MenuListLayout::new(200, 48, 208, WORLD_ROW_W);
    assert_eq!(narrow.row_w, 184);
    assert_eq!(narrow.row_rect(0), UiRect::new(10, 52, 184, 36));
}

#[test]
fn singleplayer_renders_vanilla_1211_world_select() {
    let mut ui = UiState::default();
    // Pin scale 2 so 1280×720 is a 640×360 logical viewport.
    ui.ui_scale = 2;
    ui.screen = Screen::Singleplayer;
    ui.singleplayer.worlds = vec!["Alpha".into(), "Beta".into()];
    let (draw, regions) = layout_screen(&ui, 1280, 720);
    let rect = |id: WidgetId| {
        regions
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("missing {id:?}"))
            .rect
    };
    // Vanilla title row: centered at y = 8 in the regular font.
    assert!(draw.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, y, .. } if text == "Select World" && *y == 16
    )));
    // `selectWorld.search`: the 200×20 box at `(w/2 - 100, 22)`.
    assert_eq!(
        rect(WidgetId::SingleplayerSearchField),
        UiRect::new(440, 44, 400, 40)
    );
    // Vanilla list rows: 270×36, first top at 48 + 4.
    assert_eq!(
        rect(WidgetId::SingleplayerWorld(0)),
        UiRect::new(374, 104, 540, 72)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerWorld(1)),
        UiRect::new(374, 176, 540, 72)
    );
    // No highlighted world yet, so vanilla disables the four selection
    // actions — and the create form is *not* on this screen any more.
    for id in [
        WidgetId::SingleplayerPlay,
        WidgetId::SingleplayerEdit,
        WidgetId::SingleplayerDelete,
        WidgetId::SingleplayerRecreate,
        WidgetId::SingleplayerNameField,
        WidgetId::SingleplayerSeedField,
        WidgetId::SingleplayerGameMode,
        WidgetId::SingleplayerWorldType,
    ] {
        assert!(
            !regions.iter().any(|r| r.id == id),
            "{id:?} must not be live on SelectWorldScreen"
        );
    }
    // `Create New World` (150) sits at `w/2 + 4` on the first footer row and
    // `Cancel` (72) closes the second at `w/2 + 82`.
    assert_eq!(
        rect(WidgetId::SingleplayerOpenCreate),
        UiRect::new(648, 616, 300, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerBack),
        UiRect::new(804, 664, 144, 40)
    );

    // Highlighting a world lights up the selection actions on the same rows.
    ui.singleplayer.selected = Some(0);
    let (_draw, regions) = layout_screen(&ui, 1280, 720);
    let rect = |id: WidgetId| {
        regions
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("missing {id:?}"))
            .rect
    };
    assert_eq!(
        rect(WidgetId::SingleplayerPlay),
        UiRect::new(332, 616, 300, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerEdit),
        UiRect::new(332, 664, 144, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerDelete),
        UiRect::new(488, 664, 144, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerRecreate),
        UiRect::new(648, 664, 144, 40)
    );
    // The custom caption is gone; the vanilla labels are back.
    let texts: Vec<&str> = draw
        .commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(!texts.iter().any(|t| t.contains("Create & Play")));
    assert!(texts.contains(&"Create New World"));
    assert!(texts.contains(&"Cancel"));
}

#[test]
fn create_world_form_matches_the_vanilla_screen() {
    let mut ui = UiState::default();
    ui.ui_scale = 2;
    ui.screen = Screen::CreateWorld;
    let (draw, regions) = layout_screen(&ui, 1280, 720);
    let rect = |id: WidgetId| {
        regions
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("missing {id:?}"))
            .rect
    };
    // `CreateWorldScreen`'s form column: 208-px edit boxes and 210-px cycle
    // buttons, centered, starting at `create_form_top(360)` = 69.
    assert_eq!(create_form_top(360), 69);
    assert_eq!(
        rect(WidgetId::SingleplayerNameField),
        UiRect::new(432, 158, 416, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerGameMode),
        UiRect::new(430, 206, 420, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerDifficulty),
        UiRect::new(430, 254, 420, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerSeedField),
        UiRect::new(432, 322, 416, 40)
    );
    // The World tab's rows share the same column width.
    assert_eq!(
        rect(WidgetId::SingleplayerWorldType),
        UiRect::new(430, 370, 420, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerGenerateStructures),
        UiRect::new(430, 418, 420, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerBonusChest),
        UiRect::new(430, 466, 420, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerAllowCommands),
        UiRect::new(430, 514, 420, 40)
    );
    // Every create control stays inside the block `create_form_top` and
    // `CREATE_BLOCK_H` describe — the box the wheel clamp measures too.
    let block_top = create_form_top(360);
    for id in [
        WidgetId::SingleplayerNameField,
        WidgetId::SingleplayerGameMode,
        WidgetId::SingleplayerSeedField,
        WidgetId::SingleplayerDifficulty,
        WidgetId::SingleplayerWorldType,
        WidgetId::SingleplayerGenerateStructures,
        WidgetId::SingleplayerBonusChest,
        WidgetId::SingleplayerAllowCommands,
    ] {
        let r = rect(id);
        let (top, bottom) = (r.y / 2, (r.y + r.h as i32) / 2);
        assert!(
            top >= block_top && bottom <= block_top + CREATE_BLOCK_H,
            "{id:?} ({top}..{bottom}) escapes the {CREATE_BLOCK_H}px create block at {block_top}"
        );
    }
    // Vanilla's 33-px footer: the create/cancel pair on one 20-px row.
    assert_eq!(
        rect(WidgetId::SingleplayerCreate),
        UiRect::new(332, 666, 300, 40)
    );
    assert_eq!(
        rect(WidgetId::SingleplayerBack),
        UiRect::new(648, 666, 300, 40)
    );
    // The header band carries the screen title, and nothing of the world list
    // leaks onto this surface.
    let texts: Vec<&str> = draw
        .commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&"Create New World"));
    assert!(texts.contains(&"Game Mode: Survival"));
    assert!(texts.contains(&"Difficulty: Normal"));
    assert!(texts.contains(&"World Type: Default"));
    assert!(!regions
        .iter()
        .any(|r| matches!(r.id, WidgetId::SingleplayerWorld(_))));

    ui.singleplayer.game_mode = crate::state::SingleplayerGameMode::Hardcore;
    let (_draw, hardcore) = layout_screen(&ui, 1280, 720);
    assert!(
        !hardcore
            .iter()
            .any(|r| r.id == WidgetId::SingleplayerAllowCommands),
        "Hardcore must lock the Allow Commands row"
    );
}

#[test]
fn player_facing_screens_carry_no_dev_jargon() {
    // Internal codenames, license spdx, and dev-notes phrasing that
    // must never reach a player-facing string.
    const JARGON: &[&str] = &[
        "Protocol 767",
        "zero-dep",
        "client-ui",
        "Zsh command",
        "GPL-3.0-or-later",
        "AGPL-3.0-or-later",
        "clean-room",
        "(opt-in)",
    ];
    // Token check: jargon must not appear as a standalone token, but
    // LGPL-3.0-or-later (the real license) contains no bare GPL/AGPL.
    fn has_token(text: &str, needle: &str) -> bool {
        text.match_indices(needle).any(|(i, _)| {
            text[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '-')
        })
    }
    for lang in [UiLang::En, UiLang::Ja] {
        let mut screens = menu_screens();
        // `CreateWorldScreen` is its own surface; the shared fixture list in
        // `tests/mod.rs` predates it, so add it here.
        screens.push(("CreateWorld".to_string(), Screen::CreateWorld));
        for (name, screen) in screens {
            for (w, h) in [(1280u32, 720u32), (640u32, 360u32)] {
                let ui = menu_state(lang, screen);
                for text in rendered_texts(&ui, w, h) {
                    for jargon in JARGON {
                        assert!(
                            !has_token(&text, jargon),
                            "{name} ({lang:?} {w}x{h}) renders dev jargon \
                             {jargon:?} in {text:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn advancements_screen_renders_five_tabs_connectors_frames_and_tooltip() {
    use crate::state::{AdvancementFrame, AdvancementNode, AdvancementTab};

    let mut ui = menu_state(UiLang::En, Screen::Advancements);
    ui.advancements.sync(
        vec![
            AdvancementNode {
                key: "minecraft:story/root".into(),
                parent_id: None,
                tab: AdvancementTab::Story,
                title: "Minecraft".into(),
                description: "The heart and story of the game".into(),
                frame: AdvancementFrame::Task,
                hidden: false,
                x: 0.0,
                y: 0.0,
                done: 1,
                criteria_total: 1,
                icon_item_id: Some("minecraft:grass_block".into()),
                background: Some(
                    "minecraft:textures/gui/advancements/backgrounds/stone.png".into(),
                ),
            },
            AdvancementNode {
                key: "minecraft:story/mine_stone".into(),
                parent_id: Some("minecraft:story/root".into()),
                tab: AdvancementTab::Story,
                title: "Stone Age".into(),
                description: "Mine stone with your new pickaxe".into(),
                frame: AdvancementFrame::Goal,
                hidden: false,
                x: 1.0,
                y: 0.0,
                done: 0,
                criteria_total: 1,
                icon_item_id: Some("minecraft:wooden_pickaxe".into()),
                background: None,
            },
            AdvancementNode {
                key: "minecraft:story/cure_zombie_villager".into(),
                parent_id: Some("minecraft:story/mine_stone".into()),
                tab: AdvancementTab::Story,
                title: "Zombie Doctor".into(),
                description: "Weaken and then cure a Zombie Villager".into(),
                frame: AdvancementFrame::Challenge,
                hidden: false,
                x: 2.0,
                y: 1.0,
                done: 0,
                criteria_total: 1,
                icon_item_id: Some("minecraft:wooden_pickaxe".into()),
                background: None,
            },
        ],
        Some(AdvancementTab::Story),
    );
    ui.advancements.selected_node = Some(1);

    let (draw, regions) = layout_screen(&ui, 1280, 720);
    for tab in AdvancementTab::ALL {
        assert!(
            regions.iter().any(|r| r.id == WidgetId::AdvancementTab(tab)),
            "missing tab selector for {tab:?}"
        );
    }
    assert!(regions.iter().any(|r| r.id == WidgetId::AdvancementsDone));
    assert_eq!(
        regions
            .iter()
            .filter(|r| matches!(r.id, WidgetId::AdvancementNode(_)))
            .count(),
        3
    );
    // Vanilla chrome: the 252x140 window panel, scaled by the GUI scale this
    // frame paints at (the sprite-less fallback at this resolution).
    let scale = ui.effective_scale(720).max(1);
    assert!(
        draw.commands.iter().any(|c| matches!(
            c,
            UiCommand::FillRect { rect, color }
                if *color == pal::PANEL && rect.w == 252 * scale && rect.h == 140 * scale
        )),
        "missing the 252x140 AdvancementsScreen window at scale {scale}"
    );
    // The tree's parent link draws vanilla's 3px black outline pass.
    assert!(draw.commands.iter().any(|c| matches!(
        c,
        UiCommand::FillRect { rect, color }
            if *color == pal::PANEL_BORDER && rect.h == 3 * scale && rect.w > 2 * scale
    )));
    assert!(draw.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, .. } if text.contains("Stone Age") && text.contains("Goal")
    )));
}

#[test]
fn statistics_screen_paints_vanilla_tabs_rows_and_done() {
    use crate::state::{StatisticRow, StatisticsTab};

    let mut ui = menu_state(UiLang::En, Screen::Statistics);
    ui.statistics.sync(vec![
        StatisticRow {
            stat_type_key: String::new(),
            label_key: "stat.minecraft.deaths".into(),
            label: "Number of Deaths".into(),
            tab: StatisticsTab::General,
            value: 12_345,
        },
        StatisticRow {
            stat_type_key: "stat_type.minecraft.mined".into(),
            label_key: "block.minecraft.stone".into(),
            label: "Stone".into(),
            tab: StatisticsTab::Items,
            value: 3,
        },
        StatisticRow {
            stat_type_key: "stat_type.minecraft.killed".into(),
            label_key: "entity.minecraft.zombie".into(),
            label: "Zombie".into(),
            tab: StatisticsTab::Mobs,
            value: 4,
        },
    ]);

    let (draw, regions) = layout_screen(&ui, 1280, 720);
    for tab in StatisticsTab::ALL {
        assert!(
            regions.iter().any(|r| r.id == WidgetId::StatisticsTab(tab)),
            "missing {tab:?} footer tab"
        );
    }
    assert!(regions.iter().any(|r| r.id == WidgetId::StatisticsDone));
    // The list background is vanilla's `rgba(0,0,0,112)` box.
    assert!(draw.commands.iter().any(|c| matches!(
        c,
        UiCommand::FillRect { color, .. } if *color == UiColor::rgba(0, 0, 0, 112)
    )));
    // General is the default tab: its label paints left and its value right
    // with vanilla's grouped-thousands format.
    assert!(draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("Number of Deaths"))));
    assert!(draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("12,345"))));

    // Switching tabs swaps the list contents.
    ui.statistics.set_tab(StatisticsTab::Mobs);
    let (draw, _) = layout_screen(&ui, 1280, 720);
    assert!(draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("Zombie"))));
    assert!(!draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("Number of Deaths"))));
}
