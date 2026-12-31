// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone overlays: subtitles, scoreboard, title, debug, looking-at,
//! the sign editor and the toast stack.

use crate::state::{Screen, UiState, tr};
use crate::draw::{UiColor, UiDrawList, UiRect, palette as pal, text_width};
use crate::hud_widgets::{HudSnapshot, HudWidgetsRenderer};
use crate::sign_and_chat::SIGN_LINE_COUNT;
use crate::subtitle_hud::SubtitleHudState;
use super::*;

/// Append the spatial-subtitle panel to the HUD draw list.
///
/// `subtitles` is the cue state an embedder feeds from audio events
/// (`client-app`'s `SpatialSubtitleCue` → [`SubtitleHudState::push`]);
/// `state.settings.qol.show_subtitles` is the same opt-in the legacy
/// `hud.subtitles` rows honor. Emits nothing — and returns `false` —
/// while the setting is off or no cue is live. `out` is appended to, so
/// call this after [`UiState::render_into`]/[`layout_screen`]; the panel
/// stacks above every rectangle [`hud_occupied_rects`] reports (hotbar,
/// vitals, XP, actionbar, chat, bossbars, player list, the
/// legacy subtitle rows, and the crafting-conflict button) and never
/// registers hit regions — subtitles are display-only.
pub fn layout_subtitle_hud(
    state: &UiState,
    subtitles: &SubtitleHudState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
) -> bool {
    let mut reserved = Vec::new();
    layout_subtitle_hud_with_scratch(state, subtitles, width, height, out, &mut reserved)
}

/// Buffer-reusing form of [`layout_subtitle_hud`]. `reserved` keeps its
/// allocation across frames and is refilled with the same occupancy geometry.
pub fn layout_subtitle_hud_with_scratch(
    state: &UiState,
    subtitles: &SubtitleHudState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
    reserved: &mut Vec<UiRect>,
) -> bool {
    if !state.settings.qol.show_subtitles || subtitles.is_empty() {
        return false;
    }
    hud_occupied_rects_into(state, width, height, reserved);
    subtitles.render_avoiding(width as f32, height as f32, reserved, out)
}

//
// These composite after [`layout_screen`] exactly like
// [`layout_subtitle_hud`]: each reads its slice of [`HudState`], emits
// nothing while the feature is unpopulated/disabled, and appends to `out`.
// The scoreboard and title reuse the landed `hud_widgets` pack through a
// minimal [`HudSnapshot`] (vitals explicitly disabled so the widget
// renderer never double-draws the hotbar chrome `hud()` already emits);
// the looking-at panel is drawn directly since the widget pack has no
// Jade-style element.

/// Vanilla-style empty snapshot for single-widget renders: every widget
/// off except the one the caller fills in.
pub(crate) fn hud_feature_snapshot() -> HudSnapshot {
    HudSnapshot {
        // `show_vitals = false` + zero XP suppresses every vitals
        // element; the remaining widgets default to empty/hidden.
        vitals: crate::hud_widgets::VitalsState {
            show_vitals: false,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Append the scoreboard sidebar (`hud.scoreboard`) to the HUD draw
/// list: right-edge panel, objective title, score-descending rows capped
/// at the vanilla 15. Returns `false` — emitting nothing — while the
/// state is hidden or empty.
pub fn layout_scoreboard_sidebar(
    state: &UiState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
) -> bool {
    let scoreboard = &state.hud.scoreboard;
    if !scoreboard.should_render() {
        return false;
    }
    let mut snapshot = hud_feature_snapshot();
    snapshot.scoreboard = scoreboard.sidebar();
    let before = out.len();
    HudWidgetsRenderer::with_gui_scale(u32::from(state.ui_scale)).render_with_options(
        &snapshot,
        &state.settings.vanilla,
        width,
        height,
        out,
    );
    out.len() > before
}

/// Append the title/subtitle overlay (`hud.title`) to the HUD draw list:
/// the big title and subtitle centered in the upper third with vanilla
/// fade-in/hold/fade-out alpha driven by
/// [`TitleOverlayState::tick`](crate::state::TitleOverlayState::tick).
/// Returns `false` once the overlay has fully expired.
pub fn layout_title_overlay(
    state: &UiState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
) -> bool {
    let Some(overlay) = state.hud.title_overlay.overlay() else {
        return false;
    };
    let mut snapshot = hud_feature_snapshot();
    snapshot.title = overlay;
    let before = out.len();
    HudWidgetsRenderer::with_gui_scale(u32::from(state.ui_scale)).render_with_options(
        &snapshot,
        &state.settings.vanilla,
        width,
        height,
        out,
    );
    out.len() > before
}

/// Append the vanilla two-column F3 debug overlay
/// (`hud.debug_overlay`) to the HUD draw list: left column at top-left,
/// right column at top-right, exactly like [`Ctx::debug`]'s own claim
/// bookkeeping. Returns `false` while `enabled` is off.
pub fn layout_debug_overlay(
    state: &UiState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
) -> bool {
    let overlay = &state.hud.debug_overlay;
    if !overlay.enabled {
        return false;
    }
    let mut snapshot = hud_feature_snapshot();
    snapshot.debug = overlay.clone();
    let before = out.len();
    HudWidgetsRenderer::with_gui_scale(u32::from(state.ui_scale)).render_with_options(
        &snapshot,
        &state.settings.vanilla,
        width,
        height,
        out,
    );
    out.len() > before
}

/// Append the Jade-style looking-at-block panel (`hud.jade_looking_at`)
/// to the HUD draw list: a compact top-left tooltip with the targeted
/// block's name, mod/position info, tool hint, and mod-provided extra
/// lines. Returns `false` while disabled or targeting nothing.
pub fn layout_looking_at(state: &UiState, width: u32, height: u32, out: &mut UiDrawList) -> bool {
    let looking = &state.hud.looking_at;
    if !looking.is_visible() {
        return false;
    }
    // Canonical vanilla GUI scale — the same grid the rest of the HUD
    // and every other overlay snaps to.
    let ms = megu_core::ui_contract::compute_gui_scale_for_unicode(
        width,
        height,
        u32::from(state.ui_scale),
        state.settings.vanilla.force_unicode_font,
    );
    let lw = (width / ms) as i32;
    let lh = (height / ms) as i32;
    if lw < 48 || lh < 44 {
        return false;
    }

    // Content lines: name, then dim mod/position info, tool hint, and
    // capped extra tooltip lines.
    let mut lines: Vec<(String, UiColor)> = Vec::new();
    let name_cells = ((lw / 2 - 12) / 8).max(1) as usize;
    lines.push((hud_str(looking.name(), name_cells), pal::TEXT));
    let mut info_parts: Vec<String> = Vec::new();
    if let Some(mod_name) = looking.mod_name.as_ref().filter(|m| !m.is_empty()) {
        info_parts.push(hud_str(mod_name, 24));
    }
    if let Some([x, y, z]) = looking.position {
        info_parts.push(format!("{x} {y} {z}"));
    }
    if !info_parts.is_empty() {
        lines.push((info_parts.join("  "), pal::TEXT_DIM));
    }
    if let Some(hint) = looking.tool_hint.as_ref().filter(|t| !t.is_empty()) {
        lines.push((hud_str(hint, name_cells), pal::WARNING));
    }
    for extra in looking
        .extra_lines
        .iter()
        .filter(|l| !l.is_empty())
        .take(crate::magic_hud::LOOKING_AT_MAX_EXTRA_LINES)
    {
        lines.push((hud_str(extra, name_cells), pal::TEXT_DIM));
    }

    const EDGE_L: i32 = 4;
    const ROW_H: i32 = 10;
    const PAD_X: i32 = 4;
    const PAD_Y: i32 = 3;
    // Rows that fit above the bottom edge; oldest extras drop first is
    // wrong here — extras are already capped, so tail rows drop instead.
    let max_rows = ((lh - 2 * EDGE_L) / ROW_H).max(0) as usize;
    let shown = lines.len().min(max_rows);
    if shown == 0 {
        return false;
    }
    let lines = &lines[..shown];
    let panel_w = lines
        .iter()
        .map(|(text, _)| text_width(text, 1) as i32)
        .max()
        .unwrap_or(0)
        + 2 * PAD_X;
    let panel_h = shown as i32 * ROW_H + 2 * PAD_Y - 2;
    if panel_w > lw - 2 * EDGE_L || panel_h > lh - 2 * EDGE_L {
        return false;
    }

    // Reserved HUD chrome in this overlay's logical space; the panel
    // slides down past whatever it would intersect (top-left anchor).
    let reserved: Vec<UiRect> = hud_occupied_rects(state, width, height)
        .iter()
        .map(|r| {
            let x0 = (r.x as f32 / ms as f32).floor() as i32;
            let y0 = (r.y as f32 / ms as f32).floor() as i32;
            let x1 = (r.right() as f32 / ms as f32).ceil() as i32;
            let y1 = (r.bottom() as f32 / ms as f32).ceil() as i32;
            UiRect::new(x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
        })
        .collect();
    let panel_x = EDGE_L;
    let mut top = EDGE_L;
    loop {
        let rect = UiRect::new(panel_x, top, panel_w as u32, panel_h as u32);
        match reserved.iter().find(|r| rect.intersects(**r)) {
            Some(r) => top = r.bottom() + 2,
            None => break,
        }
        if top + panel_h > lh - EDGE_L {
            return false;
        }
    }

    let px = panel_x * ms as i32;
    let py = top * ms as i32;
    let pw = (panel_w * ms as i32) as u32;
    let ph = (panel_h * ms as i32) as u32;
    out.fill_rect(UiRect::new(px, py, pw, ph), pal::PANEL);
    out.border_rect(UiRect::new(px, py, pw, ph), pal::PANEL_BORDER, ms);
    for (i, (text, color)) in lines.iter().enumerate() {
        let budget = (panel_w - 2 * PAD_X).max(0) as usize;
        let clipped = crate::draw::first_px(text, budget);
        if clipped.is_empty() {
            continue;
        }
        out.text_str(
            (panel_x + PAD_X) * ms as i32,
            (top + PAD_Y + i as i32 * ROW_H) * ms as i32,
            ms,
            *color,
            clipped,
        );
    }
    true
}

/// Append the server-driven sign-edit overlay (`state.sign_editor`) to
/// the draw list: a full-screen dim behind a centered wooden panel with
/// the `Edit Sign Message` / `看板のテキスト編集` header, the four
/// editable lines (active line highlighted, char-cell caret at the
/// cursor), and a `[Done]` hint. Returns `false` while no session is
/// open; panel geometry is clamped into the viewport so nothing draws
/// outside `width`×`height` at any size.
/// Append the server-driven sign-edit overlay. This compatibility
/// wrapper preserves the original draw-only API; integrated rendering
/// uses [`layout_sign_editor_region`] so `[Done]` also owns a hit region.
pub fn layout_sign_editor(state: &UiState, width: u32, height: u32, out: &mut UiDrawList) -> bool {
    layout_sign_editor_impl(state, width, height, out).is_some()
}

/// Draw the sign editor and return the physical `[Done]` hit rect.
pub(crate) fn layout_sign_editor_region(
    state: &UiState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
) -> Option<UiRect> {
    layout_sign_editor_impl(state, width, height, out)
}

pub(crate) fn layout_sign_editor_impl(
    state: &UiState,
    width: u32,
    height: u32,
    out: &mut UiDrawList,
) -> Option<UiRect> {
    let Some(editor) = &state.sign_editor else {
        return None;
    };
    // Canonical vanilla GUI scale — the same grid the rest of the HUD
    // and every other overlay snaps to.
    let ms = megu_core::ui_contract::compute_gui_scale_for_unicode(
        width,
        height,
        u32::from(state.ui_scale),
        state.settings.vanilla.force_unicode_font,
    );
    let lw = (width / ms) as i32;
    let lh = (height / ms) as i32;

    const EDGE: i32 = 8;
    const TITLE_H: i32 = 14;
    const ROW_H: i32 = 13;
    const HINT_H: i32 = 14;
    const PAD: i32 = 6;
    let rows_h = ROW_H * SIGN_LINE_COUNT as i32;
    let panel_w = (lw - 2 * EDGE).clamp(0, 300);
    let panel_h = (lh - 2 * EDGE).clamp(0, TITLE_H + rows_h + HINT_H + 2 * PAD);
    if panel_w < 32 || panel_h < 32 {
        return None;
    }
    let px_l = ((lw - panel_w) / 2).max(EDGE.min(lw - panel_w));
    let py_l = ((lh - panel_h) / 2).max(EDGE.min(lh - panel_h));

    // Vanilla `AbstractSignEditScreen` (`Screen.renderTransparentBackground`):
    // vertical translucent gradient `0xC0101010 -> 0xD0101010`.
    out.fill_gradient(
        UiRect::new(0, 0, width, height),
        UiColor::rgba(16, 16, 16, 192),
        UiColor::rgba(16, 16, 16, 208),
    );

    let px = px_l * ms as i32;
    let py = py_l * ms as i32;
    let pw = (panel_w * ms as i32) as u32;
    let ph = (panel_h * ms as i32) as u32;
    // Oak-sign wood: light plank fill, darker frame + line slots.
    const WOOD: UiColor = UiColor::rgb(168, 124, 72);
    const WOOD_DARK: UiColor = UiColor::rgb(104, 72, 40);
    const WOOD_SLOT: UiColor = UiColor::rgb(140, 100, 58);
    const WOOD_SLOT_ACTIVE: UiColor = UiColor::rgb(188, 142, 86);
    const INK: UiColor = UiColor::rgb(34, 24, 12);
    out.fill_rect(UiRect::new(px, py, pw, ph), WOOD);
    out.border_rect(UiRect::new(px, py, pw, ph), WOOD_DARK, ms);

    let inner_w = panel_w - 2 * PAD;
    let title = tr(state.lang(), "Edit Sign Message", "看板のテキスト編集");
    let title = crate::draw::first_px(title, inner_w.max(0) as usize);
    let title_w = text_width(title, ms) as i32;
    let title_y = (py_l + PAD + (TITLE_H - 8) / 2) * ms as i32;
    out.text_str(px + (pw as i32 - title_w) / 2, title_y, ms, INK, title);

    // Four text lines: the active row gets a brighter slot + caret.
    let rows_y = py_l + PAD + TITLE_H;
    for (i, line) in editor.lines().iter().enumerate() {
        let ry = rows_y + i as i32 * ROW_H;
        if ry + ROW_H > py_l + panel_h - HINT_H - 2 {
            break;
        }
        let active = i == editor.active_line();
        let slot = UiRect::new(
            (px_l + PAD) * ms as i32,
            ry * ms as i32,
            (inner_w * ms as i32) as u32,
            (ROW_H - 2) as u32 * ms,
        );
        out.fill_rect(slot, if active { WOOD_SLOT_ACTIVE } else { WOOD_SLOT });
        if active {
            out.border_rect(slot, UiColor::rgb(238, 226, 190), ms.max(1));
        }
        let text_pad = 3;
        let budget = (inner_w - 2 * text_pad).max(0) as usize;
        let clipped = crate::draw::first_px(line, budget);
        let tx = (px_l + PAD + text_pad) * ms as i32;
        let ty = (ry + (ROW_H - 2 - 8) / 2) * ms as i32;
        out.text_str(tx, ty, ms, INK, clipped);
        if active {
            // Caret: 1-cell sliver at the cursor's cell offset inside the
            // clipped text, clamped into the slot's right edge.
            let prefix_text: String = line.chars().take(editor.cursor_col()).collect();
            let prefix = crate::draw::first_px(&prefix_text, budget);
            let caret_x = (tx + text_width(prefix, ms) as i32)
                .min(slot.right() - ms as i32)
                .max(tx);
            out.fill_rect(
                UiRect::new(caret_x, ty, ms, 8 * ms),
                UiColor::rgb(240, 232, 210),
            );
        }
    }

    // Vanilla 1.21.1 `AbstractSignEditScreen.init:53`:
    // `Done` button at `(width / 2 - 100, height / 4 + 144, 200, 20)`.
    let done_w = 200.min((lw - 8).max(24));
    let done_h = 20.min((lh - 4).max(12));
    let done_x_l = lw / 2 - done_w / 2;
    let done_y_l = (lh / 4 + 144).min((lh - done_h - 4).max(0));
    let done = UiRect::new(
        done_x_l * ms as i32,
        done_y_l * ms as i32,
        (done_w * ms as i32) as u32,
        (done_h * ms as i32) as u32,
    );
    out.fill_rect(done, pal::BUTTON);
    out.border_rect(done, pal::BUTTON_BORDER, ms.max(1));
    let ms_i = ms as i32;
    out.fill_rect(
        UiRect::new(
            done.x + ms_i,
            done.y + ms_i,
            done.w.saturating_sub(2 * ms),
            ms,
        ),
        UiColor::rgba(255, 255, 255, 42),
    );
    out.fill_rect(
        UiRect::new(
            done.x + ms_i,
            done.bottom() - 2 * ms_i,
            done.w.saturating_sub(2 * ms),
            ms,
        ),
        UiColor::rgba(0, 0, 0, 82),
    );
    let label = tr(state.lang(), "Done", "完了");
    let label = crate::draw::first_px(label, (done_w - 8).max(0) as usize);
    let label_w = text_width(label, ms) as i32;
    let label_y = done.y + ((done.h as i32 - 8 * ms_i) / 2).max(0);
    out.text_shadowed_str(
        done.x + (done.w as i32 - label_w) / 2,
        label_y,
        ms,
        pal::TEXT,
        label,
    );
    Some(done)
}

/// Append the toast-notification stack (`state.toasts`) to the draw
/// list: a bounded, right-anchored stack with a severity stripe and
/// fade alpha — display-only, no hit regions. On the in-game HUD every
/// toast slides below whatever [`hud_occupied_rects`] reports
/// (bossbars, MagicHUD status badges); menu screens keep the free
/// top-right corner. Returns `false` — emitting nothing — while
/// `settings.qol.toast_notifications` is off or the queue is empty.
pub fn layout_toast_stack(state: &UiState, width: u32, height: u32, out: &mut UiDrawList) -> bool {
    if !state.settings.qol.toast_notifications || state.toasts.is_empty() {
        return false;
    }
    // Canonical vanilla GUI scale — the same grid the rest of the HUD
    // and every other overlay snaps to.
    let ms = megu_core::ui_contract::compute_gui_scale_for_unicode(
        width,
        height,
        u32::from(state.ui_scale),
        state.settings.vanilla.force_unicode_font,
    );
    let lw = (width / ms) as i32;
    let lh = (height / ms) as i32;
    if lw < 64 || lh < 48 {
        return false;
    }

    const EDGE: i32 = 4;
    const ROW_H: i32 = 10;
    const PAD: i32 = 3;
    const STRIPE_W: i32 = 3;
    let max_w = (lw / 2).clamp(40, 190);
    let text_cells = ((max_w - 2 * PAD - STRIPE_W) / 8).max(1) as usize;

    // Reserved HUD chrome in this overlay's logical space; empty on
    // menus where the top-right corner is already clear.
    let reserved: Vec<UiRect> = if state.screen == Screen::InGameHud {
        hud_occupied_rects(state, width, height)
            .iter()
            .map(|r| {
                let x0 = (r.x as f32 / ms as f32).floor() as i32;
                let y0 = (r.y as f32 / ms as f32).floor() as i32;
                let x1 = (r.right() as f32 / ms as f32).ceil() as i32;
                let y1 = (r.bottom() as f32 / ms as f32).ceil() as i32;
                UiRect::new(x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut y = EDGE;
    let mut drew = false;
    for toast in state.toasts.visible() {
        let title = hud_str(&toast.title, text_cells);
        let body = hud_str(&toast.body, text_cells);
        let rows = 1 + usize::from(!body.is_empty());
        let line_w = [title.as_str(), body.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| text_width(s, 1) as i32)
            .max()
            .unwrap_or(0);
        let pw = (line_w + 2 * PAD + STRIPE_W + 2).min(max_w);
        let ph = rows as i32 * ROW_H + 2 * PAD - 1;
        let px = (lw - EDGE - pw).max(EDGE);
        // Slide below whatever HUD chrome the panel would intersect.
        loop {
            let rect = UiRect::new(px, y, pw as u32, ph as u32);
            match reserved.iter().find(|r| rect.intersects(**r)) {
                Some(r) => y = r.bottom() + 2,
                None => break,
            }
            if y + ph > lh - EDGE {
                break;
            }
        }
        if y + ph > lh - EDGE {
            break; // No room for this toast or anything below it.
        }
        let a = toast.alpha();
        let fade = |c: UiColor| c.with_alpha((f32::from(c.a) * a).round() as u8);
        let (ppx, ppy) = (px * ms as i32, y * ms as i32);
        let (ppw, pph) = ((pw * ms as i32) as u32, (ph * ms as i32) as u32);
        out.fill_rect(UiRect::new(ppx, ppy, ppw, pph), fade(pal::PANEL));
        out.border_rect(UiRect::new(ppx, ppy, ppw, pph), fade(pal::PANEL_BORDER), ms);
        let stripe = match toast.kind {
            crate::qol_helpers::ToastKind::Info => pal::TEXT_DIM,
            crate::qol_helpers::ToastKind::Success => pal::ACCENT,
            crate::qol_helpers::ToastKind::Warning => pal::WARNING,
            crate::qol_helpers::ToastKind::Error => pal::DANGER,
        };
        out.fill_rect(
            UiRect::new(ppx, ppy, STRIPE_W as u32 * ms, pph),
            fade(stripe),
        );
        out.text_str(
            (px + STRIPE_W + PAD) * ms as i32,
            (y + PAD) * ms as i32,
            ms,
            fade(pal::TEXT),
            &title,
        );
        if !body.is_empty() {
            out.text_str(
                (px + STRIPE_W + PAD) * ms as i32,
                (y + PAD + ROW_H) * ms as i32,
                ms,
                fade(pal::TEXT_DIM),
                &body,
            );
        }
        y += ph + 4;
        drew = true;
    }
    // "+N more" tail for toasts waiting behind the visible window.
    if drew {
        let pending = state.toasts.pending_count();
        if pending > 0 && y + ROW_H <= lh - EDGE {
            let label = format!("+{pending} more");
            let tw = text_width(&label, 1) as i32;
            out.text_str(
                (lw - EDGE - tw) * ms as i32,
                y * ms as i32,
                ms,
                pal::TEXT_DIM,
                &label,
            );
        }
    }
    drew
}
