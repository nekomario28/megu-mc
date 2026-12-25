// SPDX-License-Identifier: LGPL-3.0-or-later
//! Controls, key binds and audio settings tabs.

use std::borrow::Cow;
use crate::state::{KeyBindsView, SettingKey, SoundBus, UiLang, WidgetId, tr};
use crate::draw::palette as pal;
use crate::vanilla_options::VanillaOpt;
use super::*;

/// Human-friendly display name for a raw `winit` key/button name stored
/// in `settings.keys`: `"KeyW"` → `"W"`, `"Digit3"` → `"3"`,
/// `"ShiftLeft"` → `"L-Shift"`/`"左Shift"`, `"Slash"` → `"/"`,
/// `"Escape"` → `"Esc"`, `"Numpad4"` → `"Num4"`, … Unknown names pass
/// through unchanged so the Controls tab never shows raw SDL enums.
///
/// The Controls tab is rebuilt from scratch every frame, so the result is a
/// [`Cow`] that borrows either `raw` itself or a `'static` label: the 40-odd
/// fixed names and the `"KeyW"`/`"Digit3"` fast paths never touch the heap,
/// and `"Numpad*"` is the only arm that allocates.
pub fn format_key_label(raw: &str, lang: UiLang) -> Cow<'_, str> {
    if let Some(rest) = raw.strip_prefix("Key") {
        if rest.len() == 1 && rest.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return Cow::Borrowed(rest);
        }
    }
    if let Some(rest) = raw.strip_prefix("Digit") {
        if rest.len() == 1 && rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Cow::Borrowed(rest);
        }
    }
    if let Some(rest) = raw.strip_prefix("Numpad") {
        if !rest.is_empty() {
            return Cow::Owned(format!("Num{rest}"));
        }
    }
    Cow::Borrowed(match raw {
        "Space" => tr(lang, "Space", "スペース"),
        "ShiftLeft" => tr(lang, "L-Shift", "左Shift"),
        "ShiftRight" => tr(lang, "R-Shift", "右Shift"),
        "ControlLeft" => tr(lang, "L-Ctrl", "左Ctrl"),
        "ControlRight" => tr(lang, "R-Ctrl", "右Ctrl"),
        "AltLeft" => tr(lang, "L-Alt", "左Alt"),
        "AltRight" => tr(lang, "R-Alt", "右Alt"),
        "SuperLeft" => tr(lang, "L-Super", "左Super"),
        "SuperRight" => tr(lang, "R-Super", "右Super"),
        "Escape" => "Esc",
        "Backspace" => "BS",
        "Enter" | "Return" | "NumpadEnter" => "Enter",
        "CapsLock" => "Caps",
        "ArrowUp" => tr(lang, "Up", "上"),
        "ArrowDown" => tr(lang, "Down", "下"),
        "ArrowLeft" => tr(lang, "Left", "左"),
        "ArrowRight" => tr(lang, "Right", "右"),
        "PageUp" => "PgUp",
        "PageDown" => "PgDn",
        "Insert" => "Ins",
        "Delete" => "Del",
        "Slash" => "/",
        "Backslash" => "\\",
        "Minus" => "-",
        "Equal" => "=",
        "Comma" => ",",
        "Period" => ".",
        "Semicolon" => ";",
        "Apostrophe" => "'",
        "Grave" | "Backquote" => "`",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Unbound" | "key.keyboard.unknown" => tr(lang, "Not Bound", "未設定"),
        "MouseLeft" | "Mouse1" => "LMB",
        "MouseRight" | "Mouse2" => "RMB",
        "MouseMiddle" | "Mouse3" => "MMB",
        // Unknown names pass through unchanged.
        _ => raw,
    })
}

/// The seventeen original `ControlsScreen` bind rows, in the shipped `[keys]`
/// order: `(canonical action id, English, Japanese)`. The Key Binds list reuses
/// these labels so both Controls surfaces name a bind the same way.
pub(crate) const CONTROL_KEY_LABELS: [(&str, &str, &str); 17] = [
    ("key.forward", "Forward", "前進"),
    ("key.back", "Back", "後退"),
    ("key.left", "Left", "左"),
    ("key.right", "Right", "右"),
    ("key.jump", "Jump", "ジャンプ"),
    ("key.sneak", "Sneak", "スニーク"),
    ("key.sprint", "Sprint", "ダッシュ"),
    ("key.inventory", "Inventory", "インベントリ"),
    ("key.drop", "Drop", "ドロップ"),
    ("key.swapOffhand", "Swap Offhand", "オフハンド"),
    ("key.chat", "Chat", "チャット"),
    ("key.command", "Command", "コマンド"),
    ("key.zoom", "Zoom", "ズーム"),
    ("key.togglePerspective", "Perspective", "カメラ切替"),
    ("key.fullscreen", "Fullscreen", "フルスクリーン"),
    ("key.advancements", "Advancements", "進捗"),
    ("key.sort_inventory", "Item Sort", "アイテム整理"),
];

/// Localized label of one bind row: the shipped Controls translations for the
/// seventeen original binds, then Megu's own registered actions, then the
/// action name the registry carries (a mod's own `<modid>.key.<name>`
/// translation is resolved by the host catalog before it reaches this crate).
pub(crate) fn control_key_label<'a>(lang: UiLang, id: &str, fallback: &'a str) -> &'a str {
    for (known_id, en, ja) in CONTROL_KEY_LABELS {
        if known_id == id {
            return tr(lang, en, ja);
        }
    }
    // Megu's own actions are localized here rather than in
    // `CONTROL_KEY_LABELS`, which is index-aligned to the legacy seventeen
    // `[keys]` slots the Controls overview grid paints — appending to it
    // would add a grid row and shift every bind below it.
    if id == crate::state::KEYBIND_MEGU_CLAIMS {
        return tr(lang, "Chunk Claims", "クレーム管理");
    }
    if id == crate::state::KEYBIND_VOICE_PTT {
        return tr(lang, "Voice Push-to-Talk", "ボイス プッシュトゥトーク");
    }
    if id == crate::state::KEYBIND_VOICE_MUTE {
        return tr(lang, "Voice Mic Mute", "ボイス マイクミュート");
    }
    fallback
}

/// Human-readable header of a `key.categories.*` id. Vanilla's six categories
/// get their translated names; anything else — a mod's own category key —
/// shows its leaf segment capitalized, so a new mod category needs no code.
pub(crate) fn keybind_category_label(lang: UiLang, category: &str) -> String {
    match category {
        "key.categories.movement" => tr(lang, "Movement", "移動").to_owned(),
        "key.categories.gameplay" => tr(lang, "Gameplay", "ゲームプレイ").to_owned(),
        "key.categories.inventory" => tr(lang, "Inventory", "インベントリ").to_owned(),
        "key.categories.multiplayer" => tr(lang, "Multiplayer", "マルチプレイ").to_owned(),
        "key.categories.misc" => tr(lang, "Miscellaneous", "共通").to_owned(),
        "key.categories.spectator" => tr(lang, "Spectator", "スペクテイター").to_owned(),
        "key.categories.megu" => "Megu".to_owned(),
        other => {
            let leaf = other.rsplit('.').next().unwrap_or(other);
            let mut chars = leaf.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => other.to_owned(),
            }
        }
    }
}

pub(crate) fn controls_tab(ctx: &mut Ctx, y0: i32) {
    if ctx.state.keybinds_view == KeyBindsView::Binds {
        key_binds_list(ctx, y0);
        return;
    }
    let lang = ctx.lang;
    let row = row_slots(ctx, y0);

    // --- Vanilla `ControlsScreen` rows, in shipped order -----------------
    // "Mouse Settings..." and "Key Binds..." are plain buttons that open
    // sub-screens in vanilla; this client renders the pointer settings
    // inline, so the first cell carries the vanilla `rawMouseInput`
    // toggle instead of a button that would open nothing.
    let vanilla = &ctx.state.settings.vanilla;
    opt_cycle(
        ctx,
        row(0, 0),
        OptSlot::Live(
            WidgetId::ControlRawMouseInput,
            SettingKey::ControlRawMouseInput,
        ),
        ("Raw Input", "生入力"),
        onoff(vanilla.raw_mouse_input),
    );
    ctx.button(
        WidgetId::ControlKeyBinds,
        row(0, 1),
        tr(lang, "Key Binds...", "キー割り当て..."),
        true,
    );
    // `Options.toggleCrouch()` / `toggleSprint()` share the accessibility
    // rows' `VanillaOpt` handlers so the two screens can never disagree.
    opt_cycle(
        ctx,
        row(1, 0),
        OptSlot::Live(
            WidgetId::VanillaOpt(VanillaOpt::ToggleCrouch),
            SettingKey::ControlToggleCrouch,
        ),
        ("Sneak", "スニーク"),
        if vanilla.toggle_crouch {
            tr(lang, "Toggle", "トグル")
        } else {
            tr(lang, "Hold", "長押し")
        },
    );
    opt_cycle(
        ctx,
        row(1, 1),
        OptSlot::Live(
            WidgetId::VanillaOpt(VanillaOpt::ToggleSprint),
            SettingKey::ControlToggleSprint,
        ),
        ("Sprint", "ダッシュ"),
        if vanilla.toggle_sprint {
            tr(lang, "Toggle", "トグル")
        } else {
            tr(lang, "Hold", "長押し")
        },
    );
    // `Options.autoJump()` / `operatorItemsTab()`.
    opt_cycle(
        ctx,
        row(2, 0),
        OptSlot::Live(
            WidgetId::VanillaOpt(VanillaOpt::AutoJump),
            SettingKey::ControlAutoJump,
        ),
        ("Auto-Jump", "自動ジャンプ"),
        onoff(vanilla.auto_jump),
    );
    opt_cycle(
        ctx,
        row(2, 1),
        OptSlot::Live(
            WidgetId::ControlOperatorItemsTab,
            SettingKey::ControlOperatorItemsTab,
        ),
        ("Operator Items Tab", "管理アイテムタブ"),
        onoff(vanilla.operator_items_tab),
    );

    // --- Megu extras: the pointer settings vanilla keeps in a sub-screen --
    // The slider is the live vanilla `Options.sensitivity()` percent row;
    // the separate Mouse Settings screen is still a layout follow-up.
    let sens = ctx.state.settings.mouse_sensitivity_pct.clamp(10, 200) as i32;
    opt_slider_row(
        ctx,
        row(3, 0),
        OptSlot::Live(WidgetId::ControlSensitivity, SettingKey::MouseSensitivityPct),
        &opt_percent(lang, "Sensitivity", "感度", sens),
        (sens - 10) as f32 / 190.0,
    );
    opt_cycle(
        ctx,
        row(3, 1),
        OptSlot::Live(WidgetId::VideoInvertY, SettingKey::DisplayInvertY),
        ("Invert Mouse", "マウス反転"),
        onoff(ctx.state.settings.mouse_invert_y),
    );
    // `Options.mouseWheelSensitivity()` / `discrete_mouse_scroll()`.
    let wheel = ctx.state.settings.vanilla.mouse_wheel_sensitivity;
    opt_slider_row(
        ctx,
        row(4, 0),
        OptSlot::Live(WidgetId::ControlMouseWheel, SettingKey::ControlMouseWheelSensitivity),
        &opt_percent(
            lang,
            "Scroll Sensitivity",
            "スクロール感度",
            (wheel * 100.0) as i32,
        ),
        (wheel as f32 / 2.0).clamp(0.0, 1.0),
    );
    opt_cycle(
        ctx,
        row(4, 1),
        OptSlot::Live(
            WidgetId::ControlDiscreteScroll,
            SettingKey::ControlDiscreteMouseScroll,
        ),
        ("Discrete Scroll", "離散スクロール"),
        onoff(ctx.state.settings.vanilla.discrete_mouse_scroll),
    );

    // --- Key binds ------------------------------------------------------
    // Vanilla `KeyBindsList` rows are the action name plus a 75px key
    // button. They are laid out two per 310px row here because the
    // dedicated Key Binds sub-screen does not exist in the screen state
    // yet (see the slice report): one column would push the last binds
    // below an unscrollable viewport.
    for (index, (_, en, ja)) in CONTROL_KEY_LABELS.iter().enumerate() {
        let col = (index / 9) as i32;
        let i = 5 + (index % 9) as i32;
        let r = row(i, col);
        // A bind row paints only while its whole cell sits inside the
        // options viewport — the same test [`Ctx::button`] applies to the
        // key cell, so a scrolled-away row never leaves an orphan caption
        // (or a caption under the footer band).
        if r.y < ctx.clip_top || r.bottom() > ctx.band_top {
            continue;
        }
        ctx.text(
            r.x,
            r.y + (OPT_H - 8) / 2,
            1,
            pal::TEXT,
            crate::draw::first_px(tr(lang, en, ja), (OPT_W - 77) as usize),
        );
        let binding = if ctx.state.capturing_key_binding == Some(index) {
            Cow::Borrowed(tr(lang, "Press…", "キーを押す"))
        } else {
            format_key_label(ctx.state.settings.keys.get(index).unwrap_or("-"), lang)
        };
        ctx.btn(
            WidgetId::ControlKey(index),
            lr(r.x + OPT_W - 75, r.y, 75, OPT_H),
            &binding,
        );
    }

    // Capture prompt under the bind grid.
    if ctx.state.capturing_key_binding.is_some() {
        let r = row(14, 0);
        if r.y >= ctx.clip_top && r.y + 8 <= ctx.band_top {
            ctx.text(
                r.x,
                r.y + 6,
                1,
                pal::ACCENT,
                tr(
                    lang,
                    "Press any key… Esc cancels",
                    "キーを押してください… (Escでキャンセル)",
                ),
            );
        }
    }
}

/// Vanilla `KeyBindsScreen`: every vanilla and mod rebind under its category
/// header, with a per-row `Reset` and a `Reset All` footer.
///
/// Rows paint in [`UiState::keybind_row_order`]'s order, so
/// `WidgetId::KeyBindRow(i)` / `WidgetId::KeyBindReset(i)` address exactly the
/// row the player sees. A binding that collides with another row in an
/// overlapping context paints red with the same `[!]` badge the other settings
/// pages use, an unbound row reads `Not Bound`, and an armed capture shows the
/// press-a-key prompt in its cell.
pub(crate) fn key_binds_list(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let categories = ctx.state.keybind_categories();
    let x = opt_col_x(ctx.w, 0);
    let label_px = (OPT_ROW_W - KEYBIND_CELL_W - KEYBIND_RESET_W - 8).max(20) as usize;
    let mut line = 0i32;
    let mut flat = 0usize;
    for category in &categories {
        let header = lr(x, opt_row_y(y0, line), OPT_ROW_W, OPT_H);
        line += 1;
        if header.y >= ctx.clip_top && header.bottom() <= ctx.band_top {
            let title = keybind_category_label(lang, &category.category);
            ctx.text(
                header.x,
                header.y + (OPT_H - 8) / 2,
                1,
                pal::ACCENT,
                crate::draw::first_px(&title, OPT_ROW_W as usize),
            );
        }
        for row in &category.rows {
            let r = lr(x, opt_row_y(y0, line), OPT_ROW_W, OPT_H);
            line += 1;
            let index = flat;
            flat += 1;
            if r.y < ctx.clip_top || r.bottom() > ctx.band_top {
                continue;
            }
            let label = control_key_label(lang, &row.id, &row.action);
            let caption = if row.conflicted {
                format!("{label} [!]")
            } else {
                label.to_string()
            };
            ctx.text(
                r.x,
                r.y + (OPT_H - 8) / 2,
                1,
                if row.conflicted { pal::WARNING } else { pal::TEXT },
                crate::draw::first_px(&caption, label_px),
            );
            let reset = lr(
                r.right() - KEYBIND_CELL_W - KEYBIND_RESET_W - 4,
                r.y,
                KEYBIND_RESET_W,
                OPT_H,
            );
            ctx.btn(
                WidgetId::KeyBindReset(index),
                reset,
                tr(lang, "Reset", "リセット"),
            );
            let cell = lr(r.right() - KEYBIND_CELL_W, r.y, KEYBIND_CELL_W, OPT_H);
            let binding = if row.capturing {
                Cow::Borrowed(tr(lang, "Press…", "キーを押す"))
            } else {
                format_key_label(&row.key, lang)
            };
            ctx.btn(WidgetId::KeyBindRow(index), cell, &binding);
            if row.conflicted {
                ctx.border(
                    cell.x,
                    cell.y,
                    cell.right() - cell.x,
                    cell.bottom() - cell.y,
                    pal::WARNING,
                );
            }
        }
    }
    let actions = lr(x, opt_row_y(y0, line), OPT_ROW_W, OPT_H);
    if actions.y >= ctx.clip_top && actions.bottom() <= ctx.band_top {
        let half = (OPT_ROW_W - 4) / 2;
        ctx.btn(
            WidgetId::KeyBindResetAll,
            lr(actions.x, actions.y, half, OPT_H),
            tr(lang, "Reset All", "全部リセット"),
        );
        ctx.btn(
            WidgetId::KeyBindBack,
            lr(actions.x + half + 4, actions.y, half, OPT_H),
            tr(lang, "Done", "戻す"),
        );
    }
    if ctx.state.capturing_keybind_id.is_some() {
        let prompt = lr(x, opt_row_y(y0, line + 1), OPT_ROW_W, OPT_H);
        if prompt.y >= ctx.clip_top && prompt.y + 8 <= ctx.band_top {
            ctx.text(
                prompt.x,
                prompt.y + 6,
                1,
                pal::ACCENT,
                tr(
                    lang,
                    "Press any key… Esc unbinds",
                    "キーを押してください… (Escで未設定)",
                ),
            );
        }
    }
}

/// Megu's `Audio` tab (`Megu Settings...`): Megu-exclusive audio extras only
/// (zero vanilla Minecraft sound settings mixed in — those live exclusively
/// on Vanilla `Options -> Music & Sounds...`).
pub(crate) fn audio_tab(ctx: &mut Ctx, y0: i32) {
    audio_megu_rows(ctx, y0);
}

/// Vanilla 1.21.1 `SoundOptionsScreen` (`frj`):
/// row 0 = wide `310×20` `Master Volume` (`list.addBig`),
/// rows 1..=5 = the 9 category volume sliders (`list.addSmall`),
/// row 6 = wide `310×20` `Device` (`list.addBig`),
/// row 7 = `(Show Subtitles, Directional Audio)`.
pub(crate) fn audio_vanilla_rows(ctx: &mut Ctx, y0: i32) {
    let w = ctx.w;
    let row = |i: i32, col: i32| opt_rect(w, y0, i, col);
    let wide = |i: i32| lr(opt_col_x(w, 0), opt_row_y(y0, i), OPT_ROW_W, OPT_H);
    let volume = |pct: u8| pct as f32 / 100.0;

    // Row 0: wide Master Volume slider.
    let master_pct = ctx.state.settings.audio.bus_percent(SoundBus::Master);
    let (m_key, m_en, m_ja) = audio_bus_caption_keyed(SoundBus::Master);
    let master_cap = ctx.vopt_percent(m_key, m_en, m_ja, i32::from(master_pct));
    opt_slider_row(
        ctx,
        wide(0),
        OptSlot::Live(WidgetId::AudioMaster, SettingKey::AudioMaster),
        &master_cap,
        volume(master_pct),
    );

    // Rows 1..=5: the 9 remaining `SoundSource` sliders, two per row.
    for (index, bus) in SoundBus::ALL.iter().skip(1).enumerate() {
        let r = row(1 + (index / 2) as i32, (index % 2) as i32);
        let percent = ctx.state.settings.audio.bus_percent(*bus);
        let (vkey, en, ja) = audio_bus_caption_keyed(*bus);
        let cap = ctx.vopt_percent(vkey, en, ja, i32::from(percent));
        opt_slider_row(
            ctx,
            r,
            OptSlot::Live(bus.widget_id(), bus.setting_key()),
            &cap,
            volume(percent),
        );
    }

    // Row 6: wide Device cycler (`Options.soundDevice()`).
    let dev_val = ctx
        .vtr("options.audioDevice.default", "System Default", "システム標準")
        .to_owned();
    opt_cycle_v(
        ctx,
        wide(6),
        OptSlot::Inert,
        "options.audioDevice",
        ("Device", "デバイス"),
        &dev_val,
    );

    // Row 7: `(Show Subtitles, Directional Audio)`.
    let sub_val = ctx.vonoff(ctx.state.settings.qol.show_subtitles).to_owned();
    opt_cycle_v(
        ctx,
        row(7, 0),
        OptSlot::Live(WidgetId::QolSubtitles, SettingKey::QolShowSubtitles),
        "options.showSubtitles",
        ("Show Subtitles", "字幕を表示"),
        &sub_val,
    );
    let dir_val = ctx
        .vonoff(ctx.state.settings.audio.directional_audio)
        .to_owned();
    opt_cycle_v(
        ctx,
        row(7, 1),
        OptSlot::Live(WidgetId::AudioDirectional, SettingKey::AudioDirectional),
        "options.directionalAudio",
        ("Directional Audio", "方向性のある音"),
        &dir_val,
    );
}

/// `soundCategory.*` translation key and fallback pair for one [`SoundBus`].
pub(crate) fn audio_bus_caption_keyed(bus: SoundBus) -> (&'static str, &'static str, &'static str) {
    (
        bus.caption_key(),
        bus.label(UiLang::En),
        bus.label(UiLang::Ja),
    )
}

/// Megu's exclusive audio extras (starting at row 0 on `Megu Settings -> Audio`):
/// opt-in 3D-audio engine switch, spike limiter, same-sound coalescing cap,
/// explanatory hint, and opt-in Proximity Voice block. Zero vanilla Minecraft
/// sound settings appear here.
pub(crate) fn audio_megu_rows(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let a = &ctx.state.settings.audio;
    let row = row_slots(ctx, y0);
    let volume = |pct: u8| pct as f32 / 100.0;

    // Row 0: Megu's own 3D-audio engine switch (`visual.spatial_audio_3d`).
    opt_cycle(
        ctx,
        row(0, 0),
        OptSlot::Live(WidgetId::AudioSpatial3d, SettingKey::AudioSpatial3d),
        ("3D Audio (Megu)", "3Dオーディオ (Megu)"),
        onoff(ctx.state.settings.visual.spatial_audio_3d),
    );

    // Row 1: Megu mixer safety sliders.
    opt_slider_row(
        ctx,
        row(1, 0),
        OptSlot::Live(WidgetId::AudioMaxVolumeCap, SettingKey::AudioMaxVolumeCap),
        &opt_value(
            lang,
            "Limiter",
            "ガード",
            a.max_volume_cap_label(lang),
        ),
        volume(a.max_volume_cap),
    );
    opt_slider_row(
        ctx,
        row(1, 1),
        OptSlot::Live(
            WidgetId::AudioMaxConcurrent,
            SettingKey::AudioMaxConcurrentSameSound,
        ),
        &opt_value(
            lang,
            "Same-Sound Limit",
            "重複音の制限",
            format!("{}/tick", a.max_concurrent_same_sound),
        ),
        (a.max_concurrent_same_sound as f32 - 1.0) / 31.0,
    );

    let hint = row(2, 0);
    ctx.ctext(
        ctx.w / 2,
        hint.y + 6,
        1,
        pal::TEXT_DIM,
        tr(
            lang,
            "Limiter caps spike loudness; coalescing thins stacked sounds",
            "リミッターは音量スパイクを抑制し、重複音を間引きます",
        ),
    );

    audio_voice_rows(ctx, y0);
}

/// Megu's opt-in native Proximity Voice (`VCR1`) block, parked below the
/// hint line so vanilla's own `SoundOptionsScreen` rows keep their exact
/// shipped layout and position.
///
/// The master switch is always the last row of the page; the `Voice Mode`
/// and `Microphone` companions paint on the next row only while it is ON,
/// so a pure-vanilla client sees one extra row at most and captures no
/// microphone at all. Every row goes through `opt_live_button`, so the
/// session dirty marker, per-item revert and `Reset All` treat them like
/// any other options row.
pub(crate) fn audio_voice_rows(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let a = &ctx.state.settings.audio;
    let row = row_slots(ctx, y0);

    // `Proximity Voice: OFF / ON` — the gate for everything below it.
    opt_live_button(
        ctx,
        row(crate::state::AUDIO_VOICE_SWITCH_ROW, 0),
        WidgetId::AudioProximityVoice,
        SettingKey::AudioProximityVoice,
        &toggle_label(
            lang,
            "Proximity Voice",
            "近接ボイス",
            a.proximity_voice_enabled,
        ),
    );
    if !a.proximity_voice_enabled {
        return;
    }

    // `Voice Mode: Push-to-Talk / Voice Activity`. Both values are named
    // in full rather than abbreviated so neither language reads as
    // jargon: PTT is what a hold-to-talk player looks for, and the open
    // mic stop says what it actually does.
    opt_live_button(
        ctx,
        row(crate::state::AUDIO_VOICE_PAIR_ROW, 0),
        WidgetId::AudioVoicePushToTalk,
        SettingKey::AudioVoicePushToTalk,
        &value_label(
            lang,
            "Voice Mode",
            "送信方式",
            if a.voice_push_to_talk {
                tr(lang, "Push-to-Talk", "PTT")
            } else {
                tr(lang, "Voice Activity", "自動検出")
            },
        ),
    );
    // `Microphone: Active / Muted`.
    opt_live_button(
        ctx,
        row(crate::state::AUDIO_VOICE_PAIR_ROW, 1),
        WidgetId::AudioVoiceMicMute,
        SettingKey::AudioVoiceMicMute,
        &value_label(
            lang,
            "Microphone",
            "マイク",
            if a.voice_mic_muted {
                tr(lang, "Muted", "ミュート")
            } else {
                tr(lang, "Active", "有効")
            },
        ),
    );
}
