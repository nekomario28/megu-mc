// SPDX-License-Identifier: LGPL-3.0-or-later
//! End-to-end tests for `megu-client-ui`: every screen must lay out
//! with zero overlapping interactive hitboxes and rasterize to non-blank
//! pixels at both `1280×720` and `640×360`, and every interactive flow
//! (FPS cap, QoL toggles, fair-play, mod-sync consent, crash send gate)
//! must behave through the real input router.

use megu_client_ui::draw::{
    FONT_ATLAS_HEIGHT, FONT_ATLAS_WIDTH, UiColor, UiCommand, UiDrawList, UiRect, encode_png_rgba,
    font_atlas_rgba, glyph_for, rasterize_draw_list, tessellate_draw_list, text_height, text_width,
};
use megu_client_ui::magic_hud::{CastBarState, CooldownSlotState, MagicHudState, StatusBadgeState};
use megu_client_ui::mod_manager::{ModManagerEntry, ModManagerState, ModManagerWidgetId};
use megu_client_ui::recipe_browser::{
    BrowserTab, ItemEntry, MachineTutorialScene, MachineTutorialStep, RecipeBrowserState, RecipeIndex, RecipeWidgetId,
};
use megu_client_ui::state::{
    CRASH_PREVIEW_MAX_BYTES, CraftingConflictOverlay, CrashReportMode, GamepadButton, HitRegion,
    HudSubtitle, LanguageSetting, CompactDebugHudPreset, MinimapMode, ModSyncEntry, PlayerRadarScope,
    Screen, SettingKey, SettingsLayoutMode, SettingsTab, SubtitleDirection, UiAction, UiInputEvent,
    UiKey, UiLang, UiModal,
    UiState, VisualStylePreset, WidgetId, invite_code_display, invite_code_parse,
};
use megu_core::crash_report::CrashContext;
use megu_client_ui::state::{CompactDebugHudAnchor, CompactDebugHudConfig, CompactDebugHudData};

const SIZES: [(u32, u32); 2] = [(1280, 720), (640, 360)];
const HIT_SIZES: [(u32, u32); 4] = [(640, 360), (1280, 720), (1920, 1080), (3840, 2160)];

/// Every screen the UI can show, with the state needed to render it.
fn all_screens(ui: &mut UiState) -> Vec<Screen> {
    ui.hud = megu_client_ui::state::HudState::demo();
    ui.hud.show_player_list = true;
    ui.pending_mod_sync = vec![
        ModSyncEntry::added("create", "aabbccddee001122334455667788990011"),
        ModSyncEntry {
            name: "jei".to_string(),
            sha256_hex: "ff00ff00ff00ff00ff00ff00ff00ff00".to_string(),
            change: megu_client_ui::state::ModSyncChange::Updated,
        },
        ModSyncEntry {
            name: "old-mod".to_string(),
            sha256_hex: "11".repeat(32),
            change: megu_client_ui::state::ModSyncChange::Removed,
        },
    ];
    ui.missing_mod_deps = vec!["create".into(), "jei".into()];
    ui.crash = Some(CrashContext::new(
        "panic",
        "create",
        "1.21.1",
        "contraption NPE at /home/alice/mods/x.jar — Bearer sekret",
    ));
    ui.mod_manager = demo_mod_manager();
    ui.recipe_browser = demo_recipe_browser();
    ui.singleplayer.worlds = vec!["First World".into(), "Second World".into()];
    ui.death = megu_client_ui::death_screen::DeathScreenState {
        cause_message: Some("Tester was slain by Creeper".to_string()),
        score: 340,
        hardcore: false,
        respawn_cooldown_ticks: 0,
    };
    vec![
        Screen::Title,
        Screen::Singleplayer,
        Screen::Settings(SettingsTab::Video),
        Screen::Settings(SettingsTab::Audio),
        Screen::Settings(SettingsTab::Shaders),
        Screen::Settings(SettingsTab::Qol),
        Screen::Settings(SettingsTab::FairPlay),
        Screen::Settings(SettingsTab::Language),
        Screen::AboutMegu,
        Screen::Friends,
        Screen::ModSyncConsent,
        Screen::ModManager,
        Screen::RecipeBrowser,
        Screen::InGameHud,
        Screen::Death,
        Screen::Pause,
        Screen::CrashRecovery,
    ]
}

/// A two-entry Mods & Packs screen for the integrated-screen tests.
fn demo_mod_manager() -> ModManagerState {
    ModManagerState::new(vec![
        ModManagerEntry::new("create", "Create", "0.5.1f"),
        ModManagerEntry::new("jei", "Just Enough Items", "15.3.0"),
    ])
}

/// A two-item recipe index for the integrated-screen tests.
fn demo_recipe_browser() -> RecipeBrowserState {
    let mut index = RecipeIndex::new();
    index.add_item(ItemEntry::new("minecraft:iron_ingot", "Iron Ingot"));
    index.add_item(ItemEntry::new("minecraft:stick", "Stick"));
    RecipeBrowserState::new(index)
}

fn assert_no_overlaps(regions: &[HitRegion]) {
    for (i, a) in regions.iter().enumerate() {
        for (j, b) in regions.iter().enumerate() {
            if i >= j {
                continue;
            }
            assert!(
                !a.rect.intersects(b.rect),
                "hit regions overlap: {a:?} vs {b:?}"
            );
        }
    }
}

fn assert_hit_regions_within_viewport(regions: &[HitRegion], w: u32, h: u32) {
    assert_no_overlaps(regions);
    for region in regions {
        assert!(
            region.rect.x >= 0
                && region.rect.y >= 0
                && region.rect.right() <= w as i32
                && region.rect.bottom() <= h as i32,
            "hit region outside {w}x{h}: {region:?}"
        );
    }
}

/// Every draw command — rects, bars, and text — must land inside the
/// viewport (text boxes included, so clipped overlay lines can't spill).
fn assert_draws_within_viewport(list: &UiDrawList, w: u32, h: u32) {
    for cmd in &list.commands {
        match cmd {
            UiCommand::FillRect { rect, .. }
            | UiCommand::FillGradient { rect, .. }
            | UiCommand::BorderRect { rect, .. }
            | UiCommand::ItemIcon { rect, .. }
            | UiCommand::Sprite { rect, .. }
            | UiCommand::ProgressBar { rect, .. } => {
                assert!(
                    rect.x >= 0
                        && rect.y >= 0
                        && rect.right() <= w as i32
                        && rect.bottom() <= h as i32,
                    "draw outside {w}x{h}: {cmd:?}"
                );
            }
            UiCommand::Text {
                x, y, scale, text, ..
            } => {
                let right = *x + text_width(text, *scale) as i32;
                let bottom = *y + text_height(text, *scale) as i32;
                assert!(
                    *x >= 0 && *y >= 0 && right <= w as i32 && bottom <= h as i32,
                    "text outside {w}x{h}: {cmd:?}"
                );
            }
        }
    }
}

/// A fully populated telemetry snapshot: every CompactDebugHudData field set so
/// both the Basic and Advanced segments have real content to draw.
fn populated_compact_debug_hud_data() -> CompactDebugHudData {
    CompactDebugHudData {
        fps: Some(60.0),
        fps_one_percent_low: Some(9.0),
        mspt: Some(4.2),
        tps: Some(19.8),
        coords: Some((10.0, 64.0, -3.0)),
        facing: Some("N".into()),
        biome: Some("Plains".into()),
        ping_ms: Some(24),
        ram_used_mib: Some(512),
        ram_total_mib: Some(1024),
        cpu_percent: Some(9.0),
        gpu_name: Some("Test GPU".into()),
        gpu_busy_percent: Some(55),
        vram_used_mib: Some(512),
        vram_total_mib: Some(1024),
        loaded_chunks: Some(123),
        entity_count: Some(45),
        block_light: Some(15),
        sky_light: Some(15),
        shader_name: Some("megu".into()),
        audio_ok: Some(true),
    }
}

fn demo_subtitles() -> Vec<HudSubtitle> {
    vec![
        HudSubtitle {
            label: "Zombie groans".into(),
            direction: SubtitleDirection::Left,
        },
        HudSubtitle {
            label: "Creeper hiss".into(),
            direction: SubtitleDirection::Center,
        },
        HudSubtitle {
            label: "Skeleton shoots".into(),
            direction: SubtitleDirection::Right,
        },
        HudSubtitle {
            label: "Witch giggles".into(),
            direction: SubtitleDirection::Behind,
        },
    ]
}

fn assert_non_blank(rgba: &[u8]) {
    assert!(rgba.len().is_multiple_of(4));
    let (pixels, _) = rgba.as_chunks::<4>();
    let non_transparent = pixels.iter().filter(|p| p[3] != 0).count();
    assert!(non_transparent > 100, "frame is blank");
    // And not a flat single-color fill either.
    let first = pixels[0];
    let different = pixels.iter().filter(|&&p| p != first).count();
    assert!(different > 100, "frame is a flat fill");
}

#[test]
fn every_screen_lays_out_clean_and_rasterizes() {
    for &(w, h) in &SIZES {
        let mut ui = UiState::new();
        for screen in all_screens(&mut ui) {
            ui.screen = screen;
            ui.nav_stack.clear();
            let list = ui.render(w, h);
            assert!(!list.is_empty(), "{screen:?} produced no draw commands");
            assert_no_overlaps(&ui.hit_regions);
            let rgba = rasterize_draw_list(w, h, &list);
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert_non_blank(&rgba);
        }
    }
}

#[test]
fn every_screen_has_separate_in_bounds_hit_regions_at_four_resolutions() {
    for &(w, h) in &HIT_SIZES {
        let mut ui = UiState::new();
        ui.website_url = "https://example.invalid".into();
        ui.support_url = "https://example.invalid/support".into();
        ui.contribute_url = "https://example.invalid/contribute".into();
        ui.report_url = "https://example.invalid/report".into();
        for screen in all_screens(&mut ui) {
            ui.screen = screen;
            ui.modal = None;
            ui.render(w, h);
            assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        }
    }
}

#[test]
fn modal_leaves_only_modal_regions() {
    let mut ui = UiState::new();
    ui.show_crash(CrashContext::new("panic", "mod", "1.21.1", "boom"));
    ui.render(1280, 720);
    let pre_modal = ui.hit_regions.len();
    assert!(pre_modal >= 2, "crash screen should have buttons");

    ui.modal = Some(UiModal::ConfirmSendCrashReport);
    ui.render(1280, 720);
    assert!(!ui.hit_regions.is_empty());
    assert!(ui.hit_regions.iter().all(|r| r.modal));
    assert_no_overlaps(&ui.hit_regions);
}

#[test]
fn title_flow_and_links_live_on_about() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    ui.website_url = "https://example.invalid".into();
    ui.support_url = "https://example.invalid/support".into();
    ui.contribute_url = "https://example.invalid/contribute".into();
    ui.report_url = "https://example.invalid/issues".into();
    ui.render(w, h);

    // The vanilla-faithful title has no link row at all — every external
    // link lives on About Megu behind the `?` chip.
    for id in [
        WidgetId::WebsiteLink,
        WidgetId::SupportLink,
        WidgetId::ContributeLink,
        WidgetId::ReportLink,
    ] {
        assert!(!ui.hit_regions.iter().any(|r| r.id == id));
    }

    assert_eq!(
        click(&mut ui, WidgetId::TitleAbout, w, h),
        vec![UiAction::OpenScreen(Screen::AboutMegu)]
    );
    assert_eq!(ui.screen, Screen::AboutMegu);
    ui.render(w, h);
    for (id, url) in [
        (WidgetId::SupportLink, ui.support_url.clone()),
        (WidgetId::ContributeLink, ui.contribute_url.clone()),
    ] {
        let r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == id)
            .expect("link region");
        let acts = ui.handle_input(UiInputEvent::Click {
            x: r.rect.x + 2,
            y: r.rect.y + 2,
        });
        assert_eq!(acts, vec![UiAction::OpenUrl(url)]);
    }
    ui.back();

    // Title buttons via real click hit-testing.
    click(&mut ui, WidgetId::TitleSettings, w, h);
    assert!(matches!(ui.screen, Screen::Settings(SettingsTab::Video)));
    ui.back();
    ui.render(w, h);
    let acts = click(&mut ui, WidgetId::TitleQuit, w, h);
    assert_eq!(acts, vec![UiAction::QuitGame]);
}

#[test]
fn title_link_row_removed_about_keeps_all_links() {
    let mut ui = UiState::new();
    ui.website_url = "https://example.invalid".into();
    ui.support_url = "https://example.invalid/support".into();
    ui.contribute_url = "https://example.invalid/contribute".into();
    ui.report_url = "https://example.invalid/issues".into();
    assert!(!ui.settings.qol.show_support_links);

    // No link region ever reaches the title screen — support-links
    // toggle on or off, every resolution. The `?` chip is the single
    // clean path to them.
    for support in [true, false] {
        ui.settings.qol.show_support_links = support;
        for &(w, h) in &HIT_SIZES {
            ui.screen = Screen::Title;
            ui.render(w, h);
            assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
            assert!(!ui.hit_regions.iter().any(|r| {
                matches!(
                    r.id,
                    WidgetId::WebsiteLink
                        | WidgetId::ReportLink
                        | WidgetId::SupportLink
                        | WidgetId::ContributeLink
                )
            }));
        }
    }

    // About keeps every configured link 1 click away — even with the
    // support-links QoL toggle off (its scope was the title row that no
    // longer exists).
    ui.settings.qol.show_support_links = false;
    for &(w, h) in &HIT_SIZES {
        ui.go_title();
        assert_eq!(
            click(&mut ui, WidgetId::TitleAbout, w, h),
            vec![UiAction::OpenScreen(Screen::AboutMegu)]
        );
        ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        for (id, url) in [
            (WidgetId::WebsiteLink, ui.website_url.clone()),
            (WidgetId::ReportLink, ui.report_url.clone()),
            (WidgetId::SupportLink, ui.support_url.clone()),
            (WidgetId::ContributeLink, ui.contribute_url.clone()),
        ] {
            assert!(ui.hit_regions.iter().any(|r| r.id == id));
            assert_eq!(click(&mut ui, id, w, h), vec![UiAction::OpenUrl(url)]);
        }
    }

    ui.settings.language = LanguageSetting::Japanese;
    let commands = ui.render(640, 360);
    assert!(commands.commands.iter().any(
        |cmd| matches!(cmd, UiCommand::Text { text, .. } if text == "バグ報告")
    ));

    ui.report_url.clear();
    ui.render(640, 360);
    assert!(!ui.hit_regions.iter().any(|r| r.id == WidgetId::ReportLink));
    ui.website_url.clear();
    ui.render(640, 360);
    assert!(!ui.hit_regions.iter().any(|r| r.id == WidgetId::WebsiteLink));
}

#[test]
fn title_matches_vanilla_1211_button_grid() {
    let mut ui = UiState::new();
    for &(w, h) in &HIT_SIZES {
        ui.screen = Screen::Title;
        ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        let s = ui.effective_scale(h) as i32;
        let cx = w as i32 / 2;
        let get = |id: WidgetId| -> UiRect {
            ui.hit_regions
                .iter()
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("{id:?} missing @{w}x{h}"))
                .rect
        };
        let sp = get(WidgetId::TitleSingleplayer);
        let mp = get(WidgetId::TitleMultiplayer);
        let mods = get(WidgetId::TitleMods);
        let friends = get(WidgetId::TitleFriends);
        let lang = get(WidgetId::TitleLanguage);
        let opts = get(WidgetId::TitleSettings);
        let quit = get(WidgetId::TitleQuit);
        let about = get(WidgetId::TitleAbout);

        // Centered 200px column: rows 1-2 full width, stacked 24px apart.
        for r in [sp, mp] {
            assert_eq!(r.w, 200 * s as u32, "{w}x{h}");
            assert_eq!(r.h, 20 * s as u32, "{w}x{h}");
            // Odd logical widths (ceil(w/s) columns) round the column
            // center by half a logical px — up to s/2 physical px.
            assert!((r.x + r.w as i32 / 2 - cx).abs() <= s / 2, "{w}x{h}");
        }
        assert_eq!(mp.y - sp.y, 24 * s);
        // Row 3: the 98 + 4 + 98 split pair.
        assert_eq!(mods.w, 98 * s as u32, "{w}x{h}");
        assert_eq!(friends.w, 98 * s as u32, "{w}x{h}");
        assert_eq!(mods.y, friends.y, "{w}x{h}");
        assert_eq!(mods.x, sp.x, "{w}x{h}");
        assert_eq!(friends.x - mods.right(), 4 * s, "{w}x{h}");
        assert_eq!(friends.right(), sp.right(), "{w}x{h}");
        // Vanilla `TitleScreen.init` bottom row sits at `l + 84` (`y3 + 36`,
        // i.e. 16px below row 2 at standard 24px step).
        assert_eq!(opts.y - mods.bottom(), 16 * s, "{w}x{h}");
        // Bottom row: 20px lang chip | Options 98px | Quit 98px | 20px `?` chip.
        assert_eq!(opts.w, 98 * s as u32, "{w}x{h}");
        assert_eq!(quit.w, 98 * s as u32, "{w}x{h}");
        assert_eq!(quit.x - opts.right(), 4 * s, "{w}x{h}");
        assert_eq!(lang.w, 20 * s as u32, "{w}x{h}");
        assert_eq!(lang.h, 20 * s as u32, "{w}x{h}");
        assert_eq!(opts.x - lang.right(), 4 * s, "{w}x{h}");
        assert_eq!(about.w, 20 * s as u32, "{w}x{h}");
        assert_eq!(about.h, 20 * s as u32, "{w}x{h}");
        assert_eq!(about.x - quit.right(), 4 * s, "{w}x{h}");
        assert_eq!(lang.y, opts.y, "{w}x{h}");
        assert_eq!(about.y, quit.y, "{w}x{h}");
    }
}

#[test]
fn title_language_chip_toggles_ui_lang_in_one_click() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    assert_eq!(ui.lang(), UiLang::En);

    assert_eq!(
        click(&mut ui, WidgetId::TitleLanguage, w, h),
        vec![UiAction::SettingsChanged]
    );
    assert_eq!(ui.lang(), UiLang::Ja);
    let list = ui.render(w, h);
    assert!(list.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::Text { text, .. } if text == "シングルプレイ"
    )));
    // The chip caption tracks the resolved language.
    assert!(list.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::Text { text, .. } if text == "JA"
    )));

    assert_eq!(
        click(&mut ui, WidgetId::TitleLanguage, w, h),
        vec![UiAction::SettingsChanged]
    );
    assert_eq!(ui.lang(), UiLang::En);
    let list = ui.render(w, h);
    assert!(list.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::Text { text, .. } if text == "EN"
    )));
}

#[test]
fn title_panorama_flag_swaps_opaque_gradient_for_vignette() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    let opaque_full_width = |list: &UiDrawList| {
        list.commands
            .iter()
            .filter(|cmd| {
                matches!(
                    cmd,
                    UiCommand::FillRect { rect, color }
                        if rect.x == 0 && rect.w == w && color.a == 255
                )
            })
            .count()
    };

    // Fallback without live panorama: draws the translucent Vanilla 1.21.1
    // `Screen.renderTransparentBackground` gradient (`0xC0101010 -> 0xD0101010`), never an opaque wall.
    let list = ui.render(w, h);
    assert!(list.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::FillGradient { rect, top, bottom, .. }
            if rect.x == 0 && rect.w == w && top.a > 0 && top.a < 255 && bottom.a > 0 && bottom.a < 255
    )));

    // Live panorama: Vanilla `TitleScreen.renderBackground` is empty — zero
    // full-width opaque fills and zero artificial edge vignette bands.
    ui.title_panorama_active = true;
    let list = ui.render(w, h);
    assert_eq!(opaque_full_width(&list), 0);
    assert!(!list.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::FillRect { rect, .. } | UiCommand::FillGradient { rect, .. }
            if rect.x == 0 && rect.w == w
    )));
    assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::TitleSingleplayer)
    );
}

#[test]
fn about_megu_opens_from_settings_and_links_ignore_title_toggle() {
    let mut ui = UiState::new();
    ui.website_url = "https://example.invalid".into();
    ui.support_url = "https://example.invalid/support".into();
    ui.contribute_url = "https://example.invalid/contribute".into();
    ui.report_url = "https://example.invalid/report".into();
    ui.settings.qol.show_support_links = false;

    for &(w, h) in &HIT_SIZES {
        ui.go_title();
        assert_eq!(
            click(&mut ui, WidgetId::TitleSettings, w, h),
            vec![UiAction::OpenScreen(Screen::Settings(SettingsTab::Video))]
        );
        // `About` lives on Megu's extras screen, one level below the
        // vanilla options grid.
        click(&mut ui, WidgetId::SettingsMeguSettings, w, h);
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::MeguTabbed
        );
        assert_eq!(
            click(&mut ui, WidgetId::SettingsAboutMegu, w, h),
            vec![UiAction::OpenScreen(Screen::AboutMegu)]
        );
        assert_eq!(ui.screen, Screen::AboutMegu);
        let draw = ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert!(draw.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::Text { text, .. } if text.starts_with("Megu v")
        )));
        assert!(draw.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::Text { text, .. } if text.contains("LGPL-3.0-or-later")
        )));
        for (id, url) in [
            (WidgetId::WebsiteLink, ui.website_url.clone()),
            (WidgetId::SupportLink, ui.support_url.clone()),
            (WidgetId::ContributeLink, ui.contribute_url.clone()),
            (WidgetId::ReportLink, ui.report_url.clone()),
        ] {
            assert_eq!(click(&mut ui, id, w, h), vec![UiAction::OpenUrl(url)]);
        }
        assert_eq!(
            click(&mut ui, WidgetId::AboutBack, w, h),
            vec![UiAction::Back]
        );
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Video));
        click(&mut ui, WidgetId::SettingsAboutMegu, w, h);
        assert_eq!(key(&mut ui, UiKey::Escape), vec![UiAction::Back]);
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Video));
    }
}

#[test]
fn pause_report_bug_is_optional_and_never_advertises_support() {
    let mut ui = UiState::new();
    ui.screen = Screen::Pause;
    ui.support_url = "https://example.invalid/support".into();
    ui.contribute_url = "https://example.invalid/contribute".into();
    for &(w, h) in &HIT_SIZES {
        ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert!(!ui.hit_regions.iter().any(|r| matches!(
            r.id,
            WidgetId::PauseReportBug | WidgetId::SupportLink | WidgetId::ContributeLink
        )));
    }
    // Vanilla purity: no bug-report chrome on the pause menu even when
    // an issue-tracker URL is configured — links live on AboutMegu only.
    ui.report_url = "https://example.invalid/issues".into();
    for &(w, h) in &HIT_SIZES {
        ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert!(!ui.hit_regions.iter().any(|r| matches!(
            r.id,
            WidgetId::PauseReportBug | WidgetId::SupportLink | WidgetId::ContributeLink
        )));
    }
}

#[test]
fn seven_settings_tabs_fit_with_modern_extension_controls() {
    let mut ui = UiState::new();
    // Megu Settings owns ONLY the 5 Megu-exclusive tabs; pure-Vanilla
    // Language and Controls live exclusively under the Vanilla Options grid.
    assert_eq!(SettingsTab::ALL.len(), 5);
    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    for &(w, h) in &HIT_SIZES {
        for tab in SettingsTab::ALL {
            ui.screen = Screen::Settings(tab);
            let _ = ui.render(w, h);
            assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
            assert!(
                ui.hit_regions
                    .iter()
                    .any(|r| r.id == WidgetId::SettingsDone)
            );
            // Every Megu tab owns a Megu-exclusive signature widget in its
            // top rows, reachable without scrolling at every hit size.
            let signature = match tab {
                SettingsTab::Video => WidgetId::VideoPreset,
                SettingsTab::Audio => WidgetId::AudioSpatial3d,
                SettingsTab::Shaders => WidgetId::ShadersEnabled,
                SettingsTab::Qol => WidgetId::QolToolWarn,
                SettingsTab::FairPlay => WidgetId::FpMinimapMode,
                _ => unreachable!("non-Megu tab in SettingsTab::ALL"),
            };
            assert!(
                ui.hit_regions.iter().any(|r| r.id == signature),
                "{tab:?} missing {signature:?} @{w}x{h}"
            );
            for id in [
                WidgetId::TabVideo,
                WidgetId::TabAudio,
                WidgetId::TabShaders,
                WidgetId::TabQol,
                WidgetId::TabFairPlay,
            ] {
                assert!(ui.hit_regions.iter().any(|r| r.id == id));
            }
            for vanilla_only_tab in [WidgetId::TabLanguage, WidgetId::TabControls] {
                assert!(
                    !ui.hit_regions.iter().any(|r| r.id == vanilla_only_tab),
                    "Vanilla-only {vanilla_only_tab:?} must not appear in Megu Settings"
                );
            }
        }
    }

    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    ui.screen = Screen::Settings(SettingsTab::Video);
    assert!(click(&mut ui, WidgetId::TabShaders, 640, 360).is_empty());
    assert_eq!(ui.screen, Screen::Settings(SettingsTab::Shaders));
    assert_eq!(
        click(&mut ui, WidgetId::ShadersOpenOptions, 640, 360),
        vec![UiAction::OpenShaderOptions]
    );
    assert!(!ui.settings.shader_quick.shaders_enabled);
    assert_eq!(
        click(&mut ui, WidgetId::ShadersEnabled, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert!(ui.settings.shader_quick.shaders_enabled);
    ui.active_shaderpack_name = "Example shaderpack".into();
    ui.active_shaderpack_profile = "High Quality".into();
    let list = ui.render(640, 360);
    for label in ["Example shaderpack", "High Quality"] {
        assert!(
            list.commands
                .iter()
                .any(|cmd| matches!(cmd, UiCommand::Text { text, .. } if text.contains(label)))
        );
    }
    ui.active_shaderpack_name.clear();
    let list = ui.render(640, 360);
    assert!(
        list.commands
            .iter()
            .any(|cmd| matches!(cmd, UiCommand::Text { text, .. } if text.contains("Vanilla (Off)")))
    );

    click(&mut ui, WidgetId::TabQol, 640, 360);
    ui.settings.qol.show_support_links = true;
    assert_eq!(
        click(&mut ui, WidgetId::QolShowSupportLinks, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert!(!ui.settings.qol.show_support_links);
    ui.settings.language = LanguageSetting::Japanese;
    let list = ui.render(640, 360);
    assert!(list
        .commands
        .iter()
        .any(|cmd| matches!(cmd, UiCommand::Text { text, .. } if text == "支援リンク: OFF")));
}

/// Enter Megu's tabbed extras screen through the real UI path: Title →
/// Settings (the vanilla options grid) → `Megu Settings...`.
fn enter_megu_settings(ui: &mut UiState, w: u32, h: u32) {
    click(ui, WidgetId::TitleSettings, w, h);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    click(ui, WidgetId::SettingsMeguSettings, w, h);
    assert_eq!(ui.settings_layout_mode(), SettingsLayoutMode::MeguTabbed);
}

/// Enter one vanilla 1.21.1 sub-screen through the grid.
fn enter_vanilla_sub_screen(ui: &mut UiState, tab: SettingsTab, w: u32, h: u32) {
    click(ui, WidgetId::TitleSettings, w, h);
    click(ui, WidgetId::OptionsGridTab(tab), w, h);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaSubScreen
    );
}

fn has_region(ui: &UiState, id: WidgetId) -> bool {
    ui.hit_regions.iter().any(|r| r.id == id)
}

/// The tab-strip widget for `tab` on Megu's extras screen.
fn settings_tab_widget(tab: SettingsTab) -> WidgetId {
    match tab {
        SettingsTab::Video => WidgetId::TabVideo,
        SettingsTab::Audio => WidgetId::TabAudio,
        SettingsTab::Shaders => WidgetId::TabShaders,
        SettingsTab::Qol => WidgetId::TabQol,
        SettingsTab::FairPlay => WidgetId::TabFairPlay,
        SettingsTab::Language => WidgetId::TabLanguage,
        SettingsTab::Controls => WidgetId::TabControls,
        // Vanilla's sub-screen tabs have no Megu tab-strip widget; the helper
        // exists for the extras screen only.
        SettingsTab::SkinCustomization
        | SettingsTab::Online
        | SettingsTab::ChatSettings
        | SettingsTab::AccessibilitySettings
        | SettingsTab::Telemetry => {
            panic!("{tab:?} is a vanilla sub-screen tab without a strip widget")
        }
    }
}

#[test]
fn settings_opens_on_the_authentic_vanilla_options_grid() {
    for &(w, h) in &[(800u32, 480u32), (1280, 720)] {
        for lang in [LanguageSetting::English, LanguageSetting::Japanese] {
            let mut ui = UiState::new();
            ui.settings.language = lang;
            // A fresh UI starts on vanilla's `OptionsScreen` root.
            assert_eq!(
                ui.settings_layout_mode(),
                SettingsLayoutMode::VanillaOptionsGrid
            );
            assert_eq!(
                click(&mut ui, WidgetId::TitleSettings, w, h),
                vec![UiAction::OpenScreen(Screen::Settings(SettingsTab::Video))]
            );
            assert_eq!(
                ui.settings_layout_mode(),
                SettingsLayoutMode::VanillaOptionsGrid
            );
            let list = ui.render(w, h);
            assert_no_overlaps(&ui.hit_regions);
            assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
            assert_draws_within_viewport(&list, w, h);
            assert!(
                megu_client_ui::layout::truncated_widget_labels(&ui, w, h).is_empty(),
                "{w}x{h} {lang:?}: grid caption truncated"
            );

            // The `FOV` slider, vanilla's four implemented categories, the
            // pack manager, Megu's single entry and the footer `Done`.
            for id in [
                WidgetId::OptionsFov,
                WidgetId::OptionsGridTab(SettingsTab::Video),
                WidgetId::OptionsGridTab(SettingsTab::Audio),
                WidgetId::OptionsGridTab(SettingsTab::Controls),
                WidgetId::OptionsGridTab(SettingsTab::Language),
                WidgetId::SettingsResourcePacks,
                WidgetId::SettingsMeguSettings,
                WidgetId::SettingsDone,
            ] {
                assert!(
                    has_region(&ui, id),
                    "{id:?} missing from the options grid at {w}x{h} {lang:?}"
                );
            }
            // Zero Megu tab strip, and none of the Megu-only chrome or
            // controls that now live one level deeper.
            for id in [
                WidgetId::TabVideo,
                WidgetId::TabAudio,
                WidgetId::TabShaders,
                WidgetId::TabQol,
                WidgetId::TabFairPlay,
                WidgetId::TabLanguage,
                WidgetId::TabControls,
                WidgetId::SettingsAboutMegu,
                WidgetId::SettingsLayoutToggle,
                WidgetId::SettingsUndo,
                WidgetId::SettingsRedo,
                WidgetId::SettingsDiscard,
                WidgetId::VideoFpsField,
                WidgetId::ShadersEnabled,
                WidgetId::QolToolWarn,
                WidgetId::FpMinimapMode,
            ] {
                assert!(
                    !has_region(&ui, id),
                    "{id:?} leaked onto the vanilla options grid at {w}x{h} {lang:?}"
                );
            }

            let (megu_label, video_label, done_label) = match lang {
                LanguageSetting::Japanese => ("Megu 設定...", "ビデオ設定...", "完了"),
                _ => ("Megu Settings...", "Video Settings...", "Done"),
            };
            for label in [megu_label, video_label, done_label] {
                assert!(
                    list.commands
                        .iter()
                        .any(|c| matches!(c, UiCommand::Text { text, .. } if text == label)),
                    "{label:?} missing from the grid at {w}x{h} {lang:?}"
                );
            }
        }
    }
}

#[test]
fn vanilla_sub_screens_are_clean_vanilla_two_column_pages() {
    for &(w, h) in &[(800u32, 480u32), (1280, 720)] {
        let mut ui = UiState::new();

        // --- `VideoSettingsScreen` -----------------------------------
        enter_vanilla_sub_screen(&mut ui, SettingsTab::Video, w, h);
        let list = ui.render(w, h);
        assert_no_overlaps(&ui.hit_regions);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert_draws_within_viewport(&list, w, h);
        assert!(list
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "Video Settings")));
        for id in [
            WidgetId::VideoFpsSlider,
            WidgetId::VideoViewDistance,
            WidgetId::SettingsDone,
        ] {
            assert!(has_region(&ui, id), "{id:?} missing from Video Settings");
        }
        for id in [
            WidgetId::TabVideo,
            WidgetId::TabShaders,
            WidgetId::SettingsMeguSettings,
            WidgetId::SettingsAboutMegu,
            WidgetId::SettingsResetDefaults,
            // Megu video extras and the custom framerate field.
            WidgetId::VideoPreset,
            WidgetId::VideoLod,
            WidgetId::VideoGpuBackend,
            WidgetId::VideoBackgroundFps,
            WidgetId::VideoRamBudget,
            WidgetId::VideoFpsField,
            WidgetId::VideoDynamicLights,
        ] {
            assert!(
                !has_region(&ui, id),
                "{id:?} cluttered the vanilla Video Settings sub-screen"
            );
        }
        // `Max Framerate` keeps vanilla's 14-stop slider and nothing else.
        ui.render(w, h);
        let slider = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::VideoFpsSlider)
            .expect("Max Framerate slider")
            .rect;
        ui.handle_input(UiInputEvent::Click {
            x: slider.x + slider.w as i32 - 1,
            y: slider.y + slider.h as i32 / 2,
        });
        assert_eq!(ui.settings.video.fps_cap, 0, "Unlimited stop");
        // The last vanilla row (`Menu Background Blur`) sits one
        // `OptionsList` page below the fold at these heights; the sub-screen
        // scrolls to it instead of dropping it.
        ui.scroll_menu(10_000);
        ui.render(w, h);
        assert!(
            has_region(&ui, WidgetId::VideoMenuBlur),
            "Menu Background Blur unreachable at {w}x{h}"
        );
        ui.scroll_menu(-10_000);
        let acts = click(&mut ui, WidgetId::SettingsDone, w, h);
        assert_eq!(acts, Vec::new());
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        assert!(matches!(ui.screen, Screen::Settings(_)));

        // --- `SoundOptionsScreen` -------------------------------------
        click(&mut ui, WidgetId::OptionsGridTab(SettingsTab::Audio), w, h);
        let list = ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert_draws_within_viewport(&list, w, h);
        for id in [
            WidgetId::AudioMaster,
            WidgetId::AudioMusic,
            WidgetId::SettingsDone,
        ] {
            assert!(has_region(&ui, id), "{id:?} missing from Music & Sounds");
        }
        // Vanilla `SoundOptionsScreen` puts `Show Subtitles` / `Directional
        // Audio` on the last row below the volume sliders and `Device`.
        ui.scroll_menu(10_000);
        ui.render(w, h);
        assert!(
            has_region(&ui, WidgetId::QolSubtitles),
            "Show Subtitles unreachable on Music & Sounds at {w}x{h}"
        );
        ui.scroll_menu(-10_000);
        ui.render(w, h);
        for id in [
            WidgetId::AudioSpatial3d,
            WidgetId::AudioMaxVolumeCap,
            WidgetId::AudioMaxConcurrent,
        ] {
            assert!(
                !has_region(&ui, id),
                "{id:?} cluttered the vanilla Music & Sounds sub-screen"
            );
        }

        // --- `ControlsScreen` -----------------------------------------
        click(&mut ui, WidgetId::SettingsDone, w, h);
        click(&mut ui, WidgetId::OptionsGridTab(SettingsTab::Controls), w, h);
        let list = ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert_draws_within_viewport(&list, w, h);
        for id in [
            WidgetId::ControlSensitivity,
            WidgetId::ControlKey(0),
            WidgetId::SettingsDone,
        ] {
            assert!(has_region(&ui, id), "{id:?} missing from Controls");
        }

        // --- `LanguageSelectScreen` -----------------------------------
        click(&mut ui, WidgetId::SettingsDone, w, h);
        click(&mut ui, WidgetId::OptionsGridTab(SettingsTab::Language), w, h);
        let list = ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert_draws_within_viewport(&list, w, h);
        assert!(has_region(&ui, WidgetId::LanguageLocale(0)));
        for id in [WidgetId::LanguageChoice, WidgetId::LanguageDetectOs] {
            assert!(
                !has_region(&ui, id),
                "{id:?} cluttered the vanilla Language sub-screen"
            );
        }
    }
}

/// `Options.graphicsMode` is a live vanilla row on `VideoSettingsScreen`:
/// a click walks Fast → Fancy → Fabulous! → Fast (Left/reverse input walks
/// it back), each stop reaches `options.txt` as `graphicsMode:N`, and the
/// choice survives a real `options.txt` round trip.
#[test]
fn graphics_mode_cycles_fast_fancy_fabulous_and_roundtrips_options_txt() {
    use megu_client_ui::vanilla_options::{
        VanillaOptions, GRAPHICS_MODE_FABULOUS, GRAPHICS_MODE_FANCY, GRAPHICS_MODE_FAST,
    };

    let (w, h) = (1280u32, 720u32);
    let mut ui = UiState::new();
    assert_eq!(
        ui.settings.vanilla.graphics_mode, GRAPHICS_MODE_FANCY,
        "vanilla `Options.graphicsMode` defaults to Fancy"
    );

    enter_vanilla_sub_screen(&mut ui, SettingsTab::Video, w, h);
    ui.render(w, h);
    assert!(
        has_region(&ui, WidgetId::VideoGraphicsMode),
        "Graphics row missing from the vanilla Video sub-screen"
    );

    // Forward: Fancy → Fabulous! → Fast → Fancy, each stop painting
    // vanilla's own `Label: value` caption.
    for (expected, caption) in [
        (GRAPHICS_MODE_FABULOUS, "Graphics: Fabulous!"),
        (GRAPHICS_MODE_FAST, "Graphics: Fast"),
        (GRAPHICS_MODE_FANCY, "Graphics: Fancy"),
    ] {
        assert_eq!(
            click(&mut ui, WidgetId::VideoGraphicsMode, w, h),
            vec![UiAction::SettingsChanged],
            "the Graphics row did not cycle"
        );
        assert_eq!(ui.settings.vanilla.graphics_mode, expected);
        let list = ui.render(w, h);
        assert!(
            list.commands
                .iter()
                .any(|c| matches!(c, UiCommand::Text { text, .. } if text == caption)),
            "the Graphics row must paint {caption:?}"
        );
    }

    // The session transaction tracks it like every other video row.
    assert!(!ui.is_setting_dirty(SettingKey::VideoGraphicsMode));
    click(&mut ui, WidgetId::VideoGraphicsMode, w, h);
    assert_eq!(ui.settings.vanilla.graphics_mode, GRAPHICS_MODE_FABULOUS);
    assert!(ui.is_setting_dirty(SettingKey::VideoGraphicsMode));

    // `options.txt` carries the bare enum id and reads it straight back.
    let saved = ui.settings.vanilla.options_txt_lines();
    let line = saved
        .iter()
        .find(|(key, _)| key == "graphicsMode")
        .expect("graphicsMode line");
    assert_eq!(line.1, "2");
    let text: String = saved
        .iter()
        .map(|(key, value)| format!("{key}:{value}\n"))
        .collect();
    let mut reparsed = VanillaOptions::default();
    assert!(reparsed.apply_options_txt(&text));
    assert_eq!(reparsed.graphics_mode, GRAPHICS_MODE_FABULOUS);

    // A hand-edited file drives the row too.
    let mut edited = UiState::new();
    assert!(edited
        .settings
        .vanilla
        .apply_options_txt("graphicsMode:0\n"));
    assert_eq!(edited.settings.vanilla.graphics_mode, GRAPHICS_MODE_FAST);
}

#[test]
fn megu_settings_screen_holds_every_megu_extra() {
    let (w, h) = (1280u32, 720u32);
    let mut ui = UiState::new();
    enter_megu_settings(&mut ui, w, h);
    let list = ui.render(w, h);
    assert_no_overlaps(&ui.hit_regions);
    assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
    assert!(list
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "Megu Settings")));
    // The five-tab Megu-only strip and Megu's session toolbar live here only
    // (zero Vanilla Language/Controls tabs, zero Vanilla video/audio rows).
    for id in [
        WidgetId::TabVideo,
        WidgetId::TabAudio,
        WidgetId::TabShaders,
        WidgetId::TabQol,
        WidgetId::TabFairPlay,
        WidgetId::SettingsAboutMegu,
        WidgetId::SettingsLayoutToggle,
        WidgetId::SettingsDone,
    ] {
        assert!(has_region(&ui, id), "{id:?} missing from Megu Settings");
    }
    for vanilla_id in [
        WidgetId::TabLanguage,
        WidgetId::TabControls,
        WidgetId::VideoVsync,
        WidgetId::VideoViewDistance,
        WidgetId::AudioMaster,
        WidgetId::QolSubtitles,
    ] {
        assert!(
            !has_region(&ui, vanilla_id),
            "Vanilla {vanilla_id:?} must not mix into Megu Settings"
        );
    }
    // MeguNatural visual style, shaderpacks, spatial audio, QoL and
    // fair-play each stay reachable behind their tab.
    click(&mut ui, settings_tab_widget(SettingsTab::Shaders), w, h);
    ui.render(w, h);
    for id in [WidgetId::VisualPreset, WidgetId::ShadersEnabled] {
        assert!(has_region(&ui, id), "{id:?} missing from tab Shaders");
    }
    click(&mut ui, settings_tab_widget(SettingsTab::Qol), w, h);
    ui.render(w, h);
    assert!(has_region(&ui, WidgetId::QolToolWarn));
    click(&mut ui, settings_tab_widget(SettingsTab::FairPlay), w, h);
    ui.render(w, h);
    assert!(has_region(&ui, WidgetId::FpMinimapMode));
    // Megu's Audio tab starts immediately at row 0 with Megu-only extras.
    click(&mut ui, settings_tab_widget(SettingsTab::Audio), w, h);
    ui.render(w, h);
    for id in [WidgetId::AudioSpatial3d, WidgetId::AudioMaxVolumeCap] {
        assert!(has_region(&ui, id), "{id:?} missing from tab Audio");
    }
    assert!(
        !has_region(&ui, WidgetId::AudioMaster),
        "Vanilla Master Volume must not appear on Megu Audio tab"
    );
    // The custom framerate field lives directly on Megu's Video page (row 2).
    click(&mut ui, WidgetId::TabVideo, w, h);
    ui.render(w, h);
    assert!(has_region(&ui, WidgetId::VideoFpsField));
    assert!(has_region(&ui, WidgetId::VideoRamBudget));
    // `Done` returns to the vanilla grid and keeps Settings open.
    ui.scroll_menu(-10_000);
    assert_eq!(click(&mut ui, WidgetId::SettingsDone, w, h), Vec::new());
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    assert!(matches!(ui.screen, Screen::Settings(_)));
    // Re-render: `click` renders before dispatching, so the cached regions
    // are still Megu's frame.
    ui.render(w, h);
    assert!(has_region(&ui, WidgetId::SettingsMeguSettings));
}

#[test]
fn megu_extension_pages_never_reach_a_vanilla_sub_screen() {
    let (w, h) = (1280u32, 720u32);
    for tab in [
        SettingsTab::Shaders,
        SettingsTab::Qol,
        SettingsTab::FairPlay,
        SettingsTab::Controls,
    ] {
        let mut ui = UiState::new();
        ui.screen = Screen::Settings(tab);
        // A vanilla sub-screen only exists for the four vanilla
        // categories; Megu's pages keep the tab strip regardless of the
        // requested layout mode.
        ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        if matches!(tab, SettingsTab::Shaders | SettingsTab::Qol | SettingsTab::FairPlay) {
            assert!(has_region(&ui, WidgetId::TabVideo), "{tab:?} lost its tab strip");
        } else {
            assert!(
                !has_region(&ui, WidgetId::TabVideo),
                "{tab:?} must render as a vanilla sub-screen"
            );
        }
    }
}

#[test]
fn megu_settings_tabs_lay_out_clean_at_every_size_and_language() {
    for &(w, h) in &SIZES {
        for lang in [LanguageSetting::English, LanguageSetting::Japanese] {
            for tab in SettingsTab::ALL {
                let mut ui = UiState::new();
                ui.settings.language = lang;
                ui.settings_layout = SettingsLayoutMode::MeguTabbed;
                ui.screen = Screen::Settings(tab);
                let list = ui.render(w, h);
                let context = format!("megu {tab:?} @{w}x{h} {lang:?}");
                assert!(!list.is_empty(), "{context}: no draw commands");
                assert_no_overlaps(&ui.hit_regions);
                assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
                assert_draws_within_viewport(&list, w, h);
                assert!(
                    megu_client_ui::layout::truncated_widget_labels(&ui, w, h).is_empty(),
                    "{context}: truncated caption"
                );
                assert!(has_region(&ui, WidgetId::SettingsDone), "{context}");
            }
        }
    }
}

#[test]
fn vanilla_hud_ignores_magic_state_and_has_no_debug_masthead() {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    let baseline = ui.render(640, 360);
    assert!(ui.hud.magic.is_empty());
    assert!(!baseline.commands.iter().any(
        |cmd| matches!(cmd, UiCommand::Text { text, .. } if text == "megu HUD")
    ));
    ui.hud.combat.in_combat = true;
    ui.hud.magic = MagicHudState {
        mana: 45.0,
        max_mana: 100.0,
        active_cast: Some(CastBarState {
            spell_label: "Fireball".into(),
            progress: 0.5,
            ..Default::default()
        }),
        cooldowns: vec![CooldownSlotState {
            spell_label: "Frost".into(),
            remaining_ticks: 20,
            total_ticks: 60,
        }],
        custom_statuses: vec![StatusBadgeState {
            label: "Ward".into(),
            remaining_ticks: 80,
            ..Default::default()
        }],
    };
    assert_eq!(ui.render(640, 360), baseline);
    assert!(ui.hit_regions.is_empty());

    let mut reused = UiDrawList::new();
    ui.render_into(640, 360, &mut reused);
    assert_eq!(reused, baseline);
}

/// Render then click the center of `id`'s hit region.
fn click(ui: &mut UiState, id: WidgetId, w: u32, h: u32) -> Vec<UiAction> {
    ui.render(w, h);
    let r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no hit region for {id:?} on {:?}", ui.screen))
        .rect;
    ui.handle_input(UiInputEvent::Click {
        x: r.x + r.w as i32 / 2,
        y: r.y + r.h as i32 / 2,
    })
}

fn key(ui: &mut UiState, k: UiKey) -> Vec<UiAction> {
    ui.handle_input(UiInputEvent::KeyPressed(k))
}

#[test]
fn fps_cap_slider_cycles_and_custom_input_works() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    // Max Framerate is a vanilla `VideoSettingsScreen` row; the custom
    // framerate field is a Megu extra, so this flow starts on the vanilla
    // sub-screen and finishes on Megu's extras screen.
    click(&mut ui, WidgetId::TitleSettings, w, h);
    click(&mut ui, WidgetId::OptionsGridTab(SettingsTab::Video), w, h);
    assert!(matches!(ui.screen, Screen::Settings(SettingsTab::Video)));
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaSubScreen
    );
    // The vanilla sub-screen carries no custom text input at all.
    ui.render(w, h);
    assert!(!ui
        .hit_regions
        .iter()
        .any(|r| r.id == WidgetId::VideoFpsField));

    // Focus the FPS slider via keyboard nav, then cycle with Right.
    ui.render(w, h);
    let idx = ui
        .hit_regions
        .iter()
        .position(|r| r.id == WidgetId::VideoFpsSlider)
        .unwrap();
    ui.focus_index = Some(idx);

    // Cycling through Match Monitor and Unlimited must never mutate VSync.
    let vsync_before = ui.settings.video.vsync;
    let mut seen = Vec::new();
    for _ in 0..32 {
        key(&mut ui, UiKey::Right);
        seen.push(ui.settings.video.fps_cap);
        assert_eq!(
            ui.settings.video.vsync, vsync_before,
            "FPS cap slider must keep vanilla VSync independent"
        );
    }
    for expected in [10, 60, 120, 250, megu_client_ui::state::FPS_CAP_MATCH_MONITOR, 0] {
        assert!(
            seen.contains(&expected),
            "cycling never hit {expected}: {seen:?}"
        );
    }
    ui.settings.video.fps_cap = megu_client_ui::state::FPS_CAP_MATCH_MONITOR;
    ui.settings.video.detected_monitor_hz = Some(144);
    assert_eq!(
        ui.settings.video.fps_cap_label(UiLang::En),
        "Monitor (144Hz)"
    );
    assert_eq!(
        ui.settings.video.fps_cap_label(UiLang::Ja),
        "モニター (144Hz)"
    );

    // Click the slider's rightmost stop = Unlimited (still leaves VSync untouched).
    ui.settings.video.vsync = !vsync_before;
    ui.render(w, h);
    let r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::VideoFpsSlider)
        .unwrap()
        .rect;
    ui.handle_input(UiInputEvent::Click {
        x: r.x + r.w as i32 - 1,
        y: r.y + r.h as i32 / 2,
    });
    assert_eq!(ui.settings.video.fps_cap, 0);
    assert_eq!(ui.settings.video.vsync, !vsync_before);
    ui.settings.video.vsync = vsync_before;

    // Direct numeric input lives on Megu's extras screen: back to the
    // grid with `Done`, then into `Megu Settings...`.
    click(&mut ui, WidgetId::SettingsDone, w, h);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    click(&mut ui, WidgetId::SettingsMeguSettings, w, h);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::MeguTabbed
    );

    // Click the field, type 500, Enter. The field sits in the Megu block
    // at the bottom of the tabbed options list, so the list has to scroll
    // before its hit region exists.
    ui.scroll_menu(10_000);
    click(&mut ui, WidgetId::VideoFpsField, w, h);
    assert!(ui.fps_field_active());
    for c in "500".chars() {
        ui.handle_input(UiInputEvent::CharTyped(c));
    }
    let acts = key(&mut ui, UiKey::Enter);
    assert_eq!(acts, vec![UiAction::SettingsChanged]);
    assert_eq!(ui.settings.video.fps_cap, 500);
    assert!(!ui.fps_field_active());

    // Out-of-range values are rejected, not clamped.
    click(&mut ui, WidgetId::VideoFpsField, w, h);
    for c in "9".chars() {
        ui.handle_input(UiInputEvent::CharTyped(c));
    }
    key(&mut ui, UiKey::Enter);
    assert!(ui.fps_field_error());
    assert_eq!(ui.settings.video.fps_cap, 500, "rejected value applied");
    for c in "9999".chars() {
        ui.handle_input(UiInputEvent::CharTyped(c));
    }
    key(&mut ui, UiKey::Enter);
    assert!(ui.fps_field_error());
    assert_eq!(ui.settings.video.fps_cap, 500);
}

#[test]
fn qol_tab_defaults_and_toggles() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    // Pin the scale the full QoL column fits without scrolling.
    ui.ui_scale = 2;
    assert!(!ui.settings.qol.prevent_tool_break);
    assert_eq!(ui.settings.qol.crash_report_mode, CrashReportMode::Ask);

    click(&mut ui, WidgetId::TitleSettings, w, h);
    click(&mut ui, WidgetId::SettingsMeguSettings, w, h);
    click(&mut ui, WidgetId::TabQol, w, h);
    assert!(matches!(ui.screen, Screen::Settings(SettingsTab::Qol)));

    let acts = click(&mut ui, WidgetId::QolPreventBreak, w, h);
    assert_eq!(acts, vec![UiAction::SettingsChanged]);
    assert!(ui.settings.qol.prevent_tool_break);

    click(&mut ui, WidgetId::QolCrashMode, w, h);
    assert_eq!(
        ui.settings.qol.crash_report_mode,
        CrashReportMode::AutoCrashOnly
    );

    // Chat history slider clamps inside 100..=5000.
    ui.render(w, h);
    let idx = ui
        .hit_regions
        .iter()
        .position(|r| r.id == WidgetId::QolChatHistory)
        .unwrap();
    ui.focus_index = Some(idx);
    for _ in 0..60 {
        key(&mut ui, UiKey::Right);
    }
    assert_eq!(ui.settings.qol.chat_history_lines, 5000);
    for _ in 0..60 {
        key(&mut ui, UiKey::Left);
    }
    assert_eq!(ui.settings.qol.chat_history_lines, 100);
}

#[test]
fn fairplay_tab_defaults_and_config() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    assert_eq!(
        ui.settings.fair_play.minimap_mode,
        MinimapMode::Unrestricted
    );
    assert_eq!(
        ui.settings.fair_play.player_radar_scope,
        PlayerRadarScope::All
    );

    click(&mut ui, WidgetId::TitleSettings, w, h);
    click(&mut ui, WidgetId::SettingsMeguSettings, w, h);
    click(&mut ui, WidgetId::TabFairPlay, w, h);

    click(&mut ui, WidgetId::FpMinimapMode, w, h);
    assert_eq!(ui.settings.fair_play.minimap_mode, MinimapMode::FairPlay);

    click(&mut ui, WidgetId::FpRadarScope, w, h);
    assert_eq!(
        ui.settings.fair_play.player_radar_scope,
        PlayerRadarScope::PartyOnly
    );

    click(&mut ui, WidgetId::FpCaveMap, w, h);
    assert!(!ui.settings.fair_play.allow_cave_map);
}

#[test]
fn language_tab_cycles() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    // Language is a pure-Vanilla Options sub-screen (not duplicated in Megu Settings).
    click(&mut ui, WidgetId::TitleSettings, w, h);
    click(&mut ui, WidgetId::OptionsGridTab(SettingsTab::Language), w, h);
    click(&mut ui, WidgetId::LanguageLocale(0), w, h);
    assert_eq!(ui.settings.language, LanguageSetting::English);
    assert_eq!(ui.lang(), UiLang::En);
    click(&mut ui, WidgetId::LanguageLocale(1), w, h);
    assert_eq!(ui.settings.language, LanguageSetting::Japanese);
    assert_eq!(ui.lang(), UiLang::Ja);
    click(&mut ui, WidgetId::LanguageLocale(0), w, h);
    assert_eq!(ui.settings.language, LanguageSetting::English);
    assert_eq!(ui.lang(), UiLang::En);
}

#[test]
fn mod_sync_requires_explicit_accept() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    ui.pending_mod_sync = vec![
        ModSyncEntry::added("create", "aa".repeat(32)),
        ModSyncEntry::added("jei", "bb".repeat(32)),
    ];
    ui.screen = Screen::ModSyncConsent;
    ui.render(w, h);

    // Clicking dead space installs nothing; Escape backs out without
    // installing either.
    ui.handle_input(UiInputEvent::Click { x: 2, y: 2 });
    key(&mut ui, UiKey::Escape);
    assert_eq!(ui.pending_mod_sync.len(), 2);
    assert_eq!(ui.mod_sync_decision, None);

    // Decline produces the decline action and installs nothing.
    ui.screen = Screen::ModSyncConsent;
    ui.nav_stack.clear();
    let acts = click(&mut ui, WidgetId::ModSyncDecline, w, h);
    assert_eq!(acts, vec![UiAction::DeclineModSync]);
    assert_eq!(ui.pending_mod_sync.len(), 2);

    // Accept emits ApplyModSync with the full entry list.
    let acts = click(&mut ui, WidgetId::ModSyncAccept, w, h);
    assert_eq!(ui.mod_sync_decision, Some(true));
    match &acts[..] {
        [UiAction::ApplyModSync(entries)] => {
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].name, "create");
        }
        other => panic!("expected ApplyModSync, got {other:?}"),
    }
    assert!(ui.pending_mod_sync.is_empty());
}

#[test]
fn mod_sync_missing_dependencies_require_an_explicit_click() {
    let mut ui = UiState::new();
    ui.screen = Screen::ModSyncConsent;
    for &(w, h) in &HIT_SIZES {
        ui.render(w, h);
        assert!(
            !ui.hit_regions
                .iter()
                .any(|r| r.id == WidgetId::ModSyncDownloadMissing)
        );
    }

    ui.missing_mod_deps = vec!["create".into(), "fabric-api".into()];
    for &(w, h) in &HIT_SIZES {
        ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert!(
            ui.hit_regions
                .iter()
                .any(|r| r.id == WidgetId::ModSyncDownloadMissing)
        );
        assert_eq!(ui.mod_sync_decision, None);
        assert_eq!(
            click(&mut ui, WidgetId::ModSyncDownloadMissing, w, h),
            vec![UiAction::DownloadMissingFromModrinth(vec![
                "create".into(),
                "fabric-api".into(),
            ])]
        );
        assert_eq!(ui.missing_mod_deps.len(), 2);
        assert_eq!(ui.mod_sync_decision, None);
    }
}

#[test]
fn crash_recovery_gates_send_on_confirmation() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    ui.show_crash(CrashContext::new(
        "panic",
        "create",
        "1.21.1",
        "NPE at /home/alice/x.jar Bearer tok123 192.168.4.9",
    ));
    assert!(matches!(ui.screen, Screen::CrashRecovery));

    // Preview is fingerprinted, redacted, and capped at 4 KiB.
    let preview = ui.crash_preview();
    let fp = ui.crash_fingerprint();
    assert!(fp.starts_with("MEGU-E-"));
    assert_eq!(fp.len(), "MEGU-E-".len() + 8);
    assert!(preview.contains(&fp));
    assert!(!preview.contains("alice"));
    assert!(!preview.contains("tok123"));
    assert!(!preview.contains("192.168.4.9"));
    assert!(preview.len() <= CRASH_PREVIEW_MAX_BYTES);

    // Clicking Send Report opens the modal; NO submit action yet.
    ui.render(w, h);
    let send_rect = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::CrashSendReport)
        .unwrap()
        .rect;
    let acts = click(&mut ui, WidgetId::CrashSendReport, w, h);
    assert!(acts.is_empty(), "submitted without confirmation");
    assert_eq!(ui.modal, Some(UiModal::ConfirmSendCrashReport));

    // Underlying screen is inert: clicking where the send button was does
    // nothing now (only modal regions are live).
    ui.render(w, h);
    assert!(ui.hit_regions.iter().all(|r| r.modal));

    // Cancel path: reopen the modal, then cancel — still no submit.
    let acts = click(&mut ui, WidgetId::ModalCancel, w, h);
    assert!(acts.is_empty());
    assert_eq!(ui.modal, None);
    click(&mut ui, WidgetId::CrashSendReport, w, h);
    assert_eq!(ui.modal, Some(UiModal::ConfirmSendCrashReport));

    // OK emits SubmitCrashReport exactly once and disables resend (the
    // button goes disabled, so it no longer owns a hit region at all).
    let acts = click(&mut ui, WidgetId::ModalOk, w, h);
    assert_eq!(acts, vec![UiAction::SubmitCrashReport]);
    assert!(ui.crash_sent);
    ui.render(w, h);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::CrashSendReport)
    );
    let r = send_rect;
    let acts = ui.handle_input(UiInputEvent::Click {
        x: r.x + r.w as i32 / 2,
        y: r.y + r.h as i32 / 2,
    });
    assert!(acts.is_empty(), "double-send produced an action");

    // Return to Title goes back cleanly.
    let acts = click(&mut ui, WidgetId::CrashReturnTitle, w, h);
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::Title)]);
    assert_eq!(ui.screen, Screen::Title);
    assert!(ui.nav_stack.is_empty());
}

#[test]
fn friends_invite_and_join_flow() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    // Pin scale 1: at auto scale 720p resolves to 3, where the optional
    // share block sheds — the full invite flow needs the wide grid.
    ui.ui_scale = 1;
    ui.invite_seed = 0xdead_beef;
    ui.screen = Screen::Friends;

    let acts = click(&mut ui, WidgetId::FriendsGenerate, w, h);
    assert_eq!(acts, vec![UiAction::GenerateInvite]);
    let code = ui.active_invite.expect("no invite generated");
    let text = invite_code_display(code);
    assert_eq!(text.len(), "MEGU-XXXX-XXXX".len());
    assert!(text.starts_with("MEGU-"));
    assert_eq!(invite_code_parse(&text), Some(code));

    // Tolerant parses: lowercase, no hyphens, homoglyphs.
    assert_eq!(
        invite_code_parse(&text.to_lowercase().replace('-', "")),
        Some(code)
    );

    // Copy + revoke.
    let acts = click(&mut ui, WidgetId::FriendsCopy, w, h);
    assert_eq!(acts, vec![UiAction::CopyInvite(text.clone())]);
    let acts = click(&mut ui, WidgetId::FriendsRevoke, w, h);
    assert_eq!(acts, vec![UiAction::RevokeInvite]);
    assert_eq!(ui.active_invite, None);

    // Guest join: a too-short code errors, a good code joins. (Note the
    // parser is deliberately tolerant — "not-a-code" would normalize to
    // eight valid Crockford digits, so this test uses a bad length.)
    ui.join_code_text = "nope".to_string();
    let acts = click(&mut ui, WidgetId::FriendsJoin, w, h);
    assert!(acts.is_empty());
    assert!(ui.join_error);

    click(&mut ui, WidgetId::FriendsJoinField, w, h);
    ui.join_code_text.clear();
    for c in text.chars() {
        ui.handle_input(UiInputEvent::CharTyped(c));
    }
    let acts = key(&mut ui, UiKey::Enter);
    assert_eq!(acts, vec![UiAction::JoinWithCode(code)]);
}

#[test]
fn keyboard_focus_and_gamepad_navigation() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    ui.render(w, h);
    assert!(ui.focused().is_none());

    key(&mut ui, UiKey::Tab);
    assert!(ui.focused().is_some());
    let first = ui.focused().unwrap();
    key(&mut ui, UiKey::Down);
    let second = ui.focused().unwrap();
    assert_ne!(first, second);
    key(&mut ui, UiKey::Up);
    assert_eq!(ui.focused(), Some(first));

    // Enter activates the focused widget.
    ui.render(w, h);
    let idx = ui
        .hit_regions
        .iter()
        .position(|r| r.id == WidgetId::TitleSettings)
        .unwrap();
    ui.focus_index = Some(idx);
    let acts = key(&mut ui, UiKey::Enter);
    assert_eq!(
        acts,
        vec![UiAction::OpenScreen(Screen::Settings(SettingsTab::Video))]
    );

    // Gamepad: dpad navigation + South to activate + Start to escape.
    ui.handle_input(UiInputEvent::GamepadPressed(GamepadButton::DpadRight));
    ui.handle_input(UiInputEvent::GamepadPressed(GamepadButton::Start));
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn escape_navigation_and_pause() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);

    ui.navigate(Screen::InGameHud);
    let acts = key(&mut ui, UiKey::Escape);
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::Pause)]);
    assert_eq!(ui.screen, Screen::Pause);

    // Save & Quit leaves the world (the host drops the session and the
    // state machine lands on Title — the same `LeaveWorld` action the
    // death screen's Title button emits).
    let acts = click(&mut ui, WidgetId::PauseSaveQuit, w, h);
    assert_eq!(acts, vec![UiAction::LeaveWorld]);
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn hud_tab_list_toggles_and_rasterizes() {
    let mut ui = UiState::new();
    ui.hud = megu_client_ui::state::HudState::demo();
    ui.screen = Screen::InGameHud;
    ui.render(1280, 720);
    assert!(ui.hit_regions.is_empty(), "HUD must not eat clicks");

    key(&mut ui, UiKey::Tab);
    assert!(ui.hud.show_player_list);
    let rgba = rasterize_draw_list(1280, 720, &ui.render(1280, 720));
    assert_non_blank(&rgba);
    key(&mut ui, UiKey::Tab);
    assert!(!ui.hud.show_player_list);
}

// ---------------------------------------------------------------------------
// Compact Debug HUD + directional subtitles (both strictly opt-in)
// ---------------------------------------------------------------------------

#[test]
fn compact_debug_hud_and_subtitles_default_off_and_emit_zero_commands() {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    assert!(!ui.settings.qol.compact_debug_hud.enabled);
    assert!(!ui.settings.qol.show_subtitles);
    assert_eq!(ui.settings.qol.compact_debug_hud_preset(), CompactDebugHudPreset::Off);
    assert!(ui.hud.compact_debug_hud_data.fps.is_none());
    assert!(ui.hud.subtitles.is_empty());
    assert!(
        !megu_client_ui::state::QolSettings::default()
            .compact_debug_hud
            .enabled
    );

    for &(w, h) in &HIT_SIZES {
        let baseline = ui.render(w, h);
        // Fully populated data stays invisible while both features off.
        ui.hud.compact_debug_hud_data = populated_compact_debug_hud_data();
        ui.hud.subtitles = demo_subtitles();
        let drawn = ui.render(w, h);
        assert_eq!(
            drawn, baseline,
            "opt-out overlays emitted commands at {w}x{h}"
        );
        ui.hud.compact_debug_hud_data = CompactDebugHudData::default();
        ui.hud.subtitles.clear();
    }
}

#[test]
fn qol_tab_wires_compact_debug_hud_preset_and_subtitles_without_overlap() {
    let mut ui = UiState::new();
    // QoL is a Megu page: it renders on the extras screen, not on a
    // vanilla options sub-screen. Vanilla `Show Subtitles` lives on Vanilla
    // `Music & Sounds`, never duplicated in Megu QoL.
    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    for &(w, h) in &HIT_SIZES {
        ui.screen = Screen::Settings(SettingsTab::Qol);
        let list = ui.render(w, h);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
        assert_draws_within_viewport(&list, w, h);
        assert!(
            ui.hit_regions
                .iter()
                .any(|r| r.id == WidgetId::QolCompactDebugHud),
            "QolCompactDebugHud missing at {w}x{h}"
        );
        assert!(
            !ui.hit_regions.iter().any(|r| r.id == WidgetId::QolSubtitles),
            "Vanilla Show Subtitles must not be duplicated on Megu QoL at {w}x{h}"
        );
        assert!(
            list.commands
                .iter()
                .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "Compact Debug HUD: OFF")),
            "missing Compact Debug HUD: OFF at {w}x{h}"
        );
    }

    // Cycle the Compact Debug HUD preset OFF → Basic → Advanced → OFF.
    ui.screen = Screen::Settings(SettingsTab::Qol);
    assert_eq!(
        click(&mut ui, WidgetId::QolCompactDebugHud, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert_eq!(ui.settings.qol.compact_debug_hud_preset(), CompactDebugHudPreset::Basic);
    assert!(ui.settings.qol.compact_debug_hud.enabled);
    assert!(ui.settings.qol.compact_debug_hud.show_fps);
    assert!(!ui.settings.qol.compact_debug_hud.show_ram);
    let list = ui.render(640, 360);
    assert!(
        list.commands
            .iter()
            .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "Compact Debug HUD: Basic"))
    );

    assert_eq!(
        click(&mut ui, WidgetId::QolCompactDebugHud, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert_eq!(ui.settings.qol.compact_debug_hud_preset(), CompactDebugHudPreset::Advanced);
    let m = &ui.settings.qol.compact_debug_hud;
    assert!(
        m.show_one_percent_low
            && m.show_mspt_tps
            && m.show_ram
            && m.show_cpu
            && m.show_gpu
            && m.show_vram
            && m.show_chunks_entities
            && m.show_light_level
            && m.show_shader_audio_status
    );

    assert_eq!(
        click(&mut ui, WidgetId::QolCompactDebugHud, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert_eq!(ui.settings.qol.compact_debug_hud_preset(), CompactDebugHudPreset::Off);
    assert!(!ui.settings.qol.compact_debug_hud.enabled);

    // Subtitles toggle flips through the real input router on Vanilla Music & Sounds.
    ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
    ui.screen = Screen::Settings(SettingsTab::Audio);
    ui.render(640, 360);
    ui.scroll_menu(10_000);
    assert!(!ui.settings.qol.show_subtitles);
    assert_eq!(
        click(&mut ui, WidgetId::QolSubtitles, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert!(ui.settings.qol.show_subtitles);
    assert_eq!(
        click(&mut ui, WidgetId::QolSubtitles, 640, 360),
        vec![UiAction::SettingsChanged]
    );
    assert!(!ui.settings.qol.show_subtitles);
}

#[test]
fn compact_debug_hud_basic_and_advanced_render_in_bounds_at_every_anchor() {
    for anchor in [
        CompactDebugHudAnchor::TopLeft,
        CompactDebugHudAnchor::TopRight,
        CompactDebugHudAnchor::BottomLeft,
        CompactDebugHudAnchor::BottomRight,
    ] {
        let mut ui = UiState::new();
        ui.screen = Screen::InGameHud;
        ui.hud = megu_client_ui::state::HudState::demo();
        ui.hud.compact_debug_hud_data = populated_compact_debug_hud_data();
        ui.settings.qol.compact_debug_hud = CompactDebugHudConfig {
            enabled: true,
            anchor,
            ..CompactDebugHudConfig::default()
        };
        for &(w, h) in &HIT_SIZES {
            // Pin the pre-vanilla auto scale (h/270): the advanced
            // segment list cannot fit the canonical formula's smaller
            // logical viewport at 720p.
            ui.ui_scale = ((h / 270).clamp(1, 4)) as u8;
            ui.settings.qol.compact_debug_hud = CompactDebugHudConfig {
                enabled: false,
                anchor,
                ..CompactDebugHudConfig::default()
            };
            let baseline = ui.render(w, h);
            ui.settings.qol.compact_debug_hud.enabled = true;
            let drawn = ui.render(w, h);
            assert!(
                drawn.len() > baseline.len(),
                "Basic Compact Debug HUD drew nothing at {w}x{h} ({anchor:?})"
            );
            assert_draws_within_viewport(&drawn, w, h);
            for needle in ["60 FPS", "XYZ 10.0 64.0 -3.0", "Ping 24ms"] {
                assert!(
                    drawn.commands.iter().any(|c| matches!(c,
                        UiCommand::Text { text, .. } if text.contains(needle))),
                    "missing {needle} at {w}x{h} ({anchor:?})"
                );
            }
            assert_non_blank(&rasterize_draw_list(w, h, &drawn));

            // Advanced preset adds the hardware/world segments.
            ui.settings.qol.cycle_compact_debug_hud();
            assert_eq!(ui.settings.qol.compact_debug_hud_preset(), CompactDebugHudPreset::Advanced);
            let adv = ui.render(w, h);
            assert!(adv.len() > drawn.len());
            assert_draws_within_viewport(&adv, w, h);
            for needle in [
                "1% low 9 FPS",
                "4.2 mspt  19.8 TPS",
                "RAM 512/1024 MiB",
                "CPU 9%",
                "GPU Test GPU 55%",
                "VRAM 512/1024 MiB",
                "C 123  E 45",
                "Light B15 S15",
                "Shader megu  Audio ok",
            ] {
                assert!(
                    adv.commands.iter().any(|c| matches!(c,
                        UiCommand::Text { text, .. } if text.contains(needle))),
                    "missing {needle} at {w}x{h} ({anchor:?})"
                );
            }
            assert_non_blank(&rasterize_draw_list(w, h, &adv));
        }
    }
}

#[test]
fn directional_subtitles_render_markers_and_cap_at_four_rows() {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui.hud = megu_client_ui::state::HudState::demo();
    // Six entries: the two oldest must be trimmed to the 4-row cap.
    ui.hud.subtitles = vec![
        HudSubtitle {
            label: "Trimmed A".into(),
            direction: SubtitleDirection::Center,
        },
        HudSubtitle {
            label: "Trimmed B".into(),
            direction: SubtitleDirection::Center,
        },
    ];
    ui.hud.subtitles.extend(demo_subtitles());

    for &(w, h) in &HIT_SIZES {
        ui.settings.qol.show_subtitles = false;
        let baseline = ui.render(w, h);
        ui.settings.qol.show_subtitles = true;
        let drawn = ui.render(w, h);
        assert!(
            drawn.len() > baseline.len(),
            "subtitles drew nothing at {w}x{h}"
        );
        assert_draws_within_viewport(&drawn, w, h);
        assert_non_blank(&rasterize_draw_list(w, h, &drawn));
        for needle in [
            "< Zombie groans",
            "Creeper hiss",
            "Skeleton shoots >",
            "v Witch giggles",
        ] {
            assert!(
                drawn
                    .commands
                    .iter()
                    .any(|c| matches!(c, UiCommand::Text { text, .. } if text == needle)),
                "missing {needle} at {w}x{h}"
            );
        }
        assert!(
            !drawn
                .commands
                .iter()
                .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("Trimmed"))),
            "subtitle rows past the cap leaked at {w}x{h}"
        );
    }
}

#[test]
fn font_covers_ascii_and_fallback() {
    assert_eq!(glyph_for('A').len(), 8);
    // 'A' has ink; ' ' has none; non-ASCII gets the box.
    assert!(glyph_for('A').iter().any(|&b| b != 0));
    assert!(glyph_for(' ').iter().all(|&b| b == 0));
    assert!(glyph_for('あ').iter().any(|&b| b != 0));
    assert_ne!(glyph_for('あ'), glyph_for('A'));
    assert_eq!(text_width("MEGU", 1), 4 * 6);
    assert_eq!(text_width("ab\ncd", 2), 4 * 6);
}

#[test]
fn png_rgba_roundtrip_shape() {
    let (w, h) = (8u32, 4u32);
    let rgba = vec![0xabu8; (w * h * 4) as usize];
    let png = encode_png_rgba(w, h, &rgba);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), w);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), h);
    assert_eq!(png[25], 6); // color type RGBA
    assert!(png.windows(4).any(|c| c == b"IEND"));
    // Mismatched buffer must not emit a corrupt file.
    assert!(encode_png_rgba(w, h, &rgba[..rgba.len() - 1]).is_empty());
}

#[test]
fn tessellation_and_atlas_are_real() {
    let mut list = UiDrawList::new();
    list.fill_rect(
        UiRect::new(0, 0, 64, 32),
        megu_client_ui::draw::UiColor::rgb(255, 0, 0),
    );
    list.text(
        2,
        2,
        1,
        megu_client_ui::draw::UiColor::rgb(255, 255, 255),
        "Hi",
    );
    list.progress_bar(
        UiRect::new(0, 40, 100, 10),
        0.5,
        megu_client_ui::draw::UiColor::rgb(0, 255, 0),
        megu_client_ui::draw::UiColor::rgb(0, 0, 0),
        megu_client_ui::draw::UiColor::rgb(80, 80, 80),
    );
    let mesh = tessellate_draw_list(640, 360, &list);
    assert!(!mesh.vertices.is_empty());
    assert!(mesh.indices.len().is_multiple_of(3));
    // Text produces glyph quads whose UVs differ from the white tile.
    let has_glyph_uv = mesh.vertices.iter().any(|v| v.uv[0] > 0.0 || v.uv[1] > 0.0);
    assert!(has_glyph_uv);

    let atlas = font_atlas_rgba();
    assert_eq!(
        atlas.len(),
        (FONT_ATLAS_WIDTH * FONT_ATLAS_HEIGHT * 4) as usize
    );
    let inked = atlas
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] == 255)
        .count();
    assert!(inked > 500, "atlas has no glyph ink");
}

#[test]
fn draw_commands_match_spec_shape() {
    // The command vocabulary the spec pins down.
    let mut list = UiDrawList::new();
    list.push(UiCommand::FillRect {
        rect: UiRect::new(0, 0, 10, 10),
        color: megu_client_ui::draw::UiColor::rgb(1, 2, 3),
    });
    list.push(UiCommand::BorderRect {
        rect: UiRect::new(0, 0, 10, 10),
        color: megu_client_ui::draw::UiColor::rgb(255, 255, 255),
        thickness: 1,
    });
    list.push(UiCommand::Text {
        // Keep ink beyond the 10×10 fill so the raster check exercises text.
        x: 6,
        y: 0,
        scale: 1,
        color: megu_client_ui::draw::UiColor::rgb(255, 255, 255),
        text: "ok".to_string(),
        shadow: false,
    });
    assert_eq!(list.len(), 3);
    let rgba = rasterize_draw_list(32, 32, &list);
    assert_non_blank(&rgba);
}

#[test]
fn render_into_reuses_draw_list_buffers_and_recycles_text_heaps() {
    let mut ui = UiState::new();
    ui.hud = megu_client_ui::state::HudState::demo();
    ui.navigate(Screen::InGameHud);

    let mut list = UiDrawList::new();
    ui.render_into(1280, 720, &mut list);
    let first_commands = list.commands.clone();
    // The demo HUD emits text and item-icon commands whose string payloads can be recycled.
    let text_count = first_commands
        .iter()
        .filter(|c| matches!(c, UiCommand::Text { .. } | UiCommand::ItemIcon { .. }))
        .count();
    assert!(text_count > 0);

    // Re-render into the same list: commands stay identical and the
    // recycled pool consumed as many heaps as this frame emitted.
    ui.render_into(1280, 720, &mut list);
    assert_eq!(list.commands, first_commands);
    let pool_after_second = list.recycled_text_buffer_count();
    assert!(
        pool_after_second <= text_count,
        "pool holds at most one frame's worth of payloads"
    );

    // Clearing recycles every Text payload; text_str drains them back.
    let cap_before = list.commands.capacity();
    list.clear();
    assert!(list.commands.is_empty());
    assert_eq!(list.commands.capacity(), cap_before);
    assert_eq!(list.recycled_text_buffer_count(), text_count);
    list.text_str(0, 0, 1, megu_client_ui::draw::UiColor::rgb(1, 2, 3), "hud");
    assert_eq!(list.recycled_text_buffer_count(), text_count - 1);
    match &list.commands[0] {
        UiCommand::Text { text, .. } => assert_eq!(text, "hud"),
        other => panic!("expected Text, got {other:?}"),
    }
}

#[test]
fn render_into_matches_render_output_on_every_screen() {
    for &(w, h) in &SIZES {
        let mut ui = UiState::new();
        for screen in all_screens(&mut ui) {
            ui.navigate(screen);
            let allocated = ui.render(w, h);
            let mut reused = UiDrawList::new();
            ui.render_into(w, h, &mut reused);
            assert_eq!(reused.commands, allocated.commands, "{screen:?} at {w}x{h}");
        }
    }
}

// ---------------------------------------------------------------------------
// Integrated ModManager + recipe browser + crafting-conflict overlay (WIRE-UI-1)
// ---------------------------------------------------------------------------

#[test]
fn mod_manager_opens_from_title_and_settings_and_closes_back() {
    let mut ui = UiState::new();
    ui.mod_manager = demo_mod_manager();
    let (w, h) = (1280u32, 720u32);
    ui.render(w, h);

    // Title "Mods & Packs" navigates into the embedded screen.
    let acts = click(&mut ui, WidgetId::TitleMods, w, h);
    assert_eq!(ui.screen, Screen::ModManager);
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::ModManager)]);

    // The sub-screen's own widgets are re-tagged into the unified
    // WidgetId space: search field, filter pills, mod rows, footer Done.
    let list = ui.render(w, h);
    assert!(list.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, .. } if text.starts_with("Mods & Packs")
    )));
    for inner in [
        ModManagerWidgetId::SearchField,
        ModManagerWidgetId::FilterAll,
        ModManagerWidgetId::ModRow(1),
        ModManagerWidgetId::Done,
    ] {
        assert!(
            ui.hit_regions
                .iter()
                .any(|r| r.id == WidgetId::ModManager(inner)),
            "missing ModManager::{inner:?} region"
        );
    }
    assert_hit_regions_within_viewport(&ui.hit_regions, w, h);

    // Embedded widgets are clickable through the router.
    let acts = click(&mut ui, WidgetId::ModManager(ModManagerWidgetId::ModRow(1)), w, h);
    assert!(acts.is_empty());
    assert_eq!(ui.mod_manager.selected_row(), 1);

    // Done backs out to Title through the nav stack.
    let acts = click(&mut ui, WidgetId::ModManager(ModManagerWidgetId::Done), w, h);
    assert_eq!(acts, vec![UiAction::Back]);
    assert_eq!(ui.screen, Screen::Title);

    // Settings chrome opens the dedicated Vanilla Resource Packs screen from
    // the options grid, and Mod Manager via Megu Settings.
    click(&mut ui, WidgetId::TitleSettings, w, h);
    let acts = click(&mut ui, WidgetId::SettingsResourcePacks, w, h);
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::ResourcePacks)]);
    assert_eq!(ui.screen, Screen::ResourcePacks);
    let acts = key(&mut ui, UiKey::Escape);
    assert_eq!(acts, vec![UiAction::Back]);
    assert!(matches!(ui.screen, Screen::Settings(SettingsTab::Video)));

    // Megu Settings footer exposes Mod Manager when the gutter fits all 3 buttons.
    ui.ui_scale = 2;
    click(&mut ui, WidgetId::SettingsMeguSettings, w, h);
    let acts = click(&mut ui, WidgetId::SettingsMods, w, h);
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::ModManager)]);
    assert_eq!(ui.screen, Screen::ModManager);

    // Escape closes via the sub-screen's own Close action.
    let acts = key(&mut ui, UiKey::Escape);
    assert_eq!(acts, vec![UiAction::Back]);
    assert!(matches!(ui.screen, Screen::Settings(_)));
}

#[test]
fn recipe_browser_opens_from_pause_with_machine_tutorial_and_done_back() {
    let mut ui = UiState::new();
    ui.recipe_browser = demo_recipe_browser();
    // Pin GUI scale 1 so the tutorial header has room for the full
    // "Step i/n · title" text — canonical auto scale elides it at 720p.
    ui.ui_scale = 1;
    let (w, h) = (1280u32, 720u32);

    // From in-game: Escape → Pause → open_recipe_browser() (the same
    // programmatic path the removed pause-menu row and mod hotkeys use;
    // the vanilla pause grid no longer hosts a dedicated button).
    ui.navigate(Screen::InGameHud);
    assert_eq!(
        key(&mut ui, UiKey::Escape),
        vec![UiAction::OpenScreen(Screen::Pause)]
    );
    let acts = ui.open_recipe_browser();
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::RecipeBrowser)]);
    assert_eq!(ui.screen, Screen::RecipeBrowser);

    // The sub-screen's widgets are re-tagged, and the native Done
    // chrome sits on top.
    ui.render(w, h);
    for inner in [
        RecipeWidgetId::SearchField,
        RecipeWidgetId::TabMachineTutorials,
        RecipeWidgetId::ItemSlot(0),
    ] {
        assert!(
            ui.hit_regions
                .iter()
                .any(|r| r.id == WidgetId::Recipe(inner)),
            "missing Recipe::{inner:?} region"
        );
    }
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::RecipeBrowserDone)
    );
    assert_hit_regions_within_viewport(&ui.hit_regions, w, h);

    // The 3D MachineTutorial tab renders its isometric scene when loaded.
    let mut scene = MachineTutorialScene::new("Water Wheel");
    scene.add_block(0, 0, 0, UiColor::rgb(120, 80, 40));
    scene.add_block(1, 0, 0, UiColor::rgb(120, 80, 40));
    scene.add_block(0, 1, 0, UiColor::rgb(160, 120, 60));
    scene
        .steps
        .push(MachineTutorialStep::new("power the wheel", "動力", 40));
    ui.recipe_browser.machine_tutorial = Some(scene);
    ui.recipe_browser.tab = BrowserTab::MachineTutorials;
    let list = ui.render(w, h);
    assert!(list.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, .. } if text.contains("Water Wheel")
    )));
    assert!(list.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, .. } if text.contains("power the wheel")
    )));
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::Recipe(RecipeWidgetId::MachineTutorialNext))
    );

    // Done returns to the Pause screen (the nav stack remembers it).
    let acts = click(&mut ui, WidgetId::RecipeBrowserDone, w, h);
    assert_eq!(acts, vec![UiAction::Back]);
    assert_eq!(ui.screen, Screen::Pause);

    // The hotkey helper reaches the same screen.
    let acts = ui.open_recipe_browser();
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::RecipeBrowser)]);
    assert_eq!(ui.screen, Screen::RecipeBrowser);
    assert_eq!(key(&mut ui, UiKey::Escape), vec![UiAction::Back]);
}

#[test]
fn crafting_conflict_overlay_is_zero_clutter_until_two_candidates() {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui.hud = megu_client_ui::state::HudState::demo();
    assert_eq!(ui.hud.crafting_conflict.total_candidates, 0);
    assert!(!ui.hud.crafting_conflict.is_active());

    for &(w, h) in &HIT_SIZES {
        // Zero and one candidates emit nothing at all.
        let baseline = ui.render(w, h);
        assert!(ui.hit_regions.is_empty());
        ui.hud.crafting_conflict.total_candidates = 1;
        let one = ui.render(w, h);
        assert_eq!(
            one, baseline,
            "single candidate emitted commands at {w}x{h}"
        );
        assert!(ui.hit_regions.is_empty());

        // Two or more emit exactly one compact `< k/N >` cycle button.
        ui.hud.crafting_conflict = CraftingConflictOverlay {
            selected_index: 0,
            total_candidates: 3,
        };
        let list = ui.render(w, h);
        assert!(list.commands.iter().any(|c| matches!(
            c,
            UiCommand::Text { text, .. } if text == "< 1/3 >"
        )));
        assert_eq!(ui.hit_regions.len(), 1);
        assert_eq!(ui.hit_regions[0].id, WidgetId::CraftConflictNext);
        assert_hit_regions_within_viewport(&ui.hit_regions, w, h);

        // Clicks cycle with wrap-around.
        assert_eq!(
            click(&mut ui, WidgetId::CraftConflictNext, w, h),
            vec![UiAction::CycleCraftingConflict]
        );
        assert_eq!(ui.hud.crafting_conflict.selected_index, 1);
        ui.hud.crafting_conflict.selected_index = 2;
        click(&mut ui, WidgetId::CraftConflictNext, w, h);
        assert_eq!(ui.hud.crafting_conflict.selected_index, 0);

        // Dropping back to a single candidate removes it again.
        ui.hud.crafting_conflict.total_candidates = 1;
        let after = ui.render(w, h);
        assert!(ui.hit_regions.is_empty());
        assert_eq!(after, baseline);
        ui.hud.crafting_conflict = CraftingConflictOverlay::default();
    }
}

// ---------- CJK / ja_jp glyph coverage ----------

/// Every `ja_jp` screen must render without a single tofu box: every
/// glyph cell emitted to the draw list has real font coverage.
#[test]
fn every_ja_screen_has_zero_tofu_glyphs() {
    use megu_client_ui::draw::glyph_is_covered;
    let mut missing = std::collections::BTreeSet::new();
    let mut ui = UiState::new();
    ui.settings.language = LanguageSetting::Japanese;
    for (w, h) in SIZES {
        for screen in all_screens(&mut ui) {
            ui.screen = screen;
            let list = ui.render(w, h);
            let mut texts = 0usize;
            for cmd in &list.commands {
                if let UiCommand::Text { text, .. } = cmd {
                    texts += 1;
                    for c in text.chars() {
                        if !glyph_is_covered(c) {
                            missing.insert(c);
                        }
                    }
                }
            }
            assert!(texts > 0, "{screen:?} @ {w}x{h} emitted no text at all");
        }
    }
    assert!(
        missing.is_empty(),
        "ja_jp screens emit uncovered chars: {missing:?}"
    );
}

/// Every character class the built-in ja_jp UI uses — hiragana,
/// katakana, CJK punctuation, and a sample of the UI kanji — has a
/// distinct, non-blank, non-fallback bitmap.
#[test]
fn cjk_glyphs_are_distinct_non_blank_and_fullwidth() {
    use megu_client_ui::draw::{glyph_bitmap, glyph_cells, glyph_is_covered};
    let wide = [
        'あ', 'い', 'ん', 'を', 'が', 'ぱ', 'っ', 'ゃ', // hiragana
        'ア', 'イ', 'ン', 'ヲ', 'ガ', 'パ', 'ッ', 'ャ', // katakana
        '、', '。', '・', '「', '」', '『', '』', '【', '】', 'ー', '〜', '！', '？', '（',
        '）', // punctuation
        '設', '定', '日', '本', '語', '画', '面', '音', // kanji used in ja UI
    ];
    let mut seen = std::collections::HashMap::new();
    for &c in &wide {
        assert!(glyph_is_covered(c), "{c:?} falls back to tofu");
        assert_eq!(glyph_cells(c), 2, "{c:?} must be full-width");
        let g = glyph_bitmap(c);
        assert_eq!(g.cells, 2);
        assert!(
            g.tiles.iter().flatten().any(|&b| b != 0),
            "{c:?} rendered as a blank glyph"
        );
        if let Some(prev) = seen.insert(g.tiles, c) {
            panic!("{prev:?} and {c:?} share identical bitmaps");
        }
    }
    // Half-width stays exactly one cell; the fallback box is 1-cell narrow
    // for unassigned narrow codepoints and 2-cell wide for unassigned
    // fullwidth ranges.
    assert_eq!(glyph_cells('A'), 1);
    assert!(glyph_is_covered('A'));
    assert!(!glyph_is_covered('\u{10FF}'));
    assert_eq!(glyph_cells('\u{10FF}'), 1);
    assert!(!glyph_is_covered('鿿'));
    assert_eq!(glyph_cells('鿿'), 2);
}

/// `measure_text_px`/`text_width` advance full-width glyphs at
/// `FULLWIDTH_PX` (12px against the 8px line height) in mixed strings.
#[test]
fn fullwidth_advance_is_near_square() {
    use megu_client_ui::draw::{measure_text_px, text_width, FULLWIDTH_PX};
    assert_eq!(text_width("abc", 1), 18);
    assert_eq!(text_width("abc", 2), 36);
    assert_eq!(text_width("あいう", 1), 3 * FULLWIDTH_PX);
    assert_eq!(text_width("あいう", 2), 6 * FULLWIDTH_PX);
    assert_eq!(text_width("aあb", 1), 12 + FULLWIDTH_PX);
    assert_eq!(measure_text_px("日本語", 1), (3 * FULLWIDTH_PX, 9));
    assert_eq!(measure_text_px("日本語", 2), (6 * FULLWIDTH_PX, 18));
    // Ideographic space advances like every full-width glyph but paints
    // nothing.
    assert_eq!(text_width("　", 1), FULLWIDTH_PX);
}

/// A hand-made Unifont `.hex` pack loads strictly, rasterizes distinct
/// pixels, and honors full-width advances — including a codepoint the
/// built-in font lacks.
#[test]
fn unifont_pack_loads_and_rasters_distinct_glyphs() {
    use megu_client_ui::font_cjk::GlyphAtlas;
    // 8x16 half-width 'A' (Unifont's canonical U+0041 bitmap).
    let a = "0041:0000000018242442427E424242420000";
    // 16x16 full-width box (private-use codepoint built-ins miss).
    let wide = "E000:FFFF80018001800180018001800180018001800180018001800180018001FFFF";
    let atlas = GlyphAtlas::load_unifont_hex(&format!("{a}\n{wide}\n")).unwrap();
    assert_eq!(atlas.glyph_count(), 2);
    assert!(atlas.covers('A'));
    assert!(atlas.covers('\u{E000}'));
    let g = atlas.glyph_bitmap('\u{E000}').unwrap();
    assert_eq!(g.cells, 2);
    let (w, h) = atlas.measure_text_px("A\u{E000}", 1);
    assert_eq!((w, h), (8 + megu_client_ui::draw::FULLWIDTH_PX, 8));
    let (w, h, px) = atlas.rasterize_text_px("A\u{E000}", 1);
    assert_eq!((w, h), (8 + megu_client_ui::draw::FULLWIDTH_PX, 8));
    assert!(px.chunks(4).any(|p| p[3] != 0), "pack rasterized blank");
}

/// Malformed or oversized `.hex` inputs fail closed: `Err`, no panic,
/// and nothing installed.
#[test]
fn unifont_loader_fails_closed_on_bad_input() {
    use megu_client_ui::font_cjk::GlyphAtlas;
    let bad = [
        "0041",                                                                         // no separator
        "0041:",                                  // empty hexbits
        "0041:FF",                                // wrong length
        "0041:0000000018242442427E4242424200000", // 33 digits
        "ZZZZ:0000000018242442427E424242420000",  // non-hex codepoint
        "D800:0000000018242442427E424242420000",  // UTF-16 surrogate (non-scalar)
        "110000:0000000018242442427E424242420000", // above U+10FFFF
        "0041:0000000018242442427G424242420000",  // non-hex digit
        "0041:0000000018242442427E424242420000\n0041:0000000018242442427E424242420000", // duplicate
        &format!("{:200}", 'x'),                  // line over the 135-char bound
    ];
    for input in bad {
        assert!(
            GlyphAtlas::load_unifont_hex(input).is_err(),
            "accepted malformed input {input:?}"
        );
    }
    // Supplementary-plane scalar values (5–6 hex digits, e.g. emoji & CJK Ext-B)
    // are valid in vanilla 1.21.1 UnihexProvider and must load cleanly.
    assert!(GlyphAtlas::load_unifont_hex("10000:0000000018242442427E424242420000").is_ok());
    // Oversized whole input (bound is 16 MiB).
    let huge = "0041:0000000018242442427E424242420000\n".repeat(500_000);
    assert!(GlyphAtlas::load_unifont_hex(&huge).is_err());
}

// ---------------------------------------------------------------------------
// Death & respawn screen
// ---------------------------------------------------------------------------

/// The full UI half of the death loop: `show_death` puts the leaf up,
/// Escape is inert, `Respawn` only enables after vanilla's 20-tick
/// anti-misclick delay, `Respawn` emits `UiAction::PerformRespawn` (the
/// screen stays up for the host's server-recovery sync to clear), and
/// `Title Screen` emits `UiAction::LeaveWorld` + lands on Title.
#[test]
fn death_screen_respawn_and_title_flow() {
    use megu_client_ui::death_screen::{DeathScreenState, DEATH_ENABLE_DELAY_TICKS};

    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.show_death(DeathScreenState {
        cause_message: Some("Tester was slain by Creeper".to_string()),
        score: 340,
        hardcore: false,
        respawn_cooldown_ticks: 0,
    });
    assert_eq!(ui.screen, Screen::Death);

    // The death leaf is absorbing: Escape neither navigates nor emits.
    let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert!(actions.is_empty());
    assert_eq!(ui.screen, Screen::Death);

    // Vanilla locks `respawnButton` for the first 20 ticks: the click that
    // killed the player can never turn into an instant respawn. The Title
    // Screen escape stays live the whole time.
    assert!(!ui.death_buttons_enabled());
    ui.render(1280, 720);
    assert!(
        !ui.hit_regions.iter().any(|r| r.id == WidgetId::DeathRespawn),
        "respawn must stay inert during the anti-misclick delay"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathTitleScreen),
        "the Title Screen escape is never gated"
    );
    for _ in 0..DEATH_ENABLE_DELAY_TICKS {
        ui.tick_death();
    }
    assert!(ui.death_buttons_enabled());

    ui.render(1280, 720);
    let respawn = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::DeathRespawn)
        .copied()
        .expect("respawn button region");
    let actions = ui.handle_input(UiInputEvent::Click {
        x: respawn.rect.x + 2,
        y: respawn.rect.y + 2,
    });
    assert_eq!(actions, vec![UiAction::PerformRespawn]);
    // Still dead: only the host's respawn/health recovery clears it.
    assert_eq!(ui.screen, Screen::Death);

    let title = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::DeathTitleScreen)
        .copied()
        .expect("title button region");
    let actions = ui.handle_input(UiInputEvent::Click {
        x: title.rect.x + 2,
        y: title.rect.y + 2,
    });
    assert_eq!(actions, vec![UiAction::LeaveWorld]);
    assert_eq!(ui.screen, Screen::Title);
}

/// Hardcore deaths are spectate-only: the respawn button renders
/// disabled (no hit region at all) so no `PERFORM_RESPAWN` can leak,
/// and `Title Screen` is the only live control.
#[test]
fn death_screen_hardcore_disables_respawn() {
    use megu_client_ui::death_screen::DeathScreenState;

    let mut ui = UiState::new();
    ui.show_death(DeathScreenState {
        hardcore: true,
        ..DeathScreenState::default()
    });
    ui.render(1280, 720);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathRespawn),
        "hardcore death must not offer a live respawn button"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathTitleScreen),
        "hardcore death keeps the Title Screen escape"
    );

    // Same guarantee while the respawn cooldown ticks. The 20-tick
    // anti-misclick delay is elapsed first so the cooldown is the only
    // gate under test here.
    let mut ui = UiState::new();
    ui.show_death(DeathScreenState {
        respawn_cooldown_ticks: 5,
        ..DeathScreenState::default()
    });
    for _ in 0..megu_client_ui::death_screen::DEATH_ENABLE_DELAY_TICKS {
        ui.tick_death();
    }
    ui.render(1280, 720);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathRespawn),
        "cooldown must disable the respawn button"
    );
    ui.update_death(DeathScreenState::default());
    ui.render(1280, 720);
    assert!(
        ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathRespawn),
        "expired cooldown re-enables respawn"
    );
}

/// `clear_death` lands back on the HUD — the exact transition the window
/// drives when the server's `respawn`/`set_health(>0)` arrives.
#[test]
fn death_screen_clear_returns_to_hud() {
    use megu_client_ui::death_screen::DeathScreenState;

    let mut ui = UiState::new();
    ui.show_death(DeathScreenState::default());
    assert_eq!(ui.screen, Screen::Death);
    ui.clear_death();
    assert_eq!(ui.screen, Screen::InGameHud);
    assert!(ui.death.cause_message.is_none());
}

// ---------- Shaders tab: the live, default-OFF visual toggles ----------

fn world_effects_on(v: &megu_client_ui::state::VisualStyleSettings) -> bool {
    v.world_effects
}
fn camera_micro_motion_on(v: &megu_client_ui::state::VisualStyleSettings) -> bool {
    v.camera_micro_motion
}
fn hybrid_cubic_clouds_on(v: &megu_client_ui::state::VisualStyleSettings) -> bool {
    v.hybrid_cubic_clouds
}
fn stellar_night_sky_on(v: &megu_client_ui::state::VisualStyleSettings) -> bool {
    v.stellar_night_sky
}

/// One Shaders-tab toggle: the `WidgetId` that flips it and the predicate
/// that reads the resulting [`megu_client_ui::state::VisualStyleSettings`]
/// field.
type ShadersVisualToggle = (
    WidgetId,
    fn(&megu_client_ui::state::VisualStyleSettings) -> bool,
);

/// Every toggle `shaders_tab` paints, paired with the `WidgetId` that flips
/// it inside Megu Settings. The retired rows (`3D Blocks & Skins`,
/// `Night Sky`, `3D Flora`, `3D Blocks`) are gone from the page — their
/// config fields survive so old settings files keep parsing, but no widget
/// paints them any more.
const SHADERS_TAB_TOGGLES: [ShadersVisualToggle; 4] = [
    (WidgetId::VisualWorldEffects, world_effects_on),
    (WidgetId::VisualCameraMotion, camera_micro_motion_on),
    (WidgetId::VisualHybridCubicClouds, hybrid_cubic_clouds_on),
    (WidgetId::VisualStellarNightSky, stellar_night_sky_on),
];

/// Every Shaders-tab toggle defaults `false` — including under
/// `MeguNatural`, which owns the preset but must never flip a toggle — and
/// each one flips only its own field through the real click path.
#[test]
fn shaders_tab_toggles_default_off_and_flip_independently_of_preset() {
    let mut ui = UiState::new();
    {
        let v = &ui.settings.visual;
        assert!(!v.world_effects);
        assert!(!v.camera_micro_motion);
        assert!(!v.hybrid_cubic_clouds);
        assert!(!v.stellar_night_sky);
        assert_eq!(v.preset, VisualStylePreset::Vanilla);
    }

    // `MeguNatural` is a style preset, not a bundle: every independent
    // opt-in stays OFF until the player flips it.
    ui.settings.visual.preset = VisualStylePreset::MeguNatural;
    for &(id, read) in &SHADERS_TAB_TOGGLES {
        assert!(!read(&ui.settings.visual), "{id:?} on under MeguNatural");
    }

    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    ui.screen = Screen::Settings(SettingsTab::Shaders);
    let (w, h) = (1280u32, 720u32);
    for (idx, &(id, read)) in SHADERS_TAB_TOGGLES.iter().enumerate() {
        // Bring the row on screen — the list scrolls at the canonical
        // 720p logical viewport — then flip it through the real router.
        ui.scroll_menu(10_000);
        let mut reachable = false;
        for _ in 0..16 {
            ui.render(w, h);
            if has_region(&ui, id) {
                reachable = true;
                break;
            }
            ui.scroll_menu(-20);
        }
        assert!(reachable, "{id:?} unreachable on the Shaders tab");
        assert_eq!(
            click(&mut ui, id, w, h),
            vec![UiAction::SettingsChanged],
            "{id:?} did not toggle"
        );
        assert!(read(&ui.settings.visual), "{id:?} stayed OFF");
        assert_eq!(
            ui.settings.visual.preset,
            VisualStylePreset::MeguNatural,
            "{id:?} must not move the preset"
        );
        // Exactly the toggles flipped so far are ON; every other toggle
        // — and every pre-existing visual setting — is untouched.
        for (j, &(_, other_read)) in SHADERS_TAB_TOGGLES.iter().enumerate() {
            assert_eq!(
                other_read(&ui.settings.visual),
                j <= idx,
                "{:?} independence broken by {id:?}",
                SHADERS_TAB_TOGGLES[j].0
            );
        }
    }
}

/// The four live Shaders toggles stay on Megu's Shaders/Visuals page: the
/// vanilla options grid and every vanilla 1.21.1 sub-screen (Video,
/// Music & Sounds, Controls, Language) must never emit their widgets.
#[test]
fn shaders_tab_toggles_never_leak_onto_vanilla_screens() {
    const SHADERS_IDS: [WidgetId; 4] = [
        WidgetId::VisualWorldEffects,
        WidgetId::VisualCameraMotion,
        WidgetId::VisualHybridCubicClouds,
        WidgetId::VisualStellarNightSky,
    ];
    for &(w, h) in &[(800u32, 480u32), (1280, 720)] {
        let mut ui = UiState::new();

        // The vanilla options grid root.
        click(&mut ui, WidgetId::TitleSettings, w, h);
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        ui.render(w, h);
        for id in SHADERS_IDS {
            assert!(!has_region(&ui, id), "{id:?} on the options grid @{w}x{h}");
        }

        // Every vanilla sub-screen, entered through the grid and fully
        // scrolled so even a bottom-row widget could not hide.
        for tab in [
            SettingsTab::Video,
            SettingsTab::Audio,
            SettingsTab::Controls,
            SettingsTab::Language,
        ] {
            click(&mut ui, WidgetId::OptionsGridTab(tab), w, h);
            assert_eq!(
                ui.settings_layout_mode(),
                SettingsLayoutMode::VanillaSubScreen,
                "{tab:?} did not open its vanilla sub-screen"
            );
            ui.scroll_menu(10_000);
            ui.render(w, h);
            for id in SHADERS_IDS {
                assert!(
                    !has_region(&ui, id),
                    "{id:?} leaked onto the {tab:?} sub-screen @{w}x{h}"
                );
            }
            click(&mut ui, WidgetId::SettingsDone, w, h);
            assert_eq!(
                ui.settings_layout_mode(),
                SettingsLayoutMode::VanillaOptionsGrid
            );
        }

        // Megu's other tabs never emit them either — only Shaders does.
        ui.settings_layout = SettingsLayoutMode::MeguTabbed;
        for tab in [
            SettingsTab::Video,
            SettingsTab::Audio,
            SettingsTab::Qol,
            SettingsTab::FairPlay,
            SettingsTab::Language,
            SettingsTab::Controls,
        ] {
            ui.screen = Screen::Settings(tab);
            ui.render(w, h);
            for id in SHADERS_IDS {
                assert!(
                    !has_region(&ui, id),
                    "{id:?} leaked onto Megu tab {tab:?} @{w}x{h}"
                );
            }
        }
    }
}

/// Inside Megu Settings → Shaders the four toggles paint as full rows at
/// every audited resolution in both languages: hit regions stay inside
/// the viewport and never overlap at every scroll offset, no caption
/// truncates, JA emits no tofu glyphs, and each toggle click-flips only
/// its own field.
#[test]
fn shaders_tab_toggles_layout_clean_in_megu_shaders_tab() {
    use megu_client_ui::draw::glyph_is_covered;
    const AUDIT_SIZES: [(u32, u32); 4] = [(640, 360), (800, 480), (1280, 720), (3840, 2160)];
    for &(w, h) in &AUDIT_SIZES {
        for lang in [LanguageSetting::English, LanguageSetting::Japanese] {
            let mut ui = UiState::new();
            ui.settings.language = lang;
            ui.settings_layout = SettingsLayoutMode::MeguTabbed;
            ui.screen = Screen::Settings(SettingsTab::Shaders);

            // Walk the whole scroll range in row-pitch steps so every
            // painted row — not just the two end frames — is audited for
            // overlaps, truncation and tofu.
            ui.render(w, h);
            ui.scroll_menu(-10_000);
            for _ in 0..16 {
                let list = ui.render(w, h);
                assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
                let truncated = megu_client_ui::layout::truncated_widget_labels(&ui, w, h);
                if w >= 1280 {
                    assert!(
                        truncated.is_empty(),
                        "{w}x{h} {lang:?}: truncated caption: {truncated:?}"
                    );
                } else {
                    assert!(
                        truncated.iter().all(|label| {
                            !label.contains("World Effects")
                                && !label.contains("Camera Motion")
                                && !label.contains("Cubic Clouds")
                                && !label.contains("Stellar Sky")
                        }),
                        "{w}x{h} {lang:?}: toggle truncated: {truncated:?}"
                    );
                }
                if lang == LanguageSetting::Japanese {
                    for cmd in &list.commands {
                        if let UiCommand::Text { text, .. } = cmd {
                            for c in text.chars() {
                                assert!(
                                    glyph_is_covered(c),
                                    "tofu glyph {c:?} in {text:?} @{w}x{h}"
                                );
                            }
                        }
                    }
                }
                ui.scroll_menu(30);
            }

            // The four toggles are the list's last rows; at the smallest
            // audited viewport only a few rows paint at once, so walk the
            // scroll position until each hit region is on screen.
            for &(id, read) in &SHADERS_TAB_TOGGLES {
                ui.scroll_menu(10_000);
                let mut reachable = false;
                for _ in 0..16 {
                    ui.render(w, h);
                    assert_hit_regions_within_viewport(&ui.hit_regions, w, h);
                    if has_region(&ui, id) {
                        reachable = true;
                        break;
                    }
                    ui.scroll_menu(-20);
                }
                assert!(reachable, "{id:?} unreachable @{w}x{h} {lang:?}");
                assert!(!read(&ui.settings.visual));
                assert_eq!(
                    click(&mut ui, id, w, h),
                    vec![UiAction::SettingsChanged],
                    "{id:?} click failed @{w}x{h} {lang:?}"
                );
                assert!(read(&ui.settings.visual), "{id:?} did not flip @{w}x{h}");
                assert_eq!(
                    click(&mut ui, id, w, h),
                    vec![UiAction::SettingsChanged]
                );
                assert!(!read(&ui.settings.visual), "{id:?} did not flip back");
            }
        }
    }
}
