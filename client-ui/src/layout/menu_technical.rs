// SPDX-License-Identifier: LGPL-3.0-or-later
//! Command/structure/jigsaw block editors and the advancements tree.

use crate::state::{AdvancementFrame, AdvancementTab, UiLang, WidgetId, tr};
use crate::draw::{UiColor, UiRect, palette as pal, text_width};
use super::*;

pub(crate) fn command_block(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let state = &ctx.state.command_block;

    ctx.ctext(
        cx,
        16,
        1,
        pal::TEXT,
        tr(lang, "Set Console Command for Block", "コマンドブロックの設定"),
    );
    let fw = 300.min(ctx.w - 16).max(120);
    let x0 = cx - fw / 2;
    ctx.text(x0, 38, 1, pal::TEXT_DIM, tr(lang, "Console Command", "コンソールコマンド"));
    ctx.textfield(
        WidgetId::CommandBlockInput,
        lr(x0, 50, fw, 20),
        &state.command,
        state.command_field_active(),
        "/say hello",
    );

    if state.track_output {
        ctx.text(
            x0,
            78,
            1,
            pal::TEXT_DIM,
            tr(lang, "Previous Output", "前回の出力"),
        );
        let out_w = (fw - 24).max(60);
        ctx.panel(x0, 90, out_w, 20);
        let out_text = if state.previous_output.is_empty() {
            "-"
        } else {
            state.previous_output.as_str()
        };
        ctx.text(
            x0 + 4,
            96,
            1,
            pal::TEXT_DIM,
            crate::draw::first_px(out_text, (out_w - 8).max(8) as usize),
        );
        ctx.btn(
            WidgetId::CommandBlockTrackOutput,
            lr(x0 + fw - 20, 90, 20, 20),
            "O",
        );
    } else {
        ctx.btn(
            WidgetId::CommandBlockTrackOutput,
            lr(x0 + fw - 20, 90, 20, 20),
            "X",
        );
    }

    let col_w = ((fw - 8) / 3).max(40);
    let row_y = 122.min(ctx.h - 56).max(114);
    let mode_label = match state.mode {
        crate::state::CommandBlockMode::Impulse => tr(lang, "Impulse", "インパルス"),
        crate::state::CommandBlockMode::Chain => tr(lang, "Chain", "チェーン"),
        crate::state::CommandBlockMode::Repeat => tr(lang, "Repeat", "リピート"),
    };
    ctx.btn(WidgetId::CommandBlockMode, lr(x0, row_y, col_w, 20), mode_label);
    let cond_label = if state.conditional {
        tr(lang, "Conditional", "じょうけんあり")
    } else {
        tr(lang, "Unconditional", "じょうけんなし")
    };
    ctx.btn(
        WidgetId::CommandBlockConditional,
        lr(x0 + col_w + 4, row_y, col_w, 20),
        cond_label,
    );
    let active_label = if state.always_active {
        tr(lang, "Always Active", "常時実行")
    } else {
        tr(lang, "Needs Redstone", "レッドストーンが必要")
    };
    ctx.btn(
        WidgetId::CommandBlockAlwaysActive,
        lr(x0 + (col_w + 4) * 2, row_y, col_w, 20),
        active_label,
    );

    let footer_y = (ctx.h - 32).max(row_y + 24);
    let bw = ((fw - 8) / 2).max(50);
    ctx.tr_button_unchecked(
        WidgetId::CommandBlockDone,
        lr(x0, footer_y, bw, 20),
        "Done",
        "完了",
    );
    ctx.tr_button_unchecked(
        WidgetId::CommandBlockCancel,
        lr(x0 + bw + 8, footer_y, bw, 20),
        "Cancel",
        "キャンセル",
    );
}

pub(crate) fn structure_block(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let state = &ctx.state.structure_block;

    ctx.ctext(
        cx,
        12,
        1,
        pal::TEXT,
        tr(lang, "Structure Block", "ストラクチャーブロック"),
    );
    let fw = 300.min(ctx.w - 16).max(120);
    let x0 = cx - fw / 2;
    ctx.text(x0, 28, 1, pal::TEXT_DIM, tr(lang, "Structure Name", "ストラクチャー名"));
    ctx.textfield(
        WidgetId::StructureBlockNameField,
        lr(x0, 38, fw, 20),
        &state.name,
        state.name_field_active(),
        "minecraft:structure",
    );

    let coords = format!(
        "Pos: {}, {}, {}   Size: {}, {}, {}",
        state.offset[0],
        state.offset[1],
        state.offset[2],
        state.size[0],
        state.size[1],
        state.size[2],
    );
    ctx.text(x0, 64, 1, pal::TEXT_DIM, &coords);

    let half = ((fw - 8) / 2).max(50);
    ctx.text(x0, 78, 1, pal::TEXT_DIM, tr(lang, "Seed", "シード"));
    ctx.textfield(
        WidgetId::StructureBlockSeedField,
        lr(x0, 88, half, 20),
        &state.seed,
        state.seed_field_active(),
        "",
    );
    let mirror_label = format!(
        "{}: {}",
        tr(lang, "Mirror", "反転"),
        match state.mirror {
            crate::state::StructureMirror::None => "NONE",
            crate::state::StructureMirror::LeftRight => "LEFT_RIGHT",
            crate::state::StructureMirror::FrontBack => "FRONT_BACK",
        }
    );
    ctx.btn(
        WidgetId::StructureBlockMirror,
        lr(x0 + half + 8, 88, half, 20),
        &mirror_label,
    );

    let rot_label = format!(
        "{}: {}",
        tr(lang, "Rotation", "回転"),
        match state.rotation {
            crate::state::StructureRotation::None => "0",
            crate::state::StructureRotation::Clockwise90 => "90",
            crate::state::StructureRotation::Clockwise180 => "180",
            crate::state::StructureRotation::Counterclockwise90 => "270",
        }
    );
    ctx.btn(WidgetId::StructureBlockRotation, lr(x0, 114, half, 20), &rot_label);
    let ent_label = format!(
        "{}: {}",
        tr(lang, "Entities", "エンティティ"),
        onoff(!state.ignore_entities)
    );
    ctx.btn(
        WidgetId::StructureBlockIgnoreEntities,
        lr(x0 + half + 8, 114, half, 20),
        &ent_label,
    );

    let air_label = format!(
        "{}: {}",
        tr(lang, "Show Invisible", "不可視ブロック表示"),
        onoff(state.show_air)
    );
    ctx.btn(WidgetId::StructureBlockShowAir, lr(x0, 140, half, 20), &air_label);
    let bb_label = format!(
        "{}: {}",
        tr(lang, "Bounding Box", "ボックス表示"),
        onoff(state.show_bounding_box)
    );
    ctx.btn(
        WidgetId::StructureBlockShowBoundingBox,
        lr(x0 + half + 8, 140, half, 20),
        &bb_label,
    );

    let third = ((fw - 8) / 3).max(40);
    let mode_label = match state.mode {
        crate::state::StructureBlockMode::Save => tr(lang, "SAVE", "保存"),
        crate::state::StructureBlockMode::Load => tr(lang, "LOAD", "読み込み"),
        crate::state::StructureBlockMode::Corner => tr(lang, "CORNER", "コーナー"),
        crate::state::StructureBlockMode::Data => tr(lang, "DATA", "データ"),
    };
    ctx.btn(WidgetId::StructureBlockMode, lr(x0, 166, third, 20), mode_label);
    ctx.tr_btn(
        WidgetId::StructureBlockDetect,
        lr(x0 + third + 4, 166, third, 20),
        "DETECT",
        "検出",
    );
    let action_label = match state.mode {
        crate::state::StructureBlockMode::Load => tr(lang, "LOAD", "読み込み"),
        _ => tr(lang, "SAVE", "保存"),
    };
    ctx.btn(
        WidgetId::StructureBlockSaveOrLoad,
        lr(x0 + (third + 4) * 2, 166, third, 20),
        action_label,
    );

    let footer_y = (ctx.h - 28).max(192);
    ctx.tr_button_unchecked(
        WidgetId::StructureBlockDone,
        lr(x0, footer_y, half, 20),
        "Done",
        "完了",
    );
    ctx.tr_button_unchecked(
        WidgetId::StructureBlockCancel,
        lr(x0 + half + 8, footer_y, half, 20),
        "Cancel",
        "キャンセル",
    );
}

pub(crate) fn jigsaw_block(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let state = &ctx.state.jigsaw_block;
    let focused = state.focused_field();

    ctx.ctext(
        cx,
        10,
        1,
        pal::TEXT,
        tr(lang, "Jigsaw Block", "ジグソーブロック"),
    );
    let fw = 300.min(ctx.w - 16).max(120);
    let x0 = cx - fw / 2;
    let half = ((fw - 8) / 2).max(50);

    ctx.text(x0, 24, 1, pal::TEXT_DIM, tr(lang, "Target Pool", "ターゲットプール"));
    ctx.textfield(
        WidgetId::JigsawPoolField,
        lr(x0, 34, fw, 18),
        &state.target_pool,
        focused == Some(crate::state::JigsawField::TargetPool),
        "minecraft:empty",
    );
    ctx.text(x0, 56, 1, pal::TEXT_DIM, tr(lang, "Name", "名前"));
    ctx.text(x0 + half + 8, 56, 1, pal::TEXT_DIM, tr(lang, "Target Name", "ターゲット名"));
    ctx.textfield(
        WidgetId::JigsawNameField,
        lr(x0, 66, half, 18),
        &state.name,
        focused == Some(crate::state::JigsawField::Name),
        "minecraft:empty",
    );
    ctx.textfield(
        WidgetId::JigsawTargetField,
        lr(x0 + half + 8, 66, half, 18),
        &state.target,
        focused == Some(crate::state::JigsawField::Target),
        "minecraft:empty",
    );
    ctx.text(x0, 88, 1, pal::TEXT_DIM, tr(lang, "Turns Into", "変換先"));
    ctx.textfield(
        WidgetId::JigsawFinalStateField,
        lr(x0, 98, half, 18),
        &state.final_state,
        focused == Some(crate::state::JigsawField::FinalState),
        "minecraft:air",
    );
    let joint_label = format!(
        "{}: {}",
        tr(lang, "Joint", "接続"),
        match state.joint {
            crate::state::JigsawJointType::Rollable => tr(lang, "Rollable", "回転可"),
            crate::state::JigsawJointType::Aligned => tr(lang, "Aligned", "固定"),
        }
    );
    ctx.btn(WidgetId::JigsawJoint, lr(x0 + half + 8, 98, half, 18), &joint_label);

    let third = ((fw - 8) / 3).max(40);
    let levels_caption = format!("{}: {}", tr(lang, "Levels", "レベル"), state.levels);
    ctx.slider(
        WidgetId::JigsawLevels,
        lr(x0, 124, third, 20),
        f32::from(state.levels) / 20.0,
        &levels_caption,
    );
    let keep_label = format!(
        "{}: {}",
        tr(lang, "Keep Jigsaws", "ジグソー保持"),
        onoff(state.keep_jigsaws)
    );
    ctx.btn(
        WidgetId::JigsawKeepJigsaws,
        lr(x0 + third + 4, 124, third, 20),
        &keep_label,
    );
    ctx.tr_btn(
        WidgetId::JigsawGenerate,
        lr(x0 + (third + 4) * 2, 124, third, 20),
        "Generate",
        "生成",
    );

    let footer_y = (ctx.h - 28).max(152);
    ctx.tr_button_unchecked(
        WidgetId::JigsawDone,
        lr(x0, footer_y, half, 20),
        "Done",
        "完了",
    );
    ctx.tr_button_unchecked(
        WidgetId::JigsawCancel,
        lr(x0 + half + 8, footer_y, half, 20),
        "Cancel",
        "キャンセル",
    );
}

/// Vanilla 1.21.1 `AdvancementsScreen`: 5-tab (`Story`, `Nether`, `The End`,
/// `Adventure`, `Husbandry`) node-graph tree with orthogonal parent→child
/// connector lines, framed nodes (`Task` square, `Goal` rounded, `Challenge`
/// spiked), completion fill vs locked shading, and hover/selected tooltips.
pub(crate) fn advancements(ctx: &mut Ctx) {
    let lang = ctx.lang;
    let adv = &ctx.state.advancements;
    let active_tab = adv.active_tab;

    ctx.menu_background();

    let win_w = (ctx.w - 24).clamp(220.min((ctx.w - 8).max(160)), 380);
    let win_h = (ctx.h - 68).clamp(132.min((ctx.h - 48).max(96)), 228);
    let win_x = (ctx.w - win_w) / 2;
    let win_y = ((ctx.h - win_h) / 2).max(30);

    // 5 Vanilla top tab selector buttons (`Story`, `Nether`, `The End`,
    // `Adventure`, `Husbandry`) perched directly along the top rim of the
    // advancements window.
    let tab_count = AdvancementTab::ALL.len() as i32;
    let tab_gap = 2;
    let tab_w = ((win_w - tab_gap * (tab_count - 1)) / tab_count).max(36);
    let tab_h = 20;
    let tab_y = (win_y - tab_h + 2).max(4);
    for (idx, tab) in AdvancementTab::ALL.into_iter().enumerate() {
        let tx = win_x + idx as i32 * (tab_w + tab_gap);
        let tw = if idx + 1 == AdvancementTab::ALL.len() {
            (win_x + win_w - tx).max(tab_w)
        } else {
            tab_w
        };
        let r = lr(tx, tab_y, tw, tab_h);
        let is_active = tab == active_tab;
        let is_hovered = ctx.hovered(WidgetId::AdvancementTab(tab));
        let face = if is_active {
            pal::PANEL
        } else if is_hovered {
            pal::BUTTON_HOVER
        } else {
            pal::BUTTON
        };
        ctx.fill(r.x, r.y, r.w as i32, r.h as i32, face);
        ctx.border(
            r.x,
            r.y,
            r.w as i32,
            r.h as i32,
            if is_active {
                pal::ACCENT
            } else if is_hovered {
                pal::BUTTON_BORDER_HOVER
            } else {
                pal::PANEL_BORDER
            },
        );
        if is_active {
            ctx.fill(r.x + 1, r.y + 1, (r.w as i32 - 2).max(1), 2, pal::ACCENT);
        }
        let label = first_chars(tab.label(lang), ((tw - 6) / 6).max(3) as usize);
        let (lx, ly) = ctx.centered_in(r.x + r.w as i32 / 2, r.y, r.h as i32, label, 1);
        ctx.text(
            lx,
            ly,
            1,
            if is_active { pal::TEXT_FOCUSED } else { pal::TEXT },
            label,
        );
        ctx.region(WidgetId::AdvancementTab(tab), r);
    }

    // Main Vanilla advancement frame + bevel.
    ctx.fill(win_x, win_y, win_w, win_h, pal::PANEL);
    ctx.border(win_x, win_y, win_w, win_h, pal::PANEL_BORDER);
    ctx.fill(win_x + 1, win_y + 1, win_w - 2, 1, pal::PANEL_BEVEL_LIGHT);
    ctx.fill(win_x + 1, win_y + win_h - 2, win_w - 2, 1, pal::PANEL_BEVEL_DARK);

    // Header row: active tab name on the left, tab progress count on the right.
    let (tab_done, tab_total) = adv.tab_progress(active_tab);
    let header_title = format!(
        "{} - {}",
        tr(lang, "Advancements", "進捗"),
        active_tab.label(lang),
    );
    ctx.text(win_x + 8, win_y + 6, 1, pal::TEXT_DARK, &header_title);
    let progress_text = format!("{tab_done}/{tab_total}");
    let prog_w = text_width(&progress_text, 1) as i32;
    ctx.text(
        win_x + win_w - 8 - prog_w,
        win_y + 6,
        1,
        pal::TEXT_DARK,
        &progress_text,
    );

    // Recessed tree viewport inside the window.
    let inner_x = win_x + 8;
    let inner_y = win_y + 18;
    let inner_w = (win_w - 16).max(64);
    let inner_h = (win_h - 26).max(48);
    ctx.fill(inner_x, inner_y, inner_w, inner_h, pal::EFFECT_PLATE_FACE);
    ctx.border(inner_x, inner_y, inner_w, inner_h, pal::PANEL_BORDER);
    // Subtle tiled stone grid lines inside the viewport.
    let mut gx = inner_x + 16;
    while gx < inner_x + inner_w - 2 {
        ctx.fill(gx, inner_y + 1, 1, inner_h - 2, pal::SLOT_INNER_DARK);
        gx += 16;
    }
    let mut gy = inner_y + 16;
    while gy < inner_y + inner_h - 2 {
        ctx.fill(inner_x + 1, gy, inner_w - 2, 1, pal::SLOT_INNER_DARK);
        gy += 16;
    }

    let visible = adv.tab_nodes(active_tab);
    if visible.is_empty() {
        ctx.ctext(
            inner_x + inner_w / 2,
            inner_y + inner_h / 2 - 4,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "No advancements synced yet",
                "進捗がまだ同期されていません",
            ),
        );
    } else {
        const NODE_SIZE: i32 = 22;
        const PITCH_X: f32 = 34.0;
        const PITCH_Y: f32 = 30.0;

        let min_x = visible
            .iter()
            .map(|(_, n)| n.x)
            .fold(f32::INFINITY, f32::min);
        let min_y = visible
            .iter()
            .map(|(_, n)| n.y)
            .fold(f32::INFINITY, f32::min);
        let max_y = visible
            .iter()
            .map(|(_, n)| n.y)
            .fold(f32::NEG_INFINITY, f32::max);
        let tree_h = ((max_y - min_y) * PITCH_Y).round() as i32 + NODE_SIZE;
        let origin_x = inner_x + 14 + adv.scroll_x.round() as i32;
        let origin_y =
            inner_y + ((inner_h - tree_h) / 2).max(10) + adv.scroll_y.round() as i32;

        // Precompute node positions and completion lookup by key.
        let mut positions: Vec<(usize, &crate::state::AdvancementNode, i32, i32)> =
            Vec::with_capacity(visible.len());
        for (idx, node) in &visible {
            let nx = origin_x + ((node.x - min_x) * PITCH_X).round() as i32;
            let ny = origin_y + ((node.y - min_y) * PITCH_Y).round() as i32;
            positions.push((*idx, *node, nx, ny));
        }

        let is_unlocked = |node: &crate::state::AdvancementNode| -> bool {
            if node.is_complete() {
                return true;
            }
            match node.parent_id.as_deref() {
                None => true,
                Some(parent_key) => positions
                    .iter()
                    .find(|(_, p, _, _)| p.key == parent_key)
                    .is_some_and(|(_, p, _, _)| p.is_complete()),
            }
        };

        // Pass 1: parent -> child orthogonal connector lines (outline + inner).
        for (_, node, cx_left, cy_top) in &positions {
            let Some(parent_key) = node.parent_id.as_deref() else {
                continue;
            };
            let Some((_, parent, px_left, py_top)) =
                positions.iter().find(|(_, p, _, _)| p.key == parent_key)
            else {
                continue;
            };
            let px = px_left + NODE_SIZE / 2;
            let py = py_top + NODE_SIZE / 2;
            let cx_mid = cx_left + NODE_SIZE / 2;
            let cy_mid = cy_top + NODE_SIZE / 2;
            let mid_x = (px + cx_mid) / 2;
            let line_color = if node.is_complete() {
                pal::ACCENT
            } else if parent.is_complete() {
                pal::TEXT
            } else {
                pal::EFFECT_PLATE_EDGE
            };
            draw_advancement_connector(
                ctx,
                (inner_x + 1, inner_y + 1, inner_x + inner_w - 1, inner_y + inner_h - 1),
                px,
                py,
                mid_x,
                cx_mid,
                cy_mid,
                line_color,
            );
        }

        // Pass 2: framed nodes (`Task` square, `Goal` rounded, `Challenge`
        // spiked) with completion fill vs unlocked vs locked shading.
        let mut hovered_node: Option<(usize, &crate::state::AdvancementNode, UiRect)> = None;
        for &(idx, node, nx, ny) in &positions {
            let r = lr(nx, ny, NODE_SIZE, NODE_SIZE);
            if r.x < inner_x + 1
                || r.y < inner_y + 1
                || r.right() > inner_x + inner_w - 1
                || r.bottom() > inner_y + inner_h - 1
            {
                continue;
            }
            let complete = node.is_complete();
            let unlocked = is_unlocked(node);
            let hovered = ctx.hovered(WidgetId::AdvancementNode(idx));
            let selected = adv.selected_node == Some(idx);

            let (fill, frame_border) = if complete {
                (pal::EFFECT_BENEFICIAL, pal::ACCENT)
            } else if unlocked {
                (
                    if hovered || selected {
                        pal::BUTTON_HOVER
                    } else {
                        pal::BUTTON
                    },
                    if hovered || selected {
                        pal::BUTTON_BORDER_HOVER
                    } else {
                        pal::TEXT
                    },
                )
            } else {
                (pal::BUTTON_DISABLED, pal::EFFECT_PLATE_EDGE)
            };

            draw_advancement_frame(ctx, r, node.frame, fill, frame_border);

            let badge = if complete {
                "*"
            } else {
                node.title
                    .char_indices()
                    .find(|(_, c)| c.is_ascii_alphanumeric())
                    .map(|(byte_idx, c)| &node.title[byte_idx..byte_idx + c.len_utf8()])
                    .unwrap_or("+")
            };
            let (bx, by) = ctx.centered_in(r.x + NODE_SIZE / 2, r.y, NODE_SIZE, badge, 1);
            ctx.text(
                bx,
                by,
                1,
                if complete {
                    pal::TEXT_FOCUSED
                } else if unlocked {
                    pal::TEXT
                } else {
                    pal::TEXT_DIM
                },
                badge,
            );
            ctx.region(WidgetId::AdvancementNode(idx), r);
            if hovered {
                hovered_node = Some((idx, node, r));
            }
        }

        // Pass 3: hover tooltip summary (falls back to clicked/selected node).
        let tooltip_target = hovered_node.or_else(|| {
            adv.selected_node.and_then(|sel| {
                positions.iter().find_map(|&(idx, node, nx, ny)| {
                    (idx == sel).then_some((idx, node, lr(nx, ny, NODE_SIZE, NODE_SIZE)))
                })
            })
        });
        if let Some((_, node, anchor)) = tooltip_target {
            draw_advancement_tooltip(ctx, node, anchor, is_unlocked(node), lang);
        }
    }

    // Centered Vanilla `Done` footer button.
    let done_y = (win_y + win_h + 8).min(ctx.h - OPT_H - 4);
    ctx.tr_button_unchecked(
        WidgetId::AdvancementsDone,
        lr((ctx.w - OPT_DONE_W) / 2, done_y, OPT_DONE_W, OPT_H),
        "Done",
        "完了",
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_advancement_connector(
    ctx: &mut Ctx,
    clip: (i32, i32, i32, i32),
    px: i32,
    py: i32,
    mid_x: i32,
    cx: i32,
    cy: i32,
    inner_color: UiColor,
) {
    let draw_h = |ctx: &mut Ctx, x0: i32, x1: i32, y: i32, thick: i32, color: UiColor| {
        let a = x0.min(x1).max(clip.0);
        let b = x0.max(x1).min(clip.2);
        let top = (y - thick / 2).max(clip.1);
        let bot = (y - thick / 2 + thick).min(clip.3);
        if b > a && bot > top {
            ctx.fill(a, top, b - a, bot - top, color);
        }
    };
    let draw_v = |ctx: &mut Ctx, x: i32, y0: i32, y1: i32, thick: i32, color: UiColor| {
        let left = (x - thick / 2).max(clip.0);
        let right = (x - thick / 2 + thick).min(clip.2);
        let a = y0.min(y1).max(clip.1);
        let b = y0.max(y1).min(clip.3);
        if right > left && b > a {
            ctx.fill(left, a, right - left, b - a, color);
        }
    };
    // Outer black shadow pass (3px) then bright inner pass (1px), matching
    // vanilla `AdvancementWidget.drawConnectivity`.
    draw_h(ctx, px, mid_x, py, 3, pal::EFFECT_PLATE_OUTLINE);
    draw_v(ctx, mid_x, py, cy, 3, pal::EFFECT_PLATE_OUTLINE);
    draw_h(ctx, mid_x, cx, cy, 3, pal::EFFECT_PLATE_OUTLINE);

    draw_h(ctx, px, mid_x, py, 1, inner_color);
    draw_v(ctx, mid_x, py, cy, 1, inner_color);
    draw_h(ctx, mid_x, cx, cy, 1, inner_color);
}

pub(crate) fn draw_advancement_frame(
    ctx: &mut Ctx,
    r: UiRect,
    frame: AdvancementFrame,
    fill: UiColor,
    border: UiColor,
) {
    let w = r.w as i32;
    let h = r.h as i32;
    match frame {
        AdvancementFrame::Task => {
            // Standard square Vanilla Task frame.
            ctx.fill(r.x, r.y, w, h, fill);
            ctx.border(r.x, r.y, w, h, border);
        }
        AdvancementFrame::Goal => {
            // Rounded / chamfered Vanilla Goal frame (2px trimmed corners).
            ctx.fill(r.x + 2, r.y, w - 4, h, fill);
            ctx.fill(r.x, r.y + 2, w, h - 4, fill);
            ctx.fill(r.x + 2, r.y, w - 4, 1, border);
            ctx.fill(r.x + 2, r.y + h - 1, w - 4, 1, border);
            ctx.fill(r.x, r.y + 2, 1, h - 4, border);
            ctx.fill(r.x + w - 1, r.y + 2, 1, h - 4, border);
            ctx.fill(r.x + 1, r.y + 1, 1, 1, border);
            ctx.fill(r.x + w - 2, r.y + 1, 1, 1, border);
            ctx.fill(r.x + 1, r.y + h - 2, 1, 1, border);
            ctx.fill(r.x + w - 2, r.y + h - 2, 1, 1, border);
        }
        AdvancementFrame::Challenge => {
            // Spiked / ornate Vanilla Challenge frame (corner spikes + cardinal
            // accent notches jutting outside the base square).
            ctx.fill(r.x, r.y, w, h, fill);
            ctx.border(r.x, r.y, w, h, border);
            // Corner spikes
            ctx.fill(r.x - 1, r.y - 1, 3, 3, border);
            ctx.fill(r.x + w - 2, r.y - 1, 3, 3, border);
            ctx.fill(r.x - 1, r.y + h - 2, 3, 3, border);
            ctx.fill(r.x + w - 2, r.y + h - 2, 3, 3, border);
            // Cardinal midpoint notches
            ctx.fill(r.x + w / 2 - 1, r.y - 2, 3, 2, border);
            ctx.fill(r.x + w / 2 - 1, r.y + h, 3, 2, border);
            ctx.fill(r.x - 2, r.y + h / 2 - 1, 2, 3, border);
            ctx.fill(r.x + w, r.y + h / 2 - 1, 2, 3, border);
        }
    }
}

pub(crate) fn draw_advancement_tooltip(
    ctx: &mut Ctx,
    node: &crate::state::AdvancementNode,
    anchor: UiRect,
    unlocked: bool,
    lang: UiLang,
) {
    let title = if node.title.is_empty() {
        node.key.as_str()
    } else {
        node.title.as_str()
    };
    let title_line = format!("{} [{}]", first_chars(title, 22), node.frame.label(lang));
    let desc_line = first_chars(node.description.as_str(), 32);
    let status = if node.is_complete() {
        tr(lang, "Done", "完了")
    } else if unlocked {
        tr(lang, "In Progress", "進行中")
    } else {
        tr(lang, "Locked", "ロック中")
    };
    let progress_line = format!(
        "{} ({}/{})",
        status,
        node.done,
        node.criteria_total.max(1)
    );

    let max_text_w = text_width(&title_line, 1)
        .max(text_width(desc_line, 1))
        .max(text_width(&progress_line, 1)) as i32;
    let tip_w = (max_text_w + 12).clamp(96, (ctx.w - 16).max(96));
    let tip_h = if desc_line.is_empty() { 28 } else { 38 };
    let mut tx = anchor.right() + 6;
    if tx + tip_w > ctx.w - 4 {
        tx = (anchor.x - tip_w - 6).max(4);
    }
    let ty = anchor.y.clamp(4, (ctx.h - tip_h - 4).max(4));

    ctx.fill(tx, ty, tip_w, tip_h, pal::TOOLTIP_BG);
    ctx.border(
        tx,
        ty,
        tip_w,
        tip_h,
        if node.is_complete() {
            pal::ACCENT
        } else {
            pal::TOOLTIP_FRAME_TOP
        },
    );
    ctx.text(
        tx + 6,
        ty + 5,
        1,
        if node.is_complete() {
            pal::ACCENT
        } else {
            pal::TEXT_FOCUSED
        },
        &title_line,
    );
    let mut cur_y = ty + 15;
    if !desc_line.is_empty() {
        ctx.text(tx + 6, cur_y, 1, pal::TEXT, desc_line);
        cur_y += 10;
    }
    ctx.text(tx + 6, cur_y, 1, pal::TEXT_DIM, &progress_line);
}
