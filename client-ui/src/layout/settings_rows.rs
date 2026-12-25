// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shared options-row painters and the vanilla row tables they consume.

use crate::state::{SettingKey, UiLang, VanillaPage, WidgetId, tr};
use crate::draw::{UiRect, palette as pal};
use crate::vanilla_options::VanillaOpt;
use super::*;

pub(crate) fn onoff(v: bool) -> &'static str {
    if v { "ON" } else { "OFF" }
}

/// `"Label: value"` caption shared by every cycled or numeric setting row.
pub(crate) fn value_label(lang: UiLang, en: &str, ja: &str, value: impl std::fmt::Display) -> String {
    format!("{}: {value}", tr(lang, en, ja))
}

/// `"Label: ON"` / `"Label: OFF"` caption shared by every toggle row.
pub(crate) fn toggle_label(lang: UiLang, en: &str, ja: &str, on: bool) -> String {
    value_label(lang, en, ja, onoff(on))
}

/// A `CycleButton`-style row: `Label: value`, exactly what
/// `Options.genericValueLabel` renders.
pub(crate) fn opt_cycle(ctx: &mut Ctx, r: UiRect, slot: OptSlot, label: (&str, &str), value: &str) {
    let caption = format!("{}: {value}", tr(ctx.lang, label.0, label.1));
    match slot {
        OptSlot::Live(id, key) => {
            ctx.btn(id, r, &caption);
            ctx.dirty_dot(key, r.x + r.w as i32 + 1, r.y + 6);
        }
        OptSlot::Inert => ctx.inert_button(r, &caption),
    }
}

/// Vanilla-translated `CycleButton` row (`options.generic_value`).
pub(crate) fn opt_cycle_v(
    ctx: &mut Ctx,
    r: UiRect,
    slot: OptSlot,
    key: &str,
    label: (&str, &str),
    value: &str,
) {
    let caption = ctx.vopt_value(key, label.0, label.1, value);
    match slot {
        OptSlot::Live(id, sk) => {
            ctx.btn(id, r, &caption);
            ctx.dirty_dot(sk, r.x + r.w as i32 + 1, r.y + 6);
        }
        OptSlot::Inert => ctx.inert_button(r, &caption),
    }
}

/// An `OptionInstance` slider row. Vanilla formats percent sliders as
/// `%s: %s%%` and plain ones as `%s: %s`; `caption` arrives preformatted so
/// each row keeps its shipped unit.
pub(crate) fn opt_slider_row(ctx: &mut Ctx, r: UiRect, slot: OptSlot, caption: &str, frac: f32) {
    match slot {
        OptSlot::Live(id, key) => {
            ctx.slider(id, r, frac, caption);
            ctx.dirty_dot(key, r.x + r.w as i32 + 1, r.y + 6);
        }
        OptSlot::Inert => ctx.inert_slider(r, frac, caption),
    }
}

/// `%s: %s%%` — `options.percent_value`.
pub(crate) fn opt_percent(lang: UiLang, en: &str, ja: &str, percent: i32) -> String {
    format!("{}: {percent}%", tr(lang, en, ja))
}

/// `%s: %s` — `options.generic_value`.
pub(crate) fn opt_value(lang: UiLang, en: &str, ja: &str, value: impl std::fmt::Display) -> String {
    format!("{}: {value}", tr(lang, en, ja))
}

/// `Options.particles` (`fgt`) value text.
pub(crate) fn particles_label(lang: UiLang, id: u8) -> &'static str {
    match id.min(2) {
        1 => tr(lang, "Decreased", "減少"),
        2 => tr(lang, "Minimal", "最小"),
        _ => tr(lang, "All", "すべて"),
    }
}

/// `Options.graphicsMode` value text: `0` Fast, `1` Fancy, `2` Fabulous!.
pub(crate) fn graphics_mode_label(lang: UiLang, id: u8) -> &'static str {
    match id.min(2) {
        0 => tr(lang, "Fast", "高速"),
        2 => tr(lang, "Fabulous!", "最高品質"),
        _ => tr(lang, "Fancy", "ファンシー"),
    }
}

/// `Options.prioritizeChunkUpdates` (`fgv`) value text.
pub(crate) fn prioritize_chunk_updates_label(lang: UiLang, id: u8) -> &'static str {
    match id.min(2) {
        1 => tr(lang, "Player Affected", "プレイヤー周辺"),
        2 => tr(lang, "Nearby", "近傍"),
        _ => tr(lang, "None", "なし"),
    }
}

/// A full-width (`310`) options button: vanilla truncates to one 150px cell,
/// but the Megu rows carry captions a half row cannot hold.
pub(crate) fn opt_wide_button(ctx: &mut Ctx, r: UiRect, id: WidgetId, key: SettingKey, label: &str) {
    ctx.btn(id, r, label);
    ctx.dirty_dot(key, r.x + r.w as i32 - 8, r.y + 6);
}

/// A `150×20` cell with a caption the caller already formatted (the Megu
/// rows build their own `Label: value` text from live state).
pub(crate) fn opt_live_button(ctx: &mut Ctx, r: UiRect, id: WidgetId, key: SettingKey, caption: &str) {
    ctx.btn(id, r, caption);
    ctx.dirty_dot(key, r.x + r.w as i32 + 1, r.y + 6);
}

/// The five vanilla options sub-screens' row tables, in the exact order
/// each screen's `fgr` array lists them (`fri`/`frf`/`frb`/`fra`).
///
/// `fri.m()` — `cmy.values()` toggles then `mainHand`.
pub(crate) const SKIN_CUSTOMIZATION_OPTS: [VanillaOpt; 8] = [
    VanillaOpt::SkinPart(0),
    VanillaOpt::SkinPart(1),
    VanillaOpt::SkinPart(2),
    VanillaOpt::SkinPart(3),
    VanillaOpt::SkinPart(4),
    VanillaOpt::SkinPart(5),
    VanillaOpt::SkinPart(6),
    VanillaOpt::MainHand,
];

/// `frf.m()` — realms notifications then server listing; the optional
/// `options.difficulty.online` row needs a dedicated server and stays
/// hidden (vanilla disables it the same way when the option is absent).
pub(crate) const ONLINE_OPTS: [VanillaOpt; 2] = [
    VanillaOpt::RealmsNotifications,
    VanillaOpt::AllowServerListing,
];

/// `frb.m()` — the 17 chat options in shipped order (`z()` focused
/// height precedes `y()` unfocused).
pub(crate) const CHAT_OPTS: [VanillaOpt; 17] = [
    VanillaOpt::ChatVisibility,
    VanillaOpt::ChatColors,
    VanillaOpt::ChatLinks,
    VanillaOpt::ChatLinksPrompt,
    VanillaOpt::ChatOpacity,
    VanillaOpt::TextBackgroundOpacity,
    VanillaOpt::ChatScale,
    VanillaOpt::ChatLineSpacing,
    VanillaOpt::ChatDelay,
    VanillaOpt::ChatWidth,
    VanillaOpt::ChatHeightFocused,
    VanillaOpt::ChatHeightUnfocused,
    VanillaOpt::Narrator,
    VanillaOpt::AutoSuggestCommands,
    VanillaOpt::HideMatchedNames,
    VanillaOpt::ReducedDebugInfo,
    VanillaOpt::OnlyShowSecureChat,
];

/// `fra.m()` — the 25 accessibility options in shipped order, plus the two
/// glyph switches vanilla hosts on the Language screen
/// (`forceUnicodeFont`, `japaneseGlyphVariants`).
pub(crate) const ACCESSIBILITY_OPTS: [VanillaOpt; 27] = [
    VanillaOpt::Narrator,
    VanillaOpt::ShowSubtitles,
    VanillaOpt::HighContrast,
    VanillaOpt::AutoJump,
    VanillaOpt::MenuBackgroundBlurriness,
    VanillaOpt::TextBackgroundOpacity,
    VanillaOpt::TextBackgroundOnly,
    VanillaOpt::ChatOpacity,
    VanillaOpt::ChatLineSpacing,
    VanillaOpt::ChatDelay,
    VanillaOpt::NotificationDisplayTime,
    VanillaOpt::ViewBobbing,
    VanillaOpt::ToggleCrouch,
    VanillaOpt::ToggleSprint,
    VanillaOpt::ScreenEffectScale,
    VanillaOpt::FovEffectScale,
    VanillaOpt::DarknessEffectScale,
    VanillaOpt::DamageTiltStrength,
    VanillaOpt::GlintSpeed,
    VanillaOpt::GlintStrength,
    VanillaOpt::HideLightningFlashes,
    VanillaOpt::DarkMojangStudiosBackground,
    VanillaOpt::PanoramaScrollSpeed,
    VanillaOpt::HideSplashTexts,
    VanillaOpt::NarratorHotkey,
    VanillaOpt::ForceUnicodeFont,
    VanillaOpt::JapaneseGlyphVariants,
];

/// Paint `opts` as vanilla `OptionsList` cells: sequential entries fill
/// the two 150px columns row-major on the 25px pitch (`fjj.addSmall`).
pub(crate) fn vanilla_opt_rows(ctx: &mut Ctx, y0: i32, opts: &[VanillaOpt]) {
    let translations = (!ctx.state.translations.is_empty()).then_some(&ctx.state.translations);
    for (index, &opt) in opts.iter().enumerate() {
        let r = opt_rect(ctx.w, y0, (index / 2) as i32, (index % 2) as i32);
        let caption = opt.caption_translated(&ctx.state.settings, ctx.lang, translations);
        if opt.is_slider() {
            let frac = opt.slider_frac(&ctx.state.settings).unwrap_or(0.0);
            ctx.slider(WidgetId::VanillaOpt(opt), r, frac, &caption);
        } else {
            ctx.btn(WidgetId::VanillaOpt(opt), r, &caption);
        }
    }
}

/// `TelemetryInfoScreen` (`fsz`) body: the centred description text and
/// the `[Privacy Statement | Give Feedback]` button row. The
/// `telemetryOptInExtra` checkbox stays hidden — `extraTelemetryAvailable`
/// is false for a client that collects no telemetry.
pub(crate) fn telemetry_rows(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let desc = ctx.vtr(
        "telemetry_info.screen.description",
        "Collecting this data helps us improve Minecraft by guiding us in directions that are relevant to our players.\nYou can also send in additional feedback to help us keep improving Minecraft.",
        "このデータの収集は、プレイヤーに関連する方向へMinecraftを改善する助けになります。\nMinecraftの改善を続けるため、追加のフィードバックを送ることもできます。",
    );
    let mut ty = y0;
    for line in desc.lines() {
        ctx.ctext(cx, ty, 1, pal::TEXT_DIM, line);
        ty += 10;
    }
    let y = ty + 8;
    ctx.btn(
        WidgetId::TelemetryPrivacy,
        lr(opt_col_x(ctx.w, 0), y, OPT_W, OPT_H),
        ctx.vtr(
            "telemetry_info.button.privacy_statement",
            "Privacy Statement",
            "プライバシー声明",
        ),
    );
    ctx.btn(
        WidgetId::TelemetryFeedback,
        lr(opt_col_x(ctx.w, 1), y, OPT_W, OPT_H),
        ctx.vtr(
            "telemetry_info.button.give_feedback",
            "Give Feedback",
            "フィードバックを送信",
        ),
    );
    let extra_y = y + OPT_ROW_PITCH;
    let extra_rect = lr(cx - OPT_W / 2, extra_y, OPT_W, OPT_H);
    let translations = (!ctx.state.translations.is_empty()).then_some(&ctx.state.translations);
    let extra_caption =
        VanillaOpt::TelemetryOptInExtra.caption_translated(&ctx.state.settings, lang, translations);
    ctx.btn(
        WidgetId::VanillaOpt(VanillaOpt::TelemetryOptInExtra),
        extra_rect,
        &extra_caption,
    );
    if ctx.state.settings.vanilla.telemetry_opt_in_extra
        && extra_rect.y >= ctx.clip_top
        && extra_rect.bottom() <= ctx.band_top
    {
        ctx.border(
            extra_rect.x,
            extra_rect.y,
            extra_rect.w as i32,
            extra_rect.h as i32,
            pal::ACCENT,
        );
    }
}

/// Megu custom skin rows painted directly below the 8 vanilla `Skin Customization`
/// toggles (`SKIN_CUSTOMIZATION_OPTS` stays untouched to match vanilla's `fri.m()`
/// table order): arm-width model override (`Auto` / `Wide` / `Slim`) and local
/// PNG skin selector (`<game_dir>/skins/*.png`).
pub(crate) fn skin_customization_extra_rows(ctx: &mut Ctx, y0: i32) {
    let model_val = match ctx
        .state
        .settings
        .skin_model
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "wide" | "classic" | "steve" => tr(ctx.lang, "Wide (Steve)", "ワイド (Steve)"),
        "slim" | "alex" => tr(ctx.lang, "Slim (Alex)", "スリム (Alex)"),
        _ => tr(ctx.lang, "Auto", "自動"),
    };
    let model_caption = format!(
        "{}: {model_val}",
        tr(ctx.lang, "Skin Model", "スキンモデル")
    );
    ctx.btn(
        WidgetId::SkinModel,
        opt_rect(ctx.w, y0, 4, 0),
        &model_caption,
    );

    let skin_val = match ctx.state.settings.custom_skin_path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            let name = std::path::Path::new(raw.trim())
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(raw.trim());
            let mut short = String::new();
            for ch in name.chars().take(16) {
                short.push(ch);
            }
            if name.chars().count() > 16 {
                short.push_str("..");
            }
            short
        }
        _ => tr(ctx.lang, "Default", "デフォルト").to_owned(),
    };
    let skin_caption = format!(
        "{}: {skin_val}",
        tr(ctx.lang, "Custom Skin", "カスタムスキン")
    );
    ctx.btn(
        WidgetId::CustomSkin,
        opt_rect(ctx.w, y0, 4, 1),
        &skin_caption,
    );

    let active_parts = ctx
        .state
        .settings
        .vanilla
        .model_parts
        .iter()
        .filter(|&&on| on)
        .count();
    let note = opt_rect(ctx.w, y0, 5, 0);
    if note.y >= ctx.clip_top && note.y + 8 <= ctx.band_top {
        let summary = format!(
            "{}: {active_parts}/7 · {}",
            tr(ctx.lang, "Active Layers", "有効レイヤー"),
            tr(
                ctx.lang,
                "Drop .png skins in <game_dir>/skins/",
                "<game_dir>/skins/ に .png を配置",
            )
        );
        ctx.ctext(ctx.w / 2, note.y + 6, 1, pal::TEXT_DIM, &summary);
    }
}

/// Row painter for the five vanilla options sub-screens; the four
/// already-shipped pages keep their dedicated painters.
pub(crate) fn vanilla_opt_page_rows(ctx: &mut Ctx, page: VanillaPage, y0: i32) {
    match page {
        VanillaPage::SkinCustomization => {
            vanilla_opt_rows(ctx, y0, &SKIN_CUSTOMIZATION_OPTS);
            skin_customization_extra_rows(ctx, y0);
        }
        VanillaPage::Online => {
            vanilla_opt_rows(ctx, y0, &ONLINE_OPTS);
            let v = &ctx.state.settings.vanilla;
            let note = opt_rect(ctx.w, y0, 1, 0);
            if note.y >= ctx.clip_top && note.y + 8 <= ctx.band_top {
                let summary = format!(
                    "{}: {} · {}: {}",
                    tr(ctx.lang, "Server Listings", "サーバーリスト"),
                    onoff(v.allow_server_listing),
                    tr(ctx.lang, "Realms News", "Realmのニュース"),
                    onoff(v.realms_notifications),
                );
                ctx.ctext(ctx.w / 2, note.y + 6, 1, pal::TEXT_DIM, &summary);
            }
        }
        VanillaPage::ChatSettings => {
            vanilla_opt_rows(ctx, y0, &CHAT_OPTS);
            let v = &ctx.state.settings.vanilla;
            let note = opt_rect(ctx.w, y0, (CHAT_OPTS.len().div_ceil(2)) as i32, 0);
            if note.y >= ctx.clip_top && note.y + 18 <= ctx.band_top {
                let summary = format!(
                    "{}: {} · {}: {} · {}: {} · {}: {}",
                    tr(ctx.lang, "Colors", "カラー"),
                    onoff(v.chat_colors),
                    tr(ctx.lang, "Links", "リンク"),
                    onoff(v.chat_links),
                    tr(ctx.lang, "Prompt", "リンク確認"),
                    onoff(v.chat_links_prompt),
                    tr(ctx.lang, "Reduced F3", "簡略F3"),
                    onoff(v.reduced_debug_info),
                );
                ctx.ctext(ctx.w / 2, note.y + 4, 1, pal::TEXT_DIM, &summary);
                let summary2 = format!(
                    "{}: {} · {}: {}",
                    tr(ctx.lang, "Narrator", "ナレーター"),
                    v.narrator.min(3),
                    tr(ctx.lang, "Secure Chat", "安全チャット"),
                    onoff(v.only_show_secure_chat),
                );
                ctx.ctext(ctx.w / 2, note.y + 14, 1, pal::TEXT_DIM, &summary2);
            }
        }
        VanillaPage::AccessibilitySettings => {
            vanilla_opt_rows(ctx, y0, &ACCESSIBILITY_OPTS);
            let v = &ctx.state.settings.vanilla;
            let note = opt_rect(ctx.w, y0, (ACCESSIBILITY_OPTS.len().div_ceil(2)) as i32, 0);
            if note.y >= ctx.clip_top && note.y + 28 <= ctx.band_top {
                let summary = format!(
                    "{}: {}% · {}: {}% · {}: {} · {}: {}",
                    tr(ctx.lang, "Damage Tilt", "被弾傾き"),
                    (v.damage_tilt_strength * 100.0) as i32,
                    tr(ctx.lang, "Darkness", "暗闇"),
                    (v.darkness_effect_scale * 100.0) as i32,
                    tr(ctx.lang, "No Flash", "雷光オフ"),
                    onoff(v.hide_lightning_flashes),
                    tr(ctx.lang, "Contrast", "高コントラスト"),
                    onoff(v.high_contrast),
                );
                ctx.ctext(ctx.w / 2, note.y + 2, 1, pal::TEXT_DIM, &summary);
                let summary2 = format!(
                    "{}: {:.1}x · {}: {}% · {}: {}",
                    tr(ctx.lang, "Notify", "通知時間"),
                    v.notifications_display_time,
                    tr(ctx.lang, "Panorama", "パノラマ速度"),
                    (v.panorama_scroll_speed * 100.0) as i32,
                    tr(ctx.lang, "Mono Logo", "モノクロロゴ"),
                    onoff(v.dark_mojang_studios_background),
                );
                ctx.ctext(ctx.w / 2, note.y + 12, 1, pal::TEXT_DIM, &summary2);
                let summary3 = format!(
                    "{}: {} · {}: {}",
                    tr(ctx.lang, "Hide Splash", "スプラッシュオフ"),
                    onoff(v.hide_splash_texts),
                    tr(ctx.lang, "Narrator Key", "ナレーターキー"),
                    onoff(v.narrator_hotkey),
                );
                ctx.ctext(ctx.w / 2, note.y + 22, 1, pal::TEXT_DIM, &summary3);
            }
        }
        VanillaPage::Telemetry => telemetry_rows(ctx, y0),
        VanillaPage::Video
        | VanillaPage::Audio
        | VanillaPage::Controls
        | VanillaPage::Language => {}
    }
}
