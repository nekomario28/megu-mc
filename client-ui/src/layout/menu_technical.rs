// SPDX-License-Identifier: LGPL-3.0-or-later
//! Command/structure/jigsaw block editors and the advancements tree.

use crate::state::{
    AdvancementFrame, AdvancementNode, AdvancementTab, AdvancementsState, StatisticsTab, UiLang,
    WidgetId, tr, STATS_DONE_W, STATS_FOOTER_H, STATS_HEADER_H, STATS_ROW_H, STATS_SCROLLBAR_W,
    STATS_TAB_W,
};
use crate::draw::{GuiSpriteUv, UiColor, UiRect, palette as pal, text_width};
use super::*;

pub(crate) fn command_block(ctx: &mut Ctx) {
    ctx.menu_background();
    let cx = ctx.w / 2;
    let state = &ctx.state.command_block;

    ctx.ctext(
        cx,
        16,
        1,
        pal::TEXT,
        ctx.vtr(
            "advMode.setCommand",
            "Set Console Command for Block",
            "ブロックのコンソールコマンドを設定",
        ),
    );
    let fw = 300.min(ctx.w - 16).max(120);
    let x0 = cx - fw / 2;
    ctx.text(
        x0,
        38,
        1,
        pal::TEXT_DIM,
        ctx.vtr("advMode.command", "Console Command", "コンソールコマンド"),
    );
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
            ctx.vtr("advMode.previousOutput", "Previous Output", "前回の出力"),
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
        crate::state::CommandBlockMode::Impulse => {
            ctx.vtr("advMode.mode.redstone", "Impulse", "インパルス")
        }
        crate::state::CommandBlockMode::Chain => {
            ctx.vtr("advMode.mode.sequence", "Chain", "チェーン")
        }
        crate::state::CommandBlockMode::Repeat => {
            ctx.vtr("advMode.mode.auto", "Repeat", "リピート")
        }
    };
    ctx.btn(WidgetId::CommandBlockMode, lr(x0, row_y, col_w, 20), mode_label);
    let cond_label = if state.conditional {
        ctx.vtr("advMode.mode.conditional", "Conditional", "じょうけんあり")
    } else {
        ctx.vtr("advMode.mode.unconditional", "Unconditional", "じょうけんなし")
    };
    ctx.btn(
        WidgetId::CommandBlockConditional,
        lr(x0 + col_w + 4, row_y, col_w, 20),
        cond_label,
    );
    let active_label = if state.always_active {
        ctx.vtr("advMode.mode.autoexec.bat", "Always Active", "常時実行")
    } else {
        ctx.vtr(
            "advMode.mode.redstoneTriggered",
            "Needs Redstone",
            "レッドストーン",
        )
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

/// Vanilla 1.21.1 `AdvancementsScreen` window geometry, in GUI pixels.
///
/// `AdvancementsScreen.WINDOW_WIDTH`/`WINDOW_HEIGHT` plus the
/// `WINDOW_INSIDE_*` offsets (`renderInside` blits the tree at `+9,+18` over
/// `234x113`), the 28x32 `AdvancementTabType.ABOVE` tab sprites parked at
/// `(width + 4) * i` / `-height + 4`, and the `AdvancementWidget` cell layout
/// (a 26x26 frame 3 px into a 28 px display cell, its 16x16 icon at `+8,+5`).
const ADV_WIN_W: i32 = 252;
const ADV_WIN_H: i32 = 140;
const ADV_INSIDE_X: i32 = 9;
const ADV_INSIDE_Y: i32 = 18;
const ADV_INSIDE_W: i32 = 234;
const ADV_INSIDE_H: i32 = 113;
const ADV_TAB_W: i32 = 28;
const ADV_TAB_H: i32 = 32;
const ADV_TAB_PITCH: i32 = 32;
const ADV_CELL: i32 = 28;
const ADV_FRAME: i32 = 26;
const ADV_TILE: i32 = 16;
/// `AdvancementTab.drawContents` centres the tree on `WINDOW_INSIDE_WIDTH / 2`
/// and `56`, then translates by the tab's scroll offset.
const ADV_CENTER_X: i32 = ADV_INSIDE_W / 2;
const ADV_CENTER_Y: i32 = 56;

/// `AdvancementTabType.draw`: `first` for tab 0, `last` for the final tab and
/// `middle` for everything between, in the selected or unselected sprite set.
const fn advancement_tab_sprite(index: usize, count: usize, selected: bool) -> &'static str {
    match (index == 0, index + 1 == count, selected) {
        (true, _, true) => "advancements/tab_above_left_selected",
        (true, _, false) => "advancements/tab_above_left",
        (_, true, true) => "advancements/tab_above_right_selected",
        (_, true, false) => "advancements/tab_above_right",
        (_, _, true) => "advancements/tab_above_middle_selected",
        (_, _, false) => "advancements/tab_above_middle",
    }
}

/// `AdvancementWidgetType.frameSprite`: the frame sprite for a display's
/// `AdvancementType`, obtained or unobtained.
const fn advancement_frame_sprite(frame: AdvancementFrame, obtained: bool) -> &'static str {
    match (frame, obtained) {
        (AdvancementFrame::Task, true) => "advancements/task_frame_obtained",
        (AdvancementFrame::Task, false) => "advancements/task_frame_unobtained",
        (AdvancementFrame::Goal, true) => "advancements/goal_frame_obtained",
        (AdvancementFrame::Goal, false) => "advancements/goal_frame_unobtained",
        (AdvancementFrame::Challenge, true) => "advancements/challenge_frame_obtained",
        (AdvancementFrame::Challenge, false) => "advancements/challenge_frame_unobtained",
    }
}

/// Sprite key for a tab root's `DisplayInfo.getBackground()` value: the
/// texture path (`minecraft:textures/gui/advancements/backgrounds/stone.png`)
/// minus its namespace, `textures/gui/` prefix and `.png` suffix — the same
/// path vanilla's GUI sprite atlas keys it by.
fn advancement_background_sprite(background: &str) -> &str {
    let path = background
        .strip_prefix("minecraft:")
        .unwrap_or(background);
    let path = path.strip_prefix("textures/gui/").unwrap_or(path);
    path.strip_suffix(".png").unwrap_or(path)
}

/// The tab's root node: `AdvancementTab.create` keys a tab off the root
/// advancement, and only root displays carry the tab's icon and background.
fn advancement_root<'a>(
    adv: &'a AdvancementsState,
    tab: AdvancementTab,
) -> Option<&'a AdvancementNode> {
    adv.tab_nodes(tab)
        .into_iter()
        .map(|(_, node)| node)
        .find(|node| node.parent_id.is_none())
}

/// Blit `entry` into `rect`, cropped to `clip` — vanilla's scissor rectangle
/// around the advancement tree. Both rects are logical px and the draw is
/// 1:1, so the source crop is the clipped pixel count.
fn blit_clipped(ctx: &mut Ctx, entry: GuiSpriteUv, rect: UiRect, clip: UiRect) {
    let x0 = rect.x.max(clip.x);
    let y0 = rect.y.max(clip.y);
    let x1 = rect.right().min(clip.right());
    let y1 = rect.bottom().min(clip.bottom());
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let src_x = (x0 - rect.x) as u32;
    let src_y = (y0 - rect.y) as u32;
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    ctx.hud_sprite_entry(entry.subrect(src_x, src_y, w, h), x0, y0, w as i32, h as i32);
}

/// Vanilla 1.21.1 `AdvancementsScreen`: the 252x140 window with its five
/// 28x32 root tabs, the tiled tab background inside the 234x113 viewport, the
/// `AdvancementWidget` frame sprites with their item icons, vanilla's
/// `drawConnectivity` black-outline/white-core parent links, and the hover
/// tooltip. Tab titles come from `advancements.<category>.root.title`, so the
/// shipped language table decides every word.
pub(crate) fn advancements(ctx: &mut Ctx) {
    let state = ctx.state;
    let lang = ctx.lang;
    let adv = &state.advancements;
    let active_tab = adv.active_tab;

    ctx.menu_background();

    // Vanilla centres the window and parks the tab row above its top edge.
    let win_x = ((ctx.w - ADV_WIN_W) / 2).max(2);
    let win_y = ((ctx.h - ADV_WIN_H) / 2).max(ADV_TAB_H + 4);
    let inside_x = win_x + ADV_INSIDE_X;
    let inside_y = win_y + ADV_INSIDE_Y;
    let inside = lr(inside_x, inside_y, ADV_INSIDE_W, ADV_INSIDE_H);

    // Tabs first: they overhang the window frame, exactly like vanilla.
    let tab_count = AdvancementTab::ALL.len();
    for (index, tab) in AdvancementTab::ALL.into_iter().enumerate() {
        let tx = win_x + index as i32 * ADV_TAB_PITCH;
        let ty = win_y - ADV_TAB_H + 4;
        let selected = tab == active_tab;
        if !ctx.hud_sprite(
            advancement_tab_sprite(index, tab_count, selected),
            tx,
            ty,
            ADV_TAB_W,
            ADV_TAB_H,
        ) {
            // No tab sprite installed: a flat selector keeps the click target
            // visible instead of an invisible button.
            ctx.fill(
                tx,
                ty,
                ADV_TAB_W,
                ADV_TAB_H,
                if selected {
                    pal::BUTTON_HOVER
                } else {
                    pal::BUTTON
                },
            );
            ctx.border(tx, ty, ADV_TAB_W, ADV_TAB_H, pal::PANEL_BORDER);
        }
        if let Some(icon) = advancement_root(adv, tab).and_then(|n| n.icon_item_id.as_deref()) {
            // `AdvancementTabType.drawIcon`: +6/+9 inside the ABOVE tab.
            ctx.list
                .item_icon_str(ctx.phys(lr(tx + 6, ty + 9, 16, 16)), icon);
        }
        ctx.region(
            WidgetId::AdvancementTab(tab),
            lr(tx, ty, ADV_TAB_W, ADV_TAB_H),
        );
    }

    if !ctx.hud_sprite("advancements/window", win_x, win_y, ADV_WIN_W, ADV_WIN_H) {
        // Atlas-less fallback: vanilla's panel face with its 1px outline, so
        // the window chrome still reads before the sprite atlas is uploaded.
        ctx.fill(win_x, win_y, ADV_WIN_W, ADV_WIN_H, pal::PANEL);
        ctx.border(win_x, win_y, ADV_WIN_W, ADV_WIN_H, pal::PANEL_BORDER);
    }

    // `renderWindow` title: `(x + 8, y + 6)` in `#404040` on the header.
    let title = ctx.vtr(
        active_tab.title_key(),
        active_tab.default_title(),
        active_tab.default_title(),
    );
    ctx.text(win_x + 8, win_y + 6, 1, pal::TEXT_DARK, title);

    // `renderInside` paints the inside black before the tab background, so an
    // advancement tree without a background texture stays legible.
    ctx.fill(inside_x, inside_y, ADV_INSIDE_W, ADV_INSIDE_H, pal::PANEL_BORDER);

    // Tab background: the root display's own texture, tiled 16x16 across the
    // viewport and cropped at the right/bottom edges.
    let background = advancement_root(adv, active_tab)
        .and_then(|node| node.background.as_deref())
        .map(advancement_background_sprite)
        .filter(|key| !key.is_empty());
    if let Some(key) = background {
        if let Some(entry) = ctx.gui_atlas.and_then(|atlas| atlas.named_sprite(key)) {
            let mut ty = 0;
            while ty < ADV_INSIDE_H {
                let mut tx = 0;
                while tx < ADV_INSIDE_W {
                    let w = (ADV_INSIDE_W - tx).min(ADV_TILE);
                    let h = (ADV_INSIDE_H - ty).min(ADV_TILE);
                    let crop = entry.subrect(0, 0, w as u32, h as u32);
                    ctx.hud_sprite_entry(crop, inside_x + tx, inside_y + ty, w, h);
                    tx += ADV_TILE;
                }
                ty += ADV_TILE;
            }
        }
    }

    let visible = adv.tab_nodes(active_tab);
    if !visible.is_empty() {
        // `AdvancementTab.drawContents` centres the tree once and then
        // translates by the tab's scroll offset.
        let min_x = visible.iter().map(|(_, n)| n.x).fold(f32::INFINITY, f32::min);
        let max_x = visible
            .iter()
            .map(|(_, n)| n.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = visible.iter().map(|(_, n)| n.y).fold(f32::INFINITY, f32::min);
        let max_y = visible
            .iter()
            .map(|(_, n)| n.y)
            .fold(f32::NEG_INFINITY, f32::max);
        let cell = ADV_CELL as f32;
        let base_x = ADV_CENTER_X as f32 - (max_x + min_x) * cell / 2.0 + adv.scroll_x;
        let base_y = ADV_CENTER_Y as f32 - (max_y + min_y) * cell / 2.0 + adv.scroll_y;

        let positions: Vec<(usize, &AdvancementNode, i32, i32)> = visible
            .iter()
            .map(|(idx, node)| {
                (
                    *idx,
                    *node,
                    inside_x + (base_x + node.x * cell).round() as i32,
                    inside_y + (base_y + node.y * cell).round() as i32,
                )
            })
            .collect();

        let is_unlocked = |node: &AdvancementNode| -> bool {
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

        // Pass 1: `AdvancementWidget.drawConnectivity` — every edge's 3px
        // black outline first, then every edge's 1px white core, routed
        // parent-centre → parent right edge → child row → child centre.
        let clip = (inside.x, inside.y, inside.right(), inside.bottom());
        for outline in [true, false] {
            for (_, node, left, top) in &positions {
                let Some(parent_key) = node.parent_id.as_deref() else {
                    continue;
                };
                let Some((_, _, parent_left, parent_top)) =
                    positions.iter().find(|(_, p, _, _)| p.key == parent_key)
                else {
                    continue;
                };
                draw_advancement_connector(
                    ctx,
                    clip,
                    parent_left + 13,
                    parent_top + 13,
                    parent_left + 30,
                    left + 13,
                    top + 13,
                    outline,
                );
            }
        }

        // Pass 2: frame sprite + item icon per visible node, then its hit
        // region and hover tooltip.
        let mut hovered_node: Option<(usize, &AdvancementNode, UiRect)> = None;
        for &(idx, node, left, top) in &positions {
            let frame_rect = lr(left + 3, top + 3, ADV_FRAME, ADV_FRAME);
            let inside_viewport = frame_rect.x >= inside.x
                && frame_rect.y >= inside.y
                && frame_rect.right() <= inside.right()
                && frame_rect.bottom() <= inside.bottom();
            if !inside_viewport {
                // Partially scrolled out: vanilla clips the tree, and a clipped
                // frame is not hoverable.
                continue;
            }
            let key = advancement_frame_sprite(node.frame, node.is_complete());
            match ctx.gui_atlas.and_then(|atlas| atlas.named_sprite(key)) {
                Some(entry) => blit_clipped(ctx, entry, frame_rect, inside),
                // Atlas-less fallback: a 1px frame keeps the graph readable.
                None => ctx.border(
                    frame_rect.x,
                    frame_rect.y,
                    ADV_FRAME,
                    ADV_FRAME,
                    pal::PANEL_BORDER,
                ),
            }
            if let Some(icon) = node.icon_item_id.as_deref() {
                ctx.list
                    .item_icon_str(ctx.phys(lr(left + 8, top + 5, 16, 16)), icon);
            }
            ctx.region(WidgetId::AdvancementNode(idx), frame_rect);
            if ctx.hovered(WidgetId::AdvancementNode(idx)) {
                hovered_node = Some((idx, node, frame_rect));
            }
        }

        // Pass 3: hover tooltip, falling back to the clicked node.
        let tooltip_target = hovered_node.or_else(|| {
            adv.selected_node.and_then(|sel| {
                positions.iter().find_map(|&(idx, node, left, top)| {
                    (idx == sel).then_some((idx, node, lr(left + 3, top + 3, ADV_FRAME, ADV_FRAME)))
                })
            })
        });
        if let Some((_, node, anchor)) = tooltip_target {
            draw_advancement_tooltip(ctx, node, anchor, is_unlocked(node), lang);
        }
    }

    // Exit affordance under the window (vanilla closes on Escape only).
    let done_y = (win_y + ADV_WIN_H + 6).min(ctx.h - OPT_H - 4);
    ctx.tr_button_unchecked(
        WidgetId::AdvancementsDone,
        lr((ctx.w - OPT_DONE_W) / 2, done_y, OPT_DONE_W, OPT_H),
        "Done",
        "完了",
    );
}

/// Vanilla's default counter format (`#,##0`) — grouped thousands, no
/// decimals, so a large statistic reads `12,345` like the jar's `NumberFormat`.
fn format_statistic_value(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Vanilla 1.21.1 `StatsScreen`: the `gui.stats` header, the scrollable counter
/// list over `rgba(0,0,0,112)`, the `General`/`Items`/`Mobs` footer tabs and
/// the centred 200x20 `Done`. Row labels resolve through the active language
/// table, so a `ja_jp` player reads `死亡回数` instead of `Number of Deaths`.
pub(crate) fn statistics(ctx: &mut Ctx) {
    let state = ctx.state;
    let stats = &state.statistics;
    ctx.menu_background();

    let (w, h) = (ctx.w, ctx.h);
    let title = ctx.vtr("gui.stats", "Statistics", "統計");
    ctx.ctext(w / 2, (STATS_HEADER_H - 8) / 2, 1, pal::TEXT, title);

    let list_top = STATS_HEADER_H;
    let list_bottom = (h - STATS_FOOTER_H).max(list_top + STATS_ROW_H);
    // `AbstractSelectionList` paints its box behind the rows.
    let list_bg = UiColor::rgba(0, 0, 0, 112);
    ctx.fill(0, list_top, w, list_bottom - list_top, list_bg);
    // Header/footer separators close the list box.
    ctx.fill(0, list_top, w, 2, pal::PANEL_BORDER);
    ctx.fill(0, list_bottom - 2, w, 2, pal::PANEL_BORDER);

    let rows = stats.tab_rows(stats.tab);
    let (first, last) = state.statistics_visible_rows(h);
    if rows.is_empty() {
        // Vanilla keys the empty view (`gui.stats.none_found`), so an empty tab
        // says so through the loaded language table instead of a blank box.
        let none = ctx.vtr(
            "gui.stats.none_found",
            "There are no statistics to show",
            "統計情報がありません。",
        );
        ctx.ctext(w / 2, list_top + (list_bottom - list_top) / 2 - 4, 1, pal::TEXT_DIM, none);
    }
    let text_limit = (w - STATS_SCROLLBAR_W - 8).max(8) as usize;
    for (slot, row) in rows[first.min(rows.len())..last.min(rows.len())]
        .iter()
        .enumerate()
    {
        let y = list_top + 2 + slot as i32 * STATS_ROW_H + 3;
        let label = state.translate(&row.label_key, &row.label);
        ctx.text(
            4,
            y,
            1,
            pal::TEXT,
            crate::draw::first_px(label, text_limit),
        );
        let value = format_statistic_value(row.value);
        let value_w = text_width(&value, 1) as i32;
        ctx.text(
            (w - STATS_SCROLLBAR_W - 4 - value_w).max(4),
            y,
            1,
            pal::TEXT,
            &value,
        );
    }

    // Scrollbar thumb, so an overflowing list is visibly scrollable.
    let limit = state.statistics_scroll_limit(h) as i32;
    if limit > 0 && !rows.is_empty() {
        let track_h = (list_bottom - list_top - 4).max(1);
        let visible_rows = (last - first).max(1) as i32;
        let thumb_h = (track_h * visible_rows / rows.len() as i32).max(8);
        let thumb_y =
            list_top + 2 + ((track_h - thumb_h) * stats.scroll.clamp(0, limit)) / limit.max(1);
        ctx.fill(
            w - STATS_SCROLLBAR_W,
            list_top + 2,
            2,
            track_h,
            pal::SLOT_INNER_DARK,
        );
        ctx.fill(w - STATS_SCROLLBAR_W, thumb_y, 2, thumb_h, pal::TEXT_DIM);
    }

    // Footer: vanilla's `HeaderAndFooterLayout(33, 58)` two-row block — the
    // three tab buttons, then the centred `Done`.
    let footer_top = h - STATS_FOOTER_H;
    let tab_row_y = footer_top + 6;
    // Vanilla lays the three tabs out 120 wide with a 4px gap; a viewport
    // narrower than that row shrinks the buttons rather than painting them
    // off-screen.
    let gap = 4;
    let tab_w = STATS_TAB_W
        .min((w - 8 - gap * 2) / StatisticsTab::ALL.len() as i32)
        .max(40);
    let tab_total = tab_w * StatisticsTab::ALL.len() as i32 + gap * 2;
    let tab_x0 = ((w - tab_total) / 2).max(4);
    for (index, tab) in StatisticsTab::ALL.into_iter().enumerate() {
        let r = lr(
            tab_x0 + index as i32 * (tab_w + gap),
            tab_row_y,
            tab_w,
            20,
        );
        let caption = ctx.vtr(tab.button_key(), tab.default_label(), tab.default_label());
        if tab == stats.tab {
            // The active tab reads as the pressed button vanilla shows.
            ctx.fill(r.x, r.y, r.w as i32, r.h as i32, pal::BUTTON_HOVER);
            ctx.border(r.x, r.y, r.w as i32, r.h as i32, pal::BUTTON_BORDER_HOVER);
            let (lx, ly) = ctx.centered_in(r.x + r.w as i32 / 2, r.y, r.h as i32, caption, 1);
            ctx.text(lx, ly, 1, pal::TEXT, caption);
            ctx.region(WidgetId::StatisticsTab(tab), r);
        } else {
            ctx.btn(WidgetId::StatisticsTab(tab), r, caption);
        }
    }
    let done_w = STATS_DONE_W.min((w - 8).max(80));
    ctx.tr_button_unchecked(
        WidgetId::StatisticsDone,
        lr((w - done_w) / 2, tab_row_y + 24, done_w, 20),
        "Done",
        "完了",
    );
}

/// Vanilla `AdvancementWidget.drawConnectivity`: the parent link is routed from
/// the parent's centre to its right edge, down to the child's row, then across
/// to the child's centre. `outline` selects the 3px black pass the tab draws
/// first; the second pass paints the 1px white core.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_advancement_connector(
    ctx: &mut Ctx,
    clip: (i32, i32, i32, i32),
    px: i32,
    py: i32,
    mid_x: i32,
    cx: i32,
    cy: i32,
    outline: bool,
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
    let (thick, color) = if outline {
        (3, pal::PANEL_BORDER)
    } else {
        (1, pal::TEXT)
    };
    draw_h(ctx, px, mid_x, py, thick, color);
    draw_v(ctx, mid_x, py, cy, thick, color);
    draw_h(ctx, mid_x, cx, cy, thick, color);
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
