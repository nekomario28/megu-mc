// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 `SelectWorldScreen` and the separate `CreateWorldScreen`.

use crate::state::{
    CREATE_HEADER_H, CREATE_ROW_H, SingleplayerDifficulty, SingleplayerGameMode,
    SingleplayerSubView, SingleplayerWorldType, WidgetId, create_form_top, tr,
};
use crate::draw::{UiColor, UiRect, palette as pal};
use super::*;

/// `textures/misc/unknown_server.png` — the placeholder icon
/// `WorldListEntry` / `ServerSelectionList` blit for a row that carries no
/// generated icon yet. The host packs the sprite under that path; painters
/// fall back to the recessed slot tile when the atlas does not bind it.
pub(crate) const UNKNOWN_SERVER_SPRITE: &str = "misc/unknown_server";

/// `tab_header_background` — the strip `CreateWorldScreen`'s title band
/// paints behind its heading.
pub(crate) const TAB_HEADER_SPRITE: &str = "tab_header_background";

/// Vanilla 1.21.1 selection-list metrics, in logical pixels.
///
/// Both `WorldSelectionList` (`SelectWorldScreen`) and
/// `ServerSelectionList` (`JoinMultiplayerScreen`) build the same
/// `AbstractSelectionList`: 36-px entries, rows centered on the viewport with
/// the 2-px `getRowLeft` offset, and the first row 4 px below the list top
/// (`getRowTop`). Only `getRowWidth` differs, so the caller passes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuListLayout {
    /// List-viewport top.
    pub(crate) top: i32,
    /// List-viewport bottom.
    pub(crate) bottom: i32,
    /// Left edge of every row.
    pub(crate) row_x: i32,
    /// Row width, clamped to the viewport.
    pub(crate) row_w: i32,
}

impl MenuListLayout {
    /// Vanilla `AbstractSelectionList` entry height.
    pub(crate) const ROW_H: i32 = 36;
    /// Vanilla `AbstractSelectionList#getRowTop` first-row inset.
    pub(crate) const TOP_INSET: i32 = 4;

    /// Center `row_w`-wide rows in `logical_w` between `top` and `bottom`,
    /// keeping an 8-px gutter on narrow viewports.
    pub(crate) fn new(logical_w: i32, top: i32, bottom: i32, row_w: i32) -> Self {
        let row_w = row_w.min((logical_w - 16).max(24));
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

/// Vanilla `WorldSelectionList#getRowWidth`.
pub(crate) const WORLD_ROW_W: i32 = 270;
/// Vanilla `ServerSelectionList#getRowWidth`.
pub(crate) const SERVER_ROW_W: i32 = 305;

/// `SelectWorldScreen`: the vanilla world list over its two-row footer.
pub(crate) fn singleplayer(ctx: &mut Ctx) {
    match ctx.state.singleplayer.sub_view {
        SingleplayerSubView::EditWorld(index) => {
            singleplayer_edit_world(ctx, index);
            return;
        }
        SingleplayerSubView::ConfirmDeleteWorld(index) => {
            singleplayer_confirm_delete(ctx, index);
            return;
        }
        SingleplayerSubView::List => {}
    }
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    // Vanilla's 64-px footer band: two 20-px button rows. Set first so a
    // viewport too short for both drops the header widgets instead of letting
    // them collide with the footer.
    ctx.band_top = ctx.h - 64;

    // Header: the centered title at y = 8 and the 200×20
    // `selectWorld.search` box at y = 22 (`SelectWorldScreen.init`).
    ctx.ctext(
        cx,
        8,
        1,
        pal::TEXT,
        ctx.vtr("selectWorld.title", "Select World", "ワールドを選択"),
    );
    ctx.textfield(
        WidgetId::SingleplayerSearchField,
        lr(cx - 100, 22, 200, CREATE_ROW_H),
        &ctx.state.singleplayer.search_text,
        ctx.state.singleplayer.search_field_active(),
        ctx.vtr("selectWorld.search", "Search...", "検索..."),
    );

    // --- `WorldSelectionList` ----------------------------------------
    // Vanilla builds it at y = 48 with `height - 112`, so the viewport ends at
    // `h - 64`; `list_chrome` adds the 2-px `header_separator` (y = 46) and
    // `footer_separator` (y = h - 64) rules.
    let list_top = 48;
    let list_bottom = (ctx.h - 64).max(list_top);
    ctx.list_chrome(list_top, list_bottom);

    // The `selectWorld.search` filter narrows the rows; `scroll` indexes the
    // filtered list, and `WidgetId::SingleplayerWorld` keeps pointing at the
    // real `singleplayer.worlds` entry so clicks, edit and delete agree.
    let worlds = &ctx.state.singleplayer.worlds;
    let filtered: Vec<usize> = (0..worlds.len())
        .filter(|&i| ctx.state.singleplayer.matches_search(&worlds[i]))
        .collect();

    let mut list = MenuListLayout::new(ctx.w, list_top, list_bottom, WORLD_ROW_W);
    // Overflow reserves a pager strip under the rows. Vanilla scrolls this
    // list with the wheel; the pager is the pointer path this host keeps.
    let mut pager_top = None;
    if filtered.len() > list.visible() {
        let candidate = MenuListLayout::new(ctx.w, list_top, list_bottom - 18, WORLD_ROW_W);
        if candidate.visible() > 0 && list_bottom - 18 >= list_top + MenuListLayout::ROW_H {
            list = candidate;
            pager_top = Some(list_bottom - 16);
        }
    }
    let visible = list.visible();
    let outline = selection_outline(ctx);
    let scroll = ctx
        .state
        .singleplayer
        .scroll
        .min(filtered.len().saturating_sub(visible));
    if worlds.is_empty() {
        ctx.ctext(
            cx,
            list_top + 8,
            1,
            pal::TEXT_DIM,
            tr(lang, "No saved worlds yet", "ワールドはまだありません"),
        );
    } else if filtered.is_empty() {
        ctx.ctext(
            cx,
            list_top + 8,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "No worlds match the search",
                "検索に一致するワールドがありません",
            ),
        );
    }
    for row in 0..visible {
        let Some(&index) = filtered.get(scroll + row) else {
            break;
        };
        let id = WidgetId::SingleplayerWorld(index);
        let rect = list.row_rect(row);
        if rect.bottom() > ctx.band_top {
            break;
        }
        // Vanilla rows carry no button chrome: a 32×32 world icon and the three
        // summary lines sit straight on the list backdrop, the pointed row gets
        // a 1-px white outline and the hovered one a faint wash.
        if ctx.state.singleplayer.selected == Some(index) {
            ctx.border(rect.x, rect.y, rect.w as i32, rect.h as i32, outline);
        } else if ctx.hovered(id) {
            ctx.fill(
                rect.x,
                rect.y,
                rect.w as i32,
                rect.h as i32,
                UiColor::rgba(255, 255, 255, 20),
            );
        }
        row_icon(ctx, rect.x, rect.y + 2);
        // Line 1 is the name the host launches; line 2 is the save folder it
        // reads (`WorldListEntry`'s `folderName` line). The gamemode/version
        // line stays empty until the host surfaces `level.dat` — a row never
        // invents facts the save does not report.
        let cells = (list.row_w - 39).max(0) as usize;
        ctx.hud_text(
            rect.x + 35,
            rect.y + 1,
            1,
            pal::TEXT,
            crate::draw::first_px(&worlds[index], cells),
            cells,
        );
        let folder = format!("saves/{}", worlds[index]);
        ctx.hud_text(
            rect.x + 35,
            rect.y + 12,
            1,
            FOLDER_TEXT,
            crate::draw::first_px(&folder, cells),
            cells,
        );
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
                &format!(
                    "{}-{}",
                    scroll + 1,
                    (scroll + visible).min(filtered.len())
                ),
            );
            ctx.tr_btn(
                WidgetId::SingleplayerListDown,
                lr(cx + 24, py, 60, 16),
                "Down",
                "下",
            );
        }
    }

    // Status/errors (failed launches, validation rejections) render in the
    // 12-px gap between the list and the footer — never silently dropped.
    if let Some(status) = &ctx.state.title_status {
        ctx.hud_ctext(cx, ctx.h - 62, 1, pal::WARNING, status, 56);
    }

    // --- Footer: vanilla's two 20-px rows -----------------------------
    // Row A: `Play Selected World` (150) / `Create New World` (150).
    // Row B: `Edit` / `Delete` / `Re-Create` / `Cancel` (72 each). Play,
    // Edit, Delete and Re-Create act on the highlighted world, exactly like
    // `SelectWorldScreen.updateButtonStatus` disabling them with no
    // selection.
    let highlighted = ctx
        .state
        .singleplayer
        .selected
        .is_some_and(|i| i < worlds.len());
    let row_a = ctx.h - 52;
    let row_b = ctx.h - 28;
    ctx.button_unchecked(
        WidgetId::SingleplayerPlay,
        lr(cx - 154, row_a, 150, CREATE_ROW_H),
        ctx.vtr("selectWorld.select", "Play Selected World", "選択したワールドで遊ぶ"),
        highlighted,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerOpenCreate,
        lr(cx + 4, row_a, 150, CREATE_ROW_H),
        ctx.vtr("selectWorld.create", "Create New World", "ワールド作成"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerEdit,
        lr(cx - 154, row_b, 72, CREATE_ROW_H),
        ctx.vtr("selectWorld.edit", "Edit", "編集"),
        highlighted,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerDelete,
        lr(cx - 76, row_b, 72, CREATE_ROW_H),
        ctx.vtr("selectWorld.delete", "Delete", "削除"),
        highlighted,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerRecreate,
        lr(cx + 4, row_b, 72, CREATE_ROW_H),
        ctx.vtr("selectWorld.recreate", "Re-Create", "再生成"),
        highlighted,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerBack,
        lr(cx + 82, row_b, 72, CREATE_ROW_H),
        ctx.vtr("gui.cancel", "Cancel", "キャンセル"),
        true,
    );
}

/// `CreateWorldScreen`: the vanilla form column over its 33-px footer.
pub(crate) fn create_world(ctx: &mut Ctx) {
    ctx.menu_background();
    let cx = ctx.w / 2;

    // Header band (`tab_header_background` + the 2-px `header_separator`)
    // with the screen title centered on it.
    if !ctx.hud_sprite(TAB_HEADER_SPRITE, 0, 0, ctx.w, CREATE_HEADER_H) {
        ctx.fill(0, 0, ctx.w, CREATE_HEADER_H, UiColor::rgba(0, 0, 0, 96));
    }
    ctx.separator_rule(CREATE_HEADER_H, false);
    ctx.ctext(
        cx,
        8,
        1,
        pal::TEXT,
        ctx.vtr("selectWorld.create", "Create New World", "ワールド作成"),
    );

    // Vanilla's 33-px footer: `footer_separator` at `h - 33`, one 20-px row
    // at `h - 27`.
    ctx.band_top = ctx.h - 33;
    ctx.separator_rule(ctx.band_top, true);
    // The form scrolls under the header strip instead of painting over it.
    ctx.clip_top = CREATE_HEADER_H + 2;

    let scroll = ctx
        .state
        .menu_scroll
        .singleplayer_create
        .min(ctx.state.active_menu_scroll_limit(ctx.w, ctx.h)) as i32;
    let top = create_form_top(ctx.h) - scroll;

    // Vanilla's Game tab (`208×20` edit boxes, `210×20` cycle buttons, all
    // centered) then the World tab's rows. Rows sit at 0/10 (World Name),
    // 34 (Game Mode), 58 (Difficulty), 82/92 (Seed), 116 (World Type),
    // 140 / 164 / 188 (the World tab's three toggles) — `CREATE_BLOCK_H`.
    const FIELD_W: i32 = 208;
    const BUTTON_W: i32 = 210;
    let field_x = cx - FIELD_W / 2;
    let button_x = cx - BUTTON_W / 2;

    ctx.text(
        field_x + 1,
        top,
        1,
        pal::TEXT_DIM,
        ctx.vtr("selectWorld.enterName", "World Name", "ワールド名"),
    );
    ctx.textfield(
        WidgetId::SingleplayerNameField,
        lr(field_x, top + 10, FIELD_W, CREATE_ROW_H),
        &ctx.state.singleplayer.new_name,
        ctx.state.world_name_field_active(),
        "",
    );
    let mode = match ctx.state.singleplayer.game_mode {
        SingleplayerGameMode::Survival => {
            ctx.vtr("selectWorld.gameMode.survival", "Survival", "サバイバル")
        }
        SingleplayerGameMode::Creative => {
            ctx.vtr("selectWorld.gameMode.creative", "Creative", "クリエイティブ")
        }
        SingleplayerGameMode::Hardcore => {
            ctx.vtr("selectWorld.gameMode.hardcore", "Hardcore", "ハードコア")
        }
    };
    let game_mode = ctx.vopt_value("selectWorld.gameMode", "Game Mode", "ゲームモード", mode);
    ctx.button(
        WidgetId::SingleplayerGameMode,
        lr(button_x, top + 34, BUTTON_W, CREATE_ROW_H),
        &game_mode,
        true,
    );
    let difficulty = match ctx.state.singleplayer.difficulty {
        SingleplayerDifficulty::Peaceful => {
            ctx.vtr("options.difficulty.peaceful", "Peaceful", "ピースフル")
        }
        SingleplayerDifficulty::Easy => ctx.vtr("options.difficulty.easy", "Easy", "イージー"),
        SingleplayerDifficulty::Normal => ctx.vtr("options.difficulty.normal", "Normal", "ノーマル"),
        SingleplayerDifficulty::Hard => ctx.vtr("options.difficulty.hard", "Hard", "ハード"),
    };
    let difficulty_label =
        ctx.vopt_value("options.difficulty", "Difficulty", "難易度", difficulty);
    ctx.button(
        WidgetId::SingleplayerDifficulty,
        lr(button_x, top + 58, BUTTON_W, CREATE_ROW_H),
        &difficulty_label,
        true,
    );

    ctx.text(
        field_x + 1,
        top + 82,
        1,
        pal::TEXT_DIM,
        ctx.vtr("selectWorld.enterSeed", "Seed", "シード"),
    );
    ctx.textfield(
        WidgetId::SingleplayerSeedField,
        lr(field_x, top + 92, FIELD_W, CREATE_ROW_H),
        &ctx.state.singleplayer.seed_text,
        ctx.state.world_seed_field_active(),
        "",
    );

    // The World tab's generator preset, then its three toggles.
    let world_type = match ctx.state.singleplayer.world_type {
        SingleplayerWorldType::Default => ctx.vtr("generator.default", "Default", "デフォルト"),
        SingleplayerWorldType::Superflat => {
            ctx.vtr("generator.flat", "Superflat", "スーパーフラット")
        }
        SingleplayerWorldType::LargeBiomes => {
            ctx.vtr("generator.largeBiomes", "Large Biomes", "大きなバイオーム")
        }
        SingleplayerWorldType::Amplified => {
            ctx.vtr("generator.amplified", "Amplified", "アンプリファイド")
        }
        SingleplayerWorldType::SingleBiome => {
            ctx.vtr("generator.singleBiome", "Single Biome", "単一バイオーム")
        }
    };
    let world_type_label =
        ctx.vopt_value("selectWorld.mapType", "World Type", "ワールドタイプ", world_type);
    ctx.button(
        WidgetId::SingleplayerWorldType,
        lr(button_x, top + 116, BUTTON_W, CREATE_ROW_H),
        &world_type_label,
        true,
    );
    let structures = ctx.vonoff(ctx.state.singleplayer.generate_structures);
    let structures_label = ctx.vopt_value(
        "selectWorld.mapFeatures",
        "Generate Structures",
        "構造物を生成",
        structures,
    );
    ctx.button(
        WidgetId::SingleplayerGenerateStructures,
        lr(button_x, top + 140, BUTTON_W, CREATE_ROW_H),
        &structures_label,
        true,
    );
    let bonus_chest = ctx.vonoff(ctx.state.singleplayer.bonus_chest);
    let bonus_label = ctx.vopt_value(
        "selectWorld.bonusItems",
        "Bonus Chest",
        "ボーナスチェスト",
        bonus_chest,
    );
    ctx.button(
        WidgetId::SingleplayerBonusChest,
        lr(button_x, top + 164, BUTTON_W, CREATE_ROW_H),
        &bonus_label,
        true,
    );
    // Vanilla's "Allow Commands" toggle — locked off (disabled chrome, no hit
    // region) while Hardcore is selected.
    let hardcore = ctx.state.singleplayer.game_mode == SingleplayerGameMode::Hardcore;
    let allow_commands = ctx.vonoff(ctx.state.singleplayer.effective_allow_commands());
    let allow_label = ctx.vopt_value(
        "selectWorld.allowCommands",
        "Allow Commands",
        "コマンドを許可",
        allow_commands,
    );
    ctx.button(
        WidgetId::SingleplayerAllowCommands,
        lr(button_x, top + 188, BUTTON_W, CREATE_ROW_H),
        &allow_label,
        !hardcore,
    );

    // Status/errors (rejected names, failed launches) sit above the footer
    // separator, never behind it.
    if let Some(status) = &ctx.state.title_status {
        ctx.hud_ctext(cx, ctx.h - 45, 1, pal::WARNING, status, 56);
    }

    // Footer: `Create New World` (150) / `Cancel` (150). Cancel leaves
    // `CreateWorldScreen` for the world list it was opened from.
    ctx.button_unchecked(
        WidgetId::SingleplayerCreate,
        lr(cx - 154, ctx.h - 27, 150, CREATE_ROW_H),
        ctx.vtr("selectWorld.create", "Create New World", "ワールド作成"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::SingleplayerBack,
        lr(cx + 4, ctx.h - 27, 150, CREATE_ROW_H),
        ctx.vtr("gui.cancel", "Cancel", "キャンセル"),
        true,
    );
    ctx.clip_top = 0;
    ctx.band_top = i32::MAX;
}

/// Vanilla `WorldListEntry`'s 32×32 icon cell: `misc/unknown_server` when the
/// host atlas binds it, the recessed slot tile otherwise.
pub(crate) fn row_icon(ctx: &mut Ctx, x: i32, y: i32) {
    if !ctx.hud_sprite(UNKNOWN_SERVER_SPRITE, x, y, 32, 32) {
        ctx.slot_tile(x, y, 32);
    }
}

/// `WorldListEntry`'s pointed-row outline: plain white at scale 1, or the
/// high-contrast accent when that accessibility option is on.
pub(crate) fn selection_outline(ctx: &Ctx) -> UiColor {
    if ctx.state.settings.vanilla.high_contrast {
        crate::vanilla_widgets::high_contrast_focus_border(&ctx.state.settings.vanilla)
    } else {
        UiColor::rgba(255, 255, 255, 255)
    }
}

/// `#808080` — the gray `WorldListEntry` summary line (`folderName`).
const FOLDER_TEXT: UiColor = UiColor::rgb(0x80, 0x80, 0x80);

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
