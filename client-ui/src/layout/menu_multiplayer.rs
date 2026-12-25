// SPDX-License-Identifier: LGPL-3.0-or-later
//! Multiplayer server list, direct connect, friends, and mod-sync.

use crate::state::{HitRegion, ModSyncChange, UiLang, WidgetId, tr};
use crate::draw::{UiDrawList, UiRect, palette as pal, text_width};
use crate::mod_sync_ui::ModSyncDiffKind;
use super::*;

pub(crate) fn multiplayer(ctx: &mut Ctx) {
    match ctx.state.multiplayer.sub_view {
        crate::state::MultiplayerSubView::DirectConnect => {
            multiplayer_direct_connect(ctx);
            return;
        }
        crate::state::MultiplayerSubView::EditServer(index) => {
            multiplayer_edit_server(ctx, index);
            return;
        }
        crate::state::MultiplayerSubView::ConfirmDeleteServer(index) => {
            multiplayer_confirm_delete(ctx, index);
            return;
        }
        crate::state::MultiplayerSubView::List => {}
    }
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;

    // Vanilla `JoinMultiplayerScreen` (`fqt`): scale-1 title at `(w/2, 20)`.
    ctx.ctext(
        cx,
        20,
        1,
        pal::TEXT,
        ctx.vtr("multiplayer.title", "Play Multiplayer", "マルチプレイ"),
    );

    // Footer strip (status line + Back): like Singleplayer, widgets that
    // would reach it are dropped instead of painting under the chrome.
    ctx.band_top = ctx.h - 44;

    let pw = 340.min(ctx.w - 8).max(40);
    let px = cx - pw / 2;

    // The direct-connect block anchors to the footer: label + field +
    // button row = 66 logical px. Everything above it splits between the
    // "Friends & LAN" section (top) and the saved-server list.
    let direct_h = 66;
    let direct_top = (ctx.band_top - 4 - direct_h).max(36);
    let list_top = 32;
    let list_bottom = direct_top - 4;
    let avail = list_bottom - list_top;
    ctx.list_chrome(list_top, list_bottom);

    // --- Friends & LAN ------------------------------------------------
    // Friend-hosted worlds (1-click E2EE join) and LAN-discovered worlds
    // (direct join) share one section — friends first, then LAN rows.
    let fl_panel_h = ((avail * 2 / 5) - 12).clamp(24, 140);
    let fl_top = list_top + 14;
    let saved_label_y = fl_top + fl_panel_h + 4;
    let saved_top = saved_label_y + 10;
    let saved_bottom = list_bottom;

    ctx.section(px + 2, list_top + 2, tr(lang, "Friends & LAN", "フレンドとLAN"));
    ctx.tr_btn(
        WidgetId::MultiplayerManageFriends,
        lr(px + pw - 120, list_top + 1, 120, 14),
        "Manage Friends",
        "フレンド管理",
    );

    let friend_worlds = &ctx.state.multiplayer.friend_worlds;
    let lan_worlds = &ctx.state.multiplayer.lan_worlds;
    let fl_total = friend_worlds.len() + lan_worlds.len();
    let fl_row_h = 18;
    let (fl_visible, fl_scroll) = list_window(
        (fl_panel_h - 6).max(0),
        fl_row_h,
        fl_total,
        ctx.state.multiplayer.friend_lan_scroll,
    );
    if fl_total == 0 && fl_panel_h >= 22 {
        ctx.ctext(
            cx,
            fl_top + 8,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "No friend or LAN worlds online",
                "オンラインのフレンド/LANワールドはありません",
            ),
        );
    }
    let fl_chars = ((pw - 20) / 8).max(4) as usize;
    for row in 0..fl_visible {
        let i = fl_scroll + row;
        let y = fl_top + 4 + row as i32 * fl_row_h;
        let r = lr(px + 4, y, pw - 8, fl_row_h - 2);
        if i < friend_worlds.len() {
            let entry = &friend_worlds[i];
            let label = format!(
                "{} — {} ({}/{})",
                entry.friend_name, entry.world_name, entry.online_players, entry.max_players
            );
            ctx.btn(
                WidgetId::MultiplayerFriendWorld(i),
                r,
                &hud_str(&label, fl_chars),
            );
        } else {
            let Some(entry) = lan_worlds.get(i - friend_worlds.len()) else {
                break;
            };
            let label = format!("LAN {} — {}:{}", entry.name, entry.address, entry.port);
            ctx.btn(
                WidgetId::MultiplayerLanWorld(i - friend_worlds.len()),
                r,
                &hud_str(&label, fl_chars),
            );
        }
    }
    let fl_py = fl_top + 4 + fl_visible as i32 * fl_row_h;
    if fl_total > fl_visible && pw >= 176 && fl_py + 16 <= fl_top + fl_panel_h {
        ctx.pager(
            px,
            pw,
            fl_py,
            WidgetId::MultiplayerFriendLanUp,
            WidgetId::MultiplayerFriendLanDown,
            (fl_scroll + 1, (fl_scroll + fl_visible).min(fl_total)),
        );
    }

    // --- Saved servers -----------------------------------------------
    if saved_bottom > saved_top + 8 {
        ctx.section(
            px + 2,
            saved_label_y,
            tr(lang, "Saved Servers", "保存したサーバー"),
        );
        let servers = &ctx.state.multiplayer.servers;
        let row_h = 20;
        let (visible, scroll) = list_window(
            (saved_bottom - saved_top - 6).max(0),
            row_h,
            servers.len(),
            ctx.state.multiplayer.scroll,
        );
        if servers.is_empty() {
            ctx.ctext(
                cx,
                saved_top + 6,
                1,
                pal::TEXT_DIM,
                tr(lang, "No saved servers", "サーバーはまだありません"),
            );
        }
        let selected = ctx.state.multiplayer.selected;
        for row in 0..visible {
            let i = scroll + row;
            let Some(entry) = servers.get(i) else { break };
            let r = lr(
                px + 4,
                saved_top + 4 + row as i32 * row_h,
                pw - 8,
                row_h - 2,
            );
            // Selected rows draw a highlight fill under the button row id.
            if selected == Some(i) {
                ctx.fill(r.x, r.y, r.w as i32, r.h as i32, pal::BUTTON_HOVER);
            }
            let label = format!("{} — {}:{}", entry.name, entry.address, entry.port);
            ctx.btn(
                WidgetId::MultiplayerServer(i),
                r,
                &hud_str(&label, ((pw - 20) / 8).max(4) as usize),
            );
        }
        let py = saved_top + 4 + visible as i32 * row_h;
        if servers.len() > visible && pw >= 176 && py + 16 <= saved_bottom {
            ctx.pager(
                px,
                pw,
                py,
                WidgetId::MultiplayerListUp,
                WidgetId::MultiplayerListDown,
                (scroll + 1, (scroll + visible).min(servers.len())),
            );
        }
    }

    // --- Direct connect / quick-add -----------------------------------
    ctx.ctext(
        cx,
        direct_top,
        1,
        pal::ACCENT,
        tr(lang, "Direct Connect", "直接接続"),
    );
    ctx.textfield(
        WidgetId::MultiplayerAddressField,
        lr(px, direct_top + 12, pw, 18),
        &ctx.state.multiplayer.address_text,
        ctx.state.multiplayer.address_field_active(),
        tr(lang, "host:port", "ホスト:ポート"),
    );
    let gap = 3;
    let bw = ((pw - gap * 4) / 5).max(20);
    let by = direct_top + 34;
    let actions = [
        (
            WidgetId::MultiplayerJoin,
            ctx.vtr("selectServer.select", "Join", "参加"),
        ),
        (
            WidgetId::MultiplayerDirectConnect,
            ctx.vtr("selectServer.direct", "Direct", "直接接続"),
        ),
        (
            WidgetId::MultiplayerAdd,
            ctx.vtr("selectServer.add", "Add", "追加"),
        ),
        (
            WidgetId::MultiplayerEdit,
            ctx.vtr("selectServer.edit", "Edit", "編集"),
        ),
        (
            WidgetId::MultiplayerDelete,
            ctx.vtr("selectServer.delete", "Delete", "削除"),
        ),
    ];
    for (i, (id, label)) in actions.into_iter().enumerate() {
        ctx.btn(id, lr(px + i as i32 * (bw + gap), by, bw, 18), label);
    }
    ctx.band_top = i32::MAX;

    // Inline status (bad address, store failures, "select a server")
    // renders right above Back — never silently dropped.
    if let Some(status) = ctx
        .state
        .multiplayer
        .status
        .as_deref()
        .or(ctx.state.title_status.as_deref())
    {
        ctx.hud_ctext(cx, ctx.h - 41, 1, pal::WARNING, status, 56);
    }
    ctx.button_unchecked(
        WidgetId::MultiplayerBack,
        lr(cx - 50, ctx.h - 30, 100, 20),
        ctx.vtr("gui.back", "Back", "戻る"),
        true,
    );
}

pub(crate) fn multiplayer_direct_connect(ctx: &mut Ctx) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    // Vanilla `DirectJoinServerScreen` (`fnj`): title at 20, label at 100,
    // 200×20 field at 116, stacked 200×20 buttons at `h/4 + 108` and `+ 132`.
    ctx.ctext(
        cx,
        20,
        1,
        pal::TEXT,
        tr(lang, "Direct Connection", "直接接続"),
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
        tr(lang, "Server Address", "サーバーアドレス"),
    );
    ctx.textfield(
        WidgetId::MultiplayerAddressField,
        lr(x0, field_y, fw, 20),
        &ctx.state.multiplayer.address_text,
        ctx.state.multiplayer.address_field_active(),
        tr(lang, "host:port", "ホスト:ポート"),
    );
    if let Some(status) = &ctx.state.multiplayer.status {
        ctx.hud_ctext(cx, field_y + 24, 1, pal::WARNING, status, 56);
    }
    ctx.tr_button_unchecked(
        WidgetId::MultiplayerDirectJoin,
        lr(x0, btn1_y, fw, 20),
        "Join Server",
        "サーバーに接続",
    );
    ctx.tr_button_unchecked(
        WidgetId::MultiplayerDirectCancel,
        lr(x0, (btn1_y + 24).min((ctx.h - 22).max(btn1_y)), fw, 20),
        "Cancel",
        "キャンセル",
    );
}

pub(crate) fn multiplayer_edit_server(ctx: &mut Ctx, index: usize) {
    ctx.menu_background();
    let lang = ctx.lang;
    let cx = ctx.w / 2;
    // Vanilla `EditServerScreen` (`fnl`): title at 17, name label 53 / field 66,
    // address label 94 / field 106, stacked 200×20 buttons at `h/4 + 108` / `+ 132`.
    ctx.ctext(
        cx,
        17,
        1,
        pal::TEXT,
        tr(lang, "Edit Server Info", "サーバー情報の編集"),
    );
    let fw = 200.min(ctx.w - 16).max(80);
    let x0 = cx - fw / 2;
    let btn1_y = (ctx.h / 4 + 108).min((ctx.h - 48).max(114));
    let addr_field_y = 106.min((btn1_y - 30).max(74));
    let addr_label_y = (addr_field_y - 12).max(62);
    let name_field_y = 66.min((addr_label_y - 24).max(38));
    let name_label_y = (name_field_y - 13).max(28);
    ctx.text(
        x0,
        name_label_y,
        1,
        pal::TEXT_DIM,
        tr(lang, "Server Name", "サーバー名"),
    );
    ctx.textfield(
        WidgetId::MultiplayerEditNameField,
        lr(x0, name_field_y, fw, 20),
        &ctx.state.multiplayer.edit_name_text,
        ctx.state.multiplayer.edit_name_field_active(),
        ctx.state
            .multiplayer
            .servers
            .get(index)
            .map(|e| e.name.as_str())
            .unwrap_or(""),
    );
    ctx.text(
        x0,
        addr_label_y,
        1,
        pal::TEXT_DIM,
        tr(lang, "Server Address", "サーバーアドレス"),
    );
    ctx.textfield(
        WidgetId::MultiplayerEditAddressField,
        lr(x0, addr_field_y, fw, 20),
        &ctx.state.multiplayer.edit_address_text,
        ctx.state.multiplayer.edit_address_field_active(),
        tr(lang, "host:port", "ホスト:ポート"),
    );
    if let Some(status) = &ctx.state.multiplayer.status {
        ctx.hud_ctext(cx, addr_field_y + 22, 1, pal::WARNING, status, 56);
    }
    ctx.tr_button_unchecked(
        WidgetId::MultiplayerEditSave,
        lr(x0, btn1_y, fw, 20),
        "Done",
        "完了",
    );
    ctx.tr_button_unchecked(
        WidgetId::MultiplayerEditCancel,
        lr(x0, (btn1_y + 24).min((ctx.h - 22).max(btn1_y)), fw, 20),
        "Cancel",
        "キャンセル",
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
        2,
        pal::TEXT,
        tr(lang, "Play with Friends", "フレンドと遊ぶ"),
    );

    // Footer strip (status line + Back): content widgets that would
    // reach it are dropped instead of painting under the chrome.
    ctx.band_top = ctx.h - 40;

    let wide = ctx.w >= 620;
    let (lx, col_w) = if wide {
        (8, ((ctx.w - 24) / 2).max(40))
    } else {
        (cx - (ctx.w - 8).max(40) / 2, (ctx.w - 8).max(40))
    };
    let rx = lx + col_w + 8;
    let f = &ctx.state.friends;

    // --- "Your Friend ID" row (left column top) -----------------------
    ctx.section(lx + 2, 28, tr(lang, "Your Friend ID", "あなたのフレンドID"));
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
        ctx.section(add_x + 2, 28, tr(lang, "Add Friend", "フレンド追加"));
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
        ctx.section(
            share_x + 2,
            share_top,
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
        ctx.section(inv_x + 2, inv_top, tr(lang, "Invite Codes", "招待コード"));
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
    ctx.section(lx + 2, list_top, tr(lang, "Friends", "フレンド"));
    let panel_top = list_top + 10;
    let panel_h = (list_bottom - panel_top).max(0);
    ctx.panel(lx, panel_top, col_w, panel_h);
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
    let (list, hits) = ctx.state.mod_manager.render(ctx.pw, ctx.ph);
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
