// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 option rows and their sliders.

use super::*;

#[test]
fn attack_indicator_decodes_steps_and_selects_one_gauge() {
    // `ffx` ids: OFF=0, CROSSHAIR=1 (vanilla `fgs.<init>` default),
    // HOTBAR=2.
    assert_eq!(AttackIndicator::from_id(0), AttackIndicator::Off);
    assert_eq!(AttackIndicator::from_id(1), AttackIndicator::Crosshair);
    assert_eq!(AttackIndicator::from_id(2), AttackIndicator::Hotbar);
    // Out-of-range ids fail closed to the vanilla default.
    assert_eq!(AttackIndicator::from_id(9), AttackIndicator::Crosshair);
    assert_eq!(AttackIndicator::default(), AttackIndicator::Crosshair);

    // Exactly one mode owns each gauge, and OFF owns neither.
    assert!(!AttackIndicator::Off.draws_crosshair_plate());
    assert!(!AttackIndicator::Off.draws_hotbar_gauge());
    assert!(AttackIndicator::Crosshair.draws_crosshair_plate());
    assert!(!AttackIndicator::Crosshair.draws_hotbar_gauge());
    assert!(AttackIndicator::Hotbar.draws_hotbar_gauge());
    assert!(!AttackIndicator::Hotbar.draws_crosshair_plate());

    // `CycleButton` wrap: Crosshair -> Hotbar -> Off -> Crosshair.
    let mut kind = AttackIndicator::Crosshair;
    let mut seen = Vec::new();
    for _ in 0..4 {
        kind = kind.step(1);
        seen.push(kind);
    }
    assert_eq!(
        seen,
        vec![
            AttackIndicator::Hotbar,
            AttackIndicator::Off,
            AttackIndicator::Crosshair,
            AttackIndicator::Hotbar
        ]
    );
    assert_eq!(AttackIndicator::Off.step(-1), AttackIndicator::Hotbar);
}

#[test]
fn ten_sound_buses_persist_and_scale_independently() {
    // `avq` ordinal order is the wire/category-table order.
    let expected: Vec<usize> = (0..10).collect();
    assert_eq!(
        SoundBus::ALL.iter().map(|b| b.id()).collect::<Vec<_>>(),
        expected
    );

    let mut audio = AudioSettings::default();
    // Vanilla ships every bus at 100 % — master and music included.
    for bus in SoundBus::ALL {
        assert_eq!(audio.bus_percent(bus), 100, "{bus:?}");
    }
    assert!(
        !audio.directional_audio,
        "vanilla defaults directionalAudio off"
    );

    // Each slider moves only its own bus and its own gain slot.
    for bus in SoundBus::ALL {
        let mut one = AudioSettings::default();
        one.set_bus_percent(bus, 0);
        let (master, categories) = one.category_gains();
        let id = bus.id();
        if bus == SoundBus::Master {
            assert_eq!(master, 0.0);
            for other in SoundBus::ALL.into_iter().filter(|b| *b != SoundBus::Master) {
                assert_eq!(
                    categories[other.id()],
                    AudioSettings::default().category_gains().1[other.id()],
                    "{other:?} must not follow master"
                );
            }
        } else {
            assert_eq!(master, AudioSettings::default().category_gains().0);
            assert_eq!(categories[id], 0.0, "{bus:?}");
            for other in SoundBus::ALL
                .into_iter()
                .filter(|b| *b != bus && *b != SoundBus::Master)
            {
                assert_eq!(
                    categories[other.id()],
                    AudioSettings::default().category_gains().1[other.id()],
                    "{other:?} must not follow {bus:?}"
                );
            }
        }
    }

    // out-of-range writes clamp instead of wrapping.
    audio.set_bus_percent(SoundBus::Voice, 250);
    assert_eq!(audio.voice, 100);
}

#[test]
fn vanilla_step_helpers_clamp_and_reject_no_ops() {
    let mut int = 12;
    assert!(vanilla_int_step(&mut int, 1, 5, 32));
    assert_eq!(int, 13);
    int = 32;
    assert!(!vanilla_int_step(&mut int, 1, 5, 32));
    assert_eq!(int, 32);

    let mut frac = 0.5;
    assert!(vanilla_f64_step(&mut frac, 1, 0.5, 5.0, 0.25));
    assert_eq!(frac, 0.75);
    frac = 5.0;
    assert!(!vanilla_f64_step(&mut frac, 1, 0.5, 5.0, 0.25));
    assert_eq!(frac, 5.0);

    let mut kind = 2;
    assert!(vanilla_enum_step(&mut kind, 1, 2));
    assert_eq!(kind, 0, "enum cycles wrap");
}

#[test]
fn chat_delay_drain_is_fail_open_without_a_host_clock() {
    let mut session = ChatSession::default();
    session.push_chat_line("<a> one", ChatTrustBadge::Secure);
    session.push_chat_line("<b> two", ChatTrustBadge::Secure);
    // No host clock and no delay: both entries are released.
    assert_eq!(session.released_chat_entries(0.0), 2);
    assert_eq!(session.released_chat_entries(2.0), 2);

    // With a clock, a 1 s (20 tick) delay holds the queued burst.
    let mut session = ChatSession::default();
    session.advance_display_clock(1);
    session.push_chat_line("<a> one", ChatTrustBadge::Secure);
    session.push_chat_line("<b> two", ChatTrustBadge::Secure);
    assert_eq!(session.released_chat_entries(1.0), 0);
    session.advance_display_clock(20);
    assert_eq!(session.released_chat_entries(1.0), 2);
}

#[test]
fn options_txt_persists_and_restores_lang_locale() {
    let settings = UiSettings {
        locale: BuiltinLocale::JaJp,
        language: LanguageSetting::Japanese,
        ..UiSettings::default()
    };
    let merged = settings.merge_options_txt("fov:0.0\n");
    assert!(merged.contains("lang:ja_jp"), "{merged}");

    let mut restored = UiSettings::default();
    assert!(restored.apply_options_txt(&merged));
    assert_eq!(restored.locale, BuiltinLocale::JaJp);
    assert_eq!(restored.language, LanguageSetting::Japanese);
}

#[test]
fn singleplayer_edit_and_delete_require_selection_and_confirmation() {
    let mut ui = UiState {
        screen: Screen::Singleplayer,
        ..UiState::default()
    };
    ui.singleplayer.worlds = vec!["Alpha".into(), "Beta".into()];
    ui.render(1280, 720);

    // First click selects Alpha; second click launches it.
    let r0 = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::SingleplayerWorld(0))
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: r0.x + 2,
        y: r0.y + 2,
    });
    assert!(acts.is_empty());
    assert_eq!(ui.singleplayer.selected, Some(0));

    // Re-render now that Alpha is selected so Vanilla's selection-gated Edit button activates.
    ui.render(1280, 720);

    // Edit World flow -> RenameWorld action.
    let edit_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::SingleplayerEdit)
        .unwrap()
        .rect;
    ui.handle_input(UiInputEvent::Click {
        x: edit_r.x + 2,
        y: edit_r.y + 2,
    });
    assert_eq!(ui.singleplayer.sub_view, SingleplayerSubView::EditWorld(0));
    ui.singleplayer.edit_name_text = "Alpha Renamed".into();
    ui.render(1280, 720);
    let save_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::SingleplayerEditSave)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: save_r.x + 2,
        y: save_r.y + 2,
    });
    assert_eq!(
        acts,
        vec![UiAction::RenameWorld {
            old_name: "Alpha".into(),
            new_name: "Alpha Renamed".into(),
        }]
    );
    assert_eq!(ui.singleplayer.sub_view, SingleplayerSubView::List);

    // Delete World flow requires confirmation before emitting DeleteWorld.
    ui.render(1280, 720);
    let del_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::SingleplayerDelete)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: del_r.x + 2,
        y: del_r.y + 2,
    });
    assert!(acts.is_empty());
    assert_eq!(
        ui.singleplayer.sub_view,
        SingleplayerSubView::ConfirmDeleteWorld(0)
    );
    ui.render(1280, 720);
    let confirm_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::SingleplayerDeleteConfirm)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: confirm_r.x + 2,
        y: confirm_r.y + 2,
    });
    assert_eq!(
        acts,
        vec![UiAction::DeleteWorld {
            name: "Alpha Renamed".into()
        }]
    );
    assert_eq!(ui.singleplayer.sub_view, SingleplayerSubView::List);
}

#[test]
fn multiplayer_direct_connect_edit_and_delete_flows() {
    let mut ui = UiState {
        screen: Screen::Multiplayer,
        ..UiState::default()
    };
    ui.multiplayer.servers = vec![MultiplayerServerEntry {
        name: "Local".into(),
        address: "127.0.0.1".into(),
        port: 25565,
    }];
    ui.multiplayer.selected = Some(0);
    ui.render(1280, 720);

    // Direct Connect dialog -> JoinServer.
    let dc_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::MultiplayerDirectConnect)
        .unwrap()
        .rect;
    ui.handle_input(UiInputEvent::Click {
        x: dc_r.x + 2,
        y: dc_r.y + 2,
    });
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::DirectConnect);
    ui.multiplayer.address_text = "play.example.org:25570".into();
    ui.render(1280, 720);
    let join_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::MultiplayerDirectJoin)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: join_r.x + 2,
        y: join_r.y + 2,
    });
    assert_eq!(
        acts,
        vec![UiAction::JoinServer {
            address: "play.example.org".into(),
            port: 25570,
        }]
    );
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::List);

    // Edit Server dialog -> EditServer.
    ui.render(1280, 720);
    let edit_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::MultiplayerEdit)
        .unwrap()
        .rect;
    ui.handle_input(UiInputEvent::Click {
        x: edit_r.x + 2,
        y: edit_r.y + 2,
    });
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::EditServer(0));
    ui.multiplayer.edit_name_text = "SMP".into();
    ui.multiplayer.edit_address_text = "smp.example.org:25566".into();
    ui.render(1280, 720);
    let save_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::MultiplayerEditSave)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: save_r.x + 2,
        y: save_r.y + 2,
    });
    assert_eq!(
        acts,
        vec![UiAction::EditServer {
            index: 0,
            name: "SMP".into(),
            address: "smp.example.org".into(),
            port: 25566,
        }]
    );

    // Delete Server confirmation -> DeleteServer.
    ui.render(1280, 720);
    let del_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::MultiplayerDelete)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: del_r.x + 2,
        y: del_r.y + 2,
    });
    assert!(acts.is_empty());
    assert_eq!(
        ui.multiplayer.sub_view,
        MultiplayerSubView::ConfirmDeleteServer(0)
    );
    ui.render(1280, 720);
    let confirm_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::MultiplayerDeleteConfirm)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: confirm_r.x + 2,
        y: confirm_r.y + 2,
    });
    assert_eq!(acts, vec![UiAction::DeleteServer { index: 0 }]);
}

#[test]
fn technical_block_screens_open_edit_and_commit() {
    let mut ui = UiState::default();
    ui.open_command_block(CommandBlockState {
        block_pos: [1, 64, -2],
        command: "/say hi".into(),
        ..CommandBlockState::default()
    });
    assert_eq!(ui.screen, Screen::CommandBlock);
    ui.render(1280, 720);
    let done_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::CommandBlockDone)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: done_r.x + 2,
        y: done_r.y + 2,
    });
    assert!(matches!(acts.first(), Some(UiAction::SaveCommandBlock(_))));

    ui.open_structure_block(StructureBlockState {
        block_pos: [4, 70, 8],
        name: "minecraft:house".into(),
        ..StructureBlockState::default()
    });
    assert_eq!(ui.screen, Screen::StructureBlock);
    ui.render(1280, 720);
    let detect_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::StructureBlockDetect)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: detect_r.x + 2,
        y: detect_r.y + 2,
    });
    assert!(matches!(
        acts.first(),
        Some(UiAction::SaveStructureBlock {
            action: StructureBlockAction::DetectSize,
            ..
        })
    ));

    ui.open_jigsaw_block(JigsawBlockState {
        block_pos: [10, 80, 12],
        levels: 3,
        ..JigsawBlockState::default()
    });
    assert_eq!(ui.screen, Screen::JigsawBlock);
    ui.render(1280, 720);
    let gen_r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::JigsawGenerate)
        .unwrap()
        .rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: gen_r.x + 2,
        y: gen_r.y + 2,
    });
    assert!(matches!(
        acts.first(),
        Some(UiAction::GenerateJigsaw {
            block_pos: [10, 80, 12],
            levels: 3,
            keep_jigsaws: true,
        })
    ));
}

#[test]
fn advancements_screen_switches_tabs_and_selects_nodes() {
    let mut ui = UiState::default();
    ui.advancements.sync(
        vec![
            AdvancementNode {
                key: "minecraft:story/root".into(),
                parent_id: None,
                tab: AdvancementTab::Story,
                title: "Minecraft".into(),
                description: "Root".into(),
                frame: AdvancementFrame::Task,
                hidden: false,
                x: 0.0,
                y: 0.0,
                done: 1,
                criteria_total: 1,
                icon_item_id: None,
                background: None,
            },
            AdvancementNode {
                key: "minecraft:nether/root".into(),
                parent_id: None,
                tab: AdvancementTab::Nether,
                title: "Nether".into(),
                description: "Bring summer clothes".into(),
                frame: AdvancementFrame::Task,
                hidden: false,
                x: 0.0,
                y: 0.0,
                done: 0,
                criteria_total: 1,
                icon_item_id: None,
                background: None,
            },
        ],
        Some(AdvancementTab::Story),
    );
    ui.open_advancements();
    assert_eq!(ui.screen, Screen::Advancements);
    ui.render(1280, 720);
    let nether_tab = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::AdvancementTab(AdvancementTab::Nether))
        .unwrap()
        .rect;
    let _ = ui.handle_input(UiInputEvent::Click {
        x: nether_tab.x + 2,
        y: nether_tab.y + 2,
    });
    assert_eq!(ui.advancements.active_tab, AdvancementTab::Nether);
    assert_eq!(ui.advancements.tab_progress(AdvancementTab::Story), (1, 1));
    assert_eq!(ui.advancements.tab_progress(AdvancementTab::Nether), (0, 1));
}

/// `StatsScreen` opens from the pause menu, its footer tabs switch the list and
/// `Escape` closes back to the screen that opened it — vanilla
/// `Screen.onClose` returning to the pause menu.
#[test]
fn statistics_screen_switches_tabs_and_closes_back_to_pause() {
    let mut ui = UiState::default();
    ui.statistics.sync(vec![
        StatisticRow {
            stat_type_key: String::new(),
            label_key: "stat.minecraft.deaths".into(),
            label: "Number of Deaths".into(),
            tab: StatisticsTab::General,
            value: 3,
        },
        StatisticRow {
            stat_type_key: "stat_type.minecraft.killed".into(),
            label_key: "entity.minecraft.zombie".into(),
            label: "Zombie".into(),
            tab: StatisticsTab::Mobs,
            value: 7,
        },
    ]);
    ui.screen = Screen::Pause;
    ui.open_statistics();
    assert_eq!(ui.screen, Screen::Statistics);
    // The first non-empty tab is the default when the active one has no rows.
    assert_eq!(ui.statistics.tab, StatisticsTab::General);

    ui.render(1280, 720);
    let mobs_tab = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::StatisticsTab(StatisticsTab::Mobs))
        .expect("Mobs tab is painted")
        .rect;
    let _ = ui.handle_input(UiInputEvent::Click {
        x: mobs_tab.x + 2,
        y: mobs_tab.y + 2,
    });
    assert_eq!(ui.statistics.tab, StatisticsTab::Mobs);
    assert_eq!(ui.statistics.tab_rows(StatisticsTab::Mobs).len(), 1);

    // A short list has nothing to scroll.
    assert_eq!(ui.statistics_scroll_limit(240), 0);
    ui.scroll_menu(40);
    assert_eq!(ui.statistics.scroll, 0);

    let _ = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert_eq!(ui.screen, Screen::Pause);
}
