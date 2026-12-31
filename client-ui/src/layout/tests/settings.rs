// SPDX-License-Identifier: LGPL-3.0-or-later
//! Settings frame, tabs, key binds and advancements regressions.

use std::borrow::Cow;
use crate::state::{
    KeyBindsView, Screen, SettingsLayoutMode, SettingsTab, UiAction, UiInputEvent, UiLang, WidgetId,
};
use crate::draw::{UiRect, palette as pal, UiCommand};
use crate::qol_helpers::KeyBindings;
use super::*;
use crate::layout::settings_rows::{
    ACCESSIBILITY_OPTS, CHAT_OPTS, ONLINE_OPTS, SKIN_CUSTOMIZATION_OPTS,
};

#[test]
fn key_labels_borrow_and_only_numpad_allocates() {
    // The Controls tab is rebuilt every frame: every fixed label and the
    // `KeyW`/`Digit3` fast paths borrow, so only `Numpad*` builds a string.
    for raw in [
        "KeyW",
        "Digit3",
        "Escape",
        "Enter",
        "ShiftLeft",
        "ControlRight",
        "ArrowUp",
        "Slash",
        "MouseLeft",
        "UnmappedBind",
    ] {
        let label = format_key_label(raw, UiLang::En);
        assert!(matches!(label, Cow::Borrowed(_)), "{raw} allocated");
    }
    assert_eq!(format_key_label("KeyW", UiLang::En), "W");
    assert_eq!(format_key_label("Digit3", UiLang::En), "3");
    assert_eq!(format_key_label("ShiftLeft", UiLang::En), "L-Shift");
    assert_eq!(format_key_label("ArrowLeft", UiLang::Ja), "左");
    assert_eq!(format_key_label("Slash", UiLang::En), "/");
    assert_eq!(format_key_label("UnmappedBind", UiLang::En), "UnmappedBind");
    assert_eq!(format_key_label("Numpad4", UiLang::En), "Num4");
    assert!(matches!(
        format_key_label("Numpad4", UiLang::En),
        Cow::Owned(_)
    ));
}

#[test]
fn settings_tabs_own_their_widget_ids() {
    for (w, h) in [(1280u32, 720u32), (640u32, 360u32)] {
        // Render all five Megu tabs once each; bucket every hit region by
        // the tab that emitted it.
        let mut hits: Vec<(SettingsTab, WidgetId)> = Vec::new();
        for tab in SettingsTab::ALL {
            let mut ui = menu_state(UiLang::En, Screen::Settings(tab));
            ui.ui_scale = ((h / 270).clamp(1, 4)) as u8;
            let (_, regions) = layout_screen(&ui, w, h);
            hits.extend(regions.iter().map(|r| (tab, r.id)));
        }
        let tabs_of = |pred: &dyn Fn(WidgetId) -> bool| -> Vec<SettingsTab> {
            let mut seen: Vec<SettingsTab> = hits
                .iter()
                .filter(|(_, id)| pred(*id))
                .map(|(tab, _)| *tab)
                .collect();
            seen.dedup();
            seen
        };
        // Megu Video extras belong to Megu Video alone — and ZERO vanilla
        // Minecraft video/audio/subtitles/controls/language settings may
        // leak into any Megu Settings tab!
        for id in [
            WidgetId::VideoPreset,
            WidgetId::VideoLod,
            WidgetId::VideoGpuBackend,
            WidgetId::VideoFpsField,
            WidgetId::VideoDynamicLights,
        ] {
            assert_eq!(
                tabs_of(&|i| i == id),
                [SettingsTab::Video],
                "{id:?} must render only on Megu Video at {w}x{h}"
            );
        }
        for vanilla_id in [
            WidgetId::VideoFullscreen,
            WidgetId::VideoGamma,
            WidgetId::VideoGuiScale,
            WidgetId::VideoEntityShadows,
            WidgetId::VideoClouds,
            WidgetId::VideoViewDistance,
            WidgetId::VideoVsync,
            WidgetId::AudioMaster,
            WidgetId::AudioMusic,
            WidgetId::AudioDirectional,
            WidgetId::QolSubtitles,
            WidgetId::ControlSensitivity,
            WidgetId::VideoInvertY,
            WidgetId::LanguageChoice,
        ] {
            assert!(
                tabs_of(&|i| i == vanilla_id).is_empty(),
                "Vanilla setting {vanilla_id:?} leaked into Megu Settings at {w}x{h}"
            );
        }
        assert!(
            tabs_of(&|i| matches!(i, WidgetId::ControlKey(_) | WidgetId::LanguageLocale(_)))
                .is_empty(),
            "Vanilla Controls/Language widgets leaked into Megu Settings at {w}x{h}"
        );
        // The relocated built-ins and Compact Debug HUD chips are QoL-only.
        assert_eq!(
            tabs_of(&|i| matches!(i, WidgetId::QolBuiltin(_))),
            [SettingsTab::Qol],
            "QolBuiltin leaked off the QoL tab at {w}x{h}"
        );
        assert_eq!(
            tabs_of(&|i| matches!(i, WidgetId::CompactDebugHudSegment(_))),
            [] as [SettingsTab; 0],
            "CompactDebugHudSegment rendered with Compact Debug HUD off at {w}x{h}"
        );
        // Vanilla sub-screens still own their vanilla widgets.
        for (tab, required) in [
            (SettingsTab::Video, WidgetId::VideoFullscreen),
            (SettingsTab::Video, WidgetId::VideoGamma),
            (SettingsTab::Video, WidgetId::VideoGuiScale),
            (SettingsTab::Video, WidgetId::VideoEntityShadows),
            (SettingsTab::Video, WidgetId::VideoClouds),
            (SettingsTab::Controls, WidgetId::ControlSensitivity),
            (SettingsTab::Controls, WidgetId::VideoInvertY),
        ] {
            let mut ui = menu_state(UiLang::En, Screen::Settings(tab));
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
            ui.ui_scale = ((h / 270).clamp(1, 4)) as u8;
            let (_, regions) = layout_screen(&ui, w, h);
            assert!(
                regions.iter().any(|r| r.id == required),
                "{required:?} missing from Vanilla {tab:?} sub-screen at {w}x{h}"
            );
        }
        let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Language));
        ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        ui.ui_scale = ((h / 270).clamp(1, 4)) as u8;
        let (_, regions) = layout_screen(&ui, w, h);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r.id, WidgetId::LanguageLocale(_))),
            "LanguageLocale rows missing from Vanilla Language sub-screen at {w}x{h}"
        );
        // With Compact Debug HUD on, its chips still belong to QoL alone.
        let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Qol));
        ui.ui_scale = ((h / 270).clamp(1, 4)) as u8;
        ui.settings.qol.compact_debug_hud.enabled = true;
        let (_, regions) = layout_screen(&ui, w, h);
        assert!(
            regions
                .iter()
                .any(|r| matches!(r.id, WidgetId::CompactDebugHudSegment(_))),
            "CompactDebugHudSegment missing on QoL with Compact Debug HUD on at {w}x{h}"
        );
    }
    // The chips never render outside QoL even when enabled.
    for tab in SettingsTab::ALL {
        let mut ui = menu_state(UiLang::En, Screen::Settings(tab));
        ui.settings.qol.compact_debug_hud.enabled = true;
        let (_, regions) = layout_screen(&ui, 1280, 720);
        if tab == SettingsTab::Qol {
            continue;
        }
        assert!(
            !regions
                .iter()
                .any(|r| matches!(r.id, WidgetId::CompactDebugHudSegment(_))),
            "CompactDebugHudSegment leaked onto {tab:?}"
        );
    }
}

/// The vanilla grid emits the FOV slider, the four implemented
/// category buttons, Resource Packs, the footer's `Megu Settings...`
/// entry and `Done` — with no tab-strip ids, no Megu-only rows and no
/// overlapping or truncated widgets — in both locales at 800x480,
/// 1280x720 and a narrow 1024x768 window (which resolves to 342
/// logical px and must fall back to the short Megu caption).
#[test]
fn vanilla_options_grid_layout_is_clean_both_locales() {
    for lang in [UiLang::En, UiLang::Ja] {
        for (w, h) in [(800u32, 480u32), (1024, 768), (1280, 720)] {
            // A `Settings` entry point opens the grid root by itself;
            // pin that default instead of forcing the mode.
            let mut ui = menu_state(lang, Screen::Settings(SettingsTab::Video));
            ui.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
            let tag = format!("{lang:?} {w}x{h}");
            let (draw, regions) = layout_screen(&ui, w, h);
            let texts: Vec<&str> = draw
                .commands
                .iter()
                .filter_map(|c| match c {
                    UiCommand::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| *t == "Options" || *t == "オプション"),
                "{tag}: missing options.title header in {texts:?}"
            );
            // Every grid caption is a real glyph — the grid is the one
            // surface `menu_screens()` no longer reaches, so its ja_jp
            // strings are covered here.
            for text in &texts {
                for c in text.chars() {
                    assert!(
                        crate::draw::glyph_is_covered(c),
                        "{tag}: uncovered glyph {c:?} in {text:?}"
                    );
                }
            }
            // Vanilla's `FOV` slider, the four implemented categories,
            // the pack manager, Megu's single entry and `Done`.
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
                    regions.iter().any(|r| r.id == id),
                    "{tag}: missing {id:?} region"
                );
            }
            // Zero Megu tab strip and zero Megu-only chrome: every
            // extra lives behind `Megu Settings...`.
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
                WidgetId::VideoFpsField,
            ] {
                assert!(
                    !regions.iter().any(|r| r.id == id),
                    "{tag}: {id:?} leaked onto the vanilla options grid"
                );
            }
            // Grid widgets never overlap each other, and the whole
            // hit set stays inside the viewport.
            let grid_rects: Vec<UiRect> = regions
                .iter()
                .filter(|r| {
                    matches!(
                        r.id,
                        WidgetId::OptionsFov
                            | WidgetId::OptionsGridTab(_)
                            | WidgetId::SettingsMeguSettings
                    )
                })
                .map(|r| r.rect)
                .collect();
            for (i, a) in grid_rects.iter().enumerate() {
                for b in &grid_rects[i + 1..] {
                    assert!(
                        !a.intersects(*b),
                        "{tag}: grid widgets overlap: {a:?} vs {b:?}"
                    );
                }
            }
            for r in &regions {
                assert!(
                    r.rect.x >= 0
                        && r.rect.y >= 0
                        && r.rect.right() <= w as i32
                        && r.rect.bottom() <= h as i32,
                    "{tag}: region outside the viewport: {r:?}"
                );
            }
            assert!(
                truncated_widget_labels(&ui, w, h).is_empty(),
                "{tag}: truncated labels: {:?}",
                truncated_widget_labels(&ui, w, h)
            );
        }
    }
}

/// The five vanilla sub-screens' row tables must list their options
/// in the shipped order — `fri.m()` (`cmy.values()` then main
/// hand), `frf.m()` (the server-listing toggle; vanilla's
/// `RealmsNotifications` row is `RealmsAvailability`-gated and Megu has no
/// Realms client, so it is absent instead of dead),
/// `frb.m()` and `fra.m()` getter sequences.
#[test]
fn vanilla_sub_screen_option_order_matches_jar() {
    use crate::vanilla_options::VanillaOpt as V;
    assert_eq!(
        SKIN_CUSTOMIZATION_OPTS.as_slice(),
        &[
            V::SkinPart(0),
            V::SkinPart(1),
            V::SkinPart(2),
            V::SkinPart(3),
            V::SkinPart(4),
            V::SkinPart(5),
            V::SkinPart(6),
            V::MainHand,
        ]
    );
    assert_eq!(ONLINE_OPTS.as_slice(), &[V::AllowServerListing]);
    assert_eq!(
        CHAT_OPTS.as_slice(),
        &[
            V::ChatVisibility,
            V::ChatColors,
            V::ChatLinks,
            V::ChatLinksPrompt,
            V::ChatOpacity,
            V::TextBackgroundOpacity,
            V::ChatScale,
            V::ChatLineSpacing,
            V::ChatDelay,
            V::ChatWidth,
            V::ChatHeightFocused,
            V::ChatHeightUnfocused,
            V::Narrator,
            V::AutoSuggestCommands,
            V::HideMatchedNames,
            V::ReducedDebugInfo,
            V::OnlyShowSecureChat,
        ]
    );
    assert_eq!(
        ACCESSIBILITY_OPTS.as_slice(),
        &[
            V::Narrator,
            V::ShowSubtitles,
            V::HighContrast,
            V::AutoJump,
            V::MenuBackgroundBlurriness,
            V::TextBackgroundOpacity,
            V::TextBackgroundOnly,
            V::ChatOpacity,
            V::ChatLineSpacing,
            V::ChatDelay,
            V::NotificationDisplayTime,
            V::ViewBobbing,
            V::ToggleCrouch,
            V::ToggleSprint,
            V::ScreenEffectScale,
            V::FovEffectScale,
            V::DarknessEffectScale,
            V::DamageTiltStrength,
            V::GlintSpeed,
            V::GlintStrength,
            V::HideLightningFlashes,
            V::DarkMojangStudiosBackground,
            V::PanoramaScrollSpeed,
            V::HideSplashTexts,
            V::NarratorHotkey,
            V::ForceUnicodeFont,
            V::JapaneseGlyphVariants,
        ]
    );
}

// -------------------------------------------------------------------
// Controls → Key Binds (generic vanilla + mod rebinding)
// -------------------------------------------------------------------

#[test]
fn key_binds_list_groups_mod_binds_and_flags_cross_vanilla_conflicts() {
    let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Controls));
    ui.keybinds = KeyBindings::vanilla_defaults();
    ui.register_mod_keybinds(&[jetpack_descriptor()]);
    ui.keybinds_view = KeyBindsView::Binds;
    // The mod rows register after the vanilla set, so the tail of the list
    // is where they land; scroll there before measuring.
    let _ = ui.render(1280, 720);
    ui.scroll_menu(10_000);
    let (draw, regions) = layout_screen(&ui, 1280, 720);
    let texts: Vec<&str> = draw
        .commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"Zzzmod"),
        "mod category header missing: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("toggle_jetpack")),
        "mod bind row missing: {texts:?}"
    );
    let rows = ui.keybind_row_order();
    let index = rows
        .iter()
        .position(|id| id == "key.zzzmod.toggle_jetpack")
        .expect("mod row registered");
    assert!(regions.iter().any(|region| region.id == WidgetId::KeyBindRow(index)));
    assert!(regions
        .iter()
        .any(|region| region.id == WidgetId::KeyBindReset(index)));
    assert!(regions
        .iter()
        .any(|region| region.id == WidgetId::KeyBindResetAll));
    assert!(regions.iter().any(|region| region.id == WidgetId::KeyBindBack));

    // Taking a vanilla key paints the row red with the `[!]` badge.
    let mut conflicted = ui.clone();
    assert!(conflicted.rebind_key("key.zzzmod.toggle_jetpack", "W"));
    let (draw, _) = layout_screen(&conflicted, 1280, 720);
    let mut warning_text = false;
    let mut red_border = false;
    for command in &draw.commands {
        match command {
            // The mod row is the one on screen at max scroll: its caption
            // carries the `[!]` conflict badge in the warning palette.
            UiCommand::Text { text, color, .. }
                if *color == pal::WARNING && text.contains("[!]") =>
            {
                warning_text = true;
            }
            UiCommand::BorderRect { color, .. } if *color == pal::WARNING => {
                red_border = true;
            }
            _ => {}
        }
    }
    assert!(warning_text, "conflicting row must paint in the warning palette");
    assert!(red_border, "conflicting key cell must be outlined");
}

#[test]
fn controls_overview_keeps_its_shipped_bind_grid() {
    // The overview half of the Controls page must not grow the Key Binds
    // list: the shipped two-column preview and its `Key Binds...` entry
    // stay exactly where they were.
    let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Controls));
    ui.keybinds = KeyBindings::vanilla_defaults();
    ui.keybinds_view = KeyBindsView::Overview;
    // Unscrolled: row 0 carries the `Key Binds...` entry beside the bind
    // preview, and no Key Binds list widget exists on this surface.
    let _ = ui.render(1280, 720);
    let (_draw, regions) = layout_screen(&ui, 1280, 720);
    assert!(regions.iter().any(|region| region.id == WidgetId::ControlKeyBinds));
    assert!(regions
        .iter()
        .any(|region| matches!(region.id, WidgetId::ControlKey(_))));
    assert!(!regions
        .iter()
        .any(|region| matches!(region.id, WidgetId::KeyBindRow(_))));
}

/// Vanilla `AbstractSliderButton` capture semantics: a press on a track sets
/// the value from `x` *and* captures the pointer, `mouseDragged` keeps feeding
/// the same mapping (even when the pointer leaves the track's vertical band),
/// and `mouseReleased` ends the drag so the value stops moving.
///
/// The click and the drag go through one helper
/// (`UiState::set_slider_track`), which is what this pins: two mappings would
/// let the same pointer position resolve to two values.
#[test]
fn slider_click_and_drag_share_one_mapping_and_release_ends_the_drag() {
    let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Video));
    // The vanilla options grid root carries the `[FOV | Online...]` header row.
    ui.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
    ui.ui_scale = 1;
    let (w, h) = (1280u32, 720u32);
    let _ = ui.render(w, h);
    let fov = ui
        .hit_regions
        .iter()
        .find(|region| region.id == WidgetId::OptionsFov)
        .copied()
        .expect("the options grid paints the FOV slider");

    let track_x = |frac: f32| fov.rect.x + (fov.rect.w as f32 * frac) as i32;
    let inside_y = fov.rect.y + fov.rect.h as i32 / 2;

    // Press: value from the click x, pointer captured.
    let pressed = ui.handle_input(UiInputEvent::Click {
        x: track_x(0.25),
        y: inside_y,
    });
    assert!(pressed.contains(&UiAction::SettingsChanged));
    assert_eq!(ui.pointer_capture, Some(WidgetId::OptionsFov));
    let at_quarter = ui.settings.fov_deg;
    assert!(at_quarter > 30, "a quarter along the track is not the floor");

    // Drag: continuous updates while captured, far above the track band.
    let dragged = ui.handle_input(UiInputEvent::MouseMove {
        x: track_x(0.75),
        y: fov.rect.y - 300,
    });
    assert!(dragged.contains(&UiAction::SettingsChanged));
    assert!(
        ui.settings.fov_deg > at_quarter,
        "drag must keep raising the value, got {}",
        ui.settings.fov_deg
    );

    // Same position, same value: the drag and the click cannot diverge.
    ui.handle_input(UiInputEvent::MouseMove {
        x: track_x(0.25),
        y: fov.rect.y - 300,
    });
    assert_eq!(ui.settings.fov_deg, at_quarter);

    // Release: the capture is dropped and further motion is inert.
    ui.pointer_up(track_x(0.75), inside_y);
    assert_eq!(ui.pointer_capture, None);
    let released = ui.settings.fov_deg;
    let moved = ui.handle_input(UiInputEvent::MouseMove {
        x: track_x(0.9),
        y: inside_y,
    });
    assert!(moved.is_empty(), "a released track must not adjust");
    assert_eq!(ui.settings.fov_deg, released);
}

#[test]
fn audio_sliders_drag_continuously_with_vanilla_release_sound_and_inset() {
    let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Audio));
    ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
    ui.ui_scale = 2;
    let _ = ui.render(1280, 720);
    let master = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::AudioMaster)
        .copied()
        .expect("AudioMaster slider must be painted");
    let mid_y = master.rect.y + master.rect.h as i32 / 2;

    // Vanilla AbstractSliderButton: silent on press, handle inset = 4 * scale (8px at 2x)
    ui.clear_step_side_effects();
    let _ = ui.handle_input(UiInputEvent::Click {
        x: master.rect.x + 8,
        y: mid_y,
    });
    assert_eq!(ui.settings.audio.master, 0);
    assert!(
        ui.side_effects.sounds.is_empty(),
        "Vanilla AbstractSliderButton.playDownSound is silent on press"
    );
    assert_eq!(ui.pointer_capture, Some(WidgetId::AudioMaster));

    // Drag to right handle stop (x + w - 8) -> exact 100%, still silent during drag
    let _ = ui.handle_input(UiInputEvent::MouseMove {
        x: master.rect.right() - 8,
        y: mid_y - 120,
    });
    assert_eq!(ui.settings.audio.master, 100);
    assert!(ui.side_effects.sounds.is_empty());

    // Release -> emits Vanilla ui.button.click confirmation sound
    let _ = ui.pointer_up(master.rect.right() - 8, mid_y);
    assert_eq!(ui.pointer_capture, None);
    assert_eq!(ui.side_effects.sounds.len(), 1);
    assert_eq!(ui.side_effects.sounds[0].event, "minecraft:ui.button.click");
}

#[test]
fn options_scrollbar_clicks_and_drags_smoothly() {
    let mut ui = menu_state(UiLang::En, Screen::Settings(SettingsTab::Video));
    ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
    ui.ui_scale = 2;
    let _ = ui.render(1280, 720);
    let bar = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::SettingsScrollbar)
        .copied()
        .expect("VideoSettingsScreen must expose interactive SettingsScrollbar");

    let _ = ui.handle_input(UiInputEvent::Click {
        x: bar.rect.x + 2,
        y: bar.rect.bottom() - 2,
    });
    assert_eq!(ui.pointer_capture, Some(WidgetId::SettingsScrollbar));
    let at_bottom = ui.menu_scroll.settings_video;
    assert!(at_bottom > 0, "clicking bottom of scrollbar must scroll down");

    // Drag horizontally outside the bar back to the top -> scrolls to 0
    let _ = ui.handle_input(UiInputEvent::MouseMove {
        x: bar.rect.x - 100,
        y: bar.rect.y,
    });
    assert_eq!(ui.menu_scroll.settings_video, 0);
    let _ = ui.pointer_up(bar.rect.x - 100, bar.rect.y);
    assert_eq!(ui.pointer_capture, None);
}

#[test]
fn pause_open_to_lan_and_options_credits_navigate_live() {
    let mut ui = menu_state(UiLang::En, Screen::Pause);
    let _ = ui.render(1280, 720);
    let lan = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::PauseInvite)
        .copied()
        .expect("Pause Open to LAN button");
    let _ = ui.handle_input(UiInputEvent::Click {
        x: lan.rect.x + 4,
        y: lan.rect.y + 4,
    });
    assert_eq!(ui.screen, Screen::ShareToLan);
    let _ = ui.render(1280, 720);
    let cancel = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::ShareToLanCancel)
        .copied()
        .expect("ShareToLan Cancel button");
    let _ = ui.handle_input(UiInputEvent::Click {
        x: cancel.rect.x + 4,
        y: cancel.rect.y + 4,
    });
    assert_eq!(ui.screen, Screen::Pause);

    // Options -> Credits & Attribution -> Done
    let mut opt = menu_state(UiLang::En, Screen::Settings(SettingsTab::Video));
    opt.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
    let _ = opt.render(1280, 720);
    let cred = opt
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::OptionsCreditsAndAttribution)
        .copied()
        .expect("Options Credits & Attribution button");
    let _ = opt.handle_input(UiInputEvent::Click {
        x: cred.rect.x + 4,
        y: cred.rect.y + 4,
    });
    assert_eq!(opt.screen, Screen::CreditsAndAttribution);
    let _ = opt.render(1280, 720);
    let done = opt
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::CreditsDone)
        .copied()
        .expect("Credits Done button");
    let _ = opt.handle_input(UiInputEvent::Click {
        x: done.rect.x + 4,
        y: done.rect.y + 4,
    });
    assert_eq!(opt.screen, Screen::Settings(SettingsTab::Video));
}
