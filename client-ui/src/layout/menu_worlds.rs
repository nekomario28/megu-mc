// SPDX-License-Identifier: LGPL-3.0-or-later
//! Singleplayer world list plus the world create/edit/delete flows.

use crate::state::{
    CREATE_BLOCK_H, CREATE_FOOTER_GAP, CREATE_ROW_H, CREATE_TOP_MIN, CREATE_TOP_MIN_WITH_WORLDS,
    WidgetId, tr,
};
use crate::draw::{UiColor, UiRect, palette as pal};
use super::*;

/// Vanilla 1.21.1 world-select list metrics, in logical pixels.
///
/// `SelectWorldScreen` builds its `WorldSelectionList` at `y = 48` with
/// `height - 112` (bottom `h - 64`), 36-px entries (`itemHeight`) and
/// `getRowWidth() = 270`; rows are centered on the list with the 2-px
/// `getRowLeft` offset, and the first row sits 4 px below the list top
/// (`getRowTop`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorldListLayout {
    /// List-viewport top.
    pub(crate) top: i32,
    /// List-viewport bottom.
    pub(crate) bottom: i32,
    /// Left edge of every row.
    pub(crate) row_x: i32,
    /// Row width, clamped to the viewport.
    pub(crate) row_w: i32,
}

impl WorldListLayout {
    /// Vanilla `WorldSelectionList` entry height.
    pub(crate) const ROW_H: i32 = 36;
    /// Vanilla `WorldSelectionList#getRowWidth`.
    pub(crate) const ROW_W: i32 = 270;
    /// Vanilla `AbstractSelectionList#getRowTop` first-row inset.
    pub(crate) const TOP_INSET: i32 = 4;

    /// Center the vanilla 270-px rows in `logical_w` between `top` and
    /// `bottom`, keeping an 8-px gutter on narrow viewports.
    pub(crate) fn new(logical_w: i32, top: i32, bottom: i32) -> Self {
        let row_w = Self::ROW_W.min((logical_w - 16).max(24));
        Self {
            top,
            bottom,
            row_x: logical_w / 2 - row_w / 2 + 2,
            row_w,
        }
    }

    /// Whole rows the list viewport holds.
    pub(crate) fn visible(&self) -> usize {
        ((self.bottom - self.top - Self::TOP_INSET) / Self::ROW_H).max(0) as usize
    }

    /// Rect of the `index`-th visible row.
    pub(crate) fn row_rect(&self, index: usize) -> UiRect {
        lr(
            self.row_x,
            self.top + Self::TOP_INSET + index as i32 * Self::ROW_H,
            self.row_w,
            Self::ROW_H,
        )
    }
}

/// Vanilla `CreateWorldScreen` column width: its Game tab is one 210-px
/// column of 20-px controls.
pub(crate) const CREATE_COLUMN_W: i32 = 210;

pub(crate) fn singleplayer(ctx: &mut Ctx) {
    match ctx.state.singleplayer.sub_view {
        crate::state::SingleplayerSubView::EditWorld(index) => {
            singleplayer_edit_world(ctx, index);
            return;
        }
        crate::state::SingleplayerSubView::ConfirmDeleteWorld(index) => {
            singleplayer_confirm_delete(ctx, index);
            return;
        }
        crate::state::SingleplayerSubView::List => {}
    }
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    // Vanilla centers the screen title at y=8 in the regular font.
    ctx.ctext(
        cx,
        8,
        1,
        pal::TEXT,
        ctx.vtr("selectWorld.title", "Select World", "ワールドを選択"),
    );

    // Footer chrome (status line + button row) keeps its own band.
    ctx.band_top = ctx.h - 44;

    // The create block shares this surface with the list, so it anchors
    // above the footer and only scrolls on viewports too short to hold
    // it — through the slot `UiState::scroll_menu` already drives.
    let create_min_top = if ctx.state.singleplayer.worlds.is_empty() {
        CREATE_TOP_MIN
    } else {
        CREATE_TOP_MIN_WITH_WORLDS
    };
    let create_anchor = (ctx.band_top - CREATE_FOOTER_GAP - CREATE_BLOCK_H).max(create_min_top);
    let create_scroll = ctx
        .state
        .menu_scroll
        .singleplayer_create
        .min(ctx.state.active_menu_scroll_limit(ctx.w, ctx.h)) as i32;
    let create_top = create_anchor - create_scroll;

    // --- Saved worlds -------------------------------------------------
    // Vanilla: title at 8, search box at 22, list from 48 to h - 64.
    let list_top = 48;
    let list_bottom = (create_top - 8).max(list_top);
    ctx.list_chrome(list_top, list_bottom);
    let worlds = &ctx.state.singleplayer.worlds;
    let mut list = WorldListLayout::new(ctx.w, list_top, list_bottom);
    // Overflow reserves a pager strip under the rows. Vanilla scrolls
    // this list with the wheel; the pager is the pointer path this host
    // keeps until the wheel owns the list again.
    let mut pager_top = None;
    if worlds.len() > list.visible() {
        let candidate = WorldListLayout::new(ctx.w, list_top, list_bottom - 18);
        if candidate.visible() > 0 && list_bottom - 18 >= list_top + WorldListLayout::ROW_H {
            list = candidate;
            pager_top = Some(list_bottom - 16);
        }
    }
    let visible = list.visible();
    let scroll = ctx
        .state
        .singleplayer
        .scroll
        .min(worlds.len().saturating_sub(visible));
    if worlds.is_empty() {
        ctx.ctext(
            cx,
            list_top + 8,
            1,
            pal::TEXT_DIM,
            tr(lang, "No saved worlds yet", "ワールドはまだありません"),
        );
    }
    for row in 0..visible {
        let Some(name) = worlds.get(scroll + row) else {
            break;
        };
        let id = WidgetId::SingleplayerWorld(scroll + row);
        let rect = list.row_rect(row);
        if rect.bottom() > ctx.band_top {
            break;
        }
        // Vanilla rows carry no button chrome: a 32×32 world-icon tile
        // and the name sit straight on the backdrop, with a wash on the
        // pointed row.
        let is_selected = ctx.state.singleplayer.selected == Some(scroll + row);
        if is_selected {
            let border = crate::vanilla_widgets::high_contrast_focus_border(
                &ctx.state.settings.vanilla,
            );
            ctx.fill(
                rect.x - 2,
                rect.y,
                (rect.w + 4) as i32,
                rect.h as i32,
                UiColor::rgba(255, 255, 255, 36),
            );
            ctx.border(
                rect.x - 2,
                rect.y,
                (rect.w + 4) as i32,
                rect.h as i32,
                border,
            );
        } else if ctx.hovered(id) {
            ctx.fill(
                rect.x - 2,
                rect.y,
                (rect.w + 4) as i32,
                rect.h as i32,
                UiColor::rgba(255, 255, 255, 28),
            );
        }
        ctx.slot_tile(rect.x, rect.y, 32);
        let row_name = crate::draw::first_px(name, (list.row_w - 39).max(0) as usize);
        ctx.text(rect.x + 35, rect.y + 1, 1, pal::TEXT, row_name);
        ctx.region(id, rect);
    }
    if let Some(py) = pager_top {
        if ctx.w >= 176 {
            ctx.tr_btn(
                WidgetId::SingleplayerListUp,
                lr(cx - 84, py, 60, 16),
                "Up",
                "上",
            );
            ctx.ctext(
                cx,
                py + 4,
                1,
                pal::TEXT_DIM,
                &format!("{}-{}", scroll + 1, (scroll + visible).min(worlds.len())),
            );
            ctx.tr_btn(
                WidgetId::SingleplayerListDown,
                lr(cx + 24, py, 60, 16),
                "Down",
                "下",
            );
        }
    }

    // --- Create New World ---------------------------------------------
    // Vanilla renders this as a second screen; the host keeps one screen
    // state, so the Game tab stays inline above the footer with the same
    // 210-px column, 20-px rows and labels. Its heading sits in the 8-px
    // gap the list leaves above the form.
    ctx.ctext(
        cx,
        create_top - 8,
        1,
        pal::TEXT,
        tr(lang, "Create New World", "新しいワールド"),
    );
    ctx.clip_top = create_top.max(0);
    // One 210-px column: the Game tab's four controls sit in two 101-px cells
    // with an 8-px gutter, and the World tab's rows span the whole column. The
    // column narrows with the viewport but never below a readable 120 px.
    let bw = CREATE_COLUMN_W.min(ctx.w - 16).max(120);
    let half = (bw - 8) / 2;
    let left = cx - bw / 2;
    let right = left + half + 8;
    let label = pal::TEXT_DIM;
    ctx.text(
        left,
        create_top,
        1,
        label,
        tr(lang, "World Name", "ワールド名"),
    );
    ctx.text(
        right,
        create_top,
        1,
        label,
        tr(lang, "Game Mode", "ゲームモード"),
    );
    ctx.textfield(
        WidgetId::SingleplayerNameField,
        lr(left, create_top + 10, half, CREATE_ROW_H),
        &ctx.state.singleplayer.new_name,
        ctx.state.world_name_field_active(),
        "",
    );
    let mode = match ctx.state.singleplayer.game_mode {
        crate::state::SingleplayerGameMode::Survival => tr(lang, "Survival", "サバイバル"),
        crate::state::SingleplayerGameMode::Creative => tr(lang, "Creative", "クリエイティブ"),
        crate::state::SingleplayerGameMode::Hardcore => tr(lang, "Hardcore", "ハードコア"),
    };
    ctx.btn(
        WidgetId::SingleplayerGameMode,
        lr(right, create_top + 10, half, CREATE_ROW_H),
        mode,
    );
    ctx.text(left, create_top + 34, 1, label, tr(lang, "Seed", "シード"));
    ctx.text(
        right,
        create_top + 34,
        1,
        label,
        tr(lang, "Difficulty", "難易度"),
    );
    ctx.textfield(
        WidgetId::SingleplayerSeedField,
        lr(left, create_top + 44, half, CREATE_ROW_H),
        &ctx.state.singleplayer.seed_text,
        ctx.state.world_seed_field_active(),
        "",
    );
    let difficulty = match ctx.state.singleplayer.difficulty {
        crate::state::SingleplayerDifficulty::Peaceful => tr(lang, "Peaceful", "ピースフル"),
        crate::state::SingleplayerDifficulty::Easy => tr(lang, "Easy", "イージー"),
        crate::state::SingleplayerDifficulty::Normal => tr(lang, "Normal", "ノーマル"),
        crate::state::SingleplayerDifficulty::Hard => tr(lang, "Hard", "ハード"),
    };
    ctx.btn(
        WidgetId::SingleplayerDifficulty,
        lr(right, create_top + 44, half, CREATE_ROW_H),
        difficulty,
    );
    // `CreateWorldScreen`'s World tab. The rows are full-column because a
    // 101-px cell cannot hold `Generate Structures: ON` (144 px) and the
    // Japanese captions are full-width advances, not half — the Caption audit
    // pins every one of these whole at 640×360.
    let world_type = match ctx.state.singleplayer.world_type {
        crate::state::SingleplayerWorldType::Default => tr(lang, "Default", "デフォルト"),
        crate::state::SingleplayerWorldType::Superflat => tr(lang, "Superflat", "スーパーフラット"),
        crate::state::SingleplayerWorldType::LargeBiomes => {
            tr(lang, "Large Biomes", "大きなバイオーム")
        }
        crate::state::SingleplayerWorldType::Amplified => tr(lang, "Amplified", "アンプリファイド"),
        crate::state::SingleplayerWorldType::SingleBiome => {
            tr(lang, "Single Biome", "単一バイオーム")
        }
    };
    ctx.button(
        WidgetId::SingleplayerWorldType,
        lr(left, create_top + 68, bw, CREATE_ROW_H),
        // The jar's own caption; at the full 210-px column it fits beside
        // every preset the World tab offers, in both languages.
        &value_label(lang, "World Type", "ワールドタイプ", world_type),
        true,
    );
    ctx.button(
        WidgetId::SingleplayerGenerateStructures,
        lr(left, create_top + 92, bw, CREATE_ROW_H),
        &format!(
            "{}: {}",
            tr(lang, "Generate Structures", "構造物を生成"),
            onoff(ctx.state.singleplayer.generate_structures)
        ),
        true,
    );
    ctx.button(
        WidgetId::SingleplayerBonusChest,
        lr(left, create_top + 116, bw, CREATE_ROW_H),
        &format!(
            "{}: {}",
            tr(lang, "Bonus Chest", "ボーナスチェスト"),
            onoff(ctx.state.singleplayer.bonus_chest)
        ),
        true,
    );
    // Vanilla's "Allow Commands" toggle — locked off (disabled chrome,
    // no hit region) while Hardcore is selected.
    let hardcore =
        ctx.state.singleplayer.game_mode == crate::state::SingleplayerGameMode::Hardcore;
    ctx.button(
        WidgetId::SingleplayerAllowCommands,
        lr(left, create_top + 140, bw, CREATE_ROW_H),
        &format!(
            "{}: {}",
            tr(lang, "Allow Commands", "コマンドを許可"),
            onoff(ctx.state.singleplayer.effective_allow_commands())
        ),
        !hardcore,
    );
    ctx.clip_top = 0;
    ctx.band_top = i32::MAX;

    // Status/errors (failed launches, validation rejections) render
    // right above the footer — never silently dropped.
    if let Some(status) = &ctx.state.title_status {
        ctx.hud_ctext(cx, ctx.h - 41, 1, pal::WARNING, status, 56);
    }
    // Vanilla SelectWorldScreen's Cancel row: Cancel is the 72-px chip at
    // `w/2 + 82`; "Create New World" takes the 150-px slot on the same
    // row (vanilla's action row) because the list has no selection state
    // to drive Play/Edit/Delete/Re-Create. "Cancel" leaves the screen
    // (the host's historical Back action).
    ctx.button_unchecked(
        WidgetId::SingleplayerCreate,
        lr(cx - 154, ctx.h - 28, 150, CREATE_ROW_H),
        ctx.vtr("selectWorld.create", "Create New World", "新しいワールド"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerEdit,
        lr(cx - 2, ctx.h - 28, 38, CREATE_ROW_H),
        ctx.vtr("selectWorld.edit", "Edit", "編集"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerDelete,
        lr(cx + 38, ctx.h - 28, 42, CREATE_ROW_H),
        ctx.vtr("selectWorld.delete", "Delete", "削除"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerBack,
        lr(cx + 82, ctx.h - 28, 72, CREATE_ROW_H),
        ctx.vtr("gui.cancel", "Cancel", "キャンセル"),
        true,
    );
}

pub(crate) fn singleplayer_edit_world(ctx: &mut Ctx, index: usize) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let cy = (ctx.h / 2).max(60);
    let world_name = ctx
        .state
        .singleplayer
        .worlds
        .get(index)
        .map(String::as_str)
        .unwrap_or("");
    ctx.ctext(cx, 20, 1, pal::TEXT, tr(lang, "Edit World", "ワールドを編集"));
    ctx.ctext(cx, 36, 1, pal::TEXT_DIM, world_name);
    let fw = 200.min(ctx.w - 16).max(80);
    ctx.text(
        cx - fw / 2,
        cy - 28,
        1,
        pal::TEXT_DIM,
        tr(lang, "World Name", "ワールド名"),
    );
    ctx.textfield(
        WidgetId::SingleplayerEditNameField,
        lr(cx - fw / 2, cy - 16, fw, 20),
        &ctx.state.singleplayer.edit_name_text,
        ctx.state.singleplayer.edit_name_field_active(),
        "",
    );
    if let Some(status) = &ctx.state.title_status {
        ctx.hud_ctext(cx, cy + 10, 1, pal::WARNING, status, 56);
    }
    let bw = ((fw - 8) / 2).max(40);
    ctx.tr_button_unchecked(
        WidgetId::SingleplayerEditSave,
        lr(cx - fw / 2, cy + 26, bw, 20),
        "Save",
        "保存",
    );
    ctx.tr_button_unchecked(
        WidgetId::SingleplayerEditCancel,
        lr(cx - fw / 2 + bw + 8, cy + 26, bw, 20),
        "Cancel",
        "キャンセル",
    );
}

pub(crate) fn singleplayer_confirm_delete(ctx: &mut Ctx, index: usize) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let world_name = ctx
        .state
        .singleplayer
        .worlds
        .get(index)
        .map(String::as_str)
        .unwrap_or("");
    // Vanilla `ConfirmScreen` (`fnb`): title top clamped 10..=80, two
    // 150×20 buttons at `w/2 - 155` and `w/2 + 5`.
    let title_y = ((ctx.h - 40) / 2 - 29).clamp(10, 80);
    let msg_y = title_y + 20;
    let btn_y = (msg_y + 36).clamp(ctx.h / 6 + 96, (ctx.h - 24).max(msg_y + 16));
    ctx.ctext(
        cx,
        title_y,
        1,
        pal::TEXT,
        tr(
            lang,
            "Are you sure you want to delete this world?",
            "このワールドを削除してもよろしいですか？",
        ),
    );
    let warn = format!(
        "'{}' {}",
        world_name,
        tr(
            lang,
            "will be lost forever! (A long time!)",
            "は永遠に失われます！（本当に長い間！）"
        )
    );
    ctx.hud_ctext(cx, msg_y, 1, pal::WARNING, &warn, 64);
    let bw = 150.min((ctx.w - 20) / 2).max(40);
    ctx.tr_button_unchecked(
        WidgetId::SingleplayerDeleteConfirm,
        lr(cx - bw - 5, btn_y, bw, 20),
        "Delete",
        "削除",
    );
    ctx.tr_button_unchecked(
        WidgetId::SingleplayerDeleteCancel,
        lr(cx + 5, btn_y, bw, 20),
        "Cancel",
        "キャンセル",
    );
}
