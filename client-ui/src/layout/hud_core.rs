// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD frame assembly, stack geometry, and the cartography preview.

use crate::state::{
    ChatTrustBadge, HudState, HudSubtitle, MinimapMode, Screen, SubtitleDirection, UiState,
    VisualStylePreset, tr,
};
use megu_core::sys_metrics::format_mini_hud_lines as format_compact_debug_hud_lines;
use crate::draw::{UiColor, UiRect, palette as pal, text_width};
use crate::hud_widgets::{MAX_ROWS_PER_COLUMN, TAB_HEAD_COLUMN};
use crate::vanilla_metrics as vm;
use super::*;

/// Shared hold-Tab player-list geometry. Vanilla fills wide overlays in
/// columns (up to twenty rows per column); keeping the calculation here
/// lets the painter and [`hud_occupied_rects`] collision mirror agree
/// exactly at every viewport size.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlayerListGeometry {
    pub(crate) panel_x: i32,
    pub(crate) panel_y: i32,
    pub(crate) panel_w: i32,
    pub(crate) panel_h: i32,
    pub(crate) col_w: i32,
    pub(crate) rows_used: usize,
    /// Rows one column holds — vanilla `PlayerTabOverlay`'s
    /// `MAX_ROWS_PER_COLUMN` band, capped by the height that actually fits. The
    /// painter uses it as the column stride so the last column is *short*
    /// (20 then 5) instead of the roster being spread evenly (13 then 12).
    pub(crate) stride: usize,
    pub(crate) shown: usize,
    pub(crate) extra: usize,
    pub(crate) header_rows: usize,
    pub(crate) footer_rows: usize,
}

pub(crate) const TAB_LINE_H: i32 = 11;

pub(crate) fn player_list_geometry(hud: &HudState, w: i32, h: i32, boss_bottom: i32) -> PlayerListGeometry {
    let player_count = hud.players.len();
    let max_name_w = hud
        .players
        .iter()
        .map(|(name, _)| text_width(&hud_str(name, 32), 1) as i32)
        .max()
        .unwrap_or(0);
    let py = boss_bottom + 4;
    let available_rows = ((h - 4 - (py + 14)) / TAB_LINE_H).max(0) as usize;
    // Leave room for at least one player row. Bound server-authored multiline
    // text so neither the footer nor the roster is pushed off-screen.
    let header_rows = hud
        .tab_header
        .lines()
        .count()
        .min(4)
        .min(available_rows.saturating_sub(1) / 2);
    let footer_rows = hud
        .tab_footer
        .lines()
        .count()
        .min(4)
        .min(available_rows.saturating_sub(header_rows + 1));
    let rows_per_col = (available_rows - header_rows - footer_rows).min(MAX_ROWS_PER_COLUMN);
    let fit_col_w = (w - 20).max(40);
    // The 8 px face plus its 1 px gap is part of the row, so the name budget
    // starts after it — vanilla `PlayerTabOverlay` lays the name out on the
    // same row as the face instead of over it.
    let col_w = (max_name_w + TAB_HEAD_COLUMN + 32)
        .clamp(70, 256)
        .min(fit_col_w);
    let max_cols = ((w - 8 - 12 + 4) / (col_w + 4)).max(1) as usize;
    let needed_cols = if rows_per_col == 0 {
        1
    } else {
        player_count.div_ceil(rows_per_col).max(1)
    };
    let cols = needed_cols.clamp(1, 8).min(max_cols);
    let capacity = cols * rows_per_col;
    let (shown, extra) = if rows_per_col == 0 || player_count <= capacity {
        (if rows_per_col == 0 { 0 } else { player_count }, 0)
    } else {
        let shown = capacity.saturating_sub(1);
        (shown, player_count - shown)
    };
    let occupied_slots = shown + usize::from(extra > 0);
    // Vanilla fills each column up to `MAX_ROWS_PER_COLUMN` and lets the last
    // column run short, so the panel is as tall as the *tallest* column.
    let rows_used = if occupied_slots == 0 {
        0
    } else {
        occupied_slots.min(rows_per_col).max(1)
    };
    let chrome_w = hud
        .tab_header
        .lines()
        .take(header_rows)
        .chain(hud.tab_footer.lines().take(footer_rows))
        .map(|line| {
            text_width(crate::draw::first_px(line, (w - 20).max(0) as usize), 1) as i32 + 12
        })
        .max()
        .unwrap_or(0);
    let panel_w = (cols as i32 * col_w + (cols as i32 - 1) * 4 + 12).max(chrome_w);
    let panel_h = 14 + (rows_used + header_rows + footer_rows) as i32 * TAB_LINE_H;
    PlayerListGeometry {
        panel_x: w / 2 - panel_w / 2,
        panel_y: py,
        panel_w,
        panel_h: panel_h.max(14),
        col_w,
        rows_used,
        stride: rows_per_col.max(1),
        shown,
        extra,
        header_rows,
        footer_rows,
    }
}

/// Shared lower-screen HUD stack geometry: the centered actionbar band,
/// the right-aligned subtitle block, the crafting-conflict switcher, the
/// chat scrollback window, and every column/edge they lift around.
///
/// The painter draws exactly these rows and [`hud_occupied_rects_into`]
/// adds exactly these rectangles, so overlay placement, hit regions, and
/// the occupancy mirror cannot drift apart.
pub(crate) struct HudStackGeom {
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) cx: i32,
    pub(crate) hy: i32,
    pub(crate) hotbar_top: i32,
    pub(crate) hotbar_block: UiRect,
    pub(crate) vl: std::ops::Range<i32>,
    pub(crate) vr: std::ops::Range<i32>,
    pub(crate) vtop_l: i32,
    pub(crate) vtop_r: i32,
    pub(crate) vitals_right_x: i32,
    pub(crate) vitals_bottom: i32,
    /// Actionbar text and its centered span.
    pub(crate) abar_text: Option<String>,
    pub(crate) abar: Option<std::ops::Range<i32>>,
    /// Actionbar occupancy rectangle (`None` while the text is empty).
    pub(crate) abar_rect: Option<UiRect>,
    /// Drawn subtitle rows as `(label, y, fill_left)`.
    pub(crate) subtitle_rows: Vec<(String, i32, i32)>,
    pub(crate) stack_left: i32,
    pub(crate) stack_bottom: i32,
    /// Crafting-conflict switcher: `(label, rect)`.
    pub(crate) conflict: Option<(String, UiRect)>,
    /// Drawn chat rows — the line they came from, the style runs they paint,
    /// their width/position and trust badge. The badge comes from
    /// [`UiState::chat_session`]'s log when it mirrors `hud.chat_lines`
    /// one-to-one, else `None`.
    pub(crate) chat_rows: Vec<HudChatRow>,
    /// Chat row pitch — `ChatComponent.getLineHeight()`.
    pub(crate) chat_pitch: i32,
    /// Scroll-lock badge as `(label, y, width)`.
    pub(crate) chat_badge: Option<(String, i32, i32)>,
    pub(crate) chat_top: i32,
    pub(crate) chat_right: i32,
}

impl HudStackGeom {
    /// `scrolled_fallback` is the scroll-lock badge text when the chat has
    /// no unread counter; the painter and the mirror historically differ
    /// there, so the caller supplies it verbatim.
    pub(crate) fn new(
        state: &UiState,
        w: i32,
        h: i32,
        hotbar: HotbarLayout,
        show_vitals: bool,
        scrolled_fallback: &str,
    ) -> Self {
        let hud = &state.hud;
        let qol = &state.settings.qol;
        let lang = state.lang();
        let cx = w / 2;
        let hy = hotbar.y0();
        // Every lower-screen row starts at the hotbar's top edge and
        // stacks upward, exactly like the vitals rows above it.
        let hotbar_top = hy;
        let vitals = HudVitalsGeometry::new(hud, w, h);
        // Empty ranges while the rows are gated off — the lift/clip math
        // below then no-ops exactly like the invisible chrome it models.
        let (vl, vr) = if show_vitals {
            vitals.column_ranges()
        } else {
            (0..0, 0..0)
        };
        let vtop_l = vitals.left_top();
        let vtop_r = vitals.right_top();
        let vitals_bottom = vitals.bottom();

        // Actionbar: one centered line in the band directly above the vitals.
        let (abar_text, abar, abar_rect) = if hud.actionbar.is_empty() {
            (None, None, None)
        } else {
            let text = hud_str(&hud.actionbar, ((w - 8) / 8).max(0) as usize);
            let aw = text_width(&text, 1) as i32;
            let rect = (aw > 0).then(|| lr(cx - aw / 2, h - ACTIONBAR_Y_FROM_BOTTOM, aw, 8));
            (Some(text), Some(cx - aw / 2..cx + aw / 2), rect)
        };
        let abar_band = (h - ACTIONBAR_Y_FROM_BOTTOM)..(h - ACTIONBAR_Y_FROM_BOTTOM + 8);

        // Directional accessibility subtitles (opt-in): up to 4 compact
        // right-aligned rows stacked above the hotbar — "< sound" left,
        // "sound >" right, "v sound" behind, no marker when centered.
        // The stack lifts above the right vitals column when a row reaches
        // it, and again above the actionbar when it shares that band; rows
        // still outside the viewport are dropped, never drawn off-screen.
        let mut subtitle_rows: Vec<(String, i32, i32)> = Vec::new();
        let mut stack_left = w;
        let mut stack_bottom = hotbar_top;
        if qol.show_subtitles && !hud.subtitles.is_empty() && hud.subtitle_hud.is_empty() {
            let shown: Vec<&HudSubtitle> = hud.subtitles.iter().rev().take(4).collect();
            let build_rows = |base: i32| -> Vec<(String, i32)> {
                shown
                    .iter()
                    .enumerate()
                    .map(|(i, sub)| {
                        let label = match sub.direction {
                            SubtitleDirection::Left => format!("< {}", sub.label),
                            SubtitleDirection::Center => sub.label.clone(),
                            SubtitleDirection::Right => format!("{} >", sub.label),
                            SubtitleDirection::Behind => format!("v {}", sub.label),
                        };
                        // Newest row at the bottom.
                        let y = base - (shown.len() - i) as i32 * 10;
                        let cells = ((w - 14) / 8).max(1) as usize;
                        (hud_str(&label, cells), y)
                    })
                    .collect()
            };
            let mut sub_base = hotbar_top;
            let mut rows = build_rows(sub_base);
            // A row whose left edge reaches into either vitals column
            // (hearts/armor left, hunger/air right) lifts the whole stack
            // above that column — the label is never cut by an icon.
            for (i, (label, y)) in rows.iter().enumerate() {
                let rw = text_width(label, 1) as i32 + 6;
                if w - 4 - rw < vr.end && *y < vitals_bottom && *y + 10 > vtop_r {
                    sub_base = sub_base.min(vtop_r - 10 + (shown.len() - i) as i32 * 10);
                }
                if w - 4 - rw < vl.end && *y < vitals_bottom && *y + 10 > vtop_l {
                    sub_base = sub_base.min(vtop_l - 10 + (shown.len() - i) as i32 * 10);
                }
            }
            rows = build_rows(sub_base);
            if abar.is_some()
                && rows.iter().any(|(label, y)| {
                    let rw = text_width(label, 1) as i32 + 6;
                    *y < abar_band.end
                        && *y + 10 > abar_band.start
                        && w - 4 - rw < abar.as_ref().map_or(i32::MAX, |ab| ab.end)
                })
            {
                sub_base = (h - ACTIONBAR_Y_FROM_BOTTOM - 2).min(sub_base);
                rows = build_rows(sub_base);
            }
            // Drop rows that still cannot fit inside the viewport rather
            // than emitting off-screen commands.
            for (label, y) in rows.into_iter().filter(|(_, y)| *y >= 0 && *y + 10 <= h) {
                let left = w - 4 - (text_width(&label, 1) as i32 + 6);
                stack_left = stack_left.min(left);
                subtitle_rows.push((label, y, left));
            }
            // Anything else bottom-right stacks above the subtitle block.
            stack_bottom = sub_base - shown.len() as i32 * 10 - 2;
        }

        // Crafting-conflict switcher: exactly one compact `< k/N >` cycle
        // button while the game reports two or more candidate recipes —
        // right-aligned above the subtitle stack, lifted clear of the right
        // vitals column when it reaches it. `total_candidates <= 1` emits
        // no commands and no region at all.
        let mut conflict = None;
        if hud.crafting_conflict.is_active() {
            let label = format!(
                "< {}/{} >",
                hud.crafting_conflict.selected() + 1,
                hud.crafting_conflict.total_candidates
            );
            let bw = (text_width(&label, 1) as i32 + 8).min(w - 8);
            let bx = w - 4 - bw;
            let mut bottom = stack_bottom - 2;
            if bx < vl.end {
                bottom = bottom.min(vtop_l - 2);
            }
            if bx < vr.end {
                bottom = bottom.min(vtop_r - 2);
            }
            let by = (bottom - 14).max(2);
            stack_left = stack_left.min(bx);
            stack_bottom = by - 2;
            conflict = Some((label, lr(bx, by, bw, 14)));
        }

        // Chat scrollback, bottom-left. Every message is wrapped into rows by
        // the ported `StringSplitter` at the chat *window* width
        // (`ChatComponent.getWidth`: 320 px at the shipped setting), the rows
        // step by `getLineHeight()` (9 px) and the window shows
        // `getHeight()/getLineHeight()` of them, which is `ChatComponent`'s own
        // `render` loop bound. Wrapping happens before the per-band clip below,
        // so a subtitle or the vitals column shortens a row instead of moving
        // the word break. While the scroll-lock is engaged the window shifts
        // `scroll_offset` messages up and the freed bottom row carries the
        // "+N new" badge instead of the newest row.
        let scroll_locked = qol.chat_scroll_lock && state.chat_scroll.scrolled_up;
        let scroll_off = if scroll_locked {
            state.chat_scroll.scroll_offset
        } else {
            0
        };
        // `Options.chatLineSpacing`/`chatHeight*`/`chatWidth` — the live
        // `options.chat.*` values, focused height while the chat input is
        // open (vanilla's `getHeight` picks by screen state).
        let van = &state.settings.vanilla;
        let chat_height = if state.hud.chat_input.open {
            van.chat_height_focused
        } else {
            van.chat_height_unfocused
        };
        // `options.chatVisibility` (`cmv`): HIDDEN suppresses every row,
        // SYSTEM keeps only server/system lines. The input bar is painted
        // separately, so opening chat still works under HIDDEN.
        let visibility = crate::sign_and_chat::ChatVisibilityPolicy::from_id(van.chat_visibility);
        // `options.chatScale` scales the row pitch and the wrap window;
        // vanilla prints `OFF` at `0`, which hides the block.
        let chat_scale = crate::sign_and_chat::chat_scale_factor(van.chat_scale);
        let pitch = if chat_scale > 0.0 {
            crate::sign_and_chat::scaled_chat_line_height(
                van.chat_scale,
                vm::chat_line_height(van.chat_line_spacing as f32).max(1),
            )
            .max(1)
        } else {
            1
        };
        let visible_rows = if visibility.hides_chat() || chat_scale <= 0.0 {
            0
        } else {
            vm::chat_visible_rows(vm::chat_window_height(chat_height as f32), pitch)
                .saturating_sub(usize::from(scroll_locked))
        };
        // The window is 320 px wide by setting; a viewport narrower than that
        // clips the budget to the same 6 px right margin the rows have always
        // had, because the GUI cannot paint past `w`.
        let window_px = crate::sign_and_chat::scaled_chat_window_width(
            van.chat_scale,
            van.chat_width,
            w - 14,
        )
        .max(0) as usize;
        let mut chat_top = i32::MAX;
        let mut chat_right = 0i32;
        let mut chat_rows: Vec<HudChatRow> = Vec::new();
        let mut row = 0usize;
        // Styled chat lines, only while they are index-parallel to
        // `hud.chat_lines` (see [`chat_span_lines`]).
        let styled_lines = chat_span_lines(hud);
        // `ChatSession::chat_log` mirrors `hud.chat_lines` oldest-first;
        // badges only attach while the two logs are the same length —
        // a mismatched mirror would paint the wrong badge on a line.
        let chat_log = state.chat_session.chat_log();
        let badges_aligned = chat_log.len() == hud.chat_lines.len();
        // `options.chatDelay` — how many log entries the display queue has
        // released. Identity (`len`) when `chat_session` does not mirror
        // `hud.chat_lines` directly (e.g., hosts/tests populating `chat_lines`).
        let released = if badges_aligned {
            state
                .chat_session
                .released_chat_entries(van.chat_delay)
                .min(hud.chat_lines.len())
        } else {
            hud.chat_lines.len()
        };
        'messages: for (msg_index, line) in hud.chat_lines.iter().enumerate().rev().skip(scroll_off)
        {
            if msg_index >= released {
                continue;
            }
            let badge = if badges_aligned {
                chat_log.get(msg_index).map(|entry| entry.badge)
            } else {
                None
            };
            // `chatVisibility == SYSTEM` keeps only server/system lines.
            let is_system = matches!(badge, Some(ChatTrustBadge::System));
            if !visibility.allows(is_system) {
                continue;
            }
            // `hideMatchedNames`: a line whose `<Name>` sender the client
            // hides never reaches the HUD (`ChatListener`).
            if van.hide_matched_names
                && crate::sign_and_chat::hides_matched_sender(
                    line,
                    state.settings.qol.blocked_chat_senders.iter(),
                )
            {
                continue;
            }
            // Newest row of the newest message first: rows stack upward from
            // Vanilla's `ChatComponent.render` baseline (`guiHeight - 40`, above
            // the survival hearts/hunger/XP band so bottom lines never collide
            // with vitals or clip mid-word against the hearts row).
            let chat_base = if show_vitals {
                vtop_l.min(hy - 18)
            } else {
                hy - 18
            };
            let styled_line = styled_lines.and_then(|lines| lines.get(msg_index));
            for wrapped in chat_wrapped_rows(styled_line, line, window_px).into_iter().rev() {
                if row >= visible_rows {
                    break 'messages;
                }
                let i = row + usize::from(scroll_locked);
                let y = chat_base - pitch - i as i32 * pitch;
                let (band_top, band_bot) = (y - 1, y + pitch - 1);
                let mut budget = window_px as i32;
                if band_top < vitals_bottom && band_bot > vtop_l {
                    budget = budget.min((vl.start - 10).max(0));
                }
                if let Some(ab) = &abar {
                    if band_top < abar_band.end && band_bot > abar_band.start {
                        budget = budget.min((ab.start - 10).max(0));
                    }
                }
                for (_, sy, sx) in &subtitle_rows {
                    if band_top < *sy + 10 && band_bot > *sy {
                        budget = budget.min((*sx - 10).max(0));
                    }
                }
                row += 1;
                if budget <= 0 {
                    continue;
                }
                let runs = chat_row_runs(&wrapped, budget);
                let text: String = runs.iter().map(|run| run.text.as_str()).collect();
                let tw = text_width(&text, 1) as i32;
                chat_top = chat_top.min(y - 1);
                chat_right = chat_right.max(8 + tw);
                chat_rows.push(HudChatRow {
                    line_index: msg_index,
                    text,
                    runs,
                    y,
                    width: tw,
                    badge,
                });
            }
        }
        // Scroll-lock badge in the freed bottom slot.
        let mut chat_badge = None;
        let chat_badge_y = if show_vitals {
            vtop_l.min(hy - 18) - pitch
        } else {
            hy - 18 - pitch
        };
        if scroll_locked && chat_badge_y >= 0 {
            let badge = state
                .chat_scroll
                .unread_label(lang)
                .unwrap_or_else(|| scrolled_fallback.to_string());
            let bw = text_width(&badge, 1) as i32 + 6;
            chat_top = chat_top.min(chat_badge_y - 1);
            chat_right = chat_right.max(8 + bw);
            chat_badge = Some((badge, chat_badge_y, bw));
        }

        Self {
            w,
            h,
            cx,
            hy,
            hotbar_top,
            hotbar_block: hotbar.occupied_rect_for(state.settings.vanilla.main_hand_right),
            vl,
            vr,
            vtop_l,
            vtop_r,
            vitals_right_x: vitals.right_x,
            vitals_bottom,
            abar_text,
            abar,
            abar_rect,
            subtitle_rows,
            stack_left,
            stack_bottom,
            conflict,
            chat_rows,
            chat_pitch: pitch,
            chat_badge,
            chat_top,
            chat_right,
        }
    }
    /// The chat run under a logical-px point: the row whose band contains `y`
    /// and the run whose pen span contains `x`.
    ///
    /// The clickable area is the run's *painted* width, so a click in the row
    /// background right of a short line resolves nothing instead of the last
    /// run — vanilla's `ActiveTextCollector` bounds the same way.
    pub(crate) fn chat_span_at(&self, x: i32, y: i32) -> Option<ChatSpanHit> {
        let offset = x - CHAT_TEXT_X;
        if offset < 0 {
            return None;
        }
        for row in &self.chat_rows {
            if y < row.y - 1 || y >= row.y - 1 + self.chat_pitch {
                continue;
            }
            for run in &row.runs {
                let width = text_width(&run.text, 1) as i32;
                if offset >= run.x && offset < run.x + width {
                    return Some(ChatSpanHit {
                        line_index: row.line_index,
                        span_index: run.span,
                    });
                }
            }
        }
        None
    }
}

/// Bottom edge of the bossbar stack (empty stack => just the top margin).
pub(crate) fn hud_bossbar_bottom(hud: &HudState, h: i32) -> i32 {
    vm::boss_bar_stack_bottom(hud.bossbars.len(), h)
}

pub(crate) fn hud(ctx: &mut Ctx) {
    let hud: &HudState = &ctx.state.hud;
    if hud.hud_hidden {
        return;
    }
    let qol = &ctx.state.settings.qol;
    let lang = ctx.lang;
    let (w, h) = (ctx.w, ctx.h);
    let cx = w / 2;

    hud_screen_overlay(ctx, hud, w, h);
    // Vanilla nametags are 3D nameplates on the entity, never a 2D grid
    // overlay; this projected 2D readout is invented chrome and draws only
    // behind a non-vanilla visual preset.
    if invented_hud_opted_in(ctx.state) {
        hud_entity_nametags(ctx, hud);
    }
    hud_held_map(ctx);
    hud_status_effects(ctx, hud, w);

    // Opt-in Compact Debug HUD lines — empty while disabled, so the disabled path
    // emits exactly zero commands.
    let compact_debug_hud_lines = if qol.compact_debug_hud.enabled {
        format_compact_debug_hud_lines(&qol.compact_debug_hud, &hud.compact_debug_hud_data)
    } else {
        Vec::new()
    };

    let boss_bottom = hud_bossbars(ctx, hud, cx, w, h);

    // Game-mode draw gates: vanilla creative (1) and spectator (3) hide
    // the hearts/armor/hunger/air/XP rows (only the survival game modes
    // can be hurt and only they carry experience); spectator also drops
    // the hotbar and the crosshair. `hud_occupied_rects` mirrors this.
    let show_vitals = hud.game_mode != 1 && hud.game_mode != 3;
    let show_hotbar = hud.game_mode != 3;

    hud_crosshair(ctx, hud, cx, w, h);

    // Hotbar: offhand + 9 slots, all positioned from the shared logical
    // geometry consumed by hit/overlay reservations and downstream renderers.
    let hotbar_layout = HotbarLayout::new(w, h);
    if show_hotbar {
        hud_hotbar(ctx, hud, hotbar_layout);
    }

    // Vitals on the vanilla rows, then the experience bar directly under
    // them — 182×5 at `(w/2 - 91, h - 29)` with its level number.
    if show_vitals {
        hud_vitals(ctx, hud, HudVitalsGeometry::new(hud, w, h));
        hud_experience(ctx, hud);
    }

    // Lower-screen stacking: the actionbar, subtitle block, conflict
    // switcher, and chat window all resolve through one geometry pass so
    // the occupancy mirror sees exactly the same rows.
    let stack = HudStackGeom::new(
        ctx.state,
        w,
        h,
        hotbar_layout,
        show_vitals,
        tr(lang, "scrolled", "保持中"),
    );
    hud_lower_stack(ctx, hud, &stack);
    hud_player_list(ctx, hud, &stack, boss_bottom, lang);

    // Compact Debug HUD: translucent backing + clipped lines anchored to the
    // configured corner, bounded by the player list, bossbars, and
    // bottom stacks. Only lines that fit in the available space draw.
    if !compact_debug_hud_lines.is_empty() {
        hud_compact_debug(
            ctx,
            hud,
            qol.compact_debug_hud.anchor,
            &stack,
            &compact_debug_hud_lines,
            boss_bottom,
        );
    }
}

pub(crate) fn hud_color(color: Option<[u8; 3]>) -> UiColor {
    color.map_or(pal::TEXT, |[r, g, b]| UiColor::rgb(r, g, b))
}

pub(crate) fn hud_entity_nametags(ctx: &mut Ctx, hud: &HudState) {
    for tag in &hud.entity_nametags {
        let [x, y] = tag.anchor;
        let cx = (x * ctx.w as f32) as i32;
        let y = (y * ctx.h as f32) as i32 - 9;
        let text = hud_str(&tag.text, 48);
        let text = crate::draw::first_px(&text, (ctx.w - 8).max(0) as usize);
        let half = (text_width(text, 1) as i32 + 1) / 2;
        let cx = cx.clamp(half + 2, (ctx.w - half - 2).max(half + 2));
        ctx.fill(
            cx - half - 2,
            y - 1,
            2 * half + 4,
            10,
            UiColor::rgba(0, 0, 0, 150),
        );
        ctx.ctext(cx, y, 1, hud_color(tag.color), text);
    }
}

/// Whether invented, non-vanilla HUD readouts may draw.
///
/// The default `Vanilla` preset paints exactly the vanilla chrome: no
/// corner map, no projected 2D nametags and no compass bearing. Every
/// invented readout gates on this one predicate so a new one cannot leak
/// onto the default HUD.
pub(crate) fn invented_hud_opted_in(state: &UiState) -> bool {
    state.settings.visual.preset != VisualStylePreset::Vanilla
}

/// The 2D corner held-map is a non-vanilla QoL surface: vanilla renders a
/// held map only through the 3D first-person viewmodel, never as a HUD
/// corner widget. It draws here only behind the explicit opt-in — a
/// non-`Vanilla` visual preset — while the fair-play `minimap_mode` still
/// permits map features at all.
pub(crate) fn held_map_minimap_opted_in(state: &UiState) -> bool {
    invented_hud_opted_in(state) && state.settings.fair_play.minimap_mode != MinimapMode::Disabled
}

pub(crate) fn held_map_rect(state: &UiState, w: i32, h: i32) -> Option<UiRect> {
    let hud = &state.hud;
    let side = 128.min(w / 2 - 8).min(h - 116);
    (state.screen == Screen::InGameHud
        && !hud.hud_hidden
        && !hud.show_player_list
        && !hud.debug_overlay.enabled
        && hud.game_mode != 3
        && hud.held_map.is_some()
        && held_map_minimap_opted_in(state)
        && side >= 32)
        .then(|| lr(w - side - 8, h - side - 76, side, side))
}

/// Physical viewport for the GPU's nearest-filtered map texture; the HUD
/// uses the same logical rectangle for its frame and decoration labels.
pub fn held_map_viewport(state: &UiState, width: u32, height: u32) -> Option<UiRect> {
    let scale = layout_scale(state, width, height);
    held_map_rect(state, width as i32 / scale, height as i32 / scale)
        .map(|rect| logical_rect_to_physical(rect, scale))
}

pub(crate) fn hud_held_map(ctx: &mut Ctx) {
    let Some(rect) = held_map_rect(ctx.state, ctx.w, ctx.h) else {
        return;
    };
    let map = ctx
        .state
        .hud
        .held_map
        .as_ref()
        .expect("held map checked above");
    let (x, y, side) = (rect.x, rect.y, rect.w as i32);
    ctx.border(x - 2, y - 2, side + 4, side + 4, UiColor::rgb(100, 68, 42));
    if map.locked {
        ctx.ctext(
            x + side / 2,
            y - 11,
            1,
            pal::TEXT,
            tr(ctx.lang, "Locked map", "ロック済みマップ"),
        );
    }
    for icon in map
        .icons
        .iter()
        .filter(|icon| icon.label.is_some())
        .take(16)
    {
        let lx = x + (i32::from(icon.x) + 128) * side / 256;
        let ly = y + (i32::from(icon.z) + 128) * side / 256 + 5;
        if ly + 8 <= y + side {
            let text = crate::draw::first_px(
                icon.label.as_deref().unwrap_or_default(),
                (side - 4) as usize,
            );
            let half = (text_width(text, 1) as i32 + 1) / 2;
            let lx = lx.clamp(x + half + 2, (x + side - half - 2).max(x + half + 2));
            ctx.fill(lx - half, ly, 2 * half, 8, UiColor::rgba(0, 0, 0, 180));
            ctx.ctext(lx, ly, 1, pal::TEXT, text);
        }
    }
}

/// `container/cartography_table/*` sprite ids `fpc` blits (`akr.b` names).
pub const CARTOGRAPHY_SPRITE_ERROR: &str = "container/cartography_table/error";

pub const CARTOGRAPHY_SPRITE_SCALED_MAP: &str = "container/cartography_table/scaled_map";

pub const CARTOGRAPHY_SPRITE_DUPLICATED_MAP: &str = "container/cartography_table/duplicated_map";

pub const CARTOGRAPHY_SPRITE_MAP: &str = "container/cartography_table/map";

pub const CARTOGRAPHY_SPRITE_LOCKED: &str = "container/cartography_table/locked";

/// Slot-1 (`menu.b(1)`) item classes `fpc.a(fhz,II)` probes with
/// `Items.is(...)`: `cut.qO` paper, `cut.uj` filled map, `cut.fT` glass
/// pane. An item can only be one class, so classification order is moot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CartographySlot1 {
    Empty,
    Paper,
    FilledMap,
    GlassPane,
    Other,
}

/// `MapItemSavedData` preview inputs (`eqt.h` locked, `eqt.f` scale byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CartographyMapData {
    pub locked: bool,
    /// `eqt.f` scale (`0..=4`); the zoom-out error trips at `>= 4`.
    pub scale: i32,
}

/// One draw op `fpc` emits for the resulting-map preview, in vanilla
/// order — the error badge is *not* part of this list (it is drawn by
/// `fpc.a(fhz,II)` before `renderResultingMap` runs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CartographyDraw {
    /// `GuiGraphics.blit` of a `container/cartography_table/*` sprite at
    /// `(x, y, w, h)`; `z_bias = 1.0` marks passes drawn under an extra
    /// `translate(0,0,1)`.
    Sprite {
        sprite: &'static str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        z_bias: f32,
    },
    /// `MapRenderer.render` (`fic.a`) blit inside vanilla's
    /// `translate(x, y, 1)` + `scale(s, s, 1)` wrapper — `show_label =
    /// true`, fullbright `15728880`; `z_bias` marks passes under an
    /// extra `translate(0,0,1)`.
    Map {
        x: i32,
        y: i32,
        scale: f32,
        z_bias: f32,
    },
}

/// Everything `fpc` draws for the resulting-map preview: the error badge
/// (drawn first, when present) followed by the ordered
/// [`CartographyDraw`] list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CartographyPreview {
    /// `container/cartography_table/error` at `(left+35, top+31, 28, 21)`.
    pub error_badge: Option<UiRect>,
    /// Preview draw ops in vanilla emission order.
    pub draws: Vec<CartographyDraw>,
}

/// `fpc.a(fhz, eqr, eqt, is_map, is_paper, is_glass, error)` + the badge
/// logic in `fpc.a(fhz,II)`, resolved to absolute GUI coordinates.
///
/// Branch priority is vanilla's: paper (only while not erroring) →
/// filled map (clone) → glass pane → default. The error flag
/// (`locked || (paper && scale >= 4)`) only *suppresses* the paper branch —
/// the clone, glass, and default branches ignore it, matching the bytecode.
/// Frame sprites draw unconditionally once slot 1 is classified; the map
/// blits only appear when `map` is `Some` — i.e. the map id and its saved
/// data both resolve (`renderMapAt` no-ops otherwise).
pub fn cartography_table_preview(
    left: i32,
    top: i32,
    slot1: CartographySlot1,
    map: Option<CartographyMapData>,
) -> CartographyPreview {
    let is_paper = slot1 == CartographySlot1::Paper;
    let is_map = slot1 == CartographySlot1::FilledMap;
    let is_glass = slot1 == CartographySlot1::GlassPane;
    let mut preview = CartographyPreview::default();
    // `fpc.a(fhz,II)` offsets 111–215: with saved data present, a locked
    // map raises the error flag and badges whenever paper or glass pane
    // sits in slot 1; paper at scale >= 4 badges regardless of lock.
    let mut error = false;
    if let Some(data) = map {
        if data.locked {
            error = true;
            if is_paper || is_glass {
                preview.error_badge = Some(lr(left + 35, top + 31, 28, 21));
            }
        }
        if is_paper && data.scale >= 4 {
            error = true;
            preview.error_badge = Some(lr(left + 35, top + 31, 28, 21));
        }
    }
    let sprite = |sprite: &'static str, x: i32, y: i32, w: i32, h: i32, z_bias: f32| {
        CartographyDraw::Sprite {
            sprite,
            x,
            y,
            w,
            h,
            z_bias,
        }
    };
    let map_blit = |x: i32, y: i32, scale: f32, z_bias: f32| CartographyDraw::Map {
        x,
        y,
        scale,
        z_bias,
    };
    if is_paper && !error {
        // Zoom out: `scaled_map` frame, map at 0.226.
        preview.draws.push(sprite(
            CARTOGRAPHY_SPRITE_SCALED_MAP,
            left + 67,
            top + 13,
            66,
            66,
            0.0,
        ));
        if map.is_some() {
            preview
                .draws
                .push(map_blit(left + 85, top + 31, 0.226, 0.0));
        }
    } else if is_map {
        // Clone: `duplicated_map` frame + map at 0.34, then the second
        // frame + map pair under `translate(0,0,1)`.
        preview.draws.push(sprite(
            CARTOGRAPHY_SPRITE_DUPLICATED_MAP,
            left + 83,
            top + 13,
            50,
            66,
            0.0,
        ));
        if map.is_some() {
            preview.draws.push(map_blit(left + 86, top + 16, 0.34, 0.0));
        }
        preview.draws.push(sprite(
            CARTOGRAPHY_SPRITE_DUPLICATED_MAP,
            left + 67,
            top + 29,
            50,
            66,
            1.0,
        ));
        if map.is_some() {
            preview.draws.push(map_blit(left + 70, top + 32, 0.34, 1.0));
        }
    } else if is_glass {
        // Zoom in / lock: `map` frame, map at 0.45, `locked` badge lifted
        // by `translate(0,0,1)`.
        preview.draws.push(sprite(
            CARTOGRAPHY_SPRITE_MAP,
            left + 67,
            top + 13,
            66,
            66,
            0.0,
        ));
        if map.is_some() {
            preview.draws.push(map_blit(left + 71, top + 17, 0.45, 0.0));
        }
        preview.draws.push(sprite(
            CARTOGRAPHY_SPRITE_LOCKED,
            left + 118,
            top + 60,
            10,
            14,
            1.0,
        ));
    } else {
        // Default: `map` frame, map at 0.45.
        preview.draws.push(sprite(
            CARTOGRAPHY_SPRITE_MAP,
            left + 67,
            top + 13,
            66,
            66,
            0.0,
        ));
        if map.is_some() {
            preview.draws.push(map_blit(left + 71, top + 17, 0.45, 0.0));
        }
    }
    preview
}
