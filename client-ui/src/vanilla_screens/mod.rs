// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Modular Vanilla 1.21.1 screen implementations built from shared primitives:
//! - [`gameplay`] — `GameModeSwitcherScreen`, `SpectatorGui`, `ShareToLanScreen`,
//!   `MinecartCommandBlockEditScreen`, typed toasts (`AdvancementToast`, `RecipeToast`,
//!   `TutorialToast`), and options subscreens (`MouseSettingsScreen`, `FontOptionsScreen`).
//! - [`world_subscreens`] — `CreateFlatWorldScreen`, `PresetFlatWorldScreen`,
//!   `CreateBuffetWorldScreen`, `EditGameRulesScreen`, `ExperimentsScreen`.
//! - [`dialogs`] — unified declarative dialog/progress/warning/online engine covering all
//!   28 remaining Vanilla 1.21.1 status, alert, confirm, warning, social, and reporting screens.

pub mod dialogs;
pub mod gameplay;
pub mod world_subscreens;

use crate::draw::{UiColor, UiCommand, UiDrawList, UiRect, UiRenderLayer};
use crate::vanilla_components::debug_charts::{DebugChartKind, DebugChartRenderer};
use crate::vanilla_components::tabs::{GridLayoutTab, TabNavigationBar};
use crate::vanilla_components::{
    render_compact_widget, CompactWidgetKind, LoadingDotsWidget, MultiLineTextWidget,
    MultilineTextField, StringWidget,
};

/// Vanilla `HeaderAndFooterLayout.DEFAULT_HEADER_AND_FOOTER_HEIGHT = 33`.
pub const HEADER_AND_FOOTER_HEIGHT: i32 = 33;

/// Vanilla `Screen.renderTransparentBackground`:
/// `fillGradient(0, 0, w, h, -1072689136, -804253680)` (`0xC0101010` -> `0xD0101010`).
pub fn render_transparent_background(w: u32, h: u32, list: &mut UiDrawList) {
    list.fill_gradient_layer(
        UiRect::new(0, 0, w, h),
        UiColor::rgba(0x10, 0x10, 0x10, 0xC0),
        UiColor::rgba(0x10, 0x10, 0x10, 0xD0),
        UiRenderLayer::default(),
    );
}

/// Vanilla `HeaderAndFooterLayout` single centered 200×20 footer button rect.
/// `AbstractLayout$AbstractChildWrapper.setY` computes `Math.round(0.5f * (33 - 20)) = 7`,
/// placing the button at `h - 33 + 7 = h - 26`.
#[inline]
pub fn header_footer_single_btn(w: u32, h: u32) -> UiRect {
    UiRect::new(w as i32 / 2 - 100, h as i32 - 26, 200, 20)
}

/// Vanilla `HeaderAndFooterLayout` horizontal 2-button footer (150px each, 8px spacing).
#[inline]
pub fn header_footer_two_btns(w: u32, h: u32) -> (UiRect, UiRect) {
    let y = h as i32 - 26;
    (
        UiRect::new(w as i32 / 2 - 154, y, 150, 20),
        UiRect::new(w as i32 / 2 + 4, y, 150, 20),
    )
}

/// Projects a logical-pixel `UiDrawList` into physical pixels at `scale` and appends it to `dst`.
pub fn append_scaled_logical_draw_list(logical: &UiDrawList, scale: u32, dst: &mut UiDrawList) {
    let s = scale.max(1);
    let si = s as i32;
    let scale_rect = |r: UiRect| UiRect::new(r.x * si, r.y * si, r.w * s, r.h * s);
    for (ci, cmd) in logical.commands.iter().enumerate() {
        let clip = logical.command_clip(ci).map(scale_rect);
        let mapped = match cmd {
            UiCommand::FillRect { rect, color } => UiCommand::FillRect { rect: scale_rect(*rect), color: *color },
            UiCommand::FillGradient { rect, top, bottom, layer } => UiCommand::FillGradient {
                rect: scale_rect(*rect),
                top: *top,
                bottom: *bottom,
                layer: *layer,
            },
            UiCommand::BorderRect { rect, color, thickness } => UiCommand::BorderRect {
                rect: scale_rect(*rect),
                color: *color,
                thickness: (*thickness).max(1) * s,
            },
            UiCommand::Text { x, y, scale: ts, color, text, shadow } => UiCommand::Text {
                x: *x * si,
                y: *y * si,
                scale: (*ts).max(1) * s,
                color: *color,
                text: text.clone(),
                shadow: *shadow,
            },
            UiCommand::Sprite { rect, sprite, scale: ss } => UiCommand::Sprite {
                rect: scale_rect(*rect),
                sprite: *sprite,
                scale: *ss * s,
            },
            UiCommand::ItemIcon { rect, item_id } => UiCommand::ItemIcon {
                rect: scale_rect(*rect),
                item_id: item_id.clone(),
            },
            UiCommand::ProgressBar { rect, fraction, fill, back, border } => UiCommand::ProgressBar {
                rect: scale_rect(*rect),
                fraction: *fraction,
                fill: *fill,
                back: *back,
                border: *border,
            },
        };
        dst.push_with_clip(mapped, clip);
    }
}

/// Unified renderer for any Vanilla 1.21.1 screen or widget probe key.
/// Returns `Some(widgets)` if handled, or `None` for legacy/container screens.
pub fn render_vanilla_surface(
    key: &str,
    w: u32,
    h: u32,
    tick: u64,
    list: &mut UiDrawList,
) -> Option<Vec<(String, UiRect)>> {
    if let Some(res) = gameplay::render_gameplay_surface(key, w, h, list) {
        return Some(res);
    }
    if let Some(res) = world_subscreens::render_world_subscreen(key, w, h, list) {
        return Some(res);
    }
    if let Some(res) = dialogs::render_dialog_screen(key, w, h, tick, list) {
        return Some(res);
    }
    render_widget_surface(key, w, h, tick, list)
}

/// Renders standalone Vanilla 1.21.1 widget primitives (charts, tabs, text, buttons).
fn render_widget_surface(
    key: &str,
    w: u32,
    h: u32,
    tick: u64,
    list: &mut UiDrawList,
) -> Option<Vec<(String, UiRect)>> {
    let chart = match key {
        "chart_fps" => Some(DebugChartKind::Fps),
        "chart_tps" => Some(DebugChartKind::Tps),
        "chart_ping" => Some(DebugChartKind::Ping),
        "chart_bandwidth" => Some(DebugChartKind::Bandwidth),
        _ => None,
    };
    if let Some(kind) = chart {
        let cw = DebugChartRenderer::chart_width(w / 2);
        let cx = if matches!(kind, DebugChartKind::Fps | DebugChartKind::Ping) {
            0
        } else {
            w as i32 - cw as i32
        };
        let r = DebugChartRenderer::new(kind, vec![16.0, 28.0, 42.0]).render(cx, cw, h, list);
        return Some(vec![("debug_chart".into(), r)]);
    }

    match key {
        "widget_tab_navigation" => {
            let nav = TabNavigationBar::new(
                w,
                h,
                vec![
                    GridLayoutTab::new("game", "Game"),
                    GridLayoutTab::new("world", "World"),
                    GridLayoutTab::new("more", "More"),
                ],
            );
            Some(nav.render(list))
        }
        "widget_string" => {
            let sw = StringWidget::new(w as i32 / 2 - 80, h as i32 / 2 - 4, 160, "Vanilla Label");
            sw.render(list);
            Some(vec![("string_widget".into(), sw.rect)])
        }
        "widget_multiline_text" => {
            let mw = MultiLineTextWidget::new(w as i32 / 2 - 100, 40, 200, "Line one wrapped text", true);
            mw.render(list);
            Some(vec![("multiline_text".into(), mw.rect)])
        }
        "widget_fitting_multiline" => {
            let fw = MultiLineTextWidget::fitting(w as i32 / 2 - 100, 40, 200, 60, "Scrollable multi-line text", 0);
            fw.render(list);
            Some(vec![("fitting_multiline".into(), fw.rect)])
        }
        "widget_focusable_text" => {
            let fw = MultiLineTextWidget::focusable(w as i32 / 2 - 100, 40, 200, "Focusable notice", true);
            fw.render(list);
            Some(vec![("focusable_text".into(), fw.rect)])
        }
        "widget_loading_dots" => {
            let ld = LoadingDotsWidget::new(w as i32 / 2, h as i32 / 2, "Load");
            ld.render(tick, list);
            Some(vec![("loading_dots".into(), ld.rect)])
        }
        "widget_multiline_field" => {
            let rect = UiRect::new(w as i32 / 2 - 100, 40, 200, 60);
            MultilineTextField::new(192, "Hello\nWorld").render(rect, list);
            Some(vec![("multiline_field".into(), rect)])
        }
        "widget_image_button" => {
            let r = UiRect::new(w as i32 / 2 - 10, h as i32 / 2 - 10, 20, 20);
            render_compact_widget(CompactWidgetKind::ImageButton, r, "", list);
            Some(vec![("image_button".into(), r)])
        }
        "widget_image" => {
            let r = UiRect::new(w as i32 / 2 - 32, h as i32 / 2 - 32, 64, 64);
            render_compact_widget(CompactWidgetKind::ImageWidget, r, "", list);
            Some(vec![("image_widget".into(), r)])
        }
        "widget_sprite_icon_button" => {
            let r = UiRect::new(w as i32 / 2 - 10, h as i32 / 2 - 10, 20, 20);
            render_compact_widget(CompactWidgetKind::SpriteIconButton, r, "", list);
            Some(vec![("sprite_icon_button".into(), r)])
        }
        "widget_lock_icon_button" => {
            let r = UiRect::new(w as i32 / 2 - 10, h as i32 / 2 - 10, 20, 20);
            render_compact_widget(CompactWidgetKind::LockIconButton { locked: false }, r, "", list);
            Some(vec![("lock_icon_button".into(), r)])
        }
        "widget_plain_text_button" => {
            let r = UiRect::new(w as i32 / 2 - 60, h as i32 / 2 - 5, 120, 10);
            render_compact_widget(CompactWidgetKind::PlainTextButton { hovered: true }, r, "Copyright Mojang AB.", list);
            Some(vec![("plain_text_button".into(), r)])
        }
        "widget_state_switching_button" => {
            let r = UiRect::new(w as i32 / 2 - 13, h as i32 / 2 - 8, 26, 16);
            render_compact_widget(CompactWidgetKind::StateSwitchingButton { triggered: true }, r, "", list);
            Some(vec![("state_switching_button".into(), r)])
        }
        "widget_player_skin" => {
            let r = UiRect::new(w as i32 / 2 - 30, h as i32 / 2 - 42, 60, 84);
            render_compact_widget(CompactWidgetKind::PlayerSkinWidget, r, "", list);
            Some(vec![("player_skin_widget".into(), r)])
        }
        _ => None,
    }
}
