// SPDX-License-Identifier: LGPL-3.0-or-later
//! Title screen, About Megu page, and the disconnected screen.

use crate::state::{UiLang, WidgetId, tr};
use crate::draw::{UiRect, palette as pal, text_width};
use crate::vanilla_metrics as vm;
use super::*;

/// Vanilla's title/pause button grid geometry: `(top, row step, height)`.
///
/// The column is anchored at [`vm::title_top`] (`h / 4 + 48`, the block
/// directly under the wordmark) with 24-pixel row steps and 20-pixel
/// buttons, exactly like the shipped screen. Tiny logical viewports squeeze
/// the step and the button height first and only then lift the column, so
/// the masthead and the version line always stay clear of it.
pub(crate) fn title_button_geometry(height: i32) -> (i32, i32, i32) {
    let step = vm::TITLE_ROW_STEP.min((height - 96) / 2).max(4);
    let button_height = vm::BUTTON_H.min(step);
    let bottom_gap = (16 * step / vm::TITLE_ROW_STEP).max(4);
    let top = vm::title_top(height)
        .min(height - 14 - 2 * step - 2 * button_height - bottom_gap)
        .max(34);
    (top, step, button_height)
}

/// Top of the Singleplayer button in logical pixels.
pub fn title_buttons_top(logical_height: u32) -> u32 {
    title_button_geometry(logical_height.min(i32::MAX as u32) as i32).0 as u32
}

pub(crate) fn title(ctx: &mut Ctx) {
    // Vanilla 1.21.1 `TitleScreen.renderBackground` is empty when the
    // rotating panorama is live (no darkening veil, no edge vignette).
    if !ctx.state.title_panorama_active {
        ctx.menu_background();
    }
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    // The wordmark never truncates: explicit high GUI scales can make
    // the logical viewport narrower than the 3× text, so step the clean-
    // room text logo down before clipping it. The smaller form still reads
    // as the masthead and leaves the button grid untouched.
    let masthead_mult = if text_width("MINECRAFT", 3) as i32 + 8 <= ctx.w {
        3
    } else if text_width("MINECRAFT", 2) as i32 + 8 <= ctx.w {
        2
    } else {
        1
    };
    ctx.ctext(cx, 34, masthead_mult, pal::TEXT, "MINECRAFT");
    ctx.ctext(cx, 62, 1, pal::TEXT_DIM, "MEGU EDITION");

    // Vanilla 1.21.1 silhouette: a centered 200px column — two
    // full-width rows, then the 98 + 4 + 98 split pair — anchored at
    // `h / 4 + 48` under the wordmark and, after vanilla's 8px breathing
    // gap, the classic bottom row: a 20px language chip | Options | Quit
    // | a 20px About chip. Everything stays above the version line
    // (h-14); `step`/`bh` squeeze first.
    let (y, step, bh) = title_button_geometry(ctx.h);
    let sq = 20.min(bh);
    // Keep the language and About chips fully inside the logical
    // viewport. At compact resolutions with a large GUI scale, the
    // normal 200px column would push both corner chips off-screen.
    let max_column_width = ctx.w - 2 * (sq + 4);
    let bw = 200.min(max_column_width).max(24) & !1;
    let x = cx - bw / 2;
    let half = (bw - 4) / 2;
    ctx.btn(
        WidgetId::TitleSingleplayer,
        lr(x, y, bw, bh),
        ctx.state.translate(
            "menu.singleplayer",
            tr(lang, "Singleplayer", "シングルプレイ"),
        ),
    );
    ctx.btn(
        WidgetId::TitleMultiplayer,
        lr(x, y + step, bw, bh),
        ctx.state
            .translate("menu.multiplayer", tr(lang, "Multiplayer", "マルチプレイ")),
    );
    // Vanilla's Realms/Mods slot splits into two half-width buttons.
    let y3 = y + 2 * step;
    ctx.tr_btn(
        WidgetId::TitleMods,
        lr(x, y3, half, bh),
        "Mods & Packs",
        "Modとパック",
    );
    ctx.tr_btn(
        WidgetId::TitleFriends,
        lr(x + bw - half, y3, half, bh),
        "Friends",
        "フレンドと遊ぶ",
    );
    // Bottom row (`TitleScreen.init` `l + 84`, i.e., `y3 + 36` = 16px below
    // row 2 at standard 24px step): the corner chips hang off the column
    // ends exactly where vanilla parks its language and accessibility chips.
    let bottom_gap = (16 * step / vm::TITLE_ROW_STEP).max(4);
    let y4 = y3 + bh + bottom_gap;
    icon_btn(
        ctx,
        WidgetId::TitleLanguage,
        lr(x - 4 - sq, y4, sq, sq),
        "icon/language",
        if lang == UiLang::Ja { "JA" } else { "EN" },
    );
    ctx.btn(
        WidgetId::TitleSettings,
        lr(x, y4, half, bh),
        ctx.state
            .translate("menu.options", tr(lang, "Options...", "設定...")),
    );
    ctx.btn(
        WidgetId::TitleQuit,
        lr(x + bw - half, y4, half, bh),
        ctx.state
            .translate("menu.quit", tr(lang, "Quit Game", "ゲームを終了")),
    );
    icon_btn(
        ctx,
        WidgetId::TitleAbout,
        lr(x + bw + 4, y4, sq, sq),
        "icon/accessibility",
        tr(lang, "?", "？"),
    );

    let version_text = "Megu 1.21.1";
    ctx.text(
        vm::FOOTER_X,
        ctx.h - vm::FOOTER_Y_OFFSET,
        1,
        pal::TEXT,
        version_text,
    );
    // Vanilla `TitleScreen.COPYRIGHT_TEXT`: untranslated bottom-right
    // notice (`PlainTextButton` at `w - cw - 2, h - 10`) when wide enough
    // to clear the bottom-left version label.
    let copyright = "Copyright Mojang AB. Do not distribute!";
    let cw = text_width(copyright, 1) as i32;
    let ver_right = vm::FOOTER_X + text_width(version_text, 1) as i32 + 8;
    let copyright_x = ctx.w - cw - 2;
    if copyright_x > ver_right {
        ctx.text(
            copyright_x,
            ctx.h - vm::FOOTER_Y_OFFSET,
            1,
            pal::TEXT,
            copyright,
        );
    }

    // Host-reported status/errors stay visible on the menu — a failed
    // singleplayer launch or multiplayer join never reads as a no-op.
    if let Some(status) = &ctx.state.title_status {
        ctx.hud_ctext(cx, ctx.h - 24, 1, pal::WARNING, status, 56);
    }
}

/// A compact square icon chip (vanilla's `SpriteIconButton.CenteredIcon` for
/// `icon/language` and `icon/accessibility`): standard 9-sliced button chrome
/// plus the 15×15 JAR sprite centered inside the 20×20 button, falling back to
/// a short text caption only when the host atlas is absent.
pub(crate) fn icon_btn(
    ctx: &mut Ctx,
    id: WidgetId,
    r: UiRect,
    sprite_key: &str,
    fallback_label: &str,
) {
    if r.bottom() > ctx.band_top {
        return;
    }
    ctx.btn(id, r, "");
    let sw = 15.min(r.w as i32);
    let sh = 15.min(r.h as i32);
    // Vanilla `SpriteIconButton$CenteredIcon`: `x + w/2 - sw/2` (+3 inside 20×20).
    let ix = r.x + r.w as i32 / 2 - sw / 2;
    let iy = r.y + r.h as i32 / 2 - sh / 2;
    if !ctx.hud_sprite(sprite_key, ix, iy, sw, sh) {
        let (tx, ty) = ctx.centered_in(r.x + r.w as i32 / 2, r.y, r.h as i32, fallback_label, 1);
        ctx.text(tx, ty, 1, pal::TEXT, fallback_label);
    }
}

pub(crate) fn disconnected(ctx: &mut Ctx) {
    let cx = ctx.w / 2;
    let state = &ctx.state.disconnected;

    ctx.menu_background();
    // Vanilla `DisconnectedScreen` (`fnk`): vertically centered column with
    // plain 1× white title, 10px padding, reason text, 10px padding, and one
    // 200×20 return button.
    let has_reason = !state.reason.is_empty();
    let col_h = if has_reason { 9 + 10 + 9 + 10 + 20 } else { 9 + 10 + 20 };
    let ty = ((ctx.h - col_h) / 2).max(8);
    ctx.ctext(
        cx,
        ty,
        1,
        pal::TEXT,
        if state.title.is_empty() {
            ctx.vtr("disconnect.disconnected", "Disconnected", "切断されました")
        } else {
            &state.title
        },
    );
    let btn_y = if has_reason {
        ctx.hud_ctext(cx, ty + 19, 1, pal::TEXT, &state.reason, 72);
        ty + 38
    } else {
        ty + 19
    };
    let bw = 200.min(ctx.w - 16).max(24);
    ctx.btn(
        WidgetId::DisconnectedBack,
        lr(cx - bw / 2, btn_y.min((ctx.h - 22).max(2)), bw, 20),
        ctx.vtr("gui.toTitle", "Back to Title", "タイトルへ戻る"),
    );
}

/// The compact `Boot: N ms` telemetry badge on the About screen —
/// Megu's own surface, so the telemetry is welcome there; the vanilla
/// Title grid ships clean. Emitted only while
/// [`UiState::startup_timeline`] is populated *and* the badge can sit in
/// the bottom-right corner without ever reaching the centered widget
/// column (`clear` is the half-width to stay right of).
pub(crate) fn boot_badge(ctx: &mut Ctx, clear: i32) {
    let Some(timeline) = &ctx.state.startup_timeline else {
        return;
    };
    let label = format!("{}: {} ms", tr(ctx.lang, "Boot", "起動"), timeline.total_ms);
    let bw = (text_width(&label, 1) as i32 + 8).min(ctx.w - 8);
    let bx = ctx.w - 4 - bw;
    if bw < 24 || ctx.h < 30 || bx < ctx.w / 2 + clear {
        return;
    }
    ctx.btn(WidgetId::BootBadge, lr(bx, ctx.h - 26, bw, 12), &label);
}

//
// Frame and row grid are Vanilla 1.21.1's, read off the shipped client
// (`OptionsScreen`, `OptionsSubScreen`, `OptionsList`, `AbstractSelectionList`,
// `HeaderAndFooterLayout`) at implementation time:
//
// * `HeaderAndFooterLayout` gives every options sub-screen a 33px header band
//   holding the plain-font title (9px tall, centred) and a 33px footer band
//   holding one `200×20` `Done` button, centred at `h - 27`.
// * `OptionsList` is a 25px-row `ContainerObjectSelectionList` inside a 310px
//   row rectangle (`getRowWidth() == 310`): the first row top sits 4px below
//   the viewport, and a row places at most two `150×20` widgets at
//   `width / 2 - 155` and `width / 2 + 5` (a flat `+160` per column). Every
//   slider in an options row is that same `150×20`.
// * The list scroller is vanilla's 6px column, 10px right of the row
//   rectangle (`getScrollbarPosition()`); it is passive chrome.
// * `LanguageSelectScreen` is the exception: 18px rows, 270px wide, centred
//   labels, and a 33px header / 53px footer reservation.
//
// Rows are ordered exactly as the shipped screens order them. Megu-only
// settings are appended after a blank row, the way a mod adds its options:
// they never displace or replace a vanilla entry. A row whose backing state
// does not exist yet is drawn with the same vanilla chrome and its vanilla
// default (see `OptSlot::Inert`) instead of being faked by a different
// control, and stays inert until its state lands.

pub(crate) fn about_megu(ctx: &mut Ctx) {
    ctx.menu_background();
    let cx = ctx.w / 2;
    let lang = ctx.lang;

    ctx.ctext(cx, 10, 2, pal::TEXT, tr(lang, "About Megu", "Meguについて"));
    let panel_w = 360.min(ctx.w - 8).max(8);
    ctx.panel(cx - panel_w / 2, 40, panel_w, (ctx.h - 78).max(8));
    ctx.fill(cx - 179, 41, 358, 2, pal::ACCENT);
    ctx.ctext(
        cx,
        53,
        1,
        pal::ACCENT,
        &format!("Megu v{}", env!("CARGO_PKG_VERSION")),
    );
    ctx.ctext(
        cx,
        75,
        1,
        pal::TEXT,
        tr(
            lang,
            "Minecraft 1.21.1 Client",
            "Minecraft 1.21.1 クライアント",
        ),
    );
    ctx.ctext(
        cx,
        105,
        1,
        pal::TEXT_DIM,
        tr(
            lang,
            "License: LGPL-3.0-or-later",
            "ライセンス: LGPL-3.0-or-later",
        ),
    );

    // Link hitboxes are admitted only when their painted bottom clears
    // the Back footer (`by..by+20`). Wide screens use vanilla-style
    // 136+8+136 rows; compact logical widths stack one link per row and
    // drop the lowest rows rather than letting them collide with Back.
    let by = ctx.h - 30;
    let links = [
        (
            WidgetId::WebsiteLink,
            tr(lang, "Website", "公式サイト"),
            !ctx.state.website_url.is_empty(),
        ),
        (
            WidgetId::SupportLink,
            tr(lang, "Support", "支援する"),
            !ctx.state.support_url.is_empty(),
        ),
        (
            WidgetId::ContributeLink,
            tr(lang, "Contribute", "貢献する"),
            !ctx.state.contribute_url.is_empty(),
        ),
        (
            WidgetId::ReportLink,
            tr(lang, "Report Bug", "バグ報告"),
            !ctx.state.report_url.is_empty(),
        ),
    ];
    if ctx.w >= 292 {
        let left = cx - 144;
        let right = cx + 8;
        // Two rows of 20px buttons plus a 6px gap need 46px. The rows
        // may slide upward, never downward into the footer.
        let latest_start = by - 2 - 46;
        let start = 136.min(latest_start);
        if start >= 122 {
            for (col, row, index) in [(0, 0, 0), (1, 0, 1), (0, 1, 2), (1, 1, 3)] {
                let (id, label, enabled) = links[index];
                if enabled {
                    ctx.btn(
                        id,
                        lr(
                            if col == 0 { left } else { right },
                            start + row * 26,
                            136,
                            20,
                        ),
                        label,
                    );
                }
            }
        } else {
            // Extremely short viewport: keep at most the primary pair on
            // one footer-clearing row and omit the second row entirely.
            let y = by - 24;
            if y >= 122 {
                for (col, index) in [(0, 0), (1, 3)] {
                    let (id, label, enabled) = links[index];
                    if enabled {
                        ctx.btn(
                            id,
                            lr(if col == 0 { left } else { right }, y, 136, 20),
                            label,
                        );
                    }
                }
            }
        }
    } else {
        let bw = 168.min(ctx.w - 8).max(24);
        let mut y = 124;
        for (id, label, enabled) in links {
            if !enabled {
                continue;
            }
            if y + 20 > by - 2 {
                break;
            }
            ctx.btn(id, lr(cx - bw / 2, y, bw, 20), label);
            y += 24;
        }
    }
    ctx.tr_btn(
        WidgetId::AboutBack,
        lr(cx - 50, by, 100, 20),
        "Back",
        "戻る",
    );
    // 150 keeps the badge right of the optional link buttons (cx+144)
    // and Back (cx+50); the panel itself already ends above it.
    boot_badge(ctx, 150);
}
