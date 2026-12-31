// SPDX-License-Identifier: LGPL-3.0-or-later
//! Warm persistent Megu GUI Differential Probe (`megu_gui_probe`).
//!
//! Pure `std` (zero external dependencies) NDJSON daemon that drives Megu's
//! REAL production `ContainerScreenState`, `UiDrawList`, `UiState`, and
//! `ResolvedGlyphTable` (`glyph_cache` / `font_cjk`) and emits
//! `CanonicalGuiTrace` (`megu-gui-parity-trace/1`) matching the Warm Vanilla
//! 1.21.1 JVM Oracle schema.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};

use megu_client_ui::container_screen::{
    ClickWindowAction, ContainerScreenState, MenuScreenKind, MenuScreenSchema, RecipeBookKind,
    RecipeBookUiState, SlotDef, SlotKind, UiItemStack, WorkstationAction, ALL_VANILLA_MENUS,
    MOUNT_MENU_ID_BASE, mount_schema,
};
use megu_client_ui::draw::{
    clear_font_atlas, clear_text_metrics, encode_png_rgba, rasterize_draw_list, UiColor,
    UiCommand, UiDrawList, UiRect, UiRenderLayer,
};
use megu_client_ui::font_cjk::{clear_external_font, install_external_font, GlyphAtlas};
use megu_client_ui::glyph_cache::probe_glyph_resolution;
use megu_client_ui::creative_screen::CreativeInventoryState;
use megu_client_ui::death_screen::DeathScreenState;
use megu_client_ui::gameplay_screens::{
    BedSleepOverlay, BookEditorButton, BookEditorState, EndCreditsState,
};
use megu_client_ui::layout::{
    layout_debug_overlay, layout_screen, layout_subtitle_hud, layout_toast_stack,
};
use megu_client_ui::qol_helpers::ToastKind;
use megu_client_ui::sign_and_chat::SignEditorState;
use megu_client_ui::state::{
    KeyBindsView, MultiplayerSubView, Screen, SettingsLayoutMode, SettingsTab, SingleplayerSubView,
    UiAction, UiCursorShape, UiInputEvent, UiKey, UiLang, UiState, WidgetId,
};
use megu_client_ui::subtitle_hud::{SubtitleArrow, SubtitleHudState};

// Same window-0 player inventory schema production `client-gpu` constructs.
const PLAYER_INVENTORY_MENU_ID: u32 = u32::MAX;
static PLAYER_INVENTORY_SLOTS: [SlotDef; 10] = [
    SlotDef::new(0, 154, 28, SlotKind::Output),
    SlotDef::new(1, 98, 18, SlotKind::Input),
    SlotDef::new(2, 116, 18, SlotKind::Input),
    SlotDef::new(3, 98, 36, SlotKind::Input),
    SlotDef::new(4, 116, 36, SlotKind::Input),
    SlotDef::new(5, 8, 8, SlotKind::Armor),
    SlotDef::new(6, 8, 26, SlotKind::Armor),
    SlotDef::new(7, 8, 44, SlotKind::Armor),
    SlotDef::new(8, 8, 62, SlotKind::Armor),
    SlotDef::new(45, 77, 62, SlotKind::Offhand),
];

static PLAYER_INVENTORY_SCHEMA: MenuScreenSchema = MenuScreenSchema {
    menu_id: PLAYER_INVENTORY_MENU_ID,
    name: "minecraft:inventory",
    screen: MenuScreenKind::Inventory,
    panel_w: 176.0,
    panel_h: 166.0,
    container_slots: &PLAYER_INVENTORY_SLOTS,
    has_player_inventory: true,
    inventory_start: 9,
    slot_count: 46,
    inventory_origin_x: 8,
    inventory_origin_y: 84,
    buttons: &[],
    property_bars: &[],
    recipe_book: Some(RecipeBookKind::Crafting),
};

// ---------------------------------------------------------------------------
// Minimal dependency-free JSON parser & serializer
// ---------------------------------------------------------------------------
#[derive(Clone, Debug)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    fn as_obj(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Obj(m) => Some(m),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Num(n) => Some(*n as i64),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn get(&self, k: &str) -> Option<&Json> {
        self.as_obj()?.get(k)
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self { b: s.as_bytes(), i: 0 }
    }
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn parse(&mut self) -> Result<Json, String> {
        self.ws();
        if self.i >= self.b.len() {
            return Err("unexpected eof".into());
        }
        match self.b[self.i] {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => self.parse_str().map(Json::Str),
            b't' => {
                self.expect(b"true")?;
                Ok(Json::Bool(true))
            }
            b'f' => {
                self.expect(b"false")?;
                Ok(Json::Bool(false))
            }
            b'n' => {
                self.expect(b"null")?;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            c => Err(format!("unexpected byte {}", c as char)),
        }
    }
    fn expect(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.b[self.i..].starts_with(lit) {
            self.i += lit.len();
            Ok(())
        } else {
            Err(format!("expected {}", String::from_utf8_lossy(lit)))
        }
    }
    fn parse_str(&mut self) -> Result<String, String> {
        self.i += 1; // opening '"'
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'"' {
                self.i += 1;
                return Ok(out);
            }
            if c == b'\\' {
                self.i += 1;
                if self.i >= self.b.len() {
                    return Err("unterminated escape".into());
                }
                match self.b[self.i] {
                    b'"' => {
                        out.push('"');
                        self.i += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        self.i += 1;
                    }
                    b'/' => {
                        out.push('/');
                        self.i += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        self.i += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        self.i += 1;
                    }
                    b't' => {
                        out.push('\t');
                        self.i += 1;
                    }
                    b'u' => {
                        self.i += 1;
                        if self.i + 4 > self.b.len() {
                            return Err("short \\u escape".into());
                        }
                        let hex = std::str::from_utf8(&self.b[self.i..self.i + 4])
                            .map_err(|e| e.to_string())?;
                        let code = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                        self.i += 4;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    other => {
                        out.push(other as char);
                        self.i += 1;
                    }
                }
            } else {
                let s = std::str::from_utf8(&self.b[self.i..]).map_err(|e| e.to_string())?;
                let ch = s.chars().next().ok_or_else(|| "utf8 eof".to_string())?;
                out.push(ch);
                self.i += ch.len_utf8();
            }
        }
        Err("unterminated string".into())
    }
    fn parse_num(&mut self) -> Result<Json, String> {
        let start = self.i;
        if self.b[self.i] == b'-' {
            self.i += 1;
        }
        while self.i < self.b.len()
            && matches!(self.b[self.i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|e| e.to_string())?;
        let n: f64 = s.parse().map_err(|_| format!("bad num {s}"))?;
        Ok(Json::Num(n))
    }
    fn parse_arr(&mut self) -> Result<Json, String> {
        self.i += 1;
        let mut out = Vec::new();
        self.ws();
        if self.i < self.b.len() && self.b[self.i] == b']' {
            self.i += 1;
            return Ok(Json::Arr(out));
        }
        loop {
            out.push(self.parse()?);
            self.ws();
            if self.i < self.b.len() && self.b[self.i] == b',' {
                self.i += 1;
                continue;
            }
            if self.i < self.b.len() && self.b[self.i] == b']' {
                self.i += 1;
                return Ok(Json::Arr(out));
            }
            return Err("expected ',' or ']'".into());
        }
    }
    fn parse_obj(&mut self) -> Result<Json, String> {
        self.i += 1;
        let mut map = BTreeMap::new();
        self.ws();
        if self.i < self.b.len() && self.b[self.i] == b'}' {
            self.i += 1;
            return Ok(Json::Obj(map));
        }
        loop {
            self.ws();
            if self.i >= self.b.len() || self.b[self.i] != b'"' {
                return Err("expected string key".into());
            }
            let k = self.parse_str()?;
            self.ws();
            if self.i >= self.b.len() || self.b[self.i] != b':' {
                return Err("expected ':'".into());
            }
            self.i += 1;
            let v = self.parse()?;
            map.insert(k, v);
            self.ws();
            if self.i < self.b.len() && self.b[self.i] == b',' {
                self.i += 1;
                continue;
            }
            if self.i < self.b.len() && self.b[self.i] == b'}' {
                self.i += 1;
                return Ok(Json::Obj(map));
            }
            return Err("expected ',' or '}'".into());
        }
    }
}

fn j_escape(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn j_rect(r: UiRect, out: &mut String) {
    out.push_str(&format!(
        "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}",
        r.x, r.y, r.w, r.h
    ));
}

fn j_color(c: UiColor, out: &mut String) {
    out.push_str(&format!(
        "{{\"r\":{},\"g\":{},\"b\":{},\"a\":{}}}",
        c.r, c.g, c.b, c.a
    ));
}

fn item_numeric_id(namespaced: &str) -> u32 {
    // Deterministic stable non-zero numeric id per item string for Megu's UiItemStack.
    let mut h: u32 = 2166136261;
    for b in namespaced.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(16777619);
    }
    h.max(1)
}

fn make_stack(id: &str, count: u8, display_name: Option<&str>, max_stack: Option<u8>) -> UiItemStack {
    if id.is_empty() || count == 0 {
        return UiItemStack::empty();
    }
    let norm = if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    };
    let mut s = UiItemStack::new(item_numeric_id(&norm), count).with_namespaced_id(norm.clone());
    if let Some(ms) = max_stack {
        s.max_stack = ms.max(1);
    }
    if let Some(name) = display_name {
        s = s.with_name(name);
    } else {
        s = s.with_name(norm);
    }
    s
}

fn click_mode_from_str(s: &str) -> u8 {
    match s {
        "PICKUP" => 0,
        "QUICK_MOVE" => 1,
        "SWAP" => 2,
        "CLONE" => 3,
        "THROW" => 4,
        "QUICK_CRAFT" => 5,
        "PICKUP_ALL" => 6,
        _ => 0,
    }
}

fn click_mode_to_str(m: u8) -> &'static str {
    match m {
        0 => "PICKUP",
        1 => "QUICK_MOVE",
        2 => "SWAP",
        3 => "CLONE",
        4 => "THROW",
        5 => "QUICK_CRAFT",
        6 => "PICKUP_ALL",
        _ => "PICKUP",
    }
}

fn stack_namespaced_id(stack: &UiItemStack) -> String {
    if stack.is_empty() {
        return String::new();
    }
    if stack.namespaced_id.is_empty() {
        format!("id:{}", stack.item_id)
    } else {
        stack.namespaced_id.clone()
    }
}

fn classify_op_role(
    cmd: &UiCommand,
    hovered_slot_inner: Option<UiRect>,
    drag_slot_inners: &[UiRect],
    all_slot_rects: &[UiRect],
    panel_rect: UiRect,
) -> &'static str {
    match cmd {
        UiCommand::FillGradient { rect, layer, .. } => {
            if *layer == UiRenderLayer::GuiOverlay {
                return if hovered_slot_inner.is_some() {
                    "slot_highlight"
                } else {
                    "gui_overlay"
                };
            }
            if *layer == UiRenderLayer::GuiTextHighlight {
                return "edit_box_selection";
            }
            if *rect == panel_rect || (rect.x == 0 && rect.y == 0 && rect.w >= panel_rect.w && rect.h >= panel_rect.h) {
                return "screen_backdrop";
            }
            if rect.w == 1 && rect.h >= 4 {
                return "tooltip_bg";
            }
            if let Some(hi) = hovered_slot_inner {
                if *rect == hi {
                    return "slot_highlight";
                }
            }
            "fill_gradient"
        }
        UiCommand::FillRect { rect, color } => {
            if drag_slot_inners.iter().any(|r| r == rect) && color.a < 255 {
                return "drag_ghost_fill";
            }
            if let Some(hi) = hovered_slot_inner {
                if *rect == hi && color.a < 255 {
                    return "slot_highlight";
                }
            }
            if rect.x == 0 && rect.y == 0 && rect.w > panel_rect.w {
                return "scrim";
            }
            if *rect == panel_rect {
                return "panel_bg";
            }
            if all_slot_rects.iter().any(|r| r == rect) {
                return "slot_well";
            }
            // Exact Vanilla TooltipRenderUtil colors: background 0xF0100010, top border 0x505000FF, bottom border 0x5028007F
            if (color.r == 16 && color.g == 0 && color.b == 16 && color.a == 240)
                || (color.r == 80 && color.g == 0 && color.b == 255 && color.a == 80)
                || (color.r == 40 && color.g == 0 && color.b == 127 && color.a == 80)
            {
                return "tooltip_bg";
            }
            "fill"
        }
        UiCommand::BorderRect { rect, .. } => {
            if let Some(hi) = hovered_slot_inner {
                if *rect == hi {
                    return "slot_highlight";
                }
            }
            if drag_slot_inners.iter().any(|r| r == rect) {
                return "drag_ghost_fill";
            }
            if all_slot_rects.iter().any(|r| r == rect) {
                return "slot_well_border";
            }
            if *rect == panel_rect {
                return "panel_border";
            }
            "border"
        }
        UiCommand::ItemIcon { rect, .. } => {
            if all_slot_rects.iter().any(|r| {
                rect.x >= r.x && rect.x <= r.x + 2 && rect.y >= r.y && rect.y <= r.y + 2
            }) {
                "slot_item"
            } else {
                "carried_item"
            }
        }
        UiCommand::Text { x, y, text, .. } => {
            if *x >= panel_rect.x + 80
                && *y >= panel_rect.y
                && *y <= panel_rect.y + 18
                && !text.chars().all(|c| c.is_ascii_digit())
            {
                "inventory_title"
            } else if text.chars().all(|c| c.is_ascii_digit()) {
                "slot_count"
            } else {
                "label_or_tooltip"
            }
        }
        UiCommand::Sprite { .. } => "sprite",
        UiCommand::ProgressBar { .. } => "progress_bar",
    }
}

fn emit_draw_ops(
    draw_list: &UiDrawList,
    hovered_slot_inner: Option<UiRect>,
    drag_slot_inners: &[UiRect],
    all_slot_rects: &[UiRect],
    panel_rect: UiRect,
    is_text_probe: bool,
    out: &mut String,
) {
    out.push('[');
    for (idx, cmd) in draw_list.commands.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let clip = draw_list.command_clip(idx);
        let role = if is_text_probe {
            "probe_label"
        } else {
            classify_op_role(
                cmd,
                hovered_slot_inner,
                drag_slot_inners,
                all_slot_rects,
                panel_rect,
            )
        };
        out.push_str(&format!("{{\"order\":{idx},\"role\":"));
        j_escape(role, out);
        match cmd {
            UiCommand::FillGradient { rect, top, bottom, layer } => {
                let is_grad = top != bottom;
                let (layer_s, blend_s, depth_s) = match layer {
                    UiRenderLayer::Gui => ("gui", "src_over", true),
                    UiRenderLayer::GuiOverlay => ("gui_overlay", "gui_overlay_no_depth", false),
                    UiRenderLayer::GuiTextHighlight => ("gui_text_highlight", "invert_highlight", false),
                };
                out.push_str(if is_grad { ",\"kind\":\"FillGradient\",\"rect\":" } else { ",\"kind\":\"FillRect\",\"rect\":" });
                j_rect(*rect, out);
                out.push_str(&format!(",\"z\":0.0,\"layer\":\"{layer_s}\",\"blend\":\"{blend_s}\",\"depth_test\":{depth_s},\"clip\":"));
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":");
                j_color(*top, out);
                if is_grad {
                    out.push_str(",\"color_bottom\":");
                    j_color(*bottom, out);
                } else {
                    out.push_str(",\"color_bottom\":null");
                }
                out.push_str(",\"thickness\":null,\"sprite_id\":null,\"texture_id\":null,\"text\":null,\"drop_shadow\":null,\"glyphs\":[],\"item_id\":null,\"item_count\":null}");
            }
            UiCommand::FillRect { rect, color } => {
                out.push_str(",\"kind\":\"FillRect\",\"rect\":");
                j_rect(*rect, out);
                out.push_str(",\"z\":0.0,\"layer\":\"gui\",\"blend\":\"src_over\",\"depth_test\":true,\"clip\":");
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":");
                j_color(*color, out);
                out.push_str(",\"color_bottom\":null,\"thickness\":null,\"sprite_id\":null,\"texture_id\":null,\"text\":null,\"drop_shadow\":null,\"glyphs\":[],\"item_id\":null,\"item_count\":null}");
            }
            UiCommand::BorderRect {
                rect,
                color,
                thickness,
            } => {
                out.push_str(",\"kind\":\"BorderRect\",\"rect\":");
                j_rect(*rect, out);
                out.push_str(",\"z\":0.0,\"layer\":\"gui\",\"blend\":\"src_over\",\"depth_test\":true,\"clip\":");
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":");
                j_color(*color, out);
                out.push_str(&format!(
                    ",\"color_bottom\":null,\"thickness\":{thickness},\"sprite_id\":null,\"texture_id\":null,\"text\":null,\"drop_shadow\":null,\"glyphs\":[],\"item_id\":null,\"item_count\":null}}"
                ));
            }
            UiCommand::Text {
                x,
                y,
                scale: _,
                color,
                text,
                shadow,
            } => {
                let mut total_w: u32 = 0;
                let mut glyphs_json = String::from("[");
                for (gi, ch) in text.chars().enumerate() {
                    if gi > 0 {
                        glyphs_json.push(',');
                    }
                    let (src, adv, missing) = probe_glyph_resolution(ch);
                    total_w += adv;
                    glyphs_json.push_str("{\"ch\":");
                    let mut tmp = [0u8; 4];
                    j_escape(ch.encode_utf8(&mut tmp), &mut glyphs_json);
                    glyphs_json.push_str(&format!(
                        ",\"codepoint\":{},\"advance\":{}.0,\"source\":",
                        ch as u32, adv
                    ));
                    j_escape(src, &mut glyphs_json);
                    glyphs_json.push_str(&format!(",\"missing\":{missing}}}"));
                }
                glyphs_json.push(']');
                let rect = UiRect::new(*x, *y, total_w, 9);
                out.push_str(",\"kind\":\"TextRun\",\"rect\":");
                j_rect(rect, out);
                out.push_str(",\"z\":0.0,\"layer\":\"gui\",\"blend\":\"src_over\",\"depth_test\":true,\"clip\":");
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":");
                j_color(*color, out);
                out.push_str(",\"color_bottom\":null,\"thickness\":null,\"sprite_id\":null,\"texture_id\":null,\"text\":");
                j_escape(text, out);
                out.push_str(&format!(
                    ",\"drop_shadow\":{shadow},\"glyphs\":{glyphs_json},\"item_id\":null,\"item_count\":null}}"
                ));
            }
            UiCommand::ItemIcon { rect, item_id } => {
                out.push_str(",\"kind\":\"ItemStack\",\"rect\":");
                j_rect(*rect, out);
                out.push_str(",\"z\":0.0,\"layer\":\"gui\",\"blend\":\"src_over\",\"depth_test\":true,\"clip\":");
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":null,\"color_bottom\":null,\"thickness\":null,\"sprite_id\":null,\"texture_id\":null,\"text\":null,\"drop_shadow\":null,\"glyphs\":[],\"item_id\":");
                j_escape(item_id, out);
                out.push_str(",\"item_count\":null}");
            }
            UiCommand::Sprite { rect, sprite, .. } => {
                out.push_str(",\"kind\":\"BlitSprite\",\"rect\":");
                j_rect(*rect, out);
                out.push_str(",\"z\":0.0,\"layer\":\"gui\",\"blend\":\"src_over\",\"depth_test\":true,\"clip\":");
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":null,\"color_bottom\":null,\"thickness\":null,\"sprite_id\":");
                j_escape(&format!("{sprite:?}"), out);
                out.push_str(",\"texture_id\":null,\"text\":null,\"drop_shadow\":null,\"glyphs\":[],\"item_id\":null,\"item_count\":null}");
            }
            UiCommand::ProgressBar { rect, fill, .. } => {
                out.push_str(",\"kind\":\"FillRect\",\"rect\":");
                j_rect(*rect, out);
                out.push_str(",\"z\":0.0,\"layer\":\"gui\",\"blend\":\"src_over\",\"depth_test\":true,\"clip\":");
                match clip {
                    Some(c) => j_rect(c, out),
                    None => out.push_str("null"),
                }
                out.push_str(",\"color\":");
                j_color(*fill, out);
                out.push_str(",\"color_bottom\":null,\"thickness\":null,\"sprite_id\":null,\"texture_id\":null,\"text\":null,\"drop_shadow\":null,\"glyphs\":[],\"item_id\":null,\"item_count\":null}");
            }
        }
    }
    out.push(']');
}

fn configure_font_mode(vanilla_jar_loaded: bool, unifont_hex_path: Option<&str>) {
    clear_font_atlas();
    clear_text_metrics();
    clear_external_font();
    if vanilla_jar_loaded {
        if let Some(p) = unifont_hex_path {
            if let Ok(text) = std::fs::read_to_string(p) {
                if let Ok(atlas) = GlyphAtlas::load_unifont_hex(&text) {
                    install_external_font(atlas);
                }
            }
        }
    }
}

fn handle_request(req: &Json) -> Result<String, String> {
    let case_id = req
        .get("case_id")
        .and_then(Json::as_str)
        .unwrap_or("unnamed");
    let env = req.get("env").ok_or("missing env")?;
    let fb_w = env.get("width").and_then(Json::as_i64).unwrap_or(854) as u32;
    let fb_h = env.get("height").and_then(Json::as_i64).unwrap_or(480) as u32;
    let gui_scale_opt = env.get("gui_scale").and_then(Json::as_i64).unwrap_or(2) as u8;
    let locale = env.get("locale").and_then(Json::as_str).unwrap_or("en_us");
    let vanilla_jar_loaded = env
        .get("vanilla_jar_loaded")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    let unifont_hex_path = env.get("unifont_hex_path").and_then(Json::as_str);

    configure_font_mode(vanilla_jar_loaded, unifont_hex_path);

    let force_unicode = env
        .get("force_unicode")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    let mut ui_state = UiState::new();
    ui_state.settings.gui_scale = gui_scale_opt;
    ui_state.ui_scale = gui_scale_opt;
    ui_state.settings.vanilla.force_unicode_font = force_unicode;
    let scale = megu_core::ui_contract::compute_gui_scale_for_unicode(
        fb_w,
        fb_h,
        u32::from(ui_state.ui_scale),
        force_unicode,
    )
    .max(1);
    let gui_w = fb_w.div_ceil(scale);
    let gui_h = fb_h.div_ceil(scale);

    let init = req.get("initial_state").ok_or("missing initial_state")?;
    let screen_kind = init
        .get("screen")
        .and_then(Json::as_str)
        .unwrap_or("inventory");
    if screen_kind.starts_with("vanilla:") {
        return handle_vanilla_surface_screen(
            case_id,
            fb_w,
            fb_h,
            gui_scale_opt,
            scale,
            gui_w,
            gui_h,
            locale,
            vanilla_jar_loaded,
            screen_kind,
            req,
        );
    }
    if matches!(
        screen_kind,
        "title"
            | "pause"
            | "death"
            | "options"
            | "edit_box"
            | "select_world"
            | "create_world"
            | "multiplayer"
            | "video_settings"
            | "sound_options"
            | "controls"
            | "key_binds"
            | "language"
            | "skin_customization"
            | "online_options"
            | "chat_options"
            | "accessibility_options"
            | "telemetry"
            | "resource_packs"
            | "advancements"
            | "stats"
            | "disconnected"
            | "command_block"
            | "structure_block"
            | "jigsaw_block"
            | "chat"
            | "in_bed"
            | "book_view"
            | "book_edit"
            | "sign_edit"
            | "creative"
            | "direct_join"
            | "edit_server"
            | "edit_world"
            | "confirm"
            | "win_credits"
            | "hud_boss_bar"
            | "hud_player_tab"
            | "hud_subtitles"
            | "hud_toasts"
            | "hud_debug_overlay"
    ) {
        return handle_non_container_screen(
            case_id,
            fb_w,
            fb_h,
            gui_scale_opt,
            force_unicode,
            scale,
            gui_w,
            gui_h,
            locale,
            vanilla_jar_loaded,
            screen_kind,
            init,
            req,
        );
    }
    let ui_lang = if locale == "ja_jp" {
        UiLang::Ja
    } else {
        UiLang::En
    };

    let title = if locale == "ja_jp" {
        "クラフト"
    } else {
        "Crafting"
    };
    let menu_key = init.get("menu").and_then(Json::as_str).unwrap_or("inventory");
    let schema: &'static MenuScreenSchema = if menu_key == "inventory" || menu_key == "minecraft:inventory" {
        &PLAYER_INVENTORY_SCHEMA
    } else if menu_key == "horse" || menu_key == "minecraft:horse" {
        mount_schema(MOUNT_MENU_ID_BASE).ok_or("missing Megu mount_schema(1000)")?
    } else {
        let norm = if menu_key.contains(':') {
            menu_key.to_string()
        } else {
            format!("minecraft:{menu_key}")
        };
        ALL_VANILLA_MENUS
            .iter()
            .find(|s| s.name == norm)
            .ok_or_else(|| format!("unknown Megu menu schema: {norm}"))?
    };
    let mut screen = ContainerScreenState::new(schema, 0, 0, title);
    screen.set_ui_language(ui_lang);
    if init.get("recipe_book_open").and_then(Json::as_bool) == Some(true) {
        let mut rb = RecipeBookUiState::new(RecipeBookKind::Crafting, ui_lang);
        rb.open = true;
        screen.set_recipe_book(rb);
    }

    if let Some(slot_map) = init.get("slots").and_then(Json::as_obj) {
        for (k, v) in slot_map {
            if let Ok(idx) = k.parse::<usize>() {
                let item = v.get("item").and_then(Json::as_str).unwrap_or("");
                let count = v.get("count").and_then(Json::as_i64).unwrap_or(0) as u8;
                let name = v.get("display_name").and_then(Json::as_str);
                let max_stack = v.get("max_stack").and_then(Json::as_i64).map(|x| x as u8);
                screen.set_slot(idx, make_stack(item, count, name, max_stack));
            }
        }
    }
    if let Some(c) = init.get("carried").and_then(Json::as_obj) {
        let item = c.get("item").and_then(Json::as_str).unwrap_or("");
        let count = c.get("count").and_then(Json::as_i64).unwrap_or(0) as u8;
        let name = c.get("display_name").and_then(Json::as_str);
        let max_stack = c.get("max_stack").and_then(Json::as_i64).map(|x| x as u8);
        screen.set_cursor(Some(make_stack(item, count, name, max_stack)));
    }

    let panel_rect = screen.panel_rect(gui_w as f32, gui_h as f32);
    let mut all_slot_rects = Vec::new();
    for idx in 0..screen.slot_count() {
        if let Some(r) = screen.slot_rect(idx as i16, panel_rect) {
            all_slot_rects.push(r);
        }
    }

    let mut drag_slots_active: Vec<i16> = Vec::new();
    let req_steps = req
        .get("steps")
        .and_then(Json::as_arr)
        .ok_or("missing steps")?;

    let mut out = String::with_capacity(4096);
    out.push_str("{\"schema\":\"megu-gui-parity-trace/1\",\"engine\":\"megu\",\"case_id\":");
    j_escape(case_id, &mut out);
    out.push_str(&format!(
        ",\"env\":{{\"width\":{fb_w},\"height\":{fb_h},\"gui_scale\":{gui_scale_opt},\"effective_scale\":{scale},\"gui_w\":{gui_w},\"gui_h\":{gui_h},\"left_pos\":{},\"top_pos\":{},\"locale\":",
        panel_rect.x, panel_rect.y
    ));
    j_escape(locale, &mut out);
    out.push_str(&format!(
        ",\"vanilla_jar_loaded\":{vanilla_jar_loaded}}},\"slot_layout\":["
    ));
    let mut first_sl = true;
    for idx in 0..screen.slot_count() {
        if let Some((ox, oy, _)) = screen.slot_origin(idx as i16) {
            if !first_sl {
                out.push(',');
            }
            first_sl = false;
            out.push_str(&format!("{{\"index\":{idx},\"x\":{ox},\"y\":{oy}}}"));
        }
    }
    out.push_str("],\"steps\":[");

    for (s_idx, step) in req_steps.iter().enumerate() {
        if s_idx > 0 {
            out.push(',');
        }
        let ev_type = step.get("type").and_then(Json::as_str).unwrap_or("noop");
        let mut packets: Vec<ClickWindowAction> = Vec::new();
        let mut extra_packets_json: Vec<String> = Vec::new();

        let resolve_xy = |obj: &Json, scr: &ContainerScreenState| -> (i32, i32) {
            if let Some(ref_slot) = obj.get("slot_offset_from").and_then(Json::as_i64) {
                let dx = obj.get("dx").and_then(Json::as_i64).unwrap_or(0) as i32;
                let dy = obj.get("dy").and_then(Json::as_i64).unwrap_or(0) as i32;
                if let Some((ox, oy, _)) = scr.slot_origin(ref_slot as i16) {
                    return (panel_rect.x + ox + dx, panel_rect.y + oy + dy);
                }
            }
            (
                obj.get("x").and_then(Json::as_i64).unwrap_or(-1000) as i32,
                obj.get("y").and_then(Json::as_i64).unwrap_or(-1000) as i32,
            )
        };

        match ev_type {
            "mouse_move" => {
                let (mx, my) = resolve_xy(step, &screen);
                screen.set_pointer(mx, my);
                screen.hovered_slot = screen
                    .slot_at(mx, my, gui_w as f32, gui_h as f32)
                    .map(|s| s as usize);
            }
            "mouse_click" => {
                let (mx, my) = resolve_xy(step, &screen);
                let button = step.get("button").and_then(Json::as_i64).unwrap_or(0) as i8;
                let click_type = step
                    .get("click_type")
                    .and_then(Json::as_str)
                    .unwrap_or("PICKUP");
                screen.set_pointer(mx, my);
                let hit = screen.slot_at(mx, my, gui_w as f32, gui_h as f32);
                screen.hovered_slot = hit.map(|s| s as usize);
                if let Some(slot_idx) = hit {
                    let mode = click_mode_from_str(click_type);
                    if let Some(act) = screen.click_mode(slot_idx, button, mode) {
                        packets.push(act);
                    }
                }
            }
            "drag_quick_craft" => {
                let button = step.get("button").and_then(Json::as_i64).unwrap_or(0) as i8;
                drag_slots_active.clear();
                if let Some(arr) = step.get("slots").and_then(Json::as_arr) {
                    for (i, el) in arr.iter().enumerate() {
                        if let Some(s) = el.as_i64() {
                            let si = s as i16;
                            drag_slots_active.push(si);
                            if i == 0 {
                                let _ = screen.drag_start(si, button);
                            }
                            let _ = screen.drag_over(si, button);
                        }
                    }
                }
                if let Some(hs) = step.get("hover_slot").and_then(Json::as_i64) {
                    if let Some((ox, oy, _)) = screen.slot_origin(hs as i16) {
                        let mx = panel_rect.x + ox + 8;
                        let my = panel_rect.y + oy + 8;
                        screen.set_pointer(mx, my);
                        screen.hovered_slot = screen
                            .slot_at(mx, my, gui_w as f32, gui_h as f32)
                            .map(|s| s as usize);
                    }
                }
            }
            "close_container" => {
                extra_packets_json.push("{\"kind\":\"ServerboundContainerClosePacket\",\"container_id\":0}".to_string());
            }
            "rename_item" => {
                let text = step.get("text").and_then(Json::as_str).unwrap_or("");
                if let Some(WorkstationAction::RenameItem(renamed)) = screen.set_rename_text(text) {
                    let mut pj = String::from("{\"kind\":\"ServerboundRenameItemPacket\",\"name\":");
                    j_escape(&renamed, &mut pj);
                    pj.push('}');
                    extra_packets_json.push(pj);
                }
            }
            "set_beacon" => {
                let primary = step.get("primary").and_then(Json::as_i64).map(|v| v as i32);
                let secondary = step.get("secondary").and_then(Json::as_i64).map(|v| v as i32);
                screen.beacon_primary = primary;
                screen.beacon_secondary = secondary;
                let p_str = primary.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string());
                let s_str = secondary.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string());
                extra_packets_json.push(format!(
                    "{{\"kind\":\"ServerboundSetBeaconPacket\",\"primary\":{p_str},\"secondary\":{s_str}}}"
                ));
            }
            _ => {}
        }

        let mut draw_list = UiDrawList::new();
        let is_text_probe = screen_kind == "text_probe" || ev_type == "render_text_probe";
        if is_text_probe {
            let texts_val = step.get("texts").or_else(|| init.get("texts"));
            let drop_shadow = step
                .get("drop_shadow")
                .and_then(Json::as_bool)
                .unwrap_or(true);
            let mut ty = 10;
            if let Some(arr) = texts_val.and_then(Json::as_arr) {
                for el in arr {
                    if let Some(s) = el.as_str() {
                        if drop_shadow {
                            draw_list.text_shadowed(10, ty, 1, UiColor::rgb(255, 255, 255), s);
                        } else {
                            draw_list.text(10, ty, 1, UiColor::rgb(255, 255, 255), s);
                        }
                        ty += 12;
                    }
                }
            }
        } else {
            screen.render(gui_w as f32, gui_h as f32, &mut draw_list);
        }

        if let Some(png_path) = step.get("capture_raster_png").and_then(Json::as_str) {
            let rgba = rasterize_draw_list(gui_w, gui_h, &draw_list);
            let png = encode_png_rgba(gui_w, gui_h, &rgba);
            if let Some(parent) = std::path::Path::new(png_path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(png_path, png);
        }

        let hovered_slot_inner = screen.hovered_slot.and_then(|idx| {
            screen
                .slot_rect(idx as i16, panel_rect)
                .map(|r| UiRect::new(r.x, r.y, 16, 16))
        });
        let drag_slot_inners: Vec<UiRect> = drag_slots_active
            .iter()
            .filter_map(|&si| {
                screen
                    .slot_rect(si, panel_rect)
                    .map(|r| UiRect::new(r.x, r.y, 16, 16))
            })
            .collect();

        out.push_str(&format!("{{\"step_index\":{s_idx},\"draw_ops\":"));
        emit_draw_ops(
            &draw_list,
            hovered_slot_inner,
            &drag_slot_inners,
            &all_slot_rects,
            panel_rect,
            is_text_probe,
            &mut out,
        );

        // Hit probes through REAL ContainerScreenState::slot_at
        out.push_str(",\"hit_probes\":[");
        if let Some(probes) = step.get("hit_probes").and_then(Json::as_arr) {
            for (pi, hp) in probes.iter().enumerate() {
                if pi > 0 {
                    out.push(',');
                }
                let (px, py) = resolve_xy(hp, &screen);
                let hit = screen.slot_at(px, py, gui_w as f32, gui_h as f32);
                out.push_str(&format!("{{\"x\":{px},\"y\":{py},\"target_kind\":"));
                if let Some(si) = hit {
                    out.push_str("\"slot\",\"target_id\":");
                    j_escape(&si.to_string(), &mut out);
                    out.push_str(",\"hit_rect\":");
                    if let Some(r) = screen.slot_hit_rect(si, panel_rect) {
                        j_rect(r, &mut out);
                    } else {
                        out.push_str("null");
                    }
                } else {
                    out.push_str("\"none\",\"target_id\":\"\",\"hit_rect\":null");
                }
                out.push('}');
            }
        }
        out.push_str("],\"focused_widget\":null,\"hovered_slot\":");
        match screen.hovered_slot {
            Some(hs) => out.push_str(&hs.to_string()),
            None => out.push_str("null"),
        }
        let (c_id, c_cnt) = match &screen.cursor {
            Some(s) if !s.is_empty() => (stack_namespaced_id(s), s.count),
            _ => (String::new(), 0),
        };
        out.push_str(",\"carried_item\":");
        j_escape(&c_id, &mut out);
        out.push_str(&format!(",\"carried_count\":{c_cnt},\"tooltip_lines\":["));
        if screen.cursor.is_none() {
            if let Some(hs) = screen.hovered_slot {
                if let Some(st) = screen.slot(hs) {
                    if !st.is_empty() {
                        let name = if st.display_name.is_empty() {
                            st.namespaced_id.as_str()
                        } else {
                            st.display_name.as_str()
                        };
                        j_escape(name, &mut out);
                    }
                }
            }
        }
        out.push_str("],\"quick_craft_slots\":[");
        for (di, s) in drag_slots_active.iter().enumerate() {
            if di > 0 {
                out.push(',');
            }
            out.push_str(&s.to_string());
        }
        out.push_str("],\"slots_snapshot\":{");
        let mut first_snap = true;
        for idx in 0..screen.slot_count() {
            if let Some(st) = screen.slot(idx) {
                if !st.is_empty() {
                    if !first_snap {
                        out.push(',');
                    }
                    first_snap = false;
                    out.push_str(&format!("\"{idx}\":{{\"item\":"));
                    j_escape(&stack_namespaced_id(st), &mut out);
                    out.push_str(&format!(",\"count\":{}}}", st.count));
                }
            }
        }
        out.push_str("},\"packets\":[");
        for (pi, pkt) in packets.iter().enumerate() {
            if pi > 0 {
                out.push(',');
            }
            let (pc_id, pc_cnt) = match &pkt.carried_item {
                Some(s) if !s.is_empty() => (stack_namespaced_id(s), s.count),
                _ => (String::new(), 0),
            };
            out.push_str(&format!(
                "{{\"kind\":\"ServerboundContainerClickPacket\",\"container_id\":{},\"state_id\":{},\"slot_num\":{},\"button_num\":{},\"click_type\":\"{}\",\"carried_item\":",
                pkt.window_id,
                pkt.state_id,
                pkt.slot,
                pkt.button,
                click_mode_to_str(pkt.mode)
            ));
            j_escape(&pc_id, &mut out);
            out.push_str(&format!(",\"carried_count\":{pc_cnt},\"changed_slots\":{{"));
            for (ci, ch) in pkt.changed_slots.iter().enumerate() {
                if ci > 0 {
                    out.push(',');
                }
                let (chid, chcnt) = if !ch.stack.is_empty() {
                    (stack_namespaced_id(&ch.stack), ch.stack.count)
                } else {
                    (String::new(), 0)
                };
                out.push_str(&format!("\"{}\":{{\"item\":", ch.slot));
                j_escape(&chid, &mut out);
                out.push_str(&format!(",\"count\":{chcnt}}}"));
            }
            out.push_str("}}");
        }
        for (ei, ep) in extra_packets_json.iter().enumerate() {
            if !packets.is_empty() || ei > 0 {
                out.push(',');
            }
            out.push_str(ep);
        }
        out.push_str("],\"side_effects\":{\"sounds\":[],\"cursor_shape\":\"default\",\"clipboard\":null,\"narration\":[]}}");
    }

    out.push_str("],\"provenance\":{\"engine\":\"megu-client-ui\"},\"error\":null}");
    Ok(out)
}

fn canonical_widget_id(id: WidgetId) -> String {
    match id {
        WidgetId::TitleSingleplayer => "singleplayer".into(),
        WidgetId::TitleMultiplayer => "multiplayer".into(),
        WidgetId::TitleLanguage => "language_btn".into(),
        WidgetId::TitleSettings => "options".into(),
        WidgetId::TitleQuit => "quit".into(),
        WidgetId::PauseBackToGame => "back_to_game".into(),
        WidgetId::PauseAdvancements => "advancements".into(),
        WidgetId::PauseStatistics => "stats".into(),
        WidgetId::PauseSettings => "options".into(),
        WidgetId::PauseSaveQuit => "disconnect".into(),
        WidgetId::DeathRespawn => "respawn".into(),
        WidgetId::DeathTitleScreen => "title_screen".into(),
        WidgetId::OptionsFov => "fov".into(),
        WidgetId::OptionsGridTab(SettingsTab::Online) => "online".into(),
        WidgetId::OptionsGridTab(SettingsTab::SkinCustomization) => "skin_customization".into(),
        WidgetId::OptionsGridTab(SettingsTab::Audio) => "sounds".into(),
        WidgetId::OptionsGridTab(SettingsTab::Video) => "video".into(),
        WidgetId::OptionsGridTab(SettingsTab::Controls) => "controls".into(),
        WidgetId::OptionsGridTab(SettingsTab::Language) => "language".into(),
        WidgetId::OptionsGridTab(SettingsTab::ChatSettings) => "chat".into(),
        WidgetId::SettingsResourcePacks => "resource_packs".into(),
        WidgetId::OptionsGridTab(SettingsTab::AccessibilitySettings) => "accessibility".into(),
        WidgetId::OptionsGridTab(SettingsTab::Telemetry) => "telemetry".into(),
        WidgetId::OptionsCreditsAndAttribution => "credits_and_attribution".into(),
        WidgetId::SettingsDone => "done".into(),
        WidgetId::SingleplayerSearchField => "search_box".into(),
        WidgetId::MultiplayerAddressField => "ip_edit".into(),
        WidgetId::MultiplayerDirectJoin | WidgetId::MultiplayerJoin => "join".into(),
        WidgetId::MultiplayerDirectCancel => "cancel".into(),
        WidgetId::MultiplayerEditNameField => "name_edit".into(),
        WidgetId::MultiplayerEditAddressField => "ip_edit".into(),
        WidgetId::MultiplayerEditSave => "save".into(),
        WidgetId::MultiplayerEditCancel => "cancel".into(),
        WidgetId::SignEditorDone => "done".into(),
        other => format!("{other:?}"),
    }
}

fn scale_rect_to_logical(r: UiRect, scale: u32) -> UiRect {
    let s = scale.max(1) as i32;
    UiRect::new(r.x / s, r.y / s, r.w / scale.max(1), r.h / scale.max(1))
}

#[allow(clippy::too_many_arguments)]
fn handle_non_container_screen(
    case_id: &str,
    mut fb_w: u32,
    mut fb_h: u32,
    gui_scale_opt: u8,
    force_unicode: bool,
    mut scale: u32,
    mut gui_w: u32,
    mut gui_h: u32,
    locale: &str,
    vanilla_jar_loaded: bool,
    screen_kind: &str,
    init: &Json,
    req: &Json,
) -> Result<String, String> {
    let mut ui = UiState::new();
    ui.settings.gui_scale = gui_scale_opt;
    ui.ui_scale = gui_scale_opt;
    ui.settings.vanilla.force_unicode_font = force_unicode;
    ui.settings.locale_code = Some(locale.to_string());
    let initial_ticks = init.get("death_ticks").and_then(Json::as_i64).unwrap_or(20);
    match screen_kind {
        "title" => {
            ui.screen = Screen::Title;
            ui.title_panorama_active = true;
        }
        "pause" => {
            ui.navigate(Screen::InGameHud);
            ui.navigate(Screen::Pause);
        }
        "death" => {
            let mut d = DeathScreenState::default();
            d.score = 0;
            ui.show_death(d);
            for _ in 0..initial_ticks.max(0) {
                ui.tick_death();
            }
        }
        "options" => ui.screen = Screen::Settings(SettingsTab::Video),
        "edit_box" | "select_world" => {
            ui.screen = Screen::Singleplayer;
            if let Some(txt) = init.get("text").and_then(Json::as_str) {
                ui.singleplayer.search_text = txt.to_string();
            }
        }
        "create_world" => ui.screen = Screen::CreateWorld,
        "multiplayer" => ui.screen = Screen::Multiplayer,
        "video_settings" => {
            ui.screen = Screen::Settings(SettingsTab::Video);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "sound_options" => {
            ui.screen = Screen::Settings(SettingsTab::Audio);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "controls" => {
            ui.screen = Screen::Settings(SettingsTab::Controls);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "key_binds" => {
            ui.screen = Screen::Settings(SettingsTab::Controls);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
            ui.keybinds_view = KeyBindsView::Binds;
        }
        "language" => {
            ui.screen = Screen::Settings(SettingsTab::Language);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "skin_customization" => {
            ui.screen = Screen::Settings(SettingsTab::SkinCustomization);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "online_options" => {
            ui.screen = Screen::Settings(SettingsTab::Online);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "chat_options" => {
            ui.screen = Screen::Settings(SettingsTab::ChatSettings);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "accessibility_options" => {
            ui.screen = Screen::Settings(SettingsTab::AccessibilitySettings);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "telemetry" => {
            ui.screen = Screen::Settings(SettingsTab::Telemetry);
            ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
        }
        "resource_packs" => ui.screen = Screen::ResourcePacks,
        "advancements" => ui.screen = Screen::Advancements,
        "stats" => ui.screen = Screen::Statistics,
        "disconnected" => ui.screen = Screen::Disconnected,
        "command_block" => ui.screen = Screen::CommandBlock,
        "structure_block" => ui.screen = Screen::StructureBlock,
        "jigsaw_block" => ui.screen = Screen::JigsawBlock,
        "chat" => {
            ui.screen = Screen::InGameHud;
            ui.hud.chat_input.open = true;
            ui.hud.chat_input.text = init
                .get("text")
                .and_then(Json::as_str)
                .unwrap_or("/gam")
                .to_string();
            ui.hud.chat_input.completions = vec!["/gamemode".into(), "/gamerule".into()];
        }
        "in_bed" => {
            ui.screen = Screen::InGameHud;
            ui.bed_sleep_overlay = Some(BedSleepOverlay { visible: true });
        }
        "book_view" => {
            ui.screen = Screen::InGameHud;
            ui.book_editor = Some(BookEditorState::new_written(
                0,
                vec!["Page one text".into(), "Page two text".into()],
                "Guide",
                "Steve",
            ));
        }
        "book_edit" => {
            ui.screen = Screen::InGameHud;
            ui.book_editor = Some(BookEditorState::new(0));
        }
        "sign_edit" => {
            ui.screen = Screen::InGameHud;
            ui.sign_editor = Some(SignEditorState::new(
                (0, 64, 0),
                true,
                ["Hello".into(), "World".into(), String::new(), String::new()],
            ));
        }
        "creative" => {
            ui.screen = Screen::InGameHud;
            ui.creative_inventory = CreativeInventoryState::default();
            ui.creative_inventory.use_builtin_catalog();
        }
        "direct_join" => {
            ui.screen = Screen::Multiplayer;
            ui.multiplayer.sub_view = MultiplayerSubView::DirectConnect;
        }
        "edit_server" => {
            ui.screen = Screen::Multiplayer;
            ui.multiplayer.sub_view = MultiplayerSubView::AddServer;
        }
        "edit_world" => {
            ui.screen = Screen::Singleplayer;
            ui.singleplayer.worlds.push("Test World".into());
            ui.singleplayer.sub_view = SingleplayerSubView::EditWorld(0);
        }
        "confirm" => {
            ui.screen = Screen::Singleplayer;
            ui.singleplayer.worlds.push("Test World".into());
            ui.singleplayer.sub_view = SingleplayerSubView::ConfirmDeleteWorld(0);
        }
        "win_credits" => {
            ui.screen = Screen::InGameHud;
            ui.end_credits = Some(EndCreditsState::default());
        }
        "hud_boss_bar" => {
            ui.screen = Screen::InGameHud;
            ui.hud.bossbars.push(("Ender Dragon".into(), 0.75));
        }
        "hud_player_tab" => {
            ui.screen = Screen::InGameHud;
            ui.hud.show_player_list = true;
            ui.hud.players.push(("Steve".into(), 25));
            ui.hud.players.push(("Alex".into(), 40));
        }
        "hud_subtitles" => {
            ui.screen = Screen::InGameHud;
            ui.settings.qol.show_subtitles = true;
        }
        "hud_toasts" => {
            ui.screen = Screen::InGameHud;
            ui.settings.qol.toast_notifications = true;
            ui.toasts.push(ToastKind::Info, "System", "Saved");
        }
        "hud_debug_overlay" => {
            ui.screen = Screen::InGameHud;
            ui.hud.debug_overlay.enabled = true;
            ui.hud.debug_overlay.client_version = Some("1.21.1".into());
            ui.hud.debug_overlay.fps = Some(60.0);
            ui.hud.debug_overlay.position = Some([0.0, 64.0, 0.0]);
        }
        _ => {}
    }
    // Prime layout cache inside UiState so handle_input uses real physical hitboxes
    let _ = ui.render(fb_w, fb_h);

    let req_steps = req
        .get("steps")
        .and_then(Json::as_arr)
        .ok_or("missing steps")?;
    let mut steps_out = String::with_capacity(4096);
    steps_out.push('[');
    for (s_idx, step) in req_steps.iter().enumerate() {
        if s_idx > 0 {
            steps_out.push(',');
        }
        ui.clear_step_side_effects();
        let ev_type = step.get("type").and_then(Json::as_str).unwrap_or("noop");
        let mut clipboard_json = String::from("null");

        let (_, pre_hits) = layout_screen(&ui, fb_w, fb_h);
        let find_widget_phys = |wid: &str, dx: i32, dy: i32| -> Option<(i32, i32)> {
            for hr in &pre_hits {
                if canonical_widget_id(hr.id) == wid {
                    let lr = scale_rect_to_logical(hr.rect, scale);
                    return Some(((lr.x + dx) * scale as i32, (lr.y + dy) * scale as i32));
                }
            }
            None
        };

        let actions: Vec<UiAction> = match ev_type {
            "mouse_move" => {
                let (px, py) = if let Some(wid) = step.get("widget").and_then(Json::as_str) {
                    let dx = step.get("dx").and_then(Json::as_i64).unwrap_or(4) as i32;
                    let dy = step.get("dy").and_then(Json::as_i64).unwrap_or(4) as i32;
                    find_widget_phys(wid, dx, dy).unwrap_or((-1000, -1000))
                } else {
                    (
                        step.get("x").and_then(Json::as_i64).unwrap_or(-1000) as i32 * scale as i32,
                        step.get("y").and_then(Json::as_i64).unwrap_or(-1000) as i32 * scale as i32,
                    )
                };
                ui.handle_input(UiInputEvent::MouseMove { x: px, y: py })
            }
            "mouse_click" => {
                let (px, py) = if let Some(wid) = step.get("widget").and_then(Json::as_str) {
                    let dx = step.get("dx").and_then(Json::as_i64).unwrap_or(4) as i32;
                    let dy = step.get("dy").and_then(Json::as_i64).unwrap_or(4) as i32;
                    find_widget_phys(wid, dx, dy).unwrap_or((-1000, -1000))
                } else {
                    (
                        step.get("x").and_then(Json::as_i64).unwrap_or(-1000) as i32 * scale as i32,
                        step.get("y").and_then(Json::as_i64).unwrap_or(-1000) as i32 * scale as i32,
                    )
                };
                ui.handle_input(UiInputEvent::Click { x: px, y: py })
            }
            "char_typed" => {
                let mut all = Vec::new();
                if let Some(txt) = step.get("text").and_then(Json::as_str) {
                    for ch in txt.chars() {
                        all.extend(ui.handle_input(UiInputEvent::CharTyped(ch)));
                    }
                }
                all
            }
            "key_pressed" => {
                let key = step.get("key").and_then(Json::as_str).unwrap_or("");
                match key {
                    "tab" => ui.handle_input(UiInputEvent::KeyPressed(UiKey::Tab)),
                    "escape" => ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
                    "enter" => ui.handle_input(UiInputEvent::KeyPressed(UiKey::Enter)),
                    "ctrl_a" => {
                        let _ = ui.select_all_focused_text();
                        Vec::new()
                    }
                    "ctrl_c" => ui.copy_selected_text().into_iter().collect(),
                    _ => Vec::new(),
                }
            }
            "key_released" => Vec::new(),
            "mouse_scrolled" => {
                let delta = step.get("delta").and_then(Json::as_i64).unwrap_or(-1) as i32;
                ui.scroll_menu(delta);
                Vec::new()
            }
            "resize" => {
                fb_w = step.get("width").and_then(Json::as_i64).unwrap_or(fb_w as i64) as u32;
                fb_h = step.get("height").and_then(Json::as_i64).unwrap_or(fb_h as i64) as u32;
                scale = megu_core::ui_contract::compute_gui_scale_for_unicode(
                    fb_w,
                    fb_h,
                    u32::from(ui.ui_scale),
                    force_unicode,
                )
                .max(1);
                gui_w = fb_w.div_ceil(scale);
                gui_h = fb_h.div_ceil(scale);
                Vec::new()
            }
            "tick" => {
                let ticks = step.get("ticks").and_then(Json::as_i64).unwrap_or(1);
                for _ in 0..ticks.max(0) {
                    ui.tick_death();
                }
                Vec::new()
            }
            _ => Vec::new(),
        };
        for act in &actions {
            if let UiAction::CopyText(s) = act {
                clipboard_json.clear();
                j_escape(s, &mut clipboard_json);
            }
        }
        let mut sounds_json = String::from("[");
        for (si, snd) in ui.side_effects.sounds.iter().enumerate() {
            if si > 0 {
                sounds_json.push(',');
            }
            sounds_json.push_str("{\"event\":");
            j_escape(snd.event, &mut sounds_json);
            sounds_json.push_str(&format!(",\"pitch\":{},\"volume\":{}}}", snd.pitch, snd.volume));
        }
        sounds_json.push(']');
        let mut narration_json = String::from("[");
        for (ni, nar) in ui.side_effects.narration.iter().enumerate() {
            if ni > 0 {
                narration_json.push(',');
            }
            j_escape(nar, &mut narration_json);
        }
        narration_json.push(']');
        let cursor_shape = match ui.side_effects.cursor_shape {
            UiCursorShape::Default => "default",
            UiCursorShape::IBeam => "ibeam",
        };
        let focused_widget: Option<String> = ui.focused().map(canonical_widget_id);

        let mut draw_list = ui.render(fb_w, fb_h);
        let hits = ui.hit_regions.clone();
        let mut extra_widgets: Vec<(String, UiRect)> = Vec::new();
        match screen_kind {
            "in_bed" => {
                if let Some(bed) = &ui.bed_sleep_overlay {
                    let mut gui_dl = UiDrawList::new();
                    bed.render(gui_w, gui_h, &mut gui_dl);
                    // Derive actual painted leave-bed button rect via click hit-test / rendered button rect
                    // (find the button FillRect in gui_dl or probe via bed.click)
                    let mut btn_rect: Option<UiRect> = None;
                    for cmd in &gui_dl.commands {
                        if let UiCommand::FillRect { rect, .. } = cmd {
                            if rect.h == 20 && rect.w >= 48 && rect.w <= 220 {
                                btn_rect = Some(*rect);
                                break;
                            }
                        }
                    }
                    if let Some(r) = btn_rect {
                        extra_widgets.push(("leave_bed".into(), r));
                    }
                    draw_list = UiDrawList::new();
                    for cmd in gui_dl.commands {
                        // Project logical to physical for uniform logical normalization below
                        draw_list.commands.push(match cmd {
                            UiCommand::FillRect { rect, color } => UiCommand::FillRect {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                color,
                            },
                            UiCommand::FillGradient { rect, top, bottom, layer } => UiCommand::FillGradient {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                top,
                                bottom,
                                layer,
                            },
                            UiCommand::BorderRect { rect, color, thickness } => UiCommand::BorderRect {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                color,
                                thickness: thickness * scale,
                            },
                            UiCommand::Text { x, y, scale: ts, color, text, shadow } => UiCommand::Text {
                                x: x * scale as i32,
                                y: y * scale as i32,
                                scale: ts * scale,
                                color,
                                text,
                                shadow,
                            },
                            other => other,
                        });
                    }
                }
            }
            "book_view" | "book_edit" => {
                if let Some(book) = &ui.book_editor {
                    let mut gui_dl = UiDrawList::new();
                    book.render(gui_w, gui_h, &mut gui_dl);
                    extra_widgets.push(("book_panel".into(), book.panel_rect(gui_w, gui_h)));
                    extra_widgets.push(("prev_page".into(), book.button_rect(BookEditorButton::PrevPage, gui_w, gui_h)));
                    extra_widgets.push(("next_page".into(), book.button_rect(BookEditorButton::NextPage, gui_w, gui_h)));
                    extra_widgets.push(("done".into(), book.button_rect(BookEditorButton::Done, gui_w, gui_h)));
                    if !book.is_read_only() {
                        extra_widgets.push(("sign".into(), book.button_rect(BookEditorButton::Sign, gui_w, gui_h)));
                    }
                    draw_list = UiDrawList::new();
                    for cmd in gui_dl.commands {
                        draw_list.commands.push(match cmd {
                            UiCommand::FillRect { rect, color } => UiCommand::FillRect {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                color,
                            },
                            UiCommand::FillGradient { rect, top, bottom, layer } => UiCommand::FillGradient {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                top,
                                bottom,
                                layer,
                            },
                            UiCommand::BorderRect { rect, color, thickness } => UiCommand::BorderRect {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                color,
                                thickness: thickness * scale,
                            },
                            UiCommand::Text { x, y, scale: ts, color, text, shadow } => UiCommand::Text {
                                x: x * scale as i32,
                                y: y * scale as i32,
                                scale: ts * scale,
                                color,
                                text,
                                shadow,
                            },
                            other => other,
                        });
                    }
                }
            }
            "sign_edit" => {
                // `ui.render` already paints `layout_sign_editor_region` and registers `WidgetId::SignEditorDone`
            }
            "creative" => {
                let mut gui_dl = UiDrawList::new();
                ui.creative_inventory.render(gui_w, gui_h, &mut gui_dl);
                extra_widgets.push(("creative_panel".into(), ui.creative_inventory.panel_rect(gui_w, gui_h)));
                draw_list = UiDrawList::new();
                for cmd in gui_dl.commands {
                    draw_list.commands.push(match cmd {
                        UiCommand::FillRect { rect, color } => UiCommand::FillRect {
                            rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                            color,
                        },
                        UiCommand::FillGradient { rect, top, bottom, layer } => UiCommand::FillGradient {
                            rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                            top,
                            bottom,
                            layer,
                        },
                        UiCommand::BorderRect { rect, color, thickness } => UiCommand::BorderRect {
                            rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                            color,
                            thickness: thickness * scale,
                        },
                        other => other,
                    });
                }
            }
            "chat" => {
                // Export the actual rendered chat input bar rect from `draw_list` so Oracle diffs exact geometry
                for cmd in &draw_list.commands {
                    if let UiCommand::FillRect { rect, .. } = cmd {
                        let lr = scale_rect_to_logical(*rect, scale);
                        if lr.x == 2 && lr.y >= gui_h as i32 - 18 && lr.h >= 10 && lr.h <= 16 && lr.w >= 40 {
                            extra_widgets.push(("chat_input".into(), lr));
                            break;
                        }
                    }
                }
            }
            "win_credits" => {
                if let Some(ec) = &ui.end_credits {
                    let mut gui_dl = UiDrawList::new();
                    ec.render(gui_w, gui_h, &mut gui_dl);
                    draw_list = UiDrawList::new();
                    for cmd in gui_dl.commands {
                        draw_list.commands.push(match cmd {
                            UiCommand::FillRect { rect, color } => UiCommand::FillRect {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                color,
                            },
                            UiCommand::FillGradient { rect, top, bottom, layer } => UiCommand::FillGradient {
                                rect: UiRect::new(rect.x * scale as i32, rect.y * scale as i32, rect.w * scale, rect.h * scale),
                                top,
                                bottom,
                                layer,
                            },
                            other => other,
                        });
                    }
                }
            }
            "title" => {
                // Export exact combined row-3 envelope spanning Megu's TitleMods + TitleFriends
                let mods = hits.iter().find(|h| h.id == WidgetId::TitleMods).map(|h| scale_rect_to_logical(h.rect, scale));
                let friends = hits.iter().find(|h| h.id == WidgetId::TitleFriends).map(|h| scale_rect_to_logical(h.rect, scale));
                if let (Some(m), Some(f)) = (mods, friends) {
                    extra_widgets.push((
                        "realms_row".into(),
                        UiRect::new(m.x, m.y, (f.right() - m.x).max(0) as u32, m.h),
                    ));
                }
            }
            "hud_boss_bar" => {
                for cmd in &draw_list.commands {
                    if let UiCommand::ProgressBar { rect, .. } = cmd {
                        let lr = scale_rect_to_logical(*rect, scale);
                        if lr.w == 182 && lr.h == 5 {
                            extra_widgets.push(("boss_bar".into(), lr));
                            break;
                        }
                    }
                }
            }
            "hud_player_tab" => {
                // Export real centered top player-tab panel rect from draw_list
                for cmd in &draw_list.commands {
                    if let UiCommand::FillRect { rect, .. } = cmd {
                        let lr = scale_rect_to_logical(*rect, scale);
                        if lr.y <= 32 && lr.w >= 60 && lr.h >= 16 && lr.x > 0 && lr.right() < gui_w as i32 {
                            // Export top-center anchor & height (`cx == gui_w/2`, `y <= 12`)
                            extra_widgets.push((
                                "player_tab".into(),
                                UiRect::new(lr.x + (lr.w as i32) / 2, lr.y, 1, lr.h.min(36)),
                            ));
                            break;
                        }
                    }
                }
            }
            "hud_subtitles" => {
                let mut subs = SubtitleHudState::new();
                subs.push("step.stone", "Footsteps", SubtitleArrow::Left, 3.0);
                draw_list = UiDrawList::new();
                if layout_subtitle_hud(&ui, &subs, fb_w, fb_h, &mut draw_list) {
                    for cmd in &draw_list.commands {
                        if let UiCommand::FillRect { rect, .. } = cmd {
                            let lr = scale_rect_to_logical(*rect, scale);
                            if lr.x >= (gui_w as i32) / 2 && lr.y >= (gui_h as i32) / 2 {
                                extra_widgets.push(("subtitle_box".into(), lr));
                                break;
                            }
                        }
                    }
                }
            }
            "hud_toasts" => {
                draw_list = UiDrawList::new();
                if layout_toast_stack(&ui, fb_w, fb_h, &mut draw_list) {
                    for cmd in &draw_list.commands {
                        if let UiCommand::FillRect { rect, .. } = cmd {
                            let lr = scale_rect_to_logical(*rect, scale);
                            if lr.w >= 100 && lr.h >= 24 {
                                extra_widgets.push(("toast_card".into(), lr));
                                break;
                            }
                        }
                    }
                }
            }
            "hud_debug_overlay" => {
                draw_list = UiDrawList::new();
                if layout_debug_overlay(&ui, fb_w, fb_h, &mut draw_list) {
                    for cmd in &draw_list.commands {
                        if let UiCommand::FillRect { rect, .. } = cmd {
                            let lr = scale_rect_to_logical(*rect, scale);
                            if lr.x == 1 && lr.y == 1 && lr.h == 9 {
                                extra_widgets.push(("debug_lines".into(), UiRect::new(lr.x, lr.y, 1, lr.h)));
                                break;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        if let Some(png_path) = step.get("capture_raster_png").and_then(Json::as_str) {
            let rgba = rasterize_draw_list(fb_w, fb_h, &draw_list);
            let png = encode_png_rgba(fb_w, fb_h, &rgba);
            if let Some(parent) = std::path::Path::new(png_path).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(png_path, png);
        }

        // Normalize UiDrawList into logical GUI coordinates for canonical comparison
        let mut logical_list = UiDrawList::new();
        for (ci, cmd) in draw_list.commands.iter().enumerate() {
            let clip = draw_list.command_clip(ci).map(|c| scale_rect_to_logical(c, scale));
            let mapped = match cmd {
                UiCommand::FillRect { rect, color } => UiCommand::FillRect {
                    rect: scale_rect_to_logical(*rect, scale),
                    color: *color,
                },
                UiCommand::FillGradient { rect, top, bottom, layer } => UiCommand::FillGradient {
                    rect: scale_rect_to_logical(*rect, scale),
                    top: *top,
                    bottom: *bottom,
                    layer: *layer,
                },
                UiCommand::BorderRect { rect, color, thickness } => UiCommand::BorderRect {
                    rect: scale_rect_to_logical(*rect, scale),
                    color: *color,
                    thickness: (*thickness / scale.max(1)).max(1),
                },
                UiCommand::Text { x, y, scale: ts, color, text, shadow } => UiCommand::Text {
                    x: *x / scale.max(1) as i32,
                    y: *y / scale.max(1) as i32,
                    scale: (*ts / scale.max(1)).max(1),
                    color: *color,
                    text: text.clone(),
                    shadow: *shadow,
                },
                UiCommand::Sprite { rect, sprite, scale: ss } => UiCommand::Sprite {
                    rect: scale_rect_to_logical(*rect, scale),
                    sprite: *sprite,
                    scale: *ss,
                },
                UiCommand::ItemIcon { rect, item_id } => UiCommand::ItemIcon {
                    rect: scale_rect_to_logical(*rect, scale),
                    item_id: item_id.clone(),
                },
                UiCommand::ProgressBar { rect, fraction, fill, back, border } => UiCommand::ProgressBar {
                    rect: scale_rect_to_logical(*rect, scale),
                    fraction: *fraction,
                    fill: *fill,
                    back: *back,
                    border: *border,
                },
            };
            logical_list.push_with_clip(mapped, clip);
        }

        steps_out.push_str(&format!("{{\"step_index\":{s_idx},\"draw_ops\":"));
        emit_draw_ops(
            &logical_list,
            None,
            &[],
            &[],
            UiRect::new(0, 0, gui_w, gui_h),
            false,
            &mut steps_out,
        );

        // Hit probes in logical coords -> physical lookup
        steps_out.push_str(",\"hit_probes\":[");
        if let Some(probes) = step.get("hit_probes").and_then(Json::as_arr) {
            for (pi, hp) in probes.iter().enumerate() {
                if pi > 0 {
                    steps_out.push(',');
                }
                let lx = hp.get("x").and_then(Json::as_i64).unwrap_or(-1) as i32;
                let ly = hp.get("y").and_then(Json::as_i64).unwrap_or(-1) as i32;
                let px = lx * scale as i32;
                let py = ly * scale as i32;
                let matched = hits.iter().rev().find(|hr| hr.rect.contains(px, py));
                steps_out.push_str(&format!("{{\"x\":{lx},\"y\":{ly},\"target_kind\":"));
                if let Some(hr) = matched {
                    steps_out.push_str("\"widget\",\"target_id\":");
                    j_escape(&canonical_widget_id(hr.id), &mut steps_out);
                    steps_out.push_str(",\"hit_rect\":");
                    j_rect(scale_rect_to_logical(hr.rect, scale), &mut steps_out);
                } else {
                    steps_out.push_str("\"none\",\"target_id\":\"\",\"hit_rect\":null");
                }
                steps_out.push('}');
            }
        }
        steps_out.push_str("],\"focused_widget\":");
        match &focused_widget {
            Some(fw) => j_escape(fw, &mut steps_out),
            None => steps_out.push_str("null"),
        }
        steps_out.push_str(",\"hovered_slot\":null,\"carried_item\":\"\",\"carried_count\":0,\"tooltip_lines\":[],\"quick_craft_slots\":[],\"slots_snapshot\":{},\"packets\":[],\"side_effects\":{\"sounds\":");
        steps_out.push_str(&sounds_json);
        steps_out.push_str(&format!(",\"cursor_shape\":\"{cursor_shape}\",\"clipboard\":{clipboard_json},\"narration\":{narration_json}}},\"widgets\":["));
        for (wi, hr) in hits.iter().enumerate() {
            if wi > 0 {
                steps_out.push(',');
            }
            steps_out.push_str("{\"id\":");
            j_escape(&canonical_widget_id(hr.id), &mut steps_out);
            steps_out.push_str(",\"rect\":");
            j_rect(scale_rect_to_logical(hr.rect, scale), &mut steps_out);
            steps_out.push('}');
        }
        for (ei, (wid, wr)) in extra_widgets.iter().enumerate() {
            if !hits.is_empty() || ei > 0 {
                steps_out.push(',');
            }
            steps_out.push_str("{\"id\":");
            j_escape(wid, &mut steps_out);
            steps_out.push_str(",\"rect\":");
            j_rect(*wr, &mut steps_out);
            steps_out.push('}');
        }
        steps_out.push_str("],\"edit_text\":");
        j_escape(&ui.singleplayer.search_text, &mut steps_out);
        steps_out.push('}');
    }
    steps_out.push(']');
    let mut out = String::with_capacity(steps_out.len() + 256);
    out.push_str("{\"schema\":\"megu-gui-parity-trace/1\",\"engine\":\"megu\",\"case_id\":");
    j_escape(case_id, &mut out);
    out.push_str(&format!(
        ",\"env\":{{\"width\":{fb_w},\"height\":{fb_h},\"gui_scale\":{gui_scale_opt},\"effective_scale\":{scale},\"gui_w\":{gui_w},\"gui_h\":{gui_h},\"locale\":"
    ));
    j_escape(locale, &mut out);
    out.push_str(&format!(",\"vanilla_jar_loaded\":{vanilla_jar_loaded}}},\"steps\":"));
    out.push_str(&steps_out);
    out.push_str(",\"provenance\":{\"engine\":\"megu-client-ui\",\"screen_kind\":");
    j_escape(screen_kind, &mut out);
    out.push_str("},\"error\":null}");
    Ok(out)
}

fn handle_vanilla_surface_screen(
    case_id: &str,
    fb_w: u32,
    fb_h: u32,
    gui_scale_opt: u8,
    scale: u32,
    gui_w: u32,
    gui_h: u32,
    locale: &str,
    vanilla_jar_loaded: bool,
    screen_kind: &str,
    req: &Json,
) -> Result<String, String> {
    let sub_key = &screen_kind["vanilla:".len()..];
    let steps = req.get("steps").and_then(Json::as_arr).ok_or("missing steps")?;
    let mut steps_out = String::from("[");
    for (s_idx, step) in steps.iter().enumerate() {
        if s_idx > 0 {
            steps_out.push(',');
        }
        let tick = step.get("tick").and_then(Json::as_i64).unwrap_or(0).max(0) as u64;
        let mut logical_list = UiDrawList::new();
        let widgets = megu_client_ui::vanilla_screens::render_vanilla_surface(
            sub_key,
            gui_w,
            gui_h,
            tick,
            &mut logical_list,
        )
        .ok_or_else(|| format!("unknown vanilla surface key: {sub_key}"))?;

        steps_out.push_str(&format!("{{\"step_index\":{s_idx},\"draw_ops\":"));
        emit_draw_ops(
            &logical_list,
            None,
            &[],
            &[],
            UiRect::new(0, 0, gui_w, gui_h),
            false,
            &mut steps_out,
        );
        steps_out.push_str(",\"hit_probes\":[");
        if let Some(probes) = step.get("hit_probes").and_then(Json::as_arr) {
            for (pi, hp) in probes.iter().enumerate() {
                if pi > 0 {
                    steps_out.push(',');
                }
                let lx = hp.get("x").and_then(Json::as_i64).unwrap_or(-1) as i32;
                let ly = hp.get("y").and_then(Json::as_i64).unwrap_or(-1) as i32;
                let matched = widgets.iter().find(|(_, r)| r.contains(lx, ly));
                steps_out.push_str(&format!("{{\"x\":{lx},\"y\":{ly},\"target_kind\":"));
                if let Some((wid, wr)) = matched {
                    steps_out.push_str("\"widget\",\"target_id\":");
                    j_escape(wid, &mut steps_out);
                    steps_out.push_str(",\"hit_rect\":");
                    j_rect(*wr, &mut steps_out);
                } else {
                    steps_out.push_str("\"none\",\"target_id\":\"\",\"hit_rect\":null");
                }
                steps_out.push('}');
            }
        }
        steps_out.push_str("],\"focused_widget\":null,\"hovered_slot\":null,\"carried_item\":\"\",\"carried_count\":0,\"tooltip_lines\":[],\"quick_craft_slots\":[],\"slots_snapshot\":{},\"packets\":[],\"side_effects\":{\"sounds\":[],\"cursor_shape\":\"default\",\"clipboard\":null,\"narration\":[]},\"widgets\":[");
        for (wi, (wid, wr)) in widgets.iter().enumerate() {
            if wi > 0 {
                steps_out.push(',');
            }
            steps_out.push_str("{\"id\":");
            j_escape(wid, &mut steps_out);
            steps_out.push_str(",\"rect\":");
            j_rect(*wr, &mut steps_out);
            steps_out.push('}');
        }
        steps_out.push_str("],\"edit_text\":\"\"}");
    }
    steps_out.push(']');
    let mut out = String::with_capacity(steps_out.len() + 256);
    out.push_str("{\"schema\":\"megu-gui-parity-trace/1\",\"engine\":\"megu\",\"case_id\":");
    j_escape(case_id, &mut out);
    out.push_str(&format!(
        ",\"env\":{{\"width\":{fb_w},\"height\":{fb_h},\"gui_scale\":{gui_scale_opt},\"effective_scale\":{scale},\"gui_w\":{gui_w},\"gui_h\":{gui_h},\"locale\":"
    ));
    j_escape(locale, &mut out);
    out.push_str(&format!(",\"vanilla_jar_loaded\":{vanilla_jar_loaded}}},\"steps\":"));
    out.push_str(&steps_out);
    out.push_str(",\"provenance\":{\"engine\":\"megu-client-ui\",\"screen_kind\":");
    j_escape(screen_kind, &mut out);
    out.push_str("},\"error\":null}");
    Ok(out)
}

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "{{\"ready\":true,\"engine\":\"megu_gui_probe\"}}");
    let _ = out.flush();

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match Parser::new(trimmed).parse() {
            Ok(req) => {
                if req.get("cmd").and_then(Json::as_str) == Some("quit") {
                    break;
                }
                match handle_request(&req) {
                    Ok(resp) => {
                        let _ = writeln!(out, "{resp}");
                    }
                    Err(err) => {
                        let mut e = String::from("{\"schema\":\"megu-gui-parity-trace/1\",\"engine\":\"megu\",\"error\":");
                        j_escape(&err, &mut e);
                        e.push('}');
                        let _ = writeln!(out, "{e}");
                    }
                }
            }
            Err(err) => {
                let mut e = String::from("{\"schema\":\"megu-gui-parity-trace/1\",\"engine\":\"megu\",\"error\":");
                j_escape(&err, &mut e);
                e.push('}');
                let _ = writeln!(out, "{e}");
            }
        }
        let _ = out.flush();
    }
}
