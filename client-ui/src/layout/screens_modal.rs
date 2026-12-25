// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pause, death, crash-recovery and modal screens.

use crate::state::{UiModal, WidgetId, tr};
use crate::draw::{UiColor, palette as pal};
use crate::vanilla_metrics as vm;
use super::*;

pub(crate) fn pause(ctx: &mut Ctx) {
    // Vanilla 1.21.1 `PauseScreen` (`fny`):
    // - Backdrop: `inworld_menu_background` (25 % black over blurred world).
    // - Title: `StringWidget(0, 40, width, 9, menu.game)` — white shadowed
    //   `"Game Menu"` / `"ゲームメニュー"`, centered on `w/2`.
    // - Grid: 204px column (`98 + 8 + 98` split), 20px rows, 4px vertical gap,
    //   row 0 `paddingTop(50)` (`vm::PAUSE_GRID_PADDING_TOP`), vertically
    //   anchored via `floor(0.25 * (h - total))`:
    //     0  Back to Game              (204)
    //     1  Advancements | Statistics
    //     2  Options...   | Open to LAN
    //     3  Save and Quit to Title    (204)
    // Contiguous 4-row grid with no awkward empty hole and no non-vanilla
    // dim difficulty/TPS status text above the buttons.
    const PAUSE_GRID_ROWS: i32 = 4;
    const PAUSE_OPTIONS_ROW: i32 = 2;

    ctx.menu_background();

    let lang = ctx.lang;
    let cx = ctx.w / 2;

    let bw = 204.min(ctx.w - 8).max(48) & !1;
    let gap = 8;
    let half = (bw - gap) / 2;
    let x = cx - bw / 2;
    let xr = x + half + gap;
    let bh = vm::BUTTON_H;
    let vgap = 4;
    let rows = PAUSE_GRID_ROWS;
    let buttons_h = rows * bh + (rows - 1) * vgap;
    let total = vm::PAUSE_GRID_PADDING_TOP + buttons_h;
    let y0 = (((ctx.h - total) as f32) * vm::PAUSE_ALIGN_Y).floor() as i32;
    let first_btn_y = (y0 + vm::PAUSE_GRID_PADDING_TOP)
        .min((ctx.h - 4 - buttons_h).max(16))
        .max(16);
    let y = |row: i32| first_btn_y + row * (bh + vgap);

    let title_y = vm::PAUSE_TITLE_Y.min((first_btn_y - 12).max(4));
    ctx.ctext(
        cx,
        title_y,
        1,
        pal::TEXT,
        ctx.state
            .translate("menu.game", tr(lang, "Game Menu", "ゲームメニュー")),
    );

    ctx.btn(
        WidgetId::PauseBackToGame,
        lr(x, y(0), bw, bh),
        ctx.state.translate(
            "menu.returnToGame",
            tr(lang, "Back to Game", "ゲームに戻る"),
        ),
    );
    ctx.btn(
        WidgetId::PauseAdvancements,
        lr(x, y(1), half, bh),
        ctx.state
            .translate("gui.advancements", tr(lang, "Advancements", "進捗")),
    );
    ctx.btn(
        WidgetId::PauseStatistics,
        lr(xr, y(1), half, bh),
        ctx.state
            .translate("gui.stats", tr(lang, "Statistics", "統計")),
    );
    ctx.btn(
        WidgetId::PauseSettings,
        lr(x, y(PAUSE_OPTIONS_ROW), half, bh),
        ctx.state
            .translate("menu.options", tr(lang, "Options...", "設定...")),
    );
    ctx.btn(
        WidgetId::PauseInvite,
        lr(xr, y(PAUSE_OPTIONS_ROW), half, bh),
        ctx.state
            .translate("menu.shareToLan", tr(lang, "Open to LAN", "LANに公開")),
    );
    ctx.btn(
        WidgetId::PauseSaveQuit,
        lr(x, y(PAUSE_GRID_ROWS - 1), bw, bh),
        ctx.state.translate(
            "menu.returnToMenu",
            tr(lang, "Save and Quit to Title", "保存してタイトルへ"),
        ),
    );
}

pub(crate) fn death(ctx: &mut Ctx) {
    let lang = ctx.lang;
    let h = ctx.h;
    let cx = ctx.w / 2;
    let state = &ctx.state.death;

    // Vanilla `DeathScreen.renderBackground` (`fnh`): vertical translucent
    // red gradient `0x60500000` (`rgba(80,0,0,96)`) → `0xA0803030`
    // (`rgba(128,48,48,160)`).
    const BANDS: i32 = 16;
    let top = UiColor::rgba(0x50, 0x00, 0x00, 0x60);
    let bot = UiColor::rgba(0x80, 0x30, 0x30, 0xA0);
    for i in 0..BANDS {
        let t = (i as u32 * 255 + BANDS as u32 / 2) / (BANDS as u32 - 1);
        let lerp =
            |a: u8, b: u8| ((u32::from(a) * (255 - t) + u32::from(b) * t + 127) / 255) as u8;
        let y0 = ctx.h * i / BANDS;
        let y1 = ctx.h * (i + 1) / BANDS;
        ctx.fill(
            0,
            y0,
            ctx.w,
            y1 - y0,
            UiColor::rgba(
                lerp(top.r, bot.r),
                lerp(top.g, bot.g),
                lerp(top.b, bot.b),
                lerp(top.a, bot.a),
            ),
        );
    }

    // Vanilla's two 200×20 buttons stack at `h/4 + 72` and `h/4 + 96`.
    // A logical viewport too short for the pair lifts both together, so
    // the secondary button never runs off the bottom edge.
    let line = vm::FONT_LINE_HEIGHT as i32;
    let pair_over = (vm::death_btn2_y(h) + vm::BUTTON_H - (h - 4)).max(0);
    let first_y = vm::death_btn1_y(h) - pair_over;
    let second_y = vm::death_btn2_y(h) - pair_over;
    // The title sits at 30 and the cause/score lines at 85/100; they keep
    // those offsets whenever they fit above the buttons and compress
    // upward when they cannot.
    let text_limit = first_y - 4;
    let title_y = vm::DEATH_TITLE_Y.min(text_limit - 3 * line).max(0);
    let title_bottom = title_y + 2 * vm::FONT_LINE_HEIGHT as i32;
    let cause_y = vm::DEATH_CAUSE_Y
        .min(text_limit - 2 * line)
        .max(title_bottom);
    let score_y = vm::DEATH_SCORE_Y.min(text_limit - line).max(cause_y + line);

    let (title_key, title_en, title_ja) = if state.hardcore {
        ("deathScreen.title.hardcore", "Game over!", "ゲームオーバー")
    } else {
        // ja: the death kanji (死亡) sit outside the built-in atlas, so
        // the hiragana form stands in — vanilla's message minus tofu.
        ("deathScreen.title", "You died!", "しにました")
    };
    ctx.ctext(
        cx,
        title_y,
        2,
        pal::TEXT,
        ctx.vtr(title_key, title_en, title_ja),
    );

    if let Some(cause) = state
        .cause_message
        .as_deref()
        .filter(|cause| !cause.is_empty())
    {
        ctx.ctext(cx, cause_y, 1, pal::TEXT, cause);
    }
    let score_text = if ctx.state.translations.is_empty() {
        format!("{}: {}", tr(lang, "Score", "スコア"), state.score)
    } else {
        let score_num = state.score.to_string();
        ctx.state
            .translate_fmt("deathScreen.score.value", "Score: %s", &[&score_num])
    };
    ctx.ctext(cx, score_y, 1, pal::TEXT, &score_text);

    // The primary button is inert until the local anti-misclick delay has
    // elapsed, exactly like vanilla's `delayTicker >= 20` gate on
    // `respawnButton`; the Title Screen escape is always live.
    let enabled = ctx.state.death_buttons_enabled();
    let bw = vm::DEATH_BTN_W.min(ctx.w - 8).max(8);
    let bx = cx - bw / 2;
    if state.hardcore {
        // Hardcore has no respawn: vanilla offers `Spectate World` in the
        // primary slot. This client implements no spectate mode, so the
        // slot stays visible but disabled — a disabled button registers no
        // hit region, so no impossible action can be triggered from it.
        ctx.button(
            WidgetId::DeathRespawn,
            lr(bx, first_y, bw, vm::BUTTON_H),
            ctx.vtr("deathScreen.spectate", "Spectate World", "スペクテイト"),
            false,
        );
    } else {
        ctx.button(
            WidgetId::DeathRespawn,
            lr(bx, first_y, bw, vm::BUTTON_H),
            ctx.vtr("deathScreen.respawn", "Respawn", "リスポーン"),
            enabled && state.can_respawn(),
        );
    }
    ctx.button(
        WidgetId::DeathTitleScreen,
        lr(bx, second_y, bw, vm::BUTTON_H),
        ctx.vtr("deathScreen.titleScreen", "Title Screen", "タイトル画面へ"),
        true,
    );
}

pub(crate) fn crash(ctx: &mut Ctx) {
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    ctx.fill(0, 0, ctx.w, ctx.h, UiColor::rgb(30, 13, 13));
    ctx.fill(
        0,
        ctx.h / 2,
        ctx.w,
        ctx.h - ctx.h / 2,
        UiColor::rgb(20, 9, 9),
    );

    ctx.ctext(
        cx,
        12,
        2,
        pal::DANGER,
        tr(
            lang,
            "The game encountered an error",
            "ゲームでエラーが起きました",
        ),
    );

    let fp = ctx.state.crash_fingerprint();
    ctx.ctext(
        cx,
        40,
        1,
        pal::WARNING,
        &format!("{}: {}", tr(lang, "Crash ID", "クラッシュID"), fp),
    );

    if let Some(c) = &ctx.state.crash {
        let (en, ja) = c.blame_lines();
        // Blame text embeds host data — clip to the viewport, not a
        // fixed pixel width (592px overflows below ~600 logical px).
        let max = ((ctx.w - 16).max(0) as usize).min(74 * 8);
        for (i, line) in [en, ja].iter().enumerate() {
            let clipped = crate::draw::first_px(line, max);
            ctx.ctext(cx, 56 + i as i32 * 10, 1, pal::TEXT_DIM, clipped);
        }
    }

    // Buttons anchor to the viewport bottom; the preview panel shrinks
    // to leave them 8px of clearance.
    let by = (ctx.h - 26).clamp(2, 224);
    let pw = 420.min(ctx.w - 8).max(40);
    let px = cx - pw / 2;
    let preview_h = (by - 8 - 80).clamp(40, 136);
    ctx.panel(px, 80, pw, preview_h);
    let preview = ctx.state.crash_preview();
    let max_px = (pw - 16).max(0) as usize;
    let rows = ((preview_h - 10) / 10).max(0) as usize;
    for (i, line) in preview.lines().take(12.min(rows)).enumerate() {
        let clipped = crate::draw::first_px(line, max_px);
        ctx.text(px + 8, 86 + i as i32 * 10, 1, pal::TEXT_DIM, clipped);
    }

    let sent = ctx.state.crash_sent;
    let bw = (pw - 8) / 3;
    ctx.button(
        WidgetId::CrashSendReport,
        lr(px, by, bw, 20),
        tr(
            lang,
            if sent { "Report Saved" } else { "Save Report" },
            if sent {
                "保存済み"
            } else {
                "レポートを保存"
            },
        ),
        !sent
            && ctx.state.crash.is_some()
            && ctx.state.settings.qol.crash_report_mode != crate::state::CrashReportMode::Off,
    );
    ctx.button(
        WidgetId::CrashCopyReport,
        lr(px + bw + 4, by, bw, 20),
        tr(lang, "Copy Report", "レポートをコピー"),
        ctx.state.crash.is_some(),
    );
    ctx.tr_btn(
        WidgetId::CrashReturnTitle,
        lr(px + (bw + 4) * 2, by, bw, 20),
        "Return to Title",
        "タイトルへ戻る",
    );
}

/// Modal overlays; only modal regions are live while open.
pub(crate) fn modal(ctx: &mut Ctx) {
    ctx.fill(0, 0, ctx.w, ctx.h, pal::OVERLAY_DIM);
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    match ctx.state.modal {
        Some(UiModal::ConfirmSendCrashReport) => {
            // The panel shrinks with the viewport instead of spilling.
            let mw = 240.min(ctx.w - 8).max(60);
            let mh = 86.min(ctx.h - 8).max(30);
            let (mx, my) = (cx - mw / 2, (ctx.h / 2 - mh / 2).max(2));
            ctx.panel(mx, my, mw, mh);
            let fp = ctx.state.crash_fingerprint();
            ctx.ctext(
                cx,
                my + 10,
                1,
                pal::TEXT,
                &format!("{} {}", tr(lang, "Save report", "レポートを保存"), fp),
            );
            ctx.ctext(
                cx,
                my + 24,
                1,
                pal::WARNING,
                tr(lang, "Save a local copy?", "ローカルに保存しますか？"),
            );
            // OK + Cancel share the bottom of the modal, split evenly.
            let pair = mw - 22;
            let ok_w = (pair - 6) / 2;
            let cancel_w = pair - 6 - ok_w;
            let ox = mx + (mw - pair) / 2;
            ctx.tr_btn(
                WidgetId::ModalOk,
                lr(ox, my + mh - 34, ok_w, 20),
                "OK",
                "OK",
            );
            if let Some(r) = ctx.regions.last_mut() {
                r.modal = true;
            }
            ctx.tr_btn(
                WidgetId::ModalCancel,
                lr(ox + ok_w + 6, my + mh - 34, cancel_w, 20),
                "Cancel",
                "キャンセル",
            );
            if let Some(r) = ctx.regions.last_mut() {
                r.modal = true;
            }
        }
        Some(UiModal::ConfirmResetDefaults) => {
            // Reset requires this explicit gate; confirming stays
            // 1-click Undo-recoverable, which the hint says so plainly.
            let mw = 260.min(ctx.w - 8).max(60);
            let mh = 96.min(ctx.h - 8).max(30);
            let (mx, my) = (cx - mw / 2, (ctx.h / 2 - mh / 2).max(2));
            ctx.panel(mx, my, mw, mh);
            ctx.ctext(
                cx,
                my + 10,
                1,
                pal::TEXT,
                tr(lang, "Reset all settings", "すべての設定を"),
            );
            ctx.ctext(
                cx,
                my + 22,
                1,
                pal::TEXT,
                tr(lang, "to defaults?", "初期値に戻す？"),
            );
            ctx.ctext(
                cx,
                my + 36,
                1,
                pal::WARNING,
                tr(lang, "Undo can recover this", "「元に戻す」で復元できます"),
            );
            let pair = mw - 22;
            let ok_w = (pair - 6) / 2;
            let cancel_w = pair - 6 - ok_w;
            let ox = mx + (mw - pair) / 2;
            ctx.tr_btn(
                WidgetId::ModalOk,
                lr(ox, my + mh - 34, ok_w, 20),
                "OK",
                "OK",
            );
            if let Some(r) = ctx.regions.last_mut() {
                r.modal = true;
            }
            ctx.tr_btn(
                WidgetId::ModalCancel,
                lr(ox + ok_w + 6, my + mh - 34, cancel_w, 20),
                "Cancel",
                "キャンセル",
            );
            if let Some(r) = ctx.regions.last_mut() {
                r.modal = true;
            }
        }
        Some(UiModal::StartupTimeline) => {
            // Per-stage boot telemetry opened from the Boot badge.
            let mw = 340.min(ctx.w - 8).max(80);
            let mh = 190.min(ctx.h - 8).max(40);
            let (mx, my) = (cx - mw / 2, (ctx.h / 2 - mh / 2).max(2));
            ctx.panel(mx, my, mw, mh);
            ctx.ctext(
                cx,
                my + 8,
                1,
                pal::TEXT,
                tr(lang, "Startup Timeline", "起動タイムライン"),
            );
            if let Some(t) = &ctx.state.startup_timeline {
                ctx.ctext(
                    cx,
                    my + 22,
                    1,
                    pal::ACCENT,
                    &format!("{}: {} ms", tr(lang, "Total", "合計"), t.total_ms),
                );
                let rows = ((mh - 84) / 10).max(0) as usize;
                let budget = (mw - 24).max(1) as usize;
                for (i, st) in t.stages.iter().take(rows).enumerate() {
                    let line = format!("{} {}ms {}", st.stage, st.duration_ms, st.detail);
                    ctx.text(
                        mx + 10,
                        my + 36 + i as i32 * 10,
                        1,
                        pal::TEXT_DIM,
                        crate::draw::first_px(&line, budget),
                    );
                }
                ctx.ctext(
                    cx,
                    my + mh - 46,
                    1,
                    pal::TEXT_DIM,
                    &format!(
                        "{}: {} | {}: {} | {}: {}",
                        tr(lang, "native", "ネイティブ"),
                        t.native_mods,
                        "wgpu",
                        t.wgpu_routed_mods,
                        tr(lang, "quarantined", "隔離"),
                        t.quarantined_mods
                    ),
                );
            }
            ctx.tr_btn(
                WidgetId::ModalOk,
                lr(cx - 40, my + mh - 30, 80, 20),
                "OK",
                "OK",
            );
            if let Some(r) = ctx.regions.last_mut() {
                r.modal = true;
            }
        }
        None => {}
    }
}
