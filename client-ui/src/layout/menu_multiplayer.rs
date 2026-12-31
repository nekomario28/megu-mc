// SPDX-License-Identifier: LGPL-3.0-or-later
//! Multiplayer server list, direct connect, friends, and mod-sync.

use crate::state::{
    tr, HitRegion, ModSyncChange, MultiplayerSubView, UiLang, WidgetId, CREATE_ROW_H,
};
use crate::draw::{UiColor, UiDrawList, UiRect, palette as pal, text_width};
use crate::mod_sync_ui::ModSyncDiffKind;
use super::menu_worlds::{row_icon, selection_outline, MenuListLayout, SERVER_ROW_W};
use super::*;

/// Megu's one-click `Friends...` chip in the `JoinMultiplayerScreen` header
/// band: 84×20, seated 8 px off the right edge.
const FRIENDS_CHIP_W: i32 = 84;
/// Narrowest header band that seats the chip clear of the centered title.
const FRIENDS_CHIP_MIN_W: i32 = 320;

/// `JoinMultiplayerScreen`: the vanilla server list over its two-row footer,
/// with Megu's one-click Friends chip tucked into the header band.
pub(crate) fn multiplayer(ctx: &mut Ctx) {
    match ctx.state.multiplayer.sub_view {
        MultiplayerSubView::DirectConnect => {
            multiplayer_direct_connect(ctx);
            return;
        }
        MultiplayerSubView::AddServer => {
            multiplayer_add_server(ctx);
            return;
        }
        MultiplayerSubView::EditServer(index) => {
            multiplayer_edit_server(ctx, index);
            return;
        }
        MultiplayerSubView::ConfirmDeleteServer(index) => {
            multiplayer_confirm_delete(ctx, index);
            return;
        }
        MultiplayerSubView::List => {}
    }
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    // Vanilla's 64-px footer band: two 20-px button rows. Set first so a short
    // viewport drops the header widgets rather than letting them collide with
    // the footer.
    ctx.band_top = ctx.h - 64;

    // 32-px header band: `multiplayer.title` centered at y = 12 and Megu's
    // `Friends...` chip square against the right edge. The chip is only worth
    // painting when the band is wide enough to seat it clear of the title.
    if ctx.w >= FRIENDS_CHIP_MIN_W {
        ctx.tr_btn(
            WidgetId::MultiplayerManageFriends,
            lr(ctx.w - FRIENDS_CHIP_W - 8, 6, FRIENDS_CHIP_W, 20),
            "Friends...",
            "フレンド...",
        );
    }
    ctx.ctext(
        cx,
        12,
        1,
        pal::TEXT,
        ctx.vtr("multiplayer.title", "Play Multiplayer", "マルチプレイで遊ぶ"),
    );

    // --- `ServerSelectionList` -----------------------------------------
    // Vanilla: the list spans `32 .. h - 64`, with the 2-px `header_separator`
    // (y = 30) and `footer_separator` (y = h - 64) rules from `list_chrome`.
    let list_top = 32;
    let list_bottom = (ctx.h - 64).max(list_top);
    ctx.list_chrome(list_top, list_bottom);

    let servers = &ctx.state.multiplayer.servers;
    let friend_worlds = &ctx.state.multiplayer.friend_worlds;
    let lan_worlds = &ctx.state.multiplayer.lan_worlds;
    let group_total = friend_worlds.len() + lan_worlds.len();

    let list = MenuListLayout::new(ctx.w, list_top, list_bottom, SERVER_ROW_W);
    let visible = list.visible();

    // Row budget: the saved servers own the top of the list. When the presence
    // feed has entries, vanilla's centered LAN sub-header row and its entries
    // take at most half of what is left, so a busy feed can never hide every
    // saved server.
    let mut header_slots = 0usize;
    let mut server_rows = visible;
    let mut group_rows = 0usize;
    if group_total > 0 && visible >= 3 {
        header_slots = 1;
        let pool = visible - header_slots - 1;
        group_rows = group_total.min((pool / 2).max(1)).min(pool);
        server_rows = visible - header_slots - group_rows;
    }
    // A group that overflows spends one of its own rows on the pager strip, so
    // the pager can never be drawn on top of a row.
    let server_pager = servers.len() > server_rows && server_rows >= 2;
    if server_pager {
        server_rows -= 1;
    }
    let group_pager = group_total > group_rows && group_rows >= 2;
    if group_pager {
        group_rows -= 1;
    }

    // --- Saved servers ------------------------------------------------
    if servers.is_empty() && group_total == 0 {
        ctx.ctext(
            cx,
            list_top + 14,
            1,
            pal::TEXT_DIM,
            tr(lang, "No servers saved yet", "サーバーはまだありません"),
        );
    }
    let server_scroll = ctx
        .state
        .multiplayer
        .scroll
        .min(servers.len().saturating_sub(server_rows));
    let selected = ctx.state.multiplayer.selected;
    let outline = selection_outline(ctx);
    for row in 0..server_rows {
        let index = server_scroll + row;
        let Some(entry) = servers.get(index) else {
            break;
        };
        let rect = list.row_rect(row);
        if rect.bottom() > ctx.band_top {
            break;
        }
        if selected == Some(index) {
            ctx.border(rect.x, rect.y, rect.w as i32, rect.h as i32, outline);
        } else if ctx.hovered(WidgetId::MultiplayerServer(index)) {
            ctx.fill(
                rect.x,
                rect.y,
                rect.w as i32,
                rect.h as i32,
                UiColor::rgba(255, 255, 255, 20),
            );
        }
        let label = format!("{}:{}", entry.address, entry.port);
        list_row(ctx, rect, &entry.name, &label, None);
        ctx.region(WidgetId::MultiplayerServer(index), rect);
    }
    if server_pager && list.row_w >= 128 {
        let rect = list.row_rect(server_rows);
        ctx.pager(
            list.row_x,
            list.row_w,
            rect.y + 10,
            WidgetId::MultiplayerListUp,
            WidgetId::MultiplayerListDown,
            (
                server_scroll + 1,
                (server_scroll + server_rows).min(servers.len()),
            ),
        );
    }

    // --- Friends / LAN group ------------------------------------------
    // Vanilla's `ServerSelectionList$LANHeader`: one whole row, centered and
    // muted, with no accent color and no border.
    let group_base = server_rows + usize::from(server_pager);
    if header_slots > 0 {
        let rect = list.row_rect(group_base);
        ctx.ctext(
            rect.x + rect.w as i32 / 2,
            rect.y + 14,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "Friends / LAN Worlds",
                "フレンド / LAN ワールド",
            ),
        );
    }
    let group_scroll = ctx
        .state
        .multiplayer
        .friend_lan_scroll
        .min(group_total.saturating_sub(group_rows));
    for row in 0..group_rows {
        let i = group_scroll + row;
        let rect = list.row_rect(group_base + header_slots + row);
        if rect.bottom() > ctx.band_top {
            break;
        }
        if i < friend_worlds.len() {
            let entry = &friend_worlds[i];
            let players = format!(
                "{} — {}/{}",
                entry.friend_name, entry.online_players, entry.max_players
            );
            list_row(ctx, rect, &entry.world_name, &players, None);
            ctx.region(WidgetId::MultiplayerFriendWorld(i), rect);
        } else {
            let Some(index) = i.checked_sub(friend_worlds.len()) else {
                break;
            };
            let Some(entry) = lan_worlds.get(index) else {
                break;
            };
            let endpoint = format!("{}:{}", entry.address, entry.port);
            list_row(ctx, rect, &entry.name, &endpoint, Some(&entry.motd));
            ctx.region(WidgetId::MultiplayerLanWorld(index), rect);
        }
    }
    if group_pager && list.row_w >= 128 {
        let rect = list.row_rect(group_base + header_slots + group_rows);
        ctx.pager(
            list.row_x,
            list.row_w,
            rect.y + 10,
            WidgetId::MultiplayerFriendLanUp,
            WidgetId::MultiplayerFriendLanDown,
            (
                group_scroll + 1,
                (group_scroll + group_rows).min(group_total),
            ),
        );
    }

    // Inline status (bad address, store failures, "select a server") renders in
    // the gap between the list and the footer — never silently dropped.
    if let Some(status) = ctx
        .state
        .multiplayer
        .status
        .as_deref()
        .or(ctx.state.title_status.as_deref())
    {
        ctx.hud_ctext(cx, ctx.h - 62, 1, pal::WARNING, status, 56);
    }

    // --- Footer: vanilla's two 20-px rows ------------------------------
    // Row A: `Join Server` / `Direct Connection` / `Add Server` (100 each).
    // Row B: `Edit` / `Delete` / `Refresh` / `Back` (74 each).
    let row_a = ctx.h - 54;
    let row_b = ctx.h - 30;
    ctx.button_unchecked(
        WidgetId::MultiplayerJoin,
        lr(cx - 154, row_a, 100, CREATE_ROW_H),
        ctx.vtr("selectServer.select", "Join Server", "サーバーに接続"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerDirectConnect,
        lr(cx - 50, row_a, 100, CREATE_ROW_H),
        ctx.vtr("selectServer.direct", "Direct Connection", "ダイレクト接続"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerAdd,
        lr(cx + 54, row_a, 100, CREATE_ROW_H),
        ctx.vtr("selectServer.add", "Add Server", "サーバーを追加"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerEdit,
        lr(cx - 154, row_b, 74, CREATE_ROW_H),
        ctx.vtr("selectServer.edit", "Edit", "編集"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerDelete,
        lr(cx - 76, row_b, 74, CREATE_ROW_H),
        ctx.vtr("selectServer.delete", "Delete", "削除"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerRefresh,
        lr(cx + 2, row_b, 74, CREATE_ROW_H),
        ctx.vtr("selectServer.refresh", "Refresh", "更新"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerBack,
        lr(cx + 80, row_b, 74, CREATE_ROW_H),
        ctx.vtr("gui.back", "Back", "戻る"),
        true,
    );
    ctx.band_top = i32::MAX;
}

/// One 36-px `ServerSelectionList` row: the 32×32 server icon, a white name and
/// up to two muted summary lines, painted straight on the list backdrop.
fn list_row(ctx: &mut Ctx, rect: UiRect, name: &str, summary: &str, motd: Option<&str>) {
    row_icon(ctx, rect.x, rect.y + 2);
    let cells = (rect.w as i32 - 39).max(0) as usize;
    ctx.hud_text(
        rect.x + 35,
        rect.y + 1,
        1,
        pal::TEXT,
        crate::draw::first_px(name, cells),
        cells,
    );
    ctx.hud_text(
        rect.x + 35,
        rect.y + 12,
        1,
        ADDRESS_TEXT,
        crate::draw::first_px(summary, cells),
        cells,
    );
    if let Some(line) = motd {
        ctx.hud_text(
            rect.x + 35,
            rect.y + 21,
            1,
            pal::TEXT_DIM,
            crate::draw::first_px(line, cells),
            cells,
        );
    }
}

/// `#808080` — the gray address/status line of a `ServerSelectionList` row.
const ADDRESS_TEXT: UiColor = UiColor::rgb(0x80, 0x80, 0x80);

/// Vanilla `DirectJoinServerScreen` (`fnj`).
pub(crate) fn multiplayer_direct_connect(ctx: &mut Ctx) {
    ctx.menu_background();
    let cx = ctx.w / 2;
    // Title at 20, label at 100, 200×20 field at 116, stacked 200×20 buttons at
    // `h/4 + 108` and `+ 132`.
    ctx.ctext(
        cx,
        20,
        1,
        pal::TEXT,
        ctx.vtr("selectServer.direct", "Direct Connection", "直接接続"),
    );
    let fw = 200.min(ctx.w - 16).max(80);
    let x0 = cx - fw / 2;
    let btn1_y = (ctx.h / 4 + 108).min((ctx.h - 48).max(76));
    let field_y = 116.min((btn1_y - 34).max(46));
    let label_y = (field_y - 16).max(34);
    ctx.text(
        x0 + 1,
        label_y,
        1,
        pal::TEXT_DIM,
        ctx.vtr("addServer.enterIp", "Server Address", "サーバーアドレス"),
    );
    ctx.textfield(
        WidgetId::MultiplayerAddressField,
        lr(x0, field_y, fw, 20),
        &ctx.state.multiplayer.address_text,
        ctx.state.multiplayer.address_field_active(),
        "",
    );
    if let Some(status) = &ctx.state.multiplayer.status {
        ctx.hud_ctext(cx, field_y + 24, 1, pal::WARNING, status, 56);
    }
    ctx.button_unchecked(
        WidgetId::MultiplayerDirectJoin,
        lr(x0, btn1_y, fw, 20),
        ctx.vtr("selectServer.select", "Join Server", "サーバーに接続"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerDirectCancel,
        lr(x0, (btn1_y + 24).min((ctx.h - 22).max(btn1_y)), fw, 20),
        ctx.vtr("gui.cancel", "Cancel", "キャンセル"),
        true,
    );
}

/// Vanilla `AddServerScreen` (`fnm`): the same form as `EditServerScreen` with
/// an empty name box and no delete path.
pub(crate) fn multiplayer_add_server(ctx: &mut Ctx) {
    multiplayer_server_form(ctx, "addServer.title", "Add Server", "サーバーを追加", "");
}

pub(crate) fn multiplayer_edit_server(ctx: &mut Ctx, index: usize) {
    let current = ctx
        .state
        .multiplayer
        .servers
        .get(index)
        .map(|entry| entry.name.clone())
        .unwrap_or_default();
    multiplayer_server_form(
        ctx,
        "editServer.title",
        "Edit Server Info",
        "サーバー情報の編集",
        &current,
    );
}

/// Shared `AddServerScreen` / `EditServerScreen` form: title at 17, name label
/// 53 / field 66, address label 94 / field 106, then the two stacked 200×20
/// buttons at `h/4 + 108` and `+ 132`.
fn multiplayer_server_form(
    ctx: &mut Ctx,
    title_key: &'static str,
    title_en: &'static str,
    title_ja: &'static str,
    name_placeholder: &str,
) {
    ctx.menu_background();
    let cx = ctx.w / 2;
    ctx.ctext(cx, 17, 1, pal::TEXT, ctx.vtr(title_key, title_en, title_ja));
    let fw = 200.min(ctx.w - 16).max(80);
    let x0 = cx - fw / 2;
    // Vanilla 1.21.1 `EditServerScreen.init:48-49`: `h / 4 + 96 + 18` (= `h / 4 + 114`)
    // and `h / 4 + 120 + 18` (= `h / 4 + 138`).
    let btn1_y = (ctx.h / 4 + 114).min((ctx.h - 46).max(114));
    let addr_field_y = 106.min((btn1_y - 30).max(74));
    let addr_label_y = (addr_field_y - 12).max(62);
    let name_field_y = 66.min((addr_label_y - 24).max(38));
    let name_label_y = (name_field_y - 13).max(28);
    ctx.text(
        x0,
        name_label_y,
        1,
        pal::TEXT_DIM,
        ctx.vtr("addServer.enterName", "Server Name", "サーバー名"),
    );
    ctx.textfield(
        WidgetId::MultiplayerEditNameField,
        lr(x0, name_field_y, fw, 20),
        &ctx.state.multiplayer.edit_name_text,
        ctx.state.multiplayer.edit_name_field_active(),
        name_placeholder,
    );
    ctx.text(
        x0,
        addr_label_y,
        1,
        pal::TEXT_DIM,
        ctx.vtr("addServer.enterIp", "Server Address", "サーバーアドレス"),
    );
    ctx.textfield(
        WidgetId::MultiplayerEditAddressField,
        lr(x0, addr_field_y, fw, 20),
        &ctx.state.multiplayer.edit_address_text,
        ctx.state.multiplayer.edit_address_field_active(),
        "",
    );
    if let Some(status) = &ctx.state.multiplayer.status {
        ctx.hud_ctext(cx, addr_field_y + 22, 1, pal::WARNING, status, 56);
    }
    ctx.button_unchecked(
        WidgetId::MultiplayerEditSave,
        lr(x0, btn1_y, fw, 20),
        ctx.vtr("gui.done", "Done", "完了"),
        true,
    );
    ctx.button_unchecked(
        WidgetId::MultiplayerEditCancel,
        lr(x0, (btn1_y + 24).min((ctx.h - 22).max(btn1_y)), fw, 20),
        ctx.vtr("gui.cancel", "Cancel", "キャンセル"),
        true,
    );
}

pub(crate) fn multiplayer_confirm_delete(ctx: &mut Ctx, index: usize) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    let server_name = ctx
        .state
        .multiplayer
        .servers
        .get(index)
        .map(|e| e.name.as_str())
        .unwrap_or("");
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
            "Are you sure you want to remove this server?",
            "このサーバーを削除してもよろしいですか？",
        ),
    );
    let warn = format!(
        "'{}' {}",
        server_name,
        tr(
            lang,
            "will be lost forever! (A long time!)",
            "は永遠に失われます！（本当に長い間！）"
        )
    );
    ctx.hud_ctext(cx, msg_y, 1, pal::WARNING, &warn, 64);
    let bw = 150.min((ctx.w - 20) / 2).max(40);
    ctx.tr_button_unchecked(
        WidgetId::MultiplayerDeleteConfirm,
        lr(cx - bw - 5, btn_y, bw, 20),
        "Delete",
        "削除",
    );
    ctx.tr_button_unchecked(
        WidgetId::MultiplayerDeleteCancel,
        lr(cx + 5, btn_y, bw, 20),
        "Cancel",
        "キャンセル",
    );
}

/// `megu-id:` strings are 66 chars — far wider than any row. Show a
/// middle-elided form (`megu-id:ABCDEFGH..WXYZ`); the full string is
/// only ever copied, never retyped.
pub(crate) fn friend_id_short(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= 24 {
        return id.to_string();
    }
    let head: String = chars[..18].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}..{tail}")
}

/// One friends-allowlist row: name + truncated id (row-select region),
/// SAS/online column, Selected checkbox, instant Remove. Narrow rows
/// shed the optional columns before shedding Remove.
pub(crate) fn friend_row(ctx: &mut Ctx, x0: i32, y: i32, rw: i32, i: usize) {
    let entry = &ctx.state.friends.friends[i];
    let selected = ctx.state.friends.selected == Some(i);
    let show_sas = rw >= 240;
    let show_cb = rw >= 160;
    let right_w = 60 + if show_cb { 36 } else { 0 } + if show_sas { 56 } else { 0 };
    let text_w = (rw - right_w - 8).max(0);

    let row = lr(x0, y, rw, 18);
    if selected {
        ctx.fill(row.x, row.y, row.w as i32, row.h as i32, pal::BUTTON_HOVER);
    }
    ctx.region(WidgetId::FriendRow(i), lr(x0, y, text_w + 4, 18));
    let label = format!("{}  {}", entry.name, friend_id_short(&entry.friend_id));
    ctx.hud_text(
        x0 + 4,
        y + 5,
        1,
        pal::TEXT,
        &label,
        (text_w / 8).max(2) as usize,
    );

    let mut rx = x0 + rw - 60;
    ctx.btn(
        WidgetId::FriendRemove(i),
        lr(rx, y + 1, 56, 16),
        tr(ctx.lang, "Remove", "削除"),
    );
    if show_cb {
        rx -= 36;
        ctx.btn(
            WidgetId::FriendSelected(i),
            lr(rx, y + 1, 32, 16),
            if entry.selected_for_share {
                "[x]"
            } else {
                "[ ]"
            },
        );
    }
    if show_sas {
        rx -= 56;
        let sas = entry
            .sas_code
            .map(|c| format!("{c:06}"))
            .unwrap_or_else(|| {
                if entry.connected {
                    "online".into()
                } else {
                    "-".into()
                }
            });
        ctx.hud_text(rx, y + 5, 1, pal::TEXT_DIM, &sas, 6);
    }
}

pub(crate) fn friends(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    ctx.ctext(
        cx,
        8,
        1,
        pal::TEXT,
        tr(lang, "Play with Friends", "フレンドと遊ぶ"),
    );

    // Footer strip (status line + Back): content widgets that would reach it
    // are dropped instead of painting under the chrome.
    ctx.band_top = ctx.h - 40;

    let wide = ctx.w >= 620;
    let (lx, col_w) = if wide {
        (8, ((ctx.w - 24) / 2).max(40))
    } else {
        (cx - (ctx.w - 8).max(40) / 2, (ctx.w - 8).max(40))
    };
    let rx = lx + col_w + 8;
    let f = &ctx.state.friends;

    // Group captions are plain white vanilla labels — no accent headings.
    // --- "Your Friend ID" row (left column top) -----------------------
    ctx.text(
        lx + 2,
        28,
        1,
        pal::TEXT,
        tr(lang, "Your Friend ID", "あなたのフレンドID"),
    );
    let id_y = 40;
    let id_short = if f.my_friend_id.is_empty() {
        tr(lang, "(identity not loaded)", "(IDが読み込まれていません)").to_string()
    } else {
        friend_id_short(&f.my_friend_id)
    };
    ctx.hud_text(
        lx + 4,
        id_y + 5,
        1,
        pal::TEXT,
        &id_short,
        ((col_w - 96) / 8).max(4) as usize,
    );
    ctx.tr_btn(
        WidgetId::FriendsCopyId,
        lr(lx + col_w - 88, id_y, 84, 16),
        "Copy ID",
        "IDをコピー",
    );

    // --- Add Friend row -----------------------------------------------
    // Wide: top of the right column. Narrow: under the identity row.
    let add_x = if wide { rx } else { lx };
    let add_y = if wide { 40 } else { id_y + 22 };
    if wide {
        ctx.text(
            add_x + 2,
            28,
            1,
            pal::TEXT,
            tr(lang, "Add Friend", "フレンド追加"),
        );
    }
    let name_w = (col_w * 30 / 100).max(24);
    let add_btn_w = 52.min(col_w / 5).max(24);
    let id_w = (col_w - name_w - add_btn_w - 8).max(24);
    ctx.textfield(
        WidgetId::FriendsAddNameField,
        lr(add_x, add_y, name_w, 18),
        &f.add_name_text,
        f.add_name_field_active(),
        tr(lang, "Name", "なまえ"),
    );
    ctx.textfield(
        WidgetId::FriendsAddIdField,
        lr(add_x + name_w + 4, add_y, id_w, 18),
        &f.add_id_text,
        f.add_id_field_active(),
        "megu-id:…",
    );
    ctx.tr_btn(
        WidgetId::FriendsAdd,
        lr(add_x + name_w + 4 + id_w + 4, add_y, add_btn_w, 18),
        "Add",
        "追加",
    );
    if let Some(err) = &f.add_error {
        ctx.hud_text(
            add_x + 4,
            add_y + 21,
            1,
            pal::DANGER,
            err,
            ((col_w - 8) / 8).max(4) as usize,
        );
    }

    // --- Host World Sharing block (bottom-anchored, above invite) ------
    // Vertical budget: mode toggle + relay field + guest-link row +
    // link/status line ≈ 78px; the legacy invite block needs 64 more
    // and only renders when the friends list still keeps ~3 rows.
    let share_h = 88;
    let invite_h = 66;
    // Narrow: the friends-list header sits under the Add row; wide: the
    // left column's list sits under the identity row.
    let list_top = if wide { 64 } else { add_y + 34 };
    let content_bottom = ctx.band_top - 4;
    let want_invite = wide || content_bottom - list_top > share_h + invite_h + 64;
    let invite_top = if want_invite {
        content_bottom - invite_h
    } else {
        content_bottom
    };
    // Wide: sharing anchors above the invite block in the right column.
    // Narrow: it anchors above the invite block (or the footer).
    // Clamped below the fixed rows so short viewports shed the block's
    // bottom widgets (band check) instead of overlapping the Add row.
    let share_top = (invite_top - if wide { 6 } else { 4 } - share_h).max(add_y + 32);
    // The sharing block is secondary chrome: on a short narrow viewport
    // it sheds entirely (same rule the invite block uses) instead of
    // starving the friends list to zero rows.
    let want_share = wide || share_top - 4 - (list_top + 10) >= 44;

    let share_x = if wide { rx } else { lx };
    let share_w = col_w;
    if want_share {
        ctx.text(
            share_x + 2,
            share_top,
            1,
            pal::TEXT,
            tr(
                lang,
                "Host World Sharing (1-hop only)",
                "ワールド共有（1ホップのみ）",
            ),
        );
        let mode_y = share_top + 10;
        ctx.btn(
            WidgetId::FriendsShareMode,
            lr(share_x, mode_y, share_w, 18),
            &value_label(lang, "Sharing", "共有", f.share_mode.label(lang)),
        );
        ctx.text(
            share_x + 2,
            mode_y + 22,
            1,
            pal::TEXT_DIM,
            tr(lang, "Relay Address", "リレーアドレス"),
        );
        ctx.textfield(
            WidgetId::FriendsRelayField,
            lr(share_x + 92, mode_y + 20, (share_w - 92).max(24), 18),
            &f.relay_addr_text,
            f.relay_field_active(),
            tr(lang, "host:port", "ホスト:ポート"),
        );
        let gl_y = mode_y + 42;
        let gl_w = (share_w * 3 / 5).max(24);
        ctx.tr_btn(
            WidgetId::FriendsGenerateGuestLink,
            lr(share_x, gl_y, gl_w, 18),
            "Gen 128-bit Guest Link",
            "ゲストリンク生成",
        );
        ctx.tr_btn(
            WidgetId::FriendsCopyGuestLink,
            lr(share_x + gl_w + 4, gl_y, (share_w - gl_w - 4).max(24), 18),
            "Copy Link",
            "リンクをコピー",
        );
        let link_cells = ((share_w - 8) / 8).max(4) as usize;
        match (&f.guest_link, &f.status) {
            (Some(link), _) => ctx.hud_text(
                share_x + 4,
                gl_y + 22,
                1,
                pal::TEXT,
                &friend_id_short(link),
                link_cells,
            ),
            (None, Some(status)) => {
                ctx.hud_text(share_x + 4, gl_y + 22, 1, pal::TEXT_DIM, status, link_cells)
            }
            (None, None) => {}
        }
    }

    // --- Legacy invite-code block --------------------------------------
    // Wide: bottom of the right column. Narrow: above the footer, only
    // when the friends list still gets its minimum height.
    if wide || want_invite {
        let inv_x = if wide { rx } else { lx };
        let inv_top = invite_top;
        ctx.text(
            inv_x + 2,
            inv_top,
            1,
            pal::TEXT,
            tr(lang, "Invite Codes", "招待コード"),
        );
        let code = ctx.state.invite_display();
        ctx.text(inv_x + 4, inv_top + 12, 1, pal::TEXT, &code);
        let by = inv_top + 24;
        let bw3 = ((col_w - 12) / 3).clamp(0, 90);
        let buttons = [
            (WidgetId::FriendsGenerate, tr(lang, "Generate", "生成")),
            (WidgetId::FriendsCopy, tr(lang, "Copy", "コピー")),
            (WidgetId::FriendsRevoke, tr(lang, "Revoke", "無効化")),
        ];
        for (i, (id, label)) in buttons.into_iter().enumerate() {
            ctx.btn(id, lr(inv_x + i as i32 * (bw3 + 6), by, bw3, 16), label);
        }
        let join_btn_w = 50.min(col_w / 4).max(24);
        let field_w = (col_w - join_btn_w - 6).max(24);
        ctx.textfield(
            WidgetId::FriendsJoinField,
            lr(inv_x, by + 20, field_w, 18),
            &ctx.state.join_code_text,
            ctx.state.join_field_active(),
            "MEGU-XXXX-XXXX",
        );
        ctx.tr_btn(
            WidgetId::FriendsJoin,
            lr(inv_x + field_w + 6, by + 20, join_btn_w, 18),
            "Join",
            "参加",
        );
        if ctx.state.join_error {
            ctx.hud_text(
                inv_x + 4,
                by + 40,
                1,
                pal::DANGER,
                tr(
                    lang,
                    "Invalid code - expected MEGU-XXXX-XXXX",
                    "無効なコード — MEGU-XXXX-XXXX",
                ),
                ((col_w - 8) / 8).max(4) as usize,
            );
        }
    }

    // --- Friends allowlist (left column, absorbs remaining height) -----
    let list_bottom = if wide {
        content_bottom
    } else if want_share {
        share_top - 4
    } else {
        invite_top - 4
    };
    ctx.text(
        lx + 2,
        list_top,
        1,
        pal::TEXT,
        tr(lang, "Friends", "フレンド"),
    );
    let panel_top = list_top + 10;
    let panel_h = (list_bottom - panel_top).max(0);
    // The allowlist uses vanilla's `menu_list_background` box with the 2-px
    // header/footer separators, not a bordered panel.
    ctx.list_chrome(panel_top, panel_top + panel_h);
    let row_h = 20;
    let (visible, scroll) = list_window((panel_h - 6).max(0), row_h, f.friends.len(), f.scroll);
    if f.friends.is_empty() && panel_h >= 22 {
        ctx.ctext(
            lx + col_w / 2,
            panel_top + 8,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "No friends yet - add a megu-id: above",
                "フレンドがいません — 上の megu-id: で追加",
            ),
        );
    }
    for row in 0..visible {
        let i = scroll + row;
        if i >= f.friends.len() {
            break;
        }
        friend_row(
            ctx,
            lx + 4,
            panel_top + 4 + row as i32 * row_h,
            col_w - 8,
            i,
        );
    }
    let py = panel_top + 4 + visible as i32 * row_h;
    if f.friends.len() > visible && col_w >= 176 && py + 16 <= list_bottom {
        ctx.pager(
            lx,
            col_w,
            py,
            WidgetId::FriendsListUp,
            WidgetId::FriendsListDown,
            (scroll + 1, (scroll + visible).min(f.friends.len())),
        );
    }

    ctx.band_top = i32::MAX;
    // Inline status/add feedback shares the footer strip with Back.
    if let Some(status) = ctx.state.friends.status.as_deref() {
        ctx.hud_ctext(cx, ctx.h - 37, 1, pal::WARNING, status, 56);
    }
    let bw = 90.min(ctx.w - 8).max(24);
    ctx.tr_button_unchecked(
        WidgetId::FriendsBack,
        lr(cx - bw / 2, ctx.h - 28, bw, 20),
        "Back",
        "戻る",
    );
}

pub(crate) fn mod_sync(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    ctx.ctext(
        cx,
        8,
        2,
        pal::TEXT,
        tr(lang, "Server Mod Sync", "サーバーMod同期"),
    );
    ctx.ctext(
        cx,
        30,
        1,
        pal::TEXT_DIM,
        tr(
            lang,
            "The host requests these changes - SHA-256 shown for every file",
            "ホストが以下の変更を要求 — 各ファイルのSHA-256を表示",
        ),
    );

    let pw = 400.min(ctx.w - 8).max(40);
    let px = cx - pw / 2;
    ctx.panel(px, 44, pw, 132);
    let entries = &ctx.state.pending_mod_sync;
    if entries.is_empty() {
        ctx.ctext(
            cx,
            100,
            1,
            pal::TEXT_DIM,
            tr(lang, "No pending changes.", "保留中の変更はありません。"),
        );
    } else {
        for (i, e) in entries.iter().take(7).enumerate() {
            let y = 50 + i as i32 * 17;
            // Row badges share `mod_sync_ui`'s canonical diff vocabulary
            // so the consent screen and the dedicated diff screen read
            // identically (NEW / UPDATE / REMOVE, same tints).
            let kind = match e.change {
                ModSyncChange::Added => ModSyncDiffKind::Missing,
                ModSyncChange::Updated => ModSyncDiffKind::VersionMismatch,
                ModSyncChange::Removed => ModSyncDiffKind::Removed,
            };
            let badge = kind.badge(lang);
            let bw = text_width(badge, 1) as i32;
            ctx.text(px + 8, y, 1, kind.color(), badge);
            // Mod names come from the host: sanitize control chars and
            // clip so they can't overrun the SHA column or the panel edge.
            let sha = e.short_sha().to_string();
            let name_cells = ((pw - 36 - bw - text_width(&sha, 1) as i32 - 8) / 8).max(1) as usize;
            ctx.hud_text(px + 16 + bw, y, 1, pal::TEXT, &e.name, name_cells);
            let sw = text_width(&sha, ctx.s as u32) as i32;
            ctx.text(px + pw - 8 - sw / ctx.s, y, 1, pal::TEXT_DIM, &sha);
        }
        if entries.len() > 7 {
            ctx.text(
                px + 8,
                50 + 7 * 17,
                1,
                pal::TEXT_DIM,
                &format!("... {} more", entries.len() - 7),
            );
        }
    }

    let (mut a, mut u, mut r) = (0usize, 0usize, 0usize);
    for e in entries {
        match e.change {
            ModSyncChange::Added => a += 1,
            ModSyncChange::Updated => u += 1,
            ModSyncChange::Removed => r += 1,
        }
    }
    ctx.ctext(
        cx,
        182,
        1,
        pal::TEXT,
        &format!(
            "{} {} | {} {} | {} {}",
            a,
            tr(lang, "added", "追加"),
            u,
            tr(lang, "updated", "更新"),
            r,
            tr(lang, "removed", "削除")
        ),
    );
    ctx.ctext(
        cx,
        196,
        1,
        pal::TEXT_DIM,
        tr(
            lang,
            "Nothing installs until you Accept",
            "承認するまで何もインストールされません",
        ),
    );

    // Buttons anchor to the bottom of the viewport so they never slide
    // off-screen on short windows (the list panel above is static).
    let missing = !ctx.state.missing_mod_deps.is_empty();
    let by = 214.min(ctx.h - 26 - if missing { 28 } else { 0 }).max(44);
    ctx.tr_btn(
        WidgetId::ModSyncAccept,
        lr(cx - 150, by, 140, 20),
        "Accept & Install",
        "承認してインストール",
    );
    ctx.tr_btn(
        WidgetId::ModSyncDecline,
        lr(cx + 10, by, 140, 20),
        "Decline",
        "拒否",
    );
    if missing {
        ctx.tr_btn(
            WidgetId::ModSyncDownloadMissing,
            lr(cx - 120, by + 28, 240, 20),
            "Get Missing (Modrinth)",
            "不足ModをModrinthから取得",
        );
    }
}

pub(crate) fn mod_sync_prompt(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    ctx.ctext(cx, 8, 2, pal::TEXT, tr(lang, "Mod Mismatch", "Modの不一致"));
    ctx.hud_text(
        cx - 190,
        30,
        1,
        pal::TEXT_DIM,
        &ctx.state.mod_sync_prompt.server_address,
        48,
    );
    let pw = 400.min(ctx.w - 8).max(40);
    let px = cx - pw / 2;
    let rows = &ctx.state.mod_sync_prompt.rows;
    let panel_h = (44 + rows.len().min(8) as i32 * 17).min((ctx.h - 112).max(44));
    ctx.panel(px, 44, pw, panel_h);
    ctx.text(px + 8, 48, 1, pal::TEXT_DIM, tr(lang, "MOD ID", "Mod ID"));
    ctx.hud_text(
        px + 144,
        48,
        1,
        pal::TEXT_DIM,
        tr(lang, "REQUIRED", "要求"),
        10,
    );
    ctx.hud_text(
        px + 240,
        48,
        1,
        pal::TEXT_DIM,
        tr(lang, "INSTALLED", "現行"),
        16,
    );
    for (i, row) in rows.iter().take(8).enumerate() {
        let y = 64 + i as i32 * 17;
        let installed = row
            .installed_version
            .as_deref()
            .unwrap_or(tr(lang, "missing", "なし"));
        ctx.hud_text(px + 8, y, 1, pal::TEXT, &row.mod_id, 16);
        ctx.hud_text(px + 144, y, 1, pal::WARNING, &row.required_version, 10);
        ctx.hud_text(
            px + 240,
            y,
            1,
            if row.installed_version.is_some() {
                pal::DANGER
            } else {
                pal::TEXT_DIM
            },
            installed,
            16,
        );
    }
    if rows.len() > 8 {
        let more = if lang == UiLang::Ja {
            format!("あと{}行", rows.len() - 8)
        } else {
            format!("... {} more", rows.len() - 8)
        };
        ctx.text(px + 8, 44 + panel_h - 10, 1, pal::TEXT_DIM, &more);
    }
    let progress_y = (44 + panel_h + 8).min(ctx.h - 62);
    ctx.hud_text(
        px + 8,
        progress_y,
        1,
        pal::TEXT,
        &ctx.state.mod_sync_prompt.progress_label,
        48,
    );
    if let Some(percent) = ctx.state.mod_sync_prompt.progress_percent {
        let x = px + 8;
        let y = progress_y + 12;
        let w = (pw - 16).max(0);
        ctx.fill(x, y, w, 6, pal::TEXT_DARK);
        ctx.fill(x, y, w * i32::from(percent.min(100)) / 100, 6, pal::ACCENT);
    }
    let by = ctx.h - 44;
    ctx.tr_btn(
        WidgetId::ModSyncPromptConfirm,
        lr(cx - 170, by, 220, 22),
        "Download & Reconnect",
        "ダウンロードして再接続",
    );
    ctx.tr_btn(
        WidgetId::ModSyncPromptCancel,
        lr(cx + 58, by, 112, 22),
        "Cancel",
        "キャンセル",
    );
}

// Embedded screens (ModManager + recipe browser)
//
// Both sub-screens produce their own `(UiDrawList, Vec<..HitRegion>)` in
// physical pixels. Their draw commands merge verbatim; their regions are
// re-tagged into the router's [`WidgetId`] space so `UiState` keeps a
// single, overlap-free hit list — and native chrome (the recipe
// browser's Done button) can sit on top.

pub(crate) fn embedded_mod_manager(ctx: &mut Ctx) {
    let (list, hits) = ctx
        .state
        .mod_manager
        .render_with_atlas(ctx.pw, ctx.ph, ctx.gui_atlas);
    ctx.list.commands.extend(list.commands);
    ctx.regions.extend(
        hits.into_iter()
            .map(|h| HitRegion::new(WidgetId::ModManager(h.id), h.rect)),
    );
}

pub(crate) fn embedded_resource_packs(ctx: &mut Ctx) {
    let (w, h) = (ctx.pw as f32, ctx.ph as f32);
    let mut list = UiDrawList::new();
    ctx.state
        .resource_packs
        .render_with_atlas(w, h, ctx.lang, ctx.gui_atlas, &mut list);
    ctx.list.commands.extend(list.commands);
    ctx.regions.extend(
        ctx.state
            .resource_packs
            .hit_regions(w, h)
            .into_iter()
            .map(|hit| HitRegion::new(WidgetId::ResourcePack(hit.hit), hit.rect)),
    );
}

pub(crate) fn embedded_recipe_browser(ctx: &mut Ctx) {
    let (list, hits) = ctx.state.recipe_browser.render(ctx.pw, ctx.ph);
    ctx.list.commands.extend(list.commands);
    let browser_hits: Vec<UiRect> = hits.iter().map(|h| h.rect).collect();
    ctx.regions.extend(
        hits.into_iter()
            .map(|h| HitRegion::new(WidgetId::Recipe(h.id), h.rect)),
    );
    // The sub-screen has no close widget of its own (Esc/gamepad-East
    // backs out); add a native Done. The browser resolves its own GUI
    // scale from the raw framebuffer dims, so its header strip can sit
    // higher or lower than this frame's logical grid — probe downward
    // until the Done slot clears every browser hit region.
    let mut y = 6;
    loop {
        let r = lr((ctx.w - 60).max(4), y, 52, 14);
        let p = ctx.phys(r);
        let blocked_bottom = browser_hits
            .iter()
            .filter(|b| b.intersects(p))
            .map(|b| b.bottom())
            .max();
        match blocked_bottom {
            None => {
                ctx.btn(WidgetId::RecipeBrowserDone, r, tr(ctx.lang, "Done", "完了"));
                return;
            }
            Some(bottom) => {
                y = bottom.div_euclid(ctx.s.max(1)) + 2;
                if y + 14 > ctx.h {
                    return;
                }
            }
        }
    }
}
