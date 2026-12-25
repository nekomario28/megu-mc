// SPDX-License-Identifier: LGPL-3.0-or-later
//! Megu QoL, fair-play and language settings tabs.

use crate::state::{CompactDebugHudPreset, SettingKey, WidgetId, tr};
use megu_core::i18n::UiTextKey;
use crate::draw::palette as pal;
use crate::vanilla_options::VanillaOpt;
use super::*;

pub(crate) fn qol_tab(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let q = &ctx.state.settings.qol;
    // Below 400 logical px the tab tightens to an 18px/16px rhythm so
    // every toggle plus the Compact Debug HUD chip grid clears the footer
    // at the standard 360px-tall window; larger screens keep the vanilla
    // 25px/20px options rhythm.
    let compact = ctx.h < 400;
    let (step, bh) = if compact {
        (18, 16)
    } else {
        (OPT_ROW_PITCH, OPT_H)
    };
    let w = ctx.w;
    let x = opt_col_x(w, 0);
    let y0 = if compact { y0 - 2 } else { y0 };
    let qy = |i: i32| y0 + i * step;
    let dot_y = |i: i32| qy(i) + (bh - 8) / 2;
    // Full-width row: one control plus its dirty marker. Labels that
    // need the whole width (Compact Debug HUD, Crash mode, drag controls)
    // keep their own row.
    let wide = |ctx: &mut Ctx, i: i32, id: WidgetId, key: SettingKey, label: &str| {
        ctx.btn(id, lr(x, qy(i), OPT_ROW_W, bh), label);
        ctx.dirty_dot(key, x + OPT_ROW_W + 1, dot_y(i));
    };
    // Boolean toggles share the vanilla two-per-row cells — the same
    // 150px pairing the Compact Debug HUD/Subtitles row already uses — so
    // every setting stays reachable at the smallest sane window.
    let pair = |ctx: &mut Ctx, i: i32, col: i32, id: WidgetId, key: SettingKey, label: &str| {
        let bx = x + col * OPT_COL_ADVANCE;
        ctx.btn(id, lr(bx, qy(i), OPT_W, bh), label);
        ctx.dirty_dot(key, bx + OPT_W + 1, dot_y(i));
    };

    ctx.slider(
        WidgetId::QolToolWarn,
        lr(x, qy(0), OPT_ROW_W, bh),
        q.tool_warn_percent as f32 / 100.0,
        &value_label(
            lang,
            "Low-Durability Warning",
            "耐久低下の警告",
            format!("{}%", q.tool_warn_percent),
        ),
    );
    ctx.dirty_dot(SettingKey::QolToolWarnPercent, x + OPT_ROW_W + 1, dot_y(0));

    ctx.slider(
        WidgetId::QolChatHistory,
        lr(x, qy(1), OPT_ROW_W, bh),
        (q.chat_history_lines as f32 - 100.0) / 4900.0,
        &format!(
            "{}: {} {}",
            tr(lang, "Chat History", "チャット履歴"),
            q.chat_history_lines,
            tr(lang, "lines", "行")
        ),
    );
    ctx.dirty_dot(SettingKey::QolChatHistoryLines, x + OPT_ROW_W + 1, dot_y(1));

    pair(
        ctx,
        2,
        0,
        WidgetId::QolSmoothZoom,
        SettingKey::QolSmoothZoom,
        &toggle_label(lang, "Smooth Zoom", "ズーム", q.smooth_zoom),
    );
    pair(
        ctx,
        2,
        1,
        WidgetId::QolPreventBreak,
        SettingKey::QolPreventToolBreak,
        &toggle_label(lang, "Break Guard", "破壊ガード", q.prevent_tool_break),
    );

    let compact_debug_hud_label = match q.compact_debug_hud_preset() {
        CompactDebugHudPreset::Off => "OFF",
        CompactDebugHudPreset::Basic => tr(lang, "Basic", "基本"),
        CompactDebugHudPreset::Advanced => tr(lang, "Advanced", "詳細"),
    };
    // Long neutral feature names get the full row so their captions never
    // clip at compact GUI scales.
    wide(
        ctx,
        3,
        WidgetId::QolCompactDebugHud,
        SettingKey::QolCompactDebugHud,
        &value_label(
            lang,
            "Compact Debug HUD",
            "コンパクトデバッグHUD",
            compact_debug_hud_label,
        ),
    );

    // Vanilla `Show Subtitles` lives exclusively on Vanilla Music & Sounds
    // and Accessibility Settings — never duplicated inside Megu QoL.
    pair(
        ctx,
        4,
        0,
        WidgetId::QolRetainChat,
        SettingKey::QolRetainChatOnReconnect,
        &toggle_label(lang, "Keep Chat", "履歴保持", q.retain_chat_on_reconnect),
    );
    pair(
        ctx,
        4,
        1,
        WidgetId::QolToasts,
        SettingKey::QolToastNotifications,
        &toggle_label(lang, "Toasts", "トースト", q.toast_notifications),
    );

    // Engine-quality essentials only. The mod-overlapping helpers
    // (auto-replenish, quick-stack, food/saturation preview, shulker
    // peek) deliberately have no toggle here — `QolSettings` keeps the
    // fields default-false for settings-file compatibility, and the
    // footer points players at Mods > Recommended for the dedicated
    // community mods that do those jobs better.
    pair(
        ctx,
        5,
        0,
        WidgetId::QolAutoReconnect,
        SettingKey::QolAutoReconnect,
        &toggle_label(lang, "Reconnect", "再接続", q.auto_reconnect),
    );
    pair(
        ctx,
        5,
        1,
        WidgetId::QolChatScrollLock,
        SettingKey::QolChatScrollLock,
        &toggle_label(lang, "Scroll Lock", "スクロール保持", q.chat_scroll_lock),
    );

    pair(
        ctx,
        6,
        0,
        WidgetId::QolShowSupportLinks,
        SettingKey::QolShowSupportLinks,
        &toggle_label(lang, "Support Links", "支援リンク", q.show_support_links),
    );
    // `Ctrl+O` flips the same setting in-game.
    pair(
        ctx,
        6,
        1,
        WidgetId::QolRecipeOverlay,
        SettingKey::QolRecipeOverlay,
        &toggle_label(
            lang,
            "Recipe Search",
            "レシピ検索UI",
            q.recipe_overlay_enabled,
        ),
    );

    wide(
        ctx,
        7,
        WidgetId::QolCrashMode,
        SettingKey::QolCrashReportMode,
        &value_label(
            lang,
            "Crash Report Mode",
            "クラッシュレポート",
            q.crash_report_mode.label(lang),
        ),
    );

    pair(
        ctx,
        8,
        0,
        WidgetId::QolBuiltin(0),
        SettingKey::QolLookingAtHud,
        &toggle_label(
            lang,
            "Look-at HUD",
            "注視HUD",
            ctx.state.settings.qol_looking_at_hud,
        ),
    );
    pair(
        ctx,
        8,
        1,
        WidgetId::QolBuiltin(2),
        SettingKey::QolInventorySort,
        &toggle_label(
            lang,
            "Item Sort",
            "アイテム整理",
            ctx.state.settings.qol_inventory_sort,
        ),
    );

    // -- Built-in helper toggles (relocated from the Controls tab) ----
    wide(
        ctx,
        9,
        WidgetId::QolBuiltin(1),
        SettingKey::QolInventoryDragControls,
        &toggle_label(
            lang,
            "Inventory Drag Controls",
            "インベントリドラッグ操作",
            ctx.state.settings.inventory_drag_controls,
        ),
    );
    pair(
        ctx,
        10,
        0,
        WidgetId::QolBuiltin(3),
        SettingKey::ZshCommandBar,
        &toggle_label(
            lang,
            "Cmd Hints",
            "コマンド補完",
            ctx.state.settings.zsh_command_bar,
        ),
    );

    // Compact Debug HUD segment chips: only meaningful while the HUD itself is
    // on — hidden (not greyed) when the preset is Off. Keybind conflicts
    // are surfaced on the dedicated Controls tab now, so nothing else
    // renders below this grid.
    let hud_config = &q.compact_debug_hud;
    let last_row = if hud_config.enabled { 13 } else { 10 };
    if hud_config.enabled {
        let segments = [
            ("FPS", hud_config.show_fps),
            ("Coords", hud_config.show_coords),
            ("Biome", hud_config.show_biome),
            ("Facing", hud_config.show_facing),
            ("Ping", hud_config.show_ping),
            ("TPS", hud_config.show_mspt_tps),
            ("Light", hud_config.show_light_level),
            ("Chunks", hud_config.show_chunks_entities),
            ("Memory", hud_config.show_ram),
        ];
        for (index, (label, enabled)) in segments.iter().enumerate() {
            let column = (index % 3) as i32;
            let row_index = (index / 3) as i32;
            ctx.btn(
                WidgetId::CompactDebugHudSegment(index),
                lr(x + column * 104, qy(11 + row_index), OPT_ROW_W / 3, bh),
                &format!("{label}: {}", onoff(*enabled)),
            );
        }
    }

    // Subtle footer — only when the last content row leaves it clear.
    // Both lines sit INSIDE the settings card: its bottom border is 6px
    // above `band_top` (`panel(…, h - 92)` vs `band_top = h - 32`), so
    // anchoring the last line 24px up keeps ~10px of padding between
    // the text and the border instead of painting across it.
    if qy(last_row) + bh + 4 <= ctx.band_top - 36 {
        // Subtle footer: point players at the community catalog instead
        // of stacking more built-in duplicates of respected mods.
        ctx.ctext(
            ctx.w / 2,
            ctx.band_top - 36,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "Optional HUD/inventory mods: Mods > Recommended",
                "追加のHUDやインベントリModは Mods > Recommended へ",
            ),
        );
        ctx.ctext(
            ctx.w / 2,
            ctx.band_top - 24,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "Crash reports only - zero gameplay telemetry",
                "クラッシュレポートのみ — ゲームプレイのテレメトリなし",
            ),
        );
    }
}

pub(crate) fn fairplay_tab(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let f = &ctx.state.settings.fair_play;
    let w = ctx.w;
    let rows = [
        (
            WidgetId::FpMinimapMode,
            SettingKey::FpMinimapMode,
            value_label(
                lang,
                "Minimap Mode",
                "ミニマップ",
                f.minimap_mode.label(lang),
            ),
        ),
        (
            WidgetId::FpCaveMap,
            SettingKey::FpAllowCaveMap,
            toggle_label(lang, "Allow Cave Map", "洞窟マップ許可", f.allow_cave_map),
        ),
        (
            WidgetId::FpMobRadar,
            SettingKey::FpAllowMobRadar,
            toggle_label(
                lang,
                "Allow Mob Radar",
                "モブレーダー許可",
                f.allow_mob_radar,
            ),
        ),
        (
            WidgetId::FpRadarScope,
            SettingKey::FpPlayerRadarScope,
            value_label(
                lang,
                "Player Radar Scope",
                "レーダー",
                f.player_radar_scope.label(lang),
            ),
        ),
        (
            WidgetId::FpWaypointTeleport,
            SettingKey::FpAllowWaypointTeleport,
            toggle_label(
                lang,
                "Waypoint Teleport",
                "ウェイポイントTP",
                f.allow_waypoint_teleport,
            ),
        ),
        (
            WidgetId::FpAntiXray,
            SettingKey::FpHostAntiXray,
            toggle_label(
                lang,
                "Host Anti-X-Ray",
                "アンチX線",
                f.host_anti_xray,
            ),
        ),
        (
            WidgetId::FpHideUnderground,
            SettingKey::FpHostHideUnderground,
            toggle_label(
                lang,
                "Hide Underground",
                "地下を隠す",
                f.host_hide_underground,
            ),
        ),
        (
            WidgetId::FpAntiFullbright,
            SettingKey::FpHostAntiFullbright,
            toggle_label(
                lang,
                "Anti-Fullbright",
                "アンチフルブライト",
                f.host_anti_fullbright,
            ),
        ),
    ];
    // Vanilla parity rows: two 150px cells per 310px row.
    for (index, (id, key, label)) in rows.iter().enumerate() {
        let i = (index / 2) as i32;
        let col = (index % 2) as i32;
        opt_live_button(ctx, opt_rect(w, y0, i, col), *id, *key, label);
    }

    // Scope note under the last row (vanilla has no such line; it keeps
    // the opt-in host switches self-explanatory).
    ctx.ctext(
        ctx.w / 2,
        opt_row_y(y0, 4) + 6,
        1,
        pal::TEXT_DIM,
        tr(
            lang,
            "Applies to worlds you host - all opt-in",
            "自分がホストするワールドに適用 — すべてオプトイン",
        ),
    );
}

/// Megu's `Language` page: `LanguageSelectScreen`'s locale list followed
/// by Megu's locale cycler and OS-detect button.
pub(crate) fn language_tab(ctx: &mut Ctx, y0: i32) {
    let locales = language_locale_rows(ctx, y0);
    language_megu_rows(ctx, y0, locales);
}

/// Vanilla 1.21.1 `LanguageSelectScreen`: 18px rows inside a 270px row
/// rectangle, each row a centred language name, the active one
/// highlighted. Rows are clickable through the per-locale widget id.
/// Returns the row count the Megu extras anchor below.
pub(crate) fn language_locale_rows(ctx: &mut Ctx, y0: i32) -> usize {
    let w = ctx.w;
    let cx = w / 2;

    let current_code = ctx.state.active_locale_code().to_owned();
    let locales = ctx.state.available_locales.len();
    for index in 0..locales {
        let entry = &ctx.state.available_locales[index];
        let y = y0 + index as i32 * OPT_LANG_ROW_H;
        // Emit a row only while its whole 18px slot sits inside the
        // options viewport. `ctx.region` does not clip to `clip_top` or
        // `band_top`, so a partially visible row would leak a hitbox
        // into the tab strip above or the footer band below.
        if y < ctx.clip_top || y + OPT_LANG_ROW_H > ctx.band_top {
            continue;
        }
        let r = lr(
            cx - OPT_LANG_ROW_W / 2,
            y,
            OPT_LANG_ROW_W,
            OPT_LANG_ROW_H - 2,
        );
        if entry.code == current_code.as_str() {
            ctx.fill(r.x, r.y, r.w as i32, r.h as i32, pal::BUTTON_HOVER);
            ctx.border(r.x, r.y, r.w as i32, r.h as i32, pal::ACCENT);
        } else if ctx.hovered(WidgetId::LanguageLocale(index)) {
            ctx.fill(r.x, r.y, r.w as i32, r.h as i32, pal::BUTTON_HOVER);
        }
        let name = entry.display_name.as_str();
        let (tx, ty) = ctx.centered_in(cx, r.y, r.h as i32, name, 1);
        ctx.text(tx, ty, 1, pal::TEXT, name);
        ctx.region(WidgetId::LanguageLocale(index), r);
    }
    locales
}

/// Vanilla `LanguageSelectScreen` font toggles (`forceUnicodeFont` and
/// `japaneseGlyphVariants`) anchored directly below the locale rows.
pub(crate) fn language_vanilla_font_rows(ctx: &mut Ctx, y0: i32, locales: usize) {
    let font_y = y0 + locales as i32 * OPT_LANG_ROW_H + OPT_ROW_INSET;
    vanilla_opt_rows(
        ctx,
        font_y,
        &[VanillaOpt::ForceUnicodeFont, VanillaOpt::JapaneseGlyphVariants],
    );
    if ctx.state.settings.vanilla.force_unicode_font {
        let r = opt_rect(ctx.w, font_y, 0, 0);
        if r.y >= ctx.clip_top && r.bottom() <= ctx.band_top {
            ctx.border(r.x, r.y, r.w as i32, r.h as i32, pal::ACCENT);
        }
    }
    if ctx.state.settings.vanilla.japanese_glyph_variants {
        let r = opt_rect(ctx.w, font_y, 0, 1);
        if r.y >= ctx.clip_top && r.bottom() <= ctx.band_top {
            ctx.border(r.x, r.y, r.w as i32, r.h as i32, pal::ACCENT);
        }
    }
}

/// Megu's language extras below the vanilla list: the locale cycler, the
/// OS-locale detect button and the built-in/local pack note.
pub(crate) fn language_megu_rows(ctx: &mut Ctx, y0: i32, locales: usize) {
    let lang = ctx.lang;
    let w = ctx.w;
    let cx = w / 2;

    // --- Megu extras, appended after the vanilla list --------------------
    let list_bottom = y0 + locales as i32 * OPT_LANG_ROW_H + OPT_ROW_INSET;
    let row = |i: i32, col: i32| opt_rect(w, list_bottom + OPT_ROW_INSET, i, col);
    let name = ctx.state.language_display_name();
    opt_cycle(
        ctx,
        row(0, 0),
        OptSlot::Live(WidgetId::LanguageChoice, SettingKey::Language),
        ("Language", "言語"),
        first_chars(&name, 18),
    );
    ctx.btn(
        WidgetId::LanguageDetectOs,
        row(0, 1),
        ctx.state.ui_text(UiTextKey::LanguageAuto),
    );

    let locale = ctx.state.settings.locale;
    let info_y = row(1, 0).y + 6;
    if info_y + 8 <= ctx.band_top {
        ctx.ctext(
            cx,
            info_y,
            1,
            pal::TEXT_DIM,
            &format!(
                "{} — {} · {} {}",
                locale.code(),
                locale.native_name(),
                megu_core::i18n::ALL_BUILTIN_LOCALES.len(),
                tr(lang, "built-in + .json packs", "内蔵 + .jsonパック")
            ),
        );
    }
}
