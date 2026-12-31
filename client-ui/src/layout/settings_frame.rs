// SPDX-License-Identifier: LGPL-3.0-or-later
//! Settings frame: tab strip, scrolled viewport, vanilla options grid,
//! sub-screens, and the shared footer bands.

use crate::state::{SettingsLayoutMode, SettingsTab, UiState, VanillaPage, WidgetId, tr};
use crate::draw::{UiColor, palette as pal, text_width};
use super::*;

/// Size the settings-footer button group to fit `side` pixels: each
/// button gets its caption plus 8 px of chrome (100 px cap), and trailing
/// buttons drop off until the whole row fits — so a squeezed gutter
/// loses whole buttons instead of truncating captions.
pub(crate) fn pack_footer_buttons<'a>(
    items: &[(WidgetId, &'a str, bool)],
    side: i32,
    gap: i32,
) -> Vec<(WidgetId, &'a str, bool, i32)> {
    let mut buttons: Vec<(WidgetId, &'a str, bool, i32)> = items
        .iter()
        .map(|&(id, label, enabled)| {
            (
                id,
                label,
                enabled,
                (text_width(label, 1) as i32 + 8).clamp(24, 100),
            )
        })
        .collect();
    let total = |buttons: &[(WidgetId, &'a str, bool, i32)]| -> i32 {
        buttons.iter().map(|b| b.3).sum::<i32>() + gap * (buttons.len() as i32 - 1).max(0)
    };
    while !buttons.is_empty() && total(&buttons) > side {
        buttons.pop();
    }
    buttons
}

/// Scroll offset of the options viewport for `tab`, shared by Megu's
/// tabbed pages and the vanilla 1.21.1 sub-screens.
pub(crate) fn settings_scroll(state: &UiState, tab: SettingsTab) -> usize {
    match tab {
        SettingsTab::Video => state.menu_scroll.settings_video,
        SettingsTab::Audio => state.menu_scroll.settings_audio,
        SettingsTab::Shaders => state.menu_scroll.settings_shaders,
        SettingsTab::Qol => state.menu_scroll.settings_qol,
        SettingsTab::FairPlay => state.menu_scroll.settings_fairplay,
        SettingsTab::Language => state.menu_scroll.settings_language,
        SettingsTab::Controls => state.menu_scroll.settings_controls,
        SettingsTab::SkinCustomization => state.menu_scroll.settings_skin_customization,
        SettingsTab::Online => state.menu_scroll.settings_online,
        SettingsTab::ChatSettings => state.menu_scroll.settings_chat,
        SettingsTab::AccessibilitySettings => state.menu_scroll.settings_accessibility,
        SettingsTab::Telemetry => state.menu_scroll.settings_telemetry,
    }
}

/// Vanilla scroller: a 6px column right of the row rectangle, thumb sized
/// like `AbstractSelectionList`'s (h² / content, 32px floor), using
/// `widget/scroller_background` and `widget/scroller` sprites when packed.
pub(crate) fn settings_scroller(ctx: &mut Ctx, list_top: i32, band_top: i32, scroll: i32) {
    let cx = ctx.w / 2;
    let max_scroll = ctx.state.active_menu_scroll_limit(ctx.w, ctx.h) as i32;
    let track_x = cx + OPT_ROW_W / 2 + OPT_SCROLL_GAP;
    let track_h = (band_top - list_top).max(0);
    if max_scroll > 0 && track_h >= 18 && track_x + OPT_SCROLL_W <= ctx.w {
        let track_r = lr(track_x, list_top, OPT_SCROLL_W, track_h);
        let bg_sprite = megu_core::ui_contract::SpriteId::ScrollerBackground;
        if ctx.gui_atlas.is_some_and(|a| a.has(bg_sprite)) {
            if let Some(v) = ctx.vis(track_r) {
                ctx.list
                    .sprite_scaled(ctx.phys(v), bg_sprite, ctx.s.max(1) as u32);
            }
        } else {
            ctx.fill(track_x, list_top, OPT_SCROLL_W, track_h, UiColor::rgb(0, 0, 0));
        }
        let (thumb_y, thumb_h) =
            crate::vanilla_components::controls::scrollbar_thumb(list_top, track_h, max_scroll, scroll);
        let thumb_r = lr(track_x, thumb_y, OPT_SCROLL_W, thumb_h);
        let sc_sprite = megu_core::ui_contract::SpriteId::Scroller;
        if ctx.gui_atlas.is_some_and(|a| a.has(sc_sprite)) {
            if let Some(v) = ctx.vis(thumb_r) {
                ctx.list
                    .sprite_scaled(ctx.phys(v), sc_sprite, ctx.s.max(1) as u32);
            }
        } else {
            ctx.fill(track_x, thumb_y, OPT_SCROLL_W, thumb_h, UiColor::rgb(128, 128, 128));
            ctx.fill(
                track_x,
                thumb_y,
                OPT_SCROLL_W - 1,
                thumb_h - 1,
                UiColor::rgb(192, 192, 192),
            );
        }
        ctx.regions.push(HitRegion {
            id: WidgetId::SettingsScrollbar,
            rect: ctx.phys(track_r),
            modal: false,
        });
    }
}

pub(crate) fn settings(ctx: &mut Ctx, active: SettingsTab) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    // Settings is a two-level stack, exactly like vanilla's
    // `OptionsScreen` → `OptionsSubScreen`: the grid is the root, and a
    // vanilla sub-screen (or Megu's extras screen) sits above it. Only
    // the four vanilla categories own a vanilla sub-screen; shaders,
    // QoL and fair-play are Megu pages and stay on the tab strip.
    match ctx.state.settings_layout_mode() {
        SettingsLayoutMode::VanillaOptionsGrid => {
            settings_vanilla_options(ctx);
            return;
        }
        SettingsLayoutMode::VanillaSubScreen => {
            if let Some(page) = VanillaPage::of(active) {
                settings_vanilla_sub(ctx, page);
                return;
            }
        }
        SettingsLayoutMode::MeguTabbed => {}
    }

    // Megu's extras screen: one plain-font title on the 33px band.
    ctx.ctext(
        cx,
        (OPT_HEADER_H - 8) / 2,
        1,
        pal::TEXT,
        tr(lang, "Megu Settings", "Megu 設定"),
    );

    // Tab strip: Megu's stand-in for vanilla's grid of options-screen
    // buttons. It keeps vanilla button metrics (20px tall, 4px gutter, a
    // 150px cell whenever seven of those fit) and sits on the header band's
    // lower edge so the options list below keeps vanilla's row rhythm.
    let gap = 4;
    let tabs = SettingsTab::ALL.len() as i32;
    let strip_y = OPT_HEADER_H;
    let band_top = ctx.h - OPT_FOOTER_H;
    let tw = OPT_W.min((ctx.w - 8 - gap * (tabs - 1)) / tabs).max(10);
    let strip_x = cx - (tabs * (tw + gap) - gap) / 2;
    if strip_y + OPT_H <= band_top {
        for (index, tab) in SettingsTab::ALL.into_iter().enumerate() {
            let id = match tab {
                SettingsTab::Video => WidgetId::TabVideo,
                SettingsTab::Audio => WidgetId::TabAudio,
                SettingsTab::Shaders => WidgetId::TabShaders,
                SettingsTab::Qol => WidgetId::TabQol,
                SettingsTab::FairPlay => WidgetId::TabFairPlay,
                SettingsTab::Language => WidgetId::TabLanguage,
                SettingsTab::Controls => WidgetId::TabControls,
                // The five vanilla-only pages never appear in `ALL`, but
                // the match stays exhaustive: a stale id still routes to
                // its options-grid cell.
                tab => WidgetId::OptionsGridTab(tab),
            };
            let r = lr(strip_x + index as i32 * (tw + gap), strip_y, tw, OPT_H);
            ctx.button(id, r, tab.label(lang), true);
            if tab == active {
                // Which sub-screen is open: one accent line under the tab, the
                // only chrome vanilla's buttons would not have.
                ctx.fill(r.x + 1, r.y + OPT_H - 1, tw - 2, 1, pal::ACCENT);
            }
        }
    }

    // Options-list viewport: rows start one inset below the strip and stop
    // at the footer band, framed by Vanilla `menu_list_background` and 2px
    // header/footer separators.
    let list_top = strip_y + OPT_H + gap;
    ctx.list_chrome(list_top, band_top);
    let scroll = settings_scroll(ctx.state, active)
        .min(ctx.state.active_menu_scroll_limit(ctx.w, ctx.h)) as i32;
    ctx.band_top = band_top;
    ctx.clip_top = list_top;
    let y0 = list_top + OPT_ROW_INSET - scroll;
    match active {
        SettingsTab::Video => video_tab(ctx, y0),
        SettingsTab::Audio => audio_tab(ctx, y0),
        SettingsTab::Shaders => shaders_tab(ctx, y0),
        SettingsTab::Qol => qol_tab(ctx, y0),
        SettingsTab::FairPlay => fairplay_tab(ctx, y0),
        SettingsTab::Language => language_tab(ctx, y0),
        SettingsTab::Controls => controls_tab(ctx, y0),
        // The five vanilla-only pages always open `VanillaSubScreen`;
        // this arm only keeps the match exhaustive for a stale state.
        tab => {
            if let Some(page) = VanillaPage::of(tab) {
                vanilla_opt_page_rows(ctx, page, y0);
            }
        }
    }
    ctx.clip_top = 0;
    ctx.band_top = i32::MAX;

    settings_scroller(ctx, list_top, band_top, scroll);

    settings_footer(ctx);
}

/// One vanilla 1.21.1 sub-screen (`VideoSettingsScreen`,
/// `SoundOptionsScreen`, `ControlsScreen`, `LanguageSelectScreen`): the
/// plain title header, `menu_list_background` + 2px separators, the vanilla
/// two-column rows, and a bottom `Done` that returns to the options grid.
/// No Megu tab strip, no Megu footer toolbar and no Megu-only rows — those
/// all live behind the grid's `Megu Settings...` entry.
pub(crate) fn settings_vanilla_sub(ctx: &mut Ctx, page: VanillaPage) {
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    let title_key = match page {
        VanillaPage::Video => "options.videoTitle",
        VanillaPage::Audio => "options.sounds.title",
        VanillaPage::Controls => "controls.title",
        VanillaPage::Language => "options.language.title",
        VanillaPage::SkinCustomization => "options.skinCustomisation.title",
        VanillaPage::Online => "options.online.title",
        VanillaPage::ChatSettings => "options.chat.title",
        VanillaPage::AccessibilitySettings => "options.accessibility.title",
        VanillaPage::Telemetry => "telemetry_info.screen.title",
    };
    ctx.ctext(
        cx,
        (OPT_HEADER_H - 8) / 2,
        1,
        pal::TEXT,
        ctx.state.translate(title_key, page.title(lang)),
    );

    let footer_h = if page == VanillaPage::Language {
        OPT_LANG_FOOTER_H
    } else {
        OPT_FOOTER_H
    };
    let footer_top = ctx.h - footer_h;
    // Vanilla `HeaderAndFooterLayout` + `AbstractSelectionList` list chrome.
    ctx.list_chrome(OPT_HEADER_H, footer_top);

    // `OptionsList` frame without the tab strip above it: rows start at
    // the header band's own inset and stop at the footer band.
    let list_top = OPT_SUB_LIST_TOP;
    let scroll = settings_scroll(ctx.state, page.tab())
        .min(ctx.state.active_menu_scroll_limit(ctx.w, ctx.h)) as i32;
    ctx.band_top = footer_top;
    ctx.clip_top = OPT_HEADER_H;
    let y0 = list_top - scroll;
    match page {
        VanillaPage::Video => video_vanilla_rows(ctx, y0),
        VanillaPage::Audio => audio_vanilla_rows(ctx, y0),
        VanillaPage::Controls => controls_tab(ctx, y0),
        // The locale list paints its own rows followed by Vanilla's font toggles.
        VanillaPage::Language => {
            let locales = language_locale_rows(ctx, y0);
            language_vanilla_font_rows(ctx, y0, locales);
        }
        page => vanilla_opt_page_rows(ctx, page, y0),
    }
    ctx.clip_top = 0;
    ctx.band_top = i32::MAX;

    settings_scroller(ctx, OPT_HEADER_H, footer_top, scroll);
    match page {
        VanillaPage::Telemetry => telemetry_footer(ctx),
        // `fra.C()` replaces the default 200px `Done` with a centred
        // `[link][Done]` pair of default-size (150×20) buttons, 8px apart.
        VanillaPage::AccessibilitySettings => accessibility_footer(ctx),
        VanillaPage::Language => language_footer(ctx),
        _ => settings_vanilla_done(ctx),
    }
}

/// Vanilla `HeaderAndFooterLayout` footer row: `AbstractLayout$AbstractChildWrapper.setY`
/// uses `Math.round(Mth.lerp(0.5f, 0, band_h - 20))`, which rounds `6.5f -> 7` for the
/// default 33px footer (`h - 33 + 7 = h - 26`).
fn footer_band_y(h: i32, band_h: i32) -> i32 {
    h - band_h + (band_h - OPT_H + 1) / 2
}

/// Emit one packed footer row left to right from `x`, advancing by each
/// button's own width plus `gap`; returns the pen x past the last button.
fn footer_btn_row(
    ctx: &mut Ctx,
    mut x: i32,
    y: i32,
    buttons: &[(WidgetId, &str, bool, i32)],
    gap: i32,
) -> i32 {
    for &(id, label, enabled, w) in buttons {
        ctx.button_unchecked(id, lr(x, y, w, OPT_H), label, enabled);
        x += w + gap;
    }
    x
}

/// The centred 200×20 vanilla `Done` on the footer band, captioned by the
/// caller so each page keeps the exact label source it shipped with.
fn done_button(ctx: &mut Ctx, y: i32, label: &str) {
    let x = ctx.w / 2 - OPT_DONE_W / 2;
    ctx.button_unchecked(WidgetId::SettingsDone, lr(x, y, OPT_DONE_W, OPT_H), label, true);
}

/// Vanilla `LanguageSelectScreen` (`frd`) 53px footer: amber accuracy
/// disclaimer above the centred `Done` button.
pub(crate) fn language_footer(ctx: &mut Ctx) {
    let cx = ctx.w / 2;
    let footer_top = ctx.h - OPT_LANG_FOOTER_H;
    let warning = ctx.state.translate_fmt(
        "options.languageAccuracyWarning",
        tr(
            ctx.lang,
            "(Language translations may not be 100%% accurate)",
            "(翻訳は100%%正確ではない場合があります)",
        ),
        &[],
    );
    ctx.ctext(cx, footer_top + 6, 1, pal::WARNING, &warning);
    settings_vanilla_done(ctx);
}

/// `fra.C()` footer: `options.accessibility.link` opens the Mojang
/// accessibility page; the second button is the usual `Done`.
pub(crate) fn accessibility_footer(ctx: &mut Ctx) {
    let footer_y = footer_band_y(ctx.h, OPT_FOOTER_H);
    let x0 = ctx.w / 2 - (OPT_W * 2 + 8) / 2;
    let guide = ctx.vtr(
        "options.accessibility.link",
        "Accessibility Guide",
        "ユーザー補助ガイド",
    );
    let done = ctx.vtr("gui.done", "Done", "完了");
    footer_btn_row(
        ctx,
        x0,
        footer_y,
        &[
            (WidgetId::AccessibilityLink, guide, true, OPT_W),
            (WidgetId::SettingsDone, done, true, OPT_W),
        ],
        8,
    );
}

/// Vanilla sub-screen footer: only the centred `Done`.
pub(crate) fn settings_vanilla_done(ctx: &mut Ctx) {
    let footer_y = footer_band_y(ctx.h, OPT_FOOTER_H);
    let label = ctx.vtr("gui.done", "Done", "完了");
    done_button(ctx, footer_y, label);
}

/// `fsz` footer: vanilla parks `[View My Data | Done]` in the footer
/// band instead of the centred single `Done` the other sub-screens use.
pub(crate) fn telemetry_footer(ctx: &mut Ctx) {
    let footer_y = footer_band_y(ctx.h, OPT_FOOTER_H);
    let x0 = ctx.w / 2 - (OPT_W * 2 + 8) / 2;
    let show_data = ctx.vtr(
        "telemetry_info.button.show_data",
        "Open Data Folder",
        "データフォルダを開く",
    );
    let done = ctx.vtr("gui.done", "Done", "完了");
    // Vanilla 1.21.1 `TelemetryInfoScreen.init:69`: `LinearLayout.horizontal().spacing(8)`.
    footer_btn_row(
        ctx,
        x0,
        footer_y,
        &[
            (WidgetId::TelemetryShowData, show_data, true, OPT_W),
            (WidgetId::SettingsDone, done, true, OPT_W),
        ],
        8,
    );
}

/// Megu extras footer: Megu's session actions flank the centred `Done`,
/// and the `Vanilla Options` button sits first on the left so
/// [`pack_footer_buttons`] sheds trailing buttons before it at squeezed
/// widths. The vanilla options grid and its sub-screens never paint this
/// footer — they carry vanilla's single `Done`.
pub(crate) fn settings_footer(ctx: &mut Ctx) {
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let gap = 4;
    // Vanilla's single 200×20 `Done`, centred on the 33px band.
    // Megu's session actions flank it inside the same band. Each button
    // is sized to its caption (+8 px of chrome, 100 px cap) and trailing
    // buttons drop off until the group fits the gutter beside Done, so
    // every emitted caption renders whole at every resolution — the
    // fixed-count fit used to shed whole buttons (and whole captions)
    // whenever the gutter could not hold seven uniform 64 px cells.
    let footer_y = footer_band_y(ctx.h, OPT_FOOTER_H);
    let side = cx - OPT_DONE_W / 2 - 8;
    let toggle_label = match ctx.state.settings_layout_mode() {
        SettingsLayoutMode::MeguTabbed => tr(lang, "Vanilla UI", "バニラ"),
        SettingsLayoutMode::VanillaOptionsGrid | SettingsLayoutMode::VanillaSubScreen => {
            tr(lang, "Megu Settings", "Megu 設定")
        }
    };
    // `pack_footer_buttons` sheds trailing entries, so the two buttons the
    // tests and players always need — the layout toggle and About — sit
    // ahead of `Mod Packs`, which is the first to drop in a squeezed
    // gutter. The toggle caption stays short enough that both survivors
    // still fit the 105px gutter a 427-logical-px viewport leaves.
    let left = pack_footer_buttons(
        &[
            (WidgetId::SettingsLayoutToggle, toggle_label, true),
            (WidgetId::SettingsAboutMegu, tr(lang, "About", "Megu情報"), true),
            (WidgetId::SettingsMods, tr(lang, "Mod Packs", "Modとパック"), true),
        ],
        side,
        gap,
    );
    if !left.is_empty() {
        let x0 = cx - OPT_DONE_W / 2 - gap
            - left.iter().map(|b| b.3).sum::<i32>()
            - gap * (left.len() as i32 - 1);
        footer_btn_row(ctx, x0, footer_y, &left, gap);
    }
    let right = pack_footer_buttons(
        &[
            (
                WidgetId::SettingsResetDefaults,
                tr(lang, "Defaults", "初期値"),
                true,
            ),
            (
                WidgetId::SettingsDiscard,
                tr(lang, "Discard", "破棄"),
                ctx.state.is_session_dirty(),
            ),
            (
                WidgetId::SettingsUndo,
                tr(lang, "Undo", "元に戻す"),
                !ctx.state.settings_tx.undo_stack.is_empty(),
            ),
            (
                WidgetId::SettingsRedo,
                tr(lang, "Redo", "やり直す"),
                !ctx.state.settings_tx.redo_stack.is_empty(),
            ),
        ],
        side,
        gap,
    );
    if !right.is_empty() {
        footer_btn_row(ctx, cx + OPT_DONE_W / 2 + gap, footer_y, &right, gap);
    }
    done_button(ctx, footer_y, tr(lang, "Done", "完了"));
}

/// Vanilla 1.21.1 `OptionsScreen` (`frg`): `options.title`, the
/// `HeaderAndFooterLayout` 61px header carrying the title and the
/// `[FOV | Online...]` row, the flush 2×5 `GridLayout` of sub-screen
/// buttons in the contents band, and the 33px footer `Done`.
///
/// `frg.m()` parks `Online...` beside the FOV slider whenever the client
/// has no local-world difficulty row (`l.r == null || !l.U()`); Megu is
/// always a remote client, so the row is permanently `[FOV][Online...]`.
/// Every grid category opens its vanilla 1.21.1 sub-screen; the last
/// cell, `Credits & Attribution...` (`fnf`), has no Megu counterpart and
/// stays inert.
pub(crate) fn settings_vanilla_options(ctx: &mut Ctx) {
    let cx = ctx.w / 2;

    // `flz(this, 61, 33)`: 61px header band, 33px footer band.
    const HEADER_H: i32 = 61;
    const CELL_W: i32 = 150;
    const CELL_H: i32 = 20;
    const GRID_PAD: i32 = 4; // `fly` layout settings `f(4).e(4)` padding
    const TOP_ROW_W: i32 = CELL_W * 2 + 8; // fov + spacing + online

    // The header's vertical layout (title + 8px gap + 20px row = 37px)
    // is centred inside the 61px band; the title is a 9px line.
    let header_top = (HEADER_H - (9 + 8 + CELL_H)) / 2;
    ctx.ctext(
        cx,
        header_top,
        1,
        pal::TEXT,
        ctx.vtr("options.title", "Options", "オプション"),
    );

    // `[FOV][Online...]` — `fmd.e()` spacing 8, both default 150×20.
    ctx.band_top = ctx.h - OPT_FOOTER_H;
    let row_x = cx - TOP_ROW_W / 2;
    let row_y = header_top + 9 + 8;
    let fov = ctx.state.settings.fov_deg.clamp(30, 110);
    let fov_frac = (f32::from(fov - 30)) / 80.0;
    let fov_val = if !ctx.state.translations.is_empty() && fov == 70 {
        ctx.vtr("options.fov.min", "Normal", "通常").to_owned()
    } else if !ctx.state.translations.is_empty() && fov == 110 {
        ctx.vtr("options.fov.max", "Quake Pro", "Quake Pro").to_owned()
    } else {
        fov.to_string()
    };
    let fov_caption = ctx.vopt_value("options.fov", "FOV", "視野角", &fov_val);
    ctx.slider(
        WidgetId::OptionsFov,
        lr(row_x, row_y, CELL_W, CELL_H),
        fov_frac,
        &fov_caption,
    );
    ctx.btn(
        WidgetId::OptionsGridTab(SettingsTab::Online),
        lr(row_x + CELL_W + 8, row_y, CELL_W, CELL_H),
        ctx.vtr("options.online", "Online...", "オンライン..."),
    );

    // Contents band: Vanilla `OptionsScreen` (`frg`) `GridLayout` — two
    // 150×20 columns with 8px horizontal spacing (`w/2 - 154` / `w/2 + 4`)
    // and 4px vertical row spacing (24px pitch), framed by 2px header and
    // footer separators.
    ctx.separator_rule(HEADER_H - 2, false);
    ctx.separator_rule(ctx.h - OPT_FOOTER_H, true);
    const COL_GAP: i32 = 8;
    const ROW_GAP: i32 = 4;
    let grid_w = CELL_W * 2 + COL_GAP;
    let grid_h = CELL_H * 5 + ROW_GAP * 4;
    let grid_x = cx - grid_w / 2;
    let grid_top = (HEADER_H + 30)
        .min(ctx.h - OPT_FOOTER_H - grid_h - GRID_PAD)
        .max(HEADER_H + GRID_PAD);
    let cell = |ctx: &mut Ctx, index: usize, id: Option<WidgetId>, key: &str, en: &str, ja: &str| {
        let r = lr(
            grid_x + (index % 2) as i32 * (CELL_W + COL_GAP),
            grid_top + (index / 2) as i32 * (CELL_H + ROW_GAP),
            CELL_W,
            CELL_H,
        );
        let label = ctx.vtr(key, en, ja);
        match id {
            Some(id) => ctx.btn(id, r, label),
            None => ctx.inert_button(r, label),
        }
    };
    cell(ctx, 0, Some(WidgetId::OptionsGridTab(SettingsTab::SkinCustomization)), "options.skinCustomisation", "Skin Customization...", "スキンのカスタマイズ...");
    cell(ctx, 1, Some(WidgetId::OptionsGridTab(SettingsTab::Audio)), "options.sounds", "Music & Sounds...", "音楽とサウンド...");
    cell(ctx, 2, Some(WidgetId::OptionsGridTab(SettingsTab::Video)), "options.video", "Video Settings...", "ビデオ設定...");
    cell(ctx, 3, Some(WidgetId::OptionsGridTab(SettingsTab::Controls)), "options.controls", "Controls...", "操作設定...");
    cell(ctx, 4, Some(WidgetId::OptionsGridTab(SettingsTab::Language)), "options.language", "Language...", "言語...");
    cell(ctx, 5, Some(WidgetId::OptionsGridTab(SettingsTab::ChatSettings)), "options.chat", "Chat Settings...", "チャット設定...");
    cell(ctx, 6, Some(WidgetId::SettingsResourcePacks), "options.resourcepack", "Resource Packs...", "リソースパック...");
    cell(ctx, 7, Some(WidgetId::OptionsGridTab(SettingsTab::AccessibilitySettings)), "options.accessibility", "Accessibility Settings...", "ユーザー補助...");
    cell(ctx, 8, Some(WidgetId::OptionsGridTab(SettingsTab::Telemetry)), "options.telemetry", "Telemetry Data...", "テレメトリーデータ...");
    cell(ctx, 9, Some(WidgetId::OptionsCreditsAndAttribution), "options.credits_and_attribution", "Credits & Attribution...", "クレジットと帰属...");
    ctx.band_top = i32::MAX;

    settings_grid_footer(ctx);
}

/// Vanilla options-grid footer: the centred `Done` plus Megu's single
/// entry (`Megu Settings...`) in the gutter beside it, outlined so it
/// reads as an addition rather than one of vanilla's ten cells.
///
/// The entry sits in the footer band, not in the grid flow: the ten
/// vanilla cells already reach the band on a 240-logical-px viewport
/// (720p resolves to 427×240), so a sixth grid row would collide with
/// `Done` at the common ship resolutions. The gutter shrinks with the
/// window, so the entry falls back to the short `Megu...` caption before
/// it is ever dropped — losing it would strand shaders/QoL/fair-play.
pub(crate) fn settings_grid_footer(ctx: &mut Ctx) {
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let gap = 4;
    let footer_y = footer_band_y(ctx.h, OPT_FOOTER_H);
    let avail = cx - OPT_DONE_W / 2 - gap;
    // First caption that fits the gutter wins, longest first.
    let mut chosen: Option<(&'static str, i32)> = None;
    for label in [
        tr(lang, "Megu Settings...", "Megu 設定..."),
        tr(lang, "Megu...", "Megu..."),
    ] {
        let w = (text_width(label, 1) as i32 + 8).clamp(24, 100);
        if w <= avail {
            chosen = Some((label, w));
            break;
        }
    }
    // Emit only when the whole button clears the band and the viewport, so
    // a squeezed window never draws it half off.
    if let Some((label, w)) = chosen {
        if footer_y >= 0 && footer_y + OPT_H <= ctx.h {
            let x = cx - OPT_DONE_W / 2 - gap - w;
            ctx.button_unchecked(
                WidgetId::SettingsMeguSettings,
                lr(x, footer_y, w, OPT_H),
                label,
                true,
            );
        }
    }
    settings_vanilla_done(ctx);
}
